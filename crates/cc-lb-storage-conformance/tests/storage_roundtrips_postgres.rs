#![cfg(feature = "postgres")]

use std::{
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use async_trait::async_trait;
use cc_lb_clock::{ClockHandle, SystemClock, TestClock};
use cc_lb_storage_api::{
    BackendKind, ChangeChannel, MetaStore, PluginRegistryStore, UpstreamCreate, UpstreamKind,
    UpstreamStore, UpstreamUpdate, WasmBlob, WasmRegistryEntryInput,
};
use cc_lb_storage_conformance::{
    harness::ConformanceBackend,
    scenarios::{
        anthropic_compatibility_kv_store, async_job_settlement_store,
        cache_keepalive_session_reads, organization_metadata_store, plan_tier_store,
        plugin_registry_store, pool_quota_history_store, price_catalog, principal_store,
        prompt_cache_observation_store, rbac_store, request_event_list, storage_roundtrips,
        storage_roundtrips_cache_split, storage_roundtrips_latency_stages,
        storage_roundtrips_upstream_diagnostics, upstream_affinity_store,
        upstream_api_key_stop_store, upstream_api_key_store, upstream_rate_limit_store,
        upstream_subscription_metadata_store, upstream_subscription_quota_store,
        usage_rollup_principal_costs, warmup_attempts_store,
    },
};
use cc_lb_storage_postgres::PostgresStorage;
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgListener, PgPoolOptions},
};
use tokio::{runtime::Runtime, sync::Barrier};

struct PostgresConformanceBackend {
    url: String,
    reused: tokio::sync::Mutex<Option<(crate::pg_template_helper::IsolatedPg, PostgresFixture)>>,
    schema_tainted: AtomicBool,
}

#[derive(Clone)]
struct PostgresFixture {
    options: PgConnectOptions,
    pool: PgPool,
}

static PRICE_CATALOG_SCENARIO_LOCK: Mutex<()> = Mutex::new(());
static USAGE_ROLLUP_SCENARIO_LOCK: Mutex<()> = Mutex::new(());

impl PostgresConformanceBackend {
    fn new(url: String) -> Self {
        Self {
            url,
            reused: tokio::sync::Mutex::new(None),
            schema_tainted: AtomicBool::new(false),
        }
    }

    async fn cleanup(&self) -> anyhow::Result<()> {
        let Some((isolated, fixture)) = self.reused.lock().await.take() else {
            return Ok(());
        };
        fixture.pool.close().await;
        isolated.drop().await
    }
}

#[async_trait]
impl ConformanceBackend for PostgresConformanceBackend {
    type Storage = PostgresStorage;
    type Fixture = PostgresFixture;

    async fn create_fixture(&self) -> anyhow::Result<Self::Fixture> {
        let mut reused = self.reused.lock().await;
        if let Some((_, existing)) = reused.as_ref()
            && !self.schema_tainted.swap(false, Ordering::SeqCst)
        {
            sqlx::raw_sql(
                "TRUNCATE TABLE \
                 api_key_concurrency_holds_v1, api_key_usage_flushes_v1, audit_log_v1, cache_keepalive_decisions, \
                 anthropic_compatibility_kv_v1, cache_keepalive_evidence, cache_keepalive_sessions, \
                 cache_keepalive_turns, config_draft_v1, config_history_v1, \
                 metadata_tier_mapping_override_v1, oauth_pkce_flows_v1, organization_metadata_v1, \
                 overview_excluded_error_rollups_v1, pool_subscription_quota_history_v1, \
                 pool_subscription_quota_history_v2, \
                 price_catalog_overlays_v1, price_catalog_snapshots_v1, principals_v1, prompt_cache_observations, \
                 provider_native_cache_observations, request_events_v1, \
                 upstream_plan_tier_history_v1, upstream_rate_limit_state_v1, \
                 upstream_subscription_metadata_v1, upstream_subscription_quota_checkpoints_v1, \
                 upstream_subscription_quota_latest_v1, usage_rollup_checkpoints_v1, \
                 usage_rollups_v2, api_key_usage_buckets_v1, managed_api_keys_v1, \
                 managed_api_key_index_v1, plugin_chains_v2, upstream_spec_v1, \
                 upstream_affinity_v1, upstream_api_key_details_v1, upstream_api_key_secret_v1, \
                 upstream_api_usage_v1, upstream_oauth_token_v1, upstream_status_v1, \
                 warmup_attempts_v1 RESTART IDENTITY CASCADE; \
                 DELETE FROM meta WHERE key NOT IN ('contract_version', 'backend_kind'); \
                 DELETE FROM default_principal_plugin_chains_v1 \
                 WHERE id != '00000000-0000-0000-0000-000000000102'::uuid; \
                 DELETE FROM wasm_registry_v2 \
                 WHERE original_filename != 'builtin://subscription-preference'; \
                 INSERT INTO default_principal_plugin_chains_v1 ( \
                     id, slot, order_value, wasm_registry_id, config, revision, created_at, updated_at \
                 ) \
                 SELECT \
                     '00000000-0000-0000-0000-000000000102'::uuid, \
                     'router', \
                     0, \
                     '00000000-0000-0000-0000-000000000002'::uuid, \
                     '{}'::jsonb, \
                     0, \
                     to_timestamp(0), \
                     to_timestamp(0) \
                 WHERE EXISTS ( \
                     SELECT 1 FROM wasm_registry_v2 \
                     WHERE id = '00000000-0000-0000-0000-000000000002'::uuid \
                 ) \
                 ON CONFLICT (id) DO NOTHING; \
                 DELETE FROM wasm_blobs_v2 \
                 WHERE NOT EXISTS (SELECT 1 FROM wasm_registry_v2 r \
                                   WHERE r.sha256 = wasm_blobs_v2.sha256); \
                 DELETE FROM plan_tier_ratio_history_v1 \
                 WHERE provenance NOT IN ('migration:0069_plan_tier_history', 'migration:0180_plan_tier_free'); \
                 UPDATE plan_tier_ratio_history_v1 \
                 SET effective_to_unix_millis = NULL \
                 WHERE provenance IN ('migration:0069_plan_tier_history', 'migration:0180_plan_tier_free'); \
                 UPDATE api_key_usage_writers_v1 \
                 SET writer_epoch = '00000000-0000-0000-0000-000000000000', \
                     lease_until_unix_secs = 9223372036854775807, last_flush_id = NULL;",
            )
            .execute(&existing.pool)
            .await?;
            return Ok(existing.clone());
        }
        if let Some((isolated, existing)) = reused.take() {
            existing.pool.close().await;
            isolated.drop().await?;
        }
        let isolated = crate::pg_template_helper::IsolatedPg::create_templated(&self.url).await?;
        let options = isolated.connect_options();
        let pool = match isolated.pool(8).await {
            Ok(pool) => pool,
            Err(error) => {
                let _ = isolated.drop().await;
                return Err(error);
            }
        };
        PostgresStorage::new(pool.clone(), system_clock())
            .initialize()
            .await?;
        let fixture = PostgresFixture { options, pool };
        *reused = Some((isolated, fixture.clone()));
        Ok(fixture)
    }

    async fn open(&self, fixture: &Self::Fixture) -> anyhow::Result<Self::Storage> {
        Ok(PostgresStorage::new(fixture.pool.clone(), system_clock()))
    }

    async fn open_independent(&self, fixture: &Self::Fixture) -> anyhow::Result<Self::Storage> {
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(fixture.options.clone())
            .await?;
        Ok(PostgresStorage::new(pool, system_clock()))
    }

