-- On large tables, pre-create this index with CREATE INDEX CONCURRENTLY
-- outside the migration runner and verify pg_index.indisvalid before rollout.
-- The ordinary build blocks writers until commit; lock_timeout only bounds
-- acquisition. Keep the timestamp and cursor order within each stored kind.
SET LOCAL lock_timeout = '1s';

CREATE INDEX IF NOT EXISTS request_events_v1_unrouted_kind_order_idx
    ON request_events_v1 (event_kind, list_ts_ms DESC, list_event_key DESC)
    WHERE upstream_id IS NULL;
