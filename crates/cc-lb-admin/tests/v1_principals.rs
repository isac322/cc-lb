use crate::admin_test_common;

use std::sync::Arc;
use std::time::Duration;

use axum::http::{StatusCode, header};
use cc_lb_clock::TestClock;
use cc_lb_storage_api::{
    AuditQueryScope, AuditStore, PluginChainEntryInput, PluginRegistryStore, PluginSlotKind,
    WasmBlob, WasmRegistryEntryInput,
};
use serde_json::{Value, json};

#[tokio::test]
async fn create_201_with_etag_and_location() {
    let server = admin_test_common::spawn_admin_server().await;

    let (status, headers, body) = server
        .client
        .post_json(
            "/admin/v1/principals",
            json!({
                "name": "alpha",
                "kind": "machine",
                "allowed_models": ["claude-3-*"],
                "default_limits": []
            }),
        )
        .await;

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["name"], "alpha");
    assert_eq!(body["kind"], "machine");
    assert_eq!(body["enabled"], true);
    let revision = body["revision"].as_u64().unwrap();
    let id = body["id"].as_str().unwrap();
    assert_eq!(
        server
            .client
            .header_str(&headers, header::LOCATION.as_str()),
        format!("/admin/v1/principals/{id}")
    );
    assert_eq!(
        server.client.header_str(&headers, header::ETAG.as_str()),
        format!("W/\"{revision}\"")
    );
}

#[tokio::test]
async fn list_paginates_with_x_total_count() {
    let server = admin_test_common::spawn_admin_server().await;
    for name in ["alpha", "bravo", "charlie"] {
        server
            .client
            .post_json(
                "/admin/v1/principals",
                json!({ "name": name, "kind": "machine", "allowed_models": [], "default_limits": [] }),
            )
            .await;
    }

    let (status, headers, body) = server
        .client
        .get("/admin/v1/principals?after=1&limit=1")
        .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(server.client.header_str(&headers, "x-total-count"), "3");
    assert_eq!(body["principals"].as_array().unwrap().len(), 1);
    assert_eq!(body["principals"][0]["name"], "bravo");
}

#[tokio::test]
async fn get_returns_etag_with_weak_revision() {
    let server = admin_test_common::spawn_admin_server().await;
    let (_, _, created) = create_principal(&server.client, "alpha").await;
    let id = created_id(&created);
    let revision = created["revision"].as_u64().unwrap();

    let (status, headers, body) = server
        .client
        .get(&format!("/admin/v1/principals/{id}"))
        .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], id);
    assert_eq!(
        server.client.header_str(&headers, header::ETAG.as_str()),
        format!("W/\"{revision}\"")
    );
}

#[tokio::test]
async fn get_allowed_models_returns_state_with_etag() {
    let server = admin_test_common::spawn_admin_server().await;
    let (_, headers, created) = server
        .client
        .post_json(
            "/admin/v1/principals",
            json!({
                "name": "model-reader",
                "kind": "machine",
                "allowed_models": ["claude-haiku-*"],
                "default_limits": []
            }),
        )
        .await;
    let id = created_id(&created);
    let etag = server.client.header_str(&headers, header::ETAG.as_str());

    let (status, headers, body) = server
        .client
        .get(&format!("/admin/v1/principals/{id}/allowed_models"))
        .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["models"], json!(["claude-haiku-*"]));
    assert_eq!(
        server.client.header_str(&headers, header::ETAG.as_str()),
        etag
    );
}

