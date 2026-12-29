#![allow(dead_code)]

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header};
use axum::{Router, body::Body};
use cc_lb_clock::{ClockHandle, SystemClock};
use cc_lb_config::{AdminAuthConfig, AdminAuthProviderConfig, Config, DEFAULT_ADMIN_TOKEN_ENV};
use cc_lb_control::api_keys::principal_view::PrincipalView;
use cc_lb_control::{DynamicViewBuilder, DynamicViewHolder, UpstreamStatusSnapshot};
use cc_lb_domain::Upstream;
use cc_lb_storage_api::MetaStore;
use cc_lb_storage_sqlite::{SqliteStorage, open_sqlite, open_sqlite_existing};
use cc_lb_upstream::{ApiKeyAwareSignerFactory, SignerFactory};
use http_body_util::BodyExt;
use sqlx::Connection as _;
use tower::ServiceExt;

fn system_clock() -> ClockHandle {
    Arc::new(SystemClock)
}

pub fn static_token_config() -> AdminAuthProviderConfig {
    AdminAuthProviderConfig::StaticToken {
        id: "test-static-token".to_owned(),
        token_env: DEFAULT_ADMIN_TOKEN_ENV.to_owned(),
    }
}

pub fn with_default_admin_profile(mut config: Config) -> Config {
    if config.admin.auth.providers.is_empty() {
        config.admin.auth.providers.push(static_token_config());
    }
    config
}

pub async fn seed_default_admin_policy(storage: &dyn cc_lb_storage_api::Storage, now: u64) {
    let config = with_default_admin_profile(Config::default());
    cc_lb_admin::rbac::reconcile_startup(storage, &config.admin.auth, now)
        .await
        .expect("initialize test admin policy");
}

pub fn key_store(storage: Arc<SqliteStorage>) -> Arc<cc_lb_control::api_keys::key_store::KeyStore> {
    Arc::new(cc_lb_control::api_keys::key_store::KeyStore::new(storage))
}

pub fn dynamic_view_holder(config: &Config) -> Arc<DynamicViewHolder> {
    let principal_view = Arc::new(PrincipalView::from_db(
        &[],
        std::collections::HashMap::new(),
    ));
    Arc::new(DynamicViewHolder::new(
        DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(NoopSignerFactory))
            .principal_view(principal_view)
            .upstream_status_snapshot(Arc::new(UpstreamStatusSnapshot::default()))
            .subscription_quota_routing_max_staleness_secs(
                config.subscription_quota.routing_max_staleness_secs,
            )
            .build(),
    ))
}

struct NoopSignerFactory;

impl ApiKeyAwareSignerFactory for NoopSignerFactory {
    fn with_router_choice(&self, _router_chosen_upstream_name: String) -> Arc<dyn SignerFactory> {
        Arc::new(NoopSignerFactory)
    }
}

#[async_trait]
impl SignerFactory for NoopSignerFactory {
    async fn build(
        &self,
        _upstream: &Upstream,
    ) -> Result<Arc<dyn cc_lb_upstream::Signer>, cc_lb_upstream::SignerError> {
        Err(cc_lb_upstream::SignerError::MissingCredentials {
            reason: "noop test signer factory".to_owned(),
        })
    }
}

pub struct SpawnedAdminServer {
    pub _dir: tempfile::TempDir,
    pub storage: Arc<SqliteStorage>,
    pub dynamic_view: Arc<DynamicViewHolder>,
    pub client: AdminClient,
}

#[derive(Clone)]
pub struct AdminClient {
    app: Router,
    token: String,
}

pub fn static_token_provider(token: &str) -> Arc<dyn cc_lb_admin::auth::AdminAuthProvider> {
    Arc::new(TestStaticTokenProvider {
        token: token.to_owned(),
    })
}

pub fn static_token_auth(token: &str) -> Arc<cc_lb_admin::auth::AdminAuthenticator> {
    Arc::new(cc_lb_admin::auth::AdminAuthenticator::new(vec![
        static_token_provider(token),
    ]))
}

struct TestStaticTokenProvider {
    token: String,
}

