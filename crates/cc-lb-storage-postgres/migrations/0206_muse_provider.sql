-- Adds the Muse provider. The previous validated checks imply the wider ones, so
-- constraints on tables that grow with traffic are added NOT VALID: new and
-- updated rows are checked and no scan runs under the exclusive locks.
SET LOCAL lock_timeout = '1s';

ALTER TABLE upstream_spec_v1
    DROP CONSTRAINT upstream_spec_v1_kind_check,
    DROP CONSTRAINT upstream_spec_v1_credential_mode_check,
    ADD CONSTRAINT upstream_spec_v1_kind_check CHECK (kind IN ('anthropic_api_key','anthropic_oauth','openai_api_key','openai_oauth','gemini_api_key','gemini_oauth','vertex_api_key','vertex_credential','xai_api_key','xai_oauth','muse_api_key','muse_oauth')),
    ADD CONSTRAINT upstream_spec_v1_credential_mode_check CHECK (
        credential_mode IN ('stored_secret', 'oauth', 'wif')
        AND (credential_mode <> 'wif' OR kind IN ('anthropic_api_key', 'openai_api_key', 'gemini_api_key', 'vertex_credential'))
        AND (credential_mode <> 'oauth' OR kind IN ('anthropic_oauth', 'openai_oauth', 'gemini_oauth', 'xai_oauth', 'muse_oauth'))
    );

-- 0204 left this constraint with a generated name.
ALTER TABLE upstream_api_key_stop_v1
    DROP CONSTRAINT upstream_api_key_stop_v1_check1,
    ADD CONSTRAINT upstream_api_key_stop_v1_billing_kind_check CHECK (
        billing_kind IS NULL OR (reason = 'billing' AND billing_kind IN (
            'billing_error', 'credits_exhausted', 'spend_limit', 'tier_spend_cap',
            'openai_credit_balance_exhausted', 'openai_organization_spend_limit_exceeded',
            'openai_project_spend_limit_exceeded', 'openai_organization_usage_limit_exceeded',
            'openai_api_key_spend_limit_exceeded', 'openai_insufficient_quota',
            'gemini_payment_required', 'gemini_failed_precondition', 'gemini_billing_disabled',
            'xai_spending_limit', 'xai_zero_rpm',
            'muse_billing_error'
        ))
    );

ALTER TABLE upstream_affinity_v1
    DROP CONSTRAINT upstream_affinity_v1_kind_check,
    ADD CONSTRAINT upstream_affinity_v1_kind_check CHECK (
        kind IN (
            'anthropic_web_search_encrypted_content',
            'anthropic_file_id',
            'anthropic_container_id',
            'openai_response_id',
            'openai_conversation_id',
            'openai_realtime_call',
            'gemini_cached_content',
            'xai_video_request',
            'muse_file_id',
            'muse_container_id',
            'muse_video_id',
            'muse_3d_job_id'
        )
    ) NOT VALID;

ALTER TABLE upstream_subscription_quota_latest_v1
    DROP CONSTRAINT upstream_subscription_quota_latest_v1_window_check,
    ADD CONSTRAINT upstream_subscription_quota_latest_v1_window_check
        CHECK ("window" IN ('5h','7d','7d_sonnet','7d_opus','7d_fable','gemini_5h','gemini_7d','third_party_5h','third_party_7d','overage','unified','xai_weekly','xai_monthly','muse_5h','muse_7d')) NOT VALID;

ALTER TABLE upstream_subscription_quota_checkpoints_v1
    DROP CONSTRAINT upstream_subscription_quota_checkpoints_v1_window_check,
    ADD CONSTRAINT upstream_subscription_quota_checkpoints_v1_window_check
        CHECK ("window" IN ('5h','7d','7d_sonnet','7d_opus','7d_fable','gemini_5h','gemini_7d','third_party_5h','third_party_7d','overage','unified','xai_weekly','xai_monthly','muse_5h','muse_7d')) NOT VALID;

ALTER TABLE pool_subscription_quota_history_v2
    DROP CONSTRAINT pool_subscription_quota_history_v2_provider_check,
    DROP CONSTRAINT pool_subscription_quota_history_v2_quota_window_check,
    ADD CONSTRAINT pool_subscription_quota_history_v2_provider_check
        CHECK (provider IN ('openai','gemini','xai','muse')) NOT VALID,
    ADD CONSTRAINT pool_subscription_quota_history_v2_quota_window_check
        CHECK (quota_window IN ('5h','7d','7d_sonnet','7d_opus','7d_fable','gemini_5h','gemini_7d','third_party_5h','third_party_7d','overage','unified','xai_weekly','xai_monthly','muse_5h','muse_7d')) NOT VALID;

-- Usage billed in images, seconds, frames or queries rather than tokens.
ALTER TABLE request_events_v1
    ADD COLUMN IF NOT EXISTS media_usage_json TEXT NULL;

-- Provider that owns the ingress route. NULL on older rows, whose provider is
-- inferred from event_kind when no upstream was selected.
ALTER TABLE request_events_v1
    ADD COLUMN IF NOT EXISTS ingress_provider TEXT NULL;

-- Jobs whose cost is recorded by the first request that sees their final usage.
CREATE TABLE async_job_settlements_v1 (
    provider TEXT NOT NULL,
    upstream_id UUID NOT NULL REFERENCES upstream_spec_v1(id) ON DELETE CASCADE,
    job_kind TEXT NOT NULL CHECK (job_kind IN ('video', 'background_response')),
    job_id TEXT NOT NULL,
    principal_id TEXT NOT NULL,
    model TEXT,
    create_request_id TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    settled_at BIGINT,
    PRIMARY KEY (provider, upstream_id, job_kind, job_id)
);
CREATE INDEX async_job_settlements_v1_created_at_idx ON async_job_settlements_v1 (created_at);
