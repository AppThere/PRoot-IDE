//! Per-turn checkpoints as shadow commits (`EDT-003`).
//!
//! Every agent turn that changes files records the full working tree as a
//! commit under `refs/app/checkpoints/<session>/<turn>`, built with a private
//! index so the user's index, HEAD and branch history are never touched. Any
//! checkpoint can be restored into the working tree.

use std::path::{Path, PathBuf};
use std::process::Command;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum CheckpointError {
    #[error("git failed: {0}")]
    Git(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

pub const REF_PREFIX: &str = "refs/app/checkpoints";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpoint {
    pub session: String,
    pub turn: u64,
    pub commit: String,
}

pub struct Checkpoints {
    repo: PathBuf,
}

impl Checkpoints {
    pub fn new(repo: impl Into<PathBuf>) -> Self {
        Self { repo: repo.into() }
    }

    fn git(&self, args: &[&str], index: Option<&Path>) -> Result<String, CheckpointError> {
        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(&self.repo).args(args);
        if let Some(i) = index {
            cmd.env("GIT_INDEX_FILE", i);
        }
        cmd.env("GIT_AUTHOR_NAME", "app-checkpoint")
            .env("GIT_AUTHOR_EMAIL", "checkpoint@localhost");
        cmd.env("GIT_COMMITTER_NAME", "app-checkpoint")
            .env("GIT_COMMITTER_EMAIL", "checkpoint@localhost");
        let out = cmd.output()?;
        if !out.status.success() {
            return Err(CheckpointError::Git(format!(
                "git {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    pub fn is_repo(&self) -> bool {
        self.git(&["rev-parse", "--git-dir"], None).is_ok()
    }

    fn sanitize(session: &str) -> String {
        session
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    }

    /// Snapshot the working tree (tracked and untracked, honouring .gitignore).
    pub fn create(
        &self,
        session: &str,
        turn: u64,
        message: &str,
    ) -> Result<Checkpoint, CheckpointError> {
        let git_dir = PathBuf::from(self.git(&["rev-parse", "--absolute-git-dir"], None)?);
        let index = git_dir.join(format!("app-checkpoint-index-{}", std::process::id()));
        let result = (|| {
            // Seed from HEAD when there is one so unchanged files are cheap.
            let _ = self.git(&["read-tree", "HEAD"], Some(&index));
            self.git(&["add", "-A", "."], Some(&index))?;
            let tree = self.git(&["write-tree"], Some(&index))?;
            let session = Self::sanitize(session);
            let parent = self.latest(&session)?.map(|c| c.commit);
            let mut args = vec!["commit-tree", tree.as_str(), "-m", message];
            if let Some(p) = &parent {
                args.extend(["-p", p.as_str()]);
            }
            let commit = self.git(&args, None)?;
            let r = format!("{REF_PREFIX}/{session}/{turn}");
            self.git(&["update-ref", &r, &commit], None)?;
            Ok(Checkpoint {
                session,
                turn,
                commit,
            })
        })();
        let _ = std::fs::remove_file(&index);
        result
    }

    pub fn list(&self, session: &str) -> Result<Vec<Checkpoint>, CheckpointError> {
        let session = Self::sanitize(session);
        let out = self.git(
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                &format!("{REF_PREFIX}/{session}/"),
            ],
            None,
        )?;
        let mut v: Vec<Checkpoint> = out
            .lines()
            .filter_map(|l| {
                let (r, c) = l.split_once(' ')?;
                let turn = r.rsplit('/').next()?.parse().ok()?;
                Some(Checkpoint {
                    session: session.clone(),
                    turn,
                    commit: c.to_string(),
                })
            })
            .collect();
        v.sort_by_key(|c| c.turn);
        Ok(v)
    }

    pub fn latest(&self, session: &str) -> Result<Option<Checkpoint>, CheckpointError> {
        Ok(self.list(session)?.pop())
    }

    /// Restore the working tree to a checkpoint. Files created after it are
    /// removed; ignored files are left alone. HEAD and the index are untouched.
    pub fn restore(&self, cp: &Checkpoint) -> Result<(), CheckpointError> {
        let git_dir = PathBuf::from(self.git(&["rev-parse", "--absolute-git-dir"], None)?);
        let index = git_dir.join(format!("app-restore-index-{}", std::process::id()));
        let result = (|| {
            // Index of the current tree, to find files that did not exist at the checkpoint.
            self.git(&["add", "-A", "."], Some(&index))?;
            let now = self.git(&["ls-files"], Some(&index))?;
            let then = self.git(&["ls-tree", "-r", "--name-only", &cp.commit], None)?;
            let then: std::collections::HashSet<&str> = then.lines().collect();
            for f in now.lines().filter(|f| !then.contains(f)) {
                let _ = std::fs::remove_file(self.repo.join(f));
            }
            self.git(&["read-tree", &cp.commit], Some(&index))?;
            self.git(&["checkout-index", "-a", "-f"], Some(&index))?;
            Ok(())
        })();
        let _ = std::fs::remove_file(&index);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(
            ok.status.success(),
            "{:?}",
            String::from_utf8_lossy(&ok.stderr)
        );
    }

    #[test]
    fn edt_003_checkpoint_and_restore_without_touching_history() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        sh(d, &["init", "-q", "-b", "main"]);
        std::fs::write(d.join("a.txt"), "one").unwrap();
        sh(d, &["add", "."]);
        sh(d, &["commit", "-qm", "init"]);
        let head_before = Command::new("git")
            .arg("-C")
            .arg(d)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout;

        let cps = Checkpoints::new(d);
        let cp1 = cps.create("sess/1", 1, "turn 1").unwrap();
        std::fs::write(d.join("a.txt"), "two").unwrap();
        std::fs::write(d.join("new.txt"), "fresh").unwrap();
        let cp2 = cps.create("sess/1", 2, "turn 2").unwrap();
        assert_ne!(cp1.commit, cp2.commit);
        assert_eq!(cps.list("sess/1").unwrap().len(), 2);

        cps.restore(&cp1).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "one");
        assert!(!d.join("new.txt").exists());

        cps.restore(&cp2).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("new.txt")).unwrap(), "fresh");

        let head_after = Command::new("git")
            .arg("-C")
            .arg(d)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout;
        assert_eq!(head_before, head_after, "HEAD must not move");
        let status = Command::new("git")
            .arg("-C")
            .arg(d)
            .args(["status", "--porcelain"])
            .output()
            .unwrap()
            .stdout;
        assert!(
            String::from_utf8_lossy(&status).contains("new.txt"),
            "user index untouched; new.txt is still untracked"
        );
    }
}
