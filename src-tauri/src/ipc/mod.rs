//! Tauri command handlers. The WebView only ever receives plain data, never secrets.

use crate::db::{Database, DbError, DbInfo, RouterPill, Workspace};
use serde::Serialize;
use std::path::PathBuf;
use tauri::State;

pub struct AppState {
    pub db: Database,
    pub profile: String,
    pub data_dir: PathBuf,
}

const KEY_ACTIVE_WORKSPACE: &str = "active_workspace_id";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapPayload {
    pub version: String,
    pub profile: String,
    pub data_dir: String,
    pub db: DbInfo,
    pub workspaces: Vec<Workspace>,
    pub active_workspace_id: Option<String>,
    pub router_pill: Option<RouterPill>,
}

#[tauri::command]
pub fn bootstrap(state: State<'_, AppState>, app: tauri::AppHandle) -> Result<BootstrapPayload, DbError> {
    let workspaces = state.db.list_workspaces()?;
    // Fall back to the most recently opened workspace if the stored id no longer exists.
    let stored = state.db.kv_get(KEY_ACTIVE_WORKSPACE)?;
    let active_workspace_id = stored
        .filter(|id| workspaces.iter().any(|w| &w.id == id))
        .or_else(|| workspaces.first().map(|w| w.id.clone()));
    Ok(BootstrapPayload {
        version: app.package_info().version.to_string(),
        profile: state.profile.clone(),
        data_dir: state.data_dir.display().to_string(),
        db: state.db.info()?,
        workspaces,
        active_workspace_id,
        router_pill: state.db.router_pill()?,
    })
}

#[tauri::command]
pub fn add_workspace(state: State<'_, AppState>, root_path: String) -> Result<Workspace, DbError> {
    let ws = state.db.add_workspace(&root_path)?;
    state.db.kv_set(KEY_ACTIVE_WORKSPACE, &ws.id)?;
    Ok(ws)
}

#[tauri::command]
pub fn set_active_workspace(state: State<'_, AppState>, id: String) -> Result<(), DbError> {
    state.db.touch_workspace(&id)?;
    state.db.kv_set(KEY_ACTIVE_WORKSPACE, &id)
}
