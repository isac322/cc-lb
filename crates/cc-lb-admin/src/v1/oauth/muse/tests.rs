use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Extension, Router};
use cc_lb_aead::{AeadEncryptedField, AeadService};
use cc_lb_control::api_keys::principal_view::PrincipalView;
use cc_lb_control::{DynamicViewBuilder, DynamicViewHolder};
use cc_lb_storage_api::upstream::UpstreamKind;
use cc_lb_storage_api::{StoredOAuthPkceFlow, UpstreamCreate, UpstreamStore};
use cc_lb_storage_sqlite::SqliteStorage;
use serde_json::Value;
use uuid::Uuid;

use super::super::{
    CompleteRequest, CreateFromDraftRequest, PkceTarget, complete_oauth_draft_at,
    complete_provider_oauth, create_upstream_from_oauth_draft, get_oauth_status, load_pkce_flow,
    persist_pkce_flow,
};
use super::*;
use crate::auth::AdminIdentity;

const OAUTH_TOKEN: &str = "muse-oauth-test";
const KEY: &str = "LLM_1_test";
const STATE_TOKEN: &str = "muse-flow";
const START: u64 = 1_000;

struct TestSigner;

impl cc_lb_upstream::ApiKeyAwareSignerFactory for TestSigner {
    fn with_router_choice(&self, _: String) -> Arc<dyn cc_lb_upstream::SignerFactory> {
        Arc::new(Self)
    }
}

#[async_trait::async_trait]
impl cc_lb_upstream::SignerFactory for TestSigner {
    async fn build(
        &self,
        _: &cc_lb_domain::Upstream,
    ) -> Result<Arc<dyn cc_lb_upstream::Signer>, cc_lb_upstream::SignerError> {
        Err(cc_lb_upstream::SignerError::MissingCredentials {
            reason: "test does not sign proxy requests".to_owned(),
        })
    }
}

/// Scripted Meta endpoints. Each call pops the next reply for its path.
#[derive(Default)]
struct Meta {
    device: Mutex<VecDeque<(u16, Value)>>,
    token: Mutex<VecDeque<(u16, Value)>>,
    key: Mutex<VecDeque<(u16, Value)>>,
    calls: Mutex<Vec<(&'static str, String)>>,
}

impl Meta {
    fn reply(&self, path: &'static str, body: String) -> (StatusCode, Json<Value>) {
        self.calls.lock().unwrap().push((path, body));
        let queue = match path {
            "device" => &self.device,
            "token" => &self.token,
            _ => &self.key,
        };
        let (status, body) = queue
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected call to {path}"));
        (StatusCode::from_u16(status).unwrap(), Json(body))
    }

    fn count(&self, path: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(called, _)| *called == path)
            .count()
    }
}

struct Fixture {
    state: AdminState,
    storage: Arc<SqliteStorage>,
    clock: Arc<cc_lb_clock::TestClock>,
    meta: Arc<Meta>,
    endpoints: MuseEndpoints,
}

fn admin() -> AdminIdentity {
    AdminIdentity {
        authority: "fixture".to_owned(),
        subject: "fixture".to_owned(),
        kind: crate::auth::AdminActorKind::Service,
        provider_id: "fixture".to_owned(),
        email: None,
        display_name: None,
        groups: Vec::new(),
        expires_at_unix_secs: None,
        view_as_role: None,
    }
}

fn exchange(email: Option<&str>) -> Value {
    json!({
        "api_key": KEY, "base_url": "https://api.meta.ai/v1", "is_subs_active": true,
        "subs_tier_id": "7", "subs_tier_name": "Muse Code Power Usage",
        "user_email": email, "user_full_name": "Alice",
        "subs_usage": {
            "window": {"used_percent": 12, "window_duration_mins": 300, "resets_at": 9_999},
            "weekly": {"used_percent": 34, "resets_at": 99_999}
        }
    })
}

