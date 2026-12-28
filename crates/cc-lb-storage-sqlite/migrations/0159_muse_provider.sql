-- no-transaction
-- Adds the Muse provider. SQLite cannot alter a CHECK, so every table that lists
-- provider values is rebuilt. Foreign keys stay off while upstream_spec_v1 is
-- replaced, otherwise dropping it would cascade into its children.
PRAGMA foreign_keys = OFF;

BEGIN IMMEDIATE;

CREATE TEMP TABLE muse_rebuild_before AS
SELECT
    (SELECT COUNT(*) FROM upstream_spec_v1) AS upstream_spec_v1_rows,
    (SELECT COUNT(*) FROM upstream_affinity_v1) AS upstream_affinity_v1_rows,
    (SELECT COUNT(*) FROM upstream_api_key_details_v1) AS upstream_api_key_details_v1_rows,
    (SELECT COUNT(*) FROM upstream_api_key_secret_v1) AS upstream_api_key_secret_v1_rows,
    (SELECT COUNT(*) FROM upstream_api_key_stop_v1) AS upstream_api_key_stop_v1_rows,
    (SELECT COUNT(*) FROM upstream_api_usage_v1) AS upstream_api_usage_v1_rows,
    (SELECT COUNT(*) FROM upstream_credit_grants_v1) AS upstream_credit_grants_v1_rows,
    (SELECT COUNT(*) FROM upstream_links_v1) AS upstream_links_v1_rows,
    (SELECT COUNT(*) FROM upstream_oauth_token_v1) AS upstream_oauth_token_v1_rows,
    (SELECT COUNT(*) FROM upstream_status_v1) AS upstream_status_v1_rows,
    (SELECT COUNT(*) FROM upstream_wif_billing_history_v1) AS upstream_wif_billing_history_v1_rows,
    (SELECT COUNT(*) FROM upstream_wif_config_v1) AS upstream_wif_config_v1_rows,
    (SELECT COUNT(*) FROM upstream_wif_recheck_v1) AS upstream_wif_recheck_v1_rows,
    (SELECT COUNT(*) FROM warmup_attempts_v1) AS warmup_attempts_v1_rows;

CREATE TEMP TABLE muse_rebuild_guard (ok INTEGER NOT NULL CHECK (ok = 1));

-- Renaming a table fails while a trigger names a table that does not exist.
DROP TRIGGER upstream_api_key_stop_v1_clear_on_secret_insert;
DROP TRIGGER upstream_api_key_stop_v1_clear_on_secret_update;
DROP TRIGGER upstream_api_key_stop_v1_clear_on_secret_delete;

