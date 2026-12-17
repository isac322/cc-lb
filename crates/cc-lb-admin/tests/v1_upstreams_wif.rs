use std::path::PathBuf;
use std::sync::Arc;

use axum::http::StatusCode;
use cc_lb_admin::{AdminState, router};
use cc_lb_clock::TestClock;
use cc_lb_config::{Config, UpstreamWifConfig};
use cc_lb_control::anthropic_api_key::AnthropicOrgApi;
use cc_lb_scheduler::admin::SchedulerAdminHandle;
use cc_lb_scheduler::worker::{SchedulerBackend, SqliteSchedulerBackend};
use cc_lb_storage_api::{CredentialMode, UpstreamStore};
use serde_json::{Value, json};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use std::str::FromStr as _;
use tower::ServiceExt as _;

use crate::admin_test_common;
use crate::api_key_support::{
    ADMIN_TOKEN, HARNESS_NOW_UNIX_SECS, HarnessResponse, spawn_api_key_harness,
};

async fn spawn_wif_harness(
    wif_config: UpstreamWifConfig,
) -> (
    axum::Router,
    Arc<cc_lb_storage_sqlite::SqliteStorage>,
    tempfile::TempDir,
) {
    let clock = Arc::new(TestClock::new_at_secs(HARNESS_NOW_UNIX_SECS));
    let dir = tempfile::tempdir().expect("tempdir");
    let storage =
        admin_test_common::sqlite_storage_with_clock(dir.path(), "wif.sqlite", clock.clone()).await;
    let scheduler_url = format!("sqlite://{}", dir.path().join("scheduler.sqlite").display());
    let scheduler_pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::from_str(&scheduler_url)
                .unwrap()
                .create_if_missing(true),
        )
        .await
        .unwrap();
    apalis_sqlite::SqliteStorage::setup(&scheduler_pool)
        .await
        .unwrap();
    cc_lb_scheduler::migrations::apply_post_setup_migrations(&scheduler_pool)
        .await
        .unwrap();
    let scheduler = SchedulerAdminHandle::new(SchedulerBackend::Sqlite(
        SqliteSchedulerBackend::new(scheduler_pool, clock.clone()),
    ));

    let config = Config {
        upstream_wif: wif_config,
        ..Config::default()
    };
    let config = admin_test_common::with_default_admin_profile(config);
    let state = AdminState {
        config_path: None,
        build: admin_test_common::test_build_info(),
        startup_config_overrides: Default::default(),
        storage: Some(storage.clone()),
        key_store: Some(admin_test_common::key_store(storage.clone())),
        aead: Arc::new(cc_lb_aead::AeadService::from_master_key([9; 32])),
        lifecycle: None,
        dynamic_view: admin_test_common::dynamic_view_holder(&config),
        dynamic_view_rebinder: None,
        config: Arc::new(config),
        scheduler: Some(scheduler),
        admin_auth: admin_test_common::static_token_auth(ADMIN_TOKEN),
        lazy_refresher: None,
        runtime: None,
        data_dir: None,
        warmup_dialect_dispatcher: None,
        warmup_window_verifier: None,
        limit_reset_usage_refresh: None,
        start_time: std::time::Instant::now(),
        event_bus: None,
        storage_tail: tokio::sync::broadcast::channel(16).0,
        clock,
        anthropic_org_api: AnthropicOrgApi::with_origin(
            url::Url::parse("http://127.0.0.1:1").unwrap(),
        ),
        post_commit_tracker: Default::default(),
    };
    (router(state), storage, dir)
}

