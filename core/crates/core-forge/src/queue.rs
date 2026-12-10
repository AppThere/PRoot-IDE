//! FRG-008: write actions taken offline queue locally and replay when the
//! instance is reachable, with conflict detection on edited items.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::forge::Forge;
use crate::types::ForgeError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum QueuedWrite {
    CommentReview {
        repo: String,
        number: u64,
        body: String,
    },
    CommentIssue {
        repo: String,
        number: u64,
        body: String,
    },
    /// `base_updated_at` is the issue's `updated_at` when the user edited it.
    EditIssue {
        repo: String,
        number: u64,
        title: Option<String>,
        body: Option<String>,
        base_updated_at: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedItem {
    pub id: u64,
    /// The instance base URL the write is for.
    pub instance: String,
    pub write: QueuedWrite,
}

#[derive(Debug, Default)]
pub struct ReplayReport {
    pub applied: Vec<QueuedItem>,
    /// Changed on the server since queued: shown to the user, not retried.
    pub conflicts: Vec<QueuedItem>,
    /// Rejected by the server for other reasons (deleted item, revoked token).
    pub failed: Vec<(QueuedItem, String)>,
    /// Still waiting because the server is unreachable.
    pub pending: usize,
}

pub struct OfflineQueue {
    path: PathBuf,
    items: Vec<QueuedItem>,
}

impl OfflineQueue {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, ForgeError> {
        let path = path.into();
        let items = match std::fs::read_to_string(&path) {
            Ok(text) => text
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(serde_json::from_str)
                .collect::<Result<_, _>>()?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self { path, items })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn items(&self) -> &[QueuedItem] {
        &self.items
    }

    pub fn push(&mut self, instance: &str, write: QueuedWrite) -> Result<u64, ForgeError> {
        let id = self.items.iter().map(|i| i.id).max().unwrap_or(0) + 1;
        self.items.push(QueuedItem {
            id,
            instance: instance.to_string(),
            write,
        });
        self.persist()?;
        Ok(id)
    }

    fn persist(&self) -> Result<(), ForgeError> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut text = String::new();
        for i in &self.items {
            text.push_str(&serde_json::to_string(i)?);
            text.push('\n');
        }
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(tmp, &self.path)?;
        Ok(())
    }

    /// Replays this instance's writes in order. Stops at the first transport
    /// failure so ordering is preserved.
    pub async fn replay(&mut self, forge: &dyn Forge) -> Result<ReplayReport, ForgeError> {
        let base = forge.instance().base_url.clone();
        let mut report = ReplayReport::default();
        let mut keep = Vec::new();
        let mut offline = false;
        for item in std::mem::take(&mut self.items) {
            if item.instance != base || offline {
                if item.instance == base {
                    report.pending += 1;
                }
                keep.push(item);
                continue;
            }
            match apply(forge, &item.write).await {
                Ok(true) => report.applied.push(item),
                Ok(false) => report.conflicts.push(item),
                Err(e) if is_transient(&e) => {
                    offline = true;
                    report.pending += 1;
                    keep.push(item);
                }
                Err(e) => report.failed.push((item, e.to_string())),
            }
        }
        self.items = keep;
        self.persist()?;
        Ok(report)
    }
}

fn is_transient(e: &ForgeError) -> bool {
    match e {
        ForgeError::Transport(_) | ForgeError::RateLimited => true,
        ForgeError::Http { status, .. } => *status >= 500,
        _ => false,
    }
}

/// `Ok(false)` on a conflict.
async fn apply(forge: &dyn Forge, w: &QueuedWrite) -> Result<bool, ForgeError> {
    match w {
        QueuedWrite::CommentReview { repo, number, body } => forge
            .comment_review(repo, *number, body)
            .await
            .map(|_| true),
        QueuedWrite::CommentIssue { repo, number, body } => {
            forge.comment_issue(repo, *number, body).await.map(|_| true)
        }
        QueuedWrite::EditIssue {
            repo,
            number,
            title,
            body,
            base_updated_at,
        } => {
            let current = forge.issue(repo, *number).await?;
            if current.updated_at != *base_updated_at {
                return Ok(false);
            }
            forge
                .edit_issue(repo, *number, title.as_deref(), body.as_deref())
                .await
                .map(|_| true)
        }
    }
}
