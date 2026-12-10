//! The provider abstraction every model backend implements.

use std::pin::Pin;

use async_trait::async_trait;
use futures::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::message::{
    AssistantMessage, ContentBlock, Message, StopReason, ToolSpec, Usage, now_ms,
};

/// Where a provider runs. Cloud providers are refused for local-only projects
/// (`PRV-005`) and get secret redaction (`SEC-021`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    /// On this device (managed llama.cpp, localhost Ollama).
    Local,
    /// Another machine the user owns, on the LAN.
    Lan,
    /// A third-party hosted service (Ollama cloud).
    Cloud,
}

impl ProviderKind {
    pub fn is_cloud(self) -> bool {
        self == ProviderKind::Cloud
    }
}

/// How a model calls tools (`AGT-010`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStyle {
    #[default]
    Native,
    /// The model writes `<tool_call>{...}</tool_call>` in text; see [`crate::prompt_tools`].
    Prompt,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatRequest {
    pub model: String,
    pub system: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    /// Context window to request from servers that size it per request (Ollama `num_ctx`).
    pub context_window: Option<u32>,
    /// Constrain the output to this JSON Schema where the backend supports it
    /// (llama.cpp JSON-schema/GBNF decoding, `AGT-010`).
    pub json_schema: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    TextDelta(String),
    ThinkingDelta(String),
    ToolCall {
        id: String,
        name: String,
        arguments: Value,
    },
    Done {
        stop_reason: StopReason,
        usage: Usage,
    },
}

#[derive(Debug, Error, Clone, PartialEq)]
pub enum ProviderError {
    #[error("HTTP {status}: {body}")]
    Http { status: u16, body: String },
    #[error("rate limited; retry after {retry_after_ms:?} ms")]
    RateLimited { retry_after_ms: Option<u64> },
    #[error("network error: {0}")]
    Network(String),
    #[error("could not decode response: {0}")]
    Decode(String),
    #[error("cancelled")]
    Cancelled,
    #[error("refused: {0}")]
    Refused(String),
    #[error("no provider available for {0}")]
    NoProvider(String),
}

impl ProviderError {
    /// Worth retrying (on the same provider) or falling back (to the next one).
    pub fn is_transient(&self) -> bool {
        match self {
            ProviderError::Http { status, .. } => *status >= 500 || *status == 408,
            ProviderError::RateLimited { .. } | ProviderError::Network(_) => true,
            _ => false,
        }
    }
}

pub type EventStream = Pin<Box<dyn Stream<Item = Result<StreamEvent, ProviderError>> + Send>>;

/// What a model can do (`PRV-002`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ModelCapabilities {
    pub id: String,
    pub context_length: Option<u64>,
    pub tools: bool,
    pub vision: bool,
    pub thinking: bool,
    pub fim: bool,
    pub embedding: bool,
}

#[async_trait]
pub trait Provider: Send + Sync {
    /// Stable identifier, e.g. `ollama-local`, `ollama-cloud`, `llama-cluster`.
    fn id(&self) -> &str;
    fn kind(&self) -> ProviderKind;
    /// Name of the wire API, recorded in assistant messages (`api` field).
    fn api(&self) -> &str;

    async fn stream(
        &self,
        request: ChatRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, ProviderError>;

    async fn list_models(&self) -> Result<Vec<ModelCapabilities>, ProviderError> {
        Ok(Vec::new())
    }
}

/// Callbacks for streamed deltas while collecting a response.
pub trait DeltaSink: Send {
    fn text(&mut self, _delta: &str) {}
    fn thinking(&mut self, _delta: &str) {}
}

impl DeltaSink for () {}

/// Drain a stream into a complete [`AssistantMessage`], reporting deltas as they arrive.
pub async fn collect(
    provider: &dyn Provider,
    model: &str,
    mut stream: EventStream,
    sink: &mut dyn DeltaSink,
    cancel: &CancellationToken,
) -> Result<AssistantMessage, ProviderError> {
    let mut text = String::new();
    let mut thinking = String::new();
    let mut calls: Vec<ContentBlock> = Vec::new();
    let mut usage = Usage::default();
    let mut stop = StopReason::Stop;
    loop {
        let next = tokio::select! {
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            n = stream.next() => n,
        };
        let Some(event) = next else { break };
        match event? {
            StreamEvent::TextDelta(d) => {
                sink.text(&d);
                text.push_str(&d);
            }
            StreamEvent::ThinkingDelta(d) => {
                sink.thinking(&d);
                thinking.push_str(&d);
            }
            StreamEvent::ToolCall {
                id,
                name,
                arguments,
            } => calls.push(ContentBlock::ToolCall {
                id,
                name,
                arguments,
            }),
            StreamEvent::Done {
                stop_reason,
                usage: u,
            } => {
                stop = stop_reason;
                usage = u;
            }
        }
    }
    let mut content = Vec::new();
    if !thinking.is_empty() {
        content.push(ContentBlock::Thinking {
            thinking,
            thinking_signature: None,
        });
    }
    if !text.is_empty() {
        content.push(ContentBlock::text(text));
    }
    if !calls.is_empty() {
        stop = StopReason::ToolUse;
    }
    content.extend(calls);
    Ok(AssistantMessage {
        content,
        api: provider.api().to_string(),
        provider: provider.id().to_string(),
        model: model.to_string(),
        usage,
        stop_reason: stop,
        timestamp: now_ms(),
        error_message: None,
    })
}

pub fn new_tool_call_id() -> String {
    format!("call_{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
}