CREATE TABLE upstream_spec_v1_muse (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('anthropic_api_key','anthropic_oauth','openai_api_key','openai_oauth','gemini_api_key','gemini_oauth','vertex_api_key','vertex_credential','xai_api_key','xai_oauth','muse_api_key','muse_oauth')),
    credential_mode TEXT NOT NULL DEFAULT 'stored_secret' CHECK (credential_mode IN ('stored_secret','oauth','wif')),
    base_url TEXT,
    enabled INTEGER NOT NULL DEFAULT 1,
    warmup_enabled INTEGER NOT NULL DEFAULT 0,
    warmup_dialect_plugin TEXT,
    spec_revision INTEGER NOT NULL DEFAULT 1 CHECK (spec_revision >= 0),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    deleted_at INTEGER,
    workspace_id TEXT,
    owner_epoch INTEGER NOT NULL DEFAULT 0 CHECK (owner_epoch >= 0),
    vertex_project_id TEXT,
    vertex_location TEXT,
    vertex_api_version TEXT,
    vertex_express INTEGER,
    vertex_credential_type TEXT,
    vertex_quota_project_id TEXT,
    billing_identity_revision BIGINT NOT NULL DEFAULT 1,
    wif_auth_revision BIGINT NOT NULL DEFAULT 1,
    CHECK (credential_mode <> 'wif' OR kind IN ('anthropic_api_key','openai_api_key','gemini_api_key','vertex_credential')),
    CHECK (credential_mode <> 'oauth' OR kind IN ('anthropic_oauth','openai_oauth','gemini_oauth','xai_oauth','muse_oauth')),
    CHECK (kind NOT GLOB 'vertex_*' OR (vertex_api_version IS NOT NULL AND vertex_api_version IN ('v1','v1beta1') AND vertex_express IS NOT NULL)),
    CHECK (kind GLOB 'vertex_*' OR (vertex_project_id IS NULL AND vertex_location IS NULL AND vertex_api_version IS NULL AND vertex_express IS NULL AND vertex_credential_type IS NULL AND vertex_quota_project_id IS NULL)),
    CHECK (
        kind NOT GLOB 'vertex_*'
        OR (kind = 'vertex_api_key' AND ((vertex_express = 1 AND vertex_project_id IS NULL AND vertex_location IS NULL) OR (vertex_express = 0 AND vertex_project_id IS NOT NULL AND vertex_location IS NOT NULL)))
        OR (kind = 'vertex_credential' AND vertex_express = 0 AND vertex_project_id IS NOT NULL AND vertex_location IS NOT NULL)
    ),
    CHECK (
        (kind = 'vertex_credential' AND credential_mode = 'wif' AND vertex_credential_type IS NULL)
        OR (kind = 'vertex_credential' AND credential_mode <> 'wif' AND vertex_credential_type IS NOT NULL AND vertex_credential_type IN ('service_account','authorized_user','impersonated_service_account'))
        OR (kind <> 'vertex_credential' AND vertex_credential_type IS NULL)
    ),
    CHECK (vertex_project_id IS NULL OR ((length(vertex_project_id) BETWEEN 6 AND 30 AND vertex_project_id NOT GLOB '*[^a-z0-9-]*' AND substr(vertex_project_id,1,1) GLOB '[a-z]' AND substr(vertex_project_id,-1,1) GLOB '[a-z0-9]') OR (length(vertex_project_id) BETWEEN 6 AND 20 AND vertex_project_id NOT GLOB '*[^0-9]*'))),
    CHECK (vertex_location IS NULL OR (length(vertex_location) BETWEEN 1 AND 32 AND vertex_location NOT GLOB '*[^a-z0-9-]*' AND substr(vertex_location,1,1) GLOB '[a-z]' AND substr(vertex_location,-1,1) GLOB '[a-z0-9]'))
);

INSERT INTO upstream_spec_v1_muse (
    id, name, kind, credential_mode, base_url, enabled, warmup_enabled, warmup_dialect_plugin,
    spec_revision, created_at, updated_at, deleted_at, workspace_id, owner_epoch,
    vertex_project_id, vertex_location, vertex_api_version, vertex_express,
    vertex_credential_type, vertex_quota_project_id, billing_identity_revision, wif_auth_revision
)
SELECT
    id, name, kind, credential_mode, base_url, enabled, warmup_enabled, warmup_dialect_plugin,
    spec_revision, created_at, updated_at, deleted_at, workspace_id, owner_epoch,
    vertex_project_id, vertex_location, vertex_api_version, vertex_express,
    vertex_credential_type, vertex_quota_project_id, billing_identity_revision, wif_auth_revision
FROM upstream_spec_v1;

DROP TABLE upstream_spec_v1;
ALTER TABLE upstream_spec_v1_muse RENAME TO upstream_spec_v1;
CREATE UNIQUE INDEX upstream_spec_v1_name_active_uniq ON upstream_spec_v1 (name) WHERE deleted_at IS NULL;
CREATE INDEX upstream_spec_v1_warmup_wasm_registry_id_idx ON upstream_spec_v1 (json_extract(warmup_dialect_plugin, '$.wasm_registry_id')) WHERE deleted_at IS NULL AND warmup_dialect_plugin IS NOT NULL;

