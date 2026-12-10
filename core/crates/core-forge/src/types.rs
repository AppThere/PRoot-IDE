//! Forge-neutral types (FRG-001). GitLab merge requests and Gitea/Forgejo pull
//! requests are both a [`Review`].

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForgeKind {
    GitLab,
    Gitea,
    Forgejo,
}

/// What the server can do, detected on add (FRG-002). Features a server lacks
/// are hidden by the UI and refused by the client, never half-broken.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub ci_runs: bool,
    pub ci_logs: bool,
    pub ci_retry: bool,
    pub ci_dispatch: bool,
    pub draft_reviews: bool,
    pub approvals: bool,
    pub repo_scoped_tokens: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Instance {
    pub base_url: String,
    pub kind: ForgeKind,
    pub version: String,
    pub capabilities: Capabilities,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repo {
    pub full_name: String,
    pub default_branch: String,
    pub url: String,
    pub clone_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branch {
    pub name: String,
    pub sha: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    Open,
    Closed,
    Merged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    pub number: u64,
    pub title: String,
    pub body: String,
    pub state: ReviewState,
    pub draft: bool,
    pub source_branch: String,
    pub target_branch: String,
    pub author: String,
    pub url: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewReview {
    pub source_branch: String,
    pub target_branch: String,
    pub title: String,
    pub body: String,
}

/// An inline comment anchored to a line of the new side of a diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InlineComment {
    pub path: String,
    pub line: u32,
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueState {
    Open,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub body: String,
    pub state: IssueState,
    pub labels: Vec<String>,
    pub url: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub id: u64,
    pub body: String,
    pub author: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiStatus {
    Pending,
    Running,
    Success,
    Failed,
    Canceled,
    Skipped,
    Manual,
    Unknown,
}

impl CiStatus {
    /// Still going: a TokenMaxxing wait signal (FRG-007, TOK-001).
    pub fn is_pending(self) -> bool {
        matches!(self, CiStatus::Pending | CiStatus::Running)
    }

    pub fn from_gitlab(s: &str) -> Self {
        match s {
            "created" | "waiting_for_resource" | "preparing" | "pending" | "scheduled" => {
                CiStatus::Pending
            }
            "running" => CiStatus::Running,
            "success" => CiStatus::Success,
            "failed" => CiStatus::Failed,
            "canceled" | "canceling" => CiStatus::Canceled,
            "skipped" => CiStatus::Skipped,
            "manual" => CiStatus::Manual,
            _ => CiStatus::Unknown,
        }
    }

    /// Gitea/Forgejo Actions report `status` and, once done, `conclusion`.
    pub fn from_gitea(status: &str, conclusion: Option<&str>) -> Self {
        match (status, conclusion.unwrap_or("")) {
            (_, "success") => CiStatus::Success,
            (_, "failure") => CiStatus::Failed,
            (_, "cancelled") => CiStatus::Canceled,
            (_, "skipped") => CiStatus::Skipped,
            ("success", _) => CiStatus::Success,
            ("failure", _) => CiStatus::Failed,
            ("cancelled", _) => CiStatus::Canceled,
            ("skipped", _) => CiStatus::Skipped,
            ("queued" | "waiting" | "blocked" | "pending", _) => CiStatus::Pending,
            ("in_progress" | "running", _) => CiStatus::Running,
            _ => CiStatus::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiRun {
    pub id: u64,
    pub status: CiStatus,
    pub branch: String,
    pub sha: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiJob {
    pub id: u64,
    pub name: String,
    pub status: CiStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub tag: String,
    pub name: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub url: String,
    pub unread: bool,
}

#[derive(Debug, Error)]
pub enum ForgeError {
    #[error("{0} is not supported: this app integrates with GitLab, Gitea and Forgejo only")]
    UnsupportedHost(String),
    #[error("{0} is not available on this server")]
    Unsupported(&'static str),
    #[error("could not identify a GitLab, Gitea or Forgejo server at {0}")]
    Unknown(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("authentication failed; check the token or sign in again")]
    Unauthorized,
    #[error("rate limited by the server")]
    RateLimited,
    #[error("{item} changed on the server since it was queued")]
    Conflict { item: String },
    #[error("server error {status}: {body}")]
    Http { status: u16, body: String },
    #[error("invalid configuration: {0}")]
    Config(String),
    #[error(transparent)]
    Transport(#[from] reqwest::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}
