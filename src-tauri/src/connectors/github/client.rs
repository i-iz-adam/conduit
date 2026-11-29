//! `GithubApi` over `octocrab`. We use octocrab for what it is good at (auth, base URI, TLS, redirects that never
//! forward credentials to another host, timeouts) and its raw `_get`/`_post`/... methods for requests, with our own
//! small serde types for responses. Octocrab's typed models are large and break on fields GitHub Enterprise leaves
//! out; ours only name what Conduit shows.
//!
//! Deliberately NOT enabled: octocrab's `retry` feature (it would replay POSTs, i.e. open two PRs) and its JWT/App
//! auth. Every request path is relative, so octocrab's base URI decides the host; the token can only go there.

use super::*;
use octocrab::Octocrab;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_ISSUE_PAGES: usize = 5;
const MAX_COMMENTS: usize = 30;
const MAX_REVIEW_COMMENTS: usize = 100;
const MAX_FILE_PAGES: usize = 3;
/// Per-file patch cap. Long patches are cut (and `files_truncated` is set) so one huge PR cannot flood the app.
const MAX_PATCH_CHARS: usize = 40_000;
const MAX_BODY_CHARS: usize = 60_000;

pub struct OctocrabClient {
    oct: Octocrab,
    rate: Mutex<Option<RateLimit>>,
}

/// What we keep from a response besides its body.
struct Reply {
    status: u16,
    body: String,
    rate: Option<RateLimit>,
    scopes: Vec<String>,
    token_expires_at: Option<String>,
    retry_after: Option<u64>,
}

impl OctocrabClient {
    /// `api_base` is `https://api.github.com` or a GitHub Enterprise `https://host/api/v3` (path is kept).
    /// Must be called inside a Tokio runtime (hyper's client is created here).
    pub fn new(api_base: &str, token: &str) -> GhResult<Self> {
        let builder = Octocrab::builder()
            .personal_token(token.to_string())
            .base_uri(api_base.to_string())
            .map_err(|e| GhError::Invalid(format!("bad API base URL: {e}")))?
            .set_connect_timeout(Some(Duration::from_secs(15)))
            .set_read_timeout(Some(REQUEST_TIMEOUT))
            .set_write_timeout(Some(REQUEST_TIMEOUT));
        let oct = builder.build().map_err(|e| GhError::Invalid(format!("could not create the GitHub client: {e}")))?;
        Ok(Self { oct, rate: Mutex::new(None) })
    }

    async fn send(&self, method: &str, path: &str, body: Option<&Value>) -> GhResult<Reply> {
        let fut = async {
            let res = match method {
                "GET" => self.oct._get(path.to_string()).await,
                "POST" => self.oct._post(path.to_string(), body).await,
                "PUT" => self.oct._put(path.to_string(), body).await,
                "PATCH" => self.oct._patch(path.to_string(), body).await,
                other => return Err(GhError::Invalid(format!("unsupported method {other}"))),
            };
            res.map_err(|e| GhError::Transport(clean(&e.to_string())))
        };
        let resp = tokio::time::timeout(REQUEST_TIMEOUT, fut).await.map_err(|_| GhError::Transport("the request timed out".into()))??;
        let status = resp.status().as_u16();
        let h = resp.headers();
        let num = |k: &str| h.get(k).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<i64>().ok());
        let rate = match (num("x-ratelimit-limit"), num("x-ratelimit-remaining"), num("x-ratelimit-reset")) {
            (Some(limit), Some(remaining), Some(reset)) => Some(RateLimit { limit: limit.max(0) as u32, remaining: remaining.max(0) as u32, reset_at: reset }),
            _ => None,
        };
        let scopes = h
            .get("x-oauth-scopes")
            .and_then(|v| v.to_str().ok())
            .map(|v| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
            .unwrap_or_default();
        let token_expires_at = h.get("github-authentication-token-expiration").and_then(|v| v.to_str().ok()).map(|v| v.trim().to_string());
        let retry_after = num("retry-after").map(|n| n.max(0) as u64);
        let body = tokio::time::timeout(REQUEST_TIMEOUT, self.oct.body_to_string(resp))
            .await
            .map_err(|_| GhError::Transport("the response timed out".into()))?
            .map_err(|e| GhError::Transport(clean(&e.to_string())))?;
        if let Some(r) = rate {
            *self.rate.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
        }
        Ok(Reply { status, body, rate, scopes, token_expires_at, retry_after })
    }