CREATE TABLE upstream_api_key_stop_v1_muse (
    upstream_id TEXT PRIMARY KEY REFERENCES upstream_spec_v1(id) ON DELETE CASCADE,
    reason TEXT NOT NULL CHECK (reason IN ('billing', 'invalid')),
    model TEXT NOT NULL,
    generation TEXT NOT NULL,
    failures INTEGER NOT NULL DEFAULT 0 CHECK (failures >= 0),
    next_probe_at_ms INTEGER,
    probe_token TEXT,
    probe_lease_until_ms INTEGER,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL, billing_kind TEXT CHECK (
    billing_kind IS NULL OR (reason = 'billing' AND billing_kind IN (
        'billing_error', 'credits_exhausted', 'spend_limit', 'tier_spend_cap',
        'openai_credit_balance_exhausted', 'openai_organization_spend_limit_exceeded',
        'openai_project_spend_limit_exceeded', 'openai_organization_usage_limit_exceeded',
        'openai_api_key_spend_limit_exceeded', 'openai_insufficient_quota',
        'gemini_payment_required', 'gemini_failed_precondition', 'gemini_billing_disabled',
        'xai_spending_limit', 'xai_zero_rpm',
        'muse_billing_error'
    ))
), last_probe_at_ms INTEGER,
    CHECK (reason = 'billing' OR (next_probe_at_ms IS NULL AND probe_token IS NULL))
);

INSERT INTO upstream_api_key_stop_v1_muse (
    upstream_id, reason, model, generation, failures, next_probe_at_ms, probe_token,
    probe_lease_until_ms, created_at_ms, updated_at_ms, billing_kind, last_probe_at_ms
)
SELECT
    upstream_id, reason, model, generation, failures, next_probe_at_ms, probe_token,
    probe_lease_until_ms, created_at_ms, updated_at_ms, billing_kind, last_probe_at_ms
FROM upstream_api_key_stop_v1;

DROP TABLE upstream_api_key_stop_v1;
ALTER TABLE upstream_api_key_stop_v1_muse RENAME TO upstream_api_key_stop_v1;
CREATE INDEX upstream_api_key_stop_v1_due_idx
    ON upstream_api_key_stop_v1 (next_probe_at_ms)
    WHERE reason = 'billing';

CREATE TABLE upstream_affinity_v1_muse (
    principal_id TEXT NOT NULL,
    provider TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN (
        'anthropic_web_search_encrypted_content',
        'anthropic_file_id',
        'anthropic_container_id',
        'openai_response_id',
        'openai_conversation_id',
        'openai_realtime_call',
        'gemini_cached_content',
        'xai_video_request',
        'muse_file_id',
        'muse_container_id',
        'muse_video_id',
        'muse_3d_job_id'
    )),
    value_sha256 BLOB NOT NULL CHECK (length(value_sha256) = 32),
    upstream_id TEXT NOT NULL REFERENCES upstream_spec_v1(id) ON DELETE CASCADE,
    owner_epoch INTEGER NOT NULL DEFAULT 0 CHECK (owner_epoch >= 0),
    observed_at_unix_secs INTEGER NOT NULL CHECK (observed_at_unix_secs >= 0),
    expires_at_unix_secs INTEGER CHECK (expires_at_unix_secs IS NULL OR expires_at_unix_secs >= 0),
    PRIMARY KEY (principal_id, provider, kind, value_sha256)
);

INSERT INTO upstream_affinity_v1_muse (
    principal_id, provider, kind, value_sha256, upstream_id, owner_epoch, observed_at_unix_secs,
    expires_at_unix_secs
)
SELECT
    principal_id, provider, kind, value_sha256, upstream_id, owner_epoch, observed_at_unix_secs,
    expires_at_unix_secs
FROM upstream_affinity_v1;

DROP TABLE upstream_affinity_v1;
ALTER TABLE upstream_affinity_v1_muse RENAME TO upstream_affinity_v1;
CREATE INDEX upstream_affinity_v1_upstream_id_idx ON upstream_affinity_v1 (upstream_id);
CREATE INDEX upstream_affinity_v1_expires_at_idx ON upstream_affinity_v1 (expires_at_unix_secs)
    WHERE expires_at_unix_secs IS NOT NULL;
