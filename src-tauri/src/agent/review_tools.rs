//! `github_review`, `github_merge` and `github_ready`: what the PR card's buttons do. They are `Write` tools in the
//! `Github` category, so each goes through the same approval card, tier policy and audit log as everything else that
//! leaves the machine. They are NOT in the chat agent's registry: only the PR card (a person pressing a button) can
//! reach them, so a prompt-injected issue cannot talk the agent into approving or merging.
//!
//! The merge always carries `expected_head_sha`: if somebody pushed to the branch after the person looked at the PR,
//! GitHub refuses and nothing is merged.

use super::approval::ToolCategory;
use super::github_tools::{clip, conn_err, describe, instance_arg, number_arg, workspace, INSTANCE_PARAM};
use super::{Preview, Tool, ToolContext, ToolError, ToolRisk};
use crate::connectors::github::{GhError, InlineComment, MergeMethod, MergeRequest, NewReview, ReviewEvent};
use crate::connectors::ConnectorRegistry;
use crate::index::redact::contains_secret;
use crate::router::types::ToolSpec;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;

pub const TOOL_REVIEW: &str = "github_review";
pub const TOOL_MERGE: &str = "github_merge";
pub const TOOL_READY: &str = "github_ready";

const MAX_BODY: usize = 20_000;
const MAX_INLINE: usize = 50;

/// One short, single-line fact the card showed the person (title, CI state). Display only; GitHub enforces the rest.
fn ctx_str(args: &Value, key: &str) -> Option<String> {
    args.get("context").and_then(|c| c.get(key)).and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()).map(|s| clip(&s.replace('\n', " "), 200))
}

fn friendly(e: GhError) -> ToolError {
    if let GhError::Rejected(m) = &e {
        let l = m.to_lowercase();
        if l.contains("own pull request") {
            return ToolError("GitHub does not let an account approve its own pull request. Use a second GitHub connection (a different account) as the reviewer, or merge without approving if the branch rules allow it.".into());
        }
        if l.contains("head branch was modified") || l.contains("sha") && l.contains("match") {
            return ToolError("the pull request changed after you looked at it (new commits). Reload the card, review again, then retry.".into());
        }
    }
    if let GhError::Http { status: 405, message } = &e {
        return ToolError(format!("GitHub says the pull request cannot be merged right now (draft, failing required checks, conflicts or branch rules): {message}"));
    }
    ToolError(e.to_string())
}

// ------------------------------------------------------------------ github_review

pub struct GithubReview {
    pub conn: Arc<ConnectorRegistry>,
}

struct ParsedReview {
    event: ReviewEvent,
    body: String,
    comments: Vec<InlineComment>,
    commit_sha: Option<String>,
}

fn parse_review(args: &Value) -> Result<ParsedReview, ToolError> {
    let event = match args.get("event").and_then(|v| v.as_str()).unwrap_or("") {
        "approve" => ReviewEvent::Approve,
        "request_changes" => ReviewEvent::RequestChanges,
        "comment" => ReviewEvent::Comment,
        other => return Err(ToolError(format!("`event` must be approve, request_changes or comment, not `{other}`"))),
    };
    let body = args.get("body").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if body.chars().count() > MAX_BODY {
        return Err(ToolError(format!("`body` is too long (limit {MAX_BODY} characters)")));
    }
    let mut comments = vec![];
    for c in args.get("comments").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
        let path = c.get("path").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let line = c.get("line").and_then(|v| v.as_u64()).unwrap_or(0);
        let text = c.get("body").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        if path.is_empty() || line == 0 || text.is_empty() {
            return Err(ToolError("each inline comment needs a `path`, a `line` (1 or more) and a `body`".into()));
        }
        comments.push(InlineComment { path, line, body: text });
    }
    if comments.len() > MAX_INLINE {
        return Err(ToolError(format!("at most {MAX_INLINE} inline comments per review")));
    }
    if contains_secret(&body) || comments.iter().any(|c| contains_secret(&c.body)) {
        return Err(ToolError("the review text contains what looks like a credential or private key, so it was not sent. Remove it and try again.".into()));
    }
    if event != ReviewEvent::Approve && body.trim().is_empty() && comments.is_empty() {
        return Err(ToolError("a review that is not an approval needs a summary or at least one inline comment".into()));
    }
    let commit_sha = args.get("commit_sha").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    if commit_sha.as_deref().map(|s| s.len() < 7 || s.len() > 64 || !s.chars().all(|c| c.is_ascii_hexdigit())).unwrap_or(false) {
        return Err(ToolError("`commit_sha` must be a hex commit id".into()));
    }
    Ok(ParsedReview { event, body, comments, commit_sha })
}