    /// Sends the request and turns every non-2xx into the right `GhError`.
    async fn call(&self, method: &str, path: &str, body: Option<&Value>, what: &str) -> GhResult<Reply> {
        let r = self.send(method, path, body).await?;
        if (200..300).contains(&r.status) {
            return Ok(r);
        }
        Err(map_error(&r, what))
    }

    async fn get_json<T: DeserializeOwned>(&self, path: &str, what: &str) -> GhResult<(T, Reply)> {
        let r = self.call("GET", path, None, what).await?;
        let v = serde_json::from_str::<T>(&r.body).map_err(|e| GhError::Parse(format!("{what}: {}", clean(&e.to_string()))))?;
        Ok((v, r))
    }
}

/// One line, secrets masked, bounded: safe to show in the UI and to give to a model.
fn clean(s: &str) -> String {
    let line = s.lines().next().unwrap_or("").trim();
    let red = crate::index::redact::redact(line);
    red.chars().take(300).collect()
}

fn message_of(body: &str) -> String {
    #[derive(Deserialize)]
    struct E {
        message: Option<String>,
        #[serde(default)]
        errors: Vec<Value>,
    }
    match serde_json::from_str::<E>(body) {
        Ok(e) => {
            let mut m = e.message.unwrap_or_default();
            // 422s hide the useful part in `errors`.
            let details: Vec<String> = e
                .errors
                .iter()
                .filter_map(|v| match v {
                    Value::String(s) => Some(s.clone()),
                    Value::Object(o) => o.get("message").and_then(|m| m.as_str()).map(str::to_string).or_else(|| o.get("code").and_then(|c| c.as_str()).map(str::to_string)),
                    _ => None,
                })
                .collect();
            if !details.is_empty() {
                m = format!("{m}: {}", details.join("; "));
            }
            clean(&m)
        }
        Err(_) => clean(body),
    }
}

fn map_error(r: &Reply, what: &str) -> GhError {
    let msg = message_of(&r.body);
    let lower = msg.to_lowercase();
    match r.status {
        401 => GhError::Auth(msg),
        403 | 429 => {
            // Primary limit: remaining 0. Secondary limit: a message about abuse/secondary limits, or Retry-After.
            let primary = r.rate.map(|x| x.remaining == 0).unwrap_or(false);
            if r.status == 429 || primary || r.retry_after.is_some() || lower.contains("rate limit") || lower.contains("abuse") {
                let wait = r.retry_after.or_else(|| r.rate.filter(|x| x.remaining == 0).map(|x| (x.reset_at - now_secs()).max(0) as u64));
                GhError::RateLimited { retry_after_secs: wait, message: msg }
            } else {
                GhError::Forbidden(msg)
            }
        }
        404 => GhError::NotFound(format!("{what}: {msg}")),
        409 | 422 => GhError::Rejected(format!("{what}: {msg}")),
        status => GhError::Http { status, message: format!("{what}: {msg}") },
    }
}

fn now_secs() -> i64 {
    crate::db::now_secs()
}

fn repo_path(repo: &RepoRef, tail: &str) -> String {
    format!("/repos/{}/{}{tail}", repo.owner, repo.name)
}

fn cap(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect()
    }
}

// ------------------------------------------------------------------ wire types (only what we show)

