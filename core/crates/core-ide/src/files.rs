//! Live-buffer-aware file access for the agent's tools (`EDT-002`, `EDT-006`).
//!
//! When a file is open in an editor, the agent's `read`, `write` and `edit`
//! tools act on the live buffer rather than the file on disk. Each agent
//! session's last read version is remembered, so an agent edit that overlaps
//! text the user changed since then fails with a conflict and the agent
//! re-reads. When the buffer had no unsaved user changes, agent edits are
//! flushed to disk too, so builds and tests the agent runs see them.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use thiserror::Error;

use crate::buffer::{Buffer, BufferError, Edit, Origin};

/// Files above this size open in degraded, read-only mode (`EDT-006`).
pub const LARGE_FILE_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum FileError {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Buffer(#[from] BufferError),
    #[error("oldText was not found in {0}; the file may have changed, re-read it and retry")]
    NotFound(String),
    #[error("oldText matches {count} places in {path}; include more context so it is unique")]
    Ambiguous { path: String, count: usize },
    #[error("{0} is larger than 20 MB and opens read-only")]
    TooLarge(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadResult {
    pub text: String,
    /// Buffer version when the file is open in an editor.
    pub version: Option<u64>,
}

#[derive(Default)]
struct State {
    buffers: HashMap<PathBuf, Buffer>,
    /// (reader, path) -> buffer version at last read.
    reads: HashMap<(String, PathBuf), u64>,
}

/// Shared file access for editors and agents in one Core.
#[derive(Clone, Default)]
pub struct LiveFiles {
    state: Arc<Mutex<State>>,
}

fn key(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Write via a temporary file and rename, so a crash never leaves a torn file.
pub fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_file_name(format!(
        ".{}.app-tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file")
    ));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

impl LiveFiles {
    pub fn new() -> Self {
        Self::default()
    }

    /// Open a file in an editor, creating its live buffer.
    pub fn open(&self, path: &Path) -> Result<(String, u64), FileError> {
        let k = key(path);
        let mut st = self.state.lock().unwrap();
        if let Some(b) = st.buffers.get(&k) {
            return Ok((b.text(), b.version()));
        }
        let size = std::fs::metadata(&k)?.len();
        let text = std::fs::read_to_string(&k)?;
        let mut b = Buffer::new(&text);
        b.read_only = size > LARGE_FILE_BYTES;
        let v = b.version();
        st.buffers.insert(k, b);
        Ok((text, v))
    }

    pub fn close(&self, path: &Path) {
        self.state.lock().unwrap().buffers.remove(&key(path));
    }

    pub fn is_open(&self, path: &Path) -> bool {
        self.state.lock().unwrap().buffers.contains_key(&key(path))
    }

    /// Apply an editor (user) edit made against `base_version`.
    pub fn user_edit(&self, path: &Path, base_version: u64, edit: Edit) -> Result<u64, FileError> {
        let mut st = self.state.lock().unwrap();
        let b = st
            .buffers
            .get_mut(&key(path))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "buffer not open"))?;
        Ok(b.apply(base_version, edit, Origin::User)?.version)
    }

    /// Save an open buffer to disk.
    pub fn save(&self, path: &Path) -> Result<(), FileError> {
        let k = key(path);
        let mut st = self.state.lock().unwrap();
        let b = st
            .buffers
            .get_mut(&k)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "buffer not open"))?;
        write_atomic(&k, &b.text())?;
        b.saved_version = b.version();
        Ok(())
    }

    /// The agent's `read`: live buffer if open, else disk.
    pub fn read(&self, path: &Path, reader: &str) -> Result<ReadResult, FileError> {
        let k = key(path);
        let mut st = self.state.lock().unwrap();
        if let Some(b) = st.buffers.get(&k) {
            let (text, v) = (b.text(), b.version());
            st.reads.insert((reader.to_string(), k), v);
            return Ok(ReadResult {
                text,
                version: Some(v),
            });
        }
        drop(st);
        if std::fs::metadata(&k)?.len() > LARGE_FILE_BYTES {
            return Err(FileError::TooLarge(path.display().to_string()));
        }
        Ok(ReadResult {
            text: std::fs::read_to_string(&k)?,
            version: None,
        })
    }

    /// The agent's `write`: replaces the whole file or buffer.
    pub fn write(&self, path: &Path, text: &str, reader: &str) -> Result<(), FileError> {
        let k = key(path);
        let mut st = self.state.lock().unwrap();
        if st.buffers.contains_key(&k) {
            let read_v = st
                .reads
                .get(&(reader.to_string(), k.clone()))
                .copied()
                .unwrap_or(0);
            let b = st.buffers.get_mut(&k).unwrap();
            let edit = Edit {
                start: 0,
                end: b.len_chars(),
                text: text.to_string(),
            };
            Self::agent_apply(b, &k, read_v, edit, reader)?;
            let v = b.version();
            st.reads.insert((reader.to_string(), k), v);
            return Ok(());
        }
        drop(st);
        write_atomic(&k, text)?;
        Ok(())
    }

    /// The agent's `edit`: replace one exact, unique occurrence of `old` with `new`.
    pub fn edit(&self, path: &Path, old: &str, new: &str, reader: &str) -> Result<(), FileError> {
        let k = key(path);
        let mut st = self.state.lock().unwrap();
        if st.buffers.contains_key(&k) {
            let read_v = st
                .reads
                .get(&(reader.to_string(), k.clone()))
                .copied()
                .unwrap_or(0);
            let b = st.buffers.get_mut(&k).unwrap();
            let text = b.text();
            let byte = unique_match(&text, old, path)?;
            let start = text[..byte].chars().count();
            let end = start + old.chars().count();
            Self::agent_apply(
                b,
                &k,
                read_v,
                Edit {
                    start,
                    end,
                    text: new.to_string(),
                },
                reader,
            )?;
            let v = b.version();
            st.reads.insert((reader.to_string(), k), v);
            return Ok(());
        }
        drop(st);
        let text = std::fs::read_to_string(&k)?;
        let byte = unique_match(&text, old, path)?;
        let mut out = String::with_capacity(text.len() + new.len());
        out.push_str(&text[..byte]);
        out.push_str(new);
        out.push_str(&text[byte + old.len()..]);
        write_atomic(&k, &out)?;
        Ok(())
    }

    fn agent_apply(
        b: &mut Buffer,
        path: &Path,
        read_v: u64,
        edit: Edit,
        reader: &str,
    ) -> Result<(), FileError> {
        let was_clean = !b.is_dirty();
        b.apply_agent(read_v, edit, reader)?;
        if was_clean {
            write_atomic(path, &b.text())?;
            b.saved_version = b.version();
        }
        Ok(())
    }
}

