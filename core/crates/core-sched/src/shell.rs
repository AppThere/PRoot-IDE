//! The shell used for the `bash` tool and jobs (`PLT-003`, `PLT-004`).

use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellKind {
    /// `bash -c` on Linux and macOS.
    Bash,
    /// POSIX `sh -c`; on Android the system shell `/system/bin/sh` with toybox (`PLT-003`).
    Posix,
    /// PowerShell 7 (`pwsh -NoProfile -Command`) on Windows.
    PowerShell,
    /// Git Bash on Windows.
    GitBash,
}

impl ShellKind {
    /// Pick the default shell for this platform.
    pub fn detect() -> Self {
        if cfg!(target_os = "android") {
            ShellKind::Posix
        } else if cfg!(windows) {
            if which("pwsh") {
                ShellKind::PowerShell
            } else {
                ShellKind::GitBash
            }
        } else if which("bash") {
            ShellKind::Bash
        } else {
            ShellKind::Posix
        }
    }

    pub fn program(self) -> &'static str {
        match self {
            ShellKind::Bash => "bash",
            ShellKind::Posix => {
                if cfg!(target_os = "android") {
                    "/system/bin/sh"
                } else {
                    "sh"
                }
            }
            ShellKind::PowerShell => "pwsh",
            ShellKind::GitBash => "bash.exe",
        }
    }

    pub fn args(self, command: &str) -> Vec<String> {
        match self {
            ShellKind::PowerShell => vec![
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-Command".into(),
                command.into(),
            ],
            _ => vec!["-c".into(), command.into()],
        }
    }

    /// The sentence the system prompt uses to tell the agent which shell it has (`PLT-004`).
    pub fn describe(self) -> &'static str {
        match self {
            ShellKind::Bash => "bash",
            ShellKind::Posix => {
                if cfg!(target_os = "android") {
                    "Android /system/bin/sh with toybox (no bash; GNU tools may be missing)"
                } else {
                    "POSIX sh"
                }
            }
            ShellKind::PowerShell => "PowerShell 7 on Windows (use PowerShell syntax)",
            ShellKind::GitBash => "Git Bash on Windows (POSIX syntax; Windows paths also work)",
        }
    }
}

fn which(program: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        let p = dir.join(program);
        p.is_file() || (cfg!(windows) && Path::new(&format!("{}.exe", p.display())).is_file())
    })
}
