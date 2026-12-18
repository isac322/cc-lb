ALTER TABLE request_events_v1
    ADD COLUMN IF NOT EXISTS cost_source TEXT NULL,
    ADD COLUMN IF NOT EXISTS server_side_tool_usage_json TEXT NULL;
