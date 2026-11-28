//! Persistence for the card DAG. `apply_card_edit` does the edit and the whole downstream sync inside ONE
//! transaction, so a UI edit racing an agent run can never leave half a cascade written.

use super::{now_secs, Database, DbError, DbResult};
use crate::cards::graph::{plan_sync, set_pointer, would_cycle, SyncEdge};
use crate::cards::{edge_id, Binding, Card, CardEdge, CardOrigin, CardStatus, Export, MAX_CARD_DATA_BYTES};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

const CARD_COLS: &str = "id, session_id, workspace_id, kind, title, status, stale, rev, compact, origin, call_id, run_id, instance_id, data_json, exports_json, created_at, updated_at";
const EDGE_COLS: &str = "id, session_id, from_card, to_card, relation, bindings_json, created_at";

fn card_row(r: &Row<'_>) -> rusqlite::Result<Card> {
    let (data_json, exports_json): (String, String) = (r.get(13)?, r.get(14)?);
    Ok(Card {
        id: r.get(0)?,
        session_id: r.get(1)?,
        workspace_id: r.get(2)?,
        kind: r.get(3)?,
        title: r.get(4)?,
        status: CardStatus::parse(&r.get::<_, String>(5)?),
        stale: r.get::<_, i64>(6)? != 0,
        rev: r.get(7)?,
        compact: r.get::<_, i64>(8)? != 0,
        origin: CardOrigin::parse(&r.get::<_, String>(9)?),
        call_id: r.get(10)?,
        run_id: r.get(11)?,
        instance_id: r.get(12)?,
        data: serde_json::from_str(&data_json).unwrap_or(Value::Null),
        exports: serde_json::from_str::<Vec<Export>>(&exports_json).unwrap_or_default(),
        created_at: r.get(15)?,
        updated_at: r.get(16)?,
    })
}

fn edge_row(r: &Row<'_>) -> rusqlite::Result<CardEdge> {
    let bindings_json: String = r.get(5)?;
    Ok(CardEdge {
        id: r.get(0)?,
        session_id: r.get(1)?,
        from: r.get(2)?,
        to: r.get(3)?,
        relation: r.get(4)?,
        bindings: serde_json::from_str::<Vec<Binding>>(&bindings_json).unwrap_or_default(),
        created_at: r.get(6)?,
    })
}

fn get_card(c: &Connection, id: &str) -> DbResult<Option<Card>> {
    Ok(c.query_row(&format!("SELECT {CARD_COLS} FROM cards WHERE id=?1"), [id], card_row).optional()?)
}

