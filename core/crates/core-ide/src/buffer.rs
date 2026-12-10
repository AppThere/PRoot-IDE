//! Versioned rope buffers (`EDT-001`, `EDT-002`).
//!
//! The Core owns every open buffer. A Shell applies keystrokes optimistically
//! and sends each edit tagged with the buffer version it was made against; the
//! Core rebases it over any edits that landed in between (agent edits, edits
//! from another Shell) and acknowledges the new version. Typing therefore never
//! waits for a round-trip.
//!
//! Agent edits are stricter: an agent edit whose range overlaps text a *user*
//! changed since the agent last read the buffer is rejected with
//! [`BufferError::Conflict`], so the agent re-reads instead of clobbering.
//!
//! Offsets are in Unicode scalar values (chars), matching ropey.

use std::collections::VecDeque;

use ropey::Rope;
use thiserror::Error;

/// Who made an edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    User,
    Agent(String),
}

/// Replace `start..end` with `text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

impl Edit {
    pub fn insert(at: usize, text: impl Into<String>) -> Self {
        Self {
            start: at,
            end: at,
            text: text.into(),
        }
    }

    pub fn delete(start: usize, end: usize) -> Self {
        Self {
            start,
            end,
            text: String::new(),
        }
    }

    fn new_len(&self) -> usize {
        self.text.chars().count()
    }
}

#[derive(Debug, Clone)]
struct LoggedEdit {
    /// Version after this edit was applied.
    version: u64,
    edit: Edit,
    origin: Origin,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum BufferError {
    #[error("edit range {start}..{end} is outside the buffer (length {len})")]
    OutOfRange {
        start: usize,
        end: usize,
        len: usize,
    },
    #[error("base version {base} is newer than the buffer (version {current})")]
    FutureVersion { base: u64, current: u64 },
    #[error("base version {base} is too old to rebase (oldest kept {oldest}); re-read the buffer")]
    StaleVersion { base: u64, oldest: u64 },
    #[error(
        "the user changed lines {lines} since you read this file; re-read it and retry the edit"
    )]
    Conflict { lines: String },
    #[error("buffer is read-only")]
    ReadOnly,
}

/// The result of applying an edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub version: u64,
    /// The edit as applied, in the coordinates of the version before `version`.
    pub edit: Edit,
}

#[derive(Debug, Clone)]
pub struct Buffer {
    rope: Rope,
    version: u64,
    log: VecDeque<LoggedEdit>,
    max_log: usize,
    pub read_only: bool,
    /// Version last written to disk.
    pub saved_version: u64,
}

pub const DEFAULT_LOG_LEN: usize = 4096;

impl Buffer {
    pub fn new(text: &str) -> Self {
        Self {
            rope: Rope::from_str(text),
            version: 0,
            log: VecDeque::new(),
            max_log: DEFAULT_LOG_LEN,
            read_only: false,
            saved_version: 0,
        }
    }

