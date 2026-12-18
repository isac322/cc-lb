CREATE TABLE IF NOT EXISTS price_catalog_overlays_v1 (
    source TEXT PRIMARY KEY,
    payload TEXT NOT NULL,
    payload_hash TEXT NOT NULL,
    fetched_at_ms BIGINT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS price_catalog_overlays_v1_fetched_at_ms_desc_idx
    ON price_catalog_overlays_v1 (fetched_at_ms DESC);
