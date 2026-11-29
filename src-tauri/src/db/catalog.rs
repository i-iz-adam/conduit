//! Cached provider model lists (Slice 7). One row per (account, model) as the provider's own listing endpoint
//! reported it, plus per-account fetch state. The router's `model_quotas` rows stay the set of models Auto may use;
//! this table is the much larger "everything you could pick" list behind the model picker.

use super::{Database, DbResult};
use rusqlite::{params, OptionalExtension};

#[derive(Debug, Clone, PartialEq)]
pub struct CatalogRow {
    pub account_id: String,
    pub model_id: String,
    pub display_name: String,
    pub context: i64,
    pub tools: Option<bool>,
    pub vision: Option<bool>,
    pub free: Option<bool>,
    pub chat: bool,
    pub quality: i64,
    pub roles: Vec<String>,
    pub fetched_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CatalogState {
    pub account_id: String,
    pub fetched_at: i64,
    pub attempted_at: i64,
    pub model_count: i64,
    pub error: String,
}

const COLS: &str = "account_id, model_id, display_name, context, tools, vision, free, chat, quality, roles_json, fetched_at";

fn opt(v: Option<i64>) -> Option<bool> {
    v.map(|n| n != 0)
}

fn row_to_catalog(r: &rusqlite::Row<'_>) -> rusqlite::Result<CatalogRow> {
    Ok(CatalogRow {
        account_id: r.get(0)?,
        model_id: r.get(1)?,
        display_name: r.get(2)?,
        context: r.get(3)?,
        tools: opt(r.get(4)?),
        vision: opt(r.get(5)?),
        free: opt(r.get(6)?),
        chat: r.get::<_, i64>(7)? != 0,
        quality: r.get(8)?,
        roles: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or_default(),
        fetched_at: r.get(10)?,
    })
}

impl Database {
    /// Replaces the cached list for one account in a single transaction and records the successful fetch.
    pub fn replace_catalog(&self, account_id: &str, rows: &[CatalogRow], now: i64) -> DbResult<()> {
        let c = self.lock();
        let tx = c.unchecked_transaction()?;
        tx.execute("DELETE FROM model_catalog WHERE account_id=?1", [account_id])?;
        {
            let mut ins = tx.prepare(&format!("INSERT OR REPLACE INTO model_catalog ({COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)"))?;
            for r in rows {
                ins.execute(params![
                    account_id,
                    r.model_id,
                    r.display_name,
                    r.context,
                    r.tools.map(|b| b as i64),
                    r.vision.map(|b| b as i64),
                    r.free.map(|b| b as i64),
                    r.chat as i64,
                    r.quality,
                    serde_json::to_string(&r.roles).unwrap_or_else(|_| "[]".into()),
                    now
                ])?;
            }
        }
        tx.execute(
            "INSERT INTO model_catalog_state (account_id, fetched_at, attempted_at, model_count, error) VALUES (?1,?2,?2,?3,'')
             ON CONFLICT(account_id) DO UPDATE SET fetched_at=?2, attempted_at=?2, model_count=?3, error=''",
            params![account_id, now, rows.len() as i64],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// A failed fetch keeps the old cached list (stale data beats an empty picker) and records why.
    pub fn record_catalog_failure(&self, account_id: &str, error: &str, now: i64) -> DbResult<()> {
        let e: String = error.chars().take(300).collect();
        self.lock().execute(
            "INSERT INTO model_catalog_state (account_id, attempted_at, error) VALUES (?1,?2,?3)
             ON CONFLICT(account_id) DO UPDATE SET attempted_at=?2, error=?3",
            params![account_id, now, e],
        )?;
        Ok(())
    }

    pub fn list_catalog(&self, account_id: &str) -> DbResult<Vec<CatalogRow>> {
        let c = self.lock();
        let mut stmt = c.prepare(&format!("SELECT {COLS} FROM model_catalog WHERE account_id=?1 ORDER BY chat DESC, quality DESC, model_id"))?;
        let rows = stmt.query_map([account_id], row_to_catalog)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn find_catalog(&self, account_id: &str, model_id: &str) -> DbResult<Option<CatalogRow>> {
        Ok(self
            .lock()
            .query_row(&format!("SELECT {COLS} FROM model_catalog WHERE account_id=?1 AND model_id=?2"), params![account_id, model_id], row_to_catalog)
            .optional()?)
    }

    pub fn catalog_state(&self, account_id: &str) -> DbResult<CatalogState> {
        Ok(self
            .lock()
            .query_row(
                "SELECT account_id, fetched_at, attempted_at, model_count, error FROM model_catalog_state WHERE account_id=?1",
                [account_id],
                |r| Ok(CatalogState { account_id: r.get(0)?, fetched_at: r.get(1)?, attempted_at: r.get(2)?, model_count: r.get(3)?, error: r.get(4)? }),
            )
            .optional()?
            .unwrap_or(CatalogState { account_id: account_id.to_string(), ..Default::default() }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::NewAccount;

    fn account(db: &Database) -> String {
        db.insert_account(&NewAccount { kind: "openai_compat", label: "x", tier: "free", keyring_key: None, base_url: Some("http://x"), is_custom: true, enabled: true, seed_id: None, notes: "" }).unwrap().id
    }

    fn row(acct: &str, id: &str, q: i64) -> CatalogRow {
        CatalogRow { account_id: acct.into(), model_id: id.into(), display_name: id.into(), context: 8000, tools: Some(true), vision: None, free: None, chat: true, quality: q, roles: vec!["fast".into()], fetched_at: 0 }
    }

    #[test]
    fn replace_is_atomic_state_is_tracked_and_failure_keeps_the_old_list() {
        let db = Database::open_in_memory().unwrap();
        let a = account(&db);
        assert_eq!(db.catalog_state(&a).unwrap().fetched_at, 0);
        db.replace_catalog(&a, &[row(&a, "small", 30), row(&a, "big", 90)], 100).unwrap();
        let ids: Vec<String> = db.list_catalog(&a).unwrap().into_iter().map(|r| r.model_id).collect();
        assert_eq!(ids, ["big", "small"], "best quality first");
        let s = db.catalog_state(&a).unwrap();
        assert_eq!((s.fetched_at, s.model_count, s.error.as_str()), (100, 2, ""));
        // A second fetch replaces the list instead of appending.
        db.replace_catalog(&a, &[row(&a, "only", 50)], 200).unwrap();
        assert_eq!(db.list_catalog(&a).unwrap().len(), 1);
        // A failure leaves the cache and the last good fetch time alone.
        db.record_catalog_failure(&a, "401: bad key", 300).unwrap();
        let s = db.catalog_state(&a).unwrap();
        assert_eq!((s.fetched_at, s.attempted_at, s.error.as_str()), (200, 300, "401: bad key"));
        assert_eq!(db.list_catalog(&a).unwrap().len(), 1);
        // Deleting the account cascades.
        db.delete_account(&a).unwrap();
        assert!(db.list_catalog(&a).unwrap().is_empty());
        assert_eq!(db.catalog_state(&a).unwrap().attempted_at, 0);
    }

    #[test]
    fn tri_state_flags_round_trip() {
        let db = Database::open_in_memory().unwrap();
        let a = account(&db);
        let mut r = row(&a, "m", 50);
        r.tools = None;
        r.free = Some(false);
        r.chat = false;
        db.replace_catalog(&a, &[r], 1).unwrap();
        let got = db.find_catalog(&a, "m").unwrap().unwrap();
        assert_eq!((got.tools, got.vision, got.free, got.chat), (None, None, Some(false), false));
    }
}
