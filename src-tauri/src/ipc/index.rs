//! Memory view commands (Slice 4). Everything that touches SQLite or the filesystem runs on a blocking
//! thread; scans and watchers are plain OS threads owned by `IndexService`.

use super::worktree::{active_workspace, active_worktree, blocking};
use super::{AppState, CmdResult};
use crate::db::{Database, Workspace};
use crate::index::search::{SearchOptions, SearchResult};
use crate::index::{IndexService, IndexStatus, ScanMode, Target};
use serde::Serialize;
use std::sync::Arc;
use tauri::State;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexStatusView {
    pub status: IndexStatus,
    /// Branch of the active worktree, if one is selected (the UI offers to search it).
    pub worktree: Option<String>,
}

fn resolve(db: &Database, scope: Option<&str>) -> CmdResult<(Workspace, Target)> {
    let ws = active_workspace(db)?;
    let t = match scope {
        Some("worktree") => {
            let wt = active_worktree(db, &ws.id).ok_or("no worktree is selected")?;
            Target::worktree(&ws.id, &wt).ok_or("the worktree folder is not accessible")?
        }
        _ => Target::main(&ws).ok_or("the workspace folder is not accessible")?,
    };
    Ok((ws, t))
}

/// Starts watchers and a background sync for the active workspace (and worktree) without blocking the caller.
pub fn kick_activate(state: &AppState) {
    activate_stored(state.index.clone(), state.db.clone());
}

pub fn activate_stored(index: Arc<IndexService>, db: Arc<Database>) {
    let _ = std::thread::Builder::new().name("index-activate".into()).spawn(move || {
        let Ok(ws) = active_workspace(&db) else { return };
        let wt = active_worktree(&db, &ws.id);
        index.activate(&ws, wt.as_ref());
    });
}

#[tauri::command]
pub async fn index_status(state: State<'_, AppState>, scope: Option<String>) -> CmdResult<IndexStatusView> {
    let (index, db) = (state.index.clone(), state.db.clone());
    blocking(move || -> CmdResult<IndexStatusView> {
        let (ws, t) = resolve(&db, scope.as_deref())?;
        let worktree = active_worktree(&db, &ws.id).map(|w| w.branch);
        Ok(IndexStatusView { status: index.status(&t), worktree })
    })
    .await?
}

#[tauri::command]
pub async fn index_rebuild(state: State<'_, AppState>, scope: Option<String>) -> CmdResult<bool> {
    let (index, db) = (state.index.clone(), state.db.clone());
    blocking(move || -> CmdResult<bool> {
        let (_ws, t) = resolve(&db, scope.as_deref())?;
        let _ = index.watch(&t);
        Ok(index.start_scan(&t, ScanMode::Rebuild))
    })
    .await?
}

#[tauri::command]
pub fn index_cancel(state: State<'_, AppState>, scope: Option<String>) -> CmdResult<bool> {
    let (_ws, t) = resolve(&state.db, scope.as_deref())?;
    Ok(state.index.cancel(&t.scope))
}

#[tauri::command]
pub async fn index_search(state: State<'_, AppState>, query: String, limit: Option<u32>, language: Option<String>, path_prefix: Option<String>, scope: Option<String>) -> CmdResult<SearchResult> {
    let (index, db) = (state.index.clone(), state.db.clone());
    blocking(move || -> CmdResult<SearchResult> {
        let (_ws, t) = resolve(&db, scope.as_deref())?;
        if !t.is_main() {
            index.ensure_ready(&t, std::time::Duration::from_secs(5));
        }
        let opts = SearchOptions { limit: limit.unwrap_or(20) as usize, language: language.filter(|l| !l.is_empty()), path_prefix: path_prefix.filter(|p| !p.is_empty()) };
        Ok(index.search(&t, &query, &opts).map_err(|e| e.to_string())?)
    })
    .await?
}

#[tauri::command]
pub fn index_pin(state: State<'_, AppState>, path: String, symbol: Option<String>) -> CmdResult<()> {
    let ws = active_workspace(&state.db)?;
    Ok(state.db.index_pin(&ws.id, &crate::index::rules::normalize_rel(&path), symbol.as_deref().unwrap_or(""))?)
}

#[tauri::command]
pub fn index_unpin(state: State<'_, AppState>, path: String, symbol: Option<String>) -> CmdResult<()> {
    let ws = active_workspace(&state.db)?;
    Ok(state.db.index_unpin(&ws.id, &crate::index::rules::normalize_rel(&path), symbol.as_deref().unwrap_or(""))?)
}

/// Saves the workspace's extra ignore patterns (gitignore syntax) and the built-in folders to re-include, then
/// restarts the watcher (it caches the rules) and syncs, which removes newly ignored files from the index.
#[tauri::command]
pub async fn index_set_ignores(state: State<'_, AppState>, exclude: Vec<String>, include: Vec<String>) -> CmdResult<()> {
    let clean = |v: Vec<String>| -> Vec<String> { v.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && s.len() < 200).take(200).collect() };
    let (exclude, include) = (clean(exclude), clean(include));
    let (index, db) = (state.index.clone(), state.db.clone());
    blocking(move || -> CmdResult<()> {
        let ws = active_workspace(&db)?;
        db.set_workspace_ignore_overrides(&ws.id, &exclude, &include)?;
        index.stop_all();
        let wt = active_worktree(&db, &ws.id);
        index.activate(&ws, wt.as_ref());
        Ok(())
    })
    .await?
}
