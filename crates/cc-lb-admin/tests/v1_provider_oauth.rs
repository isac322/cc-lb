//! Provider subscription-login contract: device/paste exchange, identity, and bootstrap jobs.

use crate::admin_test_common;
use std::sync::Arc;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use cc_lb_admin::{AdminState, router};
use cc_lb_aead::{AeadEncryptedField, AeadService, OAuthTokenBundle};
use cc_lb_clock::{ClockHandle, TestClock};
use cc_lb_config::{AntigravityOAuthConfig, Config, GeminiOAuthConfig, OpenAiOAuthConfig};
use cc_lb_storage_api::{
    AuditActorFields, OAuthPkceStore, OAuthTokensCreate, StoredOAuthPkceFlow, UpstreamCreate,
    UpstreamKind, UpstreamRecord, UpstreamStore, UpstreamSubscriptionMetadataStore,
};
use cc_lb_storage_sqlite::SqliteStorage;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use url::Url;
use uuid::Uuid;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, header, method, path},
};

const NOW: u64 = 1_700_000_000;
const ANTIGRAVITY_CLIENT_ID: &str = "test-antigravity-client-id";
const ANTIGRAVITY_CLIENT_SECRET: &str = "test-antigravity-client-secret";

struct Fixture {
    _dir: tempfile::TempDir,
    app: axum::Router,
    storage: Arc<SqliteStorage>,
    aead: Arc<AeadService>,
    clock: Arc<TestClock>,
    #[cfg(feature = "sqlite")]
    scheduler_pool: sqlx::SqlitePool,
}

impl Fixture {
    async fn new(mock: &MockServer) -> Self {
        Self::with_base_url(&mock.uri()).await
    }

    async fn with_base_url(base_url: &str) -> Self {
        let dir = tempfile::tempdir().expect("temporary storage");
        let clock = Arc::new(TestClock::new_at_secs(NOW));
        let clock_handle: ClockHandle = clock.clone();
        let storage = admin_test_common::sqlite_storage_with_clock(
            dir.path(),
            "providers.sqlite",
            clock_handle.clone(),
        )
        .await;
        let aead = Arc::new(AeadService::from_master_key([7; 32]));
        let mut config = Config::default();
        config.oauth.openai = Some(OpenAiOAuthConfig {
            device_usercode_url: format!("{base_url}/device/usercode").parse().expect("URL"),
            device_token_url: format!("{base_url}/device/token").parse().expect("URL"),
            token_url: format!("{base_url}/openai/token").parse().expect("URL"),
            ..OpenAiOAuthConfig::default()
        });
        config.oauth.gemini = Some(GeminiOAuthConfig {
            userinfo_url: format!("{base_url}/userinfo").parse().expect("URL"),
            code_assist_url: format!("{base_url}/v1internal").parse().expect("URL"),
        });
        config.oauth.antigravity = Some(AntigravityOAuthConfig {
            client_id: ANTIGRAVITY_CLIENT_ID.to_owned(),
            client_secret: ANTIGRAVITY_CLIENT_SECRET.to_owned(),
            token_url: format!("{base_url}/gemini/token").parse().expect("URL"),
            userinfo_url: format!("{base_url}/userinfo").parse().expect("URL"),
            code_assist_url: base_url.parse().expect("URL"),
            ..AntigravityOAuthConfig::default()
        });
        #[cfg(feature = "sqlite")]
        let scheduler_pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("scheduler opens");
        #[cfg(feature = "sqlite")]
        let scheduler = {
            apalis_sqlite::SqliteStorage::setup(&scheduler_pool)
                .await
                .expect("scheduler setup");
            cc_lb_scheduler::migrations::apply_post_setup_migrations(&scheduler_pool)
                .await
                .expect("scheduler migrations");
            Some(cc_lb_scheduler::admin::SchedulerAdminHandle::new(
                cc_lb_scheduler::worker::SchedulerBackend::Sqlite(
                    cc_lb_scheduler::worker::SqliteSchedulerBackend::new(
                        scheduler_pool.clone(),
                        clock_handle.clone(),
                    ),
                ),
            ))
        };
        #[cfg(not(feature = "sqlite"))]
        let scheduler = None;
        let state = AdminState {
            config_path: None,
            build: admin_test_common::test_build_info(),
            startup_config_overrides: Default::default(),
            storage: Some(storage.clone()),
            key_store: Some(admin_test_common::key_store(storage.clone())),
            aead: aead.clone(),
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
            admin_auth: admin_test_common::static_token_auth("test-token"),
            start_time: std::time::Instant::now(),
            event_bus: None,
            storage_tail: cc_lb_admin::events::storage_tail_channel(),
            clock: clock_handle,
            anthropic_org_api: cc_lb_control::anthropic_api_key::AnthropicOrgApi::production()
                .expect("Anthropic origin"),
            post_commit_tracker: Default::default(),
        };
        Self {
            _dir: dir,
            app: router(state),
            storage,
            aead,
            clock,
            #[cfg(feature = "sqlite")]
            scheduler_pool,
        }
    }

    async fn post(&self, uri: &str, body: Value) -> (StatusCode, Value) {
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
                    .expect("request"),
            )
            .await
            .expect("response");
        let status = response.status();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("JSON response")
        };
        (status, body)
    }

    async fn get(&self, uri: &str) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let response = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(uri)
                    .header("Authorization", "Bearer test-token")
                    .body(Body::empty())?,
            )
            .await?;
        let status = response.status();
        let body = response.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&body)?))
    }

    async fn inventory_plan(&self, id: Uuid) -> Result<Value, Box<dyn std::error::Error>> {
        Ok(self
            .inventory_row(id)
            .await?
            .get("subscription_plan")
            .ok_or("missing subscription plan projection")?
            .clone())
    }

    /// The list omits an unknown email, where the account detail says null.
    async fn assert_inventory_email(
        &self,
        id: Uuid,
        detail: &Value,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let row = self.inventory_row(id).await?;
        assert_eq!(
            row.get("account_email"),
            Some(&detail["account_email"]).filter(|email| !email.is_null()),
        );
        Ok(())
    }

    async fn inventory_row(&self, id: Uuid) -> Result<Value, Box<dyn std::error::Error>> {
        let (status, inventory) = self.get("/admin/v1/upstreams").await?;
        assert_eq!(status, StatusCode::OK, "{inventory}");
        let id = id.to_string();
        Ok(inventory["upstreams"]
            .as_array()
            .ok_or("missing upstream inventory")?
            .iter()
            .find(|row| row["id"] == id)
            .ok_or("upstream not in inventory")?
            .clone())
    }

    async fn start(&self, provider: &str) -> Value {
        let (status, body) = self
            .post("/admin/v1/oauth/draft/start", json!({"provider": provider}))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    async fn complete(&self, start: &Value, code: Option<&str>) -> (StatusCode, Value) {
        self.post(
            "/admin/v1/oauth/draft/complete",
            json!({"state_token": start["state_token"], "code": code}),
        )
        .await
    }

    async fn create(&self, start: &Value, name: &str) -> UpstreamRecord {
        let (status, body) = self
            .post(
                "/admin/v1/upstreams/from-oauth-draft",
                json!({"state_token": start["state_token"], "name": name}),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        self.storage
            .get_by_id(body["id"].as_str().expect("id").parse().expect("uuid"))
            .await
            .expect("storage")
            .expect("upstream")
    }

    fn bundle(&self, upstream: &UpstreamRecord) -> OAuthTokenBundle {
        upstream
            .oauth_credentials
            .as_ref()
            .expect("credentials")
            .decrypt(&self.aead, upstream.id.as_bytes())
            .expect("decrypt")
    }

    async fn existing(&self, kind: UpstreamKind, account: &str) -> UpstreamRecord {
        let id = Uuid::new_v4();
        let bundle = OAuthTokenBundle {
            oauth_profile: Default::default(),
            access_token: "old-access".to_owned(),
            refresh_token: "old-refresh".to_owned(),
            expires_at_unix_secs: NOW - 1,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            account_id: Some(account.to_owned()),
            project_id: (kind == UpstreamKind::GeminiOauth).then(|| "old-project".to_owned()),
            scopes: Vec::new(),
            never_refresh: false,
            muse: None,
        };
        let tokens =
            AeadEncryptedField::encrypt(&self.aead, &bundle, id.as_bytes()).expect("encrypt");
        self.storage
            .create(UpstreamCreate {
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                id,
                name: format!("existing-{id}"),
                kind,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: Some(OAuthTokensCreate {
                    tokens,
                    never_refresh: false,
                }),
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                api_key_access: None,
            })
            .await
            .expect("upstream")
    }

    #[cfg(feature = "sqlite")]
    async fn assert_bootstrap_jobs(&self, upstream: &UpstreamRecord) {
        let jobs: Vec<Vec<u8>> = sqlx::query_scalar("SELECT job FROM Jobs")
            .fetch_all(&self.scheduler_pool)
            .await
            .expect("jobs");
        let jobs: Vec<Value> = jobs
            .iter()
            .map(|body| serde_json::from_slice(body).expect("job JSON"))
            .collect();
        assert!(
            jobs.iter().any(|job| job["type"] == "oauth_refresh"
                && job["payload"]["upstream_id"] == upstream.id.to_string()),
            "refresh seeded: {jobs:?}"
        );
        assert!(
            jobs.iter().any(|job| job["type"] == "oauth_usage_poll"),
            "usage poll seeded: {jobs:?}"
        );
    }
}
#[tokio::test]
async fn openai_device_local_expiry_does_not_poll_provider() {
    let mock = MockServer::start().await;
    device_start(&mock).await;
    let fixture = Fixture::new(&mock).await;
    let start = fixture.start("openai").await;
    fixture.clock.advance_secs(120);
    let (status, body) = fixture.complete(&start, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "device_code_expired");
    let requests = mock.received_requests().await.expect("requests");
    assert!(
        requests
            .iter()
            .all(|request| request.url.path() != "/device/token")
    );
}

#[tokio::test]
async fn xai_device_expiry_does_not_delete_draft() {
    let fixture = Fixture::with_base_url("http://127.0.0.1:1").await;
    let state_token = "fixture-xai-draft";
    let payload = json!({
        "provider": "xai",
        "created_at_unix_secs": NOW,
        "initiated_by": AuditActorFields::system("fixture"),
        "target": {"PendingDraft": {"completed": null}},
        "device": {
            "device_auth_id": "fixture-device",
            "user_code": "FIXTURE",
            "poll_interval_secs": 5,
            "expires_at_unix_secs": NOW + 60,
            "next_poll_at_unix_secs": NOW + 64
        }
    });
    let flow = StoredOAuthPkceFlow {
        state_token: state_token.to_owned(),
        encrypted_payload: AeadEncryptedField::encrypt(
            &fixture.aead,
            &payload,
            state_token.as_bytes(),
        )
        .expect("seal fixture draft")
        .ciphertext()
        .to_vec(),
        created_at_unix_secs: NOW,
        expires_at_unix_secs: NOW + 900,
    };
    fixture
        .storage
        .put_pkce_flow(&flow)
        .await
        .expect("store draft");
    fixture.clock.advance_secs(60);

    let (status, body) = fixture
        .complete(&json!({"state_token": state_token}), None)
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["poll_interval_secs"], 4);
    assert_eq!(
        fixture
            .storage
            .get_pkce_flow(state_token, NOW + 60)
            .await
            .expect("read claimed draft"),
        Some(flow.clone()),
        "local expiry must not interrupt an active poll"
    );
    fixture.clock.advance_secs(4);

    let (status, body) = fixture
        .complete(&json!({"state_token": state_token}), None)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "device_code_expired");
    assert_eq!(
        fixture
            .storage
            .get_pkce_flow(state_token, NOW + 64)
            .await
            .expect("read draft"),
        Some(flow),
        "terminal poll must leave the stored draft untouched"
    );
}

