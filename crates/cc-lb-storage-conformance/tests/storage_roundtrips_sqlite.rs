#![cfg(feature = "sqlite")]

use std::{
    future::Future,
    path::PathBuf,
    sync::{Arc, OnceLock},
};

use async_trait::async_trait;
use cc_lb_clock::{ClockHandle, SystemClock, TestClock};
use cc_lb_storage_api::{BackendKind, MetaStore};
use cc_lb_storage_conformance::{
    harness::ConformanceBackend,
    scenarios::{
        anthropic_compatibility_kv_store, async_job_settlement_store, atomicity,
        cache_keepalive_session_reads, managed_keys, organization_metadata_store, plan_tier_store,
        plugin_registry_store, pool_quota_history_store, price_catalog, principal_store,
        prompt_cache_observation_store, rbac_store, request_event_list, storage_roundtrips,
        storage_roundtrips_cache_split, storage_roundtrips_latency_stages,
        storage_roundtrips_upstream_diagnostics, upstream_affinity_store,
        upstream_api_key_stop_store, upstream_api_key_store, upstream_rate_limit_store,
        upstream_subscription_metadata_store, upstream_subscription_quota_store,
        usage_rollup_principal_costs, warmup_attempts_store,
    },
};
use cc_lb_storage_sqlite::{SqliteStorage, open_sqlite, open_sqlite_existing};
use sqlx::Connection as _;
use tokio::runtime::Runtime;

struct SqliteConformanceBackend {
    use_template: bool,
}

struct SqliteFixture {
    _dir: tempfile::TempDir,
    path: PathBuf,
    database_url: String,
}

async fn templated_sqlite_storage(path: &std::path::Path) -> anyhow::Result<SqliteStorage> {
    let url = format!("sqlite://{}", path.display());
    if path.exists() {
        return Ok(open_sqlite_existing(&url, system_clock()).await?);
    }
    static TEMPLATE_BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    let bytes = TEMPLATE_BYTES.get_or_init(|| {
        if let Some(shared) = std::env::var_os("CC_LB_SQLITE_TEMPLATE_PATH")
            && !shared.is_empty()
            && let Ok(cached) = std::fs::read(&shared)
        {
            return cached;
        }
        let generated = std::thread::spawn(|| {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("build conformance template sqlite runtime");
            rt.block_on(async {
                let dir = tempfile::tempdir().expect("conformance template sqlite dir");
                let template_path = dir.path().join("template.sqlite");
                let url = format!("sqlite://{}", template_path.display());
                let storage = open_sqlite(&url, system_clock())
                    .await
                    .expect("open conformance template sqlite");
                storage
                    .initialize()
                    .await
                    .expect("initialize conformance template sqlite");
                storage.pool().close().await;
                let mut conn = sqlx::SqliteConnection::connect(&url)
                    .await
                    .expect("connect conformance template sqlite for checkpoint");
                sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
                    .execute(&mut conn)
                    .await
                    .expect("checkpoint conformance template sqlite");
                sqlx::query("PRAGMA journal_mode = DELETE")
                    .execute(&mut conn)
                    .await
                    .expect("switch conformance template sqlite journal mode");
                conn.close()
                    .await
                    .expect("close conformance template sqlite");
                std::fs::read(&template_path).expect("read conformance template sqlite bytes")
            })
        })
        .join()
        .expect("conformance template sqlite thread");
        if let Some(shared) = std::env::var_os("CC_LB_SQLITE_TEMPLATE_PATH")
            && !shared.is_empty()
        {
            let shared_path = PathBuf::from(shared);
            if let Some(parent) = shared_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let tmp_path =
                shared_path.with_file_name(format!("template.sqlite.tmp.{}", std::process::id()));
            if std::fs::write(&tmp_path, &generated).is_ok() {
                let _ = std::fs::rename(&tmp_path, &shared_path);
                let _ = std::fs::remove_file(&tmp_path);
            }
        }
        generated
    });
    std::fs::write(path, bytes)?;
    Ok(open_sqlite_existing(&url, system_clock()).await?)
}

#[async_trait]
impl ConformanceBackend for SqliteConformanceBackend {
    type Storage = SqliteStorage;
    type Fixture = SqliteFixture;

    async fn create_fixture(&self) -> anyhow::Result<Self::Fixture> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("storage_roundtrips_conformance.sqlite");
        let database_url = format!("sqlite://{}", path.display());
        Ok(SqliteFixture {
            _dir: dir,
            path,
            database_url,
        })
    }

    async fn open(&self, fixture: &Self::Fixture) -> anyhow::Result<Self::Storage> {
        if self.use_template {
            return templated_sqlite_storage(&fixture.path).await;
        }
        let storage = open_sqlite(&fixture.database_url, system_clock()).await?;
        storage.initialize().await?;
        Ok(storage)
    }

    async fn teardown(&self, _fixture: Self::Fixture) -> anyhow::Result<()> {
        Ok(())
    }

    fn kind(&self) -> BackendKind {
        BackendKind::Sqlite
    }

    async fn execute_raw_sql(
        &self,
        storage: &Self::Storage,
        sql: &'static str,
    ) -> anyhow::Result<u64> {
        Ok(sqlx::query(sql)
            .execute(storage.pool())
            .await?
            .rows_affected())
    }
}

