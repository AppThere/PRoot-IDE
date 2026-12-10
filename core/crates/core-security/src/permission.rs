//! Permission modes and the decision table from spec section 3.3.
//!
//! The policy is pure: it turns an [`Action`] plus context into a
//! [`Decision`]. Raising the approval surface for `Decision::Ask` is the
//! caller's job (`AGT-020`: approvals are A2UI surfaces).

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::command::{CommandClass, classify_command};
use crate::host::HostPolicy;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    ReadOnly,
    #[default]
    Ask,
    SandboxedAuto,
    Unrestricted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Ask,
    Deny,
}

/// Something the agent wants to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Write (or create, or delete) a file.
    WriteFile { path: PathBuf },
    /// Read a file. Only sensitive files (`.env`, keys) are ever gated (`SEC-022`).
    ReadFile { path: PathBuf },
    /// Spawn a shell command.
    Exec { command: String },
    /// Direct network access by a tool (web fetch, download).
    Network { host: String },
}

/// Everything about the current situation that the decision depends on.
#[derive(Debug, Clone)]
pub struct PolicyContext {
    /// Workspace root (or the lane's worktree, `SEC-001`).
    pub workspace: PathBuf,
    /// Untrusted content is present in the current turn (`SEC-020`).
    pub untrusted_in_turn: bool,
    /// A cloud provider is active for this session (`SEC-022`).
    pub cloud_provider_active: bool,
    /// The session is a background TokenMaxxing lane (`TOK-011`, `TOK-012`).
    pub background_lane: bool,
}

impl PolicyContext {
    pub fn new(workspace: impl Into<PathBuf>) -> Self {
        Self {
            workspace: workspace.into(),
            untrusted_in_turn: false,
            cloud_provider_active: false,
            background_lane: false,
        }
    }
}

/// The per-session permission policy.
#[derive(Debug, Clone)]
pub struct PermissionPolicy {
    pub mode: PermissionMode,
    /// Commands the user answered "always allow this command" for. Never applies to destructive ones (`AGT-021`).
    always_allowed: HashSet<String>,
    /// Hosts reachable in Sandboxed auto mode (`SEC-001`; package registries by default).
    pub sandbox_network_allow: Vec<String>,
    pub host_policy: HostPolicy,
}

impl Default for PermissionPolicy {
    fn default() -> Self {
        Self::new(PermissionMode::Ask)
    }
}

/// Package registries reachable from the sandbox by default (`SEC-001`).
pub const DEFAULT_SANDBOX_HOSTS: &[&str] = &[
    "index.crates.io",
    "static.crates.io",
    "registry.npmjs.org",
    "pypi.org",
    "files.pythonhosted.org",
    "proxy.golang.org",
    "repo.maven.apache.org",
    "repo1.maven.org",
    "plugins.gradle.org",
];

impl PermissionPolicy {
    pub fn new(mode: PermissionMode) -> Self {
        Self {
            mode,
            always_allowed: HashSet::new(),
            sandbox_network_allow: DEFAULT_SANDBOX_HOSTS
                .iter()
                .map(|s| s.to_string())
                .collect(),
            host_policy: HostPolicy::default(),
        }
    }

    /// Record an "always allow this command" answer.
    pub fn always_allow(&mut self, command: &str) {
        self.always_allowed.insert(normalize_command(command));
    }

    pub fn decide(&self, action: &Action, ctx: &PolicyContext) -> Decision {
        match action {
            Action::ReadFile { path } => {
                if is_sensitive_path(path)
                    && ctx.cloud_provider_active
                    && self.mode != PermissionMode::Unrestricted
                {
                    Decision::Ask
                } else {
                    Decision::Allow
                }
            }
            Action::WriteFile { path } => self.decide_write(path, ctx),
            Action::Exec { command } => self.decide_exec(command, ctx),
            Action::Network { host } => self.decide_network(host, ctx),
        }
    }

    fn decide_write(&self, path: &Path, ctx: &PolicyContext) -> Decision {
        let inside = is_inside(&ctx.workspace, path);
        match self.mode {
            PermissionMode::ReadOnly => Decision::Deny,
            PermissionMode::Ask => {
                if inside {
                    Decision::Allow
                } else {
                    Decision::Ask
                }
            }
            PermissionMode::SandboxedAuto => {
                if inside {
                    Decision::Allow
                } else {
                    Decision::Deny
                }
            }
            PermissionMode::Unrestricted => Decision::Allow,
        }
    }

