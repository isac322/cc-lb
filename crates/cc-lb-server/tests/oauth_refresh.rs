use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;

use axum::body::Bytes;
use axum::http::{HeaderMap, Method, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use cc_lb_aead::{AeadService, EncryptedOAuthTokens, OAuthTokenBundle};
use cc_lb_clock::{Clock, ClockHandle, TestClock};
use cc_lb_config::AnthropicOAuthConfig;
use cc_lb_control::DynamicViewHolder;
use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
use cc_lb_domain::Upstream;
use cc_lb_engine::{Lifecycle, LifecycleConfig};
use cc_lb_oauth_protocol::{
    ExistingTokenParts, TokenEndpointResponse, parse_token_endpoint_response,
    refresh_token_form_body, refreshed_token_parts,
};
use cc_lb_runtime_wasmtime::WasmtimeRuntime;
use cc_lb_scheduler::error::{Result as SchedulerResult, SchedulerError};
use cc_lb_scheduler::jobs::metadata_refresh::MetadataRefreshJob;
use cc_lb_scheduler::jobs::oauth_refresh::{
    OAuthRefreshJob, OAuthRefreshJobHandler, OAuthRefreshTimes, OAuthRefreshUpstreams,
    RefreshOutcome, RefreshedOAuthTokens,
};
use cc_lb_scheduler::retry::JobOutcome;
use cc_lb_scheduler::worker::{
    AdaptiveJob, SchedulerCtx, SchedulerPushTask, build_adaptive_worker,
};
use cc_lb_server::dynamic_view_builder::{Stores, build_dynamic_view};
use cc_lb_server::refresh::{LazyRefresher, LazyRefresherDeps, LazyRefresherParams};
use cc_lb_server::scheduler_factory::{SchedulerBackend, SqliteSchedulerBackend};
use cc_lb_signer_anthropic_oauth::{
    AnthropicOAuthSignerFactory, AnthropicOAuthSignerFactoryWithLazyRefresh, LazyRefreshError,
    LazyRefreshHandle,
};
use cc_lb_storage_api::{
    KeyStatus, MetaStore, PrincipalCreate, PrincipalKind, UpstreamCreate, UpstreamRecord,
    UpstreamStore,
};
use cc_lb_upstream::{
    DialectError, DialectShapeContext, ShapedRequest, ShapedRequestBuilder, SignerError,
    UpstreamDialect, shape_request, sign_request,
};

use cc_lb_storage_api::upstream::UpstreamKind;
use cc_lb_storage_sqlite::SqliteStorage as Storage;
use fake_anthropic::{
    AppConfig, MessageScript, OAuthRefreshPause, ScriptedMessageResponse, app as fake_anthropic_app,
};
use http::Request;
use http::header::{AUTHORIZATION, LOCATION};
use http_body_util::BodyExt;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

#[path = "oauth_refresh/lazy_mode.rs"]
mod lazy_mode;
#[path = "oauth_refresh/scheduled_mode.rs"]
mod scheduled_mode;
#[path = "oauth_refresh/scheduler_restart.rs"]
mod scheduler_restart;
#[path = "oauth_refresh/subscription_dispatch.rs"]
mod subscription_dispatch;

struct Fixture {
    _dir: tempfile::TempDir,
    clock: Arc<TestClock>,
    storage: Arc<Storage>,
    stores: Arc<Stores>,
    aead: Arc<AeadService>,
    oauth_cfg: Arc<AnthropicOAuthConfig>,
    fake_base: String,
    scheduler_backend: SchedulerBackend,
    scheduler_worker: Option<(CancellationToken, JoinHandle<()>)>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some((cancel, task)) = &self.scheduler_worker {
            cancel.cancel();
            task.abort();
        }
    }
}

impl Fixture {
    async fn new() -> Self {
        Self::new_with_fake_config(AppConfig::default()).await
    }

    async fn new_with_fake_config(fake_config: AppConfig) -> Self {
        let mut fixture = Self::new_without_scheduler(fake_config).await;
        fixture.scheduler_worker = Some(spawn_oauth_refresh_worker(
            fixture.scheduler_backend.clone(),
            fixture.storage.clone(),
            fixture.aead.clone(),
            fixture.oauth_cfg.clone(),
            fixture.clock.clone(),
        ));
        fixture
    }

