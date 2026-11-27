-- Conduit schema v3 (Slice 3): worktrees, and verification as argv lists instead of a shell string.

-- The old `verify_cmd` default was "cargo check && cargo test && ..." (a shell string). Conduit never runs a
-- shell, so it is dropped; verification now lives in `verify_json` ({"steps":[{argv...}],"maxRetries":3}).
-- An empty `steps` list means "auto-detect from the project layout".
ALTER TABLE workspaces DROP COLUMN verify_cmd;
ALTER TABLE workspaces ADD COLUMN verify_json TEXT NOT NULL DEFAULT '{}';

CREATE TABLE IF NOT EXISTS worktrees (
    id            TEXT PRIMARY KEY,
    workspace_id  TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    issue_number  INTEGER NOT NULL,
    branch        TEXT NOT NULL,
    path          TEXT NOT NULL UNIQUE,
    base_branch   TEXT NOT NULL,
    base_sha      TEXT NOT NULL,
    created_at    INTEGER NOT NULL,
    UNIQUE (workspace_id, issue_number)
);
