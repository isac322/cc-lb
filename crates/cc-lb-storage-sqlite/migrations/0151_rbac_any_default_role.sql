-- Allow any live role (builtin or custom) to be selected as the default role
-- for newly enrolled human identities, removing the builtin:viewer-only CHECK.
CREATE TABLE rbac_settings_new (
    id INTEGER NOT NULL PRIMARY KEY CHECK (id = 1),
    mode TEXT NOT NULL CHECK (mode IN ('off', 'shadow', 'enforce')),
    default_role_id TEXT REFERENCES rbac_roles (id) ON DELETE RESTRICT,
    etag INTEGER NOT NULL CHECK (typeof(etag) = 'integer' AND etag >= 0),
    catalog_epoch INTEGER NOT NULL CHECK (typeof(catalog_epoch) = 'integer' AND catalog_epoch >= 0),
    admission_profile_fingerprint TEXT
);

INSERT INTO rbac_settings_new (
    id,
    mode,
    default_role_id,
    etag,
    catalog_epoch,
    admission_profile_fingerprint
)
SELECT
    id,
    mode,
    default_role_id,
    etag,
    catalog_epoch,
    admission_profile_fingerprint
FROM rbac_settings;

DROP TABLE rbac_settings;
ALTER TABLE rbac_settings_new RENAME TO rbac_settings;
