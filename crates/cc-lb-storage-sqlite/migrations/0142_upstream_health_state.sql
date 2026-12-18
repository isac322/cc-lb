CREATE TABLE IF NOT EXISTS upstream_health_state_v1 (
    upstream_id TEXT PRIMARY KEY,
    version INTEGER NOT NULL DEFAULT 1,
    lane_a_state INTEGER NOT NULL DEFAULT 0 CHECK (lane_a_state IN (0, 1, 2)),
    demoted_until_ms INTEGER,
    rate_limited_until_ms INTEGER,
    failure_streak INTEGER NOT NULL DEFAULT 0,
    last_reason INTEGER NOT NULL DEFAULT 0,
    probe_lease_owner TEXT,
    probe_lease_until_ms INTEGER,
    updated_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS upstream_health_state_v1_active_idx
    ON upstream_health_state_v1 (updated_at_ms DESC)
    WHERE lane_a_state <> 0
       OR rate_limited_until_ms IS NOT NULL
       OR failure_streak > 0
       OR probe_lease_until_ms IS NOT NULL;
