//! Index persistence: file rows, chunk rows and the two FTS tables, always changed together in one transaction.

use super::{now_secs, Database, DbResult};
use crate::index::chunk::Chunk;
use rusqlite::{params, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRow {
    pub blake3: String,
    pub size: i64,
    pub mtime: i64,
    pub chunk_count: i64,
}

#[derive(Debug, Clone)]
pub struct FileMeta {
    pub blake3: String,
    pub size: i64,
    pub mtime: i64,
    pub language: String,
    pub kind: String,
}

/// One chunk ready to store. `doc` chunks go to `memory_fts`, code chunks to `code_fts`.
#[derive(Debug, Clone)]
pub struct StoredChunk {
    pub chunk: Chunk,
    pub kind: &'static str,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LangCount {
    pub language: String,
    pub files: i64,
    pub chunks: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexTotals {
    pub files: i64,
    pub chunks: i64,
    pub bytes: i64,
    pub languages: Vec<LangCount>,
    pub pins: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunRow {
    pub finished_at: i64,
    pub duration_ms: i64,
    pub status: String,
    pub stats_json: String,
    pub message: String,
}

pub(crate) fn delete_file_tx(tx: &Transaction<'_>, scope: &str, rel: &str) -> rusqlite::Result<usize> {
    tx.execute("DELETE FROM code_fts WHERE rowid IN (SELECT id FROM file_chunks WHERE scope = ?1 AND rel_path = ?2 AND kind != 'doc')", params![scope, rel])?;
    tx.execute("DELETE FROM memory_fts WHERE rowid IN (SELECT mem_rowid FROM file_chunks WHERE scope = ?1 AND rel_path = ?2 AND mem_rowid IS NOT NULL)", params![scope, rel])?;
    tx.execute("DELETE FROM file_chunks WHERE scope = ?1 AND rel_path = ?2", params![scope, rel])?;
    tx.execute("DELETE FROM indexed_files WHERE scope = ?1 AND rel_path = ?2", params![scope, rel])
}

fn like_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

pub(crate) fn delete_prefix_tx(tx: &Transaction<'_>, scope: &str, dir: &str) -> rusqlite::Result<usize> {
    let pat = format!("{}/%", like_escape(dir.trim_end_matches('/')));
    let paths: Vec<String> = {
        let mut st = tx.prepare("SELECT rel_path FROM indexed_files WHERE scope = ?1 AND rel_path LIKE ?2 ESCAPE '\\'")?;
        let rows = st.query_map(params![scope, pat], |r| r.get(0))?.collect::<Result<Vec<_>, _>>()?;
        rows
    };
    for p in &paths {
        delete_file_tx(tx, scope, p)?;
    }
    Ok(paths.len())
}

pub(crate) fn replace_file_tx(tx: &Transaction<'_>, scope: &str, ws: &str, rel: &str, meta: &FileMeta, chunks: &[StoredChunk], path_title: Option<&str>) -> rusqlite::Result<usize> {
    delete_file_tx(tx, scope, rel)?;
    let mut n = 0usize;
    let mut ord = 0i64;
    for sc in chunks {
        let c = &sc.chunk;
        tx.execute(
            "INSERT INTO file_chunks (scope, workspace_id, rel_path, ordinal, kind, language, symbol, start_line, end_line) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![scope, ws, rel, ord, sc.kind, meta.language, c.symbol, c.start_line, c.end_line],
        )?;
        let id = tx.last_insert_rowid();
        if sc.kind == "doc" {
            tx.execute(
                "INSERT INTO memory_fts (workspace_id, bucket, source_ref, instance_id, title, content) VALUES (?1,'doc',?2,'',?3,?4)",
                params![scope, format!("{rel}#{ord}"), c.symbol, c.text],
            )?;
            let mem = tx.last_insert_rowid();
            tx.execute("UPDATE file_chunks SET mem_rowid = ?1 WHERE id = ?2", params![mem, id])?;
        } else {
            tx.execute(
                "INSERT INTO code_fts (rowid, workspace_id, source_ref, path, symbol, content) VALUES (?1,?2,?3,?4,?5,?6)",
                params![id, scope, rel, rel, c.symbols, c.text],
            )?;
        }
        ord += 1;
        n += 1;
    }
    if let Some(title) = path_title {
        // Path-only trigram row for a document.
        tx.execute(
            "INSERT INTO file_chunks (scope, workspace_id, rel_path, ordinal, kind, language, symbol, start_line, end_line) VALUES (?1,?2,?3,?4,'path',?5,?6,1,1)",
            params![scope, ws, rel, ord, meta.language, title.split(" | ").next().unwrap_or("")],
        )?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO code_fts (rowid, workspace_id, source_ref, path, symbol, content) VALUES (?1,?2,?3,?4,?5,'')",
            params![id, scope, rel, rel, title],
        )?;
    }
    tx.execute(
        "INSERT INTO indexed_files (scope, workspace_id, rel_path, blake3, size_bytes, mtime, indexed_at, language, kind, chunk_count)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        params![scope, ws, rel, meta.blake3, meta.size, meta.mtime, now_secs(), meta.language, meta.kind, n as i64],
    )?;
    Ok(n)
}

/// A unit of work for `Database::index_apply`; a whole batch shares one transaction.
pub enum IndexOp {
    Replace { rel: String, meta: FileMeta, chunks: Vec<StoredChunk>, path_title: Option<String> },
    Touch { rel: String, size: i64, mtime: i64 },
    Delete { rel: String },
    DeleteDir { rel: String },
}

impl Database {
    pub fn index_file_row(&self, scope: &str, rel: &str) -> DbResult<Option<FileRow>> {
        Ok(self
            .lock()
            .query_row(
                "SELECT blake3, size_bytes, mtime, chunk_count FROM indexed_files WHERE scope = ?1 AND rel_path = ?2",
                params![scope, rel],
                |r| Ok(FileRow { blake3: r.get(0)?, size: r.get(1)?, mtime: r.get(2)?, chunk_count: r.get(3)? }),
            )
            .optional()?)
    }

    /// Every indexed file of a scope: (path, row). Used by the incremental scan to decide what changed.
    pub fn index_file_rows(&self, scope: &str) -> DbResult<Vec<(String, FileRow)>> {
        let c = self.lock();
        let mut st = c.prepare("SELECT rel_path, blake3, size_bytes, mtime, chunk_count FROM indexed_files WHERE scope = ?1")?;
        let rows = st
            .query_map([scope], |r| Ok((r.get::<_, String>(0)?, FileRow { blake3: r.get(1)?, size: r.get(2)?, mtime: r.get(3)?, chunk_count: r.get(4)? })))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Applies the ops in one transaction. Returns the number of chunks written.
    pub fn index_apply(&self, scope: &str, workspace_id: &str, ops: Vec<IndexOp>) -> DbResult<usize> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        let mut chunks = 0usize;
        for op in ops {
            match op {
                IndexOp::Replace { rel, meta, chunks: cs, path_title } => chunks += replace_file_tx(&tx, scope, workspace_id, &rel, &meta, &cs, path_title.as_deref())?,
                IndexOp::Touch { rel, size, mtime } => {
                    tx.execute("UPDATE indexed_files SET size_bytes = ?3, mtime = ?4 WHERE scope = ?1 AND rel_path = ?2", params![scope, rel, size, mtime])?;
                }
                IndexOp::Delete { rel } => {
                    delete_file_tx(&tx, scope, &rel)?;
                }
                IndexOp::DeleteDir { rel } => {
                    delete_prefix_tx(&tx, scope, &rel)?;
                }
            }
        }
        tx.commit()?;
        Ok(chunks)
    }

    /// Removes every row of a scope (rebuild, worktree removal). FTS rows go with their chunks.
    pub fn index_purge_scope(&self, scope: &str) -> DbResult<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM code_fts WHERE rowid IN (SELECT id FROM file_chunks WHERE scope = ?1 AND kind != 'doc')", [scope])?;
        tx.execute("DELETE FROM memory_fts WHERE rowid IN (SELECT mem_rowid FROM file_chunks WHERE scope = ?1 AND mem_rowid IS NOT NULL)", [scope])?;
        tx.execute("DELETE FROM file_chunks WHERE scope = ?1", [scope])?;
        tx.execute("DELETE FROM indexed_files WHERE scope = ?1", [scope])?;
        tx.execute("DELETE FROM index_runs WHERE scope = ?1", [scope])?;
        tx.commit()?;
        Ok(())
    }

    pub fn index_totals(&self, scope: &str, workspace_id: &str) -> DbResult<IndexTotals> {
        let c = self.lock();
        let (files, bytes): (i64, i64) = c.query_row("SELECT count(*), coalesce(sum(size_bytes),0) FROM indexed_files WHERE scope = ?1", [scope], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let chunks: i64 = c.query_row("SELECT count(*) FROM file_chunks WHERE scope = ?1 AND kind != 'path'", [scope], |r| r.get(0))?;
        let mut st = c.prepare(
            "SELECT language, count(*), coalesce(sum(chunk_count),0) FROM indexed_files WHERE scope = ?1 GROUP BY language ORDER BY count(*) DESC, language",
        )?;
        let languages = st.query_map([scope], |r| Ok(LangCount { language: r.get(0)?, files: r.get(1)?, chunks: r.get(2)? }))?.collect::<Result<Vec<_>, _>>()?;
        let pins: i64 = c.query_row("SELECT count(*) FROM index_pins WHERE workspace_id = ?1", [workspace_id], |r| r.get(0))?;
        Ok(IndexTotals { files, chunks, bytes, languages, pins })
    }

    pub fn index_record_run(&self, scope: &str, workspace_id: &str, duration_ms: i64, status: &str, stats_json: &str, message: &str) -> DbResult<()> {
        self.lock().execute(
            "INSERT INTO index_runs (scope, workspace_id, finished_at, duration_ms, status, stats_json, message) VALUES (?1,?2,?3,?4,?5,?6,?7)
             ON CONFLICT(scope) DO UPDATE SET finished_at=excluded.finished_at, duration_ms=excluded.duration_ms, status=excluded.status,
                 stats_json=excluded.stats_json, message=excluded.message",
            params![scope, workspace_id, now_secs(), duration_ms, status, stats_json, message],
        )?;
        Ok(())
    }

    pub fn index_last_run(&self, scope: &str) -> DbResult<Option<RunRow>> {
        Ok(self
            .lock()
            .query_row("SELECT finished_at, duration_ms, status, stats_json, message FROM index_runs WHERE scope = ?1", [scope], |r| {
                Ok(RunRow { finished_at: r.get(0)?, duration_ms: r.get(1)?, status: r.get(2)?, stats_json: r.get(3)?, message: r.get(4)? })
            })
            .optional()?)
    }

    // ---- pins
    pub fn index_pin(&self, workspace_id: &str, rel: &str, symbol: &str) -> DbResult<()> {
        self.lock().execute("INSERT OR IGNORE INTO index_pins (workspace_id, rel_path, symbol, created_at) VALUES (?1,?2,?3,?4)", params![workspace_id, rel, symbol, now_secs()])?;
        Ok(())
    }

    pub fn index_unpin(&self, workspace_id: &str, rel: &str, symbol: &str) -> DbResult<()> {
        self.lock().execute("DELETE FROM index_pins WHERE workspace_id = ?1 AND rel_path = ?2 AND symbol = ?3", params![workspace_id, rel, symbol])?;
        Ok(())
    }

    pub fn index_pins(&self, workspace_id: &str) -> DbResult<Vec<(String, String)>> {
        let c = self.lock();
        let mut st = c.prepare("SELECT rel_path, symbol FROM index_pins WHERE workspace_id = ?1 ORDER BY rel_path, symbol")?;
        let rows = st.query_map([workspace_id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// A renamed file keeps its pins.
    pub fn index_move_pins(&self, workspace_id: &str, from: &str, to: &str) -> DbResult<usize> {
        let c = self.lock();
        c.execute("DELETE FROM index_pins WHERE workspace_id = ?1 AND rel_path = ?2 AND symbol IN (SELECT symbol FROM index_pins WHERE workspace_id = ?1 AND rel_path = ?3)", params![workspace_id, to, from])?;
        Ok(c.execute("UPDATE index_pins SET rel_path = ?3 WHERE workspace_id = ?1 AND rel_path = ?2", params![workspace_id, from, to])?)
    }

    // ---- workspace-level settings that belong to the indexer
    pub fn workspace_ignore_overrides(&self, workspace_id: &str) -> DbResult<(Vec<String>, Vec<String>)> {
        let json: Option<String> = self.lock().query_row("SELECT ignore_overrides_json FROM workspaces WHERE id = ?1", [workspace_id], |r| r.get(0)).optional()?;
        let v: serde_json::Value = json.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or(serde_json::Value::Null);
        let list = |k: &str| v.get(k).and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect()).unwrap_or_default();
        Ok((list("exclude"), list("include")))
    }

    pub fn set_workspace_ignore_overrides(&self, workspace_id: &str, exclude: &[String], include: &[String]) -> DbResult<()> {
        let json = serde_json::json!({"include": include, "exclude": exclude}).to_string();
        self.lock().execute("UPDATE workspaces SET ignore_overrides_json = ?2 WHERE id = ?1", params![workspace_id, json])?;
        Ok(())
    }

    pub fn workspace_stack_json(&self, workspace_id: &str) -> DbResult<String> {
        Ok(self.lock().query_row("SELECT stack_json FROM workspaces WHERE id = ?1", [workspace_id], |r| r.get(0)).optional()?.unwrap_or_else(|| "[]".into()))
    }

    pub fn set_workspace_stack_json(&self, workspace_id: &str, json: &str) -> DbResult<()> {
        self.lock().execute("UPDATE workspaces SET stack_json = ?2 WHERE id = ?1", params![workspace_id, json])?;
        Ok(())
    }
}