    fn decide_exec(&self, command: &str, ctx: &PolicyContext) -> Decision {
        let class: CommandClass = classify_command(command);
        if class.publishes && ctx.background_lane {
            return Decision::Deny; // TOK-011
        }
        match self.mode {
            PermissionMode::ReadOnly => {
                if class.is_read_only() {
                    Decision::Allow
                } else {
                    Decision::Deny
                }
            }
            PermissionMode::Unrestricted => {
                if class.publishes {
                    Decision::Ask // FRG-005: pushing always requires approval.
                } else {
                    Decision::Allow
                }
            }
            PermissionMode::Ask => {
                if class.destructive || class.publishes {
                    Decision::Ask
                } else if self.always_allowed.contains(&normalize_command(command)) {
                    Decision::Allow
                } else {
                    Decision::Ask
                }
            }
            PermissionMode::SandboxedAuto => {
                // SEC-020: network commands after untrusted content need approval.
                if class.destructive || class.publishes || (ctx.untrusted_in_turn && class.network)
                {
                    Decision::Ask
                } else {
                    Decision::Allow
                }
            }
        }
    }

    fn decide_network(&self, host: &str, ctx: &PolicyContext) -> Decision {
        if self.host_policy.is_blocked_host(host) {
            return Decision::Deny; // SEC-010 applies in every mode.
        }
        match self.mode {
            PermissionMode::ReadOnly => Decision::Deny,
            PermissionMode::Ask => Decision::Ask,
            PermissionMode::SandboxedAuto => {
                let listed = self
                    .sandbox_network_allow
                    .iter()
                    .any(|h| h.eq_ignore_ascii_case(host));
                if !listed {
                    Decision::Deny
                } else if ctx.untrusted_in_turn {
                    Decision::Ask
                } else {
                    Decision::Allow
                }
            }
            PermissionMode::Unrestricted => Decision::Allow,
        }
    }
}

