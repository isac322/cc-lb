SET LOCAL lock_timeout = '1s';

ALTER TABLE upstream_spec_v1
    ADD COLUMN billing_identity_revision BIGINT NOT NULL DEFAULT 1,
    ADD COLUMN wif_auth_revision BIGINT NOT NULL DEFAULT 1;

-- The preceding identity history is unknowable. Reject observations from before the upgrade's current spec.
UPDATE upstream_spec_v1 SET billing_identity_revision = spec_revision WHERE spec_revision <> 1;

-- Credential writers advance the spec before touching the secret. Keep the fence
-- with stop invalidation, including when an older server writes during rollout.
CREATE OR REPLACE FUNCTION upstream_api_key_stop_v1_clear_on_secret_change()
RETURNS trigger
LANGUAGE plpgsql
AS $$
DECLARE
    target UUID;
BEGIN
    IF TG_OP = 'DELETE' THEN
        IF OLD.api_key_ciphertext IS NULL THEN
            RETURN NULL;
        END IF;
        target := OLD.upstream_id;
    ELSIF TG_OP = 'INSERT' THEN
        IF NEW.api_key_ciphertext IS NULL THEN
            RETURN NULL;
        END IF;
        target := NEW.upstream_id;
    ELSE
        IF OLD.api_key_ciphertext IS NOT DISTINCT FROM NEW.api_key_ciphertext THEN
            RETURN NULL;
        END IF;
        target := NEW.upstream_id;
    END IF;

    UPDATE upstream_spec_v1 SET billing_identity_revision = spec_revision
    WHERE id = target AND billing_identity_revision <> spec_revision;
    DELETE FROM upstream_api_key_stop_v1 WHERE upstream_id = target;
    RETURN NULL;
END;
$$;
