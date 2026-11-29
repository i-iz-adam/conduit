//! `git_push` and `github_open_pr`: the two steps that take work OUT of the worktree and onto GitHub. Both are
//! `Write` tools in the `Github` category, so each shows an approval card (what will be pushed, to which repository, as
//! which account) unless the person whitelisted that category in Settings > Security.
//!
//! The issue-to-PR pipeline calls the same tools through the same approval path; it simply does not hand them to the
//! model, so an agent can never push or open a pull request on its own initiative.

use super::approval::ToolCategory;
use super::fs_tools::require_worktree;
use super::github_tools::{conn_err, describe, instance_arg, workspace, INSTANCE_PARAM};
use super::{Preview, Tool, ToolContext, ToolError, ToolRisk};
use crate::connectors::github::{GhError, NewPull};
use crate::connectors::ConnectorRegistry;
use crate::db::Database;
use crate::git::cli::git;
use crate::git::push::{push_branch, Pushed};
use crate::git::status::{status, EntryKind};
use crate::index::redact::contains_secret;
use crate::router::types::ToolSpec;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const TOOL_PUSH: &str = "git_push";
pub const TOOL_OPEN_PR: &str = "github_open_pr";

/// Seam between the tool and the network: production pushes over HTTPS with the connection's token, tests push to a
/// local bare repository.
#[async_trait]
pub trait Pusher: Send + Sync {
    async fn push(&self, worktree: &Path, workspace_id: &str, alias: Option<&str>) -> Result<Pushed, String>;
    /// Refreshes `origin/<branch>` in `repo`; returns the ref a new worktree should start from.
    async fn fetch_base(&self, repo: &Path, workspace_id: &str, alias: Option<&str>, branch: &str) -> Result<String, String>;
}

pub struct RealPusher {
    pub conn: Arc<ConnectorRegistry>,
}

#[async_trait]
impl Pusher for RealPusher {
    async fn push(&self, worktree: &Path, workspace_id: &str, alias: Option<&str>) -> Result<Pushed, String> {
        let (conn, wt, ws, alias) = (self.conn.clone(), worktree.to_path_buf(), workspace_id.to_string(), alias.map(str::to_string));
        tokio::task::spawn_blocking(move || {
            let auth = conn.push_auth(&ws, alias.as_deref()).map_err(|e| e.to_string())?;
            push_branch(&wt, &auth.remote_url, Some(&auth.token)).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| format!("background task failed: {e}"))?
    }

    async fn fetch_base(&self, repo: &Path, workspace_id: &str, alias: Option<&str>, branch: &str) -> Result<String, String> {
        let (conn, repo, ws, alias, branch) = (self.conn.clone(), repo.to_path_buf(), workspace_id.to_string(), alias.map(str::to_string), branch.to_string());
        tokio::task::spawn_blocking(move || {
            let auth = conn.push_auth(&ws, alias.as_deref()).map_err(|e| e.to_string())?;
            crate::git::push::fetch_branch(&repo, &auth.remote_url, Some(&auth.token), &branch).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| format!("background task failed: {e}"))?
    }
}

/// `(commits ahead of the base, up to 10 one-line subjects, shortstat)`.
fn ahead_of_base(root: &Path, base_sha: &str) -> (usize, Vec<String>, String) {
    let range = format!("{base_sha}..HEAD");
    let count = git(root, &["rev-list", "--count", &range]).ok().and_then(|c| c.parse().ok()).unwrap_or(0);
    let log = git(root, &["log", "--oneline", "-n", "10", &range]).map(|l| l.lines().map(str::to_string).collect()).unwrap_or_default();
    let stat = git(root, &["diff", "--shortstat", &range]).unwrap_or_default();
    (count, log, stat)
}

/// The PR targets the branch name on GitHub, not our local remote-tracking ref (`origin/main` -> `main`).
pub fn pr_base(base_branch: &str) -> String {
    base_branch.strip_prefix("origin/").unwrap_or(base_branch).to_string()
}

fn lines_of(v: &[String]) -> Value {
    json!(v)
}

// ------------------------------------------------------------------ git_push

pub struct GitPush {
    pub conn: Arc<ConnectorRegistry>,
    pub pusher: Arc<dyn Pusher>,
}

#[async_trait]
impl Tool for GitPush {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: TOOL_PUSH.into(),
            description: "Push the active worktree's conduit/* branch to the workspace's GitHub repository (never forces, never pushes any other branch). The person approves it first.".into(),
            parameters: json!({"type": "object", "properties": { "instance": {"type": "string", "description": INSTANCE_PARAM} }}),
        }
    }