fn granted() -> (u16, Value) {
    (
        200,
        json!({"access_token": OAUTH_TOKEN, "token_type": "bearer"}),
    )
}

async fn fixture() -> Fixture {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let meta = Arc::new(Meta::default());
    let app = Router::new()
        .route(
            "/device",
            post(
                |State(meta): State<Arc<Meta>>, headers: HeaderMap, body: String| async move {
                    // Meta redirects device calls that carry no user agent.
                    assert!(
                        headers["user-agent"]
                            .to_str()
                            .unwrap()
                            .starts_with("cc-lb/")
                    );
                    meta.reply("device", body)
                },
            ),
        )
        .route(
            "/token",
            post(
                |State(meta): State<Arc<Meta>>, headers: HeaderMap, body: String| async move {
                    // Meta redirects device calls that carry no user agent.
                    assert!(
                        headers["user-agent"]
                            .to_str()
                            .unwrap()
                            .starts_with("cc-lb/")
                    );
                    meta.reply("token", body)
                },
            ),
        )
        .route(
            "/key",
            post(
                |State(meta): State<Arc<Meta>>, headers: HeaderMap, body: String| async move {
                    assert_eq!(headers["authorization"], format!("Bearer {OAUTH_TOKEN}"));
                    meta.reply("key", body)
                },
            ),
        )
        .with_state(meta.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(START));
    let storage = Arc::new(
        cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
            .await
            .unwrap(),
    );
    cc_lb_storage_api::MetaStore::initialize(storage.as_ref())
        .await
        .unwrap();
    let state = AdminState {
        config_path: None,
        build: crate::AdminBuildInfo {
            git_sha: "test",
            rustc: "test",
            profile: "test",
            target: "test",
        },
        startup_config_overrides: Default::default(),
        storage: Some(storage.clone()),
        key_store: None,
        aead: Arc::new(AeadService::from_master_key([7; 32])),
        lifecycle: None,
        lazy_refresher: None,
        runtime: None,
        data_dir: None,
        warmup_dialect_dispatcher: None,
        warmup_window_verifier: None,
        limit_reset_usage_refresh: None,
        dynamic_view: Arc::new(DynamicViewHolder::new(
            DynamicViewBuilder::new(0)
                .signer_factory(Arc::new(TestSigner))
                .principal_view(Arc::new(PrincipalView::from_db(&[], Default::default())))
                .build(),
        )),
        config: Arc::new(cc_lb_config::Config::default()),
        dynamic_view_rebinder: None,
        scheduler: None,
        admin_auth: Arc::new(crate::auth::AdminAuthenticator::new(Vec::new())),
        start_time: std::time::Instant::now(),
        event_bus: None,
        storage_tail: crate::events::storage_tail_channel(),
        clock: clock.clone(),
        anthropic_org_api: cc_lb_control::anthropic_api_key::AnthropicOrgApi::production().unwrap(),
        post_commit_tracker: Default::default(),
    };
    Fixture {
        state,
        storage,
        clock,
        meta,
        endpoints: MuseEndpoints {
            device_authorization: format!("{base}/device"),
            device_token: format!("{base}/token"),
            key_exchange: format!("{base}/key"),
        },
    }
}

