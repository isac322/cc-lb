use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use cc_lb_aead::{EncryptedOAuthTokens, OAuthTokenBundle};
use cc_lb_clock::SystemClock;
use cc_lb_domain::{Principal, PrincipalKind, Upstream};
use cc_lb_scheduler::jobs::oauth_refresh::OAuthRefreshJob;
use cc_lb_scheduler::jobs::watchdog::run_oauth_refresh_watchdog;
use cc_lb_scheduler::worker::{SchedulerBackend, SchedulerCtx, build_adaptive_worker};
use cc_lb_signer_anthropic_oauth::{
    AnthropicOAuthSignerFactory, AnthropicOAuthSignerFactoryWithLazyRefresh, LazyRefreshHandle,
    new_forced_refresh_generations, new_refresh_locks,
};
use cc_lb_storage_api::UpstreamStore;
use cc_lb_upstream::{
    DialectError, DialectShapeContext, RetryDecision, ShapedRequest, ShapedRequestBuilder, Signer,
    SignerError, SignerFactory, UpstreamDialect, UpstreamError, shape_request, sign_request,
};
use tokio_util::sync::CancellationToken;
use url::Url;

use super::support::{FailingPusher, Fixture};
use super::*;
use crate::refresh::{LazyRefresher, LazyRefresherDeps, LazyRefresherParams};

/// One Anthropic subscription with an expired access token, and the real worker
/// that runs its refresh job.
struct ExpiredSubscription {
    fixture: Fixture,
    dispatch: SchedulerDispatch,
    refresher: Arc<LazyRefresher>,
    pool: sqlx::SqlitePool,
    cancel: CancellationToken,
}

impl Drop for ExpiredSubscription {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl ExpiredSubscription {
    async fn new(token_url: Url) -> Self {
        Self::with_expiry(token_url, 1).await
    }

