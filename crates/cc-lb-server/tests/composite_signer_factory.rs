use std::sync::Arc;

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderValue, Method};
use cc_lb_aead::{AeadService, EncryptedOAuthTokens, OAuthTokenBundle};
use cc_lb_config::{AntigravityOAuthConfig, GeminiOAuthConfig};
use cc_lb_domain::{Principal, PrincipalKind, Upstream};
use cc_lb_runtime_wasmtime::WasmtimeRuntime;
use cc_lb_server::dynamic_view_builder::{Stores, build_dynamic_view};
use cc_lb_signer_anthropic_oauth::AnthropicOAuthSignerFactory;
use cc_lb_storage_api::upstream::UpstreamKind;
use cc_lb_storage_api::{MetaStore, UpstreamCreate, UpstreamStore, UpstreamUpdate};
use cc_lb_storage_sqlite::SqliteStorage as Storage;
use cc_lb_upstream::{
    DialectError, DialectShapeContext, ShapedRequest, ShapedRequestBuilder, SignerError,
    SignerFactory, UpstreamDialect, shape_request, sign_request,
};
use url::Url;
use uuid::Uuid;

struct Fixture {
    _dir: tempfile::TempDir,
    storage: Arc<Storage>,
    _stores: Arc<Stores>,
    aead: Arc<AeadService>,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let database_url = format!("sqlite://{}", dir.path().join("composite.sqlite").display());
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(cc_lb_clock::SystemClock))
                .await
                .expect("storage"),
        );
        storage.initialize().await.unwrap();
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
        let aead = Arc::new(AeadService::from_master_key([32; 32]));
        Self {
            _dir: dir,
            storage,
            _stores: stores,
            aead,
        }
    }

    async fn create_oauth_upstream(&self, name: &str) -> Uuid {
        self.create_oauth_upstream_with_access_token(
            name,
            "sk-ant-oat01-test-access-token-123456789",
        )
        .await
    }

    async fn create_oauth_upstream_with_access_token(
        &self,
        name: &str,
        access_token: &str,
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
                base_url: None,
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
                access_token: access_token.to_owned(),
                refresh_token: format!("sk-ant-ort01-{name}-refresh-token-123456789"),
                account_id: None,
                project_id: None,
                oauth_profile: Default::default(),
                expires_at_unix_secs: now_secs() + 3600,
                issued_at_unix_secs: None,
                refresh_token_expires_at_unix_secs: None,
                scopes: vec!["messages".to_owned()],
                never_refresh: false,
                muse: None,
            },
        );
        self.storage
            .store_oauth_tokens(record.id, record.revision, encrypted, false)
            .await
            .expect("tokens stored");
        record.id
    }

    async fn create_apikey_upstream(&self, name: &str) -> Uuid {
        let record = self
            .storage
            .create(UpstreamCreate {
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                id: Uuid::new_v4(),
                name: name.to_owned(),
                kind: UpstreamKind::AnthropicApiKey,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                api_key_access: None,
            })
            .await
            .expect("upstream created");
        let ciphertext = self
            .aead
            .encrypt(b"sk-ant-fixture-secret", record.id.as_bytes())
            .expect("api-key ciphertext");
        self.storage
            .update(
                record.id,
                record.revision,
                UpstreamUpdate {
                    api_key_ciphertext: Some(ciphertext),
                    ..UpstreamUpdate::default()
                },
            )
            .await
            .expect("api-key secret stored");
        record.id
    }

    async fn create_oauth_upstream_no_credentials(&self, name: &str) -> Uuid {
        let record = self
            .storage
            .create(UpstreamCreate {
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                id: Uuid::new_v4(),
                name: name.to_owned(),
                kind: UpstreamKind::AnthropicOauth,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                api_key_access: None,
            })
            .await
            .expect("upstream created");
        record.id
    }
}

#[tokio::test]
async fn oauth_upstream_routes_to_oauth_signer() {
    let _ = crate::common::install_prometheus();
    let fixture = Fixture::new().await;
    let _upstream_id = fixture.create_oauth_upstream("oauth-test").await;

    let factory = AnthropicOAuthSignerFactory::for_upstream_name(
        fixture.storage.clone(),
        fixture.aead.clone(),
        "oauth-test",
        Arc::new(cc_lb_clock::SystemClock),
    );

    let signer = factory
        .build(&Upstream::AnthropicDirect { base_url: None })
        .await
        .expect("signer built for oauth upstream");

    let shaped = shaped_request();
    let signed = sign_request(signer.as_ref(), shaped)
        .await
        .expect("signed request");

    let auth_header = signed
        .headers()
        .get("authorization")
        .expect("authorization header present");
    assert_eq!(
        auth_header.to_str().expect("header to str"),
        "Bearer sk-ant-oat01-test-access-token-123456789"
    );
}

