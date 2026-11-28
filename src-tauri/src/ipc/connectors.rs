//! Connections Hub commands. Tokens arrive here once (add / replace) and go straight into the OS keyring; no command
//! ever returns one. Network work runs on Tauri's async runtime; git and keyring probes on blocking threads.

use super::{AppState, CmdResult};
use crate::agent::github_tools::{issue_json, GithubGetIssue};
use crate::agent::Tool;
use crate::cards::{Card, CardInput, CardOrigin, CardStatus};
use crate::connectors::github::IssueSummary;
use crate::connectors::{AddGithub, InstanceView, RepoView};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::State;

const SESSION: &str = "workbench";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorsState {
    pub instances: Vec<InstanceView>,
    pub workspace_id: Option<String>,
    pub repo: Option<RepoView>,
    /// Why the repo is empty (not a git repo, no remote, not GitHub...), shown under the field.
    pub repo_note: Option<String>,
}

fn active_workspace(state: &AppState) -> CmdResult<String> {
    state.db.kv_get("active_workspace_id")?.ok_or_else(|| "open a workspace first".into())
}

#[tauri::command]
pub async fn connectors_list(state: State<'_, AppState>) -> CmdResult<ConnectorsState> {
    let reg = state.connectors.clone();
    let ws = state.db.kv_get("active_workspace_id")?;
    let out = tauri::async_runtime::spawn_blocking(move || -> CmdResult<ConnectorsState> {
        let instances = reg.views()?;
        let (repo, repo_note) = match &ws {
            Some(id) => match reg.repo_view(id) {
                Ok(r) => {
                    let note = if r.is_none() { Some("No GitHub remote found in this folder. Type owner/name below.".to_string()) } else { None };
                    (r, note)
                }
                Err(e) => (None, Some(e.to_string())),
            },
            None => (None, None),
        };
        Ok(ConnectorsState { instances, workspace_id: ws, repo, repo_note })
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(out)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddGithubArgs {
    pub alias: String,
    pub label: String,
    pub color_tag: String,
    pub token: String,
    pub api_base: Option<String>,
    /// Turn it on for the active workspace right away (and make it the default there).
    pub bind_active: bool,
    pub make_default: bool,
}

#[tauri::command]
pub async fn connector_github_add(state: State<'_, AppState>, args: AddGithubArgs) -> CmdResult<InstanceView> {
    let bind_workspace = if args.bind_active { Some(active_workspace(&state)?) } else { None };
    Ok(state
        .connectors
        .add_github(AddGithub { alias: args.alias, label: args.label, color_tag: args.color_tag, token: args.token, api_base: args.api_base, bind_workspace, make_default: args.make_default })
        .await?)
}

#[tauri::command]
pub fn connector_update(state: State<'_, AppState>, id: String, alias: Option<String>, label: Option<String>, color_tag: Option<String>) -> CmdResult<InstanceView> {
    Ok(state.connectors.update(&id, alias.as_deref(), label.as_deref(), color_tag.as_deref())?)
}

#[tauri::command]
pub async fn connector_set_token(state: State<'_, AppState>, id: String, token: String) -> CmdResult<InstanceView> {
    Ok(state.connectors.set_token(&id, &token).await?)
}

#[tauri::command]
pub async fn connector_test(state: State<'_, AppState>, id: String) -> CmdResult<InstanceView> {
    Ok(state.connectors.test(&id).await?)
}

#[tauri::command]
pub fn connector_remove(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    Ok(state.connectors.remove(&id)?)
}

#[tauri::command]
pub fn connector_bind(state: State<'_, AppState>, instance_id: String, workspace_id: String, enabled: bool, is_default: bool) -> CmdResult<()> {
    Ok(state.connectors.bind(&workspace_id, &instance_id, enabled, is_default)?)
}

#[tauri::command]
pub fn connector_unbind(state: State<'_, AppState>, instance_id: String, workspace_id: String) -> CmdResult<()> {
    Ok(state.connectors.unbind(&workspace_id, &instance_id)?)
}

/// `repo` = "owner/name" types it by hand; null/empty forgets it and detects from the git remote again.
#[tauri::command]
pub async fn workspace_repo_set(state: State<'_, AppState>, workspace_id: String, repo: Option<String>) -> CmdResult<Option<RepoView>> {
    let reg = state.connectors.clone();
    tauri::async_runtime::spawn_blocking(move || reg.set_repo(&workspace_id, repo.as_deref()))
        .await
        .map_err(|e| e.to_string())?
        .map_err(Into::into)
}

#[tauri::command]
pub async fn github_list_issues(state: State<'_, AppState>, issue_state: Option<String>, labels: Option<Vec<String>>, limit: Option<usize>, instance: Option<String>) -> CmdResult<Vec<IssueSummary>> {
    let ws = active_workspace(&state)?;
    let g = state.connectors.github_for(&ws, instance.as_deref()).await?;
    let q = crate::connectors::github::IssueQuery { state: issue_state.unwrap_or_else(|| "open".into()), labels: labels.unwrap_or_default(), limit: limit.unwrap_or(30) };
    match g.api.list_issues(&g.repo, &q).await {
        Ok(v) => Ok(v),
        Err(e) => {
            state.connectors.note_failure(&g.instance.id, &e);
            Err(e.into())
        }
    }
}

/// "Pin to Workbench": fetches the issue and puts it on the canvas as a `github.issue` card (the same card the agent's
/// `github_get_issue` produces), owned by the person rather than a tool call.
#[tauri::command]
pub async fn github_pin(state: State<'_, AppState>, number: u64, instance: Option<String>) -> CmdResult<String> {
    let ws = active_workspace(&state)?;
    let g = state.connectors.github_for(&ws, instance.as_deref()).await?;
    let d = match g.api.get_issue(&g.repo, number).await {
        Ok(d) => d,
        Err(e) => {
            state.connectors.note_failure(&g.instance.id, &e);
            return Err(e.into());
        }
    };
    let output = issue_json(&g.repo.slug(), &d);
    let detail = json!({ "instanceId": g.instance.id });
    let tool = GithubGetIssue { conn: state.connectors.clone() };
    let draft = tool.card(&CardInput { name: "github_get_issue", args: &json!({ "number": number }), summary: "", detail: &detail, output: &output, ok: true });
    let mut data = draft.data.clone();
    data["args"] = json!({ "number": number });
    let now = crate::db::now_secs();
    let card = Card {
        id: uuid::Uuid::new_v4().to_string(),
        session_id: SESSION.to_string(),
        workspace_id: Some(ws),
        kind: draft.kind,
        title: draft.title,
        status: CardStatus::Ready,
        stale: false,
        rev: 1,
        compact: false,
        origin: CardOrigin::User,
        call_id: None,
        run_id: None,
        instance_id: draft.instance_id,
        data,
        exports: draft.exports,
        created_at: now,
        updated_at: now,
    };
    state.cards.add_card(&card, "create")?;
    Ok(card.id)
}
