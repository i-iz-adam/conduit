//! `git_status` and `git_diff` (read) and `git_commit` (approval) for the active worktree.

use super::approval::ToolCategory;
use super::fs_tools::{require_worktree, scope_of};
use super::{Preview, Tool, ToolContext, ToolError, ToolRisk};
use crate::git::diff::{get_diff, LineKind};
use crate::git::status::{status, EntryKind};
use crate::git::worktree::commit_all;
use crate::router::types::ToolSpec;
use async_trait::async_trait;
use serde_json::{json, Value};

fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> impl std::future::Future<Output = Result<T, ToolError>> {
    async move { tokio::task::spawn_blocking(f).await.map_err(|e| ToolError(format!("background task failed: {e}"))) }
}

fn entry_code(e: &crate::git::status::StatusEntry) -> String {
    match e.kind {
        EntryKind::Untracked => "??".into(),
        _ => format!("{}{}", e.index, e.worktree),
    }
}

pub struct GitStatus;

#[async_trait]
impl Tool for GitStatus {
    fn spec(&self) -> ToolSpec {
        ToolSpec { name: "git_status".into(), description: "Show the branch and changed files of the workspace or active worktree.".into(), parameters: json!({"type":"object","properties":{}}) }
    }
    async fn execute(&self, _args: Value, ctx: &ToolContext) -> Result<String, ToolError> {
        let root = scope_of(ctx)?.root().to_path_buf();
        let st = blocking(move || status(&root)).await?.map_err(|e| ToolError(e.to_string()))?;
        let mut out = format!("branch: {}\n", st.branch.unwrap_or_else(|| "(detached)".into()));
        if st.clean {
            out.push_str("working tree clean\n");
        }
        for e in st.entries.iter().filter(|e| e.kind != EntryKind::Ignored).take(200) {
            out.push_str(&format!("{} {}{}\n", entry_code(e), e.path, e.orig_path.as_ref().map(|o| format!(" (from {o})")).unwrap_or_default()));
        }
        Ok(out)
    }
}

pub struct GitDiff;

