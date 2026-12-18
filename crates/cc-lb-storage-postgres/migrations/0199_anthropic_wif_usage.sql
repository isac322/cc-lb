SET LOCAL lock_timeout = '5s';

ALTER TABLE upstream_api_key_details_v1 ADD COLUMN wif_principal_json TEXT;

ALTER TABLE upstream_api_usage_v1
    DROP CONSTRAINT upstream_api_usage_v1_attribution_check,
    ADD CONSTRAINT upstream_api_usage_v1_attribution_check
        CHECK (attribution IN ('api_key', 'workspace', 'service_account')) NOT VALID;
