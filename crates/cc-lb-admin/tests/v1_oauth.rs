//! Task 20 keeps the existing principal-keyed PKCE helper intact and wraps it with an
//! upstream-keyed in-process state map: the serialized state token contains the upstream UUID and
//! nonce, while the server-side entry binds that token to the upstream UUID, verifier, and start
//! revision. This preserves the shared token exchange path but makes completion upstream-scoped.

use crate::admin_test_common;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use cc_lb_admin::{AdminState, router};
use cc_lb_aead::{AeadEncryptedField, AeadService, OAuthTokenBundle};
use cc_lb_clock::{ClockHandle, TestClock};
use cc_lb_config::{AnthropicOAuthConfig, Config};
use cc_lb_storage_api::upstream::UpstreamKind;
use cc_lb_storage_api::{
    AuditEntry, AuditQueryScope, AuditStore, OAuthPkceStore, StoredOAuthPkceFlow, UpstreamCreate,
    UpstreamStore,
};
use cc_lb_storage_sqlite::SqliteStorage as Storage;
use http_body_util::{BodyExt, Empty};
use hyper_rustls::HttpsConnectorBuilder;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use mock_anthropic_oauth_server::{AppState as MockOAuthState, ExpiresInRejection, RejectionShape};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt;
use url::Url;
use uuid::Uuid;

pub(crate) const MASTER_KEY: [u8; 32] = [7; 32];
pub(crate) const TEST_NOW_UNIX_SECS: u64 = 1_700_000_000;

struct Fixture {
    _temp_dir: tempfile::TempDir,
    app: axum::Router,
    storage: Arc<Storage>,
    aead: Arc<AeadService>,
    clock: ClockHandle,
    /// Mock OAuth server state; records the requests the flow issued.
    oauth_state: MockOAuthState,
    #[cfg(feature = "sqlite")]
    scheduler_pool: Option<sqlx::SqlitePool>,
}

impl Fixture {
    async fn new() -> Self {
        Self::with_oauth_state(MockOAuthState::default()).await
    }

    async fn with_oauth_state(oauth_state: MockOAuthState) -> Self {
        let (oauth_addr, oauth_state) = spawn_mock_anthropic(oauth_state).await;
        Self::build(
            oauth_addr,
            oauth_state,
            None,
            #[cfg(feature = "sqlite")]
            None,
            None,
        )
        .await
    }

    async fn with_oauth_state_and_scopes(oauth_state: MockOAuthState, scopes: Vec<String>) -> Self {
        let (oauth_addr, oauth_state) = spawn_mock_anthropic(oauth_state).await;
        Self::build(
            oauth_addr,
            oauth_state,
            None,
            #[cfg(feature = "sqlite")]
            None,
            Some(scopes),
        )
        .await
    }

    #[cfg(feature = "sqlite")]
    async fn new_with_scheduler() -> (Self, cc_lb_scheduler::admin::SchedulerAdminHandle) {
        Self::with_oauth_state_and_scheduler(MockOAuthState::default()).await
    }

    #[cfg(feature = "sqlite")]
    async fn with_oauth_state_and_scheduler(
        oauth_state: MockOAuthState,
    ) -> (Self, cc_lb_scheduler::admin::SchedulerAdminHandle) {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("scheduler sqlite opens");
        apalis_sqlite::SqliteStorage::setup(&pool)
            .await
            .expect("apalis sqlite schema initializes");
        cc_lb_scheduler::migrations::apply_post_setup_migrations(&pool)
            .await
            .expect("scheduler migrations initialize");
        let scheduler = cc_lb_scheduler::admin::SchedulerAdminHandle::new(
            cc_lb_scheduler::worker::SchedulerBackend::Sqlite(
                cc_lb_scheduler::worker::SqliteSchedulerBackend::new(
                    pool.clone(),
                    Arc::new(cc_lb_clock::SystemClock),
                ),
            ),
        );
        let (oauth_addr, oauth_state) = spawn_mock_anthropic(oauth_state).await;
        let fixture = Self::build(
            oauth_addr,
            oauth_state,
            Some(scheduler.clone()),
            Some(pool),
            None,
        )
        .await;
        (fixture, scheduler)
    }

    async fn build(
        oauth_addr: SocketAddr,
        oauth_state: MockOAuthState,
        scheduler: Option<cc_lb_scheduler::admin::SchedulerAdminHandle>,
        #[cfg(feature = "sqlite")] scheduler_pool: Option<sqlx::SqlitePool>,
        scopes: Option<Vec<String>>,
    ) -> Self {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let test_clock = Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS));
        let clock: ClockHandle = test_clock.clone();
        let storage = admin_test_common::sqlite_storage_with_clock(
            temp_dir.path(),
            "test.sqlite",
            clock.clone(),
        )
        .await;
        let aead = Arc::new(AeadService::from_master_key(MASTER_KEY));
        let config = test_config(oauth_addr, scopes);
        let state = AdminState {
            config_path: None,
            build: admin_test_common::test_build_info(),
            startup_config_overrides: Default::default(),
            storage: Some(storage.clone()),
            key_store: Some(admin_test_common::key_store(storage.clone())),
            aead: Arc::clone(&aead),
            lifecycle: None,
            lazy_refresher: None,
            runtime: None,
            data_dir: None,
            warmup_dialect_dispatcher: None,
            warmup_window_verifier: None,
            limit_reset_usage_refresh: None,
            dynamic_view: admin_test_common::dynamic_view_holder(&config),
            dynamic_view_rebinder: None,
            config: Arc::new(crate::admin_test_common::with_default_admin_profile(config)),
            scheduler,
            admin_auth: crate::admin_test_common::static_token_auth("test-token"),
            start_time: std::time::Instant::now(),
            event_bus: None,
            storage_tail: cc_lb_admin::events::storage_tail_channel(),
            clock: clock.clone(),
            anthropic_org_api: cc_lb_control::anthropic_api_key::AnthropicOrgApi::production()
                .expect("production Anthropic origin parses"),
            post_commit_tracker: Default::default(),
        };

        Self {
            _temp_dir: temp_dir,
            app: router(state),
            storage,
            aead,
            clock,
            oauth_state,
            #[cfg(feature = "sqlite")]
            scheduler_pool,
        }
    }

    async fn create_upstream(
        &self,
        name: &str,
        kind: UpstreamKind,
    ) -> cc_lb_storage_api::UpstreamRecord {
        self.storage
            .create(UpstreamCreate {
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                id: Uuid::new_v4(),
                name: name.to_owned(),
                kind,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                api_key_access: None,
            })
            .await
            .expect("create upstream")
    }

    async fn start(&self, upstream_id: Uuid) -> (StatusCode, Value) {
        self.post_json(
            &format!("/admin/v1/upstreams/{upstream_id}/oauth/start"),
            json!({}),
        )
        .await
    }

    async fn start_draft(&self) -> (StatusCode, Value) {
        self.start_draft_with(json!({})).await
    }

    async fn start_draft_with(&self, body: Value) -> (StatusCode, Value) {
        self.post_json("/admin/v1/oauth/draft/start", body).await
    }

    async fn complete_draft(&self, state_token: &str, code: &str) -> (StatusCode, Value) {
        self.post_json(
            "/admin/v1/oauth/draft/complete",
            json!({ "state_token": state_token, "code": code }),
        )
        .await
    }

    async fn create_from_draft(&self, state_token: &str, name: &str) -> (StatusCode, Value) {
        self.post_json(
            "/admin/v1/upstreams/from-oauth-draft",
            json!({ "state_token": state_token, "name": name }),
        )
        .await
    }

    async fn create_from_draft_with_base_url(
        &self,
        state_token: &str,
        name: &str,
        base_url: &str,
    ) -> (StatusCode, Value) {
        self.post_json(
            "/admin/v1/upstreams/from-oauth-draft",
            json!({
                "state_token": state_token,
                "name": name,
                "base_url": base_url
            }),
        )
        .await
    }

    async fn complete(
        &self,
        upstream_id: Uuid,
        state_token: &str,
        code: &str,
    ) -> (StatusCode, Value) {
        self.post_json(
            &format!("/admin/v1/upstreams/{upstream_id}/oauth/complete"),
            json!({ "state_token": state_token, "code": code }),
        )
        .await
    }

    async fn post_json(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        let response = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header("Authorization", "Bearer test-token")
                    .header("Content-Type", "application/json")
                    .body(Body::from(body.to_string()))
                    .expect("request builds"),
            )
            .await
            .expect("request succeeds");
        json_response(response).await
    }

    async fn put_import(
        &self,
        uri: &str,
        revision: Option<u64>,
        body: Value,
    ) -> axum::response::Response {
        let mut request = Request::builder()
            .method("PUT")
            .uri(uri)
            .header("Authorization", "Bearer test-token")
            .header("Content-Type", "application/json");
        if let Some(revision) = revision {
            request = request.header("If-Match", format!("W/\"{revision}\""));
        }
        self.app
            .clone()
            .oneshot(request.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap()
    }

    async fn get_json(&self, uri: &str) -> (StatusCode, Value) {
        let response = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(uri)
                    .header("Authorization", "Bearer test-token")
                    .body(Body::empty())
                    .expect("request builds"),
            )
            .await
            .expect("request succeeds");
        json_response(response).await
    }

    async fn listed_upstream_names(&self) -> Vec<String> {
        let (status, list) = self.get_json("/admin/v1/upstreams").await;
        assert_eq!(status, StatusCode::OK, "list upstreams: {list}");
        list["upstreams"]
            .as_array()
            .expect("upstreams array")
            .iter()
            .filter_map(|upstream| upstream["name"].as_str().map(str::to_owned))
            .collect()
    }

    /// Starts and completes an OAuth draft, returning its state token.
    async fn completed_draft(&self) -> String {
        let (status, start) = self.start_draft().await;
        assert_eq!(status, StatusCode::OK, "draft start: {start}");
        let state_token = start["state_token"]
            .as_str()
            .expect("state token")
            .to_owned();
        let code = authorize_code(start["authorize_url"].as_str().expect("authorize_url")).await;
        let (status, complete) = self.complete_draft(&state_token, &code).await;
        assert_eq!(status, StatusCode::OK, "draft complete: {complete}");
        state_token
    }

    /// Re-seals the completed draft's tokens under a foreign AAD inside the
    /// stored PKCE flow, so the handshake still loads but the draft tokens no
    /// longer open with the nil AAD the create handler expects.
    async fn rebind_draft_tokens_to_foreign_aad(&self, state_token: &str) {
        let now = now_unix_secs(self.clock.as_ref());
        let flow = self
            .storage
            .get_pkce_flow(state_token, now)
            .await
            .expect("get pkce flow")
            .expect("completed draft flow is stored");
        let payload = self
            .aead
            .decrypt(&flow.encrypted_payload, state_token.as_bytes())
            .expect("open pkce flow payload");
        let mut in_flight: Value = serde_json::from_slice(&payload).expect("pkce flow json");
        let tokens = in_flight
            .pointer_mut("/target/PendingDraft/completed/encrypted_tokens")
            .expect("completed draft carries encrypted tokens");
        let bundle = serde_json::from_value::<AeadEncryptedField<OAuthTokenBundle>>(tokens.take())
            .expect("draft tokens decode")
            .decrypt(&self.aead, Uuid::nil().as_bytes())
            .expect("draft tokens open with the nil AAD");
        let foreign = AeadEncryptedField::<OAuthTokenBundle>::encrypt(
            self.aead.as_ref(),
            &bundle,
            Uuid::new_v4().as_bytes(),
        )
        .expect("re-seal draft tokens");
        *tokens = serde_json::to_value(&foreign).expect("draft tokens encode");
        let payload = serde_json::to_vec(&in_flight).expect("pkce flow json encodes");
        let encrypted_payload = self
            .aead
            .encrypt(&payload, state_token.as_bytes())
            .expect("seal pkce flow payload");
        self.storage
            .put_pkce_flow(&StoredOAuthPkceFlow {
                encrypted_payload,
                ..flow
            })
            .await
            .expect("replace pkce flow");
    }

    async fn get_oauth_status(&self, upstream_id: Uuid) -> (StatusCode, Value) {
        let response = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!("/admin/v1/upstreams/{upstream_id}/oauth/status"))
                    .header("Authorization", "Bearer test-token")
                    .body(Body::empty())
                    .expect("request builds"),
            )
            .await
            .expect("request succeeds");
        json_response(response).await
    }

    async fn seed_expired_credentials(
        &self,
        upstream: &cc_lb_storage_api::UpstreamRecord,
    ) -> cc_lb_storage_api::UpstreamRecord {
        let expired_at = now_unix_secs(self.clock.as_ref()).saturating_sub(3600);
        self.store_bundle(
            upstream,
            OAuthTokenBundle {
                oauth_profile: Default::default(),
                access_token: "sk-ant-oat01-expired-seed".to_owned(),
                refresh_token: "sk-ant-ort01-expired-seed".to_owned(),
                expires_at_unix_secs: expired_at,
                issued_at_unix_secs: None,
                refresh_token_expires_at_unix_secs: None,
                account_id: None,
                project_id: None,
                scopes: vec!["org:profile".to_owned()],
                never_refresh: false,
                muse: None,
            },
        )
        .await
    }

    async fn store_bundle(
        &self,
        upstream: &cc_lb_storage_api::UpstreamRecord,
        bundle: OAuthTokenBundle,
    ) -> cc_lb_storage_api::UpstreamRecord {
        let encrypted = AeadEncryptedField::<OAuthTokenBundle>::encrypt(
            self.aead.as_ref(),
            &bundle,
            upstream.id.as_bytes(),
        )
        .expect("encrypt bundle");
        self.storage
            .store_oauth_tokens(
                upstream.id,
                upstream.revision,
                encrypted,
                bundle.never_refresh,
            )
            .await
            .expect("store oauth tokens")
    }

    async fn decrypt_bundle(&self, upstream_id: Uuid) -> OAuthTokenBundle {
        let stored = self
            .storage
            .get_by_id(upstream_id)
            .await
            .expect("get upstream")
            .expect("stored upstream");
        stored
            .oauth_credentials
            .expect("oauth credentials")
            .decrypt(&self.aead, upstream_id.as_bytes())
            .expect("decrypt tokens")
    }

    async fn audit_entries(&self, needle: &str) -> Vec<AuditEntry> {
        let entries = self
            .storage
            .query_recent_audit(AuditQueryScope::All, 0, u64::MAX, 100, false)
            .await
            .expect("query audit");
        assert!(
            entries.iter().any(|entry| {
                entry
                    .admin_action
                    .as_deref()
                    .is_some_and(|action| action.contains(needle))
            }),
            "missing {needle} audit"
        );
        entries
    }
}