fn session_edges(c: &Connection, session_id: &str) -> DbResult<Vec<CardEdge>> {
    let mut stmt = c.prepare(&format!("SELECT {EDGE_COLS} FROM card_edges WHERE session_id=?1 ORDER BY rowid"))?;
    let rows = stmt.query_map([session_id], edge_row)?.collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// A card changed by an edit: `reason` is `edit` (the edited card), `sync` (a bound field was rewritten) or `stale`.
pub struct CardChange {
    pub card: Card,
    pub reason: &'static str,
}

impl Database {
    pub fn insert_card(&self, card: &Card) -> DbResult<()> {
        let data = serde_json::to_string(&card.data).map_err(|e| DbError::Invalid(e.to_string()))?;
        if data.len() > MAX_CARD_DATA_BYTES {
            return Err(DbError::Invalid(format!("card data is {} bytes; the limit is {MAX_CARD_DATA_BYTES}", data.len())));
        }
        let exports = serde_json::to_string(&card.exports).map_err(|e| DbError::Invalid(e.to_string()))?;
        self.lock().execute(
            &format!("INSERT INTO cards ({CARD_COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)"),
            params![
                card.id, card.session_id, card.workspace_id, card.kind, card.title, card.status.as_str(), card.stale as i64, card.rev,
                card.compact as i64, card.origin.as_str(), card.call_id, card.run_id, card.instance_id, data, exports, card.created_at, card.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn get_card(&self, id: &str) -> DbResult<Option<Card>> {
        get_card(&self.lock(), id)
    }

    pub fn list_cards(&self, session_id: &str) -> DbResult<Vec<Card>> {
        let c = self.lock();
        let mut stmt = c.prepare(&format!("SELECT {CARD_COLS} FROM cards WHERE session_id=?1 ORDER BY rowid"))?;
        let rows = stmt.query_map([session_id], card_row)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_card_edges(&self, session_id: &str) -> DbResult<Vec<CardEdge>> {
        session_edges(&self.lock(), session_id)
    }

    /// Adds `from -> to` (idempotent: an existing edge keeps its bindings unless new ones are given).
    /// Refuses unknown cards, cards of different sessions, and anything that would create a cycle.
    pub fn insert_card_edge(&self, from: &str, to: &str, relation: &str, bindings: &[Binding]) -> DbResult<(CardEdge, bool)> {
        let c = self.lock();
        let (Some(a), Some(b)) = (get_card(&c, from)?, get_card(&c, to)?) else {
            return Err(DbError::Invalid("both cards must exist".into()));
        };
        if a.session_id != b.session_id {
            return Err(DbError::Invalid("cards belong to different sessions".into()));
        }
        let id = edge_id(from, to);
        let existing = c.query_row(&format!("SELECT {EDGE_COLS} FROM card_edges WHERE id=?1"), [&id], edge_row).optional()?;
        if let Some(mut e) = existing {
            if !bindings.is_empty() && e.bindings != bindings {
                c.execute("UPDATE card_edges SET bindings_json=?2 WHERE id=?1", params![id, serde_json::to_string(bindings).unwrap_or_else(|_| "[]".into())])?;
                e.bindings = bindings.to_vec();
                return Ok((e, true));
            }
            return Ok((e, false));
        }
        let pairs: Vec<(String, String)> = session_edges(&c, &a.session_id)?.into_iter().map(|e| (e.from, e.to)).collect();
        if would_cycle(&pairs, from, to) {
            return Err(DbError::Invalid("that link would create a cycle".into()));
        }
        let edge = CardEdge { id: id.clone(), session_id: a.session_id, from: from.into(), to: to.into(), relation: relation.into(), bindings: bindings.to_vec(), created_at: now_secs() };
        c.execute(
            &format!("INSERT INTO card_edges ({EDGE_COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7)"),
            params![edge.id, edge.session_id, edge.from, edge.to, edge.relation, serde_json::to_string(&edge.bindings).unwrap_or_else(|_| "[]".into()), edge.created_at],
        )?;
        Ok((edge, true))
    }

    pub fn delete_card_edge(&self, from: &str, to: &str) -> DbResult<Option<CardEdge>> {
        let c = self.lock();
        let id = edge_id(from, to);
        let e = c.query_row(&format!("SELECT {EDGE_COLS} FROM card_edges WHERE id=?1"), [&id], edge_row).optional()?;
        c.execute("DELETE FROM card_edges WHERE id=?1", [&id])?;
        Ok(e)
    }

    /// Deletes a card; its edges cascade. Returns the removed edges so the UI can drop their lines.
    pub fn delete_card(&self, id: &str) -> DbResult<Vec<CardEdge>> {
        let c = self.lock();
        let mut stmt = c.prepare(&format!("SELECT {EDGE_COLS} FROM card_edges WHERE from_card=?1 OR to_card=?1"))?;
        let edges = stmt.query_map([id], edge_row)?.collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        c.execute("DELETE FROM cards WHERE id=?1", [id])?;
        Ok(edges)
    }

    pub fn clear_cards(&self, session_id: &str) -> DbResult<usize> {
        Ok(self.lock().execute("DELETE FROM cards WHERE session_id=?1", [session_id])?)
    }

    pub fn clear_card_stale(&self, id: &str) -> DbResult<Option<Card>> {
        let c = self.lock();
        c.execute("UPDATE cards SET stale=0, updated_at=?2 WHERE id=?1", params![id, now_secs()])?;
        get_card(&c, id)
    }

    /// Applies `patch` (JSON pointer -> value) to a card, then syncs everything downstream, atomically.
    /// Returns the edited card first, then each downstream card that changed. Empty when nothing changed.
    pub fn apply_card_edit(&self, id: &str, patch: &BTreeMap<String, Value>) -> DbResult<Vec<CardChange>> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        let Some(mut card) = get_card(&tx, id)? else { return Err(DbError::Invalid(format!("unknown card {id}"))) };
        let mut changed = false;
        for (ptr, v) in patch {
            changed |= set_pointer(&mut card.data, ptr, v.clone()).map_err(DbError::Invalid)?;
        }
        if !changed {
            return Ok(vec![]);
        }
        let size = serde_json::to_string(&card.data).map(|s| s.len()).unwrap_or(0);
        if size > MAX_CARD_DATA_BYTES {
            return Err(DbError::Invalid(format!("card data would be {size} bytes; the limit is {MAX_CARD_DATA_BYTES}")));
        }
        let now = now_secs();
        card.rev += 1;
        card.updated_at = now;
        write_data(&tx, &card)?;
        let mut out = vec![CardChange { card: card.clone(), reason: "edit" }];

        let edges = session_edges(&tx, &card.session_id)?;
        let sync_edges: Vec<SyncEdge> = edges.iter().map(|e| SyncEdge { from: e.from.clone(), to: e.to.clone(), bindings: e.bindings.clone() }).collect();
        let mut data: HashMap<String, Value> = HashMap::new();
        data.insert(card.id.clone(), card.data.clone());
        for e in &edges {
            for cid in [&e.from, &e.to] {
                if !data.contains_key(cid) {
                    if let Some(x) = get_card(&tx, cid)? {
                        data.insert(cid.clone(), x.data);
                    }
                }
            }
        }
        for ch in plan_sync(&card.id, &data, &sync_edges) {
            let Some(mut d) = get_card(&tx, &ch.id)? else { continue };
            let synced = ch.new_data.is_some();
            if let Some(nd) = ch.new_data {
                d.data = nd;
                d.rev += 1;
            }
            if ch.stale {
                d.stale = true;
            }
            d.updated_at = now;
            write_data(&tx, &d)?;
            let reason = if synced { "sync" } else { "stale" };
            out.push(CardChange { card: d, reason });
        }
        tx.commit()?;
        Ok(out)
    }
}

fn write_data(c: &Connection, card: &Card) -> DbResult<()> {
    c.execute(
        "UPDATE cards SET data_json=?2, rev=?3, stale=?4, updated_at=?5 WHERE id=?1",
        params![card.id, serde_json::to_string(&card.data).map_err(|e| DbError::Invalid(e.to_string()))?, card.rev, card.stale as i64, card.updated_at],
    )?;
    Ok(())
}
