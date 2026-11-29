use super::client::OctocrabClient;
use super::fake::{json, route, serve, Reply};
use super::*;
use serde_json::{json as j, Value};

const TOKEN: &str = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";

fn repo() -> RepoRef {
    RepoRef::new("acme", "conduit").unwrap()
}

fn issue(n: u64, title: &str, pr: bool) -> Value {
    let mut v = j!({
        "number": n, "title": title, "state": "open", "body": format!("body of {n}"),
        "labels": [{"name": "conduit:auto"}, {"name": "bug"}], "assignees": [{"login": "octo"}],
        "user": {"login": "sarah"}, "comments": 2, "html_url": format!("https://github.com/acme/conduit/issues/{n}"),
        "created_at": "2026-11-01T10:00:00Z", "updated_at": "2026-11-02T10:00:00Z"
    });
    if pr {
        v["pull_request"] = j!({"url": "x"});
    }
    v
}

fn rate_headers(r: Reply, remaining: u32) -> Reply {
    r.with("x-ratelimit-limit", "5000").with("x-ratelimit-remaining", &remaining.to_string()).with("x-ratelimit-reset", "1893456000")
}

// ------------------------------------------------------------------ pure helpers

#[test]
fn remote_urls_of_every_common_shape_parse_and_credentials_are_dropped() {
    let ok = |u: &str| parse_remote_url(u).map(|(h, r)| (h, r.slug()));
    let want = Some(("github.com".to_string(), "acme/conduit".to_string()));
    assert_eq!(ok("https://github.com/acme/conduit.git"), want);
    assert_eq!(ok("https://github.com/acme/conduit"), want);
    assert_eq!(ok("https://github.com/acme/conduit/"), want);
    assert_eq!(ok("git@github.com:acme/conduit.git"), want);
    assert_eq!(ok("ssh://git@github.com/acme/conduit.git"), want);
    assert_eq!(ok("ssh://git@github.com:22/acme/conduit.git"), want);
    assert_eq!(ok("git://github.com/acme/conduit.git"), want);
    assert_eq!(ok("https://x-access-token:ghp_secret@github.com/acme/conduit.git"), want);
    assert_eq!(ok("https://GitHub.com/acme/conduit.git"), want);
    assert_eq!(ok("https://ghe.corp.example/acme/conduit.git"), Some(("ghe.corp.example".into(), "acme/conduit".into())));
    assert_eq!(ok("https://github.com/acme/my.repo_name-2.git"), Some(("github.com".into(), "acme/my.repo_name-2".into())));
}

#[test]
fn local_paths_and_odd_urls_are_not_repositories() {
    for bad in ["C:/dev/conduit", r"C:\dev\conduit", "/home/me/conduit", "../conduit", "origin", "", "https://github.com/acme", "https://github.com/acme/conduit/extra", "https://github.com/../conduit", "git@github.com:acme", "file:///c/dev/conduit"] {
        assert_eq!(parse_remote_url(bad), None, "{bad}");
    }
}

