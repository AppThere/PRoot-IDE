//! Fuzzy file finder (`EDT-031`).
//!
//! The file list is collected once with the ripgrep `ignore` walker (honouring
//! .gitignore) and kept in memory; each query is a single pass of a
//! subsequence scorer over it, which keeps 100,000-file queries far below the
//! 50 ms budget.

use std::path::{Path, PathBuf};

use ignore::WalkBuilder;

pub struct FileIndex {
    root: PathBuf,
    /// Paths relative to `root`, with `/` separators, lowercase copy alongside.
    files: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub path: String,
    pub score: i64,
}

impl FileIndex {
    pub fn build(root: &Path) -> Self {
        let mut files = Vec::new();
        for entry in WalkBuilder::new(root)
            .hidden(false)
            .filter_entry(|e| e.file_name() != ".git")
            .build()
            .flatten()
        {
            if entry.file_type().is_some_and(|t| t.is_file()) {
                if let Ok(rel) = entry.path().strip_prefix(root) {
                    let s = rel.to_string_lossy().replace('\\', "/");
                    let lower = s.to_lowercase();
                    files.push((s, lower));
                }
            }
        }
        files.sort();
        Self {
            root: root.to_path_buf(),
            files,
        }
    }

    pub fn from_paths(root: &Path, paths: impl IntoIterator<Item = String>) -> Self {
        let files = paths
            .into_iter()
            .map(|p| {
                let l = p.to_lowercase();
                (p, l)
            })
            .collect();
        Self {
            root: root.to_path_buf(),
            files,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn query(&self, query: &str, limit: usize) -> Vec<Match> {
        let q: Vec<char> = query
            .to_lowercase()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let mut out: Vec<Match> = self
            .files
            .iter()
            .filter_map(|(path, lower)| {
                score(lower, &q).map(|s| Match {
                    path: path.clone(),
                    score: s,
                })
            })
            .collect();
        out.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.path.len().cmp(&b.path.len()))
                .then_with(|| a.path.cmp(&b.path))
        });
        out.truncate(limit);
        out
    }
}

/// Subsequence score: consecutive runs, word starts and file-name hits score higher.
fn score(candidate: &str, q: &[char]) -> Option<i64> {
    if q.is_empty() {
        return Some(0);
    }
    let name_start = candidate.rfind('/').map(|i| i + 1).unwrap_or(0);
    let mut qi = 0;
    let mut s: i64 = 0;
    let mut prev_match: Option<usize> = None;
    let mut prev_char = '/';
    for (i, c) in candidate.char_indices() {
        if qi < q.len() && c == q[qi] {
            s += 1;
            if prev_match.is_some_and(|p| p + prev_char.len_utf8() == i) {
                s += 5;
            }
            if matches!(prev_char, '/' | '_' | '-' | '.' | ' ') {
                s += 8;
            }
            if i >= name_start {
                s += 3;
            }
            prev_match = Some(i);
            qi += 1;
        }
        prev_char = c;
    }
    if qi == q.len() {
        Some(s * 100 - candidate.len() as i64)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn edt_031_ranks_file_name_matches_first() {
        let idx = FileIndex::from_paths(
            Path::new("/"),
            [
                "src/main.rs".into(),
                "docs/maintenance.md".into(),
                "crates/core-agent/src/agent.rs".into(),
                "README.md".into(),
            ],
        );
        let r = idx.query("main", 10);
        assert_eq!(r[0].path, "src/main.rs");
        let r = idx.query("agent", 10);
        assert_eq!(r[0].path, "crates/core-agent/src/agent.rs");
        assert!(idx.query("zzz", 10).is_empty());
    }

    #[test]
    fn edt_031_query_100k_files_under_50ms() {
        let paths: Vec<String> = (0..100_000)
            .map(|i| format!("module{}/sub{}/component_{}_file.rs", i % 97, i % 13, i))
            .collect();
        let idx = FileIndex::from_paths(Path::new("/"), paths);
        // Warm up, then time the worst of several queries.
        idx.query("cmp", 20);
        let mut worst = std::time::Duration::ZERO;
        for q in ["comp9999", "m5/s3/c", "file", "xyz"] {
            let t = Instant::now();
            idx.query(q, 50);
            worst = worst.max(t.elapsed());
        }
        // Debug builds are much slower than release; the 50 ms target is for release.
        let budget = if cfg!(debug_assertions) { 500 } else { 50 };
        assert!(worst.as_millis() < budget, "worst query took {worst:?}");
    }

    #[test]
    fn honours_gitignore() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join(".gitignore"), "target/\n").unwrap();
        std::fs::create_dir_all(dir.path().join("target")).unwrap();
        std::fs::write(dir.path().join("target/x.rs"), "").unwrap();
        std::fs::write(dir.path().join("lib.rs"), "").unwrap();
        let idx = FileIndex::build(dir.path());
        let names: Vec<_> = idx.query("", 10).into_iter().map(|m| m.path).collect();
        assert!(names.contains(&"lib.rs".to_string()));
        assert!(!names.iter().any(|n| n.starts_with("target")));
    }
}