#[tokio::test]
async fn apikey_upstream_routes_to_key_signer() {
    let fixture = Fixture::new().await;
    let _upstream_id = fixture.create_apikey_upstream("apikey-test").await;

    let factory = cc_lb_signers::AnthropicKeySignerFactory::new("sk-ant-test-api-key-12345", None)
        .expect("factory");

    let signer = factory
        .build(&Upstream::AnthropicDirect { base_url: None })
        .await
        .expect("signer built for apikey upstream");

    let shaped = shaped_request();
    let signed = sign_request(signer.as_ref(), shaped)
        .await
        .expect("signed request");

    let auth_header = signed
        .headers()
        .get("x-api-key")
        .expect("x-api-key header present");
    assert_eq!(
        auth_header.to_str().expect("header to str"),
        "sk-ant-test-api-key-12345"
    );
}

#[tokio::test]
async fn router_choice_selects_matching_oauth_upstream() {
    let _ = crate::common::install_prometheus();
    let fixture = Fixture::new().await;
    fixture
        .create_oauth_upstream_with_access_token("oauth-alice", "sk-ant-oat01-alice-token")
        .await;
    fixture
        .create_oauth_upstream_with_access_token("oauth-bob", "sk-ant-oat01-bob-token")
        .await;
    let runtime = std::sync::Arc::new(WasmtimeRuntime::with_defaults().expect("engine build"));
    let view = build_dynamic_view(
        fixture._stores.as_ref(),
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
        Arc::new(cc_lb_clock::SystemClock),
    )
    .await
    .expect("dynamic view builds");

    let signer_factory = view
        .signer_factory
        .with_router_choice("oauth-bob".to_owned());
    let signer = signer_factory
        .build(&Upstream::AnthropicDirect { base_url: None })
        .await
        .expect("signer built for router choice");
    let signed = sign_request(signer.as_ref(), shaped_request())
        .await
        .expect("signed request");

    let auth_header = signed
        .headers()
        .get("authorization")
        .expect("authorization header present");
    assert_eq!(
        auth_header.to_str().expect("header to str"),
        "Bearer sk-ant-oat01-bob-token"
    );
}

#[tokio::test]
async fn empty_router_choice_errors() {
    let fixture = Fixture::new().await;
    fixture.create_oauth_upstream("oauth-only").await;
    let runtime = std::sync::Arc::new(WasmtimeRuntime::with_defaults().expect("engine build"));
    let view = build_dynamic_view(
        fixture._stores.as_ref(),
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
        Arc::new(cc_lb_clock::SystemClock),
    )
    .await
    .expect("dynamic view builds");

    let signer_factory = view.signer_factory.with_router_choice(String::new());
    let result = signer_factory
        .build(&Upstream::AnthropicDirect { base_url: None })
        .await;

    match result {
        Err(SignerError::MissingCredentials { reason }) => {
            assert!(
                reason.contains("upstream not present"),
                "error message should indicate no matching router choice: {}",
                reason
            );
        }
        Ok(_) => panic!("expected MissingCredentials error, got Ok"),
        Err(other) => panic!("expected MissingCredentials error, got: {:?}", other),
    }
}