    pub fn with_log_len(mut self, n: usize) -> Self {
        self.max_log = n.max(1);
        self
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    pub fn is_dirty(&self) -> bool {
        self.version != self.saved_version
    }

    fn edits_since(&self, base: u64) -> Result<impl Iterator<Item = &LoggedEdit>, BufferError> {
        if base > self.version {
            return Err(BufferError::FutureVersion {
                base,
                current: self.version,
            });
        }
        if base < self.version {
            let oldest_base = self
                .log
                .front()
                .map(|e| e.version - 1)
                .unwrap_or(self.version);
            if base < oldest_base {
                return Err(BufferError::StaleVersion {
                    base,
                    oldest: oldest_base,
                });
            }
        }
        Ok(self.log.iter().filter(move |e| e.version > base))
    }

    /// Apply an edit made against `base_version`, rebasing it over newer edits.
    pub fn apply(
        &mut self,
        base_version: u64,
        edit: Edit,
        origin: Origin,
    ) -> Result<Applied, BufferError> {
        if self.read_only {
            return Err(BufferError::ReadOnly);
        }
        let mut e = edit;
        let is_agent = matches!(origin, Origin::Agent(_));
        let mut conflict: Option<(usize, usize)> = None;
        for logged in self.edits_since(base_version)? {
            let (rebased, overlapped) = rebase(&e, &logged.edit);
            if overlapped && is_agent && logged.origin == Origin::User && conflict.is_none() {
                conflict = Some((logged.edit.start, logged.edit.start + logged.edit.new_len()));
            }
            e = rebased;
        }
        if let Some((s, end)) = conflict {
            return Err(BufferError::Conflict {
                lines: self.line_span(s, end),
            });
        }
        self.apply_now(e, origin)
    }

    /// Apply an edit already expressed in current coordinates.
    fn apply_now(&mut self, e: Edit, origin: Origin) -> Result<Applied, BufferError> {
        let len = self.rope.len_chars();
        if e.start > e.end || e.end > len {
            return Err(BufferError::OutOfRange {
                start: e.start,
                end: e.end,
                len,
            });
        }
        self.rope.remove(e.start..e.end);
        self.rope.insert(e.start, &e.text);
        self.version += 1;
        self.log.push_back(LoggedEdit {
            version: self.version,
            edit: e.clone(),
            origin,
        });
        while self.log.len() > self.max_log {
            self.log.pop_front();
        }
        Ok(Applied {
            version: self.version,
            edit: e,
        })
    }

    /// Ranges (in current coordinates) that users changed since `version`.
    pub fn user_changes_since(&self, version: u64) -> Result<Vec<(usize, usize)>, BufferError> {
        let entries: Vec<&LoggedEdit> = self.edits_since(version)?.collect();
        let mut out = Vec::new();
        for (i, entry) in entries.iter().enumerate() {
            if entry.origin != Origin::User {
                continue;
            }
            let mut start = entry.edit.start;
            let mut end = entry.edit.start + entry.edit.new_len();
            for later in &entries[i + 1..] {
                start = map_pos(start, &later.edit, false);
                end = map_pos(end, &later.edit, true);
            }
            out.push((start, end.max(start)));
        }
        Ok(out)
    }

    /// Agent edit expressed in current coordinates, checked against user
    /// changes made since the agent read the buffer at `read_version` (`EDT-002`).
    pub fn apply_agent(
        &mut self,
        read_version: u64,
        edit: Edit,
        agent: &str,
    ) -> Result<Applied, BufferError> {
        if self.read_only {
            return Err(BufferError::ReadOnly);
        }
        for (s, e) in self.user_changes_since(read_version)? {
            // Closed-interval overlap: touching a freshly typed range is a conflict too.
            if edit.start <= e && s <= edit.end {
                return Err(BufferError::Conflict {
                    lines: self.line_span(s, e),
                });
            }
        }
        self.apply_now(edit, Origin::Agent(agent.to_string()))
    }

    fn line_span(&self, start: usize, end: usize) -> String {
        let len = self.rope.len_chars();
        let a = self.rope.char_to_line(start.min(len)) + 1;
        let b = self.rope.char_to_line(end.min(len)) + 1;
        if a == b {
            a.to_string()
        } else {
            format!("{a}-{b}")
        }
    }
}

/// Map a position through an edit. `after_insert` decides which side of text
/// inserted exactly at the position the result lands on.
fn map_pos(p: usize, e: &Edit, after_insert: bool) -> usize {
    let new_len = e.new_len();
    if p < e.start || (p == e.start && !after_insert && e.start == e.end) {
        p
    } else if p >= e.end && !(p == e.end && e.start == e.end && !after_insert) {
        p + new_len - (e.end - e.start)
    } else {
        // Inside the replaced range: snap to the edge.
        if after_insert {
            e.start + new_len
        } else {
            e.start
        }
    }
}

/// Rebase `incoming` over an already-applied concurrent edit `prior`.
/// Returns the rebased edit and whether the two ranges overlapped.
fn rebase(incoming: &Edit, prior: &Edit) -> (Edit, bool) {
    let new_len = prior.new_len();
    let removed = prior.end - prior.start;
    let shift = |p: usize| p + new_len - removed;
    // The prior edit ends at or before our start: we move by its length change.
    // This also orders two insertions at the same point by arrival.
    if prior.end <= incoming.start {
        return (
            Edit {
                start: shift(incoming.start),
                end: shift(incoming.end),
                text: incoming.text.clone(),
            },
            false,
        );
    }
    // We end at or before the prior edit starts: unaffected.
    if incoming.end <= prior.start {
        return (incoming.clone(), false);
    }
    // Overlap: keep whatever of our range survives, snapped to the prior edit's edges.
    let start = if incoming.start < prior.start {
        incoming.start
    } else {
        prior.start + new_len
    };
    let end = if incoming.end > prior.end {
        shift(incoming.end)
    } else {
        prior.start + new_len
    };
    (
        Edit {
            start: start.min(end),
            end,
            text: incoming.text.clone(),
        },
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn edt_001_rebases_concurrent_insert() {
        let mut b = Buffer::new("hello world");
        // Agent inserts at the start (version 0 -> 1).
        b.apply(0, Edit::insert(0, ">> "), Origin::Agent("a".into()))
            .unwrap();
        // User typed "!" at the end while seeing version 0.
        let applied = b.apply(0, Edit::insert(11, "!"), Origin::User).unwrap();
        assert_eq!(b.text(), ">> hello world!");
        assert_eq!(applied.version, 2);
        assert_eq!(applied.edit.start, 14);
    }

    #[test]
    fn edt_001_same_point_inserts_keep_arrival_order() {
        let mut b = Buffer::new("ab");
        b.apply(0, Edit::insert(1, "X"), Origin::User).unwrap();
        b.apply(0, Edit::insert(1, "Y"), Origin::User).unwrap();
        assert_eq!(b.text(), "aXYb");
    }

    #[test]
    fn edt_001_rejects_future_and_stale_versions() {
        let mut b = Buffer::new("x").with_log_len(2);
        assert!(matches!(
            b.apply(5, Edit::insert(0, "a"), Origin::User),
            Err(BufferError::FutureVersion { .. })
        ));
        for _ in 0..4 {
            let v = b.version();
            b.apply(v, Edit::insert(0, "a"), Origin::User).unwrap();
        }
        assert!(matches!(
            b.apply(0, Edit::insert(0, "a"), Origin::User),
            Err(BufferError::StaleVersion { .. })
        ));
    }

    #[test]
    fn edt_002_agent_edit_over_user_change_conflicts() {
        let mut b = Buffer::new("line one\nline two\nline three\n");
        let read = b.version();
        // User edits line two after the agent read the file.
        b.apply(
            read,
            Edit {
                start: 9,
                end: 13,
                text: "LINE".into(),
            },
            Origin::User,
        )
        .unwrap();
        // Agent tries to rewrite line two: conflict.
        let err = b
            .apply_agent(
                read,
                Edit {
                    start: 9,
                    end: 17,
                    text: "2".into(),
                },
                "s1",
            )
            .unwrap_err();
        assert_eq!(err, BufferError::Conflict { lines: "2".into() });
        // Agent edit on line three is fine.
        b.apply_agent(
            read,
            Edit {
                start: 18,
                end: 28,
                text: "3".into(),
            },
            "s1",
        )
        .unwrap();
        assert_eq!(b.text(), "line one\nLINE two\n3\n");
        // The rebasing path also reports conflicts for agent edits.
        let err = b.apply(
            read,
            Edit {
                start: 10,
                end: 11,
                text: "x".into(),
            },
            Origin::Agent("s1".into()),
        );
        assert!(matches!(err, Err(BufferError::Conflict { .. })));
    }

    #[test]
    fn edt_002_agent_edits_never_conflict_with_agent_edits() {
        let mut b = Buffer::new("abc");
        let read = b.version();
        b.apply_agent(
            read,
            Edit {
                start: 0,
                end: 1,
                text: "A".into(),
            },
            "s1",
        )
        .unwrap();
        b.apply_agent(
            read,
            Edit {
                start: 0,
                end: 1,
                text: "Z".into(),
            },
            "s1",
        )
        .unwrap();
        assert_eq!(b.text(), "Zbc");
    }

    fn arb_edit(len: usize) -> impl Strategy<Value = Edit> {
        (0..=len, 0..=len, "[a-z\n]{0,4}").prop_map(|(a, b, t)| Edit {
            start: a.min(b),
            end: a.max(b),
            text: t,
        })
    }

    proptest! {
        /// Disjoint concurrent edits converge regardless of arrival order (EDT-001).
        #[test]
        fn edt_001_disjoint_edits_converge(text in "[a-z\n]{4,40}", split in 1usize..1000, t1 in "[A-Z]{0,4}", t2 in "[A-Z]{0,4}", w1 in 0usize..3, w2 in 0usize..3) {
            let len = text.chars().count();
            let mid = 1 + split % (len - 1);
            let e1 = Edit { start: mid.saturating_sub(1 + w1), end: mid.saturating_sub(1), text: t1 };
            let e2 = Edit { start: mid, end: (mid + w2).min(len), text: t2 };

            let mut a = Buffer::new(&text);
            a.apply(0, e1.clone(), Origin::User).unwrap();
            a.apply(0, e2.clone(), Origin::User).unwrap();
            let mut b = Buffer::new(&text);
            b.apply(0, e2, Origin::User).unwrap();
            b.apply(0, e1, Origin::User).unwrap();
            prop_assert_eq!(a.text(), b.text());
        }

        /// Rebasing never produces an out-of-range edit, whatever the history.
        #[test]
        fn edt_001_rebase_stays_in_range(text in "[a-z\n]{0,30}", edits in proptest::collection::vec((0usize..40, 0usize..40, "[a-z]{0,3}"), 1..8), late in (0usize..40, 0usize..40, "[a-z]{0,3}")) {
            let mut b = Buffer::new(&text);
            for (x, y, t) in edits {
                let len = b.len_chars();
                let (s, e) = (x.min(y).min(len), x.max(y).min(len));
                let v = b.version();
                b.apply(v, Edit { start: s, end: e, text: t }, Origin::User).unwrap();
            }
            let len0 = text.chars().count();
            let (s, e) = (late.0.min(late.1).min(len0), late.0.max(late.1).min(len0));
            let ok = b.apply(0, Edit { start: s, end: e, text: late.2 }, Origin::User).is_ok();
            prop_assert!(ok);
        }

        #[test]
        fn edt_001_arbitrary_single_edit(text in "[a-z\n]{0,20}", e in arb_edit(20)) {
            let mut b = Buffer::new(&text);
            let len = b.len_chars();
            let r = b.apply(0, e.clone(), Origin::User);
            prop_assert_eq!(r.is_ok(), e.end <= len);
        }
    }
}
