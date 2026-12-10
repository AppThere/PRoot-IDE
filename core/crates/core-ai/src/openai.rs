//! OpenAI-compatible `/v1/chat/completions` provider with SSE streaming.
//!
//! Used for LM Studio, vLLM and other `/v1` servers, and for the managed
//! llama.cpp backend: `llama-server` (single node or distributed coordinator)
//! exposes this API on loopback.

use std::collections::BTreeMap;

use async_trait::async_trait;
use futures::StreamExt;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::message::{Message, StopReason, Usage, join_text};
use crate::ollama::line_stream;
use crate::provider::{
    ChatRequest, EventStream, ModelCapabilities, Provider, ProviderError, ProviderKind,
    StreamEvent, new_tool_call_id,
};
use crate::retry::{RetryPolicy, send};

#[derive(Clone)]
pub struct OpenAiCompatProvider {
    id: String,
    base_url: String,
    api_key: Option<String>,
    kind: ProviderKind,
    client: reqwest::Client,
    retry: RetryPolicy,
}

impl OpenAiCompatProvider {
    /// `base_url` includes the version prefix, e.g. `http://127.0.0.1:8080/v1`.
    pub fn new(id: impl Into<String>, base_url: impl Into<String>, kind: ProviderKind) -> Self {
        Self {
            id: id.into(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: None,
            kind,
            client: reqwest::Client::new(),
            retry: RetryPolicy::default(),
        }
    }

    pub fn with_api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(key.into());
        self
    }

    fn req(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let mut b = self
            .client
            .request(method, format!("{}{}", self.base_url, path));
        if let Some(k) = &self.api_key {
            b = b.bearer_auth(k);
        }
        b
    }
}

pub fn to_openai_messages(system: &str, messages: &[Message]) -> Vec<Value> {
    let mut out = Vec::new();
    if !system.is_empty() {
        out.push(json!({ "role": "system", "content": system }));
    }
    for m in messages {
        match m {
            Message::User(u) => out.push(json!({ "role": "user", "content": u.content.as_text() })),
            Message::Assistant(a) => {
                let calls: Vec<Value> = a
                    .tool_calls()
                    .iter()
                    .map(|c| json!({ "id": c.id, "type": "function", "function": { "name": c.name, "arguments": c.arguments.to_string() } }))
                    .collect();
                let text = a.text();
                let mut msg = json!({ "role": "assistant", "content": if text.is_empty() && !calls.is_empty() { Value::Null } else { Value::String(text) } });
                if !calls.is_empty() {
                    msg["tool_calls"] = json!(calls);
                }
                out.push(msg);
            }
            Message::ToolResult(t) => out.push(json!({ "role": "tool", "tool_call_id": t.tool_call_id, "content": join_text(&t.content) })),
        }
    }
    out
}

#[derive(Default)]
struct PartialCall {
    id: String,
    name: String,
    args: String,
}

/// Incremental SSE decoder state.
#[derive(Default)]
pub struct SseDecoder {
    calls: BTreeMap<u64, PartialCall>,
    usage: Usage,
    finish: Option<StopReason>,
    finished: bool,
}

impl SseDecoder {
    /// Feed one SSE line; returns the events it completes.
    pub fn feed(&mut self, line: &str) -> Vec<Result<StreamEvent, ProviderError>> {
        let Some(data) = line.strip_prefix("data:") else {
            return vec![];
        };
        let data = data.trim();
        if data == "[DONE]" {
            return self.finish();
        }
        let v: Value = match serde_json::from_str(data) {
            Ok(v) => v,
            Err(e) => return vec![Err(ProviderError::Decode(format!("{e}: {data}")))],
        };
        if let Some(err) = v.get("error") {
            return vec![Err(ProviderError::Http {
                status: 500,
                body: err.to_string(),
            })];
        }
        let mut out = Vec::new();
        if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
            let input = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
            let output = u
                .get("completion_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            self.usage = Usage {
                input,
                output,
                total_tokens: input + output,
                ..Default::default()
            };
        }
        for choice in v
            .get("choices")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let delta = choice.get("delta").cloned().unwrap_or(Value::Null);
            for key in ["reasoning_content", "reasoning"] {
                if let Some(t) = delta
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    out.push(Ok(StreamEvent::ThinkingDelta(t.to_string())));
                }
            }
            if let Some(t) = delta
                .get("content")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                out.push(Ok(StreamEvent::TextDelta(t.to_string())));
            }
            for tc in delta
                .get("tool_calls")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let idx = tc.get("index").and_then(Value::as_u64).unwrap_or(0);
                let p = self.calls.entry(idx).or_default();
                if let Some(id) = tc.get("id").and_then(Value::as_str) {
                    p.id = id.to_string();
                }
                if let Some(f) = tc.get("function") {
                    if let Some(n) = f.get("name").and_then(Value::as_str) {
                        p.name.push_str(n);
                    }
                    if let Some(a) = f.get("arguments").and_then(Value::as_str) {
                        p.args.push_str(a);
                    }
                }
            }
            match choice.get("finish_reason").and_then(Value::as_str) {
                Some("length") => self.finish = Some(StopReason::Length),
                Some("tool_calls") => self.finish = Some(StopReason::ToolUse),
                Some(_) => self.finish = Some(StopReason::Stop),
                None => {}
            }
        }
        out
    }

    /// Flush pending tool calls and the final `Done`.
    pub fn finish(&mut self) -> Vec<Result<StreamEvent, ProviderError>> {
        if self.finished {
            return vec![];
        }
        self.finished = true;
        let mut out = Vec::new();
        for (_, c) in std::mem::take(&mut self.calls) {
            let arguments = if c.args.trim().is_empty() {
                json!({})
            } else {
                match serde_json::from_str(&c.args) {
                    Ok(v) => v,
                    Err(e) => {
                        out.push(Err(ProviderError::Decode(format!(
                            "tool call arguments for {}: {e}",
                            c.name
                        ))));
                        continue;
                    }
                }
            };
            out.push(Ok(StreamEvent::ToolCall {
                id: if c.id.is_empty() {
                    new_tool_call_id()
                } else {
                    c.id
                },
                name: c.name,
                arguments,
            }));
        }
        out.push(Ok(StreamEvent::Done {
            stop_reason: self.finish.unwrap_or(StopReason::Stop),
            usage: self.usage,
        }));
        out
    }
}