#[tokio::test]
async fn dynamic_factory_catalog_retains_profile_metadata_prefix_and_stored_override() {
    let fixture = Fixture::new().await;
    let runtime = Arc::new(WasmtimeRuntime::with_defaults().expect("engine build"));
    let gemini = GeminiOAuthConfig {
        code_assist_url: Url::parse(
            "https://gemini-metadata.invalid/metadata/cli?tenant=cli#discard",
        )
        .expect("Gemini metadata URL"),
        ..Default::default()
    };
    let antigravity = AntigravityOAuthConfig {
        code_assist_url: Url::parse(
            "https://antigravity-metadata.invalid/metadata/agy?tenant=agy#discard",
        )
        .expect("Antigravity metadata URL"),
        ..Default::default()
    };
    for (profile, expected_default) in [
        (
            cc_lb_aead::GeminiOAuthProfile::GeminiCli,
            "https://gemini-metadata.invalid/metadata/cli/v1internal:fetchAvailableModels?tenant=cli",
        ),
        (
            cc_lb_aead::GeminiOAuthProfile::Antigravity,
            "https://antigravity-metadata.invalid/metadata/agy/v1internal:fetchAvailableModels?tenant=agy",
        ),
    ] {
        for (index, (stored_base, expected_url)) in [
            (None, expected_default),
            (
                Some(
                    "https://cloudcode-pa.googleapis.com/stored/metadata:loadCodeAssist?tenant=stored#discard",
                ),
                "https://cloudcode-pa.googleapis.com/stored/metadata:fetchAvailableModels?tenant=stored",
            ),
            (
                Some("http://override.invalid/gateway/v1internal/?tenant=override#discard"),
                "http://override.invalid/gateway/v1internal:fetchAvailableModels?tenant=override",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let record = fixture
                .storage
                .create(UpstreamCreate {
                    vertex: None,
                    vertex_credential_type: None,
                    vertex_quota_project_id: None,
                    id: Uuid::new_v4(),
                    name: format!("catalog-{profile:?}-{index}"),
                    kind: UpstreamKind::GeminiOauth,
                    base_url: stored_base.map(|value| Url::parse(value).expect("stored base URL")),
                    api_key_ciphertext: None,
                    oauth_tokens: None,
                    warmup_enabled: false,
                    warmup_dialect_plugin: None,
                    workspace_id: None,
                    api_key_access: None,
                })
                .await
                .expect("Gemini upstream created");
            let tokens = OAuthTokenBundle {
                access_token: "catalog-provider-token".to_owned(),
                refresh_token: "catalog-refresh-token".to_owned(),
                account_id: None,
                project_id: Some("catalog-project".to_owned()),
                oauth_profile: profile,
                expires_at_unix_secs: now_secs() + 3600,
                issued_at_unix_secs: None,
                refresh_token_expires_at_unix_secs: None,
                scopes: vec!["openid".to_owned()],
                never_refresh: false,
                muse: None,
            };
            fixture
                .storage
                .store_oauth_tokens(
                    record.id,
                    record.revision,
                    encrypted(&fixture.aead, record.id, &tokens),
                    false,
                )
                .await
                .expect("Gemini tokens stored");
            let view = build_dynamic_view(
                fixture._stores.as_ref(),
                Some(&gemini),
                Some(&antigravity),
                fixture.aead.clone(),
                None,
                0,
                &runtime,
                fixture._dir.path(),
                Arc::new(cc_lb_server::SubscriptionQuotaCache::new()),
                30,
                Arc::new(cc_lb_control::NoopPromptCacheObservationSink),
                1800,
                Arc::new(cc_lb_clock::SystemClock),
            )
            .await
            .expect("dynamic view builds");
            let signer = view
                .signer_factory
                .with_router_choice(record.name)
                .build(&Upstream::GeminiDirect { base_url: None })
                .await
                .expect("catalog signer");
            let mut shaped = shaped_request();
            shaped.set_url(
                Url::parse("https://downstream.invalid/v1beta/models").expect("models URL"),
            );
            shaped.set_method(Method::GET);
            shaped.set_body(Bytes::new());
            for name in ["authorization", "x-api-key", "x-goog-api-key", "api-key"] {
                shaped
                    .headers_mut()
                    .insert(name, HeaderValue::from_static("downstream-credential"));
            }
            let signed = sign_request(signer.as_ref(), shaped)
                .await
                .expect("catalog request signed");
            assert_eq!(
                signed.url().as_str(),
                expected_url,
                "profile={profile:?}, stored_base={stored_base:?}"
            );
            assert_eq!(signed.method(), Method::POST);
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(signed.body()).expect("catalog body"),
                serde_json::json!({"project": "catalog-project"})
            );
            assert_eq!(
                signed.headers()["authorization"],
                "Bearer catalog-provider-token"
            );
            for name in ["x-api-key", "x-goog-api-key", "api-key"] {
                assert!(!signed.headers().contains_key(name));
            }
        }
    }
}

#[tokio::test]
async fn missing_oauth_credentials_returns_proper_signer_error() {
    let fixture = Fixture::new().await;
    let _upstream_id = fixture
        .create_oauth_upstream_no_credentials("oauth-missing")
        .await;

    let factory = AnthropicOAuthSignerFactory::for_upstream_name(
        fixture.storage.clone(),
        fixture.aead.clone(),
        "oauth-missing",
        Arc::new(cc_lb_clock::SystemClock),
    );

    let result = factory
        .build(&Upstream::AnthropicDirect { base_url: None })
        .await;

    match result {
        Err(SignerError::MissingCredentials { reason }) => {
            assert!(
                reason.contains("oauth")
                    || reason.contains("credentials")
                    || reason.contains("token"),
                "error message should indicate missing oauth credentials: {}",
                reason
            );
        }
        Ok(_) => panic!("expected MissingCredentials error, got Ok"),
        Err(other) => panic!("expected MissingCredentials error, got: {:?}", other),
    }
}

fn encrypted(
    aead: &AeadService,
    upstream_id: Uuid,
    bundle: &OAuthTokenBundle,
) -> EncryptedOAuthTokens {
    EncryptedOAuthTokens::encrypt(aead, bundle, upstream_id.as_bytes()).expect("encrypt")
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
    let principal = Principal {
        id: "principal".to_owned(),
        kind: PrincipalKind::OAuthSubject,
    };
    shape_request(
        &DirectDialect,
        &ctx,
        &Upstream::AnthropicDirect { base_url: None },
        &principal,
    )
    .expect("shape")
}

struct DirectDialect;

impl UpstreamDialect for DirectDialect {
    fn shape(
        &self,
        _ctx: &DialectShapeContext,
        _upstream: &Upstream,
        _principal: &Principal,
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

fn now_secs() -> u64 {
    use cc_lb_clock::Clock as _;

    let clock = cc_lb_clock::SystemClock;
    clock
        .now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
