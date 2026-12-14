CREATE TABLE rbac_roles (
    id TEXT NOT NULL PRIMARY KEY,
    key TEXT NOT NULL,
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('builtin', 'custom')),
    etag INTEGER NOT NULL CHECK (typeof(etag) = 'integer' AND etag >= 0),
    pending_release TEXT,
    pending_epoch INTEGER CHECK (pending_epoch IS NULL OR (typeof(pending_epoch) = 'integer' AND pending_epoch >= 0)),
    created_at INTEGER NOT NULL,
    deleted_at INTEGER,
    CHECK ((pending_release IS NULL) = (pending_epoch IS NULL)),
    CHECK (kind = 'builtin' OR pending_release IS NULL),
    CHECK (kind = 'custom' OR deleted_at IS NULL),
    CHECK ((id <> 'builtin:viewer' AND key <> 'viewer') OR (id = 'builtin:viewer' AND key = 'viewer' AND kind = 'builtin')),
    CHECK ((id <> 'builtin:admin' AND key <> 'admin') OR (id = 'builtin:admin' AND key = 'admin' AND kind = 'builtin'))
);

CREATE UNIQUE INDEX rbac_roles_live_key_unique ON rbac_roles (key) WHERE deleted_at IS NULL;

CREATE TABLE rbac_settings (
    id INTEGER NOT NULL PRIMARY KEY CHECK (id = 1),
    mode TEXT NOT NULL CHECK (mode IN ('off', 'shadow', 'enforce')),
    default_role_id TEXT REFERENCES rbac_roles (id) ON DELETE RESTRICT CHECK (default_role_id IS NULL OR default_role_id = 'builtin:viewer'),
    etag INTEGER NOT NULL CHECK (typeof(etag) = 'integer' AND etag >= 0),
    catalog_epoch INTEGER NOT NULL CHECK (typeof(catalog_epoch) = 'integer' AND catalog_epoch >= 0),
    admission_profile_fingerprint TEXT
);

INSERT INTO rbac_settings (id, mode, default_role_id, etag, catalog_epoch, admission_profile_fingerprint)
VALUES (1, 'off', NULL, 0, 0, NULL);

CREATE TABLE rbac_role_permissions (
    role_id TEXT NOT NULL REFERENCES rbac_roles (id) ON DELETE RESTRICT,
    permission TEXT NOT NULL,
    PRIMARY KEY (role_id, permission)
);

CREATE TABLE rbac_role_pending_permissions (
    role_id TEXT NOT NULL REFERENCES rbac_roles (id) ON DELETE RESTRICT,
    permission TEXT NOT NULL,
    PRIMARY KEY (role_id, permission)
);

CREATE TABLE rbac_actors (
    id TEXT NOT NULL PRIMARY KEY,
    authority TEXT NOT NULL,
    subject TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('human', 'service')),
    email TEXT,
    display_name TEXT,
    first_seen_at INTEGER NOT NULL,
    disabled_at INTEGER,
    etag INTEGER NOT NULL CHECK (typeof(etag) = 'integer' AND etag >= 0),
    UNIQUE (authority, subject)
);

CREATE TABLE rbac_role_bindings (
    id TEXT NOT NULL PRIMARY KEY,
    actor_id TEXT NOT NULL REFERENCES rbac_actors (id) ON DELETE RESTRICT,
    role_id TEXT NOT NULL REFERENCES rbac_roles (id) ON DELETE RESTRICT,
    created_at INTEGER NOT NULL,
    deleted_at INTEGER
);

CREATE UNIQUE INDEX rbac_role_bindings_live_actor_role_unique
ON rbac_role_bindings (actor_id, role_id) WHERE deleted_at IS NULL;

CREATE INDEX rbac_role_bindings_live_role_actor_idx
ON rbac_role_bindings (role_id, actor_id) WHERE deleted_at IS NULL;