    fn risk(&self) -> ToolRisk {
        ToolRisk::Write
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Github
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<Preview, ToolError> {
        let (scope, wt) = require_worktree(ctx)?;
        let root = scope.root().to_path_buf();
        let (n, log, stat) = ahead_of_base(&root, &wt.base_sha);
        if n == 0 {
            return Err(ToolError("nothing to push: this branch has no commits yet. Commit first.".into()));
        }
        let dirty = status(&root).map(|s| s.entries.iter().filter(|e| e.kind != EntryKind::Ignored).count()).unwrap_or(0);
        let mut p = describe(&self.conn, ctx, args, &format!("push {} ({n} commit{})", wt.branch, if n == 1 { "" } else { "s" }))?;
        let mut lines = vec![format!("branch {} · {n} commit{} ahead of its base", wt.branch, if n == 1 { "" } else { "s" })];
        lines.extend(log.into_iter().map(|l| format!("  {l}")));
        if !stat.is_empty() {
            lines.push(stat);
        }
        if dirty > 0 {
            lines.push(format!("{dirty} uncommitted file(s) are NOT included"));
        }
        lines.push("normal push: no force, only this branch".into());
        p.detail["kind"] = json!("github_action");
        p.detail["action"] = json!("push");
        p.detail["title"] = json!("Push branch to GitHub");
        p.detail["lines"] = lines_of(&lines);
        Ok(p)
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError> {
        let (scope, _) = require_worktree(ctx)?;
        let ws = workspace(ctx)?.to_string();
        let root: PathBuf = scope.root().to_path_buf();
        match self.pusher.push(&root, &ws, instance_arg(&args)).await {
            Ok(p) => Ok(format!("pushed {} at {}", p.branch, p.sha.chars().take(8).collect::<String>())),
            Err(e) => Err(ToolError(e)),
        }
    }
}

// ------------------------------------------------------------------ github_open_pr

const MAX_TITLE: usize = 200;
const MAX_BODY: usize = 20_000;

pub struct GithubOpenPr {
    pub conn: Arc<ConnectorRegistry>,
    pub db: Arc<Database>,
}

fn pr_args(args: &Value) -> Result<(String, String), ToolError> {
    let title = args.get("title").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let body = args.get("body").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if title.is_empty() {
        return Err(ToolError("`title` must not be empty".into()));
    }
    if title.chars().count() > MAX_TITLE || title.contains('\n') {
        return Err(ToolError(format!("`title` must be one line of at most {MAX_TITLE} characters")));
    }
    if body.chars().count() > MAX_BODY {
        return Err(ToolError(format!("`body` is too long (limit {MAX_BODY} characters)")));
    }
    if contains_secret(&title) || contains_secret(&body) {
        return Err(ToolError("the pull request text contains what looks like a credential or private key, so it was not sent. Remove it and try again.".into()));
    }
    Ok((title, body))
}

#[async_trait]
impl Tool for GithubOpenPr {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: TOOL_OPEN_PR.into(),
            description: "Open a DRAFT pull request from the active worktree's pushed conduit/* branch into its base branch. Include `Closes #N` in the body. If a pull request for the branch already exists, nothing new is created. The person approves it first.".into(),
            parameters: json!({"type": "object", "properties": {
                "title": {"type": "string"}, "body": {"type": "string", "description": "markdown; end with `Closes #N`"},
                "instance": {"type": "string", "description": INSTANCE_PARAM}
            }, "required": ["title", "body"]}),
        }
    }

    fn risk(&self) -> ToolRisk {
        ToolRisk::Write
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Github
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<Preview, ToolError> {
        let (_, wt) = require_worktree(ctx)?;
        let (title, body) = pr_args(args)?;
        let base = self.db.get_worktree_row(&wt.id).ok().flatten().map(|r| pr_base(&r.base_branch)).filter(|b| !b.is_empty()).ok_or_else(|| ToolError("this worktree has no recorded base branch".into()))?;
        let mut p = describe(&self.conn, ctx, args, &format!("open a draft pull request {} → {base}", wt.branch))?;
        p.detail["kind"] = json!("github_action");
        p.detail["action"] = json!("open_pr");
        p.detail["title"] = json!("Open a draft pull request");
        p.detail["lines"] = lines_of(&[format!("{} → {base}", wt.branch), format!("title: {title}"), "opened as a DRAFT; nothing is merged".into()]);
        p.detail["body"] = json!(body);
        Ok(p)
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError> {
        let (_, wt) = require_worktree(ctx)?;
        let (title, body) = pr_args(&args)?;
        let base = self.db.get_worktree_row(&wt.id).ok().flatten().map(|r| pr_base(&r.base_branch)).ok_or_else(|| ToolError("this worktree has no recorded base branch".into()))?;
        let g = self.conn.github_for(workspace(ctx)?, instance_arg(&args)).await.map_err(conn_err)?;
        let existing = |p: crate::connectors::github::PullSummary| format!("a pull request for {} already exists: #{} ({}{}). Not creating another: {}", wt.branch, p.number, p.state, if p.draft { ", draft" } else { "" }, p.url);
        match g.api.find_pull_by_head(&g.repo, &wt.branch).await {
            Ok(Some(p)) if p.state == "open" => return Ok(existing(p)),
            Ok(_) => {}
            Err(e) => {
                self.conn.note_failure(&g.instance.id, &e);
                return Err(ToolError(e.to_string()));
            }
        }
        let new = NewPull { title, head: wt.branch.clone(), base, body, draft: true };
        match g.api.create_pull(&g.repo, &new).await {
            Ok(c) => Ok(format!("opened draft pull request #{}: {}", c.number, c.url)),
            // A race (two clicks, two runs): GitHub says one exists. Adopt it.
            Err(GhError::Rejected(m)) if m.to_lowercase().contains("already exists") => match g.api.find_pull_by_head(&g.repo, &wt.branch).await {
                Ok(Some(p)) if p.state == "open" => Ok(existing(p)),
                _ => Err(ToolError(GhError::Rejected(m).to_string())),
            },
            Err(e) => {
                self.conn.note_failure(&g.instance.id, &e);
                Err(ToolError(e.to_string()))
            }
        }
    }
}
