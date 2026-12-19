CREATE TABLE upstream_links_v1 (
    source_upstream_id TEXT NOT NULL REFERENCES upstream_spec_v1(id) ON DELETE CASCADE,
    target_upstream_id TEXT NOT NULL REFERENCES upstream_spec_v1(id) ON DELETE CASCADE,
    relation TEXT NOT NULL CHECK (relation IN ('subscription_credits')),
    note TEXT,
    created_at_unix_secs INTEGER NOT NULL CHECK (created_at_unix_secs >= 0),
    PRIMARY KEY (source_upstream_id, target_upstream_id, relation),
    CHECK (source_upstream_id <> target_upstream_id)
);

CREATE INDEX upstream_links_v1_target_idx
    ON upstream_links_v1 (target_upstream_id, relation);
