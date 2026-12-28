SET LOCAL lock_timeout = '1s';

-- Which identity providers the Connect page starts with and leaves out. It is
-- not on the issuer row on purpose: a write here is no sign-in change.
CREATE TABLE federation_connect_v1 (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    default_issuer_id TEXT REFERENCES federation_issuers_v1 (id) ON DELETE SET NULL,
    revision BIGINT NOT NULL DEFAULT 0 CHECK (revision >= 0)
);

INSERT INTO federation_connect_v1 (id) VALUES (1);

CREATE TABLE federation_connect_hidden_v1 (
    issuer_id TEXT PRIMARY KEY REFERENCES federation_issuers_v1 (id) ON DELETE CASCADE
);
