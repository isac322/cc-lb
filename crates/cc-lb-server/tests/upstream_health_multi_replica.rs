use std::sync::Arc;
use std::time::Duration;

use cc_lb_clock::{ClockHandle, TestClock};
use cc_lb_engine::upstream_health::{
    HealthDegradationReason, HealthTransitionSink, LaneAState, PeerHealthSnapshot,
    UpstreamAvailability, UpstreamHealthConfig, UpstreamHealthTransition,
};
use cc_lb_server::upstream_health_sync::{hydrate_from_store, spawn_upstream_health_sync};
use cc_lb_storage_api::upstream::{UpstreamCreate, UpstreamKind, UpstreamRecord, UpstreamStore};
use cc_lb_storage_api::{
    MAX_CHANGE_PAYLOAD_LEN, Storage as StorageTrait, UpstreamHealthSnapshot, UpstreamHealthUpsert,
    decode_upstream_health_notify_payload, encode_upstream_health_notify_payload,
};
use tokio::sync::Notify;
use uuid::Uuid;

struct NotifyOnTransition(Arc<Notify>);

impl HealthTransitionSink for NotifyOnTransition {
    fn on_transition(&self, _event: UpstreamHealthTransition) {
        self.0.notify_one();
    }
}

#[test]
fn unit_compact_notify_payload_fits_100_bytes_and_roundtrips() {
    let snapshot = UpstreamHealthSnapshot {
        upstream_id: Uuid::from_u128(0x1122_3344_5566_7788_99aa_bbcc_ddee_ff00),
        version: u64::from(u32::MAX),
        lane_a_state: 1,
        demoted_remaining_ms: 18_000_000,
        rate_limited_remaining_ms: 86_400_000,
        failure_streak: 99,
        last_reason: HealthDegradationReason::Overload as u8,
        probe_lease_owner: Some("replica-a".to_owned()),
        probe_lease_remaining_ms: 5_000,
    };
    let wire = encode_upstream_health_notify_payload(&snapshot);
    assert!(
        wire.len() <= MAX_CHANGE_PAYLOAD_LEN,
        "wire payload must fit PG 100B cap, got {} bytes: {wire}",
        wire.len()
    );
    let decoded = decode_upstream_health_notify_payload(&wire).expect("payload decodes");
    assert_eq!(decoded.upstream_id, snapshot.upstream_id);
    assert_eq!(decoded.version, snapshot.version);
    assert_eq!(decoded.lane_a_state, snapshot.lane_a_state);
    assert_eq!(decoded.demoted_remaining_ms, snapshot.demoted_remaining_ms);
    assert_eq!(
        decoded.rate_limited_remaining_ms,
        snapshot.rate_limited_remaining_ms
    );
    assert_eq!(decoded.failure_streak, snapshot.failure_streak);
    assert_eq!(decoded.last_reason, snapshot.last_reason);
    assert_eq!(
        decoded.probe_lease_remaining_ms,
        snapshot.probe_lease_remaining_ms
    );
    assert!(decode_upstream_health_notify_payload("malformed").is_none());
}

#[test]
fn unit_m2_clock_skew_remaining_ms_anchoring_and_uncommitted_overlay() {
    let _clock_a: ClockHandle = Arc::new(TestClock::new_at_secs(2_000_060));
    let clock_b = Arc::new(TestClock::new_at_secs(2_000_000 - 60));
    let id = Uuid::from_u128(10);

    let avail_b = Arc::new(UpstreamAvailability::new(
        UpstreamHealthConfig::default(),
        clock_b.clone(),
    ));
    // Peer A sends compact snapshot with 45s remaining relative to server clock, not wall-clock ts.
    avail_b.apply_peer_snapshot(PeerHealthSnapshot {
        upstream_id: id,
        version: 2,
        lane_a_state: LaneAState::Demoted,
        demoted_remaining_ms: 45_000,
        rate_limited_remaining_ms: 0,
        failure_streak: 1,
        reason: HealthDegradationReason::Overload,
        probe_lease_owner: None,
        probe_lease_remaining_ms: 0,
    });
    let snap = avail_b.slot_snapshot(id).expect("slot on B");
    assert_eq!(snap.lane_a, LaneAState::Demoted);
    assert_eq!(snap.demoted_remaining_ms, 45_000);

    // Uncommitted local overlay protection: B locally escalates before commit, older peer version
    // must NOT overwrite B's local state.
    clock_b.advance(Duration::from_secs(46));
    let guard = avail_b.try_begin_probe(id).expect("probe on B");
    guard.record_overload(
        Some(Duration::from_secs(120)),
        HealthDegradationReason::Overload,
    );
    let before_stale = avail_b.slot_snapshot(id).expect("local failure streak=2");
    assert_eq!(before_stale.failure_streak, 2);

    avail_b.apply_peer_snapshot(PeerHealthSnapshot {
        upstream_id: id,
        version: 1,
        lane_a_state: LaneAState::Healthy,
        demoted_remaining_ms: 0,
        rate_limited_remaining_ms: 0,
        failure_streak: 0,
        reason: HealthDegradationReason::None,
        probe_lease_owner: None,
        probe_lease_remaining_ms: 0,
    });
    let after_stale = avail_b.slot_snapshot(id).expect("protected overlay");
    assert_eq!(after_stale.lane_a, LaneAState::Demoted);
    assert_eq!(after_stale.failure_streak, 2);
}

