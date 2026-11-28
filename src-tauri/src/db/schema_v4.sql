-- Conduit schema v4 (Slice 4): code indexer.
--
-- Scope keys: the main tree of a workspace is indexed under its workspace id; a git worktree is indexed under
-- `wt:<worktree id>` (an independent index, so the agent never sees stale main-tree content). The FTS tables keep
-- their `workspace_id` column and store the scope key there.

-- Slice 1/3 code_fts was only exercised by a demo method; rows are not recoverable into chunks, so flag a rebuild
-- for databases that had any, then recreate the table with a symbol column.
INSERT OR REPLACE INTO kv(key, value) SELECT 'index.needs_rebuild', '1' WHERE EXISTS (SELECT 1 FROM code_fts);
DROP TABLE IF EXISTS code_fts;
CREATE VIRTUAL TABLE code_fts USING fts5(
    workspace_id UNINDEXED,                 -- scope key
    source_ref   UNINDEXED,                 -- workspace-relative path
    path,
    symbol,                                 -- every symbol name in the chunk
    content,
    tokenize = 'trigram'
);

-- Slice 1 created this and nothing ever wrote to it; recreated scope-aware.
DROP TABLE IF EXISTS indexed_files;
CREATE TABLE indexed_files (
    scope        TEXT NOT NULL,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    rel_path     TEXT NOT NULL,
    blake3       TEXT NOT NULL,
    size_bytes   INTEGER NOT NULL,
    mtime        INTEGER NOT NULL,          -- unix milliseconds
    indexed_at   INTEGER NOT NULL,
    language     TEXT NOT NULL DEFAULT '',
    kind         TEXT NOT NULL DEFAULT 'code',   -- 'code' | 'doc'
    chunk_count  INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (scope, rel_path)
);
CREATE INDEX idx_indexed_files_ws ON indexed_files(workspace_id);

-- One row per chunk. A code chunk's code_fts rowid IS file_chunks.id; a doc chunk lives in memory_fts
-- (bucket 'doc') and file_chunks.mem_rowid points at it; a doc file also gets one 'path' row in code_fts so its
-- path and headings are searchable by substring.
CREATE TABLE file_chunks (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    scope        TEXT NOT NULL,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    rel_path     TEXT NOT NULL,
    ordinal      INTEGER NOT NULL,
    kind         TEXT NOT NULL,             -- 'code' | 'doc' | 'path'
    language     TEXT NOT NULL,
    symbol       TEXT NOT NULL DEFAULT '',
    start_line   INTEGER NOT NULL,
    end_line     INTEGER NOT NULL,
    mem_rowid    INTEGER
);
CREATE INDEX idx_file_chunks_file ON file_chunks(scope, rel_path);
CREATE INDEX idx_file_chunks_ws ON file_chunks(workspace_id);

-- Pins survive re-indexing: they are keyed by path and symbol title ('' = the whole file).
CREATE TABLE index_pins (
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    rel_path     TEXT NOT NULL,
    symbol       TEXT NOT NULL DEFAULT '',
    created_at   INTEGER NOT NULL,
    PRIMARY KEY (workspace_id, rel_path, symbol)
);

-- Last run per scope, for the status card.
CREATE TABLE index_runs (
    scope         TEXT PRIMARY KEY,
    workspace_id  TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    finished_at   INTEGER NOT NULL,
    duration_ms   INTEGER NOT NULL,
    status        TEXT NOT NULL,            -- 'done' | 'cancelled' | 'error'
    stats_json    TEXT NOT NULL DEFAULT '{}',
    message       TEXT NOT NULL DEFAULT ''
);
