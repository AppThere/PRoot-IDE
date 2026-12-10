//! Deterministic provider that replays recorded responses (section 14.4,
//! "Agent loop: recorded model responses replayed deterministically").

use std::collections::VecDeque;
use std::sync::Mutex;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::message::{StopReason, Usage};
use crate::provider::{
    ChatRequest, EventStream, Provider, ProviderError, ProviderKind, StreamEvent,
};

/// One recorded model turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptedTurn {
    #[serde(default)]
    pub thinking: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub tool_calls: Vec<ScriptedCall>,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptedCall {
    pub name: String,
    pub arguments: Value,
}

impl ScriptedTurn {
    pub fn text(t: impl Into<String>) -> Self {
        Self {
            thinking: String::new(),
            text: t.into(),
            tool_calls: vec![],
            input_tokens: 0,
            output_tokens: 0,
        }
    }

    pub fn call(name: &str, arguments: Value) -> Self {
        Self {
            thinking: String::new(),
            text: String::new(),
            tool_calls: vec![ScriptedCall {
                name: name.into(),
                arguments,
            }],
            input_tokens: 0,
            output_tokens: 0,
        }
    }
}

pub struct ScriptedProvider {
    id: String,
    kind: ProviderKind,
    turns: Mutex<VecDeque<Result<ScriptedTurn, ProviderError>>>,
    /// Every request received, for assertions.
    pub requests: Mutex<Vec<ChatRequest>>,
    repeat_last: Option<ScriptedTurn>,
}

impl ScriptedProvider {
    pub fn new(id: &str, kind: ProviderKind, turns: Vec<ScriptedTurn>) -> Self {
        Self {
            id: id.into(),
            kind,
            turns: Mutex::new(turns.into_iter().map(Ok).collect()),
            requests: Mutex::new(vec![]),
            repeat_last: None,
        }
    }

    /// Always answers with the same text.
    pub fn text(id: &str, kind: ProviderKind, text: &str) -> Self {
        Self {
            repeat_last: Some(ScriptedTurn::text(text)),
            ..Self::new(id, kind, vec![])
        }
    }

    /// Fails every request with `err`.
    pub fn failing(id: &str, kind: ProviderKind, err: ProviderError) -> Self {
        let p = Self::new(id, kind, vec![]);
        p.turns
            .lock()
            .unwrap()
            .extend(std::iter::repeat_n(Err(err), 64));
        p
    }

    pub fn request_count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

#[async_trait]
impl Provider for ScriptedProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn kind(&self) -> ProviderKind {
        self.kind
    }

    fn api(&self) -> &str {
        "scripted"
    }

    async fn stream(
        &self,
        request: ChatRequest,
        _cancel: CancellationToken,
    ) -> Result<EventStream, ProviderError> {
        self.requests.lock().unwrap().push(request);
        let next = self.turns.lock().unwrap().pop_front();
        let turn = match next {
            Some(t) => t?,
            None => self
                .repeat_last
                .clone()
                .ok_or_else(|| ProviderError::Http {
                    status: 500,
                    body: "script exhausted".into(),
                })?,
        };
        let mut events = Vec::new();
        if !turn.thinking.is_empty() {
            events.push(Ok(StreamEvent::ThinkingDelta(turn.thinking.clone())));
        }
        // Split text into a few deltas to exercise streaming paths.
        let chars: Vec<char> = turn.text.chars().collect();
        for chunk in chars.chunks(8) {
            events.push(Ok(StreamEvent::TextDelta(chunk.iter().collect())));
        }
        for (i, c) in turn.tool_calls.iter().enumerate() {
            events.push(Ok(StreamEvent::ToolCall {
                id: format!("call_{i}_{}", c.name),
                name: c.name.clone(),
                arguments: c.arguments.clone(),
            }));
        }
        let stop_reason = if turn.tool_calls.is_empty() {
            StopReason::Stop
        } else {
            StopReason::ToolUse
        };
        events.push(Ok(StreamEvent::Done {
            stop_reason,
            usage: Usage {
                input: turn.input_tokens,
                output: turn.output_tokens,
                total_tokens: turn.input_tokens + turn.output_tokens,
                ..Default::default()
            },
        }));
        Ok(Box::pin(futures::stream::iter(events)))
    }
}