async fn store_completed_xai_draft(fixture: &Fixture) -> StoredOAuthPkceFlow {
    let state_token = "fixture-completed-xai-draft";
    let tokens = AeadEncryptedField::encrypt(
        &fixture.aead,
        &OAuthTokenBundle {
            access_token: "fixture-xai-access".to_owned(),
            refresh_token: "fixture-xai-refresh".to_owned(),
            expires_at_unix_secs: NOW + 3600,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            account_id: Some("fixture-xai-subject".to_owned()),
            project_id: None,
            oauth_profile: Default::default(),
            scopes: Vec::new(),
            never_refresh: false,
            muse: None,
        },
        Uuid::nil().as_bytes(),
    )
    .expect("seal fixture credentials");
    let payload = json!({
        "provider": "xai",
        "created_at_unix_secs": NOW,
        "initiated_by": AuditActorFields::system("fixture"),
        "target": {"PendingDraft": {"completed": {
            "encrypted_tokens": tokens,
            "subscription_metadata_record": {
                "upstream_id": Uuid::nil(),
                "observed_at_unix_millis": NOW * 1000
            },
            "organization_metadata_record": null,
            "fetched_at_unix_secs": NOW
        }}}
    });
    let flow = StoredOAuthPkceFlow {
        state_token: state_token.to_owned(),
        encrypted_payload: AeadEncryptedField::encrypt(
            &fixture.aead,
            &payload,
            state_token.as_bytes(),
        )
        .expect("seal fixture draft")
        .ciphertext()
        .to_vec(),
        created_at_unix_secs: NOW,
        expires_at_unix_secs: NOW + 900,
    };
    fixture
        .storage
        .put_pkce_flow(&flow)
        .await
        .expect("store draft");
    flow
}