#[async_trait]
impl cc_lb_admin::auth::AdminAuthProvider for TestStaticTokenProvider {
    fn id(&self) -> &str {
        "test-static-token"
    }

    fn is_static_token(&self) -> bool {
        true
    }

    async fn authenticate(&self, headers: &HeaderMap) -> cc_lb_admin::auth::ProviderOutcome {
        let Some(token) = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
        else {
            return cc_lb_admin::auth::ProviderOutcome::NotPresent;
        };
        if token != self.token {
            return cc_lb_admin::auth::ProviderOutcome::Rejected("static_token_mismatch");
        }
        cc_lb_admin::auth::ProviderOutcome::Verified(cc_lb_admin::auth::AdminIdentity {
            authority: "static-token".to_owned(),
            subject: self.id().to_owned(),
            kind: cc_lb_admin::auth::AdminActorKind::BreakGlass,
            provider_id: self.id().to_owned(),
            email: None,
            display_name: Some("Test admin token".to_owned()),
            groups: Vec::new(),
            expires_at_unix_secs: None,
            view_as_role: None,
        })
    }
}

pub fn test_build_info() -> cc_lb_admin::AdminBuildInfo {
    cc_lb_admin::AdminBuildInfo {
        git_sha: "test-git-sha",
        rustc: "test-rustc",
        profile: "test-profile",
        target: "test-target",
    }
}

pub async fn spawn_admin_server() -> SpawnedAdminServer {
    spawn_admin_server_with_clock(system_clock()).await
}

pub async fn spawn_admin_server_with_auth(
    admin_auth: Arc<cc_lb_admin::auth::AdminAuthenticator>,
) -> SpawnedAdminServer {
    spawn_admin_server_with_clock_and_auth(system_clock(), admin_auth).await
}

pub async fn spawn_admin_server_with_clock(clock: ClockHandle) -> SpawnedAdminServer {
    spawn_admin_server_with_clock_and_auth(clock, static_token_auth("test-token")).await
}

pub async fn spawn_admin_server_with_clock_and_auth(
    clock: ClockHandle,
    admin_auth: Arc<cc_lb_admin::auth::AdminAuthenticator>,
) -> SpawnedAdminServer {
    spawn_admin_server_with_config_clock_and_auth(
        with_default_admin_profile(Config::default()),
        clock,
        admin_auth,
    )
    .await
}

pub async fn spawn_admin_server_with_config(config: Config) -> SpawnedAdminServer {
    spawn_admin_server_with_config_clock_and_auth(
        with_default_admin_profile(config),
        system_clock(),
        static_token_auth("test-token"),
    )
    .await
}

pub async fn spawn_admin_server_with_profile(
    admin_auth: Arc<cc_lb_admin::auth::AdminAuthenticator>,
    profile: AdminAuthConfig,
) -> SpawnedAdminServer {
    let mut config = Config::default();
    config.admin.auth = profile;
    spawn_admin_server_with_config_clock_and_auth(config, system_clock(), admin_auth).await
}

pub async fn spawn_admin_server_with_config_clock_and_auth(
    config: Config,
    clock: ClockHandle,
    admin_auth: Arc<cc_lb_admin::auth::AdminAuthenticator>,
) -> SpawnedAdminServer {
    let dir = tempfile::tempdir().expect("temp admin server dir");
    let storage =
        Arc::new(templated_sqlite_storage(&dir.path().join("admin.sqlite"), clock.clone()).await);
    cc_lb_admin::rbac::reconcile_startup(
        storage.as_ref(),
        &config.admin.auth,
        cc_lb_clock::unix_secs(clock.now()),
    )
    .await
    .expect("initialize test admin policy");
    let dynamic_view = dynamic_view_holder(&config);
    let state = cc_lb_admin::AdminState {
        config_path: None,
        build: test_build_info(),
        startup_config_overrides: Default::default(),
        storage: Some(storage.clone()),
        key_store: Some(key_store(storage.clone())),
        aead: Arc::new(test_aead()),
        lifecycle: None,
        lazy_refresher: None,
        runtime: None,
        data_dir: None,
        warmup_dialect_dispatcher: None,
        warmup_window_verifier: None,
        limit_reset_usage_refresh: None,
        dynamic_view: dynamic_view.clone(),
        config: Arc::new(config),
        dynamic_view_rebinder: None,
        scheduler: None,
        admin_auth,
        start_time: std::time::Instant::now(),
        event_bus: None,
        storage_tail: cc_lb_admin::events::storage_tail_channel(),
        clock,
        anthropic_org_api: cc_lb_control::anthropic_api_key::AnthropicOrgApi::production()
            .expect("production Anthropic origin parses"),
        post_commit_tracker: Default::default(),
    };
    SpawnedAdminServer {
        _dir: dir,
        storage,
        dynamic_view,
        client: AdminClient {
            app: cc_lb_admin::router(state),
            token: "test-token".to_owned(),
        },
    }
}