async fn send(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    if_match: Option<&str>,
) -> HarnessResponse {
    let mut builder = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header(
            axum::http::header::AUTHORIZATION,
            format!("Bearer {ADMIN_TOKEN}"),
        );
    if let Some(etag) = if_match {
        builder = builder.header(axum::http::header::IF_MATCH, etag);
    }
    let body = match body {
        Some(json_body) => {
            builder = builder.header(axum::http::header::CONTENT_TYPE, "application/json");
            axum::body::Body::from(serde_json::to_vec(&json_body).unwrap())
        }
        None => axum::body::Body::empty(),
    };
    let response = app
        .clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = http_body_util::BodyExt::collect(response.into_body())
        .await
        .unwrap()
        .to_bytes();
    HarnessResponse {
        status,
        headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

fn sample_anthropic_wif(token_path: &std::path::Path) -> Value {
    json!({
        "version": 1,
        "subject_source": {
            "kind": "file",
            "path": token_path.display().to_string(),
        },
        "exchange": {
            "kind": "anthropic_rfc7523",
            "federation_rule_id": "fdrl_test",
            "organization_id": "org_test",
            "service_account_id": "svac_test",
            "expected_audience": "https://api.anthropic.com",
        }
    })
}

#[tokio::test]
async fn catalog_reports_wif_capabilities_and_descriptors_without_leaking_paths() {
    let secret_root = PathBuf::from("/var/run/secret-wif-roots-must-not-leak");
    let (app, _storage, _dir) = spawn_wif_harness(UpstreamWifConfig {
        enabled: true,
        allowed_file_roots: vec![secret_root.clone()],
        allow_k8s_token_request: true,
        allow_cloud_metadata: false,
        allow_spiffe_socket: false,
        ..UpstreamWifConfig::default()
    })
    .await;

    let res = send(&app, "GET", "/admin/v1/upstreams/catalog", None, None).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    assert_eq!(res.body["wif_runtime"]["enabled"], true);
    assert_eq!(res.body["wif_runtime"]["file_roots_configured"], true);
    assert_eq!(res.body["wif_runtime"]["k8s_token_request_enabled"], true);
    assert_eq!(res.body["wif_runtime"]["cloud_metadata_enabled"], false);
    assert_eq!(res.body["wif_runtime"]["preflight_supported"], false);
    let dumped = res.body.to_string();
    assert!(!dumped.contains("secret-wif-roots-must-not-leak"));

    let kinds = res.body["kinds"].as_array().unwrap();
    let anthropic = kinds
        .iter()
        .find(|entry| entry["kind"] == "anthropic_api_key")
        .unwrap();
    assert_eq!(anthropic["supports_wif"], true);
    assert_eq!(anthropic["default_mode"], "stored_secret");
    assert_eq!(
        anthropic["wif_descriptors"][0]["exchange_kinds"][0],
        "anthropic_rfc7523"
    );
}

#[tokio::test]
async fn create_wif_upstream_enforces_deployment_policy_base_url_and_split_preflight() {
    let temp = tempfile::tempdir().unwrap();
    let token_path = temp.path().join("token.jwt");
    std::fs::write(&token_path, "eyJ.test.sig").unwrap();

    // 1. Disabled by default config -> rejected cleanly.
    let (disabled_app, _, _disabled_dir) = spawn_wif_harness(UpstreamWifConfig::default()).await;
    let res = send(
        &disabled_app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "wif-blocked",
            "kind": "anthropic_api_key",
            "credential_mode": "wif",
            "wif_config": sample_anthropic_wif(&token_path),
            "skip_preflight": true,
        })),
        None,
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
    assert_eq!(res.body["error"], "wif_policy_disabled");

    // 2. Enabled config -> enforces split-mode live preflight fail-closed & base_url allowlist.
    let (app, storage, _wif_dir) = spawn_wif_harness(UpstreamWifConfig {
        enabled: true,
        allowed_file_roots: vec![temp.path().to_path_buf()],
        allowed_upstream_hosts: vec!["127.0.0.1".to_owned()],
        ..UpstreamWifConfig::default()
    })
    .await;

    let split_preflight = send(
        &app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "wif-split",
            "kind": "anthropic_api_key",
            "credential_mode": "wif",
            "wif_config": sample_anthropic_wif(&token_path),
        })),
        None,
    )
    .await;
    assert_eq!(split_preflight.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        split_preflight.body["error"],
        "wif_preflight_unavailable_in_split_mode"
    );

    let bad_base = send(
        &app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "wif-bad-url",
            "kind": "anthropic_api_key",
            "credential_mode": "wif",
            "base_url": "https://evil.example.com",
            "wif_config": sample_anthropic_wif(&token_path),
            "skip_preflight": true,
        })),
        None,
    )
    .await;
    assert_eq!(
        bad_base.status,
        StatusCode::BAD_REQUEST,
        "{}",
        bad_base.body
    );
    assert_eq!(bad_base.body["field"], "base_url");

    let created = send(
        &app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "wif-good",
            "kind": "anthropic_api_key",
            "credential_mode": "wif",
            "wif_config": sample_anthropic_wif(&token_path),
            "skip_preflight": true,
        })),
        None,
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    assert_eq!(created.body["credential_mode"], "wif");
    assert_eq!(
        created.body["wif_config"]["exchange"]["federation_rule_id"],
        "fdrl_test"
    );
    assert!(created.body.get("api_key_access").is_none());

    let stored = UpstreamStore::get_by_id(storage.as_ref(), created.id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.credential_mode, CredentialMode::Wif);
    assert!(stored.api_key_ciphertext.is_none());

    // Direct PATCH of wif_config on spec route must fail.
    let patched = send(
        &app,
        "PATCH",
        &format!("/admin/v1/upstreams/{}", created.id()),
        Some(json!({ "wif_config": sample_anthropic_wif(&token_path) })),
        Some(&created.etag()),
    )
    .await;
    assert_eq!(patched.status, StatusCode::BAD_REQUEST);
    assert_eq!(patched.body["field"], "wif_config");
}

