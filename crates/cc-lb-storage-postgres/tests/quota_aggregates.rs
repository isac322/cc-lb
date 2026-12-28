use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result};
use cc_lb_aead::EncryptedOAuthTokens;
use cc_lb_clock::SystemClock;
use cc_lb_storage_api::{
    CacheKeepaliveSessionStore, MetaStore, OAuthTokensCreate, PoolQuotaHistoryStore,
    PoolQuotaSnapshotRecord, PoolQuotaSnapshotSummaryRecord, PriceCatalogCache, Provider,
    SubscriptionQuotaCheckpointRangeQuery, SubscriptionQuotaPollFence,
    SubscriptionQuotaProviderLotQuery, SubscriptionQuotaSample, SubscriptionQuotaSampleKind,
    SubscriptionQuotaSource, SubscriptionQuotaSourceMerge, SubscriptionQuotaStatus,
    SubscriptionQuotaWindow, UpstreamCreate, UpstreamKind, UpstreamStore,
    UpstreamSubscriptionQuotaAggregateStore, UpstreamSubscriptionQuotaStore, UsageRollupStore,
};
use cc_lb_storage_postgres::PostgresStorage;
use sqlx::PgPool;
use uuid::Uuid;

#[tokio::test]
async fn quota_aggregates_preserve_anchor_ties_and_reset_boundaries() -> Result<()> {
    let Some(url) = std::env::var("CI_POSTGRES_URL").ok() else {
        eprintln!("skip: CI_POSTGRES_URL not set; requires isolated local/test postgres DSN");
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    storage.initialize().await?;
    let upstream_id = Uuid::from_u128(1);
    let samples = [
        sample(upstream_id, 30_000, 2, 0.2, 2_000_000),
        sample(upstream_id, 30_000, 1, 0.1, 2_000_000),
        sample(upstream_id, 75_000, 4, 0.4, 2_000_000),
        sample(upstream_id, 75_000, 3, 0.3, 2_000_000),
        sample(upstream_id, 135_000, 5, 0.1, 2_018_000),
        sample(upstream_id, 240_000, 6, 0.8, 2_018_000),
    ];
    storage.record_subscription_quota_samples(&samples).await?;

    let slim = storage
        .list_subscription_quota_slim_checkpoints(SubscriptionQuotaCheckpointRangeQuery {
            upstream_ids: vec![upstream_id],
            windows: vec![SubscriptionQuotaWindow::FiveHour],
            sources: vec![SubscriptionQuotaSource::Header],
            since_unix_millis: 60_000,
            until_unix_millis: 180_000,
        })
        .await?;
    assert_eq!(
        slim.iter().map(|row| row.sample_id).collect::<Vec<_>>(),
        vec![
            Uuid::from_u128(2),
            Uuid::from_u128(3),
            Uuid::from_u128(4),
            Uuid::from_u128(5),
        ],
        "the left anchor must be the greatest same-millis sample id and range ties must sort ascending",
    );

    let lots = storage
        .list_subscription_quota_provider_lots(SubscriptionQuotaProviderLotQuery {
            current_sources: None,
            upstream_ids: vec![upstream_id],
            windows: vec![SubscriptionQuotaWindow::FiveHour],
            sources: vec![SubscriptionQuotaSource::Header],
            since_unix_millis: 60_000,
            until_unix_millis: 180_000,
            source_merge: SubscriptionQuotaSourceMerge::Header,
            evaluation_unix_secs: 180,
        })
        .await?;
    assert_eq!(lots.len(), 2);
    assert_eq!(lots[0].observed_at_unix_millis, 75_000);
    assert_eq!(lots[0].utilization, 0.4);
    assert_eq!(lots[0].provider_reset_unix_secs, Some(2_000_000));
    assert_eq!(lots[0].provider_start_unix_secs, Some(1_982_000));
    assert_eq!(lots[0].evaluation_unix_secs, 60);
    assert_eq!(lots[1].observed_at_unix_millis, 135_000);
    assert_eq!(lots[1].utilization, 0.1);
    assert_eq!(lots[1].evaluation_unix_secs, 180);

    fixture.drop_schema().await
}

#[tokio::test]
async fn quota_deadband_keeps_exact_latest_and_pruning_preserves_each_anchor() -> Result<()> {
    let Some(url) = std::env::var("CI_POSTGRES_URL").ok() else {
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    storage.initialize().await?;
    let result: Result<()> = async {
        let upstream = Uuid::from_u128(700);
        storage
            .record_subscription_quota_samples(&[sample(upstream, 10, 1, 0.2, 1000)])
            .await?;
        storage
            .record_subscription_quota_samples(&[sample(upstream, 20, 2, 0.2005, 1000)])
            .await?;
        let latest = storage
            .list_latest_subscription_quota_for_upstreams(&[upstream])
            .await?;
        assert_eq!(latest[0].utilization, Some(0.2005));
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM upstream_subscription_quota_checkpoints_v1")
                .fetch_one(&fixture.pool)
                .await?;
        assert_eq!(
            count, 1,
            "deadband must skip only the checkpoint, never the exact latest sample"
        );
        storage
            .record_subscription_quota_samples(&[sample(upstream, 30, 3, 0.202, 1000)])
            .await?;
        let mut changed = sample(upstream, 40, 4, 0.2025, 1000);
        changed.status = Some(SubscriptionQuotaStatus::Rejected);
        storage
            .record_subscription_quota_samples(&[changed])
            .await?;
        let mut threshold_changed = sample(upstream, 45, 8, 0.2026, 1000);
        threshold_changed.status = Some(SubscriptionQuotaStatus::Rejected);
        threshold_changed.surpassed_threshold = Some(0.95);
        storage
            .record_subscription_quota_samples(&[threshold_changed])
            .await?;
        storage
            .record_subscription_quota_samples(&[
                sample(upstream, 50, 5, 0.4, 1000),
                sample(upstream, 50, 6, 0.5, 1000),
                sample(Uuid::from_u128(701), 5, 7, 0.4, 1000),
            ])
            .await?;
        assert_eq!(
            storage
                .prune_subscription_quota_checkpoints_before(60, 0)
                .await?,
            0
        );
        assert_eq!(
            storage
                .prune_subscription_quota_checkpoints_before(60, 2)
                .await?,
            2
        );
        assert_eq!(
            storage
                .prune_subscription_quota_checkpoints_before(60, 100)
                .await?,
            3
        );
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT sample_id FROM upstream_subscription_quota_checkpoints_v1 ORDER BY sample_id",
        )
        .fetch_all(&fixture.pool)
        .await?;
        assert_eq!(ids, vec![Uuid::from_u128(6), Uuid::from_u128(7)]);
        assert_eq!(
            storage
                .prune_subscription_quota_checkpoints_before(60, 100)
                .await?,
            0
        );
        Ok(())
    }
    .await;
    let teardown = fixture.drop_schema().await;
    result?;
    teardown
}

#[tokio::test]
async fn auxiliary_pruners_share_batch_budget_and_pool_ranges_keep_left_anchors() -> Result<()> {
    let Some(url) = std::env::var("CI_POSTGRES_URL").ok() else {
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    storage.initialize().await?;
    let result: Result<()> = async {
        let upstream = Uuid::from_u128(800);
        insert_rollup(&fixture.pool, upstream, 10, [1;4]).await?;
        insert_rollup(&fixture.pool, upstream, 20, [1;4]).await?;
        sqlx::query("INSERT INTO overview_excluded_error_rollups_v1 (resolution, bucket_start_unix_secs, upstream_id, error_count, updated_at) VALUES ('minute', 10, '00000000-0000-0000-0000-000000000000', 1, NOW()), ('hour', 10, '00000000-0000-0000-0000-000000000000', 1, NOW())")
            .execute(&fixture.pool).await?;
        let before = storage.usage_rollup_revision().await?;
        assert_eq!(storage.prune_usage_rollups_before(15, 5, 0).await?, 0);
        assert_eq!(storage.usage_rollup_revision().await?, before);
        assert_eq!(storage.prune_usage_rollups_before(15, 5, 1).await?, 1);
        let after_usage = storage.usage_rollup_revision().await?;
        assert_ne!(after_usage, before);
        assert_eq!(storage.prune_usage_rollups_before(15, 5, 1).await?, 1);
        let after_excluded = storage.usage_rollup_revision().await?;
        assert_ne!(after_excluded, after_usage);
        assert_eq!(storage.prune_usage_rollups_before(15, 5, 1).await?, 0);
        assert_eq!(storage.usage_rollup_revision().await?, after_excluded);
        assert_eq!(storage.prune_usage_rollups_before(15, 15, 10).await?, 1);
        sqlx::query("INSERT INTO cache_keepalive_decisions (source_ref_id, decision, reason, generation, ts, last_message_at_ms) VALUES ('old-1', 'skip', 'test', 1, 10, 10000), ('old-2', 'skip', 'test', 1, 10, 10000), ('boundary', 'skip', 'test', 1, 20, 20000)")
            .execute(&fixture.pool).await?;
        sqlx::query("INSERT INTO cache_keepalive_turns (source_ref_id, session_key_hash, principal_id, upstream_id, model, input_tokens, output_tokens, cache_creation_input_tokens, cache_creation_input_tokens_5m, cache_creation_input_tokens_1h, cache_read_input_tokens, cost_micros, hit_miss, ts) VALUES ('old-turn', 'session', 'principal', $1, 'model', 0,0,0,0,0,0,0,'hit',10)")
            .bind(upstream).execute(&fixture.pool).await?;
        assert_eq!(storage.prune_cache_keepalive_history_before(20, 0).await?, 0);
        assert_eq!(storage.prune_cache_keepalive_history_before(20, 2).await?, 2);
        assert_eq!(storage.prune_cache_keepalive_history_before(20, 2).await?, 1);
        assert_eq!(storage.prune_cache_keepalive_history_before(20, 2).await?, 0);
        let decisions: Vec<String> = sqlx::query_scalar("SELECT source_ref_id FROM cache_keepalive_decisions")
            .fetch_all(&fixture.pool).await?;
        assert_eq!(decisions, vec!["boundary"]);
        sqlx::query("INSERT INTO pool_subscription_quota_history_v1 (snapshot_at_unix_secs, quota_window, utilization, weighted_utilization_sum, capacity_ratio_sum, eligible_upstreams, contributing_upstreams, stale_upstreams, missing_observation_upstreams, missing_metadata_upstreams, header_contributing_upstreams, api_contributing_upstreams, computed_at_unix_millis) SELECT t, w, t::double precision / 100, 0,0,0,0,0,0,0,0,0,0 FROM UNNEST(ARRAY[10::bigint,20,30]) t CROSS JOIN UNNEST(ARRAY['5h','7d']) w")
            .execute(&fixture.pool).await?;
        assert_eq!(storage.prune_pool_quota_history_before(25, 0).await?, 0);
        assert_eq!(storage.prune_pool_quota_history_before(25, 1).await?, 1);
        assert_eq!(storage.prune_pool_quota_history_before(25, 10).await?, 1);
        let windows = [SubscriptionQuotaWindow::FiveHour, SubscriptionQuotaWindow::SevenDay];
        let summaries = storage.list_pool_quota_snapshot_summaries_in_range(cc_lb_storage_api::Provider::Anthropic,&windows, 25, 35).await?;
        assert_eq!(summaries.len(), 4);
        let idle = storage.list_pool_quota_snapshot_summaries_in_range(cc_lb_storage_api::Provider::Anthropic,&windows, 25, 29).await?;
        assert_eq!(idle.len(), 2);
        assert!(idle.iter().all(|row| row.snapshot_at_unix_secs == 25 && row.utilization == Some(0.2)));
        let exact = storage.list_pool_quota_snapshot_summaries_in_range(cc_lb_storage_api::Provider::Anthropic,&windows, 30, 35).await?;
        assert_eq!(exact.len(), 2, "exact summary boundary suppresses synthetic anchors");
        assert!(exact.iter().all(|row| row.snapshot_at_unix_secs == 30 && row.utilization == Some(0.3)));
        for window in windows {
            let points: Vec<_> = summaries.iter().filter(|row| row.window == window).collect();
            assert_eq!(points[0].snapshot_at_unix_secs, 25);
            assert_eq!(points[0].utilization, Some(0.2));
            assert_eq!(points[1].snapshot_at_unix_secs, 30);
        }
        for (bucket, expected_start) in [(None, 25), (Some(10), 20)] {
            let points = storage.list_pool_quota_chart_points_in_range(cc_lb_storage_api::Provider::Anthropic,&windows, 25, 35, bucket).await?;
            assert_eq!(points.len(), 4);
            assert_eq!(points.iter().filter(|row| row.snapshot_at_unix_secs == expected_start).count(), 2);
            let idle = storage.list_pool_quota_chart_points_in_range(cc_lb_storage_api::Provider::Anthropic,&windows, 25, 29, bucket).await?;
            assert_eq!(idle.len(), 2);
            assert!(idle.iter().all(|row| row.snapshot_at_unix_secs == expected_start && row.utilization == Some(0.2)));
            let exact = storage.list_pool_quota_chart_points_in_range(cc_lb_storage_api::Provider::Anthropic,&windows, 30, 35, bucket).await?;
            assert_eq!(exact.len(), 2, "exact boundary suppresses synthetic anchors");
            assert!(exact.iter().all(|row| row.utilization == Some(0.3)));
        }
        Ok(())
    }.await;
    let teardown = fixture.drop_schema().await;
    result?;
    teardown
}

#[tokio::test]
async fn gemini_rollup_revision_changes_before_reconciliation_finishes() -> Result<()> {
    let Some(url) = std::env::var("CI_POSTGRES_URL").ok() else {
        eprintln!("skip: CI_POSTGRES_URL not set; requires isolated local/test postgres DSN");
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    let result: Result<()> = async {
        storage.initialize().await?;
        // Finish the initial empty reconciliation and initialize the backfill
        // cursor so only the subsequent model changes affect the revision.
        storage.rollup_usage_once().await?;
        storage.rollup_usage_once().await?;
        let upstream = Uuid::from_u128(801);
        sqlx::query(
            "INSERT INTO upstream_spec_v1
             (id, name, kind, enabled, warmup_enabled, spec_revision, created_at, updated_at, owner_epoch)
             VALUES ($1, 'gemini', 'gemini_api_key', TRUE, FALSE, 1, NOW(), NOW(), 0)",
        )
        .bind(upstream)
        .execute(&fixture.pool)
        .await?;
        sqlx::query(
            "INSERT INTO usage_rollups_v2
             (resolution, bucket_start_unix_secs, principal_id, upstream_id, upstream_name,
              model, request_count, updated_at)
             VALUES ('minute', 60, 'principal', $1, 'gemini', 'models_gemini-one', 2, NOW()),
                    ('minute', 60, 'principal', $1, 'gemini', 'models_models_gemini-two', 3, NOW())",
        )
        .bind(upstream)
        .execute(&fixture.pool)
        .await?;
        sqlx::query(
            "UPDATE usage_rollup_reconciliations_v1
             SET status = 'pending', cursor = 0, event_upper_bound = 0, rollup_upper_bound = 0
             WHERE id = 'canonicalize_gemini_model_identity'",
        )
        .execute(&fixture.pool)
        .await?;

        let before = storage.usage_rollup_revision().await?;
        storage.rollup_usage_once().await?;
        let partial = storage.usage_rollup_revision().await?;
        assert_ne!(partial, before);

        // The non-nested phase only advances reconciliation state this time.
        storage.rollup_usage_once().await?;
        assert_eq!(storage.usage_rollup_revision().await?, partial);

        storage.rollup_usage_once().await?;
        let nested = storage.usage_rollup_revision().await?;
        assert_ne!(nested, partial);
        let rows: Vec<(String, i64)> = sqlx::query_as(
            "SELECT model, request_count FROM usage_rollups_v2 ORDER BY model",
        )
        .fetch_all(&fixture.pool)
        .await?;
        assert_eq!(
            rows,
            vec![("gemini-one".to_owned(), 2), ("models_gemini-two".to_owned(), 3)]
        );
        storage.rollup_usage_once().await?;
        assert_eq!(storage.usage_rollup_revision().await?, nested);
        Ok(())
    }
    .await;
    let teardown = fixture.drop_schema().await;
    result?;
    teardown
}

#[tokio::test]
async fn price_snapshots_retain_three_newest_distinct_payloads() -> Result<()> {
    let Some(url) = std::env::var("CI_POSTGRES_URL").ok() else {
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    storage.initialize().await?;
    let result: Result<()> = async {
        for (bytes, ts) in [(br#"{"a":1}"#.as_slice(),10), (br#"{"b":2}"#.as_slice(),20),
            (br#"{"c":3}"#.as_slice(),30), (br#"{"a":1}"#.as_slice(),40), (br#"{"d":4}"#.as_slice(),30)] {
            storage.put_price_snapshot(bytes, ts).await?;
        }
        let rows: Vec<(String,i64)> = sqlx::query_as("SELECT payload, fetched_at_ms FROM price_catalog_snapshots_v1 ORDER BY fetched_at_ms DESC, id DESC")
            .fetch_all(&fixture.pool).await?;
        assert_eq!(rows, vec![(r#"{"a":1}"#.to_owned(),40),(r#"{"d":4}"#.to_owned(),30),(r#"{"c":3}"#.to_owned(),30)]);
        Ok(())
    }.await;
    let teardown = fixture.drop_schema().await;
    result?;
    teardown
}

#[tokio::test]
async fn quota_poll_rejects_stale_epoch_even_with_a_newer_timestamp() -> Result<()> {
    let Some(url) = std::env::var("CI_POSTGRES_URL").ok() else {
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    storage.initialize().await?;
    let result: Result<()> = async {
        let fence = poll_fence(&storage).await?;
        storage.put_meta_value(&fence.epoch_key, "first").await?;
        let fence = SubscriptionQuotaPollFence {
            epoch_value: Some("first".to_owned()),
            ..fence
        };
        let original = api_sample(fence.upstream_id, 10, 1, 0.2);
        assert!(
            storage
                .record_subscription_quota_poll(std::slice::from_ref(&original), &fence)
                .await?
        );
        assert!(
            storage
                .compare_and_put_meta_value(&fence.epoch_key, Some("first"), "second")
                .await?
        );
        let replacement = api_sample(fence.upstream_id, 100, 2, 0.9);
        assert!(
            !storage
                .record_subscription_quota_poll(std::slice::from_ref(&replacement), &fence)
                .await?
        );
        assert_poll_rows(&storage, &original).await?;

        // Ordinary CAS still rejects an existing key and an incorrect value.
        assert!(
            !storage
                .compare_and_put_meta_value(&fence.epoch_key, None, "wrong")
                .await?
        );
        assert!(
            !storage
                .compare_and_put_meta_value(&fence.epoch_key, Some("first"), "wrong")
                .await?
        );
        let current = SubscriptionQuotaPollFence {
            epoch_value: Some("second".to_owned()),
            ..fence
        };
        for invalid in [
            sample(current.upstream_id, 200, 3, 0.8, 1000),
            api_sample(Uuid::new_v4(), 200, 4, 0.8),
        ] {
            assert!(
                storage
                    .record_subscription_quota_poll(&[replacement.clone(), invalid], &current)
                    .await
                    .is_err()
            );
        }
        assert_poll_rows(&storage, &original).await?;
        Ok(())
    }
    .await;
    let teardown = fixture.drop_schema().await;
    result?;
    teardown
}

#[tokio::test]
async fn quota_poll_rejects_rotated_generation_and_deleted_upstream() -> Result<()> {
    let Some(url) = std::env::var("CI_POSTGRES_URL").ok() else {
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    storage.initialize().await?;
    let result: Result<()> = async {
        let fence = poll_fence(&storage).await?;
        let original = api_sample(fence.upstream_id, 10, 1, 0.2);
        assert!(
            storage
                .record_subscription_quota_poll(std::slice::from_ref(&original), &fence)
                .await?
        );
        let fence_record = UpstreamStore::get_by_id(&storage, fence.upstream_id)
            .await?
            .expect("poll upstream");
        let rotated = UpstreamStore::store_oauth_tokens(
            &storage,
            fence.upstream_id,
            fence_record.revision,
            EncryptedOAuthTokens::from_ciphertext(b"rotated".to_vec()),
            false,
        )
        .await?;
        let replacement = api_sample(fence.upstream_id, 100, 2, 0.9);
        assert!(
            !storage
                .record_subscription_quota_poll(std::slice::from_ref(&replacement), &fence)
                .await?
        );
        assert!(
            !storage
                .record_oauth_subscription_quota(
                    fence.upstream_id,
                    fence.oauth_token_generation,
                    std::slice::from_ref(&replacement),
                )
                .await?
        );
        assert_poll_rows(&storage, &original).await?;
        let current = SubscriptionQuotaPollFence {
            oauth_token_generation: rotated.oauth_token_generation,
            ..fence
        };
        assert!(
            storage
                .record_oauth_subscription_quota(
                    current.upstream_id,
                    current.oauth_token_generation,
                    std::slice::from_ref(&replacement),
                )
                .await?
        );
        sqlx::query("UPDATE upstream_spec_v1 SET deleted_at = NOW() WHERE id = $1")
            .bind(current.upstream_id)
            .execute(storage.pool())
            .await?;
        assert!(
            !storage
                .record_subscription_quota_poll(
                    &[api_sample(current.upstream_id, 200, 3, 0.8)],
                    &current,
                )
                .await?
        );
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT sample_id FROM upstream_subscription_quota_checkpoints_v1 ORDER BY sample_id",
        )
        .fetch_all(storage.pool())
        .await?;
        assert_eq!(ids, vec![original.sample_id, replacement.sample_id]);
        assert_eq!(
            storage
                .list_latest_subscription_quota_for_upstreams(&[current.upstream_id])
                .await?,
            vec![replacement],
        );
        Ok(())
    }
    .await;
    let teardown = fixture.drop_schema().await;
    result?;
    teardown
}

#[tokio::test]
async fn quota_fenced_headers_enforces_source_epoch_generation_and_deletion() -> Result<()> {
    let Some(url) = std::env::var("CI_POSTGRES_URL").ok() else {
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    storage.initialize().await?;
    let result: Result<()> = async {
        let fence = poll_fence(&storage).await?;
        let header = sample(fence.upstream_id, 10, 1, 0.2, 1_000);
        for invalid in [
            api_sample(fence.upstream_id, 20, 2, 0.3),
            sample(Uuid::new_v4(), 30, 3, 0.4, 1_000),
        ] {
            assert!(
                storage
                    .record_subscription_quota_fenced_headers(&[header.clone(), invalid], &fence)
                    .await
                    .is_err()
            );
        }
        assert!(
            storage
                .record_subscription_quota_fenced_headers(std::slice::from_ref(&header), &fence)
                .await?
        );
        assert!(
            storage
                .compare_and_put_meta_value(&fence.epoch_key, fence.epoch_value.as_deref(), "next")
                .await?
        );
        let stale = sample(fence.upstream_id, 40, 4, 0.8, 1_000);
        assert!(
            !storage
                .record_subscription_quota_fenced_headers(std::slice::from_ref(&stale), &fence)
                .await?
        );
        let next_fence = SubscriptionQuotaPollFence {
            epoch_value: Some("next".to_owned()),
            ..fence
        };
        let next_record = UpstreamStore::get_by_id(&storage, next_fence.upstream_id)
            .await?
            .expect("poll upstream");
        let rotated = UpstreamStore::store_oauth_tokens(
            &storage,
            next_fence.upstream_id,
            next_record.revision,
            EncryptedOAuthTokens::from_ciphertext(b"rotated".to_vec()),
            false,
        )
        .await?;
        assert!(
            !storage
                .record_subscription_quota_fenced_headers(
                    std::slice::from_ref(&stale),
                    &next_fence,
                )
                .await?
        );
        let latest_fence = SubscriptionQuotaPollFence {
            oauth_token_generation: rotated.oauth_token_generation,
            ..next_fence
        };
        assert!(
            storage
                .record_subscription_quota_fenced_headers(
                    std::slice::from_ref(&stale),
                    &latest_fence
                )
                .await?
        );
        sqlx::query("UPDATE upstream_spec_v1 SET deleted_at = NOW() WHERE id = $1")
            .bind(latest_fence.upstream_id)
            .execute(storage.pool())
            .await?;
        assert!(
            !storage
                .record_subscription_quota_fenced_headers(
                    &[sample(latest_fence.upstream_id, 50, 5, 0.9, 1_000)],
                    &latest_fence,
                )
                .await?
        );
        assert_eq!(
            storage
                .list_latest_subscription_quota_for_upstreams(&[latest_fence.upstream_id])
                .await?,
            vec![stale],
        );
        Ok(())
    }
    .await;
    let teardown = fixture.drop_schema().await;
    result?;
    teardown
}

#[tokio::test]
async fn quota_poll_absent_epoch_serializes_with_cas_and_direct_meta_writes() -> Result<()> {
    let Some(url) = std::env::var("CI_POSTGRES_URL").ok() else {
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    storage.initialize().await?;
    let result: Result<()> = async {
        for direct_write in [false, true] {
            let fence = poll_fence(&storage).await?;
            let original = api_sample(fence.upstream_id, 10, 1, 0.2);
            let records = [original.clone()];
            // Pause publication after it owns the absent key's advisory lock.
            let mut blocker = storage.pool().begin().await?;
            sqlx::query("SELECT id FROM upstream_spec_v1 WHERE id = $1 FOR UPDATE")
                .bind(fence.upstream_id)
                .execute(&mut *blocker)
                .await?;
            let publish = storage.record_subscription_quota_poll(&records, &fence);
            let reset = async {
                wait_for_meta_lock(storage.pool(), &fence.epoch_key, true).await?;
                let write = async {
                    if direct_write {
                        storage.put_meta_value(&fence.epoch_key, "reset").await?;
                    } else {
                        assert!(
                            storage
                                .compare_and_put_meta_value(&fence.epoch_key, None, "reset")
                                .await?
                        );
                    }
                    Ok::<_, anyhow::Error>(())
                };
                let unblock = async {
                    // Observe actual database lock contention, not a sleep-based
                    // assumption that the reset started before publication.
                    let observed =
                        wait_for_meta_lock(storage.pool(), &fence.epoch_key, false).await;
                    blocker.rollback().await?;
                    observed
                };
                let (write, unblock) = tokio::join!(write, unblock);
                write?;
                unblock
            };
            let (published, reset) = tokio::join!(publish, reset);
            assert!(published?);
            reset?;
            assert_poll_rows(&storage, &original).await?;
            assert_eq!(
                storage.get_meta_value(&fence.epoch_key).await?,
                Some("reset".to_owned()),
            );
            assert!(
                !storage
                    .record_subscription_quota_poll(
                        &[api_sample(fence.upstream_id, 100, 2, 0.9)],
                        &fence,
                    )
                    .await?
            );
            assert_poll_rows(&storage, &original).await?;
        }
        Ok(())
    }
    .await;
    let teardown = fixture.drop_schema().await;
    result?;
    teardown
}

#[tokio::test]
async fn quota_poll_checkpoint_failure_rolls_back_latest() -> Result<()> {
    let Some(url) = std::env::var("CI_POSTGRES_URL").ok() else {
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    storage.initialize().await?;
    let result: Result<()> = async {
        let fence = poll_fence(&storage).await?;
        sqlx::raw_sql(
            "CREATE FUNCTION reject_poll_checkpoint() RETURNS trigger
             LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'fixture checkpoint failure'; END $$;
             CREATE TRIGGER reject_poll_checkpoint BEFORE INSERT
             ON upstream_subscription_quota_checkpoints_v1 FOR EACH ROW
             EXECUTE FUNCTION reject_poll_checkpoint();",
        )
        .execute(storage.pool())
        .await?;
        assert!(
            storage
                .record_subscription_quota_poll(
                    &[api_sample(fence.upstream_id, 10, 1, 0.2)],
                    &fence,
                )
                .await
                .is_err()
        );
        assert!(
            storage
                .list_latest_subscription_quota_for_upstreams(&[fence.upstream_id])
                .await?
                .is_empty()
        );
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM upstream_subscription_quota_checkpoints_v1")
                .fetch_one(storage.pool())
                .await?;
        assert_eq!(count, 0);
        Ok(())
    }
    .await;
    let teardown = fixture.drop_schema().await;
    result?;
    teardown
}

#[tokio::test]
async fn xai_quota_windows_round_trip_through_fenced_samples_and_pool_history() -> Result<()> {
    let Some(url) = std::env::var("CI_POSTGRES_URL").ok() else {
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(1));
    let storage = PostgresStorage::new(fixture.pool.clone(), clock);
    storage.initialize().await?;
    let result: Result<()> = async {
        let fence = poll_fence_for_kind(&storage, UpstreamKind::XaiOauth).await?;
        let windows = [
            SubscriptionQuotaWindow::XaiWeekly,
            SubscriptionQuotaWindow::XaiMonthly,
        ];
        let readings: Vec<_> = windows
            .into_iter()
            .enumerate()
            .map(|(index, window)| SubscriptionQuotaSample {
                window,
                ..api_sample(fence.upstream_id, 10, index as u128 + 1, 0.25)
            })
            .collect();
        assert!(
            storage
                .record_subscription_quota_poll(&readings, &fence)
                .await?
        );
        let latest = storage
            .list_latest_subscription_quota_for_upstreams(&[fence.upstream_id])
            .await?;
        assert_eq!(latest.len(), readings.len());
        for reading in &readings {
            assert!(latest.contains(reading));
        }
        let checkpoints = storage
            .list_subscription_quota_slim_checkpoints(SubscriptionQuotaCheckpointRangeQuery {
                upstream_ids: vec![fence.upstream_id],
                windows: windows.to_vec(),
                sources: vec![SubscriptionQuotaSource::Api],
                since_unix_millis: 0,
                until_unix_millis: 10,
            })
            .await?;
        assert_eq!(checkpoints.len(), windows.len());
        let history: Vec<_> = windows
            .into_iter()
            .map(|window| PoolQuotaSnapshotRecord {
                provider: Provider::Xai,
                window,
                snapshot_at_unix_secs: 1,
                utilization: Some(0.25),
                weighted_utilization_sum: 0.25,
                capacity_ratio_sum: 1.0,
                eligible_upstreams: 1,
                contributing_upstreams: 1,
                stale_upstreams: 0,
                missing_observation_upstreams: 0,
                missing_metadata_upstreams: 0,
                header_contributing_upstreams: 0,
                api_contributing_upstreams: 1,
                max_observed_at_unix_millis: Some(10),
                computed_at_unix_millis: 1_000,
                policy_version: 1,
            })
            .collect();
        storage.record_pool_quota_snapshots(&history).await?;
        let summaries = storage
            .list_latest_pool_quota_snapshot_summaries(Provider::Xai, &windows)
            .await?;
        assert_eq!(summaries.len(), windows.len());
        assert!(
            summaries
                .iter()
                .all(|point| point.utilization == Some(0.25))
        );

        let upstream = UpstreamStore::complete_refresh(
            &storage,
            fence.upstream_id,
            Uuid::new_v4(),
            EncryptedOAuthTokens::from_ciphertext(b"refresh-of-initial".to_vec()),
        )
        .await?;
        assert_eq!(
            storage
                .list_latest_subscription_quota_for_upstreams(&[upstream.id])
                .await?,
            latest
        );
        let fence = SubscriptionQuotaPollFence {
            oauth_token_generation: upstream.oauth_token_generation,
            ..fence
        };
        let replacement = UpstreamStore::update(
            &storage,
            upstream.id,
            upstream.revision,
            cc_lb_storage_api::UpstreamUpdate {
                oauth_tokens: Some(OAuthTokensCreate {
                    tokens: EncryptedOAuthTokens::from_ciphertext(b"replacement".to_vec()),
                    never_refresh: false,
                }),
                ..Default::default()
            },
        )
        .await?;
        let latest = storage
            .list_latest_subscription_quota_for_upstreams(&[upstream.id])
            .await?;
        assert_eq!(latest.len(), windows.len());
        assert!(latest.iter().all(|reading| {
            reading.sample_kind == SubscriptionQuotaSampleKind::Absent
                && reading.utilization.is_none()
                && reading.resets_at_unix_secs.is_none()
        }));
        assert!(
            !storage
                .record_subscription_quota_poll(&readings, &fence)
                .await?
        );
        let historical = storage
            .list_subscription_quota_slim_checkpoints(SubscriptionQuotaCheckpointRangeQuery {
                upstream_ids: vec![upstream.id],
                windows: windows.to_vec(),
                sources: vec![SubscriptionQuotaSource::Api],
                since_unix_millis: 0,
                until_unix_millis: 10,
            })
            .await?;
        assert_eq!(historical, checkpoints);
        let replacement_fence = SubscriptionQuotaPollFence {
            oauth_token_generation: replacement.oauth_token_generation,
            ..fence
        };
        let resumed: Vec<_> = readings
            .into_iter()
            .map(|reading| SubscriptionQuotaSample {
                observed_at_unix_millis: 950,
                ingested_at_unix_millis: 950,
                sample_id: Uuid::new_v4(),
                ..reading
            })
            .collect();
        let untrusted = SubscriptionQuotaSample {
            sample_id: Uuid::new_v4(),
            observed_at_unix_millis: 1_050,
            utilization: Some(0.9),
            ..resumed.first().context("fixture reading")?.clone()
        };
        storage
            .record_subscription_quota_samples(std::slice::from_ref(&untrusted))
            .await?;
        let absent = SubscriptionQuotaSample {
            sample_kind: SubscriptionQuotaSampleKind::Absent,
            utilization: None,
            status: None,
            resets_at_unix_secs: None,
            ..untrusted
        };
        anyhow::ensure!(
            storage
                .record_subscription_quota_poll(&[absent], &replacement_fence)
                .await?
        );
        anyhow::ensure!(
            storage
                .list_latest_subscription_quota_for_upstreams(&[upstream.id])
                .await?
                == latest,
            "unfenced observations and fenced no-data polls must not consume the tombstone"
        );
        anyhow::ensure!(
            storage
                .record_subscription_quota_poll(&resumed, &replacement_fence)
                .await?
        );
        let stale = SubscriptionQuotaSample {
            sample_id: Uuid::new_v4(),
            observed_at_unix_millis: 949,
            utilization: Some(0.99),
            ..resumed.first().context("fixture reading")?.clone()
        };
        anyhow::ensure!(
            storage
                .record_subscription_quota_poll(&[stale], &replacement_fence)
                .await?
        );
        let latest = storage
            .list_latest_subscription_quota_for_upstreams(&[upstream.id])
            .await?;
        anyhow::ensure!(
            resumed.iter().all(|reading| latest.contains(reading)),
            "first readings from a worker 50ms behind must replace the import tombstones"
        );
        let history = storage
            .list_subscription_quota_slim_checkpoints(SubscriptionQuotaCheckpointRangeQuery {
                upstream_ids: vec![upstream.id],
                windows: windows.to_vec(),
                sources: vec![SubscriptionQuotaSource::Api],
                since_unix_millis: 0,
                until_unix_millis: 1_050,
            })
            .await?;
        for window in windows {
            let points: Vec<_> = history
                .iter()
                .filter(|sample| sample.window == window)
                .map(|sample| {
                    (
                        sample.changed_at_unix_millis,
                        sample.utilization,
                        sample.is_xai_account_boundary(),
                    )
                })
                .collect();
            anyhow::ensure!(
                points
                    == [
                        (10, Some(0.25), false),
                        (1_000, None, true),
                        (1_001, Some(0.25), false)
                    ],
                "window {window:?} must retain the boundary and equal reading: {points:?}"
            );
        }

        let first = resumed.first().context("first replacement reading")?;
        let mut expected = vec![(10, Some(0.25)), (1_000, None), (1_001, Some(0.25))];
        let history = SubscriptionQuotaCheckpointRangeQuery {
            upstream_ids: vec![upstream.id],
            windows: vec![first.window],
            sources: vec![SubscriptionQuotaSource::Api],
            since_unix_millis: 0,
            until_unix_millis: 1_050,
        };
        for (observed_at, utilization, ordered_at) in [(975, 0.5, 1_002), (990, 0.75, 1_003)] {
            let next = SubscriptionQuotaSample {
                sample_id: Uuid::new_v4(),
                observed_at_unix_millis: observed_at,
                ingested_at_unix_millis: observed_at,
                utilization: Some(utilization),
                ..first.clone()
            };
            anyhow::ensure!(
                storage
                    .record_subscription_quota_poll(std::slice::from_ref(&next), &replacement_fence)
                    .await?
            );
            anyhow::ensure!(
                storage
                    .list_latest_subscription_quota_for_upstreams(&[upstream.id])
                    .await?
                    .contains(&next)
            );
            expected.push((ordered_at, Some(utilization)));
            let actual: Vec<_> = storage
                .list_subscription_quota_slim_checkpoints(history.clone())
                .await?
                .into_iter()
                .map(|sample| (sample.changed_at_unix_millis, sample.utilization))
                .collect();
            anyhow::ensure!(
                actual == expected,
                "every accepted replacement reading must follow the boundary: {actual:?}"
            );
        }
        Ok(())
    }
    .await;
    let teardown = fixture.drop_schema().await;
    result?;
    teardown
}

async fn poll_fence(storage: &PostgresStorage) -> Result<SubscriptionQuotaPollFence> {
    poll_fence_for_kind(storage, UpstreamKind::AnthropicOauth).await
}

async fn poll_fence_for_kind(
    storage: &PostgresStorage,
    kind: UpstreamKind,
) -> Result<SubscriptionQuotaPollFence> {
    let id = Uuid::new_v4();
    let upstream = UpstreamStore::create(
        storage,
        UpstreamCreate {
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            id,
            name: format!("quota-poll-{id}"),
            kind,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: Some(OAuthTokensCreate {
                tokens: EncryptedOAuthTokens::from_ciphertext(b"initial".to_vec()),
                never_refresh: false,
            }),
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            api_key_access: None,
        },
    )
    .await?;
    Ok(SubscriptionQuotaPollFence {
        upstream_id: id,
        oauth_token_generation: upstream.oauth_token_generation,
        epoch_key: format!("quota-poll-epoch:{id}"),
        epoch_value: None,
    })
}

fn api_sample(upstream: Uuid, at: u64, id: u128, utilization: f64) -> SubscriptionQuotaSample {
    SubscriptionQuotaSample {
        source: SubscriptionQuotaSource::Api,
        ..sample(upstream, at, id, utilization, 1000)
    }
}

async fn assert_poll_rows(
    storage: &PostgresStorage,
    expected: &SubscriptionQuotaSample,
) -> Result<()> {
    assert_eq!(
        storage
            .list_latest_subscription_quota_for_upstreams(&[expected.upstream_id])
            .await?,
        vec![expected.clone()],
    );
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT sample_id FROM upstream_subscription_quota_checkpoints_v1 \
         WHERE upstream_id = $1 ORDER BY sample_id",
    )
    .bind(expected.upstream_id)
    .fetch_all(storage.pool())
    .await?;
    assert_eq!(ids, vec![expected.sample_id]);
    Ok(())
}

async fn wait_for_meta_lock(pool: &PgPool, key: &str, granted: bool) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let found: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                     SELECT 1 FROM pg_locks
                     WHERE locktype = 'advisory' AND classid = 1667460194::oid
                       AND objid = hashtext($1)::oid AND objsubid = 2 AND granted = $2
                       AND database = (SELECT oid FROM pg_database WHERE datname = current_database())
                 )",
            )
            .bind(key)
            .bind(granted)
            .fetch_one(pool)
            .await?;
            if found {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .context("quota poll/meta writer did not reach the expected advisory lock state")?
}

fn sample(
    upstream_id: Uuid,
    observed_at_unix_millis: u64,
    sample_id: u128,
    utilization: f64,
    resets_at_unix_secs: u64,
) -> SubscriptionQuotaSample {
    SubscriptionQuotaSample {
        upstream_id,
        window: SubscriptionQuotaWindow::FiveHour,
        source: SubscriptionQuotaSource::Header,
        sample_kind: SubscriptionQuotaSampleKind::Sample,
        observed_at_unix_millis,
        sample_id: Uuid::from_u128(sample_id),
        utilization: Some(utilization),
        status: Some(SubscriptionQuotaStatus::Allowed),
        resets_at_unix_secs: Some(resets_at_unix_secs),
        surpassed_threshold: None,
        representative_claim: None,
        fallback_percentage: None,
        fallback_available: None,
        overage_in_use: None,
        overage_period_monthly_utilization: None,
        upgrade_paths: None,
        disabled_reason: None,
        extra_usage_enabled: None,
        extra_usage_monthly_limit: None,
        extra_usage_used_credits: None,
        credits: None,
        ingested_at_unix_millis: observed_at_unix_millis,
    }
}

async fn insert_rollup(
    pool: &PgPool,
    upstream_id: Uuid,
    bucket_start_unix_secs: i64,
    tokens: [i64; 4],
) -> Result<()> {
    sqlx::query(
        "INSERT INTO usage_rollups_v2 \
         (resolution, bucket_start_unix_secs, principal_id, upstream_id, upstream_name, model, \
          input_tokens, output_tokens, cache_creation_input_tokens, cache_read_input_tokens, updated_at) \
         VALUES ('minute', $1, 'principal', $2, 'upstream', $3, $4, $5, $6, $7, NOW())",
    )
    .bind(bucket_start_unix_secs)
    .bind(upstream_id)
    .bind(format!("model-{bucket_start_unix_secs}"))
    .bind(tokens[0])
    .bind(tokens[1])
    .bind(tokens[2])
    .bind(tokens[3])
    .execute(pool)
    .await?;
    Ok(())
}

struct Fixture {
    isolated: crate::pg_test_support::IsolatedPg,
    pool: PgPool,
}

impl Fixture {
    async fn create(url: &str) -> Result<Self> {
        let isolated = crate::pg_test_support::IsolatedPg::create_templated(url).await?;
        match isolated.pool(4).await {
            Ok(pool) => Ok(Self { isolated, pool }),
            Err(error) => {
                let _ = isolated.drop().await;
                Err(error)
            }
        }
    }

    async fn create_empty(url: &str) -> Result<Self> {
        let isolated = crate::pg_test_support::IsolatedPg::create_empty(url).await?;
        match isolated.pool(4).await {
            Ok(pool) => Ok(Self { isolated, pool }),
            Err(error) => {
                let _ = isolated.drop().await;
                Err(error)
            }
        }
    }

    async fn drop_schema(self) -> Result<()> {
        self.pool.close().await;
        self.isolated.drop().await
    }
}

#[tokio::test]
async fn pool_history_provider_migration_preserves_legacy_anthropic() -> Result<()> {
    let Some(url) = std::env::var("CI_POSTGRES_URL").ok() else {
        eprintln!("skip: CI_POSTGRES_URL not set; requires isolated local/test postgres DSN");
        return Ok(());
    };
    let fixture = Fixture::create_empty(&url).await?;
    let result: Result<()> = async {
        let mut connection = fixture.pool.acquire().await?;
        sqlx::migrate!("./migrations")
            .run_direct(Some(162), &mut *connection, false)
            .await?;
        sqlx::query(
            "INSERT INTO pool_subscription_quota_history_v1 (
                snapshot_at_unix_secs, quota_window, utilization, weighted_utilization_sum,
                capacity_ratio_sum, eligible_upstreams, contributing_upstreams,
                stale_upstreams, missing_observation_upstreams, missing_metadata_upstreams,
                header_contributing_upstreams, api_contributing_upstreams,
                max_observed_at_unix_millis, computed_at_unix_millis, policy_version
            ) VALUES (10, '5h', 0.3, 1.2, 4, 7, 3, 2, 1, 1, 1, 2, 9000, 11000, 7),
                     (20, '7d', NULL, 1.2, 4, 7, 3, 2, 1, 1, 1, 2, 9000, 11000, 7)",
        )
        .execute(&mut *connection)
        .await?;
        drop(connection);
        let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
        storage.initialize().await?;
        storage.initialize().await?;
        let expected = PoolQuotaSnapshotRecord {
            provider: Provider::Anthropic,
            snapshot_at_unix_secs: 10,
            window: SubscriptionQuotaWindow::FiveHour,
            utilization: Some(0.3),
            weighted_utilization_sum: 1.2,
            capacity_ratio_sum: 4.0,
            eligible_upstreams: 7,
            contributing_upstreams: 3,
            stale_upstreams: 2,
            missing_observation_upstreams: 1,
            missing_metadata_upstreams: 1,
            header_contributing_upstreams: 1,
            api_contributing_upstreams: 2,
            max_observed_at_unix_millis: Some(9000),
            computed_at_unix_millis: 11000,
            policy_version: 7,
        };
        let windows = [
            SubscriptionQuotaWindow::FiveHour,
            SubscriptionQuotaWindow::SevenDay,
        ];
        let mut legacy = storage
            .list_latest_pool_quota_snapshot_summaries(Provider::Anthropic, &windows)
            .await?;
        assert_eq!(
            legacy,
            vec![
                PoolQuotaSnapshotSummaryRecord::from(&expected),
                PoolQuotaSnapshotSummaryRecord::from(&PoolQuotaSnapshotRecord {
                    snapshot_at_unix_secs: 20,
                    window: SubscriptionQuotaWindow::SevenDay,
                    utilization: None,
                    ..expected.clone()
                }),
            ]
        );
        for provider in [Provider::Openai, Provider::Gemini] {
            assert!(
                storage
                    .list_latest_pool_quota_snapshot_summaries(provider, &windows)
                    .await?
                    .is_empty()
            );
        }
        // A running older node must still be able to record Anthropic history.
        sqlx::query(
            "INSERT INTO pool_subscription_quota_history_v1 (
                snapshot_at_unix_secs, quota_window, utilization, weighted_utilization_sum,
                capacity_ratio_sum, eligible_upstreams, contributing_upstreams,
                stale_upstreams, missing_observation_upstreams, missing_metadata_upstreams,
                header_contributing_upstreams, api_contributing_upstreams,
                max_observed_at_unix_millis, computed_at_unix_millis, policy_version
            ) VALUES (30, '5h', 0.3, 1.2, 4, 7, 3, 2, 1, 1, 1, 2, 9000, 11000, 7)",
        )
        .execute(storage.pool())
        .await?;
        legacy[0].snapshot_at_unix_secs = 30;
        storage
            .record_pool_quota_snapshots(&[PoolQuotaSnapshotRecord {
                provider: Provider::Openai,
                snapshot_at_unix_secs: 40,
                utilization: Some(0.8),
                ..expected
            }])
            .await?;
        assert_eq!(
            storage
                .list_latest_pool_quota_snapshot_summaries(Provider::Anthropic, &windows)
                .await?,
            legacy
        );
        let old_reader: (i64, Option<f64>) = sqlx::query_as(
            "SELECT snapshot_at_unix_secs, utilization
             FROM pool_subscription_quota_history_v1
             WHERE quota_window = '5h'
             ORDER BY snapshot_at_unix_secs DESC LIMIT 1",
        )
        .fetch_one(storage.pool())
        .await?;
        assert_eq!(
            old_reader,
            (30, Some(0.3)),
            "old nodes must not read OpenAI as Anthropic"
        );
        Ok(())
    }
    .await;
    let teardown = fixture.drop_schema().await;
    result?;
    teardown
}

fn provider_pool_record(
    provider: Provider,
    window: SubscriptionQuotaWindow,
    at: i64,
) -> PoolQuotaSnapshotRecord {
    PoolQuotaSnapshotRecord {
        provider,
        snapshot_at_unix_secs: at,
        window,
        utilization: Some(0.25),
        weighted_utilization_sum: 0.25,
        capacity_ratio_sum: 1.0,
        eligible_upstreams: 2,
        contributing_upstreams: 1,
        stale_upstreams: 1,
        missing_observation_upstreams: 0,
        missing_metadata_upstreams: 0,
        header_contributing_upstreams: 0,
        api_contributing_upstreams: 1,
        max_observed_at_unix_millis: Some(at * 1000),
        computed_at_unix_millis: at * 1000,
        policy_version: 1,
    }
}

#[tokio::test]
async fn pool_history_provider_split_mixed_writes_are_atomic() -> Result<()> {
    let Some(url) = std::env::var("CI_POSTGRES_URL").ok() else {
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    storage.initialize().await?;
    let result: Result<()> = async {
        let original =
            provider_pool_record(Provider::Anthropic, SubscriptionQuotaWindow::FiveHour, 10);
        storage
            .record_pool_quota_snapshots(std::slice::from_ref(&original))
            .await?;
        let replacement = PoolQuotaSnapshotRecord {
            utilization: Some(0.75),
            weighted_utilization_sum: 0.75,
            ..original.clone()
        };
        let records = [
            replacement,
            provider_pool_record(Provider::Openai, SubscriptionQuotaWindow::FiveHour, 10),
            provider_pool_record(
                Provider::Gemini,
                SubscriptionQuotaWindow::GeminiFiveHour,
                10,
            ),
        ];
        sqlx::raw_sql(
            "CREATE FUNCTION reject_provider_pool_insert() RETURNS trigger
             LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'fixture insert failure'; END $$;
             CREATE TRIGGER reject_provider_pool_insert BEFORE INSERT
             ON pool_subscription_quota_history_v2 FOR EACH ROW
             EXECUTE FUNCTION reject_provider_pool_insert();",
        )
        .execute(storage.pool())
        .await?;
        assert!(storage.record_pool_quota_snapshots(&records).await.is_err());
        assert_eq!(
            storage
                .list_latest_pool_quota_snapshot_summaries(Provider::Anthropic, &[original.window])
                .await?,
            vec![PoolQuotaSnapshotSummaryRecord::from(&original)],
        );
        for record in &records[1..] {
            assert!(
                storage
                    .list_latest_pool_quota_snapshot_summaries(record.provider, &[record.window])
                    .await?
                    .is_empty()
            );
        }
        sqlx::query(
            "DROP TRIGGER reject_provider_pool_insert ON pool_subscription_quota_history_v2",
        )
        .execute(storage.pool())
        .await?;
        storage.record_pool_quota_snapshots(&records).await?;
        storage.record_pool_quota_snapshots(&records).await?;
        for record in records {
            assert_eq!(
                storage
                    .list_pool_quota_snapshot_summaries_in_range(
                        record.provider,
                        &[record.window],
                        10,
                        10,
                    )
                    .await?,
                vec![PoolQuotaSnapshotSummaryRecord::from(&record)],
            );
        }
        Ok(())
    }
    .await;
    let teardown = fixture.drop_schema().await;
    result?;
    teardown
}

#[tokio::test]
async fn pool_history_provider_split_prunes_oldest_with_one_budget() -> Result<()> {
    let Some(url) = std::env::var("CI_POSTGRES_URL").ok() else {
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    storage.initialize().await?;
    let result: Result<()> = async {
        let series = [
            (
                Provider::Anthropic,
                SubscriptionQuotaWindow::FiveHour,
                10,
                100,
            ),
            (
                Provider::Anthropic,
                SubscriptionQuotaWindow::SevenDayFable,
                15,
                90,
            ),
            (Provider::Openai, SubscriptionQuotaWindow::FiveHour, 20, 100),
            (Provider::Openai, SubscriptionQuotaWindow::SevenDay, 25, 80),
            (
                Provider::Gemini,
                SubscriptionQuotaWindow::GeminiFiveHour,
                30,
                100,
            ),
        ];
        let mut expected = series
            .iter()
            .flat_map(|&(provider, window, old, anchor)| {
                [old, anchor, 110].map(|at| provider_pool_record(provider, window, at))
            })
            .collect::<Vec<_>>();
        storage.record_pool_quota_snapshots(&expected).await?;
        assert_eq!(storage.prune_pool_quota_history_before(100, 0).await?, 0);
        for (provider, window, old, _) in series {
            assert_eq!(storage.prune_pool_quota_history_before(100, 1).await?, 1);
            expected.retain(|record| {
                !(record.provider == provider
                    && record.window == window
                    && record.snapshot_at_unix_secs == old)
            });
            for (provider, window, _, _) in series {
                let rows = storage
                    .list_pool_quota_snapshot_summaries_in_range(provider, &[window], 0, 200)
                    .await?;
                let remaining = expected
                    .iter()
                    .filter(|record| record.provider == provider && record.window == window)
                    .map(PoolQuotaSnapshotSummaryRecord::from)
                    .collect::<Vec<_>>();
                assert_eq!(
                    rows, remaining,
                    "one oldest row across both tables, with independent anchors"
                );
            }
        }
        assert_eq!(storage.prune_pool_quota_history_before(100, 1).await?, 0);
        Ok(())
    }
    .await;
    let teardown = fixture.drop_schema().await;
    result?;
    teardown
}

#[tokio::test]
async fn pool_history_provider_split_prune_failure_rolls_back_both_tables() -> Result<()> {
    let Some(url) = std::env::var("CI_POSTGRES_URL").ok() else {
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    storage.initialize().await?;
    let result: Result<()> = async {
        let series = [
            (Provider::Anthropic, SubscriptionQuotaWindow::FiveHour, 10),
            (Provider::Openai, SubscriptionQuotaWindow::FiveHour, 20),
        ];
        let records = series
            .iter()
            .flat_map(|&(provider, window, old)| {
                [old, 100].map(|at| provider_pool_record(provider, window, at))
            })
            .collect::<Vec<_>>();
        storage.record_pool_quota_snapshots(&records).await?;
        sqlx::raw_sql(
            "CREATE TABLE provider_pool_prune_probe (calls INTEGER NOT NULL);
             INSERT INTO provider_pool_prune_probe VALUES (0);
             CREATE FUNCTION reject_second_pool_delete() RETURNS trigger
             LANGUAGE plpgsql AS $$
             DECLARE calls_after INTEGER;
             BEGIN
                 UPDATE provider_pool_prune_probe SET calls = calls + 1
                 RETURNING calls INTO calls_after;
                 IF calls_after = 2 THEN RAISE EXCEPTION 'fixture second delete failure'; END IF;
                 RETURN NULL;
             END $$;
             CREATE TRIGGER reject_pool_delete AFTER DELETE
             ON pool_subscription_quota_history_v1 FOR EACH STATEMENT
             EXECUTE FUNCTION reject_second_pool_delete();
             CREATE TRIGGER reject_pool_delete AFTER DELETE
             ON pool_subscription_quota_history_v2 FOR EACH STATEMENT
             EXECUTE FUNCTION reject_second_pool_delete();",
        )
        .execute(storage.pool())
        .await?;
        assert!(
            storage
                .prune_pool_quota_history_before(100, 2)
                .await
                .is_err()
        );
        let calls: i32 = sqlx::query_scalar("SELECT calls FROM provider_pool_prune_probe")
            .fetch_one(storage.pool())
            .await?;
        assert_eq!(
            calls, 0,
            "the first table's trigger mutation must also roll back"
        );
        for (provider, window, _) in series {
            let actual = storage
                .list_pool_quota_snapshot_summaries_in_range(provider, &[window], 0, 200)
                .await?;
            let expected = records
                .iter()
                .filter(|record| record.provider == provider)
                .map(PoolQuotaSnapshotSummaryRecord::from)
                .collect::<Vec<_>>();
            assert_eq!(actual, expected);
        }
        sqlx::raw_sql(
            "DROP TRIGGER reject_pool_delete ON pool_subscription_quota_history_v1;
             DROP TRIGGER reject_pool_delete ON pool_subscription_quota_history_v2;",
        )
        .execute(storage.pool())
        .await?;
        assert_eq!(storage.prune_pool_quota_history_before(100, 2).await?, 2);
        for (provider, window, _) in series {
            let expected = provider_pool_record(provider, window, 100);
            assert_eq!(
                storage
                    .list_pool_quota_snapshot_summaries_in_range(provider, &[window], 0, 200)
                    .await?,
                vec![PoolQuotaSnapshotSummaryRecord::from(&expected)],
            );
        }
        Ok(())
    }
    .await;
    let teardown = fixture.drop_schema().await;
    result?;
    teardown
}