#[derive(Deserialize, Default)]
struct RawUser {
    #[serde(default)]
    login: String,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawLabel {
    Obj { name: String },
    Name(String),
}

impl RawLabel {
    fn name(self) -> String {
        match self {
            RawLabel::Obj { name } | RawLabel::Name(name) => name,
        }
    }
}

#[derive(Deserialize, Default)]
struct RawIssue {
    #[serde(default)]
    number: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    labels: Vec<RawLabel>,
    #[serde(default)]
    assignees: Vec<RawUser>,
    #[serde(default)]
    user: Option<RawUser>,
    #[serde(default)]
    comments: u32,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    updated_at: String,
    /// Present (any value) when the "issue" is really a pull request.
    #[serde(default)]
    pull_request: Option<Value>,
}

impl RawIssue {
    fn summary(self) -> (IssueSummary, Option<String>, bool) {
        let is_pr = self.pull_request.is_some();
        let s = IssueSummary {
            number: self.number,
            title: self.title,
            state: self.state,
            labels: self.labels.into_iter().map(RawLabel::name).collect(),
            assignees: self.assignees.into_iter().map(|u| u.login).collect(),
            author: self.user.map(|u| u.login).unwrap_or_default(),
            comments: self.comments,
            url: self.html_url,
            created_at: self.created_at,
            updated_at: self.updated_at,
        };
        (s, self.body, is_pr)
    }
}

#[derive(Deserialize, Default)]
struct RawComment {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    user: Option<RawUser>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    html_url: String,
}

#[derive(Deserialize, Default)]
struct RawRef {
    #[serde(default, rename = "ref")]
    name: String,
    #[serde(default)]
    sha: String,
}

#[derive(Deserialize, Default)]
struct RawPull {
    #[serde(default)]
    number: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    merged: bool,
    #[serde(default)]
    mergeable: Option<bool>,
    #[serde(default)]
    mergeable_state: String,
    #[serde(default)]
    head: RawRef,
    #[serde(default)]
    base: RawRef,
    #[serde(default)]
    user: Option<RawUser>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    additions: u64,
    #[serde(default)]
    deletions: u64,
    #[serde(default)]
    changed_files: u64,
    #[serde(default)]
    merged_at: Option<String>,
    #[serde(default)]
    node_id: String,
}

#[derive(Deserialize, Default)]
struct RawFile {
    #[serde(default)]
    filename: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    additions: u64,
    #[serde(default)]
    deletions: u64,
    #[serde(default)]
    patch: Option<String>,
}

#[derive(Deserialize, Default)]
struct RawReviewComment {
    #[serde(default)]
    user: Option<RawUser>,
    #[serde(default)]
    path: String,
    #[serde(default)]
    line: Option<u64>,
    #[serde(default)]
    original_line: Option<u64>,
    #[serde(default)]
    body: String,
    #[serde(default)]
    html_url: String,
}

#[derive(Deserialize, Default)]
struct RawReview {
    #[serde(default)]
    user: Option<RawUser>,
    #[serde(default)]
    state: String,
    #[serde(default)]
    body: Option<String>,
}

#[derive(Deserialize, Default)]
struct RawCheckRuns {
    #[serde(default)]
    check_runs: Vec<RawCheckRun>,
}

#[derive(Deserialize, Default)]
struct RawCheckRun {
    #[serde(default)]
    name: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
}

#[derive(Deserialize, Default)]
struct RawCombinedStatus {
    #[serde(default)]
    statuses: Vec<RawStatus>,
}

#[derive(Deserialize, Default)]
struct RawStatus {
    #[serde(default)]
    context: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    target_url: Option<String>,
}

// ------------------------------------------------------------------ the trait

#[async_trait]
impl GithubApi for OctocrabClient {
    async fn whoami(&self) -> GhResult<Whoami> {
        let t = Instant::now();
        let (u, r): (RawUser, Reply) = self.get_json("/user", "GET /user").await?;
        if u.login.is_empty() {
            return Err(GhError::Parse("GET /user returned no login".into()));
        }
        Ok(Whoami { login: u.login, name: u.name, scopes: r.scopes, token_expires_at: r.token_expires_at, rate: r.rate, latency_ms: t.elapsed().as_millis() as u64 })
    }

    async fn list_issues(&self, repo: &RepoRef, q: &IssueQuery) -> GhResult<Vec<IssueSummary>> {
        let state = match q.state.as_str() {
            "" | "open" => "open",
            "closed" => "closed",
            "all" => "all",
            other => return Err(GhError::Invalid(format!("state must be open, closed or all, not `{other}`"))),
        };
        let limit = q.limit.clamp(1, 100);
        let per_page = limit.min(100);
        let mut out: Vec<IssueSummary> = vec![];
        for page in 1..=MAX_ISSUE_PAGES {
            let path = {
                // Built in its own scope: the serializer is not `Send` and must not live across an await.
                let mut qs = url::form_urlencoded::Serializer::new(String::new());
                qs.append_pair("state", state).append_pair("per_page", &per_page.to_string()).append_pair("page", &page.to_string()).append_pair("sort", "updated").append_pair("direction", "desc");
                if !q.labels.is_empty() {
                    qs.append_pair("labels", &q.labels.join(","));
                }
                repo_path(repo, &format!("/issues?{}", qs.finish()))
            };
            let (raw, _): (Vec<RawIssue>, Reply) = self.get_json(&path, &format!("list issues of {}", repo.slug())).await?;
            let got = raw.len();
            // The issues endpoint also returns pull requests; they are not issues for our purposes.
            out.extend(raw.into_iter().map(RawIssue::summary).filter(|(_, _, is_pr)| !is_pr).map(|(s, _, _)| s));
            if out.len() >= limit || got < per_page {
                break;
            }
        }
        out.truncate(limit);
        Ok(out)
    }

