use crate::admin_test_common;
#[path = "support/subscription_quota_fixture.rs"]
mod subscription_quota_fixture;

use std::sync::Arc;

use axum::http::StatusCode;
use cc_lb_clock::{ClockHandle, TestClock};
use cc_lb_config::Config;
use cc_lb_storage_api::{
    PoolQuotaHistoryStore, Provider, RequestEventStore, SubscriptionQuotaSourceMerge,
    SubscriptionQuotaWindow, UpstreamSubscriptionQuotaStore, UsageRollupStore,
};

use subscription_quota_fixture::{
    NOW_UNIX_SECS, assert_close, create_oauth_upstream, quota_sample, usage_event,
};

#[tokio::test]
async fn subscription_quota_slim_aggregate_and_snapshot_are_independent_of_usage_rollups() {
    use cc_lb_control::subscription_quotas::record_provider_pool_quota_snapshots_now;

    let clock = Arc::new(TestClock::new_at_secs(NOW_UNIX_SECS));
    let server = admin_test_common::spawn_admin_server_with_clock(clock.clone()).await;
    let upstream_id = create_oauth_upstream(&server, "quota-observation").await;
    let window = SubscriptionQuotaWindow::FiveHour;
    let provider = Provider::Anthropic;
    server
        .storage
        .record_subscription_quota_samples(&[quota_sample(
            upstream_id,
            window,
            NOW_UNIX_SECS - 60,
            1,
            0.25,
            NOW_UNIX_SECS + 3_600,
        )])
        .await
        .unwrap();
    let path = "/admin/v1/subscription-quotas/aggregate?windows=5h&source=header";
    let (status, _, before) = server.client.get(path).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(before["windows"][0]["utilization_percent"], 25.0);
    assert_eq!(before["windows"][0]["confidence"], "plan_weighted");
    record_provider_pool_quota_snapshots_now(
        server.storage.as_ref(),
        &server.dynamic_view,
        &admin_test_common::test_aead(),
        provider,
        clock.as_ref(),
    )
    .await
    .unwrap();
    let original = server
        .storage
        .list_latest_pool_quota_snapshot_summaries(provider, &[window])
        .await
        .unwrap();
    assert_eq!(original.len(), 1);
    assert_eq!(original[0].utilization, Some(0.25));

    server
        .storage
        .append_request_event(&usage_event(
            NOW_UNIX_SECS - 60,
            "quota-rollup",
            upstream_id,
            "quota-observation",
            40_000,
        ))
        .await
        .unwrap();
    let run = server.storage.rollup_usage_once().await.unwrap();
    assert_eq!(run.processed_events, 1);
    let (status, _, after) = server.client.get(path).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(after, before);

    clock.advance_secs(60);
    record_provider_pool_quota_snapshots_now(
        server.storage.as_ref(),
        &server.dynamic_view,
        &admin_test_common::test_aead(),
        provider,
        clock.as_ref(),
    )
    .await
    .unwrap();
    let unchanged = server
        .storage
        .list_latest_pool_quota_snapshot_summaries(provider, &[window])
        .await
        .unwrap();
    assert_eq!(unchanged, original);
}

#[tokio::test]
async fn subscription_quota_slim_aggregate_preserves_two_window_weights_for_fifty_upstreams() {
    let clock: ClockHandle = Arc::new(TestClock::new_at_secs(NOW_UNIX_SECS));
    let server = admin_test_common::spawn_admin_server_with_clock(clock).await;
    let mut upstream_ids = Vec::with_capacity(50);
    let mut samples = Vec::with_capacity(100);
    for index in 0..50_u128 {
        let name = format!("quota-parity-{index}");
        let upstream_id = create_oauth_upstream(&server, &name).await;
        upstream_ids.push(upstream_id);
        let sample_seed = index * 2;
        samples.extend([
            quota_sample(
                upstream_id,
                SubscriptionQuotaWindow::FiveHour,
                NOW_UNIX_SECS - 1_200,
                sample_seed,
                0.5,
                NOW_UNIX_SECS + 3_600,
            ),
            quota_sample(
                upstream_id,
                SubscriptionQuotaWindow::SevenDay,
                NOW_UNIX_SECS - 1_800,
                sample_seed + 1,
                0.5,
                NOW_UNIX_SECS + 2 * 24 * 3_600,
            ),
        ]);
    }
    server
        .storage
        .record_subscription_quota_samples(&samples)
        .await
        .unwrap();
    let upstream_ids = upstream_ids
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",");

    let (status, _, body) = server
        .client
        .get(&format!(
            "/admin/v1/subscription-quotas/aggregate?upstream_ids={upstream_ids}&windows=5h,7d&source=header"
        ))
        .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["upstream_count"], 50);
    let windows = body["windows"].as_array().expect("aggregate windows");
    assert_eq!(windows.len(), 2);
    for window in windows {
        assert_eq!(window["confidence"], "plan_weighted");
        assert_eq!(window["contributing_upstreams"], 50);
        assert_eq!(window["stale_upstreams"], 0);
        assert_eq!(window["missing_capacity_upstreams"], 0);
        assert_close(&window["utilization"], 0.5);
        assert_close(&window["utilization_percent"], 50.0);
        let lots = window["provider_lots"].as_array().expect("provider lots");
        assert_eq!(lots.len(), 50);
        for lot in lots {
            assert_eq!(lot["confidence"], "observed");
            assert_close(&lot["utilization"], 0.5);
        }
    }
}

#[tokio::test]
async fn subscription_quota_aggregate_is_identical_after_independent_storage_and_view_restart() {
    let clock: ClockHandle = Arc::new(TestClock::new_at_secs(NOW_UNIX_SECS));
    let server = admin_test_common::spawn_admin_server_with_clock(clock.clone()).await;
    let upstream_id = create_oauth_upstream(&server, "quota-restart").await;
    server
        .storage
        .record_subscription_quota_samples(&[quota_sample(
            upstream_id,
            SubscriptionQuotaWindow::FiveHour,
            NOW_UNIX_SECS - 1_200,
            1,
            0.5,
            NOW_UNIX_SECS + 3_600,
        )])
        .await
        .unwrap();
    let (status, _, first) = server
        .client
        .get(&format!(
            "/admin/v1/subscription-quotas/aggregate?upstream_ids={upstream_id}&windows=5h&source=header&max_staleness_secs=3600"
        ))
        .await;
    assert_eq!(status, StatusCode::OK);

    let restarted_storage = admin_test_common::sqlite_storage_with_clock(
        server._dir.path(),
        "admin.sqlite",
        clock.clone(),
    )
    .await;
    let restarted = cc_lb_control::subscription_quotas::build_cc_lb_aggregate_response(
        restarted_storage.as_ref(),
        &admin_test_common::dynamic_view_holder(&Config::default()),
        &admin_test_common::test_aead(),
        Some(vec![upstream_id]),
        vec![SubscriptionQuotaWindow::FiveHour],
        SubscriptionQuotaSourceMerge::Header,
        3_600,
        clock.as_ref(),
    )
    .await
    .unwrap();
    let restarted = serde_json::to_value(restarted).unwrap();
    assert_eq!(
        serde_json::to_vec(&first).unwrap(),
        serde_json::to_vec(&restarted).unwrap(),
        "the same database must reproduce the aggregate with a fresh storage connection and dynamic view"
    );
}
