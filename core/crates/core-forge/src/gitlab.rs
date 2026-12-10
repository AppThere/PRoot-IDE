//! GitLab over REST v4.

use async_trait::async_trait;
use reqwest::Method;
use serde::Deserialize;
use serde_json::json;

use crate::forge::{Forge, ReviewFilter};
use crate::http::Http;
use crate::types::*;

pub struct GitLab {
    http: Http,
    instance: Instance,
}

impl GitLab {
    pub fn new(http: Http, instance: Instance) -> Self {
        Self { http, instance }
    }

    fn project(repo: &str) -> String {
        format!("/projects/{}", encode(repo))
    }
}

/// Percent-encodes a project path such as `group/sub/name`.
pub fn encode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

#[derive(Deserialize)]
struct User {
    username: String,
}

#[derive(Deserialize)]
struct Mr {
    iid: u64,
    title: String,
    description: Option<String>,
    state: String,
    #[serde(default)]
    draft: bool,
    source_branch: String,
    target_branch: String,
    author: User,
    web_url: String,
    updated_at: String,
}

impl From<Mr> for Review {
    fn from(m: Mr) -> Self {
        Review {
            number: m.iid,
            draft: m.draft || m.title.starts_with("Draft:"),
            title: m.title,
            body: m.description.unwrap_or_default(),
            state: match m.state.as_str() {
                "merged" => ReviewState::Merged,
                "opened" => ReviewState::Open,
                _ => ReviewState::Closed,
            },
            source_branch: m.source_branch,
            target_branch: m.target_branch,
            author: m.author.username,
            url: m.web_url,
            updated_at: m.updated_at,
        }
    }
}

#[derive(Deserialize)]
struct GlIssue {
    iid: u64,
    title: String,
    description: Option<String>,
    state: String,
    #[serde(default)]
    labels: Vec<String>,
    web_url: String,
    updated_at: String,
}

impl From<GlIssue> for Issue {
    fn from(i: GlIssue) -> Self {
        Issue {
            number: i.iid,
            title: i.title,
            body: i.description.unwrap_or_default(),
            state: if i.state == "opened" {
                IssueState::Open
            } else {
                IssueState::Closed
            },
            labels: i.labels,
            url: i.web_url,
            updated_at: i.updated_at,
        }
    }
}

#[derive(Deserialize)]
struct Note {
    id: u64,
    body: String,
    author: User,
    #[serde(default)]
    system: bool,
}

impl From<Note> for Comment {
    fn from(n: Note) -> Self {
        Comment {
            id: n.id,
            body: n.body,
            author: n.author.username,
        }
    }
}

#[async_trait]
impl Forge for GitLab {
    fn instance(&self) -> &Instance {
        &self.instance
    }

    async fn repo(&self, repo: &str) -> Result<Repo, ForgeError> {
        #[derive(Deserialize)]
        struct P {
            path_with_namespace: String,
            default_branch: Option<String>,
            web_url: String,
            http_url_to_repo: String,
        }
        let p: P = self.http.get(&Self::project(repo)).await?;
        Ok(Repo {
            full_name: p.path_with_namespace,
            default_branch: p.default_branch.unwrap_or_else(|| "main".into()),
            url: p.web_url,
            clone_url: p.http_url_to_repo,
        })
    }

    async fn branches(&self, repo: &str) -> Result<Vec<Branch>, ForgeError> {
        #[derive(Deserialize)]
        struct C {
            id: String,
        }
        #[derive(Deserialize)]
        struct B {
            name: String,
            commit: C,
        }
        let bs: Vec<B> = self
            .http
            .get_all_linked(&format!("{}/repository/branches", Self::project(repo)))
            .await?;
        Ok(bs
            .into_iter()
            .map(|b| Branch {
                name: b.name,
                sha: b.commit.id,
            })
            .collect())
    }

    async fn reviews(&self, repo: &str, filter: ReviewFilter) -> Result<Vec<Review>, ForgeError> {
        let state = match filter {
            ReviewFilter::Open => "opened",
            ReviewFilter::Closed => "closed",
            ReviewFilter::All => "all",
        };
        let mrs: Vec<Mr> = self
            .http
            .get_all_linked(&format!(
                "{}/merge_requests?state={state}",
                Self::project(repo)
            ))
            .await?;
        Ok(mrs.into_iter().map(Into::into).collect())
    }

    async fn review(&self, repo: &str, number: u64) -> Result<Review, ForgeError> {
        Ok(self
            .http
            .get::<Mr>(&format!("{}/merge_requests/{number}", Self::project(repo)))
            .await?
            .into())
    }

