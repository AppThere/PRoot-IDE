//! ARC-013: Pi-compatible RPC on stdio, so editors that drive Pi can drive
//! this Core. Commands and responses follow Pi's RPC mode (one JSON object per
//! line; responses are `{"type":"response","command",...}`); events are mapped
//! from the Core's session events. Approvals, which Pi has no RPC command for,
//! arrive as `ui_request` events and are answered with `ui_response`.
//!
//! Coverage is partial: see docs/adr/0007-pi-rpc-compatibility.md.

use core_agent::{Agent, AgentEvent};
use core_protocol::{SessionCreateParams, SessionEvent, SessionState, ToolStatus, TranscriptItem};
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio_util::codec::{FramedRead, FramedWrite, LinesCodec};

use crate::core::Core;
use crate::server::MAX_LINE;

fn response(id: &Value, command: &str, result: Result<Value, String>) -> Value {
    let mut r = json!({"type": "response", "command": command});
    if !id.is_null() {
        r["id"] = id.clone();
    }
    match result {
        Ok(data) => {
            r["success"] = json!(true);
            if !data.is_null() {
                r["data"] = data;
            }
        }
        Err(e) => {
            r["success"] = json!(false);
            r["error"] = json!(e);
        }
    }
    r
}

/// Maps a Core event to zero or more Pi events.
pub fn map_event(
    e: &AgentEvent,
    tools: &mut std::collections::HashMap<String, (String, Value)>,
) -> Vec<Value> {
    match e {
        AgentEvent::Session(SessionEvent::StateChanged(s)) => match s.state {
            SessionState::Running => vec![json!({"type": "agent_start"})],
            SessionState::Idle | SessionState::Error => {
                vec![
                    json!({"type": "agent_end"}),
                    json!({"type": "agent_settled"}),
                ]
            }
            _ => Vec::new(),
        },
        AgentEvent::Session(SessionEvent::ItemAdded(i)) => match &i.item {
            TranscriptItem::AssistantMessage(_) => {
                vec![
                    json!({"type": "message_start", "message": {"role": "assistant", "content": []}}),
                ]
            }
            TranscriptItem::ToolCall(t) => {
                tools.insert(t.id.clone(), (t.tool_name.clone(), t.arguments.clone()));
                vec![
                    json!({"type": "tool_execution_start", "toolCallId": t.id, "toolName": t.tool_name, "args": t.arguments}),
                ]
            }
            _ => Vec::new(),
        },
        AgentEvent::Session(SessionEvent::TextDelta(d)) => vec![json!({
            "type": "message_update",
            "assistantMessageEvent": {"type": "text_delta", "delta": d.delta},
        })],
        AgentEvent::Session(SessionEvent::ThinkingDelta(d)) => vec![json!({
            "type": "message_update",
            "assistantMessageEvent": {"type": "thinking_delta", "delta": d.delta},
        })],
        AgentEvent::Session(SessionEvent::ToolUpdated(t)) => match t.status {
            ToolStatus::Succeeded | ToolStatus::Failed | ToolStatus::Denied => {
                let (name, _) = tools.remove(&t.item_id).unwrap_or_default();
                vec![json!({
                    "type": "tool_execution_end",
                    "toolCallId": t.item_id,
                    "toolName": name,
                    "result": {"content": [{"type": "text", "text": t.output.clone().unwrap_or_default()}]},
                    "isError": t.status != ToolStatus::Succeeded,
                })]
            }
            _ => Vec::new(),
        },
        AgentEvent::A2ui { message, .. } => vec![json!({"type": "ui_request", "a2ui": message})],
        _ => Vec::new(),
    }
}

/// Runs Pi RPC mode on the given streams with one session rooted at `cwd`.
pub async fn run<R, W>(
    core: Core,
    cwd: String,
    model: Option<String>,
    reader: R,
    writer: W,
) -> anyhow::Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let new_session = |core: &Core| -> anyhow::Result<Agent> {
        let info = core
            .create_session(SessionCreateParams {
                cwd: cwd.clone(),
                model: model.clone(),
                permission_mode: None,
                title: None,
            })
            .map_err(|e| anyhow::anyhow!(e.message))?;
        core.session(&info.session_id)
            .ok_or_else(|| anyhow::anyhow!("session vanished"))
    };
    let mut agent = new_session(&core)?;
    let (tx, mut rx) = mpsc::channel::<Value>(1024);
    let mut sink = FramedWrite::new(writer, LinesCodec::new_with_max_length(MAX_LINE));
    let writer = tokio::spawn(async move {
        while let Some(v) = rx.recv().await {
            if sink.send(v.to_string()).await.is_err() {
                break;
            }
        }
    });
    let spawn_events = |agent: &Agent, tx: mpsc::Sender<Value>| {
        let mut events = agent.emitter().subscribe();
        tokio::spawn(async move {
            let mut tools = std::collections::HashMap::new();
            while let Ok(e) = events.recv().await {
                for v in map_event(&e, &mut tools) {
                    if tx.send(v).await.is_err() {
                        return;
                    }
                }
            }
        })
    };
    let mut forward = spawn_events(&agent, tx.clone());
    let mut lines = FramedRead::new(reader, LinesCodec::new_with_max_length(MAX_LINE));
    while let Some(Ok(line)) = lines.next().await {
        if line.trim().is_empty() {
            continue;
        }
        let cmd: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                let _ = tx
                    .send(response(&Value::Null, "parse", Err(e.to_string())))
                    .await;
                continue;
            }
        };
        let id = cmd.get("id").cloned().unwrap_or(Value::Null);
        let kind = cmd["type"].as_str().unwrap_or_default().to_string();
        let text = cmd["message"].as_str().unwrap_or_default();
        let result: Result<Value, String> = match kind.as_str() {
            "prompt" => {
                // Pi's streamingBehavior: steer or followUp while running.
                if agent.is_running() && cmd["streamingBehavior"] == "steer" {
                    agent.steer(text);
                } else {
                    agent.prompt(text);
                }
                Ok(Value::Null)
            }
            "steer" => {
                agent.steer(text);
                Ok(Value::Null)
            }
            "follow_up" => {
                agent.follow_up(text);
                Ok(Value::Null)
            }
            "abort" => {
                agent.abort();
                Ok(Value::Null)
            }
            "get_state" => {
                let info = agent.info();
                Ok(json!({
                    "model": {"id": info.model},
                    "isStreaming": agent.is_running(),
                    "sessionFile": info.session_file,
                    "sessionId": info.session_id,
                    "messageCount": agent.snapshot().items.len(),
                }))
            }
            "new_session" => match new_session(&core) {
                Ok(a) => {
                    agent.abort();
                    forward.abort();
                    agent = a;
                    forward = spawn_events(&agent, tx.clone());
                    Ok(json!({"cancelled": false}))
                }
                Err(e) => Err(e.to_string()),
            },
            "ui_response" => {
                let surface = cmd["surfaceId"].as_str().unwrap_or_default();
                let action = cmd["action"].as_str().unwrap_or_default();
                if agent.answer(
                    surface,
                    action,
                    cmd.get("context").cloned().unwrap_or(json!({})),
                ) {
                    Ok(Value::Null)
                } else {
                    Err(format!("no open surface {surface}"))
                }
            }
            other => Err(format!("unsupported command {other}")),
        };
        if tx.send(response(&id, &kind, result)).await.is_err() {
            break;
        }
    }
    // stdin closed: let the current turn finish, as Pi does.
    agent.wait_idle().await;
    forward.abort();
    drop(tx);
    let _ = writer.await;
    Ok(())
}
