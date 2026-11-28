-- Conduit schema v5 (pre-Slice 5): the Reactive Card Engine. Cards are the persisted nodes of the Workbench
-- DAG; card_edges are the links drawn between them.

CREATE TABLE IF NOT EXISTS cards (
    id           TEXT PRIMARY KEY,
    session_id   TEXT NOT NULL,
    workspace_id TEXT,
    kind         TEXT NOT NULL,                 -- registry key, e.g. 'calendar.event', 'code.diff', 'tool.generic'
    title        TEXT NOT NULL,
    status       TEXT NOT NULL DEFAULT 'ready', -- 'running' | 'ready' | 'error'
    stale        INTEGER NOT NULL DEFAULT 0,
    rev          INTEGER NOT NULL DEFAULT 1,
    compact      INTEGER NOT NULL DEFAULT 0,
    origin       TEXT NOT NULL DEFAULT 'tool',  -- 'tool' | 'user'
    call_id      TEXT,
    run_id       TEXT,
    instance_id  TEXT,                          -- connector instance (Slice 5+), drives the coloured pill
    data_json    TEXT NOT NULL DEFAULT '{}',    -- convention: data.args = editable tool inputs, rest = outputs
    exports_json TEXT NOT NULL DEFAULT '[]',    -- [{pointer,value}] later tool calls may consume
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_cards_session ON cards(session_id);

CREATE TABLE IF NOT EXISTS card_edges (
    id            TEXT PRIMARY KEY,             -- '{from}>{to}'
    session_id    TEXT NOT NULL,
    from_card     TEXT NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
    to_card       TEXT NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
    relation      TEXT NOT NULL DEFAULT 'feeds',
    bindings_json TEXT NOT NULL DEFAULT '[]',   -- [{from,to}] JSON pointers kept in sync
    created_at    INTEGER NOT NULL,
    CHECK (from_card <> to_card)
);
CREATE INDEX IF NOT EXISTS idx_card_edges_from ON card_edges(from_card);
CREATE INDEX IF NOT EXISTS idx_card_edges_to ON card_edges(to_card);
CREATE INDEX IF NOT EXISTS idx_card_edges_session ON card_edges(session_id);
