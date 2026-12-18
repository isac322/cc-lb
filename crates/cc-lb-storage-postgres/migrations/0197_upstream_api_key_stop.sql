SET LOCAL lock_timeout = '1s';

CREATE TABLE IF NOT EXISTS upstream_api_key_stop_v1 (
    upstream_id UUID PRIMARY KEY REFERENCES upstream_spec_v1(id) ON DELETE CASCADE,
    reason TEXT NOT NULL CHECK (reason IN ('billing', 'invalid')),
    model TEXT NOT NULL,
    generation UUID NOT NULL,
    failures INTEGER NOT NULL DEFAULT 0 CHECK (failures >= 0),
    next_probe_at TIMESTAMPTZ,
    probe_token UUID,
    probe_lease_until TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    CHECK (reason = 'billing' OR (next_probe_at IS NULL AND probe_token IS NULL))
);

CREATE INDEX IF NOT EXISTS upstream_api_key_stop_v1_due_idx
    ON upstream_api_key_stop_v1 (next_probe_at)
    WHERE reason = 'billing';

-- A replaced or removed API-key secret is a different credential: its stop no longer applies.
CREATE OR REPLACE FUNCTION upstream_api_key_stop_v1_clear_on_secret_change()
RETURNS trigger
LANGUAGE plpgsql
AS $$
DECLARE
    target UUID;
BEGIN
    IF TG_OP = 'DELETE' THEN
        target := OLD.upstream_id;
    ELSIF TG_OP = 'UPDATE' AND OLD.api_key_ciphertext IS NOT DISTINCT FROM NEW.api_key_ciphertext THEN
        RETURN NULL;
    ELSE
        target := NEW.upstream_id;
    END IF;
    DELETE FROM upstream_api_key_stop_v1 WHERE upstream_id = target;
    RETURN NULL;
END;
$$;

DROP TRIGGER IF EXISTS upstream_api_key_stop_v1_clear_on_secret_change ON upstream_api_key_secret_v1;
CREATE TRIGGER upstream_api_key_stop_v1_clear_on_secret_change
AFTER INSERT OR UPDATE OF api_key_ciphertext OR DELETE ON upstream_api_key_secret_v1
FOR EACH ROW
EXECUTE FUNCTION upstream_api_key_stop_v1_clear_on_secret_change();

-- Announce every change to the routing-relevant stop set inside the writing transaction, so
-- replicas are notified exactly when the change commits. Probe rescheduling and lease updates
-- keep the reason and generation and stay silent.
CREATE OR REPLACE FUNCTION upstream_api_key_stop_v1_notify_change()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    IF TG_OP = 'UPDATE'
       AND OLD.reason = NEW.reason
       AND OLD.generation = NEW.generation THEN
        RETURN NULL;
    END IF;
    PERFORM pg_notify('cclb_upstream_health_changed', 'api_key_stop');
    RETURN NULL;
END;
$$;

DROP TRIGGER IF EXISTS upstream_api_key_stop_v1_notify_change ON upstream_api_key_stop_v1;
CREATE TRIGGER upstream_api_key_stop_v1_notify_change
AFTER INSERT OR UPDATE OF reason, generation OR DELETE ON upstream_api_key_stop_v1
FOR EACH ROW
EXECUTE FUNCTION upstream_api_key_stop_v1_notify_change();