pub fn set_dynamic_principal(dynamic_view: &DynamicViewHolder, principal_id: &str) {
    let principal_view = Arc::new(PrincipalView::for_tests(
        principal_id,
        true,
        Vec::new(),
        Vec::new(),
        std::collections::HashMap::new(),
    ));
    let view = DynamicViewBuilder::new(dynamic_view.generation().saturating_add(1))
        .signer_factory(Arc::new(NoopSignerFactory))
        .principal_view(principal_view)
        .upstream_status_snapshot(Arc::new(UpstreamStatusSnapshot::default()))
        .build();
    dynamic_view.store(view);
}

pub async fn sqlite_storage(dir: &std::path::Path, filename: &str) -> Arc<SqliteStorage> {
    sqlite_storage_with_clock(dir, filename, system_clock()).await
}

pub async fn templated_sqlite_storage(path: &std::path::Path, clock: ClockHandle) -> SqliteStorage {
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
                .expect("build admin template sqlite runtime");
            rt.block_on(async {
                let dir = tempfile::tempdir().expect("admin template sqlite dir");
                let template_path = dir.path().join("template.sqlite");
                let url = format!("sqlite://{}", template_path.display());
                let storage = open_sqlite(&url, Arc::new(SystemClock))
                    .await
                    .expect("open admin template sqlite");
                storage
                    .initialize()
                    .await
                    .expect("initialize admin template sqlite");
                storage.pool().close().await;
                let mut conn = sqlx::SqliteConnection::connect(&url)
                    .await
                    .expect("connect admin template sqlite for checkpoint");
                sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
                    .execute(&mut conn)
                    .await
                    .expect("checkpoint admin template sqlite");
                sqlx::query("PRAGMA journal_mode = DELETE")
                    .execute(&mut conn)
                    .await
                    .expect("switch admin template sqlite journal mode");
                conn.close().await.expect("close admin template sqlite");
                std::fs::read(&template_path).expect("read admin template sqlite bytes")
            })
        })
        .join()
        .expect("admin template sqlite thread");
        if let Some(shared) = std::env::var_os("CC_LB_SQLITE_TEMPLATE_PATH")
            && !shared.is_empty()
        {
            let shared_path = std::path::PathBuf::from(shared);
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
    std::fs::write(path, bytes).expect("write admin templated sqlite");
    let url = format!("sqlite://{}", path.display());
    open_sqlite_existing(&url, clock)
        .await
        .expect("admin templated sqlite opens")
}

/// Runs `scenario` on an isolated PostgreSQL database, or skips it without `CI_POSTGRES_URL`.
pub async fn run_on_postgres<F, Fut>(scenario: F)
where
    F: FnOnce(Arc<cc_lb_storage_postgres::PostgresStorage>) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let Ok(url) = std::env::var("CI_POSTGRES_URL") else {
        eprintln!("skip: CI_POSTGRES_URL is required for the PostgreSQL run");
        return;
    };
    let isolated = crate::pg_template_helper::IsolatedPg::create_templated(&url)
        .await
        .expect("create isolated postgres database");
    let storage = Arc::new(cc_lb_storage_postgres::PostgresStorage::new(
        isolated.pool(4).await.expect("isolated pool"),
        system_clock(),
    ));
    let scenario_storage = storage.clone();
    let outcome = tokio::spawn(async move {
        scenario_storage.initialize().await.expect("initialize");
        seed_default_admin_policy(scenario_storage.as_ref(), 1_800_000_000).await;
        scenario(scenario_storage).await;
    })
    .await;
    storage.pool().close().await;
    isolated
        .drop()
        .await
        .expect("drop isolated postgres database");
    if let Err(error) = outcome {
        std::panic::resume_unwind(error.into_panic());
    }
}