    async fn teardown(&self, _fixture: Self::Fixture) -> anyhow::Result<()> {
        Ok(())
    }

    fn kind(&self) -> BackendKind {
        BackendKind::Postgres
    }

    async fn wait_for_events_visible_for_rollup(
        &self,
        storage: &Self::Storage,
    ) -> anyhow::Result<()> {
        for _ in 0..600 {
            let eligible = sqlx::query_scalar::<_, bool>(
                concat!("SELECT NOT EXISTS (SELECT 1 FROM request_events_v1 WHERE COALESCE(tx_id, '0'::xid8) >= ", include_str!("../../cc-lb-storage-postgres/src/adapter/event_horizon.sql"), ")"),
            )
            .bind(sqlx::query_scalar::<_, Vec<String>>(include_str!("../../cc-lb-storage-postgres/src/adapter/foreign_xids.sql")).fetch_one(storage.pool()).await?)
            .fetch_one(storage.pool())
            .await?;

            if eligible {
                return Ok(());
            }

            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }

        anyhow::bail!(
            "timed out waiting for seeded request events to fall below the Postgres snapshot xmin horizon"
        );
    }

    async fn execute_raw_sql(
        &self,
        storage: &Self::Storage,
        sql: &'static str,
    ) -> anyhow::Result<u64> {
        self.schema_tainted.store(true, Ordering::SeqCst);
        Ok(sqlx::query(sql)
            .execute(storage.pool())
            .await?
            .rows_affected())
    }
}

#[async_trait]
impl price_catalog::PriceCatalogCorruptionBackend for PostgresConformanceBackend {
    async fn corrupt_latest_price_catalog_hash(
        &self,
        fixture: &Self::Fixture,
    ) -> anyhow::Result<()> {
        let result = sqlx::query(
            "UPDATE price_catalog_snapshots_v1 SET payload_hash = $1 \
             WHERE id = (SELECT id FROM price_catalog_snapshots_v1 \
             ORDER BY fetched_at_ms DESC, id DESC LIMIT 1)",
        )
        .bind("corrupted-payload-hash")
        .execute(&fixture.pool)
        .await?;
        anyhow::ensure!(result.rows_affected() == 1, "expected one corrupted row");
        Ok(())
    }
}

#[test]
fn storage_roundtrips_postgres() {
    run_postgres_scenario("storage_roundtrips", storage_roundtrips::run_all);
}

#[test]
fn rbac_store_postgres() {
    run_postgres_scenario("rbac_store", rbac_store::run_all);
}

#[tokio::test]
async fn rbac_store_upgrades_from_prior_schema_postgres() -> anyhow::Result<()> {
    let Some(url) = postgres_url() else {
        eprintln!("skip: CI_POSTGRES_URL or PG_URL not set");
        return Ok(());
    };
    let isolated = crate::pg_template_helper::IsolatedPg::create_empty(&url).await?;
    let result = async {
        let pool = isolated.pool(2).await?;
        let result = async {
            {
                let mut conn = pool.acquire().await?;
                sqlx::migrate!("../cc-lb-storage-postgres/migrations")
                    .run_direct(Some(191), &mut *conn, false)
                    .await?;
            }
            let storage = PostgresStorage::new(pool.clone(), system_clock());
            rbac_store::upgrade_preserves_existing_rows(&storage).await
        }
        .await;
        pool.close().await;
        result
    }
    .await;
    let cleanup = isolated.drop().await;
    result?;
    cleanup
}

#[test]
fn config_draft_optimistic_revision_postgres() {
    run_postgres_scenario(
        "config_draft_optimistic_revision",
        cc_lb_storage_conformance::scenarios::revisioning_meta::config_draft_optimistic_revision,
    );
}

#[test]
fn config_history_cap_50_postgres() {
    run_postgres_scenario(
        "config_history_cap_50",
        cc_lb_storage_conformance::scenarios::revisioning_meta::config_history_cap_50,
    );
}

#[test]
fn config_history_mixed_releases_postgres() {
    run_postgres_scenario(
        "config_history_mixed_releases",
        cc_lb_storage_conformance::scenarios::revisioning_meta::config_history_mixed_releases,
    );
}

#[test]
fn config_last_validated_revision_postgres() {
    run_postgres_scenario(
        "config_last_validated_revision",
        cc_lb_storage_conformance::scenarios::revisioning_meta::config_last_validated_revision,
    );
}

#[test]
fn meta_compare_and_put_postgres() {
    run_postgres_scenario(
        "meta_compare_and_put",
        cc_lb_storage_conformance::scenarios::revisioning_meta::meta_compare_and_put,
    );
}

#[test]
fn meta_backend_kind_stamp_postgres() {
    run_postgres_scenario(
        "meta_backend_kind_stamp",
        cc_lb_storage_conformance::scenarios::revisioning_meta::meta_backend_kind_stamp,
    );
}

#[test]
fn meta_prefix_list_and_delete_postgres() {
    run_postgres_scenario(
        "meta_prefix_list_and_delete",
        cc_lb_storage_conformance::scenarios::revisioning_meta::meta_prefix_list_and_delete,
    );
}

#[test]
fn pool_quota_history_fable_roundtrip_postgres() {
    run_postgres_scenario(
        "pool_quota_history_fable_roundtrip",
        pool_quota_history_store::fable_roundtrip,
    );
}

#[test]
fn pool_quota_history_provider_isolation_roundtrip_postgres() {
    run_postgres_scenario(
        "pool_quota_history_provider_isolation_roundtrip",
        pool_quota_history_store::provider_isolation_roundtrip,
    );
}

#[test]
fn pool_quota_history_provider_prune_anchors_postgres() {
    run_postgres_scenario(
        "pool_quota_history_provider_prune_anchors",
        pool_quota_history_store::provider_prune_anchors,
    );
}

#[test]
fn pool_quota_history_provider_chart_gaps_and_peaks_postgres() {
    run_postgres_scenario(
        "pool_quota_history_provider_chart_gaps_and_peaks",
        pool_quota_history_store::provider_chart_gaps_and_peaks,
    );
}

#[test]
fn request_event_cache_split_round_trip_postgres() {
    run_postgres_scenario(
        "request_event_cache_split_round_trip",
        storage_roundtrips_cache_split::request_event_cache_split_round_trip,
    );
}

#[test]
fn request_event_upstream_diagnostics_round_trip_postgres() {
    run_postgres_scenario(
        "request_event_upstream_diagnostics_round_trip",
        storage_roundtrips_upstream_diagnostics::request_event_upstream_diagnostics_round_trip,
    );
}

#[test]
fn request_event_latency_stage_round_trip_postgres() {
    run_postgres_scenario(
        "request_event_latency_stage_round_trip",
        storage_roundtrips_latency_stages::request_event_latency_stage_round_trip,
    );
}

#[test]
fn request_event_harness_identity_round_trip_postgres() {
    run_postgres_scenario(
        "request_event_harness_identity_round_trip",
        request_event_list::request_event_harness_identity_round_trip,
    );
}

#[test]
fn request_event_list_projects_rows_and_preserves_detail_postgres() {
    run_postgres_scenario(
        "request_event_list_projects_rows_and_preserves_detail",
        request_event_list::request_event_list_projects_rows_and_preserves_detail,
    );
}

