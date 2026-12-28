//! Control-plane primitives for admin APIs, dynamic views, audit output, and metadata refresh.
//!
//! This crate owns operator-facing services and subscribers that coordinate
//! stored configuration, API keys, audit records, and runtime status without
//! depending on the data-plane engine crate.

pub mod anthropic_api_key;
pub mod anthropic_compat;
pub mod anthropic_metadata;
pub mod api_key_stop;
pub mod api_key_stops;
pub mod api_keys;
pub mod audit_payload;
pub mod audit_writer;
pub mod codex_model_catalog;
pub mod dynamic_view;
pub mod event_bus;
pub mod gemini_cache;
pub mod gemini_period_unknown_quota;
pub mod model_support;
pub mod muse_key_exchange;
pub mod muse_subscription;
pub mod openai_limit_resets;
pub mod openai_org_api;
pub mod post_commit;
pub mod split_admin_bridge;
pub mod subscription_metadata_hook;
pub mod subscription_quota_snapshots;
pub mod subscription_quotas;
mod tls;
pub mod traits;
pub mod upstream_validation;
pub mod warmup_ports;
pub mod xai_subscription;

pub use audit_payload::AuditPayload;
pub use audit_writer::{AuditDropped, AuditEntry, AuditWriterSink, spawn_audit_writer};
pub use codex_model_catalog::{
    CODEX_MODEL_CATALOG_MAX_STALENESS_SECS, CODEX_MODEL_CATALOG_META_PREFIX, CodexCapabilityTier,
    CodexCatalogModelEntry, CodexModelCatalogCache, CodexModelCatalogSnapshot,
    DEFAULT_CODEX_MODEL_CATALOG_REFRESH_INTERVAL_SECS, PlanSeedDrift, codex_model_catalog_meta_key,
    cold_start_plan_catalog_priority, cold_start_plan_supports_service_tier,
    detect_plan_seed_drift, parse_codex_models_snapshot,
    upstream_id_from_codex_model_catalog_meta_key,
};
pub use dynamic_view::{
    ApplyStatus, DynamicView, DynamicViewBuilder, DynamicViewHolder, UpstreamRateLimitCache,
    UpstreamReadinessSummary, UpstreamStatusEntry, UpstreamStatusSnapshot,
};
pub use event_bus::{
    DEFAULT_LIFECYCLE_BROADCAST_CAPACITY, InMemoryBus, LifecycleDispatcherHandle, RequestEventBus,
    new_in_memory_bus,
};
pub use openai_org_api::{
    OpenAiBucketWidth, OpenAiCostAmount, OpenAiCostResult, OpenAiCostsBucket, OpenAiCostsPage,
    OpenAiCostsQuery, OpenAiOrgApi, OpenAiOrgApiError, OpenAiOrgLimits, OpenAiTextUsageBucket,
    OpenAiTextUsagePage, OpenAiTextUsageResult, OpenAiUsageQuery,
};
pub use post_commit::{PostCommitPermit, PostCommitTracker};
pub use split_admin_bridge::{
    ManualWarmupBridgeResult, ManualWarmupJobResult, OAuthUsageRefreshJobResult,
    SPLIT_BRIDGE_DEFAULT_TIMEOUT, SPLIT_BRIDGE_POLL_INTERVAL, SPLIT_BRIDGE_PRUNE_PAGE_SIZE,
    SPLIT_BRIDGE_RESULT_TTL_SECS, SPLIT_MANUAL_WARMUP_RESULT_PREFIX,
    SPLIT_USAGE_REFRESH_RESULT_PREFIX, SplitBridgePruneBudget, SplitBridgePruneCursor,
    SplitBridgePruneReport, load_manual_warmup_result, load_oauth_usage_refresh_result,
    manual_warmup_idempotency_key, manual_warmup_result_meta_key,
    oauth_refresh_bridge_idempotency_key, oauth_usage_refresh_idempotency_key,
    oauth_usage_refresh_result_meta_key, prune_expired_split_bridge_results,
    prune_expired_split_bridge_results_budgeted, record_manual_warmup_expired_before_start,
    record_manual_warmup_result, record_oauth_usage_refresh_result, take_manual_warmup_result,
    take_oauth_usage_refresh_result,
};
pub use subscription_metadata_hook::{
    MetadataHookEnqueueError, MetadataHookHandle, MetadataHookRequest, MetadataRefreshEnqueue,
    MetadataRefreshError, MetadataRefreshRecords, fetch_metadata_only, run_metadata_refresh,
    start_subscription_metadata_hook,
};
pub use traits::{
    NoopPromptCacheObservationSink, NoopSubscriptionQuotaCache, PromptCacheObservationEnqueueError,
    PromptCacheObservationSinkLike, SubscriptionQuotaCacheLike,
};
pub use upstream_validation::{has_decryptable_oauth_credential, validate_upstream};
pub use warmup_ports::{
    LimitResetUsageRefresh, LimitResetUsageRefreshPort, WarmupWindowCheck, WarmupWindowVerifier,
};