#[async_trait]
impl managed_keys::ManagedKeyBackend for SqliteConformanceBackend {
    type Store = SqliteStorage;
    type Fixture = SqliteFixture;

    async fn create_fixture(&self) -> anyhow::Result<SqliteFixture> {
        <Self as ConformanceBackend>::create_fixture(self).await
    }

    async fn open(&self, fixture: &SqliteFixture) -> anyhow::Result<SqliteStorage> {
        <Self as ConformanceBackend>::open(self, fixture).await
    }

    async fn teardown(&self, fixture: SqliteFixture) -> anyhow::Result<()> {
        <Self as ConformanceBackend>::teardown(self, fixture).await
    }
}

#[async_trait]
impl price_catalog::PriceCatalogCorruptionBackend for SqliteConformanceBackend {
    async fn corrupt_latest_price_catalog_hash(
        &self,
        fixture: &Self::Fixture,
    ) -> anyhow::Result<()> {
        let pool = sqlx::SqlitePool::connect(&fixture.database_url).await?;
        let result = sqlx::query(
            "UPDATE price_catalog_snapshots_v1 SET payload_hash = ? \
             WHERE id = (SELECT id FROM price_catalog_snapshots_v1 \
             ORDER BY fetched_at_ms DESC, id DESC LIMIT 1)",
        )
        .bind("corrupted-payload-hash")
        .execute(&pool)
        .await?;
        pool.close().await;
        anyhow::ensure!(result.rows_affected() == 1, "expected one corrupted row");
        Ok(())
    }
}

#[test]
fn storage_roundtrips_sqlite() {
    run_sqlite_scenario("storage_roundtrips", storage_roundtrips::run_all);
}

#[test]
fn config_draft_optimistic_revision_sqlite() {
    run_sqlite_scenario(
        "config_draft_optimistic_revision",
        cc_lb_storage_conformance::scenarios::revisioning_meta::config_draft_optimistic_revision,
    );
}

#[test]
fn config_history_cap_50_sqlite() {
    run_sqlite_scenario(
        "config_history_cap_50",
        cc_lb_storage_conformance::scenarios::revisioning_meta::config_history_cap_50,
    );
}

#[test]
fn config_history_mixed_releases_sqlite() {
    run_sqlite_scenario(
        "config_history_mixed_releases",
        cc_lb_storage_conformance::scenarios::revisioning_meta::config_history_mixed_releases,
    );
}

#[test]
fn config_last_validated_revision_sqlite() {
    run_sqlite_scenario(
        "config_last_validated_revision",
        cc_lb_storage_conformance::scenarios::revisioning_meta::config_last_validated_revision,
    );
}

#[test]
fn meta_compare_and_put_sqlite() {
    run_sqlite_scenario(
        "meta_compare_and_put",
        cc_lb_storage_conformance::scenarios::revisioning_meta::meta_compare_and_put,
    );
}

#[test]
fn meta_backend_kind_stamp_sqlite() {
    run_sqlite_scenario_with_backend(
        "meta_backend_kind_stamp",
        SqliteConformanceBackend {
            use_template: false,
        },
        cc_lb_storage_conformance::scenarios::revisioning_meta::meta_backend_kind_stamp,
    );
}

#[test]
fn meta_prefix_list_and_delete_sqlite() {
    run_sqlite_scenario(
        "meta_prefix_list_and_delete",
        cc_lb_storage_conformance::scenarios::revisioning_meta::meta_prefix_list_and_delete,
    );
}

#[test]
fn managed_keys_empty_label_roundtrip_sqlite() {
    run_sqlite_scenario(
        "managed_keys_empty_label_roundtrip",
        managed_keys::managed_keys_empty_label_roundtrip,
    );
}

#[test]
fn managed_keys_nul_byte_rejected_sqlite() {
    run_sqlite_scenario(
        "managed_keys_nul_byte_rejected",
        managed_keys::managed_keys_nul_byte_rejected,
    );
}

#[test]
fn pool_quota_history_fable_roundtrip_sqlite() {
    run_sqlite_scenario(
        "pool_quota_history_fable_roundtrip",
        pool_quota_history_store::fable_roundtrip,
    );
}

#[test]
fn pool_quota_history_provider_isolation_roundtrip_sqlite() {
    run_sqlite_scenario(
        "pool_quota_history_provider_isolation_roundtrip",
        pool_quota_history_store::provider_isolation_roundtrip,
    );
}

#[test]
fn pool_quota_history_provider_prune_anchors_sqlite() {
    run_sqlite_scenario(
        "pool_quota_history_provider_prune_anchors",
        pool_quota_history_store::provider_prune_anchors,
    );
}

#[test]
fn pool_quota_history_provider_chart_gaps_and_peaks_sqlite() {
    run_sqlite_scenario(
        "pool_quota_history_provider_chart_gaps_and_peaks",
        pool_quota_history_store::provider_chart_gaps_and_peaks,
    );
}

#[test]
fn request_event_cache_split_round_trip_sqlite() {
    run_sqlite_scenario(
        "request_event_cache_split_round_trip",
        storage_roundtrips_cache_split::request_event_cache_split_round_trip,
    );
}

#[test]
fn request_event_upstream_diagnostics_round_trip_sqlite() {
    run_sqlite_scenario(
        "request_event_upstream_diagnostics_round_trip",
        storage_roundtrips_upstream_diagnostics::request_event_upstream_diagnostics_round_trip,
    );
}

