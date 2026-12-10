//! Ollama provider: localhost, LAN instances and Ollama cloud (section 6.1).
//!
//! * Local or LAN: `http://<host>:11434`, no auth.
//! * Cloud, direct: `https://ollama.com` with `Authorization: Bearer <key>`.
//!
//! Uses the native `/api/chat` endpoint with NDJSON streaming, `/api/tags` to
//! list models and `/api/show` for capabilities (`PRV-002`).

use async_trait::async_trait;
use futures::StreamExt;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::message::{ContentBlock, Message, StopReason, Usage};
use crate::provider::{
    ChatRequest, EventStream, ModelCapabilities, Provider, ProviderError, ProviderKind,
    StreamEvent, new_tool_call_id,
};
use crate::retry::{RetryPolicy, send};

pub const OLLAMA_CLOUD_URL: &str = "https://ollama.com";
pub const OLLAMA_LOCAL_URL: &str = "http://127.0.0.1:11434";

#[derive(Clone)]
pub struct OllamaProvider {
    id: String,
    base_url: String,
    api_key: Option<String>,
    kind: ProviderKind,
    client: reqwest::Client,
    retry: RetryPolicy,
}

impl OllamaProvider {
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

    pub fn cloud(api_key: impl Into<String>) -> Self {
        Self::new("ollama-cloud", OLLAMA_CLOUD_URL, ProviderKind::Cloud).with_api_key(api_key)
    }

    pub fn with_api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(key.into());
        self
    }

    pub fn with_retry(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    fn post(&self, path: &str) -> reqwest::RequestBuilder {
        let mut b = self.client.post(format!("{}{}", self.base_url, path));
        if let Some(k) = &self.api_key {
            b = b.bearer_auth(k);
        }
        b
    }

    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        let mut b = self.client.get(format!("{}{}", self.base_url, path));
        if let Some(k) = &self.api_key {
            b = b.bearer_auth(k);
        }
        b
    }

    /// `/api/show` for one model.
    pub async fn show(&self, model: &str) -> Result<ModelCapabilities, ProviderError> {
        let resp = send(self.post("/api/show").json(&json!({ "model": model }))).await?;
        let v: Value = resp
            .json()
            .await
            .map_err(|e| ProviderError::Decode(e.to_string()))?;
        Ok(capabilities_from_show(model, &v))
    }
}

/// Map an `/api/show` response to capabilities (`PRV-002`).
pub fn capabilities_from_show(model: &str, v: &Value) -> ModelCapabilities {
    let caps: Vec<&str> = v
        .get("capabilities")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let context_length = v
        .get("model_info")
        .and_then(Value::as_object)
        .and_then(|info| {
            info.iter()
                .find(|(k, _)| k.ends_with(".context_length"))
                .and_then(|(_, v)| v.as_u64())
        });
    ModelCapabilities {
        id: model.to_string(),
        context_length,
        tools: caps.contains(&"tools"),
        vision: caps.contains(&"vision"),
        thinking: caps.contains(&"thinking"),
        fim: caps.contains(&"insert"),
        embedding: caps.contains(&"embedding"),
    }
}

/// Convert Pi-style messages to Ollama chat messages.
pub fn to_ollama_messages(system: &str, messages: &[Message]) -> Vec<Value> {
    let mut out = Vec::new();
    if !system.is_empty() {
        out.push(json!({ "role": "system", "content": system }));
    }
    for m in messages {
        match m {
            Message::User(u) => {
                let mut msg = json!({ "role": "user", "content": u.content.as_text() });
                if let crate::message::UserContent::Blocks(blocks) = &u.content {
                    let images: Vec<&str> = blocks
                        .iter()
                        .filter_map(|b| match b {
                            ContentBlock::Image { data, .. } => Some(data.as_str()),
                            _ => None,
                        })
                        .collect();
                    if !images.is_empty() {
                        msg["images"] = json!(images);
                    }
                }
                out.push(msg);
            }
            Message::Assistant(a) => {
                let calls: Vec<Value> = a
                    .tool_calls()
                    .iter()
                    .map(|c| json!({ "function": { "name": c.name, "arguments": c.arguments } }))
                    .collect();
                let mut msg = json!({ "role": "assistant", "content": a.text() });
                if !calls.is_empty() {
                    msg["tool_calls"] = json!(calls);
                }
                out.push(msg);
            }
            Message::ToolResult(t) => {
                out.push(json!({ "role": "tool", "content": crate::message::join_text(&t.content), "tool_name": t.tool_name }));
            }
        }
    }
    out
}