#[tokio::test]
async fn xai_created_draft_exposes_provider_plan_team_and_monthly_credit_observations() {
    let mock = MockServer::start().await;
    for (path_name, query, body) in [
        (
            "/v1/settings",
            None,
            json!({"subscription_tier_display": "SuperGrok Plus"}),
        ),
        (
            "/v1/user",
            Some(("include", "subscription")),
            json!({
                "email": "operator@example.test", "firstName": "Avery", "lastName": "Lee",
                "teamName": "Sample Team", "teamRole": "MEMBER", "subscriptionTier": "SuperGrokPlus",
                "privateField": "do-not-return",
            }),
        ),
        (
            "/v1/billing",
            Some(("format", "credits")),
            json!({"config": {
                "creditUsagePercent": 14.0,
                "currentPeriod": {"type": "USAGE_PERIOD_TYPE_MONTHLY", "end": "2026-12-04T22:32:08.993+00:00"},
                "productUsage": [{"product": "GrokBuild", "usagePercent": 8}],
                "prepaidBalance": {"val": -1234}, "onDemandUsed": {}, "onDemandCap": {"val": 5000},
            }}),
        ),
    ] {
        let request = Mock::given(method("GET"))
            .and(path(path_name))
            .and(header("authorization", "Bearer fixture-xai-access"))
            .and(header(
                "x-grok-client-version",
                cc_lb_oauth_protocol::XAI_GROK_CLIENT_VERSION,
            ))
            .and(header("x-xai-token-auth", "xai-grok-cli"));
        let request = match query {
            Some((key, value)) => request.and(wiremock::matchers::query_param(key, value)),
            None => request,
        };
        request
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .expect(1)
            .mount(&mock)
            .await;
    }
    let fixture = Fixture::new(&mock).await;
    let draft = store_completed_xai_draft(&fixture).await;
    let (status, created) = fixture
        .post(
            "/admin/v1/upstreams/from-oauth-draft",
            json!({"state_token": draft.state_token, "name": "Grok", "base_url": mock.uri() }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().expect("upstream id");
    let (status, metadata) = fixture
        .get(&format!("/admin/v1/upstreams/{id}/subscription-metadata"))
        .await
        .expect("metadata response");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(metadata["account_id"], "fixture-xai-subject");
    assert_eq!(metadata["account_email"], "operator@example.test");
    assert_eq!(metadata["account_name"], "Avery Lee");
    assert_eq!(metadata["account_team_name"], "Sample Team");
    assert_eq!(metadata["plan"], "SuperGrokPlus");
    assert_eq!(metadata["plan_name"], "SuperGrok Plus");
    assert_eq!(
        metadata["subscription_metadata"]["organization_role"],
        "MEMBER"
    );
    assert_eq!(
        metadata["xai_credit_balances"],
        json!({
            "prepaid_usd_cents": 1234, "on_demand_used_usd_cents": 0, "on_demand_cap_usd_cents": 5000
        })
    );
    assert!(!metadata.to_string().contains("do-not-return"));
    let (status, oauth) = fixture
        .get(&format!("/admin/v1/upstreams/{id}/oauth/status"))
        .await
        .expect("OAuth status");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(oauth["plan_name"], "SuperGrok Plus");
    assert_eq!(oauth["account_id"], "fixture-xai-subject");
    let (status, quota) = fixture
        .get(&format!(
            "/admin/v1/subscription-quotas/latest?upstream_ids={id}&source=api"
        ))
        .await
        .expect("latest quota");
    assert_eq!(status, StatusCode::OK);
    let windows = quota["upstreams"][0]["windows"]
        .as_array()
        .expect("quota windows");
    assert_eq!(windows.len(), 2);
    let monthly = windows
        .iter()
        .find(|reading| reading["window"] == "xai_monthly")
        .expect("monthly quota");
    assert_eq!(monthly["utilization"], 0.14);
    assert_eq!(monthly["resets_at_unix_secs"], 1_796_423_528_u64);
    let weekly = windows
        .iter()
        .find(|reading| reading["window"] == "xai_weekly")
        .expect("weekly quota");
    assert_eq!(weekly["state"], "absent");
    let (status, pool) = fixture
        .get("/admin/v1/subscription-quotas/pool-history?provider=xai")
        .await
        .expect("pool history");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pool["weighting"], "equal");
    let windows = pool["windows"].as_array().expect("pool windows");
    let monthly = windows
        .iter()
        .find(|entry| entry["window"] == "xai_monthly")
        .expect("monthly pool");
    let used_percent = monthly["latest"]["utilization_percent"]
        .as_f64()
        .expect("real monthly pool reading");
    assert!((used_percent - 14.0).abs() < 1e-9);

    let upstream_id = id.parse().expect("upstream UUID");
    use cc_lb_storage_api::UpstreamSubscriptionQuotaStore;
    let old_monthly = fixture
        .storage
        .list_latest_subscription_quota_for_upstreams(&[upstream_id])
        .await
        .unwrap()
        .into_iter()
        .find(|sample| sample.window.as_str() == "xai_monthly")
        .unwrap();
    let upstream = fixture
        .storage
        .get_by_id(upstream_id)
        .await
        .unwrap()
        .unwrap();
    let mut replacement = fixture.bundle(&upstream);
    replacement.account_id = Some("another-subject".to_owned());
    replacement.access_token = "replacement-access".to_owned();
    let boundary = NOW + 40;
    fixture.clock.advance_secs(40);
    let replacement = fixture
        .storage
        .update(
            upstream_id,
            upstream.revision,
            cc_lb_storage_api::UpstreamUpdate {
                oauth_tokens: Some(OAuthTokensCreate {
                    tokens: AeadEncryptedField::encrypt(
                        &fixture.aead,
                        &replacement,
                        upstream_id.as_bytes(),
                    )
                    .unwrap(),
                    never_refresh: false,
                }),
                ..Default::default()
            },
        )
        .await
        .expect("replace xAI credentials");
    let (status, quota) = fixture
        .get(&format!(
            "/admin/v1/subscription-quotas/latest?upstream_ids={id}&source=api"
        ))
        .await
        .expect("latest quota after replacing account");
    assert_eq!(status, StatusCode::OK);
    assert!(
        quota["upstreams"][0]["windows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|reading| {
                reading["utilization"].is_null() && reading["resets_at_unix_secs"].is_null()
            }),
        "replacement must not display previous account quota: {quota}"
    );
    let (_, pool) = fixture
        .get("/admin/v1/subscription-quotas/pool-history?provider=xai")
        .await
        .expect("pool history after replacing account");
    assert!(
        pool["windows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["latest"]["utilization_percent"].is_null()),
        "replacement must not add the previous account's quota to the current pool: {pool}"
    );

    let resumed = boundary + 120;
    fixture.clock.advance_secs(120);
    let reading = cc_lb_storage_api::SubscriptionQuotaSample {
        sample_id: Uuid::new_v4(),
        observed_at_unix_millis: resumed * 1_000,
        ingested_at_unix_millis: resumed * 1_000,
        ..old_monthly
    };
    assert!(
        fixture
            .storage
            .record_subscription_quota_poll(
                &[reading],
                &cc_lb_control::xai_subscription::xai_quota_fence(&replacement),
            )
            .await
            .unwrap()
    );
    let (_, series) = fixture.get(&format!(
        "/admin/v1/subscription-quotas/series?upstream_ids={id}&windows=xai_monthly&source=api&since_unix_secs={}&until_unix_secs={resumed}&bucket_secs=60",
        NOW - 20,
    )).await.expect("read xAI quota history after the replacement reports");
    let buckets = series["series"][0]["buckets"]
        .as_array()
        .expect("series buckets");
    let points: Vec<_> = buckets
        .iter()
        .map(|bucket| {
            (
                bucket["bucket_start_unix_secs"].as_u64().unwrap(),
                bucket["utilization_last"].as_f64(),
            )
        })
        .collect();
    assert_eq!(
        points,
        [
            (NOW - 20, Some(0.14)),
            (boundary, None),
            (boundary + 60, None),
            (resumed, Some(0.14)),
        ],
        "history must not carry old quota through the import gap or deduplicate the equal new reading"
    );
    for (bucket, points) in [(60, 2), (3_600, 2)] {
        let (_, series) = fixture.get(&format!(
            "/admin/v1/subscription-quotas/series?upstream_ids={id}&windows=xai_monthly&source=api&since_unix_secs={}&until_unix_secs={resumed}&bucket_secs={bucket}&max_points_per_series={points}",
            NOW - 20,
        )).await.expect("read downsampled xAI quota history");
        let item = &series["series"][0];
        assert!(item["markers"].as_array().unwrap().contains(&json!({
            "kind": "account_gap",
            "from_unix_secs": boundary,
            "to_unix_secs": resumed,
            "resume_utilization": 0.14,
        })));
        if bucket == 3_600 {
            assert_eq!(item["buckets"][0]["bucket_start_unix_secs"], resumed);
        }
    }
}

#[tokio::test]
async fn xai_current_pool_uses_the_accepted_latest_reading_not_checkpoint_time() {
    use cc_lb_storage_api::{
        SubscriptionQuotaSample, SubscriptionQuotaSampleKind, UpstreamSubscriptionQuotaStore,
        UpstreamUpdate,
    };
    let fixture = Fixture::with_base_url("http://127.0.0.1:1").await;
    let upstream = fixture.existing(UpstreamKind::XaiOauth, "Grok").await;
    let id = upstream.id;
    fixture.clock.advance(std::time::Duration::from_millis(800));
    let boundary = NOW * 1_000 + 800;
    let window = "xai_weekly";
    let sample = |at, utilization| -> SubscriptionQuotaSample {
        serde_json::from_value(json!({
            "upstream_id": id,
            "window": window,
            "source": "api",
            "sample_kind": "sample",
            "sample_id": Uuid::new_v4(),
            "observed_at_unix_millis": at,
            "ingested_at_unix_millis": at,
            "utilization": utilization,
            "resets_at_unix_secs": NOW + 7_200,
        }))
        .unwrap()
    };
    let fence = cc_lb_control::xai_subscription::xai_quota_fence(&upstream);
    assert!(
        fixture
            .storage
            .record_subscription_quota_poll(&[sample(boundary - 200, 0.2)], &fence)
            .await
            .unwrap()
    );
    let mut bundle = fixture.bundle(&upstream);
    bundle.account_id = Some("replacement".to_owned());
    let replacement = fixture
        .storage
        .update(
            id,
            upstream.revision,
            UpstreamUpdate {
                oauth_tokens: Some(OAuthTokensCreate {
                    tokens: AeadEncryptedField::encrypt(&fixture.aead, &bundle, id.as_bytes())
                        .unwrap(),
                    never_refresh: false,
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let fence = cc_lb_control::xai_subscription::xai_quota_fence(&replacement);
    assert!(
        fixture
            .storage
            .record_subscription_quota_poll(
                &[sample(boundary - 50, 0.25), sample(boundary - 40, 0.5)],
                &fence,
            )
            .await
            .unwrap()
    );
    fixture.clock.advance_secs(1);
    let aggregate_url =
        format!("/admin/v1/subscription-quotas/aggregate?provider=xai&windows={window}");
    let latest_url = format!(
        "/admin/v1/subscription-quotas/latest?upstream_ids={id}&windows={window}&source=api"
    );
    let history_url =
        format!("/admin/v1/subscription-quotas/pool-history?provider=xai&windows={window}");
    let (_, active) = fixture.get(&aggregate_url).await.unwrap();
    assert_eq!(active["windows"][0]["utilization"], 0.5);

    let absent = SubscriptionQuotaSample {
        sample_kind: SubscriptionQuotaSampleKind::Absent,
        utilization: None,
        resets_at_unix_secs: None,
        ..sample(boundary + 1, 0.0)
    };
    assert!(
        fixture
            .storage
            .record_subscription_quota_poll(&[absent], &fence)
            .await
            .unwrap()
    );
    let (_, latest) = fixture.get(&latest_url).await.unwrap();
    assert_eq!(
        latest["upstreams"][0]["windows"][0]["state"], "absent",
        "{latest}"
    );
    let (_, history) = fixture.get(&history_url).await.unwrap();
    assert_eq!(
        history["windows"][0]["latest"]["contributing_upstreams"], 0,
        "{history}"
    );
    let (_, aggregate) = fixture.get(&aggregate_url).await.unwrap();
    assert_eq!(aggregate["windows"], json!([]), "{aggregate}");

    // This change is below the checkpoint deadband, but it is the current value.
    assert!(
        fixture
            .storage
            .record_subscription_quota_poll(&[sample(boundary + 2, 0.5005)], &fence)
            .await
            .unwrap()
    );
    let (_, aggregate) = fixture.get(&aggregate_url).await.unwrap();
    assert_eq!(
        aggregate["windows"][0]["utilization"], 0.5005,
        "{aggregate}"
    );
    let (_, history) = fixture.get(&history_url).await.unwrap();
    assert_eq!(
        history["windows"][0]["latest"]["contributing_upstreams"], 1,
        "{history}"
    );
}

#[tokio::test]
async fn xai_quota_history_does_not_infer_resets_across_an_account_gap() {
    use cc_lb_storage_api::{
        SubscriptionQuotaSample, UpstreamSubscriptionQuotaStore, UpstreamUpdate,
    };
    for recovery_offset in [105, 165] {
        let fixture = Fixture::with_base_url("http://127.0.0.1:1").await;
        let upstream = fixture.existing(UpstreamKind::XaiOauth, "before").await;
        let id = upstream.id;
        let start = NOW + 40; // Minute boundary.
        let sample = |at, utilization, reset| -> SubscriptionQuotaSample {
            serde_json::from_value(json!({
                "upstream_id": id,
                "window": "xai_weekly",
                "source": "api",
                "sample_kind": "sample",
                "sample_id": Uuid::new_v4(),
                "observed_at_unix_millis": (start + at) * 1000,
                "ingested_at_unix_millis": (start + at) * 1000,
                "utilization": utilization,
                "resets_at_unix_secs": start + reset,
            }))
            .unwrap()
        };
        fixture
            .storage
            .record_subscription_quota_poll(
                &[sample(30, 0.8, 700_000)],
                &cc_lb_control::xai_subscription::xai_quota_fence(&upstream),
            )
            .await
            .unwrap();
        fixture.clock.advance_secs(115);
        let mut bundle = fixture.bundle(&upstream);
        bundle.account_id = Some("after".to_owned());
        let replacement = fixture
            .storage
            .update(
                id,
                upstream.revision,
                UpstreamUpdate {
                    oauth_tokens: Some(OAuthTokensCreate {
                        tokens: AeadEncryptedField::encrypt(&fixture.aead, &bundle, id.as_bytes())
                            .unwrap(),
                        never_refresh: false,
                    }),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let fence = cc_lb_control::xai_subscription::xai_quota_fence(&replacement);
        fixture
            .storage
            .record_subscription_quota_poll(&[sample(recovery_offset, 0.1, 800_000)], &fence)
            .await
            .unwrap();
        let (_, series) = fixture.get(&format!(
            "/admin/v1/subscription-quotas/series?upstream_ids={id}&windows=xai_weekly&source=api&since_unix_secs={start}&until_unix_secs={}&bucket_secs=60&max_points_per_series=2",
            start + recovery_offset,
        )).await.unwrap();
        let series = &series["series"][0];
        assert_eq!(series["buckets"][0]["utilization_last"], 0.8);
        assert_eq!(series["buckets"][1]["utilization_last"], 0.1);
        let markers = series["markers"].as_array().unwrap();
        assert!(markers.iter().any(|marker| marker["kind"] == "account_gap"));
        assert!(
            markers.iter().all(|marker| marker["kind"] != "reset"),
            "must not infer a reset between different accounts: {markers:?}"
        );

        fixture
            .storage
            .record_subscription_quota_poll(
                &[sample(240, 0.8, 800_000), sample(300, 0.1, 800_000)],
                &fence,
            )
            .await
            .unwrap();
        let (_, normal) = fixture.get(&format!(
            "/admin/v1/subscription-quotas/series?upstream_ids={id}&windows=xai_weekly&source=api&since_unix_secs={}&until_unix_secs={}&bucket_secs=60",
            start + 240, start + 300,
        )).await.unwrap();
        assert!(
            normal["series"][0]["markers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|marker| marker["kind"] == "reset" && marker["at_unix_secs"] == start + 300)
        );
    }
}

#[tokio::test]
async fn xai_completed_draft_creates_only_one_upstream() {
    let fixture = Fixture::with_base_url("http://127.0.0.1:1").await;
    let flow = store_completed_xai_draft(&fixture).await;
    let route = "/admin/v1/upstreams/from-oauth-draft";
    let (first, second) = tokio::join!(
        fixture.post(
            route,
            json!({"state_token": flow.state_token, "name": "xai-first"})
        ),
        fixture.post(
            route,
            json!({"state_token": flow.state_token, "name": "xai-second"})
        ),
    );
    let (winner, loser) = if first.0 == StatusCode::CREATED {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(winner.0, StatusCode::CREATED, "{winner:?}; {loser:?}");
    assert_eq!(loser.0, StatusCode::BAD_REQUEST, "{loser:?}");
    assert_eq!(loser.1["error"], "invalid_state");
    let first = fixture.storage.get_by_name("xai-first").await.unwrap();
    let second = fixture.storage.get_by_name("xai-second").await.unwrap();
    assert_ne!(first.is_some(), second.is_some());
    assert_eq!(
        fixture
            .storage
            .get_pkce_flow(&flow.state_token, NOW)
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn xai_completed_draft_can_retry_after_name_conflict() {
    let fixture = Fixture::with_base_url("http://127.0.0.1:1").await;
    let flow = store_completed_xai_draft(&fixture).await;
    let existing = fixture
        .existing(UpstreamKind::XaiOauth, "existing-subject")
        .await;
    let route = "/admin/v1/upstreams/from-oauth-draft";
    let (status, body) = fixture
        .post(
            route,
            json!({"state_token": flow.state_token, "name": existing.name}),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "upstream_name_conflict");
    assert_eq!(
        fixture
            .storage
            .get_pkce_flow(&flow.state_token, NOW)
            .await
            .unwrap(),
        Some(flow.clone())
    );
    let (status, body) = fixture
        .post(
            route,
            json!({"state_token": flow.state_token, "name": "xai-retry"}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

async fn device_start(mock: &MockServer) {
    Mock::given(method("POST")).and(path("/device/usercode")).and(body_json(json!({"client_id": cc_lb_oauth_protocol::OPENAI_CODEX_CLIENT_ID}))).respond_with(ResponseTemplate::new(200).set_body_json(json!({"device_auth_id": "device-id", "user_code": "ABCD-EFGH", "interval": 5, "expires_in": 120}))).mount(mock).await;
}

async fn device_authorized(mock: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/device/token"))
        .and(body_json(
            json!({"device_auth_id": "device-id", "user_code": "ABCD-EFGH"}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"authorization_code": "device-code", "code_verifier": "provider-verifier"}),
        ))
        .mount(mock)
        .await;
}

async fn openai_token(mock: &MockServer, account: &str) {
    let claims = URL_SAFE_NO_PAD.encode(
        json!({"https://api.openai.com/auth": {"chatgpt_account_id": account}}).to_string(),
    );
    Mock::given(method("POST")).and(path("/openai/token")).and(header("content-type", "application/x-www-form-urlencoded")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "new-openai-access", "id_token": format!("header.{claims}.signature"), "refresh_token": "new-refresh", "expires_in": 3600}))).mount(mock).await;
}

async fn gemini_credentials(mock: &MockServer, email: &str) {
    Mock::given(method("POST")).and(path("/gemini/token")).and(header("content-type", "application/x-www-form-urlencoded")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "new-gemini-access", "refresh_token": "new-refresh", "expires_in": 3600}))).mount(mock).await;
    Mock::given(method("GET"))
        .and(path("/userinfo"))
        .and(header("authorization", "Bearer new-gemini-access"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "synthetic-private-user",
            "email": email,
            "verified_email": true,
            "name": "Synthetic Member",
            "given_name": "Synthetic",
            "picture": "https://example.test/private-picture"
        })))
        .mount(mock)
        .await;
}

async fn gemini_token(mock: &MockServer, email: &str, load: Value, onboard: Option<Value>) {
    gemini_credentials(mock, email).await;
    Mock::given(method("POST"))
        .and(path("/v1internal:loadCodeAssist"))
        .respond_with(ResponseTemplate::new(200).set_body_json(load))
        .mount(mock)
        .await;
    if let Some(onboard) = onboard {
        Mock::given(method("POST"))
            .and(path("/v1internal:onboardUser"))
            .respond_with(ResponseTemplate::new(200).set_body_json(onboard))
            .mount(mock)
            .await;
    }
}

#[tokio::test]
async fn openai_device_start_returns_verification_and_expiry() {
    let mock = MockServer::start().await;
    device_start(&mock).await;
    let fixture = Fixture::new(&mock).await;
    let start = fixture.start("openai").await;
    assert_eq!(start["provider"], "openai");
    assert_eq!(start["flow"], "device_code");
    assert!(start["authorize_url"].is_null());
    assert_eq!(
        start["verification_url"],
        "https://auth.openai.com/codex/device"
    );
    assert_eq!(start["user_code"], "ABCD-EFGH");
    assert_eq!(start["poll_interval_secs"], 5);
    assert_eq!(start["expires_at_unix_secs"], NOW + 120);
}

#[tokio::test]
async fn openai_browser_start_returns_codex_authorize_url_and_pkce_params() {
    let mock = MockServer::start().await;
    let fixture = Fixture::new(&mock).await;
    let start = fixture
        .post(
            "/admin/v1/oauth/draft/start",
            json!({"provider": "openai", "flow": "browser"}),
        )
        .await;
    assert_eq!(start.0, StatusCode::OK, "{}", start.1);
    assert_eq!(start.1["provider"], "openai");
    assert_eq!(start.1["flow"], "paste_code");
    for key in [
        "verification_url",
        "user_code",
        "poll_interval_secs",
        "expires_at_unix_secs",
    ] {
        assert!(start.1.get(key).is_none(), "{key} should be omitted");
    }
    let url = Url::parse(start.1["authorize_url"].as_str().expect("authorize URL"))
        .expect("authorize URL");
    let query = url
        .query_pairs()
        .into_owned()
        .collect::<std::collections::BTreeMap<_, _>>();
    for (key, expected) in [
        ("response_type", "code"),
        ("client_id", cc_lb_oauth_protocol::OPENAI_CODEX_CLIENT_ID),
        ("redirect_uri", "http://localhost:1455/auth/callback"),
        ("scope", "openid profile email offline_access"),
        ("code_challenge_method", "S256"),
        ("id_token_add_organizations", "true"),
        ("codex_cli_simplified_flow", "true"),
    ] {
        assert_eq!(query.get(key).map(String::as_str), Some(expected), "{key}");
    }
    assert_eq!(
        query.get("state").map(String::as_str),
        start.1["state_token"].as_str()
    );
    assert_eq!(query.get("code_challenge").map(String::len), Some(43));
    assert!(!query.contains_key("code"));
}

#[tokio::test]
async fn openai_browser_callback_url_exchanges_form_and_rejects_state_mismatch() {
    let mock = MockServer::start().await;
    openai_token(&mock, "browser-account").await;
    let fixture = Fixture::new(&mock).await;
    let start = fixture
        .post(
            "/admin/v1/oauth/draft/start",
            json!({"provider": "openai", "flow": "browser"}),
        )
        .await;
    assert_eq!(start.0, StatusCode::OK, "{}", start.1);
    let callback = format!(
        "http://localhost:1455/auth/callback?code=browser-code&scope=openid&state={}",
        start.1["state_token"].as_str().expect("state")
    );
    let (status, complete) = fixture
        .post(
            "/admin/v1/oauth/draft/complete",
            json!({"state_token": start.1["state_token"], "code": callback}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{complete}");
    assert_eq!(complete["account_id"], "browser-account");
    let requests = mock.received_requests().await.expect("requests");
    let exchange = requests
        .iter()
        .find(|request| request.url.path() == "/openai/token")
        .expect("exchange");
    let form = url::form_urlencoded::parse(&exchange.body)
        .into_owned()
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(
        form.get("grant_type").map(String::as_str),
        Some("authorization_code")
    );
    assert_eq!(form.get("code").map(String::as_str), Some("browser-code"));
    assert_eq!(
        form.get("redirect_uri").map(String::as_str),
        Some("http://localhost:1455/auth/callback")
    );
    assert_eq!(
        form.get("client_id").map(String::as_str),
        Some(cc_lb_oauth_protocol::OPENAI_CODEX_CLIENT_ID)
    );
    assert!(
        form.get("code_verifier")
            .is_some_and(|value| value.len() >= 43)
    );

    let mismatch = fixture
        .post(
            "/admin/v1/oauth/draft/start",
            json!({"provider": "openai", "flow": "browser"}),
        )
        .await;
    let (status, body) = fixture
        .post(
            "/admin/v1/oauth/draft/complete",
            json!({
                "state_token": mismatch.1["state_token"],
                "code": "http://localhost:1455/auth/callback?code=bad&state=wrong"
            }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "state_mismatch");
    assert!(
        body["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("different connection"))
    );
}

#[tokio::test]
async fn explicit_browser_flow_is_rejected_for_non_gemini_providers() {
    let mock = MockServer::start().await;
    let fixture = Fixture::new(&mock).await;
    let (status, body) = fixture
        .post(
            "/admin/v1/oauth/draft/start",
            json!({"provider": "anthropic", "flow": "browser"}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, json!({"error": "unsupported_flow"}));
    let (status, body) = fixture
        .post(
            "/admin/v1/oauth/draft/start",
            json!({"provider": "gemini", "flow": "browser"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["flow"], "browser");
}

#[tokio::test]
async fn openai_device_start_accepts_live_string_interval_and_rfc3339_expiry() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/device/usercode"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "device_auth_id": "device-id",
            "user_code": "ABCD-EFGH",
            "interval": "5",
            "expires_at": "2023-11-14T22:15:20.000000+00:00"
        })))
        .mount(&mock)
        .await;
    let fixture = Fixture::new(&mock).await;
    let start = fixture.start("openai").await;
    assert_eq!(start["poll_interval_secs"], 5);
    assert_eq!(start["expires_at_unix_secs"], NOW + 120);
}

#[tokio::test]
async fn openai_device_start_404_is_unavailable_without_fallback() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/device/usercode"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&mock)
        .await;
    let fixture = Fixture::new(&mock).await;
    let (status, body) = fixture
        .post("/admin/v1/oauth/draft/start", json!({"provider": "openai"}))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "device_login_unavailable");
}

#[tokio::test]
async fn openai_device_pending_without_code_keeps_draft_pollable() {
    for provider_status in [403, 404] {
        let mock = MockServer::start().await;
        device_start(&mock).await;
        Mock::given(method("POST"))
            .and(path("/device/token"))
            .respond_with(ResponseTemplate::new(provider_status))
            .mount(&mock)
            .await;
        let fixture = Fixture::new(&mock).await;
        let start = fixture.start("openai").await;
        for _ in 0..2 {
            let (status, pending) = fixture.complete(&start, None).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{pending}");
            assert_eq!(
                pending,
                json!({"status": "pending", "poll_interval_secs": 5})
            );
        }
    }
}

#[tokio::test]
async fn openai_device_slow_down_expired_and_denied_are_stable_errors() {
    for (provider_status, error, expected_status, expected_error) in [
        (429, "slow_down", StatusCode::TOO_MANY_REQUESTS, "slow_down"),
        (
            400,
            "expired_token",
            StatusCode::BAD_REQUEST,
            "device_code_expired",
        ),
        (
            403,
            "access_denied",
            StatusCode::BAD_REQUEST,
            "access_denied",
        ),
    ] {
        let mock = MockServer::start().await;
        device_start(&mock).await;
        Mock::given(method("POST"))
            .and(path("/device/token"))
            .respond_with(
                ResponseTemplate::new(provider_status).set_body_json(json!({"error": error})),
            )
            .mount(&mock)
            .await;
        let fixture = Fixture::new(&mock).await;
        let start = fixture.start("openai").await;
        let (status, body) = fixture.complete(&start, None).await;
        assert_eq!(status, expected_status, "{body}");
        assert_eq!(body["error"], expected_error);
    }
}

#[tokio::test]
async fn openai_device_success_form_exchanges_and_creates_account_with_jobs() {
    let mock = MockServer::start().await;
    device_start(&mock).await;
    device_authorized(&mock).await;
    openai_token(&mock, "chatgpt-account").await;
    let fixture = Fixture::new(&mock).await;
    let start = fixture.start("openai").await;
    let (status, complete) = fixture.complete(&start, None).await;
    assert_eq!(status, StatusCode::OK, "{complete}");
    assert_eq!(complete["account_id"], "chatgpt-account");
    let created = fixture.create(&start, "openai-device").await;
    assert_eq!(created.kind, UpstreamKind::OpenaiOauth);
    assert!(created.warmup_enabled);
    assert_eq!(
        created.base_url.as_ref().map(Url::as_str),
        Some("https://chatgpt.com/backend-api/codex")
    );
    assert_eq!(
        fixture.bundle(&created).account_id.as_deref(),
        Some("chatgpt-account")
    );
    let requests = mock.received_requests().await.expect("requests");
    let exchange = requests
        .iter()
        .find(|request| request.url.path() == "/openai/token")
        .expect("exchange");
    let form = url::form_urlencoded::parse(&exchange.body)
        .into_owned()
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(
        form.get("grant_type").map(String::as_str),
        Some("authorization_code")
    );
    assert_eq!(form.get("code").map(String::as_str), Some("device-code"));
    assert_eq!(
        form.get("code_verifier").map(String::as_str),
        Some("provider-verifier")
    );
    assert_eq!(
        form.get("redirect_uri").map(String::as_str),
        Some("https://auth.openai.com/deviceauth/callback")
    );
    assert_eq!(
        form.get("client_id").map(String::as_str),
        Some(cc_lb_oauth_protocol::OPENAI_CODEX_CLIENT_ID)
    );
    assert!(!form.contains_key("client_secret"));
    #[cfg(feature = "sqlite")]
    fixture.assert_bootstrap_jobs(&created).await;
}

#[tokio::test]
async fn gemini_start_has_pkce_offline_consent_and_required_scopes() {
    let mock = MockServer::start().await;
    let fixture = Fixture::new(&mock).await;
    let start = fixture.start("gemini").await;
    assert_eq!(start["flow"], "browser");
    let url = Url::parse(start["authorize_url"].as_str().expect("authorize URL")).expect("URL");
    assert_eq!(url.host_str(), Some("accounts.google.com"));
    let query = url
        .query_pairs()
        .into_owned()
        .collect::<std::collections::BTreeMap<_, _>>();
    for (key, expected) in [
        ("response_type", "code"),
        ("access_type", "offline"),
        ("prompt", "consent"),
        ("code_challenge_method", "S256"),
        ("redirect_uri", "http://localhost:51121/oauth-callback"),
        ("client_id", ANTIGRAVITY_CLIENT_ID),
    ] {
        assert_eq!(query.get(key).map(String::as_str), Some(expected));
    }
    assert_eq!(
        query.get("state").map(String::as_str),
        start["state_token"].as_str()
    );
    assert_eq!(query.get("code_challenge").map(String::len), Some(43));
    assert_eq!(
        query
            .get("scope")
            .expect("scopes")
            .split_whitespace()
            .collect::<Vec<_>>(),
        vec![
            "https://www.googleapis.com/auth/cloud-platform",
            "https://www.googleapis.com/auth/userinfo.email",
            "https://www.googleapis.com/auth/userinfo.profile",
            "https://www.googleapis.com/auth/cclog",
            "https://www.googleapis.com/auth/experimentsandconfigs"
        ]
    );
    assert!(!query.contains_key("code"));
}

#[tokio::test]
async fn gemini_complete_rejects_callback_state_mismatch_before_exchange() {
    let mock = MockServer::start().await;
    let fixture = Fixture::new(&mock).await;
    let start = fixture.start("gemini").await;
    let (status, body) = fixture
        .complete(
            &start,
            Some("http://localhost:51121/oauth-callback?code=google-code&state=wrong"),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "state_mismatch");
    assert!(mock.received_requests().await.expect("requests").is_empty());
}

#[tokio::test]
async fn gemini_complete_form_and_load_code_assist_create_project_with_jobs() {
    let mock = MockServer::start().await;
    gemini_token(
        &mock,
        "alice@example.com",
        json!({
            "currentTier": {"id": "free-tier", "name": "Antigravity"},
            "paidTier": {"id": "g1-ultra-tier", "name": "Google AI Ultra"},
            "cloudaicompanionProject": "gemini-project",
        }),
        None,
    )
    .await;
    let fixture = Fixture::new(&mock).await;
    let start = fixture.start("gemini").await;
    let callback = format!(
        "http://localhost:51121/oauth-callback?code=google-code&state={}",
        start["state_token"].as_str().expect("state"),
    );
    let (status, complete) = fixture.complete(&start, Some(&callback)).await;
    assert_eq!(status, StatusCode::OK, "{complete}");
    assert_eq!(complete["account_email"], "alice@example.com");
    assert_eq!(complete["project_id"], "gemini-project");
    assert_eq!(complete["plan"], "g1-ultra-tier");
    assert_eq!(complete["plan_name"], "Google AI Ultra");
    assert_eq!(complete["account_name"], "Synthetic Member");
    assert_eq!(complete["suggested_name"], "alice");
    let created = fixture.create(&start, "gemini-paste").await;
    assert_eq!(created.kind, UpstreamKind::GeminiOauth);
    assert!(created.warmup_enabled);
    let bundle = fixture.bundle(&created);
    assert_eq!(bundle.project_id.as_deref(), Some("gemini-project"));
    assert_eq!(bundle.account_id.as_deref(), Some("alice@example.com"));
    assert_eq!(
        bundle.oauth_profile,
        cc_lb_aead::GeminiOAuthProfile::Antigravity
    );
    let requests = mock.received_requests().await.expect("requests");
    assert!(
        requests
            .iter()
            .all(|request| request.url.path() != "/v1internal:onboardUser")
    );
    let load = requests
        .iter()
        .find(|request| request.url.path() == "/v1internal:loadCodeAssist")
        .expect("load request");
    assert_eq!(
        serde_json::from_slice::<Value>(&load.body).expect("load JSON"),
        json!({"metadata": {"ideType": "ANTIGRAVITY"}}),
    );
    let exchange = requests
        .iter()
        .find(|request| request.url.path() == "/gemini/token")
        .expect("exchange");
    let form = url::form_urlencoded::parse(&exchange.body)
        .into_owned()
        .collect::<std::collections::BTreeMap<_, _>>();
    for (key, expected) in [
        ("grant_type", "authorization_code"),
        ("code", "google-code"),
        ("redirect_uri", "http://localhost:51121/oauth-callback"),
        ("client_id", ANTIGRAVITY_CLIENT_ID),
        ("client_secret", ANTIGRAVITY_CLIENT_SECRET),
    ] {
        assert_eq!(form.get(key).map(String::as_str), Some(expected));
    }
    assert!(
        form.get("code_verifier")
            .is_some_and(|value| value.len() >= 43)
    );
    #[cfg(feature = "sqlite")]
    fixture.assert_bootstrap_jobs(&created).await;
}

#[tokio::test]
async fn gemini_complete_onboards_free_tier_without_project() {
    let mock = MockServer::start().await;
    gemini_token(
        &mock,
        "alice@example.com",
        json!({
            "currentTier": null,
            "allowedTiers": [
                {"id": "standard-tier"},
                {"id": "free-tier", "isDefault": true},
            ],
        }),
        Some(json!({
            "done": true,
            "response": {"cloudaicompanionProject": {"id": "managed-project"}},
        })),
    )
    .await;
    let fixture = Fixture::new(&mock).await;
    let start = fixture.start("gemini").await;
    let (status, complete) = fixture.complete(&start, Some("google-code")).await;
    assert_eq!(status, StatusCode::OK, "{complete}");
    assert_eq!(complete["project_id"], "managed-project");
    assert_eq!(complete["account_email"], "alice@example.com");
    assert_eq!(complete["plan"], "free-tier");
    let requests = mock.received_requests().await.expect("requests");
    let request = requests
        .iter()
        .find(|request| request.url.path() == "/v1internal:onboardUser")
        .expect("onboard request");
    let body: Value = serde_json::from_slice(&request.body).expect("onboard JSON");
    assert_eq!(body["tier_id"], "free-tier");
    assert!(body.get("cloudaicompanionProject").is_none());
    assert_eq!(
        body["metadata"],
        json!({
            "ide_type": "ANTIGRAVITY",
            "ide_version": "2.24.0",
            "ide_name": "antigravity",
        })
    );
}

#[tokio::test]
async fn gemini_complete_missing_project_rejects_without_creating_upstream() {
    let mock = MockServer::start().await;
    gemini_token(
        &mock,
        "alice@example.com",
        json!({}),
        Some(json!({"done": true, "response": {}})),
    )
    .await;
    let fixture = Fixture::new(&mock).await;
    let start = fixture.start("gemini").await;
    let (status, complete) = fixture.complete(&start, Some("google-code")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{complete}");
    assert_eq!(complete["error"], "missing_project_id");
    let requests = mock.received_requests().await.expect("requests");
    let onboard = requests
        .iter()
        .find(|request| request.url.path() == "/v1internal:onboardUser")
        .expect("legacy onboarding request");
    assert_eq!(
        serde_json::from_slice::<Value>(&onboard.body).expect("onboard JSON")["tier_id"],
        "free-tier",
    );
    let (status, body) = fixture
        .post(
            "/admin/v1/upstreams/from-oauth-draft",
            json!({"state_token": start["state_token"], "name": "must-not-create"}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

#[tokio::test]
async fn gemini_complete_polls_pending_operation_until_done_without_repeated_name() {
    use axum::{
        Json, Router,
        http::HeaderMap,
        routing::{get, post},
    };
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct ResumeTimeOnDrop(Arc<AtomicBool>);
    impl Drop for ResumeTimeOnDrop {
        fn drop(&mut self) {
            if self.0.swap(false, Ordering::SeqCst) {
                tokio::time::resume();
            }
        }
    }

    for (initial, operation_path) in [
        (
            json!({"name": "operations/onboard"}),
            "/v1internal/operations/onboard",
        ),
        (
            json!({
                "name": "projects/example/locations/global/operations/onboard",
                "done": false,
            }),
            "/v1internal/projects/example/locations/global/operations/onboard",
        ),
    ] {
        let polls = Arc::new(AtomicUsize::new(0));
        let paused = Arc::new(AtomicBool::new(false));
        let _resume_guard = ResumeTimeOnDrop(paused.clone());
        let router = Router::new()
            .route(
                "/gemini/token",
                post(|| async {
                    Json(json!({
                        "access_token": "new-gemini-access",
                        "refresh_token": "new-refresh",
                        "expires_in": 3600
                    }))
                }),
            )
            .route(
                "/userinfo",
                get(|headers: HeaderMap| async move {
                    assert_eq!(
                        headers.get("authorization").and_then(|v| v.to_str().ok()),
                        Some("Bearer new-gemini-access")
                    );
                    Json(json!({
                        "id": "synthetic-private-user",
                        "email": "alice@example.com",
                        "verified_email": true,
                        "name": "Synthetic Member",
                        "given_name": "Synthetic",
                        "picture": "https://example.test/private-picture"
                    }))
                }),
            )
            .route(
                "/v1internal:loadCodeAssist",
                post(|| async {
                    Json(json!({"allowedTiers": [{"id": "free-tier", "isDefault": true}]}))
                }),
            )
            .route(
                "/v1internal:onboardUser",
                post({
                    let initial = initial.clone();
                    let paused = paused.clone();
                    move || {
                        let initial = initial.clone();
                        let paused = paused.clone();
                        async move {
                            if !paused.swap(true, Ordering::SeqCst) {
                                tokio::time::pause();
                            }
                            Json(initial)
                        }
                    }
                }),
            )
            .route(
                operation_path,
                get({
                    let polls = polls.clone();
                    let paused = paused.clone();
                    move |headers: HeaderMap| {
                        let polls = polls.clone();
                        let paused = paused.clone();
                        async move {
                            assert_eq!(
                                headers.get("authorization").and_then(|v| v.to_str().ok()),
                                Some("Bearer new-gemini-access")
                            );
                            let poll = polls.fetch_add(1, Ordering::SeqCst);
                            if poll == 0 {
                                Json(json!({"done": false}))
                            } else {
                                if paused.swap(false, Ordering::SeqCst) {
                                    tokio::time::resume();
                                }
                                Json(json!({
                                    "done": true,
                                    "response": {"cloudaicompanionProject": {"id": "polled-project"}},
                                }))
                            }
                        }
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind in-process gemini oauth mock");
        let addr = listener.local_addr().expect("gemini mock addr");
        let mock_task = tokio::spawn(async move { axum::serve(listener, router).await });

        let fixture = Fixture::with_base_url(&format!("http://{addr}")).await;
        let start = fixture.start("gemini").await;
        let (status, complete) = fixture.complete(&start, Some("google-code")).await;
        if paused.swap(false, Ordering::SeqCst) {
            tokio::time::resume();
        }
        mock_task.abort();
        assert_eq!(status, StatusCode::OK, "{complete}");
        assert_eq!(complete["project_id"], "polled-project");
        assert_eq!(complete["plan"], "free-tier");
        assert_eq!(polls.load(Ordering::SeqCst), 2);
    }
}

#[tokio::test]
async fn gemini_complete_current_tier_without_project_onboards_selected_tier() {
    let mock = MockServer::start().await;
    gemini_token(
        &mock,
        "alice@example.com",
        json!({"currentTier": {"id": "standard-tier"}}),
        Some(json!({
            "done": true,
            "response": {"cloudaicompanionProject": "managed-project"},
        })),
    )
    .await;
    let fixture = Fixture::new(&mock).await;
    let start = fixture.start("gemini").await;
    let (status, complete) = fixture.complete(&start, Some("google-code")).await;
    assert_eq!(status, StatusCode::OK, "{complete}");
    assert_eq!(complete["project_id"], "managed-project");
    assert_eq!(complete["plan"], "standard-tier");
    let requests = mock.received_requests().await.expect("requests");
    let request = requests
        .iter()
        .find(|request| request.url.path() == "/v1internal:onboardUser")
        .expect("onboard request");
    let body: Value = serde_json::from_slice(&request.body).expect("onboard JSON");
    assert_eq!(body["tier_id"], "standard-tier");
}

#[tokio::test]
async fn gemini_complete_current_tier_prefers_paid_tier_and_defaults_missing_id() {
    for (load, expected_plan) in [
        (
            json!({
                "currentTier": {"id": "free-tier"},
                "paidTier": {"id": "google-one-paid"},
                "cloudaicompanionProject": "existing-project",
            }),
            "google-one-paid",
        ),
        (
            json!({
                "currentTier": {},
                "cloudaicompanionProject": "existing-project",
            }),
            "free-tier",
        ),
    ] {
        let mock = MockServer::start().await;
        gemini_token(&mock, "alice@example.com", load, None).await;
        let fixture = Fixture::new(&mock).await;
        let start = fixture.start("gemini").await;
        let (status, complete) = fixture.complete(&start, Some("google-code")).await;
        assert_eq!(status, StatusCode::OK, "{complete}");
        assert_eq!(complete["plan"], expected_plan);
        assert_eq!(complete["project_id"], "existing-project");
    }
}

#[tokio::test]
async fn gemini_complete_onboarding_uses_free_tier_fallback() {
    for (load, expected_tier, expected_plan) in [
        (
            json!({"allowedTiers": [{"id": "free-tier", "isDefault": false}]}),
            Some("free-tier"),
            "free-tier",
        ),
        (
            json!({"allowedTiers": [{"isDefault": true}]}),
            Some("free-tier"),
            "free-tier",
        ),
    ] {
        let mock = MockServer::start().await;
        gemini_token(
            &mock,
            "alice@example.com",
            load,
            Some(json!({
                "done": true,
                "response": {"cloudaicompanionProject": {"id": "managed-project"}},
            })),
        )
        .await;
        let fixture = Fixture::new(&mock).await;
        let start = fixture.start("gemini").await;
        let (status, complete) = fixture.complete(&start, Some("google-code")).await;
        assert_eq!(status, StatusCode::OK, "{complete}");
        assert_eq!(complete["plan"], expected_plan);
        let requests = mock.received_requests().await.expect("requests");
        let onboard = requests
            .iter()
            .find(|request| request.url.path() == "/v1internal:onboardUser")
            .expect("onboard request");
        let body: Value = serde_json::from_slice(&onboard.body).expect("onboard JSON");
        assert_eq!(body.get("tier_id").and_then(Value::as_str), expected_tier);
        assert!(body.get("cloudaicompanionProject").is_none());
        assert!(body["metadata"].get("duetProject").is_none());
    }
}

#[tokio::test]
async fn gemini_complete_surfaces_ineligible_tier_reasons_without_tokens() {
    for current_tier in [Value::Null, json!({"id": "standard-tier"})] {
        let mock = MockServer::start().await;
        gemini_token(
            &mock,
            "alice@example.com",
            json!({
                "currentTier": current_tier,
                "ineligibleTiers": [{
                    "reasonCode": "UNSUPPORTED_LOCATION",
                    "reasonMessage": "Free usage is unavailable in this location: new-gemini-access",
                    "validationErrorMessage": "Use an eligible account, not new-refresh",
                }],
            }),
            Some(json!({"done": true, "response": {}})),
        )
        .await;
        let fixture = Fixture::new(&mock).await;
        let start = fixture.start("gemini").await;
        let (status, complete) = fixture.complete(&start, Some("google-code")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{complete}");
        assert_eq!(complete["error"], "ineligible_tier");
        let detail = complete["detail"].as_str().expect("detail");
        assert!(detail.contains("Free usage is unavailable in this location"));
        assert!(detail.contains("Use an eligible account"));
        assert!(!complete.to_string().contains("new-gemini-access"));
        assert!(!complete.to_string().contains("new-refresh"));
    }
}

#[tokio::test]
async fn gemini_complete_validation_required_surfaces_reason_without_onboarding() {
    let mock = MockServer::start().await;
    gemini_token(
        &mock,
        "alice@example.com",
        json!({
            "ineligibleTiers": [{
                "reasonCode": "VALIDATION_REQUIRED",
                "reasonMessage": "Verify your Google account before using Code Assist.",
                "validationErrorMessage": "Account verification is incomplete.",
                "validationUrl": "https://accounts.google.com/verify",
            }],
        }),
        None,
    )
    .await;
    let fixture = Fixture::new(&mock).await;
    let start = fixture.start("gemini").await;
    let (status, complete) = fixture.complete(&start, Some("google-code")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{complete}");
    assert_eq!(complete["error"], "account_validation_required");
    assert_eq!(complete["stage"], "load_code_assist");
    let detail = complete["detail"].as_str().expect("detail");
    assert!(detail.contains("Verify your Google account"));
    assert!(detail.contains("Account verification is incomplete"));
    assert!(
        mock.received_requests()
            .await
            .expect("requests")
            .iter()
            .all(|request| request.url.path() != "/v1internal:onboardUser")
    );
}

#[tokio::test]
async fn reconnect_openai_browser_flow_updates_same_account() {
    let mock = MockServer::start().await;
    openai_token(&mock, "same-account").await;
    let fixture = Fixture::new(&mock).await;
    let upstream = fixture
        .existing(UpstreamKind::OpenaiOauth, "same-account")
        .await;
    let (status, start) = fixture
        .post(
            &format!("/admin/v1/upstreams/{}/oauth/start", upstream.id),
            json!({"flow": "browser"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{start}");
    assert_eq!(start["provider"], "openai");
    assert_eq!(start["flow"], "paste_code");
    let callback = format!(
        "http://localhost:1455/auth/callback?code=browser-reconnect&state={}",
        start["state_token"].as_str().expect("state")
    );
    let (status, complete) = fixture
        .post(
            &format!("/admin/v1/upstreams/{}/oauth/complete", upstream.id),
            json!({"state_token": start["state_token"], "code": callback}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{complete}");
    let updated = fixture
        .storage
        .get_by_id(upstream.id)
        .await
        .expect("storage")
        .expect("upstream");
    assert_eq!(fixture.bundle(&updated).access_token, "new-openai-access");
}

#[tokio::test]
async fn reconnect_openai_same_account_writes_existing_and_mismatch_preserves_tokens() {
    for (account, expected_status) in [
        ("same-account", StatusCode::OK),
        ("other-account", StatusCode::CONFLICT),
    ] {
        let mock = MockServer::start().await;
        device_start(&mock).await;
        device_authorized(&mock).await;
        openai_token(&mock, account).await;
        let fixture = Fixture::new(&mock).await;
        let upstream = fixture
            .existing(UpstreamKind::OpenaiOauth, "same-account")
            .await;
        let (status, start) = fixture
            .post(
                &format!("/admin/v1/upstreams/{}/oauth/start", upstream.id),
                json!({}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{start}");
        assert_eq!(start["flow"], "device_code");
        let (status, complete) = fixture
            .post(
                &format!("/admin/v1/upstreams/{}/oauth/complete", upstream.id),
                json!({"state_token": start["state_token"]}),
            )
            .await;
        assert_eq!(status, expected_status, "{complete}");
        let updated = fixture
            .storage
            .get_by_id(upstream.id)
            .await
            .expect("storage")
            .expect("upstream");
        assert_eq!(
            fixture.bundle(&updated).access_token,
            if status == StatusCode::OK {
                "new-openai-access"
            } else {
                "old-access"
            }
        );
        if status == StatusCode::CONFLICT {
            assert_eq!(complete["error"], "account_mismatch");
        }
    }
}

#[tokio::test]
async fn reconnect_gemini_same_email_writes_existing_and_mismatch_preserves_tokens() {
    for (email, expected_status) in [
        ("Alice@example.com", StatusCode::OK),
        ("other@example.com", StatusCode::CONFLICT),
    ] {
        let mock = MockServer::start().await;
        gemini_token(
            &mock,
            email,
            json!({
                "currentTier": {"id": "free-tier"},
                "cloudaicompanionProject": "new-project",
            }),
            None,
        )
        .await;
        let fixture = Fixture::new(&mock).await;
        let upstream = fixture
            .existing(UpstreamKind::GeminiOauth, "alice@example.com")
            .await;
        let (status, start) = fixture
            .post(
                &format!("/admin/v1/upstreams/{}/oauth/start", upstream.id),
                json!({}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{start}");
        assert_eq!(start["flow"], "browser");
        let (status, complete) = fixture
            .post(
                &format!("/admin/v1/upstreams/{}/oauth/complete", upstream.id),
                json!({"state_token": start["state_token"], "code": "google-code"}),
            )
            .await;
        assert_eq!(status, expected_status, "{complete}");
        let updated = fixture
            .storage
            .get_by_id(upstream.id)
            .await
            .expect("storage")
            .expect("upstream");
        let bundle = fixture.bundle(&updated);
        assert_eq!(
            bundle.access_token,
            if status == StatusCode::OK {
                "new-gemini-access"
            } else {
                "old-access"
            }
        );
        assert_eq!(
            bundle.project_id.as_deref(),
            Some(if status == StatusCode::OK {
                "new-project"
            } else {
                "old-project"
            })
        );
        if status == StatusCode::CONFLICT {
            assert_eq!(complete["error"], "account_mismatch");
        }
    }
}

async fn identity_token(mock: &MockServer, account: &str, email: &str, plan: &str) {
    let claims = URL_SAFE_NO_PAD.encode(
        json!({
            "email": email,
            "name": "Synthetic Member",
            "https://api.openai.com/auth": {
                "chatgpt_account_id": account,
                "chatgpt_plan_type": plan,
            },
        })
        .to_string(),
    );
    Mock::given(method("POST"))
        .and(path("/openai/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "identity-access",
            "refresh_token": "identity-refresh",
            "expires_in": 3600,
            "id_token": format!("header.{claims}.signature"),
        })))
        .mount(mock)
        .await;
}

#[tokio::test]
async fn openai_identity_survives_create_and_updates_on_reconnect()
-> Result<(), Box<dyn std::error::Error>> {
    let mock = MockServer::start().await;
    device_start(&mock).await;
    device_authorized(&mock).await;
    identity_token(&mock, "team-account", "alice@example.com", "team").await;
    let fixture = Fixture::new(&mock).await;
    let start = fixture.start("openai").await;
    let (status, complete) = fixture.complete(&start, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(complete["account_email"], "alice@example.com");
    assert_eq!(complete["account_id"], "team-account");
    assert_eq!(complete["plan"], "team");
    assert_eq!(complete["account_name"], "Synthetic Member");
    assert_eq!(complete["project_id"], Value::Null);
    let created = fixture.create(&start, "openai-identity").await;
    for surface in ["subscription-metadata", "oauth/status"] {
        let (status, body) = fixture
            .get(&format!("/admin/v1/upstreams/{}/{surface}", created.id))
            .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["account_email"], "alice@example.com");
        assert_eq!(body["account_id"], "team-account");
        assert_eq!(body["plan"], "team");
        assert_eq!(body["account_name"], "Synthetic Member");
        assert!(!body.to_string().contains("identity-access"));
        assert!(!body.to_string().contains("identity-refresh"));
    }
    mock.reset().await;
    device_start(&mock).await;
    device_authorized(&mock).await;
    identity_token(
        &mock,
        "team-account",
        "alice-updated@example.com",
        "business",
    )
    .await;
    let (_, reconnect) = fixture
        .post(
            &format!("/admin/v1/upstreams/{}/oauth/start", created.id),
            json!({}),
        )
        .await;
    let (status, _) = fixture
        .post(
            &format!("/admin/v1/upstreams/{}/oauth/complete", created.id),
            json!({ "state_token": reconnect["state_token"] }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, body) = fixture
        .get(&format!(
            "/admin/v1/upstreams/{}/subscription-metadata",
            created.id
        ))
        .await?;
    assert_eq!(body["account_email"], "alice-updated@example.com");
    assert_eq!(body["plan"], "business");
    assert_eq!(body["account_id"], "team-account");
    Ok(())
}

#[tokio::test]
async fn gemini_identity_tier_and_project_survive_create_and_reconnect()
-> Result<(), Box<dyn std::error::Error>> {
    let mock = MockServer::start().await;
    gemini_token(
        &mock,
        "alice@example.com",
        json!({
            "cloudaicompanionProject": "first-project",
            "currentTier": { "id": "free-tier" },
        }),
        None,
    )
    .await;
    let fixture = Fixture::new(&mock).await;
    let start = fixture.start("gemini").await;
    let (status, complete) = fixture.complete(&start, Some("google-code")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(complete["account_email"], "alice@example.com");
    assert_eq!(complete["plan"], "free-tier");
    assert_eq!(complete["project_id"], "first-project");
    let created = fixture.create(&start, "gemini-identity").await;
    for surface in ["subscription-metadata", "oauth/status"] {
        let (_, body) = fixture
            .get(&format!("/admin/v1/upstreams/{}/{surface}", created.id))
            .await?;
        assert_eq!(body["account_email"], "alice@example.com");
        assert_eq!(body["plan"], "free-tier");
        assert_eq!(body["project_id"], "first-project");
        assert_eq!(body["account_name"], "Synthetic Member");
        assert_eq!(body["account_id"], Value::Null);
    }
    mock.reset().await;
    gemini_token(
        &mock,
        "Alice@example.com",
        json!({
            "cloudaicompanionProject": "paid-project",
            "currentTier": { "id": "standard-tier" },
        }),
        None,
    )
    .await;
    let (_, reconnect) = fixture
        .post(
            &format!("/admin/v1/upstreams/{}/oauth/start", created.id),
            json!({}),
        )
        .await;
    let (status, _) = fixture
        .post(
            &format!("/admin/v1/upstreams/{}/oauth/complete", created.id),
            json!({ "state_token": reconnect["state_token"], "code": "new-google-code" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, body) = fixture
        .get(&format!(
            "/admin/v1/upstreams/{}/subscription-metadata",
            created.id
        ))
        .await?;
    assert_eq!(body["account_email"], "Alice@example.com");
    assert_eq!(body["plan"], "standard-tier");
    assert_eq!(body["project_id"], "paid-project");
    Ok(())
}

#[tokio::test]
async fn gemini_identity_names_stay_bound_to_selected_tier()
-> Result<(), Box<dyn std::error::Error>> {
    for (tiers, expected_plan, expected_name) in [
        (
            json!({
                "paidTier": {"id": "g1-ultra-tier"},
                "currentTier": {"id": "free-tier", "name": "Antigravity"}
            }),
            "g1-ultra-tier",
            Value::Null,
        ),
        (
            json!({"currentTier": {"id": "future-tier", "name": "Future Provider Plan"}}),
            "future-tier",
            json!("Future Provider Plan"),
        ),
        (
            json!({
                "paidTier": {"id": "  ", "name": "Invalid Paid Tier"},
                "currentTier": {"id": "free-tier", "name": "Antigravity"}
            }),
            "free-tier",
            json!("Antigravity"),
        ),
    ] {
        let mock = MockServer::start().await;
        let mut load = tiers;
        load["cloudaicompanionProject"] = json!("synthetic-project");
        gemini_token(&mock, "member@example.test", load, None).await;
        let fixture = Fixture::new(&mock).await;
        let start = fixture.start("gemini").await;
        let (status, complete) = fixture.complete(&start, Some("synthetic-code")).await;
        assert_eq!(status, StatusCode::OK, "{complete}");
        assert_eq!(complete["plan"], expected_plan);
        assert_eq!(complete["plan_name"], expected_name);
        let created = fixture.create(&start, "gemini-selected-tier").await;
        let metadata = fixture
            .storage
            .get_upstream_subscription_metadata(created.id)
            .await?
            .ok_or("missing persisted identity")?;
        let raw = metadata.raw_bootstrap.ok_or("missing display metadata")?;
        for private in [
            "synthetic-private-user",
            "private-picture",
            "new-gemini-access",
            "new-refresh",
        ] {
            assert!(!raw.contains(private));
        }
    }
    Ok(())
}

#[tokio::test]
async fn provider_token_rejections_expose_stable_sanitized_details()
-> Result<(), Box<dyn std::error::Error>> {
    for provider in ["openai", "gemini"] {
        let mock = MockServer::start().await;
        if provider == "openai" {
            device_start(&mock).await;
            device_authorized(&mock).await;
        }
        let secret_code = if provider == "openai" {
            "device-code"
        } else {
            "google-code"
        };
        Mock::given(method("POST"))
            .and(path(format!("/{provider}/token")))
            .respond_with(ResponseTemplate::new(400).set_body_json(json!({
                "error": "invalid_grant",
                "error_description": format!("Authorization code was rejected: {secret_code}"),
            })))
            .mount(&mock)
            .await;
        let fixture = Fixture::new(&mock).await;
        let start = fixture.start(provider).await;
        let (status, body) = fixture.complete(&start, Some(secret_code)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], "token_exchange_rejected");
        assert_eq!(body["provider_error"], "invalid_grant");
        assert_eq!(body["provider_status"], 400);
        assert_eq!(body["stage"], "token_exchange");
        let detail = body["detail"].as_str().ok_or("missing detail")?;
        assert!(detail.contains("Authorization code was rejected"));
        assert!(!body.to_string().contains(secret_code));
    }
    Ok(())
}

#[tokio::test]
async fn gemini_load_code_assist_failure_reports_status_and_redacts_access_token()
-> Result<(), Box<dyn std::error::Error>> {
    let mock = MockServer::start().await;
    gemini_credentials(&mock, "alice@example.com").await;
    Mock::given(method("POST"))
        .and(path("/v1internal:loadCodeAssist"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "error": { "status": "PERMISSION_DENIED", "message": "Access denied for new-gemini-access" },
        })))
        .mount(&mock).await;
    let fixture = Fixture::new(&mock).await;
    let start = fixture.start("gemini").await;
    let (status, body) = fixture.complete(&start, Some("google-code")).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(body["error"], "load_code_assist_failed");
    assert_eq!(body["provider_error"], "PERMISSION_DENIED");
    assert_eq!(body["provider_status"], 403);
    assert!(
        body["detail"]
            .as_str()
            .ok_or("missing detail")?
            .contains("loadCodeAssist")
    );
    assert!(!body.to_string().contains("new-gemini-access"));
    Ok(())
}

#[tokio::test]
async fn background_identity_reads_remain_bound_to_current_credentials()
-> Result<(), Box<dyn std::error::Error>> {
    for kind in [
        UpstreamKind::OpenaiOauth,
        UpstreamKind::GeminiOauth,
        UpstreamKind::XaiOauth,
    ] {
        let mock = MockServer::start().await;
        let fixture = Fixture::new(&mock).await;
        let account = if kind == UpstreamKind::GeminiOauth {
            "member@example.test"
        } else {
            "synthetic-workspace"
        };
        let upstream = fixture.existing(kind, account).await;
        let mut identity = json!({
            "account_email": "member@example.test",
            "account_name": "Synthetic Member",
            "account_id": (kind != UpstreamKind::GeminiOauth).then_some(account),
            "project_id": (kind == UpstreamKind::GeminiOauth).then_some("old-project"),
            "plan": "future-plan",
            "plan_name": (kind == UpstreamKind::GeminiOauth).then_some("Provider Future Plan")
        });
        for stale in [false, true] {
            if stale {
                if kind == UpstreamKind::GeminiOauth {
                    identity["project_id"] = json!("another-project");
                } else {
                    identity["account_id"] = json!("another-workspace");
                }
            }
            fixture
                .storage
                .put_upstream_subscription_metadata(
                    &cc_lb_storage_api::UpstreamSubscriptionMetadataRecord {
                        upstream_id: upstream.id,
                        organization_uuid: None,
                        organization_role: None,
                        workspace_role: None,
                        observed_at_unix_millis: i64::try_from(NOW * 1_000)?,
                        last_error: None,
                        raw_roles: None,
                        account_email: None,
                        raw_bootstrap: Some(json!({"oauth_account": identity}).to_string()),
                    },
                )
                .await?;
            assert_eq!(
                fixture.inventory_plan(upstream.id).await?,
                if stale {
                    Value::Null
                } else if kind == UpstreamKind::GeminiOauth {
                    json!({"plan":"future-plan","plan_name":"Provider Future Plan"})
                } else {
                    json!({"plan":"future-plan"})
                },
            );
            for surface in ["subscription-metadata", "oauth/status"] {
                let (status, body) = fixture
                    .get(&format!("/admin/v1/upstreams/{}/{surface}", upstream.id))
                    .await?;
                assert_eq!(status, StatusCode::OK);
                fixture.assert_inventory_email(upstream.id, &body).await?;
                if stale {
                    assert_eq!(body["account_name"], Value::Null);
                    assert_eq!(body["plan"], Value::Null);
                    assert_eq!(body["plan_name"], Value::Null);
                } else {
                    assert_eq!(body["account_name"], "Synthetic Member");
                    assert_eq!(body["plan"], "future-plan");
                    if kind == UpstreamKind::GeminiOauth {
                        assert_eq!(body["plan_name"], "Provider Future Plan");
                    }
                }
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn members_of_one_claude_organization_keep_their_own_account()
-> Result<(), Box<dyn std::error::Error>> {
    use cc_lb_storage_api::{
        OrganizationMetadataRecord, OrganizationMetadataStore, UpstreamSubscriptionMetadataRecord,
    };

    let mock = MockServer::start().await;
    let fixture = Fixture::new(&mock).await;
    let mut seeded = Vec::new();
    // The third row dates from before the email was stored per upstream. The
    // organization row ends up naming the last account.
    for (email, stored) in [
        ("ada@example.test", true),
        ("grace@example.test", true),
        ("joan@example.test", false),
        ("last@example.test", true),
    ] {
        let id = fixture
            .existing(UpstreamKind::AnthropicOauth, email)
            .await
            .id;
        fixture
            .storage
            .put_upstream_subscription_metadata(&UpstreamSubscriptionMetadataRecord {
                upstream_id: id,
                organization_uuid: Some("shared-org".to_owned()),
                organization_role: None,
                workspace_role: None,
                observed_at_unix_millis: 1,
                last_error: None,
                raw_roles: None,
                account_email: stored.then(|| email.to_owned()),
                raw_bootstrap: None,
            })
            .await?;
        fixture
            .storage
            .put_organization_metadata(&OrganizationMetadataRecord {
                organization_uuid: "shared-org".to_owned(),
                organization_name: Some("Shared".to_owned()),
                organization_type: Some("claude_team".to_owned()),
                rate_limit_tier: None,
                seat_tier: None,
                has_extra_usage_enabled: None,
                billing_type: None,
                subscription_created_at_unix_secs: None,
                account_email: Some(email.to_owned()),
                account_display_name: Some(format!("Name of {email}")),
                account_uuid: Some(format!("uuid of {email}")),
                overage_credit_amount_minor_units: None,
                overage_credit_currency: None,
                overage_credit_granted: None,
                overage_credit_eligible: None,
                observed_at_unix_millis: 1,
                last_error: None,
                raw_profile: Some(format!("profile of {email}")),
                raw_overage_grant: None,
            })
            .await?;
        seeded.push((id, stored.then_some(email)));
    }

    for (id, email) in seeded {
        let (status, detail) = fixture
            .get(&format!("/admin/v1/upstreams/{id}/subscription-metadata"))
            .await?;
        assert_eq!(status, StatusCode::OK);
        let organization = &detail["organization_metadata"];
        assert_eq!(organization["organization_name"], "Shared");
        assert_eq!(organization["account_email"], json!(email));
        fixture.assert_inventory_email(id, organization).await?;
        let last = "last@example.test";
        assert_eq!(
            detail.to_string().contains(last),
            email == Some(last),
            "{detail}"
        );
        assert_eq!(
            organization["account_display_name"].is_null(),
            email != Some(last)
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_sole_claude_upstream_shows_its_organizations_account_until_a_new_sign_in()
-> Result<(), Box<dyn std::error::Error>> {
    use cc_lb_storage_api::{
        OrganizationMetadataRecord, OrganizationMetadataStore, UpstreamSubscriptionMetadataRecord,
    };

    let mock = MockServer::start().await;
    let fixture = Fixture::new(&mock).await;
    let upstream = fixture
        .existing(UpstreamKind::AnthropicOauth, "unused")
        .await;
    fixture
        .storage
        .put_upstream_subscription_metadata(&UpstreamSubscriptionMetadataRecord {
            upstream_id: upstream.id,
            organization_uuid: Some("own-org".to_owned()),
            organization_role: None,
            workspace_role: None,
            observed_at_unix_millis: 1,
            last_error: None,
            raw_roles: None,
            account_email: None,
            raw_bootstrap: None,
        })
        .await?;
    fixture
        .storage
        .put_organization_metadata(&OrganizationMetadataRecord {
            organization_uuid: "own-org".to_owned(),
            organization_name: Some("Own".to_owned()),
            organization_type: Some("claude_max".to_owned()),
            rate_limit_tier: None,
            seat_tier: None,
            has_extra_usage_enabled: None,
            billing_type: None,
            subscription_created_at_unix_secs: None,
            account_email: Some("ada@example.test".to_owned()),
            account_display_name: Some("Ada".to_owned()),
            account_uuid: None,
            overage_credit_amount_minor_units: None,
            overage_credit_currency: None,
            overage_credit_granted: None,
            overage_credit_eligible: None,
            observed_at_unix_millis: 1,
            last_error: None,
            raw_profile: None,
            raw_overage_grant: None,
        })
        .await?;
    let path = format!("/admin/v1/upstreams/{}/subscription-metadata", upstream.id);
    let (_, detail) = fixture.get(&path).await?;
    let organization = &detail["organization_metadata"];
    assert_eq!(organization["account_email"], "ada@example.test");
    assert_eq!(organization["account_display_name"], "Ada");
    fixture
        .assert_inventory_email(upstream.id, organization)
        .await?;

    let tokens = AeadEncryptedField::encrypt(
        &fixture.aead,
        &fixture.bundle(&upstream),
        upstream.id.as_bytes(),
    )?;
    fixture
        .storage
        .store_oauth_tokens(upstream.id, upstream.revision, tokens, false)
        .await?;
    let (_, detail) = fixture.get(&path).await?;
    let organization = &detail["organization_metadata"];
    assert_eq!(organization["organization_name"], "Own");
    assert_eq!(organization["account_email"], Value::Null);
    assert_eq!(organization["account_display_name"], Value::Null);
    assert!(
        detail["subscription_metadata"]
            .get("account_email")
            .is_none()
    );
    fixture
        .assert_inventory_email(upstream.id, organization)
        .await?;
    Ok(())
}

#[tokio::test]
async fn openai_inventory_uses_token_claims_without_a_metadata_row()
-> Result<(), Box<dyn std::error::Error>> {
    let mock = MockServer::start().await;
    let fixture = Fixture::new(&mock).await;
    let upstream = fixture
        .existing(UpstreamKind::OpenaiOauth, "fixture-account")
        .await;
    let mut bundle = fixture.bundle(&upstream);
    let claims = URL_SAFE_NO_PAD.encode(
        json!({
            "https://api.openai.com/auth": {
                "chatgpt_account_id": "fixture-account",
                "chatgpt_plan_type": "pro",
            }
        })
        .to_string(),
    );
    bundle.access_token = format!("header.{claims}.signature");
    let ciphertext = AeadEncryptedField::encrypt(&fixture.aead, &bundle, upstream.id.as_bytes())?;
    fixture
        .storage
        .store_oauth_tokens(upstream.id, upstream.revision, ciphertext, false)
        .await?;

    assert_eq!(
        fixture.inventory_plan(upstream.id).await?,
        json!({"plan":"pro"})
    );
    let (status, detail) = fixture
        .get(&format!(
            "/admin/v1/upstreams/{}/subscription-metadata",
            upstream.id
        ))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["subscription_metadata"], Value::Null);
    assert_eq!(detail["plan"], "pro");

    // Making only the optional metadata store unavailable must not blank
    // inventory or turn its successful read into a storage error.
    sqlx::query("ALTER TABLE upstream_subscription_metadata_v1 RENAME TO unavailable_metadata")
        .execute(fixture.storage.pool())
        .await?;
    assert_eq!(fixture.inventory_plan(upstream.id).await?, Value::Null);
    assert!(mock.received_requests().await.unwrap().is_empty());
    Ok(())
}

#[tokio::test]
async fn project_only_gemini_credential_reads_generation_bound_metadata()
-> Result<(), Box<dyn std::error::Error>> {
    let mock = MockServer::start().await;
    let fixture = Fixture::new(&mock).await;
    let (status, created) = fixture
        .post(
            "/admin/v1/upstreams",
            json!({
                "name": "project-only-credential",
                "kind": "gemini_oauth",
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"]
        .as_str()
        .ok_or("missing upstream id")?
        .parse::<Uuid>()?;
    let mut bundle = OAuthTokenBundle {
        access_token: "project-only-synthetic-access".to_owned(),
        refresh_token: "project-only-synthetic-refresh".to_owned(),
        expires_at_unix_secs: 1_900_000_000,
        issued_at_unix_secs: None,
        refresh_token_expires_at_unix_secs: None,
        account_id: None,
        project_id: Some("synthetic-project".to_owned()),
        oauth_profile: Default::default(),
        scopes: vec!["openid".to_owned()],
        never_refresh: false,
        muse: None,
    };
    let ciphertext = AeadEncryptedField::encrypt(&fixture.aead, &bundle, id.as_bytes())?;
    let upstream = fixture
        .storage
        .store_oauth_tokens(
            id,
            created["spec_revision"]
                .as_u64()
                .ok_or("missing revision")?,
            ciphertext,
            false,
        )
        .await?;
    fixture.storage.put_upstream_subscription_metadata(
        &cc_lb_storage_api::UpstreamSubscriptionMetadataRecord {
            upstream_id: id, organization_uuid: None, organization_role: None, workspace_role: None,
            observed_at_unix_millis: i64::try_from(NOW * 1_000)?,
            last_error: None, raw_roles: None,
            account_email: None,
            raw_bootstrap: Some(json!({
                "oauth_account_generation": upstream.oauth_token_generation,
                "oauth_account": {
                    "account_email": "member@example.test", "account_name": "Synthetic Imported Member",
                    "project_id": "synthetic-project", "plan": "g1-ultra-tier", "plan_name": "Google AI Ultra"
                }
            }).to_string()),
        },
    ).await?;
    let mut current = upstream;
    for replacement in [None, Some("synthetic-project"), Some("different-project")] {
        if let Some(project) = replacement {
            bundle.access_token = "replacement-project-only-synthetic-access".to_owned();
            bundle.project_id = Some(project.to_owned());
            let encrypted = AeadEncryptedField::encrypt(&fixture.aead, &bundle, id.as_bytes())?;
            current = fixture
                .storage
                .store_oauth_tokens(id, current.revision, encrypted, false)
                .await?;
        }
        assert_eq!(
            fixture.inventory_plan(id).await?,
            if replacement.is_some() {
                Value::Null
            } else {
                json!({"plan":"g1-ultra-tier","plan_name":"Google AI Ultra"})
            },
        );
        for surface in ["subscription-metadata", "oauth/status"] {
            let (status, body) = fixture
                .get(&format!("/admin/v1/upstreams/{id}/{surface}"))
                .await?;
            assert_eq!(status, StatusCode::OK);
            fixture.assert_inventory_email(id, &body).await?;
            if replacement.is_some() {
                assert_eq!(body["account_name"], Value::Null);
                assert_eq!(body["account_email"], Value::Null);
                assert_eq!(body["plan"], Value::Null);
                assert_eq!(body["plan_name"], Value::Null);
            } else {
                assert_eq!(body["account_name"], "Synthetic Imported Member");
                assert_eq!(body["account_email"], "member@example.test");
                assert_eq!(body["plan"], "g1-ultra-tier");
                assert_eq!(body["plan_name"], "Google AI Ultra");
            }
        }
    }
    Ok(())
}