    async fn get_issue(&self, repo: &RepoRef, number: u64) -> GhResult<IssueDetail> {
        let what = format!("issue #{number} of {}", repo.slug());
        let (raw, _): (RawIssue, Reply) = self.get_json(&repo_path(repo, &format!("/issues/{number}")), &what).await?;
        let (summary, body, is_pr) = raw.summary();
        if is_pr {
            return Err(GhError::Invalid(format!("#{number} is a pull request, use github_get_pr")));
        }
        let comments_total = summary.comments as usize;
        let mut comment_list = vec![];
        if comments_total > 0 {
            let (raw, _): (Vec<RawComment>, Reply) = self.get_json(&repo_path(repo, &format!("/issues/{number}/comments?per_page={MAX_COMMENTS}")), &format!("comments of #{number}")).await?;
            comment_list = raw.into_iter().map(|c| Comment { author: c.user.map(|u| u.login).unwrap_or_default(), body: cap(&c.body.unwrap_or_default(), MAX_BODY_CHARS), created_at: c.created_at }).collect();
        }
        Ok(IssueDetail { comments_truncated: comments_total > comment_list.len(), summary, body: cap(&body.unwrap_or_default(), MAX_BODY_CHARS), comment_list })
    }

    async fn get_pull(&self, repo: &RepoRef, number: u64) -> GhResult<PullDetail> {
        let what = format!("pull request #{number} of {}", repo.slug());
        let (p, _): (RawPull, Reply) = self.get_json(&repo_path(repo, &format!("/pulls/{number}")), &what).await?;

        // Files (paged, capped).
        let mut files: Vec<PullFile> = vec![];
        let mut truncated = false;
        for page in 1..=MAX_FILE_PAGES {
            let (raw, _): (Vec<RawFile>, Reply) = self.get_json(&repo_path(repo, &format!("/pulls/{number}/files?per_page=100&page={page}")), &format!("files of #{number}")).await?;
            let got = raw.len();
            for f in raw {
                let patch = f.patch.map(|p| {
                    if p.chars().count() > MAX_PATCH_CHARS {
                        truncated = true;
                    }
                    cap(&p, MAX_PATCH_CHARS)
                });
                files.push(PullFile { filename: f.filename, status: f.status, additions: f.additions, deletions: f.deletions, patch });
            }
            if got < 100 {
                break;
            }
            if page == MAX_FILE_PAGES {
                truncated = true;
            }
        }

        let (rc, _): (Vec<RawReviewComment>, Reply) = self.get_json(&repo_path(repo, &format!("/pulls/{number}/comments?per_page={MAX_REVIEW_COMMENTS}")), &format!("review comments of #{number}")).await?;
        let review_comments = rc
            .into_iter()
            .map(|c| ReviewComment { author: c.user.map(|u| u.login).unwrap_or_default(), path: c.path, line: c.line.or(c.original_line), body: cap(&c.body, 4_000), url: c.html_url })
            .collect();
        let (rv, _): (Vec<RawReview>, Reply) = self.get_json(&repo_path(repo, &format!("/pulls/{number}/reviews?per_page=50")), &format!("reviews of #{number}")).await?;
        let reviews = rv.into_iter().map(|r| Review { author: r.user.map(|u| u.login).unwrap_or_default(), state: r.state, body: cap(&r.body.unwrap_or_default(), 4_000) }).collect();

        // CI. A token without the Checks permission gets 403/404 here; that must not make the whole PR unreadable.
        let sha = p.head.sha.clone();
        let mut runs: Vec<CheckRun> = vec![];
        let mut unknown = false;
        if !sha.is_empty() {
            match self.get_json::<RawCheckRuns>(&repo_path(repo, &format!("/commits/{sha}/check-runs?per_page=100")), "check runs").await {
                Ok((c, _)) => runs.extend(c.check_runs.into_iter().map(|r| CheckRun { name: r.name, status: r.status, conclusion: r.conclusion, url: r.html_url.unwrap_or_default() })),
                Err(GhError::Forbidden(_)) | Err(GhError::NotFound(_)) => unknown = true,
                Err(e) => return Err(e),
            }
            match self.get_json::<RawCombinedStatus>(&repo_path(repo, &format!("/commits/{sha}/status")), "commit status").await {
                Ok((c, _)) => runs.extend(c.statuses.into_iter().map(|s| status_as_run(&s.context, &s.state, s.target_url.as_deref().unwrap_or("")))),
                Err(GhError::Forbidden(_)) | Err(GhError::NotFound(_)) => unknown = true,
                Err(e) => return Err(e),
            }
        }
        let mut checks = summarize_checks(runs);
        if unknown && checks.runs.is_empty() {
            checks.state = "unknown".into();
        }

        Ok(PullDetail {
            number: p.number,
            title: p.title,
            state: p.state,
            draft: p.draft,
            merged: p.merged,
            mergeable: p.mergeable,
            mergeable_state: p.mergeable_state,
            head_ref: p.head.name,
            head_sha: p.head.sha,
            base_ref: p.base.name,
            author: p.user.map(|u| u.login).unwrap_or_default(),
            body: cap(&p.body.unwrap_or_default(), MAX_BODY_CHARS),
            url: p.html_url,
            additions: p.additions,
            deletions: p.deletions,
            changed_files: p.changed_files,
            files,
            files_truncated: truncated,
            checks,
            review_comments,
            reviews,
        })
    }