#[test]
fn repo_refs_are_validated_so_they_are_safe_in_a_url_path() {
    assert!(RepoRef::parse("acme/conduit").is_ok());
    assert!(RepoRef::parse(" acme/conduit ").is_ok());
    for bad in ["", "acme", "acme/", "/conduit", "a/b/c", "acme/con duit", "acme/../x", "acme/..", "-acme/x", "ac me/x", "acme/con?x=1", "acme/con#x", "acme/con%2fduit", "acme/cön"] {
        assert!(RepoRef::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn ci_state_is_failure_over_pending_over_success() {
    let run = |s: &str, c: Option<&str>| CheckRun { name: "x".into(), status: s.into(), conclusion: c.map(str::to_string), url: String::new() };
    assert_eq!(summarize_checks(vec![]).state, "none");
    assert_eq!(summarize_checks(vec![run("completed", Some("success")), run("completed", Some("skipped")), run("completed", Some("neutral"))]).state, "success");
    assert_eq!(summarize_checks(vec![run("completed", Some("success")), run("in_progress", None)]).state, "pending");
    assert_eq!(summarize_checks(vec![run("queued", None)]).state, "pending");
    assert_eq!(summarize_checks(vec![run("in_progress", None), run("completed", Some("failure"))]).state, "failure");
    for bad in ["failure", "timed_out", "cancelled", "action_required", "startup_failure"] {
        assert_eq!(summarize_checks(vec![run("completed", Some(bad))]).state, "failure", "{bad}");
    }
    assert_eq!(status_as_run("ci/legacy", "error", "").conclusion.as_deref(), Some("failure"));
    assert_eq!(status_as_run("ci/legacy", "pending", "").status, "in_progress");
}

// ------------------------------------------------------------------ the client on the wire

#[tokio::test]
async fn whoami_sends_the_bearer_token_and_reads_scopes_expiry_and_rate_limit() {
    let fake = serve(vec![route("GET", "/user", vec![rate_headers(json(200, j!({"login": "octo", "name": "Octo Cat"})), 4999).with("x-oauth-scopes", "repo, read:org").with("github-authentication-token-expiration", "2027-01-01 00:00:00 UTC")])]).await;
    let c = OctocrabClient::new(&fake.base_url, TOKEN).unwrap();
    let w = c.whoami().await.unwrap();
    assert_eq!((w.login.as_str(), w.name.as_deref()), ("octo", Some("Octo Cat")));
    assert_eq!(w.scopes, vec!["repo", "read:org"]);
    assert_eq!(w.token_expires_at.as_deref(), Some("2027-01-01 00:00:00 UTC"));
    assert_eq!(w.rate, Some(RateLimit { limit: 5000, remaining: 4999, reset_at: 1893456000 }));
    assert_eq!(c.rate().unwrap().remaining, 4999, "the client remembers the latest rate limit");
    let reqs = fake.recorded();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].header("authorization"), Some(format!("Bearer {TOKEN}").as_str()), "the PAT must actually be sent");
    assert_eq!(reqs[0].header("x-github-api-version"), Some("2022-11-28"));
}

#[tokio::test]
async fn an_enterprise_base_path_is_kept_in_front_of_every_request() {
    let fake = serve(vec![route("GET", "/api/v3/user", vec![json(200, j!({"login": "octo"}))])]).await;
    let c = OctocrabClient::new(&format!("{}/api/v3", fake.base_url), TOKEN).unwrap();
    assert_eq!(c.whoami().await.unwrap().login, "octo");
    assert_eq!(fake.recorded()[0].target, "/api/v3/user");
}

#[tokio::test]
async fn list_issues_hides_pull_requests_encodes_labels_and_pages_until_the_limit() {
    let page1 = j!([issue(1, "one", false), issue(2, "a pr", true), issue(3, "three", false)]);
    let page2 = j!([issue(4, "four", false), issue(5, "five", false), issue(6, "six", true)]);
    let fake = serve(vec![route("GET", "/repos/acme/conduit/issues?", vec![json(200, page1), json(200, page2)])]).await;
    let c = OctocrabClient::new(&fake.base_url, TOKEN).unwrap();
    let got = c.list_issues(&repo(), &IssueQuery { state: "open".into(), labels: vec!["conduit:auto".into()], limit: 3 }).await.unwrap();
    assert_eq!(got.iter().map(|i| i.number).collect::<Vec<_>>(), vec![1, 3, 4], "PRs are skipped, limit respected");
    assert_eq!(got[0].labels, vec!["conduit:auto", "bug"]);
    assert_eq!((got[0].author.as_str(), got[0].assignees.clone()), ("sarah", vec!["octo".to_string()]));
    let reqs = fake.recorded();
    assert_eq!(reqs.len(), 2, "a short first page triggers exactly one more request");
    assert!(reqs[0].target.contains("labels=conduit%3Aauto"), "{}", reqs[0].target);
    assert!(reqs[0].target.contains("state=open") && reqs[0].target.contains("per_page=3") && reqs[0].target.contains("page=1"));
    assert!(reqs[1].target.contains("page=2"));
}

#[tokio::test]
async fn list_issues_stops_when_a_page_is_short_and_rejects_a_bad_state_without_a_request() {
    let fake = serve(vec![route("GET", "/repos/acme/conduit/issues?", vec![json(200, j!([issue(1, "one", false)]))])]).await;
    let c = OctocrabClient::new(&fake.base_url, TOKEN).unwrap();
    let got = c.list_issues(&repo(), &IssueQuery { state: "".into(), labels: vec![], limit: 20 }).await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(fake.recorded().len(), 1);
    assert!(fake.recorded()[0].target.contains("state=open"), "empty state means open");
    let err = c.list_issues(&repo(), &IssueQuery { state: "bogus".into(), labels: vec![], limit: 5 }).await.unwrap_err();
    assert!(matches!(err, GhError::Invalid(_)));
    assert_eq!(fake.recorded().len(), 1);
}

#[tokio::test]
async fn get_issue_collects_comments_and_says_when_there_are_more() {
    let comments = j!([{"id": 1, "user": {"login": "bob"}, "body": "me too", "created_at": "t1"}]);
    let fake = serve(vec![
        route("GET", "/repos/acme/conduit/issues/7/comments", vec![json(200, comments)]),
        route("GET", "/repos/acme/conduit/issues/7", vec![json(200, issue(7, "seven", false))]), // says comments: 2
    ])
    .await;
    let c = OctocrabClient::new(&fake.base_url, TOKEN).unwrap();
    let d = c.get_issue(&repo(), 7).await.unwrap();
    assert_eq!((d.summary.number, d.body.as_str()), (7, "body of 7"));
    assert_eq!(d.comment_list.len(), 1);
    assert!(d.comments_truncated, "2 comments exist, 1 was returned");
}

#[tokio::test]
async fn get_issue_refuses_a_pull_request_number_with_a_pointer_to_the_right_tool() {
    let fake = serve(vec![route("GET", "/repos/acme/conduit/issues/9", vec![json(200, issue(9, "pr", true))])]).await;
    let c = OctocrabClient::new(&fake.base_url, TOKEN).unwrap();
    let e = c.get_issue(&repo(), 9).await.unwrap_err();
    assert!(e.to_string().contains("github_get_pr"), "{e}");
}

fn pull_json() -> Value {
    j!({"number": 12, "title": "Add pills", "state": "open", "draft": true, "merged": false, "mergeable": null, "mergeable_state": "unknown",
        "head": {"ref": "conduit/issue-5", "sha": "abc123"}, "base": {"ref": "main"}, "user": {"login": "conduit-bot"},
        "body": "Closes #5", "html_url": "https://github.com/acme/conduit/pull/12", "additions": 10, "deletions": 2, "changed_files": 2})
}

#[tokio::test]
async fn get_pull_assembles_files_comments_reviews_and_ci() {
    let files = j!([
        {"filename": "src/a.rs", "status": "modified", "additions": 8, "deletions": 1, "patch": "@@ -1 +1 @@\n-a\n+b"},
        {"filename": "logo.png", "status": "added", "additions": 0, "deletions": 0}
    ]);
    let comments = j!([{"user": {"login": "sarah"}, "path": "src/a.rs", "line": null, "original_line": 4, "body": "rename this", "html_url": "u"}]);
    let reviews = j!([{"user": {"login": "sarah"}, "state": "CHANGES_REQUESTED", "body": "see inline"}]);
    let runs = j!({"total_count": 2, "check_runs": [
        {"name": "build", "status": "completed", "conclusion": "success", "html_url": "u1"},
        {"name": "test", "status": "completed", "conclusion": "failure", "html_url": "u2"}]});
    let status = j!({"state": "pending", "statuses": [{"context": "legacy", "state": "pending", "target_url": null}]});
    let fake = serve(vec![
        route("GET", "/repos/acme/conduit/pulls/12/files", vec![json(200, files)]),
        route("GET", "/repos/acme/conduit/pulls/12/comments", vec![json(200, comments)]),
        route("GET", "/repos/acme/conduit/pulls/12/reviews", vec![json(200, reviews)]),
        route("GET", "/repos/acme/conduit/pulls/12", vec![json(200, pull_json())]),
        route("GET", "/repos/acme/conduit/commits/abc123/check-runs", vec![json(200, runs)]),
        route("GET", "/repos/acme/conduit/commits/abc123/status", vec![json(200, status)]),
    ])
    .await;
    let c = OctocrabClient::new(&fake.base_url, TOKEN).unwrap();
    let p = c.get_pull(&repo(), 12).await.unwrap();
    assert_eq!((p.number, p.draft, p.merged, p.mergeable), (12, true, false, None));
    assert_eq!((p.head_ref.as_str(), p.head_sha.as_str(), p.base_ref.as_str()), ("conduit/issue-5", "abc123", "main"));
    assert_eq!(p.files.len(), 2);
    assert_eq!(p.files[0].patch.as_deref(), Some("@@ -1 +1 @@\n-a\n+b"));
    assert_eq!(p.files[1].patch, None, "binary files have no patch");
    assert_eq!(p.review_comments[0].line, Some(4), "falls back to original_line for outdated comments");
    assert_eq!(p.reviews[0].state, "CHANGES_REQUESTED");
    assert_eq!(p.checks.state, "failure");
    assert_eq!(p.checks.runs.len(), 3, "check runs plus the legacy status");
}

#[tokio::test]
async fn a_token_that_cannot_read_checks_still_gets_the_pull_request() {
    let forbidden = json(403, j!({"message": "Resource not accessible by personal access token"}));
    let fake = serve(vec![
        route("GET", "/repos/acme/conduit/pulls/12/files", vec![json(200, j!([]))]),
        route("GET", "/repos/acme/conduit/pulls/12/comments", vec![json(200, j!([]))]),
        route("GET", "/repos/acme/conduit/pulls/12/reviews", vec![json(200, j!([]))]),
        route("GET", "/repos/acme/conduit/pulls/12", vec![json(200, pull_json())]),
        route("GET", "/repos/acme/conduit/commits/", vec![forbidden]),
    ])
    .await;
    let c = OctocrabClient::new(&fake.base_url, TOKEN).unwrap();
    let p = c.get_pull(&repo(), 12).await.unwrap();
    assert_eq!(p.checks.state, "unknown");
}

#[tokio::test]
async fn an_oversized_patch_is_cut_and_flagged() {
    let big = "x".repeat(50_000);
    let fake = serve(vec![
        route("GET", "/repos/acme/conduit/pulls/12/files", vec![json(200, j!([{"filename": "big.rs", "status": "modified", "additions": 1, "deletions": 0, "patch": big}]))]),
        route("GET", "/repos/acme/conduit/pulls/12/comments", vec![json(200, j!([]))]),
        route("GET", "/repos/acme/conduit/pulls/12/reviews", vec![json(200, j!([]))]),
        route("GET", "/repos/acme/conduit/pulls/12", vec![json(200, pull_json())]),
        route("GET", "/repos/acme/conduit/commits/", vec![json(200, j!({"check_runs": [], "statuses": []}))]),
    ])
    .await;
    let c = OctocrabClient::new(&fake.base_url, TOKEN).unwrap();
    let p = c.get_pull(&repo(), 12).await.unwrap();
    assert_eq!(p.files[0].patch.as_ref().unwrap().len(), 40_000);
    assert!(p.files_truncated);
    assert_eq!(p.checks.state, "none");
}

// ------------------------------------------------------------------ errors

async fn err_for(status: u16, body: Value, headers: Vec<(&str, &str)>) -> GhError {
    let mut r = json(status, body);
    for (k, v) in headers {
        r = r.with(k, v);
    }
    let fake = serve(vec![route("GET", "/user", vec![r])]).await;
    OctocrabClient::new(&fake.base_url, TOKEN).unwrap().whoami().await.unwrap_err()
}

#[tokio::test]
async fn statuses_map_to_actionable_errors() {
    assert!(matches!(err_for(401, j!({"message": "Bad credentials"}), vec![]).await, GhError::Auth(m) if m.contains("Bad credentials")));
    assert!(matches!(err_for(403, j!({"message": "Resource not accessible by personal access token"}), vec![]).await, GhError::Forbidden(_)));
    assert!(matches!(err_for(404, j!({"message": "Not Found"}), vec![]).await, GhError::NotFound(_)));
    assert!(matches!(err_for(500, j!({"message": "boom"}), vec![]).await, GhError::Http { status: 500, .. }));
    let rejected = err_for(422, j!({"message": "Validation Failed", "errors": [{"message": "A pull request already exists for acme:fix"}]}), vec![]).await;
    assert!(matches!(&rejected, GhError::Rejected(m) if m.contains("already exists")), "{rejected:?}");
}

#[tokio::test]
async fn rate_limits_are_told_apart_from_permission_errors() {
    // Primary limit: 403 with remaining 0; the wait comes from the reset timestamp.
    let soon = (crate::db::now_secs() + 90).to_string();
    let e = err_for(403, j!({"message": "API rate limit exceeded"}), vec![("x-ratelimit-limit", "60"), ("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", &soon)]).await;
    match e {
        GhError::RateLimited { retry_after_secs: Some(s), .. } => assert!((80..=95).contains(&s), "{s}"),
        other => panic!("{other:?}"),
    }
    // Secondary limit: 403 with Retry-After.
    let e = err_for(403, j!({"message": "You have exceeded a secondary rate limit"}), vec![("retry-after", "30")]).await;
    assert!(matches!(e, GhError::RateLimited { retry_after_secs: Some(30), .. }), "{e:?}");
    let e = err_for(429, j!({"message": "slow down"}), vec![]).await;
    assert!(matches!(e, GhError::RateLimited { .. }));
}

#[tokio::test]
async fn secrets_in_a_github_error_message_never_reach_the_caller() {
    let e = err_for(401, j!({"message": format!("token {TOKEN} is revoked")}), vec![]).await;
    assert!(!e.to_string().contains(TOKEN), "{e}");
    assert!(e.to_string().contains("[redacted") || e.to_string().to_lowercase().contains("redact"), "{e}");
}

#[tokio::test]
async fn an_unreachable_server_is_a_transport_error_not_a_hang() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    drop(l);
    let c = OctocrabClient::new(&format!("http://127.0.0.1:{port}"), TOKEN).unwrap();
    let e = tokio::time::timeout(std::time::Duration::from_secs(20), c.whoami()).await.expect("must fail fast").unwrap_err();
    assert!(matches!(e, GhError::Transport(_)), "{e:?}");
}

