//! Asking the user through A2UI surfaces (`AGT-020`, `A2U-020`..`A2U-022`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use core_a2ui::validate::ValidationError;
use core_a2ui::{Answer, SurfaceStore};
use core_protocol::SessionState;
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::events::Emitter;
use crate::session::SessionFile;

pub struct Interaction {
    store: Mutex<SurfaceStore>,
    pending: Mutex<HashMap<String, oneshot::Sender<Answer>>>,
    emitter: Emitter,
    session: Arc<Mutex<SessionFile>>,
    counter: Mutex<u64>,
    /// Background lane: surfaces go to the Inbox (`TOK-012`, `A2U-020`).
    pub inbox: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum AskError {
    #[error("invalid A2UI: {0}")]
    Invalid(#[from] ValidationError),
    #[error("cancelled")]
    Cancelled,
}

impl Interaction {
    pub fn new(
        emitter: Emitter,
        session: Arc<Mutex<SessionFile>>,
        store: SurfaceStore,
        inbox: bool,
    ) -> Self {
        Self {
            store: Mutex::new(store),
            pending: Mutex::default(),
            emitter,
            session,
            counter: Mutex::new(0),
            inbox,
        }
    }

    pub fn next_surface_id(&self, prefix: &str) -> String {
        let mut n = self.counter.lock().unwrap();
        *n += 1;
        format!(
            "{prefix}-{}-{}",
            *n,
            &uuid::Uuid::new_v4().simple().to_string()[..6]
        )
    }

    /// Validate and send messages for a new surface, then wait for the user's answer.
    pub async fn ask(
        &self,
        surface_id: &str,
        messages: Vec<Value>,
        cancel: &CancellationToken,
    ) -> Result<Answer, AskError> {
        self.show(&messages)?;
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap()
            .insert(surface_id.to_string(), tx);
        self.emitter.surface(surface_id);
        let previous = self.emitter.state();
        self.emitter
            .state_changed(SessionState::WaitingOnUser, Some(surface_id.to_string()));
        let answer = tokio::select! {
            a = rx => a.map_err(|_| AskError::Cancelled),
            _ = cancel.cancelled() => Err(AskError::Cancelled),
        };
        self.pending.lock().unwrap().remove(surface_id);
        self.emitter.state_changed(
            if previous == SessionState::WaitingOnUser {
                SessionState::Running
            } else {
                previous
            },
            None,
        );
        answer
    }

    /// Validate and send messages without waiting (raw `ask_surface` updates).
    pub fn show(&self, messages: &[Value]) -> Result<(), ValidationError> {
        {
            let mut store = self.store.lock().unwrap();
            // Validate all first against a scratch copy so a bad message sends nothing.
            let mut scratch = store.clone();
            for m in messages {
                scratch.apply(m)?;
            }
            *store = scratch;
        }
        for m in messages {
            self.emitter.emit_a2ui(m.clone(), self.inbox);
        }
        Ok(())
    }

    /// Called when a Shell reports an action (`a2ui.action`).
    pub fn answer(&self, surface_id: &str, action: &str, context: Value) -> bool {
        if !self
            .store
            .lock()
            .unwrap()
            .answer(surface_id, action, context.clone())
        {
            return false;
        }
        self.emitter.mark_surface_answered(surface_id);
        let surface = self
            .store
            .lock()
            .unwrap()
            .get(surface_id)
            .map(|s| json!({"components": s.components, "data": s.data}));
        let _ = self.session.lock().unwrap().append_custom("a2ui", json!({"surfaceId": surface_id, "surface": surface, "action": action, "context": context}));
        if let Some(tx) = self.pending.lock().unwrap().remove(surface_id) {
            let _ = tx.send(Answer {
                action: action.into(),
                context,
            });
        }
        true
    }

    pub fn open_surfaces(&self) -> Vec<Value> {
        self.store.lock().unwrap().replay_open()
    }
}
