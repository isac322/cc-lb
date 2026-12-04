-- no-transaction
BEGIN IMMEDIATE;

CREATE TEMP TABLE xai_quota_row_counts (preserved INTEGER NOT NULL CHECK (preserved = 1));

CREATE TABLE upstream_subscription_quota_latest_v1_xai (
    upstream_id TEXT NOT NULL,
    window TEXT NOT NULL CHECK (window IN ('5h','7d','7d_sonnet','7d_opus','7d_fable','gemini_5h','gemini_7d','third_party_5h','third_party_7d','overage','unified','xai_weekly','xai_monthly','xai_weekly_grok_build','xai_monthly_grok_build')),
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

INSERT INTO upstream_subscription_quota_latest_v1_xai (
    upstream_id, window, source, sample_kind, observed_at_unix_millis, sample_id,
    utilization, status, resets_at_unix_secs, surpassed_threshold, representative_claim,
    fallback_percentage, fallback_available, overage_in_use, overage_period_monthly_utilization,
    upgrade_paths, disabled_reason, extra_usage_enabled, extra_usage_monthly_limit,
    extra_usage_used_credits, ingested_at_unix_millis, credits_json
)
SELECT upstream_id, window, source, sample_kind, observed_at_unix_millis, sample_id,
    utilization, status, resets_at_unix_secs, surpassed_threshold, representative_claim,
    fallback_percentage, fallback_available, overage_in_use, overage_period_monthly_utilization,
    upgrade_paths, disabled_reason, extra_usage_enabled, extra_usage_monthly_limit,
    extra_usage_used_credits, ingested_at_unix_millis, credits_json
FROM upstream_subscription_quota_latest_v1;

INSERT INTO xai_quota_row_counts (preserved) SELECT
    (SELECT COUNT(*) FROM upstream_subscription_quota_latest_v1_xai) =
    (SELECT COUNT(*) FROM upstream_subscription_quota_latest_v1);
DROP TABLE upstream_subscription_quota_latest_v1;
ALTER TABLE upstream_subscription_quota_latest_v1_xai RENAME TO upstream_subscription_quota_latest_v1;
CREATE INDEX upstream_subscription_quota_latest_lookup_idx
    ON upstream_subscription_quota_latest_v1 (upstream_id, window, observed_at_unix_millis DESC);

CREATE TABLE upstream_subscription_quota_checkpoints_v1_xai (
    upstream_id TEXT NOT NULL,
    window TEXT NOT NULL CHECK (window IN ('5h','7d','7d_sonnet','7d_opus','7d_fable','gemini_5h','gemini_7d','third_party_5h','third_party_7d','overage','unified','xai_weekly','xai_monthly','xai_weekly_grok_build','xai_monthly_grok_build')),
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

INSERT INTO upstream_subscription_quota_checkpoints_v1_xai (
    upstream_id, window, source, changed_at_unix_millis, sample_id, semantic_fingerprint,
    sample_kind, representative_claim, utilization, status, resets_at_unix_secs,
    surpassed_threshold, fallback_percentage, fallback_available, overage_in_use,
    overage_period_monthly_utilization, upgrade_paths, disabled_reason, extra_usage_enabled,
    extra_usage_monthly_limit, extra_usage_used_credits, ingested_at_unix_millis, credits_json
)
SELECT upstream_id, window, source, changed_at_unix_millis, sample_id, semantic_fingerprint,
    sample_kind, representative_claim, utilization, status, resets_at_unix_secs,
    surpassed_threshold, fallback_percentage, fallback_available, overage_in_use,
    overage_period_monthly_utilization, upgrade_paths, disabled_reason, extra_usage_enabled,
    extra_usage_monthly_limit, extra_usage_used_credits, ingested_at_unix_millis, credits_json
FROM upstream_subscription_quota_checkpoints_v1;

INSERT INTO xai_quota_row_counts (preserved) SELECT
    (SELECT COUNT(*) FROM upstream_subscription_quota_checkpoints_v1_xai) =
    (SELECT COUNT(*) FROM upstream_subscription_quota_checkpoints_v1);
DROP TABLE upstream_subscription_quota_checkpoints_v1;
ALTER TABLE upstream_subscription_quota_checkpoints_v1_xai RENAME TO upstream_subscription_quota_checkpoints_v1;
CREATE INDEX upstream_subscription_quota_checkpoints_slim_idx
    ON upstream_subscription_quota_checkpoints_v1
    (upstream_id, window, source, changed_at_unix_millis ASC, sample_id ASC,
     utilization, status, resets_at_unix_secs);

CREATE TABLE pool_subscription_quota_history_v1_xai (
    provider TEXT NOT NULL CHECK (provider IN ('anthropic','openai','gemini','xai')),
    snapshot_at_unix_secs INTEGER NOT NULL,
    quota_window TEXT NOT NULL CHECK (quota_window IN ('5h','7d','7d_sonnet','7d_opus','7d_fable','gemini_5h','gemini_7d','third_party_5h','third_party_7d','overage','unified','xai_weekly','xai_monthly','xai_weekly_grok_build','xai_monthly_grok_build')),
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

INSERT INTO pool_subscription_quota_history_v1_xai (
    provider, snapshot_at_unix_secs, quota_window, utilization, weighted_utilization_sum,
    capacity_ratio_sum, eligible_upstreams, contributing_upstreams, stale_upstreams,
    missing_observation_upstreams, missing_metadata_upstreams, header_contributing_upstreams,
    api_contributing_upstreams, max_observed_at_unix_millis, computed_at_unix_millis, policy_version
)
SELECT provider, snapshot_at_unix_secs, quota_window, utilization, weighted_utilization_sum,
    capacity_ratio_sum, eligible_upstreams, contributing_upstreams, stale_upstreams,
    missing_observation_upstreams, missing_metadata_upstreams, header_contributing_upstreams,
    api_contributing_upstreams, max_observed_at_unix_millis, computed_at_unix_millis, policy_version
FROM pool_subscription_quota_history_v1;

INSERT INTO xai_quota_row_counts (preserved) SELECT
    (SELECT COUNT(*) FROM pool_subscription_quota_history_v1_xai) =
    (SELECT COUNT(*) FROM pool_subscription_quota_history_v1);
DROP TABLE pool_subscription_quota_history_v1;
ALTER TABLE pool_subscription_quota_history_v1_xai RENAME TO pool_subscription_quota_history_v1;
CREATE INDEX pool_subscription_quota_history_v1_window_time_idx
    ON pool_subscription_quota_history_v1 (provider, quota_window, snapshot_at_unix_secs DESC);

DROP TABLE xai_quota_row_counts;
COMMIT;
