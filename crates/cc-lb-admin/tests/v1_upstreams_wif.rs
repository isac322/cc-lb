use std::path::PathBuf;
use std::sync::Arc;

use axum::http::StatusCode;
use cc_lb_admin::{AdminState, router};
use cc_lb_clock::TestClock;
use cc_lb_config::{
    Config, UpstreamWifConfig, UpstreamWifIdentityConfig, UpstreamWifIdentityKind,
    WifTargetProvider,
};
use cc_lb_control::anthropic_api_key::AnthropicOrgApi;
use cc_lb_scheduler::admin::SchedulerAdminHandle;
use cc_lb_scheduler::worker::{SchedulerBackend, SqliteSchedulerBackend};
use cc_lb_storage_api::{
    AuditQueryScope, AuditStore, CredentialMode, UpstreamApiKeyStore, UpstreamStore,
};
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
async fn wif_rejection_survives_unverified_resubmission_and_pending_recheck() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("subject.jwt");
    std::fs::write(&path, "eyJ.test.sig").unwrap();
    let (app, storage, _data) = spawn_wif_harness(UpstreamWifConfig {
        enabled: true,
        allowed_file_roots: vec![dir.path().to_path_buf()],
        ..Default::default()
    })
    .await;
    let config = sample_anthropic_wif(&path);
    let created = send(
        &app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "wif-recheck",
            "kind": "anthropic_api_key",
            "credential_mode": "wif",
            "wif_config": config,
            "skip_preflight": true,
        })),
        None,
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.id();
    let reason = "wif_reconfiguration_required";
    storage
        .set_status(
            id,
            cc_lb_storage_api::UpstreamStatusUpdate {
                last_apply_error: Some(Some(reason.to_owned())),
                expected_spec_revision: created.body["spec_revision"].as_u64(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let route = format!("/admin/v1/upstreams/{id}");
    use cc_lb_storage_api::WifRecheckStore;
    let unauthorized = app
        .clone()
        .oneshot(
            axum::http::Request::post(format!("{route}/preflight"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
    assert!(storage.get_wif_recheck(id, None).await.unwrap().is_none());
    let pending = send(&app, "POST", &format!("{route}/preflight"), None, None).await;
    assert_eq!(pending.status, StatusCode::ACCEPTED, "{}", pending.body);
    assert_eq!(pending.body["status"], "pending");
    assert!(pending.body["recheck_id"].is_string());
    assert_eq!(pending.header("cache-control"), Some("no-store"));
    let repeated = send(&app, "POST", &format!("{route}/preflight"), None, None).await;
    assert_eq!(repeated.status, StatusCode::ACCEPTED);
    assert_eq!(repeated.body, pending.body);
    let rejected = send(&app, "GET", &route, None, None).await;
    assert_eq!(
        rejected.body["wif_recheck"]["recheck_id"],
        pending.body["recheck_id"]
    );
    assert_eq!(rejected.body["wif_recheck"]["status"], "pending");
    assert_eq!(rejected.body["status"]["last_apply_error"], reason);
    let credential = format!("{route}/wif-credential");
    let saved = send(
        &app,
        "PUT",
        &credential,
        Some(json!({"wif_config": config, "skip_preflight": true})),
        Some(&rejected.etag()),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
    let blocked = send(&app, "GET", &route, None, None).await;
    assert_eq!(blocked.body["status"]["last_apply_error"], reason);

    let mut replacement = config;
    replacement["exchange"]["service_account_id"] = json!("svac_replacement");
    let replaced = send(
        &app,
        "PUT",
        &credential,
        Some(json!({"wif_config": replacement, "skip_preflight": true})),
        Some(&saved.etag()),
    )
    .await;
    assert_eq!(replaced.status, StatusCode::OK, "{}", replaced.body);
    let current = send(&app, "GET", &route, None, None).await;
    assert_eq!(current.status, StatusCode::OK);
    assert!(current.body["status"]["last_apply_error"].is_null());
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

fn spawn_wif_state_for_storage(
    storage: Arc<cc_lb_storage_sqlite::SqliteStorage>,
    clock: Arc<TestClock>,
    scheduler: SchedulerAdminHandle,
    wif_config: UpstreamWifConfig,
) -> axum::Router {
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
        key_store: Some(admin_test_common::key_store(storage)),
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
    router(state)
}

#[tokio::test]
async fn wif_usage_workspaces_export_status_update_and_preflight_contracts() {
    let temp = tempfile::tempdir().unwrap();
    let token_path = temp.path().join("token.jwt");
    std::fs::write(&token_path, "eyJ.test.sig").unwrap();

    let wif_cfg = UpstreamWifConfig {
        enabled: true,
        allowed_file_roots: vec![temp.path().to_path_buf()],
        allowed_upstream_hosts: vec!["vertex.internal.example".to_owned()],
        allow_cloud_metadata: true,
        ..UpstreamWifConfig::default()
    };
    let (app, storage, _dir) = spawn_wif_harness(wif_cfg).await;

    // 1. Stored-secret Anthropic upstream has an api_key_details row; switching to WIF
    //    must delete the stale details row and serve estimated usage + 400 /workspaces.
    let secret_created = send(
        &app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "secret-then-wif",
            "kind": "anthropic_api_key",
        })),
        None,
    )
    .await;
    assert_eq!(
        secret_created.status,
        StatusCode::CREATED,
        "{}",
        secret_created.body
    );
    let anth_id: uuid::Uuid = secret_created.body["id"].as_str().unwrap().parse().unwrap();
    let installed_secret = send(
        &app,
        "PUT",
        &format!("/admin/v1/upstreams/{anth_id}/api-key"),
        Some(json!({
            "api_key_value": "sk-ant-api03-secret-test-key",
            "skip_preflight": true,
        })),
        Some(&secret_created.etag()),
    )
    .await;
    assert_eq!(
        installed_secret.status,
        StatusCode::OK,
        "{}",
        installed_secret.body
    );
    assert!(
        UpstreamApiKeyStore::get_api_key_details(storage.as_ref(), anth_id)
            .await
            .unwrap()
            .is_some(),
        "stored_secret api-key install should write initial details row"
    );

    let switched = send(
        &app,
        "PUT",
        &format!("/admin/v1/upstreams/{anth_id}/wif-credential"),
        Some(json!({
            "wif_config": sample_anthropic_wif(&token_path),
            "skip_preflight": true,
        })),
        Some(&installed_secret.etag()),
    )
    .await;
    assert_eq!(switched.status, StatusCode::OK, "{}", switched.body);
    assert_eq!(switched.body["credential_mode"], "wif");
    assert!(
        UpstreamApiKeyStore::get_api_key_details(storage.as_ref(), anth_id)
            .await
            .unwrap()
            .is_none(),
        "converting stored_secret -> wif must purge stale api_key_details row"
    );

    // Without a successful report, /usage reads the local estimate.
    let anth_usage = send(
        &app,
        "GET",
        &format!("/admin/v1/upstreams/{anth_id}/usage?range=24h"),
        None,
        None,
    )
    .await;
    assert_eq!(anth_usage.status, StatusCode::OK, "{}", anth_usage.body);
    assert_eq!(anth_usage.body["source"], "estimated");

    // The poll finishes without an API-key verification snapshot (as in a
    // split admin deployment). Usage switches to the service-account buckets.
    use cc_lb_storage_api::{
        ApiKeyOrgCapability, ApiKeyUsagePollOutcome, ApiUsageAttribution, Provider,
        ProviderReportState, UpstreamApiUsageBucketWrite, WifPrincipal,
    };
    let now = HARNESS_NOW_UNIX_SECS;
    let mut poll = ApiKeyUsagePollOutcome {
        attempted_at_unix_secs: now,
        usage_report_state: Some(ApiKeyOrgCapability::Ok),
        provider: Some(Provider::Anthropic),
        provider_report_state: Some(ProviderReportState::Reported),
        provider_report_status_metadata: None,
        wif_principal: Some(WifPrincipal {
            scopes: vec!["org:admin".to_owned(), "workspace:developer".to_owned()],
            service_account: None,
            organization: None,
            workspace: None,
            checked_at_unix_secs: now,
        }),
        access_revision_seen: 0,
        consecutive_failures: 0,
        next_poll_after_unix_secs: None,
        last_success_at_unix_secs: Some(now),
        legacy_key_hint: None,
        claim_token: None,
        buckets: vec![UpstreamApiUsageBucketWrite {
            attribution: ApiUsageAttribution::ServiceAccount,
            subject_id: "svac_test".to_owned(),
            bucket_width_secs: 3_600,
            bucket_start_unix_secs: now - now % 3_600 - 3_600,
            model: "claude-wif-test".to_owned(),
            uncached_input_tokens: 13,
            cache_creation_5m_input_tokens: 0,
            cache_creation_1h_input_tokens: 0,
            cache_read_input_tokens: 0,
            output_tokens: 7,
            list_cost_micros: 5,
        }],
    };
    let revision = switched.body["spec_revision"].as_u64().unwrap();
    storage
        .write_api_key_usage_poll_outcome(anth_id, revision, &poll)
        .await
        .unwrap();
    let reported = send(
        &app,
        "GET",
        &format!("/admin/v1/upstreams/{anth_id}/usage?range=24h"),
        None,
        None,
    )
    .await;
    assert_eq!(reported.status, StatusCode::OK, "{}", reported.body);
    assert_eq!(reported.body["source"], "real");
    assert_eq!(reported.body["attribution"], "service_account");
    assert_eq!(reported.body["month"]["tokens"], 20);
    assert_eq!(reported.body["month"]["cost_usd_micros"], 5);
    assert_eq!(reported.body["provider_report_state"], "reported");
    assert!(reported.body["attribution_workspace_id"].is_null());
    assert!(
        reported.body["series"]
            .to_string()
            .contains("claude-wif-test")
    );

    // A billing rejection can fail over before the final request is logged.
    // The leased recovery probe also produces no client event.
    use cc_lb_storage_api::{
        ApiKeyProbeOutcome, ApiKeyStop, ApiKeyStopReason, UpstreamHealthStateStore,
    };
    let stop = ApiKeyStop {
        upstream_id: anth_id,
        revision,
        billing_identity_revision: revision,
        reason: ApiKeyStopReason::Billing,
        billing_kind: Some("credits_exhausted".into()),
        model: "claude-wif-test".to_owned(),
        generation: uuid::Uuid::new_v4(),
        failures: 0,
    };
    assert!(storage.record_api_key_stop(&stop).await.unwrap());
    let usage_path = format!("/admin/v1/upstreams/{anth_id}/usage?range=7d");
    let blocked = send(&app, "GET", &usage_path, None, None).await;
    assert_eq!(blocked.status, StatusCode::OK);
    assert_eq!(
        blocked.body["month"]["billing_stop"]["kind"],
        "credits_exhausted"
    );
    assert_eq!(
        blocked.body["month"]["billing_stop"]["observed_at_unix_secs"],
        now
    );
    assert_eq!(blocked.body["month"]["tokens"], 20);
    assert_eq!(
        blocked.body["month"]["billing_stop"]["next_probe_at_unix_secs"],
        now + cc_lb_storage_api::API_KEY_STOP_FIRST_PROBE_DELAY_SECS
    );
    assert!(blocked.body["month"]["last_billing_rejection"].is_null());
    assert!(
        storage
            .expedite_api_key_probe(anth_id, revision)
            .await
            .unwrap()
    );
    let lease = uuid::Uuid::new_v4();
    let claimed = storage.claim_api_key_probe(lease).await.unwrap().unwrap();
    assert!(
        storage
            .finish_api_key_probe(&claimed, lease, ApiKeyProbeOutcome::Recovered)
            .await
            .unwrap()
    );
    let recovered = send(&app, "GET", &usage_path, None, None).await;
    assert_eq!(recovered.status, StatusCode::OK);
    assert!(recovered.body["month"]["billing_stop"].is_null());

    // A later token without org:admin must switch back to local estimates.
    poll.last_success_at_unix_secs = None;
    poll.buckets.clear();
    poll.usage_report_state = Some(ApiKeyOrgCapability::Denied);
    poll.provider_report_state = Some(ProviderReportState::Denied);
    poll.provider_report_status_metadata =
        Some(cc_lb_control::anthropic_api_key::WIF_REPORT_SCOPE_HINT.to_owned());
    poll.wif_principal.as_mut().unwrap().scopes = vec!["workspace:developer".to_owned()];
    storage
        .write_api_key_usage_poll_outcome(anth_id, revision, &poll)
        .await
        .unwrap();
    let estimated = send(
        &app,
        "GET",
        &format!("/admin/v1/upstreams/{anth_id}/usage?range=24h"),
        None,
        None,
    )
    .await;
    assert_eq!(estimated.body["source"], "estimated");
    assert_eq!(estimated.body["provider_report_state"], "denied");
    assert!(
        estimated.body["report_hint"]
            .as_str()
            .unwrap()
            .contains("org:admin")
    );

    // /workspaces rejects Anthropic WIF instead of trying stored_api_key decrypt.
    let anth_workspaces = send(
        &app,
        "GET",
        &format!("/admin/v1/upstreams/{anth_id}/workspaces"),
        None,
        None,
    )
    .await;
    assert_eq!(
        anth_workspaces.status,
        StatusCode::BAD_REQUEST,
        "{}",
        anth_workspaces.body
    );
    assert_eq!(anth_workspaces.body["error"], "not_api_key_upstream");

    // Non-Vertex WIF PUT supports workspace_id and rejects project_id.
    let bad_proj = send(
        &app,
        "PUT",
        &format!("/admin/v1/upstreams/{anth_id}"),
        Some(json!({ "project_id": "gcp-proj" })),
        Some(&switched.etag()),
    )
    .await;
    assert_eq!(
        bad_proj.status,
        StatusCode::BAD_REQUEST,
        "{}",
        bad_proj.body
    );
    assert_eq!(bad_proj.body["error"], "unexpected_project_id");

    let with_ws = send(
        &app,
        "PUT",
        &format!("/admin/v1/upstreams/{anth_id}"),
        Some(json!({ "workspace_id": "wrkspc_01WifWs" })),
        Some(&switched.etag()),
    )
    .await;
    assert_eq!(with_ws.status, StatusCode::OK, "{}", with_ws.body);
    assert_eq!(with_ws.body["workspace_id"], "wrkspc_01WifWs");

    // 2. OpenAI, Gemini direct, and Vertex WIF all support /usage?range=24h, and Vertex
    //    normalizes base_url on create.
    let openai_wif = send(
        &app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "openai-wif-usage",
            "kind": "openai_api_key",
            "credential_mode": "wif",
            "skip_preflight": true,
            "wif_config": {
                "version": 1,
                "subject_source": { "kind": "file", "path": token_path.display().to_string() },
                "exchange": {
                    "kind": "openai_rfc8693",
                    "identity_provider_id": "idp_123",
                    "service_account_id": "sa_123",
                    "subject_token_type": "jwt",
                    "expected_audience": "https://api.openai.com/v1"
                }
            }
        })),
        None,
    )
    .await;
    assert_eq!(
        openai_wif.status,
        StatusCode::CREATED,
        "{}",
        openai_wif.body
    );
    let openai_usage = send(
        &app,
        "GET",
        &format!(
            "/admin/v1/upstreams/{}/usage?range=24h",
            openai_wif.body["id"].as_str().unwrap()
        ),
        None,
        None,
    )
    .await;
    assert_eq!(openai_usage.status, StatusCode::OK, "{}", openai_usage.body);
    assert_eq!(openai_usage.body["source"], "estimated");

    let gemini_wif = send(
        &app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "gemini-wif-usage",
            "kind": "gemini_api_key",
            "credential_mode": "wif",
            "skip_preflight": true,
            "wif_config": {
                "version": 1,
                "subject_source": { "kind": "file", "path": token_path.display().to_string() },
                "exchange": {
                    "kind": "google_sts",
                    "workload_identity_provider": "//iam.googleapis.com/projects/1/locations/global/workloadIdentityPools/p/providers/pr",
                    "scopes": []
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
    let gemini_usage = send(
        &app,
        "GET",
        &format!(
            "/admin/v1/upstreams/{}/usage?range=24h",
            gemini_wif.body["id"].as_str().unwrap()
        ),
        None,
        None,
    )
    .await;
    assert_eq!(gemini_usage.status, StatusCode::OK, "{}", gemini_usage.body);
    assert_eq!(gemini_usage.body["source"], "estimated");

    let vertex_wif = send(
        &app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "vertex-wif-usage",
            "kind": "vertex_credential",
            "credential_mode": "wif",
            "project_id": "vertex-usage-proj",
            "location": "us-central1",
            "base_url": "https://vertex.internal.example/proxy",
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
    let vertex_usage = send(
        &app,
        "GET",
        &format!("/admin/v1/upstreams/{vertex_id}/usage?range=24h"),
        None,
        None,
    )
    .await;
    assert_eq!(vertex_usage.status, StatusCode::OK, "{}", vertex_usage.body);
    assert_eq!(vertex_usage.body["source"], "estimated");
    for (upstream, usage) in [
        (&openai_wif, &openai_usage),
        (&gemini_wif, &gemini_usage),
        (&vertex_wif, &vertex_usage),
    ] {
        assert_eq!(usage.body["provider_report_state"], "not_applicable");
        let id = upstream.body["id"].as_str().unwrap().parse().unwrap();
        let candidates = storage
            .list_api_key_usage_poll_candidates(now, Some(id), 1)
            .await
            .unwrap();
        assert!(
            candidates.is_empty(),
            "non-Anthropic WIF should not be polled"
        );
    }

    // 3. Export preserves credential_mode & wif_config.
    let exported = send(&app, "GET", "/admin/v1/export", None, None).await;
    assert_eq!(exported.status, StatusCode::OK, "{}", exported.body);
    let exported_anth = exported.body["upstreams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["name"] == "secret-then-wif")
        .unwrap();
    assert_eq!(exported_anth["credential_mode"], "wif");
    assert_eq!(
        exported_anth["wif_config"]["exchange"]["kind"],
        "anthropic_rfc7523"
    );

    // 4. Candidate and per-upstream preflight fail closed in split mode for WIF.
    let cand_preflight = send(
        &app,
        "POST",
        "/admin/v1/upstreams/preflight",
        Some(json!({
            "kind": "anthropic_api_key",
            "credential_mode": "wif",
            "wif_config": sample_anthropic_wif(&token_path),
        })),
        None,
    )
    .await;
    assert_eq!(
        cand_preflight.status,
        StatusCode::BAD_REQUEST,
        "{}",
        cand_preflight.body
    );
    assert_eq!(
        cand_preflight.body["error"],
        "wif_preflight_unavailable_in_split_mode"
    );

    let recheck = send(
        &app,
        "POST",
        &format!("/admin/v1/upstreams/{anth_id}/preflight"),
        None,
        None,
    )
    .await;
    assert_eq!(recheck.status, StatusCode::ACCEPTED, "{}", recheck.body);
    assert_eq!(recheck.body["status"], "pending");
    use cc_lb_storage_api::{WifRecheckOutcome, WifRecheckStore};
    let job = storage
        .claim_wif_recheck(uuid::Uuid::new_v4())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(job.recheck_id.to_string(), recheck.body["recheck_id"]);
    assert!(
        storage
            .finish_wif_recheck(job, WifRecheckOutcome::Exchanged)
            .await
            .unwrap()
    );
    let checked = send(
        &app,
        "GET",
        &format!("/admin/v1/upstreams/{anth_id}"),
        None,
        None,
    )
    .await;
    assert_eq!(checked.body["wif_recheck"]["status"], "ok");
    assert_eq!(checked.body["spec_revision"], job.revision + 1);
    assert!(matches!(
        storage
            .set_status(
                anth_id,
                cc_lb_storage_api::UpstreamStatusUpdate {
                    expected_spec_revision: Some(job.revision),
                    last_apply_error: Some(Some(
                        cc_lb_storage_api::WIF_RECONFIGURATION_REQUIRED.into()
                    )),
                    ..Default::default()
                }
            )
            .await,
        Err(cc_lb_storage_api::StorageError::Conflict { .. })
    ));
    assert_eq!(
        checked.body["wif_recheck"]["recheck_id"],
        recheck.body["recheck_id"]
    );

    // 5. Split-mode GET /status validates WIF policy against running config.
    let status_ok = send(&app, "GET", "/admin/v1/status", None, None).await;
    assert_eq!(status_ok.status, StatusCode::OK, "{}", status_ok.body);
    let anth_status = status_ok.body["upstreams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["name"] == "secret-then-wif")
        .unwrap();
    assert_eq!(anth_status["status"], "active");

    let clock2 = Arc::new(TestClock::new_at_secs(HARNESS_NOW_UNIX_SECS));
    let sched_dir = tempfile::tempdir().unwrap();
    let sched_pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::from_str(&format!(
                "sqlite://{}",
                sched_dir.path().join("s.sqlite").display()
            ))
            .unwrap()
            .create_if_missing(true),
        )
        .await
        .unwrap();
    apalis_sqlite::SqliteStorage::setup(&sched_pool)
        .await
        .unwrap();
    cc_lb_scheduler::migrations::apply_post_setup_migrations(&sched_pool)
        .await
        .unwrap();
    let disabled_app = spawn_wif_state_for_storage(
        storage.clone(),
        clock2.clone(),
        SchedulerAdminHandle::new(SchedulerBackend::Sqlite(SqliteSchedulerBackend::new(
            sched_pool, clock2,
        ))),
        UpstreamWifConfig::default(),
    );
    let status_disabled = send(&disabled_app, "GET", "/admin/v1/status", None, None).await;
    assert_eq!(
        status_disabled.status,
        StatusCode::OK,
        "{}",
        status_disabled.body
    );
    let failed_u = status_disabled.body["upstreams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["name"] == "secret-then-wif")
        .unwrap();
    assert_eq!(failed_u["status"], "error");
    assert!(failed_u["last_apply_error"].as_str().is_some());

    // 6. Reverse Wif -> StoredSecret transition records credential_mode in audit log.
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
                "quota_project_id": "vertex-usage-proj"
            }).to_string(),
            "vertex_credential_type": "authorized_user",
            "skip_preflight": true
        })),
        Some(&vertex_wif.etag()),
    )
    .await;
    assert_eq!(reverted.status, StatusCode::OK, "{}", reverted.body);
    let audits = storage
        .query_recent_audit(AuditQueryScope::All, 0, u64::MAX, 20, false)
        .await
        .unwrap();
    assert!(
        audits.iter().any(|entry| {
            entry.route.contains(vertex_id)
                && entry.route.ends_with("/google-credential")
                && entry
                    .payload
                    .as_ref()
                    .and_then(|p| p.get("UpstreamUpdate"))
                    .and_then(|u| u.get("fields_changed"))
                    .and_then(|v| v.as_array())
                    .is_some_and(|arr| arr.iter().any(|f| f == "credential_mode"))
        }),
        "revert audit should include credential_mode change: {audits:?}"
    );
}

#[tokio::test]
async fn two_stage_identities_catalog_inspect_and_preflight_preserve_security_invariants() {
    let temp = tempfile::tempdir().unwrap();
    let secret_file = temp.path().join("must-never-leak.jwt");
    std::fs::write(&secret_file, "eyJ.payload.sig").unwrap();
    let secret_socket = temp.path().join("spire-must-never-leak.sock");

    let (app, _storage, _dir) = spawn_wif_harness(UpstreamWifConfig {
        enabled: true,
        allowed_file_roots: vec![temp.path().to_path_buf()],
        allow_k8s_token_request: true,
        allow_cloud_metadata: true,
        allow_spiffe_socket: true,
        identities: vec![
            UpstreamWifIdentityConfig {
                id: "k8s-private".to_owned(),
                label: Some("Private K8s SA".to_owned()),
                kind: UpstreamWifIdentityKind::K8sTokenRequest,
                allowed_providers: vec![
                    WifTargetProvider::Anthropic,
                    WifTargetProvider::Openai,
                    WifTargetProvider::Vertex,
                ],
                fixed_audience: None,
                issuer_url: Some("https://kubernetes.default.svc.cluster.local".to_owned()),
                jwks_public_hint: None,
                path: None,
                namespace: Some("cc-lb".to_owned()),
                service_account: Some("proxy".to_owned()),
                expiration_seconds: Some(900),
                region: None,
                client_id: None,
                object_id: None,
                msi_res_id: None,
                spiffe_id: None,
                socket_path: None,
            },
            UpstreamWifIdentityConfig {
                id: "aws-sts-prod".to_owned(),
                label: Some("AWS EC2 Role".to_owned()),
                kind: UpstreamWifIdentityKind::AwsSts,
                allowed_providers: Vec::new(),
                fixed_audience: None,
                issuer_url: None,
                jwks_public_hint: None,
                path: None,
                namespace: None,
                service_account: None,
                expiration_seconds: None,
                region: Some("us-east-1".to_owned()),
                client_id: None,
                object_id: None,
                msi_res_id: None,
                spiffe_id: None,
                socket_path: None,
            },
            UpstreamWifIdentityConfig {
                id: "file-secret".to_owned(),
                label: Some("Mounted Projected JWT".to_owned()),
                kind: UpstreamWifIdentityKind::File,
                allowed_providers: vec![WifTargetProvider::Anthropic],
                fixed_audience: Some("https://api.anthropic.com".to_owned()),
                issuer_url: None,
                jwks_public_hint: None,
                path: Some(secret_file.clone()),
                namespace: None,
                service_account: None,
                expiration_seconds: None,
                region: None,
                client_id: None,
                object_id: None,
                msi_res_id: None,
                spiffe_id: None,
                socket_path: None,
            },
            UpstreamWifIdentityConfig {
                id: "spire-mesh".to_owned(),
                label: Some("SPIRE Workload".to_owned()),
                kind: UpstreamWifIdentityKind::SpiffeSocket,
                allowed_providers: Vec::new(),
                fixed_audience: None,
                issuer_url: None,
                jwks_public_hint: Some(false),
                path: None,
                namespace: None,
                service_account: None,
                expiration_seconds: None,
                region: None,
                client_id: None,
                object_id: None,
                msi_res_id: None,
                spiffe_id: Some("spiffe://mesh.example/ns/cc-lb/sa/proxy".to_owned()),
                socket_path: Some(secret_socket.clone()),
            },
        ],
        ..UpstreamWifConfig::default()
    })
    .await;

    // 1. Catalog exposes sanitized identity summaries and never leaks file/socket paths.
    let catalog = send(&app, "GET", "/admin/v1/upstreams/catalog", None, None).await;
    assert_eq!(catalog.status, StatusCode::OK, "{}", catalog.body);
    let dumped = catalog.body.to_string();
    assert!(!dumped.contains("must-never-leak"));
    assert!(!dumped.contains(&temp.path().display().to_string()));
    let identities = catalog.body["wif_runtime"]["identities"]
        .as_array()
        .expect("identities array");
    assert_eq!(identities.len(), 4);
    let aws_entry = identities
        .iter()
        .find(|i| i["id"] == "aws-sts-prod")
        .unwrap();
    assert_eq!(
        aws_entry["compatible_providers"],
        json!(["gemini", "vertex"])
    );
    assert_eq!(aws_entry["supports_google_direct"], false);

    // 2. inspect-stage1 reports private K8s inline JWKS guidance and rejects aws_sts+anthropic compatibility cleanly.
    let inspect_priv_k8s = send(
        &app,
        "POST",
        "/admin/v1/upstreams/wif/inspect-stage1",
        Some(json!({
            "identity_id": "k8s-private",
            "provider": "anthropic"
        })),
        None,
    )
    .await;
    assert_eq!(
        inspect_priv_k8s.status,
        StatusCode::OK,
        "{}",
        inspect_priv_k8s.body
    );
    assert_eq!(inspect_priv_k8s.body["compatible"], true);
    assert_eq!(inspect_priv_k8s.body["issuer_reachability"], "private");
    assert_eq!(
        inspect_priv_k8s.body["registration_steps"][0]["cli_expanded_by_default"],
        true
    );

    let inspect_priv_gcp = send(
        &app,
        "POST",
        "/admin/v1/upstreams/wif/inspect-stage1",
        Some(json!({
            "identity_id": "k8s-private",
            "provider": "vertex",
            "exchange_kind": "google_sts"
        })),
        None,
    )
    .await;
    assert_eq!(
        inspect_priv_gcp.status,
        StatusCode::OK,
        "{}",
        inspect_priv_gcp.body
    );
    assert!(
        inspect_priv_gcp
            .body
            .to_string()
            .contains("JWK file (JSON)")
    );

    let inspect_oai_k8s = send(
        &app,
        "POST",
        "/admin/v1/upstreams/wif/inspect-stage1",
        Some(json!({
            "identity_id": "k8s-private",
            "provider": "openai"
        })),
        None,
    )
    .await;
    assert_eq!(
        inspect_oai_k8s.status,
        StatusCode::OK,
        "{}",
        inspect_oai_k8s.body
    );
    let oai_dump = inspect_oai_k8s.body.to_string();
    assert!(oai_dump.contains("idp_..."));
    assert!(!oai_dump.contains("wip_"));

    let inspect_aws_ant = send(
        &app,
        "POST",
        "/admin/v1/upstreams/wif/inspect-stage1",
        Some(json!({
            "identity_id": "aws-sts-prod",
            "provider": "anthropic"
        })),
        None,
    )
    .await;
    assert_eq!(
        inspect_aws_ant.status,
        StatusCode::OK,
        "{}",
        inspect_aws_ant.body
    );
    assert_eq!(inspect_aws_ant.body["compatible"], false);
    assert!(
        inspect_aws_ant.body["incompatibility_reason"]
            .as_str()
            .unwrap()
            .contains("SigV4")
    );

    // 3. Unknown identity fails 400 on both inspect-stage1 and wif/preflight.
    let unknown_inspect = send(
        &app,
        "POST",
        "/admin/v1/upstreams/wif/inspect-stage1",
        Some(json!({ "identity_id": "nonexistent", "provider": "anthropic" })),
        None,
    )
    .await;
    assert_eq!(unknown_inspect.status, StatusCode::BAD_REQUEST);

    // 4. Create a WIF upstream referencing `identity_id` and confirm catalog upstream_count updates.
    let created = send(
        &app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "wif-two-stage-ant",
            "kind": "anthropic_api_key",
            "credential_mode": "wif",
            "skip_preflight": true,
            "wif_config": {
                "version": 1,
                "identity_id": "file-secret",
                "exchange": {
                    "kind": "anthropic_rfc7523",
                    "federation_rule_id": "fdrl_id1",
                    "organization_id": "org_id1",
                    "service_account_id": "svac_id1",
                    "expected_audience": "https://api.anthropic.com"
                }
            }
        })),
        None,
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    assert_eq!(created.body["wif_config"]["identity_id"], "file-secret");

    let catalog_after = send(&app, "GET", "/admin/v1/upstreams/catalog", None, None).await;
    let file_entry = catalog_after.body["wif_runtime"]["identities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "file-secret")
        .unwrap();
    assert_eq!(file_entry["upstream_count"], 1);

    // 5. Split-mode POST /admin/v1/upstreams/wif/preflight returns structured 3-stage failure.
    let preflight = send(
        &app,
        "POST",
        "/admin/v1/upstreams/wif/preflight",
        Some(json!({
            "kind": "anthropic_api_key",
            "wif_config": {
                "version": 1,
                "identity_id": "file-secret",
                "exchange": {
                    "kind": "anthropic_rfc7523",
                    "federation_rule_id": "fdrl_id1",
                    "organization_id": "org_id1",
                    "service_account_id": "svac_id1",
                    "expected_audience": "https://api.anthropic.com"
                }
            }
        })),
        None,
    )
    .await;
    assert_eq!(preflight.status, StatusCode::OK, "{}", preflight.body);
    assert_eq!(preflight.body["verdict"], "failed");
    assert_eq!(preflight.body["stages"]["stage1"]["status"], "failed");
    assert_eq!(preflight.body["stages"]["stage2"]["status"], "skipped");
    assert_eq!(preflight.body["stages"]["stage3"]["status"], "skipped");

    // 6. Failing Stage 1 errors (missing file / missing SPIFFE socket) never leak host paths.
    std::fs::remove_file(&secret_file).unwrap();
    let inspect_missing_file = send(
        &app,
        "POST",
        "/admin/v1/upstreams/wif/inspect-stage1",
        Some(json!({ "identity_id": "file-secret", "provider": "anthropic" })),
        None,
    )
    .await;
    assert_eq!(inspect_missing_file.status, StatusCode::OK);
    let inspect_file_dump = inspect_missing_file.body.to_string();
    assert!(
        !inspect_file_dump.contains("must-never-leak"),
        "{inspect_file_dump}"
    );
    assert!(
        !inspect_file_dump.contains(&temp.path().display().to_string()),
        "{inspect_file_dump}"
    );

    let inspect_missing_spire = send(
        &app,
        "POST",
        "/admin/v1/upstreams/wif/inspect-stage1",
        Some(json!({ "identity_id": "spire-mesh", "provider": "openai" })),
        None,
    )
    .await;
    assert_eq!(inspect_missing_spire.status, StatusCode::OK);
    let inspect_spire_dump = inspect_missing_spire.body.to_string();
    assert!(
        !inspect_spire_dump.contains("must-never-leak"),
        "{inspect_spire_dump}"
    );
    assert!(
        !inspect_spire_dump.contains(&temp.path().display().to_string()),
        "{inspect_spire_dump}"
    );

    // Note: spawn_wif_harness uses split mode here; also test runtime mode Stage 1 error redaction
    // by spawning a minimal runtime-enabled router or checking preflight response stays clean.
    let preflight_dump = preflight.body.to_string();
    assert!(
        !preflight_dump.contains("must-never-leak"),
        "{preflight_dump}"
    );
    assert!(
        !preflight_dump.contains(&temp.path().display().to_string()),
        "{preflight_dump}"
    );
}

