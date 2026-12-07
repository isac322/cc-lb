CREATE TABLE IF NOT EXISTS default_principal_plugin_chains_v1 (
    id TEXT PRIMARY KEY,
    slot TEXT NOT NULL CHECK (slot IN ('router', 'shape')),
    wasm_registry_id BLOB NOT NULL REFERENCES wasm_registry_v2(id) ON DELETE RESTRICT,
    order_value INTEGER NOT NULL,
    config TEXT NOT NULL DEFAULT '{}',
    revision INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS default_principal_plugin_chains_v1_slot_order_idx
    ON default_principal_plugin_chains_v1 (slot, order_value, id);

CREATE INDEX IF NOT EXISTS default_principal_plugin_chains_v1_wasm_registry_idx
    ON default_principal_plugin_chains_v1 (wasm_registry_id);

CREATE UNIQUE INDEX IF NOT EXISTS default_principal_plugin_chains_v1_singleton_slot_idx
    ON default_principal_plugin_chains_v1 (slot)
    WHERE slot = 'shape';

INSERT INTO default_principal_plugin_chains_v1 (
    id,
    slot,
    wasm_registry_id,
    order_value,
    config,
    revision,
    created_at,
    updated_at
)
SELECT
    '00000000-0000-0000-0000-000000000102',
    'router',
    '00000000-0000-0000-0000-000000000002',
    0,
    '{}',
    0,
    0,
    0
WHERE EXISTS (
    SELECT 1 FROM wasm_registry_v2 WHERE id = '00000000-0000-0000-0000-000000000002'
)
ON CONFLICT(id) DO NOTHING;
