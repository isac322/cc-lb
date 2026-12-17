CREATE TABLE IF NOT EXISTS upstream_api_key_stop_v1 (
    upstream_id TEXT PRIMARY KEY REFERENCES upstream_spec_v1(id) ON DELETE CASCADE,
    reason TEXT NOT NULL CHECK (reason IN ('billing', 'invalid')),
    model TEXT NOT NULL,
    generation TEXT NOT NULL,
    failures INTEGER NOT NULL DEFAULT 0 CHECK (failures >= 0),
    next_probe_at_ms INTEGER,
    probe_token TEXT,
    probe_lease_until_ms INTEGER,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    CHECK (reason = 'billing' OR (next_probe_at_ms IS NULL AND probe_token IS NULL))
);

CREATE INDEX IF NOT EXISTS upstream_api_key_stop_v1_due_idx
    ON upstream_api_key_stop_v1 (next_probe_at_ms)
    WHERE reason = 'billing';

-- A replaced or removed API-key secret is a different credential: its stop no longer applies.
CREATE TRIGGER IF NOT EXISTS upstream_api_key_stop_v1_clear_on_secret_insert
AFTER INSERT ON upstream_api_key_secret_v1
BEGIN
    DELETE FROM upstream_api_key_stop_v1 WHERE upstream_id = NEW.upstream_id;
END;

CREATE TRIGGER IF NOT EXISTS upstream_api_key_stop_v1_clear_on_secret_update
AFTER UPDATE OF api_key_ciphertext ON upstream_api_key_secret_v1
WHEN OLD.api_key_ciphertext IS NOT NEW.api_key_ciphertext
BEGIN
    DELETE FROM upstream_api_key_stop_v1 WHERE upstream_id = NEW.upstream_id;
END;

CREATE TRIGGER IF NOT EXISTS upstream_api_key_stop_v1_clear_on_secret_delete
AFTER DELETE ON upstream_api_key_secret_v1
BEGIN
    DELETE FROM upstream_api_key_stop_v1 WHERE upstream_id = OLD.upstream_id;
END;