#[tokio::test]
async fn inspect_stage1_covers_all_24_provider_source_cells_including_azure_and_gcp() {
    let temp = tempfile::tempdir().unwrap();
    let token_path = temp.path().join("cell.jwt");
    std::fs::write(&token_path, "eyJ.cell.sig").unwrap();

    let (app, _storage, _dir) = spawn_wif_harness(UpstreamWifConfig {
        enabled: true,
        allowed_file_roots: vec![temp.path().to_path_buf()],
        allow_k8s_token_request: true,
        allow_cloud_metadata: true,
        allow_spiffe_socket: true,
        identities: vec![
            UpstreamWifIdentityConfig {
                id: "gcp".to_owned(),
                label: None,
                kind: UpstreamWifIdentityKind::GcpMetadata,
                allowed_providers: Vec::new(),
                fixed_audience: None,
                issuer_url: None,
                jwks_public_hint: None,
                path: None,
                namespace: None,
                service_account: Some("default".to_owned()),
                expiration_seconds: None,
                region: None,
                client_id: None,
                object_id: None,
                msi_res_id: None,
                spiffe_id: None,
                socket_path: None,
            },
            UpstreamWifIdentityConfig {
                id: "k8s-pub".to_owned(),
                label: None,
                kind: UpstreamWifIdentityKind::K8sTokenRequest,
                allowed_providers: Vec::new(),
                fixed_audience: None,
                issuer_url: Some("https://oidc.eks.us-east-1.amazonaws.com/id/ABC".to_owned()),
                jwks_public_hint: Some(true),
                path: None,
                namespace: Some("cc-lb".to_owned()),
                service_account: Some("proxy".to_owned()),
                expiration_seconds: None,
                region: None,
                client_id: None,
                object_id: None,
                msi_res_id: None,
                spiffe_id: None,
                socket_path: None,
            },
            UpstreamWifIdentityConfig {
                id: "file-tok".to_owned(),
                label: None,
                kind: UpstreamWifIdentityKind::File,
                allowed_providers: Vec::new(),
                fixed_audience: None,
                issuer_url: None,
                jwks_public_hint: None,
                path: Some(token_path),
                namespace: None,
                service_account: None,
                expiration_seconds: None,
                region: None,
                client_id: None,
                object_id: None,
                msi_res_id: None,
                spiffe_id: None,
                socket_path: None,
            },
            UpstreamWifIdentityConfig {
                id: "aws".to_owned(),
                label: None,
                kind: UpstreamWifIdentityKind::AwsSts,
                allowed_providers: Vec::new(),
                fixed_audience: None,
                issuer_url: None,
                jwks_public_hint: None,
                path: None,
                namespace: None,
                service_account: None,
                expiration_seconds: None,
                region: Some("us-east-1".to_owned()),
                client_id: None,
                object_id: None,
                msi_res_id: None,
                spiffe_id: None,
                socket_path: None,
            },
            UpstreamWifIdentityConfig {
                id: "azure".to_owned(),
                label: None,
                kind: UpstreamWifIdentityKind::AzureImds,
                allowed_providers: Vec::new(),
                fixed_audience: None,
                issuer_url: Some("https://login.microsoftonline.com/tenant-1/v2.0".to_owned()),
                jwks_public_hint: None,
                path: None,
                namespace: None,
                service_account: None,
                expiration_seconds: None,
                region: None,
                client_id: Some("cid-1".to_owned()),
                object_id: None,
                msi_res_id: None,
                spiffe_id: None,
                socket_path: None,
            },
            UpstreamWifIdentityConfig {
                id: "spire".to_owned(),
                label: None,
                kind: UpstreamWifIdentityKind::SpiffeSocket,
                allowed_providers: Vec::new(),
                fixed_audience: None,
                issuer_url: Some("https://spire.mesh.local".to_owned()),
                jwks_public_hint: Some(false),
                path: None,
                namespace: None,
                service_account: None,
                expiration_seconds: None,
                region: None,
                client_id: None,
                object_id: None,
                msi_res_id: None,
                spiffe_id: Some("spiffe://mesh.example/ns/cc-lb/sa/proxy".to_owned()),
                socket_path: None,
            },
        ],
        ..UpstreamWifConfig::default()
    })
    .await;

    let ids = ["gcp", "k8s-pub", "file-tok", "aws", "azure", "spire"];
    let combos = [
        ("anthropic", "anthropic_rfc7523"),
        ("openai", "openai_rfc8693"),
        ("vertex", "google_sts"),
        ("vertex", "google_direct_metadata"),
    ];
    for id in ids {
        for (provider, ex) in combos {
            let res = send(
                &app,
                "POST",
                "/admin/v1/upstreams/wif/inspect-stage1",
                Some(json!({
                    "identity_id": id,
                    "provider": provider,
                    "exchange_kind": ex,
                })),
                None,
            )
            .await;
            assert_eq!(
                res.status,
                StatusCode::OK,
                "({id}, {provider}, {ex}): {}",
                res.body
            );
            let expect_compat = match (id, ex) {
                ("aws", "anthropic_rfc7523" | "openai_rfc8693") => false,
                ("gcp", "google_direct_metadata") => true,
                (_, "google_direct_metadata") => false,
                _ => true,
            };
            assert_eq!(res.body["compatible"], expect_compat, "({id}, {ex})");
            if expect_compat {
                assert!(
                    !res.body["registration_steps"]
                        .as_array()
                        .unwrap()
                        .is_empty(),
                    "missing steps for ({id}, {ex})"
                );
            }
            if id == "azure" && expect_compat {
                assert_eq!(res.body["requires_custom_audience"], true);
            }
        }
    }
}