#[test]
fn request_event_latency_stage_round_trip_sqlite() {
    run_sqlite_scenario(
        "request_event_latency_stage_round_trip",
        storage_roundtrips_latency_stages::request_event_latency_stage_round_trip,
    );
}

#[test]
fn request_event_harness_identity_round_trip_sqlite() {
    run_sqlite_scenario(
        "request_event_harness_identity_round_trip",
        request_event_list::request_event_harness_identity_round_trip,
    );
}

#[test]
fn request_event_list_projects_rows_and_preserves_detail_sqlite() {
    run_sqlite_scenario(
        "request_event_list_projects_rows_and_preserves_detail",
        request_event_list::request_event_list_projects_rows_and_preserves_detail,
    );
}

#[test]
fn request_event_list_model_filter_matches_case_insensitive_prefix_sqlite() {
    run_sqlite_scenario(
        "request_event_list_model_filter_matches_case_insensitive_prefix",
        request_event_list::request_event_list_model_filter_matches_case_insensitive_prefix,
    );
}

#[test]
fn request_event_audio_round_trip_and_filter_sqlite() {
    run_sqlite_scenario(
        "request_event_audio_round_trip_and_filter",
        request_event_list::request_event_audio_round_trip_and_filter,
    );
}

#[test]
fn request_event_histogram_splits_failures_sqlite() {
    run_sqlite_scenario(
        "request_event_histogram_splits_failures",
        request_event_list::request_event_histogram_splits_failures,
    );
}

#[test]
fn request_event_unrouted_rows_follow_ingress_provider_sqlite() {
    run_sqlite_scenario(
        "request_event_unrouted_rows_follow_ingress_provider",
        request_event_list::request_event_unrouted_rows_follow_ingress_provider,
    );
}

#[test]
fn request_event_kind_sets_filter_before_pagination_sqlite() {
    run_sqlite_scenario(
        "request_event_kind_sets_filter_before_pagination",
        request_event_list::request_event_kind_sets_filter_before_pagination,
    );
}

#[test]
fn usage_rollup_principal_cost_components_sqlite() {
    run_sqlite_scenario(
        "usage_rollup_principal_cost_components",
        usage_rollup_principal_costs::principal_cost_components_aggregate_without_fabrication,
    );
}

#[test]
fn usage_rollup_pricing_completeness_sqlite() {
    run_sqlite_scenario(
        "usage_rollup_pricing_completeness",
        cc_lb_storage_conformance::scenarios::usage_rollup_pricing_completeness::run_all,
    );
}

#[test]
fn cache_keepalive_batch_turn_reads_match_per_session_sqlite() {
    run_sqlite_scenario(
        "cache_keepalive_batch_turn_reads_match_per_session",
        cache_keepalive_session_reads::batch_turn_reads_match_canonical_per_session_reads,
    );
}

#[test]
fn cache_keepalive_request_markers_project_consistently_sqlite() {
    run_sqlite_scenario(
        "cache_keepalive_request_markers_project_consistently",
        cache_keepalive_session_reads::request_markers_project_consistently,
    );
}

#[test]
fn cache_keepalive_bounded_order_namespaces_sqlite() {
    run_sqlite_scenario(
        "cache_keepalive_bounded_order_namespaces",
        cache_keepalive_session_reads::bounded_order_namespaces,
    );
}

#[test]
fn usage_rollup_v2_preserves_upstream_id_across_renames_sqlite() {
    run_sqlite_scenario(
        "usage_rollup_v2_preserves_upstream_id_across_renames",
        |backend| async move {
            let mut fixture = cc_lb_storage_conformance::ConformanceFixture::new(backend).await?;
            let result =
                atomicity::usage_rollup_v2_preserves_upstream_id_across_renames(&fixture).await;
            let teardown = fixture.teardown().await;
            result?;
            teardown
        },
    );
}

#[test]
fn principal_allowed_upstreams_roundtrip_sqlite() {
    run_sqlite_scenario(
        "principal_allowed_upstreams_roundtrip",
        principal_store::principal_allowed_upstreams_roundtrip,
    );
}

#[test]
fn upstream_rate_limit_put_then_list_for_upstream_ids_roundtrip_sqlite() {
    run_sqlite_scenario(
        "upstream_rate_limit_put_then_list_for_upstream_ids_roundtrip",
        upstream_rate_limit_store::put_then_list_for_upstream_ids_roundtrip,
    );
}

#[test]
fn upstream_rate_limit_latest_write_wins_within_same_key_sqlite() {
    run_sqlite_scenario(
        "upstream_rate_limit_latest_write_wins_within_same_key",
        upstream_rate_limit_store::latest_write_wins_within_same_key,
    );
}

#[test]
fn upstream_rate_limit_latest_write_wins_within_same_key_forward_sqlite() {
    run_sqlite_scenario(
        "upstream_rate_limit_latest_write_wins_within_same_key_forward",
        upstream_rate_limit_store::latest_write_wins_within_same_key_forward,
    );
}

#[test]
fn upstream_rate_limit_empty_list_for_unknown_id_sqlite() {
    run_sqlite_scenario(
        "upstream_rate_limit_empty_list_for_unknown_id",
        upstream_rate_limit_store::empty_list_for_unknown_id,
    );
}

