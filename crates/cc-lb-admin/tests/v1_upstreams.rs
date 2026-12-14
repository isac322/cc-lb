//! Upstream CRUD admin endpoint smoke tests (list, create, get, update, delete).

use crate::admin_test_common;

use std::sync::{Arc, Mutex};

use axum::{
    body::Body,
    extract::State as AxumState,
    http::{Request, StatusCode, header},
};
use cc_lb_admin::{AdminState, router};
use cc_lb_config::Config;
use cc_lb_storage_api::{AuditQueryScope, AuditStore, UpstreamStore};
use cc_lb_storage_sqlite::SqliteStorage as Storage;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

type RecordedProbes = Arc<Mutex<Vec<(String, Option<String>, Option<String>)>>>;

async fn provider_probe_server() -> (url::Url, RecordedProbes) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = axum::Router::new()
        .fallback(provider_probe_handler)
        .with_state(Arc::clone(&seen));
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (
        url::Url::parse(&format!("http://{address}/")).unwrap(),
        seen,
    )
}

async fn provider_probe_handler(
    AxumState(seen): AxumState<RecordedProbes>,
    request: Request<Body>,
) -> (StatusCode, &'static str) {
    let path = request.uri().path().to_owned();
    let authorization = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let google_key = request
        .headers()
        .get("x-goog-api-key")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    seen.lock()
        .unwrap()
        .push((path.clone(), authorization, google_key));
    let body = match path.as_str() {
        "/v1/models" => r#"{"data":[{"id":"gpt-test"}]}"#,
        "/v1/chat/completions" => {
            r#"{"id":"chatcmpl-test","choices":[{"message":{"role":"assistant","content":"pong"}}]}"#
        }
        "/v1beta/models" => r#"{"models":[{"name":"models/gemini-test"}]}"#,
        path if path.ends_with(":generateContent") => {
            r#"{"candidates":[{"content":{"parts":[{"text":"pong"}],"role":"model"},"finishReason":"STOP"}]}"#
        }
        path if path.ends_with(":countTokens") => r#"{"totalTokens":1}"#,
        _ => return (StatusCode::NOT_FOUND, ""),
    };
    (StatusCode::OK, body)
}

struct TestResponse {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: Option<Value>,
}

fn test_state(storage: Arc<Storage>) -> AdminState {
    let config = Config::default();
    AdminState {
        config_path: None,
        build: admin_test_common::test_build_info(),
        startup_config_overrides: Default::default(),
        storage: Some(storage.clone()),
        key_store: Some(admin_test_common::key_store(storage)),
        aead: Arc::new(cc_lb_aead::AeadService::from_master_key([0; 32])),
        lifecycle: None,
        dynamic_view: admin_test_common::dynamic_view_holder(&config),
        dynamic_view_rebinder: None,
        config: Arc::new(crate::admin_test_common::with_default_admin_profile(config)),
        scheduler: None,
        admin_auth: crate::admin_test_common::static_token_auth("test-token"),
        lazy_refresher: None,
        runtime: None,
        data_dir: None,
        warmup_dialect_dispatcher: None,
        warmup_window_verifier: None,
        limit_reset_usage_refresh: None,
        start_time: std::time::Instant::now(),
        event_bus: None,
        storage_tail: cc_lb_admin::events::storage_tail_channel(),
        clock: Arc::new(cc_lb_clock::SystemClock),
        anthropic_org_api: cc_lb_control::anthropic_api_key::AnthropicOrgApi::production()
            .expect("production Anthropic origin parses"),
        post_commit_tracker: Default::default(),
    }
}

async fn new_store() -> (tempfile::TempDir, Arc<Storage>) {
    let dir = tempfile::tempdir().unwrap();
    let storage = admin_test_common::sqlite_storage(dir.path(), "v1_upstreams.sqlite").await;
    (dir, storage)
}

async fn request(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    if_match: Option<&str>,
) -> TestResponse {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, "Bearer test-token");
    if body.is_some() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    if let Some(if_match) = if_match {
        builder = builder.header(header::IF_MATCH, if_match);
    }
    let request = builder
        .body(match body {
            Some(body) => Body::from(body.to_string()),
            None => Body::empty(),
        })
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body = if body_bytes.is_empty() {
        None
    } else {
        Some(serde_json::from_slice(&body_bytes).unwrap())
    };
    TestResponse {
        status,
        headers,
        body,
    }
}

async fn create(app: axum::Router, name: &str) -> TestResponse {
    request(
        app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({ "name": name, "kind": "anthropic_oauth" })),
        None,
    )
    .await
}

fn body(response: &TestResponse) -> &Value {
    response.body.as_ref().unwrap()
}

async fn install_key(app: axum::Router, upstream: &TestResponse, key: &str) -> TestResponse {
    let id = body(upstream)["id"].as_str().unwrap();
    request(
        app,
        "PUT",
        &format!("/admin/v1/upstreams/{id}/api-key"),
        Some(json!({"api_key_value": key, "skip_preflight": true})),
        Some(upstream.headers["etag"].to_str().unwrap()),
    )
    .await
}

async fn create_returns_201_with_body_and_location_header() {
    let (_dir, storage) = new_store().await;
    let app = router(test_state(storage));

    let response = create(app, "primary").await;

    assert_eq!(response.status, StatusCode::CREATED);
    assert_eq!(body(&response)["name"], "primary");
    assert_eq!(body(&response)["kind"], "anthropic_oauth");
    assert_eq!(body(&response)["enabled"], true);
    assert_eq!(body(&response)["spec_revision"], 1);
    assert!(body(&response)["base_url"].is_null());
    assert!(body(&response)["revision"].is_null());
    assert!(body(&response)["status"].is_object());
    let id = body(&response)["id"].as_str().unwrap();
    assert_eq!(
        response.headers.get(header::LOCATION).unwrap(),
        &format!("/admin/v1/upstreams/{id}")
    );
}

