//! Prompt-based tool calling for local models without native tool support (`AGT-010`).
//!
//! The tool list is rendered into the system prompt, past tool calls and
//! results are rendered as text, and the model's output is scanned for
//! `<tool_call>{"name": ..., "arguments": {...}}</tool_call>` blocks, which are
//! turned into ordinary [`StreamEvent::ToolCall`] events. On managed llama.cpp
//! the same format can additionally be enforced with a grammar (see
//! [`tool_call_json_schema`]).

use futures::StreamExt;
use serde_json::{Value, json};

use crate::message::{
    AssistantMessage, ContentBlock, Message, StopReason, ToolSpec, UserContent, UserMessage,
    join_text,
};
use crate::provider::{ChatRequest, EventStream, ProviderError, StreamEvent, new_tool_call_id};

pub const OPEN: &str = "<tool_call>";
pub const CLOSE: &str = "</tool_call>";

/// Rewrite a request for a prompt-style model.
pub fn adapt_request(mut req: ChatRequest) -> ChatRequest {
    if req.tools.is_empty() {
        return req;
    }
    let mut block = String::from(
        "\n\n# Tools\nCall a tool by writing exactly one block per call:\n<tool_call>{\"name\": \"TOOL\", \"arguments\": {...}}</tool_call>\nThen stop and wait for the result. Available tools:\n",
    );
    for t in &req.tools {
        block.push_str(&format!(
            "- {}: {} Parameters: {}\n",
            t.name, t.description, t.parameters
        ));
    }
    req.system.push_str(&block);
    req.tools.clear();
    req.messages = req
        .messages
        .into_iter()
        .map(|m| match m {
            Message::Assistant(a) => {
                let mut text = a.text();
                for c in a.tool_calls() {
                    text.push_str(&format!(
                        "\n{OPEN}{}{CLOSE}",
                        json!({"name": c.name, "arguments": c.arguments})
                    ));
                }
                Message::Assistant(AssistantMessage {
                    content: vec![ContentBlock::text(text)],
                    ..a
                })
            }
            Message::ToolResult(t) => Message::User(UserMessage {
                content: UserContent::Text(format!(
                    "<tool_result name=\"{}\"{}>\n{}\n</tool_result>",
                    t.tool_name,
                    if t.is_error { " error=\"true\"" } else { "" },
                    join_text(&t.content)
                )),
                timestamp: t.timestamp,
            }),
            other => other,
        })
        .collect();
    req
}

/// JSON Schema for one tool call, for constrained decoding.
pub fn tool_call_json_schema(tools: &[ToolSpec]) -> Value {
    json!({
        "oneOf": tools.iter().map(|t| json!({
            "type": "object",
            "properties": { "name": { "const": t.name }, "arguments": t.parameters },
            "required": ["name", "arguments"]
        })).collect::<Vec<_>>()
    })
}

/// Incremental scanner that splits model text into prose and tool calls.
#[derive(Default)]
pub struct PromptToolParser {
    buf: String,
    in_call: bool,
    saw_call: bool,
}

impl PromptToolParser {
    pub fn push(&mut self, delta: &str) -> Vec<StreamEvent> {
        self.buf.push_str(delta);
        let mut out = Vec::new();
        loop {
            if self.in_call {
                let Some(end) = self.buf.find(CLOSE) else {
                    break;
                };
                let body: String = self.buf[..end].to_string();
                self.buf.drain(..end + CLOSE.len());
                self.in_call = false;
                out.push(parse_call(&body));
            } else if let Some(start) = self.buf.find(OPEN) {
                if start > 0 {
                    out.push(StreamEvent::TextDelta(self.buf[..start].to_string()));
                }
                self.buf.drain(..start + OPEN.len());
                self.in_call = true;
                self.saw_call = true;
            } else {
                // Emit everything except a suffix that could start "<tool_call>".
                let keep = longest_prefix_suffix(&self.buf, OPEN);
                let emit = self.buf.len() - keep;
                if emit > 0 {
                    out.push(StreamEvent::TextDelta(self.buf[..emit].to_string()));
                    self.buf.drain(..emit);
                }
                break;
            }
        }
        out.retain(|e| !matches!(e, StreamEvent::TextDelta(t) if t.is_empty()));
        out
    }

    pub fn finish(&mut self) -> Vec<StreamEvent> {
        let rest = std::mem::take(&mut self.buf);
        if self.in_call {
            // Unterminated block (model hit a stop sequence on the close tag): try anyway.
            self.in_call = false;
            return vec![parse_call(&rest)];
        }
        if rest.is_empty() {
            vec![]
        } else {
            vec![StreamEvent::TextDelta(rest)]
        }
    }

    pub fn saw_call(&self) -> bool {
        self.saw_call
    }
}