macro_rules! anthropic_compatibility_kv_sqlite_test {
    ($test_name:ident, $scenario:ident) => {
        #[test]
        fn $test_name() {
            run_sqlite_scenario(
                stringify!($scenario),
                anthropic_compatibility_kv_store::$scenario,
            );
        }
    };
}

anthropic_compatibility_kv_sqlite_test!(
    anthropic_compatibility_kv_put_then_get_roundtrip_sqlite,
    put_then_get_roundtrip
);
anthropic_compatibility_kv_sqlite_test!(
    anthropic_compatibility_kv_update_replaces_value_and_clears_error_sqlite,
    update_replaces_value_and_clears_error
);
anthropic_compatibility_kv_sqlite_test!(
    anthropic_compatibility_kv_failure_preserves_last_good_value_sqlite,
    failure_preserves_last_good_value
);
anthropic_compatibility_kv_sqlite_test!(
    anthropic_compatibility_kv_failure_on_never_seen_key_is_noop_sqlite,
    failure_on_never_seen_key_is_noop
);
anthropic_compatibility_kv_sqlite_test!(
    anthropic_compatibility_kv_older_observation_does_not_replace_newer_sqlite,
    older_observation_does_not_replace_newer
);

macro_rules! upstream_subscription_quota_sqlite_test {
    ($test_name:ident, $scenario:ident) => {
        #[test]
        fn $test_name() {
            run_sqlite_scenario(
                stringify!($scenario),
                upstream_subscription_quota_store::$scenario,
            );
        }
    };
}

upstream_subscription_quota_sqlite_test!(
    oauth_import_clears_previous_account_quota_sqlite,
    oauth_import_clears_previous_account_quota
);
upstream_subscription_quota_sqlite_test!(
    upstream_subscription_quota_append_then_list_latest_roundtrip_sqlite,
    append_then_list_latest_roundtrip
);
upstream_subscription_quota_sqlite_test!(
    upstream_subscription_quota_credit_only_changes_create_checkpoints_sqlite,
    credit_only_changes_create_checkpoints
);
upstream_subscription_quota_sqlite_test!(
    upstream_subscription_quota_effective_credit_checkpoint_history_sqlite,
    effective_credit_checkpoint_history
);
upstream_subscription_quota_sqlite_test!(
    upstream_subscription_quota_same_millis_appends_with_different_sample_ids_dont_collide_sqlite,
    same_millis_appends_with_different_sample_ids_dont_collide
);
upstream_subscription_quota_sqlite_test!(
    upstream_subscription_quota_header_and_api_sources_coexist_in_latest_sqlite,
    header_and_api_sources_coexist_in_latest
);
upstream_subscription_quota_sqlite_test!(
    upstream_subscription_quota_latest_is_monotonic_in_millis_sqlite,
    latest_is_monotonic_in_millis
);
upstream_subscription_quota_sqlite_test!(
    upstream_subscription_quota_empty_upstream_ids_returns_empty_sqlite,
    empty_upstream_ids_returns_empty
);
upstream_subscription_quota_sqlite_test!(
    upstream_subscription_quota_slim_checkpoints_filter_observed_at_window_sqlite,
    slim_checkpoints_filter_observed_at_window
);
upstream_subscription_quota_sqlite_test!(
    upstream_subscription_quota_checkpoint_writer_latest_freshness_sqlite,
    checkpoint_writer_latest_freshness
);
upstream_subscription_quota_sqlite_test!(
    upstream_subscription_quota_checkpoint_writer_decrease_sqlite,
    checkpoint_writer_decrease
);
upstream_subscription_quota_sqlite_test!(
    upstream_subscription_quota_slim_checkpoints_select_per_source_left_anchors_sqlite,
    slim_checkpoints_select_per_source_left_anchors
);
upstream_subscription_quota_sqlite_test!(
    upstream_subscription_quota_checkpoint_history_sqlite,
    checkpoint_history
);
upstream_subscription_quota_sqlite_test!(
    upstream_subscription_quota_aggregate_store_sqlite,
    aggregate_store
);
upstream_subscription_quota_sqlite_test!(
    upstream_subscription_quota_absent_replaces_latest_without_erasing_history_sqlite,
    absent_replaces_latest_without_erasing_history
);
upstream_subscription_quota_sqlite_test!(
    upstream_subscription_quota_absent_is_idempotent_sqlite,
    absent_is_idempotent
);

#[test]
fn warmup_attempts_store_sqlite() {
    run_sqlite_scenario("warmup_attempts_store", |backend| async move {
        warmup_attempts_store::run_all(backend).await
    });
}

#[test]
fn gemini_hints_are_local_only_sqlite() {
    use cc_lb_storage_api::{GeminiCacheHint, PromptCacheObservationStore, StorageError};
    use cc_lb_storage_conformance::harness::with_conformance_fixture;

    run_sqlite_scenario("gemini_hints", |backend| {
        with_conformance_fixture(backend, |storage| async move {
            anyhow::ensure!(storage.subscribe_gemini_hints().is_none());
            let hint = GeminiCacheHint {
                upstream_id: uuid::Uuid::from_u128(1),
                scope: format!("sha256:{}", "a".repeat(64)),
                prefix: format!("sha256:{}", "b".repeat(64)),
                prompt_tokens: 4096,
                read_tokens: None,
                observed_at_ms: 1_700_000_000_000,
            };
            anyhow::ensure!(matches!(
                storage.publish_gemini_hints(&[hint]).await,
                Err(StorageError::Unavailable { .. })
            ));
            Ok(())
        })
    });
}