    async fn new_without_scheduler(fake_config: AppConfig) -> Self {
        let fake_addr = spawn_fake_anthropic(fake_config).await;
        let dir = tempfile::tempdir().expect("tempdir");
        let database_url = format!("sqlite://{}", dir.path().join("oauth.sqlite").display());
        // Pin the test clock at real wall-clock "now" so the apalis scheduler's
        // real-time "due check" agrees with timestamps the SUT writes through
        // this TestClock. Using a far-past epoch (e.g. 1_700_000_000) makes
        // every scheduler-enqueued OAuth refresh job look overdue and fire a
        // second time, which is not the behavior we want to assert.
        let clock = Arc::new(TestClock::new_at(SystemTime::now()));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite(&database_url, clock.clone())
                .await
                .expect("storage"),
        );
        storage.initialize().await.unwrap();
        let scheduler_path = dir.path().join("scheduler.sqlite");
        let scheduler_backend = sqlite_scheduler_backend(&scheduler_path, clock.clone()).await;
        let stores = Arc::new(Stores {
            upstreams: storage.clone(),
            vertex_state: Arc::new(cc_lb_server::dynamic_view_builder::VertexState::new(
                storage.clone(),
            )),
            principals: storage.clone(),
            plugin_registry: storage.clone(),
            upstream_rate_limits: storage.clone(),
            upstream_subscription_quotas: storage.clone(),
            upstream_subscription_metadata: storage.clone(),
            organization_metadata: storage.clone(),
            plan_tiers: storage.clone(),
            prompt_cache_observations: storage.clone(),
            meta: storage.clone(),
            anthropic_compatibility_kv: storage.clone(),
            audit: Some(storage.clone()),
            federation: None,
        });
        let aead = Arc::new(AeadService::from_master_key([31; 32]));
        let fake_base = format!("http://{fake_addr}");
        let oauth_cfg = Arc::new(AnthropicOAuthConfig {
            client_id: "test-client".to_owned(),
            auth_url: Url::parse(&format!("{fake_base}/oauth/authorize")).expect("auth url"),
            token_url: Url::parse(&format!("{fake_base}/oauth/token")).expect("token url"),
            redirect_uri: Url::parse("http://localhost/callback").expect("redirect url"),
            scopes: vec!["messages".to_owned()],
        });
        Self {
            _dir: dir,
            clock,
            storage,
            stores,
            aead,
            oauth_cfg,
            fake_base,
            scheduler_backend,
            scheduler_worker: None,
        }
    }

    async fn create_oauth_upstream(&self, name: &str, expires_at: u64) -> Uuid {
        let tokens = initial_tokens(&self.fake_base).await;
        self.create_oauth_upstream_with_tokens(name, expires_at, tokens, None, false)
            .await
    }

    async fn create_oauth_upstream_with_tokens(
        &self,
        name: &str,
        expires_at: u64,
        tokens: InitialTokens,
        base_url: Option<Url>,
        never_refresh: bool,
    ) -> Uuid {
        let record = self
            .storage
            .create(UpstreamCreate {
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                id: Uuid::new_v4(),
                name: name.to_owned(),
                kind: UpstreamKind::AnthropicOauth,
                base_url,
                api_key_ciphertext: None,
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                api_key_access: None,
            })
            .await
            .expect("upstream created");
        let encrypted = encrypted(
            &self.aead,
            record.id,
            &OAuthTokenBundle {
                access_token: tokens.access_token,
                refresh_token: tokens.refresh_token,
                account_id: None,
                project_id: None,
                oauth_profile: Default::default(),
                expires_at_unix_secs: expires_at,
                issued_at_unix_secs: None,
                refresh_token_expires_at_unix_secs: None,
                scopes: vec!["messages".to_owned()],
                never_refresh,
                muse: None,
            },
        );
        self.storage
            .store_oauth_tokens(record.id, record.revision, encrypted, false)
            .await
            .expect("tokens stored");
        record.id
    }

    async fn create_principal(&self, name: &str) {
        cc_lb_storage_api::PrincipalStore::create(
            self.storage.as_ref(),
            PrincipalCreate {
                name: name.to_owned(),
                kind: PrincipalKind::Machine,
                allowed_models: Vec::new(),
                allowed_upstreams: Vec::new(),
                default_limits: Vec::new(),
                cache_keepalive: None,
                openai_oauth_compat: None,
            },
            now_secs(self.clock.as_ref()),
        )
        .await
        .expect("principal created");
    }
}

#[tokio::test]
async fn expired_before_sweep_lazy_fires_and_retry_succeeds() {
    let fixture = Fixture::new().await;
    let upstream_id = fixture
        .create_oauth_upstream("lazy", now_secs(fixture.clock.as_ref()))
        .await;
    let replica_id = Uuid::new_v4();
    let lazy = Arc::new(LazyRefresher::new(LazyRefresherParams {
        deps: LazyRefresherDeps {
            google_config: Default::default(),
            stores: fixture.stores.clone(),
            aead: fixture.aead.clone(),
            oauth_cfg: fixture.oauth_cfg.clone(),
            clock: fixture.clock.clone(),
        },
        replica_id,
        metadata_hook: None,
        cancel: CancellationToken::new(),
        apalis_handle: fixture.scheduler_backend.clone(),
        meta: fixture.storage.clone(),
    }));
    let base = AnthropicOAuthSignerFactory::for_upstream_name(
        fixture.storage.clone(),
        fixture.aead.clone(),
        "lazy",
        fixture.clock.clone(),
    );
    let factory = AnthropicOAuthSignerFactoryWithLazyRefresh::new(base, lazy, upstream_id);
    let signer = cc_lb_upstream::SignerFactory::build(
        &factory,
        &Upstream::AnthropicDirect { base_url: None },
    )
    .await
    .expect("signer");

    let signed = sign_request(signer.as_ref(), shaped_request())
        .await
        .expect("signed after lazy refresh");

    assert!(signed.headers().get(AUTHORIZATION).is_some());
    assert_eq!(refresh_history_len(&fixture.fake_base).await, 1);
}