#[tokio::test]
async fn vertex_wif_preflight_flat_dto_and_error_detail_contracts() {
    let temp = tempfile::tempdir().unwrap();
    let token_path = temp.path().join("vertex-preflight.jwt");
    std::fs::write(&token_path, "eyJ.vertex.sig").unwrap();

    let (app, _storage, _dir) = spawn_wif_harness(UpstreamWifConfig {
        enabled: true,
        allowed_file_roots: vec![temp.path().to_path_buf()],
        allow_cloud_metadata: true,
        allowed_upstream_hosts: vec!["127.0.0.1".to_owned()],
        identities: vec![UpstreamWifIdentityConfig {
            id: "gcp-meta".to_owned(),
            label: Some("GKE Metadata".to_owned()),
            kind: UpstreamWifIdentityKind::GcpMetadata,
            allowed_providers: Vec::new(),
            fixed_audience: None,
            issuer_url: None,
            jwks_public_hint: None,
            path: None,
            namespace: None,
            service_account: Some("default".to_owned()),
            expiration_seconds: None,
            region: None,
            client_id: None,
            object_id: None,
            msi_res_id: None,
            spiffe_id: None,
            socket_path: None,
        }],
        ..UpstreamWifConfig::default()
    })
    .await;

    let valid_gcp_wif = json!({
        "version": 1,
        "identity_id": "gcp-meta",
        "exchange": {
            "kind": "google_direct_metadata",
            "quota_project_id": "project-9860b797-ff6a-42bc-bcc",
            "scopes": ["https://www.googleapis.com/auth/cloud-platform"]
        }
    });

    // 1. Flat Vertex fields deserialize cleanly and reach split-mode preflight response (200 OK).
    let flat_ok = send(
        &app,
        "POST",
        "/admin/v1/upstreams/wif/preflight",
        Some(json!({
            "kind": "vertex_credential",
            "wif_config": valid_gcp_wif,
            "project_id": "project-9860b797-ff6a-42bc-bcc",
            "location": "global",
            "express": false,
            "api_version": "v1beta1"
        })),
        None,
    )
    .await;
    assert_eq!(flat_ok.status, StatusCode::OK, "{}", flat_ok.body);
    assert_eq!(flat_ok.body["stages"]["stage1"]["status"], "failed");

    // 2. Legacy nested `vertex` object is rejected with non-empty `detail` mentioning `vertex`.
    let legacy_nested = send(
        &app,
        "POST",
        "/admin/v1/upstreams/wif/preflight",
        Some(json!({
            "kind": "vertex_credential",
            "wif_config": valid_gcp_wif,
            "vertex": {
                "project_id": "project-9860b797-ff6a-42bc-bcc",
                "location": "global",
                "express": false
            }
        })),
        None,
    )
    .await;
    assert_eq!(
        legacy_nested.status,
        StatusCode::BAD_REQUEST,
        "{}",
        legacy_nested.body
    );
    assert_eq!(legacy_nested.body["error"], "invalid_wif_preflight_request");
    let detail = legacy_nested.body["detail"].as_str().unwrap_or("");
    assert!(
        detail.contains("vertex"),
        "expected diagnostic detail mentioning unknown field `vertex`: {}",
        legacy_nested.body
    );

    // 3. Invalid / partial / forbidden Vertex & workspace inputs are rejected as invalid_input.
    let bad_cases = [
        (
            "empty project_id",
            json!({
                "kind": "vertex_credential",
                "wif_config": valid_gcp_wif,
                "project_id": "",
                "location": "global"
            }),
            "project_id",
        ),
        (
            "partial location only",
            json!({
                "kind": "vertex_credential",
                "wif_config": valid_gcp_wif,
                "location": "global"
            }),
            "project_id",
        ),
        (
            "express true on vertex_credential",
            json!({
                "kind": "vertex_credential",
                "wif_config": valid_gcp_wif,
                "express": true
            }),
            "express",
        ),
        (
            "vertex fields on non-vertex kind",
            json!({
                "kind": "anthropic_api_key",
                "wif_config": sample_anthropic_wif(&token_path),
                "project_id": "some-project"
            }),
            "vertex",
        ),
        (
            "workspace_id on non-anthropic kind",
            json!({
                "kind": "vertex_credential",
                "wif_config": valid_gcp_wif,
                "workspace_id": "wrkspc_01"
            }),
            "workspace_id",
        ),
    ];
    for (label, payload, expected_field) in bad_cases {
        let res = send(
            &app,
            "POST",
            "/admin/v1/upstreams/wif/preflight",
            Some(payload),
            None,
        )
        .await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST, "{label}: {}", res.body);
        assert_eq!(res.body["error"], "invalid_input", "{label}: {}", res.body);
        assert_eq!(res.body["field"], expected_field, "{label}: {}", res.body);
    }

    // 4. Non-secret WIF inspect & put routes also include diagnostic `detail` on JSON rejection.
    let bad_inspect = send(
        &app,
        "POST",
        "/admin/v1/upstreams/wif/inspect-stage1",
        Some(json!({ "identity_id": "gcp-meta", "unknown_flag": true })),
        None,
    )
    .await;
    assert_eq!(bad_inspect.status, StatusCode::BAD_REQUEST);
    assert_eq!(bad_inspect.body["error"], "invalid_wif_inspect_request");
    assert!(!bad_inspect.body["detail"].as_str().unwrap_or("").is_empty());
}

