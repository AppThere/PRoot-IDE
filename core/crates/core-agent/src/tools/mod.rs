//! Tools and capabilities (`AGT-001`).
//!
//! The default schema holds only `read`, `write`, `edit` and `bash`, as in Pi.
//! Everything else is a capability enabled per profile or by a skill's
//! `requires` field, so small local models are not flooded with definitions.

pub mod ask;
pub mod bash;
pub mod fs;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use core_ai::message::ToolSpec;
use core_ide::files::LiveFiles;
use core_protocol::ToolStatus;
use core_sched::catalog::LongRunningCatalog;
use core_sched::jobs::JobRunner;
use core_sched::shell::ShellKind;
use core_security::command::classify_command;
use core_security::permission::{Action, Decision, PermissionPolicy, PolicyContext, is_inside};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::events::Emitter;
use crate::interact::Interaction;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolOutput {
    pub text: String,
    pub is_error: bool,
    /// Output contains content from outside the user's own messages (`SEC-020`).
    pub untrusted: bool,
    /// The tool may have changed files (drives checkpoints, `EDT-003`).
    pub changed_files: bool,
}

impl ToolOutput {
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Default::default()
        }
    }

    pub fn err(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
            ..Default::default()
        }
    }
}

pub struct ToolContext {
    pub cwd: PathBuf,
    pub session_id: String,
    /// Transcript item of this call, for status updates.
    pub item_id: String,
    pub files: LiveFiles,
    pub jobs: JobRunner,
    pub shell: ShellKind,
    pub cancel: CancellationToken,
    pub interaction: Arc<Interaction>,
    pub emitter: Emitter,
    pub permissions: Arc<Mutex<PermissionPolicy>>,
    pub policy_ctx: PolicyContext,
    pub catalog: Arc<Mutex<LongRunningCatalog>>,
    pub wait_threshold: Duration,
}

impl ToolContext {
    /// Resolve a path argument against the workspace (`~` expands to home).
    pub fn resolve(&self, path: &str) -> PathBuf {
        let p = if let Some(rest) = path.strip_prefix("~/") {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default()
                .join(rest)
        } else {
            PathBuf::from(path)
        };
        if p.is_absolute() { p } else { self.cwd.join(p) }
    }

    /// Check an action against the policy, asking the user when needed.
    pub async fn permit(&self, action: Action) -> Result<(), String> {
        let decision = self
            .permissions
            .lock()
            .unwrap()
            .decide(&action, &self.policy_ctx);
        match decision {
            Decision::Allow => Ok(()),
            Decision::Deny => {
                let mode = self.permissions.lock().unwrap().mode;
                Err(format!(
                    "Denied by the permission policy ({mode:?} mode): {}",
                    describe(&action)
                ))
            }
            Decision::Ask => {
                self.emitter
                    .tool_status(&self.item_id, ToolStatus::PendingApproval, None);
                let sid = self.interaction.next_surface_id("approve");
                let msgs = match &action {
                    Action::Exec { command } => {
                        let risk = classify_command(command).risk();
                        let risk = serde_json::to_value(risk)
                            .ok()
                            .and_then(|v| v.as_str().map(str::to_string))
                            .unwrap_or_default();
                        core_a2ui::helpers::approve_command(
                            &sid,
                            command,
                            &self.cwd.to_string_lossy(),
                            &risk,
                            None,
                        )
                    }
                    other => core_a2ui::helpers::approve_action(
                        &sid,
                        "Allow this action?",
                        &describe(other),
                    ),
                };
                let answer = self
                    .interaction
                    .ask(&sid, msgs, &self.cancel)
                    .await
                    .map_err(|e| e.to_string())?;
                if answer.action == "approve" {
                    if let Action::Exec { command } = &action {
                        if answer.context.get("always").and_then(Value::as_bool) == Some(true) {
                            self.permissions.lock().unwrap().always_allow(command);
                        }
                    }
                    self.emitter
                        .tool_status(&self.item_id, ToolStatus::Running, None);
                    Ok(())
                } else {
                    Err(format!("The user denied: {}", describe(&action)))
                }
            }
        }
    }

    pub fn inside_workspace(&self, p: &Path) -> bool {
        is_inside(&self.policy_ctx.workspace, p)
    }
}