#[tokio::test]
async fn update_correct_if_match_bumps_revision() {
    let server = admin_test_common::spawn_admin_server().await;
    let (_, headers, created) = create_principal(&server.client, "alpha").await;
    let id = created_id(&created);
    let etag = server.client.header_str(&headers, header::ETAG.as_str());

    let (status, headers, body) = server
        .client
        .json(
            "PATCH",
            &format!("/admin/v1/principals/{id}"),
            Some(json!({ "name": "alpha-renamed", "allowed_upstreams": ["11111111-1111-1111-1111-111111111111"] })),
            &[(header::IF_MATCH.as_str(), etag)],
        )
        .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["name"], "alpha-renamed");
    assert_eq!(
        body["allowed_upstreams"],
        json!(["11111111-1111-1111-1111-111111111111"])
    );
    let revision = body["revision"].as_u64().unwrap();
    assert_eq!(
        server.client.header_str(&headers, header::ETAG.as_str()),
        format!("W/\"{revision}\"")
    );
}

#[tokio::test]
async fn update_endpoints_audit_distinct_concrete_routes() {
    let server = admin_test_common::spawn_admin_server().await;
    let (_, headers, created) = create_principal(&server.client, "audit-routes").await;
    let id = created_id(&created);
    let etag = server.client.header_str(&headers, header::ETAG.as_str());
    let principal_route = format!("/admin/v1/principals/{id}");
    let allowed_models_route = format!("{principal_route}/allowed_models");

    let (status, _, updated) = server
        .client
        .json(
            "PATCH",
            &principal_route,
            Some(json!({ "name": "audit-routes-renamed" })),
            &[(header::IF_MATCH.as_str(), etag)],
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, _) = server
        .client
        .put_json(
            &allowed_models_route,
            json!({
                "models": ["claude-audit-*"],
                "expected_revision": updated["revision"]
            }),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let entries = server
        .storage
        .query_recent_audit(AuditQueryScope::Principal(&id), 0, u64::MAX, 20, false)
        .await
        .unwrap();
    assert!(entries.iter().any(|entry| {
        entry.route == principal_route
            && entry.admin_action.as_deref().is_some_and(|action| {
                action.contains("principal_update") && action.contains("name")
            })
    }));
    assert!(entries.iter().any(|entry| {
        entry.route == allowed_models_route
            && entry.admin_action.as_deref().is_some_and(|action| {
                action.contains("principal_update") && action.contains("allowed_models")
            })
    }));

    assert!(
        entries
            .iter()
            .all(|entry| entry.route != "/admin/v1/principals/{id}")
    );
}

#[tokio::test]
async fn allowed_upstreams_round_trips_through_create_patch_and_get() {
    let server = admin_test_common::spawn_admin_server().await;
    let first_upstream = "11111111-1111-1111-1111-111111111111";
    let second_upstream = "22222222-2222-2222-2222-222222222222";
    let (_, headers, created) = server
        .client
        .post_json(
            "/admin/v1/principals",
            json!({
                "name": "alpha",
                "kind": "machine",
                "allowed_models": [],
                "allowed_upstreams": [first_upstream],
                "default_limits": []
            }),
        )
        .await;
    let id = created_id(&created);
    let etag = server.client.header_str(&headers, header::ETAG.as_str());

    let (status, _, body) = server
        .client
        .get(&format!("/admin/v1/principals/{id}"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["allowed_upstreams"], json!([first_upstream]));

    let (status, headers, body) = server
        .client
        .json(
            "PATCH",
            &format!("/admin/v1/principals/{id}"),
            Some(json!({ "allowed_upstreams": [second_upstream] })),
            &[(header::IF_MATCH.as_str(), etag)],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["allowed_upstreams"], json!([second_upstream]));
    let revision = body["revision"].as_u64().unwrap();

    let (status, _, body) = server
        .client
        .get(&format!("/admin/v1/principals/{id}"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["allowed_upstreams"], json!([second_upstream]));
    assert_eq!(
        server.client.header_str(&headers, header::ETAG.as_str()),
        format!("W/\"{revision}\"")
    );
}

#[tokio::test]
async fn update_stale_if_match_returns_conflict() {
    let clock = Arc::new(TestClock::new_at_secs(1_700_000_000));
    let server = admin_test_common::spawn_admin_server_with_clock(clock.clone()).await;
    let (_, headers, created) = create_principal(&server.client, "alpha").await;
    let id = created_id(&created);
    let etag = server
        .client
        .header_str(&headers, header::ETAG.as_str())
        .to_owned();
    clock.advance(Duration::from_secs(1));
    let (status, _, first_update) = server
        .client
        .json(
            "PATCH",
            &format!("/admin/v1/principals/{id}"),
            Some(json!({ "name": "alpha-one" })),
            &[(header::IF_MATCH.as_str(), etag.as_str())],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let current_revision = first_update["revision"].as_u64().unwrap();

    let (status, _, body) = server
        .client
        .json(
            "PATCH",
            &format!("/admin/v1/principals/{id}"),
            Some(json!({ "name": "alpha-two" })),
            &[(header::IF_MATCH.as_str(), etag.as_str())],
        )
        .await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body,
        json!({ "error": "stale_revision", "current_revision": current_revision })
    );
    assert!(current_revision > created["revision"].as_u64().unwrap());
}

#[tokio::test]
async fn update_without_if_match_returns_428() {
    let server = admin_test_common::spawn_admin_server().await;
    let (_, _, created) = create_principal(&server.client, "alpha").await;
    let id = created_id(&created);

    let (status, _, body) = server
        .client
        .json(
            "PATCH",
            &format!("/admin/v1/principals/{id}"),
            Some(json!({ "name": "alpha-renamed" })),
            &[],
        )
        .await;

    assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
    assert_eq!(body["error"], "if_match_required");
}

#[tokio::test]
async fn enable_disable_persists_and_audits() {
    let server = admin_test_common::spawn_admin_server().await;
    let (_, headers, created) = create_principal(&server.client, "alpha").await;
    let id = created_id(&created);
    let etag = server
        .client
        .header_str(&headers, header::ETAG.as_str())
        .to_owned();

    let (status, headers, body) = server
        .client
        .post_with_if_match(&format!("/admin/v1/principals/{id}/disable"), &etag)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["enabled"], false);
    let etag = server
        .client
        .header_str(&headers, header::ETAG.as_str())
        .to_owned();

    let (status, _, body) = server
        .client
        .post_with_if_match(&format!("/admin/v1/principals/{id}/enable"), &etag)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["enabled"], true);
    assert!(body["revision"].as_u64().unwrap() > 0);

    let entries = server
        .storage
        .query_recent_audit(AuditQueryScope::Principal(&id), 0, u64::MAX, 20, false)
        .await
        .unwrap();
    assert!(
        entries
            .iter()
            .filter_map(|entry| entry.admin_action.as_deref())
            .any(|action| action.contains("principal_update") && action.contains("enabled"))
    );
}

#[tokio::test]
async fn delete_principal_cascades_owned_plugin_chains() {
    let server = admin_test_common::spawn_admin_server().await;
    let (_, headers, created) = create_principal(&server.client, "alpha").await;
    let id = created_id(&created);
    let principal_route = format!("/admin/v1/principals/{id}");
    let etag = server
        .client
        .header_str(&headers, header::ETAG.as_str())
        .to_owned();
    let principal_id = id.parse().unwrap();
    let (registry, _) = server
        .storage
        .persist_wasm_upload(
            WasmBlob {
                sha256: [7; 32],
                bytes: b"wasm".to_vec(),
                size_bytes: 4,
            },
            WasmRegistryEntryInput {
                name: "filter-plugin".to_owned(),
                version: None,
                original_filename: "filter.wasm".to_owned(),
                label: None,
                uploaded_at_unix_secs: 1,
                uploaded_by_admin_id: principal_id,
                description: "filter plugin".to_owned(),
                usage: "test fixture".to_owned(),
                hook_metadata: Default::default(),
                supported_slots: vec![PluginSlotKind::Router],
            },
        )
        .await
        .unwrap();
    server
        .storage
        .insert_chain_entry(PluginChainEntryInput {
            principal_id,
            slot: PluginSlotKind::Router,
            order: 1000,
            wasm_registry_id: registry.id,
            config: json!({}),
        })
        .await
        .unwrap();

    let (status, _, body) = server.client.delete(&principal_route, &etag).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(body, Value::Null);
    assert!(
        server
            .storage
            .list_chain_for_principal(principal_id, PluginSlotKind::Router)
            .await
            .unwrap()
            .is_empty()
    );

    let (status, _, body) = server.client.get(&principal_route).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "unknown_principal");

    let entries = server
        .storage
        .query_recent_audit(AuditQueryScope::Principal(&id), 0, u64::MAX, 20, false)
        .await
        .unwrap();
    assert!(entries.iter().any(|entry| {
        entry.route == principal_route
            && entry
                .admin_action
                .as_deref()
                .is_some_and(|action| action.starts_with("principal_delete"))
    }));
}