#[tokio::test]
async fn sqlite_m3_m5_sync_hydrate_and_local_probe_fallback() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("upstream-health-sync.sqlite");
    let clock_handle: ClockHandle = Arc::new(cc_lb_clock::SystemClock);
    let storage: Arc<dyn StorageTrait> = Arc::new(
        cc_lb_storage_sqlite::open_sqlite(
            db_path.to_str().expect("utf8 path"),
            clock_handle.clone(),
        )
        .await
        .expect("sqlite open"),
    );
    storage.initialize().await.expect("sqlite init");

    let cfg = UpstreamHealthConfig {
        failures_to_open: 2,
        half_open_after: Duration::from_secs(20),
        ..UpstreamHealthConfig::default()
    };
    let avail_a =
        Arc::new(UpstreamAvailability::new(cfg, clock_handle.clone()).with_replica_id("rep-a"));
    let sync_a = spawn_upstream_health_sync(avail_a.clone(), storage.clone());

    let id = Uuid::from_u128(42);
    for _ in 0..2 {
        avail_a.record_overload(
            id,
            Some(Duration::from_secs(30)),
            HealthDegradationReason::Overload,
        );
    }

    // Wait for coalescing writer to persist into SQLite without fixed sleep polling.
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let active = storage
                .list_active_upstream_health()
                .await
                .expect("list active");
            if active
                .iter()
                .any(|r| r.upstream_id == id && r.lane_a_state == 1)
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("writer persisted demotion to SQLite");

    // A single-node store has no peers to tell; the local cooldown still applies.
    assert!(storage.subscribe_model_cooldowns().is_none());
    let model = cc_lb_engine::ModelCooldownKey(Uuid::from_u128(7));
    avail_a.record_model_rate_limit(model, Duration::from_secs(30));
    assert!(avail_a.model_cooldown_remaining_ms(model) > 0);

    // Replica B hydrates missed updates cleanly via hydrate_from_store.
    let avail_b = UpstreamAvailability::new(cfg, clock_handle.clone()).with_replica_id("rep-b");
    hydrate_from_store(&avail_b, &*storage).await;
    let snap_b = avail_b.slot_snapshot(id).expect("hydrated on B");
    assert_eq!(snap_b.lane_a, LaneAState::Demoted);
    assert!(snap_b.demoted_remaining_ms > 0);

    // Verify local probe fallback when no DB lease exists (e.g., SQLite / unreachable PG).
    let test_clock = Arc::new(TestClock::new_at_secs(1_700_000_000));
    let avail_fallback = Arc::new(UpstreamAvailability::new(cfg, test_clock.clone()));
    let notify = Arc::new(Notify::new());
    avail_fallback.set_transition_sink(Some(Arc::new(NotifyOnTransition(notify))));
    avail_fallback.record_overload(id, None, HealthDegradationReason::Overload);
    avail_fallback.record_overload(id, None, HealthDegradationReason::Overload);
    test_clock.advance(Duration::from_secs(21));
    let guard = avail_fallback
        .try_begin_probe(id)
        .expect("local equal-jitter allows single probe without DB lease");
    guard.record_success();
    assert_eq!(
        avail_fallback.slot_snapshot(id).expect("healed").lane_a,
        LaneAState::Healthy
    );

    sync_a.shutdown().await;
    let _ = UpstreamHealthUpsert {
        upstream_id: id,
        lane_a_state: 0,
        demoted_remaining_ms: 0,
        rate_limited_remaining_ms: 0,
        failure_streak: 0,
        last_reason: 0,
        clear_probe_lease: true,
        update_lane_a: true,
        update_rate_limit: true,
    };
}

#[tokio::test]
async fn sqlite_upsert_preserves_independent_lane_a_and_lane_b_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("lane-isolation.db");
    let clock: ClockHandle = Arc::new(TestClock::new_at_secs(1_700_000_000));
    let storage: Arc<dyn StorageTrait> = Arc::new(
        cc_lb_storage_sqlite::open_sqlite(db_path.to_str().expect("utf8"), clock)
            .await
            .expect("sqlite open"),
    );
    storage.initialize().await.expect("sqlite init");

    let id = Uuid::from_u128(99);
    // Write Lane B rate-limit first without touching Lane A.
    let s1 = storage
        .upsert_upstream_health(&UpstreamHealthUpsert {
            upstream_id: id,
            lane_a_state: 0,
            demoted_remaining_ms: 0,
            rate_limited_remaining_ms: 60_000,
            failure_streak: 0,
            last_reason: HealthDegradationReason::RateLimit as u8,
            clear_probe_lease: false,
            update_lane_a: false,
            update_rate_limit: true,
        })
        .await
        .expect("lane B upsert");
    assert_eq!(s1.lane_a_state, 0);
    assert!(s1.rate_limited_remaining_ms >= 59_000);

    // Concurrent Lane A demotion must NOT wipe Lane B's rate-limit deadline.
    let s2 = storage
        .upsert_upstream_health(&UpstreamHealthUpsert {
            upstream_id: id,
            lane_a_state: 1,
            demoted_remaining_ms: 15_000,
            rate_limited_remaining_ms: 0,
            failure_streak: 2,
            last_reason: HealthDegradationReason::Overload as u8,
            clear_probe_lease: false,
            update_lane_a: true,
            update_rate_limit: false,
        })
        .await
        .expect("lane A demote upsert");
    assert_eq!(s2.lane_a_state, 1);
    assert!(s2.demoted_remaining_ms >= 14_000);
    assert!(s2.rate_limited_remaining_ms >= 59_000);

    // Concurrent Lane B refresh/clear must NOT overwrite Lane A's Demoted state.
    let s3 = storage
        .upsert_upstream_health(&UpstreamHealthUpsert {
            upstream_id: id,
            lane_a_state: 0,
            demoted_remaining_ms: 0,
            rate_limited_remaining_ms: 0,
            failure_streak: 0,
            last_reason: HealthDegradationReason::None as u8,
            clear_probe_lease: false,
            update_lane_a: false,
            update_rate_limit: true,
        })
        .await
        .expect("lane B clear upsert");
    assert_eq!(s3.lane_a_state, 1);
    assert!(s3.demoted_remaining_ms >= 14_000);
    assert_eq!(s3.rate_limited_remaining_ms, 0);
}