#[tokio::test]
async fn expired_oauth_upstream_selected_by_router_choice_refreshes_during_message_request() {
    let fixture = Fixture::new().await;
    fixture.create_principal("oauth-principal").await;
    let key_store = Arc::new(KeyStore::new(fixture.storage.clone()));
    let (_key_record, key_secret) = key_store
        .create(
            "oauth-principal",
            CreateParams {
                label: "oauth-refresh-proxy".to_owned(),
                description: None,
                expires_at_unix_secs: None,
                limit_overrides: Vec::new(),
            },
        )
        .await
        .expect("managed key created");
    let tokens = initial_tokens(&fixture.fake_base).await;
    fixture
        .create_oauth_upstream_with_tokens(
            "oauth-target",
            now_secs(fixture.clock.as_ref()).saturating_sub(1),
            tokens,
            Some(Url::parse(&fixture.fake_base).expect("fake url")),
            false,
        )
        .await;
    let cancel = CancellationToken::new();
    let replica_id = Uuid::new_v4();
    let lazy = Arc::new(LazyRefresher::new(LazyRefresherParams {
        deps: LazyRefresherDeps {
            google_config: Default::default(),
            stores: fixture.stores.clone(),
            aead: fixture.aead.clone(),
            oauth_cfg: fixture.oauth_cfg.clone(),
            clock: fixture.clock.clone(),
        },
        replica_id,
        metadata_hook: None,
        cancel,
        apalis_handle: fixture.scheduler_backend.clone(),
        meta: fixture.storage.clone(),
    }));
    let runtime = std::sync::Arc::new(WasmtimeRuntime::with_defaults().expect("engine build"));
    let view = build_dynamic_view(
        fixture.stores.as_ref(),
        None,
        None,
        fixture.aead.clone(),
        Some(lazy),
        0,
        &runtime,
        fixture._dir.path(),
        Arc::new(cc_lb_server::SubscriptionQuotaCache::new()),
        30,
        Arc::new(cc_lb_control::NoopPromptCacheObservationSink),
        1800,
        fixture.clock.clone(),
    )
    .await
    .expect("dynamic view builds");
    let lifecycle = Lifecycle::new_with_dynamic_view(
        Arc::new(BuiltinAuthn::new(key_store, fixture.clock.clone())),
        Arc::new(DynamicViewHolder::new(view)),
        cc_lb_engine::make_default_dispatcher(50),
        LifecycleConfig::default(),
        fixture.clock.clone(),
    );

    let request = message_request(key_secret.expose());
    let auth = lifecycle
        .authenticate(request.headers())
        .await
        .expect("test request authenticates");
    let response = lifecycle
        .handle(request, &auth)
        .await
        .expect("lifecycle response");
    let status = response.status();
    let body = response
        .into_body()
        .collect()
        .await
        .expect("response body")
        .to_bytes();

    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(refresh_history_len(&fixture.fake_base).await, 1);
}

#[tokio::test]
async fn long_lived_expired_oauth_upstream_never_triggers_lazy_refresh() {
    let fixture = Fixture::new().await;
    let tokens = initial_tokens(&fixture.fake_base).await;
    let initial_access_token = tokens.access_token.clone();
    let upstream_id = fixture
        .create_oauth_upstream_with_tokens(
            "long-lived",
            now_secs(fixture.clock.as_ref()),
            tokens,
            None,
            true,
        )
        .await;
    let initial_generation =
        UpstreamStore::read_oauth_token_generation(fixture.storage.as_ref(), upstream_id)
            .await
            .expect("initial token generation read")
            .expect("initial token generation exists");
    let lazy = Arc::new(LazyRefresher::new(LazyRefresherParams {
        deps: LazyRefresherDeps {
            google_config: Default::default(),
            stores: fixture.stores.clone(),
            aead: fixture.aead.clone(),
            oauth_cfg: fixture.oauth_cfg.clone(),
            clock: fixture.clock.clone(),
        },
        replica_id: Uuid::new_v4(),
        metadata_hook: None,
        cancel: CancellationToken::new(),
        apalis_handle: fixture.scheduler_backend.clone(),
        meta: fixture.storage.clone(),
    }));
    let base = AnthropicOAuthSignerFactory::for_upstream_name(
        fixture.storage.clone(),
        fixture.aead.clone(),
        "long-lived",
        fixture.clock.clone(),
    );
    let factory = AnthropicOAuthSignerFactoryWithLazyRefresh::new(base, lazy, upstream_id);
    let signer = cc_lb_upstream::SignerFactory::build(
        &factory,
        &Upstream::AnthropicDirect { base_url: None },
    )
    .await
    .expect("signer");

    let result = sign_request(signer.as_ref(), shaped_request()).await;

    match result {
        Err(SignerError::ExpiredToken { .. }) => {}
        Ok(_) => panic!("long-lived credential must not be refreshed or re-signed"),
        Err(other) => panic!("expected ExpiredToken, got: {other:?}"),
    }
    assert_eq!(
        refresh_history_len(&fixture.fake_base).await,
        0,
        "long-lived credential must never reach the token endpoint"
    );
    let record = UpstreamStore::get_by_id(fixture.storage.as_ref(), upstream_id)
        .await
        .expect("upstream read")
        .expect("upstream exists");
    let stored = record
        .oauth_credentials
        .as_ref()
        .expect("oauth credentials present")
        .decrypt(fixture.aead.as_ref(), upstream_id.as_bytes())
        .expect("oauth credentials decrypt");
    assert_eq!(stored.access_token, initial_access_token);
    assert_eq!(
        UpstreamStore::read_oauth_token_generation(fixture.storage.as_ref(), upstream_id)
            .await
            .expect("token generation read"),
        Some(initial_generation),
        "long-lived credential generation must not advance"
    );
}