#[tokio::test]
async fn recreate_after_delete_returns_created_then_name_conflict() {
    let server = admin_test_common::spawn_admin_server().await;
    let (status, headers, first) = create_principal(&server.client, "primary").await;
    assert_eq!(status, StatusCode::CREATED);
    let first_id = created_id(&first);
    let first_etag = server
        .client
        .header_str(&headers, header::ETAG.as_str())
        .to_owned();

    let (status, _, body) = server
        .client
        .delete(&format!("/admin/v1/principals/{first_id}"), &first_etag)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(body, Value::Null);

    let (status, _, body) = server.client.get("/admin/v1/principals").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body["principals"]
            .as_array()
            .unwrap()
            .iter()
            .all(|principal| principal["id"] != first_id)
    );

    let (status, _, second) = create_principal(&server.client, "primary").await;
    assert_eq!(status, StatusCode::CREATED);
    let second_id = created_id(&second);
    assert_ne!(second_id, first_id);

    let (status, _, conflict) = create_principal(&server.client, "primary").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(conflict["error"], "principal_name_conflict");
    assert_eq!(conflict["existing_principal_id"], second_id);
}

#[tokio::test]
async fn concurrent_same_name_create_has_one_winner() {
    let server = admin_test_common::spawn_admin_server().await;
    let (left, right) = tokio::join!(
        create_principal(&server.client, "concurrent-name"),
        create_principal(&server.client, "concurrent-name")
    );
    let (created, conflict) = if left.0 == StatusCode::CREATED {
        (&left, &right)
    } else {
        (&right, &left)
    };

    assert_eq!(created.0, StatusCode::CREATED);
    assert_eq!(conflict.0, StatusCode::CONFLICT);
    assert_eq!(conflict.2["error"], "principal_name_conflict");
    assert_eq!(conflict.2["existing_principal_id"], created.2["id"]);
}