    async fn create_pull(&self, repo: &RepoRef, new: &NewPull) -> GhResult<PullCreated> {
        if new.title.trim().is_empty() || new.head.trim().is_empty() || new.base.trim().is_empty() {
            return Err(GhError::Invalid("a pull request needs a title, a head branch and a base branch".into()));
        }
        let body = json!({ "title": new.title, "head": new.head, "base": new.base, "body": new.body, "draft": new.draft });
        let r = self.call("POST", &repo_path(repo, "/pulls"), Some(&body), &format!("open a pull request in {}", repo.slug())).await?;
        let v: RawPull = serde_json::from_str(&r.body).map_err(|e| GhError::Parse(clean(&e.to_string())))?;
        Ok(PullCreated { number: v.number, url: v.html_url, draft: v.draft })
    }

    async fn comment(&self, repo: &RepoRef, number: u64, body: &str) -> GhResult<CommentCreated> {
        if body.trim().is_empty() {
            return Err(GhError::Invalid("a comment cannot be empty".into()));
        }
        let r = self.call("POST", &repo_path(repo, &format!("/issues/{number}/comments")), Some(&json!({ "body": body })), &format!("comment on #{number}")).await?;
        let v: RawComment = serde_json::from_str(&r.body).map_err(|e| GhError::Parse(clean(&e.to_string())))?;
        Ok(CommentCreated { id: v.id, url: v.html_url })
    }

    async fn create_issue(&self, repo: &RepoRef, new: &NewIssue) -> GhResult<IssueCreated> {
        if new.title.trim().is_empty() {
            return Err(GhError::Invalid("an issue needs a title".into()));
        }
        let mut body = json!({ "title": new.title, "body": new.body });
        if !new.labels.is_empty() {
            body["labels"] = json!(new.labels);
        }
        let r = self.call("POST", &repo_path(repo, "/issues"), Some(&body), "create an issue").await?;
        let v: Value = serde_json::from_str(&r.body).map_err(|e| GhError::Parse(clean(&e.to_string())))?;
        Ok(IssueCreated { number: v["number"].as_u64().ok_or_else(|| GhError::Parse("the response has no issue number".into()))?, url: v["html_url"].as_str().unwrap_or("").to_string() })
    }

    async fn submit_review(&self, repo: &RepoRef, number: u64, review: &NewReview) -> GhResult<()> {
        // GitHub requires a body for REQUEST_CHANGES and COMMENT.
        if review.event != ReviewEvent::Approve && review.body.trim().is_empty() && review.comments.is_empty() {
            return Err(GhError::Invalid("a review that is not an approval needs a body or inline comments".into()));
        }
        let mut body = json!({ "event": review.event.wire(), "body": review.body });
        if let Some(sha) = &review.commit_sha {
            body["commit_id"] = json!(sha);
        }
        if !review.comments.is_empty() {
            body["comments"] = Value::Array(review.comments.iter().map(|c| json!({ "path": c.path, "line": c.line, "side": "RIGHT", "body": c.body })).collect());
        }
        self.call("POST", &repo_path(repo, &format!("/pulls/{number}/reviews")), Some(&body), &format!("review #{number}")).await?;
        Ok(())
    }