CREATE INDEX upstream_affinity_v1_observed_at_idx ON upstream_affinity_v1 (observed_at_unix_secs);

CREATE TABLE upstream_subscription_quota_latest_v1_muse (
    upstream_id TEXT NOT NULL,
    window TEXT NOT NULL CHECK (window IN ('5h','7d','7d_sonnet','7d_opus','7d_fable','gemini_5h','gemini_7d','third_party_5h','third_party_7d','overage','unified','xai_weekly','xai_monthly','muse_5h','muse_7d')),
    source TEXT NOT NULL CHECK (source IN ('header','api')),
    sample_kind TEXT NOT NULL DEFAULT 'sample' CHECK (sample_kind IN ('sample','absent')),
    observed_at_unix_millis INTEGER NOT NULL CHECK (observed_at_unix_millis >= 0),
    sample_id TEXT NOT NULL,
    utilization REAL CHECK (utilization IS NULL OR (utilization >= 0.0 AND utilization <= 1.0)),
    status TEXT CHECK (status IS NULL OR status IN ('allowed','allowed_warning','rejected')),
    resets_at_unix_secs INTEGER CHECK (resets_at_unix_secs IS NULL OR resets_at_unix_secs >= 0),
    surpassed_threshold REAL CHECK (surpassed_threshold IS NULL OR (surpassed_threshold >= 0.0 AND surpassed_threshold <= 1.0)),
    representative_claim TEXT,
    fallback_percentage REAL CHECK (fallback_percentage IS NULL OR (fallback_percentage >= 0.0 AND fallback_percentage <= 1.0)),
    fallback_available INTEGER CHECK (fallback_available IS NULL OR fallback_available IN (0, 1)),
    overage_in_use INTEGER CHECK (overage_in_use IS NULL OR overage_in_use IN (0, 1)),
    overage_period_monthly_utilization REAL CHECK (overage_period_monthly_utilization IS NULL OR (overage_period_monthly_utilization >= 0.0 AND overage_period_monthly_utilization <= 1.0)),
    upgrade_paths TEXT,
    disabled_reason TEXT,
    extra_usage_enabled INTEGER CHECK (extra_usage_enabled IS NULL OR extra_usage_enabled IN (0, 1)),
    extra_usage_monthly_limit REAL,
    extra_usage_used_credits REAL,
    ingested_at_unix_millis INTEGER NOT NULL CHECK (ingested_at_unix_millis >= 0),
    credits_json TEXT,
    PRIMARY KEY (upstream_id, window, source)
);

INSERT INTO upstream_subscription_quota_latest_v1_muse (
    upstream_id, window, source, sample_kind, observed_at_unix_millis, sample_id, utilization,
    status, resets_at_unix_secs, surpassed_threshold, representative_claim, fallback_percentage,
    fallback_available, overage_in_use, overage_period_monthly_utilization, upgrade_paths,
    disabled_reason, extra_usage_enabled, extra_usage_monthly_limit, extra_usage_used_credits,
    ingested_at_unix_millis, credits_json
)
SELECT
    upstream_id, window, source, sample_kind, observed_at_unix_millis, sample_id, utilization,
    status, resets_at_unix_secs, surpassed_threshold, representative_claim, fallback_percentage,
    fallback_available, overage_in_use, overage_period_monthly_utilization, upgrade_paths,
    disabled_reason, extra_usage_enabled, extra_usage_monthly_limit, extra_usage_used_credits,
    ingested_at_unix_millis, credits_json
FROM upstream_subscription_quota_latest_v1;

INSERT INTO muse_rebuild_guard SELECT
    (SELECT COUNT(*) FROM upstream_subscription_quota_latest_v1_muse) =
    (SELECT COUNT(*) FROM upstream_subscription_quota_latest_v1);