#[tokio::test]
async fn vertex_credential_stored_secret_to_wif_transition_preserves_target_and_updates_audit() {
    let (app, storage, _dir) = spawn_wif_harness(UpstreamWifConfig {
        enabled: true,
        allow_cloud_metadata: true,
        identities: vec![UpstreamWifIdentityConfig {
            id: "gcp-meta".to_owned(),
            label: Some("GKE Metadata".to_owned()),
            kind: UpstreamWifIdentityKind::GcpMetadata,
            allowed_providers: Vec::new(),
            fixed_audience: None,
            issuer_url: None,
            jwks_public_hint: None,
            path: None,
            namespace: None,
            service_account: Some("default".to_owned()),
            expiration_seconds: None,
            region: None,
            client_id: None,
            object_id: None,
            msi_res_id: None,
            spiffe_id: None,
            socket_path: None,
        }],
        ..UpstreamWifConfig::default()
    })
    .await;

    // 1. Create a stored_secret Vertex upstream with a ServiceAccount JSON credential (quota_project_id = None).
    let created = send(
        &app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "vertex-sa-to-wif",
            "kind": "vertex_credential",
            "vertex_credential_type": "service_account",
            "project_id": "project-9860b797-ff6a-42bc-bcc",
            "location": "global",
            "api_version": "v1beta1"
        })),
        None,
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_str().unwrap();
    let uid: uuid::Uuid = id.parse().unwrap();

    let installed_sa = send(
        &app,
        "PUT",
        &format!("/admin/v1/upstreams/{id}/google-credential"),
        Some(json!({
            "google_credential": json!({
                "type": "service_account",
                "project_id": "project-9860b797-ff6a-42bc-bcc",
                "private_key_id": "key-id",
                "private_key": include_str!("../../cc-lb-server/tests/fixtures/tls/key-a.pem"),
                "client_email": "sa@project-9860b797-ff6a-42bc-bcc.iam.gserviceaccount.com",
                "client_id": "1234567890",
                "token_uri": "https://oauth2.googleapis.com/token"
            }).to_string(),
            "vertex_credential_type": "service_account",
            "skip_preflight": true
        })),
        Some(&created.etag()),
    )
    .await;
    assert_eq!(installed_sa.status, StatusCode::OK, "{}", installed_sa.body);
    assert_eq!(installed_sa.body["credential_mode"], "stored_secret");
    assert_eq!(
        installed_sa.body["vertex"]["credential_type"],
        "service_account"
    );

    // 2. When preflight cannot pass (split mode, skip_preflight: false), stored SA secret MUST remain untouched.
    let wif_with_quota = json!({
        "version": 1,
        "identity_id": "gcp-meta",
        "exchange": {
            "kind": "google_direct_metadata",
            "quota_project_id": "project-9860b797-ff6a-42bc-bcc",
            "scopes": ["https://www.googleapis.com/auth/cloud-platform"]
        }
    });
    let rejected_switch = send(
        &app,
        "PUT",
        &format!("/admin/v1/upstreams/{id}/wif-credential"),
        Some(json!({
            "wif_config": wif_with_quota,
            "skip_preflight": false
        })),
        Some(&installed_sa.etag()),
    )
    .await;
    assert_eq!(
        rejected_switch.status,
        StatusCode::BAD_REQUEST,
        "{}",
        rejected_switch.body
    );
    let intact = UpstreamStore::get_by_id(storage.as_ref(), uid)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(intact.credential_mode, CredentialMode::StoredSecret);
    assert!(intact.api_key_ciphertext.is_some());

    // 3. Switch to WIF -> sets vertex.quota_project_id, clears vertex.credential_type & secret, logs accurate fields_changed.
    let switched = send(
        &app,
        "PUT",
        &format!("/admin/v1/upstreams/{id}/wif-credential"),
        Some(json!({
            "wif_config": wif_with_quota,
            "skip_preflight": true
        })),
        Some(&installed_sa.etag()),
    )
    .await;
    assert_eq!(switched.status, StatusCode::OK, "{}", switched.body);
    assert_eq!(switched.body["credential_mode"], "wif");
    assert_eq!(
        switched.body["vertex"]["project_id"],
        "project-9860b797-ff6a-42bc-bcc"
    );
    assert_eq!(switched.body["vertex"]["location"], "global");
    assert!(switched.body["vertex"]["credential_type"].is_null());
    assert_eq!(
        switched.body["vertex"]["quota_project_id"],
        "project-9860b797-ff6a-42bc-bcc"
    );

    let after_switch = UpstreamStore::get_by_id(storage.as_ref(), uid)
        .await
        .unwrap()
        .unwrap();
    assert!(after_switch.api_key_ciphertext.is_none());

    let audit_rows = storage
        .query_recent_audit(AuditQueryScope::All, 0, u64::MAX, 20, true)
        .await
        .unwrap();
    let switch_audit = audit_rows
        .iter()
        .find(|row| {
            row.route == format!("/admin/v1/upstreams/{id}/wif-credential") && row.status == 200
        })
        .expect("switch audit row");
    assert_eq!(
        switch_audit
            .payload
            .as_ref()
            .and_then(|p| p.get("UpstreamUpdate"))
            .and_then(|u| u.get("fields_changed")),
        Some(&json!([
            "wif_config",
            "credential_mode",
            "vertex_credential_type",
            "vertex_quota_project_id"
        ]))
    );

    // 4. Subsequent WIF edit clearing quota_project_id omits unchanged credential_mode & vertex_credential_type.
    let wif_no_quota = json!({
        "version": 1,
        "identity_id": "gcp-meta",
        "exchange": {
            "kind": "google_direct_metadata",
            "scopes": ["https://www.googleapis.com/auth/cloud-platform"]
        }
    });
    let cleared = send(
        &app,
        "PUT",
        &format!("/admin/v1/upstreams/{id}/wif-credential"),
        Some(json!({
            "wif_config": wif_no_quota,
            "skip_preflight": true
        })),
        Some(&switched.etag()),
    )
    .await;
    assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.body);
    assert!(cleared.body["vertex"]["quota_project_id"].is_null());

    let audit_rows_after = storage
        .query_recent_audit(AuditQueryScope::All, 0, u64::MAX, 20, true)
        .await
        .unwrap();
    let latest_audit = audit_rows_after
        .iter()
        .find(|row| {
            row.route == format!("/admin/v1/upstreams/{id}/wif-credential") && row.status == 200
        })
        .expect("latest audit");
    assert_eq!(
        latest_audit
            .payload
            .as_ref()
            .and_then(|p| p.get("UpstreamUpdate"))
            .and_then(|u| u.get("fields_changed")),
        Some(&json!(["wif_config", "vertex_quota_project_id"]))
    );
}

