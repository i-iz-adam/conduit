//! GitHub connector: the `GithubApi` trait (what Conduit needs from GitHub), the plain data types it returns,
//! and pure helpers (repo parsing, CI summary). `client.rs` implements the trait with `octocrab`; tests use a
//! real local HTTP server (`fake.rs`) so the wire behaviour (auth header, paging, error mapping) is exercised.
//!
//! Everything GitHub sends is untrusted text (issue bodies are written by strangers): callers that hand it to a
//! model must go through `agent::github_tools`, which labels it and redacts secrets.

pub mod client;
pub mod patch;
#[cfg(test)]
pub(crate) mod fake;
#[cfg(test)]
mod tests;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

// ------------------------------------------------------------------ errors

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum GhError {
    /// 401, or a token that is revoked or expired.
    #[error("GitHub rejected the token ({0}). Replace it in Connections.")]
    Auth(String),
    /// 403 that is not a rate limit: the token is valid but lacks a permission or the repo blocks it.
    #[error("GitHub refused the request ({0}). The token may be missing a permission (for example Issues or Pull requests: read/write) or the repository restricts it.")]
    Forbidden(String),
    #[error("not found: {0} (or the token cannot see it)")]
    NotFound(String),
    #[error("GitHub rate limit reached{}", match .retry_after_secs { Some(s) => format!("; retry in about {s}s"), None => String::new() })]
    RateLimited { retry_after_secs: Option<u64>, message: String },
    /// 409/422: the request was understood but is not allowed (branch missing, PR already exists, head changed...).
    #[error("GitHub rejected the request: {0}")]
    Rejected(String),
    #[error("GitHub returned HTTP {status}: {message}")]
    Http { status: u16, message: String },
    #[error("could not reach GitHub: {0}")]
    Transport(String),
    #[error("unexpected response from GitHub: {0}")]
    Parse(String),
    #[error("{0}")]
    Invalid(String),
}

pub type GhResult<T> = Result<T, GhError>;

// ------------------------------------------------------------------ repo reference

/// `owner/name`, validated so it can be placed into a URL path without escaping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RepoRef {
    pub owner: String,
    pub name: String,
}

impl RepoRef {
    pub fn new(owner: &str, name: &str) -> Result<Self, String> {
        let owner_ok = !owner.is_empty() && owner.len() <= 39 && owner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && !owner.starts_with('-');
        let name_ok = !name.is_empty() && name.len() <= 100 && name != "." && name != ".." && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if !owner_ok || !name_ok {
            return Err(format!("`{owner}/{name}` is not a valid GitHub repository (expected owner/name, letters, digits, - _ .)"));
        }
        Ok(Self { owner: owner.to_string(), name: name.to_string() })
    }

    pub fn parse(slug: &str) -> Result<Self, String> {
        let s = slug.trim().trim_matches('/');
        match s.split_once('/') {
            Some((o, n)) if !n.contains('/') => Self::new(o, n),
            _ => Err(format!("`{slug}` is not a valid GitHub repository (expected owner/name)")),
        }
    }

    pub fn slug(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}

/// Reads `owner/name` out of a git remote URL (https, http, ssh://, git://, scp-style `git@host:owner/name.git`).
/// Credentials embedded in the URL are ignored (and never returned). Returns `(host, repo)`.
pub fn parse_remote_url(url: &str) -> Option<(String, RepoRef)> {
    let u = url.trim();
    let (host, path) = if let Some((_, rest)) = u.split_once("://") {
        let rest = rest.split(['?', '#']).next().unwrap_or(rest);
        let (authority, path) = rest.split_once('/')?;
        let host = authority.rsplit('@').next()?.split(':').next()?;
        (host.to_string(), path.to_string())
    } else {
        // scp-like: [user@]host:owner/name. A Windows path such as C:\x\y has a backslash; a bare path has no ':'.
        let (left, path) = u.split_once(':')?;
        if left.contains('/') || left.contains('\\') {
            return None;
        }
        let host = left.rsplit('@').next()?;
        (host.to_string(), path.to_string())
    };
    // A bare drive letter or a folder name is a local path, not a host (`C:/dev/conduit`).
    if host.is_empty() || (!host.contains('.') && !host.eq_ignore_ascii_case("localhost")) {
        return None;
    }
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, name) = path.split_once('/')?;
    if name.contains('/') {
        return None;
    }
    RepoRef::new(owner, name).ok().map(|r| (host.to_lowercase(), r))
}

