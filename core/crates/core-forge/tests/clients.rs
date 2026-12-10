//! Forge clients against mock servers (FRG-001, FRG-002, FRG-008, FRG-009).

use core_forge::queue::{OfflineQueue, QueuedWrite};
use core_forge::{
    ClientOptions, Credential, ForgeError, ForgeKind, NewReview, ReviewFilter, ReviewState, connect,
};
use serde_json::json;
use wiremock::matchers::{body_partial_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

async fn gitlab() -> MockServer {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v4/version"))
        .and(header("PRIVATE-TOKEN", "glpat-x"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"version": "17.5.1", "revision": "abc"})),
        )
        .mount(&s)
        .await;
    s
}

async fn gitea(version: &str, forgejo: bool) -> MockServer {
    let s = MockServer::start().await;
    if forgejo {
        Mock::given(method("GET"))
            .and(path("/api/forgejo/v1/version"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"version": version})))
            .mount(&s)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/api/v1/version"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"version": version})))
        .mount(&s)
        .await;
    s
}

fn mr(iid: u64, title: &str) -> serde_json::Value {
    json!({"iid": iid, "title": title, "description": null, "state": "opened", "draft": false,
        "source_branch": "feat", "target_branch": "main", "author": {"username": "ada"},
        "web_url": format!("https://g/mr/{iid}"), "updated_at": "2026-12-01T00:00:00Z"})
}

#[tokio::test]
async fn frg_002_detects_each_forge() {
    let gl = gitlab().await;
    let f = connect(
        &gl.uri(),
        Credential::Token("glpat-x".into()),
        &ClientOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(f.instance().kind, ForgeKind::GitLab);
    assert_eq!(f.instance().version, "17.5.1");

    let gt = gitea("1.22.3", false).await;
    let f = connect(&gt.uri(), Credential::None, &ClientOptions::default())
        .await
        .unwrap();
    assert_eq!(f.instance().kind, ForgeKind::Gitea);
    assert!(
        !f.capabilities().ci_runs,
        "old Gitea hides CI rather than breaking"
    );

    let fj = gitea("11.0.1+gitea-1.22.0", true).await;
    let f = connect(&fj.uri(), Credential::None, &ClientOptions::default())
        .await
        .unwrap();
    assert_eq!(f.instance().kind, ForgeKind::Forgejo);

    let nothing = MockServer::start().await;
    assert!(matches!(
        connect(&nothing.uri(), Credential::None, &ClientOptions::default()).await,
        Err(ForgeError::Unknown(_))
    ));
}

#[tokio::test]
async fn frg_011_github_is_never_contacted() {
    let r = connect(
        "https://github.com",
        Credential::Token("t".into()),
        &ClientOptions::default(),
    )
    .await;
    assert!(matches!(r, Err(ForgeError::UnsupportedHost(_))));
}

#[tokio::test]
async fn frg_009_gitlab_follows_link_pagination() {
    let s = gitlab().await;
    let next = format!(
        "<{}/api/v4/projects/grp%2Fapp/merge_requests?state=opened&per_page=100&page=2>; rel=\"next\"",
        s.uri()
    );
    Mock::given(method("GET"))
        .and(path("/api/v4/projects/grp%2Fapp/merge_requests"))
        .and(query_param("page", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([mr(3, "third")])))
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v4/projects/grp%2Fapp/merge_requests"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("link", next.as_str())
                .set_body_json(json!([mr(1, "first"), mr(2, "Draft: second")])),
        )
        .mount(&s)
        .await;
    let f = connect(
        &s.uri(),
        Credential::Token("glpat-x".into()),
        &ClientOptions::default(),
    )
    .await
    .unwrap();
    let rs = f.reviews("grp/app", ReviewFilter::Open).await.unwrap();
    assert_eq!(
        rs.iter().map(|r| r.number).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert!(rs[1].draft && !rs[0].draft);
    assert_eq!(rs[0].state, ReviewState::Open);
}

#[tokio::test]
async fn frg_009_gitea_pages_until_short_page_and_retries_rate_limits() {
    let s = gitea("1.24.0", false).await;
    struct Pages;
    impl Respond for Pages {
        fn respond(&self, req: &Request) -> ResponseTemplate {
            let page: usize = req
                .url
                .query_pairs()
                .find(|(k, _)| k == "page")
                .map(|(_, v)| v.parse().unwrap())
                .unwrap();
            let n = if page < 3 { 50 } else { 7 };
            let items: Vec<_> = (0..n)
                .map(|i| json!({"number": (page - 1) * 50 + i + 1, "title": "t", "body": "", "state": "open", "labels": [{"name": "bug"}], "html_url": "u", "updated_at": "x"}))
                .collect();
            ResponseTemplate::new(200).set_body_json(items)
        }
    }
    // The first request is rate limited once.
    Mock::given(method("GET"))
        .and(path("/api/v1/repos/acme/app/issues"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "0"))
        .up_to_n_times(1)
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/repos/acme/app/issues"))
        .respond_with(Pages)
        .mount(&s)
        .await;
    let f = connect(
        &s.uri(),
        Credential::Token("tok".into()),
        &ClientOptions::default(),
    )
    .await
    .unwrap();
    let is = f.issues("acme/app", true).await.unwrap();
    assert_eq!(is.len(), 107);
    assert_eq!(is[0].labels, vec!["bug"]);
}

#[tokio::test]
async fn frg_005_reviews_open_as_drafts() {
    let gl = gitlab().await;
    Mock::given(method("POST"))
        .and(path("/api/v4/projects/grp%2Fapp/merge_requests"))
        .and(body_partial_json(json!({"title": "Draft: Add parser"})))
        .respond_with(ResponseTemplate::new(201).set_body_json(mr(9, "Draft: Add parser")))
        .mount(&gl)
        .await;
    let f = connect(
        &gl.uri(),
        Credential::Token("glpat-x".into()),
        &ClientOptions::default(),
    )
    .await
    .unwrap();
    let new = NewReview {
        source_branch: "feat".into(),
        target_branch: "main".into(),
        title: "Add parser".into(),
        body: "b".into(),
    };
    assert!(f.create_draft_review("grp/app", &new).await.unwrap().draft);

    let gt = gitea("1.24.0", false).await;
    Mock::given(method("POST")).and(path("/api/v1/repos/acme/app/pulls"))
        .and(body_partial_json(json!({"title": "WIP: Add parser", "head": "feat"})))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "number": 4, "title": "WIP: Add parser", "body": "b", "state": "open", "merged": false,
            "head": {"ref": "feat"}, "base": {"ref": "main"}, "user": {"login": "ada"}, "html_url": "u", "updated_at": "x"})))
        .mount(&gt).await;
    let f = connect(
        &gt.uri(),
        Credential::Token("tok".into()),
        &ClientOptions::default(),
    )
    .await
    .unwrap();
    let r = f.create_draft_review("acme/app", &new).await.unwrap();
    assert!(r.draft);
    assert_eq!(r.number, 4);
}

