ALTER TABLE request_events_v1
    ADD COLUMN harness_detection TEXT,
    ADD COLUMN harness TEXT,
    ADD COLUMN harness_version TEXT,
    ADD COLUMN harness_source TEXT,
    ADD COLUMN harness_session_id TEXT,
    ADD COLUMN harness_thread_id TEXT,
    ADD COLUMN harness_parent_thread_id TEXT,
    ADD COLUMN harness_api_session_id TEXT,
    ADD COLUMN harness_session_role TEXT,
    ADD COLUMN harness_kind TEXT,
    ADD COLUMN harness_kind_source TEXT;
