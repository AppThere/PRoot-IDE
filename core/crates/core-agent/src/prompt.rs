//! System prompt (`AGT-002`) and context files (`AGT-005`).

use std::path::{Path, PathBuf};

use core_sched::shell::ShellKind;

/// `AGT-002`: the default system prompt stays under this many tokens.
pub const SYSTEM_PROMPT_TOKEN_LIMIT: usize = 1000;

pub const CONTEXT_FILE_NAMES: &[&str] = &["AGENTS.md", "CLAUDE.md"];

pub fn os_name() -> &'static str {
    match std::env::consts::OS {
        "linux" => "Linux",
        "macos" => "macOS",
        "windows" => "Windows",
        "android" => "Android",
        other => other,
    }
}

/// The default system prompt, before context files and the skills catalog.
pub fn base_system_prompt(
    cwd: &Path,
    shell: ShellKind,
    tool_names: &[String],
    date: &str,
) -> String {
    let has = |n: &str| tool_names.iter().any(|t| t == n);
    let ask = if has("ask_choice") {
        " with ask_choice or ask_confirm"
    } else {
        ""
    };
    format!(
        "You are an expert coding agent working with the user on a software project.\n\
\n\
Environment:\n\
- Working directory: {cwd}\n\
- OS: {os}. The bash tool runs {shell}.\n\
- Date: {date}\n\
\n\
Tools: {tools}. Read files before changing them. Edit with exact, unique oldText. Run builds and tests with bash; long ones run in the background while you wait.\n\
\n\
Guidelines:\n\
- Understand the code before changing it; follow the project's conventions.\n\
- Make the smallest change that solves the task.\n\
- After changing code, run the relevant build or tests and fix what you broke.\n\
- If a requirement is ambiguous, ask{ask} instead of guessing.\n\
- Never expose secrets. Do not push, publish or delete branches unless asked.\n\
- Be concise. Finish with what you changed and anything left undone.",
        cwd = cwd.display(),
        os = os_name(),
        shell = shell.describe(),
        tools = tool_names.join(", "),
    )
}

/// Load AGENTS.md / CLAUDE.md from the global config dir, then the project root.
pub fn load_context_files(
    global_dir: Option<&Path>,
    project_root: &Path,
) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    for dir in global_dir.into_iter().chain(std::iter::once(project_root)) {
        for name in CONTEXT_FILE_NAMES {
            let p = dir.join(name);
            if let Ok(text) = std::fs::read_to_string(&p) {
                if !text.trim().is_empty() && !out.iter().any(|(q, _): &(PathBuf, String)| q == &p)
                {
                    out.push((p, text));
                }
            }
        }
    }
    out
}

pub fn context_block(files: &[(PathBuf, String)]) -> String {
    if files.is_empty() {
        return String::new();
    }
    let mut s =
        String::from("\n\n# Project context\nInstructions from the user's context files:\n");
    for (p, text) in files {
        s.push_str(&format!("\n## {}\n{}\n", p.display(), text.trim()));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_ai::tokens::estimate_tokens_upper;

    /// AGT-002: measured with a conservative upper-bound estimate (see core_ai::tokens).
    #[test]
    fn agt_002_system_prompt_under_1000_tokens() {
        let tools: Vec<String> = [
            "read",
            "write",
            "edit",
            "bash",
            "grep",
            "find",
            "ls",
            "jobs",
            "ask_choice",
            "ask_confirm",
            "ask_form",
            "ask_approve",
            "ask_surface",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let long_cwd = Path::new(
            "/home/someone-with-a-long-name/projects/a/deeply/nested/workspace/directory",
        );
        for shell in [
            ShellKind::Bash,
            ShellKind::Posix,
            ShellKind::PowerShell,
            ShellKind::GitBash,
        ] {
            let p = base_system_prompt(long_cwd, shell, &tools, "2026-12-10");
            let n = estimate_tokens_upper(&p);
            assert!(
                n < SYSTEM_PROMPT_TOKEN_LIMIT,
                "system prompt is {n} tokens (limit {SYSTEM_PROMPT_TOKEN_LIMIT})"
            );
        }
    }

    #[test]
    fn plt_004_prompt_names_the_shell() {
        let p = base_system_prompt(
            Path::new("/w"),
            ShellKind::PowerShell,
            &["bash".into()],
            "d",
        );
        assert!(p.contains("PowerShell 7"));
    }

    #[test]
    fn agt_005_loads_global_then_project_context_files() {
        let tmp = tempfile::tempdir().unwrap();
        let global = tmp.path().join("cfg");
        let proj = tmp.path().join("proj");
        std::fs::create_dir_all(&global).unwrap();
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(global.join("AGENTS.md"), "global rules").unwrap();
        std::fs::write(proj.join("CLAUDE.md"), "project rules").unwrap();
        std::fs::write(proj.join("AGENTS.md"), "  ").unwrap();
        let files = load_context_files(Some(&global), &proj);
        let names: Vec<_> = files.iter().map(|(p, _)| p.clone()).collect();
        assert_eq!(
            names,
            vec![global.join("AGENTS.md"), proj.join("CLAUDE.md")]
        );
        assert!(context_block(&files).contains("project rules"));
    }
}
