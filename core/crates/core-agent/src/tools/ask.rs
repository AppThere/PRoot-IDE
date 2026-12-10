//! `ask` capability: structured questions as A2UI surfaces (`A2U-001`, `A2U-002`).

use std::sync::Arc;

use async_trait::async_trait;
use core_a2ui::helpers::{self, ChoiceArgs, FormArgs};
use core_ai::message::ToolSpec;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolOutput, schema};

pub fn tools() -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(AskChoice),
        Arc::new(AskConfirm),
        Arc::new(AskForm),
        Arc::new(AskApprove),
        Arc::new(AskSurface),
    ]
}

fn answer_text(a: &core_a2ui::Answer) -> String {
    if a.action == "cancel" {
        return "The user skipped the question.".into();
    }
    json!({"action": a.action, "values": a.context}).to_string()
}

async fn ask(
    ctx: &ToolContext,
    prefix: &str,
    build: impl FnOnce(&str) -> Vec<Value>,
) -> ToolOutput {
    let id = ctx.interaction.next_surface_id(prefix);
    let msgs = build(&id);
    match ctx.interaction.ask(&id, msgs, &ctx.cancel).await {
        Ok(a) => ToolOutput::ok(answer_text(&a)),
        Err(e) => ToolOutput::err(e.to_string()),
    }
}

pub struct AskChoice;

#[async_trait]
impl Tool for AskChoice {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "ask_choice".into(),
            description: "Ask the user to pick from options. Mark your recommendation; set allowFreeText for open questions.".into(),
            parameters: schema(
                json!({
                    "question": {"type": "string"},
                    "options": {"type": "array", "items": {"type": "object", "properties": {"label": {"type": "string"}, "value": {"type": "string"}, "description": {"type": "string"}}, "required": ["label", "value"]}},
                    "recommended": {"type": "string"},
                    "multiple": {"type": "boolean"},
                    "allowFreeText": {"type": "boolean"}
                }),
                &["question", "options"],
            ),
        }
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let parsed: ChoiceArgs = match serde_json::from_value(args) {
            Ok(a) => a,
            Err(e) => return ToolOutput::err(format!("invalid arguments: {e}")),
        };
        ask(ctx, "choice", |id| helpers::choice(id, &parsed)).await
    }
}

pub struct AskConfirm;

#[async_trait]
impl Tool for AskConfirm {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "ask_confirm".into(),
            description: "Ask the user a yes/no question.".into(),
            parameters: schema(json!({"question": {"type": "string"}}), &["question"]),
        }
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let Some(q) = args.get("question").and_then(Value::as_str) else {
            return ToolOutput::err("missing question");
        };
        ask(ctx, "confirm", |id| helpers::confirm(id, q, None, None)).await
    }
}

pub struct AskForm;

#[async_trait]
impl Tool for AskForm {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "ask_form".into(),
            description: "Collect several values from the user with a form. Field kind: text, number, checkbox or date.".into(),
            parameters: schema(
                json!({
                    "title": {"type": "string"},
                    "fields": {"type": "array", "items": {"type": "object", "properties": {"id": {"type": "string"}, "label": {"type": "string"}, "kind": {"type": "string"}, "required": {"type": "boolean"}}, "required": ["id", "label"]}}
                }),
                &["title", "fields"],
            ),
        }
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let parsed: FormArgs = match serde_json::from_value(args) {
            Ok(a) => a,
            Err(e) => return ToolOutput::err(format!("invalid arguments: {e}")),
        };
        ask(ctx, "form", |id| helpers::form(id, &parsed)).await
    }
}

pub struct AskApprove;

#[async_trait]
impl Tool for AskApprove {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "ask_approve".into(),
            description: "Ask the user to approve a plan or action before you proceed.".into(),
            parameters: schema(
                json!({"title": {"type": "string"}, "detail": {"type": "string"}}),
                &["title", "detail"],
            ),
        }
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Approve?");
        let detail = args.get("detail").and_then(Value::as_str).unwrap_or("");
        ask(ctx, "approve", |id| {
            helpers::approve_action(id, title, detail)
        })
        .await
    }
}

/// Raw A2UI for capable models (`A2U-002`): validated, errors returned as tool errors.
pub struct AskSurface;

#[async_trait]
impl Tool for AskSurface {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "ask_surface".into(),
            description: "Send raw A2UI v1.0 messages (createSurface, updateComponents, updateDataModel) for one surface and wait for the user's action.".into(),
            parameters: schema(json!({"surfaceId": {"type": "string"}, "messages": {"type": "array", "items": {"type": "object"}}}), &["surfaceId", "messages"]),
        }
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let Some(sid) = args.get("surfaceId").and_then(Value::as_str) else {
            return ToolOutput::err("missing surfaceId");
        };
        let Some(msgs) = args.get("messages").and_then(Value::as_array).cloned() else {
            return ToolOutput::err("missing messages");
        };
        match ctx.interaction.ask(sid, msgs, &ctx.cancel).await {
            Ok(a) => ToolOutput::ok(answer_text(&a)),
            Err(e) => ToolOutput::err(format!("{e}. Fix the messages and call ask_surface again.")),
        }
    }
}
