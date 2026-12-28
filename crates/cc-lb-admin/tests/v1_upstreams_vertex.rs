use std::sync::{
    Arc,
    atomic::{AtomicU16, Ordering},
};

use axum::{
    Router,
    body::Body,
    extract::State,
    http::{Request, StatusCode},
    routing::any,
};
use cc_lb_domain::VERTEX_CREDENTIAL_INVALID_GRANT;
use cc_lb_storage_api::{
    ApiKeyAccessWrite, ApiKeyCapabilities, ApiKeyClass, UpstreamApiKeyStore, UpstreamStatusUpdate,
    UpstreamStore,
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::api_key_support::{ADMIN_TOKEN, spawn_api_key_harness};

async fn request(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    etag: Option<&str>,
) -> (StatusCode, Value, axum::http::HeaderMap) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {ADMIN_TOKEN}"));
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    if let Some(etag) = etag {
        builder = builder.header("if-match", etag);
    }
    let response = app
        .clone()
        .oneshot(
            builder
                .body(
                    body.map(|v| Body::from(v.to_string()))
                        .unwrap_or_else(Body::empty),
                )
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        headers,
    )
}
async fn create_key_shell(app: &Router, name: &str) -> Value {
    let (status, shell, _) = request(
        app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({"name": name, "kind": "vertex_api_key", "express": true})),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{shell}");
    shell
}

async fn install_key(
    app: &Router,
    upstream: &Value,
    key: &str,
    skip_preflight: bool,
) -> (StatusCode, Value, axum::http::HeaderMap) {
    let id = upstream["id"].as_str().unwrap();
    let revision = upstream["spec_revision"].as_u64().unwrap();
    request(
        app,
        "PUT",
        &format!("/admin/v1/upstreams/{id}/api-key"),
        Some(json!({"api_key_value": key, "skip_preflight": skip_preflight})),
        Some(&format!("W/\"{revision}\"")),
    )
    .await
}

