use crate::admin_test_common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::{StatusCode, header};
use cc_lb_clock::TestClock;
use cc_lb_storage_api::{AuditQueryScope, AuditStore};
use serde_json::{Value, json};

#[tokio::test]
async fn put_router_terminal_strategy_persists_and_audits() {
    let server = admin_test_common::spawn_admin_server().await;
    let (_, _, created) = create_principal(&server.client, "router-terminal-alpha").await;
    let id = created_id(&created);

    let (status, headers, body) = server
        .client
        .get(&format!("/admin/v1/principals/{id}/router-terminal"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["strategy"], "first-pick");
    let initial_revision = body["revision"].as_u64().unwrap();
    let etag = server
        .client
        .header_str(&headers, header::ETAG.as_str())
        .to_owned();

    let (status, headers, body) = server
        .client
        .put_json(
            &format!("/admin/v1/principals/{id}/router-terminal"),
            json!({ "strategy": "random" }),
            Some(&etag),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["strategy"], "random");
    let updated_revision = body["revision"].as_u64().unwrap();
    assert!(updated_revision >= initial_revision);
    assert_eq!(
        server.client.header_str(&headers, header::ETAG.as_str()),
        format!("W/\"{updated_revision}\"")
    );

    let (status, headers, body) = server
        .client
        .get(&format!("/admin/v1/principals/{id}/router-terminal"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["strategy"], "random");
    assert_eq!(body["revision"], updated_revision);
    assert_eq!(
        server.client.header_str(&headers, header::ETAG.as_str()),
        format!("W/\"{updated_revision}\"")
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    let expected_route = format!("/admin/v1/principals/{id}/router-terminal");
    let mut saw_audit = false;
    while Instant::now() < deadline {
        let entries = server
            .storage
            .query_recent_audit(AuditQueryScope::Principal(&id), 0, u64::MAX, 20, false)
            .await
            .unwrap();
        saw_audit = entries.iter().any(|entry| {
            entry.route == expected_route
                && entry.admin_action.as_deref().is_some_and(|action| {
                    action.contains("principal_update")
                        && action.contains("router_terminal_strategy")
                })
        });
        if saw_audit {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(saw_audit);
}

#[tokio::test]
async fn put_router_terminal_stale_revision_returns_409() {
    let clock = Arc::new(TestClock::new_at_secs(1_700_000_000));
    let server = admin_test_common::spawn_admin_server_with_clock(clock.clone()).await;
    let (_, headers, created) = create_principal(&server.client, "router-terminal-stale").await;
    let id = created_id(&created);
    let etag = server
        .client
        .header_str(&headers, header::ETAG.as_str())
        .to_owned();
    clock.advance(Duration::from_secs(1));

    let (status, _, first_update) = server
        .client
        .put_json(
            &format!("/admin/v1/principals/{id}/router-terminal"),
            json!({ "strategy": "random" }),
            Some(&etag),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let current_revision = first_update["revision"].as_u64().unwrap();

    let (status, _, body) = server
        .client
        .put_json(
            &format!("/admin/v1/principals/{id}/router-terminal"),
            json!({ "strategy": "first-pick" }),
            Some(&etag),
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
async fn put_router_terminal_rejects_unsupported_strategy() {
    let server = admin_test_common::spawn_admin_server().await;
    let (_, headers, created) = create_principal(&server.client, "router-terminal-invalid").await;
    let id = created_id(&created);
    let etag = server
        .client
        .header_str(&headers, header::ETAG.as_str())
        .to_owned();

    let (status, _, body) = server
        .client
        .put_json(
            &format!("/admin/v1/principals/{id}/router-terminal"),
            json!({ "strategy": "round-robin" }),
            Some(&etag),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "invalid_router_terminal_strategy");
    assert_eq!(body["allowed"], json!(["first-pick", "random"]));

    let (status, _, body) = server
        .client
        .get(&format!("/admin/v1/principals/{id}/router-terminal"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["strategy"], "first-pick");
    assert_eq!(body["revision"], created["revision"]);
}

#[tokio::test]
async fn refuses_unknown_fields_and_accepts_the_body_of_a_get() {
    let server = admin_test_common::spawn_admin_server().await;
    let (_, _, created) = create_principal(&server.client, "router-terminal-strict").await;
    let uri = format!(
        "/admin/v1/principals/{}/router-terminal",
        created_id(&created)
    );
    let (_, headers, before) = server.client.get(&uri).await;
    let etag = server
        .client
        .header_str(&headers, header::ETAG.as_str())
        .to_owned();
    server
        .assert_field_refused(
            "PUT",
            &uri,
            json!({ "strategy": "random", "weight": 1 }),
            Some(&etag),
            Some("weight"),
        )
        .await;
    assert_eq!(server.client.get(&uri).await.2, before);

    let (status, headers, unchanged) = server
        .client
        .put_json(&uri, before.clone(), Some(&etag))
        .await;
    assert_eq!(status, StatusCode::OK, "{unchanged}");
    assert_eq!(unchanged["strategy"], "first-pick");
    let etag = server.client.header_str(&headers, header::ETAG.as_str());
    let mut changed = before;
    changed["strategy"] = json!("random");
    let (status, _, body) = server.client.put_json(&uri, changed, Some(etag)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["strategy"], "random");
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
