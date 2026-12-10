//! Gitea and Forgejo over `/api/v1`. Forgejo keeps Gitea's API, so one client
//! serves both; [`Capabilities`] cover the differences (FRG-002).

use async_trait::async_trait;
use reqwest::Method;
use serde::Deserialize;
use serde_json::json;

use crate::forge::{Forge, ReviewFilter};
use crate::http::Http;
use crate::types::*;

const LIMIT: usize = 50;

pub struct Gitea {
    http: Http,
    instance: Instance,
}

impl Gitea {
    pub fn new(http: Http, instance: Instance) -> Self {
        Self { http, instance }
    }

    fn repo_path(repo: &str) -> Result<String, ForgeError> {
        let (owner, name) = repo
            .split_once('/')
            .ok_or_else(|| ForgeError::Config(format!("expected owner/name, got {repo}")))?;
        let enc = |s: &str| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
        Ok(format!("/repos/{}/{}", enc(owner), enc(name)))
    }

    fn need(&self, flag: bool, what: &'static str) -> Result<(), ForgeError> {
        if flag {
            Ok(())
        } else {
            Err(ForgeError::Unsupported(what))
        }
    }
}

#[derive(Deserialize)]
struct User {
    login: String,
}

#[derive(Deserialize)]
struct Ref {
    #[serde(rename = "ref")]
    name: String,
}

#[derive(Deserialize)]
struct Pr {
    number: u64,
    title: String,
    body: Option<String>,
    state: String,
    #[serde(default)]
    merged: bool,
    #[serde(default)]
    draft: bool,
    head: Ref,
    base: Ref,
    user: User,
    html_url: String,
    updated_at: String,
}

impl From<Pr> for Review {
    fn from(p: Pr) -> Self {
        let wip = ["WIP:", "[WIP]", "Draft:"]
            .iter()
            .any(|m| p.title.starts_with(m));
        Review {
            number: p.number,
            draft: p.draft || wip,
            title: p.title,
            body: p.body.unwrap_or_default(),
            state: if p.merged {
                ReviewState::Merged
            } else if p.state == "open" {
                ReviewState::Open
            } else {
                ReviewState::Closed
            },
            source_branch: p.head.name,
            target_branch: p.base.name,
            author: p.user.login,
            url: p.html_url,
            updated_at: p.updated_at,
        }
    }
}

#[derive(Deserialize)]
struct Label {
    name: String,
}

#[derive(Deserialize)]
struct GtIssue {
    number: u64,
    title: String,
    body: Option<String>,
    state: String,
    #[serde(default)]
    labels: Vec<Label>,
    html_url: String,
    updated_at: String,
}

impl From<GtIssue> for Issue {
    fn from(i: GtIssue) -> Self {
        Issue {
            number: i.number,
            title: i.title,
            body: i.body.unwrap_or_default(),
            state: if i.state == "open" {
                IssueState::Open
            } else {
                IssueState::Closed
            },
            labels: i.labels.into_iter().map(|l| l.name).collect(),
            url: i.html_url,
            updated_at: i.updated_at,
        }
    }
}

#[derive(Deserialize)]
struct GtComment {
    id: u64,
    body: String,
    user: User,
}

impl From<GtComment> for Comment {
    fn from(c: GtComment) -> Self {
        Comment {
            id: c.id,
            body: c.body,
            author: c.user.login,
        }
    }
}

#[async_trait]
impl Forge for Gitea {
    fn instance(&self) -> &Instance {
        &self.instance
    }

