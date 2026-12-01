use crate::admin_test_common;

use axum::http::StatusCode;
use cc_lb_storage_api::{AuditQueryScope, AuditStore, FederationStore};
use serde_json::{Value, json};
use uuid::Uuid;

#[tokio::test]
async fn federation_admin_crud_conflicts_signing_keys_and_audit() {
    let server = admin_test_common::spawn_admin_server().await;

    let (_, _, principal) = server
        .client
        .post_json(
            "/admin/v1/principals",
            json!({
                "name": "fed-admin-target",
                "kind": "machine",
                "allowed_models": [],
                "default_limits": []
            }),
        )
        .await;
    let principal_id = principal["id"].as_str().unwrap().to_owned();

    // 1. Create issuer -> 201 + ETag
    let (status, headers, issuer) = server
        .client
        .post_json(
            "/admin/v1/federation/issuers",
            json!({
                "id": "google-corp",
                "name": "google-corp",
                "issuer_url": "https://accounts.google.com",
                "jwks_uri": "https://www.googleapis.com/oauth2/v3/certs",
                "audiences": ["cc-lb"],
                "enabled": true
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "create issuer: {issuer}");
    assert!(headers.get("etag").is_some());

    // 2. Patch issuer with stale revision -> 409, valid revision -> 200
    let (status, _, _) = server
        .client
        .json(
            "PATCH",
            "/admin/v1/federation/issuers/google-corp",
            Some(json!({ "enabled": false })),
            &[("if-match", "W/\"99\"")],
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (status, _, updated_issuer) = server
        .client
        .json(
            "PATCH",
            "/admin/v1/federation/issuers/google-corp",
            Some(json!({ "audiences": ["cc-lb", "cc-lb-2"] })),
            &[("if-match", "W/\"0\"")],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated_issuer["revision"], 1);

    // 3. Create mapping rule
    let (status, _, rule) = server
        .client
        .post_json(
            "/admin/v1/federation/rules",
            json!({
                "id": "rule-team",
                "issuer_id": "google-corp",
                "name": "team-rule",
                "match_claims": { "email_domain": "example.com" },
                "mapping_mode": "explicit_principal",
                "target_principal_id": principal_id,
                "token_ttl_secs": 900,
                "enabled": true
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "create rule: {rule}");

    // 4. Delete issuer while rule exists -> 409 Conflict (FK RESTRICT)
    let (status, _, _) = server
        .client
        .delete("/admin/v1/federation/issuers/google-corp", "W/\"1\"")
        .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Delete rule then delete issuer -> 204
    let (status, _, _) = server
        .client
        .delete("/admin/v1/federation/rules/rule-team", "W/\"0\"")
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, _) = server
        .client
        .delete("/admin/v1/federation/issuers/google-corp", "W/\"1\"")
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // 5. External identities bind, list/filter, and unlink
    let target_uuid = Uuid::parse_str(&principal_id).unwrap();
    let ext = server
        .storage
        .bind_external_identity(
            "https://accounts.google.com",
            "sub-42",
            target_uuid,
            None,
            None,
            Some("alice@example.com"),
            1_950_000_000,
        )
        .await
        .unwrap();
    let (status, _, ids) = server
        .client
        .get(&format!(
            "/admin/v1/federation/identities?principal_id={principal_id}"
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ids["identities"].as_array().unwrap().len(), 1);

    let (status, _, _) = server
        .client
        .delete(
            &format!("/admin/v1/federation/identities/{}", ext.id),
            "W/\"0\"",
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // 6. Signing key rotate -> list -> retire active fails (409) -> rotate again -> retire old succeeds (200)
    // Ensure responses NEVER leak `private_key_ciphertext`.
    let (status, _, rot1) = server
        .client
        .post_json("/admin/v1/federation/signing-keys/rotate", json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "rotate 1: {rot1}");
    let kid1 = rot1["signing_key"]["kid"].as_str().unwrap().to_owned();
    assert!(rot1["signing_key"].get("private_key_ciphertext").is_none());

    let (status, _, list_keys) = server.client.get("/admin/v1/federation/signing-keys").await;
    assert_eq!(status, StatusCode::OK);
    let keys_arr = list_keys["signing_keys"].as_array().unwrap();
    assert_eq!(keys_arr.len(), 1);
    assert!(keys_arr[0].get("private_key_ciphertext").is_none());

    let (status, _, _) = server
        .client
        .post_json(
            &format!("/admin/v1/federation/signing-keys/{kid1}/retire"),
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (status, _, rot2) = server
        .client
        .post_json("/admin/v1/federation/signing-keys/rotate", json!({}))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(rot2["signing_key"]["kid"], Value::String(kid1.clone()));

    let (status, _, retired) = server
        .client
        .post_json(
            &format!("/admin/v1/federation/signing-keys/{kid1}/retire"),
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(retired["signing_key"]["status"], "retired");
    assert!(
        retired["signing_key"]
            .get("private_key_ciphertext")
            .is_none()
    );

    // 7. Audit events recorded for federation mutations
    let audits = server
        .storage
        .query_recent_audit(AuditQueryScope::All, 0, u64::MAX, 50, true)
        .await
        .unwrap();
    assert!(
        audits
            .iter()
            .any(|e| e.admin_action.as_deref() == Some("federation_signing_key_rotate"))
    );
}
