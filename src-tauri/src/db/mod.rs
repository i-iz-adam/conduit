//! SQLite layer: WAL + FTS5 (bundled), versioned via `PRAGMA user_version`.

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::{
    path::Path,
    sync::{Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};

mod cards;
mod connectors;
mod index_store;
mod pipeline;
mod catalog;
mod providers;
mod worktrees;
pub use index_store::{FileMeta, FileRow, IndexOp, IndexTotals, LangCount, RunRow, StoredChunk};
pub use connectors::{BindingRow, InstancePatch, InstanceRow, NewInstance};
pub use pipeline::{IssueMeta, RunPatch, RunRow as IssueRunRow, ACTIVE_PHASES};
pub use worktrees::WorktreeRow;
pub use catalog::{CatalogRow, CatalogState};
pub use providers::{AccountRow, AuditEntry, ModelRow, NewAccount, NewModel};

const SCHEMA_V1: &str = include_str!("schema.sql");
const SCHEMA_V2: &str = include_str!("schema_v2.sql");
const SCHEMA_V3: &str = include_str!("schema_v3.sql");
const SCHEMA_V4: &str = include_str!("schema_v4.sql");
const SCHEMA_V5: &str = include_str!("schema_v5.sql");
const SCHEMA_V6: &str = include_str!("schema_v6.sql");
const SCHEMA_V7: &str = include_str!("schema_v7.sql");
const SCHEMA_V8: &str = include_str!("schema_v8.sql");
const LATEST_VERSION: i64 = 8;

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Invalid(String),
}