async fn create_with_invalid_name_returns_structured_bad_request() {
    let (_dir, storage) = new_store().await;
    let app = router(test_state(storage));

    let response = request(
        app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "system.blocked",
            "kind": "anthropic_api_key",
        })),
        None,
    )
    .await;

    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(body(&response)["error"], "invalid_input");
    assert_eq!(body(&response)["field"], "upstream.name");
    assert!(
        body(&response)["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("system"))
    );
}

async fn get_after_create_returns_etag_with_revision() {
    let (_dir, storage) = new_store().await;
    let app = router(test_state(storage));
    let created = create(app.clone(), "primary").await;
    let id = body(&created)["id"].as_str().unwrap();

    let response = request(app, "GET", &format!("/admin/v1/upstreams/{id}"), None, None).await;

    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(body(&response)["id"], id);
    assert_eq!(response.headers.get(header::ETAG).unwrap(), "W/\"1\"");
}

async fn base_url_roundtrips_across_create_list_get_and_update_without_exposing_secret() {
    let (_dir, storage) = new_store().await;
    let app = router(test_state(storage));
    let secret = "sk-ant-api03-base-url-roundtrip";
    let created = request(
        app.clone(),
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "base-url-roundtrip",
            "kind": "anthropic_api_key",
            "base_url": "https://gateway.example.com/v1/"
        })),
        None,
    )
    .await;

    assert_eq!(created.status, StatusCode::CREATED);
    assert_eq!(
        body(&created)["base_url"],
        "https://gateway.example.com/v1/"
    );
    assert!(!body(&created).to_string().contains(secret));
    let installed = install_key(app.clone(), &created, secret).await;
    assert_eq!(installed.status, StatusCode::OK);
    assert!(body(&installed).get("api_key_value").is_none());
    assert!(!body(&installed).to_string().contains(secret));
    let id = body(&installed)["id"].as_str().unwrap();
    let base = body(&installed)["spec_revision"].as_u64().unwrap();
    let rev = |n: u64| format!("W/\"{}\"", base + n - 1);

    let detail = request(
        app.clone(),
        "GET",
        &format!("/admin/v1/upstreams/{id}"),
        None,
        None,
    )
    .await;
    assert_eq!(detail.status, StatusCode::OK);
    assert_eq!(body(&detail)["base_url"], "https://gateway.example.com/v1/");
    assert!(!body(&detail).to_string().contains(secret));

    let list = request(app.clone(), "GET", "/admin/v1/upstreams", None, None).await;
    assert_eq!(list.status, StatusCode::OK);
    let listed = body(&list)["upstreams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|upstream| upstream["id"] == id)
        .unwrap();
    assert_eq!(listed["base_url"], "https://gateway.example.com/v1/");
    assert!(!listed.to_string().contains(secret));

    let updated = request(
        app.clone(),
        "PUT",
        &format!("/admin/v1/upstreams/{id}"),
        Some(json!({ "base_url": "https://replacement.example.com/api/", "skip_preflight": true })),
        Some(rev(1).as_str()),
    )
    .await;
    assert_eq!(updated.status, StatusCode::OK);
    assert_eq!(
        body(&updated)["base_url"],
        "https://replacement.example.com/api/"
    );
    assert!(!body(&updated).to_string().contains(secret));

    let reloaded = request(
        app.clone(),
        "GET",
        &format!("/admin/v1/upstreams/{id}"),
        None,
        None,
    )
    .await;
    assert_eq!(reloaded.status, StatusCode::OK);
    assert_eq!(
        body(&reloaded)["base_url"],
        "https://replacement.example.com/api/"
    );
    assert!(!body(&reloaded).to_string().contains(secret));

    let reloaded_list = request(app.clone(), "GET", "/admin/v1/upstreams", None, None).await;
    assert_eq!(reloaded_list.status, StatusCode::OK);
    let reloaded_listed = body(&reloaded_list)["upstreams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|upstream| upstream["id"] == id)
        .unwrap();
    assert_eq!(
        reloaded_listed["base_url"],
        "https://replacement.example.com/api/"
    );
    assert!(!reloaded_listed.to_string().contains(secret));

    let renamed = request(
        app.clone(),
        "PATCH",
        &format!("/admin/v1/upstreams/{id}"),
        Some(json!({ "name": "base-url-renamed" })),
        Some(rev(2).as_str()),
    )
    .await;
    assert_eq!(renamed.status, StatusCode::OK);
    assert_eq!(
        body(&renamed)["base_url"],
        "https://replacement.example.com/api/"
    );

    // A stale precondition still conflicts even when the body only
    // preserves the override.
    let stale_preserve = request(
        app.clone(),
        "PUT",
        &format!("/admin/v1/upstreams/{id}"),
        Some(json!({ "base_url": null })),
        Some(rev(2).as_str()),
    )
    .await;
    assert_eq!(stale_preserve.status, StatusCode::CONFLICT);

    // Legacy clients send `base_url: null` on every save; it must
    // preserve the override rather than clear it. A preserve-only
    // update does not bump the spec revision.
    let preserved = request(
        app.clone(),
        "PATCH",
        &format!("/admin/v1/upstreams/{id}"),
        Some(json!({ "base_url": null })),
        Some(rev(3).as_str()),
    )
    .await;
    assert_eq!(preserved.status, StatusCode::OK);
    assert_eq!(
        body(&preserved)["base_url"],
        "https://replacement.example.com/api/"
    );
    assert!(!body(&preserved).to_string().contains(secret));

    // A non-null base_url combined with clear_base_url is rejected
    // before any mutation.
    let contradictory = request(
        app.clone(),
        "PUT",
        &format!("/admin/v1/upstreams/{id}"),
        Some(json!({
            "base_url": "https://contradiction.example.com/",
            "clear_base_url": true
        })),
        Some(rev(3).as_str()),
    )
    .await;
    assert_eq!(contradictory.status, StatusCode::BAD_REQUEST);
    assert_eq!(body(&contradictory)["error"], "conflicting_base_url");

    // A stale precondition wins over body validation: the same
    // contradictory body with an old If-Match conflicts and leaves
    // the record untouched.
    let stale_contradictory = request(
        app.clone(),
        "PUT",
        &format!("/admin/v1/upstreams/{id}"),
        Some(json!({
            "base_url": "https://contradiction.example.com/",
            "clear_base_url": true
        })),
        Some(rev(2).as_str()),
    )
    .await;
    assert_eq!(stale_contradictory.status, StatusCode::CONFLICT);

    let after_reject = request(
        app.clone(),
        "GET",
        &format!("/admin/v1/upstreams/{id}"),
        None,
        None,
    )
    .await;
    assert_eq!(after_reject.status, StatusCode::OK);
    assert_eq!(
        body(&after_reject)["base_url"],
        "https://replacement.example.com/api/"
    );

    // Clearing requires the explicit flag.
    let cleared = request(
        app.clone(),
        "PATCH",
        &format!("/admin/v1/upstreams/{id}"),
        Some(json!({ "clear_base_url": true, "skip_preflight": true })),
        Some(rev(3).as_str()),
    )
    .await;
    assert_eq!(cleared.status, StatusCode::OK);
    assert_eq!(body(&cleared)["base_url"], Value::Null);
    assert!(!body(&cleared).to_string().contains(secret));

    let cleared_detail = request(
        app.clone(),
        "GET",
        &format!("/admin/v1/upstreams/{id}"),
        None,
        None,
    )
    .await;
    assert_eq!(cleared_detail.status, StatusCode::OK);
    assert_eq!(body(&cleared_detail)["base_url"], Value::Null);

    let restored = request(
        app,
        "PUT",
        &format!("/admin/v1/upstreams/{id}"),
        Some(json!({ "base_url": "https://restored.example.com/", "skip_preflight": true })),
        Some(rev(4).as_str()),
    )
    .await;
    assert_eq!(restored.status, StatusCode::OK);
    assert_eq!(body(&restored)["base_url"], "https://restored.example.com/");
}

async fn list_paginates_with_x_total_count() {
    let (_dir, storage) = new_store().await;
    let app = router(test_state(storage));
    create(app.clone(), "u-a").await;
    create(app.clone(), "u-b").await;
    create(app.clone(), "u-c").await;

    let first = request(
        app.clone(),
        "GET",
        "/admin/v1/upstreams?limit=2",
        None,
        None,
    )
    .await;
    assert_eq!(first.status, StatusCode::OK);
    assert_eq!(first.headers.get("X-Total-Count").unwrap(), "3");
    let first_page = body(&first)["upstreams"].as_array().unwrap();
    assert_eq!(first_page.len(), 2);

    let after = first_page.last().unwrap()["id"].as_str().unwrap();
    let second = request(
        app,
        "GET",
        &format!("/admin/v1/upstreams?after={after}&limit=2"),
        None,
        None,
    )
    .await;
    assert_eq!(second.status, StatusCode::OK);
    assert_eq!(second.headers.get("X-Total-Count").unwrap(), "3");
    assert_eq!(body(&second)["upstreams"].as_array().unwrap().len(), 1);
}

async fn update_with_correct_if_match_returns_200_and_bumps_revision() {
    let (_dir, storage) = new_store().await;
    let app = router(test_state(storage));
    let created = create(app.clone(), "primary").await;
    let id = body(&created)["id"].as_str().unwrap();

    let response = request(
        app,
        "PUT",
        &format!("/admin/v1/upstreams/{id}"),
        Some(json!({ "name": "primary-renamed", "base_url": "https://example.com" })),
        Some("W/\"1\""),
    )
    .await;

    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(body(&response)["name"], "primary-renamed");
    assert_eq!(body(&response)["spec_revision"], 2);
}

async fn patch_flips_enabled_and_warmup_enabled_atomically() {
    let (_dir, storage) = new_store().await;
    let app = router(test_state(storage));
    let created = create(app.clone(), "primary").await;
    let id = body(&created)["id"].as_str().unwrap();
    assert_eq!(body(&created)["enabled"], true);

    let response = request(
        app,
        "PATCH",
        &format!("/admin/v1/upstreams/{id}"),
        Some(json!({ "enabled": false, "warmup_enabled": false })),
        Some("W/\"1\""),
    )
    .await;

    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(body(&response)["enabled"], false);
    assert_eq!(body(&response)["warmup_enabled"], false);
    assert_eq!(body(&response)["spec_revision"], 2);
}

async fn update_with_stale_if_match_returns_409_with_current_revision() {
    let (_dir, storage) = new_store().await;
    let app = router(test_state(storage));
    let created = create(app.clone(), "primary").await;
    let id = body(&created)["id"].as_str().unwrap();

    let response = request(
        app,
        "PUT",
        &format!("/admin/v1/upstreams/{id}"),
        Some(json!({ "base_url": "https://example.com" })),
        Some("0"),
    )
    .await;

    assert_eq!(response.status, StatusCode::CONFLICT);
    assert_eq!(body(&response)["error"], "stale_revision");
    assert_eq!(body(&response)["current_revision"], 1);
}

async fn update_without_if_match_returns_428_precondition_required() {
    let (_dir, storage) = new_store().await;
    let app = router(test_state(storage));
    let created = create(app.clone(), "primary").await;
    let id = body(&created)["id"].as_str().unwrap();

    let response = request(
        app,
        "PUT",
        &format!("/admin/v1/upstreams/{id}"),
        Some(json!({ "base_url": "https://example.com" })),
        None,
    )
    .await;

    assert_eq!(response.status, StatusCode::PRECONDITION_REQUIRED);
    assert_eq!(body(&response)["error"], "if_match_required");
}

async fn enable_disable_emits_audit_and_persists_state() {
    let (_dir, storage) = new_store().await;
    let app = router(test_state(storage.clone()));
    let created = create(app.clone(), "primary").await;
    let id = body(&created)["id"].as_str().unwrap();

    let disabled = request(
        app.clone(),
        "PATCH",
        &format!("/admin/v1/upstreams/{id}"),
        Some(json!({ "enabled": false })),
        Some("W/\"1\""),
    )
    .await;
    assert_eq!(disabled.status, StatusCode::OK);
    assert_eq!(body(&disabled)["enabled"], false);
    assert_eq!(body(&disabled)["spec_revision"], 2);

    let enabled = request(
        app,
        "PATCH",
        &format!("/admin/v1/upstreams/{id}"),
        Some(json!({ "enabled": true })),
        Some("W/\"2\""),
    )
    .await;
    assert_eq!(enabled.status, StatusCode::OK);
    assert_eq!(body(&enabled)["enabled"], true);
    assert_eq!(body(&enabled)["spec_revision"], 3);

    let entries = storage
        .query_recent_audit(AuditQueryScope::All, 0, u64::MAX, 10, false)
        .await
        .unwrap();
    let route = format!("/admin/v1/upstreams/{id}");
    let update_count = entries
        .iter()
        .filter(|entry| {
            entry.route == route
                && entry
                    .admin_action
                    .as_deref()
                    .is_some_and(|action| action.starts_with("upstream_update"))
        })
        .count();
    assert_eq!(update_count, 2);
}

async fn delete_soft_deletes_upstream() {
    let (_dir, storage) = new_store().await;
    let app = router(test_state(storage));
    let created = create(app.clone(), "primary").await;
    let id = body(&created)["id"].as_str().unwrap();

    let deleted = request(
        app.clone(),
        "DELETE",
        &format!("/admin/v1/upstreams/{id}"),
        None,
        Some("W/\"1\""),
    )
    .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    assert!(deleted.body.is_none());

    let get_deleted = request(
        app.clone(),
        "GET",
        &format!("/admin/v1/upstreams/{id}"),
        None,
        None,
    )
    .await;
    assert_eq!(get_deleted.status, StatusCode::NOT_FOUND);

    let list = request(app, "GET", "/admin/v1/upstreams", None, None).await;
    assert_eq!(body(&list)["upstreams"].as_array().unwrap().len(), 0);
}

async fn recreate_after_delete_returns_created_then_name_conflict() {
    let (_dir, storage) = new_store().await;
    let app = router(test_state(storage));
    let first = create(app.clone(), "primary").await;
    assert_eq!(first.status, StatusCode::CREATED);
    let first_id = body(&first)["id"].as_str().unwrap().to_owned();
    let current = request(
        app.clone(),
        "GET",
        &format!("/admin/v1/upstreams/{first_id}"),
        None,
        None,
    )
    .await;
    assert_eq!(current.status, StatusCode::OK);
    let first_etag = current
        .headers
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();

    let deleted = request(
        app.clone(),
        "DELETE",
        &format!("/admin/v1/upstreams/{first_id}"),
        None,
        Some(&first_etag),
    )
    .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);

    let list = request(app.clone(), "GET", "/admin/v1/upstreams", None, None).await;
    assert_eq!(list.status, StatusCode::OK);
    assert!(
        body(&list)["upstreams"]
            .as_array()
            .unwrap()
            .iter()
            .all(|upstream| upstream["id"] != first_id)
    );

    let second = create(app.clone(), "primary").await;
    assert_eq!(second.status, StatusCode::CREATED);
    let second_id = body(&second)["id"].as_str().unwrap().to_owned();
    assert_ne!(second_id, first_id);

    let conflict = create(app, "primary").await;
    assert_eq!(conflict.status, StatusCode::CONFLICT);
    assert_eq!(body(&conflict)["error"], "upstream_name_conflict");
    assert_eq!(body(&conflict)["existing_upstream_id"], second_id);
}