DROP TABLE upstream_subscription_quota_latest_v1;
ALTER TABLE upstream_subscription_quota_latest_v1_muse RENAME TO upstream_subscription_quota_latest_v1;
CREATE INDEX upstream_subscription_quota_latest_lookup_idx
    ON upstream_subscription_quota_latest_v1 (upstream_id, window, observed_at_unix_millis DESC);

CREATE TABLE upstream_subscription_quota_checkpoints_v1_muse (
    upstream_id TEXT NOT NULL,
    window TEXT NOT NULL CHECK (window IN ('5h','7d','7d_sonnet','7d_opus','7d_fable','gemini_5h','gemini_7d','third_party_5h','third_party_7d','overage','unified','xai_weekly','xai_monthly','muse_5h','muse_7d')),
    source TEXT NOT NULL CHECK (source IN ('header','api')),
    changed_at_unix_millis INTEGER NOT NULL CHECK (changed_at_unix_millis >= 0),
    sample_id TEXT NOT NULL,
    semantic_fingerprint BLOB NOT NULL CHECK (length(semantic_fingerprint) = 32),
    sample_kind TEXT NOT NULL DEFAULT 'sample' CHECK (sample_kind IN ('sample')),
    representative_claim TEXT,
    utilization REAL CHECK (utilization IS NULL OR (utilization >= 0.0 AND utilization <= 1.0)),
    status TEXT CHECK (status IS NULL OR status IN ('allowed','allowed_warning','rejected')),
    resets_at_unix_secs INTEGER CHECK (resets_at_unix_secs IS NULL OR resets_at_unix_secs >= 0),
    surpassed_threshold REAL CHECK (surpassed_threshold IS NULL OR (surpassed_threshold >= 0.0 AND surpassed_threshold <= 1.0)),
    fallback_percentage REAL CHECK (fallback_percentage IS NULL OR (fallback_percentage >= 0.0 AND fallback_percentage <= 1.0)),
    fallback_available INTEGER CHECK (fallback_available IS NULL OR fallback_available IN (0, 1)),
    overage_in_use INTEGER CHECK (overage_in_use IS NULL OR overage_in_use IN (0, 1)),
    overage_period_monthly_utilization REAL CHECK (overage_period_monthly_utilization IS NULL OR (overage_period_monthly_utilization >= 0.0 AND overage_period_monthly_utilization <= 1.0)),
    upgrade_paths TEXT,
    disabled_reason TEXT,
    extra_usage_enabled INTEGER CHECK (extra_usage_enabled IS NULL OR extra_usage_enabled IN (0, 1)),
    extra_usage_monthly_limit REAL,
    extra_usage_used_credits REAL,
    ingested_at_unix_millis INTEGER NOT NULL CHECK (ingested_at_unix_millis >= 0),
    credits_json TEXT,
    PRIMARY KEY (upstream_id, window, source, changed_at_unix_millis, sample_id)
);

INSERT INTO upstream_subscription_quota_checkpoints_v1_muse (
    upstream_id, window, source, changed_at_unix_millis, sample_id, semantic_fingerprint,
    sample_kind, representative_claim, utilization, status, resets_at_unix_secs,
    surpassed_threshold, fallback_percentage, fallback_available, overage_in_use,
    overage_period_monthly_utilization, upgrade_paths, disabled_reason, extra_usage_enabled,
    extra_usage_monthly_limit, extra_usage_used_credits, ingested_at_unix_millis, credits_json
)
SELECT
    upstream_id, window, source, changed_at_unix_millis, sample_id, semantic_fingerprint,
    sample_kind, representative_claim, utilization, status, resets_at_unix_secs,
    surpassed_threshold, fallback_percentage, fallback_available, overage_in_use,
    overage_period_monthly_utilization, upgrade_paths, disabled_reason, extra_usage_enabled,
    extra_usage_monthly_limit, extra_usage_used_credits, ingested_at_unix_millis, credits_json
FROM upstream_subscription_quota_checkpoints_v1;

