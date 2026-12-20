ALTER TABLE upstream_spec_v1 ADD COLUMN billing_identity_revision BIGINT NOT NULL DEFAULT 1;
ALTER TABLE upstream_spec_v1 ADD COLUMN wif_auth_revision BIGINT NOT NULL DEFAULT 1;

-- The preceding identity history is unknowable. Reject observations from before the upgrade's current spec.
UPDATE upstream_spec_v1 SET billing_identity_revision = spec_revision WHERE spec_revision <> 1;

-- Credential writers advance the spec before touching the secret. Keep the fence
-- with stop invalidation, including when an older server writes during rollout.
DROP TRIGGER upstream_api_key_stop_v1_clear_on_secret_insert;
CREATE TRIGGER upstream_api_key_stop_v1_clear_on_secret_insert
AFTER INSERT ON upstream_api_key_secret_v1
WHEN NEW.api_key_ciphertext IS NOT NULL
BEGIN
    UPDATE upstream_spec_v1 SET billing_identity_revision = spec_revision
    WHERE id = NEW.upstream_id AND billing_identity_revision <> spec_revision;
    DELETE FROM upstream_api_key_stop_v1 WHERE upstream_id = NEW.upstream_id;
END;

DROP TRIGGER upstream_api_key_stop_v1_clear_on_secret_update;
CREATE TRIGGER upstream_api_key_stop_v1_clear_on_secret_update
AFTER UPDATE OF api_key_ciphertext ON upstream_api_key_secret_v1
WHEN OLD.api_key_ciphertext IS NOT NEW.api_key_ciphertext
BEGIN
    UPDATE upstream_spec_v1 SET billing_identity_revision = spec_revision
    WHERE id = NEW.upstream_id AND billing_identity_revision <> spec_revision;
    DELETE FROM upstream_api_key_stop_v1 WHERE upstream_id = NEW.upstream_id;
END;

DROP TRIGGER upstream_api_key_stop_v1_clear_on_secret_delete;
CREATE TRIGGER upstream_api_key_stop_v1_clear_on_secret_delete
AFTER DELETE ON upstream_api_key_secret_v1
WHEN OLD.api_key_ciphertext IS NOT NULL
BEGIN
    UPDATE upstream_spec_v1 SET billing_identity_revision = spec_revision
    WHERE id = OLD.upstream_id AND billing_identity_revision <> spec_revision;
    DELETE FROM upstream_api_key_stop_v1 WHERE upstream_id = OLD.upstream_id;
END;