async fn concurrent_same_name_create_has_one_winner() {
    let (_dir, storage) = new_store().await;
    let app = router(test_state(storage));
    let (left, right) = tokio::join!(
        create(app.clone(), "concurrent-name"),
        create(app, "concurrent-name")
    );
    let (created, conflict) = if left.status == StatusCode::CREATED {
        (&left, &right)
    } else {
        (&right, &left)
    };

    assert_eq!(created.status, StatusCode::CREATED);
    assert_eq!(conflict.status, StatusCode::CONFLICT);
    assert_eq!(body(conflict)["error"], "upstream_name_conflict");
    assert_eq!(body(conflict)["existing_upstream_id"], body(created)["id"]);
}

async fn oauth_shells_reject_direct_token_imports() {
    let (_dir, storage) = new_store().await;
    let app = router(test_state(storage.clone()));
    for kind in [
        "anthropic_oauth",
        "openai_oauth",
        "gemini_oauth",
        "xai_oauth",
    ] {
        let name = format!("{kind}-no-import");
        for (field, tokens) in [
            ("oauth_token_bundle", json!(null)),
            (
                "oauth_tokens",
                json!({
                    "access_token": "fixture-access-token",
                    "refresh_token": "fixture-refresh-token",
                    "expires_at_unix_secs": 4_000_000_000u64,
                }),
            ),
        ] {
            let mut payload = json!({"name": name, "kind": kind});
            payload[field] = tokens;
            let rejected = request(
                app.clone(),
                "POST",
                "/admin/v1/upstreams",
                Some(payload),
                None,
            )
            .await;
            assert_eq!(rejected.status, StatusCode::BAD_REQUEST);
            assert_eq!(body(&rejected)["field"], field);
            assert!(storage.get_by_name(&name).await.unwrap().is_none());
        }
        let shell = request(
            app.clone(),
            "POST",
            "/admin/v1/upstreams",
            Some(json!({"name": name, "kind": kind})),
            None,
        )
        .await;
        assert_eq!(shell.status, StatusCode::CREATED);
        let record = storage.get_by_name(&name).await.unwrap().unwrap();
        assert!(record.oauth_credentials.is_none());
    }
}

