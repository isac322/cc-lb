-- The previous validated checks imply the wider checks. Avoid scanning quota
-- history under the exclusive locks needed to replace these constraints.
SET LOCAL lock_timeout = '5s';
SET LOCAL statement_timeout = '90s';

ALTER TABLE upstream_subscription_quota_latest_v1
    DROP CONSTRAINT upstream_subscription_quota_latest_v1_window_check,
    ADD CONSTRAINT upstream_subscription_quota_latest_v1_window_check
        CHECK ("window" IN ('5h','7d','7d_sonnet','7d_opus','7d_fable','gemini_5h','gemini_7d','third_party_5h','third_party_7d','overage','unified','xai_weekly','xai_monthly','xai_weekly_grok_build','xai_monthly_grok_build')) NOT VALID;

ALTER TABLE upstream_subscription_quota_checkpoints_v1
    DROP CONSTRAINT upstream_subscription_quota_checkpoints_v1_window_check,
    ADD CONSTRAINT upstream_subscription_quota_checkpoints_v1_window_check
        CHECK ("window" IN ('5h','7d','7d_sonnet','7d_opus','7d_fable','gemini_5h','gemini_7d','third_party_5h','third_party_7d','overage','unified','xai_weekly','xai_monthly','xai_weekly_grok_build','xai_monthly_grok_build')) NOT VALID;

ALTER TABLE pool_subscription_quota_history_v2
    DROP CONSTRAINT pool_subscription_quota_history_v2_provider_check,
    DROP CONSTRAINT pool_subscription_quota_history_v2_quota_window_check,
    ADD CONSTRAINT pool_subscription_quota_history_v2_provider_check
        CHECK (provider IN ('openai','gemini','xai')) NOT VALID,
    ADD CONSTRAINT pool_subscription_quota_history_v2_quota_window_check
        CHECK (quota_window IN ('5h','7d','7d_sonnet','7d_opus','7d_fable','gemini_5h','gemini_7d','third_party_5h','third_party_7d','overage','unified','xai_weekly','xai_monthly','xai_weekly_grok_build','xai_monthly_grok_build')) NOT VALID;