fn describe(a: &Action) -> String {
    match a {
        Action::WriteFile { path } => format!("write {}", path.display()),
        Action::ReadFile { path } => format!("read {}", path.display()),
        Action::Exec { command } => format!("run `{command}`"),
        Action::Network { host } => format!("connect to {host}"),
    }
}

#[async_trait]
pub trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput;
}

/// Opt-in tool groups (`AGT-001`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Grep,
    Find,
    Ls,
    Jobs,
    Ask,
    Todo,
    Lsp,
    Forge,
}

impl Capability {
    pub fn parse(s: &str) -> Option<Self> {
        serde_json::from_value(Value::String(s.trim().to_ascii_lowercase())).ok()
    }
}

pub struct ToolRegistry {
    core: Vec<Arc<dyn Tool>>,
    optional: BTreeMap<Capability, Vec<Arc<dyn Tool>>>,
    enabled: BTreeSet<Capability>,
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolRegistry {
    pub fn new() -> Self {
        let mut optional: BTreeMap<Capability, Vec<Arc<dyn Tool>>> = BTreeMap::new();
        optional.insert(Capability::Grep, vec![Arc::new(fs::Grep)]);
        optional.insert(Capability::Find, vec![Arc::new(fs::Find)]);
        optional.insert(Capability::Ls, vec![Arc::new(fs::Ls)]);
        optional.insert(Capability::Jobs, vec![Arc::new(bash::Jobs)]);
        optional.insert(Capability::Ask, ask::tools());
        Self {
            core: vec![
                Arc::new(fs::Read),
                Arc::new(fs::Write),
                Arc::new(fs::Edit),
                Arc::new(bash::Bash),
            ],
            optional,
            enabled: BTreeSet::new(),
        }
    }

    /// Enable a capability. Returns false for capabilities with no tools yet.
    pub fn enable(&mut self, cap: Capability) -> bool {
        if self.optional.contains_key(&cap) {
            self.enabled.insert(cap);
            true
        } else {
            false
        }
    }

    pub fn enabled(&self) -> &BTreeSet<Capability> {
        &self.enabled
    }

    fn active(&self) -> impl Iterator<Item = &Arc<dyn Tool>> {
        self.core.iter().chain(
            self.enabled
                .iter()
                .flat_map(|c| self.optional.get(c).into_iter().flatten()),
        )
    }

    pub fn specs(&self) -> Vec<ToolSpec> {
        self.active().map(|t| t.spec()).collect()
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.active().find(|t| t.spec().name == name).cloned()
    }
}

/// Shorthand for building JSON Schemas.
pub(crate) fn schema(props: Value, required: &[&str]) -> Value {
    serde_json::json!({"type": "object", "properties": props, "required": required})
}

/// Model-facing output is capped; long output keeps its tail, where errors usually are.
pub const MAX_OUTPUT_CHARS: usize = 30_000;

pub fn truncate_for_model(s: &str) -> String {
    let n = s.chars().count();
    if n <= MAX_OUTPUT_CHARS {
        return s.to_string();
    }
    let tail: String = s.chars().skip(n - MAX_OUTPUT_CHARS).collect();
    format!("[output truncated: showing the last {MAX_OUTPUT_CHARS} of {n} characters]\n{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agt_001_default_schema_has_only_four_tools() {
        let mut r = ToolRegistry::new();
        let names: Vec<String> = r.specs().into_iter().map(|s| s.name).collect();
        assert_eq!(names, vec!["read", "write", "edit", "bash"]);
        assert!(r.enable(Capability::Grep));
        assert!(r.enable(Capability::parse("jobs").unwrap()));
        assert!(!r.enable(Capability::Lsp), "no LSP tools yet");
        let names: Vec<String> = r.specs().into_iter().map(|s| s.name).collect();
        assert_eq!(names, vec!["read", "write", "edit", "bash", "grep", "jobs"]);
        assert!(r.get("grep").is_some());
        assert!(r.get("ask_choice").is_none());
    }

    #[test]
    fn tool_names_are_portable_function_names() {
        let mut r = ToolRegistry::new();
        for c in [
            Capability::Grep,
            Capability::Find,
            Capability::Ls,
            Capability::Jobs,
            Capability::Ask,
        ] {
            r.enable(c);
        }
        let re = regex::Regex::new("^[a-zA-Z0-9_-]{1,64}$").unwrap();
        for s in r.specs() {
            assert!(re.is_match(&s.name), "{}", s.name);
            assert_eq!(s.parameters["type"], "object");
        }
    }
}