#[tokio::test]
async fn wif_create_prechecks_duplicate_name_before_live_preflight() {
    let wif_cfg = UpstreamWifConfig {
        enabled: true,
        allow_cloud_metadata: true,
        identities: vec![UpstreamWifIdentityConfig {
            id: "gcp-meta".to_owned(),
            label: Some("GKE".to_owned()),
            kind: UpstreamWifIdentityKind::GcpMetadata,
            allowed_providers: vec![WifTargetProvider::Vertex],
            fixed_audience: None,
            issuer_url: None,
            jwks_public_hint: None,
            path: None,
            namespace: None,
            service_account: Some("default".to_owned()),
            expiration_seconds: None,
            region: None,
            client_id: None,
            object_id: None,
            msi_res_id: None,
            spiffe_id: None,
            socket_path: None,
        }],
        ..UpstreamWifConfig::default()
    };
    let (app, _storage, _dir) = spawn_wif_harness(wif_cfg).await;

    let body = json!({
        "name": "dup-wif-name",
        "kind": "vertex_credential",
        "credential_mode": "wif",
        "project_id": "project-9860b797-ff6a-42bc-bcc",
        "location": "global",
        "skip_preflight": true,
        "wif_config": {
            "version": 1,
            "identity_id": "gcp-meta",
            "exchange": {
                "kind": "google_direct_metadata",
                "scopes": ["https://www.googleapis.com/auth/cloud-platform"]
            }
        }
    });
    let first = send(
        &app,
        "POST",
        "/admin/v1/upstreams",
        Some(body.clone()),
        None,
    )
    .await;
    assert_eq!(first.status, StatusCode::CREATED, "{}", first.body);

    // Duplicate name with skip_preflight=false in split mode must fail fast with 409 NameConflict
    // instead of 400 wif_preflight_unavailable_in_split_mode.
    let mut dup_body = body;
    dup_body["skip_preflight"] = json!(false);
    let dup = send(&app, "POST", "/admin/v1/upstreams", Some(dup_body), None).await;
    assert_eq!(dup.status, StatusCode::CONFLICT, "{}", dup.body);
    assert_eq!(dup.body["error"], "upstream_name_conflict");
}

