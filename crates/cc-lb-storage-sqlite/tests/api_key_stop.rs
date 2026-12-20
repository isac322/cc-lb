//! Storage-clock timing of replicated API-key stops: first probe delay, probe lease expiry,
//! retry scheduling, and in-process change announcements.

use std::{sync::Arc, time::Duration};

use cc_lb_clock::TestClock;
use cc_lb_storage_api::{
    API_KEY_STOP_FIRST_PROBE_DELAY_SECS, API_KEY_STOP_NOTIFY_PAYLOAD,
    API_KEY_STOP_PROBE_LEASE_SECS, ApiKeyProbeOutcome, ApiKeyStop, ApiKeyStopReason, ChangeChannel,
    RuntimeChangeNotifier, UpstreamCreate, UpstreamHealthStateStore, UpstreamKind, UpstreamRecord,
    UpstreamStore,
};
use cc_lb_storage_sqlite::SqliteStorage;
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::common::templated_sqlite_storage;

async fn open(clock: &Arc<TestClock>) -> (tempfile::TempDir, SqliteStorage) {
    let dir = tempfile::tempdir().expect("tempdir");
    let storage = templated_sqlite_storage(&dir.path().join("stop.sqlite"), clock.clone())
        .await
        .expect("open sqlite");
    (dir, storage)
}

async fn create_upstream(storage: &SqliteStorage, name: &str) -> UpstreamRecord {
    UpstreamStore::create(
        storage,
        UpstreamCreate {
            id: Uuid::new_v4(),
            name: name.to_owned(),
            kind: UpstreamKind::AnthropicApiKey,
            base_url: None,
            api_key_ciphertext: Some(vec![1, 2, 3]),
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            api_key_access: None,
        },
    )
    .await
    .expect("create upstream")
}

fn billing(upstream: &UpstreamRecord) -> ApiKeyStop {
    ApiKeyStop {
        upstream_id: upstream.id,
        revision: upstream.revision,
        billing_identity_revision: upstream.billing_identity_revision,
        reason: ApiKeyStopReason::Billing,
        billing_kind: None,
        model: "model-a".to_owned(),
        generation: Uuid::new_v4(),
        failures: 0,
    }
}

#[tokio::test]
async fn api_key_stop_billing_probe_waits_first_delay_then_leases() {
    let clock = Arc::new(TestClock::new_at_secs(1_800_000_000));
    let (_dir, storage) = open(&clock).await;
    let upstream = create_upstream(&storage, "stop-timing").await;
    let stop = billing(&upstream);
    assert!(storage.record_api_key_stop(&stop).await.expect("record"));

    clock.advance_secs(API_KEY_STOP_FIRST_PROBE_DELAY_SECS - 1);
    assert!(
        storage
            .claim_api_key_probe(Uuid::new_v4())
            .await
            .expect("claim")
            .is_none(),
        "not due one second before the first probe delay"
    );
    clock.advance_secs(1);
    let crashed = Uuid::new_v4();
    let claimed = storage
        .claim_api_key_probe(crashed)
        .await
        .expect("claim")
        .expect("due at the first probe delay");
    assert_eq!(claimed, stop);

    clock.advance_secs(API_KEY_STOP_PROBE_LEASE_SECS - 1);
    assert!(
        storage
            .claim_api_key_probe(Uuid::new_v4())
            .await
            .expect("claim")
            .is_none(),
        "the lease holds until it expires"
    );
    clock.advance_secs(1);
    assert!(
        !storage
            .finish_api_key_probe(&claimed, crashed, ApiKeyProbeOutcome::Recovered)
            .await
            .expect("finish"),
        "an expired lease cannot report an outcome"
    );
    let token = Uuid::new_v4();
    let reclaimed = storage
        .claim_api_key_probe(token)
        .await
        .expect("claim")
        .expect("an expired lease is reclaimable");
    assert_eq!(reclaimed.generation, stop.generation);

    assert!(
        storage
            .finish_api_key_probe(&reclaimed, token, ApiKeyProbeOutcome::RetryAfter(120))
            .await
            .expect("finish")
    );
    clock.advance_secs(119);
    assert!(
        storage
            .claim_api_key_probe(Uuid::new_v4())
            .await
            .expect("claim")
            .is_none(),
        "RetryAfter delays the next probe"
    );
    clock.advance_secs(1);
    let retried = storage
        .claim_api_key_probe(Uuid::new_v4())
        .await
        .expect("claim")
        .expect("due after RetryAfter");
    assert_eq!(retried.failures, 1);
}

#[tokio::test]
async fn api_key_stop_huge_retry_after_saturates_instead_of_failing() {
    let clock = Arc::new(TestClock::new_at_secs(1_800_000_000));
    let (_dir, storage) = open(&clock).await;
    let upstream = create_upstream(&storage, "stop-huge-retry").await;
    assert!(
        storage
            .record_api_key_stop(&billing(&upstream))
            .await
            .expect("record")
    );
    clock.advance_secs(API_KEY_STOP_FIRST_PROBE_DELAY_SECS);
    let token = Uuid::new_v4();
    let claimed = storage
        .claim_api_key_probe(token)
        .await
        .expect("claim")
        .expect("due");
    assert!(
        storage
            .finish_api_key_probe(&claimed, token, ApiKeyProbeOutcome::RetryAfter(u64::MAX))
            .await
            .expect("finish")
    );
    clock.advance_secs(365 * 86_400);
    assert!(
        storage
            .claim_api_key_probe(Uuid::new_v4())
            .await
            .expect("claim")
            .is_none()
    );
}

#[tokio::test]
async fn api_key_stop_set_changes_are_announced_in_process() {
    let clock = Arc::new(TestClock::new_at_secs(1_800_000_000));
    let (_dir, storage) = open(&clock).await;
    let upstream = create_upstream(&storage, "stop-notify").await;
    let mut events = storage.subscribe().await.expect("subscribe");

    let stop = ApiKeyStop {
        reason: ApiKeyStopReason::Invalid,
        ..billing(&upstream)
    };
    assert!(storage.record_api_key_stop(&stop).await.expect("record"));
    expect_stop_event(&mut events).await;

    assert!(
        storage
            .clear_invalid_api_key_stop(upstream.id, upstream.revision, stop.generation)
            .await
            .expect("clear")
    );
    expect_stop_event(&mut events).await;

    let stop = billing(&upstream);
    assert!(storage.record_api_key_stop(&stop).await.expect("record"));
    expect_stop_event(&mut events).await;
    clock.advance_secs(API_KEY_STOP_FIRST_PROBE_DELAY_SECS);
    let token = Uuid::new_v4();
    let claimed = storage
        .claim_api_key_probe(token)
        .await
        .expect("claim")
        .expect("due");
    assert!(
        storage
            .finish_api_key_probe(&claimed, token, ApiKeyProbeOutcome::Recovered)
            .await
            .expect("finish")
    );
    expect_stop_event(&mut events).await;
}

async fn expect_stop_event(events: &mut broadcast::Receiver<cc_lb_storage_api::ChangeEvent>) {
    let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("an api key stop announcement")
        .expect("open change channel");
    assert_eq!(event.channel, ChangeChannel::UpstreamHealth);
    assert_eq!(event.payload, API_KEY_STOP_NOTIFY_PAYLOAD);
}
