-- no-transaction
BEGIN IMMEDIATE;

-- Keep the existing broad index so older binaries can still purge on rollback.
CREATE INDEX IF NOT EXISTS upstream_affinity_v1_ttl_observed_at_idx
    ON upstream_affinity_v1 (observed_at_unix_secs)
    WHERE expires_at_unix_secs IS NULL;

COMMIT;
