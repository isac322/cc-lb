#[path = "admin_mutation_commit_boundary.rs"]
mod admin_mutation_commit_boundary;
#[path = "anthropic_wif_usage_migration.rs"]
mod anthropic_wif_usage_migration;
#[path = "api_key_usage.rs"]
mod api_key_usage;
#[path = "audit.rs"]
mod audit;
#[path = "background_index.rs"]
mod background_index;
#[path = "batch_lookup_50k_under_500ms.rs"]
mod batch_lookup_50k_under_500ms;
#[path = "cache_keepalive_result_ownership.rs"]
mod cache_keepalive_result_ownership;
#[path = "cache_keepalive_session_reads.rs"]
mod cache_keepalive_session_reads;
#[path = "cache_keepalive_sessions.rs"]
mod cache_keepalive_sessions;
#[path = "crash_recovery.rs"]
mod crash_recovery;
#[path = "drop_redundant_indexes.rs"]
mod drop_redundant_indexes;
#[path = "hook_metadata_mode_backfill.rs"]
mod hook_metadata_mode_backfill;
#[path = "migration_versions.rs"]
mod migration_versions;
#[path = "muse_provider_migration.rs"]
mod muse_provider_migration;
#[path = "oauth_pkce.rs"]
mod oauth_pkce;
#[path = "online_unrouted_index.rs"]
mod online_unrouted_index;
#[path = "overview_error_attribution_migration.rs"]
mod overview_error_attribution_migration;
#[path = "pg_test_support.rs"]
mod pg_test_support;
#[path = "plan_tier_concurrency.rs"]
mod plan_tier_concurrency;
#[path = "principal_terminal_strategy.rs"]
mod principal_terminal_strategy;
#[path = "prompt_cache_observation.rs"]
mod prompt_cache_observation;
#[path = "quota_aggregates.rs"]
mod quota_aggregates;
#[path = "request_event_cost_components.rs"]
mod request_event_cost_components;
#[path = "request_event_filter_index_plans.rs"]
mod request_event_filter_index_plans;
#[path = "request_event_projections.rs"]
mod request_event_projections;
#[path = "request_events_cursor.rs"]
mod request_events_cursor;
#[path = "request_events_reasoning_effort.rs"]
mod request_events_reasoning_effort;
#[path = "request_events_thinking_budget_tokens.rs"]
mod request_events_thinking_budget_tokens;
#[path = "request_events_tool_use_prompt_tokens.rs"]
mod request_events_tool_use_prompt_tokens;
#[path = "router_singleton_dropped.rs"]
mod router_singleton_dropped;
#[path = "thread_sticky_subagent_drop_migration.rs"]
mod thread_sticky_subagent_drop_migration;
#[path = "upstream_affinity.rs"]
mod upstream_affinity;
#[path = "usage_rollup_pricing_completeness_migration.rs"]
mod usage_rollup_pricing_completeness_migration;
#[path = "vertex_storage_contract.rs"]
mod vertex_storage_contract;