#[test]
fn request_event_list_model_filter_matches_case_insensitive_prefix_postgres() {
    run_postgres_scenario(
        "request_event_list_model_filter_matches_case_insensitive_prefix",
        request_event_list::request_event_list_model_filter_matches_case_insensitive_prefix,
    );
}

#[test]
fn request_event_audio_round_trip_and_filter_postgres() {
    run_postgres_scenario(
        "request_event_audio_round_trip_and_filter",
        request_event_list::request_event_audio_round_trip_and_filter,
    );
}

#[test]
fn request_event_histogram_splits_failures_postgres() {
    run_postgres_scenario(
        "request_event_histogram_splits_failures",
        request_event_list::request_event_histogram_splits_failures,
    );
}

#[test]
fn request_event_unrouted_rows_follow_ingress_provider_postgres() {
    run_postgres_scenario(
        "request_event_unrouted_rows_follow_ingress_provider",
        request_event_list::request_event_unrouted_rows_follow_ingress_provider,
    );
}

#[test]
fn request_event_kind_sets_filter_before_pagination_postgres() {
    run_postgres_scenario(
        "request_event_kind_sets_filter_before_pagination",
        request_event_list::request_event_kind_sets_filter_before_pagination,
    );
}

#[test]
fn usage_rollup_principal_cost_components_postgres() {
    run_postgres_usage_rollup_scenario(
        "usage_rollup_principal_cost_components",
        usage_rollup_principal_costs::principal_cost_components_aggregate_without_fabrication,
    );
}

#[test]
fn usage_rollup_pricing_completeness_postgres() {
    run_postgres_usage_rollup_scenario(
        "usage_rollup_pricing_completeness",
        cc_lb_storage_conformance::scenarios::usage_rollup_pricing_completeness::run_all,
    );
}

#[test]
fn cache_keepalive_batch_turn_reads_match_per_session_postgres() {
    run_postgres_scenario(
        "cache_keepalive_batch_turn_reads_match_per_session",
        cache_keepalive_session_reads::batch_turn_reads_match_canonical_per_session_reads,
    );
}

#[test]
fn cache_keepalive_request_markers_project_consistently_postgres() {
    run_postgres_scenario(
        "cache_keepalive_request_markers_project_consistently",
        cache_keepalive_session_reads::request_markers_project_consistently,
    );
}

#[test]
fn cache_keepalive_bounded_order_namespaces_postgres() {
    run_postgres_scenario(
        "cache_keepalive_bounded_order_namespaces",
        cache_keepalive_session_reads::bounded_order_namespaces,
    );
}

#[test]
fn plugin_registry_store_postgres() {
    run_postgres_scenario("plugin_registry_store", plugin_registry_store::run_all);
}

#[test]
fn plugin_registry_refcount_counts_chain_and_warmup_references_postgres() {
    run_postgres_scenario(
        "refcount_counts_chain_and_warmup_references",
        plugin_registry_store::refcount_counts_chain_and_warmup_references,
    );
}

#[test]
fn plugin_registry_replace_wasm_entry_preserves_id_and_references_postgres() {
    run_postgres_scenario(
        "replace_wasm_entry_preserves_id_and_references",
        plugin_registry_store::replace_wasm_entry_preserves_id_and_references,
    );
}

#[test]
fn plugin_registry_replace_rejects_removing_attached_router_slot_postgres() {
    run_postgres_scenario(
        "replace_wasm_entry_rejects_removing_attached_router_slot",
        plugin_registry_store::replace_wasm_entry_rejects_removing_attached_router_slot,
    );
}

#[test]
fn plugin_registry_replace_rejects_removing_attached_shape_slot_postgres() {
    run_postgres_scenario(
        "replace_wasm_entry_rejects_removing_attached_shape_slot",
        plugin_registry_store::replace_wasm_entry_rejects_removing_attached_shape_slot,
    );
}

#[test]
fn plugin_registry_replace_repairs_entry_without_attached_slot_postgres() {
    run_postgres_scenario(
        "replace_wasm_entry_repairs_entry_without_attached_slot",
        plugin_registry_store::replace_wasm_entry_repairs_entry_without_attached_slot,
    );
}

#[test]
fn plugin_registry_replace_wasm_entry_with_stale_revision_conflicts_postgres() {
    run_postgres_scenario(
        "replace_wasm_entry_with_stale_revision_conflicts",
        plugin_registry_store::replace_wasm_entry_with_stale_revision_conflicts,
    );
}

#[test]
fn plugin_registry_list_registry_references_returns_chain_and_warmup_postgres() {
    run_postgres_scenario(
        "list_registry_references_returns_chain_and_warmup",
        plugin_registry_store::list_registry_references_returns_chain_and_warmup,
    );
}

#[test]
fn plugin_registry_cascade_delete_registry_entry_removes_chain_warmup_and_blob_postgres() {
    run_postgres_scenario(
        "cascade_delete_registry_entry_removes_chain_warmup_and_blob",
        plugin_registry_store::cascade_delete_registry_entry_removes_chain_warmup_and_blob,
    );
}

#[test]
fn plugin_registry_cascade_delete_registry_entry_rejects_changed_fingerprint_postgres() {
    run_postgres_scenario(
        "cascade_delete_registry_entry_rejects_changed_fingerprint",
        plugin_registry_store::cascade_delete_registry_entry_rejects_changed_fingerprint,
    );
}

#[test]
fn plugin_registry_registry_by_id_returns_seeded_builtin_subscription_preference_postgres() {
    run_postgres_scenario(
        "registry_by_id_returns_seeded_builtin_subscription_preference",
        plugin_registry_store::registry_by_id_returns_seeded_builtin_subscription_preference,
    );
}

#[test]
fn plugin_registry_created_principal_has_builtin_subscription_preference_chain_entry_postgres() {
    run_postgres_scenario(
        "created_principal_has_builtin_subscription_preference_chain_entry",
        plugin_registry_store::created_principal_has_builtin_subscription_preference_chain_entry,
    );
}

#[test]
fn plugin_registry_list_orphan_blobs_returns_blobs_without_registry_postgres() {
    run_postgres_scenario(
        "list_orphan_blobs_returns_blobs_without_registry",
        plugin_registry_store::list_orphan_blobs_returns_blobs_without_registry,
    );
}

#[test]
fn plugin_registry_same_sha_metadata_mismatch_conflicts_postgres() {
    run_postgres_scenario(
        "same_sha_metadata_mismatch_conflicts",
        plugin_registry_store::same_sha_metadata_mismatch_conflicts,
    );
}

#[test]
fn plugin_registry_router_multi_entry_ordered_postgres() {
    run_postgres_scenario(
        "router_multi_entry_ordered",
        plugin_registry_store::router_multi_entry_ordered,
    );
}

#[test]
fn plugin_registry_insert_chain_entry_rejects_unknown_plugin_postgres() {
    run_postgres_scenario(
        "insert_chain_entry_rejects_unknown_plugin",
        plugin_registry_store::insert_chain_entry_rejects_unknown_plugin,
    );
}

#[test]
fn plugin_registry_insert_chain_entry_rejects_duplicate_for_shape_slot_postgres() {
    run_postgres_scenario(
        "insert_chain_entry_rejects_duplicate_for_shape_slot",
        plugin_registry_store::insert_chain_entry_rejects_duplicate_for_shape_slot,
    );
}

#[test]
fn plugin_registry_router_reorder_preserves_invariants_postgres() {
    run_postgres_scenario(
        "router_reorder_preserves_invariants",
        plugin_registry_store::router_reorder_preserves_invariants,
    );
}

