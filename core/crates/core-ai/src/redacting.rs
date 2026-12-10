//! Secret redaction for requests to cloud providers (`SEC-021`).

use core_security::redact::{Finding, redact_secrets};

use crate::message::{ContentBlock, Message, UserContent};
use crate::provider::ChatRequest;

fn redact_str(s: &mut String, findings: &mut Vec<Finding>) {
    let r = redact_secrets(s);
    if r.changed() {
        *s = r.text;
        for f in r.findings {
            match findings.iter_mut().find(|x| x.kind == f.kind) {
                Some(x) => x.count += f.count,
                None => findings.push(f),
            }
        }
    }
}

fn redact_blocks(blocks: &mut [ContentBlock], findings: &mut Vec<Finding>) {
    for b in blocks {
        match b {
            ContentBlock::Text { text, .. } => redact_str(text, findings),
            ContentBlock::Thinking { thinking, .. } => redact_str(thinking, findings),
            ContentBlock::ToolCall { arguments, .. } => {
                let mut s = arguments.to_string();
                let before = findings.len();
                redact_str(&mut s, findings);
                if findings.len() != before {
                    *arguments = serde_json::from_str(&s).unwrap_or(serde_json::Value::String(s));
                }
            }
            ContentBlock::Image { .. } => {}
        }
    }
}

/// Redact the system prompt and every message. Returns what was removed (by kind).
pub fn redact_request(mut req: ChatRequest) -> (ChatRequest, Vec<Finding>) {
    let mut findings = Vec::new();
    redact_str(&mut req.system, &mut findings);
    for m in &mut req.messages {
        match m {
            Message::User(u) => match &mut u.content {
                UserContent::Text(t) => redact_str(t, &mut findings),
                UserContent::Blocks(b) => redact_blocks(b, &mut findings),
            },
            Message::Assistant(a) => redact_blocks(&mut a.content, &mut findings),
            Message::ToolResult(t) => redact_blocks(&mut t.content, &mut findings),
        }
    }
    (req, findings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::ToolCall;

    #[test]
    fn sec_021_tool_output_redacted() {
        let call = ToolCall {
            id: "1".into(),
            name: "read".into(),
            arguments: serde_json::json!({"path": ".env"}),
        };
        let req = ChatRequest {
            messages: vec![Message::tool_result(
                &call,
                "API_TOKEN=abcdef123456\nDEBUG=1",
                false,
            )],
            ..Default::default()
        };
        let (r, f) = redact_request(req);
        assert!(!r.messages[0].text().contains("abcdef123456"));
        assert!(r.messages[0].text().contains("DEBUG=1"));
        assert_eq!(f[0].kind, "assigned_secret");
    }
}