#[async_trait]
impl Tool for GitDiff {
    fn spec(&self) -> ToolSpec {
        ToolSpec { name: "git_diff".into(), description: "Show everything this worktree has changed relative to the branch it started from (committed and uncommitted, including new files), as a unified diff. Optional `path` limits it to one file.".into(), parameters: json!({"type":"object","properties":{"path":{"type":"string"}}}) }
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError> {
        let (scope, wt) = require_worktree(ctx)?;
        let (root, base) = (scope.root().to_path_buf(), wt.base_sha.clone());
        let d = blocking(move || get_diff(&root, &base)).await?.map_err(|e| ToolError(e.to_string()))?;
        let only = args["path"].as_str().map(|p| p.replace('\\', "/"));
        let mut out = String::new();
        for f in d.files.iter().filter(|f| only.as_ref().map(|o| &f.path == o).unwrap_or(true)) {
            out.push_str(&format!("--- {} ({:?}, +{} -{})\n", f.path, f.status, f.additions, f.deletions));
            if f.binary {
                out.push_str("(binary)\n");
            }
            for h in &f.hunks {
                out.push_str(&format!("{}\n", h.header));
                for l in &h.lines {
                    let c = match l.kind {
                        LineKind::Add => '+',
                        LineKind::Del => '-',
                        LineKind::Ctx => ' ',
                    };
                    out.push(c);
                    out.push_str(&l.text);
                    out.push('\n');
                }
            }
            if out.len() > 30_000 {
                out.push_str("[diff cut at 30000 characters; pass `path` for one file]\n");
                break;
            }
        }
        Ok(if out.is_empty() { "no changes".into() } else { out })
    }
}

pub struct GitCommit;

#[async_trait]
impl Tool for GitCommit {
    fn spec(&self) -> ToolSpec {
        ToolSpec { name: "git_commit".into(), description: "Stage all changes in the active worktree and commit them on its conduit/* branch. Never pushes. Needs the user's approval.".into(), parameters: json!({"type":"object","properties":{"message":{"type":"string"}},"required":["message"]}) }
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::Write
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Git
    }
    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<Preview, ToolError> {
        let (scope, wt) = require_worktree(ctx)?;
        let msg = args["message"].as_str().unwrap_or("").trim().to_string();
        if msg.is_empty() {
            return Err(ToolError("commit message is empty".into()));
        }
        let st = status(scope.root()).map_err(|e| ToolError(e.to_string()))?;
        if st.clean {
            return Err(ToolError("nothing to commit".into()));
        }
        let files: Vec<Value> = st.entries.iter().filter(|e| e.kind != EntryKind::Ignored).take(60).map(|e| json!({"code": entry_code(e), "path": e.path})).collect();
        Ok(Preview { summary: format!("commit on {}: {}", wt.branch, msg.lines().next().unwrap_or("")), detail: json!({"kind": "commit", "branch": wt.branch, "message": msg, "files": files}) })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError> {
        let (scope, _) = require_worktree(ctx)?;
        let root = scope.root().to_path_buf();
        let msg = args["message"].as_str().unwrap_or("").to_string();
        let c = blocking(move || commit_all(&root, &msg)).await?.map_err(|e| ToolError(e.to_string()))?;
        Ok(format!("committed {} on {}: {}", c.short_sha, c.branch, c.summary))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::WorktreeCtx;
    use crate::git::worktree::{create_worktree, testutil::temp_repo};
    use std::path::PathBuf;

    fn ctx_for(wt_path: &str, base: &str) -> ToolContext {
        ToolContext { workspace_id: Some("w".into()), root: Some(PathBuf::from(wt_path)), worktree: Some(WorktreeCtx { id: "id".into(), branch: "conduit/issue-3".into(), base_sha: base.into() }), run_id: None }
    }

    #[tokio::test]
    async fn status_diff_and_commit_tools_work_in_a_real_worktree() {
        let (container, repo) = temp_repo();
        let wt = create_worktree(&repo, 3, "main").unwrap();
        let ctx = ctx_for(&wt.path, &wt.base_sha);
        assert!(GitStatus.execute(json!({}), &ctx).await.unwrap().contains("working tree clean"));
        assert!(GitCommit.prepare(&json!({"message":"x"}), &ctx).unwrap_err().0.contains("nothing to commit"));

        std::fs::write(PathBuf::from(&wt.path).join("src/main.rs"), "fn main() { println!(\"x\"); }\n").unwrap();
        std::fs::write(PathBuf::from(&wt.path).join("added.txt"), "new\n").unwrap();
        let st = GitStatus.execute(json!({}), &ctx).await.unwrap();
        assert!(st.contains("conduit/issue-3") && st.contains("src/main.rs") && st.contains("?? added.txt"), "{st}");
        let diff = GitDiff.execute(json!({}), &ctx).await.unwrap();
        assert!(diff.contains("--- src/main.rs") && diff.contains("+fn main() { println!") && diff.contains("--- added.txt"), "{diff}");
        assert!(!GitDiff.execute(json!({"path":"added.txt"}), &ctx).await.unwrap().contains("src/main.rs"));

        let prev = GitCommit.prepare(&json!({"message":"Add things\n\ndetails"}), &ctx).unwrap();
        assert_eq!(prev.detail["kind"], "commit");
        assert_eq!(prev.detail["files"].as_array().unwrap().len(), 2);
        let done = GitCommit.execute(json!({"message":"Add things"}), &ctx).await.unwrap();
        assert!(done.contains("conduit/issue-3") && done.contains("Add things"));
        assert!(GitDiff.execute(json!({}), &ctx).await.unwrap().contains("added.txt"), "committed work still diffs against the base");
        // Main tree clean and untouched.
        assert!(crate::git::status::status(&repo).unwrap().clean);
        // Without a worktree the commit tool refuses.
        let main_ctx = ToolContext { worktree: None, ..ctx_for(repo.to_str().unwrap(), "x") };
        assert!(GitCommit.prepare(&json!({"message":"x"}), &main_ctx).is_err());
        assert!(GitDiff.execute(json!({}), &main_ctx).await.is_err());
        std::fs::remove_dir_all(container).ok();
    }
}