fn demoted(upstream_id: Uuid) -> UpstreamHealthUpsert {
    UpstreamHealthUpsert {
        upstream_id,
        lane_a_state: 1,
        demoted_remaining_ms: 0,
        rate_limited_remaining_ms: 0,
        failure_streak: 1,
        last_reason: HealthDegradationReason::Overload as u8,
        clear_probe_lease: false,
        update_lane_a: true,
        update_rate_limit: false,
    }
}

async fn create_upstream(storage: &dyn StorageTrait, id: Uuid, name: &str) -> UpstreamRecord {
    UpstreamStore::create(
        storage,
        UpstreamCreate {
            id,
            name: name.to_owned(),
            kind: UpstreamKind::AnthropicApiKey,
            base_url: None,
            api_key_ciphertext: None,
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
    .await
    .expect("create upstream")
}

/// The stored health rows, with the lease owner of each.
async fn health_rows(storage: &dyn StorageTrait) -> Vec<(Uuid, Option<String>)> {
    storage
        .list_active_upstream_health()
        .await
        .expect("list health")
        .into_iter()
        .map(|row| (row.upstream_id, row.probe_lease_owner))
        .collect()
}

async fn assert_soft_delete_removes_only_its_own_health_row(storage: &dyn StorageTrait) {
    let deleted = create_upstream(storage, Uuid::from_u128(1), "deleted").await;
    let kept = create_upstream(storage, Uuid::from_u128(2), "kept").await;
    for id in [deleted.id, kept.id] {
        storage
            .upsert_upstream_health(&demoted(id))
            .await
            .expect("store health");
    }
    let stale = UpstreamStore::soft_delete(storage, deleted.id, deleted.revision + 1).await;
    assert!(stale.is_err(), "stale revision");
    assert_eq!(
        health_rows(storage).await,
        [(deleted.id, None), (kept.id, None)],
        "a refused delete keeps the row"
    );

    UpstreamStore::soft_delete(storage, deleted.id, deleted.revision)
        .await
        .expect("delete upstream");
    assert_eq!(health_rows(storage).await, [(kept.id, None)]);
}

#[tokio::test]
async fn sqlite_soft_delete_removes_only_its_own_health_row() {
    let dir = tempfile::tempdir().expect("tempdir");
    let storage: Arc<dyn StorageTrait> = Arc::new(
        cc_lb_storage_sqlite::open_sqlite(
            dir.path().join("delete.db").to_str().expect("utf8 path"),
            Arc::new(cc_lb_clock::SystemClock),
        )
        .await
        .expect("sqlite open"),
    );
    storage.initialize().await.expect("sqlite init");
    assert_soft_delete_removes_only_its_own_health_row(&*storage).await;
}

/// The app is ready to serve once it is built, so by then every upstream of the
/// view has its stored state, and a deleted one that a peer wrote about after the
/// delete has none.
#[tokio::test]
async fn built_app_has_the_stored_health_of_live_upstreams_only() {
    let recorder = metrics_exporter_prometheus::PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();
    let _recorder_guard = metrics::set_default_local_recorder(&recorder);

    let dir = tempfile::tempdir().expect("tempdir");
    let clock: ClockHandle = Arc::new(cc_lb_clock::SystemClock);
    let storage = Arc::new(
        cc_lb_storage_sqlite::open_sqlite(
            dir.path().join("start.db").to_str().expect("utf8 path"),
            clock.clone(),
        )
        .await
        .expect("sqlite open"),
    );
    cc_lb_storage_api::MetaStore::initialize(&*storage)
        .await
        .expect("sqlite init");
    let deleted = create_upstream(&*storage, Uuid::from_u128(1), "deleted").await;
    let isolated = create_upstream(&*storage, Uuid::from_u128(2), "isolated").await;
    let healthy = create_upstream(&*storage, Uuid::from_u128(3), "healthy").await;
    UpstreamStore::soft_delete(&*storage, deleted.id, deleted.revision)
        .await
        .expect("delete upstream");
    for id in [deleted.id, isolated.id] {
        cc_lb_storage_api::UpstreamHealthStateStore::upsert_upstream_health(
            &*storage,
            &UpstreamHealthUpsert {
                demoted_remaining_ms: 600_000,
                ..demoted(id)
            },
        )
        .await
        .expect("store health");
    }

    let mut config = cc_lb_config::Config {
        storage: cc_lb_config::StorageConfig::Sqlite {
            path: dir.path().join("start.db"),
        },
        ..Default::default()
    };
    config.runtime.data_dir = Some(dir.path().to_owned());
    config.price_catalog.url = "http://127.0.0.1:9/price-catalog.json".to_owned();
    config.price_catalog.cache_path = dir.path().join("price-catalog.json");
    config.admin.auth.providers = vec![cc_lb_config::AdminAuthProviderConfig::StaticToken {
        id: "test".to_owned(),
        token_env: crate::common::TEST_NONEMPTY_ENV.to_owned(),
    }];
    let _app = cc_lb_server::app::build_app_with_storage(
        config,
        None,
        storage.clone(),
        storage.clone(),
        Arc::new(cc_lb_aead::AeadService::from_master_key([0; 32])),
        clock,
    )
    .await
    .expect("build app");

    let rendered = handle.render();
    let breakers: std::collections::BTreeSet<_> = rendered
        .lines()
        .filter(|line| line.starts_with("cc_lb_circuit_breaker_state{"))
        .map(str::to_owned)
        .collect();
    assert_eq!(
        breakers,
        [(isolated.id, 2), (healthy.id, 0)]
            .map(|(id, state)| format!("cc_lb_circuit_breaker_state{{upstream=\"{id}\"}} {state}"))
            .into()
    );
}

#[cfg(feature = "postgres")]
mod postgres_multi_replica {
    use super::*;

    use axum::Router;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::any;
    use cc_lb_aead::AeadService;
    use cc_lb_config::{AdminAuthProviderConfig, Config, PostgresPoolConfig, StorageConfig};
    use cc_lb_server::app::{ProxyRole, build_app_with_storage, build_proxy_app_with_storage};
    use cc_lb_storage_api::principal::{PrincipalCreate, PrincipalKind, PrincipalStore};
    use cc_lb_storage_api::upstream::UpstreamUpdate;
    use cc_lb_storage_api::{
        ChangeChannel, ManagedKeyStore, MetaStore, ProbeLeaseResult, RuntimeChangeNotifier,
        UpstreamHealthStateStore,
    };
    use cc_lb_storage_postgres::{PostgresManagedKeyStore, PostgresStorage};
    use sqlx::AssertSqlSafe;
    use sqlx::postgres::PgPoolOptions;
    use tokio::net::TcpListener;
    use url::Url;

    fn pg_url() -> Option<String> {
        std::env::var("CI_POSTGRES_URL")
            .or_else(|_| std::env::var("TEST_DATABASE_URL"))
            .or_else(|_| std::env::var("DATABASE_URL"))
            .ok()
            .filter(|s| !s.trim().is_empty())
    }

    async fn open_isolated_pg() -> Option<(String, PgPoolOptions, String)> {
        let base_url = pg_url()?;
        let db = format!("uh_test_{}", Uuid::new_v4().simple());
        let base_opts = base_url.parse::<sqlx::postgres::PgConnectOptions>().ok()?;
        let admin_opts = base_opts.clone().database("postgres");
        let admin_pool = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(admin_opts)
            .await
            .ok()?;
        sqlx::query(AssertSqlSafe(format!("CREATE DATABASE \"{db}\"")))
            .execute(&admin_pool)
            .await
            .ok()?;
        admin_pool.close().await;
        let db_url = replace_pg_db_name(&base_url, &db);
        Some((db_url, PgPoolOptions::new().max_connections(8), db))
    }

    fn replace_pg_db_name(base_url: &str, db: &str) -> String {
        let mut parsed = Url::parse(base_url).expect("valid postgres URL");
        parsed.set_path(&format!("/{db}"));
        parsed.to_string()
    }

    async fn drop_schema(base_url: &str, db: &str) {
        if let Ok(opts) = base_url.parse::<sqlx::postgres::PgConnectOptions>()
            && let Ok(pool) = PgPoolOptions::new()
                .max_connections(1)
                .connect_with(opts.database("postgres"))
                .await
        {
            let _ = sqlx::query(AssertSqlSafe(format!(
                "DROP DATABASE IF EXISTS \"{db}\" WITH (FORCE)"
            )))
            .execute(&pool)
            .await;
        }
    }

    #[tokio::test]
    async fn m01_to_m05_postgres_notify_skew_hydrate_probe_lease_and_fallback() {
        let Some(base_url) = pg_url() else {
            eprintln!("skipped PG M1-M5: no CI_POSTGRES_URL/TEST_DATABASE_URL/DATABASE_URL set");
            return;
        };
        let (scoped_url, pool_opts, schema) =
            open_isolated_pg().await.expect("open isolated PG schema");

        let pool_a = pool_opts
            .clone()
            .connect(&scoped_url)
            .await
            .expect("pool A");
        let pool_b = pool_opts.connect(&scoped_url).await.expect("pool B");
        let clock_sys: ClockHandle = Arc::new(cc_lb_clock::SystemClock);

        let storage_a = Arc::new(PostgresStorage::new(pool_a.clone(), clock_sys.clone()));
        storage_a.initialize().await.expect("init PG schema");
        let storage_b = Arc::new(PostgresStorage::new(pool_b.clone(), clock_sys.clone()));

        let mut rx_b = storage_b.subscribe().await.expect("subscribe B");
        let cancel_b = tokio_util::sync::CancellationToken::new();
        let notifier_b = tokio::spawn({
            let s = storage_b.clone();
            let c = cancel_b.clone();
            async move {
                let _ = s.run(c).await;
            }
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(ev) = rx_b.recv().await
                    && ev.payload == "postgres-listener-established"
                {
                    break;
                }
            }
        })
        .await
        .expect("M1 PG listener B established");

        let cfg = UpstreamHealthConfig {
            failures_to_open: 2,
            half_open_after: Duration::from_secs(25),
            ..UpstreamHealthConfig::default()
        };
        let avail_a = Arc::new(
            UpstreamAvailability::new(cfg, clock_sys.clone()).with_replica_id("replica-a"),
        );
        let avail_b = Arc::new(
            UpstreamAvailability::new(cfg, clock_sys.clone()).with_replica_id("replica-b"),
        );

        let sync_a = spawn_upstream_health_sync(avail_a.clone(), storage_a.clone());
        let sync_b = spawn_upstream_health_sync(avail_b.clone(), storage_b.clone());

        // M1: Replica A hits 2 overloads -> persists -> compact pg_notify (<=100B) -> B isolates.
        let id = Uuid::new_v4();
        avail_a.record_overload(
            id,
            Some(Duration::from_secs(40)),
            HealthDegradationReason::Overload,
        );
        avail_a.record_overload(
            id,
            Some(Duration::from_secs(40)),
            HealthDegradationReason::Overload,
        );

        let wire_payload = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(ev) = rx_b.recv().await
                    && ev.channel == ChangeChannel::UpstreamHealth
                    && let Some(dec) = decode_upstream_health_notify_payload(&ev.payload)
                    && dec.upstream_id == id
                    && dec.lane_a_state == 1
                {
                    break ev.payload;
                }
            }
        })
        .await
        .expect("M1 compact pg_notify observed on B");
        assert!(wire_payload.len() <= MAX_CHANGE_PAYLOAD_LEN);

        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if avail_b
                    .slot_snapshot(id)
                    .is_some_and(|s| s.lane_a == LaneAState::Demoted)
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("M1 Replica B isolated immediately from compact notify");

        // M3: Hydrate on a fresh replica C that missed notifications.
        let avail_c =
            UpstreamAvailability::new(cfg, clock_sys.clone()).with_replica_id("replica-c");
        hydrate_from_store(&avail_c, &*storage_b).await;
        assert_eq!(
            avail_c.slot_snapshot(id).expect("M3 hydrated C").lane_a,
            LaneAState::Demoted
        );

        // M4: Atomic Postgres try_acquire_upstream_probe_lease mutual exclusion.
        sqlx::query("UPDATE upstream_health_state_v1 SET demoted_until = clock_timestamp() - interval '1 second' WHERE upstream_id = $1")
            .bind(id)
            .execute(&pool_a)
            .await
            .expect("expire demoted_until for lease test");
        let (res_a, res_b) = tokio::join!(
            storage_a.try_acquire_upstream_probe_lease(id, "replica-a", 5_000),
            storage_b.try_acquire_upstream_probe_lease(id, "replica-b", 5_000),
        );
        let wins = [res_a.expect("lease a"), res_b.expect("lease b")];
        let acquired_count = wins
            .iter()
            .filter(|r| matches!(r, ProbeLeaseResult::Acquired { .. }))
            .count();
        let held_count = wins
            .iter()
            .filter(|r| matches!(r, ProbeLeaseResult::AlreadyHeld { .. }))
            .count();
        assert_eq!(
            acquired_count, 1,
            "exactly one replica wins probe lease: {wins:?}"
        );
        assert_eq!(held_count, 1, "loser sees AlreadyHeld: {wins:?}");

        sync_a.shutdown().await;
        sync_b.shutdown().await;
        cancel_b.cancel();
        let _ = notifier_b.await;
        drop(pool_a);
        drop(pool_b);
        drop_schema(&base_url, &schema).await;
    }

    #[tokio::test]
    async fn model_cooldowns_reach_peers_without_touching_upstream_health() {
        use cc_lb_engine::ModelCooldownKey;

        let Some(base_url) = pg_url() else {
            eprintln!("skipped: no CI_POSTGRES_URL/TEST_DATABASE_URL/DATABASE_URL set");
            return;
        };
        let (scoped_url, pool_opts, schema) =
            open_isolated_pg().await.expect("open isolated PG schema");
        let clock: ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let cancel = tokio_util::sync::CancellationToken::new();
        let mut replicas = Vec::new();
        for _ in 0..2 {
            let pool = pool_opts.clone().connect(&scoped_url).await.expect("pool");
            let storage = Arc::new(PostgresStorage::new(pool.clone(), clock.clone()));
            storage.initialize().await.expect("init PG schema");
            let mut changes = storage.subscribe().await.expect("subscribe");
            let notifier = tokio::spawn({
                let (storage, cancel) = (storage.clone(), cancel.clone());
                async move { storage.run(cancel).await }
            });
            let established = changes.recv().await.expect("listener event");
            assert_eq!(established.payload, "postgres-listener-established");
            // Same replica id on purpose: echoes are recognised by process, not by name.
            let availability = Arc::new(UpstreamAvailability::new(
                UpstreamHealthConfig::default(),
                clock.clone(),
            ));
            let sync = spawn_upstream_health_sync(availability.clone(), storage.clone());
            replicas.push((availability, storage, sync, notifier, pool));
        }
        let (a, b) = (replicas[0].0.clone(), replicas[1].0.clone());
        let [x, y, z] = [1, 2, 3].map(|id| ModelCooldownKey(Uuid::from_u128(id)));
        let arrives = async |replica: &UpstreamAvailability, key| {
            tokio::time::timeout(Duration::from_secs(5), async {
                while replica.model_cooldown_remaining_ms(key) == 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("peer cooldown arrives");
        };

        // Cleared before the sender task runs, so peers must never hear about it.
        a.record_model_rate_limit(y, Duration::from_secs(40));
        a.record_model_success(y, a.current_rate_limit_epoch());
        // Peers get the delay from the error body, never the longer guess before it.
        let guess = a.record_model_fallback(x, Duration::from_secs(60));
        a.settle_model_fallback(x, guess, Some(Duration::from_secs(40)));
        let epoch = a.current_rate_limit_epoch();
        arrives(&b, x).await;
        assert!((30_000..=40_000).contains(&b.model_cooldown_remaining_ms(x)));
        assert_eq!(b.model_cooldown_remaining_ms(y), 0);

        // An invalid payload is dropped and the listener keeps going. Notifications are
        // ordered, so once B's notice reaches A, A has also seen the echo of its own.
        sqlx::query("SELECT pg_notify('cc_lb_gemini_cooldowns_v1', '{\"bad\":1}')")
            .execute(&replicas[0].4)
            .await
            .expect("notify");
        b.record_model_rate_limit(z, Duration::from_secs(40));
        arrives(&a, z).await;
        assert_eq!(a.current_rate_limit_epoch(), epoch + 1, "own echo ignored");

        assert!(a.is_fast_all_healthy() && b.is_fast_all_healthy());
        let stored = replicas[0].1.list_active_upstream_health().await;
        assert!(stored.expect("list health").is_empty());

        cancel.cancel();
        for (_, _, sync, notifier, pool) in replicas {
            sync.shutdown().await;
            let _ = notifier.await;
            pool.close().await;
        }
        drop_schema(&base_url, &schema).await;
    }

    #[tokio::test]
    async fn m06_split_proxy_only_runs_upstream_health_sync_and_fails_over() {
        let Some(base_url) = pg_url() else {
            eprintln!("skipped PG M6: no CI_POSTGRES_URL/TEST_DATABASE_URL/DATABASE_URL set");
            return;
        };
        let (scoped_url, pool_opts, schema) =
            open_isolated_pg().await.expect("open isolated PG schema");

        let overloaded_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_clone = overloaded_hits.clone();
        let up_bad = Router::new().route(
            "/{*path}",
            any(move || {
                let c = hits_clone.clone();
                async move {
                    c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        "{\"error\":{\"type\":\"service_unavailable_error\"}}",
                    )
                        .into_response()
                }
            }),
        );
        let up_ok = Router::new().route(
            "/{*path}",
            any(|| async move {
                (
                    StatusCode::OK,
                    [("content-type", "application/json")],
                    "{\"id\":\"msg_ok\",\"usage\":{\"input_tokens\":5,\"output_tokens\":2}}",
                )
                    .into_response()
            }),
        );
        let l_bad = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let l_ok = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_bad = l_bad.local_addr().unwrap();
        let addr_ok = l_ok.local_addr().unwrap();
        let t_bad = tokio::spawn(async move { axum::serve(l_bad, up_bad).await });
        let t_ok = tokio::spawn(async move { axum::serve(l_ok, up_ok).await });

        let clock: ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let pool_a = pool_opts.clone().connect(&scoped_url).await.unwrap();
        let storage_a = Arc::new(PostgresStorage::new(pool_a.clone(), clock.clone()));
        storage_a.initialize().await.unwrap();
        let now_secs = cc_lb_clock::unix_secs(clock.now());
        let aead = Arc::new(AeadService::from_master_key([0u8; 32]));

        for (uid, name, addr) in [
            (Uuid::from_u128(1), "aa-bad-up", addr_bad),
            (Uuid::from_u128(2), "zz-ok-up", addr_ok),
        ] {
            let rec = UpstreamStore::create(
                storage_a.as_ref(),
                UpstreamCreate {
                    id: uid,
                    name: name.to_owned(),
                    kind: UpstreamKind::AnthropicApiKey,
                    base_url: Some(Url::parse(&format!("http://{addr}")).unwrap()),
                    api_key_ciphertext: None,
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
            .await
            .unwrap();
            let key_ct = aead.encrypt(b"sk-ant-m6-test", rec.id.as_bytes()).unwrap();
            UpstreamStore::update(
                storage_a.as_ref(),
                rec.id,
                rec.revision,
                UpstreamUpdate {
                    api_key_ciphertext: Some(key_ct),
                    ..UpstreamUpdate::default()
                },
            )
            .await
            .unwrap();
        }
        let principal = PrincipalStore::create(
            storage_a.as_ref(),
            PrincipalCreate {
                name: "m6-principal".to_owned(),
                kind: PrincipalKind::Machine,
                default_limits: Vec::new(),
                allowed_models: vec!["*".to_owned()],
                allowed_upstreams: Vec::new(),
                cache_keepalive: None,
                openai_oauth_compat: None,
            },
            now_secs,
        )
        .await
        .unwrap();
        let issued = cc_lb_control::api_keys::secret::generate_new();
        let managed_a: Arc<dyn ManagedKeyStore> = Arc::new(PostgresManagedKeyStore::new(
            pool_a.clone(),
            Arc::new(cc_lb_storage_postgres::adapter::retry::RetryPolicy::default()),
            clock.clone(),
        ));
        managed_a
            .issue(
                &principal.id.to_string(),
                &issued.key_id,
                cc_lb_storage_api::IssueParams {
                    label: "m6".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: Vec::new(),
                    secret_salt: issued.secret_salt,
                    verify_hash: issued.verify_hash,
                    last_4: issued.last_4,
                    index_hash: issued.index_hash,
                },
            )
            .await
            .unwrap();

        let mut cfg = Config::default();
        cfg.listener.proxy_addr = "127.0.0.1:0".parse().unwrap();
        cfg.listener.admin_addr = "127.0.0.1:0".parse().unwrap();
        cfg.storage = StorageConfig::Postgres {
            url: scoped_url.clone(),
            pool: PostgresPoolConfig::default(),
        };
        cfg.admin.auth.providers = vec![AdminAuthProviderConfig::StaticToken {
            id: "test".to_owned(),
            token_env: crate::common::TEST_NONEMPTY_ENV.to_owned(),
        }];
        cfg.circuit_breaker.failures_to_open = 2;

        let app_a = build_app_with_storage(
            cfg.clone(),
            None,
            managed_a,
            storage_a.clone(),
            aead.clone(),
            clock.clone(),
        )
        .await
        .unwrap();

        let pool_b = pool_opts.connect(&scoped_url).await.unwrap();
        let managed_b: Arc<dyn ManagedKeyStore> = Arc::new(PostgresManagedKeyStore::new(
            pool_b.clone(),
            Arc::new(cc_lb_storage_postgres::adapter::retry::RetryPolicy::default()),
            clock.clone(),
        ));
        let storage_b: Arc<dyn StorageTrait> =
            Arc::new(PostgresStorage::new(pool_b.clone(), clock.clone()));
        let mut rx_b = storage_b.subscribe().await.unwrap();
        let proxy_b = build_proxy_app_with_storage(
            cfg,
            ProxyRole::ProxyOnly,
            managed_b,
            storage_b.clone(),
            aead,
            clock,
        )
        .await
        .unwrap();
        if storage_b
            .connection_state()
            .and_then(|st| st.current_epoch())
            .is_none()
        {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let Ok(ev) = rx_b.recv().await
                        && ev.payload == "postgres-listener-established"
                    {
                        break;
                    }
                }
            })
            .await
            .expect("M6 PG listener B established");
        }

        let l_pa = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let l_pb = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_pa = l_pa.local_addr().unwrap();
        let addr_pb = l_pb.local_addr().unwrap();
        let r_pa = app_a.router.clone();
        let r_pb = proxy_b.router.clone();
        let t_pa = tokio::spawn(async move { axum::serve(l_pa, r_pa).await });
        let t_pb = tokio::spawn(async move { axum::serve(l_pb, r_pb).await });

        let client = reqwest::Client::new();
        let auth_val = issued.plaintext.expose().to_owned();
        // Send 2 requests to Replica A: both hit aa-bad-up (503) and fail over to zz-ok-up (200).
        for _ in 0..2 {
            let res = client
                .post(format!("http://{addr_pa}/v1/messages"))
                .header("x-api-key", &auth_val)
                .json(
                    &serde_json::json!({"model":"claude-3-5-sonnet","max_tokens":4,"messages":[]}),
                )
                .send()
                .await
                .unwrap();
            assert_eq!(res.status(), reqwest::StatusCode::OK);
        }
        let hits_before_b = overloaded_hits.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(hits_before_b, 2);

        // Wait for compact pg_notify delivery on storage_b and let ProxyOnly sync task process it.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(ev) = rx_b.recv().await
                    && ev.channel == ChangeChannel::UpstreamHealth
                    && let Some(dec) = decode_upstream_health_notify_payload(&ev.payload)
                    && dec.lane_a_state == 1
                {
                    break;
                }
            }
        })
        .await
        .expect("M6 pg_notify observed on storage_b");
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }

        // Send 2 requests to ProxyOnly Replica B: aa-bad-up is already bypassed!
        for _ in 0..2 {
            let res_b = client
                .post(format!("http://{addr_pb}/v1/messages"))
                .header("x-api-key", &auth_val)
                .json(
                    &serde_json::json!({"model":"claude-3-5-sonnet","max_tokens":4,"messages":[]}),
                )
                .send()
                .await
                .unwrap();
            assert_eq!(res_b.status(), reqwest::StatusCode::OK);
        }
        assert_eq!(
            overloaded_hits.load(std::sync::atomic::Ordering::SeqCst),
            hits_before_b
        );

        t_pa.abort();
        t_pb.abort();
        t_bad.abort();
        t_ok.abort();
        drop(app_a);
        drop(proxy_b);
        drop_schema(&base_url, &schema).await;
    }

    #[tokio::test]
    async fn postgres_m7_independent_lane_upserts_preserve_other_lane() {
        let Some(base_url) = pg_url() else {
            return;
        };
        let (scoped_url, pool_opts, schema) =
            open_isolated_pg().await.expect("open isolated PG schema");
        let pool = pool_opts.connect(&scoped_url).await.expect("pg connect");
        let clock: ClockHandle = Arc::new(TestClock::new_at_secs(1_700_000_000));
        let storage = PostgresStorage::new(pool, clock);
        storage.initialize().await.expect("pg init");

        let id = Uuid::from_u128(0x7001);
        let s1 = storage
            .upsert_upstream_health(&UpstreamHealthUpsert {
                upstream_id: id,
                lane_a_state: 0,
                demoted_remaining_ms: 0,
                rate_limited_remaining_ms: 60_000,
                failure_streak: 0,
                last_reason: HealthDegradationReason::RateLimit as u8,
                clear_probe_lease: false,
                update_lane_a: false,
                update_rate_limit: true,
            })
            .await
            .expect("pg lane B upsert");
        assert_eq!(s1.lane_a_state, 0);
        assert!(s1.rate_limited_remaining_ms >= 59_000);

        let s2 = storage
            .upsert_upstream_health(&UpstreamHealthUpsert {
                upstream_id: id,
                lane_a_state: 1,
                demoted_remaining_ms: 15_000,
                rate_limited_remaining_ms: 0,
                failure_streak: 2,
                last_reason: HealthDegradationReason::Overload as u8,
                clear_probe_lease: false,
                update_lane_a: true,
                update_rate_limit: false,
            })
            .await
            .expect("pg lane A demote upsert");
        assert_eq!(s2.lane_a_state, 1);
        assert!(s2.demoted_remaining_ms >= 14_000);
        assert!(s2.rate_limited_remaining_ms >= 59_000);

        let s3 = storage
            .upsert_upstream_health(&UpstreamHealthUpsert {
                upstream_id: id,
                lane_a_state: 0,
                demoted_remaining_ms: 0,
                rate_limited_remaining_ms: 0,
                failure_streak: 0,
                last_reason: HealthDegradationReason::None as u8,
                clear_probe_lease: false,
                update_lane_a: false,
                update_rate_limit: true,
            })
            .await
            .expect("pg lane B clear upsert");
        assert_eq!(s3.lane_a_state, 1);
        assert!(s3.demoted_remaining_ms >= 14_000);
        assert_eq!(s3.rate_limited_remaining_ms, 0);

        drop(storage);
        drop_schema(&base_url, &schema).await;
    }

    #[tokio::test]
    async fn postgres_soft_delete_removes_only_its_own_health_row() {
        let Some(base_url) = pg_url() else {
            eprintln!("skipped: no CI_POSTGRES_URL/TEST_DATABASE_URL/DATABASE_URL set");
            return;
        };
        let (scoped_url, pool_opts, schema) =
            open_isolated_pg().await.expect("open isolated PG schema");
        let pool = pool_opts.connect(&scoped_url).await.expect("pool");
        let storage = PostgresStorage::new(pool.clone(), Arc::new(cc_lb_clock::SystemClock));
        storage.initialize().await.expect("init PG schema");
        assert_soft_delete_removes_only_its_own_health_row(&storage).await;
        pool.close().await;
        drop_schema(&base_url, &schema).await;
    }

    #[tokio::test]
    async fn late_peer_notice_for_a_deleted_upstream_takes_no_probe_lease() {
        let Some(base_url) = pg_url() else {
            eprintln!("skipped: no CI_POSTGRES_URL/TEST_DATABASE_URL/DATABASE_URL set");
            return;
        };
        let (scoped_url, pool_opts, schema) =
            open_isolated_pg().await.expect("open isolated PG schema");
        let clock: ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let pool_a = pool_opts
            .clone()
            .connect(&scoped_url)
            .await
            .expect("pool A");
        let pool_b = pool_opts.connect(&scoped_url).await.expect("pool B");
        let storage_a = Arc::new(PostgresStorage::new(pool_a.clone(), clock.clone()));
        storage_a.initialize().await.expect("init PG schema");
        let peer = PostgresStorage::new(pool_b.clone(), clock.clone());

        // Leases are requested in ID order, so the deleted upstream would go first.
        let deleted = create_upstream(&*storage_a, Uuid::from_u128(1), "deleted").await;
        let live = create_upstream(&*storage_a, Uuid::from_u128(2), "live").await;

        let mut changes = storage_a.subscribe().await.expect("subscribe A");
        let cancel = tokio_util::sync::CancellationToken::new();
        let notifier = tokio::spawn({
            let (storage, cancel) = (storage_a.clone(), cancel.clone());
            async move { storage.run(cancel).await }
        });
        let established = changes.recv().await.expect("listener event");
        assert_eq!(established.payload, "postgres-listener-established");

        let availability = Arc::new(
            UpstreamAvailability::new(UpstreamHealthConfig::default(), clock)
                .with_replica_id("replica-a"),
        );
        availability.retain_upstreams([deleted.id, live.id].into());
        let sync = spawn_upstream_health_sync(availability.clone(), storage_a.clone());

        UpstreamStore::soft_delete(&*storage_a, deleted.id, deleted.revision)
            .await
            .expect("delete upstream");
        availability.retain_upstreams([live.id].into());

        // The peer has not seen the delete yet. Notices arrive in order.
        for id in [deleted.id, live.id] {
            peer.upsert_upstream_health(&demoted(id))
                .await
                .expect("peer stores health");
        }
        let rows = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let rows = health_rows(&peer).await;
                if rows
                    .iter()
                    .any(|(id, owner)| *id == live.id && owner.is_some())
                {
                    return rows;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("replica A leases the live upstream");
        assert_eq!(
            rows,
            [(deleted.id, None), (live.id, Some("replica-a".to_owned()))]
        );
        assert!(availability.slot_snapshot(deleted.id).is_none());

        sync.shutdown().await;
        cancel.cancel();
        let _ = notifier.await;
        pool_a.close().await;
        pool_b.close().await;
        drop_schema(&base_url, &schema).await;
    }

    #[tokio::test]
    async fn state_reported_before_a_replica_knows_the_upstream_arrives_with_its_view() {
        let Some(base_url) = pg_url() else {
            eprintln!("skipped: no CI_POSTGRES_URL/TEST_DATABASE_URL/DATABASE_URL set");
            return;
        };
        let (scoped_url, pool_opts, schema) =
            open_isolated_pg().await.expect("open isolated PG schema");
        let clock: ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let pool_a = pool_opts
            .clone()
            .connect(&scoped_url)
            .await
            .expect("pool A");
        let pool_b = pool_opts.connect(&scoped_url).await.expect("pool B");
        let storage_a = Arc::new(PostgresStorage::new(pool_a.clone(), clock.clone()));
        storage_a.initialize().await.expect("init PG schema");
        let storage_b = Arc::new(PostgresStorage::new(pool_b.clone(), clock.clone()));
        let mut changes = storage_b.subscribe().await.expect("subscribe B");
        let cancel = tokio_util::sync::CancellationToken::new();
        let notifier = tokio::spawn({
            let (storage, cancel) = (storage_b.clone(), cancel.clone());
            async move { storage.run(cancel).await }
        });
        let established = changes.recv().await.expect("listener event");
        assert_eq!(established.payload, "postgres-listener-established");

        let [new, known] = [1, 2].map(Uuid::from_u128);
        let replica = |id: &str| {
            Arc::new(
                UpstreamAvailability::new(UpstreamHealthConfig::default(), clock.clone())
                    .with_replica_id(id),
            )
        };
        let (a, b) = (replica("replica-a"), replica("replica-b"));
        a.retain_upstreams([new, known].into());
        b.retain_upstreams([known].into());
        let sync_a = spawn_upstream_health_sync(a.clone(), storage_a.clone());
        let sync_b = spawn_upstream_health_sync(b.clone(), storage_b.clone());
        let isolated = async |replica: &UpstreamAvailability, id| {
            tokio::time::timeout(Duration::from_secs(10), async {
                while !replica
                    .slot_snapshot(id)
                    .is_some_and(|slot| slot.lane_a == LaneAState::Demoted)
                {
                    tokio::task::yield_now().await;
                }
            })
            .await
        };

        for _ in 0..3 {
            a.record_overload(new, None, HealthDegradationReason::Overload);
        }
        // Wait for the notice, then for a later one that B accepts: B has then
        // seen and refused the first.
        loop {
            let change = changes.recv().await.expect("change event");
            if change.channel == ChangeChannel::UpstreamHealth {
                break;
            }
        }
        storage_a
            .upsert_upstream_health(&demoted(known))
            .await
            .expect("store health");
        isolated(&b, known)
            .await
            .expect("B accepts a known upstream");
        assert!(b.slot_snapshot(new).is_none());

        // Replica A repeats nothing before its cooldown ends, 15 s at the least.
        b.retain_upstreams([new, known].into());
        isolated(&b, new)
            .await
            .expect("B learns the state of the upstream it just added");

        sync_a.shutdown().await;
        sync_b.shutdown().await;
        cancel.cancel();
        let _ = notifier.await;
        pool_a.close().await;
        pool_b.close().await;
        drop_schema(&base_url, &schema).await;
    }
}