#[async_trait]
impl Provider for OpenAiCompatProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn kind(&self) -> ProviderKind {
        self.kind
    }

    fn api(&self) -> &str {
        "openai-completions"
    }

    async fn stream(
        &self,
        request: ChatRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, ProviderError> {
        let mut body = json!({
            "model": request.model,
            "messages": to_openai_messages(&request.system, &request.messages),
            "stream": true,
            "stream_options": { "include_usage": true },
        });
        if !request.tools.is_empty() {
            body["tools"] = json!(request.tools.iter().map(|t| json!({"type": "function", "function": {"name": t.name, "description": t.description, "parameters": t.parameters}})).collect::<Vec<_>>());
        }
        if let Some(m) = request.max_tokens {
            body["max_tokens"] = json!(m);
        }
        if let Some(t) = request.temperature {
            body["temperature"] = json!(t);
        }
        if let Some(schema) = &request.json_schema {
            body["response_format"] = json!({ "type": "json_schema", "json_schema": { "name": "output", "schema": schema, "strict": true } });
        }
        let resp = self
            .retry
            .run(&cancel, || {
                send(
                    self.req(reqwest::Method::POST, "/chat/completions")
                        .json(&body),
                )
            })
            .await?;
        let mut decoder = SseDecoder::default();
        let lines = line_stream(resp)
            .map(Some)
            .chain(futures::stream::once(async { None }));
        let stream = lines.flat_map(move |line| {
            let events = match line {
                Some(Err(e)) => vec![Err(e)],
                Some(Ok(l)) => decoder.feed(&l),
                None => decoder.finish(),
            };
            futures::stream::iter(events)
        });
        Ok(Box::pin(stream))
    }

    async fn list_models(&self) -> Result<Vec<ModelCapabilities>, ProviderError> {
        let resp = send(self.req(reqwest::Method::GET, "/models")).await?;
        let v: Value = resp
            .json()
            .await
            .map_err(|e| ProviderError::Decode(e.to_string()))?;
        Ok(v.get("data")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|m| m.get("id").and_then(Value::as_str))
                    .map(|id| ModelCapabilities {
                        id: id.to_string(),
                        tools: true,
                        ..Default::default()
                    })
                    .collect()
            })
            .unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::collect;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn streams_sse_with_fragmented_tool_calls() {
        let server = MockServer::start().await;
        let body = [
            r#"data: {"choices":[{"index":0,"delta":{"role":"assistant","content":"Let me look."}}]}"#,
            "",
            r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c1","type":"function","function":{"name":"read","arguments":"{\"pa"}}]}}]}"#,
            r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"x\"}"}}]}}]}"#,
            r#"data: {"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}"#,
            r#"data: {"choices":[],"usage":{"prompt_tokens":20,"completion_tokens":9}}"#,
            "data: [DONE]",
        ]
        .join("\n");
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&server)
            .await;
        let p = OpenAiCompatProvider::new(
            "llama-local",
            format!("{}/v1", server.uri()),
            ProviderKind::Local,
        );
        let cancel = CancellationToken::new();
        let s = p
            .stream(
                ChatRequest {
                    model: "m".into(),
                    messages: vec![Message::user("x")],
                    ..Default::default()
                },
                cancel.clone(),
            )
            .await
            .unwrap();
        let msg = collect(&p, "m", s, &mut (), &cancel).await.unwrap();
        assert_eq!(msg.text(), "Let me look.");
        let calls = msg.tool_calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "c1");
        assert_eq!(calls[0].arguments, json!({"path":"x"}));
        assert_eq!(msg.usage.output, 9);
    }
}
