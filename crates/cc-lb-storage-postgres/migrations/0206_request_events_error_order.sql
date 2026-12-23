-- Upgrades build this index online (see ONLINE_INDEXES in adapter/meta.rs), so
-- startup records this migration without running it. The predicate must match
-- the request-log errors filter.
SET LOCAL lock_timeout = '1s';
CREATE INDEX IF NOT EXISTS request_events_v1_error_order_idx
    ON request_events_v1 (list_ts_ms DESC, list_event_key DESC)
    WHERE list_status >= 400 OR error_code IS NOT NULL;
