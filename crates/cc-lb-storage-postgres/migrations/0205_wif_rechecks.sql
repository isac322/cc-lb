CREATE TABLE upstream_wif_recheck_v1 (
    sequence BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    id UUID NOT NULL UNIQUE,
    upstream_id UUID NOT NULL REFERENCES upstream_spec_v1(id) ON DELETE CASCADE,
    spec_revision BIGINT NOT NULL,
    requested_by TEXT NOT NULL,
    requested_at BIGINT NOT NULL,
    expires_at BIGINT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'ok', 'rejected', 'unreachable', 'superseded')),
    lease_token UUID,
    lease_until BIGINT,
    finished_at BIGINT
);
CREATE INDEX upstream_wif_recheck_latest_idx
    ON upstream_wif_recheck_v1 (upstream_id, sequence DESC);
CREATE UNIQUE INDEX upstream_wif_recheck_pending_idx
    ON upstream_wif_recheck_v1 (upstream_id) WHERE status = 'pending';
CREATE INDEX upstream_wif_recheck_claim_idx
    ON upstream_wif_recheck_v1 (sequence) WHERE status = 'pending';