fn now_unix_secs(clock: &dyn cc_lb_clock::Clock) -> u64 {
    cc_lb_clock::unix_secs(clock.now())
}

#[tokio::test]
async fn xai_reconnect_start_rejects_missing_or_unrecoverable_saved_subject() {
    let fixture = Fixture::new().await;
    let upstream = fixture
        .create_upstream("xai-reconnect", UpstreamKind::XaiOauth)
        .await;
    let (status, response) = fixture.start(upstream.id).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(response["error"], "missing_existing_identity");
    assert_eq!(response["stage"], "identity");

    let upstream = fixture
        .store_bundle(
            &upstream,
            OAuthTokenBundle {
                access_token: "opaque-access-token".to_owned(),
                refresh_token: "refresh-token".to_owned(),
                expires_at_unix_secs: TEST_NOW_UNIX_SECS + 3600,
                issued_at_unix_secs: None,
                refresh_token_expires_at_unix_secs: None,
                account_id: Some(" ".to_owned()),
                project_id: None,
                oauth_profile: Default::default(),
                scopes: Vec::new(),
                never_refresh: false,
                muse: None,
            },
        )
        .await;
    let (status, response) = fixture.start(upstream.id).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(response["error"], "missing_existing_identity");
    assert_eq!(response["stage"], "identity");
}

async fn happy_pkce_roundtrip_persists_encrypted_tokens_and_emits_redacted_audit() {
    let fixture = Fixture::new().await;
    let upstream = fixture
        .create_upstream("claude-sub", UpstreamKind::AnthropicOauth)
        .await;

    let (status, start) = fixture.start(upstream.id).await;
    assert_eq!(status, StatusCode::OK);
    let code = authorize_code(start["authorize_url"].as_str().expect("authorize_url")).await;
    let state_token = start["state_token"].as_str().expect("state_token");

    let (status, complete) = fixture.complete(upstream.id, state_token, &code).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(complete["upstream_id"], upstream.id.to_string());
    assert_eq!(
        complete["access_token_fingerprint"]
            .as_str()
            .expect("fingerprint")
            .len(),
        8
    );

    let stored = fixture
        .storage
        .get_by_id(upstream.id)
        .await
        .expect("get upstream")
        .expect("stored upstream");
    let bundle: OAuthTokenBundle = stored
        .oauth_credentials
        .expect("oauth credentials")
        .decrypt(&fixture.aead, upstream.id.as_bytes())
        .expect("decrypt tokens");
    assert!(bundle.access_token.starts_with("sk-ant-oat01-"));
    assert!(bundle.refresh_token.starts_with("sk-ant-ort01-"));
    assert_eq!(
        complete["access_token_fingerprint"],
        fingerprint(&bundle.access_token)
    );

    let audit = fixture.audit_entries("upstream_oauth_complete").await;
    let start_route = format!("/admin/v1/upstreams/{}/oauth/start", upstream.id);
    let complete_route = format!("/admin/v1/upstreams/{}/oauth/complete", upstream.id);
    assert!(audit.iter().any(|entry| {
        entry.route == start_route
            && entry.upstream == upstream.name
            && entry
                .admin_action
                .as_deref()
                .is_some_and(|action| action.contains("upstream_oauth_start"))
    }));
    assert!(audit.iter().any(|entry| {
        entry.route == complete_route
            && entry.upstream == upstream.name
            && entry
                .admin_action
                .as_deref()
                .is_some_and(|action| action.contains("upstream_oauth_complete"))
    }));
    let serialized_audit = serde_json::to_string(&audit).expect("serialize audit");
    assert!(
        serialized_audit.contains(
            complete["access_token_fingerprint"]
                .as_str()
                .expect("fingerprint")
        )
    );
    assert!(!serialized_audit.contains(&bundle.access_token));
    assert!(!serialized_audit.contains(&bundle.refresh_token));
}

async fn tampered_state_token_returns_400_invalid_state() {
    let fixture = Fixture::new().await;
    let upstream = fixture
        .create_upstream("tampered-state", UpstreamKind::AnthropicOauth)
        .await;
    let (status, start) = fixture.start(upstream.id).await;
    assert_eq!(status, StatusCode::OK);
    let code = authorize_code(start["authorize_url"].as_str().expect("authorize_url")).await;

    let (status, body) = fixture.complete(upstream.id, "tampered", &code).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "invalid_state");
}

async fn reusing_code_after_completion_returns_400() {
    let fixture = Fixture::new().await;
    let upstream = fixture
        .create_upstream("reuse-code", UpstreamKind::AnthropicOauth)
        .await;
    let (status, start) = fixture.start(upstream.id).await;
    assert_eq!(status, StatusCode::OK);
    let code = authorize_code(start["authorize_url"].as_str().expect("authorize_url")).await;
    let state_token = start["state_token"].as_str().expect("state_token");
    let (status, _) = fixture.complete(upstream.id, state_token, &code).await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = fixture.complete(upstream.id, state_token, &code).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "invalid_state");
}

async fn upstream_wrong_kind_anthropic_api_key_returns_400() {
    let fixture = Fixture::new().await;
    let upstream = fixture
        .create_upstream("api-key-upstream", UpstreamKind::AnthropicApiKey)
        .await;

    let (status, body) = fixture.start(upstream.id).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "wrong_kind");
}

async fn unknown_upstream_start_returns_json_404() {
    let fixture = Fixture::new().await;

    let (status, body) = fixture.start(Uuid::new_v4()).await;

    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "upstream_not_found");
}

async fn audit_entries_contain_fingerprint_only_no_raw_tokens() {
    let fixture = Fixture::new().await;
    let upstream = fixture
        .create_upstream("audit-redaction", UpstreamKind::AnthropicOauth)
        .await;
    let (status, start) = fixture.start(upstream.id).await;
    assert_eq!(status, StatusCode::OK);
    let code = authorize_code(start["authorize_url"].as_str().expect("authorize_url")).await;
    let state_token = start["state_token"].as_str().expect("state_token");
    let (status, complete) = fixture.complete(upstream.id, state_token, &code).await;
    assert_eq!(status, StatusCode::OK);

    let stored = fixture
        .storage
        .get_by_id(upstream.id)
        .await
        .expect("get upstream")
        .expect("stored upstream");
    let bundle: OAuthTokenBundle = stored
        .oauth_credentials
        .expect("oauth credentials")
        .decrypt(&fixture.aead, upstream.id.as_bytes())
        .expect("decrypt tokens");
    let serialized_audit =
        serde_json::to_string(&fixture.audit_entries("upstream_oauth_complete").await)
            .expect("serialize audit");

    assert!(
        serialized_audit.contains(
            complete["access_token_fingerprint"]
                .as_str()
                .expect("fingerprint")
        )
    );
    assert!(!serialized_audit.contains(&bundle.access_token));
    assert!(!serialized_audit.contains(&bundle.refresh_token));
    assert!(!complete.to_string().contains(&bundle.access_token));
    assert!(!complete.to_string().contains(&bundle.refresh_token));
}