async fn openai_and_gemini_api_key_writes_are_not_cacheable() {
    for (index, kind) in ["openai_api_key", "gemini_api_key"].into_iter().enumerate() {
        let (_dir, storage) = new_store().await;
        let app = router(test_state(storage));
        let shell = request(
            app.clone(),
            "POST",
            "/admin/v1/upstreams",
            Some(json!({
                "name": format!("non-anthropic-default-preflight-{index}"),
                "kind": kind,
            })),
            None,
        )
        .await;
        assert_eq!(shell.status, StatusCode::CREATED, "{kind}");
        assert_eq!(body(&shell)["kind"], kind);
        let updated = install_key(app, &shell, "replacement-provider-secret-key").await;
        assert_eq!(updated.status, StatusCode::OK, "{kind}");
        assert_eq!(
            updated.headers.get(header::CACHE_CONTROL).unwrap(),
            "no-store",
            "{kind}"
        );
    }
}

async fn api_key_warmup_and_dialects_are_rejected() {
    for kind in ["openai_api_key", "gemini_api_key"] {
        let (_dir, storage) = new_store().await;
        let app = router(test_state(storage.clone()));
        let create_body = json!({
            "name": format!("unsupported-warmup-{kind}"),
            "kind": kind,
            "warmup_enabled": false
        });
        let plugin = json!({
            "wasm_registry_id": Uuid::new_v4(),
            "config": {}
        });
        let mut unsupported_requests = vec![
            json!({ "warmup_dialect_plugin": plugin.clone() }),
            json!({
                "warmup_enabled": false,
                "warmup_dialect_plugin": plugin
            }),
        ];
        if kind.ends_with("_api_key") {
            unsupported_requests.push(json!({ "warmup_enabled": true }));
        }
        for warmup in &unsupported_requests {
            let mut rejected_body = create_body.clone();
            rejected_body
                .as_object_mut()
                .unwrap()
                .remove("warmup_enabled");
            rejected_body
                .as_object_mut()
                .unwrap()
                .extend(warmup.as_object().unwrap().clone());
            let rejected = request(
                app.clone(),
                "POST",
                "/admin/v1/upstreams",
                Some(rejected_body),
                None,
            )
            .await;
            assert_eq!(rejected.status, StatusCode::BAD_REQUEST, "{kind}: {warmup}");
            assert_eq!(
                body(&rejected)["error"],
                "warmup_unsupported_kind",
                "{kind}: {warmup}"
            );
            assert_eq!(
                body(&rejected)["detail"],
                "warmup is supported only for OAuth upstreams",
                "{kind}: {warmup}"
            );
        }

        let created = request(
            app.clone(),
            "POST",
            "/admin/v1/upstreams",
            Some(create_body),
            None,
        )
        .await;
        assert_eq!(created.status, StatusCode::CREATED, "{kind}");
        assert_eq!(body(&created)["warmup_enabled"], false, "{kind}");
        let id = body(&created)["id"].as_str().unwrap();
        for method in ["PUT", "PATCH"] {
            for warmup in &unsupported_requests {
                let rejected = request(
                    app.clone(),
                    method,
                    &format!("/admin/v1/upstreams/{id}"),
                    Some(warmup.clone()),
                    Some("W/\"1\""),
                )
                .await;
                assert_eq!(
                    rejected.status,
                    StatusCode::BAD_REQUEST,
                    "{kind}: {method} {warmup}"
                );
                assert_eq!(
                    body(&rejected)["error"],
                    "warmup_unsupported_kind",
                    "{kind}: {method} {warmup}"
                );
                assert_eq!(
                    body(&rejected)["detail"],
                    "warmup is supported only for OAuth upstreams",
                    "{kind}: {method} {warmup}"
                );
            }
        }
        let stored = UpstreamStore::get_by_id(storage.as_ref(), Uuid::parse_str(id).unwrap())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.revision, 1, "{kind}");
        assert!(!stored.warmup_enabled, "{kind}");
        assert!(stored.warmup_dialect_plugin.is_none(), "{kind}");

        let enabled = request(
            app,
            "PATCH",
            &format!("/admin/v1/upstreams/{id}"),
            Some(json!({ "warmup_enabled": true })),
            Some("W/\"1\""),
        )
        .await;
        if kind.ends_with("_oauth") {
            assert_eq!(enabled.status, StatusCode::OK, "{kind}");
            assert_eq!(body(&enabled)["warmup_enabled"], true, "{kind}");
        } else {
            assert_eq!(enabled.status, StatusCode::BAD_REQUEST, "{kind}");
            assert_eq!(body(&enabled)["error"], "warmup_unsupported_kind", "{kind}");
        }
    }
}

