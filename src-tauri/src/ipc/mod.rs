//! Tauri command handlers. The WebView only ever receives plain data, never secrets.

pub mod cards;
pub mod chat;
pub mod connectors;
pub mod index;
pub mod pipeline;
pub mod providers;
pub mod worktree;

use crate::agent::ToolRegistry;
use crate::db::{Database, DbError, DbInfo, RouterPill, Workspace};
use crate::events::EventSink;
use crate::router::Router;
use crate::vault::Vault;
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::{Emitter, State};

pub struct AppState {
    pub db: Arc<Database>,
    pub profile: String,
    pub data_dir: PathBuf,
    pub vault: Arc<dyn Vault>,
    pub router: Arc<Router>,
    pub tools: ToolRegistry,
    pub chat: chat::ChatState,
    pub events: Arc<dyn EventSink>,
    pub exec: Arc<crate::exec::ExecService>,
    pub approvals: Arc<crate::agent::approval::ApprovalHub>,
    pub gate: Arc<crate::verify::VerifyGate>,
    pub index: Arc<crate::index::IndexService>,
    pub cards: Arc<crate::cards::CardBus>,
    pub connectors: Arc<crate::connectors::ConnectorRegistry>,
    pub pipeline: Arc<crate::pipeline::PipelineService>,
    pub poll: Arc<crate::pipeline::poller::PollState>,
    pub preview: Arc<crate::pipeline::preview::PreviewService>,
}

/// Forwards backend events to the WebView.
pub struct TauriSink(pub tauri::AppHandle);

impl EventSink for TauriSink {
    fn emit(&self, event: &str, payload: serde_json::Value) {
        let _ = self.0.emit(event, payload);
    }
}

/// Error type for commands that touch the router, vault or providers: always a plain message.
#[derive(Debug)]
pub struct CmdError(pub String);

impl Serialize for CmdError {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

macro_rules! cmd_err_from {
    ($($t:ty),*) => {$(impl From<$t> for CmdError { fn from(e: $t) -> Self { CmdError(e.to_string()) } })*};
}
cmd_err_from!(DbError, crate::router::RouterError, crate::vault::VaultError, crate::router::providers::ProviderError, crate::connectors::ConnectorError, crate::connectors::github::GhError);

impl From<String> for CmdError {
    fn from(e: String) -> Self { CmdError(e) }
}
impl From<&str> for CmdError {
    fn from(e: &str) -> Self { CmdError(e.to_string()) }
}

pub type CmdResult<T> = Result<T, CmdError>;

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
        router_pill: state.router.pill()?,
    })
}

#[tauri::command]
pub fn add_workspace(state: State<'_, AppState>, root_path: String) -> Result<Workspace, DbError> {
    let ws = state.db.add_workspace(&root_path)?;
    state.db.kv_set(KEY_ACTIVE_WORKSPACE, &ws.id)?;
    index::kick_activate(&state);
    Ok(ws)
}

#[tauri::command]
pub fn set_active_workspace(state: State<'_, AppState>, id: String) -> Result<(), DbError> {
    state.db.touch_workspace(&id)?;
    state.db.kv_set(KEY_ACTIVE_WORKSPACE, &id)?;
    index::kick_activate(&state);
    Ok(())
}

pub(crate) type Runs = Arc<Mutex<HashMap<String, (String, tauri::async_runtime::JoinHandle<()>)>>>;
