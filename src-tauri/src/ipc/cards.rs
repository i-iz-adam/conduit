//! Card commands. The UI never writes card state itself: it calls these, Rust updates SQLite, syncs the
//! downstream cards and emits the `card:*` events (see `cards::bus`) that every open view renders from.

use super::{AppState, CmdResult};
use crate::cards::bus::CardSnapshot;
use crate::cards::{Binding, Card, CardEdge};
use serde_json::Value;
use std::collections::BTreeMap;
use tauri::State;

#[tauri::command]
pub fn card_list(state: State<'_, AppState>, session_id: String) -> CmdResult<CardSnapshot> {
    Ok(state.cards.snapshot(&session_id)?)
}

/// Edit fields of a card: `patch` maps JSON pointers (`/args/start`) to new values. Returns every card that
/// changed (the edited one first, then synced or stale-flagged downstream cards).
#[tauri::command]
pub fn card_edit(state: State<'_, AppState>, id: String, patch: BTreeMap<String, Value>) -> CmdResult<Vec<Card>> {
    if patch.is_empty() {
        return Err("nothing to change".into());
    }
    Ok(state.cards.edit(&id, &patch)?)
}

/// Draw a link by hand (`from` feeds `to`). Cycles are refused.
#[tauri::command]
pub fn card_link(state: State<'_, AppState>, from: String, to: String, bindings: Option<Vec<Binding>>) -> CmdResult<CardEdge> {
    Ok(state.cards.add_edge(&from, &to, &bindings.unwrap_or_default())?)
}

#[tauri::command]
pub fn card_unlink(state: State<'_, AppState>, from: String, to: String) -> CmdResult<()> {
    Ok(state.cards.remove_edge(&from, &to)?)
}

/// "Mark reviewed": clears the stale flag.
#[tauri::command]
pub fn card_clear_stale(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    Ok(state.cards.clear_stale(&id)?)
}

#[tauri::command]
pub fn card_dismiss(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    Ok(state.cards.dismiss(&id)?)
}

#[tauri::command]
pub fn card_clear(state: State<'_, AppState>, session_id: String) -> CmdResult<()> {
    Ok(state.cards.clear(&session_id)?)
}
