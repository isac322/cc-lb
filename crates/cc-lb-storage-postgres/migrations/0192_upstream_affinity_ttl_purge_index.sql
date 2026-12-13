SET LOCAL lock_timeout = '1s';
SET LOCAL statement_timeout = '90s';

-- Keep the existing broad index so older binaries can still purge on rollback.
CREATE INDEX upstream_affinity_v1_ttl_observed_at_idx
    ON upstream_affinity_v1 (observed_at_unix_secs)
    WHERE expires_at_unix_secs IS NULL;
