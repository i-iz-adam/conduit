//! Slice 6 commands: assign an issue, watch / resume / cancel runs, autopilot, issue memory, preview build, and the PR
//! card's data and buttons. Review, merge and "ready for review" run through the SAME approval path as every other
//! external write (`execute_call`: tier policy, approval card, audit), so pressing a button asks for confirmation unless
//! the person whitelisted GitHub writes in Settings > Security.

use super::worktree::active_workspace;
use super::{AppState, CmdResult};
use crate::agent::approval::{Approver, AuditSink, PolicySource};
use crate::agent::review_tools::{GithubMerge, GithubReady, GithubReview, TOOL_MERGE, TOOL_READY, TOOL_REVIEW};
use crate::agent::{execute_call, AgentConfig, Tool, ToolContext};
use crate::connectors::github::patch::{parse_patch, PatchHunk};
use crate::connectors::github::PullDetail;
use crate::db::IssueRunRow;
use crate::pipeline::poller::{self, AutopilotConfig, PollReport};
use crate::pipeline::preview::PreviewInfo;
use crate::pipeline::sync::{sync_issues, SyncReport};
use crate::router::types::ToolCall;
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::Arc;
use tauri::State;

// ------------------------------------------------------------------ runs

#[tauri::command]
pub async fn pipeline_start(state: State<'_, AppState>, issue_number: u64, instance: Option<String>) -> CmdResult<IssueRunRow> {
    let ws = active_workspace(&state.db)?;
    Ok(state.pipeline.start(&ws.id, issue_number, instance.as_deref(), "manual").await?)
}

#[tauri::command]
pub fn pipeline_list(state: State<'_, AppState>) -> CmdResult<Vec<IssueRunRow>> {
    let ws = active_workspace(&state.db)?;
    Ok(state.db.run_list(&ws.id)?)
}

#[tauri::command]
pub async fn pipeline_resume(state: State<'_, AppState>, run_id: String) -> CmdResult<IssueRunRow> {
    Ok(state.pipeline.resume(&run_id).await?)
}

#[tauri::command]
pub fn pipeline_cancel(state: State<'_, AppState>, run_id: String) -> bool {
    state.pipeline.cancel(&run_id)
}

#[tauri::command]
pub async fn pipeline_address_review(state: State<'_, AppState>, pr_number: u64, instance: Option<String>) -> CmdResult<IssueRunRow> {
    let ws = active_workspace(&state.db)?;
    Ok(state.pipeline.address_review(&ws.id, pr_number, instance.as_deref()).await?)
}

/// Forgets a finished, failed or cancelled run (not its worktree or branch). Lets the poller pick the issue up again.
#[tauri::command]
pub fn pipeline_forget(state: State<'_, AppState>, run_id: String) -> CmdResult<()> {
    if state.pipeline.is_running(&run_id) {
        return Err("stop the run first".into());
    }
    let run = state.db.run_get(&run_id)?.ok_or("unknown run")?;
    if crate::db::ACTIVE_PHASES.contains(&run.phase.as_str()) {
        return Err("stop the run first".into());
    }
    state.db.run_delete(&run_id)?;
    state.events.emit("pipeline:changed", json!({}));
    Ok(())
}

// ------------------------------------------------------------------ autopilot and issue memory

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutopilotView {
    pub config: AutopilotConfig,
    pub last: Option<PollReport>,
    /// The Terminal tier is `auto`: an autopilot run could then execute commands without asking. Shown as a warning.
    pub terminal_is_auto: bool,
    pub file_write_is_auto: bool,
}

fn autopilot_view(state: &AppState, ws: &str) -> AutopilotView {
    use crate::agent::approval::{Tier, ToolCategory};
    AutopilotView {
        config: poller::load(&state.db, ws),
        last: state.poll.last.lock().unwrap_or_else(|e| e.into_inner()).get(ws).cloned(),
        terminal_is_auto: state.db.tier(ToolCategory::Terminal) == Tier::Auto,
        file_write_is_auto: state.db.tier(ToolCategory::FileWrite) == Tier::Auto,
    }
}

#[tauri::command]
pub fn autopilot_get(state: State<'_, AppState>) -> CmdResult<AutopilotView> {
    let ws = active_workspace(&state.db)?;
    Ok(autopilot_view(&state, &ws.id))
}

#[tauri::command]
pub fn autopilot_set(state: State<'_, AppState>, config: AutopilotConfig) -> CmdResult<AutopilotView> {
    let ws = active_workspace(&state.db)?;
    poller::save(&state.db, &ws.id, &config)?;
    Ok(autopilot_view(&state, &ws.id))
}

#[tauri::command]
pub async fn autopilot_poll_now(state: State<'_, AppState>) -> CmdResult<PollReport> {
    let ws = active_workspace(&state.db)?;
    let rep = poller::poll_once(&state.pipeline, &ws.id).await;
    state.poll.last.lock().unwrap_or_else(|e| e.into_inner()).insert(ws.id.clone(), rep.clone());
    state.events.emit("autopilot:status", json!({ "report": rep }));
    Ok(rep)
}

#[tauri::command]
pub async fn issues_sync(state: State<'_, AppState>, instance: Option<String>) -> CmdResult<SyncReport> {
    let ws = active_workspace(&state.db)?;
    Ok(sync_issues(&state.db, &state.connectors, &ws.id, instance.as_deref()).await?)
}

#[tauri::command]
pub fn issues_indexed(state: State<'_, AppState>) -> CmdResult<Vec<crate::db::IssueMeta>> {
    let ws = active_workspace(&state.db)?;
    Ok(state.db.issue_meta_list(&ws.id)?)
}