macro_rules! prompt_cache_observation_sqlite_test {
    ($test_name:ident, $scenario:ident) => {
        #[test]
        fn $test_name() {
            run_sqlite_scenario(stringify!($scenario), |backend| async move {
                prompt_cache_observation_store::$scenario(backend, prompt_cache_clock()).await
            });
        }
    };
}

prompt_cache_observation_sqlite_test!(
    prompt_cache_observation_upsert_then_list_returns_active_only_sqlite,
    upsert_then_list_returns_active_only
);
prompt_cache_observation_sqlite_test!(
    prompt_cache_observation_asymmetric_ttl_snapshot_visibility_sqlite,
    asymmetric_ttl_snapshot_visibility
);
prompt_cache_observation_sqlite_test!(
    prompt_cache_observation_purge_expired_before_removes_only_expired_sqlite,
    purge_expired_before_removes_only_expired
);
prompt_cache_observation_sqlite_test!(
    prompt_cache_observation_provider_unknown_expiry_is_retained_and_not_active_sqlite,
    provider_unknown_expiry_is_retained_and_not_active
);
prompt_cache_observation_sqlite_test!(
    prompt_cache_observation_provider_newer_unreported_counts_replace_prior_counts_sqlite,
    provider_newer_unreported_counts_replace_prior_counts
);
prompt_cache_observation_sqlite_test!(
    prompt_cache_observation_hydrate_after_restart_filters_expired_sqlite,
    hydrate_after_restart_filters_expired
);
prompt_cache_observation_sqlite_test!(
    prompt_cache_observation_observation_list_is_sorted_sqlite,
    observation_list_is_sorted
);
prompt_cache_observation_sqlite_test!(
    prompt_cache_observation_cross_model_same_prefix_keeps_both_rows_sqlite,
    cross_model_same_prefix_keeps_both_rows
);
prompt_cache_observation_sqlite_test!(
    prompt_cache_observation_upsert_stale_write_does_not_regress_sqlite,
    upsert_stale_write_does_not_regress
);
prompt_cache_observation_sqlite_test!(
    prompt_cache_observation_upsert_newer_write_overwrites_sqlite,
    upsert_newer_write_overwrites
);
prompt_cache_observation_sqlite_test!(
    prompt_cache_observation_upsert_tiebreak_keeps_coherent_winner_sqlite,
    upsert_tiebreak_keeps_coherent_winner
);
prompt_cache_observation_sqlite_test!(
    prompt_cache_observation_list_active_for_candidates_isolates_candidates_sqlite,
    list_active_for_candidates_isolates_candidates
);
prompt_cache_observation_sqlite_test!(
    prompt_cache_observation_concurrent_upserts_keep_freshest_sqlite,
    concurrent_upserts_keep_freshest
);

#[test]
fn upstream_subscription_metadata_store_sqlite() {
    run_sqlite_scenario(
        "upstream_subscription_metadata_store",
        upstream_subscription_metadata_store::run_all,
    );
}

#[test]
fn organization_metadata_store_sqlite() {
    run_sqlite_scenario(
        "organization_metadata_store",
        organization_metadata_store::run_all,
    );
}

#[test]
fn plan_tier_store_sqlite() {
    run_sqlite_scenario("plan_tier_store", plan_tier_store::run_all);
}

macro_rules! plugin_registry_sqlite_test {
    ($test_name:ident, $scenario:ident) => {
        #[test]
        fn $test_name() {
            run_sqlite_scenario(stringify!($scenario), plugin_registry_store::$scenario);
        }
    };
}