async fn create_principal(
    client: &admin_test_common::AdminClient,
    name: &str,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    client
        .post_json(
            "/admin/v1/principals",
            json!({ "name": name, "kind": "machine", "allowed_models": [], "default_limits": [] }),
        )
        .await
}

fn created_id(body: &Value) -> String {
    body["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn create_and_update_validate_default_limits_window_and_cap() {
    let server = admin_test_common::spawn_admin_server().await;

    for (label, invalid_limit, expected_field) in [
        (
            "over-max-window",
            json!({ "kind": "requests", "window_secs": 604_801, "cap_micros": 10 }),
            "default_limits[0].window_secs",
        ),
        (
            "zero-window",
            json!({ "kind": "requests", "window_secs": 0, "cap_micros": 10 }),
            "default_limits[0].window_secs",
        ),
        (
            "negative-cap",
            json!({ "kind": "cost_usd", "window_secs": 60, "cap_micros": -1 }),
            "default_limits[0].cap_micros",
        ),
    ] {
        let (status, _, body) = server
            .client
            .post_json(
                "/admin/v1/principals",
                json!({
                    "name": format!("bad-create-{label}"),
                    "kind": "machine",
                    "allowed_models": [],
                    "default_limits": [invalid_limit]
                }),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{label}: {body}");
        assert_eq!(body["error"], "invalid_input");
        assert_eq!(body["field"], expected_field);
    }

    // Exact 7-day bound is accepted on create.
    let (status, headers, created) = server
        .client
        .post_json(
            "/admin/v1/principals",
            json!({
                "name": "valid-7d-principal",
                "kind": "machine",
                "allowed_models": [],
                "default_limits": [
                    { "kind": "requests", "window_secs": 604_800, "cap_micros": 100 }
                ]
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created_id(&created);
    let etag = server
        .client
        .header_str(&headers, header::ETAG.as_str())
        .to_owned();

    // Update rejects out-of-bounds window and preserves revision.
    let (status, _, body) = server
        .client
        .json(
            "PATCH",
            &format!("/admin/v1/principals/{id}"),
            Some(json!({
                "default_limits": [
                    { "kind": "requests", "window_secs": 604_801, "cap_micros": 100 }
                ]
            })),
            &[(header::IF_MATCH.as_str(), etag.as_str())],
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "invalid_input");
    assert_eq!(body["field"], "default_limits[0].window_secs");
}

#[tokio::test]
async fn list_returns_exact_total_count_beyond_page_limit_and_excludes_deleted() {
    let server = admin_test_common::spawn_admin_server().await;
    let mut created_ids = Vec::new();
    for name in ["p-01", "p-02", "p-03", "p-04", "p-05", "p-06"] {
        let (status, headers, body) = create_principal(&server.client, name).await;
        assert_eq!(status, StatusCode::CREATED);
        created_ids.push((
            body["id"].as_str().unwrap().to_owned(),
            server
                .client
                .header_str(&headers, header::ETAG.as_str())
                .to_owned(),
        ));
    }
    let (deleted_id, deleted_etag) = &created_ids[0];
    let (delete_status, _, _) = server
        .client
        .delete(&format!("/admin/v1/principals/{deleted_id}"), deleted_etag)
        .await;
    assert_eq!(delete_status, StatusCode::NO_CONTENT);

    let (status, headers, body) = server
        .client
        .get("/admin/v1/principals?after=1&limit=2")
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(server.client.header_str(&headers, "x-total-count"), "5");
    assert_eq!(body["principals"].as_array().unwrap().len(), 2);
}

/// A misspelled restriction would otherwise create an unrestricted principal.
#[tokio::test]
async fn create_refuses_unknown_fields_and_creates_nothing() {
    let server = admin_test_common::spawn_admin_server().await;
    for (field, value) in [
        ("allowed_model", json!(["claude-3-*"])),
        (
            "default_limit",
            json!([{ "kind": "requests", "window_secs": 60, "cap_micros": 1 }]),
        ),
        ("enabled", json!(false)),
    ] {
        let mut request = json!({ "name": "misspelled", "kind": "machine" });
        request[field] = value;
        server
            .assert_field_refused("POST", "/admin/v1/principals", request, None, Some(field))
            .await;
    }
    let mut request = json!({ "name": "misspelled", "kind": "machine" });
    request["default_limits"] = limit_with_unknown_field();
    server
        .assert_field_refused("POST", "/admin/v1/principals", request, None, Some("model"))
        .await;
    let (status, _, body) = server
        .client
        .post_json(
            "/admin/v1/principals",
            json!({ "name": "misspelled", "kind": "machine", "cache_keepalive": {} }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["field"], "cache_keepalive");

    let (_, headers, _) = server.client.get("/admin/v1/principals").await;
    assert_eq!(server.client.header_str(&headers, "x-total-count"), "0");
}

/// A limit has no model filter; dropping it would limit every model.
fn limit_with_unknown_field() -> Value {
    json!([{ "kind": "requests", "window_secs": 60, "cap_micros": 1, "model": "claude-3-*" }])
}

async fn patch(
    server: &admin_test_common::SpawnedAdminServer,
    path: &str,
    etag: &str,
    body: Value,
) -> (StatusCode, Value) {
    let (status, _, body) = server
        .client
        .json(
            "PATCH",
            path,
            Some(body),
            &[(header::IF_MATCH.as_str(), etag)],
        )
        .await;
    (status, body)
}

/// The path, `ETag` and body of a principal.
async fn read_principal(
    server: &admin_test_common::SpawnedAdminServer,
    path: &str,
) -> (String, Value) {
    let (status, headers, body) = server.client.get(path).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let etag = server
        .client
        .header_str(&headers, header::ETAG.as_str())
        .to_owned();
    (etag, body)
}

#[tokio::test]
async fn update_refuses_unknown_fields() {
    let server = admin_test_common::spawn_admin_server().await;
    let (_, _, created) = create_principal(&server.client, "strict").await;
    let path = format!("/admin/v1/principals/{}", created_id(&created));
    let (etag, before) = read_principal(&server, &path).await;

    for (body, field) in [
        (json!({ "allowed_model": ["claude-3-*"] }), "allowed_model"),
        (json!({ "allowed_model": null }), "allowed_model"),
        (
            json!({ "name": "renamed", "expected_revision": 1 }),
            "expected_revision",
        ),
        (
            json!({ "default_limits": limit_with_unknown_field() }),
            "model",
        ),
    ] {
        // The body is judged before the precondition, as on the other routes.
        for if_match in [Some(etag.as_str()), None] {
            server
                .assert_field_refused("PATCH", &path, body.clone(), if_match, Some(field))
                .await;
        }
    }
    assert_eq!(read_principal(&server, &path).await, (etag, before));
}

/// `GET` returns these fields, so an unchanged value is accepted. A changed one
/// would otherwise answer `200` without any effect.
#[tokio::test]
async fn update_refuses_changed_read_only_fields() {
    let server = admin_test_common::spawn_admin_server().await;
    let (_, _, created) = create_principal(&server.client, "read-only").await;
    let id = created_id(&created);
    let path = format!("/admin/v1/principals/{id}");
    let (etag, before) = read_principal(&server, &path).await;

    for (body, field) in [
        (json!({ "enabled": false }), "enabled"),
        (json!({ "name": "new", "enabled": false }), "enabled"),
        (json!({ "kind": "admin" }), "kind"),
        (json!({ "id": uuid::Uuid::new_v4() }), "id"),
    ] {
        let refused = server
            .assert_field_refused("PATCH", &path, body, Some(&etag), Some(field))
            .await;
        if field == "enabled" {
            let message = refused["message"].as_str().unwrap();
            assert!(message.contains("/disable"), "{message}");
        }
    }
    assert_eq!(
        read_principal(&server, &path).await,
        (etag.clone(), before.clone())
    );

    let disable = json!({ "enabled": false });
    let (status, _, body) = server
        .client
        .json("PATCH", &path, Some(disable.clone()), &[])
        .await;
    assert_eq!(status, StatusCode::PRECONDITION_REQUIRED, "{body}");
    let (status, body) = patch(&server, &path, "W/\"999\"", disable.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "stale_revision");
    assert_eq!(body["current_revision"], before["revision"]);

    // `null` counts as not sent.
    let (status, body) = patch(
        &server,
        &path,
        &etag,
        json!({ "name": "renamed", "enabled": null, "kind": null, "id": null, "revision": null }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "renamed");

    // A deleted principal takes other updates, but no change without effect.
    let (etag, before) = read_principal(&server, &path).await;
    let (status, _, _) = server.client.delete(&path, &etag).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let deleted = format!("W/\"{}\"", before["revision"].as_u64().unwrap() + 1);
    server
        .assert_field_refused(
            "PATCH",
            &path,
            disable.clone(),
            Some(&deleted),
            Some("enabled"),
        )
        .await;
    let (status, body) = patch(&server, &path, &etag, disable.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, body) = patch(&server, &path, &deleted, json!({ "enabled": true })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let unknown = format!("/admin/v1/principals/{}", uuid::Uuid::new_v4());
    let (status, body) = patch(&server, &unknown, &etag, disable).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

#[tokio::test]
async fn allowed_models_refuses_unknown_fields() {
    let server = admin_test_common::spawn_admin_server().await;
    let (_, _, created) = create_principal(&server.client, "strict-models").await;
    let path = format!("/admin/v1/principals/{}", created_id(&created));
    let before = read_principal(&server, &path).await;
    server
        .assert_field_refused(
            "PUT",
            &format!("{path}/allowed_models"),
            json!({
                "models": [],
                "expected_revision": created["revision"],
                "model": ["claude-3-*"],
            }),
            None,
            Some("model"),
        )
        .await;
    assert_eq!(read_principal(&server, &path).await, before);
}

#[tokio::test]
async fn update_still_accepts_the_body_of_a_get() {
    let server = admin_test_common::spawn_admin_server().await;
    let upstream = admin_test_common::create_connected_oauth_upstream(&server, "echo-target").await;
    let (status, _, created) = server
        .client
        .post_json(
            "/admin/v1/principals",
            json!({
                "name": "echo",
                "kind": "human",
                "allowed_models": ["claude-3-*"],
                "allowed_upstreams": [upstream],
                "default_limits": [{ "kind": "requests", "window_secs": 60, "cap_micros": 1 }],
                "openai_oauth_compat": { "store_true": "reject" },
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created_id(&created);
    let path = format!("/admin/v1/principals/{id}");
    let without_revision = |body: &Value| {
        let mut body = body.clone();
        body.as_object_mut().unwrap().remove("revision");
        body
    };

    for enabled in [true, false] {
        let (etag, current) = read_principal(&server, &path).await;
        assert_eq!(current["enabled"], enabled);
        let (status, unchanged) = patch(&server, &path, &etag, current.clone()).await;
        assert_eq!(status, StatusCode::OK, "{unchanged}");
        assert_eq!(without_revision(&unchanged), without_revision(&current));

        let (etag, _) = read_principal(&server, &path).await;
        let mut renamed = current.clone();
        renamed["name"] = json!(format!("echo-renamed-{enabled}"));
        // The body still holds the revision of the first GET.
        let (status, body) = patch(&server, &path, &etag, renamed.clone()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(without_revision(&body), without_revision(&renamed));

        let (etag, _) = read_principal(&server, &path).await;
        let (status, _, body) = server
            .client
            .post_with_if_match(&format!("{path}/disable"), &etag)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
}

#[tokio::test]
async fn allowed_models_still_accepts_the_body_of_a_get() {
    let server = admin_test_common::spawn_admin_server().await;
    let (_, _, created) = create_principal(&server.client, "echo-models").await;
    let path = format!(
        "/admin/v1/principals/{}/allowed_models",
        created_id(&created)
    );
    let (_, _, mut body) = server.client.get(&path).await;
    body["expected_revision"] = body["revision"].clone();
    body["models"] = json!(["claude-3-*"]);

    let (status, _, updated) = server.client.put_json(&path, body.clone(), None).await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["allowed_models"], json!(["claude-3-*"]));

    // `expected_revision` decides, not `revision`.
    body["revision"] = updated["revision"].clone();
    let (status, _, stale) = server.client.put_json(&path, body, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{stale}");
    assert_eq!(stale["error"], "stale_revision", "{stale}");
}

/// Only requests are strict. A newer replica may have written a field this
/// version does not know.
#[tokio::test]
async fn stored_rows_with_extra_keys_still_load() {
    let server = admin_test_common::spawn_admin_server().await;
    let (principal, upstream) = seed_rows_with_nested_objects(server.storage.as_ref()).await;
    for statement in [
        "UPDATE principals_v1 SET default_limits = json_set(default_limits, '$[0].later', 1), \
         cache_keepalive_json = json_set(cache_keepalive_json, '$.later', 1, '$.classifier.later', 1)",
        "UPDATE upstream_spec_v1 SET warmup_dialect_plugin = json_set(warmup_dialect_plugin, '$.later', 1)",
    ] {
        let updated = sqlx::query(statement).execute(server.storage.pool()).await;
        assert_eq!(updated.unwrap().rows_affected(), 1, "{statement}");
    }
    assert_rows_load(server.storage.clone(), principal, upstream).await;
}

#[tokio::test]
async fn stored_rows_with_extra_keys_still_load_postgres() {
    admin_test_common::run_on_postgres(|storage| async move {
        let (principal, upstream) = seed_rows_with_nested_objects(storage.as_ref()).await;
        for statement in [
            "UPDATE principals_v1 SET \
             default_limits = jsonb_set(default_limits, '{0,later}', '1'), \
             cache_keepalive = jsonb_set(jsonb_set(cache_keepalive, '{later}', '1'), '{classifier,later}', '1')",
            "UPDATE upstream_spec_v1 SET warmup_dialect_plugin = jsonb_set(warmup_dialect_plugin, '{later}', '1')",
        ] {
            let updated = sqlx::query(statement).execute(storage.pool()).await;
            assert_eq!(updated.unwrap().rows_affected(), 1, "{statement}");
        }
        assert_rows_load(storage, principal, upstream).await;
    })
    .await;
}

fn nested_limits() -> Vec<cc_lb_storage_api::Limit> {
    vec![cc_lb_storage_api::Limit {
        kind: cc_lb_storage_api::LimitKind::Requests,
        window_secs: 60,
        cap_micros: 1,
    }]
}

fn nested_keepalive() -> cc_lb_storage_api::CacheKeepaliveConfig {
    serde_json::from_value(json!({ "enabled": true })).unwrap()
}

async fn seed_rows_with_nested_objects(
    storage: &dyn cc_lb_storage_api::Storage,
) -> (uuid::Uuid, uuid::Uuid) {
    use cc_lb_storage_api::{PrincipalStore, UpstreamStore};

    let principal = PrincipalStore::create(
        storage,
        cc_lb_storage_api::PrincipalCreate {
            name: "nested".to_owned(),
            kind: cc_lb_storage_api::PrincipalKind::Machine,
            allowed_models: Vec::new(),
            allowed_upstreams: Vec::new(),
            default_limits: nested_limits(),
            cache_keepalive: Some(nested_keepalive()),
            openai_oauth_compat: None,
        },
        1_800_000_000,
    )
    .await
    .unwrap();
    let upstream = UpstreamStore::create(
        storage,
        cc_lb_storage_api::UpstreamCreate {
            id: uuid::Uuid::new_v4(),
            name: "nested".to_owned(),
            kind: cc_lb_storage_api::upstream::UpstreamKind::AnthropicOauth,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: Some(cc_lb_storage_api::UpstreamWarmupDialectPlugin {
                wasm_registry_id: uuid::Uuid::nil(),
                config: json!({ "kept": true }),
                wire_version: None,
            }),
            workspace_id: None,
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            api_key_access: None,
        },
    )
    .await
    .unwrap();
    (principal.id, upstream.id)
}

async fn assert_rows_load(
    storage: Arc<dyn cc_lb_storage_api::Storage>,
    principal: uuid::Uuid,
    upstream: uuid::Uuid,
) {
    use cc_lb_storage_api::{PrincipalStore, UpstreamStore};

    let loaded = PrincipalStore::get_by_id(storage.as_ref(), principal)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(loaded.default_limits, nested_limits());
    assert_eq!(loaded.cache_keepalive, Some(nested_keepalive()));
    let listed = PrincipalStore::list(storage.as_ref(), 0, 10, false)
        .await
        .unwrap();
    assert_eq!(listed, [loaded]);
    let loaded = UpstreamStore::get_by_id(storage.as_ref(), upstream)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        loaded.warmup_dialect_plugin.as_ref().unwrap().config,
        json!({ "kept": true })
    );
    let listed = UpstreamStore::list(storage.as_ref(), None, 10)
        .await
        .unwrap();
    assert_eq!(listed, [loaded]);
}