INSERT INTO muse_rebuild_guard SELECT
    (SELECT COUNT(*) FROM upstream_subscription_quota_checkpoints_v1_muse) =
    (SELECT COUNT(*) FROM upstream_subscription_quota_checkpoints_v1);

DROP TABLE upstream_subscription_quota_checkpoints_v1;
ALTER TABLE upstream_subscription_quota_checkpoints_v1_muse RENAME TO upstream_subscription_quota_checkpoints_v1;
CREATE INDEX upstream_subscription_quota_checkpoints_slim_idx
    ON upstream_subscription_quota_checkpoints_v1
    (upstream_id, window, source, changed_at_unix_millis ASC, sample_id ASC,
     utilization, status, resets_at_unix_secs);

CREATE TABLE pool_subscription_quota_history_v1_muse (
    provider TEXT NOT NULL CHECK (provider IN ('anthropic','openai','gemini','xai','muse')),
    snapshot_at_unix_secs INTEGER NOT NULL,
    quota_window TEXT NOT NULL CHECK (quota_window IN ('5h','7d','7d_sonnet','7d_opus','7d_fable','gemini_5h','gemini_7d','third_party_5h','third_party_7d','overage','unified','xai_weekly','xai_monthly','muse_5h','muse_7d')),
    utilization REAL,
    weighted_utilization_sum REAL NOT NULL,
    capacity_ratio_sum REAL NOT NULL,
    eligible_upstreams INTEGER NOT NULL,
    contributing_upstreams INTEGER NOT NULL,
    stale_upstreams INTEGER NOT NULL,
    missing_observation_upstreams INTEGER NOT NULL,
    missing_metadata_upstreams INTEGER NOT NULL,
    header_contributing_upstreams INTEGER NOT NULL,
    api_contributing_upstreams INTEGER NOT NULL,
    max_observed_at_unix_millis INTEGER,
    computed_at_unix_millis INTEGER NOT NULL,
    policy_version INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (provider, snapshot_at_unix_secs, quota_window)
);

INSERT INTO pool_subscription_quota_history_v1_muse (
    provider, snapshot_at_unix_secs, quota_window, utilization, weighted_utilization_sum,
    capacity_ratio_sum, eligible_upstreams, contributing_upstreams, stale_upstreams,
    missing_observation_upstreams, missing_metadata_upstreams, header_contributing_upstreams,
    api_contributing_upstreams, max_observed_at_unix_millis, computed_at_unix_millis,
    policy_version
)
SELECT
    provider, snapshot_at_unix_secs, quota_window, utilization, weighted_utilization_sum,
    capacity_ratio_sum, eligible_upstreams, contributing_upstreams, stale_upstreams,
    missing_observation_upstreams, missing_metadata_upstreams, header_contributing_upstreams,
    api_contributing_upstreams, max_observed_at_unix_millis, computed_at_unix_millis,
    policy_version
FROM pool_subscription_quota_history_v1;

INSERT INTO muse_rebuild_guard SELECT
    (SELECT COUNT(*) FROM pool_subscription_quota_history_v1_muse) =
    (SELECT COUNT(*) FROM pool_subscription_quota_history_v1);

DROP TABLE pool_subscription_quota_history_v1;
ALTER TABLE pool_subscription_quota_history_v1_muse RENAME TO pool_subscription_quota_history_v1;
CREATE INDEX pool_subscription_quota_history_v1_window_time_idx
    ON pool_subscription_quota_history_v1 (provider, quota_window, snapshot_at_unix_secs DESC);

CREATE TRIGGER upstream_api_key_stop_v1_clear_on_secret_insert
AFTER INSERT ON upstream_api_key_secret_v1
WHEN NEW.api_key_ciphertext IS NOT NULL
BEGIN
    UPDATE upstream_spec_v1 SET billing_identity_revision = spec_revision
    WHERE id = NEW.upstream_id AND billing_identity_revision <> spec_revision;
    DELETE FROM upstream_api_key_stop_v1 WHERE upstream_id = NEW.upstream_id;
END;

