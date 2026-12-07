SET LOCAL lock_timeout = '1s';

ALTER TABLE federation_issuers_v1
    ADD COLUMN IF NOT EXISTS proxy_header TEXT;