    async fn merge_pull(&self, repo: &RepoRef, number: u64, req: &MergeRequest) -> GhResult<MergeOutcome> {
        let method = match req.method {
            MergeMethod::Merge => "merge",
            MergeMethod::Squash => "squash",
            MergeMethod::Rebase => "rebase",
        };
        let mut body = json!({ "merge_method": method });
        if let Some(sha) = &req.expected_head_sha {
            body["sha"] = json!(sha);
        }
        if let Some(t) = &req.commit_title {
            body["commit_title"] = json!(t);
        }
        let r = self.call("PUT", &repo_path(repo, &format!("/pulls/{number}/merge")), Some(&body), &format!("merge #{number}")).await?;
        #[derive(Deserialize, Default)]
        struct M {
            #[serde(default)]
            merged: bool,
            #[serde(default)]
            sha: String,
            #[serde(default)]
            message: String,
        }
        let m: M = serde_json::from_str(&r.body).map_err(|e| GhError::Parse(clean(&e.to_string())))?;
        Ok(MergeOutcome { merged: m.merged, sha: m.sha, message: clean(&m.message) })
    }

    async fn find_pull_by_head(&self, repo: &RepoRef, head_ref: &str) -> GhResult<Option<PullSummary>> {
        let path = {
            // Own scope: the serializer is not `Send` and must not live across an await.
            let mut qs = url::form_urlencoded::Serializer::new(String::new());
            qs.append_pair("head", &format!("{}:{head_ref}", repo.owner)).append_pair("state", "all").append_pair("per_page", "10");
            repo_path(repo, &format!("/pulls?{}", qs.finish()))
        };
        let (raw, _): (Vec<RawPull>, Reply) = self.get_json(&path, &format!("look up pull requests of {head_ref}")).await?;
        let mut all: Vec<PullSummary> = raw
            .into_iter()
            // The `head` filter is exact on GitHub; checking again protects against a proxy or an Enterprise quirk
            // that ignores it (we would otherwise adopt an unrelated PR as ours).
            .filter(|p| p.head.name == head_ref)
            .map(|p| PullSummary { number: p.number, url: p.html_url, state: p.state, draft: p.draft, merged: p.merged || p.merged_at.is_some(), head_ref: p.head.name, head_sha: p.head.sha, title: p.title })
            .collect();
        all.sort_by_key(|p| (p.state != "open", std::cmp::Reverse(p.number)));
        Ok(all.into_iter().next())
    }

    async fn mark_ready(&self, repo: &RepoRef, number: u64) -> GhResult<()> {
        let (p, _): (RawPull, Reply) = self.get_json(&repo_path(repo, &format!("/pulls/{number}")), &format!("pull request #{number}")).await?;
        if !p.draft {
            return Ok(());
        }
        if p.node_id.is_empty() {
            return Err(GhError::Parse("the pull request has no node_id".into()));
        }
        let body = json!({ "query": "mutation($id: ID!) { markPullRequestReadyForReview(input: {pullRequestId: $id}) { pullRequest { isDraft } } }", "variables": { "id": p.node_id } });
        // GitHub.com serves GraphQL at /graphql, Enterprise Server at /api/graphql; octocrab joins the base path for us.
        let r = self.call("POST", "/graphql", Some(&body), &format!("mark #{number} ready for review")).await?;
        let v: Value = serde_json::from_str(&r.body).map_err(|e| GhError::Parse(clean(&e.to_string())))?;
        if let Some(errs) = v.get("errors").and_then(|e| e.as_array()).filter(|e| !e.is_empty()) {
            let m = errs.iter().filter_map(|e| e.get("message").and_then(|m| m.as_str())).next().unwrap_or("GraphQL error");
            return Err(GhError::Rejected(clean(m)));
        }
        Ok(())
    }

    fn rate(&self) -> Option<RateLimit> {
        *self.rate.lock().unwrap_or_else(|e| e.into_inner())
    }
}