async fn routable_upstream_ids(fixture: &Fixture, principal: &str) -> Vec<Uuid> {
    let runtime = Arc::new(WasmtimeRuntime::with_defaults().expect("engine build"));
    let view = build_dynamic_view(
        fixture.stores.as_ref(),
        None,
        None,
        fixture.aead.clone(),
        None,
        0,
        &runtime,
        fixture._dir.path(),
        Arc::new(cc_lb_server::SubscriptionQuotaCache::new()),
        30,
        Arc::new(cc_lb_control::NoopPromptCacheObservationSink),
        1800,
        fixture.clock.clone(),
    )
    .await
    .expect("dynamic view builds");
    cc_lb_engine::build_candidates(
        &view,
        principal,
        cc_lb_engine::RequestKind::AnthropicMessages,
        &[],
        &std::collections::HashMap::new(),
        fixture.clock.as_ref(),
    )
    .into_iter()
    .map(|candidate| candidate.upstream_id)
    .collect()
}

#[tokio::test]
async fn long_lived_oauth_401_persists_reconnect_required_until_reconnect() {
    let fixture = Fixture::new_without_scheduler(AppConfig::default()).await;
    fixture.create_principal("long-lived-principal").await;
    let expires_at = now_secs(fixture.clock.as_ref()) + 86_400;
    let tokens = initial_tokens(&fixture.fake_base).await;
    let upstream_id = fixture
        .create_oauth_upstream_with_tokens("long-lived-401", expires_at, tokens, None, true)
        .await;
    let factory = AnthropicOAuthSignerFactory::for_upstream_name(
        fixture.storage.clone(),
        fixture.aead.clone(),
        "long-lived-401",
        fixture.clock.clone(),
    );
    let upstream = Upstream::AnthropicDirect { base_url: None };
    assert_eq!(
        routable_upstream_ids(&fixture, "long-lived-principal").await,
        vec![upstream_id]
    );

    // Given a long-lived credential the provider rejects with 401.
    let signer = cc_lb_upstream::SignerFactory::build(&factory, &upstream)
        .await
        .expect("signer");
    let decision = signer
        .on_unauthorized(&cc_lb_upstream::UpstreamError::Unauthorized {
            status: StatusCode::UNAUTHORIZED,
            body: None,
        })
        .await;

    // Then the rejection is terminal and persisted as reconnect-required.
    assert!(matches!(decision, cc_lb_upstream::RetryDecision::Fail));
    let record = UpstreamStore::get_by_id(fixture.storage.as_ref(), upstream_id)
        .await
        .expect("upstream read")
        .expect("upstream exists");
    assert_eq!(record.last_apply_error.as_deref(), Some("status_401"));
    assert_eq!(
        refresh_history_len(&fixture.fake_base).await,
        0,
        "a long-lived credential is never rotated"
    );

    // And the next request neither routes to it nor signs with it.
    assert!(
        routable_upstream_ids(&fixture, "long-lived-principal")
            .await
            .is_empty()
    );
    match cc_lb_upstream::SignerFactory::build(&factory, &upstream).await {
        Err(SignerError::ExpiredToken { .. }) => {}
        Ok(_) => panic!("a reconnect-required long-lived credential must not sign"),
        Err(other) => panic!("expected ExpiredToken, got: {other:?}"),
    }

    // When the operator reconnects, the state clears and routing resumes.
    let current = UpstreamStore::get_by_id(fixture.storage.as_ref(), upstream_id)
        .await
        .expect("upstream read")
        .expect("upstream exists");
    let reconnected = initial_tokens(&fixture.fake_base).await;
    let replacement = encrypted(
        &fixture.aead,
        upstream_id,
        &OAuthTokenBundle {
            access_token: reconnected.access_token,
            refresh_token: reconnected.refresh_token,
            account_id: None,
            project_id: None,
            oauth_profile: Default::default(),
            expires_at_unix_secs: expires_at,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            scopes: vec!["messages".to_owned()],
            never_refresh: true,
            muse: None,
        },
    );
    UpstreamStore::store_oauth_tokens(
        fixture.storage.as_ref(),
        upstream_id,
        current.revision,
        replacement,
        true,
    )
    .await
    .expect("reconnected credential stored");
    let record = UpstreamStore::get_by_id(fixture.storage.as_ref(), upstream_id)
        .await
        .expect("upstream read")
        .expect("upstream exists");
    assert_eq!(record.last_apply_error, None);
    assert_eq!(
        routable_upstream_ids(&fixture, "long-lived-principal").await,
        vec![upstream_id]
    );
    cc_lb_upstream::SignerFactory::build(&factory, &upstream)
        .await
        .expect("reconnected credential signs");
}