    async fn with_expiry(token_url: Url, expires_at_unix_secs: u64) -> Self {
        let fixture = Fixture::new().await;
        let mut dispatch = fixture.dispatch(Arc::new(FailingPusher));
        let mut oauth_cfg = dispatch.oauth_cfg.as_ref().clone();
        oauth_cfg.token_url = token_url;
        dispatch.oauth_cfg = Arc::new(oauth_cfg);
        dispatch.replica_id = Some(Uuid::new_v4());
        let upstream = UpstreamStore::get_by_id(fixture.storage.as_ref(), fixture.upstream_id)
            .await
            .expect("load upstream")
            .expect("upstream exists");
        let tokens = EncryptedOAuthTokens::encrypt(
            dispatch.aead.as_ref(),
            &OAuthTokenBundle {
                oauth_profile: Default::default(),
                access_token: "sk-ant-oat01-expired".to_owned(),
                refresh_token: "sk-ant-ort01-existing".to_owned(),
                expires_at_unix_secs,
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
        .expect("encrypt expired token");
        fixture
            .storage
            .store_oauth_tokens(upstream.id, upstream.revision, tokens, false)
            .await
            .expect("store expired token");

        let cancel = CancellationToken::new();
        let refresher = Arc::new(LazyRefresher::new(LazyRefresherParams {
            deps: LazyRefresherDeps {
                stores: dispatch.stores.clone(),
                aead: dispatch.aead.clone(),
                oauth_cfg: dispatch.oauth_cfg.clone(),
                google_config: dispatch.config.clone(),
                clock: Arc::new(SystemClock),
            },
            replica_id: Uuid::new_v4(),
            metadata_hook: None,
            cancel: cancel.clone(),
            apalis_handle: fixture.backend.backend.clone(),
            meta: fixture.storage.clone(),
        }));
        dispatch.lazy_refresher = Some(refresher.clone());

        let worker_dispatch = dispatch.clone();
        let worker = build_adaptive_worker(
            &fixture.backend.backend,
            SchedulerCtx::new(
                Default::default(),
                Arc::new(move |job| {
                    let dispatch = worker_dispatch.clone();
                    Box::pin(async move {
                        match job {
                            cc_lb_scheduler::worker::AdaptiveJob::OAuthRefresh(_) => {
                                dispatch.dispatch_entity(job).await
                            }
                            _ => Ok(JobOutcome::Noop),
                        }
                    })
                }),
                dispatch.clone().cron_dispatch(),
                Arc::new(SystemClock),
            ),
        )
        .expect("build adaptive worker");
        let worker_cancel = cancel.clone();
        tokio::spawn(async move { worker.run_until_cancelled(worker_cancel).await });

        #[allow(clippy::infallible_destructuring_match)]
        let pool = match &fixture.backend.backend {
            SchedulerBackend::Sqlite(sqlite) => sqlite.pool().clone(),
            #[cfg(feature = "storage-postgres")]
            SchedulerBackend::Postgres(_) => panic!("expected SQLite scheduler"),
        };
        Self {
            fixture,
            dispatch,
            refresher,
            pool,
            cancel,
        }
    }

    /// Due time of the first retry. The worker stores it after it gives up the
    /// lease, so a request can fail just before.
    async fn first_retry_due(&self) -> i64 {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let (status, attempts, run_at): (String, i64, i64) =
                    sqlx::query_as("SELECT status, attempts, run_at FROM Jobs")
                        .fetch_one(&self.pool)
                        .await
                        .expect("one refresh job");
                if status == "Pending" && attempts == 1 {
                    return run_at;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the worker schedules a retry")
    }
}

/// Answers every token request with `status`. `None` refuses connections.
async fn token_endpoint(status: Option<StatusCode>) -> (Url, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind token endpoint");
    let address = listener.local_addr().expect("token endpoint address");
    if let Some(status) = status {
        let received = calls.clone();
        let router = axum::Router::new().route(
            "/oauth/token",
            axum::routing::post(move || {
                received.fetch_add(1, Ordering::SeqCst);
                async move {
                    (
                        status,
                        axum::Json(serde_json::json!({"error": "try_later"})),
                    )
                }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, router).await });
    }
    let url = format!("http://{address}/oauth/token");
    (url.parse().expect("token URL"), calls)
}

/// A request that only needs a signature.
fn shaped_request() -> ShapedRequest {
    struct Empty;

    impl UpstreamDialect for Empty {
        fn shape(
            &self,
            context: &DialectShapeContext,
            _upstream: &Upstream,
            _principal: &Principal,
            builder: &mut ShapedRequestBuilder,
        ) -> Result<ShapedRequest, DialectError> {
            Ok(builder.shaped_request(
                "https://api.anthropic.com/v1/messages"
                    .parse()
                    .expect("URL"),
                context.method.clone(),
                context.downstream_headers.clone(),
                context.body_bytes.clone(),
            ))
        }
    }

    shape_request(
        &Empty,
        &DialectShapeContext {
            request_id: "request".to_owned(),
            downstream_headers: ::http::HeaderMap::new(),
            method: ::http::Method::POST,
            path: "/v1/messages".to_owned(),
            query: None,
            body_bytes: bytes::Bytes::from_static(b"{}"),
        },
        &Upstream::AnthropicDirect { base_url: None },
        &Principal {
            id: "principal".to_owned(),
            kind: PrincipalKind::OAuthSubject,
        },
    )
    .expect("shape request")
}

#[tokio::test]
async fn failed_refresh_does_not_hold_requests() {
    for (status, exchanges) in [
        (Some(StatusCode::SERVICE_UNAVAILABLE), 1),
        (Some(StatusCode::TOO_MANY_REQUESTS), 1),
        (Some(StatusCode::BAD_REQUEST), 1),
        (None, 0),
    ] {
        let (token_url, calls) = token_endpoint(status).await;
        let subscription = ExpiredSubscription::new(token_url).await;
        let name = UpstreamStore::get_by_id(
            subscription.fixture.storage.as_ref(),
            subscription.fixture.upstream_id,
        )
        .await
        .expect("load upstream")
        .expect("upstream exists")
        .name;
        let factory = AnthropicOAuthSignerFactoryWithLazyRefresh::new(
            AnthropicOAuthSignerFactory::for_upstream_name(
                subscription.fixture.storage.clone(),
                subscription.dispatch.aead.clone(),
                name,
                Arc::new(SystemClock),
            ),
            subscription.refresher.clone(),
            subscription.fixture.upstream_id,
        )
        .with_shared_refresh_state(new_refresh_locks(), new_forced_refresh_generations());
        let request = || {
            let factory = factory.clone();
            async move {
                let signer = factory
                    .build(&Upstream::AnthropicDirect { base_url: None })
                    .await
                    .expect("signer");
                tokio::time::timeout(
                    Duration::from_secs(5),
                    sign_request(signer.as_ref(), shaped_request()),
                )
                .await
                .unwrap_or_else(|_| panic!("{status:?}: request waits without a refresh"))
                .expect_err("no token to sign with");
            }
        };

        tokio::join!(request(), request(), request());
        let retry_due = subscription.first_retry_due().await;
        request().await;

        assert_eq!(calls.load(Ordering::SeqCst), exchanges, "{status:?}");
        assert_eq!(
            subscription.first_retry_due().await,
            retry_due,
            "{status:?}: requests must not move the retry"
        );
    }
}

#[tokio::test]
async fn usage_poll_does_not_wait_for_a_scheduled_token_retry() {
    let (token_url, calls) = token_endpoint(Some(StatusCode::SERVICE_UNAVAILABLE)).await;
    let subscription = ExpiredSubscription::new(token_url).await;
    let upstream_id = subscription.fixture.upstream_id;
    subscription
        .refresher
        .enqueue_only(upstream_id)
        .await
        .expect("schedule the refresh");
    subscription.first_retry_due().await;
    let mut upstream = UpstreamStore::get_by_id(subscription.fixture.storage.as_ref(), upstream_id)
        .await
        .expect("load upstream")
        .expect("upstream exists");
    let generation = upstream.oauth_token_generation;

    tokio::time::timeout(
        Duration::from_secs(5),
        subscription
            .dispatch
            .ensure_fresh_usage_token(&mut upstream),
    )
    .await
    .expect("the poll does not wait for the retry")
    .expect("a failed refresh does not fail the poll");

    assert_eq!(upstream.oauth_token_generation, generation);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// Rows of the pending refresh whose access token has most of its life left.
const NEXT_REFRESH: &str = "SELECT run_at FROM Jobs WHERE status = 'Pending' AND attempts = 0 \
                            AND run_at > unixepoch() + 3600";

/// Issues a new token that lives for `expires_in` seconds on every request.
async fn rotating_token_endpoint(expires_in: u64) -> (Url, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let received = calls.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind token endpoint");
    let address = listener.local_addr().expect("token endpoint address");
    let router = axum::Router::new().route(
        "/oauth/token",
        axum::routing::post(move || {
            let call = received.fetch_add(1, Ordering::SeqCst) + 1;
            async move {
                axum::Json(serde_json::json!({
                    "token_type": "Bearer",
                    "access_token": format!("sk-ant-oat01-fresh-{call}"),
                    "refresh_token": format!("sk-ant-ort01-fresh-{call}"),
                    "expires_in": expires_in,
                }))
            }
        }),
    );
    tokio::spawn(async move { axum::serve(listener, router).await });
    let url = format!("http://{address}/oauth/token");
    (url.parse().expect("token URL"), calls)
}

impl ExpiredSubscription {
    /// The token still works, but its refresh is due.
    async fn in_the_soft_window(token_url: Url) -> Self {
        let now = cc_lb_clock::unix_secs(std::time::SystemTime::now());
        Self::with_expiry(token_url, now + 200).await
    }

    async fn record(&self) -> cc_lb_storage_api::UpstreamRecord {
        UpstreamStore::get_by_id(self.fixture.storage.as_ref(), self.fixture.upstream_id)
            .await
            .expect("load upstream")
            .expect("upstream exists")
    }

    fn decrypt(&self, record: &cc_lb_storage_api::UpstreamRecord) -> OAuthTokenBundle {
        record
            .oauth_credentials
            .as_ref()
            .expect("credentials")
            .decrypt(self.dispatch.aead.as_ref(), record.id.as_bytes())
            .expect("decrypt")
    }

    /// Stores the login of another account and schedules its refresh, as a
    /// reconnect does. Returns the due time of that refresh.
    async fn reconnect(&self, never_refresh: bool) -> Option<i64> {
        let record = self.record().await;
        let expires_at = cc_lb_clock::unix_secs(std::time::SystemTime::now()) + 28_800;
        let tokens = EncryptedOAuthTokens::encrypt(
            self.dispatch.aead.as_ref(),
            &OAuthTokenBundle {
                access_token: "sk-ant-oat01-reconnected".to_owned(),
                refresh_token: "sk-ant-ort01-reconnected".to_owned(),
                expires_at_unix_secs: expires_at,
                account_id: Some("another-account".to_owned()),
                never_refresh,
                ..self.decrypt(&record)
            },
            record.id.as_bytes(),
        )
        .expect("encrypt new login");
        let generation = self
            .fixture
            .storage
            .store_oauth_tokens(record.id, record.revision, tokens, never_refresh)
            .await
            .expect("store new login")
            .oauth_token_generation;
        if never_refresh {
            return None;
        }
        let job = OAuthRefreshJob::for_credential(record.id, generation, expires_at);
        self.dispatch
            .backend
            .push_adaptive_task(cc_lb_scheduler::worker::SchedulerPushTask {
                idempotency_key: Some(job.generation_idempotency_key(generation, expires_at)),
                run_at_unix_secs: Some(expires_at - 300),
                args: cc_lb_scheduler::worker::AdaptiveJob::OAuthRefresh(job),
                max_attempts: None,
            })
            .await
            .expect("schedule the next refresh");
        self.next_refresh_due().await
    }

    async fn next_refresh_due(&self) -> Option<i64> {
        sqlx::query_scalar(NEXT_REFRESH)
            .fetch_optional(&self.pool)
            .await
            .expect("read jobs")
    }

    /// Due time of the only open refresh, once it lies in the future after
    /// exactly `exchanges` token requests.
    async fn next_refresh_waits(&self, calls: &AtomicUsize, exchanges: usize) -> i64 {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let open: Vec<(String, i64, bool)> = sqlx::query_as(
                    "SELECT status, run_at, run_at > unixepoch() FROM Jobs \
                     WHERE status IN ('Pending', 'Queued', 'Running') \
                     AND idempotency_key LIKE 'adaptive:oauth_refresh:%'",
                )
                .fetch_all(&self.pool)
                .await
                .expect("read jobs");
                let made = calls.load(Ordering::SeqCst);
                assert!(
                    made <= exchanges,
                    "{made} token requests, open jobs: {open:?}"
                );
                if made == exchanges
                    && let [(status, run_at, true)] = open.as_slice()
                    && status == "Pending"
                {
                    return *run_at;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the next refresh waits")
    }

    /// Waits until the worker has refreshed the token and scheduled the next
    /// refresh.
    async fn refreshed(&self) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while self.next_refresh_due().await.is_none() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the worker schedules the next refresh");
    }
}

/// The signer state of one proxy process, filled from storage at creation.
struct Replica {
    factory: AnthropicOAuthSignerFactoryWithLazyRefresh<AnthropicOAuthSignerFactory>,
    locks: cc_lb_signer_anthropic_oauth::RefreshLocks,
    upstream_id: Uuid,
}

impl Replica {
    async fn new(subscription: &ExpiredSubscription) -> Self {
        let record = subscription.record().await;
        let tokens = subscription.decrypt(&record);
        let cached = Arc::new(std::sync::RwLock::new(
            cc_lb_signer_anthropic_oauth::AnthropicOAuthCachedState {
                upstream_id: record.id,
                refresh_due_at_unix_secs: tokens.refresh_due_at_unix_secs(),
                access_token: tokens.access_token.into(),
                expires_at_unix_secs: tokens.expires_at_unix_secs,
                never_refresh: tokens.never_refresh,
                oauth_token_generation: record.oauth_token_generation,
                spec_revision: record.revision,
                enabled: true,
                deleted: false,
                requires_reconnect: false,
            },
        ));
        let locks = new_refresh_locks();
        let factory = AnthropicOAuthSignerFactoryWithLazyRefresh::new(
            AnthropicOAuthSignerFactory::for_upstream_name(
                subscription.fixture.storage.clone(),
                subscription.dispatch.aead.clone(),
                record.name,
                Arc::new(SystemClock),
            )
            .with_cached_state(cached),
            subscription.refresher.clone(),
            record.id,
        )
        .with_shared_refresh_state(locks.clone(), new_forced_refresh_generations());
        Self {
            factory,
            locks,
            upstream_id: record.id,
        }
    }

    async fn try_signer(&self) -> Result<Arc<dyn Signer>, SignerError> {
        self.factory
            .build(&Upstream::AnthropicDirect { base_url: None })
            .await
    }

    async fn signer(&self) -> Arc<dyn Signer> {
        self.try_signer().await.expect("signer")
    }

    /// Waits for the background work that earlier requests started. It holds
    /// this lock from the moment the request is signed.
    async fn background_work_ended(&self) {
        let lock = cc_lb_signer_anthropic_oauth::lock_for(
            &self.locks,
            "soft_refresh",
            &self.upstream_id.to_string(),
        );
        drop(lock.lock().await);
    }

    /// Signs one request and returns its bearer after the background work.
    async fn request(&self) -> String {
        let bearer = bearer(self.signer().await.as_ref()).await;
        self.background_work_ended().await;
        bearer
    }
}

async fn bearer(signer: &dyn Signer) -> String {
    let signed = sign_request(signer, shaped_request())
        .await
        .expect("signed");
    signed.headers()[::http::header::AUTHORIZATION]
        .to_str()
        .expect("bearer")
        .to_owned()
}

/// Requests that still sign with the replaced token must not refresh its
/// successor, and must move on to the stored one, on every replica.
#[tokio::test]
async fn requests_during_a_due_refresh_exchange_the_token_once() {
    let (token_url, calls) = rotating_token_endpoint(28_800).await;
    let subscription = ExpiredSubscription::in_the_soft_window(token_url).await;
    let generation_before = subscription.record().await.oauth_token_generation;
    let first = Replica::new(&subscription).await;
    let second = Replica::new(&subscription).await;

    assert_eq!(first.request().await, "Bearer sk-ant-oat01-expired");
    subscription.refreshed().await;
    let mut first_bearers = Vec::new();
    let mut second_bearers = Vec::new();
    for _ in 0..5 {
        first_bearers.push(first.request().await);
        second_bearers.push(second.request().await);
    }

    let record = subscription.record().await;
    let expires_at = subscription.decrypt(&record).expires_at_unix_secs;
    assert_eq!(
        subscription.next_refresh_due().await,
        Some(i64::try_from(expires_at - 300).expect("due time")),
        "the next refresh keeps its due time"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(record.oauth_token_generation, generation_before + 1);
    let fresh = vec!["Bearer sk-ant-oat01-fresh-1".to_owned(); 4];
    assert_eq!(first_bearers[1..], fresh);
    assert_eq!(second_bearers[1..], fresh);
    let metadata_jobs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM Jobs WHERE idempotency_key LIKE 'adaptive:metadata_refresh:%'",
    )
    .fetch_one(&subscription.pool)
    .await
    .expect("count metadata jobs");
    assert_eq!(metadata_jobs, 1);
}

/// A token may live shorter than the usual lead of a refresh. Its refresh must
/// still leave time before the next one: idle, under requests on two replicas,
/// and after a rejection.
#[tokio::test]
async fn short_lived_tokens_are_not_refreshed_in_a_loop() {
    // The next refresh, in seconds after the expiry of the new token.
    for (expires_in, next_after_expiry) in [
        (0, 30),
        (20, 10),
        (45, -15),
        (60, -30),
        (200, -100),
        (290, -145),
        (300, -150),
        (301, -150),
        (330, -165),
        (600, -300),
        (601, -300),
    ] {
        let (token_url, calls) = rotating_token_endpoint(expires_in).await;
        let subscription = ExpiredSubscription::in_the_soft_window(token_url).await;
        let replicas = [
            Replica::new(&subscription).await,
            Replica::new(&subscription).await,
        ];
        assert_eq!(
            replicas[0].request().await,
            "Bearer sk-ant-oat01-expired",
            "expires_in: {expires_in}"
        );
        let next_due = subscription.next_refresh_waits(&calls, 1).await;
        let new_expiry = |record| {
            i64::try_from(subscription.decrypt(&record).expires_at_unix_secs).expect("expiry")
        };
        assert_eq!(
            next_due - new_expiry(subscription.record().await),
            next_after_expiry,
            "expires_in: {expires_in}"
        );

        let usable = expires_in > 30;
        for replica in &replicas {
            // Signs with the old token, then moves to the new one.
            replica.request().await;
            for _ in 0..5 {
                let signed = match replica.try_signer().await {
                    Ok(signer) => sign_request(signer.as_ref(), shaped_request())
                        .await
                        .is_ok(),
                    Err(_) => false,
                };
                assert_eq!(signed, usable, "expires_in: {expires_in}");
                replica.background_work_ended().await;
            }
        }
        assert_eq!(
            subscription.next_refresh_waits(&calls, 1).await,
            next_due,
            "expires_in: {expires_in}: requests must not move the next refresh"
        );

        sqlx::query("DELETE FROM Jobs WHERE idempotency_key LIKE 'adaptive:oauth_refresh:%'")
            .execute(&subscription.pool)
            .await
            .expect("lose the job");
        let targets = subscription
            .dispatch
            .list_oauth_refresh_watchdog_targets()
            .await
            .expect("watchdog targets");
        run_oauth_refresh_watchdog(&subscription.dispatch.backend, &targets, 1)
            .await
            .expect("watchdog");
        assert_eq!(
            subscription.next_refresh_waits(&calls, 1).await,
            next_due,
            "expires_in: {expires_in}: the watchdog keeps the due time"
        );

        if usable {
            subscription
                .dispatch
                .ensure_fresh_usage_token(&mut subscription.record().await)
                .await
                .expect("a usage poll uses the new token");
            assert_eq!(
                subscription.next_refresh_waits(&calls, 1).await,
                next_due,
                "expires_in: {expires_in}: a usage poll"
            );

            let decision = replicas[0]
                .signer()
                .await
                .on_unauthorized(&UpstreamError::Unauthorized {
                    status: StatusCode::UNAUTHORIZED,
                    body: None,
                })
                .await;
            assert!(matches!(decision, RetryDecision::Refresh { .. }));
            let next_due = subscription.next_refresh_waits(&calls, 2).await;
            assert_eq!(
                next_due - new_expiry(subscription.record().await),
                next_after_expiry,
                "expires_in: {expires_in}: a forced refresh"
            );
        }
    }
}

/// The operator connects another account while requests still sign with the old
/// login: they move to the new login and never refresh it.
#[tokio::test]
async fn requests_adopt_a_new_login_without_refreshing_it() {
    for never_refresh in [false, true] {
        let (token_url, calls) = rotating_token_endpoint(28_800).await;
        let subscription = ExpiredSubscription::in_the_soft_window(token_url).await;
        let replica = Replica::new(&subscription).await;
        let due = subscription.reconnect(never_refresh).await;
        assert_eq!(due.is_none(), never_refresh);

        let mut bearers = Vec::new();
        for _ in 0..3 {
            bearers.push(replica.request().await);
        }

        assert_eq!(
            bearers,
            [
                "Bearer sk-ant-oat01-expired",
                "Bearer sk-ant-oat01-reconnected",
                "Bearer sk-ant-oat01-reconnected",
            ],
            "never_refresh: {never_refresh}"
        );
        let jobs: Vec<i64> = sqlx::query_scalar("SELECT run_at FROM Jobs")
            .fetch_all(&subscription.pool)
            .await
            .expect("read jobs");
        assert_eq!(jobs, Vec::from_iter(due), "never_refresh: {never_refresh}");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}

/// Requests that were routed before the upstream was turned off or deleted do
/// not adopt its new login and do not refresh it.
#[tokio::test]
async fn requests_leave_the_login_of_an_unusable_upstream_alone() {
    for delete in [false, true] {
        let (token_url, calls) = rotating_token_endpoint(28_800).await;
        let subscription = ExpiredSubscription::in_the_soft_window(token_url).await;
        let replica = Replica::new(&subscription).await;
        let due = subscription.reconnect(false).await;
        let record = subscription.record().await;
        let storage = subscription.fixture.storage.as_ref();
        if delete {
            UpstreamStore::soft_delete(storage, record.id, record.revision)
                .await
                .expect("delete upstream");
        } else {
            let update = cc_lb_storage_api::UpstreamUpdate {
                enabled: Some(false),
                ..Default::default()
            };
            UpstreamStore::update(storage, record.id, record.revision, update)
                .await
                .expect("disable upstream");
        }

        for _ in 0..3 {
            assert_eq!(
                replica.request().await,
                "Bearer sk-ant-oat01-expired",
                "delete: {delete}"
            );
        }

        let jobs: Vec<i64> = sqlx::query_scalar("SELECT run_at FROM Jobs")
            .fetch_all(&subscription.pool)
            .await
            .expect("read jobs");
        assert_eq!(jobs, Vec::from_iter(due), "delete: {delete}");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}

/// The provider rejects the old token at once, before and after the refresh.
/// Both rejected requests retry with the token of the one exchange.
#[tokio::test]
async fn rejected_old_token_does_not_cause_a_second_exchange() {
    let (token_url, calls) = rotating_token_endpoint(28_800).await;
    let subscription = ExpiredSubscription::in_the_soft_window(token_url).await;
    let replica = Replica::new(&subscription).await;
    let before = replica.signer().await;
    let after = replica.signer().await;

    for signer in [before, after] {
        assert_eq!(bearer(signer.as_ref()).await, "Bearer sk-ant-oat01-expired");
        // The background work of the signature above has not started yet, so it
        // runs while the rejection is handled.
        let decision = signer
            .on_unauthorized(&UpstreamError::Unauthorized {
                status: StatusCode::UNAUTHORIZED,
                body: None,
            })
            .await;
        let RetryDecision::Refresh { new_signer } = decision else {
            panic!("the request retries with the new token");
        };
        assert_eq!(
            bearer(new_signer.as_ref()).await,
            "Bearer sk-ant-oat01-fresh-1"
        );
        replica.background_work_ended().await;
        subscription.refreshed().await;
    }

    let expires_at = subscription
        .decrypt(&subscription.record().await)
        .expires_at_unix_secs;
    assert_eq!(
        subscription.next_refresh_due().await,
        Some(i64::try_from(expires_at - 300).expect("due time")),
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// While the token still works, a failing endpoint must cost requests nothing
/// and must not be asked again before the scheduled retry.
#[tokio::test]
async fn failed_refresh_in_the_soft_window_keeps_the_token_and_the_retry_time() {
    let (token_url, calls) = token_endpoint(Some(StatusCode::SERVICE_UNAVAILABLE)).await;
    let subscription = ExpiredSubscription::in_the_soft_window(token_url).await;
    let upstream_id = subscription.fixture.upstream_id;
    subscription
        .refresher
        .enqueue_only(upstream_id)
        .await
        .expect("enqueue");
    let retry_due = subscription.first_retry_due().await;
    for _ in 0..20 {
        subscription
            .refresher
            .enqueue_only(upstream_id)
            .await
            .expect("enqueue");
    }
    assert_eq!(subscription.first_retry_due().await, retry_due);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