#[test]
fn plugin_registry_shape_singleton_preserved_postgres() {
    run_postgres_scenario(
        "shape_singleton_preserved",
        plugin_registry_store::shape_singleton_preserved,
    );
}

#[test]
fn plugin_registry_concurrent_upload_returns_existed_once_postgres() {
    let Some(url) = postgres_url() else {
        eprintln!("skip: CI_POSTGRES_URL or PG_URL not set");
        return;
    };

    Runtime::new()
        .expect("tokio runtime")
        .block_on(concurrent_upload_returns_existed_once(url))
        .unwrap_or_else(|error| panic!("concurrent_upload_returns_existed_once postgres: {error}"));
}

#[test]
fn principal_allowed_upstreams_roundtrip_postgres() {
    run_postgres_scenario(
        "principal_allowed_upstreams_roundtrip",
        principal_store::principal_allowed_upstreams_roundtrip,
    );
}

#[test]
fn upstream_rate_limit_put_then_list_for_upstream_ids_roundtrip_postgres() {
    run_postgres_scenario(
        "upstream_rate_limit_put_then_list_for_upstream_ids_roundtrip",
        upstream_rate_limit_store::put_then_list_for_upstream_ids_roundtrip,
    );
}

#[test]
fn upstream_rate_limit_latest_write_wins_within_same_key_postgres() {
    run_postgres_scenario(
        "upstream_rate_limit_latest_write_wins_within_same_key",
        upstream_rate_limit_store::latest_write_wins_within_same_key,
    );
}

#[test]
fn upstream_rate_limit_latest_write_wins_within_same_key_forward_postgres() {
    run_postgres_scenario(
        "upstream_rate_limit_latest_write_wins_within_same_key_forward",
        upstream_rate_limit_store::latest_write_wins_within_same_key_forward,
    );
}

#[test]
fn upstream_rate_limit_empty_list_for_unknown_id_postgres() {
    run_postgres_scenario(
        "upstream_rate_limit_empty_list_for_unknown_id",
        upstream_rate_limit_store::empty_list_for_unknown_id,
    );
}

#[test]
fn anthropic_compatibility_kv_store_postgres() {
    run_postgres_scenario(
        "anthropic_compatibility_kv_store",
        anthropic_compatibility_kv_store::run_all,
    );
}

#[test]
fn upstream_subscription_quota_store_postgres() {
    run_postgres_scenario(
        "upstream_subscription_quota_store",
        upstream_subscription_quota_store::run_all,
    );
}

#[test]
fn oauth_import_clears_previous_account_quota_postgres() {
    run_postgres_scenario(
        "oauth_import_clears_previous_account_quota",
        upstream_subscription_quota_store::oauth_import_clears_previous_account_quota,
    );
}

#[test]
fn upstream_subscription_quota_credit_only_changes_create_checkpoints_postgres() {
    run_postgres_scenario(
        "upstream_subscription_quota_credit_only_changes_create_checkpoints",
        upstream_subscription_quota_store::credit_only_changes_create_checkpoints,
    );
}
#[test]
fn upstream_subscription_quota_effective_credit_checkpoint_history_postgres() {
    run_postgres_scenario(
        "upstream_subscription_quota_effective_credit_checkpoint_history",
        upstream_subscription_quota_store::effective_credit_checkpoint_history,
    );
}
#[test]
fn upstream_subscription_quota_absent_replaces_latest_without_erasing_history_postgres() {
    run_postgres_scenario(
        "upstream_subscription_quota_absent_replaces_latest_without_erasing_history",
        upstream_subscription_quota_store::absent_replaces_latest_without_erasing_history,
    );
}

#[test]
fn upstream_subscription_quota_absent_is_idempotent_postgres() {
    run_postgres_scenario(
        "upstream_subscription_quota_absent_is_idempotent",
        upstream_subscription_quota_store::absent_is_idempotent,
    );
}

#[test]
fn upstream_subscription_quota_checkpoint_writer_latest_freshness_postgres() {
    run_postgres_scenario(
        "upstream_subscription_quota_checkpoint_writer_latest_freshness",
        upstream_subscription_quota_store::checkpoint_writer_latest_freshness,
    );
}

#[test]
fn upstream_subscription_quota_checkpoint_writer_decrease_postgres() {
    run_postgres_scenario(
        "upstream_subscription_quota_checkpoint_writer_decrease",
        upstream_subscription_quota_store::checkpoint_writer_decrease,
    );
}

#[test]
fn upstream_subscription_quota_slim_checkpoints_select_per_source_left_anchors_postgres() {
    run_postgres_scenario(
        "upstream_subscription_quota_slim_checkpoints_select_per_source_left_anchors",
        upstream_subscription_quota_store::slim_checkpoints_select_per_source_left_anchors,
    );
}

#[test]
fn upstream_subscription_quota_checkpoint_history_postgres() {
    run_postgres_scenario(
        "upstream_subscription_quota_checkpoint_history",
        upstream_subscription_quota_store::checkpoint_history,
    );
}

#[test]
fn upstream_subscription_quota_aggregate_store_postgres() {
    run_postgres_usage_rollup_scenario(
        "upstream_subscription_quota_aggregate_store",
        upstream_subscription_quota_store::aggregate_store,
    );
}

#[test]
fn warmup_attempts_store_postgres() {
    run_postgres_scenario("warmup_attempts_store", |backend| async move {
        warmup_attempts_store::run_all(backend).await
    });
}

#[test]
fn upstream_subscription_metadata_store_postgres() {
    run_postgres_scenario(
        "upstream_subscription_metadata_store",
        upstream_subscription_metadata_store::run_all,
    );
}

#[test]
fn organization_metadata_store_postgres() {
    run_postgres_scenario(
        "organization_metadata_store",
        organization_metadata_store::run_all,
    );
}

#[test]
fn plan_tier_store_postgres() {
    run_postgres_scenario("plan_tier_store", plan_tier_store::run_all);
}

#[tokio::test]
async fn gemini_hints_propagate_without_tables_or_admin_reload_postgres() -> anyhow::Result<()> {
    use cc_lb_storage_api::RuntimeChangeNotifier;
    use tokio_util::sync::CancellationToken;

    let Some(url) = postgres_url() else {
        eprintln!("skip: CI_POSTGRES_URL or PG_URL not set");
        return Ok(());
    };
    // LISTEN is database-wide. An empty database also rules out a table dependency.
    let db = crate::pg_template_helper::IsolatedPg::create_empty(&url).await?;
    let result = async {
        let publisher = PostgresStorage::new(db.pool(2).await?, system_clock());
        let peer = PostgresStorage::new_with_listener_pool(
            db.pool(1).await?,
            db.pool(1).await?,
            system_clock(),
        );
        let mut changes = peer.subscribe().await?;
        let exercise = async {
            // The notifier emits this only after LISTEN has completed.
            anyhow::ensure!(changes.recv().await?.payload == "postgres-listener-established");
            exercise_gemini_hints(&publisher, &peer).await?;
            // Use an ordered notification as a barrier, not a negative timeout.
            sqlx::query("SELECT pg_notify($1, 'after-hints')")
                .bind(ChangeChannel::Upstream.postgres_channel())
                .execute(publisher.pool())
                .await?;
            let event = changes.recv().await?;
            anyhow::ensure!(
                event.channel == ChangeChannel::Upstream && event.payload == "after-hints"
            );
            Ok(())
        };
        tokio::select! {
            result = peer.run(CancellationToken::new()) => anyhow::bail!("listener exited: {result:?}"),
            result = tokio::time::timeout(std::time::Duration::from_secs(15), exercise) => result?,
        }
    }
    .await;
    db.drop().await?;
    result
}

