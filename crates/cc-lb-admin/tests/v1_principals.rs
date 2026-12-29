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
        let (status, _, body) = server
            .client
            .post_json("/admin/v1/principals", request)
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{field}: {body}");
        assert_eq!(body["error"], "validation_failed", "{field}");
        assert_eq!(body["field"], field);
    }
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

#[tokio::test]
async fn update_still_accepts_the_body_of_a_get() {
    let server = admin_test_common::spawn_admin_server().await;
    let (_, _, created) = create_principal(&server.client, "echo").await;
    let path = format!("/admin/v1/principals/{}", created_id(&created));
    let (status, headers, current) = server.client.get(&path).await;
    assert_eq!(status, StatusCode::OK);
    let etag = server
        .client
        .header_str(&headers, header::ETAG.as_str())
        .to_owned();
    let (status, _, body) = server
        .client
        .json(
            "PATCH",
            &path,
            Some(current),
            &[(header::IF_MATCH.as_str(), etag.as_str())],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}