async fn provider_warmup_plugins_require_the_upstreams_qualified_shape_export() {
    use cc_lb_storage_api::{
        PluginRegistryStore, PluginSlotKind, WasmBlob, WasmRegistryEntryInput,
    };

    for (kind, provider) in [("openai_oauth", "openai"), ("gemini_oauth", "gemini")] {
        let (_dir, storage) = new_store().await;
        let app = router(test_state(storage.clone()));
        let mut entries = Vec::new();
        for (index, hook) in [
            "shape_unknown".to_owned(),
            format!("transform_response_{provider}"),
            format!("shape_{provider}"),
        ]
        .into_iter()
        .enumerate()
        {
            let hooks = serde_json::from_value(json!({
                (hook): {"wire_version": 2, "description": "fixture", "usage": "fixture", "mode": "active"}
            })).unwrap();
            let (entry, _) = storage
                .persist_wasm_upload(
                    WasmBlob {
                        sha256: [index as u8 + 40; 32],
                        bytes: vec![index as u8],
                        size_bytes: 1,
                    },
                    WasmRegistryEntryInput {
                        name: format!("warmup-{provider}-{index}"),
                        version: None,
                        original_filename: "warmup.wasm".to_owned(),
                        label: None,
                        uploaded_at_unix_secs: 1,
                        uploaded_by_admin_id: Uuid::nil(),
                        description: "fixture".to_owned(),
                        usage: "fixture".to_owned(),
                        hook_metadata: hooks,
                        supported_slots: vec![PluginSlotKind::Shape],
                    },
                )
                .await
                .unwrap();
            entries.push(entry);
        }
        let create_body = json!({
            "name": format!("warmup-{provider}"),
            "kind": kind,
            "warmup_enabled": false,
        });
        for entry in &entries[..2] {
            let mut invalid = create_body.clone();
            invalid["warmup_dialect_plugin"] = json!({"wasm_registry_id": entry.id, "config": {}});
            let rejected = request(
                app.clone(),
                "POST",
                "/admin/v1/upstreams",
                Some(invalid),
                None,
            )
            .await;
            assert_eq!(rejected.status, StatusCode::BAD_REQUEST);
            assert_eq!(
                body(&rejected)["error"],
                "warmup_plugin_unsupported_provider"
            );
        }
        let mut valid = create_body.clone();
        valid["warmup_dialect_plugin"] =
            json!({"wasm_registry_id": entries[2].id, "config": {"original": true}});
        let created = request(
            app.clone(),
            "POST",
            "/admin/v1/upstreams",
            Some(valid),
            None,
        )
        .await;
        assert_eq!(
            created.status,
            StatusCode::CREATED,
            "{provider}: {:?}",
            created.body
        );
        let id = body(&created)["id"].as_str().unwrap();
        for method in ["PUT", "PATCH"] {
            for entry in &entries[..2] {
                let rejected = request(
                    app.clone(), method, &format!("/admin/v1/upstreams/{id}"),
                    Some(json!({"warmup_dialect_plugin": {"wasm_registry_id": entry.id, "config": {}}})),
                    Some("W/\"1\""),
                ).await;
                assert_eq!(rejected.status, StatusCode::BAD_REQUEST);
                assert_eq!(
                    body(&rejected)["error"],
                    "warmup_plugin_unsupported_provider"
                );
            }
        }
        let renamed = request(
            app.clone(),
            "PATCH",
            &format!("/admin/v1/upstreams/{id}"),
            Some(json!({"name": format!("warmup-renamed-{provider}")})),
            Some("W/\"1\""),
        )
        .await;
        assert_eq!(renamed.status, StatusCode::OK);
        let uuid = Uuid::parse_str(id).unwrap();
        let unchanged = storage.get_by_id(uuid).await.unwrap().unwrap();
        assert_eq!(
            unchanged.warmup_dialect_plugin.unwrap().config,
            json!({"original": true})
        );
        for (index, method) in ["PUT", "PATCH"].into_iter().enumerate() {
            let revision = format!("W/\"{}\"", index + 2);
            let updated = request(
                app.clone(), method, &format!("/admin/v1/upstreams/{id}"),
                Some(json!({"warmup_dialect_plugin": {"wasm_registry_id": entries[2].id, "config": {"updated": index}}})),
                Some(&revision),
            ).await;
            assert_eq!(
                updated.status,
                StatusCode::OK,
                "{provider}: {:?}",
                updated.body
            );
            let projected = &body(&updated)["warmup_dialect_plugin"];
            assert_eq!(projected["config_set"], true);
            assert!(projected.get("config").is_none());
            let stored = storage.get_by_id(uuid).await.unwrap().unwrap();
            assert_eq!(
                stored.warmup_dialect_plugin.unwrap().config,
                json!({"updated": index})
            );
        }
    }
}