async fn exercise_gemini_hints(
    publisher: &PostgresStorage,
    peer: &PostgresStorage,
) -> anyhow::Result<()> {
    use cc_lb_storage_api::{GeminiCacheHint, PromptCacheObservationStore, StorageError};
    use tokio::sync::broadcast::error::RecvError;

    const CHANNEL: &str = "cc_lb_gemini_hints_v1";
    let mut fast = peer.subscribe_gemini_hints().expect("Postgres hints");
    let mut slow = fast.resubscribe();
    let mut wire = PgListener::connect_with(publisher.pool()).await?;
    wire.listen(CHANNEL).await?;
    let mut batch: Vec<_> = (0..16)
        .map(|i| GeminiCacheHint {
            upstream_id: uuid::Uuid::from_u128(1),
            scope: format!("sha256:{}", "a".repeat(64)),
            prefix: format!("sha256:{i:064x}"),
            prompt_tokens: 8192,
            read_tokens: Some(4096),
            observed_at_ms: 1_700_000_000_000,
        })
        .collect();
    publisher.publish_gemini_hints(&batch).await?;
    let notification = wire.recv().await?;
    anyhow::ensure!(serde_json::from_str::<Vec<GeminiCacheHint>>(notification.payload())? == batch);
    drop(wire);
    for hint in &batch {
        anyhow::ensure!(fast.recv().await? == *hint);
    }

    let mut malformed = batch[..2].to_vec();
    malformed[1].scope = "raw-project".into();
    let oversized = vec![batch[0].clone(); 17];
    for invalid in [&[][..], &malformed, &oversized] {
        anyhow::ensure!(matches!(
            publisher.publish_gemini_hints(invalid).await,
            Err(StorageError::InvalidInput { .. })
        ));
    }
    for payload in [
        "{".to_owned(),
        serde_json::to_string(&malformed)?,
        serde_json::to_string(&oversized)?,
    ] {
        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(CHANNEL)
            .bind(payload)
            .execute(publisher.pool())
            .await?;
    }

    // Drain one subscriber while the other falls behind the 1024-hint ring.
    for _ in 0..64 {
        for hint in &mut batch {
            hint.observed_at_ms += 1;
        }
        publisher.publish_gemini_hints(&batch).await?;
        for hint in &batch {
            anyhow::ensure!(fast.recv().await? == *hint);
        }
    }
    anyhow::ensure!(matches!(slow.recv().await, Err(RecvError::Lagged(_))));
    let mut last = batch.pop().unwrap();
    last.read_tokens = None;
    publisher
        .publish_gemini_hints(std::slice::from_ref(&last))
        .await?;
    anyhow::ensure!(fast.recv().await? == last);
    loop {
        match slow.recv().await {
            Ok(hint) if hint == last => break,
            Ok(_) | Err(RecvError::Lagged(_)) => continue,
            Err(RecvError::Closed) => anyhow::bail!("hint listener closed after lag"),
        }
    }
    Ok(())
}

macro_rules! prompt_cache_observation_postgres_test {
    ($test_name:ident, $scenario:ident) => {
        #[test]
        fn $test_name() {
            run_postgres_scenario(stringify!($scenario), |backend| async move {
                prompt_cache_observation_store::$scenario(backend, prompt_cache_clock()).await
            });
        }
    };
}

prompt_cache_observation_postgres_test!(
    prompt_cache_observation_upsert_then_list_returns_active_only_postgres,
    upsert_then_list_returns_active_only
);
prompt_cache_observation_postgres_test!(
    prompt_cache_observation_asymmetric_ttl_snapshot_visibility_postgres,
    asymmetric_ttl_snapshot_visibility
);
prompt_cache_observation_postgres_test!(
    prompt_cache_observation_purge_expired_before_removes_only_expired_postgres,
    purge_expired_before_removes_only_expired
);
prompt_cache_observation_postgres_test!(
    prompt_cache_observation_provider_unknown_expiry_is_retained_and_not_active_postgres,
    provider_unknown_expiry_is_retained_and_not_active
);
prompt_cache_observation_postgres_test!(
    prompt_cache_observation_provider_newer_unreported_counts_replace_prior_counts_postgres,
    provider_newer_unreported_counts_replace_prior_counts
);
prompt_cache_observation_postgres_test!(
    prompt_cache_observation_hydrate_after_restart_filters_expired_postgres,
    hydrate_after_restart_filters_expired
);
prompt_cache_observation_postgres_test!(
    prompt_cache_observation_observation_list_is_sorted_postgres,
    observation_list_is_sorted
);
prompt_cache_observation_postgres_test!(
    prompt_cache_observation_cross_model_same_prefix_keeps_both_rows_postgres,
    cross_model_same_prefix_keeps_both_rows
);
prompt_cache_observation_postgres_test!(
    prompt_cache_observation_upsert_stale_write_does_not_regress_postgres,
    upsert_stale_write_does_not_regress
);
prompt_cache_observation_postgres_test!(
    prompt_cache_observation_upsert_newer_write_overwrites_postgres,
    upsert_newer_write_overwrites
);
prompt_cache_observation_postgres_test!(
    prompt_cache_observation_upsert_tiebreak_keeps_coherent_winner_postgres,
    upsert_tiebreak_keeps_coherent_winner
);
prompt_cache_observation_postgres_test!(
    prompt_cache_observation_list_active_for_candidates_isolates_candidates_postgres,
    list_active_for_candidates_isolates_candidates
);
prompt_cache_observation_postgres_test!(
    prompt_cache_observation_concurrent_upserts_keep_freshest_postgres,
    concurrent_upserts_keep_freshest
);

#[test]
fn price_catalog_roundtrip_smoke_postgres() {
    run_postgres_price_scenario(
        "price_catalog_roundtrip_smoke",
        price_catalog::roundtrip_smoke,
    );
}

#[test]
fn price_catalog_put_same_payload_twice_updates_fetched_at_postgres() {
    run_postgres_price_scenario(
        "price_catalog_put_same_payload_twice_updates_fetched_at",
        price_catalog::put_same_payload_twice_updates_fetched_at,
    );
}

#[test]
fn price_catalog_corrupted_payload_hash_is_rejected_postgres() {
    run_postgres_price_scenario(
        "price_catalog_corrupted_payload_hash_is_rejected",
        price_catalog::corrupted_payload_hash_is_rejected,
    );
}

#[test]
fn wif_billing_identity_fence_postgres() {
    run_postgres_scenario(
        "wif_billing_identity_fence",
        cc_lb_storage_conformance::scenarios::wif_identity_fences::billing_fence,
    );
}

#[test]
fn wif_vertex_target_parity_postgres() {
    run_postgres_scenario(
        "wif_vertex_target_parity",
        cc_lb_storage_conformance::scenarios::wif_identity_fences::vertex_target_parity,
    );
}

#[test]
fn vertex_fallback_locations_postgres() {
    run_postgres_scenario(
        "vertex_fallback_locations",
        cc_lb_storage_conformance::scenarios::wif_identity_fences::vertex_fallback_locations,
    );
}

#[test]
fn wif_verified_recovery_postgres() {
    run_postgres_scenario(
        "wif_verified_recovery",
        cc_lb_storage_conformance::scenarios::wif_identity_fences::verified_recovery,
    );
}