async fn read(response: Response) -> (StatusCode, Value) {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    for secret in [OAUTH_TOKEN, KEY] {
        assert!(!text.contains(secret), "response leaked a credential");
    }
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

impl Fixture {
    fn flow(&self, target: PkceTarget) -> InFlightPkce {
        InFlightPkce {
            provider: OAuthProvider::Muse,
            handshake: None,
            created_at_unix_secs: START,
            initiated_by: admin().audit_fields(),
            target,
            device: Some(DeviceState {
                device_auth_id: "device-code".to_owned(),
                user_code: "USER-CODE".to_owned(),
                poll_interval_secs: 1,
                expires_at_unix_secs: START + 600,
                ..DeviceState::default()
            }),
        }
    }

    async fn begin(&self, target: PkceTarget) {
        assert!(
            persist_pkce_flow(
                &self.state,
                self.storage.as_ref(),
                STATE_TOKEN,
                &self.flow(target)
            )
            .await
            .is_ok()
        );
    }

    async fn loaded(&self) -> Option<(InFlightPkce, StoredOAuthPkceFlow)> {
        load_pkce_flow(&self.state, self.storage.as_ref(), STATE_TOKEN)
            .await
            .unwrap_or_else(|_| panic!("flow loads"))
    }

    async fn poll_draft(&self) -> (StatusCode, Value) {
        let response = TEST_ENDPOINTS
            .scope(
                self.endpoints.clone(),
                complete_oauth_draft_at(
                    self.state.clone(),
                    admin(),
                    CompleteRequest {
                        state_token: STATE_TOKEN.to_owned(),
                        code: None,
                    },
                    "http://unused.invalid/",
                    None,
                ),
            )
            .await;
        read(response).await
    }

    async fn upstream(&self, account: Option<&str>) -> UpstreamRecord {
        let id = Uuid::new_v4();
        let created = UpstreamStore::create(
            self.storage.as_ref(),
            UpstreamCreate {
                id,
                name: "existing-muse".to_owned(),
                kind: UpstreamKind::MuseOauth,
                base_url: None,
                api_key_ciphertext: None,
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
        .unwrap();
        let bundle = OAuthTokenBundle::for_muse(
            "old-oauth-test".to_owned(),
            None,
            account.map(str::to_owned),
            MuseMintedKey {
                api_key: "LLM_0_test".to_owned(),
                minted_at_unix_secs: 1,
                api_origin: "https://api.meta.ai/".to_owned(),
            },
        );
        let encrypted =
            AeadEncryptedField::encrypt(&self.state.aead, &bundle, id.as_bytes()).unwrap();
        self.storage
            .store_oauth_tokens(id, created.revision, encrypted, true)
            .await
            .unwrap()
    }

    async fn bundle(&self, id: Uuid) -> (UpstreamRecord, OAuthTokenBundle) {
        let record = self.storage.get_by_id(id).await.unwrap().unwrap();
        let bundle = record
            .oauth_credentials
            .as_ref()
            .unwrap()
            .decrypt(&self.state.aead, id.as_bytes())
            .unwrap();
        (record, bundle)
    }

    async fn reconnect(&self, current: UpstreamRecord) -> (StatusCode, Value) {
        self.begin(PkceTarget::ExistingUpstream {
            upstream_id: current.id,
            upstream_name: current.name.clone(),
            expected_revision: current.revision,
        })
        .await;
        let loaded = self.loaded().await.unwrap();
        let response = TEST_ENDPOINTS
            .scope(
                self.endpoints.clone(),
                complete_provider_oauth(
                    &self.state,
                    self.storage.as_ref(),
                    &admin(),
                    current.id,
                    current,
                    loaded,
                    CompleteRequest {
                        state_token: STATE_TOKEN.to_owned(),
                        code: None,
                    },
                ),
            )
            .await;
        read(response).await
    }

    async fn import(
        &self,
        current: &UpstreamRecord,
        tokens: Value,
    ) -> Result<MuseImport, Response> {
        TEST_ENDPOINTS
            .scope(
                self.endpoints.clone(),
                prepare_muse_import(&self.state, current, current.base_url.as_ref(), &tokens),
            )
            .await
    }
}

#[tokio::test]
async fn device_start_sends_only_the_public_client_id() {
    let fixture = fixture().await;
    fixture.meta.device.lock().unwrap().push_back((
        200,
        json!({
            "device_code": "device-code", "user_code": "USER-CODE",
            "verification_uri": "https://auth.meta.com/oauth/device/",
            "verification_uri_complete": "https://auth.meta.com/oauth/device/?code=USER-CODE",
            "expires_in": 600, "interval": 1
        }),
    ));
    let (device, url) = TEST_ENDPOINTS
        .scope(fixture.endpoints.clone(), start_muse_device(START))
        .await
        .expect("device authorization");
    assert_eq!(url, "https://auth.meta.com/oauth/device/?code=USER-CODE");
    assert_eq!(device.poll_interval_secs, 1);
    assert_eq!(device.expires_at_unix_secs, START + 600);
    assert_eq!(
        fixture.meta.calls.lock().unwrap().as_slice(),
        [("device", format!("client_id={MUSE_OAUTH_CLIENT_ID}"))]
    );
}

#[tokio::test]
async fn draft_waits_backs_off_and_then_creates_an_upstream_with_the_minted_key() {
    let fixture = fixture().await;
    fixture
        .begin(PkceTarget::PendingDraft { completed: None })
        .await;
    fixture.meta.token.lock().unwrap().extend([
        (400, json!({"error": "authorization_pending"})),
        (400, json!({"error": "slow_down"})),
        granted(),
    ]);
    fixture
        .meta
        .key
        .lock()
        .unwrap()
        .push_back((200, exchange(Some("Alice@Example.com"))));

    let (status, body) = fixture.poll_draft().await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["poll_interval_secs"], 1);
    // Polling again inside the interval must not reach Meta.
    assert_eq!(fixture.poll_draft().await.0, StatusCode::ACCEPTED);
    assert_eq!(fixture.meta.count("token"), 1);
    fixture.clock.advance_secs(1);
    let (status, body) = fixture.poll_draft().await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["poll_interval_secs"], 6);
    fixture.clock.advance_secs(6);
    let (status, body) = fixture.poll_draft().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["provider"], "muse");
    assert_eq!(body["mode"], Value::Null);
    assert_eq!(body["account_email"], "Alice@Example.com");
    assert_eq!(body["plan_name"], "Muse Code Power Usage");
    let form: HashMap<String, String> = {
        let calls = fixture.meta.calls.lock().unwrap();
        let (_, body) = calls.iter().find(|(path, _)| *path == "token").unwrap();
        url::form_urlencoded::parse(body.as_bytes())
            .into_owned()
            .collect()
    };
    assert_eq!(form["grant_type"], MUSE_DEVICE_GRANT);
    assert_eq!(form["device_code"], "device-code");
    assert_eq!(form["client_id"], MUSE_OAUTH_CLIENT_ID);

    let created = create_upstream_from_oauth_draft(
        State(fixture.state.clone()),
        Extension(admin()),
        Json(CreateFromDraftRequest {
            state_token: STATE_TOKEN.to_owned(),
            name: "muse-sub".to_owned(),
            base_url: None,
        }),
    )
    .await;
    let (status, body) = read(created).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["kind"], "muse_oauth");
    assert_eq!(body["base_url"], "https://api.meta.ai/");
    assert_eq!(body["warmup_enabled"], false);

    let id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    let (record, bundle) = fixture.bundle(id).await;
    assert!(record.oauth_never_refresh);
    assert_eq!(bundle.access_token, OAUTH_TOKEN);
    assert_eq!(bundle.inference_secret(), KEY);
    assert_eq!(bundle.account_id.as_deref(), Some("alice@example.com"));

    // Long after any plausible token lifetime the login is still not expired.
    fixture.clock.advance_secs(400 * 86_400);
    let (_, status) =
        read(get_oauth_status(State(fixture.state.clone()), axum::extract::Path(id)).await).await;
    assert_eq!(status["status"], "active");
    assert_eq!(status["expires_at_unix_secs"], Value::Null);
    assert_eq!(status["can_refresh"], false);
    assert_eq!(status["mode"], Value::Null);
    assert_eq!(status["account_email"], "Alice@Example.com");
    assert_eq!(status["plan_name"], "Muse Code Power Usage");
}

