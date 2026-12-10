//! One git worktree per lane (`TOK-010`).

use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, thiserror::Error)]
pub enum WorktreeError {
    #[error("git failed: {0}")]
    Git(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

fn git(repo: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()?;
    if !out.status.success() {
        return Err(WorktreeError::Git(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn lane_branch(lane: &str) -> String {
    let safe: String = lane
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    format!("app/lane/{safe}")
}

/// Create `<repo>/../.<repo-name>-lanes/<lane>` on branch `app/lane/<lane>` from `base`.
pub fn create(repo: &Path, lane: &str, base: &str) -> Result<(PathBuf, String), WorktreeError> {
    let repo = repo.canonicalize()?;
    let name = repo.file_name().and_then(|n| n.to_str()).unwrap_or("repo");
    let dir = repo
        .parent()
        .unwrap_or(&repo)
        .join(format!(".{name}-lanes"))
        .join(lane_branch(lane).trim_start_matches("app/lane/"));
    let branch = lane_branch(lane);
    std::fs::create_dir_all(dir.parent().unwrap())?;
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            &branch,
            &dir.to_string_lossy(),
            base,
        ],
    )?;
    Ok((dir, branch))
}

/// Remove a lane's worktree. The branch is kept for review (`TOK-011`: lanes never delete branches).
pub fn remove(repo: &Path, dir: &Path) -> Result<(), WorktreeError> {
    git(
        repo,
        &["worktree", "remove", "--force", &dir.to_string_lossy()],
    )?;
    Ok(())
}

/// Environment that lets lanes share build caches (`TOK-010`).
pub fn shared_cache_env(cache_root: &Path) -> Vec<(String, String)> {
    let mut env = vec![(
        "GRADLE_OPTS".to_string(),
        "-Dorg.gradle.caching=true".to_string(),
    )];
    if which_sccache() {
        env.push(("RUSTC_WRAPPER".into(), "sccache".into()));
        env.push((
            "SCCACHE_DIR".into(),
            cache_root.join("sccache").to_string_lossy().into_owned(),
        ));
    }
    env
}

fn which_sccache() -> bool {
    std::env::var_os("PATH").is_some_and(|p| {
        std::env::split_paths(&p)
            .any(|d| d.join("sccache").is_file() || d.join("sccache.exe").is_file())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tok_010_each_lane_gets_its_own_worktree_and_branch() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("proj");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |args: &[&str]| {
            let o = Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .output()
                .unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        };
        run(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("f"), "x").unwrap();
        run(&["add", "."]);
        run(&["commit", "-qm", "i"]);
        let (a, ba) = create(&repo, "Fix Issue 7", "main").unwrap();
        let (b, bb) = create(&repo, "chores", "main").unwrap();
        assert_ne!(a, b);
        assert_eq!(ba, "app/lane/fix-issue-7");
        assert_eq!(bb, "app/lane/chores");
        assert!(a.join("f").is_file());
        remove(&repo, &a).unwrap();
        assert!(!a.exists());
        assert!(
            git(&repo, &["branch", "--list", "app/lane/fix-issue-7"])
                .unwrap()
                .contains("fix-issue-7")
        );
    }
}