    async fn create_draft_review(&self, repo: &str, new: &NewReview) -> Result<Review, ForgeError> {
        let title = if new.title.starts_with("Draft:") {
            new.title.clone()
        } else {
            format!("Draft: {}", new.title)
        };
        let body = json!({"source_branch": new.source_branch, "target_branch": new.target_branch, "title": title, "description": new.body});
        Ok(self
            .http
            .send_json::<Mr>(
                Method::POST,
                &format!("{}/merge_requests", Self::project(repo)),
                &body,
            )
            .await?
            .into())
    }

    async fn review_diff(&self, repo: &str, number: u64) -> Result<String, ForgeError> {
        #[derive(Deserialize)]
        struct D {
            old_path: String,
            new_path: String,
            diff: String,
        }
        let ds: Vec<D> = self
            .http
            .get_all_linked(&format!(
                "{}/merge_requests/{number}/diffs",
                Self::project(repo)
            ))
            .await?;
        Ok(ds
            .into_iter()
            .map(|d| format!("--- a/{}\n+++ b/{}\n{}", d.old_path, d.new_path, d.diff))
            .collect::<Vec<_>>()
            .join(""))
    }

    async fn review_comments(&self, repo: &str, number: u64) -> Result<Vec<Comment>, ForgeError> {
        let notes: Vec<Note> = self
            .http
            .get_all_linked(&format!(
                "{}/merge_requests/{number}/notes",
                Self::project(repo)
            ))
            .await?;
        Ok(notes
            .into_iter()
            .filter(|n| !n.system)
            .map(Into::into)
            .collect())
    }

    async fn comment_review(
        &self,
        repo: &str,
        number: u64,
        body: &str,
    ) -> Result<Comment, ForgeError> {
        Ok(self
            .http
            .send_json::<Note>(
                Method::POST,
                &format!("{}/merge_requests/{number}/notes", Self::project(repo)),
                &json!({"body": body}),
            )
            .await?
            .into())
    }

    async fn inline_review(
        &self,
        repo: &str,
        number: u64,
        comments: &[InlineComment],
    ) -> Result<(), ForgeError> {
        #[derive(Deserialize)]
        struct Refs {
            base_sha: String,
            start_sha: String,
            head_sha: String,
        }
        #[derive(Deserialize)]
        struct MrRefs {
            diff_refs: Refs,
        }
        let refs = self
            .http
            .get::<MrRefs>(&format!("{}/merge_requests/{number}", Self::project(repo)))
            .await?
            .diff_refs;
        for c in comments {
            let body = json!({
                "body": c.body,
                "position": {
                    "position_type": "text",
                    "base_sha": refs.base_sha, "start_sha": refs.start_sha, "head_sha": refs.head_sha,
                    "new_path": c.path, "old_path": c.path, "new_line": c.line,
                }
            });
            self.http
                .send_json::<serde_json::Value>(
                    Method::POST,
                    &format!(
                        "{}/merge_requests/{number}/discussions",
                        Self::project(repo)
                    ),
                    &body,
                )
                .await?;
        }
        Ok(())
    }

    async fn approve(&self, repo: &str, number: u64) -> Result<(), ForgeError> {
        self.http
            .send(
                Method::POST,
                &format!("{}/merge_requests/{number}/approve", Self::project(repo)),
                None,
            )
            .await?;
        Ok(())
    }

    async fn merge(&self, repo: &str, number: u64) -> Result<(), ForgeError> {
        self.http
            .send(
                Method::PUT,
                &format!("{}/merge_requests/{number}/merge", Self::project(repo)),
                None,
            )
            .await?;
        Ok(())
    }

    async fn issues(&self, repo: &str, open_only: bool) -> Result<Vec<Issue>, ForgeError> {
        let state = if open_only { "opened" } else { "all" };
        let is: Vec<GlIssue> = self
            .http
            .get_all_linked(&format!("{}/issues?state={state}", Self::project(repo)))
            .await?;
        Ok(is.into_iter().map(Into::into).collect())
    }

    async fn issue(&self, repo: &str, number: u64) -> Result<Issue, ForgeError> {
        Ok(self
            .http
            .get::<GlIssue>(&format!("{}/issues/{number}", Self::project(repo)))
            .await?
            .into())
    }