#[tokio::test]
async fn long_lived_oauth_upstream_inside_soft_refresh_window_does_not_enqueue_refresh() {
    let fixture = Fixture::new().await;
    // Inside the soft-refresh buffer but still beyond the expiry skew: a
    // refreshing credential would enqueue a background refresh on sign here.
    let expires_at = now_secs(fixture.clock.as_ref()) + 120;
    let tokens = initial_tokens(&fixture.fake_base).await;
    let upstream_id = fixture
        .create_oauth_upstream_with_tokens("long-lived-soft", expires_at, tokens, None, true)
        .await;
    let handle = Arc::new(RecordingLazyRefresh::default());
    let base = AnthropicOAuthSignerFactory::for_upstream_name(
        fixture.storage.clone(),
        fixture.aead.clone(),
        "long-lived-soft",
        fixture.clock.clone(),
    );
    let factory =
        AnthropicOAuthSignerFactoryWithLazyRefresh::new(base, handle.clone(), upstream_id);
    let signer = cc_lb_upstream::SignerFactory::build(
        &factory,
        &Upstream::AnthropicDirect { base_url: None },
    )
    .await
    .expect("signer");

    let signed = sign_request(signer.as_ref(), shaped_request())
        .await
        .expect("long-lived credential still valid inside the soft window");
    assert!(signed.headers().get(AUTHORIZATION).is_some());
    // Drain the task the signer would have spawned for a refreshing credential.
    tokio::task::yield_now().await;

    assert_eq!(
        handle.calls(),
        0,
        "long-lived credential must never trigger a background refresh"
    );
    assert_eq!(refresh_history_len(&fixture.fake_base).await, 0);
}

#[tokio::test]
async fn long_lived_oauth_upstream_unauthorized_response_is_terminal() {
    let message_script = MessageScript::new();
    message_script.push_response(ScriptedMessageResponse::error(
        StatusCode::UNAUTHORIZED,
        "authentication_error",
        "long-lived token rejected",
    ));
    let fixture = Fixture::new_with_fake_config(AppConfig {
        message_script: Some(message_script.clone()),
        ..AppConfig::default()
    })
    .await;
    fixture.create_principal("oauth-principal").await;
    let key_store = Arc::new(KeyStore::new(fixture.storage.clone()));
    let (_key_record, key_secret) = key_store
        .create(
            "oauth-principal",
            CreateParams {
                label: "oauth-long-lived-401".to_owned(),
                description: None,
                expires_at_unix_secs: None,
                limit_overrides: Vec::new(),
            },
        )
        .await
        .expect("managed key created");
    let tokens = initial_tokens(&fixture.fake_base).await;
    let initial_access_token = tokens.access_token.clone();
    let upstream_id = fixture
        .create_oauth_upstream_with_tokens(
            "oauth-target",
            now_secs(fixture.clock.as_ref()) + 3600,
            tokens,
            Some(Url::parse(&fixture.fake_base).expect("fake url")),
            true,
        )
        .await;
    let handle = Arc::new(RecordingLazyRefresh::default());
    let lazy_handle: Arc<dyn LazyRefreshHandle> = handle.clone();
    let runtime = std::sync::Arc::new(WasmtimeRuntime::with_defaults().expect("engine build"));
    let view = build_dynamic_view(
        fixture.stores.as_ref(),
        None,
        None,
        fixture.aead.clone(),
        Some(lazy_handle),
        0,
        &runtime,
        fixture._dir.path(),
        Arc::new(cc_lb_server::SubscriptionQuotaCache::new()),
        30,
        Arc::new(cc_lb_control::NoopPromptCacheObservationSink),
        1800,
        fixture.clock.clone(),
    )
    .await
    .expect("dynamic view builds");
    let lifecycle = Lifecycle::new_with_dynamic_view(
        Arc::new(BuiltinAuthn::new(key_store, fixture.clock.clone())),
        Arc::new(DynamicViewHolder::new(view)),
        cc_lb_engine::make_default_dispatcher(50),
        LifecycleConfig::default(),
        fixture.clock.clone(),
    );

    let request = message_request(key_secret.expose());
    let auth = lifecycle
        .authenticate(request.headers())
        .await
        .expect("test request authenticates");
    let response = lifecycle
        .handle(request, &auth)
        .await
        .expect("lifecycle response");
    let status = response.status();
    let body = response
        .into_body()
        .collect()
        .await
        .expect("response body")
        .to_bytes();

    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "{}",
        String::from_utf8_lossy(&body)
    );
    assert_eq!(
        message_script.request_count(),
        1,
        "a rejected long-lived credential must not be retried"
    );
    assert_eq!(
        handle.calls(),
        0,
        "long-lived credential must never reach the refresh handle"
    );
    assert_eq!(refresh_history_len(&fixture.fake_base).await, 0);
    let record = UpstreamStore::get_by_id(fixture.storage.as_ref(), upstream_id)
        .await
        .expect("upstream read")
        .expect("upstream exists");
    let stored = record
        .oauth_credentials
        .as_ref()
        .expect("oauth credentials present")
        .decrypt(fixture.aead.as_ref(), upstream_id.as_bytes())
        .expect("oauth credentials decrypt");
    assert_eq!(
        stored.access_token, initial_access_token,
        "long-lived access token must not rotate on 401"
    );
}

#[derive(Deserialize)]
struct InitialTokens {
    access_token: String,
    refresh_token: String,
}