// Tauri commands need Serialize on the error type; send the message string.
impl Serialize for DbError {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

pub type DbResult<T> = Result<T, DbError>;

pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ------------------------------------------------------------------ models

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    pub id: String,
    pub name: String,
    pub root_path: String,
    pub default_branch: String,
    pub is_self_dev: bool,
    pub stack: Vec<String>,
    pub last_opened_at: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RouterPill {
    pub label: String,
    pub tier: String,
    pub window_type: String,
    pub used: i64,
    pub limit: i64,
    /// Account label, e.g. "Groq Free".
    pub account: String,
    pub model_id: String,
    /// How many enabled models are currently in a 429 cooldown.
    pub cooling: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub source_ref: String,
    pub title: String,
    pub snippet: String,
    pub score: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DbInfo {
    pub sqlite_version: String,
    pub fts5: bool,
    pub trigram: bool,
    pub journal_mode: String,
    pub schema_version: i64,
}

// ------------------------------------------------------------------ database

pub struct Database {
    conn: Mutex<Connection>,
}

impl Database {
    pub fn open(path: &Path) -> DbResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> DbResult<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> DbResult<Self> {
        // journal_mode returns a row, so it must go through query_row.
        conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;",
        )?;
        migrate(&mut conn)?;
        Ok(Self { conn: Mutex::new(conn) })
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Connection> {
        // A poisoned lock only means another thread panicked mid-query; SQLite state is still valid.
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn info(&self) -> DbResult<DbInfo> {
        let c = self.lock();
        let sqlite_version: String = c.query_row("SELECT sqlite_version()", [], |r| r.get(0))?;
        let journal_mode: String = c.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
        let schema_version: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let has_opt = |opt: &str| -> bool {
            c.query_row("SELECT sqlite_compileoption_used(?1)", [opt], |r| r.get::<_, i64>(0))
                .map(|v| v == 1)
                .unwrap_or(false)
        };
        Ok(DbInfo {
            sqlite_version,
            fts5: has_opt("ENABLE_FTS5"),
            // The trigram tokenizer ships with FTS5 since SQLite 3.34; the schema creating code_fts proves it.
            trigram: c
                .query_row("SELECT count(*) FROM sqlite_master WHERE name = 'code_fts'", [], |r| r.get::<_, i64>(0))
                .map(|n| n == 1)
                .unwrap_or(false),
            journal_mode,
            schema_version,
        })
    }

    // -------------------------------------------------------------- kv
    pub fn kv_get(&self, key: &str) -> DbResult<Option<String>> {
        Ok(self
            .lock()
            .query_row("SELECT value FROM kv WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn kv_set(&self, key: &str, value: &str) -> DbResult<()> {
        self.lock().execute(
            "INSERT INTO kv(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    // -------------------------------------------------------------- workspaces
    /// Idempotent: re-adding the same folder just bumps `last_opened_at`.
    pub fn add_workspace(&self, root_path: &str) -> DbResult<Workspace> {
        let root = root_path.trim().trim_end_matches(['/', '\\']);
        let path = Path::new(root);
        if root.is_empty() || !path.is_dir() {
            return Err(DbError::Invalid(format!("not a directory: {root_path}")));
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.to_string());
        // Heuristic: a Tauri project whose folder name mentions "conduit" is Conduit itself.
        let is_self_dev = name.to_lowercase().contains("conduit") && path.join("src-tauri").is_dir();
        let now = now_secs();

        let c = self.lock();
        c.execute(
            "INSERT INTO workspaces (id, name, root_path, is_self_dev, last_opened_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)
             ON CONFLICT(root_path) DO UPDATE SET last_opened_at = excluded.last_opened_at",
            params![uuid::Uuid::new_v4().to_string(), name, root, is_self_dev as i64, now],
        )?;
        Ok(c.query_row(WORKSPACE_SELECT_BY_PATH, [root], row_to_workspace)?)
    }

    pub fn list_workspaces(&self) -> DbResult<Vec<Workspace>> {
        let c = self.lock();
        let mut stmt = c.prepare(&format!("{WORKSPACE_SELECT} ORDER BY last_opened_at DESC, name ASC"))?;
        let rows = stmt.query_map([], row_to_workspace)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn touch_workspace(&self, id: &str) -> DbResult<()> {
        let n = self.lock().execute(
            "UPDATE workspaces SET last_opened_at = ?2 WHERE id = ?1",
            params![id, now_secs()],
        )?;
        if n == 0 {
            return Err(DbError::Invalid(format!("unknown workspace: {id}")));
        }
        Ok(())
    }

    // -------------------------------------------------------------- memory (FTS5)
    /// Upserts a natural-language document keyed by (workspace, source_ref).
    pub fn index_memory(
        &self,
        workspace_id: &str,
        bucket: &str,
        source_ref: &str,
        instance_id: Option<&str>,
        title: &str,
        content: &str,
    ) -> DbResult<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        tx.execute(
            "DELETE FROM memory_fts WHERE workspace_id = ?1 AND source_ref = ?2",
            params![workspace_id, source_ref],
        )?;
        tx.execute(
            "INSERT INTO memory_fts (workspace_id, bucket, source_ref, instance_id, title, content)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![workspace_id, bucket, source_ref, instance_id.unwrap_or(""), title, content],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// BM25 over title (weight 5) + content (weight 1). Recency/entity boosts arrive in Slice 4.
    pub fn search_memory(
        &self,
        workspace_id: &str,
        query: &str,
        bucket: Option<&str>,
        limit: usize,
    ) -> DbResult<Vec<SearchHit>> {
        let Some(m) = to_match_query(query) else { return Ok(vec![]) };
        let c = self.lock();
        let mut stmt = c.prepare(
            "SELECT source_ref, title,
                    snippet(memory_fts, 5, '<mark>', '</mark>', '…', 12),
                    bm25(memory_fts, 0.0, 0.0, 0.0, 0.0, 5.0, 1.0)
             FROM memory_fts
             WHERE memory_fts MATCH ?1 AND workspace_id = ?2 AND (?3 IS NULL OR bucket = ?3)
             ORDER BY bm25(memory_fts, 0.0, 0.0, 0.0, 0.0, 5.0, 1.0)
             LIMIT ?4",
        )?;
        let rows = stmt
            .query_map(params![m, workspace_id, bucket, limit as i64], row_to_hit)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    // -------------------------------------------------------------- code (trigram FTS5)
    pub fn index_code(&self, workspace_id: &str, rel_path: &str, content: &str) -> DbResult<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        tx.execute(
            "DELETE FROM code_fts WHERE workspace_id = ?1 AND source_ref = ?2",
            params![workspace_id, rel_path],
        )?;
        tx.execute(
            "INSERT INTO code_fts (workspace_id, source_ref, path, content) VALUES (?1, ?2, ?3, ?4)",
            params![workspace_id, rel_path, rel_path, content],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Exact substring search (min 3 chars, a trigram limitation).
    pub fn search_code(&self, workspace_id: &str, query: &str, limit: usize) -> DbResult<Vec<SearchHit>> {
        let q = query.trim();
        if q.chars().count() < 3 {
            return Ok(vec![]);
        }
        let phrase = format!("\"{}\"", q.replace('"', "\"\""));
        let c = self.lock();
        let mut stmt = c.prepare(
            "SELECT source_ref, path, snippet(code_fts, 4, '<mark>', '</mark>', '…', 16), bm25(code_fts)
             FROM code_fts
             WHERE code_fts MATCH ?1 AND workspace_id = ?2
             ORDER BY bm25(code_fts) LIMIT ?3",
        )?;
        let rows = stmt
            .query_map(params![phrase, workspace_id, limit as i64], row_to_hit)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

// ------------------------------------------------------------------ helpers

const WORKSPACE_SELECT: &str = "SELECT id, name, root_path, default_branch, is_self_dev,
                                       stack_json, last_opened_at FROM workspaces";
const WORKSPACE_SELECT_BY_PATH: &str = "SELECT id, name, root_path, default_branch, is_self_dev,
                                               stack_json, last_opened_at FROM workspaces WHERE root_path = ?1";

fn row_to_workspace(r: &rusqlite::Row<'_>) -> rusqlite::Result<Workspace> {
    let stack_json: String = r.get(5)?;
    let stack = crate::exec::stack::StackInfo::from_json(&stack_json);
    Ok(Workspace {
        id: r.get(0)?,
        name: r.get(1)?,
        root_path: r.get(2)?,
        default_branch: r.get(3)?,
        is_self_dev: r.get::<_, i64>(4)? != 0,
        stack: stack.stacks.iter().cloned().chain(stack.tags.iter().cloned()).collect(),
        last_opened_at: r.get(6)?,
    })
}

fn row_to_hit(r: &rusqlite::Row<'_>) -> rusqlite::Result<SearchHit> {
    Ok(SearchHit {
        source_ref: r.get(0)?,
        title: r.get(1)?,
        snippet: r.get(2)?,
        // bm25() is negative (lower = better); flip so higher = better for the UI.
        score: -r.get::<_, f64>(3)?,
    })
}

/// Turns free text into a safe FTS5 query: every token quoted (AND semantics), last one prefix-matched.
fn to_match_query(input: &str) -> Option<String> {
    let tokens: Vec<String> = input
        .split_whitespace()
        .map(|t| t.chars().filter(|c| c.is_alphanumeric() || *c == '_').collect::<String>())
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return None;
    }
    let last = tokens.len() - 1;
    Some(
        tokens
            .iter()
            .enumerate()
            .map(|(i, t)| if i == last { format!("\"{t}\"*") } else { format!("\"{t}\"") })
            .collect::<Vec<_>>()
            .join(" "),
    )
}

fn migrate(conn: &mut Connection) -> DbResult<()> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 1 {
        let tx = conn.transaction()?;
        tx.execute_batch(SCHEMA_V1)?;
        tx.pragma_update(None, "user_version", 1)?;
        tx.commit()?;
    }
    if version < 2 {
        let tx = conn.transaction()?;
        tx.execute_batch(SCHEMA_V2)?;
        tx.pragma_update(None, "user_version", 2)?;
        tx.commit()?;
    }
    if version < 3 {
        let tx = conn.transaction()?;
        tx.execute_batch(SCHEMA_V3)?;
        tx.pragma_update(None, "user_version", 3)?;
        tx.commit()?;
    }
    if version < 4 {
        let tx = conn.transaction()?;
        tx.execute_batch(SCHEMA_V4)?;
        tx.pragma_update(None, "user_version", 4)?;
        tx.commit()?;
    }
    if version < 5 {
        let tx = conn.transaction()?;
        tx.execute_batch(SCHEMA_V5)?;
        tx.pragma_update(None, "user_version", 5)?;
        tx.commit()?;
    }
    if version < 6 {
        let tx = conn.transaction()?;
        tx.execute_batch(SCHEMA_V6)?;
        tx.pragma_update(None, "user_version", 6)?;
        tx.commit()?;
    }
    if version < 7 {
        let tx = conn.transaction()?;
        tx.execute_batch(SCHEMA_V7)?;
        tx.pragma_update(None, "user_version", 7)?;
        tx.commit()?;
    }
    if version < 8 {
        let tx = conn.transaction()?;
        tx.execute_batch(SCHEMA_V8)?;
        tx.pragma_update(None, "user_version", 8)?;
        tx.commit()?;
    }
    debug_assert_eq!(LATEST_VERSION, 8);
    Ok(())
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Database {
        Database::open_in_memory().expect("open")
    }

    #[test]
    fn schema_applies_and_fts5_is_available() {
        let info = db().info().unwrap();
        assert!(info.fts5, "bundled SQLite must have FTS5");
        assert!(info.trigram);
        assert_eq!(info.schema_version, LATEST_VERSION);
    }

    #[test]
    fn slice1_database_upgrades_to_v2_and_keeps_its_rows() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        conn.execute_batch(SCHEMA_V1).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        // Exactly what Slice 1 seeded.
        conn.execute("INSERT INTO provider_accounts (id, kind, label, tier, keyring_key, created_at) VALUES ('g','gemini','Gemini Free','free','provider:gemini-free',1)", []).unwrap();
        conn.execute("INSERT INTO provider_accounts (id, kind, label, tier, base_url, created_at) VALUES ('o','ollama','Local Ollama','local','http://localhost:11434',1)", []).unwrap();
        conn.execute("INSERT INTO model_quotas (id, account_id, model_id, display_name, window_type, limit_count, capabilities_json, roles_json, priority) VALUES ('m1','g','gemini-2.5-flash','Gemini 2.5 Flash','rpd',250,'{}','[]',10)", []).unwrap();
        conn.execute("INSERT INTO model_quotas (id, account_id, model_id, display_name, window_type, limit_count, capabilities_json, roles_json, priority) VALUES ('m2','o','auto-local','Local model','unlimited',0,'{}','[]',50)", []).unwrap();
        migrate(&mut conn).unwrap();
        let db = Database { conn: Mutex::new(conn) };
        assert_eq!(db.info().unwrap().schema_version, LATEST_VERSION);
        let seeds: Vec<Option<String>> = db.list_accounts().unwrap().into_iter().map(|a| a.seed_id).collect();
        assert_eq!(seeds, [Some("gemini-free".into()), Some("ollama-local".into())]);
        assert!(db.list_models().unwrap().is_empty(), "stale unused placeholder models are dropped");
        // Seeding then fills the same accounts rather than duplicating them.
        crate::router::seed::seed_defaults(&db).unwrap();
        assert_eq!(db.list_accounts().unwrap().iter().filter(|a| a.kind == "gemini").count(), 1);
        // Seeds no longer carry model ids: those come from the live provider listing.
        assert!(db.list_models().unwrap().iter().all(|m| m.model_id == "mock-1"));
    }

    #[test]
    fn v7_database_upgrades_to_v8_keeping_models_available_and_marking_typed_ones_manual() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        for (sql, v) in [(SCHEMA_V1, 1), (SCHEMA_V2, 2), (SCHEMA_V3, 3), (SCHEMA_V4, 4), (SCHEMA_V5, 5), (SCHEMA_V6, 6), (SCHEMA_V7, 7)] {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", v).unwrap();
        }
        conn.execute("INSERT INTO provider_accounts (id, kind, label, tier, created_at) VALUES ('a','openai_compat','x','free',1)", []).unwrap();
        for (id, note) in [("m1", "Entered by you."), ("m2", "seeded")] {
            conn.execute("INSERT INTO model_quotas (id, account_id, model_id, display_name, window_type, limit_count, capabilities_json, roles_json, priority, source_note) VALUES (?1,'a',?1,?1,'rpd',5,'{}','[]',10,?2)", rusqlite::params![id, note]).unwrap();
        }
        migrate(&mut conn).unwrap();
        let db = Database { conn: Mutex::new(conn) };
        assert_eq!(db.info().unwrap().schema_version, LATEST_VERSION);
        let (m1, m2) = (db.get_model("m1").unwrap(), db.get_model("m2").unwrap());
        assert_eq!((m1.available, m1.manual, m2.available, m2.manual), (true, true, true, false));
        db.replace_catalog("a", &[], 5).unwrap();
        assert_eq!(db.catalog_state("a").unwrap().fetched_at, 5);
    }

    #[test]
    fn slice3_database_upgrades_to_v4_and_flags_a_rebuild_when_it_had_indexed_code() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        for (sql, v) in [(SCHEMA_V1, 1), (SCHEMA_V2, 2), (SCHEMA_V3, 3)] {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", v).unwrap();
        }
        conn.execute("INSERT INTO workspaces (id, name, root_path, created_at, last_opened_at, stack_json) VALUES ('w1','conduit','/dev/conduit',1,1,'[\"rust\",\"ts\"]')", []).unwrap();
        conn.execute("INSERT INTO code_fts (workspace_id, source_ref, path, content) VALUES ('w1','src/a.rs','src/a.rs','fn legacy_row() {}')", []).unwrap();
        conn.execute("INSERT INTO memory_fts (workspace_id, bucket, source_ref, instance_id, title, content) VALUES ('w1','chat','c1','','t','chat memory survives')", []).unwrap();
        conn.execute("INSERT INTO kv (key, value) VALUES ('keep','me')", []).unwrap();
        migrate(&mut conn).unwrap();
        let db = Database { conn: Mutex::new(conn) };
        assert_eq!(db.info().unwrap().schema_version, LATEST_VERSION);
        // Existing data survives, the old stack array still reads, and a rebuild is flagged.
        assert_eq!(db.kv_get("keep").unwrap().as_deref(), Some("me"));
        assert_eq!(db.kv_get("index.needs_rebuild").unwrap().as_deref(), Some("1"));
        assert_eq!(db.list_workspaces().unwrap()[0].stack, ["rust", "ts"]);
        assert_eq!(db.search_memory("w1", "survives", None, 5).unwrap().len(), 1);
        // New shape: symbol column, scope-aware tables, and the old demo rows are gone.
        db.lock().execute("INSERT INTO code_fts (rowid, workspace_id, source_ref, path, symbol, content) VALUES (1,'w1','a','a','fn x','body')", []).unwrap();
        assert!(db.search_code("w1", "legacy_row", 5).unwrap().is_empty());
        for t in ["indexed_files", "file_chunks", "index_pins", "index_runs"] {
            db.lock().prepare(&format!("SELECT * FROM {t}")).unwrap_or_else(|e| panic!("{t}: {e}"));
        }
        db.index_pin("w1", "a.rs", "").unwrap();
        db.lock().execute("DELETE FROM workspaces WHERE id = 'w1'", []).unwrap();
        assert!(db.index_pins("w1").unwrap().is_empty(), "pins cascade with the workspace");
    }

    #[test]
    fn v4_database_upgrades_to_v5_with_card_tables_that_cascade() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        for (sql, v) in [(SCHEMA_V1, 1), (SCHEMA_V2, 2), (SCHEMA_V3, 3), (SCHEMA_V4, 4)] {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", v).unwrap();
        }
        conn.execute("INSERT INTO kv (key, value) VALUES ('keep','me')", []).unwrap();
        migrate(&mut conn).unwrap();
        let db = Database { conn: Mutex::new(conn) };
        assert_eq!(db.info().unwrap().schema_version, LATEST_VERSION);
        assert_eq!(db.kv_get("keep").unwrap().as_deref(), Some("me"));
        let ins = |id: &str| db.lock().execute("INSERT INTO cards (id, session_id, kind, title, created_at, updated_at) VALUES (?1,'s','k','t',1,1)", [id]).unwrap();
        ins("a");
        ins("b");
        db.lock().execute("INSERT INTO card_edges (id, session_id, from_card, to_card, created_at) VALUES ('a>b','s','a','b',1)", []).unwrap();
        assert!(db.lock().execute("INSERT INTO card_edges (id, session_id, from_card, to_card, created_at) VALUES ('a>a','s','a','a',1)", []).is_err(), "self loops are rejected by the schema");
        db.lock().execute("DELETE FROM cards WHERE id='a'", []).unwrap();
        let n: i64 = db.lock().query_row("SELECT COUNT(*) FROM card_edges", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0, "edges cascade with their card");
    }

    #[test]
    fn v5_database_upgrades_to_v6_and_keeps_connector_rows_with_a_label() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        for (sql, v) in [(SCHEMA_V1, 1), (SCHEMA_V2, 2), (SCHEMA_V3, 3), (SCHEMA_V4, 4), (SCHEMA_V5, 5)] {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", v).unwrap();
        }
        conn.execute("INSERT INTO workspaces (id, name, root_path, last_opened_at, created_at) VALUES ('w1','conduit','/x',1,1)", []).unwrap();
        conn.execute("INSERT INTO connector_instances (id, connector_type, alias, auth_method, keyring_key, created_at) VALUES ('i1','github','work','pat','k',1)", []).unwrap();
        migrate(&mut conn).unwrap();
        let db = Database { conn: Mutex::new(conn) };
        assert_eq!(db.info().unwrap().schema_version, LATEST_VERSION);
        let row = db.get_instance("i1").unwrap().unwrap();
        assert_eq!((row.label.as_str(), row.status.as_str(), row.identity.as_str()), ("work", "disconnected", ""));
        assert_eq!(db.workspace_github_repo("w1").unwrap(), (String::new(), false));
    }

    #[test]
    fn a_v3_database_without_indexed_code_is_not_flagged() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        for (sql, v) in [(SCHEMA_V1, 1), (SCHEMA_V2, 2), (SCHEMA_V3, 3)] {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", v).unwrap();
        }
        migrate(&mut conn).unwrap();
        let db = Database { conn: Mutex::new(conn) };
        assert_eq!(db.kv_get("index.needs_rebuild").unwrap(), None);
    }

    #[test]
    fn slice2_database_upgrades_to_v3_dropping_the_shell_verify_string() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        conn.execute_batch(SCHEMA_V1).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        conn.execute_batch(SCHEMA_V2).unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
        // A Slice 2 workspace carrying the old `&&` default.
        conn.execute("INSERT INTO workspaces (id, name, root_path, created_at, last_opened_at) VALUES ('w1','conduit','/dev/conduit',1,1)", []).unwrap();
        let old: String = conn.query_row("SELECT verify_cmd FROM workspaces WHERE id='w1'", [], |r| r.get(0)).unwrap();
        assert!(old.contains("&&"), "precondition: the Slice 2 default was a shell string");
        migrate(&mut conn).unwrap();
        let db = Database { conn: Mutex::new(conn) };
        assert_eq!(db.info().unwrap().schema_version, LATEST_VERSION);
        let ws = db.list_workspaces().unwrap();
        assert_eq!((ws.len(), ws[0].name.as_str()), (1, "conduit"), "existing workspaces survive");
        let c = db.get_verify_config("w1").unwrap();
        assert_eq!((c.steps.len(), c.max_retries), (0, 3), "empty steps = auto-detect");
        assert!(db.lock().prepare("SELECT verify_cmd FROM workspaces").is_err(), "the column is gone");
        db.upsert_worktree("w1", 1, "conduit/issue-1", "/dev/conduit-wt-issue-1", "main", "abc").unwrap();
    }

    #[test]
    fn migration_is_idempotent_on_disk() {
        let dir = std::env::temp_dir().join(format!("conduit-test-{}", uuid::Uuid::new_v4()));
        let path = dir.join("c.db");
        drop(Database::open(&path).unwrap());
        let again = Database::open(&path).unwrap();
        assert_eq!(again.info().unwrap().journal_mode, "wal");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn add_workspace_is_idempotent() {
        let d = db();
        let dir = std::env::temp_dir();
        let a = d.add_workspace(dir.to_str().unwrap()).unwrap();
        let b = d.add_workspace(dir.to_str().unwrap()).unwrap();
        assert_eq!(a.id, b.id);
        assert_eq!(d.list_workspaces().unwrap().len(), 1);
        assert!(d.add_workspace("/definitely/not/here").is_err());
    }

    #[test]
    fn memory_search_stems_scopes_and_replaces() {
        let d = db();
        d.add_workspace(std::env::temp_dir().to_str().unwrap()).unwrap();
        d.index_memory("w1", "issue", "gh:42", None, "Fix PTY runner", "The agent keeps running cargo tests in a worktree").unwrap();
        d.index_memory("w2", "issue", "gh:42", None, "Other workspace", "running tests elsewhere").unwrap();
        let hits = d.search_memory("w1", "run test", None, 10).unwrap(); // porter: running->run, tests->test
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].source_ref, "gh:42");
        assert!(hits[0].snippet.contains("<mark>"));
        d.index_memory("w1", "issue", "gh:42", None, "Fix PTY runner", "completely different words").unwrap();
        assert!(d.search_memory("w1", "worktree", None, 10).unwrap().is_empty());
        assert!(d.search_memory("w1", "\" OR ) *", None, 10).unwrap().is_empty()); // hostile input stays safe
    }

    #[test]
    fn code_search_is_exact_substring() {
        let d = db();
        d.index_code("w1", "src/git/diff.rs", "pub fn parse_hunks(input: &str) -> Vec<Hunk> {}").unwrap();
        assert_eq!(d.search_code("w1", "parse_hunk", 10).unwrap().len(), 1);
        assert_eq!(d.search_code("w1", "diff.rs", 10).unwrap().len(), 1); // path is searchable too
        assert!(d.search_code("w1", "ab", 10).unwrap().is_empty());
        assert!(d.search_code("w2", "parse_hunk", 10).unwrap().is_empty());
    }
}