#[async_trait]
impl Tool for GithubReview {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: TOOL_REVIEW.into(),
            description: "Submit a pull request review (approve, request changes or comment) with optional inline comments.".into(),
            parameters: json!({"type": "object", "properties": {
                "number": {"type": "integer"}, "event": {"type": "string", "enum": ["approve", "request_changes", "comment"]},
                "body": {"type": "string"}, "commit_sha": {"type": "string"},
                "comments": {"type": "array", "items": {"type": "object", "properties": {"path": {"type": "string"}, "line": {"type": "integer"}, "body": {"type": "string"}}}},
                "instance": {"type": "string", "description": INSTANCE_PARAM}
            }, "required": ["number", "event"]}),
        }
    }

    fn risk(&self) -> ToolRisk {
        ToolRisk::Write
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Github
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<Preview, ToolError> {
        let n = number_arg(args, "number")?;
        let r = parse_review(args)?;
        let verb = match r.event {
            ReviewEvent::Approve => "approve",
            ReviewEvent::RequestChanges => "request changes on",
            ReviewEvent::Comment => "review",
        };
        let mut p = describe(&self.conn, ctx, args, &format!("{verb} PR #{n}"))?;
        let mut lines = vec![];
        if let Some(t) = ctx_str(args, "title") {
            lines.push(format!("PR #{n}: {t}"));
        }
        if let Some(ci) = ctx_str(args, "ci") {
            lines.push(format!("CI: {ci}"));
        }
        if let Some(s) = &r.commit_sha {
            lines.push(format!("reviewing commit {}", s.chars().take(8).collect::<String>()));
        }
        lines.push(match r.event {
            ReviewEvent::Approve => "this APPROVES the pull request".to_string(),
            ReviewEvent::RequestChanges => "this REQUESTS CHANGES; it blocks merging if the branch rules require reviews".to_string(),
            ReviewEvent::Comment => "a review comment without approving or blocking".to_string(),
        });
        p.detail["kind"] = json!("github_action");
        p.detail["action"] = json!("review");
        p.detail["title"] = json!(match r.event {
            ReviewEvent::Approve => "Approve pull request",
            ReviewEvent::RequestChanges => "Request changes",
            ReviewEvent::Comment => "Post a review",
        });
        p.detail["number"] = json!(n);
        p.detail["lines"] = json!(lines);
        p.detail["body"] = json!(r.body);
        p.detail["comments"] = json!(r.comments.iter().map(|c| json!({"path": c.path, "line": c.line, "body": c.body})).collect::<Vec<_>>());
        Ok(p)
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError> {
        let n = number_arg(&args, "number")?;
        let r = parse_review(&args)?;
        let g = self.conn.github_for(workspace(ctx)?, instance_arg(&args)).await.map_err(conn_err)?;
        let new = NewReview { event: r.event, body: r.body, comments: r.comments, commit_sha: r.commit_sha };
        match g.api.submit_review(&g.repo, n, &new).await {
            Ok(()) => Ok(format!("review submitted on #{n} ({})", new.event.wire().to_lowercase())),
            Err(e) => {
                self.conn.note_failure(&g.instance.id, &e);
                Err(friendly(e))
            }
        }
    }
}

// ------------------------------------------------------------------ github_merge

pub struct GithubMerge {
    pub conn: Arc<ConnectorRegistry>,
}

fn parse_merge(args: &Value) -> Result<(MergeMethod, String, Option<String>), ToolError> {
    let method = match args.get("method").and_then(|v| v.as_str()).unwrap_or("squash") {
        "squash" => MergeMethod::Squash,
        "merge" => MergeMethod::Merge,
        "rebase" => MergeMethod::Rebase,
        other => return Err(ToolError(format!("`method` must be squash, merge or rebase, not `{other}`"))),
    };
    let sha = args.get("expected_head_sha").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if sha.len() < 7 || sha.len() > 64 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(ToolError("`expected_head_sha` is required (the commit you reviewed), so a PR that changed meanwhile is never merged".into()));
    }
    let title = args.get("commit_title").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(|s| s.to_string());
    if let Some(t) = &title {
        if t.chars().count() > 250 || t.contains('\n') || contains_secret(t) {
            return Err(ToolError("`commit_title` must be one line of at most 250 characters without credentials".into()));
        }
    }
    Ok((method, sha, title))
}

