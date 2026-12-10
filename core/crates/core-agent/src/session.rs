//! Session files: JSONL trees compatible with upstream Pi (`AGT-003`).
//!
//! Layout follows Pi's session format v3:
//!
//! ```text
//! {"type":"session","version":3,"id":"<uuid>","timestamp":"<ISO 8601>","cwd":"/path"}
//! {"type":"message","id":"a1b2c3d4","parentId":null,"timestamp":"...","message":{"role":"user",...}}
//! {"type":"compaction","id":...,"parentId":...,"summary":"...","firstKeptEntryId":"...","tokensBefore":1234}
//! ```
//!
//! Entries are only ever appended and are flushed as they are written
//! (`NFR-020`). Branching appends a child of an earlier entry; the current
//! leaf is the last entry appended, and moving the leaf with [`SessionFile::navigate`]
//! appends a `branch_summary` entry, as Pi's `/tree` does, so it survives a restart.
//! Entry types this Core does not use are preserved and ignored.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use core_ai::message::Message;
use serde_json::{Map, Value, json};
use thiserror::Error;

pub const SESSION_VERSION: u64 = 3;

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{path}:{line}: {msg}")]
    Parse {
        path: String,
        line: usize,
        msg: String,
    },
    #[error("entry {0} not found")]
    NoEntry(String),
}

pub fn iso_now() -> String {
    chrono::Utc::now()
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

fn short_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..8].to_string()
}

/// Pi's directory naming: leading separator removed, `/`, `\` and `:` become `-`, wrapped in `--`.
pub fn encode_cwd(cwd: &Path) -> String {
    let s = cwd.to_string_lossy();
    let s = s.trim_start_matches(['/', '\\']);
    format!("--{}--", s.replace(['/', '\\', ':'], "-"))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub kind: String,
    pub id: String,
    pub parent_id: Option<String>,
    pub raw: Value,
}

impl Entry {
    pub fn message(&self) -> Option<Message> {
        if self.kind != "message" {
            return None;
        }
        serde_json::from_value(self.raw.get("message")?.clone()).ok()
    }
}

pub struct SessionFile {
    path: PathBuf,
    pub id: String,
    pub cwd: PathBuf,
    header: Value,
    entries: Vec<Entry>,
    index: HashMap<String, usize>,
    leaf: Option<String>,
    file: File,
}

impl SessionFile {
    /// Create a new session file under `sessions_root/--<cwd>--/`.
    pub fn create(
        sessions_root: &Path,
        cwd: &Path,
        parent_session: Option<&Path>,
    ) -> Result<Self, SessionError> {
        let id = uuid::Uuid::new_v4().to_string();
        let dir = sessions_root.join(encode_cwd(cwd));
        std::fs::create_dir_all(&dir)?;
        let stamp = chrono::Utc::now().format("%Y-%m-%dT%H-%M-%S-%3fZ");
        let path = dir.join(format!("{stamp}_{id}.jsonl"));
        let mut header = json!({"type": "session", "version": SESSION_VERSION, "id": id, "timestamp": iso_now(), "cwd": cwd.to_string_lossy()});
        if let Some(p) = parent_session {
            header["parentSession"] = json!(p.to_string_lossy());
        }
        let mut file = OpenOptions::new()
            .create_new(true)
            .append(true)
            .open(&path)?;
        writeln!(file, "{header}")?;
        file.flush()?;
        Ok(Self {
            path,
            id,
            cwd: cwd.to_path_buf(),
            header,
            entries: Vec::new(),
            index: HashMap::new(),
            leaf: None,
            file,
        })
    }

