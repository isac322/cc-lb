#[path = "backend_api_codex.rs"]
mod backend_api_codex;
#[path = "backend_api_codex_ws.rs"]
mod backend_api_codex_ws;
#[path = "keepalive_support/mod.rs"]
mod keepalive_support;

#[cfg(feature = "storage-sqlite")]
#[path = "admin_profile_cli.rs"]
mod admin_profile_cli;
#[path = "admin_security_headers.rs"]
mod admin_security_headers;
#[path = "admin_separate_listener.rs"]
mod admin_separate_listener;
#[path = "api_key_full_stack.rs"]
mod api_key_full_stack;
#[path = "api_key_poller.rs"]
mod api_key_poller;
#[path = "api_key_proxy.rs"]
mod api_key_proxy;
#[path = "api_key_secret_hygiene.rs"]
mod api_key_secret_hygiene;
#[path = "bad_postgres_url_fatal.rs"]
mod bad_postgres_url_fatal;
#[path = "cache_keepalive_failure_observability.rs"]
mod cache_keepalive_failure_observability;
#[path = "cache_keepalive_real_session_simulation.rs"]
mod cache_keepalive_real_session_simulation;
#[path = "cache_keepalive_server_wiring.rs"]
mod cache_keepalive_server_wiring;
#[path = "cache_keepalive_strict_scenarios.rs"]
mod cache_keepalive_strict_scenarios;
#[path = "cache_keepalive_wall_clock.rs"]
mod cache_keepalive_wall_clock;
#[path = "claude_fable_5_proxy_path.rs"]
mod claude_fable_5_proxy_path;
#[path = "codex_zstd_request.rs"]
mod codex_zstd_request;
#[path = "common.rs"]
mod common;
#[path = "composite_signer_dispatch.rs"]
mod composite_signer_dispatch;
#[path = "composite_signer_factory.rs"]
mod composite_signer_factory;
#[path = "db_unreachable_503.rs"]
mod db_unreachable_503;
#[path = "dispatch_uses_resolved_upstream_base_url.rs"]
mod dispatch_uses_resolved_upstream_base_url;
#[path = "dynamic_view_rebind.rs"]
mod dynamic_view_rebind;
#[path = "dynamic_view_rebuild_serialization.rs"]
mod dynamic_view_rebuild_serialization;
#[path = "federated_auth.rs"]
mod federated_auth;
#[path = "gemini_generation_fee.rs"]
mod gemini_generation_fee;
#[path = "gemini_interactions.rs"]
mod gemini_interactions;
#[path = "load_bad_cert.rs"]
mod load_bad_cert;
#[path = "load_certs_ok.rs"]
mod load_certs_ok;
#[path = "managed_key_multi_instance.rs"]
mod managed_key_multi_instance;
#[path = "metrics_endpoint_reachable.rs"]
mod metrics_endpoint_reachable;
#[path = "middleware_order.rs"]
mod middleware_order;
#[path = "migration_api_key_details_upgrade.rs"]
mod migration_api_key_details_upgrade;
#[path = "migration_compatibility.rs"]
mod migration_compatibility;
#[path = "missing_aead_key_fatal.rs"]
mod missing_aead_key_fatal;
#[path = "multi_instance_storage_tail.rs"]
mod multi_instance_storage_tail;
#[path = "multi_instance_truncated_partial.rs"]
mod multi_instance_truncated_partial;
#[path = "multi_route_dispatch.rs"]
mod multi_route_dispatch;
#[path = "muse_subscription_usage.rs"]
mod muse_subscription_usage;
#[path = "native_cached_input_pricing.rs"]
mod native_cached_input_pricing;
#[path = "native_image_admission.rs"]
mod native_image_admission;
#[path = "notify_listener.rs"]
mod notify_listener;
#[path = "oauth_refresh.rs"]
mod oauth_refresh;
#[path = "oauth_usage_proxy.rs"]
mod oauth_usage_proxy;
#[path = "observation_failure_isolation.rs"]
mod observation_failure_isolation;
#[path = "openai_cache_keepalive.rs"]
mod openai_cache_keepalive;
#[path = "openai_cache_keepalive_support.rs"]
mod openai_cache_keepalive_support;
#[path = "openai_oauth_public_compat.rs"]
mod openai_oauth_public_compat;
#[path = "openai_oauth_public_media.rs"]
mod openai_oauth_public_media;
#[path = "openai_single_owner_routing.rs"]
mod openai_single_owner_routing;
#[path = "postgres_tls.rs"]
mod postgres_tls;
#[path = "preflight.rs"]
mod preflight;
#[path = "preflight_common.rs"]
mod preflight_common;
#[path = "prompt_cache_live_qa.rs"]
mod prompt_cache_live_qa;
#[path = "prompt_cache_observation_metrics.rs"]
mod prompt_cache_observation_metrics;
#[path = "provider_prefix_routes.rs"]
mod provider_prefix_routes;
#[path = "proxy_body_limits.rs"]
mod proxy_body_limits;
#[path = "proxy_error_fallbacks.rs"]
mod proxy_error_fallbacks;
#[path = "proxy_request_identity_and_gemini_errors.rs"]
mod proxy_request_identity_and_gemini_errors;
#[path = "reconcile_subscription_quota_hydration.rs"]
mod reconcile_subscription_quota_hydration;
#[path = "reconciliation.rs"]
mod reconciliation;
#[path = "reload_atomic_swap.rs"]
mod reload_atomic_swap;
#[path = "rfc_0002_fix_live_qa.rs"]
mod rfc_0002_fix_live_qa;
#[path = "scheduler_factory.rs"]
mod scheduler_factory;
#[path = "scheduler_init_hard_fail.rs"]
mod scheduler_init_hard_fail;
#[path = "scheduler_price_catalog_retry.rs"]
mod scheduler_price_catalog_retry;
#[path = "scheduler_startup_hard_fail.rs"]
mod scheduler_startup_hard_fail;
#[path = "scheduler_startup_no_migration_collision.rs"]
mod scheduler_startup_no_migration_collision;
#[path = "server_starts_and_responds.rs"]
mod server_starts_and_responds;
#[path = "shutdown_hook_completion.rs"]
mod shutdown_hook_completion;
#[path = "thinking_budget_service_tier_e2e.rs"]
mod thinking_budget_service_tier_e2e;
#[path = "tls_common.rs"]
mod tls_common;
#[path = "ulimit_low_warns.rs"]
mod ulimit_low_warns;
#[path = "upstream_health_multi_replica.rs"]
mod upstream_health_multi_replica;
#[path = "upstream_path_integrity.rs"]
mod upstream_path_integrity;
#[path = "upstream_rate_limit_persisted_end_to_end.rs"]
mod upstream_rate_limit_persisted_end_to_end;
#[path = "upstream_warmup_attempts_persist.rs"]
mod upstream_warmup_attempts_persist;
#[path = "upstream_warmup_logshape.rs"]
mod upstream_warmup_logshape;
#[path = "validate_fail_missing_tls.rs"]
mod validate_fail_missing_tls;
#[path = "validate_ok_config.rs"]
mod validate_ok_config;
#[path = "version_includes_sha.rs"]
mod version_includes_sha;
#[path = "wasm_host_adversarial_policy.rs"]
mod wasm_host_adversarial_policy;
#[path = "wasm_host_shape.rs"]
mod wasm_host_shape;
