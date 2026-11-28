//! Worktree, diff, verification, process and approval commands. Git and file work runs on blocking
//! threads; nothing here touches the user's main working tree.

use super::{AppState, CmdResult};
use crate::agent::approval::{Decision, Tier, ToolCategory};
use crate::agent::WorktreeCtx;
use crate::db::{Database, Workspace, WorktreeRow};
use crate::exec::policy::check_agent_argv;
use crate::exec::runner::RunSpec;
use crate::exec::stack::detect_layout;
use crate::git::diff::{get_diff, DiffSet};
use crate::git::status::{status, EntryKind};
use crate::git::worktree::{cleanup_worktree, commit_all, create_worktree, detect_default_branch, CommitInfo};
use crate::scope::display_path;
use crate::verify::config::{validate_steps, VerifyConfig, VerifyStep};
use crate::verify::{run_verify, VerifyReport, VerifyRequest};
use serde::Serialize;
use std::path::{Path, PathBuf};
use tauri::State;

pub(crate) fn active_workspace(db: &Database) -> CmdResult<Workspace> {
    let id = db.kv_get("active_workspace_id")?.ok_or("open a workspace folder first")?;
    db.get_workspace(&id)?.ok_or_else(|| "the active workspace no longer exists".into())
}

fn active_key(ws_id: &str) -> String {
    format!("active_worktree:{ws_id}")
}

/// The worktree the chat is scoped to, if one is selected and still exists on disk.
pub(crate) fn active_worktree(db: &Database, ws_id: &str) -> Option<WorktreeRow> {
    let id = db.kv_get(&active_key(ws_id)).ok().flatten().filter(|s| !s.is_empty())?;
    db.get_worktree_row(&id).ok().flatten().filter(|r| r.workspace_id == ws_id && Path::new(&r.path).is_dir())
}