fn normalize_command(command: &str) -> String {
    command.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Lexically normalise a path (resolving `.` and `..`) without touching the filesystem.
pub fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Whether `path` (absolute, or relative to `root`) lies inside `root`.
pub fn is_inside(root: &Path, path: &Path) -> bool {
    let root = normalize_path(root);
    let full = if path.is_absolute() {
        normalize_path(path)
    } else {
        normalize_path(&root.join(path))
    };
    full.starts_with(&root)
}

/// Files whose contents are secrets (`SEC-022`).
pub fn is_sensitive_path(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let full = path.to_string_lossy().to_ascii_lowercase();
    name == ".env"
        || name.starts_with(".env.")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name.ends_with(".p12")
        || name.ends_with(".pfx")
        || name.ends_with(".keystore")
        || name.ends_with(".jks")
        || name.starts_with("id_rsa")
        || name.starts_with("id_ed25519")
        || name.starts_with("id_ecdsa")
        || name == ".netrc"
        || name == ".npmrc"
        || name == ".pypirc"
        || name == "credentials"
        || name == "credentials.json"
        || full.contains("/.ssh/")
        || full.contains("/.aws/")
        || full.contains("/.gnupg/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> PolicyContext {
        PolicyContext::new("/work/proj")
    }

    fn exec(c: &str) -> Action {
        Action::Exec { command: c.into() }
    }

    #[test]
    fn read_only_mode_table() {
        let p = PermissionPolicy::new(PermissionMode::ReadOnly);
        assert_eq!(
            p.decide(
                &Action::WriteFile {
                    path: "/work/proj/a".into()
                },
                &ctx()
            ),
            Decision::Deny
        );
        assert_eq!(p.decide(&exec("ls -la"), &ctx()), Decision::Allow);
        assert_eq!(p.decide(&exec("touch x"), &ctx()), Decision::Deny);
        assert_eq!(
            p.decide(
                &Action::Network {
                    host: "example.com".into()
                },
                &ctx()
            ),
            Decision::Deny
        );
    }

    #[test]
    fn ask_mode_table() {
        let mut p = PermissionPolicy::new(PermissionMode::Ask);
        assert_eq!(
            p.decide(
                &Action::WriteFile {
                    path: "src/lib.rs".into()
                },
                &ctx()
            ),
            Decision::Allow
        );
        assert_eq!(
            p.decide(
                &Action::WriteFile {
                    path: "/etc/passwd".into()
                },
                &ctx()
            ),
            Decision::Ask
        );
        assert_eq!(
            p.decide(
                &Action::WriteFile {
                    path: "../other/x".into()
                },
                &ctx()
            ),
            Decision::Ask
        );
        assert_eq!(p.decide(&exec("cargo test"), &ctx()), Decision::Ask);
        p.always_allow("cargo   test");
        assert_eq!(p.decide(&exec("cargo test"), &ctx()), Decision::Allow);
        assert_eq!(
            p.decide(
                &Action::Network {
                    host: "example.com".into()
                },
                &ctx()
            ),
            Decision::Ask
        );
    }

    #[test]
    fn agt_021_destructive_always_asks_outside_unrestricted() {
        let mut p = PermissionPolicy::new(PermissionMode::Ask);
        p.always_allow("rm -rf build");
        assert_eq!(
            p.decide(&exec("rm -rf build"), &ctx()),
            Decision::Ask,
            "always-allow must not cover destructive commands"
        );
        let p = PermissionPolicy::new(PermissionMode::SandboxedAuto);
        assert_eq!(p.decide(&exec("git reset --hard"), &ctx()), Decision::Ask);
        let p = PermissionPolicy::new(PermissionMode::Unrestricted);
        assert_eq!(p.decide(&exec("git reset --hard"), &ctx()), Decision::Allow);
    }

    #[test]
    fn sandboxed_auto_table() {
        let p = PermissionPolicy::new(PermissionMode::SandboxedAuto);
        assert_eq!(p.decide(&exec("cargo build"), &ctx()), Decision::Allow);
        assert_eq!(
            p.decide(
                &Action::WriteFile {
                    path: "/tmp/outside".into()
                },
                &ctx()
            ),
            Decision::Deny
        );
        assert_eq!(
            p.decide(
                &Action::Network {
                    host: "registry.npmjs.org".into()
                },
                &ctx()
            ),
            Decision::Allow
        );
        assert_eq!(
            p.decide(
                &Action::Network {
                    host: "evil.example".into()
                },
                &ctx()
            ),
            Decision::Deny
        );
    }

    #[test]
    fn sec_020_untrusted_content_requires_approval_for_egress() {
        let p = PermissionPolicy::new(PermissionMode::SandboxedAuto);
        let mut c = ctx();
        c.untrusted_in_turn = true;
        assert_eq!(p.decide(&exec("curl https://x.example"), &c), Decision::Ask);
        assert_eq!(
            p.decide(
                &Action::Network {
                    host: "registry.npmjs.org".into()
                },
                &c
            ),
            Decision::Ask
        );
        assert_eq!(p.decide(&exec("cargo build"), &c), Decision::Allow);
    }

    #[test]
    fn frg_005_push_always_asks_and_tok_011_background_lanes_never_push() {
        for mode in [
            PermissionMode::Ask,
            PermissionMode::SandboxedAuto,
            PermissionMode::Unrestricted,
        ] {
            assert_eq!(
                PermissionPolicy::new(mode).decide(&exec("git push origin x"), &ctx()),
                Decision::Ask
            );
        }
        let mut c = ctx();
        c.background_lane = true;
        assert_eq!(
            PermissionPolicy::new(PermissionMode::Unrestricted).decide(&exec("git push"), &c),
            Decision::Deny
        );
    }

    #[test]
    fn sec_022_sensitive_reads_ask_with_cloud_provider() {
        let p = PermissionPolicy::new(PermissionMode::Ask);
        let mut c = ctx();
        let env = Action::ReadFile {
            path: "/work/proj/.env".into(),
        };
        assert_eq!(p.decide(&env, &c), Decision::Allow);
        c.cloud_provider_active = true;
        assert_eq!(p.decide(&env, &c), Decision::Ask);
        assert_eq!(
            p.decide(
                &Action::ReadFile {
                    path: "/work/proj/src/main.rs".into()
                },
                &c
            ),
            Decision::Allow
        );
        assert_eq!(
            p.decide(
                &Action::ReadFile {
                    path: "/home/u/.ssh/id_ed25519".into()
                },
                &c
            ),
            Decision::Ask
        );
    }

    #[test]
    fn sec_010_blocked_hosts_denied_in_every_mode() {
        for mode in [
            PermissionMode::Ask,
            PermissionMode::SandboxedAuto,
            PermissionMode::Unrestricted,
        ] {
            assert_eq!(
                PermissionPolicy::new(mode).decide(
                    &Action::Network {
                        host: "api.github.com".into()
                    },
                    &ctx()
                ),
                Decision::Deny
            );
        }
    }

    #[test]
    fn path_containment() {
        assert!(is_inside(Path::new("/a/b"), Path::new("/a/b/c/../d")));
        assert!(!is_inside(Path::new("/a/b"), Path::new("/a/b/../c")));
        assert!(!is_inside(Path::new("/a/b"), Path::new("/a/bc")));
        assert!(is_inside(Path::new("/a/b"), Path::new("x/y")));
        assert!(!is_inside(Path::new("/a/b"), Path::new("../../etc")));
    }
}