    async fn repo(&self, repo: &str) -> Result<Repo, ForgeError> {
        #[derive(Deserialize)]
        struct R {
            full_name: String,
            default_branch: String,
            html_url: String,
            clone_url: String,
        }
        let r: R = self.http.get(&Self::repo_path(repo)?).await?;
        Ok(Repo {
            full_name: r.full_name,
            default_branch: r.default_branch,
            url: r.html_url,
            clone_url: r.clone_url,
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
            .get_all_paged(&format!("{}/branches", Self::repo_path(repo)?), LIMIT)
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
            ReviewFilter::Open => "open",
            ReviewFilter::Closed => "closed",
            ReviewFilter::All => "all",
        };
        let prs: Vec<Pr> = self
            .http
            .get_all_paged(
                &format!("{}/pulls?state={state}", Self::repo_path(repo)?),
                LIMIT,
            )
            .await?;
        Ok(prs.into_iter().map(Into::into).collect())
    }

    async fn review(&self, repo: &str, number: u64) -> Result<Review, ForgeError> {
        Ok(self
            .http
            .get::<Pr>(&format!("{}/pulls/{number}", Self::repo_path(repo)?))
            .await?
            .into())
    }

    async fn create_draft_review(&self, repo: &str, new: &NewReview) -> Result<Review, ForgeError> {
        // Gitea and Forgejo mark drafts with a work-in-progress title prefix.
        let title = if ["WIP:", "[WIP]"].iter().any(|m| new.title.starts_with(m)) {
            new.title.clone()
        } else {
            format!("WIP: {}", new.title)
        };
        let body = json!({"head": new.source_branch, "base": new.target_branch, "title": title, "body": new.body});
        Ok(self
            .http
            .send_json::<Pr>(
                Method::POST,
                &format!("{}/pulls", Self::repo_path(repo)?),
                &body,
            )
            .await?
            .into())
    }

    async fn review_diff(&self, repo: &str, number: u64) -> Result<String, ForgeError> {
        self.http
            .get_text(&format!("{}/pulls/{number}.diff", Self::repo_path(repo)?))
            .await
    }

    async fn review_comments(&self, repo: &str, number: u64) -> Result<Vec<Comment>, ForgeError> {
        let cs: Vec<GtComment> = self
            .http
            .get_all_paged(
                &format!("{}/issues/{number}/comments", Self::repo_path(repo)?),
                LIMIT,
            )
            .await?;
        Ok(cs.into_iter().map(Into::into).collect())
    }

    async fn comment_review(
        &self,
        repo: &str,
        number: u64,
        body: &str,
    ) -> Result<Comment, ForgeError> {
        self.comment_issue(repo, number, body).await
    }

    async fn inline_review(
        &self,
        repo: &str,
        number: u64,
        comments: &[InlineComment],
    ) -> Result<(), ForgeError> {
        let cs: Vec<_> = comments
            .iter()
            .map(|c| json!({"path": c.path, "new_position": c.line, "body": c.body}))
            .collect();
        let body = json!({"event": "COMMENT", "body": "", "comments": cs});
        self.http
            .send_json::<serde_json::Value>(
                Method::POST,
                &format!("{}/pulls/{number}/reviews", Self::repo_path(repo)?),
                &body,
            )
            .await?;
        Ok(())
    }

    async fn approve(&self, repo: &str, number: u64) -> Result<(), ForgeError> {
        self.need(self.instance.capabilities.approvals, "review approval")?;
        let body = json!({"event": "APPROVED", "body": ""});
        self.http
            .send_json::<serde_json::Value>(
                Method::POST,
                &format!("{}/pulls/{number}/reviews", Self::repo_path(repo)?),
                &body,
            )
            .await?;
        Ok(())
    }

    async fn merge(&self, repo: &str, number: u64) -> Result<(), ForgeError> {
        self.http
            .send(
                Method::POST,
                &format!("{}/pulls/{number}/merge", Self::repo_path(repo)?),
                Some(&json!({"Do": "merge"})),
            )
            .await?;
        Ok(())
    }

    async fn issues(&self, repo: &str, open_only: bool) -> Result<Vec<Issue>, ForgeError> {
        let state = if open_only { "open" } else { "all" };
        let is: Vec<GtIssue> = self
            .http
            .get_all_paged(
                &format!(
                    "{}/issues?type=issues&state={state}",
                    Self::repo_path(repo)?
                ),
                LIMIT,
            )
            .await?;
        Ok(is.into_iter().map(Into::into).collect())
    }

    async fn issue(&self, repo: &str, number: u64) -> Result<Issue, ForgeError> {
        Ok(self
            .http
            .get::<GtIssue>(&format!("{}/issues/{number}", Self::repo_path(repo)?))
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
        let issue: Issue = self
            .http
            .send_json::<GtIssue>(
                Method::POST,
                &format!("{}/issues", Self::repo_path(repo)?),
                &json!({"title": title, "body": body}),
            )
            .await?
            .into();
        if !labels.is_empty() {
            // Gitea takes label ids on create; names go through the labels endpoint.
            self.http
                .send_json::<serde_json::Value>(
                    Method::POST,
                    &format!("{}/issues/{}/labels", Self::repo_path(repo)?, issue.number),
                    &json!({"labels": labels}),
                )
                .await?;
        }
        Ok(issue)
    }

    async fn comment_issue(
        &self,
        repo: &str,
        number: u64,
        body: &str,
    ) -> Result<Comment, ForgeError> {
        Ok(self
            .http
            .send_json::<GtComment>(
                Method::POST,
                &format!("{}/issues/{number}/comments", Self::repo_path(repo)?),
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
            req.insert("body".into(), b.into());
        }
        Ok(self
            .http
            .send_json::<GtIssue>(
                Method::PATCH,
                &format!("{}/issues/{number}", Self::repo_path(repo)?),
                &req,
            )
            .await?
            .into())
    }

    async fn ci_runs(&self, repo: &str, branch: Option<&str>) -> Result<Vec<CiRun>, ForgeError> {
        self.need(self.instance.capabilities.ci_runs, "the Actions runs API")?;
        #[derive(Deserialize)]
        struct R {
            id: u64,
            status: String,
            conclusion: Option<String>,
            #[serde(default)]
            head_branch: String,
            #[serde(default)]
            head_sha: String,
            #[serde(default)]
            html_url: String,
        }
        #[derive(Deserialize)]
        struct Rs {
            workflow_runs: Vec<R>,
        }
        let mut path = format!("{}/actions/runs?limit=20", Self::repo_path(repo)?);
        if let Some(b) = branch {
            path = format!(
                "{path}&branch={}",
                url::form_urlencoded::byte_serialize(b.as_bytes()).collect::<String>()
            );
        }
        let rs: Rs = self.http.get(&path).await?;
        Ok(rs
            .workflow_runs
            .into_iter()
            .map(|r| CiRun {
                id: r.id,
                status: CiStatus::from_gitea(&r.status, r.conclusion.as_deref()),
                branch: r.head_branch,
                sha: r.head_sha,
                url: r.html_url,
            })
            .collect())
    }

    async fn ci_jobs(&self, repo: &str, run: u64) -> Result<Vec<CiJob>, ForgeError> {
        self.need(self.instance.capabilities.ci_runs, "the Actions jobs API")?;
        #[derive(Deserialize)]
        struct J {
            id: u64,
            name: String,
            status: String,
            conclusion: Option<String>,
        }
        #[derive(Deserialize)]
        struct Js {
            jobs: Vec<J>,
        }
        let js: Js = self
            .http
            .get(&format!(
                "{}/actions/runs/{run}/jobs",
                Self::repo_path(repo)?
            ))
            .await?;
        Ok(js
            .jobs
            .into_iter()
            .map(|j| CiJob {
                id: j.id,
                name: j.name,
                status: CiStatus::from_gitea(&j.status, j.conclusion.as_deref()),
            })
            .collect())
    }

    async fn job_log(&self, repo: &str, job: u64) -> Result<String, ForgeError> {
        self.need(self.instance.capabilities.ci_logs, "Actions job logs")?;
        self.http
            .get_text(&format!(
                "{}/actions/jobs/{job}/logs",
                Self::repo_path(repo)?
            ))
            .await
    }

    async fn retry_run(&self, _repo: &str, _run: u64) -> Result<(), ForgeError> {
        self.need(self.instance.capabilities.ci_retry, "re-running Actions")?;
        Err(ForgeError::Unsupported("re-running Actions"))
    }

    async fn releases(&self, repo: &str) -> Result<Vec<Release>, ForgeError> {
        #[derive(Deserialize)]
        struct R {
            tag_name: String,
            name: Option<String>,
            body: Option<String>,
        }
        let rs: Vec<R> = self
            .http
            .get_all_paged(&format!("{}/releases", Self::repo_path(repo)?), LIMIT)
            .await?;
        Ok(rs
            .into_iter()
            .map(|r| Release {
                name: r
                    .name
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| r.tag_name.clone()),
                tag: r.tag_name,
                body: r.body.unwrap_or_default(),
            })
            .collect())
    }

    async fn notifications(&self) -> Result<Vec<Notification>, ForgeError> {
        #[derive(Deserialize)]
        struct S {
            title: String,
            #[serde(rename = "type")]
            kind: String,
            #[serde(default)]
            html_url: String,
        }
        #[derive(Deserialize)]
        struct N {
            id: u64,
            unread: bool,
            subject: S,
        }
        let ns: Vec<N> = self.http.get_all_paged("/notifications", LIMIT).await?;
        Ok(ns
            .into_iter()
            .map(|n| Notification {
                id: n.id.to_string(),
                title: n.subject.title,
                kind: n.subject.kind,
                url: n.subject.html_url,
                unread: n.unread,
            })
            .collect())
    }
}