macro_rules! upstream_api_key_stop_store_postgres_test {
    ($test_name:ident, $scenario:ident) => {
        #[test]
        fn $test_name() {
            run_postgres_scenario(
                stringify!($scenario),
                upstream_api_key_stop_store::$scenario,
            );
        }
    };
}

upstream_api_key_stop_store_postgres_test!(
    api_key_stop_record_fenced_idempotent_invalid_dominates_postgres,
    record_is_fenced_idempotent_and_invalid_dominates
);
upstream_api_key_stop_store_postgres_test!(
    api_key_stop_secret_rotation_clears_cosmetic_edit_retains_postgres,
    secret_rotation_clears_and_cosmetic_edit_retains
);
upstream_api_key_stop_store_postgres_test!(
    api_key_stop_vertex_auth_rejection_follows_the_target_postgres,
    vertex_auth_rejection_follows_the_target
);
upstream_api_key_stop_store_postgres_test!(
    api_key_stop_disabled_keeps_stop_skips_probes_postgres,
    disabled_upstream_keeps_stop_but_skips_probes
);
upstream_api_key_stop_store_postgres_test!(
    api_key_stop_probe_claim_exclusive_outcomes_fenced_postgres,
    probe_claim_is_exclusive_and_outcomes_are_fenced
);
upstream_api_key_stop_store_postgres_test!(
    api_key_stop_probe_outcomes_reschedule_recover_invalidate_postgres,
    probe_outcomes_reschedule_recover_and_invalidate
);
upstream_api_key_stop_store_postgres_test!(
    api_key_stop_expedite_and_clear_invalid_guarded_postgres,
    expedite_and_clear_invalid_are_guarded
);
upstream_api_key_stop_store_postgres_test!(
    api_key_stop_survives_restart_postgres,
    stops_survive_restart
);
upstream_api_key_stop_store_postgres_test!(
    wif_billing_stop_follows_identity_postgres,
    wif_billing_stop_follows_identity
);
upstream_api_key_stop_store_postgres_test!(
    wif_backfill_is_one_shot_and_identity_fenced_postgres,
    wif_backfill_is_one_shot_and_identity_fenced
);
upstream_api_key_stop_store_postgres_test!(
    wif_delegated_exchange_restores_only_the_claimed_credential_postgres,
    wif_delegated_exchange_restores_only_the_claimed_credential
);
upstream_api_key_stop_store_postgres_test!(
    wif_terminal_auth_suspends_automated_requests_postgres,
    wif_terminal_auth_suspends_automated_requests
);

macro_rules! upstream_api_key_store_postgres_test {
    ($test_name:ident, $scenario:ident) => {
        #[test]
        fn $test_name() {
            run_postgres_scenario(stringify!($scenario), upstream_api_key_store::$scenario);
        }
    };
}

upstream_api_key_store_postgres_test!(
    upstream_api_key_sto05_upd08_workspace_id_tri_state_postgres,
    sto05_upd08_workspace_id_tri_state_bumps_revision
);
upstream_api_key_store_postgres_test!(
    upstream_api_key_sto04_details_crud_postgres,
    sto04_details_create_get_list_update_conflict
);
upstream_api_key_store_postgres_test!(
    upstream_api_key_acc08_capabilities_json_roundtrip_postgres,
    acc08_capabilities_json_roundtrip_all_values
);
upstream_api_key_store_postgres_test!(
    upstream_api_key_conc07_column_scoped_writes_postgres,
    conc07_access_and_poll_writes_are_column_scoped
);
upstream_api_key_store_postgres_test!(
    upstream_api_key_conc07_concurrent_writes_survive_postgres,
    conc07_concurrent_access_and_poll_writes_both_survive
);
upstream_api_key_store_postgres_test!(
    upstream_api_key_conc07_same_second_recheck_postgres,
    conc07_same_second_recheck_rejects_stale_demotion
);
upstream_api_key_store_postgres_test!(
    upstream_api_key_pol07_failure_counter_postgres,
    pol07_failure_counter_and_schedule_persist
);
upstream_api_key_store_postgres_test!(
    upstream_api_key_pol05_bucket_upsert_postgres,
    pol05_bucket_upsert_is_idempotent_and_latest_wins
);
upstream_api_key_store_postgres_test!(
    upstream_api_key_sto04_poll_candidates_postgres,
    sto04_poll_candidate_query_filters
);
upstream_api_key_store_postgres_test!(
    upstream_api_key_sto04_poll_candidates_rotate_postgres,
    sto04_poll_candidates_rotate_past_the_limit
);
upstream_api_key_store_postgres_test!(
    upstream_api_key_acc06_delete_semantics_postgres,
    acc06_soft_and_hard_delete_semantics
);
upstream_api_key_store_postgres_test!(
    upstream_api_key_sto06_time_roundtrip_postgres,
    sto06_unix_seconds_roundtrip_exactly
);
upstream_api_key_store_postgres_test!(
    upstream_api_key_prune_bounded_postgres,
    prune_upstream_api_usage_is_bounded
);
upstream_api_key_store_postgres_test!(
    upstream_api_key_reset_poll_state_postgres,
    reset_poll_state_keeps_usage_rows
);
upstream_api_key_store_postgres_test!(
    postgres_anthropic_wif_poll_claim_and_attribution,
    anthropic_wif_poll_claim_and_attribution
);
upstream_api_key_store_postgres_test!(
    upstream_api_key_conc_poll_claim_two_claimers_postgres,
    conc_poll_claim_two_claimers_one_wins
);
upstream_api_key_store_postgres_test!(
    upstream_api_key_conc_poll_claim_stale_completion_postgres,
    conc_poll_claim_stale_completion_rejected
);
upstream_api_key_store_postgres_test!(
    upstream_api_key_conc_poll_claim_disabled_postgres,
    conc_poll_claim_and_completion_reject_disabled_upstream
);
upstream_api_key_store_postgres_test!(
    upstream_api_key_conc_poll_claim_lease_expiry_postgres,
    conc_poll_claim_lease_expiry_is_reclaimable
);
upstream_api_key_store_postgres_test!(
    upstream_api_key_pol_completion_never_shortens_retry_after_postgres,
    pol_completion_never_shortens_retry_after
);
upstream_api_key_store_postgres_test!(
    upstream_api_key_conc_access_write_releases_poll_claim_postgres,
    conc_access_write_releases_poll_claim
);

/// STO-05: a workspace-only update bumps `spec_revision` and publishes the
/// upstream NOTIFY that drives Postgres rebinds.
#[test]
fn upstream_api_key_sto05_workspace_update_notifies_postgres() {
    let Some(url) = postgres_url() else {
        eprintln!("skip: CI_POSTGRES_URL or PG_URL not set");
        return;
    };
    Runtime::new()
        .expect("tokio runtime")
        .block_on(async move {
            let backend = PostgresConformanceBackend::new(url);
            let fixture = backend.create_fixture().await?;
            let result = workspace_update_notifies(&backend, &fixture).await;
            let cleanup = backend.cleanup().await;
            result?;
            cleanup
        })
        .unwrap_or_else(|error| panic!("sto05 workspace notify postgres: {error}"));
}