pub(crate) fn ctx_for(row: &WorktreeRow) -> WorktreeCtx {
    WorktreeCtx { id: row.id.clone(), branch: row.branch.clone(), base_sha: row.base_sha.clone() }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeView {
    #[serde(flatten)]
    pub row: WorktreeRow,
    pub exists: bool,
    pub clean: bool,
    pub changed_files: usize,
    pub head_branch: Option<String>,
    pub active: bool,
    pub dir_name: String,
    pub error: Option<String>,
}

fn view(row: WorktreeRow, active: bool) -> WorktreeView {
    let path = PathBuf::from(&row.path);
    let dir_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let exists = path.is_dir();
    let (mut clean, mut changed_files, mut head_branch, mut error) = (true, 0, None, None);
    if exists {
        match status(&path) {
            Ok(s) => {
                clean = s.clean;
                changed_files = s.entries.iter().filter(|e| e.kind != EntryKind::Ignored).count();
                head_branch = s.branch;
            }
            Err(e) => error = Some(e.to_string()),
        }
    } else {
        error = Some("folder is missing on disk".into());
    }
    WorktreeView { row, exists, clean, changed_files, head_branch, active, dir_name, error }
}

pub(crate) async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> CmdResult<T> {
    tokio::task::spawn_blocking(f).await.map_err(|e| format!("background task failed: {e}").into())
}

fn row_for(db: &Database, id: &str) -> CmdResult<(Workspace, WorktreeRow)> {
    let row = db.get_worktree_row(id)?.ok_or("unknown worktree")?;
    let ws = db.get_workspace(&row.workspace_id)?.ok_or("the worktree's workspace no longer exists")?;
    Ok((ws, row))
}

#[tauri::command]
pub async fn worktree_list(state: State<'_, AppState>) -> CmdResult<Vec<WorktreeView>> {
    let ws = active_workspace(&state.db)?;
    let active_id = active_worktree(&state.db, &ws.id).map(|r| r.id);
    let rows = state.db.list_worktree_rows(&ws.id)?;
    blocking(move || rows.into_iter().map(|r| { let a = active_id.as_deref() == Some(r.id.as_str()); view(r, a) }).collect()).await
}

#[tauri::command]
pub async fn worktree_create(state: State<'_, AppState>, issue_number: u64, base: Option<String>) -> CmdResult<WorktreeView> {
    let ws = active_workspace(&state.db)?;
    let repo = PathBuf::from(&ws.root_path);
    let wanted = base.filter(|b| !b.trim().is_empty());
    let default_branch = ws.default_branch.clone();
    let created = blocking(move || {
        let base = match wanted {
            Some(b) => b,
            None => detect_default_branch(&repo).unwrap_or(default_branch),
        };
        create_worktree(&repo, issue_number, &base)
    })
    .await?
    .map_err(|e| e.to_string())?;
    let row = state.db.upsert_worktree(&ws.id, issue_number as i64, &created.branch, &created.path, &created.base_branch, &created.base_sha)?;
    state.db.kv_set(&active_key(&ws.id), &row.id)?;
    super::index::kick_activate(&state);
    let _ = state.db.audit(Some(&ws.id), "user", &format!("worktree create issue #{issue_number} at {}", created.path), "APPROVED");
    Ok(blocking(move || view(row, true)).await?)
}

#[tauri::command]
pub async fn worktree_remove(state: State<'_, AppState>, id: String, force: bool, delete_branch: bool) -> CmdResult<()> {
    let (ws, row) = row_for(&state.db, &id)?;
    let (repo, path) = (PathBuf::from(&ws.root_path), PathBuf::from(&row.path));
    blocking(move || {
        if path.is_dir() {
            cleanup_worktree(&repo, &path, force, delete_branch)
        } else {
            // The folder was deleted by hand: just tell git to forget it.
            crate::git::cli::git(&repo, &["worktree", "prune"]).map(|_| ())
        }
    })
    .await?
    .map_err(|e| e.to_string())?;
    state.db.delete_worktree_row(&id)?;
    {
        let index = state.index.clone();
        let scope = crate::index::worktree_scope(&id);
        blocking(move || index.remove_scope(&scope)).await?;
    }
    if active_worktree(&state.db, &ws.id).is_none() {
        state.db.kv_set(&active_key(&ws.id), "")?;
    }
    let _ = state.db.audit(Some(&ws.id), "user", &format!("worktree remove {} (force={force}, deleteBranch={delete_branch})", row.path), "APPROVED");
    Ok(())
}

#[tauri::command]
pub fn worktree_use(state: State<'_, AppState>, id: Option<String>) -> CmdResult<()> {
    let ws = active_workspace(&state.db)?;
    match id {
        Some(id) => {
            let row = state.db.get_worktree_row(&id)?.ok_or("unknown worktree")?;
            if row.workspace_id != ws.id {
                return Err("that worktree belongs to a different workspace".into());
            }
            state.db.kv_set(&active_key(&ws.id), &id)?;
        }
        None => state.db.kv_set(&active_key(&ws.id), "")?,
    }
    super::index::kick_activate(&state);
    Ok(())
}

#[tauri::command]
pub async fn worktree_diff(state: State<'_, AppState>, id: String) -> CmdResult<DiffSet> {
    let (_ws, row) = row_for(&state.db, &id)?;
    blocking(move || get_diff(Path::new(&row.path), &row.base_sha)).await?.map_err(|e| e.to_string().into())
}

#[tauri::command]
pub async fn worktree_commit(state: State<'_, AppState>, id: String, message: String) -> CmdResult<CommitInfo> {
    let (ws, row) = row_for(&state.db, &id)?;
    let path = PathBuf::from(&row.path);
    let c = blocking(move || commit_all(&path, &message)).await?.map_err(|e| e.to_string())?;
    let _ = state.db.audit(Some(&ws.id), "user", &format!("git commit {} on {}: {}", c.short_sha, c.branch, c.summary), "APPROVED");
    Ok(c)
}

// ------------------------------------------------------------------ verification

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyConfigView {
    pub steps: Vec<VerifyStep>,
    /// false = these steps were auto-detected, not saved.
    pub configured: bool,
    pub max_retries: u32,
}

fn config_view(db: &Database, ws: &Workspace) -> CmdResult<VerifyConfigView> {
    let cfg = db.get_verify_config(&ws.id)?;
    let layout = detect_layout(Path::new(&ws.root_path));
    Ok(VerifyConfigView { configured: !cfg.steps.is_empty(), steps: cfg.effective_steps(&layout), max_retries: cfg.max_retries })
}

#[tauri::command]
pub fn verify_get_config(state: State<'_, AppState>) -> CmdResult<VerifyConfigView> {
    config_view(&state.db, &active_workspace(&state.db)?)
}

#[tauri::command]
pub fn verify_set_config(state: State<'_, AppState>, steps: Vec<VerifyStep>, max_retries: u32) -> CmdResult<VerifyConfigView> {
    let ws = active_workspace(&state.db)?;
    validate_steps(&steps)?;
    if max_retries > 10 {
        return Err("max retries must be 0 to 10".into());
    }
    state.db.set_verify_config(&ws.id, &VerifyConfig { steps, max_retries })?;
    config_view(&state.db, &ws)
}

#[tauri::command]
pub fn verify_reset_config(state: State<'_, AppState>) -> CmdResult<VerifyConfigView> {
    let ws = active_workspace(&state.db)?;
    let keep = state.db.get_verify_config(&ws.id)?.max_retries;
    state.db.set_verify_config(&ws.id, &VerifyConfig { steps: vec![], max_retries: keep })?;
    config_view(&state.db, &ws)
}

/// User-initiated run (the click is the approval): streams to the terminal panel, does not spend the agent's retry budget.
#[tauri::command]
pub async fn verify_run(state: State<'_, AppState>, id: String, include_build: bool) -> CmdResult<VerifyReport> {
    let (ws, row) = row_for(&state.db, &id)?;
    let cfg = state.db.get_verify_config(&ws.id)?;
    let path = PathBuf::from(&row.path);
    let steps = cfg.effective_steps(&detect_layout(&path));
    validate_steps(&steps)?;
    let _ = state.db.audit(Some(&ws.id), "user", &format!("run verification in {}", row.path), "APPROVED");
    let sink = state.events.clone();
    let mut rep = run_verify(&state.exec, sink.as_ref(), VerifyRequest { worktree: &path, steps, include_build, workspace_id: Some(&ws.id), cancel: None }).await;
    rep.max_retries = cfg.max_retries;
    Ok(rep)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub run_id: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub error: Option<String>,
}

/// One-click `pnpm install --frozen-lockfile` for a fresh worktree (it has no node_modules yet).
#[tauri::command]
pub async fn exec_install_deps(state: State<'_, AppState>, id: String) -> CmdResult<RunSummary> {
    let (ws, row) = row_for(&state.db, &id)?;
    let path = PathBuf::from(&row.path);
    let argv: Vec<String> = ["pnpm", "install", "--frozen-lockfile"].iter().map(|s| s.to_string()).collect();
    check_agent_argv(&argv, &detect_layout(&path)).map_err(|e| e.0)?;
    let _ = state.db.audit(Some(&ws.id), "user", &format!("pnpm install --frozen-lockfile in {}", row.path), "APPROVED");
    let run_id = uuid::Uuid::new_v4().to_string();
    let mut spec = RunSpec::new("pnpm install --frozen-lockfile", argv, path);
    spec.timeout = std::time::Duration::from_secs(1800);
    let r = state.exec.run(&run_id, spec, None).await;
    Ok(RunSummary { run_id, exit_code: r.exit_code, timed_out: r.timed_out, cancelled: r.cancelled, error: r.error })
}

#[tauri::command]
pub fn exec_cancel(state: State<'_, AppState>, run_id: String) -> bool {
    state.exec.cancel(&run_id)
}

// ------------------------------------------------------------------ approvals and policy

#[tauri::command]
pub fn approval_respond(state: State<'_, AppState>, id: String, approve: bool, reason: Option<String>) -> bool {
    let d = if approve { Decision::Approved } else { Decision::Denied(reason.filter(|r| !r.trim().is_empty())) };
    state.approvals.respond(&id, d)
}

#[tauri::command]
pub fn approval_list(state: State<'_, AppState>) -> Vec<crate::agent::approval::ApprovalRequest> {
    state.approvals.list()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyView {
    pub file_write: Tier,
    pub terminal: Tier,
    pub git: Tier,
    pub github: Tier,
}

fn policy_view(db: &Database) -> PolicyView {
    use crate::agent::approval::PolicySource;
    PolicyView { file_write: db.tier(ToolCategory::FileWrite), terminal: db.tier(ToolCategory::Terminal), git: db.tier(ToolCategory::Git), github: db.tier(ToolCategory::Github) }
}

#[tauri::command]
pub fn policy_get(state: State<'_, AppState>) -> PolicyView {
    policy_view(&state.db)
}

#[tauri::command]
pub fn policy_set(state: State<'_, AppState>, category: String, tier: String) -> CmdResult<PolicyView> {
    let cat = ToolCategory::parse(&category).ok_or("unknown category")?;
    Tier::parse(&tier).ok_or("unknown tier")?;
    state.db.kv_set(&format!("policy.{}", cat.key()), &tier)?;
    let _ = state.db.audit(None, "user", &format!("set approval tier {} = {tier}", cat.key()), "APPROVED");
    Ok(policy_view(&state.db))
}

#[tauri::command]
pub fn audit_recent(state: State<'_, AppState>, limit: Option<usize>) -> CmdResult<Vec<crate::db::AuditEntry>> {
    Ok(state.db.list_audit(limit.unwrap_or(100).min(500))?)
}

#[allow(dead_code)]
fn _display(p: &Path) -> String {
    display_path(p)
}