// ------------------------------------------------------------------ writes

#[tokio::test]
async fn create_pull_posts_the_draft_body_and_is_never_replayed_on_a_server_error() {
    let fake = serve(vec![route("POST", "/repos/acme/conduit/pulls", vec![json(500, j!({"message": "oops"}))])]).await;
    let c = OctocrabClient::new(&fake.base_url, TOKEN).unwrap();
    let new = NewPull { title: "Fix #5".into(), head: "conduit/issue-5".into(), base: "main".into(), body: "Closes #5".into(), draft: true };
    let e = c.create_pull(&repo(), &new).await.unwrap_err();
    assert!(matches!(e, GhError::Http { status: 500, .. }));
    assert_eq!(fake.count("POST", "/repos/acme/conduit/pulls"), 1, "a failed POST must not be retried (that could open two PRs)");
    let body: Value = serde_json::from_str(&fake.recorded()[0].body).unwrap();
    assert_eq!(body, j!({"title": "Fix #5", "head": "conduit/issue-5", "base": "main", "body": "Closes #5", "draft": true}));
}

#[tokio::test]
async fn create_pull_returns_number_and_url_and_validates_input_locally() {
    let fake = serve(vec![route("POST", "/repos/acme/conduit/pulls", vec![json(201, pull_json())])]).await;
    let c = OctocrabClient::new(&fake.base_url, TOKEN).unwrap();
    let made = c.create_pull(&repo(), &NewPull { title: "t".into(), head: "h".into(), base: "main".into(), body: String::new(), draft: true }).await.unwrap();
    assert_eq!((made.number, made.draft, made.url.as_str()), (12, true, "https://github.com/acme/conduit/pull/12"));
    let e = c.create_pull(&repo(), &NewPull { title: " ".into(), head: "h".into(), base: "main".into(), body: String::new(), draft: true }).await.unwrap_err();
    assert!(matches!(e, GhError::Invalid(_)));
    assert_eq!(fake.recorded().len(), 1, "the invalid one never left the machine");
}