async fn success_probe_server() -> String {
    async fn handler() -> (StatusCode, &'static str) {
        (
            StatusCode::OK,
            r#"{"models":[{"name":"models/gemini-test"}],"candidates":[{"content":{"parts":[{"text":"ok"}]}}],"totalTokens":1}"#,
        )
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(
        axum::serve(listener, Router::new().route("/{*path}", any(handler))).into_future(),
    );
    format!("http://{address}/")
}

#[tokio::test]
async fn qa_adm_1_vertex_valid_create_types_return_metadata_only() {
    let harness = spawn_api_key_harness().await;
    let app = harness.app;
    for (name, kind, fields) in [
        ("express", "vertex_api_key", json!({"express": true})),
        (
            "regional-key",
            "vertex_api_key",
            json!({"project_id": "project-12345", "location": "us-central1"}),
        ),
        (
            "credential-shell",
            "vertex_credential",
            json!({
                "project_id": "project-12345",
                "location": "us-central1",
                "vertex_credential_type": "service_account",
            }),
        ),
    ] {
        let mut payload = json!({"name": format!("qa-adm-1-{name}"), "kind": kind});
        payload
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let (status, value, _) =
            request(&app, "POST", "/admin/v1/upstreams", Some(payload), None).await;
        assert_eq!(status, StatusCode::CREATED, "{name}: {value}");
        assert!(value.get("api_key_value").is_none());
        assert!(value.get("google_credential").is_none());
        assert!(value["vertex"].get("principal_hint").is_none());
        if kind == "vertex_credential" {
            assert_eq!(value["vertex"]["credential_type"], "service_account");
        }
        let id = value["id"].as_str().unwrap().parse().unwrap();
        let stored = harness.storage.get_by_id(id).await.unwrap().unwrap();
        assert!(stored.api_key_ciphertext.is_none());
        assert!(
            harness
                .storage
                .get_api_key_details(id)
                .await
                .unwrap()
                .is_none()
        );
    }

    let credential = json!({
        "type": "service_account",
        "client_email": "vertex-test@project.iam.gserviceaccount.com",
        "private_key": include_str!("../../cc-lb-server/tests/fixtures/tls/key-a.pem"),
        "private_key_id": "fixture",
        "project_id": "project-12345",
    });
    let (status, rejected, _) = request(
        &app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "vertex-service-account",
            "kind": "vertex_credential",
            "project_id": "project-12345",
            "location": "us-central1",
            "vertex_credential_type": "service_account",
            "google_credential": credential.to_string(),
        })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
    assert_eq!(rejected["field"], "google_credential");
    assert!(!rejected.to_string().contains("vertex-test@project"));
    assert!(
        harness
            .storage
            .get_by_name("vertex-service-account")
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn qa_adm_2_vertex_invalid_combinations_do_not_persist() {
    let harness = spawn_api_key_harness().await;
    for (kind, credential_type) in [
        ("vertex_credential", Value::Null),
        ("vertex_api_key", json!("authorized_user")),
    ] {
        let (status, body, _) = request(
            &harness.app,
            "POST",
            "/admin/v1/upstreams",
            Some(json!({
                "name": "qa-adm-2",
                "kind": kind,
                "project_id": "fixture-project",
                "location": "global",
                "vertex_credential_type": credential_type,
            })),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["field"], "vertex_credential_type");
    }
    let (_, list, _) = request(&harness.app, "GET", "/admin/v1/upstreams", None, None).await;
    assert!(!list.to_string().contains("qa-adm-2"));
}

#[tokio::test]
async fn vertex_fallback_locations_are_validated_on_create_and_update() {
    let harness = spawn_api_key_harness().await;
    let nine: Vec<String> = (0..9).map(|index| format!("region{index}")).collect();
    let invalid = [
        json!(["global"]),
        json!(["us", "us"]),
        json!(["us", "EU"]),
        json!([" us"]),
        json!(nine),
    ];
    let create = |name: &str, fallbacks: Value| {
        json!({
            "name": name,
            "kind": "vertex_api_key",
            "project_id": "fixture-project",
            "location": "global",
            "fallback_locations": fallbacks,
        })
    };
    for fallbacks in &invalid {
        let (status, body, _) = request(
            &harness.app,
            "POST",
            "/admin/v1/upstreams",
            Some(create("rejected", fallbacks.clone())),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{fallbacks}: {body}");
        assert_eq!(body["field"], "fallback_locations");
    }
    for (payload, field) in [
        (
            json!({"name": "rejected", "kind": "vertex_api_key", "express": true, "fallback_locations": ["us"]}),
            "fallback_locations",
        ),
        (
            json!({"name": "rejected", "kind": "gemini_api_key", "fallback_locations": ["us"]}),
            "vertex",
        ),
    ] {
        let (status, body, _) = request(
            &harness.app,
            "POST",
            "/admin/v1/upstreams",
            Some(payload),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["field"], field);
    }

    let (status, created, _) = request(
        &harness.app,
        "POST",
        "/admin/v1/upstreams",
        Some(create("fallbacks", json!(["us", "eu"]))),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["vertex"]["fallback_locations"], json!(["us", "eu"]));
    let uri = format!("/admin/v1/upstreams/{}", created["id"].as_str().unwrap());
    let etag = |value: &Value| format!("W/\"{}\"", value["spec_revision"]);

    for fallbacks in &invalid {
        let (status, body, _) = request(
            &harness.app,
            "PUT",
            &uri,
            Some(json!({"fallback_locations": fallbacks})),
            Some(&etag(&created)),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{fallbacks}: {body}");
        assert_eq!(body["field"], "fallback_locations");
    }
    // The preserved list would contain the new primary.
    let (status, body, _) = request(
        &harness.app,
        "PUT",
        &uri,
        Some(json!({"location": "us", "skip_preflight": true})),
        Some(&etag(&created)),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["field"], "fallback_locations");

    let mut current = created;
    for (payload, expected) in [
        (json!({"name": "renamed"}), json!(["us", "eu"])),
        (json!({"fallback_locations": ["eu"]}), json!(["eu"])),
        (json!({"fallback_locations": null}), json!(["eu"])),
    ] {
        let (status, updated, _) = request(
            &harness.app,
            "PUT",
            &uri,
            Some(payload),
            Some(&etag(&current)),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{updated}");
        assert_eq!(updated["vertex"]["fallback_locations"], expected);
        current = updated;
    }

    let probe_url = success_probe_server().await;
    for (path, payload) in [
        ("destination", json!({"base_url": probe_url})),
        (
            "api-key",
            json!({"api_key_value": "AIza-fallbacks", "base_url": probe_url, "skip_preflight": true}),
        ),
    ] {
        let (status, body, _) = request(
            &harness.app,
            "PUT",
            &format!("{uri}/{path}"),
            Some(payload),
            Some(&etag(&current)),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
        assert_eq!(body["field"], "fallback_locations", "{path}");
    }

    let (status, cleared, _) = request(
        &harness.app,
        "PUT",
        &uri,
        Some(json!({"fallback_locations": []})),
        Some(&etag(&current)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(cleared["vertex"]["fallback_locations"], json!([]));
    let (status, installed, _) = request(
        &harness.app,
        "PUT",
        &format!("{uri}/api-key"),
        Some(json!({"api_key_value": "AIza-fallbacks", "base_url": probe_url, "skip_preflight": true})),
        Some(&etag(&cleared)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{installed}");
    let (status, body, _) = request(
        &harness.app,
        "PUT",
        &uri,
        Some(json!({"fallback_locations": ["us"]})),
        Some(&etag(&installed)),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["field"], "fallback_locations");
}

#[tokio::test]
async fn qa_adm_3_list_and_get_never_decrypt_credentials() {
    let harness = spawn_api_key_harness().await;
    let shell = create_key_shell(&harness.app, "qa-adm-3").await;
    let (status, created, _) = install_key(&harness.app, &shell, "AIza-qa-adm-3", true).await;
    assert_eq!(status, StatusCode::OK);
    let id = created["id"].as_str().unwrap();
    let (_, list, _) = request(&harness.app, "GET", "/admin/v1/upstreams", None, None).await;
    let (_, detail, _) = request(
        &harness.app,
        "GET",
        &format!("/admin/v1/upstreams/{id}"),
        None,
        None,
    )
    .await;
    for value in [list, detail] {
        assert!(!value.to_string().contains("AIza-qa-adm-3"));
        assert!(value.to_string().contains("vertex"));
    }
}

#[tokio::test]
async fn qa_adm_4_destination_change_rechecks_the_stored_key() {
    let harness = spawn_api_key_harness().await;
    let shell = create_key_shell(&harness.app, "qa-adm-4").await;
    let (status, created, _) = install_key(&harness.app, &shell, "AIza-qa-adm-4", true).await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let expected_revision = created["spec_revision"].as_u64().unwrap() + 1;
    let id = created["id"].as_str().unwrap();
    let (status, _, headers) = request(
        &harness.app,
        "GET",
        &format!("/admin/v1/upstreams/{id}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let etag = headers.get("etag").unwrap().to_str().unwrap().to_owned();
    let probe_url = success_probe_server().await;
    let (status, updated, _) = request(
        &harness.app,
        "PUT",
        &format!("/admin/v1/upstreams/{id}/destination"),
        Some(json!({"base_url":probe_url})),
        Some(&etag),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["base_url"], probe_url);
    assert_eq!(updated["api_key_access"]["verified"], true);
    assert_eq!(updated["spec_revision"], expected_revision);
    let (status, persisted, _) = request(
        &harness.app,
        "GET",
        &format!("/admin/v1/upstreams/{id}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(persisted["base_url"], probe_url);
    assert_eq!(persisted["spec_revision"], expected_revision);
}

#[tokio::test]
async fn qa_adm_7_vertex_api_key_update_rejects_credential_json() {
    let harness = spawn_api_key_harness().await;
    let shell = create_key_shell(&harness.app, "qa-adm-7").await;
    let (status, value, _) = install_key(
        &harness.app,
        &shell,
        " {\"type\":\"service_account\"}",
        true,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert_eq!(value["error"], "invalid_input");
    assert_eq!(
        value["reason"],
        "Vertex API-key value must not be credential JSON"
    );
}

#[tokio::test]
async fn qa_adm_5_legacy_vertex_principal_hint_is_hidden_and_credential_cannot_be_replaced() {
    let harness = spawn_api_key_harness().await;
    let (status, created, headers) = request(
        &harness.app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "qa-adm-5",
            "kind": "vertex_credential",
            "project_id": "project-qa-adm-5",
            "location": "us-central1",
            "vertex_credential_type": "service_account",
        })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().parse().unwrap();
    let revision = created["spec_revision"].as_u64().unwrap();
    let principal = "old-service-account@example.test";
    harness
        .storage
        .write_api_key_access(
            id,
            revision,
            &ApiKeyAccessWrite {
                verified: false,
                key_class: ApiKeyClass::Unknown,
                key_hint: principal.to_owned(),
                api_key_id: None,
                needs_workspace: false,
                capabilities: ApiKeyCapabilities::not_checked(),
                remediation: Vec::new(),
                usage_report_state: None,
                provider: None,
                project_id: None,
                project_source: None,
                provider_report_state: None,
                provider_report_status_metadata: None,
                wif_principal: None,
                last_error: None,
                checked_at_unix_secs: None,
                last_attempt_at_unix_secs: 1_700_000_000,
            },
        )
        .await
        .unwrap();
    UpstreamStore::set_status(
        &*harness.storage,
        id,
        UpstreamStatusUpdate {
            last_apply_error: Some(Some(VERTEX_CREDENTIAL_INVALID_GRANT.to_owned())),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let uri = format!("/admin/v1/upstreams/{id}");
    let (status, stale, _) = request(
        &harness.app,
        "PATCH",
        &uri,
        Some(json!({"name":"not-current"})),
        Some("W/\"0\""),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(stale["error"], "stale_revision");
    let (status, replacement, _) = request(
        &harness.app,
        "PATCH",
        &uri,
        Some(json!({"name": "also-not-current", "google_credential": "{}"})),
        Some(headers["etag"].to_str().unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{replacement}");
    let before = harness.storage.get_by_id(id).await.unwrap().unwrap();
    assert_eq!(before.name, "qa-adm-5");
    assert_eq!(before.revision, revision);
    assert_eq!(
        before.last_apply_error.as_deref(),
        Some(VERTEX_CREDENTIAL_INVALID_GRANT)
    );
    for path in [&uri, "/admin/v1/upstreams"] {
        let (status, value, _) = request(&harness.app, "GET", path, None, None).await;
        assert_eq!(status, StatusCode::OK);
        let row = value["upstreams"]
            .as_array()
            .map_or(&value, |rows| &rows[0]);
        assert!(row.get("key_hint").is_none());
        assert!(row["vertex"].get("principal_hint").is_none());
        assert!(!row.to_string().contains(principal));
    }
}

#[tokio::test]
async fn google_credential_put_installs_and_switches_types_with_matching_json() {
    let harness = spawn_api_key_harness().await;
    let (status, shell, headers) = request(
        &harness.app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "test-google-credential-shell",
            "kind": "vertex_credential",
            "project_id": "fixture-project",
            "location": "global",
            "vertex_credential_type": "authorized_user",
        })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{shell}");
    let id = shell["id"].as_str().unwrap().parse().unwrap();
    let uri = format!("/admin/v1/upstreams/{id}/google-credential");
    let before = harness.storage.get_by_id(id).await.unwrap().unwrap();
    assert!(before.api_key_ciphertext.is_none());
    let etag = headers["etag"].to_str().unwrap();

    let credential = |quota: &str, refresh: &str| {
        json!({
            "type": "authorized_user",
            "client_id": "fixture-client",
            "client_secret": "fixture-client-secret",
            "refresh_token": refresh,
            "quota_project_id": quota,
        })
        .to_string()
    };
    let input = |kind: &str, value: String| {
        json!({
            "google_credential": value,
            "vertex_credential_type": kind,
            "skip_preflight": true,
        })
    };
    let first = input(
        "authorized_user",
        credential("quota-first", "fixture-refresh-first"),
    );
    let (status, unsupported, _) = request(
        &harness.app,
        "PUT",
        &uri,
        Some(input(
            "unknown-type",
            credential("quota-first", "fixture-refresh-first"),
        )),
        Some(etag),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{unsupported}");
    assert_eq!(unsupported["error"], "invalid_google_credential_request");
    assert_eq!(
        harness.storage.get_by_id(id).await.unwrap().unwrap(),
        before
    );
    let service_account = json!({
        "type": "service_account",
        "client_email": "fixture@fixture-project.iam.gserviceaccount.com",
        "private_key": include_str!("../../cc-lb-server/tests/fixtures/tls/key-a.pem"),
    })
    .to_string();
    for rejected in [
        input(
            "service_account",
            credential("quota-first", "fixture-refresh-first"),
        ),
        input("authorized_user", service_account.clone()),
    ] {
        let (status, body, _) =
            request(&harness.app, "PUT", &uri, Some(rejected), Some(etag)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["field"], "vertex_credential_type");
        assert_eq!(
            harness.storage.get_by_id(id).await.unwrap().unwrap(),
            before
        );
    }
    let (status, installed, headers) =
        request(&harness.app, "PUT", &uri, Some(first.clone()), Some(etag)).await;
    assert_eq!(status, StatusCode::OK, "{installed}");
    assert_eq!(installed["spec_revision"], before.revision + 1);
    assert_eq!(installed["vertex"]["quota_project_id"], "quota-first");
    assert_eq!(installed["vertex"]["credential_type"], "authorized_user");
    assert_eq!(headers["cache-control"], "no-store");
    let stored = harness.storage.get_by_id(id).await.unwrap().unwrap();
    assert!(
        stored
            .api_key_ciphertext
            .as_ref()
            .is_some_and(|bytes| !bytes.is_empty())
    );
    assert!(
        harness
            .storage
            .get_api_key_details(id)
            .await
            .unwrap()
            .unwrap()
            .key_hint
            .is_empty()
    );
    UpstreamStore::set_status(
        &*harness.storage,
        id,
        UpstreamStatusUpdate {
            last_apply_error: Some(Some(VERTEX_CREDENTIAL_INVALID_GRANT.to_owned())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let (status, stale, _) = request(&harness.app, "PUT", &uri, Some(first), Some(etag)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{stale}");
    let (status, replaced, _) = request(
        &harness.app,
        "PUT",
        &uri,
        Some(input("service_account", service_account)),
        Some(headers["etag"].to_str().unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{replaced}");
    assert_eq!(replaced["spec_revision"], stored.revision + 1);
    assert_eq!(replaced["vertex"]["credential_type"], "service_account");
    assert!(replaced["vertex"]["quota_project_id"].is_null());
    assert!(replaced["status"]["last_apply_error"].is_null());
    let after = harness.storage.get_by_id(id).await.unwrap().unwrap();
    let plaintext = harness
        .state
        .aead
        .decrypt(
            after.api_key_ciphertext.as_ref().unwrap(),
            &cc_lb_vertex_auth::vertex_credential_aad(&id.to_string()),
        )
        .unwrap();
    let stored_credential = cc_lb_vertex_auth::parse_credential(&plaintext).unwrap();
    assert_eq!(
        Some(stored_credential.credential_type()),
        after.vertex_credential_type
    );

    for body in [installed, replaced] {
        assert!(body.get("google_credential").is_none());
        assert!(body.get("key_hint").is_none());
        assert!(body["vertex"].get("principal_hint").is_none());
        let text = body.to_string();
        for private in [
            "fixture-client",
            "fixture-refresh-first",
            "fixture@fixture-project.iam.gserviceaccount.com",
        ] {
            assert!(!text.contains(private));
        }
    }
}

#[tokio::test]
async fn qa_adm_vertex_api_key_replacement_skip_preflight_updates_access_and_hint() {
    let harness = spawn_api_key_harness().await;
    let shell = create_key_shell(&harness.app, "qa-adm-api-key-replacement").await;
    let (status, created, _) =
        install_key(&harness.app, &shell, "AIza-old-vertex-key-1234", true).await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, replacement, _) =
        install_key(&harness.app, &created, "AIza-new-vertex-key-5678", true).await;
    assert_eq!(status, StatusCode::OK, "{replacement}");
    assert_eq!(replacement["api_key_access"]["verified"], false);
    assert_eq!(replacement["key_hint"], "...5678");
}

#[tokio::test]
async fn qa_adm_6_workspace_and_access_routes_are_allowlisted() {
    let harness = spawn_api_key_harness().await;
    let created = create_key_shell(&harness.app, "qa-adm-6").await;
    let id = created["id"].as_str().unwrap();
    let (workspaces, _, _) = request(
        &harness.app,
        "GET",
        &format!("/admin/v1/upstreams/{id}/workspaces"),
        None,
        None,
    )
    .await;
    assert!(matches!(
        workspaces,
        StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND
    ));
    let (access, _, _) = request(
        &harness.app,
        "GET",
        &format!("/admin/v1/upstreams/{id}/api-key-access"),
        None,
        None,
    )
    .await;
    assert_ne!(access, StatusCode::METHOD_NOT_ALLOWED);
}

#[derive(Clone)]
struct ProbeState(Arc<AtomicU16>);
async fn probe(State(state): State<ProbeState>) -> (StatusCode, &'static str) {
    match state.0.load(Ordering::Relaxed) {
        400 => (
            StatusCode::BAD_REQUEST,
            r#"{"error":{"reason":"PERMISSION_DENIED"}}"#,
        ),
        401 => (StatusCode::UNAUTHORIZED, ""),
        403 => (StatusCode::FORBIDDEN, ""),
        404 => (StatusCode::NOT_FOUND, ""),
        429 => (StatusCode::TOO_MANY_REQUESTS, ""),
        500 => (StatusCode::INTERNAL_SERVER_ERROR, ""),
        _ => (
            StatusCode::OK,
            r#"{"models":[{"name":"models/gemini-test"}]}"#,
        ),
    }
}

#[tokio::test]
async fn qa_err_4_vertex_preflight_maps_provider_statuses() {
    let harness = spawn_api_key_harness().await;
    let status = Arc::new(AtomicU16::new(400));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(
        axum::serve(
            listener,
            Router::new()
                .route("/{*path}", any(probe))
                .with_state(ProbeState(Arc::clone(&status))),
        )
        .into_future(),
    );
    let base = format!("http://{address}/");
    for (code, expected) in [
        (400, "ok"),
        (401, "rejected"),
        (403, "rejected"),
        (404, "ok"),
        (429, "ok"),
        (500, "unreachable"),
    ] {
        status.store(code, Ordering::Relaxed);
        let (_, value, _) = request(&harness.app, "POST", "/admin/v1/upstreams/preflight", Some(json!({"kind":"vertex_api_key","api_key_value":"AIza-qa-err-4","express":true,"base_url":base,"skip_preflight":true})), None).await;
        assert_eq!(value["verdict"], expected, "status {code}: {value}");
        if matches!(code, 400 | 404) {
            assert_eq!(
                value["capabilities"]["inference"], "unverified",
                "status {code}: {value}"
            );
        }
    }
    status.store(400, Ordering::Relaxed);
    let shell = create_key_shell(&harness.app, "qa-err-4-unverified-create").await;
    let id = shell["id"].as_str().unwrap();
    let (status, installed, _) = request(
        &harness.app,
        "PUT",
        &format!("/admin/v1/upstreams/{id}/api-key"),
        Some(json!({"api_key_value": "AIza-qa-err-4-create", "base_url": base})),
        Some("1"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{installed}");
    assert_eq!(installed["api_key_access"]["verified"], false);
}

/// #1366: a slow generation must not fail a valid credential. Preflight sends
/// only the free countTokens request; a generation endpoint that never
/// answers proves no generation request is made.
#[tokio::test]
async fn qa_err_4_vertex_preflight_sends_count_tokens_only() {
    #[derive(Clone)]
    struct Seen(Arc<std::sync::Mutex<Vec<String>>>);
    async fn record(
        State(seen): State<Seen>,
        request: Request<Body>,
    ) -> (StatusCode, &'static str) {
        let path = request.uri().path().to_owned();
        seen.0.lock().unwrap().push(path.clone());
        if path.ends_with(":countTokens") {
            return (StatusCode::OK, r#"{"totalTokens":1}"#);
        }
        std::future::pending::<()>().await;
        unreachable!()
    }
    let harness = spawn_api_key_harness().await;
    let seen = Seen(Arc::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(
        axum::serve(
            listener,
            Router::new()
                .route("/{*path}", any(record))
                .with_state(seen.clone()),
        )
        .into_future(),
    );
    let (status, shell, _) = request(
        &harness.app,
        "POST",
        "/admin/v1/upstreams",
        Some(json!({
            "name": "qa-err-4-count-only",
            "kind": "vertex_api_key",
            "project_id": "project-qa-err-4",
            "location": "us-central1",
        })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{shell}");
    let id = shell["id"].as_str().unwrap();
    let (status, installed, _) = request(
        &harness.app,
        "PUT",
        &format!("/admin/v1/upstreams/{id}/api-key"),
        Some(json!({
            "api_key_value": "AIza-qa-err-4-count-only",
            "base_url": format!("http://{address}/ignored"),
        })),
        Some("1"),
    )
    .await;
    assert_eq!(installed["base_url"], format!("http://{address}/"));
    assert_eq!(status, StatusCode::OK, "{installed}");
    assert_eq!(
        *seen.0.lock().unwrap(),
        [
            "/v1beta1/projects/project-qa-err-4/locations/us-central1/publishers/google/models/gemini-3.5-flash:countTokens"
        ]
    );
}

#[tokio::test]
async fn qa_adm_vertex_unreachable_key_install_uses_probe_remediation() {
    let harness = spawn_api_key_harness().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let base = format!("http://{address}/");
    let shell = create_key_shell(&harness.app, "qa-adm-vertex-unreachable").await;
    let id = shell["id"].as_str().unwrap();
    let (status, value, _) = request(
        &harness.app,
        "PUT",
        &format!("/admin/v1/upstreams/{id}/api-key"),
        Some(json!({
            "api_key_value": "AIza-qa-adm-vertex-unreachable",
            "base_url": base,
        })),
        Some("1"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{value}");
    assert_eq!(value["error"]["code"], "probe_unreachable");
}