#[tokio::test]
async fn denied_and_expired_codes_end_the_login() {
    for (error, code) in [
        ("access_denied", "access_denied"),
        ("expired_token", "device_code_expired"),
    ] {
        let fixture = fixture().await;
        fixture
            .begin(PkceTarget::PendingDraft { completed: None })
            .await;
        fixture
            .meta
            .token
            .lock()
            .unwrap()
            .push_back((400, json!({"error": error})));
        let (status, body) = fixture.poll_draft().await;
        assert_eq!(
            (status, &body["error"]),
            (StatusCode::BAD_REQUEST, &json!(code))
        );
        fixture.clock.advance_secs(100);
        assert_eq!(fixture.poll_draft().await.0, StatusCode::BAD_REQUEST);
        assert_eq!(fixture.meta.count("token"), 1);
    }
}

#[tokio::test]
async fn a_transient_exchange_failure_resumes_without_redeeming_the_code_again() {
    let fixture = fixture().await;
    fixture
        .begin(PkceTarget::PendingDraft { completed: None })
        .await;
    fixture.meta.token.lock().unwrap().push_back(granted());
    fixture
        .meta
        .key
        .lock()
        .unwrap()
        .extend([(503, json!({})), (200, exchange(Some("alice@example.com")))]);
    let (status, body) = fixture.poll_draft().await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let (flow, sealed) = fixture.loaded().await.unwrap();
    assert!(!format!("{:?}", flow.device).contains(OAUTH_TOKEN));
    assert!(
        !String::from_utf8_lossy(&sealed.encrypted_payload).contains(OAUTH_TOKEN),
        "the pending token is stored encrypted"
    );

    // The device code itself has expired by now; the redeemed grant has not.
    fixture.clock.advance_secs(700);
    let (status, body) = fixture.poll_draft().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(fixture.meta.count("token"), 1);
    assert_eq!(fixture.meta.count("key"), 2);
}

