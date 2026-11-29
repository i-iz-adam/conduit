-- Conduit schema v7 (Slice 6): the issue-to-PR loop and indexed GitHub issues.
--
-- issue_runs: ONE row per (workspace, issue). That uniqueness is the idempotency guarantee: assigning the same issue twice,
-- polling it again after a restart, or resuming an interrupted run always finds the same row, the same worktree, the same
-- branch, and (once opened) the same pull request.
CREATE TABLE IF NOT EXISTS issue_runs (
    id            TEXT    PRIMARY KEY,
    workspace_id  TEXT    NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    issue_number  INTEGER NOT NULL,
    instance_id   TEXT,                                  -- connector instance the run uses (never a secret)
    trigger_kind  TEXT    NOT NULL DEFAULT 'manual',     -- manual | label | review
    phase         TEXT    NOT NULL DEFAULT 'queued',     -- see pipeline::Phase
    detail        TEXT    NOT NULL DEFAULT '',           -- one human line about the phase
    title         TEXT    NOT NULL DEFAULT '',
    branch        TEXT    NOT NULL DEFAULT '',
    worktree_id   TEXT,
    head_sha      TEXT    NOT NULL DEFAULT '',           -- last commit that was pushed
    pr_number     INTEGER,
    pr_url        TEXT    NOT NULL DEFAULT '',
    attempts      INTEGER NOT NULL DEFAULT 0,            -- verification runs so far
    turns         INTEGER NOT NULL DEFAULT 0,            -- agent turns so far
    rounds        INTEGER NOT NULL DEFAULT 0,            -- "Address Review Comments" rounds
    log_json      TEXT    NOT NULL DEFAULT '[]',
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_issue_runs_ws_issue ON issue_runs(workspace_id, issue_number);
CREATE INDEX IF NOT EXISTS idx_issue_runs_pr ON issue_runs(workspace_id, pr_number);

-- issue_meta: what we know about an indexed issue next to its memory_fts row (bucket 'issue', source_ref 'issue:<n>').
CREATE TABLE IF NOT EXISTS issue_meta (
    workspace_id TEXT    NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    number       INTEGER NOT NULL,
    instance_id  TEXT    NOT NULL DEFAULT '',
    title        TEXT    NOT NULL DEFAULT '',
    state        TEXT    NOT NULL DEFAULT 'open',
    labels_json  TEXT    NOT NULL DEFAULT '[]',
    author       TEXT    NOT NULL DEFAULT '',
    url          TEXT    NOT NULL DEFAULT '',
    updated_at   TEXT    NOT NULL DEFAULT '',            -- GitHub's timestamp, used to skip unchanged issues on sync
    updated_ts   INTEGER NOT NULL DEFAULT 0,             -- the same, as unix seconds, for the recency decay
    indexed_at   INTEGER NOT NULL,
    pinned       INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (workspace_id, number)
);
