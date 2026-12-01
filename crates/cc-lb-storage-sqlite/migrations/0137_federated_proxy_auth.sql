CREATE TABLE IF NOT EXISTS federation_issuers_v1 (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    issuer_url TEXT NOT NULL UNIQUE,
    jwks_uri TEXT,
    inline_jwks TEXT,
    audiences_json TEXT NOT NULL DEFAULT '[]',
    enabled INTEGER NOT NULL DEFAULT 1,
    seeded_by_config INTEGER NOT NULL DEFAULT 0,
    revision INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS federation_rules_v1 (
    id TEXT PRIMARY KEY,
    issuer_id TEXT NOT NULL REFERENCES federation_issuers_v1(id) ON DELETE RESTRICT,
    name TEXT NOT NULL,
    match_claims_json TEXT NOT NULL DEFAULT '{}',
    mapping_mode TEXT NOT NULL CHECK (mapping_mode IN ('explicit_principal', 'jit_human')),
    target_principal_id TEXT REFERENCES principals_v1(id) ON DELETE SET NULL,
    jit_template_json TEXT,
    token_ttl_secs INTEGER NOT NULL DEFAULT 900 CHECK (token_ttl_secs >= 1 AND token_ttl_secs <= 3600),
    enabled INTEGER NOT NULL DEFAULT 1,
    seeded_by_config INTEGER NOT NULL DEFAULT 0,
    revision INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (issuer_id, name)
);

CREATE INDEX IF NOT EXISTS federation_rules_v1_issuer_idx
    ON federation_rules_v1 (issuer_id);

CREATE TABLE IF NOT EXISTS principal_external_identities_v1 (
    id TEXT PRIMARY KEY,
    authority TEXT NOT NULL,
    subject TEXT NOT NULL,
    principal_id TEXT NOT NULL REFERENCES principals_v1(id) ON DELETE CASCADE,
    issuer_id TEXT REFERENCES federation_issuers_v1(id) ON DELETE SET NULL,
    rule_id TEXT REFERENCES federation_rules_v1(id) ON DELETE SET NULL,
    email_snapshot TEXT,
    created_at INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL,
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
    created_at INTEGER NOT NULL,
    rotated_at INTEGER,
    retired_at INTEGER
);

CREATE UNIQUE INDEX IF NOT EXISTS federation_signing_keys_v1_single_active_idx
    ON federation_signing_keys_v1 (status)
    WHERE status = 'active';
