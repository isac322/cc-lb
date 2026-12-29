use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use cc_lb_aead::{EncryptedOAuthTokens, OAuthTokenBundle};
use cc_lb_clock::SystemClock;
use cc_lb_domain::{Principal, PrincipalKind, Upstream};
use cc_lb_scheduler::worker::{SchedulerBackend, SchedulerCtx, build_adaptive_worker};
use cc_lb_signer_anthropic_oauth::{
    AnthropicOAuthSignerFactory, AnthropicOAuthSignerFactoryWithLazyRefresh, LazyRefreshHandle,
    new_forced_refresh_generations, new_refresh_locks,
};
use cc_lb_storage_api::UpstreamStore;
use cc_lb_upstream::{
    DialectError, DialectShapeContext, ShapedRequest, ShapedRequestBuilder, SignerFactory,
    UpstreamDialect, shape_request, sign_request,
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
                expires_at_unix_secs: 1,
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