async fn provider_api_key_preflight_and_recheck_use_native_models_probe() {
    for (index, (kind, expected_auth, expected_google_key)) in [
        ("openai_api_key", Some("Bearer provider-secret-key"), None),
        ("gemini_api_key", None, Some("provider-secret-key")),
    ]
    .into_iter()
    .enumerate()
    {
        let (base_url, seen) = provider_probe_server().await;
        let prefixed_base_url = format!("{}prefix", base_url.as_str());
        let (_dir, storage) = new_store().await;
        let app = router(test_state(storage));
        let preflight = request(
            app.clone(),
            "POST",
            "/admin/v1/upstreams/preflight",
            Some(json!({
                "kind": kind,
                "api_key_value": "provider-secret-key",
                "base_url": prefixed_base_url
            })),
            None,
        )
        .await;
        assert_eq!(preflight.status, StatusCode::OK, "{kind}");
        assert_eq!(body(&preflight)["verdict"], "ok", "{kind}");
        assert_eq!(
            body(&preflight)["capabilities"]["workspace_list"],
            "not_applicable",
            "{kind}"
        );
        assert!(body(&preflight)["classification"]["workspace"]["id"].is_null());

        let created = request(
            app.clone(),
            "POST",
            "/admin/v1/upstreams",
            Some(json!({
                "name": format!("provider-native-{index}"),
                "kind": kind,
                "base_url": prefixed_base_url,
            })),
            None,
        )
        .await;
        assert_eq!(created.status, StatusCode::CREATED, "{kind}");
        let installed = install_key(app.clone(), &created, "provider-secret-key").await;
        assert_eq!(
            installed.status,
            StatusCode::OK,
            "{kind}: {:?}",
            installed.body
        );
        let id = body(&installed)["id"].as_str().unwrap().to_owned();

        let recheck = request(
            app.clone(),
            "POST",
            &format!("/admin/v1/upstreams/{id}/preflight"),
            None,
            None,
        )
        .await;
        assert_eq!(recheck.status, StatusCode::OK, "{kind}");
        assert_eq!(body(&recheck)["verdict"], "ok", "{kind}");

        let detail = request(app, "GET", &format!("/admin/v1/upstreams/{id}"), None, None).await;
        assert_eq!(detail.status, StatusCode::OK, "{kind}");
        assert_eq!(body(&detail)["api_key_access"]["verified"], true);
        assert!(body(&detail)["api_key_access"]["workspace"]["id"].is_null());
        let requests = seen.lock().unwrap();
        let expected_paths: Vec<&str> = match kind {
            "openai_api_key" => vec!["/v1/models", "/v1/chat/completions"],
            "gemini_api_key" => vec![
                "/v1beta/models",
                "/v1beta/models/gemini-test:generateContent",
                "/v1beta/models/gemini-test:countTokens",
            ],
            _ => unreachable!("provider probe test only covers native API-key kinds"),
        };
        assert_eq!(requests.len(), expected_paths.len() * 2, "{kind}");
        for (request_index, (path, authorization, google_key)) in requests.iter().enumerate() {
            assert_eq!(
                path,
                expected_paths[request_index % expected_paths.len()],
                "{kind}"
            );
            assert_eq!(authorization.as_deref(), expected_auth, "{kind}");
            assert_eq!(google_key.as_deref(), expected_google_key, "{kind}");
        }
    }
}