    async fn create_issue(
        &self,
        repo: &str,
        title: &str,
        body: &str,
        labels: &[String],
    ) -> Result<Issue, ForgeError> {
        let req = json!({"title": title, "description": body, "labels": labels.join(",")});
        Ok(self
            .http
            .send_json::<GlIssue>(
                Method::POST,
                &format!("{}/issues", Self::project(repo)),
                &req,
            )
            .await?
            .into())
    }

    async fn comment_issue(
        &self,
        repo: &str,
        number: u64,
        body: &str,
    ) -> Result<Comment, ForgeError> {
        Ok(self
            .http
            .send_json::<Note>(
                Method::POST,
                &format!("{}/issues/{number}/notes", Self::project(repo)),
                &json!({"body": body}),
            )
            .await?
            .into())
    }

    async fn edit_issue(
        &self,
        repo: &str,
        number: u64,
        title: Option<&str>,
        body: Option<&str>,
    ) -> Result<Issue, ForgeError> {
        let mut req = serde_json::Map::new();
        if let Some(t) = title {
            req.insert("title".into(), t.into());
        }
        if let Some(b) = body {
            req.insert("description".into(), b.into());
        }
        Ok(self
            .http
            .send_json::<GlIssue>(
                Method::PUT,
                &format!("{}/issues/{number}", Self::project(repo)),
                &req,
            )
            .await?
            .into())
    }

    async fn ci_runs(&self, repo: &str, branch: Option<&str>) -> Result<Vec<CiRun>, ForgeError> {
        #[derive(Deserialize)]
        struct P {
            id: u64,
            status: String,
            #[serde(rename = "ref")]
            branch: String,
            sha: String,
            web_url: String,
        }
        let mut path = format!("{}/pipelines", Self::project(repo));
        if let Some(b) = branch {
            path = format!("{path}?ref={}", encode(b));
        }
        // Newest first; one page is the useful window.
        let ps: Vec<P> = self
            .http
            .get(&crate::http::with_query(&path, "per_page=20"))
            .await?;
        Ok(ps
            .into_iter()
            .map(|p| CiRun {
                id: p.id,
                status: CiStatus::from_gitlab(&p.status),
                branch: p.branch,
                sha: p.sha,
                url: p.web_url,
            })
            .collect())
    }

    async fn ci_jobs(&self, repo: &str, run: u64) -> Result<Vec<CiJob>, ForgeError> {
        #[derive(Deserialize)]
        struct J {
            id: u64,
            name: String,
            status: String,
        }
        let js: Vec<J> = self
            .http
            .get_all_linked(&format!("{}/pipelines/{run}/jobs", Self::project(repo)))
            .await?;
        Ok(js
            .into_iter()
            .map(|j| CiJob {
                id: j.id,
                name: j.name,
                status: CiStatus::from_gitlab(&j.status),
            })
            .collect())
    }

    async fn job_log(&self, repo: &str, job: u64) -> Result<String, ForgeError> {
        self.http
            .get_text(&format!("{}/jobs/{job}/trace", Self::project(repo)))
            .await
    }

    async fn retry_run(&self, repo: &str, run: u64) -> Result<(), ForgeError> {
        self.http
            .send(
                Method::POST,
                &format!("{}/pipelines/{run}/retry", Self::project(repo)),
                None,
            )
            .await?;
        Ok(())
    }

    async fn releases(&self, repo: &str) -> Result<Vec<Release>, ForgeError> {
        #[derive(Deserialize)]
        struct R {
            tag_name: String,
            name: Option<String>,
            description: Option<String>,
        }
        let rs: Vec<R> = self
            .http
            .get_all_linked(&format!("{}/releases", Self::project(repo)))
            .await?;
        Ok(rs
            .into_iter()
            .map(|r| Release {
                name: r.name.unwrap_or_else(|| r.tag_name.clone()),
                tag: r.tag_name,
                body: r.description.unwrap_or_default(),
            })
            .collect())
    }

    /// GitLab's to-do list stands in for notifications.
    async fn notifications(&self) -> Result<Vec<Notification>, ForgeError> {
        #[derive(Deserialize)]
        struct T {
            id: u64,
            action_name: String,
            target_type: String,
            body: Option<String>,
            target_url: String,
            state: String,
        }
        let ts: Vec<T> = self.http.get_all_linked("/todos").await?;
        Ok(ts
            .into_iter()
            .map(|t| Notification {
                id: t.id.to_string(),
                title: t.body.unwrap_or_default(),
                kind: format!("{}:{}", t.target_type, t.action_name),
                url: t.target_url,
                unread: t.state == "pending",
            })
            .collect())
    }
}