CREATE TRIGGER upstream_api_key_stop_v1_clear_on_secret_update
AFTER UPDATE OF api_key_ciphertext ON upstream_api_key_secret_v1
WHEN OLD.api_key_ciphertext IS NOT NEW.api_key_ciphertext
BEGIN
    UPDATE upstream_spec_v1 SET billing_identity_revision = spec_revision
    WHERE id = NEW.upstream_id AND billing_identity_revision <> spec_revision;
    DELETE FROM upstream_api_key_stop_v1 WHERE upstream_id = NEW.upstream_id;
END;

CREATE TRIGGER upstream_api_key_stop_v1_clear_on_secret_delete
AFTER DELETE ON upstream_api_key_secret_v1
WHEN OLD.api_key_ciphertext IS NOT NULL
BEGIN
    UPDATE upstream_spec_v1 SET billing_identity_revision = spec_revision
    WHERE id = OLD.upstream_id AND billing_identity_revision <> spec_revision;
    DELETE FROM upstream_api_key_stop_v1 WHERE upstream_id = OLD.upstream_id;
END;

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

INSERT INTO muse_rebuild_guard SELECT
    (SELECT COUNT(*) FROM upstream_spec_v1) = upstream_spec_v1_rows
    AND (SELECT COUNT(*) FROM upstream_affinity_v1) = upstream_affinity_v1_rows
    AND (SELECT COUNT(*) FROM upstream_api_key_details_v1) = upstream_api_key_details_v1_rows
    AND (SELECT COUNT(*) FROM upstream_api_key_secret_v1) = upstream_api_key_secret_v1_rows
    AND (SELECT COUNT(*) FROM upstream_api_key_stop_v1) = upstream_api_key_stop_v1_rows
    AND (SELECT COUNT(*) FROM upstream_api_usage_v1) = upstream_api_usage_v1_rows
    AND (SELECT COUNT(*) FROM upstream_credit_grants_v1) = upstream_credit_grants_v1_rows
    AND (SELECT COUNT(*) FROM upstream_links_v1) = upstream_links_v1_rows
    AND (SELECT COUNT(*) FROM upstream_oauth_token_v1) = upstream_oauth_token_v1_rows
    AND (SELECT COUNT(*) FROM upstream_status_v1) = upstream_status_v1_rows
    AND (SELECT COUNT(*) FROM upstream_wif_billing_history_v1) = upstream_wif_billing_history_v1_rows
    AND (SELECT COUNT(*) FROM upstream_wif_config_v1) = upstream_wif_config_v1_rows
    AND (SELECT COUNT(*) FROM upstream_wif_recheck_v1) = upstream_wif_recheck_v1_rows
    AND (SELECT COUNT(*) FROM warmup_attempts_v1) = warmup_attempts_v1_rows
FROM muse_rebuild_before;

DROP TABLE temp.muse_rebuild_guard;
DROP TABLE temp.muse_rebuild_before;

-- Usage billed in images, seconds, frames or queries rather than tokens.
ALTER TABLE request_events_v1 ADD COLUMN media_usage_json TEXT;

-- Provider that owns the ingress route. NULL on older rows, whose provider is
-- inferred from event_kind when no upstream was selected.
ALTER TABLE request_events_v1 ADD COLUMN ingress_provider TEXT;

-- Jobs whose cost is recorded by the first request that sees their final usage.
CREATE TABLE async_job_settlements_v1 (
    provider TEXT NOT NULL,
    upstream_id TEXT NOT NULL REFERENCES upstream_spec_v1(id) ON DELETE CASCADE,
    job_kind TEXT NOT NULL CHECK (job_kind IN ('video', 'background_response')),
    job_id TEXT NOT NULL,
    principal_id TEXT NOT NULL,
    model TEXT,
    create_request_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    settled_at INTEGER,
    PRIMARY KEY (provider, upstream_id, job_kind, job_id)
);
CREATE INDEX async_job_settlements_v1_created_at_idx ON async_job_settlements_v1 (created_at);

COMMIT;
PRAGMA foreign_keys = ON;