async fn initial_tokens(base: &str) -> InitialTokens {
    let verifier = "verifier";
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut authorize_url = Url::parse(&format!("{base}/oauth/authorize")).expect("authorize url");
    authorize_url
        .query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", "test-client")
        .append_pair("redirect_uri", "http://localhost/callback")
        .append_pair("code_challenge", challenge.as_str())
        .append_pair("code_challenge_method", "S256");
    let authorize = raw_http("GET", authorize_url.as_str(), &[], &[])
        .await
        .expect("authorize");
    assert!(
        authorize.status.is_redirection(),
        "authorize status {}",
        authorize.status
    );
    let location = authorize
        .headers
        .get(LOCATION)
        .expect("location")
        .to_str()
        .expect("location str");
    let code = Url::parse(location)
        .expect("location url")
        .query_pairs()
        .find_map(|(name, value)| (name == "code").then(|| value.into_owned()))
        .expect("code");
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    serializer.append_pair("grant_type", "authorization_code");
    serializer.append_pair("client_id", "test-client");
    serializer.append_pair("redirect_uri", "http://localhost/callback");
    serializer.append_pair("code", &code);
    serializer.append_pair("code_verifier", verifier);
    let body = serializer.finish();
    let token = raw_http(
        "POST",
        &format!("{base}/oauth/token"),
        &[("content-type", "application/x-www-form-urlencoded")],
        body.as_bytes(),
    )
    .await
    .expect("token");
    assert!(token.status.is_success(), "token status {}", token.status);
    serde_json::from_slice(&token.body).expect("token json")
}

struct RawHttpResponse {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

async fn raw_http(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> std::io::Result<RawHttpResponse> {
    let url = Url::parse(url).expect("test url");
    let host = url.host_str().expect("test url host");
    let port = url.port_or_known_default().expect("test url port");
    let mut target = url.path().to_owned();
    if let Some(query) = url.query() {
        target.push('?');
        target.push_str(query);
    }
    let authority = if url.port().is_some() {
        format!("{host}:{port}")
    } else {
        host.to_owned()
    };
    let mut request = format!(
        "{method} {target} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        request.push_str(name);
        request.push_str(": ");
        request.push_str(value);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    let mut payload = request.into_bytes();
    payload.extend_from_slice(body);

    let mut stream = TcpStream::connect((host, port)).await?;
    stream.write_all(&payload).await?;
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).await?;
    parse_raw_response(&bytes)
}

fn parse_raw_response(bytes: &[u8]) -> std::io::Result<RawHttpResponse> {
    let header_end = bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "missing headers"))?;
    let head = String::from_utf8_lossy(&bytes[..header_end]);
    let mut lines = head.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "missing status"))?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .and_then(|code| StatusCode::from_u16(code).ok())
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid status"))?;
    let mut headers = HeaderMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let name = http::header::HeaderName::from_bytes(name.trim().as_bytes())
                .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
            let value = http::HeaderValue::from_str(value.trim())
                .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
            headers.insert(name, value);
        }
    }
    let body = &bytes[header_end + 4..];
    let body = if headers
        .get(http::header::TRANSFER_ENCODING)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("chunked"))
    {
        decode_chunked(body)?
    } else {
        body.to_vec()
    };
    Ok(RawHttpResponse {
        status,
        headers,
        body: Bytes::from(body),
    })
}

fn decode_chunked(mut bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut decoded = Vec::new();
    loop {
        let line_end = bytes
            .windows(2)
            .position(|window| window == b"\r\n")
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "chunk size"))?;
        let size_text = std::str::from_utf8(&bytes[..line_end])
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        let size = usize::from_str_radix(size_text.trim(), 16)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        bytes = &bytes[line_end + 2..];
        if size == 0 {
            return Ok(decoded);
        }
        if bytes.len() < size + 2 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "chunk body",
            ));
        }
        decoded.extend_from_slice(&bytes[..size]);
        bytes = &bytes[size + 2..];
    }
}

async fn spawn_fake_anthropic(config: AppConfig) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind fake");
    let addr = listener.local_addr().expect("fake addr");
    tokio::spawn(async move {
        axum::serve(listener, fake_anthropic_app(config))
            .await
            .expect("fake server")
    });
    addr
}

async fn refresh_history_len(base: &str) -> usize {
    let response = raw_http("GET", &format!("{base}/__refresh_history"), &[], &[])
        .await
        .expect("history");
    let body: Value = serde_json::from_slice(&response.body).expect("history json");
    body["refreshes"].as_array().expect("refreshes").len()
}

/// Records every `LazyRefreshHandle` invocation so tests can prove a
/// long-lived credential never reaches the refresh path.
#[derive(Default)]
struct RecordingLazyRefresh {
    calls: AtomicUsize,
}