async fn complete_with_stale_revision_returns_409() {
    let fixture = Fixture::new().await;
    let upstream = fixture
        .create_upstream("stale-revision", UpstreamKind::AnthropicOauth)
        .await;
    let (status, start) = fixture.start(upstream.id).await;
    assert_eq!(status, StatusCode::OK);
    fixture
        .storage
        .update(
            upstream.id,
            upstream.revision,
            cc_lb_storage_api::UpstreamUpdate {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .await
        .expect("bump revision");
    let code = authorize_code(start["authorize_url"].as_str().expect("authorize_url")).await;
    let state_token = start["state_token"].as_str().expect("state_token");

    let (status, body) = fixture.complete(upstream.id, state_token, &code).await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "stale_revision");
    assert_eq!(body["current_revision"], upstream.revision + 1);
}

async fn draft_start_returns_top_level_authorize_url_and_state() {
    let fixture = Fixture::new().await;

    let (status, start) = fixture.start_draft().await;

    assert_eq!(status, StatusCode::OK);
    assert!(
        start["authorize_url"]
            .as_str()
            .is_some_and(|url| url.contains("/oauth/authorize") && url.contains("state="))
    );
    assert!(
        start["state_token"]
            .as_str()
            .is_some_and(|token| !token.is_empty())
    );
    assert!(start.get("revision").is_none());
}

async fn draft_complete_invalid_code_reaches_endpoint_and_returns_structured_error() {
    let fixture = Fixture::new().await;
    let (status, start) = fixture.start_draft().await;
    assert_eq!(status, StatusCode::OK);
    let state_token = start["state_token"].as_str().expect("state token");

    let (status, body) = fixture
        .complete_draft(state_token, "invalid-test-code")
        .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "invalid_grant");
}

async fn create_from_incomplete_draft_returns_invalid_state() {
    let fixture = Fixture::new().await;
    let (status, start) = fixture.start_draft().await;
    assert_eq!(status, StatusCode::OK);
    let state_token = start["state_token"].as_str().expect("state token");

    let (status, body) = fixture
        .create_from_draft(state_token, "draft-upstream")
        .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "invalid_state");
}

async fn create_from_draft_with_invalid_name_returns_structured_bad_request() {
    let fixture = Fixture::new().await;

    let (status, body) = fixture
        .create_from_draft("unused-state-token", "system.blocked")
        .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "invalid_input");
    assert_eq!(body["field"], "upstream.name");
    assert!(
        body["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("system"))
    );
}

async fn create_from_completed_draft_with_active_name_returns_name_conflict() {
    let fixture = Fixture::new().await;
    let existing = fixture
        .create_upstream("draft-name-conflict", UpstreamKind::AnthropicOauth)
        .await;
    let (status, start) = fixture.start_draft().await;
    assert_eq!(status, StatusCode::OK);
    let state_token = start["state_token"].as_str().expect("state token");
    let code = authorize_code(start["authorize_url"].as_str().expect("authorize_url")).await;
    let (status, _) = fixture.complete_draft(state_token, &code).await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = fixture
        .create_from_draft(state_token, "draft-name-conflict")
        .await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "upstream_name_conflict");
    assert_eq!(body["name"], "draft-name-conflict");
    assert_eq!(body["existing_upstream_id"], existing.id.to_string());
}

async fn oauth_draft_precreation_decrypt_failure_deletes_pkce_flow() {
    let fixture = Fixture::new().await;
    let state_token = fixture.completed_draft().await;
    fixture
        .rebind_draft_tokens_to_foreign_aad(&state_token)
        .await;

    let (status, body) = fixture
        .create_from_draft(&state_token, "draft-decrypt-failure")
        .await;

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"], "oauth_draft_create_failed");
    assert!(
        fixture
            .storage
            .get_by_name("draft-decrypt-failure")
            .await
            .expect("get_by_name")
            .is_none(),
        "decrypt failure must not create an upstream"
    );
    assert!(
        !fixture
            .listed_upstream_names()
            .await
            .iter()
            .any(|name| name == "draft-decrypt-failure"),
        "decrypt failure must not list an upstream"
    );
    let (status, retry) = fixture
        .create_from_draft(&state_token, "draft-decrypt-failure")
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{retry}");
    assert_eq!(retry["error"], "invalid_state");
}

async fn oauth_draft_post_create_metadata_failure_rolls_back_via_hard_delete() {
    let fixture = Fixture::new().await;
    let state_token = fixture.completed_draft().await;
    sqlx::query(
        "CREATE TRIGGER fail_subscription_metadata_insert BEFORE INSERT ON upstream_subscription_metadata_v1 BEGIN SELECT RAISE(ABORT, 'injected subscription metadata failure'); END",
    )
    .execute(fixture.storage.pool())
    .await
    .expect("install subscription metadata trigger");

    let (status, body) = fixture
        .create_from_draft(&state_token, "draft-metadata-failure")
        .await;

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"], "oauth_draft_create_failed");
    assert!(
        fixture
            .storage
            .get_by_name("draft-metadata-failure")
            .await
            .expect("get_by_name")
            .is_none(),
        "rolled-back upstream must not be readable by name"
    );
    assert!(
        !fixture
            .listed_upstream_names()
            .await
            .iter()
            .any(|name| name == "draft-metadata-failure"),
        "rolled-back upstream must not be listed"
    );
    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM upstream_spec_v1 WHERE name = ?")
        .bind("draft-metadata-failure")
        .fetch_one(fixture.storage.pool())
        .await
        .expect("count spec rows");
    assert_eq!(
        remaining, 0,
        "rollback must hard-delete the upstream, not soft-delete it"
    );
    let (status, retry) = fixture
        .create_from_draft(&state_token, "draft-metadata-failure")
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{retry}");
    assert_eq!(retry["error"], "invalid_state");
}

async fn create_from_oauth_draft_returns_the_stored_base_url_without_secrets() {
    let fixture = Fixture::new().await;
    let (status, start) = fixture.start_draft().await;
    assert_eq!(status, StatusCode::OK);
    let state_token = start["state_token"].as_str().expect("state token");
    let code = authorize_code(start["authorize_url"].as_str().expect("authorize_url")).await;
    let (status, _) = fixture.complete_draft(state_token, &code).await;
    assert_eq!(status, StatusCode::OK);

    let base_url = "https://oauth-gateway.example.com/v1/";
    let (status, created) = fixture
        .create_from_draft_with_base_url(state_token, "draft-base-url", base_url)
        .await;

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["base_url"], base_url);
    assert!(created.get("api_key_value").is_none());
    assert!(created.get("access_token").is_none());
    assert!(created.get("refresh_token").is_none());

    let upstream_id = created["id"]
        .as_str()
        .expect("created upstream id")
        .parse()
        .expect("upstream id parses");
    let stored = fixture
        .storage
        .get_by_id(upstream_id)
        .await
        .expect("load stored upstream")
        .expect("stored upstream");
    assert_eq!(stored.base_url.as_ref().map(Url::as_str), Some(base_url));
}

async fn create_from_oauth_draft_audits_human_readable_upstream_name() {
    let fixture = Fixture::new().await;
    let (status, start) = fixture.start_draft().await;
    assert_eq!(status, StatusCode::OK);
    let state_token = start["state_token"].as_str().expect("state token");
    let code = authorize_code(start["authorize_url"].as_str().expect("authorize_url")).await;
    let (status, _) = fixture.complete_draft(state_token, &code).await;
    assert_eq!(status, StatusCode::OK);

    let upstream_name = "draft-audit-name";
    let (status, created) = fixture.create_from_draft(state_token, upstream_name).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["name"], upstream_name);

    let audit = fixture
        .audit_entries("upstream_create_from_oauth_draft")
        .await;
    assert!(audit.iter().any(|entry| {
        entry.route == "/admin/v1/upstreams/from-oauth-draft"
            && entry.upstream == upstream_name
            && entry
                .admin_action
                .as_deref()
                .is_some_and(|action| action == "upstream_create_from_oauth_draft")
    }));
}

async fn oauth_status_reflects_completion_realtime() {
    let fixture = Fixture::new().await;
    let upstream = fixture
        .create_upstream("realtime-status", UpstreamKind::AnthropicOauth)
        .await;

    let (status, before) = fixture.get_oauth_status(upstream.id).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(before["has_credentials"], false);
    assert_eq!(before["status"], "missing");
    assert!(before["expires_at_unix_secs"].is_null());

    let (status, start) = fixture.start(upstream.id).await;
    assert_eq!(status, StatusCode::OK);
    let code = authorize_code(start["authorize_url"].as_str().expect("authorize_url")).await;
    let state_token = start["state_token"].as_str().expect("state_token");
    let (status, _complete) = fixture.complete(upstream.id, state_token, &code).await;
    assert_eq!(status, StatusCode::OK);

    let (status, after) = fixture.get_oauth_status(upstream.id).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(after["has_credentials"], true);
    assert_eq!(after["status"], "active");
    let expires = after["expires_at_unix_secs"]
        .as_u64()
        .expect("expires_at_unix_secs present after complete");
    assert!(
        expires > now_unix_secs(fixture.clock.as_ref()),
        "expires_at_unix_secs {expires} should be in the future"
    );
    assert_eq!(after["refresh_token_present"], true);
}

async fn oauth_status_unchanged_when_only_start_called() {
    let fixture = Fixture::new().await;
    let upstream = fixture
        .create_upstream("start-only-no-flip", UpstreamKind::AnthropicOauth)
        .await;

    let (status, before) = fixture.get_oauth_status(upstream.id).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(before["has_credentials"], false);
    assert_eq!(before["status"], "missing");

    let (status, start) = fixture.start(upstream.id).await;
    assert_eq!(status, StatusCode::OK);
    assert!(start["authorize_url"].as_str().is_some());

    let (status, after) = fixture.get_oauth_status(upstream.id).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        before, after,
        "/oauth/status must be byte-identical when /oauth/complete has not run"
    );
}

async fn oauth_status_flips_from_expired_to_active_after_reconnect() {
    let fixture = Fixture::new().await;
    let upstream = fixture
        .create_upstream("reconnect-expired", UpstreamKind::AnthropicOauth)
        .await;
    let seeded = fixture.seed_expired_credentials(&upstream).await;

    let (status, before) = fixture.get_oauth_status(upstream.id).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(before["has_credentials"], true);
    assert_eq!(before["status"], "expired");
    let before_expires = before["expires_at_unix_secs"]
        .as_u64()
        .expect("seeded expiry");
    assert!(
        before_expires < now_unix_secs(fixture.clock.as_ref()),
        "seeded expiry {before_expires} must be in the past"
    );

    let (status, start) = fixture.start(seeded.id).await;
    assert_eq!(status, StatusCode::OK);
    let code = authorize_code(start["authorize_url"].as_str().expect("authorize_url")).await;
    let state_token = start["state_token"].as_str().expect("state_token");
    let (status, _complete) = fixture.complete(seeded.id, state_token, &code).await;
    assert_eq!(status, StatusCode::OK);

    let (status, after) = fixture.get_oauth_status(seeded.id).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(after["has_credentials"], true);
    assert_eq!(after["status"], "active");
    let after_expires = after["expires_at_unix_secs"]
        .as_u64()
        .expect("expiry after reconnect");
    assert!(
        after_expires > now_unix_secs(fixture.clock.as_ref()),
        "post-reconnect expiry {after_expires} must be in the future"
    );
    assert_ne!(
        before_expires, after_expires,
        "expiry must change once new tokens land"
    );
}

