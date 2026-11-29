-- Conduit schema v8: live model catalog (Slice 7).
--
-- model_catalog caches what each provider's own "list models" endpoint returned, so the picker never depends on a
-- hard-coded list and survives restarts without a network round trip. model_catalog_state remembers when each account
-- was last fetched successfully (the cache TTL) and the last error, so a failing provider is visible instead of silent.
--
-- model_quotas keeps meaning "models the router may use": two columns are added.
--   available: 0 once a live fetch no longer lists the model (retired upstream); such rows leave Auto until it returns.
--   manual:    1 for rows the person typed in or pinned by id; a provider's partial listing never marks those unavailable.
CREATE TABLE IF NOT EXISTS model_catalog (
    account_id   TEXT    NOT NULL REFERENCES provider_accounts(id) ON DELETE CASCADE,
    model_id     TEXT    NOT NULL,
    display_name TEXT    NOT NULL,
    context      INTEGER NOT NULL DEFAULT 0,          -- 0 = the provider did not say
    tools        INTEGER,                             -- NULL = unknown
    vision       INTEGER,
    free         INTEGER,                             -- NULL = the provider does not publish prices
    chat         INTEGER NOT NULL DEFAULT 1,          -- 0 = embedding / speech / image model: listed, never routed
    quality      INTEGER NOT NULL DEFAULT 50,
    roles_json   TEXT    NOT NULL DEFAULT '[]',
    fetched_at   INTEGER NOT NULL,
    PRIMARY KEY (account_id, model_id)
);

CREATE TABLE IF NOT EXISTS model_catalog_state (
    account_id   TEXT    PRIMARY KEY REFERENCES provider_accounts(id) ON DELETE CASCADE,
    fetched_at   INTEGER NOT NULL DEFAULT 0,          -- last SUCCESSFUL fetch
    attempted_at INTEGER NOT NULL DEFAULT 0,
    model_count  INTEGER NOT NULL DEFAULT 0,
    error        TEXT    NOT NULL DEFAULT ''
);

ALTER TABLE model_quotas ADD COLUMN available INTEGER NOT NULL DEFAULT 1;
ALTER TABLE model_quotas ADD COLUMN manual    INTEGER NOT NULL DEFAULT 0;
UPDATE model_quotas SET manual = 1 WHERE source_note = 'Entered by you.';
