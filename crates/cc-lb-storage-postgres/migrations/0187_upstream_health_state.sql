CREATE TABLE IF NOT EXISTS upstream_health_state_v1 (
    upstream_id UUID PRIMARY KEY,
    version BIGINT NOT NULL DEFAULT 1,
    lane_a_state SMALLINT NOT NULL DEFAULT 0 CHECK (lane_a_state IN (0, 1, 2)),
    demoted_until TIMESTAMPTZ,
    rate_limited_until TIMESTAMPTZ,
    failure_streak INTEGER NOT NULL DEFAULT 0,
    last_reason SMALLINT NOT NULL DEFAULT 0,
    probe_lease_owner TEXT,
    probe_lease_until TIMESTAMPTZ,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);

CREATE INDEX IF NOT EXISTS upstream_health_state_v1_active_idx
    ON upstream_health_state_v1 (updated_at DESC)
    WHERE lane_a_state <> 0
       OR rate_limited_until IS NOT NULL
       OR failure_streak > 0
       OR probe_lease_until IS NOT NULL;