// ------------------------------------------------------------------ data

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RateLimit {
    pub limit: u32,
    pub remaining: u32,
    /// Unix seconds when the window resets.
    pub reset_at: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Whoami {
    pub login: String,
    pub name: Option<String>,
    /// Classic tokens only (`X-OAuth-Scopes`); fine-grained tokens report none.
    pub scopes: Vec<String>,
    /// `GitHub-Authentication-Token-Expiration`, as GitHub prints it.
    pub token_expires_at: Option<String>,
    pub rate: Option<RateLimit>,
    pub latency_ms: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct IssueSummary {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub labels: Vec<String>,
    pub assignees: Vec<String>,
    pub author: String,
    pub comments: u32,
    pub url: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    pub author: String,
    pub body: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct IssueDetail {
    #[serde(flatten)]
    pub summary: IssueSummary,
    pub body: String,
    pub comment_list: Vec<Comment>,
    /// There are more comments on GitHub than `comment_list` holds.
    pub comments_truncated: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct IssueQuery {
    /// `open` | `closed` | `all`
    pub state: String,
    pub labels: Vec<String>,
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct PullFile {
    pub filename: String,
    pub status: String,
    pub additions: u64,
    pub deletions: u64,
    /// Unified diff hunks. `None` for binary or very large files (GitHub omits them).
    pub patch: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct CheckRun {
    pub name: String,
    /// `queued` | `in_progress` | `completed`
    pub status: String,
    /// Set when completed: success, failure, neutral, cancelled, skipped, timed_out, action_required...
    pub conclusion: Option<String>,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Checks {
    /// `success` | `failure` | `pending` | `none` | `unknown` (the token cannot read checks)
    pub state: String,
    pub runs: Vec<CheckRun>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct ReviewComment {
    pub author: String,
    pub path: String,
    pub line: Option<u64>,
    pub body: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    pub author: String,
    /// APPROVED | CHANGES_REQUESTED | COMMENTED | DISMISSED | PENDING
    pub state: String,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct PullDetail {
    pub number: u64,
    pub title: String,
    /// `open` | `closed`
    pub state: String,
    pub draft: bool,
    pub merged: bool,
    /// `None` while GitHub is still computing it.
    pub mergeable: Option<bool>,
    pub mergeable_state: String,
    pub head_ref: String,
    pub head_sha: String,
    pub base_ref: String,
    pub author: String,
    pub body: String,
    pub url: String,
    pub additions: u64,
    pub deletions: u64,
    pub changed_files: u64,
    pub files: Vec<PullFile>,
    pub files_truncated: bool,
    pub checks: Checks,
    pub review_comments: Vec<ReviewComment>,
    pub reviews: Vec<Review>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NewPull {
    pub title: String,
    pub head: String,
    pub base: String,
    pub body: String,
    pub draft: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PullCreated {
    pub number: u64,
    pub url: String,
    pub draft: bool,
}

/// Just enough of a pull request to know whether one already exists for a branch.
#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct PullSummary {
    pub number: u64,
    pub url: String,
    /// `open` | `closed`
    pub state: String,
    pub draft: bool,
    pub merged: bool,
    pub head_ref: String,
    pub head_sha: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct NewIssue {
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct IssueCreated {
    pub number: u64,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CommentCreated {
    pub id: u64,
    pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewEvent {
    Approve,
    RequestChanges,
    Comment,
}

impl ReviewEvent {
    pub fn wire(self) -> &'static str {
        match self {
            Self::Approve => "APPROVE",
            Self::RequestChanges => "REQUEST_CHANGES",
            Self::Comment => "COMMENT",
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InlineComment {
    pub path: String,
    pub line: u64,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NewReview {
    pub event: ReviewEvent,
    pub body: String,
    pub comments: Vec<InlineComment>,
    /// Review the exact commit that was looked at.
    pub commit_sha: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeMethod {
    Merge,
    Squash,
    Rebase,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MergeRequest {
    pub method: MergeMethod,
    /// The head commit the person reviewed. GitHub refuses the merge if the PR has moved on since.
    pub expected_head_sha: Option<String>,
    pub commit_title: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MergeOutcome {
    pub merged: bool,
    pub sha: String,
    pub message: String,
}

// ------------------------------------------------------------------ the API

#[async_trait]
pub trait GithubApi: Send + Sync {
    /// `GET /user`: proves the token works and tells us who it belongs to.
    async fn whoami(&self) -> GhResult<Whoami>;
    async fn list_issues(&self, repo: &RepoRef, q: &IssueQuery) -> GhResult<Vec<IssueSummary>>;
    async fn get_issue(&self, repo: &RepoRef, number: u64) -> GhResult<IssueDetail>;
    async fn get_pull(&self, repo: &RepoRef, number: u64) -> GhResult<PullDetail>;
    async fn create_pull(&self, repo: &RepoRef, new: &NewPull) -> GhResult<PullCreated>;
    /// Comment on an issue or pull request (they share numbers and the same endpoint).
    async fn comment(&self, repo: &RepoRef, number: u64, body: &str) -> GhResult<CommentCreated>;
    async fn submit_review(&self, repo: &RepoRef, number: u64, review: &NewReview) -> GhResult<()>;
    async fn merge_pull(&self, repo: &RepoRef, number: u64, req: &MergeRequest) -> GhResult<MergeOutcome>;
    /// The pull request whose head is `head_ref` (a branch of this repository), preferring an open one. Used to make
    /// "open a PR" idempotent: a second attempt finds the first instead of creating a duplicate.
    async fn create_issue(&self, _repo: &RepoRef, _new: &NewIssue) -> GhResult<IssueCreated> {
        Err(GhError::Invalid("this GitHub client cannot create issues".into()))
    }
    async fn find_pull_by_head(&self, _repo: &RepoRef, _head_ref: &str) -> GhResult<Option<PullSummary>> {
        Err(GhError::Invalid("this GitHub client cannot look up pull requests by branch".into()))
    }
    /// Takes a draft pull request out of draft (GitHub only offers this through GraphQL).
    async fn mark_ready(&self, _repo: &RepoRef, _number: u64) -> GhResult<()> {
        Err(GhError::Invalid("this GitHub client cannot mark pull requests ready for review".into()))
    }
    /// Rate-limit headers of the most recent response, if any request has been made.
    fn rate(&self) -> Option<RateLimit> {
        None
    }
}

// ------------------------------------------------------------------ pure helpers

const BAD_CONCLUSIONS: [&str; 5] = ["failure", "timed_out", "cancelled", "action_required", "startup_failure"];

/// Folds check runs and legacy commit statuses into one state. Pure so it can be tested exhaustively.
pub fn summarize_checks(runs: Vec<CheckRun>) -> Checks {
    if runs.is_empty() {
        return Checks { state: "none".into(), runs };
    }
    let state = if runs.iter().any(|r| r.status == "completed" && r.conclusion.as_deref().map(|c| BAD_CONCLUSIONS.contains(&c)).unwrap_or(false)) {
        "failure"
    } else if runs.iter().any(|r| r.status != "completed") {
        "pending"
    } else {
        "success"
    };
    Checks { state: state.into(), runs }
}

/// Legacy commit statuses (`success|failure|error|pending`) expressed as check runs.
pub fn status_as_run(context: &str, state: &str, url: &str) -> CheckRun {
    let (status, conclusion) = match state {
        "success" => ("completed", Some("success")),
        "failure" | "error" => ("completed", Some("failure")),
        _ => ("in_progress", None),
    };
    CheckRun { name: context.to_string(), status: status.into(), conclusion: conclusion.map(str::to_string), url: url.to_string() }
}
