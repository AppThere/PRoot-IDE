//! Context compaction (`AGT-004`).
//!
//! Runs automatically when the estimated context passes a fill level (default
//! 80% of the model's window) and on demand. Older messages are summarized by
//! the `fast` role (falling back to `coder`), recent ones are kept verbatim,
//! and a Pi-compatible `compaction` entry records the cut. The strategy is a
//! trait so extensions can replace it.

use async_trait::async_trait;
use core_ai::message::Message;
use core_ai::provider::{ChatRequest, collect};
use core_ai::router::{Role, Router};
use core_ai::tokens::{estimate_messages, estimate_tokens};
use tokio_util::sync::CancellationToken;

pub const DEFAULT_THRESHOLD: f32 = 0.8;

/// What to summarize and where the kept part starts.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// Index into the context messages of the first kept message.
    pub keep_from: usize,
    pub tokens_before: u64,
}

#[async_trait]
pub trait Compactor: Send + Sync {
    /// Choose the cut. `None` means nothing worth compacting.
    fn plan(&self, messages: &[Message], entry_ids: &[Option<String>], window: u32)
    -> Option<Plan>;
    async fn summarize(
        &self,
        older: &[Message],
        router: &Router,
        cancel: &CancellationToken,
    ) -> Result<String, String>;
}

pub struct DefaultCompactor {
    /// Share of the window kept verbatim.
    pub keep_share: f32,
}

impl Default for DefaultCompactor {
    fn default() -> Self {
        Self { keep_share: 0.25 }
    }
}

pub fn should_compact(messages: &[Message], window: u32, threshold: f32) -> bool {
    estimate_messages(messages) as f32 > window as f32 * threshold
}

fn render(m: &Message) -> String {
    let text: String = m.text().chars().take(4000).collect();
    match m {
        Message::User(_) => format!("User: {text}"),
        Message::Assistant(_) => format!("Assistant: {text}"),
        Message::ToolResult(t) => format!(
            "Tool result ({}){}: {text}",
            t.tool_name,
            if t.is_error { " [error]" } else { "" }
        ),
    }
}

#[async_trait]
impl Compactor for DefaultCompactor {
    fn plan(
        &self,
        messages: &[Message],
        entry_ids: &[Option<String>],
        window: u32,
    ) -> Option<Plan> {
        let budget = (window as f32 * self.keep_share) as usize;
        let mut kept = 0;
        let mut keep_from = messages.len();
        for i in (0..messages.len()).rev() {
            kept += estimate_tokens(&messages[i].text()) + 4;
            if kept > budget {
                break;
            }
            keep_from = i;
        }
        // Start the kept part at a user message with a real entry, so no tool
        // result is separated from its call.
        while keep_from < messages.len()
            && !(matches!(messages[keep_from], Message::User(_)) && entry_ids[keep_from].is_some())
        {
            keep_from += 1;
        }
        if keep_from == 0 || keep_from >= messages.len() {
            // Fall back to keeping only the last user turn.
            keep_from = (0..messages.len())
                .rev()
                .find(|&i| matches!(messages[i], Message::User(_)) && entry_ids[i].is_some())?;
            if keep_from == 0 {
                return None;
            }
        }
        Some(Plan {
            keep_from,
            tokens_before: estimate_messages(messages) as u64,
        })
    }

    async fn summarize(
        &self,
        older: &[Message],
        router: &Router,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        let transcript: Vec<String> = older.iter().map(render).collect();
        let req = ChatRequest {
            system: "You summarize coding sessions so the work can continue. Keep: the user's goals and constraints, decisions made, files changed and why, commands run and their results, open problems and next steps. Be specific about names and paths. Plain text, no preamble.".into(),
            messages: vec![Message::user(format!("Summarize this session:\n\n{}", transcript.join("\n\n")))],
            max_tokens: Some(2048),
            ..Default::default()
        };
        let role = if router.candidates(Role::Fast).is_empty() {
            Role::Coder
        } else {
            Role::Fast
        };
        let (stream, sel) = router
            .stream(role, req, cancel.clone())
            .await
            .map_err(|e| e.to_string())?;
        let msg = collect(
            sel.provider.as_ref(),
            &sel.model.model,
            stream,
            &mut (),
            cancel,
        )
        .await
        .map_err(|e| e.to_string())?;
        let s = msg.text();
        if s.trim().is_empty() {
            Err("empty summary".into())
        } else {
            Ok(s)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agt_004_plan_keeps_recent_turns_and_cuts_at_user_messages() {
        let mut msgs = Vec::new();
        let mut ids = Vec::new();
        for i in 0..20 {
            msgs.push(Message::user(format!("question {i} {}", "x".repeat(400))));
            ids.push(Some(format!("u{i}")));
            let call = core_ai::message::ToolCall {
                id: format!("c{i}"),
                name: "read".into(),
                arguments: serde_json::json!({}),
            };
            msgs.push(Message::tool_result(&call, "y".repeat(400), false));
            ids.push(Some(format!("t{i}")));
        }
        assert!(should_compact(&msgs, 4000, 0.8));
        let plan = DefaultCompactor::default().plan(&msgs, &ids, 4000).unwrap();
        assert!(plan.keep_from > 0 && plan.keep_from < msgs.len());
        assert!(matches!(msgs[plan.keep_from], Message::User(_)));
        assert!(!should_compact(&msgs[plan.keep_from..], 4000, 0.8));
    }

    #[test]
    fn agt_004_nothing_to_compact_for_one_turn() {
        let msgs = vec![Message::user("only")];
        assert_eq!(
            DefaultCompactor::default().plan(&msgs, &[Some("u".into())], 100),
            None
        );
    }
}
