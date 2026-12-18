ALTER TABLE upstream_api_key_details_v1 ADD COLUMN wif_principal_json TEXT;

CREATE TABLE upstream_api_usage_v1_new (
    upstream_id TEXT NOT NULL REFERENCES upstream_spec_v1(id) ON DELETE CASCADE,
    attribution TEXT NOT NULL CHECK (attribution IN ('api_key','workspace','service_account')),
    subject_id TEXT NOT NULL,
    bucket_width_secs INTEGER NOT NULL CHECK (bucket_width_secs IN (3600, 86400)),
    bucket_start_unix_secs INTEGER NOT NULL CHECK (bucket_start_unix_secs >= 0),
    model TEXT NOT NULL,              -- '' when the provider reports no model
    uncached_input_tokens INTEGER NOT NULL DEFAULT 0 CHECK (uncached_input_tokens >= 0),
    cache_creation_5m_input_tokens INTEGER NOT NULL DEFAULT 0 CHECK (cache_creation_5m_input_tokens >= 0),
    cache_creation_1h_input_tokens INTEGER NOT NULL DEFAULT 0 CHECK (cache_creation_1h_input_tokens >= 0),
    cache_read_input_tokens INTEGER NOT NULL DEFAULT 0 CHECK (cache_read_input_tokens >= 0),
    output_tokens INTEGER NOT NULL DEFAULT 0 CHECK (output_tokens >= 0),
    list_cost_micros INTEGER NOT NULL DEFAULT 0 CHECK (list_cost_micros >= 0),
    observed_at_unix_secs INTEGER NOT NULL CHECK (observed_at_unix_secs >= 0),
    PRIMARY KEY (upstream_id, attribution, subject_id, bucket_width_secs, bucket_start_unix_secs, model)
);
INSERT INTO upstream_api_usage_v1_new SELECT * FROM upstream_api_usage_v1;
DROP TABLE upstream_api_usage_v1;
ALTER TABLE upstream_api_usage_v1_new RENAME TO upstream_api_usage_v1;
CREATE INDEX upstream_api_usage_v1_bucket_start_idx ON upstream_api_usage_v1 (bucket_start_unix_secs);