#[tokio::test]
async fn put_wif_credential_transitions_stored_secret_atomically_and_validates_destination() {
    let harness = spawn_api_key_harness().await;
    let initial = harness
        .create_api_key_upstream(
            "switch-to-wif",
            "sk-ant-api03-initial-secret-1234",
            json!({}),
        )
        .await;
    assert_eq!(initial.status, StatusCode::OK, "{}", initial.body);

    // Enable WIF on harness clone router isn't mutated, so use enabled wif harness + seed secret directly.
    let temp = tempfile::tempdir().unwrap();
    let token_path = temp.path().join("token.jwt");
    std::fs::write(&token_path, "eyJ.switch.sig").unwrap();
    let (app, storage, _switch_dir) = spawn_wif_harness(UpstreamWifConfig {
        enabled: true,
        allowed_file_roots: vec![temp.path().to_path_buf()],
        allowed_upstream_hosts: vec!["127.0.0.1".to_owned(), "proxy.internal.example".to_owned()],
        allow_cloud_metadata: true,
        ..UpstreamWifConfig::default()
    })
    .await;

    let seeded = UpstreamStore::create(
        storage.as_ref(),
        cc_lb_storage_api::UpstreamCreate {
            id: uuid::Uuid::new_v4(),
            name: "secret-then-wif".to_owned(),
            kind: cc_lb_storage_api::UpstreamKind::AnthropicApiKey,
            base_url: None,
            api_key_ciphertext: Some(vec![1, 2, 3, 4]),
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
    let before_epoch = seeded.owner_epoch;

    // Missing If-Match -> 428
    let missing_if_match = send(
        &app,
        "PUT",
        &format!("/admin/v1/upstreams/{}/wif-credential", seeded.id),
        Some(json!({
            "wif_config": sample_anthropic_wif(&token_path),
            "skip_preflight": true,
        })),
        None,
    )
    .await;
    assert_eq!(missing_if_match.status, StatusCode::PRECONDITION_REQUIRED);

    // Valid transition + simultaneous base_url clears api_key_ciphertext and bumps revision once.
    let switched = send(
        &app,
        "PUT",
        &format!("/admin/v1/upstreams/{}/wif-credential", seeded.id),
        Some(json!({
            "wif_config": sample_anthropic_wif(&token_path),
            "base_url": "https://proxy.internal.example",
            "skip_preflight": true,
        })),
        Some(&format!("W/\"{}\"", seeded.revision)),
    )
    .await;
    assert_eq!(switched.status, StatusCode::OK, "{}", switched.body);
    assert_eq!(switched.body["credential_mode"], "wif");
    assert_eq!(switched.body["base_url"], "https://proxy.internal.example/");
    assert_eq!(switched.body["spec_revision"], seeded.revision + 1);
    assert!(switched.body.get("key_hint").is_none());

    let reloaded = UpstreamStore::get_by_id(storage.as_ref(), seeded.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reloaded.credential_mode, CredentialMode::Wif);
    assert!(reloaded.api_key_ciphertext.is_none());
    assert!(reloaded.owner_epoch > before_epoch);

    // Destination update on WIF rejects disallowed host and accepts allowlisted HTTPS host.
    let bad_dest = send(
        &app,
        "PUT",
        &format!("/admin/v1/upstreams/{}/destination", seeded.id),
        Some(json!({ "base_url": "https://unlisted.example" })),
        Some(&switched.etag()),
    )
    .await;
    assert_eq!(bad_dest.status, StatusCode::BAD_REQUEST);

    let good_dest = send(
        &app,
        "PUT",
        &format!("/admin/v1/upstreams/{}/destination", seeded.id),
        Some(json!({ "base_url": "https://proxy.internal.example" })),
        Some(&switched.etag()),
    )
    .await;
    assert_eq!(good_dest.status, StatusCode::OK, "{}", good_dest.body);
    assert_eq!(
        good_dest.body["base_url"],
        "https://proxy.internal.example/"
    );

    // (GeminiApiKey, Wif) creation succeeds when cloud metadata is enabled in deployment config.
    let gemini_wif = send(
        &app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "gemini-direct-wif",
            "kind": "gemini_api_key",
            "credential_mode": "wif",
            "skip_preflight": true,
            "wif_config": {
                "version": 1,
                "subject_source": {
                    "kind": "gcp_metadata",
                    "service_account": "default",
                    "audience": ""
                },
                "exchange": {
                    "kind": "google_direct_metadata",
                    "quota_project_id": "gcp-quota-proj",
                    "scopes": ["https://www.googleapis.com/auth/generative-language.retriever"]
                }
            }
        })),
        None,
    )
    .await;
    assert_eq!(
        gemini_wif.status,
        StatusCode::CREATED,
        "{}",
        gemini_wif.body
    );
    assert_eq!(gemini_wif.body["kind"], "gemini_api_key");
    assert_eq!(gemini_wif.body["credential_mode"], "wif");
    let gemini_id: uuid::Uuid = gemini_wif.body["id"].as_str().unwrap().parse().unwrap();
    let gemini_record = UpstreamStore::get_by_id(storage.as_ref(), gemini_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(gemini_record.vertex_quota_project_id, None);

    // (VertexCredential, Wif) -> StoredSecret reverse transition via PUT /google-credential.
    let vertex_wif = send(
        &app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "vertex-wif-revert",
            "kind": "vertex_credential",
            "credential_mode": "wif",
            "project_id": "demo-project",
            "location": "us-central1",
            "api_version": "v1beta1",
            "skip_preflight": true,
            "wif_config": {
                "version": 1,
                "subject_source": {
                    "kind": "gcp_metadata",
                    "service_account": "default",
                    "audience": ""
                },
                "exchange": {
                    "kind": "google_direct_metadata",
                    "quota_project_id": "demo-quota",
                    "scopes": []
                }
            }
        })),
        None,
    )
    .await;
    assert_eq!(
        vertex_wif.status,
        StatusCode::CREATED,
        "{}",
        vertex_wif.body
    );
    let vertex_id = vertex_wif.body["id"].as_str().unwrap();

    let reverted = send(
        &app,
        "PUT",
        &format!("/admin/v1/upstreams/{vertex_id}/google-credential"),
        Some(json!({
            "google_credential": json!({
                "type": "authorized_user",
                "client_id": "fixture-client",
                "client_secret": "fixture-secret",
                "refresh_token": "fixture-refresh",
                "quota_project_id": "demo-quota"
            }).to_string(),
            "vertex_credential_type": "authorized_user",
            "skip_preflight": true
        })),
        Some(&vertex_wif.etag()),
    )
    .await;
    assert_eq!(reverted.status, StatusCode::OK, "{}", reverted.body);
    assert_eq!(reverted.body["credential_mode"], "stored_secret");
    assert_eq!(
        reverted.body["vertex"]["credential_type"],
        "authorized_user"
    );
    assert!(reverted.body.get("wif_config").is_none());
}
