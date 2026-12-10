//! Agent events and the live transcript kept for attaching Shells.

use std::sync::{Arc, Mutex};

use core_protocol::{
    AssistantMessageItem, ItemAddedEvent, NoticeItem, NoticeLevel, SessionEvent, SessionState,
    StateChangedEvent, SurfaceItem, TextDeltaEvent, ThinkingDeltaEvent, ToolCallItem, ToolStatus,
    ToolUpdatedEvent, TranscriptItem, UsageEvent, UsageInfo, UserMessageItem,
};
use serde_json::Value;
use tokio::sync::broadcast;

#[derive(Debug, Clone, PartialEq)]
pub enum AgentEvent {
    Session(SessionEvent),
    /// A validated A2UI message (`A2U-025`). `inbox` is set for background lanes (`A2U-020`).
    A2ui {
        message: Value,
        inbox: bool,
    },
}

struct Inner {
    tx: broadcast::Sender<AgentEvent>,
    items: Mutex<Vec<TranscriptItem>>,
    state: Mutex<SessionState>,
    usage: Mutex<UsageInfo>,
    next: Mutex<u64>,
}

/// Sends events to subscribers and keeps the rendered transcript in step.
#[derive(Clone)]
pub struct Emitter {
    inner: Arc<Inner>,
}

impl Default for Emitter {
    fn default() -> Self {
        Self::new()
    }
}

impl Emitter {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(4096);
        Self {
            inner: Arc::new(Inner {
                tx,
                items: Mutex::default(),
                state: Mutex::new(SessionState::Idle),
                usage: Mutex::default(),
                next: Mutex::new(0),
            }),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<AgentEvent> {
        self.inner.tx.subscribe()
    }

    pub fn new_id(&self, prefix: &str) -> String {
        let mut n = self.inner.next.lock().unwrap();
        *n += 1;
        format!("{prefix}{}", *n)
    }

    pub fn items(&self) -> Vec<TranscriptItem> {
        self.inner.items.lock().unwrap().clone()
    }

    pub fn state(&self) -> SessionState {
        *self.inner.state.lock().unwrap()
    }

    pub fn usage(&self) -> UsageInfo {
        self.inner.usage.lock().unwrap().clone()
    }

    pub fn emit(&self, event: SessionEvent) {
        self.apply(&event);
        let _ = self.inner.tx.send(AgentEvent::Session(event));
    }

    pub fn emit_a2ui(&self, message: Value, inbox: bool) {
        let _ = self.inner.tx.send(AgentEvent::A2ui { message, inbox });
    }

    fn apply(&self, event: &SessionEvent) {
        let mut items = self.inner.items.lock().unwrap();
        match event {
            SessionEvent::ItemAdded(e) => items.push(e.item.clone()),
            SessionEvent::TextDelta(e) => {
                if let Some(TranscriptItem::AssistantMessage(a)) =
                    items.iter_mut().rev().find(|i| item_id(i) == e.item_id)
                {
                    a.text.push_str(&e.delta);
                }
            }
            SessionEvent::ThinkingDelta(e) => {
                if let Some(TranscriptItem::AssistantMessage(a)) =
                    items.iter_mut().rev().find(|i| item_id(i) == e.item_id)
                {
                    a.thinking
                        .get_or_insert_with(String::new)
                        .push_str(&e.delta);
                }
            }
            SessionEvent::ToolUpdated(e) => {
                if let Some(TranscriptItem::ToolCall(t)) =
                    items.iter_mut().rev().find(|i| item_id(i) == e.item_id)
                {
                    t.status = e.status;
                    if e.output.is_some() {
                        t.output = e.output.clone();
                    }
                }
            }
            SessionEvent::StateChanged(e) => *self.inner.state.lock().unwrap() = e.state,
            SessionEvent::Usage(e) => *self.inner.usage.lock().unwrap() = e.usage.clone(),
        }
    }

    // Convenience constructors.

    pub fn state_changed(&self, state: SessionState, reason: Option<String>) {
        self.emit(StateChangedEvent { state, reason }.into());
    }

    pub fn user_message(&self, text: &str) -> String {
        let id = self.new_id("u");
        self.emit(
            ItemAddedEvent {
                item: UserMessageItem {
                    id: id.clone(),
                    text: text.into(),
                }
                .into(),
            }
            .into(),
        );
        id
    }

    pub fn assistant_started(&self, model: &str) -> String {
        let id = self.new_id("a");
        self.emit(
            ItemAddedEvent {
                item: AssistantMessageItem {
                    id: id.clone(),
                    text: String::new(),
                    thinking: None,
                    model: Some(model.into()),
                }
                .into(),
            }
            .into(),
        );
        id
    }

    pub fn text_delta(&self, item: &str, delta: &str) {
        self.emit(
            TextDeltaEvent {
                item_id: item.into(),
                delta: delta.into(),
            }
            .into(),
        );
    }

    pub fn thinking_delta(&self, item: &str, delta: &str) {
        self.emit(
            ThinkingDeltaEvent {
                item_id: item.into(),
                delta: delta.into(),
            }
            .into(),
        );
    }

    pub fn tool_started(&self, name: &str, arguments: &Value, risk: Option<&str>) -> String {
        let id = self.new_id("t");
        self.emit(
            ItemAddedEvent {
                item: ToolCallItem {
                    id: id.clone(),
                    tool_name: name.into(),
                    arguments: arguments.clone(),
                    status: ToolStatus::Running,
                    output: None,
                    risk_class: risk.map(str::to_string),
                }
                .into(),
            }
            .into(),
        );
        id
    }

    pub fn tool_status(&self, item: &str, status: ToolStatus, output: Option<String>) {
        self.emit(
            ToolUpdatedEvent {
                item_id: item.into(),
                status,
                output,
            }
            .into(),
        );
    }

    pub fn surface(&self, surface_id: &str) -> String {
        let id = self.new_id("s");
        self.emit(
            ItemAddedEvent {
                item: SurfaceItem {
                    id: id.clone(),
                    surface_id: surface_id.into(),
                    answered: false,
                }
                .into(),
            }
            .into(),
        );
        id
    }

    pub fn mark_surface_answered(&self, surface_id: &str) {
        let mut items = self.inner.items.lock().unwrap();
        for i in items.iter_mut() {
            if let TranscriptItem::Surface(s) = i {
                if s.surface_id == surface_id {
                    s.answered = true;
                }
            }
        }
    }

    pub fn notice(&self, level: NoticeLevel, text: &str) {
        let id = self.new_id("n");
        self.emit(
            ItemAddedEvent {
                item: NoticeItem {
                    id,
                    level,
                    text: text.into(),
                }
                .into(),
            }
            .into(),
        );
    }

    pub fn usage_update(&self, usage: UsageInfo) {
        self.emit(UsageEvent { usage }.into());
    }
}

pub fn item_id(i: &TranscriptItem) -> &str {
    match i {
        TranscriptItem::UserMessage(x) => &x.id,
        TranscriptItem::AssistantMessage(x) => &x.id,
        TranscriptItem::ToolCall(x) => &x.id,
        TranscriptItem::Surface(x) => &x.id,
        TranscriptItem::Notice(x) => &x.id,
    }
}
