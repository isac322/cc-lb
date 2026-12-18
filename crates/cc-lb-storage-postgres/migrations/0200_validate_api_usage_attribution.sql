SET LOCAL lock_timeout = '5s';

ALTER TABLE upstream_api_usage_v1 VALIDATE CONSTRAINT upstream_api_usage_v1_attribution_check;
