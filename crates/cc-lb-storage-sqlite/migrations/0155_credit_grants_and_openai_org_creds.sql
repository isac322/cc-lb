CREATE TABLE upstream_credit_grants_v1 (
    upstream_id TEXT PRIMARY KEY REFERENCES upstream_spec_v1(id) ON DELETE CASCADE,
    total_amount_usd_micros INTEGER NOT NULL CHECK (total_amount_usd_micros > 0),
    baseline_spent_usd_micros INTEGER NOT NULL DEFAULT 0 CHECK (baseline_spent_usd_micros >= 0),
    tracking_start_unix_secs INTEGER NOT NULL CHECK (tracking_start_unix_secs >= 0),
    expires_at_unix_secs INTEGER CHECK (expires_at_unix_secs IS NULL OR expires_at_unix_secs >= 0),
    label TEXT,
    updated_at_unix_secs INTEGER NOT NULL CHECK (updated_at_unix_secs >= 0)
);

CREATE TABLE openai_org_reporting_credentials_v1 (
    organization_id TEXT PRIMARY KEY,
    label TEXT,
    encrypted_secret_ciphertext BLOB NOT NULL,
    redacted_hint TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('configured', 'denied', 'unavailable', 'failed')),
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    created_at_unix_secs INTEGER NOT NULL CHECK (created_at_unix_secs >= 0),
    updated_at_unix_secs INTEGER NOT NULL CHECK (updated_at_unix_secs >= 0),
    poll_claim_lease_until_unix_secs INTEGER
);

ALTER TABLE upstream_api_key_details_v1 ADD COLUMN openai_org_id TEXT;
