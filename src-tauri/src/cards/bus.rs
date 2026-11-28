//! `CardBus`: the single writer of card state. Every mutation goes through here so the database and the
//! WebView can never disagree. Events (all payloads camelCase):
//!
//! | event          | payload                                                        |
//! |----------------|----------------------------------------------------------------|
//! | `card:upsert`  | `{ card: Card, reason: create|source|edit|sync|stale|refresh, origin: string|null }` |
//! | `card:edge`    | `{ op: "add"|"remove", edge: CardEdge }`                       |
//! | `card:remove`  | `{ id }`                                                       |
//! | `card:cleared` | `{ sessionId }`                                                |
//!
//! `origin` on a `sync`/`stale` upsert is the id of the card whose edit caused it (the UI pulses the lines
//! leading to the changed card).

use super::{Binding, Card, CardEdge};
use crate::db::{Database, DbResult};
use crate::events::EventSink;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CardSnapshot {
    pub cards: Vec<Card>,
    pub edges: Vec<CardEdge>,
}

pub struct CardBus {
    db: Arc<Database>,
    sink: Arc<dyn EventSink>,
}

impl CardBus {
    pub fn new(db: Arc<Database>, sink: Arc<dyn EventSink>) -> Self {
        Self { db, sink }
    }

    fn emit_card(&self, card: &Card, reason: &str, origin: Option<&str>) {
        self.sink.emit("card:upsert", json!({ "card": card, "reason": reason, "origin": origin }));
    }

    fn emit_edge(&self, op: &str, edge: &CardEdge) {
        self.sink.emit("card:edge", json!({ "op": op, "edge": edge }));
    }

    pub fn snapshot(&self, session_id: &str) -> DbResult<CardSnapshot> {
        Ok(CardSnapshot { cards: self.db.list_cards(session_id)?, edges: self.db.list_card_edges(session_id)? })
    }

    pub fn get(&self, id: &str) -> DbResult<Option<Card>> {
        self.db.get_card(id)
    }

    /// Persists and announces a new card. `reason` is `create` (a stateful tool) or `source` (a utility call that
    /// became a linked source node because something consumed it).
    pub fn add_card(&self, card: &Card, reason: &str) -> DbResult<()> {
        self.db.insert_card(card)?;
        self.emit_card(card, reason, None);
        Ok(())
    }

    /// Adds `from -> to`. Idempotent; refuses cycles. Announces the edge only when it is new or its bindings changed.
    pub fn add_edge(&self, from: &str, to: &str, bindings: &[Binding]) -> DbResult<CardEdge> {
        let (edge, changed) = self.db.insert_card_edge(from, to, "feeds", bindings)?;
        if changed {
            self.emit_edge("add", &edge);
        }
        Ok(edge)
    }

    pub fn remove_edge(&self, from: &str, to: &str) -> DbResult<()> {
        if let Some(edge) = self.db.delete_card_edge(from, to)? {
            self.emit_edge("remove", &edge);
        }
        Ok(())
    }

    /// The person edited fields of a card (`patch`: JSON pointer -> value). Updates state, then syncs or flags
    /// everything downstream in the same transaction, and announces each change. Returns the changed cards.
    pub fn edit(&self, id: &str, patch: &BTreeMap<String, Value>) -> DbResult<Vec<Card>> {
        let changes = self.db.apply_card_edit(id, patch)?;
        for c in &changes {
            self.emit_card(&c.card, c.reason, if c.reason == "edit" { None } else { Some(id) });
        }
        Ok(changes.into_iter().map(|c| c.card).collect())
    }

    pub fn clear_stale(&self, id: &str) -> DbResult<()> {
        if let Some(card) = self.db.clear_card_stale(id)? {
            self.emit_card(&card, "refresh", None);
        }
        Ok(())
    }

    pub fn dismiss(&self, id: &str) -> DbResult<()> {
        for e in self.db.delete_card(id)? {
            self.emit_edge("remove", &e);
        }
        self.sink.emit("card:remove", json!({ "id": id }));
        Ok(())
    }

    pub fn clear(&self, session_id: &str) -> DbResult<()> {
        self.db.clear_cards(session_id)?;
        self.sink.emit("card:cleared", json!({ "sessionId": session_id }));
        Ok(())
    }
}
