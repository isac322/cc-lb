use super::*;

#[path = "scheduler_dispatch_tests/support.rs"]
mod support;
#[path = "scheduler_dispatch_tests/token_refresh.rs"]
mod token_refresh;
#[path = "scheduler_dispatch_tests/vertex_catalogs.rs"]
mod vertex_catalogs;
#[path = "scheduler_dispatch_tests/warmup_lanes.rs"]
mod warmup_lanes;
#[path = "scheduler_dispatch_tests/warmup_reconcile.rs"]
mod warmup_reconcile;

use ::http::StatusCode;
use async_trait::async_trait;
use cc_lb_clock::SystemClock;
use cc_lb_control::RequestEventBus;
use cc_lb_control::api_keys::concurrent_guard::KeyConcurrencyManager;
use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
use cc_lb_control::api_keys::limit_engine::LimitEngine;
use cc_lb_engine::attempt_rail::AttemptIntent;
use cc_lb_engine::cache_keepalive::{
    CacheKeepaliveEnqueuer, DispatchOutcome, KeepaliveDispatchContext, KeepaliveDispatcher,
    RenewalFinalization, RenewalUsage, RequestSnapshot,
};
use cc_lb_lifecycle::LifecycleEvent;
use cc_lb_pricing::{CatalogSnapshot, CatalogStatus, Pricing, UsdPerMillion, global_catalog};
use cc_lb_scheduler::jobs::upstream_affinity_purge::UpstreamAffinityPurgeJob;
use cc_lb_scheduler::retry::JobOutcome;
use cc_lb_scheduler::worker::CronJob;
use cc_lb_storage_api::upstream::UpstreamKind;
use cc_lb_storage_api::{
    CacheKeepaliveEnqueueState, CacheKeepaliveSessionStatus, CacheKeepaliveSessionStore,
    CacheKeepaliveTerminalReason, Limit, LimitKind, RequestEventStore,
};
use serde_json::Value;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tracing::field::{Field, Visit};
use tracing::instrument::WithSubscriber as _;
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context as LayerContext, Layer, SubscriberExt as _};

use crate::cache_keepalive_enqueuer::CacheKeepaliveTaskPusher;

use self::support::{FailingPusher, Fixture};

#[derive(Clone, Default)]
struct CacheKeepaliveWarnCapture {
    events: Arc<Mutex<Vec<String>>>,
}

impl<S> Layer<S> for CacheKeepaliveWarnCapture
where
    S: Subscriber,
{
    fn on_event(&self, event: &Event<'_>, _ctx: LayerContext<'_, S>) {
        if event.metadata().level() != &Level::WARN
            || event.metadata().target() != "cache_keepalive"
        {
            return;
        }
        let mut visitor = CacheKeepaliveEventVisitor::default();
        event.record(&mut visitor);
        let fields = visitor
            .fields
            .into_iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join(" ");
        self.events
            .lock()
            .expect("warning capture lock")
            .push(fields);
    }
}

#[derive(Default)]
struct CacheKeepaliveEventVisitor {
    fields: Vec<(String, String)>,
}

impl Visit for CacheKeepaliveEventVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.fields
            .push((field.name().to_owned(), format!("{value:?}")));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.fields
            .push((field.name().to_owned(), value.to_owned()));
    }
}

struct StaticRenewalDispatcher {
    finalization: Mutex<Option<RenewalFinalization>>,
}

#[async_trait]
impl KeepaliveDispatcher for StaticRenewalDispatcher {
    async fn dispatch(
        &self,
        _snapshot: &RequestSnapshot,
        _context: KeepaliveDispatchContext,
    ) -> DispatchOutcome {
        DispatchOutcome::CacheHit {
            cache_anchor_age: Duration::ZERO,
            finalization: self
                .finalization
                .lock()
                .expect("finalization lock")
                .take()
                .expect("one renewal finalization"),
        }
    }
}