plugin_registry_sqlite_test!(
    plugin_registry_registry_by_id_returns_seeded_builtin_subscription_preference_sqlite,
    registry_by_id_returns_seeded_builtin_subscription_preference
);
plugin_registry_sqlite_test!(
    plugin_registry_created_principal_has_builtin_subscription_preference_chain_entry_sqlite,
    created_principal_has_builtin_subscription_preference_chain_entry
);
plugin_registry_sqlite_test!(
    plugin_registry_list_orphan_blobs_returns_blobs_without_registry_sqlite,
    list_orphan_blobs_returns_blobs_without_registry
);
plugin_registry_sqlite_test!(
    plugin_registry_chain_delete_keeps_blob_for_reinsert_sqlite,
    chain_delete_keeps_blob_for_reinsert
);
plugin_registry_sqlite_test!(
    plugin_registry_delete_registry_rejects_while_chain_refed_sqlite,
    delete_registry_rejects_while_chain_refed
);
plugin_registry_sqlite_test!(
    plugin_registry_delete_registry_removes_blob_atomically_sqlite,
    delete_registry_removes_blob_atomically
);
plugin_registry_sqlite_test!(
    plugin_registry_decrement_blob_refcount_or_delete_skips_registry_backed_sqlite,
    decrement_blob_refcount_or_delete_skips_registry_backed
);
plugin_registry_sqlite_test!(
    plugin_registry_insert_chain_entry_rejects_unknown_principal_sqlite,
    insert_chain_entry_rejects_unknown_principal
);
plugin_registry_sqlite_test!(
    plugin_registry_insert_chain_entry_rejects_unknown_plugin_sqlite,
    insert_chain_entry_rejects_unknown_plugin
);
plugin_registry_sqlite_test!(
    plugin_registry_router_multi_entry_ordered_sqlite,
    router_multi_entry_ordered
);
plugin_registry_sqlite_test!(
    plugin_registry_insert_chain_entry_rejects_duplicate_for_shape_slot_sqlite,
    insert_chain_entry_rejects_duplicate_for_shape_slot
);
plugin_registry_sqlite_test!(
    plugin_registry_router_reorder_preserves_invariants_sqlite,
    router_reorder_preserves_invariants
);
plugin_registry_sqlite_test!(
    plugin_registry_shape_singleton_preserved_sqlite,
    shape_singleton_preserved
);
plugin_registry_sqlite_test!(
    plugin_registry_reorder_chain_rejects_final_chain_gap_sqlite,
    reorder_chain_rejects_final_chain_gap
);
plugin_registry_sqlite_test!(
    plugin_registry_upload_returns_existed_flag_sqlite,
    upload_returns_existed_flag
);
plugin_registry_sqlite_test!(
    plugin_registry_same_sha_metadata_mismatch_conflicts_sqlite,
    same_sha_metadata_mismatch_conflicts
);
plugin_registry_sqlite_test!(
    plugin_registry_refcount_counts_chain_and_warmup_references_sqlite,
    refcount_counts_chain_and_warmup_references
);
plugin_registry_sqlite_test!(
    plugin_registry_replace_wasm_entry_preserves_id_and_references_sqlite,
    replace_wasm_entry_preserves_id_and_references
);
plugin_registry_sqlite_test!(
    plugin_registry_replace_wasm_entry_with_stale_revision_conflicts_sqlite,
    replace_wasm_entry_with_stale_revision_conflicts
);
plugin_registry_sqlite_test!(
    plugin_registry_list_registry_references_returns_chain_and_warmup_sqlite,
    list_registry_references_returns_chain_and_warmup
);
plugin_registry_sqlite_test!(
    plugin_registry_cascade_delete_registry_entry_removes_chain_warmup_and_blob_sqlite,
    cascade_delete_registry_entry_removes_chain_warmup_and_blob
);
plugin_registry_sqlite_test!(
    plugin_registry_cascade_delete_registry_entry_rejects_changed_fingerprint_sqlite,
    cascade_delete_registry_entry_rejects_changed_fingerprint
);
plugin_registry_sqlite_test!(
    plugin_registry_default_chain_concurrent_shape_singleton_sqlite,
    default_principal_plugin_chain_concurrent_distinct_shape_enforces_singleton
);
plugin_registry_sqlite_test!(
    plugin_registry_default_chain_replace_shape_atomic_sqlite,
    replace_default_principal_shape_is_atomic
);
plugin_registry_sqlite_test!(
    plugin_registry_default_chain_tied_max_sequence_sqlite,
    default_principal_plugin_chain_tied_template_orders_preserve_sequence_on_seed
);
plugin_registry_sqlite_test!(
    plugin_registry_default_chain_depth_limit_sqlite,
    default_principal_plugin_chain_rejects_excess_router_depth
);
plugin_registry_sqlite_test!(
    plugin_registry_default_chain_duplicate_builtin_sqlite,
    default_principal_plugin_chain_rejects_duplicate_builtin_subscription_preference
);
plugin_registry_sqlite_test!(
    plugin_registry_default_chain_upgrade_slot_compat_sqlite,
    replace_wasm_entry_rejects_removing_default_template_slot
);
plugin_registry_sqlite_test!(
    plugin_registry_replace_rejects_removing_attached_router_slot_sqlite,
    replace_wasm_entry_rejects_removing_attached_router_slot
);
plugin_registry_sqlite_test!(
    plugin_registry_replace_rejects_removing_attached_shape_slot_sqlite,
    replace_wasm_entry_rejects_removing_attached_shape_slot
);
plugin_registry_sqlite_test!(
    plugin_registry_replace_repairs_entry_without_attached_slot_sqlite,
    replace_wasm_entry_repairs_entry_without_attached_slot
);

#[test]
fn price_catalog_roundtrip_smoke_sqlite() {
    run_sqlite_scenario(
        "price_catalog_roundtrip_smoke",
        price_catalog::roundtrip_smoke,
    );
}

#[test]
fn price_catalog_put_same_payload_twice_updates_fetched_at_sqlite() {
    run_sqlite_scenario(
        "price_catalog_put_same_payload_twice_updates_fetched_at",
        price_catalog::put_same_payload_twice_updates_fetched_at,
    );
}

#[test]
fn price_catalog_corrupted_payload_hash_is_rejected_sqlite() {
    run_sqlite_scenario(
        "price_catalog_corrupted_payload_hash_is_rejected",
        price_catalog::corrupted_payload_hash_is_rejected,
    );
}

#[test]
fn wif_billing_identity_fence_sqlite() {
    run_sqlite_scenario(
        "wif_billing_identity_fence",
        cc_lb_storage_conformance::scenarios::wif_identity_fences::billing_fence,
    );
}

#[test]
fn wif_vertex_target_parity_sqlite() {
    run_sqlite_scenario(
        "wif_vertex_target_parity",
        cc_lb_storage_conformance::scenarios::wif_identity_fences::vertex_target_parity,
    );
}