#[async_trait]
impl Tool for GithubMerge {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: TOOL_MERGE.into(),
            description: "Merge a pull request (squash by default) only if its head is still the reviewed commit.".into(),
            parameters: json!({"type": "object", "properties": {
                "number": {"type": "integer"}, "method": {"type": "string", "enum": ["squash", "merge", "rebase"]},
                "expected_head_sha": {"type": "string"}, "commit_title": {"type": "string"},
                "instance": {"type": "string", "description": INSTANCE_PARAM}
            }, "required": ["number", "expected_head_sha"]}),
        }
    }

    fn risk(&self) -> ToolRisk {
        ToolRisk::Write
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Github
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<Preview, ToolError> {
        let n = number_arg(args, "number")?;
        let (method, sha, title) = parse_merge(args)?;
        let name = match method {
            MergeMethod::Squash => "squash and merge",
            MergeMethod::Merge => "merge",
            MergeMethod::Rebase => "rebase and merge",
        };
        let base = ctx_str(args, "base").unwrap_or_else(|| "the base branch".into());
        let mut p = describe(&self.conn, ctx, args, &format!("{name} PR #{n} into {base}"))?;
        let mut lines = vec![];
        if let Some(t) = ctx_str(args, "title") {
            lines.push(format!("PR #{n}: {t}"));
        }
        lines.push(format!("{name} into {base}"));
        if let Some(ci) = ctx_str(args, "ci") {
            lines.push(format!("CI: {ci}"));
        }
        if let Some(d) = ctx_str(args, "diffstat") {
            lines.push(d);
        }
        lines.push(format!("only if the head is still {} (GitHub refuses otherwise)", sha.chars().take(8).collect::<String>()));
        if let Some(t) = title {
            lines.push(format!("commit title: {t}"));
        }
        p.detail["kind"] = json!("github_action");
        p.detail["action"] = json!("merge");
        p.detail["title"] = json!("Merge pull request");
        p.detail["number"] = json!(n);
        p.detail["lines"] = json!(lines);
        p.detail["danger"] = json!(true);
        Ok(p)
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError> {
        let n = number_arg(&args, "number")?;
        let (method, sha, title) = parse_merge(&args)?;
        let g = self.conn.github_for(workspace(ctx)?, instance_arg(&args)).await.map_err(conn_err)?;
        match g.api.merge_pull(&g.repo, n, &MergeRequest { method, expected_head_sha: Some(sha), commit_title: title }).await {
            Ok(o) if o.merged => Ok(format!("merged #{n} as {}", o.sha.chars().take(8).collect::<String>())),
            Ok(o) => Err(ToolError(format!("GitHub did not merge #{n}: {}", if o.message.is_empty() { "no reason given" } else { &o.message }))),
            Err(e) => {
                self.conn.note_failure(&g.instance.id, &e);
                Err(friendly(e))
            }
        }
    }
}

// ------------------------------------------------------------------ github_ready

pub struct GithubReady {
    pub conn: Arc<ConnectorRegistry>,
}

#[async_trait]
impl Tool for GithubReady {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: TOOL_READY.into(),
            description: "Take a draft pull request out of draft (\"Ready for review\").".into(),
            parameters: json!({"type": "object", "properties": {"number": {"type": "integer"}, "instance": {"type": "string", "description": INSTANCE_PARAM}}, "required": ["number"]}),
        }
    }

    fn risk(&self) -> ToolRisk {
        ToolRisk::Write
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Github
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<Preview, ToolError> {
        let n = number_arg(args, "number")?;
        let mut p = describe(&self.conn, ctx, args, &format!("mark PR #{n} ready for review"))?;
        p.detail["kind"] = json!("github_action");
        p.detail["action"] = json!("ready");
        p.detail["title"] = json!("Mark ready for review");
        p.detail["number"] = json!(n);
        p.detail["lines"] = json!([format!("PR #{n} leaves draft; reviewers are notified and it can be merged")]);
        Ok(p)
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError> {
        let n = number_arg(&args, "number")?;
        let g = self.conn.github_for(workspace(ctx)?, instance_arg(&args)).await.map_err(conn_err)?;
        match g.api.mark_ready(&g.repo, n).await {
            Ok(()) => Ok(format!("#{n} is ready for review")),
            Err(e) => {
                self.conn.note_failure(&g.instance.id, &e);
                Err(ToolError(e.to_string()))
            }
        }
    }
}