#[cfg(all(test, feature = "storage-sqlite"))]
#[tokio::test]
async fn lazy_refresh_fails_while_a_retry_is_scheduled_and_joins_it_once_it_runs() {
    use cc_lb_aead::{EncryptedOAuthTokens, OAuthTokenBundle};
    use cc_lb_scheduler::jobs::oauth_refresh::OAuthRefreshJob;
    use cc_lb_scheduler::worker::{SchedulerBackend, SchedulerCtx, build_adaptive_worker};
    use cc_lb_signer_anthropic_oauth::LazyRefreshHandle;
    use cc_lb_storage_api::{StorageResult, UpstreamStore};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::{Notify, mpsc};

    use crate::refresh::{
        ApalisLazyRefreshClaimGuard, LazyRefreshClaim, LazyRefreshClaimGuard, LazyRefreshTaskState,
        LazyRefresher, LazyRefresherDeps,
    };

    struct ObservedClaims {
        inner: ApalisLazyRefreshClaimGuard,
        /// The job state each caller read, in order.
        states: mpsc::UnboundedSender<LazyRefreshTaskState>,
    }

    #[async_trait]
    impl LazyRefreshClaimGuard for ObservedClaims {
        async fn begin_refresh(
            &self,
            upstream_id: Uuid,
            holder: &str,
            expires_at_unix_secs: u64,
            now_unix_secs: u64,
        ) -> StorageResult<LazyRefreshClaim> {
            self.inner
                .begin_refresh(upstream_id, holder, expires_at_unix_secs, now_unix_secs)
                .await
        }

        async fn begin_refresh_for_generation(
            &self,
            upstream_id: Uuid,
            holder: &str,
            expires_at_unix_secs: u64,
            expected_generation: u64,
            now_unix_secs: u64,
        ) -> StorageResult<LazyRefreshClaim> {
            self.inner
                .begin_refresh_for_generation(
                    upstream_id,
                    holder,
                    expires_at_unix_secs,
                    expected_generation,
                    now_unix_secs,
                )
                .await
        }

        async fn lease_state(
            &self,
            upstream_id: Uuid,
            now_unix_secs: u64,
        ) -> StorageResult<crate::refresh::OAuthRefreshLeaseState> {
            self.inner.lease_state(upstream_id, now_unix_secs).await
        }

        async fn mark_fallback_claim_retained(
            &self,
            upstream_id: Uuid,
            lease: &crate::refresh::LazyRefreshFallbackLease,
        ) -> StorageResult<()> {
            self.inner
                .mark_fallback_claim_retained(upstream_id, lease)
                .await
        }

        async fn complete_and_bump_generation(
            &self,
            upstream_id: Uuid,
            holder: &str,
            generation: u64,
        ) -> StorageResult<bool> {
            self.inner
                .complete_and_bump_generation(upstream_id, holder, generation)
                .await
        }

        async fn release_if_holder(&self, upstream_id: Uuid, holder: &str) -> StorageResult<bool> {
            self.inner.release_if_holder(upstream_id, holder).await
        }

        async fn task_state(&self, key: &str) -> StorageResult<LazyRefreshTaskState> {
            let state = self.inner.task_state(key).await?;
            let _ = self.states.send(state.clone());
            Ok(state)
        }

        async fn try_claim_fallback(
            &self,
            upstream_id: Uuid,
            holder: &str,
            idempotency_key: &str,
            generation: u64,
            now_unix_secs: u64,
        ) -> StorageResult<Option<crate::refresh::LazyRefreshFallbackLease>> {
            self.inner
                .try_claim_fallback(
                    upstream_id,
                    holder,
                    idempotency_key,
                    generation,
                    now_unix_secs,
                )
                .await
        }

        async fn finish_fallback_claim(
            &self,
            upstream_id: Uuid,
            lease: &crate::refresh::LazyRefreshFallbackLease,
            final_generation: u64,
        ) -> StorageResult<()> {
            self.inner
                .finish_fallback_claim(upstream_id, lease, final_generation)
                .await
        }
    }

    struct RunningTasks {
        cancel: CancellationToken,
        worker: tokio::task::JoinHandle<()>,
        endpoint: tokio::task::JoinHandle<()>,
    }

    impl Drop for RunningTasks {
        fn drop(&mut self) {
            self.cancel.cancel();
            self.worker.abort();
            self.endpoint.abort();
        }
    }

    let fixture = Fixture::new().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let release_second = Arc::new(Notify::new());
    let (second_started_tx, mut second_started_rx) = mpsc::unbounded_channel();
    let endpoint_calls = calls.clone();
    let endpoint_release = release_second.clone();
    let router = axum::Router::new().route(
        "/oauth/token",
        axum::routing::post(move || {
            let ordinal = endpoint_calls.fetch_add(1, Ordering::SeqCst) + 1;
            let release = endpoint_release.clone();
            let started = second_started_tx.clone();
            async move {
                if ordinal == 1 {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        axum::Json(serde_json::json!({"error": "rate_limited"})),
                    );
                }
                assert_eq!(ordinal, 2, "no in-process fallback or duplicate refresh");
                let _ = started.send(());
                release.notified().await;
                (
                    StatusCode::OK,
                    axum::Json(serde_json::json!({
                        "access_token": "sk-ant-oat01-refreshed",
                        "refresh_token": "sk-ant-ort01-refreshed",
                        "expires_in": 3600,
                        "token_type": "Bearer"
                    })),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind retrying OAuth endpoint");
    let endpoint_url = format!(
        "http://{}/oauth/token",
        listener.local_addr().expect("endpoint address")
    );
    let endpoint = tokio::spawn(async move {
        axum::serve(listener, router)
            .await
            .expect("serve OAuth endpoint");
    });
    let mut dispatch = fixture.dispatch(Arc::new(FailingPusher));
    let mut oauth_cfg = dispatch.oauth_cfg.as_ref().clone();
    oauth_cfg.token_url = endpoint_url.parse().expect("OAuth endpoint URL");
    dispatch.oauth_cfg = Arc::new(oauth_cfg);
    dispatch.replica_id = Some(Uuid::new_v4());
    let upstream = UpstreamStore::get_by_id(fixture.storage.as_ref(), fixture.upstream_id)
        .await
        .expect("load fixture upstream")
        .expect("fixture upstream exists");
    let tokens = EncryptedOAuthTokens::encrypt(
        dispatch.aead.as_ref(),
        &OAuthTokenBundle {
            oauth_profile: Default::default(),
            access_token: "sk-ant-oat01-expired".to_owned(),
            refresh_token: "sk-ant-ort01-existing".to_owned(),
            expires_at_unix_secs: 1,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            account_id: None,
            project_id: None,
            scopes: vec!["messages".to_owned()],
            never_refresh: false,
            muse: None,
        },
        upstream.id.as_bytes(),
    )
    .expect("encrypt expired token bundle");
    fixture
        .storage
        .store_oauth_tokens(upstream.id, upstream.revision, tokens, false)
        .await
        .expect("store expired OAuth credential");
    let starting_generation = fixture
        .storage
        .read_oauth_token_generation(upstream.id)
        .await
        .expect("read starting generation")
        .expect("upstream exists");
    #[allow(clippy::infallible_destructuring_match)]
    let pool = match &fixture.backend.backend {
        SchedulerBackend::Sqlite(sqlite) => sqlite.pool().clone(),
        #[cfg(feature = "storage-postgres")]
        SchedulerBackend::Postgres(_) => panic!("expected SQLite scheduler"),
    };
    let (states_tx, mut states) = mpsc::unbounded_channel();
    let claims = Arc::new(ObservedClaims {
        inner: ApalisLazyRefreshClaimGuard::new(
            fixture.backend.backend.clone(),
            fixture.storage.clone(),
        ),
        states: states_tx,
    });
    let refresher = Arc::new(LazyRefresher::new_with_claim_guard(
        LazyRefresherDeps {
            stores: dispatch.stores.clone(),
            aead: dispatch.aead.clone(),
            oauth_cfg: dispatch.oauth_cfg.clone(),
            google_config: dispatch.config.clone(),
            clock: Arc::new(SystemClock),
        },
        Uuid::new_v4(),
        None,
        CancellationToken::new(),
        claims,
        fixture.backend.backend.clone(),
    ));
    let cron_dispatch = dispatch.clone().cron_dispatch();
    let adaptive_dispatch: cc_lb_scheduler::worker::AdaptiveDispatchFn = Arc::new(move |job| {
        let dispatch = dispatch.clone();
        Box::pin(async move {
            match job {
                cc_lb_scheduler::worker::AdaptiveJob::OAuthRefresh(_) => {
                    dispatch.dispatch_entity(job).await
                }
                _ => Ok(JobOutcome::Noop),
            }
        })
    });
    let worker = build_adaptive_worker(
        &fixture.backend.backend,
        SchedulerCtx::new(
            Default::default(),
            adaptive_dispatch,
            cron_dispatch,
            Arc::new(SystemClock),
        ),
    )
    .expect("build real adaptive worker");
    let cancel = CancellationToken::new();
    let worker_cancel = cancel.clone();
    let worker = tokio::spawn(async move {
        worker
            .run_until_cancelled(worker_cancel)
            .await
            .expect("run adaptive worker");
    });
    let mut tasks = RunningTasks {
        cancel,
        worker,
        endpoint,
    };
    let upstream_id = upstream.id;
    let waiter = tokio::spawn({
        let refresher = refresher.clone();
        async move { refresher.refresh_one(upstream_id).await }
    });
    let key = OAuthRefreshJob::new(upstream_id).generation_idempotency_key(starting_generation, 1);
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let row: Option<(String, i64)> =
                sqlx::query_as("SELECT status, attempts FROM Jobs WHERE idempotency_key = ?")
                    .bind(&key)
                    .fetch_optional(&pool)
                    .await
                    .expect("read retry state");
            if let Some((status, attempts)) = row
                && attempts >= 1
                && !matches!(status.as_str(), "Queued" | "Running")
            {
                assert_eq!(status, "Pending", "transient refresh must be retried");
                assert_eq!(attempts, 1);
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("first refresh schedules a retry");
    let parked_until: i64 = sqlx::query_scalar("SELECT run_at FROM Jobs WHERE idempotency_key = ?")
        .bind(&key)
        .fetch_one(&pool)
        .await
        .expect("read scheduled retry");
    tokio::time::timeout(Duration::from_secs(5), waiter)
        .await
        .expect("waiter does not wait for the scheduled retry")
        .expect("waiter task")
        .expect_err("the first attempt failed");
    tokio::time::timeout(Duration::from_secs(5), refresher.refresh_one(upstream_id))
        .await
        .expect("later caller does not wait for the scheduled retry")
        .expect_err("no refresh is running or due");
    let mut last_state = None;
    while let Ok(state) = states.try_recv() {
        last_state = Some(state);
    }
    assert_eq!(last_state, Some(LazyRefreshTaskState::RetryScheduled));
    let run_at: i64 = sqlx::query_scalar("SELECT run_at FROM Jobs WHERE idempotency_key = ?")
        .bind(&key)
        .fetch_one(&pool)
        .await
        .expect("read scheduled retry");
    assert_eq!(run_at, parked_until, "requests must not move the retry");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        fixture
            .storage
            .read_oauth_token_generation(upstream_id)
            .await
            .expect("read unchanged generation"),
        Some(starting_generation),
    );
    sqlx::query("UPDATE Jobs SET run_at = 0 WHERE idempotency_key = ?")
        .bind(&key)
        .execute(&pool)
        .await
        .expect("fast-forward scheduled retry");
    tokio::time::timeout(Duration::from_secs(30), second_started_rx.recv())
        .await
        .expect("second worker attempt starts")
        .expect("second token request");
    let waiter = tokio::spawn(async move { refresher.refresh_one(upstream_id).await });
    // The second read proves that the caller waits for the running attempt.
    for _ in 0..2 {
        let state = tokio::time::timeout(Duration::from_secs(30), states.recv())
            .await
            .expect("waiter reads the job")
            .expect("waiter holds the claims");
        assert_eq!(state, LazyRefreshTaskState::Active);
    }
    assert!(
        !waiter.is_finished(),
        "waiter remains pending before generation advances"
    );
    release_second.notify_one();
    tokio::time::timeout(Duration::from_secs(30), waiter)
        .await
        .expect("lazy waiter completes after retry")
        .expect("waiter task")
        .expect("lazy refresh succeeds");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(
        fixture
            .storage
            .read_oauth_token_generation(upstream_id)
            .await
            .expect("read refreshed generation")
            .expect("upstream exists")
            > starting_generation,
    );
    tasks.cancel.cancel();
    tokio::time::timeout(Duration::from_secs(30), &mut tasks.worker)
        .await
        .expect("worker shuts down")
        .expect("worker task");
}

#[cfg(all(test, feature = "storage-sqlite"))]
#[tokio::test]
async fn scheduled_oauth_refresh_retries_after_retained_503_lease_expiry_without_exhausting_attempts()
 {
    use cc_lb_aead::{EncryptedOAuthTokens, OAuthTokenBundle};
    use cc_lb_clock::{Clock, TestClock, unix_secs};
    use cc_lb_scheduler::jobs::oauth_refresh::OAuthRefreshJob;
    use cc_lb_scheduler::worker::{
        AdaptiveJob, SchedulerBackend, SchedulerCtx, SchedulerPushTask, build_adaptive_worker,
    };
    use cc_lb_storage_api::{MetaStore, UpstreamStore};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct AbortOnDrop {
        cancel: CancellationToken,
        worker: tokio::task::JoinHandle<()>,
        endpoint: tokio::task::JoinHandle<()>,
    }

    impl Drop for AbortOnDrop {
        fn drop(&mut self) {
            self.cancel.cancel();
            self.worker.abort();
            self.endpoint.abort();
        }
    }

    let fixture = Fixture::new().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let endpoint_calls = Arc::clone(&calls);
    let router = axum::Router::new().route(
        "/oauth/token",
        axum::routing::post(move || {
            let ordinal = endpoint_calls.fetch_add(1, Ordering::SeqCst) + 1;
            async move {
                if ordinal <= 2 {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        axum::Json(serde_json::json!({"error": "temporarily_unavailable"})),
                    );
                }
                (
                    StatusCode::OK,
                    axum::Json(serde_json::json!({
                        "access_token": "sk-ant-oat01-refreshed-503",
                        "refresh_token": "sk-ant-ort01-refreshed-503",
                        "expires_in": 3600,
                        "token_type": "Bearer"
                    })),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind oauth token endpoint");
    let endpoint_url = format!(
        "http://{}/oauth/token",
        listener.local_addr().expect("endpoint address")
    );
    let endpoint = tokio::spawn(async move {
        axum::serve(listener, router)
            .await
            .expect("serve oauth endpoint");
    });

    const START_UNIX: u64 = 1_800_000_000;
    let test_clock = Arc::new(TestClock::new_at_secs(START_UNIX));
    let mut dispatch = fixture.dispatch(Arc::new(FailingPusher));
    dispatch.clock = test_clock.clone();
    let mut oauth_cfg = dispatch.oauth_cfg.as_ref().clone();
    oauth_cfg.token_url = endpoint_url.parse().expect("parse token url");
    dispatch.oauth_cfg = Arc::new(oauth_cfg);
    dispatch.replica_id = Some(Uuid::new_v4());

    let upstream = UpstreamStore::get_by_id(fixture.storage.as_ref(), fixture.upstream_id)
        .await
        .expect("load fixture upstream")
        .expect("upstream exists");
    let tokens = EncryptedOAuthTokens::encrypt(
        dispatch.aead.as_ref(),
        &OAuthTokenBundle {
            oauth_profile: Default::default(),
            access_token: "sk-ant-oat01-expired".to_owned(),
            refresh_token: "sk-ant-ort01-existing".to_owned(),
            expires_at_unix_secs: 1,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            account_id: None,
            project_id: None,
            scopes: vec!["messages".to_owned()],
            never_refresh: false,
            muse: None,
        },
        upstream.id.as_bytes(),
    )
    .expect("encrypt expired token bundle");
    fixture
        .storage
        .store_oauth_tokens(upstream.id, upstream.revision, tokens, false)
        .await
        .expect("store expired OAuth credential");
    let starting_generation = fixture
        .storage
        .read_oauth_token_generation(upstream.id)
        .await
        .expect("read starting generation")
        .expect("upstream exists");

    #[allow(clippy::infallible_destructuring_match)]
    let pool = match &fixture.backend.backend {
        SchedulerBackend::Sqlite(sqlite) => sqlite.pool().clone(),
        #[cfg(feature = "storage-postgres")]
        SchedulerBackend::Postgres(_) => panic!("expected SQLite scheduler"),
    };

    let direct_dispatch = dispatch.clone();
    let cron_dispatch = dispatch.clone().cron_dispatch();
    let adaptive_dispatch: cc_lb_scheduler::worker::AdaptiveDispatchFn = Arc::new(move |job| {
        let dispatch = dispatch.clone();
        Box::pin(async move {
            match job {
                cc_lb_scheduler::worker::AdaptiveJob::OAuthRefresh(_) => {
                    dispatch.dispatch_entity(job).await
                }
                _ => Ok(JobOutcome::Noop),
            }
        })
    });
    let worker = build_adaptive_worker(
        &fixture.backend.backend,
        SchedulerCtx::new(
            Default::default(),
            adaptive_dispatch,
            cron_dispatch,
            Arc::new(SystemClock),
        ),
    )
    .expect("build adaptive worker");
    let cancel = CancellationToken::new();
    let worker_cancel = cancel.clone();
    let worker = tokio::spawn(async move {
        worker
            .run_until_cancelled(worker_cancel)
            .await
            .expect("run adaptive worker");
    });
    let mut tasks = AbortOnDrop {
        cancel,
        worker,
        endpoint,
    };

    let upstream_id = upstream.id;
    let job = OAuthRefreshJob::for_credential(upstream_id, starting_generation, 1);
    let key = job.generation_idempotency_key(starting_generation, 1);
    let lease_key = crate::refresh::oauth_refresh_lease_meta_key(upstream_id);
    let real_before_attempt_1 = unix_secs(SystemClock.now());
    fixture
        .backend
        .backend
        .push_adaptive_task(SchedulerPushTask {
            args: AdaptiveJob::OAuthRefresh(job),
            idempotency_key: Some(key.clone()),
            run_at_unix_secs: Some(0),
            max_attempts: None,
        })
        .await
        .expect("enqueue scheduled oauth refresh");

    // Attempt 1 (503): persists attempts=1, retains lease until START_UNIX+90, and schedules
    // next retry at or after the lease expiry instead of wasting attempts at +30s/+60s.
    let run_at_1 = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let row: Option<(String, i64, i64)> = sqlx::query_as(
                "SELECT status, attempts, run_at FROM Jobs WHERE idempotency_key = ?",
            )
            .bind(&key)
            .fetch_optional(&pool)
            .await
            .expect("read attempt 1 row");
            if let Some((status, attempts, run_at)) = row
                && attempts >= 1
                && !matches!(status.as_str(), "Queued" | "Running")
            {
                assert_eq!(status, "Pending");
                assert_eq!(attempts, 1);
                break run_at;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("attempt 1 completes");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let expected_expires_1 = START_UNIX + crate::refresh::OAUTH_REFRESH_LEASE_TTL_SECS;
    let held_1 = fixture
        .storage
        .get_meta_value(&lease_key)
        .await
        .expect("read retained lease 1")
        .expect("lease 1 row present");
    assert!(held_1.starts_with(&format!("held:{starting_generation}:")));
    assert!(held_1.ends_with(&format!(":{expected_expires_1}")));
    assert!(
        run_at_1
            >= i64::try_from(real_before_attempt_1 + crate::refresh::OAUTH_REFRESH_LEASE_TTL_SECS)
                .unwrap()
    );
    assert_eq!(
        direct_dispatch
            .dispatch_oauth_refresh(OAuthRefreshJob::for_credential(
                upstream_id,
                starting_generation,
                1,
            ))
            .await
            .expect("contended retry defers past retained lease 1"),
        JobOutcome::Retry {
            delay: Some(Duration::from_secs(
                crate::refresh::OAUTH_REFRESH_LEASE_TTL_SECS + 1,
            )),
        }
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Attempt 2 (503) runs immediately once clock passes retained lease 1 expiry.
    test_clock.advance_secs(crate::refresh::OAUTH_REFRESH_LEASE_TTL_SECS + 1);
    let real_before_attempt_2 = unix_secs(SystemClock.now());
    sqlx::query("UPDATE Jobs SET run_at = 0 WHERE idempotency_key = ?")
        .bind(&key)
        .execute(&pool)
        .await
        .expect("fast-forward attempt 2");
    let run_at_2 = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let row: Option<(String, i64, i64)> = sqlx::query_as(
                "SELECT status, attempts, run_at FROM Jobs WHERE idempotency_key = ?",
            )
            .bind(&key)
            .fetch_optional(&pool)
            .await
            .expect("read attempt 2 row");
            if let Some((status, attempts, run_at)) = row
                && attempts >= 2
                && !matches!(status.as_str(), "Queued" | "Running")
            {
                assert_eq!(status, "Pending");
                assert_eq!(attempts, 2);
                break run_at;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("attempt 2 completes");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let expected_expires_2 = START_UNIX + 2 * crate::refresh::OAUTH_REFRESH_LEASE_TTL_SECS + 1;
    let held_2 = fixture
        .storage
        .get_meta_value(&lease_key)
        .await
        .expect("read retained lease 2")
        .expect("lease 2 row present");
    assert!(held_2.ends_with(&format!(":{expected_expires_2}")));
    assert!(
        run_at_2
            >= i64::try_from(real_before_attempt_2 + crate::refresh::OAUTH_REFRESH_LEASE_TTL_SECS)
                .unwrap()
    );
    assert_eq!(
        direct_dispatch
            .dispatch_oauth_refresh(OAuthRefreshJob::for_credential(
                upstream_id,
                starting_generation,
                1,
            ))
            .await
            .expect("contended retry defers past retained lease 2"),
        JobOutcome::Retry {
            delay: Some(Duration::from_secs(
                crate::refresh::OAUTH_REFRESH_LEASE_TTL_SECS + 1,
            )),
        }
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Attempt 3 (200 OK) succeeds within the 5-attempt budget and releases `idle:{gen+1}`.
    test_clock.advance_secs(crate::refresh::OAUTH_REFRESH_LEASE_TTL_SECS + 1);
    sqlx::query("UPDATE Jobs SET run_at = 0 WHERE idempotency_key = ?")
        .bind(&key)
        .execute(&pool)
        .await
        .expect("fast-forward attempt 3");
    let final_attempts = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let row: Option<(String, i64)> =
                sqlx::query_as("SELECT status, attempts FROM Jobs WHERE idempotency_key = ?")
                    .bind(&key)
                    .fetch_optional(&pool)
                    .await
                    .expect("read attempt 3 row");
            if let Some((status, attempts)) = row
                && status == "Done"
            {
                break attempts;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("attempt 3 completes");
    assert_eq!(final_attempts, 3);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(
        fixture
            .storage
            .read_oauth_token_generation(upstream_id)
            .await
            .expect("read rotated generation"),
        Some(starting_generation + 1)
    );
    assert_eq!(
        fixture
            .storage
            .get_meta_value(&lease_key)
            .await
            .expect("read idle lease")
            .as_deref(),
        Some(format!("idle:{}", starting_generation + 1).as_str())
    );

    tasks.cancel.cancel();
    tokio::time::timeout(Duration::from_secs(30), &mut tasks.worker)
        .await
        .expect("worker shuts down")
        .expect("worker task");
}

#[cfg(all(test, feature = "storage-sqlite"))]
#[tokio::test]
async fn scheduled_oauth_refresh_defers_non_conflict_commit_storage_error_past_retained_lease() {
    use cc_lb_aead::{EncryptedOAuthTokens, OAuthTokenBundle};
    use cc_lb_clock::{Clock, TestClock, unix_secs};
    use cc_lb_scheduler::jobs::oauth_refresh::OAuthRefreshJob;
    use cc_lb_scheduler::worker::{
        AdaptiveJob, SchedulerBackend, SchedulerCtx, SchedulerPushTask, build_adaptive_worker,
    };
    use cc_lb_storage_api::{MetaStore, UpstreamStore};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct AbortOnDrop {
        cancel: CancellationToken,
        worker: tokio::task::JoinHandle<()>,
        endpoint: tokio::task::JoinHandle<()>,
    }

    impl Drop for AbortOnDrop {
        fn drop(&mut self) {
            self.cancel.cancel();
            self.worker.abort();
            self.endpoint.abort();
        }
    }

    async fn wait_for_oauth_job(
        pool: &sqlx::SqlitePool,
        key: &str,
        min_attempts: i64,
        expected_status: &str,
    ) -> (i64, i64) {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let row: Option<(String, i64, i64)> = sqlx::query_as(
                    "SELECT status, attempts, run_at FROM Jobs WHERE idempotency_key = ?",
                )
                .bind(key)
                .fetch_optional(pool)
                .await
                .expect("read job row");
                if let Some((status, attempts, run_at)) = row
                    && attempts >= min_attempts
                    && !matches!(status.as_str(), "Queued" | "Running")
                {
                    assert_eq!(status, expected_status);
                    break (attempts, run_at);
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("oauth job settles within 30s")
    }

    let fixture = Fixture::new().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let endpoint_calls = Arc::clone(&calls);
    let router = axum::Router::new().route(
        "/oauth/token",
        axum::routing::post(move || {
            endpoint_calls.fetch_add(1, Ordering::SeqCst);
            async move {
                (
                    StatusCode::OK,
                    axum::Json(serde_json::json!({
                        "access_token": "sk-ant-oat01-commit-recovered",
                        "refresh_token": "sk-ant-ort01-commit-recovered",
                        "expires_in": 3600,
                        "token_type": "Bearer"
                    })),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind oauth token endpoint");
    let endpoint_url = format!(
        "http://{}/oauth/token",
        listener.local_addr().expect("endpoint address")
    );
    let endpoint = tokio::spawn(async move {
        axum::serve(listener, router)
            .await
            .expect("serve oauth endpoint");
    });

    const START_UNIX: u64 = 1_800_000_000;
    let test_clock = Arc::new(TestClock::new_at_secs(START_UNIX));
    let mut dispatch = fixture.dispatch(Arc::new(FailingPusher));
    dispatch.clock = test_clock.clone();
    let mut oauth_cfg = dispatch.oauth_cfg.as_ref().clone();
    oauth_cfg.token_url = endpoint_url.parse().expect("parse token url");
    dispatch.oauth_cfg = Arc::new(oauth_cfg);
    dispatch.replica_id = Some(Uuid::new_v4());

    let upstream = UpstreamStore::get_by_id(fixture.storage.as_ref(), fixture.upstream_id)
        .await
        .expect("load fixture upstream")
        .expect("upstream exists");
    let tokens = EncryptedOAuthTokens::encrypt(
        dispatch.aead.as_ref(),
        &OAuthTokenBundle {
            oauth_profile: Default::default(),
            access_token: "sk-ant-oat01-expired".to_owned(),
            refresh_token: "sk-ant-ort01-existing".to_owned(),
            expires_at_unix_secs: 1,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            account_id: None,
            project_id: None,
            scopes: vec!["messages".to_owned()],
            never_refresh: false,
            muse: None,
        },
        upstream.id.as_bytes(),
    )
    .expect("encrypt expired token bundle");
    fixture
        .storage
        .store_oauth_tokens(upstream.id, upstream.revision, tokens, false)
        .await
        .expect("store expired OAuth credential");
    let starting_generation = fixture
        .storage
        .read_oauth_token_generation(upstream.id)
        .await
        .expect("read starting generation")
        .expect("upstream exists");

    sqlx::query(
        "CREATE TRIGGER fail_oauth_token_commit \
         BEFORE UPDATE ON upstream_oauth_token_v1 \
         BEGIN \
             SELECT RAISE(ABORT, 'simulated non-conflict commit storage error'); \
         END;",
    )
    .execute(fixture.storage.pool())
    .await
    .expect("install commit failure trigger");

    #[allow(clippy::infallible_destructuring_match)]
    let pool = match &fixture.backend.backend {
        SchedulerBackend::Sqlite(sqlite) => sqlite.pool().clone(),
        #[cfg(feature = "storage-postgres")]
        SchedulerBackend::Postgres(_) => panic!("expected SQLite scheduler"),
    };

    let cron_dispatch = dispatch.clone().cron_dispatch();
    let adaptive_dispatch: cc_lb_scheduler::worker::AdaptiveDispatchFn = Arc::new(move |job| {
        let dispatch = dispatch.clone();
        Box::pin(async move {
            match job {
                cc_lb_scheduler::worker::AdaptiveJob::OAuthRefresh(_) => {
                    dispatch.dispatch_entity(job).await
                }
                _ => Ok(JobOutcome::Noop),
            }
        })
    });
    let worker = build_adaptive_worker(
        &fixture.backend.backend,
        SchedulerCtx::new(
            Default::default(),
            adaptive_dispatch,
            cron_dispatch,
            Arc::new(SystemClock),
        ),
    )
    .expect("build adaptive worker");
    let cancel = CancellationToken::new();
    let worker_cancel = cancel.clone();
    let worker = tokio::spawn(async move {
        worker
            .run_until_cancelled(worker_cancel)
            .await
            .expect("run adaptive worker");
    });
    let mut tasks = AbortOnDrop {
        cancel,
        worker,
        endpoint,
    };

    let upstream_id = upstream.id;
    let job = OAuthRefreshJob::for_credential(upstream_id, starting_generation, 1);
    let key = job.generation_idempotency_key(starting_generation, 1);
    let lease_key = crate::refresh::oauth_refresh_lease_meta_key(upstream_id);
    let real_before_attempt_1 = unix_secs(SystemClock.now());
    fixture
        .backend
        .backend
        .push_adaptive_task(SchedulerPushTask {
            args: AdaptiveJob::OAuthRefresh(job),
            idempotency_key: Some(key.clone()),
            run_at_unix_secs: Some(0),
            max_attempts: None,
        })
        .await
        .expect("enqueue scheduled oauth refresh");

    // Attempt 1 hits 200 OK from provider, fails non-conflict commit storage write via trigger,
    // retains the lease, and must be persisted as Pending (not Failed) with run_at >= lease expiry.
    let (attempts_1, run_at_1) = wait_for_oauth_job(&pool, &key, 1, "Pending").await;
    assert_eq!(attempts_1, 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        fixture
            .storage
            .read_oauth_token_generation(upstream_id)
            .await
            .expect("read generation after failed commit"),
        Some(starting_generation)
    );
    let expected_expires_1 = START_UNIX + crate::refresh::OAUTH_REFRESH_LEASE_TTL_SECS;
    let held_1 = fixture
        .storage
        .get_meta_value(&lease_key)
        .await
        .expect("read retained lease 1")
        .expect("lease 1 row present");
    assert!(held_1.starts_with(&format!("held:{starting_generation}:")));
    assert!(held_1.ends_with(&format!(":{expected_expires_1}")));
    assert!(
        run_at_1
            >= i64::try_from(real_before_attempt_1 + crate::refresh::OAUTH_REFRESH_LEASE_TTL_SECS)
                .unwrap()
    );

    // Clear storage failure and advance past the retained lease expiry; Attempt 2 succeeds cleanly.
    sqlx::query("DROP TRIGGER fail_oauth_token_commit")
        .execute(fixture.storage.pool())
        .await
        .expect("drop commit failure trigger");
    test_clock.advance_secs(crate::refresh::OAUTH_REFRESH_LEASE_TTL_SECS + 1);
    sqlx::query("UPDATE Jobs SET run_at = 0 WHERE idempotency_key = ?")
        .bind(&key)
        .execute(&pool)
        .await
        .expect("fast-forward attempt 2");

    let (attempts_2, _) = wait_for_oauth_job(&pool, &key, 2, "Done").await;
    assert_eq!(attempts_2, 2);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        fixture
            .storage
            .read_oauth_token_generation(upstream_id)
            .await
            .expect("read rotated generation"),
        Some(starting_generation + 1)
    );
    assert_eq!(
        fixture
            .storage
            .get_meta_value(&lease_key)
            .await
            .expect("read idle lease")
            .as_deref(),
        Some(format!("idle:{}", starting_generation + 1).as_str())
    );

    tasks.cancel.cancel();
    tokio::time::timeout(Duration::from_secs(30), &mut tasks.worker)
        .await
        .expect("worker shuts down")
        .expect("worker task");
}

#[tokio::test]
async fn apalis_housekeeping_maintains_separate_sqlite_application_and_scheduler_files() {
    use cc_lb_clock::TestClock;
    use cc_lb_scheduler::jobs::apalis_housekeeping::ApalisHousekeepingJob;
    use cc_lb_scheduler::worker::SchedulerBackend;
    use cc_lb_storage_api::{CacheKeepaliveReplaceRequest, CacheTtl};

    const NOW: u64 = 1_800_000_000;
    const RUNNING_CUTOFF: u64 = NOW - 120;
    const PENDING_CUTOFF: u64 = NOW - 3_600;

    let fixture = Fixture::new().await;
    let scheduler_pool = match &fixture.backend.backend {
        SchedulerBackend::Sqlite(backend) => backend.pool(),
        #[cfg(feature = "storage-postgres")]
        SchedulerBackend::Postgres(_) => panic!("fixture must open SQLite scheduler storage"),
    };
    let application_file: String =
        sqlx::query_scalar("SELECT file FROM pragma_database_list WHERE name = 'main'")
            .fetch_one(fixture.storage.pool())
            .await
            .expect("read application database file");
    let scheduler_file: String =
        sqlx::query_scalar("SELECT file FROM pragma_database_list WHERE name = 'main'")
            .fetch_one(scheduler_pool)
            .await
            .expect("read scheduler database file");
    assert_ne!(application_file, scheduler_file);
    assert!(application_file.ends_with("cc-lb.sqlite"));
    assert!(scheduler_file.ends_with("cc-lb.scheduler.sqlite"));

    let mut sessions_before = Vec::new();
    for (key, state, running_since, updated_at, expires_at) in [
        (
            "stale-running",
            "running",
            Some(RUNNING_CUTOFF - 1),
            NOW,
            NOW + 3_600,
        ),
        ("expired", "enqueued", None, NOW, NOW - 1),
        (
            "stale-pending",
            "pending",
            None,
            PENDING_CUTOFF - 1,
            NOW + 3_600,
        ),
        (
            "fresh-running",
            "running",
            Some(RUNNING_CUTOFF + 1),
            PENDING_CUTOFF - 1,
            NOW + 3_600,
        ),
        (
            "cutoff-running",
            "running",
            Some(RUNNING_CUTOFF),
            PENDING_CUTOFF - 1,
            NOW + 3_600,
        ),
        ("healthy-pending", "pending", None, NOW, NOW + 3_600),
        (
            "cutoff-pending",
            "pending",
            None,
            PENDING_CUTOFF,
            NOW + 3_600,
        ),
        (
            "healthy-enqueued",
            "enqueued",
            None,
            PENDING_CUTOFF - 1,
            NOW + 3_600,
        ),
    ] {
        fixture
            .storage
            .replace_from_real_request_fenced(
                &CacheKeepaliveReplaceRequest {
                    session_key_hash: key.to_owned(),
                    principal_id: "principal".to_owned(),
                    accounting_key_id: None,
                    upstream_id: fixture.upstream_id,
                    cycle_id: uuid::Uuid::nil(),
                    cache_anchor_at_unix_secs: NOW - 60,
                    ttl: CacheTtl::Ttl5m,
                    run_at_unix_secs: NOW + 30,
                    expires_at_unix_secs: NOW + 3_600,
                    encrypted_payload: vec![1, 2, 3, 4],
                    display_reason: "housekeeping regression".to_owned(),
                    config_snapshot: fixture.enqueue_request().config_snapshot,
                    now_unix_secs: NOW - 7_200,
                },
                None,
            )
            .await
            .expect("create application keepalive session through storage");
        sqlx::query(
            "UPDATE cache_keepalive_sessions
             SET enqueue_state = ?2, running_since_unix_secs = ?3, updated_at = ?4,
                 expires_at = ?5, error = 'before-housekeeping'
             WHERE session_key_hash = ?1",
        )
        .bind(key)
        .bind(state)
        .bind(running_since.map(|value| i64::try_from(value).expect("lease fits i64")))
        .bind(i64::try_from(updated_at).expect("updated timestamp fits i64"))
        .bind(i64::try_from(expires_at).expect("expiry fits i64"))
        .execute(fixture.storage.pool())
        .await
        .expect("seed persisted application session lifecycle");
        sessions_before.push(
            fixture
                .storage
                .get_cache_keepalive_session(key)
                .await
                .expect("read seeded session")
                .expect("seeded session exists"),
        );
    }

    sqlx::query(
        "INSERT INTO Workers (id, worker_type, storage_name, layers, last_seen, started_at)
         VALUES ('housekeeping-live-worker', 'cron', 'default', '', ?1, ?1)",
    )
    .bind(i64::try_from(NOW).expect("now fits i64"))
    .execute(scheduler_pool)
    .await
    .expect("seed live scheduler worker");
    let job_seeds = [
        (
            "stale-keepalive",
            "adaptive",
            Some("cache_keepalive:stale-running:1"),
            RUNNING_CUTOFF - 1,
        ),
        (
            "cutoff-keepalive",
            "cache_keepalive",
            Some("cache_keepalive:cutoff-running:1"),
            RUNNING_CUTOFF,
        ),
        (
            "fresh-keepalive",
            "cache_keepalive",
            Some("cache_keepalive:fresh-running:1"),
            RUNNING_CUTOFF + 1,
        ),
        ("stale-generic", "cron", None, RUNNING_CUTOFF - 1),
        ("cutoff-generic", "cron", None, RUNNING_CUTOFF),
        ("fresh-generic", "cron", None, RUNNING_CUTOFF + 1),
    ];
    for (id, job_type, idempotency_key, lock_at) in job_seeds {
        sqlx::query(
            "INSERT INTO Jobs
             (job, id, job_type, status, run_at, lock_by, lock_at, attempts,
              last_result, idempotency_key)
             VALUES (?1, ?2, ?3, 'Running', ?4, 'housekeeping-live-worker', ?5, 2,
                     ?6, ?7)",
        )
        .bind(vec![0_u8])
        .bind(id)
        .bind(job_type)
        .bind(i64::try_from(NOW).expect("run timestamp fits i64"))
        .bind(i64::try_from(lock_at).expect("lock timestamp fits i64"))
        .bind(r#"{"Ok":"untouched"}"#)
        .bind(idempotency_key)
        .execute(scheduler_pool)
        .await
        .expect("seed scheduler job");
    }

    let mut dispatch = fixture.dispatch(Arc::new(FailingPusher));
    dispatch.clock = Arc::new(TestClock::new_at_secs(NOW));
    let outcome = dispatch
        .dispatch_singleton(CronJob::ApalisHousekeeping(ApalisHousekeepingJob::default()))
        .await
        .expect("dispatch real housekeeping singleton");
    assert_eq!(outcome, JobOutcome::Done);

    let application_tables: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master
         WHERE type = 'table' AND name = 'cache_keepalive_sessions'",
    )
    .fetch_one(fixture.storage.pool())
    .await
    .expect("inspect application session table");
    let scheduler_tables: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master
         WHERE type = 'table' AND name = 'cache_keepalive_sessions'",
    )
    .fetch_one(scheduler_pool)
    .await
    .expect("inspect scheduler table ownership");
    assert_eq!(application_tables, 1);
    assert_eq!(
        scheduler_tables, 0,
        "application tables must not be duplicated"
    );

    for mut expected in sessions_before {
        let persisted = fixture
            .storage
            .get_cache_keepalive_session(&expected.session_key_hash)
            .await
            .expect("read persisted session after housekeeping");
        match expected.session_key_hash.as_str() {
            "expired" | "stale-pending" => {
                assert!(
                    persisted.is_none(),
                    "{} must be purged",
                    expected.session_key_hash
                );
            }
            "stale-running" => {
                expected.status = CacheKeepaliveSessionStatus::Terminal;
                expected.terminal_reason = Some(CacheKeepaliveTerminalReason::Stale);
                expected.enqueue_state = CacheKeepaliveEnqueueState::Pending;
                expected.running_since_unix_secs = None;
                expected.encrypted_payload.clear();
                expected.error = Some("keepalive renewal timed out while running".to_owned());
                expected.updated_at_unix_secs = NOW;
                assert_eq!(
                    persisted,
                    Some(expected),
                    "stale recovery must scrub payload/lease and preserve session identity",
                );
            }
            _ => assert_eq!(
                persisted,
                Some(expected),
                "healthy session must be unchanged"
            ),
        }
    }
    let session_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cache_keepalive_sessions")
        .fetch_one(fixture.storage.pool())
        .await
        .expect("count surviving application sessions");
    assert_eq!(session_count, 6);

    for (id, job_type, idempotency_key, lock_at) in job_seeds {
        type PersistedJobRow = (
            String,
            Option<i64>,
            Option<String>,
            Option<i64>,
            i64,
            Option<String>,
            String,
            Option<String>,
        );
        let (
            status,
            done_at,
            lock_by,
            persisted_lock_at,
            attempts,
            last_result,
            persisted_type,
            persisted_key,
        ): PersistedJobRow = sqlx::query_as(
            "SELECT status, done_at, lock_by, lock_at, attempts, last_result,
                    job_type, idempotency_key FROM Jobs WHERE id = ?1",
        )
        .bind(id)
        .fetch_one(scheduler_pool)
        .await
        .expect("read persisted scheduler job");
        assert_eq!(persisted_type, job_type);
        assert_eq!(persisted_key.as_deref(), idempotency_key);
        if id == "stale-keepalive" || id == "stale-generic" {
            assert_eq!(
                status,
                if id == "stale-keepalive" {
                    "Killed"
                } else {
                    "Pending"
                }
            );
            assert_eq!(
                done_at,
                (id == "stale-keepalive").then_some(i64::try_from(NOW).expect("now fits i64")),
            );
            assert!(lock_by.is_none(), "{id} lock owner must be cleared");
            assert!(persisted_lock_at.is_none(), "{id} lease must be cleared");
            assert_eq!(attempts, if id == "stale-keepalive" { 2 } else { 3 });
            let result: Value =
                serde_json::from_str(&last_result.expect("stale job has housekeeping reason"))
                    .expect("housekeeping result is JSON");
            let error = result["Err"].as_str().expect("housekeeping error reason");
            assert!(error.contains("cc-lb housekeeping") && error.contains("stale"));
        } else {
            assert_eq!(
                status, "Running",
                "{id} must not be reaped at or after cutoff"
            );
            assert!(done_at.is_none());
            assert_eq!(lock_by.as_deref(), Some("housekeeping-live-worker"));
            assert_eq!(
                persisted_lock_at,
                Some(i64::try_from(lock_at).expect("lock timestamp fits i64")),
            );
            assert_eq!(attempts, 2);
            assert_eq!(last_result.as_deref(), Some(r#"{"Ok":"untouched"}"#));
        }
    }
    let job_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM Jobs")
        .fetch_one(scheduler_pool)
        .await
        .expect("count retained scheduler jobs");
    assert_eq!(
        job_count, 6,
        "stale keepalive must be killed, not deleted or requeued"
    );
}

#[tokio::test]
async fn apalis_housekeeping_missing_application_table_retries_and_recovers_qa10() {
    use cc_lb_scheduler::jobs::apalis_housekeeping::ApalisHousekeepingJob;

    let fixture = Fixture::new().await;
    sqlx::query(
        "ALTER TABLE cache_keepalive_sessions RENAME TO cache_keepalive_sessions_unavailable",
    )
    .execute(fixture.storage.pool())
    .await
    .expect("hide application session table");

    let outcome = fixture
        .dispatch(Arc::new(FailingPusher))
        .dispatch_singleton(CronJob::ApalisHousekeeping(ApalisHousekeepingJob::default()))
        .await
        .expect("dispatch housekeeping with missing application table");
    assert_eq!(
        outcome,
        JobOutcome::Retry {
            delay: Some(Duration::from_secs(60))
        },
        "QA-10: missing application table must retry, not complete"
    );

    sqlx::query(
        "ALTER TABLE cache_keepalive_sessions_unavailable RENAME TO cache_keepalive_sessions",
    )
    .execute(fixture.storage.pool())
    .await
    .expect("restore application session table");
    let recovered = fixture
        .dispatch(Arc::new(FailingPusher))
        .dispatch_singleton(CronJob::ApalisHousekeeping(ApalisHousekeepingJob::default()))
        .await
        .expect("redispatch housekeeping after restoring application table");
    assert_eq!(recovered, JobOutcome::Done);
}

#[tokio::test]
async fn apalis_housekeeping_malformed_application_table_retries_and_recovers_qa11() {
    use cc_lb_scheduler::jobs::apalis_housekeeping::ApalisHousekeepingJob;
    use cc_lb_storage_api::MetaStore;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    let fixture = Fixture::new().await;
    let malformed_dir = tempfile::tempdir().expect("qa11 tempdir");
    let malformed_path = malformed_dir.path().join("qa11-malformed.sqlite");
    let malformed_url = format!("sqlite://{}", malformed_path.display());
    let malformed_options = malformed_url
        .parse::<SqliteConnectOptions>()
        .expect("parse isolated malformed application database URL")
        .create_if_missing(true);
    let malformed_pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(malformed_options)
        .await
        .expect("open isolated malformed application database");
    let malformed_storage = Arc::new(cc_lb_storage_sqlite::SqliteStorage::new(
        malformed_pool,
        Arc::new(SystemClock),
    ));
    malformed_storage
        .initialize()
        .await
        .expect("initialize isolated malformed application database");
    sqlx::query(
        "ALTER TABLE cache_keepalive_sessions RENAME COLUMN updated_at TO updated_at_malformed",
    )
    .execute(malformed_storage.pool())
    .await
    .expect("rename required application column away");

    let outcome = fixture
        .dispatch_with_application_storage(Arc::clone(&malformed_storage), Arc::new(FailingPusher))
        .dispatch_singleton(CronJob::ApalisHousekeeping(ApalisHousekeepingJob::default()))
        .await
        .expect("dispatch housekeeping with malformed application table");
    assert_eq!(
        outcome,
        JobOutcome::Retry {
            delay: Some(Duration::from_secs(60))
        },
        "QA-11: malformed application table must retry, not complete"
    );

    sqlx::query(
        "ALTER TABLE cache_keepalive_sessions RENAME COLUMN updated_at_malformed TO updated_at",
    )
    .execute(malformed_storage.pool())
    .await
    .expect("restore required application column");
    let recovered = fixture
        .dispatch_with_application_storage(malformed_storage, Arc::new(FailingPusher))
        .dispatch_singleton(CronJob::ApalisHousekeeping(ApalisHousekeepingJob::default()))
        .await
        .expect("redispatch housekeeping after restoring application column");
    assert_eq!(recovered, JobOutcome::Done);
}

#[tokio::test]
async fn apalis_housekeeping_reopened_scheduler_factory_cleans_existing_files_qa18() {
    use cc_lb_clock::TestClock;
    use cc_lb_config::{SchedulerConfig, StorageConfig};
    use cc_lb_scheduler::jobs::apalis_housekeeping::ApalisHousekeepingJob;
    use cc_lb_scheduler::worker::SchedulerBackend;
    use cc_lb_storage_api::{CacheKeepaliveReplaceRequest, CacheTtl};

    const NOW: u64 = 1_800_000_000;
    let mut fixture = Fixture::new().await;
    fixture
        .storage
        .replace_from_real_request_fenced(
            &CacheKeepaliveReplaceRequest {
                session_key_hash: "qa18-stale".to_owned(),
                principal_id: "principal".to_owned(),
                accounting_key_id: None,
                upstream_id: fixture.upstream_id,
                cycle_id: uuid::Uuid::nil(),
                cache_anchor_at_unix_secs: NOW - 60,
                ttl: CacheTtl::Ttl5m,
                run_at_unix_secs: NOW,
                expires_at_unix_secs: NOW + 3_600,
                encrypted_payload: vec![1, 2, 3],
                display_reason: "QA-18".to_owned(),
                config_snapshot: fixture.enqueue_request().config_snapshot,
                now_unix_secs: NOW - 7_200,
            },
            None,
        )
        .await
        .expect("seed existing application file");
    sqlx::query(
        "INSERT INTO Workers
         (id, worker_type, storage_name, layers, last_seen, started_at)
         VALUES ('qa18-worker', 'cron', 'default', '', ?1, ?1)",
    )
    .bind(i64::try_from(NOW).expect("timestamp fits i64"))
    .execute(match &fixture.backend.backend {
        SchedulerBackend::Sqlite(backend) => backend.pool(),
        #[cfg(feature = "storage-postgres")]
        SchedulerBackend::Postgres(_) => panic!("QA-18 requires SQLite scheduler storage"),
    })
    .await
    .expect("seed scheduler worker");
    sqlx::query(
        "INSERT INTO Jobs
         (job, id, job_type, status, run_at, lock_by, lock_at, attempts,
          last_result, idempotency_key)
         VALUES (?1, ?2, 'cache_keepalive', 'Running', ?3, 'qa18-worker', ?4, 0,
                 ?5, ?6)",
    )
    .bind(vec![0_u8])
    .bind("qa18-scheduler-row")
    .bind(i64::try_from(NOW).expect("timestamp fits i64"))
    .bind(i64::try_from(NOW - 121).expect("timestamp fits i64"))
    .bind(r#"{"Ok":"untouched"}"#)
    .bind("cache_keepalive:qa18-stale:1")
    .execute(match &fixture.backend.backend {
        SchedulerBackend::Sqlite(backend) => backend.pool(),
        #[cfg(feature = "storage-postgres")]
        SchedulerBackend::Postgres(_) => panic!("QA-18 requires SQLite scheduler storage"),
    })
    .await
    .expect("seed existing scheduler file");
    sqlx::query(
        "UPDATE cache_keepalive_sessions
         SET enqueue_state = 'running',
             running_since_unix_secs = ?1, updated_at = ?2",
    )
    .bind(i64::try_from(NOW - 121).expect("timestamp fits i64"))
    .bind(i64::try_from(NOW).expect("timestamp fits i64"))
    .execute(fixture.storage.pool())
    .await
    .expect("seed stale application session");

    let application_file: String =
        sqlx::query_scalar("SELECT file FROM pragma_database_list WHERE name = 'main'")
            .fetch_one(fixture.storage.pool())
            .await
            .expect("read existing application file");
    let reopened_storage = crate::storage_factory::open_storage(
        &StorageConfig::Sqlite {
            path: std::path::PathBuf::from(&application_file),
        },
        Arc::new(SystemClock),
    )
    .await
    .expect("reopen application through production factory");
    fixture.backend = crate::scheduler_factory::open_scheduler_storage(
        &StorageConfig::Sqlite {
            path: std::path::PathBuf::from(application_file),
        },
        &SchedulerConfig::default(),
        Arc::new(SystemClock),
    )
    .await
    .expect("reopen scheduler through production factory");

    let scheduler_pool = match &fixture.backend.backend {
        SchedulerBackend::Sqlite(backend) => backend.pool(),
        #[cfg(feature = "storage-postgres")]
        SchedulerBackend::Postgres(_) => panic!("QA-18 requires SQLite scheduler storage"),
    };
    let scheduler_application_tables: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master
         WHERE type = 'table' AND name = 'cache_keepalive_sessions'",
    )
    .fetch_one(scheduler_pool)
    .await
    .expect("inspect reopened scheduler tables");
    assert_eq!(
        scheduler_application_tables, 0,
        "reopening scheduler storage must not add application tables"
    );

    let mut dispatch = fixture.dispatch(Arc::new(FailingPusher));
    dispatch.storage = reopened_storage.storage;
    dispatch.clock = Arc::new(TestClock::new_at_secs(NOW));
    let outcome = dispatch
        .dispatch_singleton(CronJob::ApalisHousekeeping(ApalisHousekeepingJob::default()))
        .await
        .expect("dispatch housekeeping after reopening existing files");
    assert_eq!(outcome, JobOutcome::Done);
    let scheduler_status: String =
        sqlx::query_scalar("SELECT status FROM Jobs WHERE id = 'qa18-scheduler-row'")
            .fetch_one(scheduler_pool)
            .await
            .expect("read cleaned scheduler row");
    assert_eq!(scheduler_status, "Killed");
    let session = fixture
        .storage
        .get_cache_keepalive_session("qa18-stale")
        .await
        .expect("read cleaned application session")
        .expect("seeded application session remains as terminal record");
    assert_eq!(session.status, CacheKeepaliveSessionStatus::Terminal);
    assert_eq!(
        session.terminal_reason,
        Some(CacheKeepaliveTerminalReason::Stale)
    );
}

#[tokio::test]
async fn apalis_housekeeping_repeat_dispatch_converges_and_preserves_healthy_rows_qa12() {
    use cc_lb_clock::TestClock;
    use cc_lb_scheduler::jobs::apalis_housekeeping::ApalisHousekeepingJob;
    use cc_lb_storage_api::{CacheKeepaliveReplaceRequest, CacheTtl};

    const NOW: u64 = 1_800_000_000;
    let fixture = Fixture::new().await;
    for (key, running_since) in [("qa12-stale", Some(NOW - 121)), ("qa12-healthy", None)] {
        fixture
            .storage
            .replace_from_real_request_fenced(
                &CacheKeepaliveReplaceRequest {
                    session_key_hash: key.to_owned(),
                    principal_id: "principal".to_owned(),
                    accounting_key_id: None,
                    upstream_id: fixture.upstream_id,
                    cycle_id: uuid::Uuid::nil(),
                    cache_anchor_at_unix_secs: NOW - 60,
                    ttl: CacheTtl::Ttl5m,
                    run_at_unix_secs: NOW,
                    expires_at_unix_secs: NOW + 3_600,
                    encrypted_payload: vec![4, 5, 6],
                    display_reason: "QA-12".to_owned(),
                    config_snapshot: fixture.enqueue_request().config_snapshot,
                    now_unix_secs: NOW - 7_200,
                },
                None,
            )
            .await
            .expect("seed application session");
        if let Some(running_since) = running_since {
            sqlx::query(
                "UPDATE cache_keepalive_sessions
                 SET enqueue_state = 'running', status = 'active',
                     running_since_unix_secs = ?1, updated_at = ?2
                 WHERE session_key_hash = ?3",
            )
            .bind(i64::try_from(running_since).expect("timestamp fits i64"))
            .bind(i64::try_from(NOW).expect("timestamp fits i64"))
            .bind(key)
            .execute(fixture.storage.pool())
            .await
            .expect("seed stale running session");
        } else {
            sqlx::query(
                "UPDATE cache_keepalive_sessions
                 SET updated_at = ?1
                 WHERE session_key_hash = ?2",
            )
            .bind(i64::try_from(NOW).expect("timestamp fits i64"))
            .bind(key)
            .execute(fixture.storage.pool())
            .await
            .expect("seed healthy session timestamp");
        }
    }
    let mut dispatch = fixture.dispatch(Arc::new(FailingPusher));
    dispatch.clock = Arc::new(TestClock::new_at_secs(NOW));
    let first = dispatch
        .dispatch_singleton(CronJob::ApalisHousekeeping(ApalisHousekeepingJob::default()))
        .await
        .expect("first housekeeping dispatch");
    assert_eq!(first, JobOutcome::Done);
    let healthy_after_first = fixture
        .storage
        .get_cache_keepalive_session("qa12-healthy")
        .await
        .expect("read healthy row after first dispatch")
        .expect("healthy row survives first dispatch");
    let stale_after_first = fixture
        .storage
        .get_cache_keepalive_session("qa12-stale")
        .await
        .expect("read stale row after first dispatch")
        .expect("stale row is terminalized, not purged");

    let second = dispatch
        .dispatch_singleton(CronJob::ApalisHousekeeping(ApalisHousekeepingJob::default()))
        .await
        .expect("second housekeeping dispatch");
    assert_eq!(second, JobOutcome::Done);
    assert_eq!(
        fixture
            .storage
            .get_cache_keepalive_session("qa12-healthy")
            .await
            .expect("read healthy row after second dispatch"),
        Some(healthy_after_first),
        "QA-12: repeated housekeeping preserves healthy rows"
    );
    assert_eq!(
        fixture
            .storage
            .get_cache_keepalive_session("qa12-stale")
            .await
            .expect("read stale row after second dispatch"),
        Some(stale_after_first),
        "QA-12: repeated housekeeping converges without rewriting terminal rows"
    );
}

#[tokio::test]
async fn default_upstream_affinity_purge_physically_removes_stale_null_expiry_rows() {
    let fixture = Fixture::new().await;
    sqlx::query(
        "INSERT INTO upstream_affinity_v1
         (principal_id, provider, kind, value_sha256, upstream_id, observed_at_unix_secs, expires_at_unix_secs)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
    )
    .bind("principal")
    .bind("anthropic")
    .bind("anthropic_web_search_encrypted_content")
    .bind(vec![7_u8; 32])
    .bind(fixture.upstream_id.to_string())
    .bind(0_i64)
    .execute(fixture.storage.pool())
    .await
    .expect("seed stale upstream affinity");

    let outcome = fixture
        .dispatch(Arc::new(FailingPusher))
        .dispatch_singleton(CronJob::UpstreamAffinityPurge(
            UpstreamAffinityPurgeJob::default(),
        ))
        .await
        .expect("dispatch upstream affinity purge");

    assert_eq!(outcome, JobOutcome::Done);
    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM upstream_affinity_v1")
        .fetch_one(fixture.storage.pool())
        .await
        .expect("count upstream affinity rows");
    assert_eq!(remaining, 0);
}

#[tokio::test]
async fn upstream_affinity_purge_uses_the_captured_configured_retention() {
    let fixture = Fixture::new().await;
    let now_unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time after unix epoch")
        .as_secs();
    for (value_sha256, observed_at_unix_secs) in [
        (vec![8_u8; 32], now_unix_secs - 2 * 86_400),
        (vec![9_u8; 32], now_unix_secs - 12 * 3_600),
    ] {
        sqlx::query(
            "INSERT INTO upstream_affinity_v1
             (principal_id, provider, kind, value_sha256, upstream_id, observed_at_unix_secs, expires_at_unix_secs)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        )
        .bind("principal")
        .bind("anthropic")
        .bind("anthropic_web_search_encrypted_content")
        .bind(value_sha256)
        .bind(fixture.upstream_id.to_string())
        .bind(i64::try_from(observed_at_unix_secs).expect("test timestamp fits i64"))
        .execute(fixture.storage.pool())
        .await
        .expect("seed upstream affinity");
    }
    let mut config = Config::default();
    config.upstream_affinity.ttl_days = 1;

    let outcome = fixture
        .dispatch_with_config(Arc::new(FailingPusher), config)
        .dispatch_singleton(CronJob::UpstreamAffinityPurge(
            UpstreamAffinityPurgeJob::default(),
        ))
        .await
        .expect("dispatch upstream affinity purge");

    assert_eq!(outcome, JobOutcome::Done);
    let remaining: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT value_sha256 FROM upstream_affinity_v1")
            .fetch_all(fixture.storage.pool())
            .await
            .expect("read remaining upstream affinity rows");
    assert_eq!(remaining, vec![vec![9_u8; 32]]);
}

#[tokio::test]
async fn renewal_reconciles_real_reservation_once_before_forget() {
    // Given
    let fixture = Fixture::new().await;
    fixture.http.return_cache_hit_usage(100, 0, 10);
    let key_id = create_accounting_key(&fixture, LimitKind::InputTokens, 4_000).await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    let mut request = fixture.enqueue_request();
    request.accounting_key_id = Some(key_id.clone());
    enqueuer
        .enqueue_cache_keepalive(request)
        .await
        .expect("enqueue durable keepalive");
    let job = fixture.pending_keepalive_job(1).await;
    let limit_engine = LimitEngine::new(
        Arc::new(KeyConcurrencyManager::new()),
        Arc::new(SystemClock),
    );
    let dispatch = fixture.dispatch_with_limit_engine(Arc::clone(&pusher), limit_engine.clone());

    // When
    let outcome = dispatch
        .dispatch_cache_keepalive(job.clone())
        .await
        .expect("dispatch first keepalive delivery");
    let redelivery = dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect("dispatch duplicate keepalive delivery");

    // Then
    assert!(matches!(outcome, JobOutcome::Done));
    assert!(matches!(redelivery, JobOutcome::Noop));
    assert_eq!(request_event_count(&fixture).await, 1);
    let key_store = KeyStore::new(fixture.storage.clone());
    let key = key_store
        .get("principal", &key_id)
        .await
        .expect("load key")
        .expect("key exists");
    let view = fixture.dynamic_view().load();
    let verifier = limit_engine
        .reserve(
            view.principal_view.as_ref(),
            &key,
            "principal",
            "claude-test",
            Some(0),
            3_900,
            None,
        )
        .expect("one reconcile leaves 3900 input tokens available");
    assert!(
        limit_engine
            .reserve(
                view.principal_view.as_ref(),
                &key,
                "principal",
                "claude-test",
                Some(0),
                1,
                None,
            )
            .is_err(),
        "a duplicate reconcile or full RAII refund would leave more than 3900 tokens"
    );
    drop(verifier);
}

#[tokio::test]
async fn cache_keepalive_reservation_uses_snapshot_service_tier_on_openai_oauth() {
    use bytes::Bytes;
    use cc_lb_pricing::{PriceCatalog, TierRate};
    use cc_lb_storage_api::CacheKeepaliveSessionStore;

    let fixture = Fixture::new_with_upstream_kind(UpstreamKind::OpenaiOauth).await;
    let catalog = PriceCatalog::new_empty();
    catalog.install_snapshot(CatalogSnapshot {
        models: std::collections::HashMap::from([(
            "gpt-6.2-sol".to_owned(),
            Pricing {
                native: None,
                model: "gpt-6.2-sol".to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(10),
                output_per_million_usd: UsdPerMillion::from_whole_usd(10),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: None,
                by_tier: std::collections::BTreeMap::from([(
                    "ultrafast".to_owned(),
                    TierRate {
                        input_per_million_usd: UsdPerMillion::from_whole_usd(30),
                        output_per_million_usd: UsdPerMillion::from_whole_usd(30),
                    },
                )]),
            },
        )]),
        status: CatalogStatus::Ok,
        ..CatalogSnapshot::empty_cost_disabled()
    });

    // ~400 bytes -> ~100 input tokens + max_output_tokens=16 -> 116 tokens.
    // 1x Standard = $1,160 micros; 6x OAuth Included ultrafast = $6,960 micros.
    // A 3,000 micro cap allows 1x (if service_tier were dropped) and rejects 6x.
    let key_id = create_accounting_key(&fixture, LimitKind::CostUsd, 3_000).await;
    let capture_snapshot = |service_tier: Option<&str>| {
        let mut payload = serde_json::json!({
            "model": "gpt-6.2-sol",
            "input": "a".repeat(320)
        });
        if let Some(tier) = service_tier {
            payload["service_tier"] = serde_json::Value::String(tier.to_owned());
        }
        RequestSnapshot::capture_openai(
            url::Url::parse("https://chatgpt.com/backend-api/codex/responses").unwrap(),
            ::http::Method::POST,
            ::http::HeaderMap::new(),
            Bytes::from(serde_json::to_vec(&payload).unwrap()),
            fixture.upstream_id,
            cc_lb_storage_api::CacheTtl::Ttl5m,
            524_288,
        )
        .expect("capture openai snapshot")
    };

    let ultrafast_snapshot = capture_snapshot(Some("ultrafast"));
    assert_eq!(
        ultrafast_snapshot.keepalive_service_tier().as_deref(),
        Some("ultrafast")
    );
    let standard_snapshot = capture_snapshot(None);
    assert_eq!(standard_snapshot.keepalive_service_tier(), None);

    let limit_engine = LimitEngine::new(
        Arc::new(KeyConcurrencyManager::new()),
        Arc::new(SystemClock),
    );
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let mut enqueue_req = fixture.enqueue_request();
    enqueue_req.accounting_key_id = Some(key_id.clone());
    enqueue_req.snapshot = capture_snapshot(Some("ultrafast"));
    fixture
        .enqueuer(Arc::clone(&pusher))
        .enqueue_cache_keepalive(enqueue_req)
        .await
        .expect("enqueue keepalive session");
    let record = CacheKeepaliveSessionStore::get_cache_keepalive_session(
        fixture.storage.as_ref(),
        "session-hash",
    )
    .await
    .expect("load session")
    .expect("session record exists");

    let dispatch = fixture.dispatch_with_limit_engine_and_catalog(pusher, limit_engine, catalog);

    let err = dispatch
        .reserve_cache_keepalive(&record, &ultrafast_snapshot)
        .await
        .err()
        .expect("6x ultrafast OAuth renewal must exceed 3_000 micro CostUsd cap");
    assert!(
        err.to_string().contains("CostUsd"),
        "expected CostUsd limit rejection, got: {err:?}"
    );

    let reserved = match dispatch
        .reserve_cache_keepalive(&record, &standard_snapshot)
        .await
    {
        Ok(reserved) => reserved,
        Err(err) => panic!("1x Standard renewal fits under 3_000 micro cap: {err:?}"),
    };
    assert!(reserved.is_some());
}

#[tokio::test]
async fn renewal_reconcile_false_errors_before_forget_and_lifecycle_publish() {
    // Given
    let fixture = Fixture::new().await;
    let bus = fixture.event_bus();
    let mut lifecycle_rx = bus.subscribe_lifecycle();
    let key_id = create_accounting_key(&fixture, LimitKind::InputTokens, 4_000).await;
    let key_store = KeyStore::new(fixture.storage.clone());
    let key = key_store
        .get("principal", &key_id)
        .await
        .expect("load key")
        .expect("key exists");
    let limit_engine = LimitEngine::new(
        Arc::new(KeyConcurrencyManager::new()),
        Arc::new(SystemClock),
    );
    let view = fixture.dynamic_view().load();
    let reservation = limit_engine
        .reserve(
            view.principal_view.as_ref(),
            &key,
            "principal",
            "claude-test",
            Some(0),
            100,
            None,
        )
        .expect("create reservation to invalidate before finalization");
    let reservation_id = reservation.id().to_owned();
    assert!(limit_engine.refund_by_id(&reservation_id));
    let accounting_guard = AttemptIntent::from_reservation(reservation)
        .into_reserved()
        .into_response_accounting_guard();
    let keepalive_dispatcher = Arc::new(StaticRenewalDispatcher {
        finalization: Mutex::new(Some(RenewalFinalization {
            usage: RenewalUsage {
                input_tokens: 100,
                ..RenewalUsage::default()
            },
            status: 200,
            duration: Duration::from_millis(7),
            request_start_ms: 0,
            accounting_guard,
        })),
    });
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue keepalive with invalidated reservation finalization");
    let job = fixture.pending_keepalive_job(1).await;
    let dispatch = fixture.dispatch_with_limit_engine_and_keepalive_dispatcher(
        pusher,
        limit_engine.clone(),
        keepalive_dispatcher,
    );

    // When
    let error = dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect_err("false reconcile must abort finalization");

    // Then
    assert!(
        error
            .to_string()
            .contains("cache keepalive renewal reconcile failed"),
        "unexpected error: {error}"
    );
    assert_eq!(request_event_count(&fixture).await, 1);
    assert!(
        lifecycle_rx.try_recv().is_err(),
        "false reconcile must not publish synthetic success lifecycle events"
    );
    let verifier = limit_engine
        .reserve(
            view.principal_view.as_ref(),
            &key,
            "principal",
            "claude-test",
            Some(0),
            4_000,
            None,
        )
        .expect("invalidated reservation remains refunded after guard drop");
    assert!(
        limit_engine
            .reserve(
                view.principal_view.as_ref(),
                &key,
                "principal",
                "claude-test",
                Some(0),
                1,
                None,
            )
            .is_err(),
        "extra capacity would indicate an unintended second refund"
    );
    drop(verifier);
}

#[tokio::test]
async fn observe_only_renewal_writes_priced_durable_row_and_projection_without_limit_decision() {
    // Given
    let _catalog_guard = install_test_pricing().await;
    let fixture = Fixture::new().await;
    fixture.http.return_cache_hit_usage(10, 40, 10);
    let bus = fixture.event_bus();
    let mut lifecycle_rx = bus.subscribe_lifecycle();
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue observe-only keepalive");
    let job = fixture.pending_keepalive_job(1).await;
    let dispatch = fixture.dispatch(pusher);

    // When
    let outcome = dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect("dispatch observe-only keepalive");

    // Then
    assert!(matches!(outcome, JobOutcome::Done));
    assert_eq!(request_event_count(&fixture).await, 1);
    let events = stored_request_events(&fixture).await;
    assert_eq!(events[0].key_id, None);
    assert_eq!(events[0].cost_usd_micros, Some(140));
    let projection_key_id: Option<String> = sqlx::query_scalar(
        "SELECT accounting_key_id FROM cache_keepalive_turns WHERE source_ref_id = ?",
    )
    .bind("keepalive-v2:session-hash:00000000-0000-0000-0000-000000000000:1")
    .fetch_one(fixture.storage.pool())
    .await
    .expect("load observe-only turn projection key");
    let projection_cost_micros: i64 =
        sqlx::query_scalar("SELECT cost_micros FROM cache_keepalive_turns WHERE source_ref_id = ?")
            .bind("keepalive-v2:session-hash:00000000-0000-0000-0000-000000000000:1")
            .fetch_one(fixture.storage.pool())
            .await
            .expect("load observe-only turn projection cost");
    assert_eq!(projection_key_id, None);
    assert_eq!(projection_cost_micros, 140);
    let record = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load rescheduled observe-only session")
        .expect("observe-only session exists");
    assert_eq!(record.accounting_key_id, None);
    let mut saw_limit_decision = false;
    while let Ok(event) = lifecycle_rx.try_recv() {
        saw_limit_decision |= matches!(event, LifecycleEvent::LimitDecision { .. });
    }
    assert!(!saw_limit_decision);
}

#[tokio::test]
async fn federated_keepalive_enforces_principal_limits_and_preserves_null_key_id() {
    let _catalog_guard = install_test_pricing().await;
    let fixture = Fixture::new().await;
    fixture.http.return_cache_hit_usage(10, 40, 10);

    // Give "principal" a Requests default limit of 1 request/60s -> 1st renewal allowed, 2nd rejected.
    let current = fixture.dynamic_view().load();
    let updated_principal = cc_lb_storage_api::principal::PrincipalRecord {
        openai_oauth_compat: None,
        id: uuid::Uuid::from_u128(1),
        name: "principal".to_owned(),
        kind: cc_lb_storage_api::principal::PrincipalKind::Human,
        allowed_models: vec!["*".to_owned()],
        allowed_upstreams: Vec::new(),
        default_limits: vec![Limit {
            kind: LimitKind::Requests,
            window_secs: 60,
            cap_micros: 1,
        }],
        enabled: true,
        deleted_at_unix_secs: None,
        revision: 1,
        created_at_unix_secs: 0,
        updated_at_unix_secs: 0,
        router_terminal_strategy: Default::default(),
        cache_keepalive: Some(cc_lb_storage_api::CacheKeepaliveConfig {
            enabled: true,
            refresh_lead_time_5m_secs: 30,
            refresh_lead_time_1h_secs: 300,
            max_refreshes_per_session: 3,
            max_total_duration_secs: 600,
            snapshot_max_bytes: 524_288,
            min_cache_tokens: 10_000,
            classifier: cc_lb_storage_api::ClassifierConfig::default(),
        }),
    };
    let view = cc_lb_control::DynamicViewBuilder::from_view(&current)
        .principal_view(Arc::new(
            cc_lb_control::api_keys::principal_view::PrincipalView::from_db(
                &[updated_principal],
                std::collections::HashMap::new(),
            ),
        ))
        .build();
    fixture.dynamic_view().store(view);

    let limit_engine = LimitEngine::new(
        Arc::new(KeyConcurrencyManager::new()),
        Arc::new(SystemClock),
    );
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let mut request = fixture.enqueue_request();
    request.accounting_key_id = Some("fed:principal".to_owned());
    fixture
        .enqueuer(Arc::clone(&pusher))
        .enqueue_cache_keepalive(request)
        .await
        .expect("enqueue federated keepalive");

    let dispatch = fixture.dispatch_with_limit_engine(Arc::clone(&pusher), limit_engine.clone());

    // First renewal succeeds against the 1-request cap, keeping request_events_v1.key_id NULL.
    let first = dispatch
        .dispatch_cache_keepalive(fixture.pending_keepalive_job(1).await)
        .await
        .expect("dispatch first federated renewal");
    assert!(matches!(first, JobOutcome::Done));
    let events = stored_request_events(&fixture).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].key_id, None);
    assert_eq!(events[0].cost_usd_micros, Some(140));
    let projection_key_id: Option<String> = sqlx::query_scalar(
        "SELECT accounting_key_id FROM cache_keepalive_turns WHERE source_ref_id = ?",
    )
    .bind("keepalive-v2:session-hash:00000000-0000-0000-0000-000000000000:1")
    .fetch_one(fixture.storage.pool())
    .await
    .expect("load federated turn projection key");
    assert_eq!(projection_key_id, None);

    // Second renewal (2 > 1 cap) is blocked by the principal's Requests limit and terminalizes.
    let second = dispatch
        .dispatch_cache_keepalive(fixture.pending_keepalive_job(2).await)
        .await
        .expect("dispatch second federated renewal");
    assert!(matches!(second, JobOutcome::Done));
    assert_eq!(
        request_event_count(&fixture).await,
        1,
        "second federated renewal must not execute once principal Requests limit is exhausted"
    );
}

#[tokio::test]
async fn repeated_null_key_renewals_remain_observe_only() {
    // Given
    let _catalog_guard = install_test_pricing().await;
    let fixture = Fixture::new().await;
    fixture.http.return_cache_hit_usage(10, 40, 10);
    let bus = fixture.event_bus();
    let mut lifecycle_rx = bus.subscribe_lifecycle();
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue initial observe-only keepalive");
    let dispatch = fixture.dispatch(Arc::clone(&pusher));

    // When
    let first_outcome = dispatch
        .dispatch_cache_keepalive(fixture.pending_keepalive_job(1).await)
        .await
        .expect("dispatch first observe-only renewal");
    let second_outcome = dispatch
        .dispatch_cache_keepalive(fixture.pending_keepalive_job(2).await)
        .await
        .expect("dispatch repeated observe-only renewal");

    // Then
    assert!(matches!(first_outcome, JobOutcome::Done));
    assert!(matches!(second_outcome, JobOutcome::Done));
    let record = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load twice-rescheduled session")
        .expect("observe-only session exists");
    assert_eq!(record.generation, 3);
    assert_eq!(record.accounting_key_id, None);
    let projections: Vec<(Option<String>, i64)> = sqlx::query_as(
        "SELECT accounting_key_id, cost_micros FROM cache_keepalive_turns ORDER BY source_ref_id",
    )
    .fetch_all(fixture.storage.pool())
    .await
    .expect("load observe-only renewal projections");
    assert_eq!(projections, vec![(None, 140), (None, 140)]);
    let events = stored_request_events(&fixture).await;
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|event| event.key_id.is_none()));
    assert!(
        events
            .iter()
            .all(|event| event.cost_usd_micros == Some(140))
    );
    let mut saw_limit_decision = false;
    while let Ok(event) = lifecycle_rx.try_recv() {
        saw_limit_decision |= matches!(event, LifecycleEvent::LimitDecision { .. });
    }
    assert!(!saw_limit_decision);
}

#[tokio::test]
async fn real_request_reseeds_observe_only_session_without_double_reserve() {
    // Given
    let fixture = Fixture::new().await;
    fixture.http.return_cache_hit_usage(100, 0, 10);
    let key_id = create_accounting_key(&fixture, LimitKind::InputTokens, 4_000).await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue initial observe-only keepalive");
    let limit_engine = LimitEngine::new(
        Arc::new(KeyConcurrencyManager::new()),
        Arc::new(SystemClock),
    );
    let dispatch = fixture.dispatch_with_limit_engine(Arc::clone(&pusher), limit_engine.clone());
    dispatch
        .dispatch_cache_keepalive(fixture.pending_keepalive_job(1).await)
        .await
        .expect("dispatch initial observe-only renewal");
    let stale_observe_only_job = fixture.pending_keepalive_job(2).await;
    let mut real_request = fixture.enqueue_request();
    real_request.accounting_key_id = Some(key_id.clone());

    // When
    enqueuer
        .enqueue_cache_keepalive(real_request)
        .await
        .expect("reseed keepalive from real request");
    let stale_outcome = dispatch
        .dispatch_cache_keepalive(stale_observe_only_job)
        .await
        .expect("dispatch stale observe-only renewal");
    let reseeded_outcome = dispatch
        .dispatch_cache_keepalive(fixture.pending_keepalive_job(3).await)
        .await
        .expect("dispatch reseeded renewal");

    // Then
    assert!(matches!(stale_outcome, JobOutcome::Noop));
    assert!(matches!(reseeded_outcome, JobOutcome::Done));
    let record = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load reseeded session")
        .expect("reseeded session exists");
    assert_eq!(record.accounting_key_id.as_deref(), Some(key_id.as_str()));
    assert_eq!(request_event_count(&fixture).await, 2);
    let key_store = KeyStore::new(fixture.storage.clone());
    let key = key_store
        .get("principal", &key_id)
        .await
        .expect("load reseeded accounting key")
        .expect("reseeded accounting key exists");
    let view = fixture.dynamic_view().load();
    let verifier = limit_engine
        .reserve(
            view.principal_view.as_ref(),
            &key,
            "principal",
            "claude-test",
            Some(0),
            3_900,
            None,
        )
        .expect("one real renewal reconcile leaves 3900 input tokens available");
    assert!(
        limit_engine
            .reserve(
                view.principal_view.as_ref(),
                &key,
                "principal",
                "claude-test",
                Some(0),
                1,
                None,
            )
            .is_err(),
        "a stale observe-only turn must not reserve and a reseeded turn must reconcile exactly once"
    );
    drop(verifier);
}

#[tokio::test]
async fn renewal_inline_price_matches_pricing_subscriber_priced_event() {
    // Given
    let _catalog_guard = install_test_pricing().await;
    let fixture = Fixture::new().await;
    fixture.http.return_cache_hit_usage(10, 40, 0);
    let bus = fixture.event_bus();
    let pricing_rx = bus.attach_lifecycle_pricing(32);
    let mut lifecycle_rx = bus.subscribe_lifecycle();
    let pricing_handle = cc_lb_pricing::spawn_lifecycle_pricing_subscriber(
        pricing_rx,
        bus.clone() as Arc<dyn RequestEventBus>,
    );
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue priced keepalive");
    let job = fixture.pending_keepalive_job(1).await;
    let dispatch = fixture.dispatch(pusher);

    // When
    let outcome = dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect("dispatch priced keepalive");
    pricing_handle.shutdown().await;

    // Then
    assert!(matches!(outcome, JobOutcome::Done));
    let events = stored_request_events(&fixture).await;
    let inline_cost = events[0].cost_usd_micros;
    let mut subscriber_cost = None;
    while let Ok(event) = lifecycle_rx.try_recv() {
        if let LifecycleEvent::Priced { cost, .. } = event {
            subscriber_cost = cost.total_micros;
        }
    }
    assert_eq!(inline_cost, subscriber_cost);
    assert_eq!(inline_cost, Some(140));
}

#[derive(Default)]
struct RenewalDiagnosticsCapture {
    records: Mutex<Vec<cc_lb_request_log::RequestDiagnosticsRecord>>,
}

#[async_trait]
impl cc_lb_event_pipeline::request_diagnostics_sink::RequestDiagnosticsSink
    for RenewalDiagnosticsCapture
{
    async fn offer(
        &self,
        record: cc_lb_request_log::RequestDiagnosticsRecord,
        _delivery: cc_lb_event_pipeline::request_diagnostics_sink::RequestDiagnosticsDelivery,
    ) {
        self.records
            .lock()
            .expect("renewal diagnostics lock")
            .push(record);
    }

    async fn shutdown(&self) {}
}

fn enable_openai_responses_keepalive(fixture: &Fixture) {
    let current = fixture.dynamic_view().load();
    let principal = cc_lb_storage_api::principal::PrincipalRecord {
        openai_oauth_compat: None,
        id: uuid::Uuid::from_u128(1),
        name: "principal".to_owned(),
        kind: cc_lb_storage_api::principal::PrincipalKind::Machine,
        allowed_models: vec!["*".to_owned()],
        allowed_upstreams: Vec::new(),
        default_limits: Vec::new(),
        enabled: true,
        deleted_at_unix_secs: None,
        revision: 1,
        created_at_unix_secs: 0,
        updated_at_unix_secs: 0,
        router_terminal_strategy: Default::default(),
        cache_keepalive: Some(cc_lb_storage_api::CacheKeepaliveConfig {
            enabled: true,
            refresh_lead_time_5m_secs: 30,
            refresh_lead_time_1h_secs: 300,
            max_refreshes_per_session: 3,
            max_total_duration_secs: 600,
            snapshot_max_bytes: 524_288,
            min_cache_tokens: 10_000,
            classifier: cc_lb_storage_api::ClassifierConfig {
                openai_responses_enabled: true,
                ..cc_lb_storage_api::ClassifierConfig::default()
            },
        }),
    };
    let view = cc_lb_control::DynamicViewBuilder::from_view(&current)
        .principal_view(Arc::new(
            cc_lb_control::api_keys::principal_view::PrincipalView::from_db(
                &[principal],
                std::collections::HashMap::new(),
            ),
        ))
        .build();
    fixture.dynamic_view().store(view);
}

#[tokio::test]
async fn openai_renewal_inline_lifecycle_live_and_diagnostics_usage_agree() {
    use cc_lb_request_log::RequestEventUpdate;

    let _catalog_guard = install_test_pricing().await;

    for (present, response_body, writes, expected_cost, expected_input) in [
        (
            true,
            serde_json::json!({
                "service_tier": "default",
                "usage": {
                    "input_tokens": 2148,
                    "output_tokens": 16,
                    "output_tokens_details": { "reasoning_tokens": 7 },
                    "input_tokens_details": {
                        "cached_tokens": 1024,
                        "cache_write_tokens": 100,
                        "cache_write_tokens_details": {
                            "ttl_30m_tokens": 60,
                            "ttl_12h_tokens": 40
                        }
                    }
                }
            }),
            (Some(100), Some(60), Some(40)),
            // OpenaiOauth cache writes bill at 1x input rate (1024*2 + 16*3 + 60*2 + 40*2 = 2296).
            Some(2296),
            1024,
        ),
        (
            true,
            serde_json::json!({
                "service_tier": "default",
                "usage": {
                    "input_tokens": 2048,
                    "output_tokens": 16,
                    "output_tokens_details": { "reasoning_tokens": 7 },
                    "input_tokens_details": {
                        "cached_tokens": 1024,
                        "cache_write_tokens": 0
                    }
                }
            }),
            (Some(0), None, None),
            Some(2096),
            1024,
        ),
        (
            true,
            serde_json::json!({
                "service_tier": "default",
                "usage": {
                    "input_tokens": 2048,
                    "output_tokens": 16,
                    "output_tokens_details": { "reasoning_tokens": 7 },
                    "input_tokens_details": {
                        "cached_tokens": 1024,
                        "cache_write_tokens": "bad"
                    }
                }
            }),
            (None, None, None),
            None,
            1024,
        ),
        (
            true,
            serde_json::json!({
                "service_tier": "default",
                "usage": {
                    "input_tokens": 2048,
                    "output_tokens": 16,
                    "output_tokens_details": { "reasoning_tokens": 7 },
                    "input_tokens_details": {
                        "cached_tokens": 1024,
                        "cache_write_tokens_details": { "ttl_30m_tokens": 60 }
                    }
                }
            }),
            (None, Some(60), None),
            None,
            1024,
        ),
        (
            false,
            serde_json::json!({ "id": "resp_missing_usage" }),
            (None, None, None),
            None,
            0,
        ),
        (
            false,
            serde_json::json!({ "usage": true }),
            (None, None, None),
            None,
            0,
        ),
        (
            true,
            serde_json::json!({ "usage": { "input_tokens": 0, "output_tokens": 0 } }),
            (None, None, None),
            Some(0),
            0,
        ),
    ] {
        let fixture =
            Fixture::new_with_upstream_kind(cc_lb_storage_api::upstream::UpstreamKind::OpenaiOauth)
                .await;
        enable_openai_responses_keepalive(&fixture);
        fixture.http.return_responses_sse(response_body);
        let bus = fixture.event_bus();
        let pricing_rx = bus.attach_lifecycle_pricing(64);
        let assembler_rx = bus.attach_lifecycle_assembler(64);
        let mut lifecycle_rx = bus.subscribe_lifecycle();
        let mut updates_rx = bus.subscribe();
        let sink = Arc::new(RenewalDiagnosticsCapture::default());
        let pricing = cc_lb_pricing::spawn_lifecycle_pricing_subscriber(
            pricing_rx,
            bus.clone() as Arc<dyn RequestEventBus>,
        );
        let assembler =
            cc_lb_event_pipeline::lifecycle_event_assembler::spawn_request_event_assembler_with_diagnostics(
                assembler_rx,
                fixture.storage.clone(),
                Some(bus.clone() as Arc<dyn RequestEventBus>),
                Arc::new(cc_lb_observability::NoopMetricsHook),
                cc_lb_event_pipeline::request_diagnostics_sink::RequestDiagnosticsOptions {
                    sink: Some(sink.clone()),
                },
            );
        let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
        let mut request = fixture.enqueue_request();
        request.snapshot = cc_lb_engine::cache_keepalive::RequestSnapshot::capture_openai(
            url::Url::parse("https://api.openai.com/v1/responses").expect("openai url"),
            ::http::Method::POST,
            ::http::HeaderMap::new(),
            bytes::Bytes::from_static(
                br#"{"model":"claude-test","input":"hi","max_output_tokens":32,"stream":true}"#,
            ),
            fixture.upstream_id,
            cc_lb_storage_api::CacheTtl::Ttl30m,
            524_288,
        )
        .expect("capture openai snapshot");
        fixture
            .enqueuer(pusher.clone())
            .enqueue_cache_keepalive(request)
            .await
            .expect("enqueue observe-only OpenAI usage fixture");
        let job = fixture.pending_keepalive_job(1).await;
        let dispatch = fixture.dispatch(pusher);
        assert!(matches!(
            dispatch
                .dispatch_cache_keepalive(job)
                .await
                .expect("finalize OpenAI usage"),
            JobOutcome::Done
        ));
        let inline = stored_request_events(&fixture).await.remove(0);
        assert_eq!(
            inline.key_id, None,
            "observe-only renewals never acquire a key"
        );
        assert_eq!(inline.input_tokens, present.then_some(expected_input));
        assert_eq!(inline.cost_usd_micros, expected_cost);
        assert_eq!(inline.cache_creation_input_tokens, None);
        assert_eq!(inline.cache_creation_input_tokens_5m, None);
        assert_eq!(inline.cache_creation_input_tokens_1h, None);
        assert_eq!(inline.cache_write_input_tokens, writes.0);
        assert_eq!(inline.cache_write_input_tokens_30m, writes.1);
        assert_eq!(inline.cache_write_input_tokens_12h, writes.2);
        assert_eq!(
            inline.cost_cache_write_micros,
            expected_cost.and(writes.0.map(|tokens| if tokens == 0 { 0 } else { 200 }))
        );
        assert_eq!(
            inline.cost_cache_write_30m_micros,
            expected_cost.and(writes.1.map(|_| 120))
        );
        assert_eq!(
            inline.cost_cache_write_12h_micros,
            expected_cost.and(writes.2.map(|_| 80))
        );
        let turn: (i64, Option<i64>, Option<String>) = sqlx::query_as(
            "SELECT input_tokens, CASE WHEN cost_known != 0 THEN cost_micros END, accounting_key_id FROM cache_keepalive_turns",
        )
        .fetch_one(fixture.storage.pool())
        .await
        .expect("native renewal turn");
        assert_eq!(turn, (expected_input as i64, expected_cost, None));
        pricing.shutdown().await;
        assembler.shutdown().await;
        let priced = std::iter::from_fn(|| lifecycle_rx.try_recv().ok()).find_map(|event| {
            if let LifecycleEvent::Priced { cost, .. } = event {
                Some(cost)
            } else {
                None
            }
        });
        assert_eq!(
            priced.is_some(),
            present,
            "missing usage must not emit a synthetic price"
        );
        if let Some(cost) = priced {
            assert_eq!(cost.total_micros, inline.cost_usd_micros);
            assert_eq!(cost.cache_write_micros, inline.cost_cache_write_micros);
            assert_eq!(
                cost.cache_write_30m_micros,
                inline.cost_cache_write_30m_micros
            );
            assert_eq!(
                cost.cache_write_12h_micros,
                inline.cost_cache_write_12h_micros
            );
        }
        let finals = std::iter::from_fn(|| updates_rx.try_recv().ok())
            .filter_map(|update| {
                if let RequestEventUpdate::Final(final_) = update {
                    Some(final_.event)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(finals.len(), 1);
        let live = &finals[0];
        assert_eq!(live.input_tokens, inline.input_tokens);
        assert_eq!(live.output_tokens, inline.output_tokens);
        assert_eq!(live.cache_read_input_tokens, inline.cache_read_input_tokens);
        assert_eq!(
            live.cache_write_input_tokens,
            inline.cache_write_input_tokens
        );
        assert_eq!(
            live.cache_write_input_tokens_30m,
            inline.cache_write_input_tokens_30m
        );
        assert_eq!(
            live.cache_write_input_tokens_12h,
            inline.cache_write_input_tokens_12h
        );
        assert_eq!(live.cost_usd_micros, inline.cost_usd_micros);
        assert_eq!(live.cost_cache_write_micros, inline.cost_cache_write_micros);
        assert_eq!(
            live.cost_cache_write_30m_micros,
            inline.cost_cache_write_30m_micros
        );
        assert_eq!(
            live.cost_cache_write_12h_micros,
            inline.cost_cache_write_12h_micros
        );
        let records = sink.records.lock().expect("captured diagnostics");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].input_tokens, inline.input_tokens);
        assert_eq!(records[0].output_tokens, inline.output_tokens);
        assert_eq!(
            records[0].cache_read_input_tokens,
            inline.cache_read_input_tokens
        );
        assert_eq!(
            records[0].cache_write_input_tokens,
            inline.cache_write_input_tokens
        );
        assert_eq!(
            records[0].cache_write_input_tokens_30m,
            inline.cache_write_input_tokens_30m
        );
        assert_eq!(
            records[0].cache_write_input_tokens_12h,
            inline.cache_write_input_tokens_12h
        );
    }
}

#[tokio::test]
async fn openai_renewal_reconciles_net_input_not_gross_prompt_tokens() {
    let fixture =
        Fixture::new_with_upstream_kind(cc_lb_storage_api::upstream::UpstreamKind::OpenaiOauth)
            .await;
    enable_openai_responses_keepalive(&fixture);
    fixture.http.return_responses_sse(serde_json::json!({
            "usage": {
                "input_tokens": 2048,
                "output_tokens": 16,
                "input_tokens_details": { "cached_tokens": 1024 }
            }
    }));
    let key_id = create_accounting_key(&fixture, LimitKind::InputTokens, 4_000).await;
    let limit_engine = LimitEngine::new(
        Arc::new(KeyConcurrencyManager::new()),
        Arc::new(SystemClock),
    );
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let mut request = fixture.enqueue_request();
    request.accounting_key_id = Some(key_id.clone());
    request.snapshot = cc_lb_engine::cache_keepalive::RequestSnapshot::capture_openai(
        url::Url::parse("https://api.openai.com/v1/responses").expect("openai url"),
        ::http::Method::POST,
        ::http::HeaderMap::new(),
        bytes::Bytes::from_static(
            br#"{"model":"claude-test","input":"hi","max_output_tokens":32,"stream":true}"#,
        ),
        fixture.upstream_id,
        cc_lb_storage_api::CacheTtl::Ttl30m,
        524_288,
    )
    .expect("capture openai snapshot");
    fixture
        .enqueuer(pusher.clone())
        .enqueue_cache_keepalive(request)
        .await
        .expect("enqueue keyed renewal");
    let job = fixture.pending_keepalive_job(1).await;
    let dispatch = fixture.dispatch_with_limit_engine(pusher, limit_engine.clone());
    assert!(matches!(
        dispatch
            .dispatch_cache_keepalive(job.clone())
            .await
            .expect("settle net input"),
        JobOutcome::Done
    ));
    assert!(matches!(
        dispatch
            .dispatch_cache_keepalive(job)
            .await
            .expect("duplicate delivery"),
        JobOutcome::Noop
    ));
    assert_input_headroom(&fixture, &limit_engine, &key_id, 2976).await;
}

#[tokio::test]
async fn saturated_lifecycle_bus_still_persists_and_reconciles_once() {
    // Given
    let fixture = Fixture::new().await;
    fixture.http.return_cache_hit_usage(100, 0, 10);
    let key_id = create_accounting_key(&fixture, LimitKind::InputTokens, 4_000).await;
    let _full_receivers = saturate_lifecycle_bus(&fixture);
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    let mut request = fixture.enqueue_request();
    request.accounting_key_id = Some(key_id.clone());
    enqueuer
        .enqueue_cache_keepalive(request)
        .await
        .expect("enqueue saturated keepalive");
    let job = fixture.pending_keepalive_job(1).await;
    let limit_engine = LimitEngine::new(
        Arc::new(KeyConcurrencyManager::new()),
        Arc::new(SystemClock),
    );
    let dispatch = fixture.dispatch_with_limit_engine(pusher, limit_engine.clone());

    // When
    let outcome = dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect("dispatch saturated keepalive");

    // Then
    assert!(matches!(outcome, JobOutcome::Done));
    assert_eq!(request_event_count(&fixture).await, 1);
    let turn_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cache_keepalive_turns")
        .fetch_one(fixture.storage.pool())
        .await
        .expect("count turn projections");
    // Measured renewal facts remain visible even when actual cost is unknown.
    assert_eq!(turn_count, 1);
    let key_store = KeyStore::new(fixture.storage.clone());
    let key = key_store
        .get("principal", &key_id)
        .await
        .expect("load key")
        .expect("key exists");
    let view = fixture.dynamic_view().load();
    let verifier = limit_engine
        .reserve(
            view.principal_view.as_ref(),
            &key,
            "principal",
            "claude-test",
            Some(0),
            3_900,
            None,
        )
        .expect("direct reconcile must happen despite full bus channels");
    drop(verifier);
}

#[tokio::test]
async fn renewal_response_persists_one_attributed_event_and_projection_set() {
    // Given
    let _catalog_guard = install_test_pricing().await;
    let fixture = Fixture::new().await;
    fixture.http.return_cache_hit_usage(10, 40, 10);
    let key_store = KeyStore::new(fixture.storage.clone());
    let (_key, secret) = key_store
        .create(
            "principal",
            CreateParams {
                label: "renewal accounting".to_owned(),
                description: None,
                expires_at_unix_secs: None,
                limit_overrides: vec![Limit {
                    kind: LimitKind::Requests,
                    window_secs: 60,
                    cap_micros: 10,
                }],
            },
        )
        .await
        .expect("create renewal accounting key");
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    let mut request = fixture.enqueue_request();
    let key_id = api_key_id(secret.expose());
    request.accounting_key_id = Some(key_id.clone());
    enqueuer
        .enqueue_cache_keepalive(request)
        .await
        .expect("enqueue durable keepalive");
    let job = fixture.pending_keepalive_job(1).await;
    let dispatch = fixture.dispatch(pusher);

    // When
    let outcome = dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect("dispatch cache keepalive job");

    // Then
    assert!(matches!(outcome, JobOutcome::Done));
    let row_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM request_events_v1")
        .fetch_one(fixture.storage.pool())
        .await
        .expect("count renewal event rows");
    assert_eq!(row_count, 1);
    let events = stored_request_events(&fixture).await;
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(
        event.event_id.as_deref(),
        Some("renewal:keepalive-v2:session-hash:00000000-0000-0000-0000-000000000000:1")
    );
    assert_eq!(event.source_kind.as_deref(), Some("renewal"));
    assert_eq!(
        event.source_ref_id.as_deref(),
        Some("keepalive-v2:session-hash:00000000-0000-0000-0000-000000000000:1")
    );
    assert_eq!(event.principal_id.as_deref(), Some("principal"));
    assert_eq!(event.key_id.as_deref(), Some(key_id.as_str()));
    assert_eq!(event.upstream_id, Some(fixture.upstream_id));
    assert_eq!(event.model.as_deref(), Some("claude-test"));
    assert_eq!(event.cost_input_micros, Some(20));
    assert_eq!(event.cost_output_micros, Some(120));
    assert_eq!(event.cost_cache_read_micros, Some(0));
    assert_eq!(event.cost_usd_micros, Some(140));
    let turn_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cache_keepalive_turns")
        .fetch_one(fixture.storage.pool())
        .await
        .expect("count renewal turn projections");
    let decision_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cache_keepalive_decisions")
        .fetch_one(fixture.storage.pool())
        .await
        .expect("count renewal decision projections");
    assert_eq!(turn_count, 1);
    assert_eq!(decision_count, 1);
}

#[derive(Clone, Copy, Debug)]
enum MidCycleResult {
    Hit,
    Miss,
    Error,
    SyntheticUnsupported,
}

struct UnsupportedAfterDispatch {
    inner: Arc<dyn KeepaliveDispatcher>,
}

#[async_trait]
impl KeepaliveDispatcher for UnsupportedAfterDispatch {
    async fn dispatch(
        &self,
        snapshot: &RequestSnapshot,
        context: KeepaliveDispatchContext,
    ) -> DispatchOutcome {
        // Only the outcome is synthetic: the real dispatcher owns and drops the reservation.
        drop(self.inner.dispatch(snapshot, context).await);
        DispatchOutcome::UnsupportedProvider("synthetic unsupported outcome".to_owned())
    }
}

async fn assert_input_headroom(
    fixture: &Fixture,
    engine: &Arc<LimitEngine>,
    key_id: &str,
    amount: i64,
) {
    let key = KeyStore::new(fixture.storage.clone())
        .get("principal", key_id)
        .await
        .expect("load accounting key")
        .expect("accounting key exists");
    let view = fixture.dynamic_view().load();
    let verifier = engine
        .reserve(
            view.principal_view.as_ref(),
            &key,
            "principal",
            "claude-test",
            Some(0),
            amount,
            None,
        )
        .expect("expected quota headroom remains");
    assert!(
        engine
            .reserve(
                view.principal_view.as_ref(),
                &key,
                "principal",
                "claude-test",
                Some(0),
                1,
                None
            )
            .is_err(),
        "headroom must equal the expected amount exactly"
    );
    drop(verifier);
}

async fn assert_mid_cycle_accounting(clear: bool, result: MidCycleResult) {
    let _catalog_guard = install_test_pricing().await;
    let fixture = Fixture::new().await;
    match result {
        MidCycleResult::Hit | MidCycleResult::SyntheticUnsupported => {
            fixture.http.return_cache_hit_usage(100, 0, 10)
        }
        MidCycleResult::Miss => fixture.http.return_cache_hit_usage(100, 0, 0),
        MidCycleResult::Error => fixture.http.return_status(
            StatusCode::INTERNAL_SERVER_ERROR,
            serde_json::json!({"error": "boom"}),
        ),
    }
    let key_id = create_accounting_key(&fixture, LimitKind::InputTokens, 4_000).await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let mut request = fixture.enqueue_request();
    request.accounting_key_id = Some(key_id.clone());
    fixture
        .enqueuer(Arc::clone(&pusher))
        .enqueue_cache_keepalive(request)
        .await
        .expect("enqueue");
    let job = fixture.pending_keepalive_job(1).await;
    let limit_engine = LimitEngine::new(
        Arc::new(KeyConcurrencyManager::new()),
        Arc::new(SystemClock),
    );
    if clear {
        let mut principal =
            cc_lb_storage_api::PrincipalStore::get_by_name(fixture.storage.as_ref(), "principal")
                .await
                .expect("load principal")
                .expect("principal exists");
        principal.cache_keepalive = None;
        let dynamic_view = fixture.dynamic_view();
        fixture.http.run_on_next_dispatch(Arc::new(move || {
            let current = dynamic_view.load();
            let view = cc_lb_control::DynamicViewBuilder::from_view(&current)
                .principal_view(Arc::new(
                    cc_lb_control::api_keys::principal_view::PrincipalView::from_db(
                        std::slice::from_ref(&principal),
                        std::collections::HashMap::new(),
                    ),
                ))
                .build();
            dynamic_view.store(view);
        }));
    } else {
        fixture.disable_cache_keepalive_on_next_http_dispatch();
    }
    let dispatch = if matches!(result, MidCycleResult::SyntheticUnsupported) {
        let inner = Arc::new(
            cc_lb_engine::cache_keepalive::AnthropicKeepaliveDispatcher::new(
                fixture.dynamic_view(),
                fixture.storage.clone(),
                fixture.http.clone(),
                Arc::new(SystemClock),
            ),
        );
        fixture.dispatch_with_limit_engine_and_keepalive_dispatcher(
            pusher,
            limit_engine.clone(),
            Arc::new(UnsupportedAfterDispatch { inner }),
        )
    } else {
        fixture.dispatch_with_limit_engine(pusher, limit_engine.clone())
    };
    assert!(matches!(
        dispatch
            .dispatch_cache_keepalive(job.clone())
            .await
            .expect("dispatch"),
        JobOutcome::Done
    ));
    assert!(matches!(
        dispatch
            .dispatch_cache_keepalive(job)
            .await
            .expect("redeliver"),
        JobOutcome::Noop
    ));
    assert_eq!(
        fixture.http.requests.lock().expect("requests lock").len(),
        1
    );
    let completed = matches!(result, MidCycleResult::Hit | MidCycleResult::Miss);
    assert_eq!(
        request_event_count(&fixture).await,
        i64::from(completed),
        "clear={clear}, {result:?}"
    );
    let turns: Vec<(String, i64)> =
        sqlx::query_as("SELECT hit_miss, cost_micros FROM cache_keepalive_turns")
            .fetch_all(fixture.storage.pool())
            .await
            .expect("read turns");
    let decisions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cache_keepalive_decisions")
        .fetch_one(fixture.storage.pool())
        .await
        .expect("count decisions");
    assert_eq!(decisions, i64::from(completed));
    if completed {
        let events = stored_request_events(&fixture).await;
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].event_id.as_deref(),
            Some("renewal:keepalive-v2:session-hash:00000000-0000-0000-0000-000000000000:1")
        );
        assert_eq!(events[0].input_tokens, Some(100));
        let (hit_miss, cache_read, cost) = if matches!(result, MidCycleResult::Hit) {
            ("hit", 10, 200)
        } else {
            ("miss", 0, 200)
        };
        assert_eq!(events[0].cache_read_input_tokens, Some(cache_read));
        // The fixture prices input at $2/M and has no cache-read price.
        // Thus 100 input tokens cost 200 micros; the 10 cached tokens add 0.
        assert_eq!(events[0].cost_input_micros, Some(200));
        assert_eq!(events[0].cost_cache_read_micros, Some(0));
        assert_eq!(events[0].cost_usd_micros, Some(cost));
        assert_eq!(turns, vec![(hit_miss.to_owned(), cost)]);
    } else {
        assert!(turns.is_empty());
    }
    let session = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load session")
        .expect("session exists");
    assert_eq!(session.status, CacheKeepaliveSessionStatus::Terminal);
    assert_eq!(
        session.terminal_reason,
        Some(CacheKeepaliveTerminalReason::Cancelled)
    );
    assert_eq!(session.generation, 1);
    let jobs = fixture
        .backend
        .backend
        .list_keepalive_tasks(&cc_lb_scheduler::worker::Filter {
            status: Some(cc_lb_scheduler::worker::TaskStatus::Pending),
            page: 1,
            page_size: Some(10),
        })
        .await
        .expect("list jobs");
    assert_eq!(jobs.len(), 1, "cancellation must not enqueue another job");
    assert_input_headroom(
        &fixture,
        &limit_engine,
        &key_id,
        if completed { 3_900 } else { 4_000 },
    )
    .await;
}

#[tokio::test]
async fn cache_keepalive_disable_or_clear_mid_cycle_accounts_completed_hit_exactly_once() {
    for clear in [false, true] {
        assert_mid_cycle_accounting(clear, MidCycleResult::Hit).await;
    }
}

#[tokio::test]
async fn cache_keepalive_disable_or_clear_mid_cycle_accounts_completed_miss_exactly_once() {
    for clear in [false, true] {
        assert_mid_cycle_accounting(clear, MidCycleResult::Miss).await;
    }
}

#[tokio::test]
async fn cache_keepalive_disable_or_clear_mid_cycle_error_refunds_without_finalizing() {
    for clear in [false, true] {
        assert_mid_cycle_accounting(clear, MidCycleResult::Error).await;
    }
}

#[tokio::test]
async fn cache_keepalive_disable_or_clear_mid_cycle_synthetic_unsupported_refunds_without_finalizing()
 {
    for clear in [false, true] {
        assert_mid_cycle_accounting(clear, MidCycleResult::SyntheticUnsupported).await;
    }
}

fn api_key_id(secret: &str) -> String {
    secret
        .strip_prefix("sk-cclb-")
        .and_then(|value| value.split_once('_'))
        .map(|(key_id, _)| key_id.to_owned())
        .expect("test key includes key id")
}

async fn create_accounting_key(fixture: &Fixture, kind: LimitKind, cap_micros: i64) -> String {
    let key_store = KeyStore::new(fixture.storage.clone());
    let (_, secret) = key_store
        .create(
            "principal",
            CreateParams {
                label: "renewal accounting".to_owned(),
                description: None,
                expires_at_unix_secs: None,
                limit_overrides: vec![Limit {
                    kind,
                    window_secs: 60,
                    cap_micros,
                }],
            },
        )
        .await
        .expect("create renewal accounting key");
    api_key_id(secret.expose())
}

async fn request_event_count(fixture: &Fixture) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM request_events_v1")
        .fetch_one(fixture.storage.pool())
        .await
        .expect("count request events")
}

/// Reads every persisted request event in append order through the cursor API.
async fn stored_request_events(fixture: &Fixture) -> Vec<cc_lb_storage_api::RequestEvent> {
    let cursor = fixture
        .storage
        .current_request_event_cursor()
        .await
        .expect("current request event cursor");
    fixture
        .storage
        .query_request_events_between_cursors(
            0,
            cursor,
            500,
            &cc_lb_storage_api::RequestEventStreamFilters::default(),
        )
        .await
        .expect("query request events")
        .into_iter()
        .map(|(_, event)| event)
        .collect()
}

#[must_use]
struct GlobalCatalogTestGuard {
    prev: CatalogSnapshot,
    _guard: tokio::sync::MutexGuard<'static, ()>,
}

impl Drop for GlobalCatalogTestGuard {
    fn drop(&mut self) {
        global_catalog().install_snapshot(self.prev.clone());
    }
}

fn global_catalog_test_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    &LOCK
}

async fn install_custom_test_pricing(snapshot: CatalogSnapshot) -> GlobalCatalogTestGuard {
    let guard = global_catalog_test_lock().lock().await;
    let prev = (*global_catalog().current()).clone();
    global_catalog().install_snapshot(snapshot);
    GlobalCatalogTestGuard {
        prev,
        _guard: guard,
    }
}

async fn install_test_pricing() -> GlobalCatalogTestGuard {
    let mut models = std::collections::HashMap::new();
    models.insert(
        "claude-test".to_owned(),
        Pricing {
            native: None,
            model: "claude-test".to_owned(),
            input_per_million_usd: UsdPerMillion::from_whole_usd(2),
            output_per_million_usd: UsdPerMillion::from_whole_usd(3),
            input_image_per_million_usd: None,
            output_image_per_million_usd: None,
            image_price_micros_usd: None,
            by_tier: std::collections::BTreeMap::new(),
        },
    );
    models.insert(
        "gpt-6.2-sol".to_owned(),
        Pricing {
            native: None,
            model: "gpt-6.2-sol".to_owned(),
            input_per_million_usd: UsdPerMillion::from_whole_usd(10),
            output_per_million_usd: UsdPerMillion::from_whole_usd(10),
            input_image_per_million_usd: None,
            output_image_per_million_usd: None,
            image_price_micros_usd: None,
            by_tier: std::collections::BTreeMap::from([(
                "ultrafast".to_owned(),
                cc_lb_pricing::TierRate {
                    input_per_million_usd: UsdPerMillion::from_whole_usd(30),
                    output_per_million_usd: UsdPerMillion::from_whole_usd(30),
                },
            )]),
        },
    );
    install_custom_test_pricing(CatalogSnapshot {
        payload_hash: String::new(),
        fetched_at_ms: 0,
        models,
        raw_json: Vec::new(),
        cache_creation_per_million_usd: std::collections::HashMap::new(),
        cache_read_per_million_usd: std::collections::HashMap::new(),
        cache_creation_per_million_usd_by_tier: std::collections::HashMap::new(),
        cache_read_per_million_usd_by_tier: std::collections::HashMap::new(),
        above_tokens_rates: std::collections::HashMap::new(),
        openai_audio_rates: Default::default(),
        xai_model_metadata: std::collections::HashMap::new(),
        status: CatalogStatus::Ok,
    })
    .await
}

fn saturate_lifecycle_bus(fixture: &Fixture) -> Vec<tokio::sync::mpsc::Receiver<LifecycleEvent>> {
    let bus = fixture.event_bus();
    let receivers = vec![
        bus.attach_lifecycle_writer(1),
        bus.attach_lifecycle_assembler(1),
        bus.attach_lifecycle_pricing(1),
        bus.attach_lifecycle_limit_reconcile(1),
    ];
    bus.publish_lifecycle(LifecycleEvent::RequestStarted {
        event_id: "saturate".to_owned(),
        request_id: "saturate".to_owned(),
        ts_ms: 0,
        stream: false,
        source_kind: None,
        source_ref_id: None,
        ingress_provider: None,
        event_kind: None,
        protocol: None,
    });
    receivers
}

struct RenewalAnchorAge {
    inner: Arc<dyn KeepaliveDispatcher>,
    age: Duration,
}

#[async_trait]
impl KeepaliveDispatcher for RenewalAnchorAge {
    async fn dispatch(
        &self,
        snapshot: &RequestSnapshot,
        context: KeepaliveDispatchContext,
    ) -> DispatchOutcome {
        match self.inner.dispatch(snapshot, context).await {
            DispatchOutcome::CacheHit { finalization, .. } => DispatchOutcome::CacheHit {
                cache_anchor_age: self.age,
                finalization,
            },
            other => other,
        }
    }
}

#[tokio::test]
async fn cache_keepalive_hit_reschedule_uses_only_current_response_age_and_clamps_due_time() {
    for (response_age, expected_remaining) in [(17, 253), (400, 1)] {
        let fixture = Fixture::new().await;
        let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
        let mut request = fixture.enqueue_request();
        request.cache_anchor_age = Duration::from_secs(120);
        request.params.delay = Duration::from_secs(150);
        fixture
            .enqueuer(Arc::clone(&pusher))
            .enqueue_cache_keepalive(request)
            .await
            .expect("enqueue");
        let inner = Arc::new(
            cc_lb_engine::cache_keepalive::AnthropicKeepaliveDispatcher::new(
                fixture.dynamic_view(),
                fixture.storage.clone(),
                fixture.http.clone(),
                Arc::new(SystemClock),
            ),
        );
        let dispatch = fixture.dispatch_with_limit_engine_and_keepalive_dispatcher(
            pusher,
            LimitEngine::new(
                Arc::new(KeyConcurrencyManager::new()),
                Arc::new(SystemClock),
            ),
            Arc::new(RenewalAnchorAge {
                inner,
                age: Duration::from_secs(response_age),
            }),
        );
        let job = fixture.pending_keepalive_job(1).await;
        assert!(matches!(
            dispatch
                .dispatch_cache_keepalive(job)
                .await
                .expect("dispatch"),
            JobOutcome::Done
        ));
        let next = fixture.pending_keepalive_job(2).await;
        assert_eq!(next.refresh_delay_secs, 270);
        let record = fixture
            .storage
            .get_cache_keepalive_session("session-hash")
            .await
            .expect("load rescheduled")
            .expect("rescheduled exists");
        assert_eq!(
            record.updated_at_unix_secs - record.cache_anchor_at_unix_secs,
            response_age
        );
        assert_eq!(
            record.run_at_unix_secs - record.updated_at_unix_secs,
            expected_remaining
        );
    }
}

async fn assert_renewal_cadence(
    ttl: cc_lb_storage_api::CacheTtl,
    age_secs: u64,
    lead_secs: u32,
    initial_delay: u64,
    full_delay: u64,
    legacy: bool,
) {
    let fixture = Fixture::new().await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let mut request = fixture.enqueue_request();
    request.snapshot.ttl = ttl;
    request.cache_anchor_age = Duration::from_secs(age_secs);
    request.params.delay = Duration::from_secs(initial_delay);
    request.params.max_total_duration_secs = ttl.as_secs().saturating_mul(2);
    request.config_snapshot.max_total_duration_secs = request.params.max_total_duration_secs;
    match ttl {
        cc_lb_storage_api::CacheTtl::Ttl5m => {
            request.config_snapshot.refresh_lead_time_5m_secs = lead_secs
        }
        cc_lb_storage_api::CacheTtl::Ttl1h | cc_lb_storage_api::CacheTtl::Ttl12h => {
            request.config_snapshot.refresh_lead_time_1h_secs = lead_secs
        }
        cc_lb_storage_api::CacheTtl::Ttl30m => {
            request.config_snapshot.refresh_lead_time_5m_secs = lead_secs
        }
    }
    fixture
        .enqueuer(Arc::clone(&pusher))
        .enqueue_cache_keepalive(request)
        .await
        .expect("enqueue");
    if legacy {
        sqlx::query(
            "UPDATE cache_keepalive_sessions SET config_snapshot = NULL WHERE session_key_hash = ?",
        )
        .bind("session-hash")
        .execute(fixture.storage.pool())
        .await
        .expect("create legacy row");
    }
    let first_job = fixture.pending_keepalive_job(1).await;
    assert_eq!(
        first_job.refresh_delay_secs, initial_delay,
        "initial anchor age remains applied"
    );
    let initial = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load initial")
        .expect("initial exists");
    assert_eq!(
        initial.run_at_unix_secs - initial.cache_anchor_at_unix_secs,
        age_secs + initial_delay
    );
    assert!(matches!(
        fixture
            .dispatch(pusher)
            .dispatch_cache_keepalive(first_job)
            .await
            .expect("dispatch"),
        JobOutcome::Done
    ));
    let next_job = fixture.pending_keepalive_job(2).await;
    assert_eq!(
        next_job.refresh_delay_secs, full_delay,
        "{ttl:?}, legacy={legacy}"
    );
    let record = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load rescheduled")
        .expect("rescheduled exists");
    assert_eq!(
        record.run_at_unix_secs - record.cache_anchor_at_unix_secs,
        full_delay
    );
    assert_eq!(
        record.expires_at_unix_secs - record.cache_anchor_at_unix_secs,
        ttl.as_secs()
    );
}

#[tokio::test]
async fn cache_keepalive_hit_reschedule_restores_full_five_minute_cadence() {
    assert_renewal_cadence(cc_lb_storage_api::CacheTtl::Ttl5m, 120, 30, 150, 270, false).await;
}

#[tokio::test]
async fn cache_keepalive_hit_reschedule_restores_full_one_hour_cadence() {
    assert_renewal_cadence(
        cc_lb_storage_api::CacheTtl::Ttl1h,
        120,
        300,
        3_180,
        3_300,
        false,
    )
    .await;
}

#[tokio::test]
async fn cache_keepalive_hit_reschedule_recovers_from_saturated_initial_delay() {
    assert_renewal_cadence(cc_lb_storage_api::CacheTtl::Ttl5m, 280, 30, 1, 270, false).await;
}

#[tokio::test]
async fn cache_keepalive_hit_reschedule_saturates_configured_lead_time() {
    for ttl in [
        cc_lb_storage_api::CacheTtl::Ttl5m,
        cc_lb_storage_api::CacheTtl::Ttl1h,
    ] {
        assert_renewal_cadence(ttl, 0, 7_200, 1, 1, false).await;
    }
}

#[tokio::test]
async fn cache_keepalive_hit_reschedule_legacy_config_uses_default_lead_times() {
    for (ttl, initial, full) in [
        (cc_lb_storage_api::CacheTtl::Ttl5m, 170, 290),
        (cc_lb_storage_api::CacheTtl::Ttl1h, 3_180, 3_300),
    ] {
        assert_renewal_cadence(ttl, 120, 17, initial, full, true).await;
    }
}

#[tokio::test]
async fn cache_keepalive_renewal_event_preserves_thread_in_storage_queries_and_lifecycle() {
    use cc_lb_engine::cache_keepalive::SessionKey;
    let principal = Uuid::from_u128(1);
    let cases = [
        (
            SessionKey::from_thread_id(principal, "thread-1"),
            Some("thread-1"),
        ),
        (
            SessionKey::from_thread_and_agent(principal, "thread-1", "agent-a"),
            Some("thread-1"),
        ),
        (
            SessionKey::from_thread_id(principal, "a/agent:b"),
            Some("a/agent:b"),
        ),
        (
            SessionKey::from_thread_and_agent(principal, "a%2Fagent:b", "agent/y"),
            Some("a%2Fagent:b"),
        ),
        (
            SessionKey::from_thread_and_agent(principal, "100%/x%25", "agent%/y"),
            Some("100%/x%25"),
        ),
        (
            SessionKey::from_thread_id(principal, "スレッド-é"),
            Some("スレッド-é"),
        ),
        (
            SessionKey::from_cache_prefix_hash(principal, "prefix/with%escapes"),
            None,
        ),
    ];
    for (key, expected_thread) in cases {
        let fixture = Fixture::new().await;
        let bus = fixture.event_bus();
        let mut lifecycle_rx = bus.subscribe_lifecycle();
        let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
        let mut request = fixture.enqueue_request();
        request.session_key_hash = key.to_string();
        fixture
            .enqueuer(Arc::clone(&pusher))
            .enqueue_cache_keepalive(request)
            .await
            .expect("enqueue");
        let job = fixture.pending_keepalive_job(1).await;
        assert!(matches!(
            fixture
                .dispatch(pusher)
                .dispatch_cache_keepalive(job)
                .await
                .expect("dispatch"),
            JobOutcome::Done
        ));
        let events = stored_request_events(&fixture).await;
        assert_eq!(events.len(), 1);
        let cursor = fixture
            .storage
            .current_request_event_cursor()
            .await
            .expect("cursor");
        let filtered = fixture
            .storage
            .query_request_events_between_cursors(
                0,
                cursor,
                10,
                &cc_lb_storage_api::RequestEventStreamFilters {
                    thread_id: Some(expected_thread.unwrap_or("unrelated-thread").to_owned()),
                    ..Default::default()
                },
            )
            .await
            .expect("thread filtered event query");
        assert_eq!(
            filtered.len(),
            usize::from(expected_thread.is_some()),
            "{key}"
        );
        assert_eq!(events[0].thread_id.as_deref(), expected_thread, "{key}");
        if let Some((_, filtered_event)) = filtered.first() {
            assert_eq!(filtered_event.event_id, events[0].event_id);
        }
        let mut parse_threads = Vec::new();
        while let Ok(event) = lifecycle_rx.try_recv() {
            if let LifecycleEvent::ParseCompleted {
                event_id,
                result: Ok(info),
            } = event
            {
                assert_eq!(Some(event_id.as_str()), events[0].event_id.as_deref());
                parse_threads.push(info.thread_id);
            }
        }
        assert_eq!(
            parse_threads,
            vec![expected_thread.map(str::to_owned)],
            "{key}"
        );
    }
}

#[tokio::test]
async fn durable_cache_keepalive_job_reschedules_without_rewriting_payload() {
    let fixture = Fixture::new().await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue durable keepalive");
    let initial_payload = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load initial session")
        .expect("initial session exists")
        .encrypted_payload;
    let first_job = fixture.pending_keepalive_job(1).await;
    let dispatch = fixture.dispatch(Arc::clone(&pusher));

    let first_outcome = dispatch
        .dispatch_cache_keepalive(first_job)
        .await
        .expect("dispatch first cache keepalive job");

    assert!(matches!(first_outcome, JobOutcome::Done));
    let first_record = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load first rescheduled session")
        .expect("first rescheduled session exists");
    assert_eq!(first_record.generation, 2);
    assert_eq!(first_record.status, CacheKeepaliveSessionStatus::Active);
    assert_eq!(first_record.encrypted_payload, initial_payload);

    let second_job = fixture.pending_keepalive_job(2).await;
    let second_outcome = dispatch
        .dispatch_cache_keepalive(second_job)
        .await
        .expect("dispatch second cache keepalive job");

    assert!(matches!(second_outcome, JobOutcome::Done));
    let second_record = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load second rescheduled session")
        .expect("second rescheduled session exists");
    assert_eq!(second_record.generation, 3);
    assert_eq!(second_record.status, CacheKeepaliveSessionStatus::Active);
    assert_eq!(second_record.encrypted_payload, initial_payload);
    fixture.pending_keepalive_job(3).await;

    let requests = fixture.http.requests.lock().expect("requests lock").clone();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].url,
        "http://fake-upstream.local/v1/messages?beta=true"
    );
    assert_eq!(requests[0].headers["x-api-key"], "sk-ant-rotated");
    assert_eq!(requests[0].headers["anthropic-version"], "2023-06-01");
    let body: Value = serde_json::from_slice(&requests[0].body).expect("body json");
    assert_eq!(body["max_tokens"], 0);
    assert!(body.get("stream").is_none());
    let signer_calls = fixture.signer_calls.lock().expect("signer calls lock");
    assert_eq!(signer_calls.as_slice(), &["fake-upstream", "fake-upstream"]);
}

#[tokio::test]
async fn legacy_cache_keepalive_payload_migrates_on_first_cache_hit() {
    let fixture = Fixture::new().await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    let request = fixture.enqueue_request();
    let legacy_plaintext =
        serde_json::to_vec(&request.snapshot.to_persisted()).expect("serialize legacy payload");
    enqueuer
        .enqueue_cache_keepalive(request)
        .await
        .expect("enqueue durable keepalive");
    let legacy_payload = fixture.encrypt_generation_payload(1, &legacy_plaintext);
    fixture
        .replace_encrypted_payload(legacy_payload.clone())
        .await;
    let dispatch = fixture.dispatch(Arc::clone(&pusher));

    let first_outcome = dispatch
        .dispatch_cache_keepalive(fixture.pending_keepalive_job(1).await)
        .await
        .expect("dispatch legacy cache keepalive job");

    assert!(matches!(first_outcome, JobOutcome::Done));
    let migrated = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load migrated session")
        .expect("migrated session exists");
    assert_eq!(migrated.generation, 2);
    assert_ne!(migrated.encrypted_payload, legacy_payload);

    let second_outcome = dispatch
        .dispatch_cache_keepalive(fixture.pending_keepalive_job(2).await)
        .await
        .expect("dispatch migrated cache keepalive job");

    assert!(matches!(second_outcome, JobOutcome::Done));
    let rescheduled = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load rescheduled migrated session")
        .expect("rescheduled migrated session exists");
    assert_eq!(rescheduled.generation, 3);
    assert_eq!(rescheduled.encrypted_payload, migrated.encrypted_payload);
}

#[tokio::test]
async fn raw_v2_json_cache_keepalive_payload_migrates_once_after_refresh()
-> Result<(), Box<dyn std::error::Error>> {
    assert_v2_json_cache_keepalive_payload_migrates_once_after_refresh(0).await
}

#[tokio::test]
async fn zstd_v2_json_cache_keepalive_payload_migrates_once_after_refresh()
-> Result<(), Box<dyn std::error::Error>> {
    assert_v2_json_cache_keepalive_payload_migrates_once_after_refresh(1).await
}

async fn assert_v2_json_cache_keepalive_payload_migrates_once_after_refresh(
    codec: u8,
) -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    let mut request = fixture.enqueue_request();
    request.params.max_refreshes = 4;
    request.config_snapshot.max_refreshes_per_session = 4;
    let expected_snapshot = request.snapshot.to_persisted();
    // The cached system replaces the uncached message with "." before persistence.
    // The legacy JSON envelope retains those trimmed body bytes and their key order.
    assert_eq!(
        expected_snapshot.body.as_slice(),
        br#"{"model":"claude-test","max_tokens":32,"stream":true,"system":[{"type":"text","text":"cached prompt","cache_control":{"type":"ephemeral"}}],"messages":[{"role":"user","content":"."}]}"#,
    );
    let expected_wire_body = br#"{"model":"claude-test","max_tokens":0,"system":[{"type":"text","text":"cached prompt","cache_control":{"type":"ephemeral"}}],"messages":[{"role":"user","content":"."}]}"#;
    enqueuer.enqueue_cache_keepalive(request).await?;
    let dispatch = fixture.dispatch(Arc::clone(&pusher));

    assert!(matches!(
        dispatch
            .dispatch_cache_keepalive(fixture.pending_keepalive_job(1).await)
            .await?,
        JobOutcome::Done
    ));
    let before_migration = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await?
        .ok_or("session is missing before migration")?;
    assert_eq!(before_migration.generation, 2);
    assert_eq!(before_migration.refresh_count, 1);
    let payload_generation = before_migration
        .generation
        .checked_sub(u64::from(before_migration.refresh_count))
        .ok_or("fixture payload generation underflow")?;
    assert_eq!(payload_generation, 1);

    let encoded = serde_json::to_vec(&expected_snapshot)?;
    let encoded_len = u64::try_from(encoded.len())?;
    let plaintext = match codec {
        0 => encoded,
        1 => zstd::bulk::compress(&encoded, 1)?,
        _ => return Err("fixture requires a pre-fix v2 JSON codec".into()),
    };
    // Fixture's AEAD field is private to support; reproduce its fixed test key
    // locally instead of adding a production or fixture visibility seam.
    let aead = cc_lb_aead::AeadService::from_master_key([9; 32]);
    let aad = format!(
        "cache_keepalive_snapshot:v2:principal:session-hash:{}:{payload_generation}:{codec}:{encoded_len}",
        fixture.upstream_id
    );
    let ciphertext = aead.encrypt(&plaintext, aad.as_bytes())?;
    let mut old_payload = b"CCLBCKA2".to_vec();
    old_payload.push(codec);
    old_payload.extend_from_slice(&payload_generation.to_be_bytes());
    old_payload.extend_from_slice(&encoded_len.to_be_bytes());
    old_payload.extend_from_slice(&ciphertext);
    fixture.replace_encrypted_payload(old_payload.clone()).await;

    assert!(matches!(
        dispatch
            .dispatch_cache_keepalive(
                fixture
                    .pending_keepalive_job(before_migration.generation)
                    .await,
            )
            .await?,
        JobOutcome::Done
    ));
    let migrated = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await?
        .ok_or("migrated session is missing")?;
    assert_eq!(migrated.generation, 3);
    assert_eq!(migrated.refresh_count, 2);
    assert_eq!(migrated.status, CacheKeepaliveSessionStatus::Active);
    assert_ne!(migrated.encrypted_payload, old_payload);
    assert_eq!(
        migrated.encrypted_payload.get(..8),
        Some(b"CCLBCKA2".as_slice())
    );
    assert!(matches!(
        migrated.encrypted_payload.get(8),
        Some(&2) | Some(&3)
    ));
    let decoded = crate::cache_keepalive_payload::decrypt_cache_keepalive_payload(
        &aead,
        "principal",
        "session-hash",
        fixture.upstream_id,
        migrated.generation,
        migrated.refresh_count,
        &migrated.encrypted_payload,
    )?;
    assert_eq!(decoded.snapshot, expected_snapshot);
    assert!(!decoded.needs_rewrite);

    assert!(matches!(
        dispatch
            .dispatch_cache_keepalive(fixture.pending_keepalive_job(migrated.generation).await)
            .await?,
        JobOutcome::Done
    ));
    let rescheduled = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await?
        .ok_or("rescheduled migrated session is missing")?;
    assert_eq!(rescheduled.generation, 4);
    assert_eq!(rescheduled.refresh_count, 3);
    assert_eq!(rescheduled.status, CacheKeepaliveSessionStatus::Active);
    assert_eq!(rescheduled.encrypted_payload, migrated.encrypted_payload);
    fixture.pending_keepalive_job(rescheduled.generation).await;

    let requests = fixture
        .http
        .requests
        .lock()
        .map_err(|_| "requests lock is poisoned")?
        .clone();
    assert_eq!(requests.len(), 3);
    for request in &requests {
        assert_eq!(
            request.url,
            "http://fake-upstream.local/v1/messages?beta=true"
        );
        assert_eq!(
            request.headers.get("anthropic-version"),
            Some(&::http::HeaderValue::from_static("2023-06-01"))
        );
        assert_eq!(
            request.headers.get("x-api-key"),
            Some(&::http::HeaderValue::from_static("sk-ant-rotated"))
        );
        assert_eq!(request.body.as_ref(), expected_wire_body.as_slice());
    }
    let first = requests.first().ok_or("initial renewal was not captured")?;
    for request in requests.iter().skip(1) {
        assert_eq!(request.headers, first.headers);
    }
    Ok(())
}

#[tokio::test]
async fn cache_keepalive_missing_accounting_key_terminalizes_without_dispatch() {
    let fixture = Fixture::new().await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue durable keepalive");
    let job = fixture.pending_keepalive_job(1).await;
    sqlx::query(
        "UPDATE cache_keepalive_sessions SET accounting_key_id = ? WHERE session_key_hash = ?",
    )
    .bind("missing-accounting-key")
    .bind("session-hash")
    .execute(fixture.storage.pool())
    .await
    .expect("set missing accounting key");
    let dispatch = fixture.dispatch(pusher);

    let outcome = dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect("dispatch cache keepalive job");

    assert!(matches!(outcome, JobOutcome::Done));
    let record = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load session")
        .expect("session exists");
    assert_eq!(record.status, CacheKeepaliveSessionStatus::Terminal);
    assert_eq!(record.enqueue_state, CacheKeepaliveEnqueueState::Pending);
    assert!(record.running_since_unix_secs.is_none());
    assert!(
        record
            .error
            .as_deref()
            .is_some_and(|error| error.contains("accounting key is unavailable"))
    );
    assert_eq!(
        record.terminal_reason,
        Some(CacheKeepaliveTerminalReason::DispatchError)
    );
    assert!(
        fixture
            .http
            .requests
            .lock()
            .expect("requests lock")
            .is_empty()
    );
    assert!(
        fixture
            .signer_calls
            .lock()
            .expect("signer calls lock")
            .is_empty()
    );
}

#[tokio::test]
async fn cache_keepalive_accounting_key_uses_real_reserve_before_dispatch() {
    let fixture = Fixture::new().await;
    let key_id = create_accounting_key(&fixture, LimitKind::Requests, 0).await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    let mut request = fixture.enqueue_request();
    request.accounting_key_id = Some(key_id);
    enqueuer
        .enqueue_cache_keepalive(request)
        .await
        .expect("enqueue durable keepalive");
    let job = fixture.pending_keepalive_job(1).await;
    let dispatch = fixture.dispatch(pusher);

    let outcome = dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect("dispatch cache keepalive job");

    assert!(matches!(outcome, JobOutcome::Done));
    let record = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load session")
        .expect("session exists");
    assert_eq!(record.status, CacheKeepaliveSessionStatus::Terminal);
    assert_eq!(record.enqueue_state, CacheKeepaliveEnqueueState::Pending);
    assert!(record.running_since_unix_secs.is_none());
    assert!(
        record
            .error
            .as_deref()
            .is_some_and(|error| error.contains("Requests")),
        "unexpected reserve error: {:?}",
        record.error
    );
    assert_eq!(
        record.terminal_reason,
        Some(CacheKeepaliveTerminalReason::DispatchError)
    );
    assert!(
        fixture
            .http
            .requests
            .lock()
            .expect("requests lock")
            .is_empty()
    );
    assert!(
        fixture
            .signer_calls
            .lock()
            .expect("signer calls lock")
            .is_empty()
    );
}

#[tokio::test]
async fn cache_keepalive_redelivered_job_dispatches_once() {
    let fixture = Fixture::new().await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue durable keepalive");
    let job = fixture.pending_keepalive_job(1).await;
    let dispatch = fixture.dispatch(pusher);

    let first = dispatch
        .dispatch_cache_keepalive(job.clone())
        .await
        .expect("dispatch first delivery");
    let redelivery = dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect("dispatch redelivery");

    assert!(matches!(first, JobOutcome::Done));
    assert!(matches!(redelivery, JobOutcome::Noop));
    assert_eq!(
        fixture.http.requests.lock().expect("requests lock").len(),
        1
    );
    assert_eq!(
        fixture
            .signer_calls
            .lock()
            .expect("signer calls lock")
            .len(),
        1
    );
}

#[tokio::test]
async fn cache_keepalive_running_turn_does_not_redispatch() {
    let fixture = Fixture::new().await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue durable keepalive");
    let job = fixture.pending_keepalive_job(1).await;
    sqlx::query(
        "UPDATE cache_keepalive_sessions SET enqueue_state = 'running', running_since_unix_secs = 1 WHERE session_key_hash = ?",
    )
    .bind("session-hash")
    .execute(fixture.storage.pool())
    .await
    .expect("mark turn running");
    let dispatch = fixture.dispatch(pusher);

    let outcome = dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect("dispatch running turn");

    assert!(matches!(outcome, JobOutcome::Noop));
    assert!(
        fixture
            .http
            .requests
            .lock()
            .expect("requests lock")
            .is_empty()
    );
    assert!(
        fixture
            .signer_calls
            .lock()
            .expect("signer calls lock")
            .is_empty()
    );
}

#[tokio::test]
async fn hit_reschedule_enqueue_failure_terminalizes_new_generation() {
    let fixture = Fixture::new().await;
    let enqueuer = fixture.enqueuer(Arc::new(fixture.backend.backend.clone()));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue durable keepalive");
    let first_job = fixture.pending_keepalive_job(1).await;
    let dispatch = fixture.dispatch(Arc::new(FailingPusher));

    let result = dispatch.dispatch_cache_keepalive(first_job).await;

    assert!(result.is_err());
    let record = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load session")
        .expect("session exists");
    assert_eq!(record.generation, 2);
    assert_eq!(record.status, CacheKeepaliveSessionStatus::Terminal);
    assert_eq!(record.enqueue_state, CacheKeepaliveEnqueueState::Pending);
    assert!(record.running_since_unix_secs.is_none());
    assert!(
        record
            .error
            .as_deref()
            .is_some_and(|error| error.contains("forced reschedule enqueue failure")),
        "unexpected reschedule error: {:?}",
        record.error
    );
    assert_eq!(
        record.terminal_reason,
        Some(CacheKeepaliveTerminalReason::DispatchError)
    );
}

#[tokio::test]
async fn cache_keepalive_job_terminalizes_on_decrypt_failure() {
    let fixture = Fixture::new().await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue durable keepalive");
    let job = fixture.pending_keepalive_job(1).await;
    fixture.replace_encrypted_payload(vec![0; 32]).await;
    let dispatch = fixture.dispatch(pusher);

    let outcome = dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect("dispatch cache keepalive job");

    assert!(matches!(outcome, JobOutcome::Done));
    let record = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load session")
        .expect("session exists");
    assert_eq!(record.status, CacheKeepaliveSessionStatus::Terminal);
    assert_eq!(record.enqueue_state, CacheKeepaliveEnqueueState::Pending);
    assert!(record.running_since_unix_secs.is_none());
    assert!(
        record
            .error
            .as_deref()
            .is_some_and(|error| error.contains("payload"))
    );
    assert_eq!(
        record.terminal_reason,
        Some(CacheKeepaliveTerminalReason::DecryptFailed)
    );
    let requests = fixture.http.requests.lock().expect("requests lock").clone();
    assert!(requests.is_empty());
}

#[tokio::test]
async fn cache_keepalive_job_terminalizes_on_deserialization_failure() {
    let fixture = Fixture::new().await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue durable keepalive");
    let job = fixture.pending_keepalive_job(1).await;
    let encrypted = fixture.encrypt_generation_payload(1, br#"{}"#);
    fixture.replace_encrypted_payload(encrypted).await;
    let dispatch = fixture.dispatch(pusher);

    let outcome = dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect("dispatch cache keepalive job");

    assert!(matches!(outcome, JobOutcome::Done));
    let record = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load session")
        .expect("session exists");
    assert_eq!(record.status, CacheKeepaliveSessionStatus::Terminal);
    assert_eq!(record.enqueue_state, CacheKeepaliveEnqueueState::Pending);
    assert!(record.running_since_unix_secs.is_none());
    assert!(
        record
            .error
            .as_deref()
            .is_some_and(|error| !error.is_empty()),
        "unexpected deserialization error: {:?}",
        record.error
    );
    assert_eq!(
        record.terminal_reason,
        Some(CacheKeepaliveTerminalReason::DecryptFailed)
    );
    let requests = fixture.http.requests.lock().expect("requests lock").clone();
    assert!(requests.is_empty());
}

#[tokio::test]
async fn cache_keepalive_miss_terminalizes_session() {
    let fixture = Fixture::new().await;
    fixture.http.return_cache_miss();
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue durable keepalive");
    let job = fixture.pending_keepalive_job(1).await;
    let dispatch = fixture.dispatch(pusher);

    let outcome = dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect("dispatch cache keepalive job");

    assert!(matches!(outcome, JobOutcome::Done));
    let record = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load session")
        .expect("session exists");
    assert_eq!(record.status, CacheKeepaliveSessionStatus::Terminal);
    assert_eq!(record.enqueue_state, CacheKeepaliveEnqueueState::Pending);
    assert!(record.running_since_unix_secs.is_none());
    assert!(record.error.is_none());
    assert_eq!(
        record.terminal_reason,
        Some(CacheKeepaliveTerminalReason::CacheMiss)
    );
}

#[tokio::test]
async fn cache_keepalive_unsupported_provider_terminalizes_session() {
    let fixture = Fixture::new_with_upstream_kind(UpstreamKind::AnthropicApiKey).await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue durable keepalive");
    let job = fixture.pending_keepalive_job(1).await;
    let dispatch = fixture.dispatch(pusher);

    let outcome = dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect("dispatch cache keepalive job");

    assert!(matches!(outcome, JobOutcome::Done));
    let record = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load session")
        .expect("session exists");
    assert_eq!(record.status, CacheKeepaliveSessionStatus::Terminal);
    assert_eq!(record.enqueue_state, CacheKeepaliveEnqueueState::Pending);
    assert!(record.running_since_unix_secs.is_none());
    assert!(
        record
            .error
            .as_deref()
            .is_some_and(|error| error.contains("AnthropicApiKey"))
    );
    assert_eq!(
        record.terminal_reason,
        Some(CacheKeepaliveTerminalReason::UnsupportedProvider)
    );
    let requests = fixture.http.requests.lock().expect("requests lock").clone();
    assert!(requests.is_empty());
}

#[tokio::test]
async fn cache_keepalive_dispatch_error_terminalizes_session() {
    let fixture = Fixture::new().await;
    fixture.http.return_status(
        StatusCode::INTERNAL_SERVER_ERROR,
        serde_json::json!({"error":"boom"}),
    );
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue durable keepalive");
    let job = fixture.pending_keepalive_job(1).await;
    let dispatch = fixture.dispatch(pusher);

    let outcome = dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect("dispatch cache keepalive job");

    assert!(matches!(outcome, JobOutcome::Done));
    let record = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load session")
        .expect("session exists");
    assert_eq!(record.status, CacheKeepaliveSessionStatus::Terminal);
    assert_eq!(record.enqueue_state, CacheKeepaliveEnqueueState::Pending);
    assert!(record.running_since_unix_secs.is_none());
    assert!(
        record
            .error
            .as_deref()
            .is_some_and(|error| error.contains("500"))
    );
    assert_eq!(
        record.terminal_reason,
        Some(CacheKeepaliveTerminalReason::DispatchError)
    );
}
#[tokio::test]
async fn cache_keepalive_dispatch_error_persists_message_and_logs_warning() {
    let fixture = Fixture::new().await;
    fixture.http.return_status(
        StatusCode::BAD_REQUEST,
        serde_json::json!({
            "type": "error",
            "error": {
                "type": "invalid_request_error",
                "message": "thinking disabled does not accept display"
            }
        }),
    );
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue durable keepalive");
    let job = fixture.pending_keepalive_job(1).await;
    let capture = CacheKeepaliveWarnCapture::default();
    let subscriber = tracing_subscriber::registry().with(capture.clone());

    let outcome = fixture
        .dispatch(pusher)
        .dispatch_cache_keepalive(job)
        .with_subscriber(subscriber)
        .await
        .expect("dispatch cache keepalive job");

    assert!(matches!(outcome, JobOutcome::Done));
    let record = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load session")
        .expect("session exists");
    assert_eq!(record.status, CacheKeepaliveSessionStatus::Terminal);
    assert_eq!(record.enqueue_state, CacheKeepaliveEnqueueState::Pending);
    assert!(record.running_since_unix_secs.is_none());
    let expected_error = "status=400 Bad Request type=invalid_request_error";
    assert!(
        record.error.as_deref().is_some_and(|error| {
            error.contains(expected_error)
                && !error.contains("thinking disabled does not accept display")
        }),
        "unexpected persisted error={:?}",
        record.error
    );
    assert_eq!(
        record.terminal_reason,
        Some(CacheKeepaliveTerminalReason::DispatchError)
    );
    let events = capture.events.lock().expect("warning capture lock").clone();
    assert!(events.iter().any(|event| {
        event.contains("session_key_hash=session-hash")
            && event.contains("generation=1")
            && event.contains("terminal_reason=dispatch_error")
            && event.contains(expected_error)
            && !event.contains("thinking disabled does not accept display")
    }));
}

#[tokio::test]
async fn cache_keepalive_hit_terminalizes_when_max_refreshes_reached() {
    let fixture = Fixture::new().await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue durable keepalive");
    let mut job = fixture.pending_keepalive_job(1).await;
    job.max_refreshes = 1;
    let dispatch = fixture.dispatch(pusher);

    let outcome = dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect("dispatch cache keepalive job");

    assert!(matches!(outcome, JobOutcome::Done));
    let record = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load session")
        .expect("session exists");
    assert_eq!(record.generation, 2);
    assert_eq!(record.refresh_count, 1);
    assert_eq!(record.status, CacheKeepaliveSessionStatus::Terminal);
    assert_eq!(record.enqueue_state, CacheKeepaliveEnqueueState::Pending);
    assert!(record.running_since_unix_secs.is_none());
    assert!(record.error.is_none());
    assert_eq!(
        record.terminal_reason,
        Some(CacheKeepaliveTerminalReason::MaxRefreshes)
    );
    let requests = fixture.http.requests.lock().expect("requests lock").clone();
    assert_eq!(requests.len(), 1);
}

#[derive(Default)]
struct FourHourDispatchProbe(std::sync::atomic::AtomicUsize);

#[async_trait]
impl KeepaliveDispatcher for FourHourDispatchProbe {
    async fn dispatch(
        &self,
        _snapshot: &RequestSnapshot,
        _context: KeepaliveDispatchContext,
    ) -> DispatchOutcome {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        DispatchOutcome::Error("four-hour guard unexpectedly dispatched".to_owned())
    }
}

#[tokio::test]
async fn cache_keepalive_four_hour_budget_survives_in_request_rollout_fence() {
    let fixture = Fixture::new().await;
    assert_four_hour_budget_survives_request_fence(&fixture, fixture.storage.clone()).await;
}

async fn assert_four_hour_budget_survives_request_fence(
    fixture: &Fixture,
    storage: Arc<dyn Storage>,
) {
    const BUDGET_SECS: u64 = 4 * 60 * 60;
    const MAX_REFRESHES: u32 = 1_000;
    let key = "four-hour-rollout";
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer_with_storage(storage.clone(), pusher.clone());
    let mut request = fixture.enqueue_request();
    request.session_key_hash = key.to_owned();
    request.cache_anchor_age = Duration::from_secs(30);
    request.params.max_total_duration_secs = BUDGET_SECS;
    request.params.max_refreshes = MAX_REFRESHES;
    request.config_snapshot.max_total_duration_secs = BUDGET_SECS;
    request.config_snapshot.max_refreshes_per_session = MAX_REFRESHES;
    enqueuer
        .enqueue_cache_keepalive(request.clone())
        .await
        .expect("seed old cycle");
    let ticket = enqueuer
        .observe_session_generation(key)
        .await
        .expect("observe owner");
    enqueuer
        .cancel_cache_keepalive(cc_lb_engine::cache_keepalive::CacheKeepaliveCancelRequest {
            session_key_hash: key.to_owned(),
            reason: cc_lb_engine::cache_keepalive::CancelReason::NewRequest,
            expected_generation: ticket,
            cache_anchor_age: Duration::ZERO,
        })
        .await
        .expect("install request marker");
    let marker = storage
        .get_cache_keepalive_session(key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(marker.status, CacheKeepaliveSessionStatus::Terminal);
    assert_eq!(
        marker.first_scheduled_at_unix_secs,
        marker.running_since_unix_secs.unwrap()
    );
    let probe = Arc::new(FourHourDispatchProbe::default());
    let mut dispatch = fixture.dispatch(pusher);
    dispatch.storage = storage.clone();
    dispatch.keepalive_dispatcher = probe.clone();
    let job_for = |record: &cc_lb_storage_api::CacheKeepaliveSessionRecord| {
        cc_lb_scheduler::jobs::cache_keepalive::CacheKeepaliveJob {
            session_key_hash: record.session_key_hash.clone(),
            generation: record.generation,
            principal_id: record.principal_id.clone(),
            upstream_id: record.upstream_id,
            ttl: record.ttl,
            cache_anchor_at_unix_secs: record.cache_anchor_at_unix_secs,
            expires_at_unix_secs: record.expires_at_unix_secs,
            refresh_delay_secs: 270,
            max_refreshes: MAX_REFRESHES,
            max_total_duration_secs: BUDGET_SECS,
            traceparent: None,
        }
    };
    assert!(matches!(
        dispatch
            .dispatch_cache_keepalive(job_for(&marker))
            .await
            .unwrap(),
        JobOutcome::Noop
    ));
    request.expected_generation = ticket;
    request.cycle_id = Uuid::new_v4();
    request.cache_anchor_age = Duration::ZERO;
    enqueuer
        .enqueue_cache_keepalive(request)
        .await
        .expect("reactivate with real anchor");
    let mut record = storage
        .get_cache_keepalive_session(key)
        .await
        .unwrap()
        .unwrap();
    let real_anchor = record.cache_anchor_at_unix_secs;
    assert_eq!(record.first_scheduled_at_unix_secs, real_anchor);
    for offset in (270..BUDGET_SECS).step_by(270) {
        let hit_at = real_anchor + offset;
        record = storage
            .reschedule_after_cache_hit(&cc_lb_storage_api::CacheKeepaliveHitRefreshRequest {
                session_key_hash: key.to_owned(),
                generation: record.generation,
                cache_anchor_at_unix_secs: hit_at,
                run_at_unix_secs: hit_at + 270,
                expires_at_unix_secs: hit_at + record.ttl.as_secs(),
                encrypted_payload: None,
                now_unix_secs: hit_at,
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(record.first_scheduled_at_unix_secs, real_anchor);
    }
    let deadline = real_anchor + BUDGET_SECS;
    assert!(
        record.expires_at_unix_secs > deadline,
        "isolate duration, not TTL expiry"
    );
    dispatch.clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(deadline));
    assert!(matches!(
        dispatch
            .dispatch_cache_keepalive(job_for(&record))
            .await
            .unwrap(),
        JobOutcome::Done
    ));
    let terminal = storage
        .get_cache_keepalive_session(key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        terminal.terminal_reason,
        Some(CacheKeepaliveTerminalReason::MaxDuration)
    );
    assert_eq!(terminal.first_scheduled_at_unix_secs, real_anchor);
    assert_eq!(probe.0.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[tokio::test]
async fn cache_keepalive_hit_terminalizes_when_max_duration_reached() {
    let fixture = Fixture::new().await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue durable keepalive");
    let mut job = fixture.pending_keepalive_job(1).await;
    job.max_total_duration_secs = 0;
    let dispatch = fixture.dispatch(pusher);

    let outcome = dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect("dispatch cache keepalive job");

    assert!(matches!(outcome, JobOutcome::Done));
    let record = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load session")
        .expect("session exists");
    assert_eq!(record.generation, 1);
    assert_eq!(record.status, CacheKeepaliveSessionStatus::Terminal);
    assert_eq!(record.enqueue_state, CacheKeepaliveEnqueueState::Pending);
    assert!(record.running_since_unix_secs.is_none());
    assert!(record.error.is_none());
    assert_eq!(
        record.terminal_reason,
        Some(CacheKeepaliveTerminalReason::MaxDuration)
    );
    let requests = fixture.http.requests.lock().expect("requests lock").clone();
    assert_eq!(requests.len(), 0);
}

#[tokio::test]
async fn cache_keepalive_durable_cancel_makes_queued_old_generation_noop() {
    let fixture = Fixture::new().await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue durable keepalive");
    let queued_job = fixture.pending_keepalive_job(1).await;
    enqueuer
        .cancel_cache_keepalive(cc_lb_engine::cache_keepalive::CacheKeepaliveCancelRequest {
            session_key_hash: "session-hash".to_owned(),
            reason: cc_lb_engine::cache_keepalive::CancelReason::UserTurnDetected,
            expected_generation: None,
            cache_anchor_age: Duration::ZERO,
        })
        .await
        .expect("cancel durable keepalive");
    let dispatch = fixture.dispatch(pusher);

    let outcome = dispatch
        .dispatch_cache_keepalive(queued_job)
        .await
        .expect("dispatch terminalized keepalive job");

    assert!(matches!(outcome, JobOutcome::Noop));
    let requests = fixture.http.requests.lock().expect("requests lock").clone();
    assert!(requests.is_empty());
}

#[tokio::test]
async fn cache_keepalive_dispatch_authorization_rejects_cancelled_claim_qa14() {
    let fixture = Fixture::new().await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue durable keepalive");
    let job = fixture.pending_keepalive_job(1).await;
    assert!(
        fixture
            .storage
            .claim_cache_keepalive_turn("session-hash", 1, 2)
            .await
            .expect("claim keepalive")
    );
    enqueuer
        .cancel_cache_keepalive(cc_lb_engine::cache_keepalive::CacheKeepaliveCancelRequest {
            session_key_hash: "session-hash".to_owned(),
            reason: cc_lb_engine::cache_keepalive::CancelReason::UserTurnDetected,
            expected_generation: None,
            cache_anchor_age: Duration::ZERO,
        })
        .await
        .expect("cancel claimed keepalive");
    assert!(
        !CacheKeepaliveSessionStore::authorize_cache_keepalive_dispatch(
            fixture.storage.as_ref(),
            "session-hash",
            1,
        )
        .await
        .expect("authorize cancelled keepalive"),
        "cancellation committed before authorization must prevent dispatch"
    );

    let dispatch = fixture.dispatch(pusher);
    assert!(matches!(
        dispatch
            .dispatch_cache_keepalive(job)
            .await
            .expect("dispatch cancelled keepalive"),
        JobOutcome::Noop
    ));
    assert!(
        fixture
            .http
            .requests
            .lock()
            .expect("requests lock")
            .is_empty()
    );
    let turns: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM cache_keepalive_turns WHERE session_key_hash = ?")
            .bind("session-hash")
            .fetch_one(fixture.storage.pool())
            .await
            .expect("count turns");
    assert_eq!(turns, 0);
}

#[tokio::test]
async fn cache_keepalive_new_real_request_makes_queued_old_generation_noop() {
    let fixture = Fixture::new().await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue initial durable keepalive");
    let queued_old_job = fixture.pending_keepalive_job(1).await;
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("replace durable keepalive from new real request");
    fixture.pending_keepalive_job(2).await;
    let dispatch = fixture.dispatch(pusher);

    let outcome = dispatch
        .dispatch_cache_keepalive(queued_old_job)
        .await
        .expect("dispatch stale keepalive job");

    assert!(matches!(outcome, JobOutcome::Noop));
    let record = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load session")
        .expect("session exists");
    assert_eq!(record.generation, 2);
    assert_eq!(record.status, CacheKeepaliveSessionStatus::Active);
    assert_eq!(record.refresh_count, 0);
    let requests = fixture.http.requests.lock().expect("requests lock").clone();
    assert!(requests.is_empty());
}

#[tokio::test]
async fn cache_keepalive_expired_session_terminalizes_before_dispatch() {
    let fixture = Fixture::new().await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue durable keepalive");
    let job = fixture.pending_keepalive_job(1).await;
    fixture.expire_session().await;
    let dispatch = fixture.dispatch(pusher);

    let outcome = dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect("dispatch cache keepalive job");

    assert!(matches!(outcome, JobOutcome::Done));
    let record = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load session")
        .expect("session exists");
    assert_eq!(record.status, CacheKeepaliveSessionStatus::Terminal);
    assert_eq!(record.enqueue_state, CacheKeepaliveEnqueueState::Pending);
    assert!(record.running_since_unix_secs.is_none());
    assert!(record.error.is_none());
    assert_eq!(
        record.terminal_reason,
        Some(CacheKeepaliveTerminalReason::Expired)
    );
    let requests = fixture.http.requests.lock().expect("requests lock").clone();
    assert!(requests.is_empty());
}

#[tokio::test]
async fn cache_keepalive_revoked_principal_terminalizes_before_dispatch() {
    let fixture = Fixture::new().await;
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
    enqueuer
        .enqueue_cache_keepalive(fixture.enqueue_request())
        .await
        .expect("enqueue durable keepalive");
    let job = fixture.pending_keepalive_job(1).await;
    fixture.revoke_principal();
    let dispatch = fixture.dispatch(pusher);

    let outcome = dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect("dispatch cache keepalive job");

    assert!(matches!(outcome, JobOutcome::Done));
    let record = fixture
        .storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load session")
        .expect("session exists");
    assert_eq!(record.status, CacheKeepaliveSessionStatus::Terminal);
    assert_eq!(record.enqueue_state, CacheKeepaliveEnqueueState::Pending);
    assert!(record.running_since_unix_secs.is_none());
    assert!(record.error.is_none());
    assert_eq!(
        record.terminal_reason,
        Some(CacheKeepaliveTerminalReason::Cancelled)
    );
    let requests = fixture.http.requests.lock().expect("requests lock").clone();
    assert!(requests.is_empty());
}

#[tokio::test]
async fn worker_dispatches_published_job_before_producer_marks_enqueued() {
    use std::panic::AssertUnwindSafe;

    use cc_lb_config::SchedulerConfig;
    use cc_lb_scheduler::worker::{
        AdaptiveDispatchFn, AdaptiveJob, Filter, SchedulerCtx, SchedulerPushTask, TaskStatus,
    };
    use futures_util::FutureExt as _;
    use tokio::sync::{Notify, mpsc};

    struct HoldAfterRealPush {
        backend: crate::scheduler_factory::SchedulerBackend,
        published: Arc<Notify>,
        resume: Arc<Notify>,
    }

    #[async_trait]
    impl CacheKeepaliveTaskPusher for HoldAfterRealPush {
        async fn push_cache_keepalive_task(
            &self,
            task: SchedulerPushTask<AdaptiveJob>,
        ) -> SchedulerResult<()> {
            self.backend.push_keepalive_task(task).await?;
            self.published.notify_one();
            self.resume.notified().await;
            Ok(())
        }
    }

    let fixture = Fixture::new().await;
    fixture.http.return_cache_hit_usage(0, 0, 10);
    let published = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let marked = Arc::new(Notify::new());
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(HoldAfterRealPush {
        backend: fixture.backend.backend.clone(),
        published: Arc::clone(&published),
        resume: Arc::clone(&resume),
    });
    let enqueuer = fixture.enqueuer(pusher);
    let dispatch = fixture.dispatch(Arc::new(fixture.backend.backend.clone()));
    let mut request = fixture.enqueue_request();
    request.params.delay = Duration::from_secs(1);
    request.params.max_refreshes = 1;
    let cancel = CancellationToken::new();
    let mut handles = Vec::new();

    let result = AssertUnwindSafe(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            let producer = async {
                let result = enqueuer.enqueue_cache_keepalive(request).await;
                marked.notify_one();
                result
            };
            let observer = async {
                published.notified().await;
                let before = fixture
                    .storage
                    .get_cache_keepalive_session("session-hash")
                    .await
                    .expect("read committed pending session")
                    .expect("published session exists");
                assert_eq!(before.status, CacheKeepaliveSessionStatus::Active);
                assert_eq!(before.enqueue_state, CacheKeepaliveEnqueueState::Pending);
                assert!(!before.encrypted_payload.is_empty());
                let tasks = fixture
                    .backend
                    .backend
                    .list_keepalive_tasks(&Filter {
                        status: Some(TaskStatus::Pending),
                        page: 1,
                        page_size: Some(10),
                    })
                    .await
                    .expect("read real queue publication");
                assert_eq!(tasks.len(), 1);
                assert_eq!(
                    tasks[0].idempotency_key.as_deref(),
                    Some(before.current_job_key.as_str())
                );
                assert_eq!(tasks[0].run_at_unix_secs, before.run_at_unix_secs);
                let expected_job = fixture.pending_keepalive_job(before.generation).await;
                assert_eq!(expected_job.session_key_hash, before.session_key_hash);
                assert_eq!(expected_job.generation, before.generation);
                assert_eq!(expected_job.refresh_delay_secs, 1);
                assert_eq!(expected_job.max_refreshes, 1);

                let (outcome_tx, mut outcome_rx) = mpsc::unbounded_channel();
                let cron_dispatch = dispatch.clone().cron_dispatch();
                let adaptive_dispatch: AdaptiveDispatchFn = Arc::new(move |job| {
                    let dispatch = dispatch.clone();
                    let outcome_tx = outcome_tx.clone();
                    Box::pin(async move {
                        let observed_job = match &job {
                            AdaptiveJob::CacheKeepalive(job) => Some(job.clone()),
                            _ => None,
                        };
                        let dispatched_at = cc_lb_clock::unix_secs(SystemTime::now());
                        let result = dispatch.dispatch_entity(job).await;
                        if let (Some(job), Ok(outcome)) = (observed_job, &result) {
                            let _ = outcome_tx.send((job, outcome.clone(), dispatched_at));
                        }
                        result
                    })
                });
                handles = fixture
                    .backend
                    .backend
                    .spawn(
                        SchedulerCtx::new(
                            SchedulerConfig::default(),
                            adaptive_dispatch,
                            cron_dispatch,
                            Arc::new(SystemClock),
                        ),
                        cancel.clone(),
                    )
                    .await
                    .expect("spawn actual SQLite scheduler consumers");
                let (job, outcome, dispatched_at) = outcome_rx
                    .recv()
                    .await
                    .expect("actual worker reports its dispatcher result");
                assert_eq!(job, expected_job);
                assert!(
                    before.run_at_unix_secs <= dispatched_at,
                    "worker waited until due"
                );
                assert!(
                    dispatched_at < before.expires_at_unix_secs,
                    "session was live"
                );
                assert_eq!(outcome, JobOutcome::Done);
                assert_eq!(
                    fixture.http.requests.lock().expect("requests lock").len(),
                    1
                );

                let done = loop {
                    let tasks = fixture
                        .backend
                        .backend
                        .list_keepalive_tasks(&Filter {
                            status: Some(TaskStatus::Done),
                            page: 1,
                            page_size: Some(10),
                        })
                        .await
                        .expect("observe actual queue acknowledgment");
                    if let Some(task) = tasks.into_iter().find(|task| {
                        task.idempotency_key.as_deref() == Some(before.current_job_key.as_str())
                    }) {
                        break task;
                    }
                    tokio::task::yield_now().await;
                };
                let actual_job = match done.args {
                    AdaptiveJob::CacheKeepalive(actual) => actual,
                    other => panic!("unexpected acknowledged job: {other:?}"),
                };
                assert_eq!(actual_job, expected_job);
                let terminal = fixture
                    .storage
                    .get_cache_keepalive_session("session-hash")
                    .await
                    .expect("read terminal session before producer resumes")
                    .expect("terminal session exists");
                assert_eq!(terminal.status, CacheKeepaliveSessionStatus::Terminal);
                assert_eq!(
                    terminal.terminal_reason,
                    Some(CacheKeepaliveTerminalReason::MaxRefreshes)
                );
                assert_eq!(terminal.enqueue_state, CacheKeepaliveEnqueueState::Pending);
                assert_eq!(terminal.generation, before.generation + 1);
                assert_eq!(terminal.refresh_count, 1);

                resume.notify_one();
                marked.notified().await;
                let after = fixture
                    .storage
                    .get_cache_keepalive_session("session-hash")
                    .await
                    .expect("read session after producer resumes")
                    .expect("session remains");
                assert_eq!(after.status, CacheKeepaliveSessionStatus::Terminal);
                assert_eq!(after.enqueue_state, CacheKeepaliveEnqueueState::Pending);
                assert_eq!(
                    after.terminal_reason,
                    Some(CacheKeepaliveTerminalReason::MaxRefreshes)
                );
                // The final paid hit advances the fence before the producer
                // resumes; its stale pending-only mark must change nothing.
                assert_eq!(after, terminal);
                assert_eq!(
                    fixture.http.requests.lock().expect("requests lock").len(),
                    1
                );
                let pending = fixture
                    .backend
                    .backend
                    .list_keepalive_tasks(&Filter {
                        status: Some(TaskStatus::Pending),
                        page: 1,
                        page_size: Some(10),
                    })
                    .await
                    .expect("read pending jobs after actual ACK");
                assert!(pending.is_empty(), "no queued retry remains after ACK");
            };
            let (enqueue_result, ()) = tokio::join!(producer, observer);
            enqueue_result.expect("producer completes after worker terminalization");
        })
        .await
        .expect("real worker completes the controlled schedule within ten seconds");
    })
    .catch_unwind()
    .await;

    cancel.cancel();
    let mut shutdown_failed = false;
    for mut handle in handles {
        match tokio::time::timeout(Duration::from_secs(5), &mut handle).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => shutdown_failed = true,
            Err(_) => {
                handle.abort();
                let _ = handle.await;
                shutdown_failed = true;
            }
        }
    }
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
    assert!(
        !shutdown_failed,
        "all owned scheduler workers must join cleanly"
    );
}

#[cfg(feature = "storage-postgres")]
#[tokio::test]
async fn postgres_idle_keepalive_worker_renews_session_before_expiry() {
    use std::panic::AssertUnwindSafe;

    use cc_lb_config::SchedulerConfig;
    use cc_lb_engine::cache_keepalive::ScheduleParams;
    use cc_lb_scheduler::worker::{AdaptiveDispatchFn, CronDispatchFn, PostgresSchedulerBackend};
    use futures_util::FutureExt as _;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

    let Ok(database_url) = std::env::var("DATABASE_URL") else {
        eprintln!("SKIP: DATABASE_URL not set; skipping postgres keepalive QA-09");
        return;
    };
    let options: PgConnectOptions = database_url.parse().expect("parse postgres test URL");
    let admin_pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(options.clone())
        .await
        .expect("connect postgres admin");
    let database_name = format!("cclb_keepalive_qa09_{}", Uuid::new_v4().simple());
    if let Ok(template) = std::env::var("CC_LB_PG_SCHED_TEMPLATE")
        && !template.trim().is_empty()
    {
        const TEMPLATE_CLONE_LOCK: i64 = 0x4343_4C42_5047_544D;
        let mut conn = admin_pool.acquire().await.expect("acquire postgres admin");
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(TEMPLATE_CLONE_LOCK)
            .execute(&mut *conn)
            .await
            .expect("lock postgres template clone");
        let created = sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE DATABASE \"{database_name}\" TEMPLATE \"{template}\" STRATEGY = WAL_LOG"
        )))
        .execute(&mut *conn)
        .await;
        let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(TEMPLATE_CLONE_LOCK)
            .execute(&mut *conn)
            .await;
        created.expect("create isolated keepalive database from template");
    } else {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE DATABASE \"{database_name}\""
        )))
        .execute(&admin_pool)
        .await
        .expect("create isolated keepalive database");
    }
    let pg_pool = PgPoolOptions::new()
        .max_connections(16)
        .acquire_timeout(Duration::from_secs(5))
        .connect_lazy_with(options.clone().database(&database_name));
    let cancel = CancellationToken::new();
    let mut handles = Vec::new();

    // Catch assertions as well as timeouts so the isolated database is dropped on failure.
    let result = AssertUnwindSafe(async {
        apalis_postgres::PostgresStorage::setup(&pg_pool)
            .await
            .expect("setup postgres scheduler");
        cc_lb_scheduler::migrations::apply_post_setup_migrations(&pg_pool)
            .await
            .expect("apply postgres scheduler migrations");
        let worker_pool = PgPoolOptions::new()
            .min_connections(6)
            .max_connections(6)
            .acquire_timeout(Duration::from_millis(250))
            .connect_lazy_with(options.database(&database_name));
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut warm = Vec::with_capacity(6);
            while warm.len() < 6 {
                if let Ok(conn) = worker_pool.acquire().await {
                    warm.push(conn);
                }
            }
            drop(warm);
        })
        .await
        .expect("pre-warm worker pool connections");
        let pg_backend =
            SchedulerBackend::Postgres(PostgresSchedulerBackend::new(worker_pool.clone()));
        let push_backend =
            SchedulerBackend::Postgres(PostgresSchedulerBackend::new(pg_pool.clone()));
        let mut fixture = Fixture::new().await;
        fixture.backend.backend = push_backend.clone();
        fixture.http.return_cache_hit_usage(100, 0, 10);
        let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(push_backend);
        let enqueuer = fixture.enqueuer(Arc::clone(&pusher));
        let dispatch = fixture.dispatch(pusher);
        let adaptive_dispatch: AdaptiveDispatchFn = Arc::new(move |job| {
            let dispatch = dispatch.clone();
            Box::pin(async move {
                match job {
                    AdaptiveJob::CacheKeepalive(job) => {
                        dispatch.dispatch_cache_keepalive(job).await
                    }
                    _ => Ok(JobOutcome::Noop),
                }
            })
        });
        let cron_dispatch: CronDispatchFn = Arc::new(|_| Box::pin(async { Ok(JobOutcome::Noop) }));
        handles = pg_backend
            .spawn(
                SchedulerCtx::new(
                    SchedulerConfig::default(),
                    adaptive_dispatch,
                    cron_dispatch,
                    Arc::new(SystemClock),
                ),
                cancel.clone(),
            )
            .await
            .expect("spawn postgres scheduler");

        let listener_pids = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let worker_types: i64 =
                    sqlx::query_scalar("SELECT COUNT(DISTINCT worker_type) FROM apalis.workers")
                        .fetch_one(&pg_pool)
                        .await
                        .expect("check worker registration");
                let listener_pids: Vec<i32> = sqlx::query_scalar(
                    "SELECT pid FROM pg_stat_activity
                     WHERE datname = current_database()
                       AND pid <> pg_backend_pid()
                       AND state = 'idle'
                       AND query ILIKE 'LISTEN %'",
                )
                .fetch_all(&pg_pool)
                .await
                .expect("find postgres scheduler listeners");
                // All three consumers share a single PostgresInsertFanout listener.
                if worker_types >= 3 && listener_pids.len() == 1 {
                    break listener_pids;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("keepalive worker and postgres listeners register");
        let (pre_held_tx, pre_held_rx) = tokio::sync::oneshot::channel();
        let grab_pool = worker_pool.clone();
        let grabber = tokio::spawn(async move {
            let mut pre_held_tx = Some(pre_held_tx);
            let mut held = Vec::with_capacity(6);
            while held.len() < 6 {
                if let Ok(conn) = grab_pool.acquire().await {
                    held.push(conn);
                    if held.len() >= 5
                        && let Some(tx) = pre_held_tx.take()
                    {
                        let _ = tx.send(());
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(350)).await;
            drop(held);
        });
        tokio::time::timeout(Duration::from_secs(10), pre_held_rx)
            .await
            .expect("timed out acquiring non-LISTEN worker_pool slots")
            .expect("pre_held channel closed");
        let _ = listener_pids;
        let terminated: Vec<bool> = sqlx::query_scalar(
            "SELECT pg_terminate_backend(pid)
             FROM pg_stat_activity
             WHERE datname = current_database()
               AND pid <> pg_backend_pid()
               AND query ILIKE 'LISTEN %'",
        )
        .fetch_all(&pg_pool)
        .await
        .expect("terminate postgres scheduler listeners");
        assert!(
            terminated.len() == 1 && terminated.iter().all(|t| *t),
            "shared postgres scheduler listener must terminate"
        );
        tokio::time::timeout(Duration::from_secs(10), grabber)
            .await
            .expect("timed out waiting for worker_pool grabber")
            .expect("join pool saturation task");
        tokio::time::sleep(Duration::from_millis(300)).await;

        let mut request = fixture.enqueue_request();
        request.params = ScheduleParams {
            delay: Duration::from_secs(2),
            max_refreshes: 3,
            max_total_duration_secs: Duration::from_secs(600).as_secs(),
        };
        enqueuer
            .enqueue_cache_keepalive(request)
            .await
            .expect("enqueue postgres keepalive");
        let record = fixture
            .storage
            .get_cache_keepalive_session("session-hash")
            .await
            .expect("load scheduled keepalive")
            .expect("scheduled keepalive exists");
        let expires_at_unix_secs = record.run_at_unix_secs + 4;
        let updated = sqlx::query(
            "UPDATE cache_keepalive_sessions SET expires_at = ?1 WHERE session_key_hash = ?2",
        )
        .bind(i64::try_from(expires_at_unix_secs).expect("test expiry fits i64"))
        .bind("session-hash")
        .execute(fixture.storage.pool())
        .await
        .expect("shorten keepalive session expiry");
        assert_eq!(updated.rows_affected(), 1);
        let updated = sqlx::query(
            "UPDATE apalis.jobs
             SET job = convert_to(
                 jsonb_set(
                     convert_from(job, 'UTF8')::jsonb,
                     '{payload,expires_at_unix_secs}',
                     to_jsonb($1::bigint)
                 )::text, 'UTF8'
             )
             WHERE job_type = 'cache_keepalive' AND idempotency_key = $2
               AND status = 'Pending'",
        )
        .bind(i64::try_from(expires_at_unix_secs).expect("test expiry fits i64"))
        .bind(format!(
            "cache_keepalive:session-hash:{}",
            record.generation
        ))
        .execute(&pg_pool)
        .await
        .expect("shorten queued keepalive payload expiry");
        assert_eq!(updated.rows_affected(), 1);

        // QA-09: an idle worker must renew before the four-second expiry margin,
        // even after losing LISTEN notifications.
        let record = tokio::time::timeout(Duration::from_secs(7), async {
            loop {
                let record = fixture
                    .storage
                    .get_cache_keepalive_session("session-hash")
                    .await
                    .expect("load keepalive renewal")
                    .expect("keepalive session exists");
                if record.refresh_count == 1 {
                    break record;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("postgres idle keepalive renews within seven seconds");
        (record, Arc::clone(&fixture.http))
    })
    .catch_unwind()
    .await;

    cancel.cancel();
    for mut handle in handles {
        if tokio::time::timeout(Duration::from_secs(5), &mut handle)
            .await
            .is_err()
        {
            handle.abort();
            let _ = handle.await;
        }
    }
    pg_pool.close().await;
    let dropped = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE \"{database_name}\" WITH (FORCE)"
    )))
    .execute(&admin_pool)
    .await;
    admin_pool.close().await;
    dropped.expect("drop isolated keepalive database");
    let (record, http) = match result {
        Ok(result) => result,
        Err(panic) => std::panic::resume_unwind(panic),
    };
    assert_eq!(record.status, CacheKeepaliveSessionStatus::Active);
    assert_eq!(record.terminal_reason, None);
    assert_ne!(
        record.terminal_reason,
        Some(CacheKeepaliveTerminalReason::Expired)
    );
    assert_eq!(record.refresh_count, 1);
    assert_eq!(http.requests.lock().expect("requests lock").len(), 1);
}

#[tokio::test]
async fn keepalive_scheduled_deadline_and_refresh_caps_prevent_http_dispatch() {
    let fixture = Fixture::new().await;
    assert_keepalive_dispatch_caps(&fixture, fixture.storage.clone()).await;
}

async fn assert_keepalive_dispatch_caps(fixture: &Fixture, storage: Arc<dyn Storage>) {
    for (deadline_offset, max_refreshes, expected_calls, reason) in [
        (0, 12, 0, CacheKeepaliveTerminalReason::MaxDuration),
        (-1, 12, 0, CacheKeepaliveTerminalReason::MaxDuration),
        (1, 12, 1, CacheKeepaliveTerminalReason::MaxDuration),
        (1, 0, 0, CacheKeepaliveTerminalReason::MaxRefreshes),
    ] {
        fixture.http.requests.lock().expect("requests").clear();
        let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
        let mut request = fixture.enqueue_request();
        request.cycle_id = Uuid::new_v4();
        request.params.delay = Duration::from_secs(120);
        fixture
            .enqueuer_with_storage(storage.clone(), Arc::clone(&pusher))
            .enqueue_cache_keepalive(request)
            .await
            .expect("enqueue");
        let record = storage
            .get_cache_keepalive_session("session-hash")
            .await
            .expect("load")
            .expect("session");
        let mut job = fixture.pending_keepalive_job(1).await;
        job.max_total_duration_secs = record
            .run_at_unix_secs
            .saturating_sub(record.first_scheduled_at_unix_secs)
            .saturating_add_signed(deadline_offset);
        job.max_refreshes = max_refreshes;
        let mut dispatch = fixture.dispatch(pusher);
        dispatch.storage = storage.clone();
        dispatch
            .dispatch_cache_keepalive(job)
            .await
            .expect("dispatch");
        assert_eq!(
            fixture.http.requests.lock().expect("requests").len(),
            expected_calls
        );
        let terminal = storage
            .get_cache_keepalive_session("session-hash")
            .await
            .expect("load")
            .expect("session");
        assert_eq!(terminal.terminal_reason, Some(reason));
        storage
            .purge_cache_keepalive_expired(i64::MAX as u64)
            .await
            .expect("purge terminal");
    }
}

#[tokio::test]
async fn recreated_keepalive_cycle_retains_every_paid_turn_event_and_evidence() {
    let fixture = Fixture::new().await;
    assert_recreated_keepalive_cycle(&fixture, fixture.storage.clone()).await;
}

async fn assert_recreated_keepalive_cycle(fixture: &Fixture, storage: Arc<dyn Storage>) {
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let enqueuer = fixture.enqueuer_with_storage(storage.clone(), Arc::clone(&pusher));
    let mut dispatch = fixture.dispatch(Arc::clone(&pusher));
    dispatch.storage = storage.clone();
    let mut sources = Vec::new();
    for index in 1..=2 {
        let mut request = fixture.enqueue_request();
        request.cycle_id = Uuid::from_u128(index);
        request.params.max_refreshes = 1;
        enqueuer
            .enqueue_cache_keepalive(request)
            .await
            .expect("enqueue");
        let job = fixture.pending_keepalive_job(1).await;
        assert_eq!(job.generation, 1, "recreated row restarts its generation");
        dispatch.dispatch_cache_keepalive(job).await.expect("renew");
        let mut rows: Vec<String> = storage
            .list_cache_keepalive_turns("principal", "session-hash")
            .await
            .expect("turns")
            .into_iter()
            .map(|row| row.source_ref_id)
            .collect();
        rows.sort();
        assert_eq!(rows.len(), index as usize, "no paid turn may be discarded");
        sources = rows;
        assert_eq!(
            storage
                .purge_cache_keepalive_expired(i64::MAX as u64)
                .await
                .expect("expire row but retain history"),
            1
        );
    }
    // Renewal dispatch awaits its atomic event/turn commit. Verify durable
    // identity independently of the PostgreSQL live cursor.
    for source in &sources {
        let event = storage
            .get_request_event(&format!("renewal:{source}"))
            .await
            .expect("read committed renewal event")
            .expect("every paid renewal must commit its request event");
        assert_eq!(event.source_ref_id.as_deref(), Some(source.as_str()));
    }
    // A commit (and a Final bus update) does not advance the
    // PostgreSQL live cursor while other writers are open. Use the storage's
    // existing visibility barrier before checking cursor consumers.
    let cursor = storage
        .request_event_stable_seq_ceiling(Duration::from_secs(30))
        .await
        .expect("committed renewals must become safe for cursor reads");
    let mut events: Vec<String> = storage
        .query_request_events_between_cursors(
            0,
            cursor,
            100,
            &cc_lb_storage_api::RequestEventStreamFilters::default(),
        )
        .await
        .expect("events")
        .into_iter()
        .map(|(_, event)| event.source_ref_id.expect("renewal source"))
        .collect();
    events.sort();
    assert_eq!(
        events, sources,
        "committed event identities were verified by point reads; tail cursor={cursor}"
    );
    let mut refs: Vec<String> = storage
        .list_cache_keepalive_evidence_for_activity(
            "principal",
            &[Uuid::from_u128(1), Uuid::from_u128(2)],
            &sources,
            0,
            i64::MAX as u64,
        )
        .await
        .expect("evidence")
        .into_iter()
        .filter(|row| row.evidence_kind == "renewal")
        .map(|row| row.event_ref.expect("renewal source"))
        .collect();
    refs.sort();
    assert_eq!(refs, sources);
    assert_eq!(fixture.http.requests.lock().expect("requests").len(), 2);
}

#[tokio::test]
async fn partial_keepalive_preservation_stops_but_keeps_paid_usage() {
    let fixture = Fixture::new().await;
    assert_partial_keepalive_preservation(&fixture, fixture.storage.clone()).await;
}

async fn assert_partial_keepalive_preservation(fixture: &Fixture, storage: Arc<dyn Storage>) {
    let _catalog_guard = install_test_pricing().await;
    fixture.http.requests.lock().expect("requests").clear();
    fixture.http.return_status(
        StatusCode::OK,
        serde_json::json!({
            "usage": {"cache_read_input_tokens": 10, "cache_creation_input_tokens": 200_000,
                      "input_tokens": 1, "output_tokens": 0}
        }),
    );
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let mut request = fixture.enqueue_request();
    let cycle_id = Uuid::new_v4();
    request.cycle_id = cycle_id;
    let expected_bytes = request
        .snapshot
        .build_keepalive_body()
        .expect("renewal bytes");
    fixture
        .enqueuer_with_storage(storage.clone(), Arc::clone(&pusher))
        .enqueue_cache_keepalive(request)
        .await
        .expect("enqueue");
    let job = fixture.pending_keepalive_job(1).await;
    let mut dispatch = fixture.dispatch(pusher);
    dispatch.storage = storage.clone();
    dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect("dispatch");
    let terminal = storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load")
        .expect("session");
    assert_eq!(
        terminal.terminal_reason,
        Some(CacheKeepaliveTerminalReason::CacheMiss)
    );
    let turns = storage
        .list_cache_keepalive_turns("principal", "session-hash")
        .await
        .expect("paid turns");
    let turn = turns
        .iter()
        .find(|turn| turn.cycle_id == Some(cycle_id))
        .expect("paid turn");
    assert_eq!(
        (
            turn.hit_miss.as_str(),
            turn.cache_read_input_tokens,
            turn.cache_creation_input_tokens
        ),
        ("miss", 10, 200_000)
    );
    assert!(
        turn.cost_micros.is_some_and(|cost| cost > 0),
        "partial preservation spend is retained"
    );
    let requests = fixture.http.requests.lock().expect("requests");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].body, expected_bytes);
}

#[cfg(feature = "storage-postgres")]
#[tokio::test]
async fn postgres_recreated_keepalive_cycle_retains_every_paid_turn_event_and_evidence() {
    use cc_lb_storage_api::MetaStore;
    use futures_util::FutureExt as _;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
    let Ok(url) = std::env::var("CI_POSTGRES_URL") else {
        eprintln!("SKIP: CI_POSTGRES_URL not set");
        return;
    };
    let options: PgConnectOptions = url.parse().expect("postgres URL");
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(options.clone())
        .await
        .expect("admin pool");
    let schema = format!("ka_cycle_{}", Uuid::new_v4().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA \"{schema}\"")))
        .execute(&admin)
        .await
        .expect("isolated schema");
    let schema_for_pool = schema.clone();
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .after_connect(move |connection, _| {
            let sql = format!("SET search_path TO \"{schema_for_pool}\"");
            Box::pin(async move {
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .execute(connection)
                    .await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await
        .expect("test pool");
    let result = std::panic::AssertUnwindSafe(async {
        let storage = Arc::new(cc_lb_storage_postgres::PostgresStorage::new(
            pool.clone(),
            Arc::new(SystemClock),
        ));
        storage.initialize().await.expect("migrations");
        let fixture = Fixture::new().await;
        fixture.seed_keepalive_storage(storage.as_ref()).await;
        assert_recreated_keepalive_cycle(&fixture, storage.clone()).await;
        assert_keepalive_dispatch_caps(&fixture, storage.clone()).await;
        assert_partial_keepalive_preservation(&fixture, storage.clone()).await;
        assert_legacy_null_cycle_identity_upgrade(&fixture, storage.clone(), async {
            sqlx::query(
                "UPDATE cache_keepalive_sessions SET cycle_id = NULL WHERE session_key_hash = $1",
            )
            .bind("session-hash")
            .execute(&pool)
            .await
            .expect("legacy NULL cycle");
        })
        .await;
        assert_keepalive_terminal_cap_counts_all_dispatched_renewals(&fixture, storage.clone())
            .await;
        assert_four_hour_budget_survives_request_fence(&fixture, storage).await;
    })
    .catch_unwind()
    .await;
    pool.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP SCHEMA \"{schema}\" CASCADE"
    )))
    .execute(&admin)
    .await
    .expect("drop isolated schema");
    admin.close().await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[tokio::test]
async fn keepalive_signing_delay_rechecks_deadline_before_http_and_refunds_unsent_reservation() {
    use cc_lb_control::dynamic_view::DynamicViewBuilder;
    use cc_lb_engine::cache_keepalive::AnthropicKeepaliveDispatcher;
    use cc_lb_upstream::{
        RetryDecision, ShapedRequest, SignedRequest, Signer, SignerError, SignerFactory,
        SigningCapability, UpstreamError,
    };
    use tokio::sync::Notify;

    struct GatedSigner {
        entered: Arc<Notify>,
        release: Arc<Notify>,
    }
    impl cc_lb_engine::ApiKeyAwareSignerFactory for GatedSigner {
        fn with_router_choice(&self, _: String) -> Arc<dyn SignerFactory> {
            Arc::new(Self {
                entered: self.entered.clone(),
                release: self.release.clone(),
            })
        }
    }
    #[async_trait]
    impl SignerFactory for GatedSigner {
        async fn build(&self, _: &cc_lb_domain::Upstream) -> Result<Arc<dyn Signer>, SignerError> {
            Ok(Arc::new(Self {
                entered: self.entered.clone(),
                release: self.release.clone(),
            }))
        }
    }
    #[async_trait]
    impl Signer for GatedSigner {
        async fn sign(
            &self,
            shaped: ShapedRequest,
            capability: &mut SigningCapability,
        ) -> Result<SignedRequest, SignerError> {
            self.entered.notify_one();
            self.release.notified().await;
            Ok(SignedRequest::from_shaped(shaped, capability))
        }
        async fn on_unauthorized(&self, _: &UpstreamError) -> RetryDecision {
            RetryDecision::Fail
        }
    }

    for (signing_secs, expected_calls) in [(9, 1), (10, 0), (11, 0)] {
        for accounted in [false, true] {
            let fixture = Fixture::new().await;
            fixture.http.return_cache_hit_usage(100, 0, 10);
            let key_id = if accounted {
                Some(create_accounting_key(&fixture, LimitKind::InputTokens, 4_000).await)
            } else {
                None
            };
            let pusher: Arc<dyn CacheKeepaliveTaskPusher> =
                Arc::new(fixture.backend.backend.clone());
            let mut request = fixture.enqueue_request();
            request.accounting_key_id = key_id.clone();
            request.params.max_total_duration_secs = 10;
            fixture
                .enqueuer(pusher.clone())
                .enqueue_cache_keepalive(request)
                .await
                .expect("enqueue");
            let record = fixture
                .storage
                .get_cache_keepalive_session("session-hash")
                .await
                .expect("load")
                .expect("session");
            let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(
                record.first_scheduled_at_unix_secs,
            ));
            let entered = Arc::new(Notify::new());
            let release = Arc::new(Notify::new());
            let view = fixture.dynamic_view();
            view.store(
                DynamicViewBuilder::from_view(&view.load())
                    .signer_factory(Arc::new(GatedSigner {
                        entered: entered.clone(),
                        release: release.clone(),
                    }))
                    .build(),
            );
            let limit_engine =
                LimitEngine::new(Arc::new(KeyConcurrencyManager::new()), clock.clone());
            let dispatcher = Arc::new(AnthropicKeepaliveDispatcher::new(
                view.clone(),
                fixture.storage.clone(),
                fixture.http.clone(),
                clock.clone(),
            ));
            let mut dispatch = fixture.dispatch_with_limit_engine_and_keepalive_dispatcher(
                pusher,
                limit_engine.clone(),
                dispatcher,
            );
            dispatch.clock = clock.clone();
            let job = fixture.pending_keepalive_job(1).await;
            let pending = tokio::spawn(async move { dispatch.dispatch_cache_keepalive(job).await });
            tokio::time::timeout(Duration::from_secs(10), entered.notified())
                .await
                .expect("signer entered");
            clock.advance_secs(signing_secs);
            release.notify_one();
            let outcome = pending
                .await
                .expect("dispatch task")
                .expect("dispatch result");
            assert!(matches!(outcome, JobOutcome::Done));
            assert_eq!(
                fixture.http.requests.lock().expect("HTTP calls").len(),
                expected_calls,
                "signing={signing_secs}s, accounted={accounted}"
            );
            let terminal = fixture
                .storage
                .get_cache_keepalive_session("session-hash")
                .await
                .expect("load")
                .expect("session");
            assert_eq!(
                terminal.terminal_reason,
                Some(CacheKeepaliveTerminalReason::MaxDuration)
            );
            assert_eq!(request_event_count(&fixture).await, expected_calls as i64);
            let turns =
                cc_lb_storage_api::CacheKeepaliveSessionReadStore::list_cache_keepalive_turns(
                    fixture.storage.as_ref(),
                    "principal",
                    "session-hash",
                )
                .await
                .expect("turns");
            assert_eq!(turns.len(), expected_calls);
            if let Some(key_id) = key_id {
                let key = KeyStore::new(fixture.storage.clone())
                    .get("principal", &key_id)
                    .await
                    .expect("key lookup")
                    .expect("key");
                let remaining = if expected_calls == 0 { 4_000 } else { 3_900 };
                let current = view.load();
                let verifier = limit_engine
                    .reserve(
                        current.principal_view.as_ref(),
                        &key,
                        "principal",
                        "claude-test",
                        Some(0),
                        remaining,
                        None,
                    )
                    .expect("unsent renewal refunds fully; sent renewal settles actual usage");
                assert!(
                    limit_engine
                        .reserve(
                            current.principal_view.as_ref(),
                            &key,
                            "principal",
                            "claude-test",
                            Some(0),
                            1,
                            None
                        )
                        .is_err()
                );
                drop(verifier);
            }
        }
    }
}

#[tokio::test]
async fn keepalive_bulkhead_admission_rechecks_deadline_and_preserves_started_http_accounting() {
    use cc_lb_engine::cache_keepalive::AnthropicKeepaliveDispatcher;
    use cc_lb_engine::{
        BreakerRegistry, BreakerRuntimeConfig, BreakerState, CircuitBreakerDispatch,
    };
    use cc_lb_engine::{BulkheadDispatch, BulkheadRegistry, BulkheadRuntimeConfig};
    use tokio::sync::Notify;

    for (admission_secs, expected_calls, breaker_open) in
        [(9, 1, false), (10, 0, false), (11, 0, false), (9, 0, true)]
    {
        let fixture = Fixture::new().await;
        fixture.http.return_cache_hit_usage(100, 0, 10);
        let key_id = create_accounting_key(&fixture, LimitKind::InputTokens, 4_000).await;
        let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
        let mut request = fixture.enqueue_request();
        request.accounting_key_id = Some(key_id.clone());
        request.params.max_total_duration_secs = 10;
        fixture
            .enqueuer(pusher.clone())
            .enqueue_cache_keepalive(request)
            .await
            .expect("enqueue");
        let record = fixture
            .storage
            .get_cache_keepalive_session("session-hash")
            .await
            .expect("load")
            .expect("session");
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(
            record.first_scheduled_at_unix_secs,
        ));
        let registry = Arc::new(BulkheadRegistry::new());
        let breakers = Arc::new(BreakerRegistry::new());
        let config = BulkheadRuntimeConfig {
            max_conns_per_upstream: 1,
            semaphore_permits: 1,
            acquire_timeout: Duration::from_secs(10),
        };
        let upstream = "deadline-upstream";
        if breaker_open {
            let breaker_cfg = BreakerRuntimeConfig::default();
            let breaker = breakers.breaker(upstream, breaker_cfg, clock.clone());
            for _ in 0..breaker_cfg.failures_to_open {
                breaker
                    .permit()
                    .expect("closed breaker permit")
                    .record_failure();
            }
            assert_eq!(breaker.current_state(), BreakerState::Open);
        }
        let inner = Arc::new(CircuitBreakerDispatch::new(
            fixture.http.clone(),
            breakers.clone(),
            BreakerRuntimeConfig::default(),
            Arc::new(move |_| upstream.to_owned()),
            clock.clone(),
        ));
        let bulkhead = registry.bulkhead_with_dispatcher(upstream, config, inner);
        let occupied = bulkhead.acquire_owned().await.expect("saturate bulkhead");
        let entered = Arc::new(Notify::new());
        let entered_for_name = entered.clone();
        let http = Arc::new(BulkheadDispatch::with_dispatcher_factory(
            registry,
            config,
            Arc::new(move |_| {
                entered_for_name.notify_one();
                upstream.to_owned()
            }),
            Arc::new(|_| panic!("the saturated production bulkhead already exists")),
        ));
        let view = fixture.dynamic_view();
        let limit_engine = LimitEngine::new(Arc::new(KeyConcurrencyManager::new()), clock.clone());
        let dispatcher = Arc::new(AnthropicKeepaliveDispatcher::new(
            view.clone(),
            fixture.storage.clone(),
            http,
            clock.clone(),
        ));
        let mut dispatch = fixture.dispatch_with_limit_engine_and_keepalive_dispatcher(
            pusher,
            limit_engine.clone(),
            dispatcher,
        );
        dispatch.clock = clock.clone();
        // A request admitted before the deadline may complete after it. The
        // send gate must never turn that paid response into an unsent refund.
        let after_http_started = clock.clone();
        fixture
            .http
            .run_on_next_dispatch(Arc::new(move || after_http_started.advance_secs(20)));
        let job = fixture.pending_keepalive_job(1).await;
        let pending = tokio::spawn(async move { dispatch.dispatch_cache_keepalive(job).await });
        tokio::time::timeout(Duration::from_secs(10), entered.notified())
            .await
            .expect("entered bulkhead");
        assert_eq!(
            bulkhead.active(),
            1,
            "only the occupying request has capacity"
        );
        assert!(fixture.http.requests.lock().expect("HTTP calls").is_empty());
        clock.advance_secs(admission_secs);
        drop(occupied);
        assert!(matches!(
            pending
                .await
                .expect("dispatch task")
                .expect("dispatch result"),
            JobOutcome::Done
        ));
        assert_eq!(
            fixture.http.requests.lock().expect("HTTP calls").len(),
            expected_calls,
            "capacity acquired at {admission_secs}s"
        );
        assert_eq!(bulkhead.active(), 0, "admission permits are released");
        let terminal = fixture
            .storage
            .get_cache_keepalive_session("session-hash")
            .await
            .expect("load")
            .expect("session");
        let expected_reason = if breaker_open {
            CacheKeepaliveTerminalReason::DispatchError
        } else {
            CacheKeepaliveTerminalReason::MaxDuration
        };
        assert_eq!(terminal.terminal_reason, Some(expected_reason));
        assert_eq!(request_event_count(&fixture).await, expected_calls as i64);
        let turns = cc_lb_storage_api::CacheKeepaliveSessionReadStore::list_cache_keepalive_turns(
            fixture.storage.as_ref(),
            "principal",
            "session-hash",
        )
        .await
        .expect("turns");
        assert_eq!(turns.len(), expected_calls);
        if breaker_open {
            assert_eq!(
                breakers
                    .get(upstream)
                    .expect("open breaker retained")
                    .current_state(),
                BreakerState::Open
            );
        } else if expected_calls == 0 {
            assert!(
                breakers.get(upstream).is_none(),
                "unsent expiry must not trip the circuit breaker"
            );
        } else {
            assert_eq!(
                breakers
                    .get(upstream)
                    .expect("breaker is not bypassed")
                    .current_state(),
                BreakerState::Closed
            );
        }
        let key = KeyStore::new(fixture.storage.clone())
            .get("principal", &key_id)
            .await
            .expect("key lookup")
            .expect("key");
        let current = view.load();
        let remaining = if expected_calls == 0 { 4_000 } else { 3_900 };
        let verifier = limit_engine
            .reserve(
                current.principal_view.as_ref(),
                &key,
                "principal",
                "claude-test",
                Some(0),
                remaining,
                None,
            )
            .expect("unsent attempts refund; HTTP started before expiry settles actual usage");
        assert!(
            limit_engine
                .reserve(
                    current.principal_view.as_ref(),
                    &key,
                    "principal",
                    "claude-test",
                    Some(0),
                    1,
                    None
                )
                .is_err()
        );
        drop(verifier);
    }
}

#[tokio::test]
async fn legacy_null_cycle_renewal_identity_is_disjoint_from_retained_legacy_rows() {
    let fixture = Fixture::new().await;
    assert_legacy_null_cycle_identity_upgrade(&fixture, fixture.storage.clone(), async {
        sqlx::query(
            "UPDATE cache_keepalive_sessions SET cycle_id = NULL WHERE session_key_hash = ?",
        )
        .bind("session-hash")
        .execute(fixture.storage.pool())
        .await
        .expect("legacy NULL cycle");
    })
    .await;
}

async fn assert_legacy_null_cycle_identity_upgrade(
    fixture: &Fixture,
    storage: Arc<dyn Storage>,
    make_legacy_row: impl Future<Output = ()>,
) {
    use cc_lb_storage_api::{
        CacheKeepaliveDecisionRow, CacheKeepaliveTurnRow, CacheTtl, RequestEvent,
        RequestEventProjections,
    };

    storage
        .purge_cache_keepalive_expired(i64::MAX as u64)
        .await
        .expect("retire prior test sessions");
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let mut request = fixture.enqueue_request();
    request.params.max_refreshes = 1;
    fixture
        .enqueuer_with_storage(storage.clone(), pusher.clone())
        .enqueue_cache_keepalive(request)
        .await
        .expect("enqueue active session");
    make_legacy_row.await;
    let active = storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("load legacy session")
        .expect("active session");
    assert_eq!(active.cycle_id, None);
    assert_eq!(active.status, CacheKeepaliveSessionStatus::Active);
    let legacy_key = format!("session-hash:{}", Uuid::nil());
    let legacy_source = format!("{legacy_key}:{}", active.generation);
    let legacy_event_id = format!("renewal:{legacy_source}");
    let ts = active.created_at_unix_secs.saturating_sub(1);
    storage
        .append_request_event_with_projections(
            &RequestEvent {
                ts,
                ts_ms: Some(ts * 1_000),
                request_id: legacy_event_id.clone(),
                event_id: Some(legacy_event_id.clone()),
                source_kind: Some("renewal".to_owned()),
                source_ref_id: Some(legacy_source.clone()),
                principal_id: Some("principal".to_owned()),
                upstream_id: Some(fixture.upstream_id),
                model: Some("claude-test".to_owned()),
                status: 200,
                cache_read_input_tokens: Some(37),
                cost_usd_micros: Some(37),
                ..RequestEvent::default()
            },
            &RequestEventProjections {
                turn: Some(CacheKeepaliveTurnRow {
                    source_ref_id: legacy_source.clone(),
                    session_key_hash: legacy_key.clone(),
                    principal_id: "principal".to_owned(),
                    accounting_key_id: None,
                    upstream_id: fixture.upstream_id,
                    cycle_id: None,
                    model: "claude-test".to_owned(),
                    input_tokens: 0,
                    output_tokens: 0,
                    cache_creation_input_tokens: 0,
                    cache_creation_input_tokens_5m: 0,
                    cache_creation_input_tokens_1h: 0,
                    cache_read_input_tokens: 37,
                    cost_micros: Some(37),
                    hit_miss: "hit".to_owned(),
                    ts,
                }),
                decision: CacheKeepaliveDecisionRow {
                    source_ref_id: legacy_source.clone(),
                    principal_id: "principal".to_owned(),
                    session_key_hash: Some(legacy_key.clone()),
                    upstream_id: fixture.upstream_id,
                    decision: "reschedule".to_owned(),
                    reason: "legacy renewal".to_owned(),
                    error: None,
                    generation: active.generation,
                    ttl: CacheTtl::Ttl5m,
                    config_snapshot: None,
                    last_message_at_ms: ts * 1_000,
                    ts,
                },
                evidence: Vec::new(),
            },
        )
        .await
        .expect("retain pre-upgrade accounting");
    let old_turns = storage
        .list_cache_keepalive_turns("principal", &legacy_key)
        .await
        .expect("legacy turns");
    assert_eq!(old_turns.len(), 1);
    let before = storage
        .list_cache_keepalive_turns("principal", "session-hash")
        .await
        .expect("prior active turns")
        .len();
    let calls_before = fixture.http.requests.lock().expect("HTTP calls").len();
    fixture.http.return_cache_hit_usage(0, 0, 10);
    let job = fixture.pending_keepalive_job(active.generation).await;
    let mut dispatch = fixture.dispatch(pusher);
    dispatch.storage = storage.clone();
    dispatch
        .dispatch_cache_keepalive(job)
        .await
        .expect("renew upgraded session");
    assert_eq!(
        fixture.http.requests.lock().expect("HTTP calls").len(),
        calls_before + 1
    );
    let turns = storage
        .list_cache_keepalive_turns("principal", "session-hash")
        .await
        .expect("new turns");
    assert_eq!(
        turns.len(),
        before + 1,
        "legacy source identity must not discard a paid renewal"
    );
    let source = format!(
        "keepalive-v2:session-hash:{}:{}",
        Uuid::nil(),
        active.generation
    );
    let turn = turns
        .iter()
        .find(|turn| turn.source_ref_id == source)
        .expect("versioned renewal identity");
    assert_eq!(turn.cycle_id, None);
    assert_eq!(turn.cache_read_input_tokens, 10);
    let event = storage
        .get_request_event(&format!("renewal:{source}"))
        .await
        .expect("new request event")
        .expect("paid renewal event retained");
    assert_eq!(event.source_ref_id.as_deref(), Some(source.as_str()));
    assert_eq!(event.cache_read_input_tokens, Some(10));
    assert_eq!(
        storage
            .list_cache_keepalive_turns("principal", &legacy_key)
            .await
            .expect("retained legacy turns"),
        old_turns
    );
    let legacy_event = storage
        .get_request_event(&legacy_event_id)
        .await
        .expect("legacy event")
        .expect("retained legacy event");
    assert_eq!(
        legacy_event.source_ref_id.as_deref(),
        Some(legacy_source.as_str())
    );
    assert_eq!(legacy_event.cache_read_input_tokens, Some(37));
    assert_eq!(legacy_event.cost_usd_micros, Some(37));
}

#[tokio::test]
async fn cache_keepalive_terminal_cap_counts_all_dispatched_renewals() {
    let fixture = Fixture::new().await;
    assert_keepalive_terminal_cap_counts_all_dispatched_renewals(&fixture, fixture.storage.clone())
        .await;
}

async fn assert_keepalive_terminal_cap_counts_all_dispatched_renewals(
    fixture: &Fixture,
    storage: Arc<dyn Storage>,
) {
    storage
        .purge_cache_keepalive_expired(i64::MAX as u64)
        .await
        .expect("clear prior sessions");
    let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
    let mut request = fixture.enqueue_request();
    request.cycle_id = Uuid::new_v4();
    let cycle_id = request.cycle_id;
    request.params.max_refreshes = 3;
    request.params.max_total_duration_secs = 3_600;
    request.config_snapshot.max_refreshes_per_session = 3;
    request.config_snapshot.max_total_duration_secs = 3_600;
    fixture
        .enqueuer_with_storage(storage.clone(), pusher.clone())
        .enqueue_cache_keepalive(request)
        .await
        .expect("enqueue");
    let mut dispatch = fixture.dispatch(pusher);
    dispatch.storage = storage.clone();
    let calls_before = fixture.http.requests.lock().expect("HTTP requests").len();
    fixture.http.return_cache_hit_usage(0, 0, 10);
    for generation in 1..=3 {
        let mut job = fixture.pending_keepalive_job(generation).await;
        job.max_refreshes = 3;
        job.max_total_duration_secs = 3_600;
        assert!(matches!(
            dispatch
                .dispatch_cache_keepalive(job.clone())
                .await
                .expect("dispatch renewal"),
            JobOutcome::Done
        ));
        let record = storage
            .get_cache_keepalive_session("session-hash")
            .await
            .expect("load session")
            .expect("session");
        assert_eq!(
            record.refresh_count, generation as u32,
            "every dispatched renewal, including the terminal one, is counted"
        );
        if generation < 3 {
            assert_eq!(record.status, CacheKeepaliveSessionStatus::Active);
        } else {
            assert_eq!(record.status, CacheKeepaliveSessionStatus::Terminal);
            assert_eq!(
                record.terminal_reason,
                Some(CacheKeepaliveTerminalReason::MaxRefreshes)
            );
            assert!(matches!(
                dispatch
                    .dispatch_cache_keepalive(job)
                    .await
                    .expect("duplicate capped job"),
                JobOutcome::Noop
            ));
        }
    }
    assert_eq!(
        fixture.http.requests.lock().expect("HTTP requests").len() - calls_before,
        3
    );
    let turns = storage
        .list_cache_keepalive_turns("principal", "session-hash")
        .await
        .expect("turns");
    assert_eq!(
        turns
            .iter()
            .filter(|turn| turn.cycle_id == Some(cycle_id))
            .count(),
        3
    );
    let terminal = storage
        .get_cache_keepalive_session("session-hash")
        .await
        .expect("terminal record")
        .expect("session");
    assert_eq!(
        terminal.generation, 4,
        "generation fences the unscheduled terminal transition"
    );
    let item = storage
        .get_cache_keepalive_list_item("principal", "session-hash")
        .await
        .expect("detail item")
        .expect("session detail");
    assert_eq!(item.generation, 4);
    assert_eq!(item.refresh_count, Some(3));
    let sources = turns
        .iter()
        .map(|turn| turn.source_ref_id.clone())
        .collect::<Vec<_>>();
    let evidence = storage
        .list_cache_keepalive_evidence_for_activity(
            "principal",
            &[cycle_id],
            &sources,
            0,
            i64::MAX as u64,
        )
        .await
        .expect("renewal evidence");
    let final_source = format!("keepalive-v2:session-hash:{cycle_id}:3");
    let final_turn = turns
        .iter()
        .find(|turn| turn.source_ref_id == final_source)
        .expect("final dispatched turn uses generation 3");
    let final_evidence = evidence
        .iter()
        .find(|row| {
            row.evidence_kind == "renewal"
                && row.event_ref.as_deref() == Some(final_source.as_str())
        })
        .expect("final turn and evidence still join before terminal generation bump");
    assert_eq!(final_evidence.cycle_id, final_turn.cycle_id);
    let event = storage
        .get_request_event(&format!("renewal:{final_source}"))
        .await
        .expect("final request event")
        .expect("event");
    assert_eq!(event.source_ref_id.as_deref(), Some(final_source.as_str()));
    #[cfg(feature = "admin")]
    {
        let view = cc_lb_admin::cache_keepalive_view::derive_activity_view(
            cc_lb_admin::cache_keepalive_view::CacheKeepaliveActivitySource {
                item: &item,
                session: Some(&terminal),
                turns: &turns,
                evidence: &evidence,
                now_ms: terminal.updated_at_unix_secs.saturating_mul(1_000),
                horizon_start_ms: None,
            },
            cc_lb_pricing::global_catalog().as_ref(),
        );
        assert_eq!(
            view.state,
            cc_lb_admin::cache_keepalive_view::status::CacheKeepaliveViewState::Capped
        );
        assert_eq!(
            (view.generation, view.attempts, view.max_attempts),
            (4, Some(3), Some(3))
        );
        assert!(!view.is_active);
        assert!(view.next_renewal.is_none());
        assert_eq!(
            view.turns
                .iter()
                .filter(|turn| turn.cycle_id == Some(cycle_id))
                .count(),
            3
        );
    }
    assert_eq!(
        storage
            .recover_cache_keepalive_stale_running(
                terminal.updated_at_unix_secs.saturating_add(1),
                terminal.updated_at_unix_secs
            )
            .await
            .expect("terminal rows excluded from stale-running recovery"),
        0
    );
    assert_eq!(
        storage
            .purge_cache_keepalive_stale_pending(terminal.updated_at_unix_secs.saturating_add(1))
            .await
            .expect("terminal rows excluded from pending purge"),
        0
    );
    assert_eq!(
        storage
            .get_cache_keepalive_session("session-hash")
            .await
            .expect("retained terminal"),
        Some(terminal)
    );
}

#[tokio::test]
async fn usage_prune_schedules_continuation_when_compaction_hits_batch_cap() {
    use cc_lb_scheduler::jobs::usage_prune::UsagePruneJob;
    use cc_lb_scheduler::worker::SchedulerBackend;
    use cc_lb_storage_api::{
        ApiKeyUsage, ApiKeyUsageBucketDelta, ApiKeyUsageBucketKey, ApiKeyUsageBucketStore,
        ApiKeyUsageFlush, ApiKeyUsageFlushResult,
    };

    let fixture = Fixture::new().await;
    let dispatch = fixture.dispatch(Arc::new(FailingPusher));
    let writer_epoch = Uuid::now_v7();
    let now_secs = cc_lb_clock::unix_secs(cc_lb_clock::Clock::now(&SystemClock));
    fixture
        .storage
        .register_api_key_usage_writer(writer_epoch, now_secs + 60)
        .await
        .expect("register writer");

    let batch_size = LimitEngine::durable_usage_compaction_batch_size();
    let expired_bucket_start = now_secs
        .saturating_sub(LimitEngine::durable_usage_retention_secs())
        .saturating_sub(120);
    let deltas = (0..=batch_size)
        .map(|idx| ApiKeyUsageBucketDelta {
            key: ApiKeyUsageBucketKey {
                key_id: format!("prune-key-{idx}"),
                bucket_width_secs: 60,
                bucket_start_unix_secs: expired_bucket_start,
            },
            usage: ApiKeyUsage {
                requests: 1,
                input_tokens: 0,
                output_tokens: 0,
                cost_usd_micros: 0,
            },
        })
        .collect();
    assert_eq!(
        fixture
            .storage
            .flush_api_key_usage(&ApiKeyUsageFlush {
                writer_epoch,
                flush_id: Uuid::now_v7(),
                lease_until_unix_secs: now_secs + 60,
                deltas,
            })
            .await
            .expect("flush expired buckets"),
        ApiKeyUsageFlushResult::Applied
    );

    let outcome = dispatch
        .dispatch_singleton(CronJob::UsagePrune(UsagePruneJob::default()))
        .await
        .expect("usage_prune dispatch succeeds");
    assert_eq!(outcome, JobOutcome::Done);

    let queued_continuations: Vec<String> = match fixture.backend.backend {
        SchedulerBackend::Sqlite(ref sqlite) => sqlx::query_scalar(
            "SELECT idempotency_key FROM Jobs WHERE idempotency_key LIKE 'usage_prune_continuation:%'",
        )
        .fetch_all(sqlite.pool())
        .await
        .expect("query scheduled continuations"),
        #[cfg(feature = "storage-postgres")]
        SchedulerBackend::Postgres(_) => panic!("expected sqlite scheduler backend"),
    };
    assert_eq!(
        queued_continuations.len(),
        1,
        "saturated usage_prune run must enqueue exactly one continuation task"
    );
}

#[tokio::test]
async fn usage_prune_continuation_duplicate_idempotency_key_returns_done() {
    use cc_lb_scheduler::jobs::usage_prune::UsagePruneJob;
    use cc_lb_scheduler::worker::SchedulerPushTask;
    use cc_lb_storage_api::{
        ApiKeyUsage, ApiKeyUsageBucketDelta, ApiKeyUsageBucketKey, ApiKeyUsageBucketStore,
        ApiKeyUsageFlush, ApiKeyUsageFlushResult,
    };

    let fixture = Fixture::new().await;
    let dispatch = fixture.dispatch(Arc::new(FailingPusher));
    let writer_epoch = Uuid::now_v7();
    let now_secs = cc_lb_clock::unix_secs(cc_lb_clock::Clock::now(&SystemClock));
    fixture
        .storage
        .register_api_key_usage_writer(writer_epoch, now_secs + 60)
        .await
        .expect("register writer");

    let batch_size = LimitEngine::durable_usage_compaction_batch_size();
    let expired_bucket_start = now_secs
        .saturating_sub(LimitEngine::durable_usage_retention_secs())
        .saturating_sub(120);
    let deltas = (0..=batch_size)
        .map(|idx| ApiKeyUsageBucketDelta {
            key: ApiKeyUsageBucketKey {
                key_id: format!("dup-prune-key-{idx}"),
                bucket_width_secs: 60,
                bucket_start_unix_secs: expired_bucket_start,
            },
            usage: ApiKeyUsage {
                requests: 1,
                input_tokens: 0,
                output_tokens: 0,
                cost_usd_micros: 0,
            },
        })
        .collect();
    assert_eq!(
        fixture
            .storage
            .flush_api_key_usage(&ApiKeyUsageFlush {
                writer_epoch,
                flush_id: Uuid::now_v7(),
                lease_until_unix_secs: now_secs + 60,
                deltas,
            })
            .await
            .expect("flush expired buckets"),
        ApiKeyUsageFlushResult::Applied
    );

    // Pre-seed the continuation key across a multi-second window so a second
    // boundary between pre-seeding and dispatch still exercises Conflict(_).
    for offset in 4..=10 {
        let run_at = now_secs + offset;
        fixture
            .backend
            .backend
            .push_cron_task(SchedulerPushTask {
                args: CronJob::UsagePrune(UsagePruneJob {
                    traceparent: None,
                    api_key_usage_continuation: true,
                }),
                idempotency_key: Some(format!("usage_prune_continuation:{run_at}")),
                run_at_unix_secs: Some(run_at),
                max_attempts: Some(3),
            })
            .await
            .expect("pre-seed continuation task");
    }

    let outcome = dispatch
        .dispatch_singleton(CronJob::UsagePrune(UsagePruneJob::default()))
        .await
        .expect("duplicate continuation idempotency key must treat existing task as done");
    assert_eq!(outcome, JobOutcome::Done);
}

#[tokio::test]
async fn usage_prune_continuation_enqueue_failure_returns_retryable_error() {
    use cc_lb_scheduler::jobs::usage_prune::UsagePruneJob;
    use cc_lb_scheduler::retry::RetryErrorClassify;
    use cc_lb_scheduler::worker::SchedulerBackend;
    use cc_lb_storage_api::{
        ApiKeyUsage, ApiKeyUsageBucketDelta, ApiKeyUsageBucketKey, ApiKeyUsageBucketStore,
        ApiKeyUsageFlush, ApiKeyUsageFlushResult,
    };

    let fixture = Fixture::new().await;
    let dispatch = fixture.dispatch(Arc::new(FailingPusher));
    let writer_epoch = Uuid::now_v7();
    let now_secs = cc_lb_clock::unix_secs(cc_lb_clock::Clock::now(&SystemClock));
    fixture
        .storage
        .register_api_key_usage_writer(writer_epoch, now_secs + 60)
        .await
        .expect("register writer");

    let batch_size = LimitEngine::durable_usage_compaction_batch_size();
    let expired_bucket_start = now_secs
        .saturating_sub(LimitEngine::durable_usage_retention_secs())
        .saturating_sub(120);
    let deltas = (0..=batch_size)
        .map(|idx| ApiKeyUsageBucketDelta {
            key: ApiKeyUsageBucketKey {
                key_id: format!("fail-prune-key-{idx}"),
                bucket_width_secs: 60,
                bucket_start_unix_secs: expired_bucket_start,
            },
            usage: ApiKeyUsage {
                requests: 1,
                input_tokens: 0,
                output_tokens: 0,
                cost_usd_micros: 0,
            },
        })
        .collect();
    assert_eq!(
        fixture
            .storage
            .flush_api_key_usage(&ApiKeyUsageFlush {
                writer_epoch,
                flush_id: Uuid::now_v7(),
                lease_until_unix_secs: now_secs + 60,
                deltas,
            })
            .await
            .expect("flush expired buckets"),
        ApiKeyUsageFlushResult::Applied
    );

    match fixture.backend.backend {
        SchedulerBackend::Sqlite(ref sqlite) => {
            sqlx::query(
                "CREATE TRIGGER fail_usage_prune_continuation BEFORE INSERT ON Jobs \
                 WHEN NEW.idempotency_key LIKE 'usage_prune_continuation:%' \
                 BEGIN SELECT RAISE(ABORT, 'simulated scheduler write failure'); END;",
            )
            .execute(sqlite.pool())
            .await
            .expect("install sqlite trigger");
        }
        #[cfg(feature = "storage-postgres")]
        SchedulerBackend::Postgres(_) => panic!("expected sqlite scheduler backend"),
    }

    let err = dispatch
        .dispatch_singleton(CronJob::UsagePrune(UsagePruneJob::default()))
        .await
        .expect_err("enqueue write failure must surface to maintenance retry policy");
    assert!(
        !err.is_fatal_retry_error(),
        "continuation enqueue failure must remain retryable: {err:?}"
    );
}

#[tokio::test]
async fn openai_oauth_renewal_credits_headers_price_at_api_tier_across_all_surfaces() {
    use cc_lb_control::api_keys::limit_engine::RejectReason;
    use cc_lb_control::event_bus::RequestEventUpdate;
    use cc_lb_request_log::RequestFunding;

    let _catalog_guard = install_test_pricing().await;

    let mut credits_headers = ::http::HeaderMap::new();
    credits_headers.insert("x-codex-primary-window-minutes", "300".parse().unwrap());
    credits_headers.insert("x-codex-primary-used-percent", "100".parse().unwrap());
    credits_headers.insert("x-codex-secondary-window-minutes", "10080".parse().unwrap());
    credits_headers.insert("x-codex-secondary-used-percent", "50".parse().unwrap());
    credits_headers.insert("x-codex-credits-has-credits", "true".parse().unwrap());
    credits_headers.insert("x-codex-credits-balance", "5.00".parse().unwrap());

    let response_body = serde_json::json!({
        "id": "resp_renewal_credits",
        "service_tier": "ultrafast",
        "usage": {
            "input_tokens": 1000,
            "output_tokens": 500,
            "input_tokens_details": { "cached_tokens": 0 }
        }
    });

    for (headers, expected_funding, expected_total, expected_in, expected_out) in [
        (
            credits_headers,
            Some(RequestFunding::CreditsEstimated),
            45_000_i64,
            30_000_i64,
            15_000_i64,
        ),
        (
            ::http::HeaderMap::new(),
            None,
            90_000_i64,
            60_000_i64,
            30_000_i64,
        ),
    ] {
        let fixture = Fixture::new_with_upstream_kind(UpstreamKind::OpenaiOauth).await;
        enable_openai_responses_keepalive(&fixture);
        fixture
            .http
            .return_responses_sse_with_headers(response_body.clone(), headers);

        let cap_micros = 200_000_i64;
        let key_id = create_accounting_key(&fixture, LimitKind::CostUsd, cap_micros).await;
        let bus = fixture.event_bus();
        let pricing_rx = bus.attach_lifecycle_pricing(64);
        let assembler_rx = bus.attach_lifecycle_assembler(64);
        let mut lifecycle_rx = bus.subscribe_lifecycle();
        let mut updates_rx = bus.subscribe();
        let pricing = cc_lb_pricing::spawn_lifecycle_pricing_subscriber(
            pricing_rx,
            bus.clone() as Arc<dyn RequestEventBus>,
        );
        let assembler =
            cc_lb_event_pipeline::lifecycle_event_assembler::spawn_request_event_assembler(
                assembler_rx,
                fixture.storage.clone(),
                Some(bus.clone() as Arc<dyn RequestEventBus>),
                Arc::new(cc_lb_observability::NoopMetricsHook),
            );

        let limit_engine = LimitEngine::new(
            Arc::new(KeyConcurrencyManager::new()),
            Arc::new(SystemClock),
        );
        let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
        let mut request = fixture.enqueue_request();
        request.accounting_key_id = Some(key_id.clone());
        request.snapshot = RequestSnapshot::capture_openai(
            url::Url::parse("https://chatgpt.com/backend-api/codex/responses").expect("openai url"),
            ::http::Method::POST,
            ::http::HeaderMap::new(),
            bytes::Bytes::from_static(
                br#"{"model":"gpt-6.2-sol","input":"hi","max_output_tokens":32,"stream":true,"service_tier":"ultrafast"}"#,
            ),
            fixture.upstream_id,
            cc_lb_storage_api::CacheTtl::Ttl30m,
            524_288,
        )
        .expect("capture openai snapshot");
        fixture
            .enqueuer(pusher.clone())
            .enqueue_cache_keepalive(request)
            .await
            .expect("enqueue OpenaiOauth renewal");
        let job = fixture.pending_keepalive_job(1).await;
        let dispatch = fixture.dispatch_with_limit_engine(pusher, limit_engine.clone());
        assert!(matches!(
            dispatch
                .dispatch_cache_keepalive(job)
                .await
                .expect("dispatch OpenaiOauth renewal"),
            JobOutcome::Done
        ));

        let inline = stored_request_events(&fixture).await.remove(0);
        assert_eq!(inline.funding, expected_funding);
        assert_eq!(inline.cost_usd_micros, Some(expected_total));
        assert_eq!(inline.cost_input_micros, Some(expected_in));
        assert_eq!(inline.cost_output_micros, Some(expected_out));

        let turn_cost: (Option<i64>,) = sqlx::query_as(
            "SELECT CASE WHEN cost_known != 0 THEN cost_micros END FROM cache_keepalive_turns",
        )
        .fetch_one(fixture.storage.pool())
        .await
        .expect("read keepalive turn cost");
        assert_eq!(turn_cost.0, Some(expected_total));

        let key = KeyStore::new(fixture.storage.clone())
            .get("principal", &key_id)
            .await
            .expect("load accounting key")
            .expect("accounting key exists");
        let view = fixture.dynamic_view().load();
        let remaining = cap_micros - expected_total;
        assert!(
            matches!(
                limit_engine.reserve(
                    view.principal_view.as_ref(),
                    &key,
                    "principal",
                    "gpt-6.2-sol",
                    Some(0),
                    0,
                    Some(remaining + 1),
                ),
                Err(RejectReason::CostRateLimit)
            ),
            "expected remaining CostUsd headroom of {remaining}"
        );
        let _probe = limit_engine
            .reserve(
                view.principal_view.as_ref(),
                &key,
                "principal",
                "gpt-6.2-sol",
                Some(0),
                0,
                Some(remaining),
            )
            .expect("exact remaining CostUsd headroom should be admissible");

        pricing.shutdown().await;
        assembler.shutdown().await;

        let priced = std::iter::from_fn(|| lifecycle_rx.try_recv().ok()).find_map(|event| {
            if let LifecycleEvent::Priced { cost, .. } = event {
                Some(cost)
            } else {
                None
            }
        });
        assert_eq!(
            priced.expect("Priced event emitted").total_micros,
            Some(expected_total)
        );

        let finals = std::iter::from_fn(|| updates_rx.try_recv().ok())
            .filter_map(|update| {
                if let RequestEventUpdate::Final(final_) = update {
                    Some(final_.event)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(finals.len(), 1);
        assert_eq!(finals[0].funding, expected_funding);
        assert_eq!(finals[0].cost_usd_micros, Some(expected_total));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openai_oauth_renewal_exempts_272k_surcharge_while_api_key_applies_threshold() {
    use cc_lb_aead::{EncryptedOAuthTokens, GeminiOAuthProfile, OAuthTokenBundle};
    use cc_lb_control::api_keys::limit_engine::RejectReason;
    use cc_lb_control::event_bus::RequestEventUpdate;
    use cc_lb_pricing::{ThresholdBand, ThresholdRate};
    use cc_lb_storage_api::{
        UpstreamStore, UpstreamSubscriptionMetadataRecord, UpstreamSubscriptionMetadataStore,
        UpstreamUpdate,
    };
    use std::collections::{BTreeMap, HashMap};

    let _catalog_guard = install_custom_test_pricing(CatalogSnapshot {
        payload_hash: String::new(),
        fetched_at_ms: 0,
        models: HashMap::from([(
            "gpt-6.2-sol".to_owned(),
            Pricing {
                native: None,
                model: "gpt-6.2-sol".to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(2),
                output_per_million_usd: UsdPerMillion::from_whole_usd(10),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: None,
                by_tier: BTreeMap::new(),
            },
        )]),
        raw_json: Vec::new(),
        cache_creation_per_million_usd: HashMap::new(),
        cache_read_per_million_usd: HashMap::from([(
            "gpt-6.2-sol".to_owned(),
            UsdPerMillion::from_micros_usd(200_000),
        )]),
        cache_creation_per_million_usd_by_tier: HashMap::new(),
        cache_read_per_million_usd_by_tier: HashMap::new(),
        above_tokens_rates: HashMap::from([(
            "gpt-6.2-sol".to_owned(),
            BTreeMap::from([(
                272_000,
                ThresholdBand {
                    default: ThresholdRate {
                        input_per_million_usd: Some(UsdPerMillion::from_whole_usd(20)),
                        output_per_million_usd: Some(UsdPerMillion::from_whole_usd(20)),
                        cache_creation_per_million_usd: None,
                        cache_read_per_million_usd: Some(UsdPerMillion::from_whole_usd(2)),
                    },
                    by_tier: BTreeMap::new(),
                },
            )]),
        )]),
        openai_audio_rates: Default::default(),
        xai_model_metadata: HashMap::new(),
        status: CatalogStatus::Ok,
    })
    .await;

    const TEAM_JWT: &str = "header.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9hY2NvdW50X2lkIjoiYWNjdC10ZWFtIiwiY2hhdGdwdF9wbGFuX3R5cGUiOiJ0ZWFtIn19.signature";

    // Uncached 300k + cached 50k = 350k gross (>272k) + output 100k:
    // - OpenaiOauth (any plan, exempt): 300k*$2/M  + 100k*$10/M + 50k*$0.2/M = 1_610_000 micros
    // - OpenaiApiKey (>272k surcharge): 300k*$20/M + 100k*$20/M + 50k*$2/M   = 8_100_000 micros
    let response_body = serde_json::json!({
        "id": "resp_renewal_272k",
        "service_tier": "default",
        "usage": {
            "input_tokens": 350_000,
            "output_tokens": 100_000,
            "input_tokens_details": { "cached_tokens": 50_000 }
        }
    });
    let large_input = "x".repeat(1_200_000);
    let snapshot_body = bytes::Bytes::from(
        serde_json::to_vec(&serde_json::json!({
            "model": "gpt-6.2-sol",
            "input": large_input,
            "max_output_tokens": 32,
            "stream": true
        }))
        .unwrap(),
    );

    for (upstream_kind, cap_micros, expected_cost, expected_kind_label) in [
        (
            UpstreamKind::OpenaiOauth,
            2_500_000_i64,
            1_610_000_i64,
            "openai_oauth",
        ),
        (
            UpstreamKind::OpenaiApiKey,
            10_000_000_i64,
            8_100_000_i64,
            "openai_key",
        ),
    ] {
        let fixture = Fixture::new_with_upstream_kind(upstream_kind).await;
        enable_openai_responses_keepalive(&fixture);

        if upstream_kind == UpstreamKind::OpenaiOauth {
            let bundle = OAuthTokenBundle {
                access_token: TEAM_JWT.to_owned(),
                refresh_token: "refresh-token".to_owned(),
                expires_at_unix_secs: 2_000_000_000,
                issued_at_unix_secs: None,
                refresh_token_expires_at_unix_secs: None,
                account_id: Some("acct-team".to_owned()),
                project_id: None,
                oauth_profile: GeminiOAuthProfile::default(),
                scopes: Vec::new(),
                never_refresh: false,
                muse: None,
            };
            let encrypted = EncryptedOAuthTokens::encrypt(
                &fixture.aead,
                &bundle,
                fixture.upstream_id.as_bytes(),
            )
            .expect("encrypt oauth tokens");
            UpstreamStore::store_oauth_tokens(
                fixture.storage.as_ref(),
                fixture.upstream_id,
                1,
                encrypted,
                false,
            )
            .await
            .expect("store oauth tokens");
            UpstreamSubscriptionMetadataStore::put_upstream_subscription_metadata(
                fixture.storage.as_ref(),
                &UpstreamSubscriptionMetadataRecord {
                    upstream_id: fixture.upstream_id,
                    organization_uuid: None,
                    organization_role: None,
                    workspace_role: None,
                    observed_at_unix_millis: 1_700_000_000_000,
                    last_error: None,
                    raw_roles: None,
                    account_email: None,
                    raw_bootstrap: Some(
                        r#"{"oauth_account":{"account_id":"acct-team","plan":"team"}}"#.to_owned(),
                    ),
                },
            )
            .await
            .expect("store team metadata");
            fixture.http.return_responses_sse(response_body.clone());
        } else {
            let ciphertext = fixture
                .aead
                .encrypt(b"sk-openai-fixture", fixture.upstream_id.as_bytes())
                .expect("encrypt api key");
            UpstreamStore::update(
                fixture.storage.as_ref(),
                fixture.upstream_id,
                1,
                UpstreamUpdate {
                    api_key_ciphertext: Some(ciphertext),
                    ..UpstreamUpdate::default()
                },
            )
            .await
            .expect("store api key ciphertext");
            fixture
                .http
                .return_status(StatusCode::OK, response_body.clone());
        }

        let key_id = create_accounting_key(&fixture, LimitKind::CostUsd, cap_micros).await;
        let bus = fixture.event_bus();
        let pricing_rx = bus.attach_lifecycle_pricing(64);
        let assembler_rx = bus.attach_lifecycle_assembler(64);
        let mut lifecycle_rx = bus.subscribe_lifecycle();
        let mut updates_rx = bus.subscribe();
        let pricing = cc_lb_pricing::spawn_lifecycle_pricing_subscriber(
            pricing_rx,
            bus.clone() as Arc<dyn RequestEventBus>,
        );
        let assembler =
            cc_lb_event_pipeline::lifecycle_event_assembler::spawn_request_event_assembler(
                assembler_rx,
                fixture.storage.clone(),
                Some(bus.clone() as Arc<dyn RequestEventBus>),
                Arc::new(cc_lb_observability::NoopMetricsHook),
            );

        let limit_engine = LimitEngine::new(
            Arc::new(KeyConcurrencyManager::new()),
            Arc::new(SystemClock),
        );
        let pusher: Arc<dyn CacheKeepaliveTaskPusher> = Arc::new(fixture.backend.backend.clone());
        let mut request = fixture.enqueue_request();
        request.accounting_key_id = Some(key_id.clone());
        request.config_snapshot.snapshot_max_bytes = 2_000_000;
        let snapshot_url = if upstream_kind == UpstreamKind::OpenaiOauth {
            "https://chatgpt.com/backend-api/codex/responses"
        } else {
            "https://api.openai.com/v1/responses"
        };
        request.snapshot = RequestSnapshot::capture_openai(
            url::Url::parse(snapshot_url).expect("openai url"),
            ::http::Method::POST,
            ::http::HeaderMap::new(),
            snapshot_body.clone(),
            fixture.upstream_id,
            cc_lb_storage_api::CacheTtl::Ttl30m,
            2_000_000,
        )
        .expect("capture openai snapshot");
        fixture
            .enqueuer(pusher.clone())
            .enqueue_cache_keepalive(request)
            .await
            .expect("enqueue renewal");
        let job = fixture.pending_keepalive_job(1).await;
        let dispatch = fixture.dispatch_with_limit_engine_and_keepalive_dispatcher(
            pusher,
            limit_engine.clone(),
            fixture.default_keepalive_dispatcher(),
        );
        assert!(matches!(
            dispatch
                .dispatch_cache_keepalive(job)
                .await
                .expect("dispatch renewal"),
            JobOutcome::Done
        ));

        let inline = stored_request_events(&fixture).await.remove(0);
        assert_eq!(inline.cost_usd_micros, Some(expected_cost));

        let key = KeyStore::new(fixture.storage.clone())
            .get("principal", &key_id)
            .await
            .expect("load accounting key")
            .expect("accounting key exists");
        let view = fixture.dynamic_view().load();
        let remaining = cap_micros - expected_cost;
        assert!(matches!(
            limit_engine.reserve(
                view.principal_view.as_ref(),
                &key,
                "principal",
                "gpt-6.2-sol",
                Some(0),
                0,
                Some(remaining + 1),
            ),
            Err(RejectReason::CostRateLimit)
        ));
        let _probe = limit_engine
            .reserve(
                view.principal_view.as_ref(),
                &key,
                "principal",
                "gpt-6.2-sol",
                Some(0),
                0,
                Some(remaining),
            )
            .expect("remaining headroom reflects expected renewal cost");

        pricing.shutdown().await;
        assembler.shutdown().await;

        let route_kind = std::iter::from_fn(|| lifecycle_rx.try_recv().ok()).find_map(|event| {
            if let LifecycleEvent::RouteCompleted {
                result: Ok(info), ..
            } = event
            {
                info.upstream_kind
            } else {
                None
            }
        });
        assert_eq!(route_kind.as_deref(), Some(expected_kind_label));

        let finals = std::iter::from_fn(|| updates_rx.try_recv().ok())
            .filter_map(|update| {
                if let RequestEventUpdate::Final(final_) = update {
                    Some(final_.event)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(finals.len(), 1);
        assert_eq!(finals[0].cost_usd_micros, Some(expected_cost));
    }
}

#[tokio::test]
async fn price_catalog_dispatch_treats_oauth_only_and_untrusted_xai_upstreams_as_noop() {
    use cc_lb_scheduler::jobs::price_catalog::PriceCatalogRefreshJob;
    use cc_lb_scheduler::worker::CronJob;
    use cc_lb_storage_api::upstream::{UpstreamCreate, UpstreamKind};
    use cc_lb_storage_api::{PriceCatalogCache, UpstreamStore};
    use url::Url;

    let fixture = Fixture::new_with_upstream_kind(UpstreamKind::XaiOauth).await;
    // Also add an XaiApiKey upstream pointing at an untrusted host (`cli-chat-proxy.grok.com`).
    let untrusted_id = Uuid::new_v4();
    let encrypted = fixture
        .aead
        .encrypt(b"xai-untrusted-key", untrusted_id.as_bytes())
        .expect("encrypt key");
    UpstreamStore::create(
        fixture.storage.as_ref(),
        UpstreamCreate {
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            id: untrusted_id,
            name: "xai-cli-proxy-untrusted".to_owned(),
            kind: UpstreamKind::XaiApiKey,
            base_url: Some(Url::parse("https://cli-chat-proxy.grok.com/").expect("url")),
            api_key_ciphertext: Some(encrypted),
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            api_key_access: None,
        },
    )
    .await
    .expect("create untrusted xai upstream");

    let litellm_server = axum::Router::new().route(
        "/catalog.json",
        axum::routing::get(|| async {
            r#"{"claude-3-5-sonnet-20241022":{"input_cost_per_token":0.000003,"output_cost_per_token":0.000015}}"#
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, litellm_server).await;
    });

    let cache_dir = tempfile::tempdir().expect("tempdir");
    let mut cfg = Config::default();
    cfg.price_catalog.url = format!("http://{addr}/catalog.json");
    cfg.price_catalog.cache_path = cache_dir.path().join("litellm.json");
    let dispatch = fixture.dispatch_with_config(Arc::new(support::FailingPusher), cfg);
    let cloned_dispatch = dispatch.clone();
    assert!(Arc::ptr_eq(
        &dispatch.xai_overlay_loader,
        &cloned_dispatch.xai_overlay_loader
    ));
    let outcome = dispatch
        .dispatch_singleton(CronJob::PriceCatalogRefresh(
            PriceCatalogRefreshJob::default(),
        ))
        .await
        .expect("dispatch price catalog refresh");
    assert_eq!(outcome, JobOutcome::Done);
    let outcome2 = cloned_dispatch
        .dispatch_singleton(CronJob::PriceCatalogRefresh(PriceCatalogRefreshJob {
            source: cc_lb_pricing::XAI_PRICE_CATALOG_SOURCE.to_owned(),
            traceparent: None,
        }))
        .await
        .expect("dispatch second xai overlay price catalog refresh");
    assert_eq!(outcome2, JobOutcome::Done);
    assert_eq!(
        fixture
            .storage
            .get_price_overlay_if_changed(cc_lb_pricing::XAI_PRICE_CATALOG_SOURCE, "")
            .await
            .expect("query overlay"),
        cc_lb_storage_api::PriceCatalogSnapshotFetch::Missing
    );
    server_task.abort();
}
