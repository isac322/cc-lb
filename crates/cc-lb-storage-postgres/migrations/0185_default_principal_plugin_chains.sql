CREATE TABLE IF NOT EXISTS default_principal_plugin_chains_v1 (
    id UUID PRIMARY KEY,
    slot TEXT NOT NULL CHECK (slot IN ('router', 'shape')),
    order_value BIGINT NOT NULL,
    wasm_registry_id UUID NOT NULL,
    config JSONB NOT NULL DEFAULT '{}'::jsonb,
    revision BIGINT NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT default_principal_plugin_chains_v1_wasm_registry_fk FOREIGN KEY (wasm_registry_id)
        REFERENCES wasm_registry_v2 (id) ON DELETE RESTRICT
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
    order_value,
    wasm_registry_id,
    config,
    revision,
    created_at,
    updated_at
)
SELECT
    '00000000-0000-0000-0000-000000000102'::uuid,
    'router',
    0,
    '00000000-0000-0000-0000-000000000002'::uuid,
    '{}'::jsonb,
    0,
    to_timestamp(0),
    to_timestamp(0)
WHERE EXISTS (
    SELECT 1 FROM wasm_registry_v2 WHERE id = '00000000-0000-0000-0000-000000000002'::uuid
)
ON CONFLICT (id) DO NOTHING;