#[cfg(feature = "sqlite")]
async fn gemini_oauth_draft_seeds_bootstrap_and_keeps_project_id() {
    oauth_draft_bootstrap_matrix(UpstreamKind::GeminiOauth).await;
}

#[cfg(feature = "sqlite")]
async fn openai_oauth_draft_seeds_bootstrap_and_keeps_account_id() {
    oauth_draft_bootstrap_matrix(UpstreamKind::OpenaiOauth).await;
}

#[cfg(feature = "sqlite")]
async fn oauth_draft_bootstrap_matrix(kind: UpstreamKind) {
    let (provider, account_id, project_id, access_token) = match kind {
        UpstreamKind::OpenaiOauth => (
            "openai",
            Some("acct_draft"),
            None,
            test_openai_access_token("acct_draft"),
        ),
        UpstreamKind::GeminiOauth => (
            "gemini",
            None,
            Some("gemini-project"),
            "ya29.fixture-access".to_owned(),
        ),
        _ => unreachable!("fixture only covers OpenAI and Gemini"),
    };

    for never_refresh in [false, true] {
        let (fixture, scheduler) = Fixture::new_with_scheduler().await;
        let bundle = OAuthTokenBundle {
            access_token: access_token.clone(),
            refresh_token: if never_refresh {
                String::new()
            } else {
                "fixture-refresh".to_owned()
            },
            expires_at_unix_secs: TEST_NOW_UNIX_SECS + 3600,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            account_id: account_id.map(str::to_owned),
            project_id: project_id.map(str::to_owned),
            oauth_profile: Default::default(),
            scopes: vec!["openid".to_owned()],
            never_refresh,
            muse: None,
        };
        let aead = AeadService::from_master_key(MASTER_KEY);
        let tokens = AeadEncryptedField::encrypt(&aead, &bundle, Uuid::nil().as_bytes()).unwrap();
        let state_token = format!("completed-{provider}-draft");
        let payload = json!({
            "provider": provider,
            "created_at_unix_secs": TEST_NOW_UNIX_SECS,
            "initiated_by": cc_lb_storage_api::AuditActorFields::system("fixture"),
            "target": {"PendingDraft": {"completed": {
                "encrypted_tokens": tokens,
                "subscription_metadata_record": {
                    "upstream_id": Uuid::nil(),
                    "observed_at_unix_millis": TEST_NOW_UNIX_SECS * 1000,
                },
                "organization_metadata_record": null,
                "fetched_at_unix_secs": TEST_NOW_UNIX_SECS,
            }}},
        });
        fixture
            .storage
            .put_pkce_flow(&StoredOAuthPkceFlow {
                state_token: state_token.clone(),
                encrypted_payload: AeadEncryptedField::encrypt(
                    &aead,
                    &payload,
                    state_token.as_bytes(),
                )
                .unwrap()
                .ciphertext()
                .to_vec(),
                created_at_unix_secs: TEST_NOW_UNIX_SECS,
                expires_at_unix_secs: TEST_NOW_UNIX_SECS + 900,
            })
            .await
            .unwrap();
        let (status, body) = fixture
            .post_json(
                "/admin/v1/upstreams/from-oauth-draft",
                json!({"name": format!("{provider}-draft"), "state_token": state_token}),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let upstream_id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
        let (status, fetched) = fixture
            .get_json(&format!("/admin/v1/upstreams/{upstream_id}"))
            .await;
        assert_eq!(status, StatusCode::OK, "{fetched}");
        assert_eq!(fetched["warmup_enabled"], true);
        let bundle = fixture.decrypt_bundle(upstream_id).await;
        match kind {
            UpstreamKind::OpenaiOauth => {
                assert_eq!(bundle.account_id.as_deref(), Some("acct_draft"));
            }
            UpstreamKind::GeminiOauth => {
                assert_eq!(bundle.project_id.as_deref(), Some("gemini-project"));
            }
            _ => unreachable!("fixture only covers OpenAI and Gemini"),
        }
        assert_eq!(bundle.never_refresh, never_refresh);
        assert_eq!(bundle.refresh_token.is_empty(), never_refresh);
        assert_eq!(bundle.expires_at_unix_secs, TEST_NOW_UNIX_SECS + 3_600);
        assert_eq!(bundle.refresh_token_expires_at_unix_secs, None);
        let bootstrap_at = i64::try_from(TEST_NOW_UNIX_SECS).expect("test timestamp fits");
        assert_eq!(
            scheduler
                .next_run_for_upstream(upstream_id, "oauth_refresh")
                .await
                .expect("next run query succeeds"),
            (!never_refresh).then_some(bootstrap_at),
            "only refreshable credentials must seed an immediate bootstrap refresh task"
        );
        assert_eq!(
            scheduler
                .next_run_for_upstream(upstream_id, "warmup")
                .await
                .expect("next run query succeeds"),
            Some(bootstrap_at),
            "the created upstream must seed its primary warmup lane"
        );
        // The fixture uses Gemini CLI rather than Antigravity, so neither
        // provider has a third-party lane.
        assert_eq!(
            scheduler
                .next_run_for_upstream(upstream_id, "warmup_third_party")
                .await
                .expect("next run query succeeds"),
            None,
            "only Antigravity Gemini credentials seed the third-party warmup lane"
        );
        let usage_poll_rows: Vec<(Vec<u8>, i64)> =
            sqlx::query_as("SELECT job, run_at FROM Jobs WHERE job_type = 'cron'")
                .fetch_all(fixture.scheduler_pool.as_ref().expect("scheduler pool"))
                .await
                .expect("cron jobs query succeeds");
        let usage_poll_run_at = usage_poll_rows
            .into_iter()
            .find_map(|(body, run_at)| {
                let job: Value = serde_json::from_slice(&body).expect("cron job JSON");
                (job["type"] == "oauth_usage_poll").then_some(run_at)
            })
            .expect("OAuth usage poll is seeded");
        assert_eq!(
            usage_poll_run_at, bootstrap_at,
            "refreshable and access-only drafts must both seed an immediate usage poll"
        );
    }
}

async fn oauth_bundle_import_is_rejected_before_creating_any_upstream() {
    let fixture = Fixture::new().await;
    let bundle = json!({
        "access_token": "imported-access",
        "refresh_token": "imported-refresh",
        "expires_at_unix_secs": TEST_NOW_UNIX_SECS + 3_600,
        "scopes": ["openid"],
        "never_refresh": false
    });

    for kind in [
        "anthropic_oauth",
        "openai_api_key",
        "openai_oauth",
        "gemini_api_key",
        "gemini_oauth",
        "xai_oauth",
    ] {
        let name = format!("rejected-{kind}");
        let (status, body) = fixture
            .post_json(
                "/admin/v1/upstreams",
                json!({
                    "name": name,
                    "kind": kind,
                    "oauth_tokens": bundle.clone()
                }),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{kind} import must be rejected: {body}"
        );
        assert_eq!(body["field"], "oauth_tokens");
        assert!(!fixture.listed_upstream_names().await.contains(&name));
    }
}

#[cfg(feature = "sqlite")]
async fn oauth_reconnect_seeds_refresh_at_granted_expiry_and_preserves_disabled_state(
    granted_secs: u64,
    refresh_before_expiry_secs: u64,
) {
    let (fixture, scheduler) = Fixture::with_oauth_state_and_scheduler(
        MockOAuthState::default().with_expires_in_cap(granted_secs),
    )
    .await;
    let upstream = fixture
        .create_upstream("reconnect-scheduled", UpstreamKind::AnthropicOauth)
        .await;
    let seeded = fixture.seed_expired_credentials(&upstream).await;
    let disabled = fixture
        .storage
        .update(
            seeded.id,
            seeded.revision,
            cc_lb_storage_api::UpstreamUpdate {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .await
        .expect("disable upstream");

    let (status, start) = fixture.start(disabled.id).await;
    assert_eq!(status, StatusCode::OK);
    let code = authorize_code(start["authorize_url"].as_str().expect("authorize_url")).await;
    let state_token = start["state_token"].as_str().expect("state_token");
    let (status, _complete) = fixture.complete(disabled.id, state_token, &code).await;
    assert_eq!(status, StatusCode::OK);

    let stored = fixture
        .storage
        .get_by_id(disabled.id)
        .await
        .expect("get reconnected upstream")
        .expect("reconnected upstream exists");
    assert!(
        !stored.enabled,
        "reconnect must not enable a disabled upstream"
    );
    assert!(
        stored.oauth_token_generation > disabled.oauth_token_generation,
        "reconnect must advance the credential generation"
    );
    let bundle = fixture.decrypt_bundle(disabled.id).await;
    let expected_run_at = bundle.expires_at_unix_secs - refresh_before_expiry_secs;
    assert_eq!(
        scheduler
            .next_run_for_upstream(disabled.id, "oauth_refresh")
            .await
            .expect("next run query succeeds"),
        Some(i64::try_from(expected_run_at).expect("run timestamp fits")),
        "reconnect refresh must wait for the new access-token cadence"
    );
    assert!(
        expected_run_at > TEST_NOW_UNIX_SECS,
        "reconnect must not seed an immediate refresh"
    );
    assert_eq!(
        fixture.oauth_state.requested_expires_in().len(),
        1,
        "reconnect must not issue a redundant token request"
    );

    let (status, oauth_status) = fixture.get_oauth_status(disabled.id).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(oauth_status["status"], "active");
}

#[cfg(feature = "sqlite")]
async fn long_lived_oauth_reconnect_skips_refresh_task() {
    let (fixture, scheduler) = Fixture::new_with_scheduler().await;
    let upstream = fixture
        .create_upstream("reconnect-long-lived", UpstreamKind::AnthropicOauth)
        .await;
    let seeded = fixture.seed_expired_credentials(&upstream).await;

    let (status, start) = fixture.start(seeded.id).await;
    assert_eq!(status, StatusCode::OK);
    let code = authorize_code(start["authorize_url"].as_str().expect("authorize_url")).await;
    let state_token = start["state_token"].as_str().expect("state_token");
    let (status, _complete) = fixture.complete(seeded.id, state_token, &code).await;
    assert_eq!(status, StatusCode::OK);

    assert!(
        fixture.decrypt_bundle(seeded.id).await.never_refresh,
        "long-lived reconnect credentials must remain non-refreshable"
    );
    assert_eq!(
        scheduler
            .next_run_for_upstream(seeded.id, "oauth_refresh")
            .await
            .expect("next run query succeeds"),
        None,
        "long-lived reconnect must not seed an oauth refresh task"
    );
}

/// Drives draft/start → draft/complete → upstreams/from-oauth-draft and returns
/// the draft-complete body plus the upstream id of the created upstream.
async fn run_draft_flow(fixture: &Fixture, start_body: Value) -> (Value, Uuid) {
    let (status, start) = fixture.start_draft_with(start_body).await;
    assert_eq!(status, StatusCode::OK);
    let state_token = start["state_token"].as_str().expect("state token");
    let code = authorize_code(start["authorize_url"].as_str().expect("authorize_url")).await;

    let (status, complete) = fixture.complete_draft(state_token, &code).await;
    assert_eq!(status, StatusCode::OK);

    let name = format!("oauth-draft-{}", Uuid::new_v4().simple());
    let (status, created) = fixture.create_from_draft(state_token, &name).await;
    assert_eq!(status, StatusCode::CREATED);
    let upstream_id = created["id"]
        .as_str()
        .expect("created upstream id")
        .parse()
        .expect("upstream id parses");
    (complete, upstream_id)
}

async fn long_lived_is_default_and_stored_as_non_refreshable() {
    let fixture = Fixture::new().await;

    let (complete, upstream_id) = run_draft_flow(&fixture, json!({})).await;

    assert_eq!(complete["mode"], "long_lived_365d");
    assert_eq!(complete["long_lived_fallback"], false);
    assert!(complete["fallback_reason"].is_null());
    assert_eq!(
        complete["granted_expires_in_secs"],
        cc_lb_config::LONG_LIVED_ACCESS_TOKEN_EXPIRES_IN_SECS
    );
    let bundle = fixture.decrypt_bundle(upstream_id).await;
    assert!(bundle.never_refresh);
    assert!(
        !bundle.refresh_token.is_empty(),
        "long-lived credentials still store the granted refresh token"
    );
    assert_eq!(
        bundle.expires_at_unix_secs,
        TEST_NOW_UNIX_SECS + cc_lb_config::LONG_LIVED_ACCESS_TOKEN_EXPIRES_IN_SECS,
    );
}

async fn default_connect_requests_long_lived_and_stores_it() {
    let fixture = Fixture::new().await;

    let (complete, upstream_id) = run_draft_flow(&fixture, json!({})).await;

    assert_eq!(complete["mode"], "long_lived_365d");
    assert_eq!(complete["long_lived_fallback"], false);
    assert!(complete["fallback_reason"].is_null());
    assert_eq!(
        complete["granted_expires_in_secs"],
        cc_lb_config::LONG_LIVED_ACCESS_TOKEN_EXPIRES_IN_SECS
    );
    assert_eq!(
        fixture.oauth_state.requested_expires_in().as_slice(),
        &[Some(cc_lb_config::LONG_LIVED_ACCESS_TOKEN_EXPIRES_IN_SECS)],
        "the default connect must request the 365-day lifetime"
    );
    let bundle = fixture.decrypt_bundle(upstream_id).await;
    assert!(bundle.never_refresh);
    assert!(!bundle.refresh_token.is_empty());
    assert_eq!(
        bundle.expires_at_unix_secs,
        TEST_NOW_UNIX_SECS + cc_lb_config::LONG_LIVED_ACCESS_TOKEN_EXPIRES_IN_SECS,
    );
}

async fn run_rejected_long_lived_draft(
    shape: RejectionShape,
) -> (Value, OAuthTokenBundle, Vec<Option<u64>>) {
    let oauth_state = MockOAuthState::default()
        .with_expires_in_rejection(ExpiresInRejection::AnyExpiresIn, shape);
    let fixture = Fixture::with_oauth_state(oauth_state).await;

    let (complete, upstream_id) = run_draft_flow(&fixture, json!({})).await;
    let bundle = fixture.decrypt_bundle(upstream_id).await;
    let requested_expires_in = fixture.oauth_state.requested_expires_in();
    (complete, bundle, requested_expires_in)
}

async fn long_lived_exchange_falls_back_on_invalid_expiry_for_scope() {
    let (complete, bundle, requested_expires_in) =
        run_rejected_long_lived_draft(RejectionShape::InvalidExpiryForScope).await;

    assert_eq!(complete["mode"], "refreshing");
    assert_eq!(complete["long_lived_fallback"], true);
    assert_eq!(complete["fallback_reason"], "rejected");
    assert_eq!(complete["granted_expires_in_secs"], 3600);
    assert_eq!(
        requested_expires_in.as_slice(),
        &[
            Some(cc_lb_config::LONG_LIVED_ACCESS_TOKEN_EXPIRES_IN_SECS),
            None
        ],
        "the rejected exchange must be retried without expires_in"
    );
    // The same authorization code was re-exchanged without expires_in: the mock
    // only issues a token when the retry succeeds.
    assert!(!bundle.never_refresh);
    assert!(bundle.access_token.starts_with("sk-ant-oat01-"));
    assert_eq!(bundle.expires_at_unix_secs, TEST_NOW_UNIX_SECS + 3600);
}

async fn long_lived_exchange_falls_back_on_custom_expires_in_not_allowed() {
    let (complete, bundle, requested_expires_in) = run_rejected_long_lived_draft(
        RejectionShape::CustomExpiresInNotAllowed("user:mcp_servers".to_owned()),
    )
    .await;

    assert_eq!(complete["mode"], "refreshing");
    assert_eq!(complete["long_lived_fallback"], true);
    assert_eq!(complete["fallback_reason"], "rejected");
    assert_eq!(complete["granted_expires_in_secs"], 3600);
    assert_eq!(
        requested_expires_in.as_slice(),
        &[
            Some(cc_lb_config::LONG_LIVED_ACCESS_TOKEN_EXPIRES_IN_SECS),
            None
        ],
        "the rejected exchange must be retried without expires_in"
    );
    assert!(!bundle.never_refresh);
    assert!(bundle.access_token.starts_with("sk-ant-oat01-"));
}

async fn long_lived_exchange_reports_scope_rejected_for_non_inference_scope() {
    // An operator who configures a scope Anthropic will not grant a year-long
    // token for (here `org:create_api_key`) must see that their own scope
    // choice caused the fallback, not a generic rejection.
    let oauth_state = MockOAuthState::default().with_expires_in_rejection(
        ExpiresInRejection::Scope("org:create_api_key".to_owned()),
        RejectionShape::CustomExpiresInNotAllowed("org:create_api_key".to_owned()),
    );
    let fixture = Fixture::with_oauth_state_and_scopes(
        oauth_state,
        vec![
            "user:profile".to_owned(),
            "user:inference".to_owned(),
            "org:create_api_key".to_owned(),
        ],
    )
    .await;

    let (complete, upstream_id) = run_draft_flow(&fixture, json!({})).await;

    assert_eq!(complete["mode"], "refreshing");
    assert_eq!(complete["long_lived_fallback"], true);
    assert_eq!(complete["fallback_reason"], "scope_rejected");
    assert_eq!(complete["granted_expires_in_secs"], 3600);
    assert_eq!(
        fixture.oauth_state.requested_expires_in().as_slice(),
        &[
            Some(cc_lb_config::LONG_LIVED_ACCESS_TOKEN_EXPIRES_IN_SECS),
            None
        ],
        "the rejected exchange must be retried without expires_in"
    );
    let bundle = fixture.decrypt_bundle(upstream_id).await;
    assert!(!bundle.never_refresh);
    assert!(bundle.access_token.starts_with("sk-ant-oat01-"));
}

async fn long_lived_grant_clamped_below_floor_demotes_to_refreshing() {
    const CLAMPED_EXPIRES_IN: u64 = 28_800;
    let fixture = Fixture::with_oauth_state(
        MockOAuthState::default().with_expires_in_cap(CLAMPED_EXPIRES_IN),
    )
    .await;

    let (complete, upstream_id) = run_draft_flow(&fixture, json!({})).await;

    assert_eq!(complete["mode"], "refreshing");
    assert_eq!(complete["long_lived_fallback"], true);
    assert_eq!(complete["fallback_reason"], "clamped");
    assert_eq!(complete["granted_expires_in_secs"], CLAMPED_EXPIRES_IN);
    let bundle = fixture.decrypt_bundle(upstream_id).await;
    assert!(!bundle.never_refresh);
    assert!(
        !bundle.refresh_token.is_empty(),
        "a demoted credential must keep the refresh token as its renewal path"
    );
    assert_eq!(
        bundle.expires_at_unix_secs,
        TEST_NOW_UNIX_SECS + CLAMPED_EXPIRES_IN,
        "stored expiry must reflect the granted expires_in, not the requested 365 days"
    );
    assert_eq!(
        fixture.oauth_state.requested_expires_in().as_slice(),
        &[Some(cc_lb_config::LONG_LIVED_ACCESS_TOKEN_EXPIRES_IN_SECS)],
        "the long-lived exchange must request the 365-day lifetime"
    );
}

async fn long_lived_grant_at_floor_demotes_to_refreshing() {
    let fixture = Fixture::with_oauth_state(
        MockOAuthState::default().with_expires_in_cap(cc_lb_config::LONG_LIVED_MIN_GRANT_SECS),
    )
    .await;

    let (complete, upstream_id) = run_draft_flow(&fixture, json!({})).await;

    assert_eq!(complete["mode"], "refreshing");
    assert_eq!(complete["long_lived_fallback"], true);
    assert_eq!(complete["fallback_reason"], "clamped");
    assert_eq!(
        complete["granted_expires_in_secs"],
        cc_lb_config::LONG_LIVED_MIN_GRANT_SECS
    );
    let bundle = fixture.decrypt_bundle(upstream_id).await;
    assert!(!bundle.never_refresh);
    assert!(!bundle.refresh_token.is_empty());
    assert_eq!(
        bundle.expires_at_unix_secs,
        TEST_NOW_UNIX_SECS + cc_lb_config::LONG_LIVED_MIN_GRANT_SECS,
        "a grant at the floor is too short to give up renewal"
    );
}

async fn long_lived_grant_above_floor_stays_long_lived() {
    const GRANTED_EXPIRES_IN: u64 = cc_lb_config::LONG_LIVED_MIN_GRANT_SECS + 1;
    let fixture = Fixture::with_oauth_state(
        MockOAuthState::default().with_expires_in_cap(GRANTED_EXPIRES_IN),
    )
    .await;

    let (complete, upstream_id) = run_draft_flow(&fixture, json!({})).await;

    assert_eq!(complete["mode"], "long_lived_365d");
    assert_eq!(complete["long_lived_fallback"], false);
    assert!(complete["fallback_reason"].is_null());
    assert_eq!(complete["granted_expires_in_secs"], GRANTED_EXPIRES_IN);
    let bundle = fixture.decrypt_bundle(upstream_id).await;
    assert!(bundle.never_refresh);
    assert_eq!(
        bundle.expires_at_unix_secs,
        TEST_NOW_UNIX_SECS + GRANTED_EXPIRES_IN,
        "stored expiry must reflect the granted expires_in, not the requested 365 days"
    );
}

async fn authorize_always_requests_the_configured_scopes() {
    let fixture = Fixture::new().await;

    let (status, start) = fixture.start_draft().await;
    assert_eq!(status, StatusCode::OK);
    authorize_code(start["authorize_url"].as_str().expect("authorize_url")).await;

    let (status, start) = fixture.start_draft_with(json!({})).await;
    assert_eq!(status, StatusCode::OK);
    authorize_code(start["authorize_url"].as_str().expect("authorize_url")).await;

    let scopes = fixture.oauth_state.requested_scopes();
    assert_eq!(
        scopes,
        vec![
            Some("user:profile user:inference".to_owned()),
            Some("user:profile user:inference".to_owned()),
        ],
        "both authorization attempts must request oauth.scopes"
    );
}

async fn oauth_status_reports_long_lived_mode_without_refresh() {
    let fixture = Fixture::new().await;
    let (_complete, upstream_id) = run_draft_flow(&fixture, json!({})).await;

    let (status, body) = fixture.get_oauth_status(upstream_id).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["mode"], "long_lived_365d");
    assert_eq!(body["can_refresh"], false);
    assert_eq!(body["refresh_token_present"], true);
    assert!(body["refresh_token_expires_at_unix_secs"].is_null());
}

async fn oauth_status_reports_refreshing_mode_and_refresh_token_expiry() {
    let fixture = Fixture::new().await;
    let upstream = fixture
        .create_upstream("refreshing-status", UpstreamKind::AnthropicOauth)
        .await;
    let refresh_expires_at = now_unix_secs(fixture.clock.as_ref()) + 2_592_000;
    fixture
        .store_bundle(
            &upstream,
            OAuthTokenBundle {
                oauth_profile: Default::default(),
                access_token: "sk-ant-oat01-refreshing".to_owned(),
                refresh_token: "sk-ant-ort01-refreshing".to_owned(),
                expires_at_unix_secs: now_unix_secs(fixture.clock.as_ref()) + 3600,
                issued_at_unix_secs: None,
                refresh_token_expires_at_unix_secs: Some(refresh_expires_at),
                account_id: None,
                project_id: None,
                scopes: vec!["org:profile".to_owned()],
                never_refresh: false,
                muse: None,
            },
        )
        .await;

    let (status, body) = fixture.get_oauth_status(upstream.id).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["mode"], "refreshing");
    assert_eq!(body["can_refresh"], true);
    assert_eq!(body["refresh_token_present"], true);
    assert_eq!(
        body["refresh_token_expires_at_unix_secs"],
        refresh_expires_at
    );
}

async fn oauth_status_supports_openai_and_gemini_oauth_modes() {
    let fixture = Fixture::new().await;
    for (index, kind) in [UpstreamKind::OpenaiOauth, UpstreamKind::GeminiOauth]
        .into_iter()
        .enumerate()
    {
        let refreshing = fixture
            .create_upstream(&format!("provider-refreshing-{index}"), kind)
            .await;
        fixture
            .store_bundle(
                &refreshing,
                OAuthTokenBundle {
                    oauth_profile: Default::default(),
                    access_token: format!("provider-access-{index}"),
                    refresh_token: format!("provider-refresh-{index}"),
                    expires_at_unix_secs: TEST_NOW_UNIX_SECS + 3_600,
                    issued_at_unix_secs: None,
                    refresh_token_expires_at_unix_secs: Some(TEST_NOW_UNIX_SECS + 86_400),
                    account_id: None,
                    project_id: (kind == UpstreamKind::GeminiOauth)
                        .then(|| "test-project".to_owned()),
                    scopes: vec!["user:profile".to_owned()],
                    never_refresh: false,
                    muse: None,
                },
            )
            .await;
        let (status, body) = fixture.get_oauth_status(refreshing.id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["kind"], kind.as_str());
        assert_eq!(body["has_credentials"], true);
        assert_eq!(body["status"], "active");
        assert_eq!(body["mode"], "refreshing");
        assert_eq!(body["can_refresh"], true);
        assert_eq!(body["expires_at_unix_secs"], TEST_NOW_UNIX_SECS + 3_600);

        let never_refresh = fixture
            .create_upstream(&format!("provider-never-refresh-{index}"), kind)
            .await;
        fixture
            .store_bundle(
                &never_refresh,
                OAuthTokenBundle {
                    oauth_profile: Default::default(),
                    access_token: format!("provider-long-lived-{index}"),
                    refresh_token: String::new(),
                    expires_at_unix_secs: TEST_NOW_UNIX_SECS + 86_400,
                    issued_at_unix_secs: None,
                    refresh_token_expires_at_unix_secs: None,
                    account_id: None,
                    project_id: (kind == UpstreamKind::GeminiOauth)
                        .then(|| "test-project".to_owned()),
                    scopes: vec!["user:profile".to_owned()],
                    never_refresh: true,
                    muse: None,
                },
            )
            .await;
        let (status, body) = fixture.get_oauth_status(never_refresh.id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["kind"], kind.as_str());
        assert_eq!(body["has_credentials"], true);
        assert_eq!(body["status"], "active");
        assert_eq!(body["mode"], "long_lived_365d");
        assert_eq!(body["can_refresh"], false);
        assert_eq!(body["expires_at_unix_secs"], TEST_NOW_UNIX_SECS + 86_400);
    }
}

#[cfg(feature = "sqlite")]
async fn long_lived_upstream_seeds_no_oauth_refresh_task() {
    let (long_lived_fixture, long_lived_scheduler) = Fixture::new_with_scheduler().await;
    // A refreshing credential now only results from demotion, so the second
    // leg needs a mock that clamps the granted lifetime below the floor.
    let (refreshing_fixture, refreshing_scheduler) = Fixture::with_oauth_state_and_scheduler(
        MockOAuthState::default().with_expires_in_cap(28_800),
    )
    .await;

    let (_complete, long_lived_id) = run_draft_flow(&long_lived_fixture, json!({})).await;
    let (_complete, refreshing_id) = run_draft_flow(&refreshing_fixture, json!({})).await;

    assert_eq!(
        long_lived_scheduler
            .next_run_for_upstream(long_lived_id, "oauth_refresh")
            .await
            .expect("next run query succeeds"),
        None,
        "a long-lived credential must not seed an oauth refresh task"
    );
    assert_eq!(
        refreshing_scheduler
            .next_run_for_upstream(refreshing_id, "oauth_refresh")
            .await
            .expect("next run query succeeds"),
        Some(i64::try_from(TEST_NOW_UNIX_SECS).expect("test timestamp fits")),
        "a refreshing credential must seed its bootstrap oauth refresh task"
    );
    // Skipping the refresh bootstrap must not skip warmup: a long-lived
    // upstream is otherwise fully managed and gets its connect-time warmup
    // task exactly like a refreshing one.
    assert_eq!(
        long_lived_scheduler
            .next_run_for_upstream(long_lived_id, "warmup")
            .await
            .expect("next run query succeeds"),
        Some(i64::try_from(TEST_NOW_UNIX_SECS).expect("test timestamp fits")),
        "a long-lived credential must still seed its bootstrap warmup task"
    );
    assert_eq!(
        refreshing_scheduler
            .next_run_for_upstream(refreshing_id, "warmup")
            .await
            .expect("next run query succeeds"),
        Some(i64::try_from(TEST_NOW_UNIX_SECS).expect("test timestamp fits")),
        "a refreshing credential must seed its bootstrap warmup task"
    );
}

#[cfg(feature = "sqlite")]
async fn clamped_upstream_seeds_oauth_refresh_task() {
    let (fixture, scheduler) = Fixture::with_oauth_state_and_scheduler(
        MockOAuthState::default().with_expires_in_cap(28_800),
    )
    .await;

    let (complete, clamped_id) = run_draft_flow(&fixture, json!({})).await;

    assert_eq!(complete["mode"], "refreshing");
    assert_eq!(complete["fallback_reason"], "clamped");
    assert_eq!(
        scheduler
            .next_run_for_upstream(clamped_id, "oauth_refresh")
            .await
            .expect("next run query succeeds"),
        Some(i64::try_from(TEST_NOW_UNIX_SECS).expect("test timestamp fits")),
        "a clamped credential is refreshing and must seed its bootstrap oauth refresh task"
    );
}

pub(crate) fn test_config(oauth_addr: SocketAddr, scopes: Option<Vec<String>>) -> Config {
    let mut config = Config::default();
    config.oauth.anthropic = Some(AnthropicOAuthConfig {
        client_id: "client-test".to_owned(),
        auth_url: Url::parse(&format!("http://{oauth_addr}/oauth/authorize")).expect("auth url"),
        token_url: Url::parse(&format!("http://{oauth_addr}/oauth/token")).expect("token url"),
        redirect_uri: Url::parse("http://127.0.0.1/callback").expect("redirect url"),
        scopes: scopes
            .unwrap_or_else(|| vec!["user:profile".to_owned(), "user:inference".to_owned()]),
    });
    config
}

pub(crate) async fn spawn_mock_anthropic(state: MockOAuthState) -> (SocketAddr, MockOAuthState) {
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("bind fixture");
    let addr = listener.local_addr().expect("local addr");
    let app = mock_anthropic_oauth_server::app_with_state(state.clone());
    tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("serve mock anthropic oauth");
    });
    (addr, state)
}