#[tokio::test]
async fn a_rejected_exchange_or_unknown_account_fails_the_login() {
    for (reply, code) in [
        ((401, json!({"detail": OAUTH_TOKEN})), "credential_rejected"),
        ((200, exchange(None)), "missing_account_identity"),
    ] {
        let fixture = fixture().await;
        fixture
            .begin(PkceTarget::PendingDraft { completed: None })
            .await;
        fixture.meta.token.lock().unwrap().push_back(granted());
        fixture.meta.key.lock().unwrap().push_back(reply);
        let (status, body) = fixture.poll_draft().await;
        assert_eq!(
            (status, &body["error"]),
            (StatusCode::BAD_REQUEST, &json!(code))
        );
        assert!(fixture.loaded().await.is_none(), "the flow is consumed");
    }
}

#[tokio::test]
async fn reconnect_replaces_the_login_only_for_the_same_account() {
    let fixture = fixture().await;
    let current = fixture.upstream(Some("alice@example.com")).await;
    fixture.meta.token.lock().unwrap().push_back(granted());
    fixture
        .meta
        .key
        .lock()
        .unwrap()
        .push_back((200, exchange(Some("Alice@Example.COM"))));
    let (status, body) = fixture.reconnect(current.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["expires_at_unix_secs"], Value::Null);
    assert_eq!(body.get("mode"), Some(&Value::Null));
    let (record, bundle) = fixture.bundle(current.id).await;
    assert_eq!(record.owner_epoch, current.owner_epoch);
    assert!(record.oauth_never_refresh);
    assert_eq!(
        record.oauth_token_generation,
        current.oauth_token_generation + 1
    );
    assert_eq!(bundle.access_token, OAUTH_TOKEN);
    assert_eq!(bundle.inference_secret(), KEY);

    fixture.meta.token.lock().unwrap().push_back(granted());
    fixture
        .meta
        .key
        .lock()
        .unwrap()
        .push_back((200, exchange(Some("mallory@example.com"))));
    let (status, body) = fixture.reconnect(record.clone()).await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::CONFLICT, &json!("account_mismatch"))
    );
    assert_eq!(
        fixture.bundle(current.id).await.0.oauth_token_generation,
        record.oauth_token_generation
    );
}