/// The key every admin test server seals credentials with.
pub fn test_aead() -> cc_lb_aead::AeadService {
    cc_lb_aead::AeadService::from_master_key([0; 32])
}

/// A stored sign-in that opens with the admin test key.
pub fn sealed_oauth_tokens(upstream_id: uuid::Uuid) -> cc_lb_storage_api::OAuthTokensCreate {
    let bundle = cc_lb_aead::OAuthTokenBundle {
        access_token: "access".to_owned(),
        refresh_token: "refresh".to_owned(),
        expires_at_unix_secs: 4_000_000_000,
        issued_at_unix_secs: None,
        refresh_token_expires_at_unix_secs: None,
        account_id: None,
        project_id: Some("test-project".to_owned()),
        oauth_profile: Default::default(),
        scopes: Vec::new(),
        never_refresh: false,
        muse: None,
    };
    cc_lb_storage_api::OAuthTokensCreate {
        tokens: cc_lb_aead::EncryptedOAuthTokens::encrypt(
            &test_aead(),
            &bundle,
            upstream_id.as_bytes(),
        )
        .expect("seal test sign-in"),
        never_refresh: false,
    }
}

/// Creates an Anthropic subscription upstream that is able to serve.
pub async fn create_connected_oauth_upstream(
    server: &SpawnedAdminServer,
    name: &str,
) -> uuid::Uuid {
    use cc_lb_storage_api::{UpstreamStore, UpstreamUpdate};

    let (status, _, body) = server
        .client
        .post_json(
            "/admin/v1/upstreams",
            serde_json::json!({ "name": name, "kind": "anthropic_oauth" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let id: uuid::Uuid = body["id"]
        .as_str()
        .expect("created upstream has id")
        .parse()
        .expect("created upstream id is uuid");
    let record = UpstreamStore::get_by_id(server.storage.as_ref(), id)
        .await
        .expect("read upstream")
        .expect("upstream exists");
    UpstreamStore::update(
        server.storage.as_ref(),
        id,
        record.revision,
        UpstreamUpdate {
            oauth_tokens: Some(sealed_oauth_tokens(id)),
            ..UpstreamUpdate::default()
        },
    )
    .await
    .expect("connect upstream");
    id
}

pub async fn sqlite_storage_with_clock(
    dir: &std::path::Path,
    filename: &str,
    clock: ClockHandle,
) -> Arc<SqliteStorage> {
    let now = cc_lb_clock::unix_secs(clock.now());
    let storage = Arc::new(templated_sqlite_storage(&dir.join(filename), clock).await);
    seed_default_admin_policy(storage.as_ref(), now).await;
    storage
}

impl SpawnedAdminServer {
    /// Sends a request that must be refused because of `field` and must leave no audit row.
    pub async fn assert_field_refused(
        &self,
        method: &str,
        uri: &str,
        body: serde_json::Value,
        if_match: Option<&str>,
        field: Option<&str>,
    ) -> serde_json::Value {
        let headers: Vec<_> = if_match
            .map(|tag| (header::IF_MATCH.as_str(), tag))
            .into_iter()
            .collect();
        let audited = self.audit_len().await;
        let request = body.to_string();
        let (status, _, response) = self.client.json(method, uri, Some(body), &headers).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{method} {uri} {request}: {response}"
        );
        assert_eq!(
            response["error"], "validation_failed",
            "{method} {uri} {request}: {response}"
        );
        assert_eq!(
            response["field"],
            serde_json::json!(field),
            "{method} {uri} {request}: {response}"
        );
        assert_eq!(
            self.audit_len().await,
            audited,
            "{method} {uri} {request} left an audit row"
        );
        response
    }

    pub async fn audit_len(&self) -> usize {
        use cc_lb_storage_api::{AuditQueryScope, AuditStore};

        self.storage
            .query_recent_audit(AuditQueryScope::All, 0, u64::MAX, 1000, true)
            .await
            .expect("read audit rows")
            .len()
    }
}

impl AdminClient {
    pub async fn json(
        &self,
        method: &str,
        uri: &str,
        body: Option<serde_json::Value>,
        headers: &[(&str, &str)],
    ) -> (StatusCode, HeaderMap, serde_json::Value) {
        self.request(method, uri, body, headers, true).await
    }

    pub async fn json_without_bearer(
        &self,
        method: &str,
        uri: &str,
        body: Option<serde_json::Value>,
        headers: &[(&str, &str)],
    ) -> (StatusCode, HeaderMap, serde_json::Value) {
        self.request(method, uri, body, headers, false).await
    }

    async fn request(
        &self,
        method: &str,
        uri: &str,
        body: Option<serde_json::Value>,
        headers: &[(&str, &str)],
        with_bearer: bool,
    ) -> (StatusCode, HeaderMap, serde_json::Value) {
        let mut builder = Request::builder()
            .method(Method::from_bytes(method.as_bytes()).expect("valid method"))
            .uri(uri);
        if with_bearer {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {}", self.token));
        }
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let request_body = match body {
            Some(value) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(&value).expect("json body serializes"))
            }
            None => Body::empty(),
        };
        let response = self
            .app
            .clone()
            .oneshot(builder.body(request_body).expect("request builds"))
            .await
            .expect("admin request succeeds");
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body collects")
            .to_bytes();
        let value = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("response is json")
        };
        (status, headers, value)
    }

    pub async fn get(&self, uri: &str) -> (StatusCode, HeaderMap, serde_json::Value) {
        self.json("GET", uri, None, &[]).await
    }

    pub async fn get_without_auth(&self, uri: &str) -> (StatusCode, HeaderMap, serde_json::Value) {
        let response = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(uri)
                    .body(Body::empty())
                    .expect("request builds"),
            )
            .await
            .expect("admin request succeeds");
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body collects")
            .to_bytes();
        let value = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("response is json")
        };
        (status, headers, value)
    }

    pub async fn delete(
        &self,
        uri: &str,
        if_match: &str,
    ) -> (StatusCode, HeaderMap, serde_json::Value) {
        self.json(
            "DELETE",
            uri,
            None,
            &[(header::IF_MATCH.as_str(), if_match)],
        )
        .await
    }

    pub async fn post_json(
        &self,
        uri: &str,
        body: serde_json::Value,
    ) -> (StatusCode, HeaderMap, serde_json::Value) {
        self.json("POST", uri, Some(body), &[]).await
    }

    pub async fn send_raw(
        &self,
        method: &str,
        uri: &str,
        content_type: &str,
        body: &'static str,
    ) -> (StatusCode, HeaderMap, bytes::Bytes) {
        let response = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header(header::AUTHORIZATION, format!("Bearer {}", self.token))
                    .header(header::CONTENT_TYPE, content_type)
                    .body(Body::from(body))
                    .expect("request builds"),
            )
            .await
            .expect("admin request succeeds");
        let status = response.status();
        let headers = response.headers().clone();
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body collects")
            .to_bytes();
        (status, headers, body)
    }

    pub async fn post_with_if_match(
        &self,
        uri: &str,
        if_match: &str,
    ) -> (StatusCode, HeaderMap, serde_json::Value) {
        self.json("POST", uri, None, &[(header::IF_MATCH.as_str(), if_match)])
            .await
    }

    pub async fn put_json(
        &self,
        uri: &str,
        body: serde_json::Value,
        if_match: Option<&str>,
    ) -> (StatusCode, HeaderMap, serde_json::Value) {
        let headers = if_match
            .map(|value| vec![(header::IF_MATCH.as_str(), value)])
            .unwrap_or_default();
        self.json("PUT", uri, Some(body), &headers).await
    }

    pub fn header_str<'a>(&self, headers: &'a HeaderMap, name: &'static str) -> &'a str {
        headers
            .get(name)
            .and_then(|value: &HeaderValue| value.to_str().ok())
            .expect("response header exists")
    }
}