fn longest_prefix_suffix(buf: &str, pat: &str) -> usize {
    (1..pat.len().min(buf.len()) + 1)
        .rev()
        .find(|&n| buf.is_char_boundary(buf.len() - n) && pat.starts_with(&buf[buf.len() - n..]))
        .unwrap_or(0)
}

fn parse_call(body: &str) -> StreamEvent {
    let v: Value = serde_json::from_str(body.trim())
        .unwrap_or_else(|_| json!({"name": "", "arguments": {"_unparsed": body.trim()}}));
    let name = v
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut arguments = v
        .get("arguments")
        .or_else(|| v.get("parameters"))
        .cloned()
        .unwrap_or(json!({}));
    if let Value::String(s) = &arguments {
        arguments = serde_json::from_str(s).unwrap_or(json!({}));
    }
    StreamEvent::ToolCall {
        id: new_tool_call_id(),
        name,
        arguments,
    }
}

/// Wrap a provider stream so prompt-style tool calls become tool-call events.
pub fn adapt_stream(stream: EventStream) -> EventStream {
    let mut parser = PromptToolParser::default();
    let s = stream
        .map(Some)
        .chain(futures::stream::once(async { None }))
        .flat_map(move |item| {
            let events: Vec<Result<StreamEvent, ProviderError>> = match item {
                Some(Ok(StreamEvent::TextDelta(d))) => {
                    parser.push(&d).into_iter().map(Ok).collect()
                }
                Some(Ok(StreamEvent::Done { stop_reason, usage })) => {
                    let mut v: Vec<_> = parser.finish().into_iter().map(Ok).collect();
                    let stop = if parser.saw_call() {
                        StopReason::ToolUse
                    } else {
                        stop_reason
                    };
                    v.push(Ok(StreamEvent::Done {
                        stop_reason: stop,
                        usage,
                    }));
                    v
                }
                Some(other) => vec![other],
                None => parser.finish().into_iter().map(Ok).collect(),
            };
            futures::stream::iter(events)
        });
    Box::pin(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::ToolCall;

    fn run(chunks: &[&str]) -> Vec<StreamEvent> {
        let mut p = PromptToolParser::default();
        let mut out: Vec<StreamEvent> = chunks.iter().flat_map(|c| p.push(c)).collect();
        out.extend(p.finish());
        out
    }

    fn text_of(ev: &[StreamEvent]) -> String {
        ev.iter()
            .filter_map(|e| {
                if let StreamEvent::TextDelta(t) = e {
                    Some(t.as_str())
                } else {
                    None
                }
            })
            .collect()
    }

    #[test]
    fn agt_010_parses_calls_split_across_chunks() {
        let ev = run(&[
            "I'll read it. <tool",
            "_call>{\"name\": \"read\", \"argu",
            "ments\": {\"path\": \"a.rs\"}}</tool_",
            "call> done",
        ]);
        assert_eq!(text_of(&ev), "I'll read it.  done");
        let calls: Vec<_> = ev
            .iter()
            .filter_map(|e| {
                if let StreamEvent::ToolCall {
                    name, arguments, ..
                } = e
                {
                    Some((name.clone(), arguments.clone()))
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(calls, vec![("read".to_string(), json!({"path": "a.rs"}))]);
    }

    #[test]
    fn agt_010_plain_text_with_angle_brackets_passes_through() {
        let ev = run(&["if a <", "b then <tool", "s>"]);
        assert_eq!(text_of(&ev), "if a <b then <tools>");
    }

    #[test]
    fn agt_010_unterminated_call_still_parsed() {
        let ev = run(&["<tool_call>{\"name\":\"bash\",\"arguments\":{\"command\":\"ls\"}}"]);
        assert!(matches!(&ev[0], StreamEvent::ToolCall { name, .. } if name == "bash"));
    }

    #[test]
    fn agt_010_history_rendered_as_text() {
        let call = ToolCall {
            id: "c".into(),
            name: "read".into(),
            arguments: json!({"path":"x"}),
        };
        let req = ChatRequest {
            tools: vec![ToolSpec {
                name: "read".into(),
                description: "Read a file.".into(),
                parameters: json!({"type":"object"}),
            }],
            messages: vec![
                Message::Assistant(AssistantMessage {
                    content: vec![ContentBlock::ToolCall {
                        id: "c".into(),
                        name: "read".into(),
                        arguments: json!({"path":"x"}),
                    }],
                    api: String::new(),
                    provider: String::new(),
                    model: String::new(),
                    usage: Default::default(),
                    stop_reason: StopReason::ToolUse,
                    timestamp: 0,
                    error_message: None,
                }),
                Message::tool_result(&call, "contents", false),
            ],
            ..Default::default()
        };
        let r = adapt_request(req);
        assert!(r.tools.is_empty());
        assert!(r.system.contains("- read: Read a file."));
        assert!(r.messages[0].text().contains("<tool_call>"));
        assert!(
            matches!(&r.messages[1], Message::User(u) if u.content.as_text().contains("<tool_result name=\"read\">"))
        );
    }
}