#[tokio::test]
async fn comment_review_and_merge_send_the_documented_bodies() {
    let fake = serve(vec![
        route("POST", "/repos/acme/conduit/issues/12/comments", vec![json(201, j!({"id": 77, "html_url": "https://github.com/acme/conduit/pull/12#issuecomment-77"}))]),
        route("POST", "/repos/acme/conduit/pulls/12/reviews", vec![json(200, j!({"id": 1}))]),
        route("PUT", "/repos/acme/conduit/pulls/12/merge", vec![json(200, j!({"merged": true, "sha": "def456", "message": "Pull Request successfully merged"}))]),
    ])
    .await;
    let c = OctocrabClient::new(&fake.base_url, TOKEN).unwrap();

    let made = c.comment(&repo(), 12, "looks good").await.unwrap();
    assert_eq!(made.id, 77);
    assert!(c.comment(&repo(), 12, "  ").await.is_err());

    let review = NewReview { event: ReviewEvent::RequestChanges, body: "see inline".into(), comments: vec![InlineComment { path: "src/a.rs".into(), line: 4, body: "rename".into() }], commit_sha: Some("abc123".into()) };
    c.submit_review(&repo(), 12, &review).await.unwrap();
    let empty_changes = NewReview { event: ReviewEvent::RequestChanges, body: String::new(), comments: vec![], commit_sha: None };
    assert!(c.submit_review(&repo(), 12, &empty_changes).await.is_err(), "GitHub requires a body here; fail before the request");
    c.submit_review(&repo(), 12, &NewReview { event: ReviewEvent::Approve, body: String::new(), comments: vec![], commit_sha: None }).await.unwrap();

    let out = c.merge_pull(&repo(), 12, &MergeRequest { method: MergeMethod::Squash, expected_head_sha: Some("abc123".into()), commit_title: Some("Add pills (#12)".into()) }).await.unwrap();
    assert!(out.merged);
    assert_eq!(out.sha, "def456");

    let reqs = fake.recorded();
    let review_body: Value = serde_json::from_str(&reqs.iter().find(|r| r.target.ends_with("/reviews")).unwrap().body).unwrap();
    assert_eq!(review_body, j!({"event": "REQUEST_CHANGES", "body": "see inline", "commit_id": "abc123", "comments": [{"path": "src/a.rs", "line": 4, "side": "RIGHT", "body": "rename"}]}));
    let merge = reqs.iter().find(|r| r.method == "PUT").unwrap();
    assert_eq!(serde_json::from_str::<Value>(&merge.body).unwrap(), j!({"merge_method": "squash", "sha": "abc123", "commit_title": "Add pills (#12)"}));
    assert_eq!(fake.count("POST", "/repos/acme/conduit/issues/12/comments"), 1);
}

