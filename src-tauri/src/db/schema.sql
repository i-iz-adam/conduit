-- Conduit schema v1 (applied once via PRAGMA user_version in db/mod.rs).
-- Connection pragmas (WAL, foreign_keys, busy_timeout) are set in Rust, not here.

CREATE TABLE IF NOT EXISTS kv (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- ---------------------------------------------------------------- workspaces
CREATE TABLE IF NOT EXISTS workspaces (
    id                    TEXT PRIMARY KEY,
    name                  TEXT NOT NULL,
    root_path             TEXT NOT NULL UNIQUE,
    default_branch        TEXT NOT NULL DEFAULT 'main',
    is_self_dev           INTEGER NOT NULL DEFAULT 0,
    verify_cmd            TEXT NOT NULL DEFAULT 'cargo check && cargo test && pnpm typecheck && pnpm build',
    stack_json            TEXT NOT NULL DEFAULT '[]',                              -- detected stacks, e.g. ["rust","ts"]
    ignore_overrides_json TEXT NOT NULL DEFAULT '{"include":[],"exclude":[]}',     -- workspace-level ignore overrides
    last_opened_at        INTEGER NOT NULL,
    created_at            INTEGER NOT NULL
);

-- ---------------------------------------------------------------- connectors (multi-instance from day one)
CREATE TABLE IF NOT EXISTS connector_instances (
    id             TEXT PRIMARY KEY,
    connector_type TEXT NOT NULL,                   -- 'gmail' | 'discord' | 'github' | 'gcal' | 'mcp'
    alias          TEXT NOT NULL,                   -- 'work', 'personal', 'games', 'devops' -> @gmail:work
    color_tag      TEXT NOT NULL DEFAULT 'indigo',  -- indigo | emerald | amber | rose | cyan | violet
    auth_method    TEXT NOT NULL,                   -- 'oauth2_pkce' | 'bot_token' | 'pat' | 'mcp_stdio'
    keyring_key    TEXT NOT NULL,                   -- reference into the OS keyring, never a raw secret
    config_json    TEXT NOT NULL DEFAULT '{}',
    status         TEXT NOT NULL DEFAULT 'disconnected',
    created_at     INTEGER NOT NULL,
    UNIQUE (connector_type, alias)
);

CREATE TABLE IF NOT EXISTS workspace_connector_bindings (
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    instance_id  TEXT NOT NULL REFERENCES connector_instances(id) ON DELETE CASCADE,
    is_default   INTEGER NOT NULL DEFAULT 0,
    enabled      INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (workspace_id, instance_id)
);

-- ---------------------------------------------------------------- providers + quotas
CREATE TABLE IF NOT EXISTS provider_accounts (
    id          TEXT PRIMARY KEY,
    kind        TEXT NOT NULL,                      -- 'gemini' | 'anthropic' | 'openai' | 'ollama' | 'openai_compat'
    label       TEXT NOT NULL,
    tier        TEXT NOT NULL,                      -- 'free' | 'subscription' | 'local' | 'paid'
    keyring_key TEXT,                               -- NULL for local providers
    base_url    TEXT,                               -- required for ollama / openai_compat
    is_custom   INTEGER NOT NULL DEFAULT 0,
    enabled     INTEGER NOT NULL DEFAULT 1,
    created_at  INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS model_quotas (
    id                TEXT PRIMARY KEY,
    account_id        TEXT NOT NULL REFERENCES provider_accounts(id) ON DELETE CASCADE,
    model_id          TEXT NOT NULL,
    display_name      TEXT NOT NULL,
    window_type       TEXT NOT NULL,                -- 'rpm' | 'rpd' | 'tpm' | '5h_window' | 'unlimited'
    used_count        INTEGER NOT NULL DEFAULT 0,
    limit_count       INTEGER NOT NULL DEFAULT 0,   -- 0 with 'unlimited'
    reset_at          INTEGER,
    cooldown_until    INTEGER,                      -- set on 429
    safety_cap_pct    INTEGER NOT NULL DEFAULT 90,
    capabilities_json TEXT NOT NULL DEFAULT '{"tools":true,"vision":false,"context":128000}',
    roles_json        TEXT NOT NULL DEFAULT '["fast"]',   -- subset of fast | coding | reasoning
    priority          INTEGER NOT NULL DEFAULT 100,       -- lower = preferred
    UNIQUE (account_id, model_id)
);

-- ---------------------------------------------------------------- memory (zero embeddings)
-- Natural language: chats, emails, issues, notes, facts.
CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(
    workspace_id UNINDEXED,
    bucket       UNINDEXED,                         -- 'chat' | 'email' | 'issue' | 'fact' | 'note'
    source_ref   UNINDEXED,
    instance_id  UNINDEXED,
    title,
    content,
    tokenize = 'porter unicode61'
);

-- Code: trigram tokenizer gives exact substring matching on symbols and paths.
CREATE VIRTUAL TABLE IF NOT EXISTS code_fts USING fts5(
    workspace_id UNINDEXED,
    source_ref   UNINDEXED,                         -- workspace-relative path
    path,
    content,
    tokenize = 'trigram'
);

-- Incremental indexing state (blake3 per file).
CREATE TABLE IF NOT EXISTS indexed_files (
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    rel_path     TEXT NOT NULL,
    blake3       TEXT NOT NULL,
    size_bytes   INTEGER NOT NULL,
    mtime        INTEGER NOT NULL,
    indexed_at   INTEGER NOT NULL,
    PRIMARY KEY (workspace_id, rel_path)
);

CREATE TABLE IF NOT EXISTS entity_edges (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    source_entity TEXT NOT NULL,                    -- 'person:sarah@acme.io'
    target_entity TEXT NOT NULL,                    -- 'github:issue:42'
    relation     TEXT NOT NULL,                     -- 'mentioned_in' | 'fixes' | 'linked_to'
    updated_at   INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_edges_src ON entity_edges(workspace_id, source_entity);
CREATE INDEX IF NOT EXISTS idx_edges_dst ON entity_edges(workspace_id, target_entity);

CREATE TABLE IF NOT EXISTS audit_log (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    ts           INTEGER NOT NULL,
    workspace_id TEXT,
    actor        TEXT NOT NULL,
    action       TEXT NOT NULL,
    status       TEXT NOT NULL                      -- 'ALLOWED' | 'APPROVED' | 'DENIED' | 'FAILOVER'
);