async fn oauth_patch_combines_spec_fields_without_replacing_the_token() {
    use cc_lb_aead::{AeadEncryptedField, OAuthTokenBundle};

    let (_dir, storage) = new_store().await;
    let state = test_state(storage.clone());
    let app = router(state.clone());
    let shell = request(
        app.clone(),
        "POST",
        "/admin/v1/upstreams",
        Some(json!({"name": "openai-oauth-patch", "kind": "openai_oauth"})),
        None,
    )
    .await;
    assert_eq!(shell.status, StatusCode::CREATED);
    let id = Uuid::parse_str(body(&shell)["id"].as_str().unwrap()).unwrap();
    let encrypted = AeadEncryptedField::encrypt(
        &state.aead,
        &OAuthTokenBundle {
            access_token: "fixture-access-token".to_owned(),
            refresh_token: "fixture-refresh-token".to_owned(),
            expires_at_unix_secs: 4_000_000_000,
            refresh_token_expires_at_unix_secs: None,
            account_id: None,
            project_id: None,
            oauth_profile: Default::default(),
            scopes: Vec::new(),
            never_refresh: false,
        },
        id.as_bytes(),
    )
    .unwrap();
    let before = storage
        .store_oauth_tokens(id, 1, encrypted, false)
        .await
        .unwrap();
    let uri = format!("/admin/v1/upstreams/{id}");
    let etag = format!("W/\"{}\"", before.revision);

    let updated = request(
        app.clone(),
        "PATCH",
        &uri,
        Some(json!({"name": "with-spec-update", "enabled": false, "warmup_enabled": false})),
        Some(&etag),
    )
    .await;
    assert_eq!(updated.status, StatusCode::OK);
    assert_eq!(body(&updated)["name"], "with-spec-update");
    assert_eq!(body(&updated)["enabled"], false);
    assert_eq!(body(&updated)["warmup_enabled"], false);
    let after = storage.get_by_id(id).await.unwrap().unwrap();
    assert_eq!(after.oauth_credentials, before.oauth_credentials);
    assert_eq!(after.oauth_token_generation, before.oauth_token_generation);

    let rejected = request(
        app,
        "PATCH",
        &uri,
        Some(json!({"name": "forbidden-rename", "oauth_tokens": {"access_token": "no"}})),
        Some(updated.headers["etag"].to_str().unwrap()),
    )
    .await;
    assert_eq!(rejected.status, StatusCode::BAD_REQUEST);
    assert_eq!(storage.get_by_id(id).await.unwrap().unwrap(), after);
}

#[tokio::test]
async fn qa_adm_1_vertex_api_key_create_returns_flat_metadata() {
    let (_dir, storage) = new_store().await;
    let response = request(
        router(test_state(storage)),
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "vertex-express",
            "kind": "vertex_api_key",
            "express": true,
        })),
        None,
    )
    .await;
    assert_eq!(response.status, StatusCode::CREATED);
    assert_eq!(body(&response)["vertex"]["express"], true);
    assert_eq!(body(&response)["vertex"]["project_id"], Value::Null);
    assert!(body(&response).get("api_key_value").is_none());
}

#[tokio::test]
async fn qa_adm_2_vertex_validation_rejects_incomplete_regional_target() {
    let (_dir, storage) = new_store().await;
    let response = request(
        router(test_state(storage)),
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "vertex-invalid",
            "kind": "vertex_api_key",
            "project_id": "project-12345",
        })),
        None,
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(body(&response)["error"], "invalid_input");
    assert_eq!(body(&response)["field"], "location");
}

#[tokio::test]
async fn qa_adm_3_vertex_reads_return_metadata_without_secret() {
    let (_dir, storage) = new_store().await;
    let app = router(test_state(storage));
    let created = request(
        app.clone(),
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "vertex-read",
            "kind": "vertex_api_key",
            "express": true,
        })),
        None,
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED);
    let installed = install_key(app.clone(), &created, "vertex-secret").await;
    assert_eq!(installed.status, StatusCode::OK);
    let id = body(&installed)["id"].as_str().unwrap().to_owned();
    let fetched = request(app, "GET", &format!("/admin/v1/upstreams/{id}"), None, None).await;
    assert_eq!(fetched.status, StatusCode::OK);
    assert_eq!(body(&fetched)["vertex"]["express"], true);
    assert!(body(&fetched).get("api_key_value").is_none());
    assert!(body(&fetched)["key_hint"].as_str().is_some());
}