#[tokio::test]
async fn a_merge_blocked_because_the_head_moved_is_a_clear_rejection() {
    let fake = serve(vec![route("PUT", "/repos/acme/conduit/pulls/12/merge", vec![json(409, j!({"message": "Head branch was modified. Review and try the merge again."}))])]).await;
    let c = OctocrabClient::new(&fake.base_url, TOKEN).unwrap();
    let e = c.merge_pull(&repo(), 12, &MergeRequest { method: MergeMethod::Squash, expected_head_sha: Some("old".into()), commit_title: None }).await.unwrap_err();
    assert!(matches!(&e, GhError::Rejected(m) if m.contains("Head branch was modified")), "{e:?}");
}

// ------------------------------------------------------------------ Slice 6: lookup by branch, ready for review

#[tokio::test]
async fn find_pull_by_head_asks_for_owner_colon_branch_and_prefers_an_open_one() {
    let list = j!([
        { "number": 3, "title": "old", "state": "closed", "draft": false, "merged_at": "2026-11-01T00:00:00Z", "html_url": "https://github.com/acme/conduit/pull/3", "head": { "ref": "conduit/issue-9", "sha": "aaa" } },
        { "number": 8, "title": "new", "state": "open", "draft": true, "html_url": "https://github.com/acme/conduit/pull/8", "head": { "ref": "conduit/issue-9", "sha": "bbb" } },
        { "number": 9, "title": "unrelated", "state": "open", "draft": false, "html_url": "u", "head": { "ref": "other", "sha": "ccc" } }
    ]);
    let srv = serve(vec![route("GET", "/repos/acme/conduit/pulls", vec![json(200, list)])]).await;
    let c = OctocrabClient::new(&srv.base_url, TOKEN).unwrap();
    let found = c.find_pull_by_head(&repo(), "conduit/issue-9").await.unwrap().unwrap();
    assert_eq!((found.number, found.state.as_str(), found.draft, found.head_sha.as_str()), (8, "open", true, "bbb"));
    let target = srv.recorded()[0].target.clone();
    assert!(target.contains("head=acme%3Aconduit%2Fissue-9") && target.contains("state=all"), "{target}");
}