pub(crate) async fn authorize_code(authorize_url: &str) -> String {
    let connector = HttpsConnectorBuilder::new()
        .with_provider_and_webpki_roots(rustls::crypto::aws_lc_rs::default_provider())
        .expect("the aws-lc-rs provider supports rustls' default protocol versions")
        .https_or_http()
        .enable_http1()
        .build();
    let client: Client<_, Empty<bytes::Bytes>> =
        Client::builder(TokioExecutor::new()).build(connector);
    let request = http::Request::get(authorize_url)
        .body(Empty::<bytes::Bytes>::new())
        .expect("authorize request");
    let response = client.request(request).await.expect("authorize response");
    assert_eq!(response.status(), StatusCode::FOUND);
    let location = response
        .headers()
        .get(http::header::LOCATION)
        .expect("location")
        .to_str()
        .expect("location string");
    let redirect = Url::parse(location).expect("redirect location");
    redirect
        .query_pairs()
        .find_map(|(name, value)| (name == "code").then(|| value.into_owned()))
        .expect("code")
}

pub(crate) async fn json_response(response: axum::response::Response) -> (StatusCode, Value) {
    let status = response.status();
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json = serde_json::from_slice(&body).unwrap_or(Value::Null);
    (status, json)
}

fn test_openai_access_token(account_id: &str) -> String {
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"none","typ":"JWT"}"#);
    let claims = serde_json::json!({
        "https://api.openai.com/auth": {
            "chatgpt_account_id": account_id
        }
    });
    let claims =
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).expect("OpenAI test claims serialize"));
    format!("{header}.{claims}.signature")
}