/// The same account, but Meta now issues its key for another origin.
fn moved_exchange() -> Value {
    let mut reply = exchange(Some("alice@example.com"));
    reply["base_url"] = json!("https://eu.meta.ai/v1");
    reply
}

impl Fixture {
    async fn route_to(&self, current: &UpstreamRecord, destination: &str) -> UpstreamRecord {
        UpstreamStore::update(
            self.storage.as_ref(),
            current.id,
            current.revision,
            cc_lb_storage_api::UpstreamUpdate {
                base_url: Some(Some(destination.parse().unwrap())),
                ..Default::default()
            },
        )
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn reconnect_rejects_a_moved_origin_unless_the_operator_routes_there() {
    let fixture = fixture().await;
    let current = fixture.upstream(Some("alice@example.com")).await;
    let reconnect = async |current: UpstreamRecord| {
        fixture.meta.token.lock().unwrap().push_back(granted());
        fixture
            .meta
            .key
            .lock()
            .unwrap()
            .push_back((200, moved_exchange()));
        fixture.reconnect(current).await
    };
    let (status, body) = reconnect(current.clone()).await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::CONFLICT, &json!("origin_changed"))
    );
    assert_eq!(
        fixture.bundle(current.id).await.1.inference_secret(),
        "LLM_0_test"
    );
    assert!(fixture.loaded().await.is_none(), "the login is over");

    let current = fixture.route_to(&current, "https://eu.meta.ai/").await;
    let (status, body) = reconnect(current.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(fixture.bundle(current.id).await.1.inference_secret(), KEY);
}

#[tokio::test]
async fn import_rejects_a_moved_origin_unless_the_operator_routes_there() {
    let fixture = fixture().await;
    let mut current = fixture.upstream(Some("alice@example.com")).await;
    let import = async |current: &UpstreamRecord| {
        fixture
            .meta
            .key
            .lock()
            .unwrap()
            .push_back((200, moved_exchange()));
        fixture
            .import(current, json!({"access_token": OAUTH_TOKEN}))
            .await
    };
    let Err(response) = import(&current).await else {
        panic!("a key for another origin was accepted");
    };
    let (status, body) = read(response).await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::CONFLICT, &json!("origin_changed"))
    );
    for destination in ["https://eu.meta.ai/", "https://gateway.example.com/muse/"] {
        current = fixture.route_to(&current, destination).await;
        assert!(import(&current).await.is_ok(), "{destination}");
    }
}

#[tokio::test]
async fn reconnect_without_a_known_account_never_contacts_meta() {
    let fixture = fixture().await;
    let current = fixture.upstream(None).await;
    let (status, body) = fixture.reconnect(current).await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::CONFLICT, &json!("missing_existing_identity"))
    );
    assert!(fixture.meta.calls.lock().unwrap().is_empty());
}

/// Stores a newer login while the view rebuild of an import is running.
struct NewerLogin {
    storage: Arc<SqliteStorage>,
    aead: Arc<AeadService>,
    id: Uuid,
}

#[async_trait::async_trait]
impl crate::DynamicViewRebinder for NewerLogin {
    async fn rebuild_dynamic_view(
        &self,
        _: u64,
    ) -> anyhow::Result<Arc<cc_lb_control::DynamicView>> {
        let current = self.storage.get_by_id(self.id).await?.expect("upstream");
        let bundle = OAuthTokenBundle::for_muse(
            "newer-oauth-test".to_owned(),
            None,
            Some("alice@example.com".to_owned()),
            MuseMintedKey {
                api_key: "LLM_2_test".to_owned(),
                minted_at_unix_secs: 1,
                api_origin: "https://api.meta.ai/".to_owned(),
            },
        );
        let encrypted = AeadEncryptedField::encrypt(&self.aead, &bundle, self.id.as_bytes())?;
        self.storage
            .store_oauth_tokens(self.id, current.revision, encrypted, true)
            .await?;
        anyhow::bail!("this test publishes no view")
    }
}

