SET LOCAL lock_timeout = '1s';

ALTER TABLE upstream_spec_v1
    ADD COLUMN vertex_priority_retry BOOLEAN NOT NULL DEFAULT FALSE;
