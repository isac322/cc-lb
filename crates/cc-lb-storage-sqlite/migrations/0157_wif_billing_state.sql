ALTER TABLE upstream_api_key_stop_v1 ADD COLUMN billing_kind TEXT CHECK (
    billing_kind IS NULL OR (reason = 'billing' AND billing_kind IN (
        'billing_error', 'credits_exhausted', 'spend_limit', 'tier_spend_cap',
        'openai_credit_balance_exhausted', 'openai_organization_spend_limit_exceeded',
        'openai_project_spend_limit_exceeded', 'openai_organization_usage_limit_exceeded',
        'openai_api_key_spend_limit_exceeded', 'openai_insufficient_quota',
        'gemini_payment_required', 'gemini_failed_precondition', 'gemini_billing_disabled',
        'xai_spending_limit', 'xai_zero_rpm'
    ))
);
ALTER TABLE upstream_api_key_stop_v1 ADD COLUMN last_probe_at_ms INTEGER;

CREATE TABLE upstream_wif_billing_history_v1 (
    upstream_id TEXT PRIMARY KEY REFERENCES upstream_spec_v1(id) ON DELETE CASCADE,
    backfill_identity_revision INTEGER,
    ignore_through_unix_secs INTEGER NOT NULL DEFAULT 0
);

-- Only upstreams that existed at migration time and lack a persisted stop are candidates.
INSERT INTO upstream_wif_billing_history_v1 (upstream_id, backfill_identity_revision)
SELECT spec.id, spec.billing_identity_revision
  FROM upstream_spec_v1 spec
 WHERE spec.credential_mode = 'wif' AND spec.deleted_at IS NULL
   AND NOT EXISTS (SELECT 1 FROM upstream_api_key_stop_v1 stop WHERE stop.upstream_id = spec.id);

-- Never replay a migration snapshot or display outcomes from a previous billing identity.
CREATE TRIGGER upstream_wif_billing_history_v1_on_identity_change
AFTER UPDATE OF billing_identity_revision ON upstream_spec_v1
WHEN OLD.billing_identity_revision <> NEW.billing_identity_revision
    AND (OLD.credential_mode = 'wif' OR NEW.credential_mode = 'wif')
BEGIN
    INSERT INTO upstream_wif_billing_history_v1 (upstream_id, ignore_through_unix_secs)
    VALUES (NEW.id, NEW.updated_at)
    ON CONFLICT(upstream_id) DO UPDATE SET
        backfill_identity_revision = NULL,
        ignore_through_unix_secs = MAX(ignore_through_unix_secs, excluded.ignore_through_unix_secs);
END;