fn fingerprint(access_token: &str) -> String {
    let digest = Sha256::digest(access_token.as_bytes());
    let mut out = String::with_capacity(8);
    for byte in &digest[..4] {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn oauth_import_installs_and_replaces_supported_bundles() {
    let (fixture, scheduler) = Fixture::new_with_scheduler().await;
    let openai_token = test_openai_access_token("fixture-openai-account");
    let xai_claims = URL_SAFE_NO_PAD.encode(br#"{"sub":"fixture-xai-account"}"#);
    let xai_token = format!("fixture.{xai_claims}.signature");
    for (kind, access_token, expected_account, project_id) in [
        (
            UpstreamKind::OpenaiOauth,
            openai_token.as_str(),
            Some("fixture-openai-account"),
            None,
        ),
        (
            UpstreamKind::GeminiOauth,
            "fixture-gemini-access-first",
            None,
            Some("fixture-project"),
        ),
        (
            UpstreamKind::XaiOauth,
            xai_token.as_str(),
            Some("fixture-xai-account"),
            None,
        ),
    ] {
        let name = format!("import-{}", kind.as_str());
        let (status, shell) = fixture
            .post_json("/admin/v1/upstreams", json!({"name": name, "kind": kind}))
            .await;
        assert_eq!(status, StatusCode::CREATED, "{shell}");
        let id: Uuid = shell["id"].as_str().unwrap().parse().unwrap();
        let revision = shell["spec_revision"].as_u64().unwrap();
        let before = fixture.storage.get_by_id(id).await.unwrap().unwrap();
        assert!(before.oauth_credentials.is_none());

        let mut body = json!({
            "oauth_tokens": {
                "access_token": access_token,
                "expires_at_unix_secs": TEST_NOW_UNIX_SECS + 3600,
                "scopes": ["openid"],
            }
        });
        let refreshable = kind != UpstreamKind::XaiOauth;
        if refreshable {
            body["oauth_tokens"]["refresh_token"] = json!("fixture-refresh-first");
            body["oauth_tokens"]["refresh_token_expires_at_unix_secs"] =
                json!(TEST_NOW_UNIX_SECS + 7200);
        }
        if let Some(project_id) = project_id {
            body["project_id"] = json!(format!(" {project_id} "));
            body["oauth_tokens"]["oauth_profile"] = json!("antigravity");
        }

        let route = format!("/admin/v1/upstreams/{id}/oauth-credential");
        let response = fixture.put_import(&route, Some(revision), body).await;
        assert_eq!(response.status(), StatusCode::OK, "{kind:?}");
        assert_eq!(response.headers()["cache-control"], "no-store");
        let installed_etag = response.headers()["etag"].clone();
        let (status, installed) = json_response(response).await;
        assert_eq!(status, StatusCode::OK, "{installed}");
        assert_eq!(installed["name"], name);
        let installed_bundle = fixture.decrypt_bundle(id).await;
        assert_eq!(installed_bundle.access_token, access_token);
        assert_eq!(installed_bundle.account_id.as_deref(), expected_account);
        assert_eq!(installed_bundle.project_id.as_deref(), project_id);
        assert_eq!(installed_bundle.never_refresh, !refreshable);
        assert_eq!(installed_bundle.scopes, ["openid"]);
        assert_eq!(
            installed_bundle.refresh_token_expires_at_unix_secs,
            refreshable.then_some(TEST_NOW_UNIX_SECS + 7200)
        );
        assert_eq!(
            scheduler
                .next_run_for_upstream(id, "oauth_refresh")
                .await
                .unwrap()
                .is_some(),
            refreshable
        );
        assert_eq!(
            scheduler
                .next_run_for_upstream(id, "warmup_third_party")
                .await
                .unwrap()
                .is_some(),
            kind == UpstreamKind::GeminiOauth
        );

        let first = fixture.storage.get_by_id(id).await.unwrap().unwrap();
        let quota_window = match kind {
            UpstreamKind::OpenaiOauth => Some(("openai", "5h")),
            UpstreamKind::GeminiOauth => Some(("gemini", "gemini_5h")),
            _ => None,
        };
        let latest_path = format!("/admin/v1/subscription-quotas/latest?upstream_ids={id}");
        if let Some((provider, window)) = quota_window {
            use cc_lb_storage_api::{
                SubscriptionQuotaSource, SubscriptionQuotaWindow, UpstreamSubscriptionQuotaStore,
            };
            let mut headers = axum::http::HeaderMap::new();
            headers.insert("x-codex-primary-window-minutes", "300".parse().unwrap());
            headers.insert("x-codex-primary-used-percent", "100".parse().unwrap());
            headers.insert(
                "x-codex-primary-reset-at",
                (TEST_NOW_UNIX_SECS + 3600).to_string().parse().unwrap(),
            );
            let mut samples = cc_lb_quota::build_subscription_quota_samples(
                &headers,
                id,
                (TEST_NOW_UNIX_SECS - 60) * 1_000,
            );
            if provider == "gemini" {
                samples[0].window = SubscriptionQuotaWindow::GeminiFiveHour;
                samples[0].source = SubscriptionQuotaSource::Api;
            }
            assert!(
                fixture
                    .storage
                    .record_oauth_subscription_quota(id, first.oauth_token_generation, &samples,)
                    .await
                    .unwrap()
            );
            let (status, quota) = fixture.get_json(&latest_path).await;
            assert_eq!(status, StatusCode::OK);
            assert!(
                quota["upstreams"][0]["windows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|sample| { sample["window"] == window && sample["utilization"] == 1.0 }),
                "{quota}"
            );
        }
        let mut replacement = json!({
            "oauth_token_bundle": {
                "access_token": "fixture-access-replacement",
                "expires_at_unix_secs": TEST_NOW_UNIX_SECS - 1,
                "never_refresh": true,
            }
        });
        if project_id.is_some() {
            replacement["oauth_token_bundle"]["project_id"] = json!("replacement-project");
        }
        let (status, stale) = json_response(
            fixture
                .put_import(&route, Some(revision), replacement.clone())
                .await,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{stale}");
        let installed_revision = installed["spec_revision"].as_u64().unwrap();
        assert_eq!(installed_revision, revision + 1);
        assert_eq!(installed_etag, format!("W/\"{installed_revision}\""));
        assert_eq!(stale["error"], "stale_revision");
        assert_eq!(stale["current_revision"], installed_revision);
        assert_eq!(fixture.storage.get_by_id(id).await.unwrap().unwrap(), first);

        let response = fixture
            .put_import(&route, Some(installed_revision), replacement)
            .await;
        assert_eq!(
            response.headers()["etag"],
            format!("W/\"{}\"", installed_revision + 1)
        );
        let (status, replaced) = json_response(response).await;
        assert_eq!(status, StatusCode::OK, "{replaced}");
        assert_eq!(replaced["spec_revision"], installed_revision + 1);
        let after = fixture.storage.get_by_id(id).await.unwrap().unwrap();
        assert_eq!(
            after.oauth_token_generation,
            first.oauth_token_generation + 1
        );
        assert_eq!(after.name, first.name);
        assert_eq!(after.workspace_id, first.workspace_id);
        let new_bundle = fixture.decrypt_bundle(id).await;
        assert_eq!(new_bundle.access_token, "fixture-access-replacement");
        assert!(new_bundle.refresh_token.is_empty());
        assert!(new_bundle.refresh_token_expires_at_unix_secs.is_none());
        assert_eq!(new_bundle.account_id, None);
        assert_eq!(
            new_bundle.project_id.as_deref(),
            project_id.map(|_| "replacement-project")
        );
        assert!(after.oauth_never_refresh);
        if let Some((provider, window)) = quota_window {
            let (status, quota) = fixture.get_json(&latest_path).await;
            assert_eq!(status, StatusCode::OK);
            assert!(
                quota["upstreams"][0]["windows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|sample| {
                        sample["window"] != window || sample["utilization"].is_null()
                    }),
                "{quota}"
            );
            let (status, pool) = fixture.get_json(&format!(
                "/admin/v1/subscription-quotas/pool-history?provider={provider}&windows={window}&series_projection=overview&relative_range_secs=3600&window_quantum_secs=60",
            )).await;
            assert_eq!(status, StatusCode::OK, "{pool}");
            let current = &pool["windows"][0]["current"];
            assert_eq!(current["eligible_upstreams"], 1, "{pool}");
            assert_eq!(current["missing_observation_upstreams"], 1, "{pool}");
            assert_eq!(current["contributing_upstreams"], 0, "{pool}");
            let aggregate_path = format!(
                "/admin/v1/subscription-quotas/aggregate?provider={provider}&windows={window}",
            );
            let (status, aggregate) = fixture.get_json(&aggregate_path).await;
            assert_eq!(status, StatusCode::OK, "{aggregate}");
            assert!(
                aggregate["windows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|window| { window["contributing_upstreams"] == 0 }),
                "{aggregate}"
            );

            use cc_lb_storage_api::{
                SubscriptionQuotaSource, SubscriptionQuotaWindow, UpstreamSubscriptionQuotaStore,
            };
            let mut headers = axum::http::HeaderMap::new();
            headers.insert("x-codex-primary-window-minutes", "300".parse().unwrap());
            headers.insert("x-codex-primary-used-percent", "25".parse().unwrap());
            headers.insert(
                "x-codex-primary-reset-at",
                (TEST_NOW_UNIX_SECS + 3600).to_string().parse().unwrap(),
            );
            let mut samples = cc_lb_quota::build_subscription_quota_samples(
                &headers,
                id,
                TEST_NOW_UNIX_SECS * 1_000,
            );
            if provider == "gemini" {
                samples[0].window = SubscriptionQuotaWindow::GeminiFiveHour;
                samples[0].source = SubscriptionQuotaSource::Api;
            }
            assert!(
                fixture
                    .storage
                    .record_oauth_subscription_quota(id, after.oauth_token_generation, &samples,)
                    .await
                    .unwrap()
            );

            let (status, aggregate) = fixture.get_json(&aggregate_path).await;
            assert_eq!(status, StatusCode::OK, "{aggregate}");
            assert_eq!(
                aggregate["windows"][0]["contributing_upstreams"], 1,
                "{aggregate}"
            );
            assert!(
                aggregate["windows"][0]["provider_lots"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|lot| lot["utilization"] == 0.25),
                "{aggregate}"
            );
        }

        let audits: Vec<_> = fixture
            .storage
            .query_recent_audit(AuditQueryScope::All, 0, u64::MAX, 30, true)
            .await
            .unwrap()
            .into_iter()
            .filter(|row| row.route == route)
            .collect();
        assert_eq!(audits.len(), 2);
        for audit in &audits {
            assert_eq!(audit.upstream, name);
            assert_eq!(audit.actor_kind.as_deref(), Some("break_glass"));
            assert_eq!(audit.status, 200);
        }
        for output in [
            installed.to_string(),
            stale.to_string(),
            replaced.to_string(),
            serde_json::to_string(&audits).unwrap(),
        ] {
            for secret in [
                access_token,
                "fixture-refresh-first",
                "fixture-access-replacement",
            ] {
                assert!(!output.contains(secret));
            }
        }
    }
}

#[tokio::test]
async fn oauth_import_rejects_wrong_kinds_and_invalid_credentials_without_mutation() {
    let fixture = Fixture::new().await;
    let bundle = json!({
        "access_token": "fixture-redacted-access",
        "refresh_token": "fixture-redacted-refresh",
        "expires_at_unix_secs": TEST_NOW_UNIX_SECS + 3600,
    });
    for kind in [UpstreamKind::AnthropicApiKey, UpstreamKind::AnthropicOauth] {
        let shell = fixture.create_upstream(kind.as_str(), kind).await;
        let uri = format!("/admin/v1/upstreams/{}/oauth-credential", shell.id);
        let (status, body) = json_response(
            fixture
                .put_import(&uri, Some(shell.revision), json!({"oauth_tokens": bundle}))
                .await,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"], "unexpected_oauth_tokens");
        assert_eq!(
            fixture.storage.get_by_id(shell.id).await.unwrap().unwrap(),
            shell,
        );
    }

    let shell = fixture
        .create_upstream("gemini-import-validation", UpstreamKind::GeminiOauth)
        .await;
    let uri = format!("/admin/v1/upstreams/{}/oauth-credential", shell.id);
    let mut valid = json!({"oauth_tokens": bundle, "project_id": "project-first"});
    valid["oauth_tokens"]["project_id"] = json!("project-first");
    valid["oauth_tokens"]["refresh_token_expires_at_unix_secs"] = json!(TEST_NOW_UNIX_SECS + 7200);
    valid["oauth_tokens"]["never_refresh"] = json!(false);
    valid["oauth_tokens"]["oauth_profile"] = json!("gemini_cli");

    for (revision, status, error) in [
        (None, StatusCode::PRECONDITION_REQUIRED, "if_match_required"),
        (
            Some(shell.revision + 1),
            StatusCode::CONFLICT,
            "stale_revision",
        ),
    ] {
        let (actual, body) =
            json_response(fixture.put_import(&uri, revision, valid.clone()).await).await;
        assert_eq!(actual, status, "{body}");
        assert_eq!(body["error"], error);
    }

    for (field, value, error) in [
        ("project_id", json!("project-other"), "project_id_mismatch"),
        ("project_id", json!(" "), "missing_project_id"),
        (
            "oauth_tokens/access_token",
            json!(" "),
            "invalid_oauth_tokens",
        ),
        (
            "oauth_tokens/refresh_token",
            json!(" "),
            "invalid_oauth_tokens",
        ),
        (
            "oauth_tokens/refresh_token_expires_at_unix_secs",
            json!(TEST_NOW_UNIX_SECS),
            "refresh_token_expired",
        ),
        (
            "oauth_tokens/never_refresh",
            json!(true),
            "invalid_oauth_tokens",
        ),
        (
            "oauth_tokens/oauth_profile",
            json!("fixture-secret-shaped-invalid-profile"),
            "invalid_oauth_credential_request",
        ),
    ] {
        let mut input = valid.clone();
        *input.pointer_mut(&format!("/{field}")).unwrap() = value;
        let response = fixture.put_import(&uri, Some(shell.revision), input).await;
        assert_eq!(response.headers()["cache-control"], "no-store");
        let (status, body) = json_response(response).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"], error);
        assert!(!body.to_string().contains("fixture-"));
    }
    // A JSON value cannot hold a repeated field, so send the body as text.
    let expires_at = TEST_NOW_UNIX_SECS + 3600;
    let response = fixture
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(&uri)
                .header("Authorization", "Bearer test-token")
                .header("Content-Type", "application/json")
                .header("If-Match", format!("W/\"{}\"", shell.revision))
                .body(Body::from(format!(
                    r#"{{"project_id":"project-first","oauth_tokens":{{"access_token":"fixture-first","access_token":"fixture-second","refresh_token":"fixture-refresh","expires_at_unix_secs":{expires_at}}}}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, body) = json_response(response).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "invalid_oauth_credential_request");
    assert!(!body.to_string().contains("fixture-"));

    assert_eq!(
        fixture.storage.get_by_id(shell.id).await.unwrap().unwrap(),
        shell,
    );
}

#[tokio::test]
async fn v1_oauth_suite_part_1() {
    happy_pkce_roundtrip_persists_encrypted_tokens_and_emits_redacted_audit().await;
    tampered_state_token_returns_400_invalid_state().await;
    reusing_code_after_completion_returns_400().await;
    upstream_wrong_kind_anthropic_api_key_returns_400().await;
    unknown_upstream_start_returns_json_404().await;
    audit_entries_contain_fingerprint_only_no_raw_tokens().await;
    complete_with_stale_revision_returns_409().await;
    draft_start_returns_top_level_authorize_url_and_state().await;
    draft_complete_invalid_code_reaches_endpoint_and_returns_structured_error().await;
    create_from_incomplete_draft_returns_invalid_state().await;
}

#[tokio::test]
async fn v1_oauth_suite_part_2() {
    create_from_draft_with_invalid_name_returns_structured_bad_request().await;
    create_from_completed_draft_with_active_name_returns_name_conflict().await;
    oauth_draft_precreation_decrypt_failure_deletes_pkce_flow().await;
    oauth_draft_post_create_metadata_failure_rolls_back_via_hard_delete().await;
    create_from_oauth_draft_returns_the_stored_base_url_without_secrets().await;
    create_from_oauth_draft_audits_human_readable_upstream_name().await;
    oauth_status_reflects_completion_realtime().await;
    oauth_status_unchanged_when_only_start_called().await;
    oauth_status_flips_from_expired_to_active_after_reconnect().await;
    #[cfg(feature = "sqlite")]
    gemini_oauth_draft_seeds_bootstrap_and_keeps_project_id().await;
}

#[tokio::test]
async fn v1_oauth_suite_part_3() {
    #[cfg(feature = "sqlite")]
    openai_oauth_draft_seeds_bootstrap_and_keeps_account_id().await;
    oauth_bundle_import_is_rejected_before_creating_any_upstream().await;
    #[cfg(feature = "sqlite")]
    oauth_reconnect_seeds_refresh_at_granted_expiry_and_preserves_disabled_state(28_800, 300).await;
    #[cfg(feature = "sqlite")]
    oauth_reconnect_seeds_refresh_at_granted_expiry_and_preserves_disabled_state(200, 100).await;
    #[cfg(feature = "sqlite")]
    long_lived_oauth_reconnect_skips_refresh_task().await;
    long_lived_is_default_and_stored_as_non_refreshable().await;
    default_connect_requests_long_lived_and_stores_it().await;
    long_lived_exchange_falls_back_on_invalid_expiry_for_scope().await;
    long_lived_exchange_falls_back_on_custom_expires_in_not_allowed().await;
}

#[tokio::test]
async fn v1_oauth_suite_part_4() {
    long_lived_exchange_reports_scope_rejected_for_non_inference_scope().await;
    long_lived_grant_clamped_below_floor_demotes_to_refreshing().await;
    long_lived_grant_at_floor_demotes_to_refreshing().await;
    long_lived_grant_above_floor_stays_long_lived().await;
    authorize_always_requests_the_configured_scopes().await;
    oauth_status_reports_long_lived_mode_without_refresh().await;
    oauth_status_reports_refreshing_mode_and_refresh_token_expiry().await;
    oauth_status_supports_openai_and_gemini_oauth_modes().await;
    #[cfg(feature = "sqlite")]
    long_lived_upstream_seeds_no_oauth_refresh_task().await;
    #[cfg(feature = "sqlite")]
    clamped_upstream_seeds_oauth_refresh_task().await;
}

/// A misspelled `provider` would start an Anthropic login.
#[tokio::test]
async fn start_and_complete_refuse_unknown_fields() {
    let fixture = Fixture::new().await;
    let upstream = fixture
        .create_upstream("strict-oauth", UpstreamKind::AnthropicOauth)
        .await;
    let routes = [
        "/admin/v1/oauth/draft/start".to_owned(),
        format!("/admin/v1/upstreams/{}/oauth/start", upstream.id),
    ];
    let assert_refused = async |uri: &str, body: Value, field: &str| {
        let (status, refused) = fixture.post_json(uri, body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}: {refused}");
        assert_eq!(refused["error"], "validation_failed", "{uri}: {refused}");
        assert_eq!(refused["field"], field, "{uri}: {refused}");
    };
    let audited = async || {
        fixture
            .storage
            .query_recent_audit(AuditQueryScope::All, 0, u64::MAX, 10, true)
            .await
            .unwrap()
    };
    let before = audited().await;
    for uri in &routes {
        assert_refused(uri, json!({ "provder": "openai" }), "provder").await;
    }
    assert_eq!(audited().await, before);

    // A refused request leaves the login usable.
    let (status, start) = fixture.start(upstream.id).await;
    assert_eq!(status, StatusCode::OK, "{start}");
    let code = authorize_code(start["authorize_url"].as_str().unwrap()).await;
    let complete = format!("/admin/v1/upstreams/{}/oauth/complete", upstream.id);
    let mut body = json!({ "state_token": start["state_token"], "code": code, "cod": "x" });
    assert_refused(&complete, body.clone(), "cod").await;
    body.as_object_mut().unwrap().remove("cod");
    let (status, completed) = fixture.post_json(&complete, body).await;
    assert_eq!(status, StatusCode::OK, "{completed}");

    let (status, start) = fixture.start_draft().await;
    assert_eq!(status, StatusCode::OK, "{start}");
    let code = authorize_code(start["authorize_url"].as_str().unwrap()).await;
    let mut body = json!({ "state_token": start["state_token"], "code": code, "cod": "x" });
    assert_refused("/admin/v1/oauth/draft/complete", body.clone(), "cod").await;
    body.as_object_mut().unwrap().remove("cod");
    let (status, completed) = fixture
        .post_json("/admin/v1/oauth/draft/complete", body)
        .await;
    assert_eq!(status, StatusCode::OK, "{completed}");
    let create = "/admin/v1/upstreams/from-oauth-draft";
    let mut body = json!({ "state_token": start["state_token"], "name": "strict-draft" });
    body["base_ur"] = json!("https://gateway.example.com/");
    assert_refused(create, body.clone(), "base_ur").await;
    body.as_object_mut().unwrap().remove("base_ur");
    let (status, created) = fixture.post_json(create, body).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
}