#[tokio::test]
async fn vertex_express_is_immutable_on_update() {
    let (_dir, storage) = new_store().await;
    let app = router(test_state(storage));
    let created = request(
        app.clone(),
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "vertex-immutable",
            "kind": "vertex_api_key",
            "express": true,
        })),
        None,
    )
    .await;
    let id = body(&created)["id"].as_str().unwrap().to_owned();
    let updated = request(
        app,
        "PATCH",
        &format!("/admin/v1/upstreams/{id}"),
        Some(json!({"express": false})),
        Some("W/\"1\""),
    )
    .await;
    assert_eq!(updated.status, StatusCode::BAD_REQUEST);
    assert_eq!(body(&updated)["field"], "express");
}

#[tokio::test]
async fn qa_adm_5_vertex_credential_shell_does_not_accept_install_or_replace() {
    let (_dir, storage) = new_store().await;
    let app = router(test_state(storage.clone()));
    let mut shell_body = json!({
        "name": "vertex-credential",
        "kind": "vertex_credential",
        "project_id": "project-12345",
        "location": "us-central1",
        "vertex_credential_type": "authorized_user",
    });
    let credential = "{\"type\":\"authorized_user\",\"client_id\":\"client-id\"}";
    shell_body["google_credential"] = json!(credential);
    let rejected = request(
        app.clone(),
        "POST",
        "/admin/v1/upstreams",
        Some(shell_body.clone()),
        None,
    )
    .await;
    assert_eq!(rejected.status, StatusCode::BAD_REQUEST);
    assert!(
        storage
            .get_by_name("vertex-credential")
            .await
            .unwrap()
            .is_none()
    );
    shell_body
        .as_object_mut()
        .unwrap()
        .remove("google_credential");
    let created = request(
        app.clone(),
        "POST",
        "/admin/v1/upstreams",
        Some(shell_body),
        None,
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED);
    assert_eq!(
        body(&created)["vertex"]["credential_type"],
        "authorized_user"
    );
    let before = storage
        .get_by_name("vertex-credential")
        .await
        .unwrap()
        .unwrap();
    assert!(before.api_key_ciphertext.is_none());
    let rejected = request(
        app,
        "PATCH",
        &format!("/admin/v1/upstreams/{}", before.id),
        Some(json!({"google_credential": credential, "location": "us-west1"})),
        Some(created.headers["etag"].to_str().unwrap()),
    )
    .await;
    assert_eq!(rejected.status, StatusCode::BAD_REQUEST);
    assert_eq!(storage.get_by_id(before.id).await.unwrap().unwrap(), before);
}

#[tokio::test]
async fn legacy_rejects_vertex_only_fields() {
    let (_dir, storage) = new_store().await;
    let response = request(
        router(test_state(storage)),
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "legacy-with-vertex-fields",
            "kind": "anthropic_api_key",
            "project_id": "project-12345",
        })),
        None,
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn qa_sec_admin_secret_fields_are_not_echoed() {
    let (_dir, storage) = new_store().await;
    let app = router(test_state(storage.clone()));
    let shell = request(
        app.clone(),
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "vertex-redacted",
            "kind": "vertex_api_key",
            "express": true,
        })),
        None,
    )
    .await;
    assert_eq!(shell.status, StatusCode::CREATED);
    let response = install_key(app, &shell, "DO-NOT-ECHO").await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(!body(&response).to_string().contains("DO-NOT-ECHO"));
    let entries = storage
        .query_recent_audit(AuditQueryScope::All, 0, u64::MAX, 10, false)
        .await
        .unwrap();
    assert!(entries.iter().all(|entry| {
        !entry
            .admin_action
            .as_deref()
            .unwrap_or_default()
            .contains("DO-NOT-ECHO")
    }));
    let (_rejected_dir, rejected_storage) = new_store().await;
    let rejected = request(
        router(test_state(rejected_storage)),
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "vertex-invalid-credential",
            "kind": "vertex_credential",
            "project_id": "project-12345",
            "location": "us-central1",
            "google_credential": "{\"type\":\"external_account\",\"credential_source\":\"PRIVATE\"}"
        })),
        None,
    )
    .await;
    assert_eq!(rejected.status, StatusCode::BAD_REQUEST);
    assert_eq!(body(&rejected)["field"], "google_credential");
    assert!(!body(&rejected).to_string().contains("PRIVATE"));
}

#[tokio::test]
async fn v1_upstreams_suite_part_1() {
    create_returns_201_with_body_and_location_header().await;
    create_with_invalid_name_returns_structured_bad_request().await;
    get_after_create_returns_etag_with_revision().await;
    base_url_roundtrips_across_create_list_get_and_update_without_exposing_secret().await;
    list_paginates_with_x_total_count().await;
    update_with_correct_if_match_returns_200_and_bumps_revision().await;
    patch_flips_enabled_and_warmup_enabled_atomically().await;
    update_with_stale_if_match_returns_409_with_current_revision().await;
}

#[tokio::test]
async fn v1_upstreams_suite_part_2() {
    update_without_if_match_returns_428_precondition_required().await;
    enable_disable_emits_audit_and_persists_state().await;
    delete_soft_deletes_upstream().await;
    recreate_after_delete_returns_created_then_name_conflict().await;
    concurrent_same_name_create_has_one_winner().await;
    oauth_shells_reject_direct_token_imports().await;
}

#[tokio::test]
async fn v1_upstreams_suite_part_3() {
    oauth_patch_combines_spec_fields_without_replacing_the_token().await;
    openai_and_gemini_api_key_writes_are_not_cacheable().await;
    api_key_warmup_and_dialects_are_rejected().await;
    provider_warmup_plugins_require_the_upstreams_qualified_shape_export().await;
    provider_api_key_preflight_and_recheck_use_native_models_probe().await;
}