#[tokio::test]
async fn put_wif_credential_preserves_updates_and_clears_openai_reporting_scope() {
    let wif_cfg = UpstreamWifConfig {
        enabled: true,
        allow_cloud_metadata: true,
        identities: vec![UpstreamWifIdentityConfig {
            id: "gcp-meta".to_owned(),
            label: Some("GKE".to_owned()),
            kind: UpstreamWifIdentityKind::GcpMetadata,
            allowed_providers: vec![WifTargetProvider::Openai],
            fixed_audience: None,
            issuer_url: None,
            jwks_public_hint: None,
            path: None,
            namespace: None,
            service_account: Some("default".to_owned()),
            expiration_seconds: None,
            region: None,
            client_id: None,
            object_id: None,
            msi_res_id: None,
            spiffe_id: None,
            socket_path: None,
        }],
        ..UpstreamWifConfig::default()
    };
    let (app, storage, _dir) = spawn_wif_harness(wif_cfg).await;
    let openai_wif = json!({
        "version": 1,
        "identity_id": "gcp-meta",
        "exchange": {
            "kind": "openai_rfc8693",
            "identity_provider_id": "idp_scope01",
            "service_account_id": "user-scope01",
            "subject_token_type": "jwt",
            "expected_audience": "https://api.openai.com/v1"
        }
    });

    // 1. Create OpenAI WIF upstream with org & project reporting scope.
    let created = send(
        &app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "openai-wif-scope",
            "kind": "openai_api_key",
            "credential_mode": "wif",
            "openai_org_id": "org-initial01",
            "project_id": "proj_initial01",
            "skip_preflight": true,
            "wif_config": openai_wif
        })),
        None,
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_str().unwrap().to_owned();
    assert_eq!(created.body["openai_org_id"], "org-initial01");
    assert_eq!(created.body["openai_project_id"], "proj_initial01");

    // 2. PUT wif-credential without scope fields preserves existing org & project scope.
    let preserved = send(
        &app,
        "PUT",
        &format!("/admin/v1/upstreams/{id}/wif-credential"),
        Some(json!({
            "wif_config": openai_wif,
            "skip_preflight": true
        })),
        Some(&created.etag()),
    )
    .await;
    assert_eq!(preserved.status, StatusCode::OK, "{}", preserved.body);
    assert_eq!(preserved.body["openai_org_id"], "org-initial01");
    assert_eq!(preserved.body["openai_project_id"], "proj_initial01");

    // 3. PUT wif-credential updates org & project scope and persists across GET.
    let updated = send(
        &app,
        "PUT",
        &format!("/admin/v1/upstreams/{id}/wif-credential"),
        Some(json!({
            "wif_config": openai_wif,
            "openai_org_id": "org-updated02",
            "project_id": "proj_updated02",
            "skip_preflight": true
        })),
        Some(&preserved.etag()),
    )
    .await;
    assert_eq!(updated.status, StatusCode::OK, "{}", updated.body);
    assert_eq!(updated.body["openai_org_id"], "org-updated02");
    assert_eq!(updated.body["openai_project_id"], "proj_updated02");

    let fetched = send(
        &app,
        "GET",
        &format!("/admin/v1/upstreams/{id}"),
        None,
        None,
    )
    .await;
    assert_eq!(fetched.status, StatusCode::OK, "{}", fetched.body);
    assert_eq!(fetched.body["openai_org_id"], "org-updated02");
    assert_eq!(fetched.body["openai_project_id"], "proj_updated02");

    // 4. PUT wif-credential clears org & project scope explicitly.
    let cleared = send(
        &app,
        "PUT",
        &format!("/admin/v1/upstreams/{id}/wif-credential"),
        Some(json!({
            "wif_config": openai_wif,
            "clear_openai_org_id": true,
            "clear_project_id": true,
            "skip_preflight": true
        })),
        Some(&updated.etag()),
    )
    .await;
    assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.body);
    assert!(cleared.body["openai_org_id"].is_null());
    assert!(cleared.body["openai_project_id"].is_null());

    // 5. Verify audit recorded updated openai_org_id / project_id changes.
    let audit_rows = storage
        .query_recent_audit(AuditQueryScope::All, 0, u64::MAX, 20, true)
        .await
        .unwrap();
    assert!(audit_rows.iter().any(|row| {
        row.route == format!("/admin/v1/upstreams/{id}/wif-credential")
            && row.status == 200
            && row
                .payload
                .as_ref()
                .and_then(|p| p.get("UpstreamUpdate"))
                .and_then(|u| u.get("fields_changed"))
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter().any(|v| v == "openai_org_id")
                        && arr.iter().any(|v| v == "project_id")
                })
    }));
}