async fn workspace_update_notifies(
    backend: &PostgresConformanceBackend,
    fixture: &PostgresFixture,
) -> anyhow::Result<()> {
    let storage = backend.open(fixture).await?;
    let created = UpstreamStore::create(
        &storage,
        UpstreamCreate {
            id: uuid::Uuid::new_v4(),
            name: "sto05-notify".to_owned(),
            kind: UpstreamKind::AnthropicApiKey,
            base_url: None,
            api_key_ciphertext: Some(vec![1, 2, 3]),
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            api_key_access: None,
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
        },
    )
    .await?;
    let mut listener = PgListener::connect_with(&fixture.pool).await?;
    listener
        .listen(ChangeChannel::Upstream.postgres_channel())
        .await?;
    let updated = UpstreamStore::update(
        &storage,
        created.id,
        created.revision,
        UpstreamUpdate {
            workspace_id: Some(Some("wrkspc_notify".to_owned())),
            ..UpstreamUpdate::default()
        },
    )
    .await?;
    anyhow::ensure!(
        updated.revision == created.revision + 1,
        "workspace update bumps spec_revision"
    );
    // The channel is database-wide; sibling tests may notify other ids.
    let expected = created.id.to_string();
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let notification = listener.recv().await?;
            if notification.payload() == expected {
                return anyhow::Ok(());
            }
        }
    })
    .await??;
    Ok(())
}

/// One column, normalized across backends: SQLite `INTEGER` covers Postgres
/// `bigint`/`integer`/`boolean`, and `TEXT` covers `text`/`uuid`.
#[derive(Debug, PartialEq, Eq)]
struct ColumnShape {
    name: String,
    family: String,
    not_null: bool,
    default: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct TableShape {
    columns: Vec<ColumnShape>,
    primary_key: Vec<String>,
    /// `(column, referenced table, referenced column, on delete)`.
    foreign_keys: Vec<(String, String, String, String)>,
    indexes: Vec<String>,
}

const API_KEY_TABLES: [&str; 2] = ["upstream_api_key_details_v1", "upstream_api_usage_v1"];

/// STO-03: a fresh install gives both backends the same columns,
/// nullability, defaults, primary keys, and cascading foreign keys.
#[test]
fn upstream_api_key_sto03_fresh_schema_parity_postgres() {
    let Some(url) = postgres_url() else {
        eprintln!("skip: CI_POSTGRES_URL or PG_URL not set");
        return;
    };
    Runtime::new()
        .expect("tokio runtime")
        .block_on(async move {
            let backend = PostgresConformanceBackend::new(url);
            let fixture = backend.create_fixture().await?;
            let result = fresh_schema_parity(&fixture.pool).await;
            let cleanup = backend.cleanup().await;
            result?;
            cleanup
        })
        .unwrap_or_else(|error| panic!("sto03 schema parity: {error}"));
}

async fn fresh_schema_parity(postgres: &PgPool) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let sqlite_url = format!("sqlite://{}", dir.path().join("fresh.sqlite").display());
    let sqlite = cc_lb_storage_sqlite::open_sqlite(&sqlite_url, system_clock()).await?;
    sqlite.initialize().await?;
    let sqlite_pool = sqlite.pool();

    for table in API_KEY_TABLES {
        let sqlite_shape = sqlite_table_shape(sqlite_pool, table).await?;
        let postgres_shape = postgres_table_shape(postgres, table).await?;
        anyhow::ensure!(
            sqlite_shape == postgres_shape,
            "{table} differs:\nsqlite   {sqlite_shape:?}\npostgres {postgres_shape:?}"
        );
        anyhow::ensure!(
            sqlite_shape.foreign_keys
                == [(
                    "upstream_id".to_owned(),
                    "upstream_spec_v1".to_owned(),
                    "id".to_owned(),
                    "CASCADE".to_owned()
                )],
            "{table} cascades from upstream_spec_v1"
        );
    }
    let sqlite_workspace = sqlite_table_shape(sqlite_pool, "upstream_spec_v1")
        .await?
        .columns
        .into_iter()
        .find(|column| column.name == "workspace_id");
    let postgres_workspace = postgres_table_shape(postgres, "upstream_spec_v1")
        .await?
        .columns
        .into_iter()
        .find(|column| column.name == "workspace_id");
    let expected = ColumnShape {
        name: "workspace_id".to_owned(),
        family: "text".to_owned(),
        not_null: false,
        default: None,
    };
    anyhow::ensure!(
        sqlite_workspace.as_ref() == Some(&expected) && postgres_workspace == sqlite_workspace,
        "workspace_id: sqlite {sqlite_workspace:?} postgres {postgres_workspace:?}"
    );
    Ok(())
}

async fn sqlite_table_shape(pool: &sqlx::SqlitePool, table: &str) -> anyhow::Result<TableShape> {
    use sqlx::Row as _;

    let rows = sqlx::query(
        "SELECT name, type, \"notnull\", dflt_value, pk FROM pragma_table_info(?) ORDER BY cid",
    )
    .bind(table)
    .fetch_all(pool)
    .await?;
    let mut columns = Vec::with_capacity(rows.len());
    let mut primary_key = Vec::new();
    for row in rows {
        let name: String = row.try_get("name")?;
        let declared: String = row.try_get("type")?;
        let pk: i64 = row.try_get("pk")?;
        if pk > 0 {
            primary_key.push((pk, name.clone()));
        }
        columns.push(ColumnShape {
            family: type_family(&declared),
            // A single-column TEXT PRIMARY KEY is NOT NULL in meaning.
            not_null: row.try_get::<i64, _>("notnull")? != 0 || pk > 0,
            default: row
                .try_get::<Option<String>, _>("dflt_value")?
                .map(|value| normalize_default(&value)),
            name,
        });
    }
    primary_key.sort();
    let foreign_keys = sqlx::query_as::<_, (String, String, String, String)>(
        "SELECT \"from\", \"table\", \"to\", on_delete FROM pragma_foreign_key_list(?) ORDER BY \"from\"",
    )
    .bind(table)
    .fetch_all(pool)
    .await?;
    let indexes = sqlx::query_scalar::<_, String>(
        "SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = ? AND sql IS NOT NULL ORDER BY name",
    )
    .bind(table)
    .fetch_all(pool)
    .await?;
    Ok(TableShape {
        columns,
        primary_key: primary_key.into_iter().map(|(_, name)| name).collect(),
        foreign_keys,
        indexes,
    })
}