#[tauri::command]
pub fn issues_search(state: State<'_, AppState>, query: String, limit: Option<usize>) -> CmdResult<Vec<crate::index::issues::IssueHit>> {
    let ws = active_workspace(&state.db)?;
    Ok(crate::index::issues::search(&state.db, &ws.id, &query, limit.unwrap_or(10), None, crate::db::now_secs())?)
}

#[tauri::command]
pub fn issue_pin(state: State<'_, AppState>, number: i64, pinned: bool) -> CmdResult<bool> {
    let ws = active_workspace(&state.db)?;
    Ok(state.db.issue_set_pinned(&ws.id, number, pinned)?)
}

// ------------------------------------------------------------------ preview build

#[tauri::command]
pub fn preview_start(state: State<'_, AppState>, worktree_id: String) -> CmdResult<PreviewInfo> {
    let ws = active_workspace(&state.db)?;
    let wt = state.db.get_worktree_row(&worktree_id)?.filter(|w| w.workspace_id == ws.id).ok_or("unknown worktree")?;
    let _ = state.db.audit(Some(&ws.id), "user", &format!("launch preview build (CONDUIT_PROFILE=dev) in {}", wt.path), "APPROVED");
    Ok(state.preview.start(&wt)?)
}

#[tauri::command]
pub fn preview_stop(state: State<'_, AppState>) -> bool {
    state.preview.stop()
}

#[tauri::command]
pub fn preview_status(state: State<'_, AppState>) -> PreviewInfo {
    state.preview.info()
}

// ------------------------------------------------------------------ PR card

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrFileView {
    pub filename: String,
    pub status: String,
    pub additions: u64,
    pub deletions: u64,
    pub hunks: Vec<PatchHunk>,
    /// GitHub sent no patch (binary, or too large).
    pub patch_omitted: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrView {
    pub repo: String,
    pub pr: PullDetail,
    pub files: Vec<PrFileView>,
    pub run: Option<IssueRunRow>,
    pub run_active: bool,
    /// Matches the worktree that the "Launch Preview Build" and "Address Review Comments" buttons act on.
    pub worktree_id: Option<String>,
    pub preview: PreviewInfo,
}

#[tauri::command]
pub async fn github_pr_get(state: State<'_, AppState>, number: u64, instance: Option<String>) -> CmdResult<PrView> {
    let ws = active_workspace(&state.db)?;
    let g = state.connectors.github_for(&ws.id, instance.as_deref()).await?;
    let mut pr = match g.api.get_pull(&g.repo, number).await {
        Ok(p) => p,
        Err(e) => {
            state.connectors.note_failure(&g.instance.id, &e);
            return Err(e.into());
        }
    };
    let files = pr
        .files
        .drain(..)
        .map(|f| PrFileView { hunks: f.patch.as_deref().map(parse_patch).unwrap_or_default(), patch_omitted: f.patch.is_none(), filename: f.filename, status: f.status, additions: f.additions, deletions: f.deletions })
        .collect();
    let run = state.db.run_for_pr(&ws.id, number as i64)?;
    let run_active = run.as_ref().map(|r| state.pipeline.is_running(&r.id)).unwrap_or(false);
    let worktree_id = run.as_ref().and_then(|r| r.worktree_id.clone()).filter(|id| state.db.get_worktree_row(id).ok().flatten().map(|w| std::path::Path::new(&w.path).is_dir()).unwrap_or(false));
    Ok(PrView { repo: g.repo.slug(), pr, files, run, run_active, worktree_id, preview: state.preview.info() })
}

async fn run_github_action(state: &AppState, tool: Arc<dyn Tool>, name: &str, args: Value) -> CmdResult<String> {
    let ws = active_workspace(&state.db)?;
    let cfg = AgentConfig {
        approver: Some(state.approvals.clone() as Arc<dyn Approver>),
        policy: Some(state.db.clone() as Arc<dyn PolicySource>),
        audit: Some(state.db.clone() as Arc<dyn AuditSink>),
        ..Default::default()
    };
    let ctx = ToolContext { workspace_id: Some(ws.id.clone()), root: Some(ws.root_path.clone().into()), worktree: None, run_id: None };
    let call = ToolCall { id: uuid::Uuid::new_v4().to_string(), name: name.into(), arguments: args, meta: None };
    let (ok, out, _) = execute_call(&tool, &call, &cfg, &ctx, &|_| {}).await;
    if ok {
        Ok(out)
    } else {
        Err(out.strip_prefix("error: ").unwrap_or(&out).to_string().into())
    }
}

#[tauri::command]
pub async fn github_pr_review(state: State<'_, AppState>, args: Value) -> CmdResult<String> {
    run_github_action(&state, Arc::new(GithubReview { conn: state.connectors.clone() }), TOOL_REVIEW, args).await
}

#[tauri::command]
pub async fn github_pr_ready(state: State<'_, AppState>, args: Value) -> CmdResult<String> {
    run_github_action(&state, Arc::new(GithubReady { conn: state.connectors.clone() }), TOOL_READY, args).await
}

/// Merges (always with `expected_head_sha`). On success the run is marked `merged`.
#[tauri::command]
pub async fn github_pr_merge(state: State<'_, AppState>, args: Value) -> CmdResult<String> {
    let out = run_github_action(&state, Arc::new(GithubMerge { conn: state.connectors.clone() }), TOOL_MERGE, args.clone()).await?;
    if let (Ok(ws), Some(n)) = (active_workspace(&state.db), args.get("number").and_then(|v| v.as_i64())) {
        if let Ok(Some(run)) = state.db.run_for_pr(&ws.id, n) {
            if let Ok(row) = state.db.run_patch(&run.id, &crate::db::RunPatch::phase(crate::pipeline::phase::MERGED, "The pull request was merged.")) {
                state.events.emit("pipeline:update", json!({ "run": row }));
            }
        }
    }
    Ok(out)
}