fn unique_match(text: &str, old: &str, path: &Path) -> Result<usize, FileError> {
    if old.is_empty() {
        return Err(FileError::NotFound(path.display().to_string()));
    }
    let mut matches = text.match_indices(old);
    let first = matches
        .next()
        .ok_or_else(|| FileError::NotFound(path.display().to_string()))?;
    let extra = matches.count();
    if extra > 0 {
        return Err(FileError::Ambiguous {
            path: path.display().to_string(),
            count: extra + 1,
        });
    }
    Ok(first.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edt_002_agent_edits_act_on_live_buffer() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.rs");
        std::fs::write(&p, "fn a() {}\nfn b() {}\n").unwrap();
        let files = LiveFiles::new();
        let (_, v0) = files.open(&p).unwrap();

        let r = files.read(&p, "s1").unwrap();
        assert_eq!(r.version, Some(v0));
        // User types in fn a without saving.
        files.user_edit(&p, v0, Edit::insert(8, " 1 ")).unwrap();
        // Agent edits fn b: allowed, buffer is dirty so disk is untouched.
        files.edit(&p, "fn b() {}", "fn b() { 2 }", "s1").unwrap();
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            "fn a() {}\nfn b() {}\n"
        );
        let live = files.read(&p, "s2").unwrap().text;
        assert_eq!(live, "fn a() { 1 }\nfn b() { 2 }\n");

        // A second agent that read before the user's change conflicts on fn a.
        let p2 = dir.path().join("b.rs");
        std::fs::write(&p2, "x = 1\ny = 2\n").unwrap();
        let (_, v) = files.open(&p2).unwrap();
        files.read(&p2, "s3").unwrap();
        files
            .user_edit(
                &p2,
                v,
                Edit {
                    start: 4,
                    end: 5,
                    text: "10".into(),
                },
            )
            .unwrap();
        let err = files.edit(&p2, "x = 10", "x = 11", "s3").unwrap_err();
        assert!(err.to_string().contains("re-read"), "{err}");
        // After re-reading the edit goes through.
        files.read(&p2, "s3").unwrap();
        files.edit(&p2, "x = 10", "x = 11", "s3").unwrap();
    }

    #[test]
    fn agent_edits_to_clean_buffers_reach_disk() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.txt");
        std::fs::write(&p, "alpha beta").unwrap();
        let files = LiveFiles::new();
        files.open(&p).unwrap();
        files.read(&p, "s").unwrap();
        files.edit(&p, "beta", "gamma", "s").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "alpha gamma");
    }

    #[test]
    fn edit_requires_unique_match_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("d.txt");
        std::fs::write(&p, "a a").unwrap();
        let files = LiveFiles::new();
        assert!(matches!(
            files.edit(&p, "a", "b", "s"),
            Err(FileError::Ambiguous { count: 2, .. })
        ));
        assert!(matches!(
            files.edit(&p, "zzz", "b", "s"),
            Err(FileError::NotFound(_))
        ));
        files.edit(&p, "a a", "b", "s").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "b");
    }
}