#[test]
fn vertex_fallback_locations_sqlite() {
    run_sqlite_scenario(
        "vertex_fallback_locations",
        cc_lb_storage_conformance::scenarios::wif_identity_fences::vertex_fallback_locations,
    );
}

#[test]
fn wif_verified_recovery_sqlite() {
    run_sqlite_scenario(
        "wif_verified_recovery",
        cc_lb_storage_conformance::scenarios::wif_identity_fences::verified_recovery,
    );
}

macro_rules! upstream_api_key_stop_store_sqlite_test {
    ($test_name:ident, $scenario:ident) => {
        #[test]
        fn $test_name() {
            run_sqlite_scenario(
                stringify!($scenario),
                upstream_api_key_stop_store::$scenario,
            );
        }
    };
}

upstream_api_key_stop_store_sqlite_test!(
    api_key_stop_record_fenced_idempotent_invalid_dominates_sqlite,
    record_is_fenced_idempotent_and_invalid_dominates
);
upstream_api_key_stop_store_sqlite_test!(
    api_key_stop_secret_rotation_clears_cosmetic_edit_retains_sqlite,
    secret_rotation_clears_and_cosmetic_edit_retains
);
upstream_api_key_stop_store_sqlite_test!(
    api_key_stop_vertex_auth_rejection_follows_the_target_sqlite,
    vertex_auth_rejection_follows_the_target
);
upstream_api_key_stop_store_sqlite_test!(
    api_key_stop_disabled_keeps_stop_skips_probes_sqlite,
    disabled_upstream_keeps_stop_but_skips_probes
);
upstream_api_key_stop_store_sqlite_test!(
    api_key_stop_probe_claim_exclusive_outcomes_fenced_sqlite,
    probe_claim_is_exclusive_and_outcomes_are_fenced
);
upstream_api_key_stop_store_sqlite_test!(
    api_key_stop_probe_outcomes_reschedule_recover_invalidate_sqlite,
    probe_outcomes_reschedule_recover_and_invalidate
);
upstream_api_key_stop_store_sqlite_test!(
    api_key_stop_expedite_and_clear_invalid_guarded_sqlite,
    expedite_and_clear_invalid_are_guarded
);
upstream_api_key_stop_store_sqlite_test!(
    api_key_stop_survives_restart_sqlite,
    stops_survive_restart
);
upstream_api_key_stop_store_sqlite_test!(
    wif_billing_stop_follows_identity_sqlite,
    wif_billing_stop_follows_identity
);
upstream_api_key_stop_store_sqlite_test!(
    wif_backfill_is_one_shot_and_identity_fenced_sqlite,
    wif_backfill_is_one_shot_and_identity_fenced
);
upstream_api_key_stop_store_sqlite_test!(
    wif_delegated_exchange_restores_only_the_claimed_credential_sqlite,
    wif_delegated_exchange_restores_only_the_claimed_credential
);
upstream_api_key_stop_store_sqlite_test!(
    wif_terminal_auth_suspends_automated_requests_sqlite,
    wif_terminal_auth_suspends_automated_requests
);

macro_rules! upstream_api_key_store_sqlite_test {
    ($test_name:ident, $scenario:ident) => {
        #[test]
        fn $test_name() {
            run_sqlite_scenario(stringify!($scenario), upstream_api_key_store::$scenario);
        }
    };
}

upstream_api_key_store_sqlite_test!(
    upstream_api_key_sto05_upd08_workspace_id_tri_state_sqlite,
    sto05_upd08_workspace_id_tri_state_bumps_revision
);
upstream_api_key_store_sqlite_test!(
    upstream_api_key_sto04_details_crud_sqlite,
    sto04_details_create_get_list_update_conflict
);
upstream_api_key_store_sqlite_test!(
    upstream_api_key_acc08_capabilities_json_roundtrip_sqlite,
    acc08_capabilities_json_roundtrip_all_values
);
upstream_api_key_store_sqlite_test!(
    upstream_api_key_conc07_column_scoped_writes_sqlite,
    conc07_access_and_poll_writes_are_column_scoped
);
upstream_api_key_store_sqlite_test!(
    upstream_api_key_conc07_concurrent_writes_survive_sqlite,
    conc07_concurrent_access_and_poll_writes_both_survive
);
upstream_api_key_store_sqlite_test!(
    upstream_api_key_conc07_same_second_recheck_sqlite,
    conc07_same_second_recheck_rejects_stale_demotion
);
upstream_api_key_store_sqlite_test!(
    upstream_api_key_pol07_failure_counter_sqlite,
    pol07_failure_counter_and_schedule_persist
);
upstream_api_key_store_sqlite_test!(
    upstream_api_key_pol05_bucket_upsert_sqlite,
    pol05_bucket_upsert_is_idempotent_and_latest_wins
);
upstream_api_key_store_sqlite_test!(
    upstream_api_key_sto04_poll_candidates_sqlite,
    sto04_poll_candidate_query_filters
);
upstream_api_key_store_sqlite_test!(
    upstream_api_key_sto04_poll_candidates_rotate_sqlite,
    sto04_poll_candidates_rotate_past_the_limit
);
upstream_api_key_store_sqlite_test!(
    upstream_api_key_acc06_delete_semantics_sqlite,
    acc06_soft_and_hard_delete_semantics
);
upstream_api_key_store_sqlite_test!(
    upstream_api_key_sto06_time_roundtrip_sqlite,
    sto06_unix_seconds_roundtrip_exactly
);
upstream_api_key_store_sqlite_test!(
    upstream_api_key_prune_bounded_sqlite,
    prune_upstream_api_usage_is_bounded
);
upstream_api_key_store_sqlite_test!(
    upstream_api_key_reset_poll_state_sqlite,
    reset_poll_state_keeps_usage_rows
);
upstream_api_key_store_sqlite_test!(
    sqlite_anthropic_wif_poll_claim_and_attribution,
    anthropic_wif_poll_claim_and_attribution
);
upstream_api_key_store_sqlite_test!(
    upstream_api_key_conc_poll_claim_two_claimers_sqlite,
    conc_poll_claim_two_claimers_one_wins
);
upstream_api_key_store_sqlite_test!(
    upstream_api_key_conc_poll_claim_stale_completion_sqlite,
    conc_poll_claim_stale_completion_rejected
);
upstream_api_key_store_sqlite_test!(
    upstream_api_key_conc_poll_claim_disabled_sqlite,
    conc_poll_claim_and_completion_reject_disabled_upstream
);
upstream_api_key_store_sqlite_test!(
    upstream_api_key_conc_poll_claim_lease_expiry_sqlite,
    conc_poll_claim_lease_expiry_is_reclaimable
);
upstream_api_key_store_sqlite_test!(
    upstream_api_key_pol_completion_never_shortens_retry_after_sqlite,
    pol_completion_never_shortens_retry_after
);
upstream_api_key_store_sqlite_test!(
    upstream_api_key_conc_access_write_releases_poll_claim_sqlite,
    conc_access_write_releases_poll_claim
);

