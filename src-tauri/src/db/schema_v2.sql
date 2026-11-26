-- Conduit schema v2 (Slice 2): provider router, quota tracker, seed bookkeeping.

ALTER TABLE provider_accounts ADD COLUMN seed_id TEXT;
ALTER TABLE provider_accounts ADD COLUMN notes   TEXT NOT NULL DEFAULT '';
CREATE UNIQUE INDEX IF NOT EXISTS idx_provider_seed ON provider_accounts(seed_id) WHERE seed_id IS NOT NULL;

-- Primary window = (window_type, used_count, limit_count, reset_at, window_start).
-- Optional secondary per-minute limits live beside it; their counters are rolled lazily.
ALTER TABLE model_quotas ADD COLUMN enabled         INTEGER NOT NULL DEFAULT 1;
ALTER TABLE model_quotas ADD COLUMN window_start    INTEGER;
ALTER TABLE model_quotas ADD COLUMN rpm_limit       INTEGER NOT NULL DEFAULT 0;
ALTER TABLE model_quotas ADD COLUMN tpm_limit       INTEGER NOT NULL DEFAULT 0;
ALTER TABLE model_quotas ADD COLUMN minute_start    INTEGER;
ALTER TABLE model_quotas ADD COLUMN minute_requests INTEGER NOT NULL DEFAULT 0;
ALTER TABLE model_quotas ADD COLUMN minute_tokens   INTEGER NOT NULL DEFAULT 0;
ALTER TABLE model_quotas ADD COLUMN quality         INTEGER NOT NULL DEFAULT 50;   -- Quality-First ranking, 0-100
ALTER TABLE model_quotas ADD COLUMN verified        INTEGER NOT NULL DEFAULT 0;    -- 1 = limits confirmed against an official source
ALTER TABLE model_quotas ADD COLUMN source_note     TEXT NOT NULL DEFAULT '';

-- Slice 1 seeded a model id that is not a real Ollama model and a Gemini id Google is retiring.
UPDATE provider_accounts SET seed_id = 'gemini-free'  WHERE kind = 'gemini' AND label = 'Gemini Free'   AND is_custom = 0;
UPDATE provider_accounts SET seed_id = 'ollama-local' WHERE kind = 'ollama' AND label = 'Local Ollama' AND is_custom = 0;
DELETE FROM model_quotas WHERE model_id IN ('gemini-2.5-flash', 'auto-local') AND used_count = 0;