    pub fn open(path: &Path) -> Result<Self, SessionError> {
        let reader = BufReader::new(File::open(path)?);
        let mut header = None;
        let mut entries = Vec::new();
        for (n, line) in reader.lines().enumerate() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let v: Value = match serde_json::from_str(&line) {
                Ok(v) => v,
                // A torn final line after a crash loses only the turn in progress (NFR-020).
                Err(e) => {
                    tracing::warn!(path = %path.display(), line = n + 1, error = %e, "skipping unreadable session line");
                    continue;
                }
            };
            if header.is_none() {
                if v.get("type").and_then(Value::as_str) != Some("session") {
                    return Err(SessionError::Parse {
                        path: path.display().to_string(),
                        line: n + 1,
                        msg: "first line must be the session header".into(),
                    });
                }
                header = Some(v);
                continue;
            }
            let kind = v
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let id = v
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if id.is_empty() {
                continue;
            }
            let parent_id = v
                .get("parentId")
                .and_then(Value::as_str)
                .map(str::to_string);
            entries.push(Entry {
                kind,
                id,
                parent_id,
                raw: v,
            });
        }
        let header = header.ok_or_else(|| SessionError::Parse {
            path: path.display().to_string(),
            line: 1,
            msg: "empty session file".into(),
        })?;
        let index = entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.id.clone(), i))
            .collect();
        let leaf = entries
            .iter()
            .rev()
            .find(|e| !matches!(e.kind.as_str(), "label" | "session_info" | "usage"))
            .map(|e| e.id.clone());
        let file = OpenOptions::new().append(true).open(path)?;
        let id = header
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let cwd = PathBuf::from(header.get("cwd").and_then(Value::as_str).unwrap_or("."));
        Ok(Self {
            path: path.to_path_buf(),
            id,
            cwd,
            header,
            entries,
            index,
            leaf,
            file,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn header(&self) -> &Value {
        &self.header
    }

    pub fn leaf(&self) -> Option<&str> {
        self.leaf.as_deref()
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.index.get(id).map(|&i| &self.entries[i])
    }

    /// Append an entry of `kind` with extra fields as a child of the current leaf.
    pub fn append(
        &mut self,
        kind: &str,
        fields: Map<String, Value>,
    ) -> Result<String, SessionError> {
        let mut id = short_id();
        while self.index.contains_key(&id) {
            id = short_id();
        }
        let mut obj = Map::new();
        obj.insert("type".into(), json!(kind));
        obj.insert("id".into(), json!(id));
        obj.insert(
            "parentId".into(),
            self.leaf.as_ref().map(|l| json!(l)).unwrap_or(Value::Null),
        );
        obj.insert("timestamp".into(), json!(iso_now()));
        obj.extend(fields);
        let raw = Value::Object(obj);
        writeln!(self.file, "{raw}")?;
        self.file.flush()?;
        let entry = Entry {
            kind: kind.into(),
            id: id.clone(),
            parent_id: self.leaf.clone(),
            raw,
        };
        self.index.insert(id.clone(), self.entries.len());
        self.entries.push(entry);
        if !matches!(kind, "label" | "session_info" | "usage") {
            self.leaf = Some(id.clone());
        }
        Ok(id)
    }

    pub fn append_message(&mut self, message: &Message) -> Result<String, SessionError> {
        let mut m = Map::new();
        m.insert(
            "message".into(),
            serde_json::to_value(message).expect("message serializes"),
        );
        self.append("message", m)
    }

    pub fn append_model_change(
        &mut self,
        provider: &str,
        model: &str,
    ) -> Result<String, SessionError> {
        let mut m = Map::new();
        m.insert("provider".into(), json!(provider));
        m.insert("modelId".into(), json!(model));
        self.append("model_change", m)
    }

    pub fn append_compaction(
        &mut self,
        summary: &str,
        first_kept: &str,
        tokens_before: u64,
    ) -> Result<String, SessionError> {
        let mut m = Map::new();
        m.insert("summary".into(), json!(summary));
        m.insert("firstKeptEntryId".into(), json!(first_kept));
        m.insert("tokensBefore".into(), json!(tokens_before));
        self.append("compaction", m)
    }

    /// Extension data, not part of LLM context (Pi `custom` entries). Used for
    /// answered A2UI surfaces so replays show them (`A2U-021`).
    pub fn append_custom(
        &mut self,
        custom_type: &str,
        data: Value,
    ) -> Result<String, SessionError> {
        let mut m = Map::new();
        m.insert("customType".into(), json!(custom_type));
        m.insert("data".into(), data);
        self.append("custom", m)
    }

    pub fn set_name(&mut self, name: &str) -> Result<String, SessionError> {
        let mut m = Map::new();
        m.insert("name".into(), json!(name));
        self.append("session_info", m)
    }

    /// fsync at turn boundaries.
    pub fn sync(&self) -> Result<(), SessionError> {
        self.file.sync_data()?;
        Ok(())
    }

    /// Entries from the root to the current leaf.
    pub fn branch(&self) -> Vec<&Entry> {
        self.path_to(self.leaf.as_deref())
    }

    fn path_to(&self, id: Option<&str>) -> Vec<&Entry> {
        let mut out = Vec::new();
        let mut cur = id.and_then(|i| self.get(i));
        while let Some(e) = cur {
            out.push(e);
            cur = e.parent_id.as_deref().and_then(|p| self.get(p));
            if out.len() > self.entries.len() {
                break; // cycle guard against corrupt files
            }
        }
        out.reverse();
        out
    }

    /// Move to another point of the tree (Pi `/tree`): later appends continue from `target`.
    pub fn navigate(&mut self, target: &str) -> Result<(), SessionError> {
        if self.get(target).is_none() {
            return Err(SessionError::NoEntry(target.into()));
        }
        let from = self.leaf.clone();
        self.leaf = Some(target.into());
        let mut m = Map::new();
        m.insert(
            "fromId".into(),
            from.map(Value::String).unwrap_or(Value::Null),
        );
        m.insert("summary".into(), json!(""));
        self.append("branch_summary", m)?;
        Ok(())
    }

    /// Messages for the model: the current branch, with the latest compaction applied.
    pub fn context_messages(&self) -> Vec<Message> {
        self.context_entries().into_iter().map(|(_, m)| m).collect()
    }

    /// Like [`Self::context_messages`], with the entry id of each message
    /// (`None` for the synthetic compaction summary).
    pub fn context_entries(&self) -> Vec<(Option<String>, Message)> {
        let branch = self.branch();
        let last_compaction = branch.iter().rposition(|e| e.kind == "compaction");
        let mut out = Vec::new();
        let with_id = |e: &&Entry| e.message().map(|m| (Some(e.id.clone()), m));
        let start = match last_compaction {
            Some(ci) => {
                let c = branch[ci];
                let summary = c.raw.get("summary").and_then(Value::as_str).unwrap_or("");
                out.push((None, Message::user(format!("<summary>\nThe conversation so far was compacted. Summary:\n{summary}\n</summary>"))));
                let first = c
                    .raw
                    .get("firstKeptEntryId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                // Kept entries precede the compaction entry on the branch; then everything after it.
                let kept_from = branch.iter().position(|e| e.id == first).unwrap_or(ci);
                out.extend(branch[kept_from..ci].iter().filter_map(with_id));
                ci + 1
            }
            None => 0,
        };
        out.extend(branch[start..].iter().filter_map(with_id));
        out
    }

    /// `/fork`: a new session holding the branch up to (not including) the
    /// user message `entry_id`. Returns the session and that message's text,
    /// so the Shell can prefill the prompt.
    pub fn fork(
        &self,
        sessions_root: &Path,
        entry_id: &str,
    ) -> Result<(SessionFile, String), SessionError> {
        let e = self
            .get(entry_id)
            .ok_or_else(|| SessionError::NoEntry(entry_id.into()))?;
        let text = e.message().map(|m| m.text()).unwrap_or_default();
        let mut s = SessionFile::create(sessions_root, &self.cwd, Some(&self.path))?;
        for prior in self.path_to(e.parent_id.as_deref()) {
            s.copy_entry(prior)?;
        }
        Ok((s, text))
    }

    /// `/clone`: a new session holding a copy of the current branch.
    pub fn clone_branch(&self, sessions_root: &Path) -> Result<SessionFile, SessionError> {
        let mut s = SessionFile::create(sessions_root, &self.cwd, Some(&self.path))?;
        for e in self.branch() {
            s.copy_entry(e)?;
        }
        Ok(s)
    }

    fn copy_entry(&mut self, e: &Entry) -> Result<(), SessionError> {
        // Keep ids so firstKeptEntryId references stay valid; parents follow the copy order.
        let mut raw = e.raw.clone();
        raw["parentId"] = self.leaf.as_ref().map(|l| json!(l)).unwrap_or(Value::Null);
        writeln!(self.file, "{raw}")?;
        self.file.flush()?;
        self.index.insert(e.id.clone(), self.entries.len());
        self.entries.push(Entry {
            kind: e.kind.clone(),
            id: e.id.clone(),
            parent_id: self.leaf.clone(),
            raw,
        });
        self.leaf = Some(e.id.clone());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_ai::message::{AssistantMessage, ContentBlock, StopReason};

    fn assistant(t: &str) -> Message {
        Message::Assistant(AssistantMessage {
            content: vec![ContentBlock::text(t)],
            api: "x".into(),
            provider: "p".into(),
            model: "m".into(),
            usage: Default::default(),
            stop_reason: StopReason::Stop,
            timestamp: 1,
            error_message: None,
        })
    }

    #[test]
    fn agt_003_pi_compatible_layout() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = SessionFile::create(tmp.path(), Path::new("/home/u/proj"), None).unwrap();
        s.append_message(&Message::user("hi")).unwrap();
        s.append_message(&assistant("hello")).unwrap();
        assert!(s.path().parent().unwrap().ends_with("--home-u-proj--"));

        let text = std::fs::read_to_string(s.path()).unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines[0]["type"], "session");
        assert_eq!(lines[0]["version"], 3);
        assert!(lines[0]["timestamp"].as_str().unwrap().ends_with('Z'));
        assert_eq!(lines[1]["type"], "message");
        assert_eq!(lines[1]["parentId"], Value::Null);
        assert_eq!(lines[1]["id"].as_str().unwrap().len(), 8);
        assert_eq!(lines[2]["parentId"], lines[1]["id"]);
        assert_eq!(lines[2]["message"]["role"], "assistant");
        assert!(
            lines[2]["message"]["timestamp"].is_number(),
            "nested timestamps are epoch ms"
        );
    }

    #[test]
    fn agt_003_reopen_branch_navigate_fork_clone() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = SessionFile::create(tmp.path(), Path::new("/p"), None).unwrap();
        let u1 = s.append_message(&Message::user("first")).unwrap();
        s.append_message(&assistant("a1")).unwrap();
        let u2 = s.append_message(&Message::user("second")).unwrap();
        s.append_message(&assistant("a2")).unwrap();

        // Branch from after the first answer.
        let a1 = s.get(&u2).unwrap().parent_id.clone().unwrap();
        s.navigate(&a1).unwrap();
        s.append_message(&Message::user("alternative")).unwrap();
        let texts: Vec<String> = s.context_messages().iter().map(Message::text).collect();
        assert_eq!(texts, vec!["first", "a1", "alternative"]);

        // Reopen: leaf survives.
        let path = s.path().to_path_buf();
        drop(s);
        let s = SessionFile::open(&path).unwrap();
        let texts: Vec<String> = s.context_messages().iter().map(Message::text).collect();
        assert_eq!(texts, vec!["first", "a1", "alternative"]);

        let (f, prefill) = s.fork(tmp.path(), &u2).unwrap();
        assert_eq!(prefill, "second");
        assert_eq!(f.context_messages().len(), 2);
        assert_eq!(f.header()["parentSession"], json!(path.to_string_lossy()));

        let c = s.clone_branch(tmp.path()).unwrap();
        assert_eq!(c.context_messages().len(), 3);
        assert!(s.get(&u1).is_some());
    }

    #[test]
    fn agt_004_compaction_entry_shapes_context() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = SessionFile::create(tmp.path(), Path::new("/p"), None).unwrap();
        s.append_message(&Message::user("old question")).unwrap();
        s.append_message(&assistant("old answer")).unwrap();
        let keep = s.append_message(&Message::user("recent")).unwrap();
        s.append_message(&assistant("recent answer")).unwrap();
        s.append_compaction("They discussed old things.", &keep, 1000)
            .unwrap();
        s.append_message(&Message::user("next")).unwrap();
        let texts: Vec<String> = s.context_messages().iter().map(Message::text).collect();
        assert!(texts[0].contains("They discussed old things."));
        assert_eq!(&texts[1..], &["recent", "recent answer", "next"]);
    }

    #[test]
    fn nfr_020_torn_last_line_is_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = SessionFile::create(tmp.path(), Path::new("/p"), None).unwrap();
        s.append_message(&Message::user("kept")).unwrap();
        let path = s.path().to_path_buf();
        drop(s);
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        write!(f, "{{\"type\":\"message\",\"id\":\"torn").unwrap();
        let s = SessionFile::open(&path).unwrap();
        assert_eq!(s.context_messages().len(), 1);
    }

    #[test]
    fn preserves_unknown_entry_types() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = SessionFile::create(tmp.path(), Path::new("/p"), None).unwrap();
        s.append_message(&Message::user("x")).unwrap();
        let mut m = Map::new();
        m.insert("thinkingLevel".into(), json!("high"));
        s.append("thinking_level_change", m).unwrap();
        s.append_message(&Message::user("y")).unwrap();
        let path = s.path().to_path_buf();
        drop(s);
        let s = SessionFile::open(&path).unwrap();
        assert_eq!(s.entries().len(), 3);
        assert_eq!(s.context_messages().len(), 2);
    }
}
