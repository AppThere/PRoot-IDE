//! Wait-signal detection and the long-running command catalog (`TOK-001`, `TOK-002`).

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Default threshold after which a `bash` call becomes a background job (`TOK-001`).
pub const DEFAULT_WAIT_THRESHOLD: Duration = Duration::from_secs(3);
/// Runs over the threshold before a command is learned (`TOK-002`).
pub const LEARN_AFTER: u32 = 3;

pub const DEFAULT_PATTERNS: &[&str] = &[
    "make",
    "cmake --build",
    "ninja",
    "cargo build",
    "cargo test",
    "cargo nextest",
    "cargo clippy",
    "cargo check",
    "gradle",
    "./gradlew",
    "gradlew",
    "mvn",
    "npm run build",
    "npm test",
    "npm ci",
    "npm install",
    "pnpm build",
    "pnpm test",
    "yarn build",
    "yarn test",
    "docker build",
    "podman build",
    "pytest",
    "python -m pytest",
    "tox",
    "tsc -b",
    "go build",
    "go test",
    "dotnet build",
    "dotnet test",
    "swift build",
    "bazel",
    "meson compile",
];

/// Why a lane is waiting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WaitReason {
    Job { job_id: String, command: String },
    User { surface_id: String },
    Ci { pipeline: String },
}

/// User-editable, per-project catalog that learns from history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LongRunningCatalog {
    pub patterns: Vec<String>,
    /// Command key -> number of runs that crossed the threshold.
    #[serde(default)]
    pub slow_runs: BTreeMap<String, u32>,
}

impl Default for LongRunningCatalog {
    fn default() -> Self {
        Self {
            patterns: DEFAULT_PATTERNS.iter().map(|s| s.to_string()).collect(),
            slow_runs: BTreeMap::new(),
        }
    }
}

/// The part of a command that identifies "the same command" across runs:
/// leading env assignments dropped, the program, and its subcommand when the
/// second word looks like one (`cargo test`, `npm run`), never flags or paths.
pub fn command_key(command: &str) -> String {
    let mut words = command
        .split_whitespace()
        .skip_while(|w| w.contains('=') && !w.starts_with('-'));
    let Some(program) = words.next() else {
        return String::new();
    };
    match words.next() {
        Some(sub)
            if !sub.starts_with('-')
                && !sub.contains(['/', '.', '\\'])
                && sub
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == ':') =>
        {
            format!("{program} {sub}")
        }
        _ => program.to_string(),
    }
}

impl LongRunningCatalog {
    /// Does any segment of the command match the catalog?
    pub fn matches(&self, command: &str) -> bool {
        command.split(['&', ';', '|']).map(str::trim).any(|seg| {
            let seg = seg
                .split_whitespace()
                .skip_while(|w| w.contains('=') && !w.starts_with('-'))
                .collect::<Vec<_>>()
                .join(" ");
            self.patterns
                .iter()
                .any(|p| seg == *p || seg.starts_with(&format!("{p} ")))
        })
    }

    /// Record how long a command took. Returns true when it was just learned.
    pub fn record(&mut self, command: &str, took: Duration, threshold: Duration) -> bool {
        if took < threshold || self.matches(command) {
            return false;
        }
        let key = command_key(command);
        if key.is_empty() {
            return false;
        }
        let n = self.slow_runs.entry(key.clone()).or_insert(0);
        *n += 1;
        if *n >= LEARN_AFTER {
            self.slow_runs.remove(&key);
            self.patterns.push(key);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tok_001_catalog_matches_long_running_commands() {
        let c = LongRunningCatalog::default();
        assert!(c.matches("cargo test --workspace"));
        assert!(c.matches("cd app && ./gradlew assembleDebug"));
        assert!(c.matches("RUST_LOG=debug cargo build"));
        assert!(!c.matches("cargo fmt"));
        assert!(!c.matches("ls"));
        assert!(!c.matches("maker"));
    }

    #[test]
    fn command_keys() {
        assert_eq!(command_key("cargo test --workspace"), "cargo test");
        assert_eq!(command_key("CI=1 ./e2e.sh --all"), "./e2e.sh");
        assert_eq!(command_key("python manage.py test"), "python");
    }

    #[test]
    fn tok_002_learns_after_three_slow_runs() {
        let mut c = LongRunningCatalog::default();
        let slow = Duration::from_secs(10);
        assert!(!c.record("./scripts/e2e.sh --all", slow, DEFAULT_WAIT_THRESHOLD));
        assert!(!c.record(
            "./scripts/e2e.sh --all",
            Duration::from_secs(1),
            DEFAULT_WAIT_THRESHOLD
        ));
        assert!(!c.record("./scripts/e2e.sh --all", slow, DEFAULT_WAIT_THRESHOLD));
        assert!(c.record("./scripts/e2e.sh --smoke", slow, DEFAULT_WAIT_THRESHOLD));
        assert!(c.matches("./scripts/e2e.sh --quick"));
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(
            serde_json::from_str::<LongRunningCatalog>(&json).unwrap(),
            c
        );
    }
}