#[tokio::test]
async fn import_publishes_its_readings_only_for_the_credential_it_committed() {
    use cc_lb_storage_api::{UpstreamSubscriptionMetadataStore, UpstreamSubscriptionQuotaStore};

    for superseded in [false, true] {
        let mut fixture = fixture().await;
        let current = fixture.upstream(Some("alice@example.com")).await;
        if superseded {
            fixture.state.dynamic_view_rebinder = Some(Arc::new(NewerLogin {
                storage: fixture.storage.clone(),
                aead: fixture.state.aead.clone(),
                id: current.id,
            }));
        }
        fixture
            .meta
            .key
            .lock()
            .unwrap()
            .push_back((200, exchange(Some("alice@example.com"))));
        fixture
            .put(
                &current,
                "oauth-credential",
                json!({"oauth_tokens": {"access_token": OAUTH_TOKEN}}),
            )
            .await;

        let (record, _) = fixture.bundle(current.id).await;
        assert_eq!(
            record.oauth_token_generation,
            current.oauth_token_generation + 1 + u64::from(superseded)
        );
        let quota = fixture
            .storage
            .list_latest_subscription_quota_for_upstreams(&[current.id])
            .await
            .unwrap();
        assert_eq!(quota.is_empty(), superseded, "{quota:?}");
        let metadata = fixture
            .storage
            .get_upstream_subscription_metadata(current.id)
            .await
            .unwrap();
        assert_eq!(metadata.is_none(), superseded);
    }
}

impl Fixture {
    async fn put(&self, current: &UpstreamRecord, path: &str, body: Value) -> UpstreamRecord {
        use tower::ServiceExt;

        let request = axum::http::Request::builder()
            .method("PUT")
            .uri(format!("/admin/v1/upstreams/{}/{path}", current.id))
            .header("content-type", "application/json")
            .header("if-match", format!("W/\"{}\"", current.revision))
            .extension(admin())
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let response = TEST_ENDPOINTS
            .scope(
                self.endpoints.clone(),
                crate::v1::upstreams::router()
                    .into_router()
                    .with_state(self.state.clone())
                    .oneshot(request),
            )
            .await
            .unwrap();
        let (status, body) = read(response).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        self.storage.get_by_id(current.id).await.unwrap().unwrap()
    }
}

#[tokio::test]
async fn import_for_the_same_account_keeps_an_exhausted_window_it_does_not_report() {
    use cc_lb_storage_api::{SubscriptionQuotaWindow, UpstreamSubscriptionQuotaStore};

    let fixture = fixture().await;
    let current = fixture.upstream(Some("alice@example.com")).await;
    let mut login: MuseKeyExchange =
        serde_json::from_value(exchange(Some("alice@example.com"))).unwrap();
    login.subs_usage = Some(json!({
        "window": {"used_percent": 100, "window_duration_mins": 300, "resets_at": 9_999},
        "weekly": {"used_percent": 34, "resets_at": 99_999}
    }));
    publish_exchange(&fixture.state, fixture.storage.as_ref(), &current, &login).await;

    fixture.clock.advance_secs(1);
    let mut reply = exchange(Some("alice@example.com"));
    reply["subs_usage"] = json!({
        "window": {"used_percent": -1, "resets_at": 9_999},
        "weekly": {"used_percent": 50, "resets_at": 99_999}
    });
    fixture.meta.key.lock().unwrap().push_back((200, reply));
    let updated = fixture
        .put(
            &current,
            "oauth-credential",
            json!({"oauth_tokens": {"access_token": OAUTH_TOKEN}}),
        )
        .await;
    assert_eq!(updated.owner_epoch, current.owner_epoch);
    let mut readings: Vec<_> = fixture
        .storage
        .list_latest_subscription_quota_for_upstreams(&[current.id])
        .await
        .unwrap()
        .into_iter()
        .map(|sample| (sample.window.as_str(), sample.utilization))
        .collect();
    readings.sort_by_key(|(window, _)| *window);
    assert_eq!(
        readings,
        [
            (SubscriptionQuotaWindow::MuseFiveHour.as_str(), Some(1.0)),
            (SubscriptionQuotaWindow::MuseWeekly.as_str(), Some(0.5)),
        ]
    );
}

