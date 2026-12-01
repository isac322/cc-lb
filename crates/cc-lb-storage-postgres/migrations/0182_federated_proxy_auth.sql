SET LOCAL lock_timeout = '1s';

CREATE TABLE IF NOT EXISTS federation_issuers_v1 (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    issuer_url TEXT NOT NULL UNIQUE,
    jwks_uri TEXT,
    inline_jwks TEXT,
    audiences JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(audiences) = 'array'),
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    seeded_by_config BOOLEAN NOT NULL DEFAULT FALSE,
    revision BIGINT NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE IF NOT EXISTS federation_rules_v1 (
    id TEXT PRIMARY KEY,
    issuer_id TEXT NOT NULL REFERENCES federation_issuers_v1(id) ON DELETE RESTRICT,
    name TEXT NOT NULL,
    match_claims JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(match_claims) = 'object'),
    mapping_mode TEXT NOT NULL CHECK (mapping_mode IN ('explicit_principal', 'jit_human')),
    target_principal_id UUID REFERENCES principals_v1(id) ON DELETE SET NULL,
    jit_template JSONB,
    token_ttl_secs BIGINT NOT NULL DEFAULT 900 CHECK (token_ttl_secs >= 1 AND token_ttl_secs <= 3600),
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    seeded_by_config BOOLEAN NOT NULL DEFAULT FALSE,
    revision BIGINT NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    UNIQUE (issuer_id, name)
);

CREATE INDEX IF NOT EXISTS federation_rules_v1_issuer_idx
    ON federation_rules_v1 (issuer_id);

CREATE TABLE IF NOT EXISTS principal_external_identities_v1 (
    id UUID PRIMARY KEY,
    authority TEXT NOT NULL,
    subject TEXT NOT NULL,
    principal_id UUID NOT NULL REFERENCES principals_v1(id) ON DELETE CASCADE,
    issuer_id TEXT REFERENCES federation_issuers_v1(id) ON DELETE SET NULL,
    rule_id TEXT REFERENCES federation_rules_v1(id) ON DELETE SET NULL,
    email_snapshot TEXT,
    created_at TIMESTAMPTZ NOT NULL,
    last_seen_at TIMESTAMPTZ NOT NULL,
    UNIQUE (authority, subject)
);

CREATE INDEX IF NOT EXISTS principal_external_identities_v1_principal_idx
    ON principal_external_identities_v1 (principal_id);

CREATE TABLE IF NOT EXISTS federation_signing_keys_v1 (
    kid TEXT PRIMARY KEY,
    algorithm TEXT NOT NULL CHECK (algorithm IN ('EdDSA')),
    public_key_b64 TEXT NOT NULL,
    private_key_ciphertext TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('active', 'verify_only', 'retired')),
    created_at TIMESTAMPTZ NOT NULL,
    rotated_at TIMESTAMPTZ,
    retired_at TIMESTAMPTZ
);

CREATE UNIQUE INDEX IF NOT EXISTS federation_signing_keys_v1_single_active_idx
    ON federation_signing_keys_v1 (status)
    WHERE status = 'active';
