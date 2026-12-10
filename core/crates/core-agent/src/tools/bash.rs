//! `bash` (core) and `jobs` (capability) tools.
//!
//! Every command runs as a job (`AGT-007`). When it is in the long-running
//! catalog or passes the wait threshold, the lane is marked waiting on the job
//! and gives up its claim on the model until the job ends (`TOK-001`); the
//! tool result still arrives as an ordinary `bash` result, so the conversion
//! is transparent to the model. Durations feed the learned catalog (`TOK-002`).

use std::time::{Duration, Instant};

use async_trait::async_trait;
use core_ai::message::ToolSpec;
use core_protocol::SessionState;
use core_sched::jobs::{JobState, StartOptions};
use core_security::command::classify_command;
use core_security::permission::Action;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolOutput, schema, truncate_for_model};

/// Default upper bound for a single `bash` call.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30 * 60);

pub struct Bash;

fn format_result(snapshot: &core_sched::jobs::JobSnapshot, timed_out: bool) -> ToolOutput {
    let mut text = truncate_for_model(&snapshot.output);
    let status = match (snapshot.state, snapshot.exit_code) {
        (JobState::Exited, Some(0)) => None,
        (JobState::Exited, Some(c)) => Some(format!("Command exited with code {c}")),
        (JobState::Killed, _) if timed_out => Some("Command timed out and was killed".to_string()),
        (JobState::Killed, _) => Some("Command was killed".to_string()),
        (s, _) => Some(format!("Command ended: {s:?}")),
    };
    if let Some(s) = &status {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(s);
    }
    if text.is_empty() {
        text = "(no output)".into();
    }
    ToolOutput {
        text,
        is_error: status.is_some(),
        changed_files: true,
        untrusted: false,
    }
}

#[async_trait]
impl Tool for Bash {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "bash".into(),
            description: "Run a shell command in the workspace. Returns combined stdout and stderr. Long builds and tests are fine: they run in the background.".into(),
            parameters: schema(json!({"command": {"type": "string"}, "timeout": {"type": "integer", "description": "Seconds; default 1800."}}), &["command"]),
        }
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let Some(command) = args.get("command").and_then(Value::as_str) else {
            return ToolOutput::err("missing command");
        };
        if let Err(e) = ctx
            .permit(Action::Exec {
                command: command.into(),
            })
            .await
        {
            return ToolOutput::err(e);
        }
        let timeout = args
            .get("timeout")
            .and_then(Value::as_u64)
            .map(Duration::from_secs)
            .unwrap_or(DEFAULT_TIMEOUT);
        let known_long = ctx.catalog.lock().unwrap().matches(command);
        let opts = StartOptions {
            low_priority: known_long,
            ..Default::default()
        };
        let id = match ctx.jobs.start(command, &ctx.cwd, opts) {
            Ok(id) => id,
            Err(e) => return ToolOutput::err(e.to_string()),
        };
        let started = Instant::now();
        let first_wait = if known_long {
            Duration::ZERO
        } else {
            ctx.wait_threshold.min(timeout)
        };
        let mut snap = tokio::select! {
            s = ctx.jobs.wait(&id, Some(first_wait)) => s,
            _ = ctx.cancel.cancelled() => { let _ = ctx.jobs.kill(&id); return ToolOutput::err("cancelled"); }
        };
        let mut timed_out = false;
        if snap.as_ref().is_ok_and(|s| s.state == JobState::Running) {
            // TOK-001: the lane now waits on a job.
            ctx.emitter
                .state_changed(SessionState::WaitingOnJob, Some(format!("{id}: {command}")));
            let remaining = timeout.saturating_sub(started.elapsed());
            snap = tokio::select! {
                s = ctx.jobs.wait(&id, Some(remaining)) => s,
                _ = ctx.cancel.cancelled() => { let _ = ctx.jobs.kill(&id); return ToolOutput::err("cancelled"); }
            };
            if snap.as_ref().is_ok_and(|s| s.state == JobState::Running) {
                let _ = ctx.jobs.kill(&id);
                timed_out = true;
                snap = ctx.jobs.wait(&id, Some(Duration::from_secs(5))).await;
            }
            ctx.emitter.state_changed(SessionState::Running, None);
        }
        ctx.catalog
            .lock()
            .unwrap()
            .record(command, started.elapsed(), ctx.wait_threshold);
        let mut out = match snap {
            Ok(s) => format_result(&s, timed_out),
            Err(e) => ToolOutput::err(e.to_string()),
        };
        out.changed_files = !classify_command(command).is_read_only();
        out
    }
}

pub struct Jobs;

#[async_trait]
impl Tool for Jobs {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "jobs".into(),
            description: "Manage background processes. action: start (command), poll (id), wait (id, timeout seconds), kill (id), list.".into(),
            parameters: schema(
                json!({"action": {"type": "string", "enum": ["start", "poll", "wait", "kill", "list"]}, "command": {"type": "string"}, "id": {"type": "string"}, "timeout": {"type": "integer"}}),
                &["action"],
            ),
        }
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("");
        let id = args.get("id").and_then(Value::as_str).unwrap_or("");
        let show = |s: core_sched::jobs::JobSnapshot| {
            ToolOutput::ok(format!(
                "{} [{:?}{}] {}s: {}\n{}",
                s.id,
                s.state,
                s.exit_code
                    .map(|c| format!(", exit {c}"))
                    .unwrap_or_default(),
                s.elapsed_ms / 1000,
                s.command,
                truncate_for_model(&s.output)
            ))
        };
        match action {
            "start" => {
                let Some(command) = args.get("command").and_then(Value::as_str) else {
                    return ToolOutput::err("missing command");
                };
                if let Err(e) = ctx
                    .permit(Action::Exec {
                        command: command.into(),
                    })
                    .await
                {
                    return ToolOutput::err(e);
                }
                match ctx.jobs.start(
                    command,
                    &ctx.cwd,
                    StartOptions {
                        low_priority: true,
                        ..Default::default()
                    },
                ) {
                    Ok(id) => ToolOutput {
                        text: format!("Started {id}"),
                        changed_files: true,
                        ..Default::default()
                    },
                    Err(e) => ToolOutput::err(e.to_string()),
                }
            }
            "poll" => ctx
                .jobs
                .poll(id)
                .map(show)
                .unwrap_or_else(|e| ToolOutput::err(e.to_string())),
            "wait" => {
                let t = args
                    .get("timeout")
                    .and_then(Value::as_u64)
                    .map(Duration::from_secs)
                    .unwrap_or(DEFAULT_TIMEOUT);
                ctx.emitter
                    .state_changed(SessionState::WaitingOnJob, Some(id.to_string()));
                let r = tokio::select! {
                    s = ctx.jobs.wait(id, Some(t)) => s.map(show).unwrap_or_else(|e| ToolOutput::err(e.to_string())),
                    _ = ctx.cancel.cancelled() => ToolOutput::err("cancelled"),
                };
                ctx.emitter.state_changed(SessionState::Running, None);
                r
            }
            "kill" => ctx
                .jobs
                .kill(id)
                .map(|_| ToolOutput::ok(format!("Killed {id}")))
                .unwrap_or_else(|e| ToolOutput::err(e.to_string())),
            "list" => ToolOutput::ok(
                ctx.jobs
                    .list()
                    .into_iter()
                    .map(|s| format!("{} [{:?}] {}", s.id, s.state, s.command))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            other => ToolOutput::err(format!("unknown action '{other}'")),
        }
    }
}