#[tokio::test]
async fn find_pull_by_head_returns_none_and_adopts_nothing_a_server_ignored_the_filter_for() {
    let srv = serve(vec![route("GET", "/repos/acme/conduit/pulls", vec![json(200, j!([{ "number": 9, "title": "x", "state": "open", "head": { "ref": "other", "sha": "c" } }]))])]).await;
    let c = OctocrabClient::new(&srv.base_url, TOKEN).unwrap();
    assert_eq!(c.find_pull_by_head(&repo(), "conduit/issue-9").await.unwrap(), None);
}

#[tokio::test]
async fn mark_ready_sends_the_graphql_mutation_only_for_drafts() {
    let draft = j!({ "number": 8, "draft": true, "node_id": "PR_kwDOabc", "head": { "ref": "b", "sha": "s" } });
    let srv = serve(vec![
        route("GET", "/repos/acme/conduit/pulls/8", vec![json(200, draft)]),
        route("POST", "/graphql", vec![json(200, j!({ "data": { "markPullRequestReadyForReview": { "pullRequest": { "isDraft": false } } } }))]),
        route("GET", "/repos/acme/conduit/pulls/9", vec![json(200, j!({ "number": 9, "draft": false, "head": { "ref": "b", "sha": "s" } }))]),
    ])
    .await;
    let c = OctocrabClient::new(&srv.base_url, TOKEN).unwrap();
    c.mark_ready(&repo(), 8).await.unwrap();
    let post = srv.recorded().into_iter().find(|r| r.method == "POST").unwrap();
    let body: Value = serde_json::from_str(&post.body).unwrap();
    assert!(body["query"].as_str().unwrap().contains("markPullRequestReadyForReview"));
    assert_eq!(body["variables"]["id"], "PR_kwDOabc");
    c.mark_ready(&repo(), 9).await.unwrap();
    assert_eq!(srv.count("POST", "/graphql"), 1, "an already-ready PR sends nothing");
}

#[tokio::test]
async fn mark_ready_surfaces_graphql_errors() {
    let srv = serve(vec![
        route("GET", "/repos/acme/conduit/pulls/8", vec![json(200, j!({ "number": 8, "draft": true, "node_id": "X", "head": { "ref": "b", "sha": "s" } }))]),
        route("POST", "/graphql", vec![json(200, j!({ "errors": [{ "message": "Resource not accessible by personal access token" }] }))]),
    ])
    .await;
    let c = OctocrabClient::new(&srv.base_url, TOKEN).unwrap();
    let e = c.mark_ready(&repo(), 8).await.unwrap_err();
    assert!(matches!(e, GhError::Rejected(m) if m.contains("not accessible")));
}