#[tokio::test]
async fn only_a_different_api_key_ends_resource_ownership() {
    let fixture = fixture().await;
    let id = Uuid::new_v4();
    let created = UpstreamStore::create(
        fixture.storage.as_ref(),
        UpstreamCreate {
            id,
            name: "muse-key".to_owned(),
            kind: UpstreamKind::MuseApiKey,
            base_url: None,
            api_key_ciphertext: Some(
                fixture
                    .state
                    .aead
                    .encrypt(b"LLM_1_first", id.as_bytes())
                    .unwrap(),
            ),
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
    .unwrap();
    let body = |key| json!({"api_key_value": key, "skip_preflight": true});
    let same = fixture.put(&created, "api-key", body("LLM_1_first")).await;
    assert_eq!(same.owner_epoch, created.owner_epoch);
    let other = fixture.put(&same, "api-key", body("LLM_1_second")).await;
    assert_eq!(other.owner_epoch, created.owner_epoch + 1);
}

#[tokio::test]
async fn import_accepts_both_formats_and_checks_the_account() {
    let fixture = fixture().await;
    let current = fixture.upstream(Some("alice@example.com")).await;
    for tokens in [
        json!({"schema_version": 1, "providers": {"meta": {
            "access_token": OAUTH_TOKEN, "expires_at": 1, "api_key": "LLM_9_test"
        }}}),
        json!({"access_token": OAUTH_TOKEN, "expires_at_unix_secs": 1}),
    ] {
        fixture
            .meta
            .key
            .lock()
            .unwrap()
            .push_back((200, exchange(Some("alice@example.com"))));
        let Ok(import) = fixture.import(&current, tokens).await else {
            panic!("import is accepted");
        };
        assert_eq!(import.bundle.inference_secret(), KEY);
        assert_eq!(import.bundle.known_expires_at_unix_secs(), None);
        assert!(import.bundle.never_refresh);
    }

    let calls = fixture.meta.count("key");
    for (tokens, code) in [
        (
            json!({"providers": {"meta": {"api_key": KEY}}}),
            "muse_api_key_upstream_required",
        ),
        (json!({"access_token": ""}), "invalid_oauth_tokens"),
    ] {
        let (status, body) = read(fixture.import(&current, tokens).await.err().unwrap()).await;
        assert_eq!(
            (status, &body["error"]),
            (StatusCode::BAD_REQUEST, &json!(code))
        );
    }
    assert_eq!(fixture.meta.count("key"), calls);

    for (reply, status, code) in [
        (
            (200, exchange(Some("mallory@example.com"))),
            StatusCode::CONFLICT,
            "account_mismatch",
        ),
        (
            (401, json!({"detail": OAUTH_TOKEN})),
            StatusCode::BAD_REQUEST,
            "credential_rejected",
        ),
        (
            (503, json!({})),
            StatusCode::BAD_GATEWAY,
            "muse_exchange_failed",
        ),
    ] {
        fixture.meta.key.lock().unwrap().push_back(reply);
        let response = fixture
            .import(&current, json!({"access_token": OAUTH_TOKEN}))
            .await
            .err()
            .unwrap();
        let (seen, body) = read(response).await;
        assert_eq!((seen, &body["error"]), (status, &json!(code)));
    }
}