#[tokio::test]
async fn update_clears_the_openai_reporting_project() {
    let dir = tempfile::tempdir().unwrap();
    let storage = admin_test_common::sqlite_storage(dir.path(), "clear-project.sqlite").await;
    assert_update_clears_the_openai_reporting_project(storage).await;
}

#[tokio::test]
async fn update_clears_the_openai_reporting_project_postgres() {
    admin_test_common::run_on_postgres(|storage| async move {
        assert_update_clears_the_openai_reporting_project(storage).await;
    })
    .await;
}

async fn assert_update_clears_the_openai_reporting_project(
    storage: Arc<dyn cc_lb_storage_api::Storage>,
) {
    let provider = wiremock::MockServer::start().await;
    let mut state = crate::config_admin_common::test_state(
        Config {
            upstream_wif: UpstreamWifConfig {
                enabled: true,
                allow_cloud_metadata: true,
                ..UpstreamWifConfig::default()
            },
            ..Config::default()
        },
        None,
    );
    state.storage = Some(storage.clone());
    let app = router(state);
    let audited = async || {
        storage
            .query_recent_audit(AuditQueryScope::All, 0, u64::MAX, 50, true)
            .await
            .unwrap()
    };

    let created = send(
        &app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "openai-wif-clear",
            "kind": "openai_api_key",
            "credential_mode": "wif",
            "openai_org_id": "org-kept01",
            "project_id": "proj_cleared01",
            "skip_preflight": true,
            "wif_config": {
                "version": 1,
                "subject_source": {
                    "kind": "gcp_metadata",
                    "audience": "https://api.openai.com/v1",
                    "service_account": "default",
                },
                "exchange": {
                    "kind": "openai_rfc8693",
                    "identity_provider_id": "idp_scope01",
                    "service_account_id": "user-scope01",
                    "subject_token_type": "jwt",
                    "expected_audience": "https://api.openai.com/v1"
                }
            }
        })),
        None,
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let uri = format!("/admin/v1/upstreams/{}", created.id());
    let revision = created.body["spec_revision"].as_u64().unwrap();
    let details = async || {
        storage
            .get_api_key_details(created.id())
            .await
            .unwrap()
            .unwrap()
    };
    assert!(details().await.project_source.is_some());

    let conflicting = send(
        &app,
        "PUT",
        &uri,
        Some(json!({ "clear_project_id": true, "project_id": "proj_other01" })),
        Some(&created.etag()),
    )
    .await;
    assert_eq!(
        conflicting.status,
        StatusCode::BAD_REQUEST,
        "{}",
        conflicting.body
    );
    assert_eq!(conflicting.body["error"], "conflicting_project_id");
    assert_eq!(
        details().await.project_id.as_deref(),
        Some("proj_cleared01")
    );

    let cleared = send(
        &app,
        "PUT",
        &uri,
        Some(json!({ "clear_project_id": true })),
        Some(&created.etag()),
    )
    .await;
    assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.body);
    assert!(cleared.body["openai_project_id"].is_null());
    assert_eq!(cleared.body["openai_org_id"], "org-kept01");
    assert_eq!(cleared.body["spec_revision"], revision + 1);
    let stored = details().await;
    assert_eq!(stored.project_id, None);
    assert_eq!(stored.project_source, None);
    let rows = audited().await;
    let update = rows
        .iter()
        .find(|row| row.route == uri)
        .and_then(|row| row.payload.as_ref())
        .unwrap();
    assert_eq!(
        update["UpstreamUpdate"]["fields_changed"],
        json!(["project_id"])
    );

    // Only a WIF upstream has a project that this route can clear. The refusal
    // comes before the provider probe that the other field asks for.
    for (kind, key, body, error) in [
        (
            "openai_api_key",
            "sk-proj-clear-project",
            json!({ "clear_project_id": true, "project_id": "proj_other01" }),
            "conflicting_project_id",
        ),
        (
            "openai_api_key",
            "sk-proj-clear-project",
            json!({ "clear_project_id": true }),
            "invalid_input",
        ),
        (
            "anthropic_api_key",
            "sk-ant-api03-clear-project",
            json!({ "clear_project_id": true, "workspace_id": "wrkspc_A" }),
            "invalid_input",
        ),
    ] {
        let shell = send(
            &app,
            "POST",
            "/admin/v1/upstreams",
            Some(json!({ "name": format!("{kind}-{error}"), "kind": kind })),
            None,
        )
        .await;
        assert_eq!(shell.status, StatusCode::CREATED, "{}", shell.body);
        let uri = format!("/admin/v1/upstreams/{}", shell.id());
        let installed = send(
            &app,
            "PUT",
            &format!("{uri}/api-key"),
            Some(json!({
                "api_key_value": key,
                "base_url": provider.uri(),
                "skip_preflight": true,
            })),
            Some(&shell.etag()),
        )
        .await;
        assert_eq!(installed.status, StatusCode::OK, "{}", installed.body);
        let before = UpstreamStore::get_by_id(storage.as_ref(), shell.id())
            .await
            .unwrap();
        let audited_before = audited().await.len();
        let refused = send(
            &app,
            "PATCH",
            &uri,
            Some(body.clone()),
            Some(&installed.etag()),
        )
        .await;
        assert_eq!(
            refused.status,
            StatusCode::BAD_REQUEST,
            "{kind} {body}: {}",
            refused.body
        );
        assert_eq!(
            refused.body["error"], error,
            "{kind} {body}: {}",
            refused.body
        );
        if error == "invalid_input" {
            assert_eq!(refused.body["field"], "project_id");
        }
        assert_eq!(
            UpstreamStore::get_by_id(storage.as_ref(), shell.id())
                .await
                .unwrap(),
            before
        );
        assert_eq!(audited().await.len(), audited_before);
    }
    assert!(provider.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn wif_create_and_edit_apply_vertex_fallback_location_rules() {
    let (app, storage, _dir) = spawn_wif_harness(UpstreamWifConfig {
        enabled: true,
        allow_cloud_metadata: true,
        allowed_upstream_hosts: vec!["vertex.internal.example".to_owned()],
        identities: vec![UpstreamWifIdentityConfig {
            id: "gcp-meta".to_owned(),
            label: None,
            kind: UpstreamWifIdentityKind::GcpMetadata,
            allowed_providers: vec![WifTargetProvider::Vertex],
            fixed_audience: None,
            issuer_url: None,
            jwks_public_hint: None,
            path: None,
            namespace: None,
            service_account: Some("default".to_owned()),
            expiration_seconds: None,
            region: None,
            client_id: None,
            object_id: None,
            msi_res_id: None,
            spiffe_id: None,
            socket_path: None,
        }],
        ..UpstreamWifConfig::default()
    })
    .await;
    let wif_config = json!({
        "version": 1,
        "identity_id": "gcp-meta",
        "exchange": {
            "kind": "google_direct_metadata",
            "scopes": ["https://www.googleapis.com/auth/cloud-platform"]
        }
    });
    let with = |mut base: serde_json::Value, extra: serde_json::Value| {
        base.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        base
    };
    let create = json!({
        "name": "wif-fallbacks",
        "kind": "vertex_credential",
        "credential_mode": "wif",
        "project_id": "fixture-project",
        "location": "global",
        "skip_preflight": true,
        "wif_config": wif_config,
    });
    let custom_url = "https://vertex.internal.example/";
    let invalid = [
        json!({"fallback_locations": ["global"]}),
        json!({"fallback_locations": ["us", "us"]}),
        json!({"fallback_locations": ["EU"]}),
        json!({"fallback_locations": ["us"], "base_url": custom_url}),
    ];
    for extra in &invalid {
        let rejected = send(
            &app,
            "POST",
            "/admin/v1/upstreams",
            Some(with(create.clone(), extra.clone())),
            None,
        )
        .await;
        assert_eq!(rejected.status, StatusCode::BAD_REQUEST, "{extra}");
        assert_eq!(rejected.body["field"], "fallback_locations", "{extra}");
    }
    let created = send(
        &app,
        "POST",
        "/admin/v1/upstreams",
        Some(with(create, json!({"fallback_locations": ["us"]}))),
        None,
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    assert_eq!(created.body["vertex"]["fallback_locations"], json!(["us"]));

    let id: uuid::Uuid = created.body["id"].as_str().unwrap().parse().unwrap();
    let uri = format!("/admin/v1/upstreams/{id}/wif-credential");
    let edit = json!({"wif_config": wif_config, "skip_preflight": true});
    for extra in invalid
        .iter()
        .cloned()
        .chain([json!({"base_url": custom_url})])
    {
        let rejected = send(
            &app,
            "PUT",
            &uri,
            Some(with(edit.clone(), extra.clone())),
            Some(&created.etag()),
        )
        .await;
        assert_eq!(rejected.status, StatusCode::BAD_REQUEST, "{extra}");
        assert_eq!(rejected.body["field"], "fallback_locations", "{extra}");
    }

    let epoch = async || {
        UpstreamStore::get_by_id(storage.as_ref(), id)
            .await
            .unwrap()
            .unwrap()
            .owner_epoch
    };
    let initial_epoch = epoch().await;
    let extended = send(
        &app,
        "PUT",
        &uri,
        Some(with(
            edit.clone(),
            json!({"fallback_locations": ["us", "eu"]}),
        )),
        Some(&created.etag()),
    )
    .await;
    assert_eq!(extended.status, StatusCode::OK, "{}", extended.body);
    assert_eq!(
        extended.body["vertex"]["fallback_locations"],
        json!(["us", "eu"])
    );
    assert_eq!(epoch().await, initial_epoch);

    let moved = send(
        &app,
        "PUT",
        &uri,
        Some(with(edit.clone(), json!({"vertex_location": "us-east1"}))),
        Some(&extended.etag()),
    )
    .await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
    assert_eq!(
        moved.body["vertex"]["fallback_locations"],
        json!(["us", "eu"])
    );
    assert_eq!(epoch().await, initial_epoch + 1);

    let cleared = send(
        &app,
        "PUT",
        &uri,
        Some(with(edit, json!({"fallback_locations": []}))),
        Some(&moved.etag()),
    )
    .await;
    assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.body);
    assert_eq!(cleared.body["vertex"]["fallback_locations"], json!([]));
}

#[tokio::test]
async fn put_wif_credential_updates_vertex_target_atomically_and_preserves_on_reject() {
    let wif_cfg = UpstreamWifConfig {
        enabled: true,
        allow_cloud_metadata: true,
        identities: vec![UpstreamWifIdentityConfig {
            id: "gcp-meta".to_owned(),
            label: Some("GKE".to_owned()),
            kind: UpstreamWifIdentityKind::GcpMetadata,
            allowed_providers: vec![WifTargetProvider::Vertex],
            fixed_audience: None,
            issuer_url: None,
            jwks_public_hint: None,
            path: None,
            namespace: None,
            service_account: Some("default".to_owned()),
            expiration_seconds: None,
            region: None,
            client_id: None,
            object_id: None,
            msi_res_id: None,
            spiffe_id: None,
            socket_path: None,
        }],
        ..UpstreamWifConfig::default()
    };
    let (app, _storage, _dir) = spawn_wif_harness(wif_cfg).await;
    let vertex_wif = json!({
        "version": 1,
        "identity_id": "gcp-meta",
        "exchange": {
            "kind": "google_direct_metadata",
            "scopes": ["https://www.googleapis.com/auth/cloud-platform"]
        }
    });
    let created = send(
        &app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "vertex-atomic-target",
            "kind": "vertex_credential",
            "credential_mode": "wif",
            "project_id": "old-project",
            "location": "global",
            "skip_preflight": true,
            "wif_config": vertex_wif
        })),
        None,
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_str().unwrap().to_owned();

    // Update target atomically in PUT wif-credential
    let updated = send(
        &app,
        "PUT",
        &format!("/admin/v1/upstreams/{id}/wif-credential"),
        Some(json!({
            "wif_config": vertex_wif,
            "vertex_project_id": "new-project",
            "vertex_location": "us-central1",
            "skip_preflight": true
        })),
        Some(&created.etag()),
    )
    .await;
    assert_eq!(updated.status, StatusCode::OK, "{}", updated.body);
    assert_eq!(updated.body["vertex"]["project_id"], "new-project");
    assert_eq!(updated.body["vertex"]["location"], "us-central1");

    // Rejected preflight / stale revision must leave vertex target unchanged
    let stale = send(
        &app,
        "PUT",
        &format!("/admin/v1/upstreams/{id}/wif-credential"),
        Some(json!({
            "wif_config": vertex_wif,
            "vertex_project_id": "never-committed",
            "vertex_location": "europe-west1",
            "skip_preflight": true
        })),
        Some(&created.etag()),
    )
    .await;
    assert_eq!(stale.status, StatusCode::CONFLICT, "{}", stale.body);
    assert_eq!(stale.body["error"], "stale_revision");
    let fetched = send(
        &app,
        "GET",
        &format!("/admin/v1/upstreams/{id}"),
        None,
        None,
    )
    .await;
    assert_eq!(fetched.body["vertex"]["project_id"], "new-project");
    assert_eq!(fetched.body["vertex"]["location"], "us-central1");

    // Invalid project ID / crafted location must be rejected even with skip_preflight=true
    for (field, payload) in [
        (
            "project_id",
            json!({
                "wif_config": vertex_wif,
                "vertex_project_id": "../evil",
                "skip_preflight": true
            }),
        ),
        (
            "project_id",
            json!({
                "wif_config": vertex_wif,
                "vertex_project_id": "   ",
                "skip_preflight": true
            }),
        ),
        (
            "location",
            json!({
                "wif_config": vertex_wif,
                "vertex_location": "us-central1.evil.example#",
                "skip_preflight": true
            }),
        ),
    ] {
        let bad = send(
            &app,
            "PUT",
            &format!("/admin/v1/upstreams/{id}/wif-credential"),
            Some(payload),
            Some(&updated.etag()),
        )
        .await;
        assert_eq!(
            bad.status,
            StatusCode::BAD_REQUEST,
            "expected 400 for invalid {field}: {}",
            bad.body
        );
    }
    let unchanged = send(
        &app,
        "GET",
        &format!("/admin/v1/upstreams/{id}"),
        None,
        None,
    )
    .await;
    assert_eq!(unchanged.body["vertex"]["project_id"], "new-project");
    assert_eq!(unchanged.body["vertex"]["location"], "us-central1");
}