async fn postgres_table_shape(pool: &PgPool, table: &str) -> anyhow::Result<TableShape> {
    let rows = sqlx::query_as::<_, (String, String, String, Option<String>)>(
        "SELECT column_name::text, data_type::text, is_nullable::text, column_default::text \
         FROM information_schema.columns \
         WHERE table_schema = current_schema() AND table_name = $1 \
         ORDER BY ordinal_position",
    )
    .bind(table)
    .fetch_all(pool)
    .await?;
    let columns = rows
        .into_iter()
        .map(|(name, data_type, nullable, default)| {
            Ok(ColumnShape {
                family: type_family(&data_type),
                not_null: nullable == "NO",
                default: default.map(|value| normalize_default(&value)),
                name,
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let primary_key = sqlx::query_scalar::<_, String>(
        "SELECT a.attname::text \
         FROM pg_index i \
         JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
         WHERE i.indrelid = (current_schema() || '.' || $1)::regclass AND i.indisprimary \
         ORDER BY array_position(i.indkey::int2[], a.attnum)",
    )
    .bind(table)
    .fetch_all(pool)
    .await?;
    let foreign_keys = sqlx::query_as::<_, (String, String, String, String)>(
        "SELECT kcu.column_name::text, ccu.table_name::text, ccu.column_name::text, rc.delete_rule::text \
         FROM information_schema.referential_constraints rc \
         JOIN information_schema.key_column_usage kcu \
           ON kcu.constraint_name = rc.constraint_name AND kcu.constraint_schema = rc.constraint_schema \
         JOIN information_schema.constraint_column_usage ccu \
           ON ccu.constraint_name = rc.unique_constraint_name AND ccu.constraint_schema = rc.unique_constraint_schema \
         WHERE kcu.table_schema = current_schema() AND kcu.table_name = $1 \
         ORDER BY kcu.column_name",
    )
    .bind(table)
    .fetch_all(pool)
    .await?;
    let indexes = sqlx::query_scalar::<_, String>(
        "SELECT indexname::text FROM pg_indexes \
         WHERE schemaname = current_schema() AND tablename = $1 \
           AND indexname NOT IN ( \
               SELECT conname FROM pg_constraint \
               WHERE conrelid = (current_schema() || '.' || $1)::regclass AND contype = 'p') \
         ORDER BY indexname",
    )
    .bind(table)
    .fetch_all(pool)
    .await?;
    Ok(TableShape {
        columns,
        primary_key,
        foreign_keys,
        indexes,
    })
}

/// Unmapped types keep their declared spelling, so they only match the same
/// spelling on the other backend.
fn type_family(declared: &str) -> String {
    match declared.to_ascii_lowercase().as_str() {
        "integer" | "bigint" | "boolean" => "int".to_owned(),
        "text" | "uuid" => "text".to_owned(),
        other => other.to_owned(),
    }
}

fn normalize_default(value: &str) -> String {
    value.trim_end_matches("::text").to_owned()
}

fn run_postgres_usage_rollup_scenario<F, Fut>(name: &str, scenario: F)
where
    F: FnOnce(Arc<PostgresConformanceBackend>) -> Fut,
    Fut: Future<Output = anyhow::Result<()>>,
{
    let _guard = USAGE_ROLLUP_SCENARIO_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    run_postgres_scenario(name, scenario);
}

fn run_postgres_price_scenario<F, Fut>(name: &str, scenario: F)
where
    F: FnOnce(Arc<PostgresConformanceBackend>) -> Fut,
    Fut: Future<Output = anyhow::Result<()>>,
{
    let _guard = PRICE_CATALOG_SCENARIO_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    run_postgres_scenario(name, scenario);
}

fn run_postgres_scenario<F, Fut>(name: &str, scenario: F)
where
    F: FnOnce(Arc<PostgresConformanceBackend>) -> Fut,
    Fut: Future<Output = anyhow::Result<()>>,
{
    let Some(url) = postgres_url() else {
        eprintln!("skip: CI_POSTGRES_URL or PG_URL not set");
        return;
    };

    Runtime::new()
        .expect("tokio runtime")
        .block_on(async move {
            let backend = Arc::new(PostgresConformanceBackend::new(url));
            let result = scenario(Arc::clone(&backend)).await;
            let cleanup = backend.cleanup().await;
            result?;
            cleanup
        })
        .unwrap_or_else(|error| panic!("{name} postgres: {error}"));
}

fn prompt_cache_clock() -> ClockHandle {
    Arc::new(TestClock::new_at_secs(1_700_000_000))
}

fn system_clock() -> ClockHandle {
    Arc::new(SystemClock)
}

fn postgres_url() -> Option<String> {
    std::env::var("CI_POSTGRES_URL")
        .ok()
        .or_else(|| std::env::var("PG_URL").ok())
}

async fn concurrent_upload_returns_existed_once(url: String) -> anyhow::Result<()> {
    let backend = PostgresConformanceBackend::new(url);
    let fixture = backend.create_fixture().await?;
    let result = concurrent_upload_returns_existed_once_on_fixture(&backend, &fixture).await;
    let cleanup = backend.cleanup().await;
    result?;
    cleanup?;
    Ok(())
}

async fn concurrent_upload_returns_existed_once_on_fixture(
    backend: &PostgresConformanceBackend,
    fixture: &PostgresFixture,
) -> anyhow::Result<()> {
    let first_storage = backend.open(fixture).await?;
    let second_storage = backend.open(fixture).await?;
    let blob = WasmBlob {
        sha256: [42; 32],
        bytes: b"concurrent-upload".to_vec(),
        size_bytes: b"concurrent-upload".len() as u64,
    };
    let input = WasmRegistryEntryInput {
        name: "plugin-concurrent-upload".to_owned(),
        version: None,
        original_filename: "plugin-concurrent-upload.wasm".to_owned(),
        label: None,
        uploaded_at_unix_secs: 1_800_000_100,
        uploaded_by_admin_id: uuid::Uuid::new_v4(),
        description: "concurrent upload".to_owned(),
        usage: "test fixture".to_owned(),
        hook_metadata: Default::default(),
        supported_slots: Vec::new(),
    };

    let barrier = Arc::new(Barrier::new(2));
    let first_barrier = barrier.clone();
    let second_barrier = barrier.clone();
    let first_blob = blob.clone();
    let first_input = input.clone();
    let first = tokio::spawn(async move {
        first_barrier.wait().await;
        first_storage
            .persist_wasm_upload(first_blob, first_input)
            .await
    });
    let second = tokio::spawn(async move {
        second_barrier.wait().await;
        second_storage.persist_wasm_upload(blob, input).await
    });

    let results = [first.await??, second.await??];
    anyhow::ensure!(
        results[0].0.id == results[1].0.id,
        "concurrent uploads return the same registry id"
    );
    anyhow::ensure!(
        results[0].0.sha256 == results[1].0.sha256,
        "concurrent uploads return the same sha"
    );
    let mut existed = results
        .iter()
        .map(|(_entry, did_exist)| *did_exist)
        .collect::<Vec<_>>();
    existed.sort();
    anyhow::ensure!(
        existed == [false, true],
        "exactly one upload reports existed"
    );
    Ok(())
}

#[test]
fn async_job_settlement_concurrent_claim_once_postgres() {
    run_postgres_scenario(
        "async_job_settlement_concurrent_claim_once",
        async_job_settlement_store::concurrent_settlement_is_claimed_once,
    );
}

#[test]
fn async_job_settlement_scoped_to_exact_job_postgres() {
    run_postgres_scenario(
        "async_job_settlement_scoped_to_exact_job",
        async_job_settlement_store::settlement_is_scoped_to_the_exact_job,
    );
}

#[test]
fn async_job_settlement_survives_restart_postgres() {
    run_postgres_scenario(
        "async_job_settlement_survives_restart",
        async_job_settlement_store::settlements_survive_restart,
    );
}

#[test]
fn async_job_settlement_prune_postgres() {
    run_postgres_scenario(
        "async_job_settlement_prune",
        async_job_settlement_store::prune_removes_only_expired_jobs_in_batches,
    );
}

#[test]
fn upstream_affinity_unbind_exact_resource_postgres() {
    run_postgres_scenario(
        "upstream_affinity_unbind_exact_resource",
        upstream_affinity_store::unbind_removes_only_the_exact_resource,
    );
}

#[test]
fn upstream_affinity_muse_follows_account_postgres() {
    run_postgres_scenario(
        "upstream_affinity_muse_follows_account",
        upstream_affinity_store::muse_bindings_follow_the_account,
    );
}

#[test]
fn upstream_affinity_gemini_resources_postgres() {
    run_postgres_scenario(
        "upstream_affinity_gemini_resources",
        upstream_affinity_store::gemini_resources_follow_the_owner_identity,
    );
}