#[test]
fn rbac_store_sqlite() {
    run_sqlite_scenario_with_backend(
        "rbac_store",
        SqliteConformanceBackend {
            use_template: false,
        },
        rbac_store::run_all,
    );
}

#[tokio::test]
async fn rbac_store_upgrades_from_prior_schema_sqlite() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let url = format!(
        "sqlite://{}",
        dir.path().join("rbac-upgrade.sqlite").display()
    );
    let storage = open_sqlite(&url, system_clock()).await?;
    {
        let mut conn = storage.pool().acquire().await?;
        sqlx::migrate!("../cc-lb-storage-sqlite/migrations")
            .run_direct(Some(146), &mut *conn, false)
            .await?;
    }
    let result = rbac_store::upgrade_preserves_existing_rows(&storage).await;
    storage.pool().close().await;
    result
}

fn run_sqlite_scenario<F, Fut>(name: &str, scenario: F)
where
    F: FnOnce(Arc<SqliteConformanceBackend>) -> Fut,
    Fut: Future<Output = anyhow::Result<()>>,
{
    run_sqlite_scenario_with_backend(
        name,
        SqliteConformanceBackend { use_template: true },
        scenario,
    );
}

fn run_sqlite_scenario_with_backend<F, Fut>(
    name: &str,
    backend: SqliteConformanceBackend,
    scenario: F,
) where
    F: FnOnce(Arc<SqliteConformanceBackend>) -> Fut,
    Fut: Future<Output = anyhow::Result<()>>,
{
    Runtime::new()
        .expect("tokio runtime")
        .block_on(scenario(Arc::new(backend)))
        .unwrap_or_else(|error| panic!("{name} sqlite: {error}"));
}

fn prompt_cache_clock() -> ClockHandle {
    Arc::new(TestClock::new_at_secs(1_700_000_000))
}

fn system_clock() -> ClockHandle {
    Arc::new(SystemClock)
}

#[test]
fn async_job_settlement_concurrent_claim_once_sqlite() {
    run_sqlite_scenario(
        "async_job_settlement_concurrent_claim_once",
        async_job_settlement_store::concurrent_settlement_is_claimed_once,
    );
}

#[test]
fn async_job_settlement_scoped_to_exact_job_sqlite() {
    run_sqlite_scenario(
        "async_job_settlement_scoped_to_exact_job",
        async_job_settlement_store::settlement_is_scoped_to_the_exact_job,
    );
}

#[test]
fn async_job_settlement_survives_restart_sqlite() {
    run_sqlite_scenario(
        "async_job_settlement_survives_restart",
        async_job_settlement_store::settlements_survive_restart,
    );
}

#[test]
fn async_job_settlement_prune_sqlite() {
    run_sqlite_scenario(
        "async_job_settlement_prune",
        async_job_settlement_store::prune_removes_only_expired_jobs_in_batches,
    );
}

#[test]
fn upstream_affinity_unbind_exact_resource_sqlite() {
    run_sqlite_scenario(
        "upstream_affinity_unbind_exact_resource",
        upstream_affinity_store::unbind_removes_only_the_exact_resource,
    );
}

#[test]
fn upstream_affinity_muse_follows_account_sqlite() {
    run_sqlite_scenario(
        "upstream_affinity_muse_follows_account",
        upstream_affinity_store::muse_bindings_follow_the_account,
    );
}

#[test]
fn upstream_affinity_gemini_resources_sqlite() {
    run_sqlite_scenario(
        "upstream_affinity_gemini_resources",
        upstream_affinity_store::gemini_resources_follow_the_owner_identity,
    );
}
