use crate::config_admin_common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cc_lb_admin::AdminState;
use cc_lb_config::Config;
use config_admin_common::{TOKEN, app, authed_json, temp_storage, test_state};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

async fn mutate(
    state: &AdminState,
    method: &str,
    uri: &str,
    revision: u64,
    body: Value,
) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Authorization", format!("Bearer {TOKEN}"))
        .header("If-Match", format!("W/\"{revision}\""))
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();
    let response = app(state.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let raw = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&raw).expect("mutation JSON"))
}

async fn create_principal(state: &AdminState, name: &str) -> (String, u64) {
    let (status, _, body, _) = authed_json(
        app(state.clone()),
        "POST",
        "/admin/v1/principals",
        Some(json!({"name": name, "kind": "machine"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    (
        format!("/admin/v1/principals/{}", body["id"].as_str().unwrap()),
        body["revision"].as_u64().unwrap(),
    )
}

#[tokio::test]
async fn keepalive_requires_its_own_route_and_preserves_other_principal_fields() {
    use cc_lb_storage_api::PrincipalStore;

    let (_dir, storage) = temp_storage().await;
    let state = test_state(Config::default(), Some(storage.clone()));
    for keepalive in [json!(null), json!({"enabled": true})] {
        let (status, _, body, _) = authed_json(
            app(state.clone()),
            "POST",
            "/admin/v1/principals",
            Some(json!({"name": "kp-roundtrip", "kind": "machine", "cache_keepalive": keepalive})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["field"], "cache_keepalive");
        assert!(storage.get_by_name("kp-roundtrip").await.unwrap().is_none());
    }

    let (uri, revision) = create_principal(&state, "kp-roundtrip").await;
    for keepalive in [json!(null), json!({"enabled": true})] {
        let (status, rejected) = mutate(
            &state,
            "PATCH",
            &uri,
            revision,
            json!({"name": "forbidden-rename", "cache_keepalive": keepalive, "nam": "unknown"}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
        assert_eq!(rejected["field"], "cache_keepalive");
        let stored = storage.get_by_name("kp-roundtrip").await.unwrap().unwrap();
        assert_eq!(stored.revision, revision);
        assert!(stored.cache_keepalive.is_none());
    }

    let keepalive_uri = format!("{uri}/cache-keepalive");
    let config = json!({
        "cache_keepalive": {
            "enabled": true,
            "refresh_lead_time_5m_secs": 42,
            "max_refreshes_per_session": 5,
            "min_cache_tokens": 12345
        }
    });
    let (status, _, _, _) = authed_json(
        app(state.clone()),
        "PUT",
        &keepalive_uri,
        Some(config.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
    let (status, configured) = mutate(&state, "PUT", &keepalive_uri, revision, config).await;
    assert_eq!(status, StatusCode::OK, "{configured}");
    assert_eq!(configured["revision"], revision + 1);
    let (status, _, detail, _) = authed_json(app(state.clone()), "GET", &uri, None).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["cache_keepalive"]["snapshot_max_bytes"], 8_388_608);
    assert_eq!(detail["cache_keepalive"]["enabled"], true);
    assert_eq!(detail["cache_keepalive"]["refresh_lead_time_5m_secs"], 42);
    assert_eq!(detail["cache_keepalive"]["max_refreshes_per_session"], 5);
    assert_eq!(detail["cache_keepalive"]["min_cache_tokens"], 12_345);

    let (status, renamed) = mutate(
        &state,
        "PATCH",
        &uri,
        revision + 1,
        json!({"name": "kp-renamed"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{renamed}");
    assert_eq!(renamed["name"], "kp-renamed");
    assert_eq!(renamed["cache_keepalive"], detail["cache_keepalive"]);

    let clear = json!({"cache_keepalive": null});
    let (status, _) = mutate(&state, "PUT", &keepalive_uri, revision, clear.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, cleared) = mutate(&state, "PUT", &keepalive_uri, revision + 2, clear).await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert!(cleared.get("cache_keepalive").is_none());
    assert_eq!(cleared["name"], "kp-renamed");
}

#[tokio::test]
async fn cache_keepalive_put_rejects_non_null_llm_judge() {
    let (_dir, storage) = temp_storage().await;
    let state = test_state(Config::default(), Some(storage));
    let (uri, revision) = create_principal(&state, "kp-judge").await;
    let keepalive_uri = format!("{uri}/cache-keepalive");
    let (status, body) = mutate(
        &state,
        "PUT",
        &keepalive_uri,
        revision,
        json!({
            "cache_keepalive": {
                "enabled": true,
                "classifier": {
                    "llm_judge": {
                        "provider": "anthropic",
                        "model": "claude-haiku-4-5",
                        "api_key_secret_ref": "secret://judge"
                    }
                }
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "unsupported_cache_keepalive_llm_judge");
    assert_eq!(body["field"], "cache_keepalive.classifier.llm_judge");

    let (status, body) = mutate(
        &state,
        "PUT",
        &keepalive_uri,
        revision,
        json!({
            "cache_keepalive": {
                "enabled": true,
                "classifier": { "llm_judge": null }
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["cache_keepalive"]["classifier"]
            .get("llm_judge")
            .is_none()
    );
}

/// A dropped `max_refreshes` would store the default of four refreshes.
#[tokio::test]
async fn put_refuses_unknown_nested_fields() {
    use cc_lb_storage_api::PrincipalStore;

    let (_dir, storage) = temp_storage().await;
    let state = test_state(Config::default(), Some(storage.clone()));
    let (uri, revision) = create_principal(&state, "kp-strict").await;
    let keepalive_uri = format!("{uri}/cache-keepalive");
    let config = json!({ "cache_keepalive": { "enabled": true, "max_refreshes_per_session": 2 } });
    let (status, stored) = mutate(&state, "PUT", &keepalive_uri, revision, config).await;
    assert_eq!(status, StatusCode::OK, "{stored}");
    let revision = revision + 1;

    for (keepalive, field) in [
        (
            json!({ "enabled": true, "max_refreshes": 1 }),
            "max_refreshes",
        ),
        (
            json!({ "enabled": true, "max_refreshes": null }),
            "max_refreshes",
        ),
        (
            json!({ "enabled": true, "classifier": { "extra_tools": ["ask"] } }),
            "extra_tools",
        ),
    ] {
        let body = json!({ "cache_keepalive": keepalive });
        let (status, refused) = mutate(&state, "PUT", &keepalive_uri, revision, body.clone()).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{body}: {refused}"
        );
        assert_eq!(refused["error"], "validation_failed", "{body}: {refused}");
        assert_eq!(refused["field"], field, "{body}: {refused}");
    }
    let principal = storage.get_by_name("kp-strict").await.unwrap().unwrap();
    assert_eq!(principal.revision, revision);
    assert_eq!(
        serde_json::to_value(&principal.cache_keepalive).unwrap(),
        stored["cache_keepalive"]
    );

    // The configuration a GET returns can be sent back unchanged.
    let (_, _, detail, _) = authed_json(app(state.clone()), "GET", &uri, None).await;
    let unchanged = json!({ "cache_keepalive": detail["cache_keepalive"] });
    let (status, body) = mutate(&state, "PUT", &keepalive_uri, revision, unchanged).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["cache_keepalive"], detail["cache_keepalive"]);
}
