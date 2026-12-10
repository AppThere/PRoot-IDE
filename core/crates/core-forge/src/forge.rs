//! The `Forge` trait (FRG-001).

use async_trait::async_trait;

use crate::types::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewFilter {
    Open,
    Closed,
    All,
}

#[async_trait]
pub trait Forge: Send + Sync {
    fn instance(&self) -> &Instance;

    fn capabilities(&self) -> &Capabilities {
        &self.instance().capabilities
    }

    // Repositories and branches.
    async fn repo(&self, repo: &str) -> Result<Repo, ForgeError>;
    async fn branches(&self, repo: &str) -> Result<Vec<Branch>, ForgeError>;

    // Merge/pull requests.
    async fn reviews(&self, repo: &str, filter: ReviewFilter) -> Result<Vec<Review>, ForgeError>;
    async fn review(&self, repo: &str, number: u64) -> Result<Review, ForgeError>;
    /// Always opened as a draft (FRG-005).
    async fn create_draft_review(&self, repo: &str, new: &NewReview) -> Result<Review, ForgeError>;
    async fn review_diff(&self, repo: &str, number: u64) -> Result<String, ForgeError>;
    async fn review_comments(&self, repo: &str, number: u64) -> Result<Vec<Comment>, ForgeError>;
    async fn comment_review(
        &self,
        repo: &str,
        number: u64,
        body: &str,
    ) -> Result<Comment, ForgeError>;
    async fn inline_review(
        &self,
        repo: &str,
        number: u64,
        comments: &[InlineComment],
    ) -> Result<(), ForgeError>;
    async fn approve(&self, repo: &str, number: u64) -> Result<(), ForgeError>;
    async fn merge(&self, repo: &str, number: u64) -> Result<(), ForgeError>;

    // Issues.
    async fn issues(&self, repo: &str, open_only: bool) -> Result<Vec<Issue>, ForgeError>;
    async fn issue(&self, repo: &str, number: u64) -> Result<Issue, ForgeError>;
    async fn create_issue(
        &self,
        repo: &str,
        title: &str,
        body: &str,
        labels: &[String],
    ) -> Result<Issue, ForgeError>;
    async fn comment_issue(
        &self,
        repo: &str,
        number: u64,
        body: &str,
    ) -> Result<Comment, ForgeError>;
    async fn edit_issue(
        &self,
        repo: &str,
        number: u64,
        title: Option<&str>,
        body: Option<&str>,
    ) -> Result<Issue, ForgeError>;

    // CI.
    async fn ci_runs(&self, repo: &str, branch: Option<&str>) -> Result<Vec<CiRun>, ForgeError>;
    async fn ci_jobs(&self, repo: &str, run: u64) -> Result<Vec<CiJob>, ForgeError>;
    async fn job_log(&self, repo: &str, job: u64) -> Result<String, ForgeError>;
    async fn retry_run(&self, repo: &str, run: u64) -> Result<(), ForgeError>;

    // Releases and notifications.
    async fn releases(&self, repo: &str) -> Result<Vec<Release>, ForgeError>;
    async fn notifications(&self) -> Result<Vec<Notification>, ForgeError>;
}