pub(crate) fn line_stream(
    resp: reqwest::Response,
) -> impl futures::Stream<Item = Result<String, ProviderError>> + Send {
    let mut buf: Vec<u8> = Vec::new();
    let bytes = resp.bytes_stream();
    futures::stream::unfold(
        (bytes, buf.split_off(0), false),
        |(mut bytes, mut buf, mut done)| async move {
            loop {
                if let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                    let line: Vec<u8> = buf.drain(..=pos).collect();
                    let s = String::from_utf8_lossy(&line)
                        .trim_end_matches(['\r', '\n'])
                        .to_string();
                    return Some((Ok(s), (bytes, buf, done)));
                }
                if done {
                    if buf.is_empty() {
                        return None;
                    }
                    let s = String::from_utf8_lossy(&buf).to_string();
                    buf.clear();
                    return Some((Ok(s), (bytes, buf, done)));
                }
                match bytes.next().await {
                    Some(Ok(chunk)) => buf.extend_from_slice(&chunk),
                    Some(Err(e)) => {
                        return Some((
                            Err(ProviderError::Network(e.to_string())),
                            (bytes, buf, true),
                        ));
                    }
                    None => done = true,
                }
            }
        },
    )
}

#[async_trait]
impl Provider for OllamaProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn kind(&self) -> ProviderKind {
        self.kind
    }

    fn api(&self) -> &str {
        "ollama-chat"
    }

    async fn stream(
        &self,
        request: ChatRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, ProviderError> {
        let mut body = json!({
            "model": request.model,
            "messages": to_ollama_messages(&request.system, &request.messages),
            "stream": true,
        });
        if !request.tools.is_empty() {
            body["tools"] = json!(request.tools.iter().map(|t| json!({"type": "function", "function": {"name": t.name, "description": t.description, "parameters": t.parameters}})).collect::<Vec<_>>());
        }
        let mut options = serde_json::Map::new();
        if let Some(n) = request.context_window {
            options.insert("num_ctx".into(), json!(n));
        }
        if let Some(t) = request.temperature {
            options.insert("temperature".into(), json!(t));
        }
        if let Some(m) = request.max_tokens {
            options.insert("num_predict".into(), json!(m));
        }
        if !options.is_empty() {
            body["options"] = Value::Object(options);
        }
        if let Some(schema) = &request.json_schema {
            // Ollama cloud models do not honour this (PRV-003); callers validate and retry.
            body["format"] = schema.clone();
        }
        let resp = self
            .retry
            .run(&cancel, || send(self.post("/api/chat").json(&body)))
            .await?;
        let stream = line_stream(resp).flat_map(|line| {
            let events: Vec<Result<StreamEvent, ProviderError>> = match line {
                Err(e) => vec![Err(e)],
                Ok(l) if l.trim().is_empty() => vec![],
                Ok(l) => parse_chat_line(&l),
            };
            futures::stream::iter(events)
        });
        Ok(Box::pin(stream))
    }

    async fn list_models(&self) -> Result<Vec<ModelCapabilities>, ProviderError> {
        let resp = send(self.get("/api/tags")).await?;
        let v: Value = resp
            .json()
            .await
            .map_err(|e| ProviderError::Decode(e.to_string()))?;
        let names: Vec<String> = v
            .get("models")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|m| m.get("name").and_then(Value::as_str).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let mut out = Vec::new();
        for n in names {
            out.push(self.show(&n).await.unwrap_or(ModelCapabilities {
                id: n,
                ..Default::default()
            }));
        }
        Ok(out)
    }
}