#[tokio::test]
async fn frg_008_offline_queue_replays_and_detects_conflicts() {
    let s = gitea("1.24.0", false).await;
    let dir = tempfile::tempdir().unwrap();
    let mut q = OfflineQueue::open(dir.path().join("queue.jsonl")).unwrap();
    let base = s.uri();
    q.push(
        &base,
        QueuedWrite::CommentIssue {
            repo: "acme/app".into(),
            number: 1,
            body: "queued".into(),
        },
    )
    .unwrap();
    q.push(
        &base,
        QueuedWrite::EditIssue {
            repo: "acme/app".into(),
            number: 2,
            title: Some("new".into()),
            body: None,
            base_updated_at: "t0".into(),
        },
    )
    .unwrap();
    q.push(
        "https://other.example",
        QueuedWrite::CommentIssue {
            repo: "x/y".into(),
            number: 1,
            body: "elsewhere".into(),
        },
    )
    .unwrap();
    assert_eq!(
        OfflineQueue::open(q.path()).unwrap().items().len(),
        3,
        "queue survives restarts"
    );

    Mock::given(method("POST"))
        .and(path("/api/v1/repos/acme/app/issues/1/comments"))
        .respond_with(
            ResponseTemplate::new(201)
                .set_body_json(json!({"id": 10, "body": "queued", "user": {"login": "ada"}})),
        )
        .expect(1)
        .mount(&s)
        .await;
    Mock::given(method("GET")).and(path("/api/v1/repos/acme/app/issues/2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"number": 2, "title": "t", "body": "", "state": "open", "html_url": "u", "updated_at": "t1"})))
        .mount(&s).await;
    Mock::given(method("PATCH"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&s)
        .await;

    let f = connect(
        &base,
        Credential::Token("tok".into()),
        &ClientOptions::default(),
    )
    .await
    .unwrap();
    let report = q.replay(f.as_ref()).await.unwrap();
    assert_eq!(report.applied.len(), 1);
    assert_eq!(
        report.conflicts.len(),
        1,
        "edited on the server since queued"
    );
    assert_eq!(
        q.items().len(),
        1,
        "only the other instance's write remains"
    );
}

#[tokio::test]
async fn frg_007_gitlab_ci_runs_and_logs() {
    let s = gitlab().await;
    Mock::given(method("GET"))
        .and(path("/api/v4/projects/grp%2Fapp/pipelines"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": 5, "status": "running", "ref": "main", "sha": "abc", "web_url": "u"},
            {"id": 4, "status": "failed", "ref": "main", "sha": "abd", "web_url": "u"}])))
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v4/projects/grp%2Fapp/jobs/77/trace"))
        .respond_with(ResponseTemplate::new(200).set_body_string("ok\nerror: boom\n"))
        .mount(&s)
        .await;
    let f = connect(
        &s.uri(),
        Credential::Token("glpat-x".into()),
        &ClientOptions::default(),
    )
    .await
    .unwrap();
    let runs = f.ci_runs("grp/app", None).await.unwrap();
    assert!(
        runs[0].status.is_pending(),
        "a running pipeline is a TokenMaxxing wait signal"
    );
    assert!(!runs[1].status.is_pending());
    assert!(f.job_log("grp/app", 77).await.unwrap().contains("boom"));
}

#[tokio::test]
async fn frg_002_missing_capabilities_are_refused_cleanly() {
    let s = gitea("1.21.0", false).await;
    let f = connect(&s.uri(), Credential::None, &ClientOptions::default())
        .await
        .unwrap();
    assert!(matches!(
        f.ci_runs("acme/app", None).await,
        Err(ForgeError::Unsupported(_))
    ));
}