impl RecordingLazyRefresh {
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl LazyRefreshHandle for RecordingLazyRefresh {
    async fn refresh_one(&self, _upstream_id: Uuid) -> Result<(), LazyRefreshError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn enqueue_only(&self, _upstream_id: Uuid) -> Result<(), LazyRefreshError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

async fn sqlite_scheduler_backend(path: &std::path::Path, clock: ClockHandle) -> SchedulerBackend {
    use std::str::FromStr as _;

    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    let database_url = format!("sqlite://{}", path.display());
    let options = SqliteConnectOptions::from_str(&database_url)
        .expect("scheduler sqlite URL parses")
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("scheduler sqlite opens");
    apalis_sqlite::SqliteStorage::setup(&pool)
        .await
        .expect("scheduler sqlite initializes");
    cc_lb_scheduler::migrations::apply_post_setup_migrations(&pool)
        .await
        .expect("scheduler post-setup migrations apply");
    SchedulerBackend::Sqlite(SqliteSchedulerBackend::new(pool, clock))
}

fn spawn_oauth_refresh_worker(
    backend: SchedulerBackend,
    storage: Arc<Storage>,
    aead: Arc<AeadService>,
    oauth_cfg: Arc<AnthropicOAuthConfig>,
    clock: ClockHandle,
) -> (CancellationToken, JoinHandle<()>) {
    let cancel = CancellationToken::new();
    let handler_clock = clock.clone();
    let worker = cc_lb_scheduler::worker::build_adaptive_worker(
        &backend,
        SchedulerCtx::new(
            cc_lb_config::SchedulerConfig::default(),
            Arc::new({
                let backend = backend.clone();
                move |job| {
                    let backend = backend.clone();
                    let storage = storage.clone();
                    let aead = aead.clone();
                    let oauth_cfg = oauth_cfg.clone();
                    let clock = handler_clock.clone();
                    Box::pin(async move {
                        dispatch_oauth_refresh_job(backend, storage, aead, oauth_cfg, clock, job)
                            .await
                    })
                }
            }),
            Arc::new(|_job| Box::pin(async { Ok(JobOutcome::Done) })),
            clock,
        ),
    )
    .expect("entity worker builds");
    let worker_cancel = cancel.clone();
    let task = tokio::spawn(async move {
        if let Err(error) = worker.run_until_cancelled(worker_cancel).await {
            panic!("oauth refresh worker failed: {error}");
        }
    });
    (cancel, task)
}

async fn dispatch_oauth_refresh_job(
    backend: SchedulerBackend,
    storage: Arc<Storage>,
    aead: Arc<AeadService>,
    oauth_cfg: Arc<AnthropicOAuthConfig>,
    clock: ClockHandle,
    job: AdaptiveJob,
) -> SchedulerResult<JobOutcome> {
    let AdaptiveJob::OAuthRefresh(job) = job else {
        return Ok(JobOutcome::Done);
    };
    let now = now_secs(clock.as_ref());
    let refresh_clock = clock.clone();
    let storage_for_next = Arc::clone(&storage);
    OAuthRefreshJobHandler::new(TestOAuthRefreshUpstreams { storage }, Uuid::new_v4())
        .handle(
            job,
            now,
            move |upstream| refresh_tokens(aead, oauth_cfg, refresh_clock, upstream),
            {
                let backend = backend.clone();
                move |metadata_job| enqueue_metadata_refresh(backend.clone(), metadata_job)
            },
            move |upstream_id, refresh_times: OAuthRefreshTimes| {
                let storage = Arc::clone(&storage_for_next);
                async move {
                    let generation =
                        UpstreamStore::read_oauth_token_generation(storage.as_ref(), upstream_id)
                            .await
                            .map_err(storage_scheduler_error)?
                            .unwrap_or(1);
                    enqueue_next_oauth_refresh(
                        backend,
                        upstream_id,
                        generation,
                        refresh_times.expires_at_unix_secs,
                    )
                    .await
                }
            },
        )
        .await
}

#[derive(Clone)]
struct TestOAuthRefreshUpstreams {
    storage: Arc<Storage>,
}

impl OAuthRefreshUpstreams for TestOAuthRefreshUpstreams {
    async fn get_by_id(&self, id: Uuid) -> SchedulerResult<Option<UpstreamRecord>> {
        UpstreamStore::get_by_id(self.storage.as_ref(), id)
            .await
            .map_err(storage_scheduler_error)
    }

    async fn complete_refresh(
        &self,
        id: Uuid,
        holder: Uuid,
        tokens: EncryptedOAuthTokens,
    ) -> SchedulerResult<UpstreamRecord> {
        UpstreamStore::complete_refresh(self.storage.as_ref(), id, holder, tokens)
            .await
            .map_err(storage_scheduler_error)
    }
}

async fn refresh_tokens(
    aead: Arc<AeadService>,
    oauth_cfg: Arc<AnthropicOAuthConfig>,
    clock: ClockHandle,
    upstream: UpstreamRecord,
) -> SchedulerResult<RefreshOutcome> {
    let previous = upstream
        .oauth_credentials
        .as_ref()
        .ok_or_else(|| SchedulerError::Job("missing oauth credentials".to_owned()))?
        .decrypt(aead.as_ref(), upstream.id.as_bytes())
        .map_err(|error| SchedulerError::Job(error.to_string()))?;
    if previous.never_refresh {
        // Long-lived credentials must never reach the token endpoint; mirror
        // SchedulerDispatch::refresh_upstream.
        return Ok(RefreshOutcome::NotRefreshable);
    }
    let response = request_refresh(oauth_cfg.as_ref(), previous.refresh_token.as_str()).await?;
    let refreshed = refreshed_token_parts(
        ExistingTokenParts {
            refresh_token: previous.refresh_token,
            refresh_token_expires_at_unix_secs: None,
            scopes: previous.scopes,
        },
        response,
        now_secs(clock.as_ref()),
    );
    let expires_at_unix_secs = refreshed.expires_at_unix_secs;
    let encrypted_tokens = EncryptedOAuthTokens::encrypt(
        aead.as_ref(),
        &OAuthTokenBundle {
            access_token: refreshed.access_token,
            refresh_token: refreshed.refresh_token,
            account_id: previous.account_id,
            project_id: previous.project_id,
            oauth_profile: previous.oauth_profile,
            expires_at_unix_secs,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            scopes: refreshed.scopes,
            never_refresh: previous.never_refresh,
            muse: None,
        },
        upstream.id.as_bytes(),
    )
    .map_err(|error| SchedulerError::Job(error.to_string()))?;
    Ok(RefreshOutcome::Refreshed(RefreshedOAuthTokens {
        encrypted_tokens,
        refresh_times: OAuthRefreshTimes {
            expires_at_unix_secs,
            due_at_unix_secs: expires_at_unix_secs - 300,
        },
    }))
}

async fn request_refresh(
    oauth_cfg: &AnthropicOAuthConfig,
    refresh_token: &str,
) -> SchedulerResult<TokenEndpointResponse> {
    let body = refresh_token_form_body(oauth_cfg.client_id.as_str(), refresh_token);
    let response = raw_http(
        "POST",
        oauth_cfg.token_url.as_str(),
        &[("content-type", "application/x-www-form-urlencoded")],
        body.as_bytes(),
    )
    .await
    .map_err(|error| SchedulerError::Job(error.to_string()))?;
    if !response.status.is_success() {
        return Err(SchedulerError::Job(format!(
            "token endpoint returned {}",
            response.status
        )));
    }
    parse_token_endpoint_response(&response.body)
        .map_err(|error| SchedulerError::Job(error.to_string()))
}

async fn enqueue_metadata_refresh(
    backend: SchedulerBackend,
    job: MetadataRefreshJob,
) -> SchedulerResult<()> {
    backend.push_job(AdaptiveJob::MetadataRefresh(job)).await
}

async fn enqueue_next_oauth_refresh(
    backend: SchedulerBackend,
    upstream_id: Uuid,
    expected_generation: u64,
    expires_at_unix_secs: u64,
) -> SchedulerResult<()> {
    let job =
        OAuthRefreshJob::for_credential(upstream_id, expected_generation, expires_at_unix_secs);
    let idempotency_key = job.generation_idempotency_key(expected_generation, expires_at_unix_secs);
    let task = SchedulerPushTask {
        args: AdaptiveJob::OAuthRefresh(job),
        idempotency_key: Some(idempotency_key),
        run_at_unix_secs: Some(expires_at_unix_secs - 300),
        max_attempts: None,
    };
    match backend.push_adaptive_task(task).await {
        Ok(()) | Err(SchedulerError::Conflict(_)) => Ok(()),
        Err(error) => Err(error),
    }
}

fn storage_scheduler_error(error: cc_lb_storage_api::StorageError) -> SchedulerError {
    SchedulerError::Job(error.to_string())
}

fn encrypted(
    aead: &AeadService,
    upstream_id: Uuid,
    bundle: &OAuthTokenBundle,
) -> EncryptedOAuthTokens {
    EncryptedOAuthTokens::encrypt(aead, bundle, upstream_id.as_bytes()).expect("encrypt")
}

fn now_secs(clock: &dyn Clock) -> u64 {
    clock
        .now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn shaped_request() -> ShapedRequest {
    let ctx = DialectShapeContext {
        request_id: "req-1".to_owned(),
        downstream_headers: HeaderMap::new(),
        method: Method::POST,
        path: "/v1/messages".to_owned(),
        query: None,
        body_bytes: Bytes::from_static(b"{}"),
    };
    let principal = cc_lb_domain::Principal {
        id: "principal".to_owned(),
        kind: cc_lb_domain::PrincipalKind::OAuthSubject,
    };
    shape_request(
        &DirectDialect,
        &ctx,
        &Upstream::AnthropicDirect { base_url: None },
        &principal,
    )
    .expect("shape")
}

fn message_request(api_key: &str) -> Request<Bytes> {
    Request::builder()
        .method(Method::POST)
        .uri("/v1/messages")
        .header("x-api-key", api_key)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .body(Bytes::from_static(
            br#"{"model":"claude-3-5-sonnet-20241022","max_tokens":16,"messages":[{"role":"user","content":"hi"}]}"#,
        ))
        .expect("request builds")
}

struct DirectDialect;

impl UpstreamDialect for DirectDialect {
    fn shape(
        &self,
        _ctx: &DialectShapeContext,
        _upstream: &Upstream,
        _principal: &cc_lb_domain::Principal,
        builder: &mut ShapedRequestBuilder,
    ) -> Result<ShapedRequest, DialectError> {
        Ok(builder.shaped_request(
            Url::parse("https://api.anthropic.com/v1/messages").expect("url"),
            Method::POST,
            HeaderMap::new(),
            Bytes::from_static(b"{}"),
        ))
    }
}