/// Parse one NDJSON line of an `/api/chat` stream.
pub fn parse_chat_line(line: &str) -> Vec<Result<StreamEvent, ProviderError>> {
    let v: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return vec![Err(ProviderError::Decode(format!("{e}: {line}")))],
    };
    if let Some(err) = v.get("error").and_then(Value::as_str) {
        return vec![Err(ProviderError::Http {
            status: 500,
            body: err.to_string(),
        })];
    }
    let mut out = Vec::new();
    if let Some(msg) = v.get("message") {
        if let Some(t) = msg
            .get("thinking")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            out.push(Ok(StreamEvent::ThinkingDelta(t.to_string())));
        }
        if let Some(c) = msg
            .get("content")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            out.push(Ok(StreamEvent::TextDelta(c.to_string())));
        }
        for call in msg
            .get("tool_calls")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let f = call.get("function").cloned().unwrap_or(Value::Null);
            let name = f
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let mut arguments = f.get("arguments").cloned().unwrap_or(json!({}));
            if let Value::String(s) = &arguments {
                arguments = serde_json::from_str(s).unwrap_or(json!({}));
            }
            let id = call
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(new_tool_call_id);
            out.push(Ok(StreamEvent::ToolCall {
                id,
                name,
                arguments,
            }));
        }
    }
    if v.get("done").and_then(Value::as_bool) == Some(true) {
        let stop_reason = match v.get("done_reason").and_then(Value::as_str) {
            Some("length") => StopReason::Length,
            _ => StopReason::Stop,
        };
        let input = v
            .get("prompt_eval_count")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let output = v.get("eval_count").and_then(Value::as_u64).unwrap_or(0);
        out.push(Ok(StreamEvent::Done {
            stop_reason,
            usage: Usage {
                input,
                output,
                total_tokens: input + output,
                ..Default::default()
            },
        }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::ToolSpec;
    use crate::provider::collect;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn streams_text_tool_calls_and_usage() {
        let server = MockServer::start().await;
        let body = [
            r#"{"model":"m","message":{"role":"assistant","content":"","thinking":"plan"},"done":false}"#,
            r#"{"model":"m","message":{"role":"assistant","content":"Hel"},"done":false}"#,
            r#"{"model":"m","message":{"role":"assistant","content":"lo"},"done":false}"#,
            r#"{"model":"m","message":{"role":"assistant","content":"","tool_calls":[{"function":{"name":"read","arguments":{"path":"a.rs"}}}]},"done":false}"#,
            r#"{"model":"m","message":{"role":"assistant","content":""},"done":true,"done_reason":"stop","prompt_eval_count":12,"eval_count":7}"#,
        ]
        .join("\n");
        Mock::given(method("POST"))
            .and(path("/api/chat"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&server)
            .await;
        let p = OllamaProvider::new("ollama-local", server.uri(), ProviderKind::Local);
        let req = ChatRequest {
            model: "m".into(),
            system: "sys".into(),
            messages: vec![Message::user("hi")],
            tools: vec![ToolSpec {
                name: "read".into(),
                description: "Read".into(),
                parameters: json!({"type":"object"}),
            }],
            ..Default::default()
        };
        let cancel = CancellationToken::new();
        let stream = p.stream(req, cancel.clone()).await.unwrap();
        let msg = collect(&p, "m", stream, &mut (), &cancel).await.unwrap();
        assert_eq!(msg.text(), "Hello");
        assert_eq!(msg.stop_reason, StopReason::ToolUse);
        assert_eq!(msg.tool_calls()[0].arguments["path"], "a.rs");
        assert_eq!(msg.usage.input, 12);
        assert!(matches!(msg.content[0], ContentBlock::Thinking { .. }));

        let reqs = server.received_requests().await.unwrap();
        let sent: Value = serde_json::from_slice(&reqs[0].body).unwrap();
        assert_eq!(sent["messages"][0]["role"], "system");
        assert_eq!(sent["tools"][0]["function"]["name"], "read");
    }

    #[tokio::test]
    async fn prv_006_cloud_sends_bearer_and_retries_429() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/chat"))
            .and(header("authorization", "Bearer k1"))
            .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "0"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/chat"))
            .and(header("authorization", "Bearer k1"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(r#"{"message":{"content":"ok"},"done":true}"#),
            )
            .mount(&server)
            .await;
        let p = OllamaProvider::new("ollama-cloud", server.uri(), ProviderKind::Cloud)
            .with_api_key("k1");
        let cancel = CancellationToken::new();
        let s = p
            .stream(
                ChatRequest {
                    model: "gpt-oss:120b".into(),
                    ..Default::default()
                },
                cancel.clone(),
            )
            .await
            .unwrap();
        let msg = collect(&p, "m", s, &mut (), &cancel).await.unwrap();
        assert_eq!(msg.text(), "ok");
    }

    #[test]
    fn prv_002_capabilities_from_show() {
        let v = json!({"capabilities":["completion","tools","thinking"],"model_info":{"qwen3.context_length":40960}});
        let c = capabilities_from_show("qwen3:8b", &v);
        assert!(c.tools && c.thinking && !c.vision);
        assert_eq!(c.context_length, Some(40960));
    }
}
