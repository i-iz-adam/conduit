//! Minimal chat: one agent run per user message, streamed to the UI as `chat:event`.

use super::{AppState, CmdResult, Runs};
use crate::agent::{run_agent, AgentConfig, AgentEvent, ToolContext};
use crate::router::select::AutoMode;
use crate::router::types::{ChatMessage, Role};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, State};

const MAX_HISTORY: usize = 60;

#[derive(Default)]
pub struct ChatState {
    pub sessions: Arc<Mutex<HashMap<String, Vec<ChatMessage>>>>,
    pub runs: Runs,
}

fn system_prompt(workspace: Option<&str>) -> String {
    let mut s = String::from(
        "You are Conduit, the assistant inside a local-first AI workstation. Be concise and concrete. \
         Use the provided tools when they help; never invent tool results.",
    );
    if let Some(root) = workspace {
        s.push_str(&format!(" The active workspace folder is {root}."));
    }
    s
}

fn trim_history(m: &mut Vec<ChatMessage>) {
    if m.len() <= MAX_HISTORY {
        return;
    }
    let mut cut = m.len() - MAX_HISTORY;
    // Never start the window on a tool result or mid tool-call pair.
    while cut < m.len() && (m[cut].role == Role::Tool || (m[cut].role == Role::Assistant && !m[cut].tool_calls.is_empty())) {
        cut += 1;
    }
    m.drain(..cut);
}

#[tauri::command]
pub fn chat_send(app: AppHandle, state: State<'_, AppState>, session_id: String, text: String, mode: String) -> CmdResult<String> {
    let text = text.trim().to_string();
    if text.is_empty() {
        return Err("type a message first".into());
    }
    let mode = AutoMode::parse(&mode).ok_or_else(|| format!("unknown mode `{mode}`"))?;
    let run_id = uuid::Uuid::new_v4().to_string();

    {
        let runs = state.chat.runs.lock().unwrap();
        if runs.values().any(|(s, _)| *s == session_id) {
            return Err("a reply is still streaming; wait for it or press Stop".into());
        }
    }

    let workspace = state
        .db
        .kv_get("active_workspace_id")?
        .and_then(|id| state.db.list_workspaces().ok()?.into_iter().find(|w| w.id == id));
    let ctx = ToolContext { workspace_id: workspace.as_ref().map(|w| w.id.clone()), root: workspace.as_ref().map(|w| w.root_path.clone().into()) };

    let mut history = {
        let mut sessions = state.chat.sessions.lock().unwrap();
        let h = sessions.entry(session_id.clone()).or_default();
        h.push(ChatMessage::user(text));
        trim_history(h);
        h.clone()
    };
    history.insert(0, ChatMessage::system(system_prompt(workspace.as_ref().map(|w| w.root_path.as_str()))));

    let (router, tools, sessions, runs) = (state.router.clone(), state.tools.clone(), state.chat.sessions.clone(), state.chat.runs.clone());
    let (rid, sid) = (run_id.clone(), session_id.clone());
    // Sync commands run on the main thread, which has no Tokio reactor: use Tauri's runtime handle.
    let handle = tauri::async_runtime::spawn(async move {
        let emit_app = app.clone();
        let (r2, s2) = (rid.clone(), sid.clone());
        let emit = move |ev: AgentEvent| {
            let _ = emit_app.emit("chat:event", json!({"runId": r2, "sessionId": s2, "event": ev}));
        };
        let cfg = AgentConfig { mode, ..Default::default() };
        if let Ok(out) = run_agent(router.as_ref(), &tools, &cfg, history, &ctx, &emit).await {
            // Persist the transcript without the system prompt.
            let mut msgs = out.messages;
            if msgs.first().map(|m| m.role) == Some(Role::System) {
                msgs.remove(0);
            }
            sessions.lock().unwrap().insert(sid.clone(), msgs);
        }
        runs.lock().unwrap().remove(&rid);
        let _ = app.emit("chat:event", json!({"runId": rid, "sessionId": sid, "event": {"type": "finished"}}));
    });
    state.chat.runs.lock().unwrap().insert(run_id.clone(), (session_id, handle));
    Ok(run_id)
}

#[tauri::command]
pub fn chat_cancel(app: AppHandle, state: State<'_, AppState>, run_id: String) -> CmdResult<()> {
    if let Some((sid, handle)) = state.chat.runs.lock().unwrap().remove(&run_id) {
        handle.abort();
        let _ = app.emit("chat:event", json!({"runId": run_id, "sessionId": sid, "event": {"type": "cancelled"}}));
    }
    Ok(())
}

#[tauri::command]
pub fn chat_reset(state: State<'_, AppState>, session_id: String) -> CmdResult<()> {
    state.chat.sessions.lock().unwrap().remove(&session_id);
    Ok(())
}
