-- Conduit schema v6 (Slice 5): connector instances carry a label, the identity they authenticated as and their last
-- health result (never a secret: tokens live only in the OS keyring), and a workspace knows which GitHub repo it is.

ALTER TABLE connector_instances ADD COLUMN label           TEXT    NOT NULL DEFAULT '';
ALTER TABLE connector_instances ADD COLUMN identity        TEXT    NOT NULL DEFAULT '';   -- e.g. the GitHub login, from the last check
ALTER TABLE connector_instances ADD COLUMN health_json     TEXT    NOT NULL DEFAULT '{}'; -- scopes, rate limit, token expiry
ALTER TABLE connector_instances ADD COLUMN last_checked_at INTEGER;
ALTER TABLE connector_instances ADD COLUMN last_error      TEXT    NOT NULL DEFAULT '';
UPDATE connector_instances SET label = alias WHERE label = '';

-- "owner/name". Detected from `git remote get-url origin` when empty; `github_repo_manual = 1` means the person typed
-- it, so detection never overwrites it.
ALTER TABLE workspaces ADD COLUMN github_repo        TEXT    NOT NULL DEFAULT '';
ALTER TABLE workspaces ADD COLUMN github_repo_manual INTEGER NOT NULL DEFAULT 0;
