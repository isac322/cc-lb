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
                "proxy_header": "Cf-Access-Jwt-Assertion",
                "fallback_subject_claim": "common_name",
                "audiences": ["cc-lb"],
                "enabled": true
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "create issuer: {issuer}");
    assert!(headers.get("etag").is_some());
    assert_eq!(issuer["proxy_header"], "cf-access-jwt-assertion");
    assert_eq!(issuer["fallback_subject_claim"], "common_name");

    // 1b. Invalid/reserved proxy_header -> 400
    let (bad_status, _, _) = server
        .client
        .post_json(
            "/admin/v1/federation/issuers",
            json!({
                "id": "bad-hdr",
                "name": "bad-hdr",
                "issuer_url": "https://bad.example.com",
                "proxy_header": "Authorization",
                "audiences": ["cc-lb"],
                "enabled": true
            }),
        )
        .await;
    assert_eq!(bad_status, StatusCode::BAD_REQUEST);

    // 1c. Invalid/reserved fallback_subject_claim -> 400
    for bad_claim in ["", "sub", "email", "1bad"] {
        let (bad_claim_status, _, _) = server
            .client
            .post_json(
                "/admin/v1/federation/issuers",
                json!({
                    "id": "bad-claim",
                    "name": "bad-claim",
                    "issuer_url": "https://bad-claim.example.com",
                    "fallback_subject_claim": bad_claim,
                    "audiences": ["cc-lb"],
                    "enabled": true
                }),
            )
            .await;
        assert_eq!(bad_claim_status, StatusCode::BAD_REQUEST);
    }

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
            Some(json!({
                "audiences": ["cc-lb", "cc-lb-2"],
                "proxy_header": null,
                "fallback_subject_claim": null
            })),
            &[("if-match", "W/\"0\"")],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated_issuer["revision"], 1);
    assert!(updated_issuer.get("proxy_header").is_none());
    assert!(updated_issuer.get("fallback_subject_claim").is_none());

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

    // 7. Partial rule PATCH preserves unedited fields including >2^53 cap_micros and exact_claims
    let (status, _, jit_issuer) = server
        .client
        .post_json(
            "/admin/v1/federation/issuers",
            json!({
                "id": "patch-issuer",
                "name": "Patch Issuer",
                "issuer_url": "https://patch.example.com",
                "inline_jwks": "{\"keys\":[]}",
                "audiences": ["cc-lb", "ci"],
                "enabled": true
            }),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "create patch-issuer: {jit_issuer}"
    );

    let upstream_id = Uuid::new_v4();
    let high_precision_cap: i64 = 9_007_199_254_740_993; // 2^53 + 1, loses precision as JS Number
    let (status, _, created_jit_rule) = server
        .client
        .post_json(
            "/admin/v1/federation/rules",
            json!({
                "id": "rule-jit-patch",
                "issuer_id": "patch-issuer",
                "name": "jit-original",
                "match_claims": {
                    "email_domain": "example.com",
                    "groups_any": ["eng"],
                    "audiences_any": [" cc-lb ", "cc-lb"],
                    "exact_claims": { "hd": "example.com", "tier": "staff" },
                    "allow_unverified_email": false
                },
                "mapping_mode": "jit_human",
                "jit_template": {
                    "name_prefix": "oidc-",
                    "allowed_models": ["claude-sonnet-4-5"],
                    "allowed_upstreams": [upstream_id],
                    "default_limits": [
                        { "kind": "input_tokens", "window_secs": 3600, "cap_micros": high_precision_cap }
                    ]
                },
                "token_ttl_secs": 900,
                "enabled": true
            }),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "create jit rule: {created_jit_rule}"
    );
    assert_eq!(created_jit_rule["jit_template"]["name_source"], "email");
    assert_eq!(
        created_jit_rule["match_claims"]["audiences_any"],
        json!(["cc-lb"])
    );

    let (status, _, patched_jit_rule) = server
        .client
        .json(
            "PATCH",
            "/admin/v1/federation/rules/rule-jit-patch",
            Some(json!({
                "name": "jit-renamed",
                "match_claims": {
                    "email_domain": "example.com",
                    "groups_any": ["eng", "platform"],
                    "audiences_any": [" ci "],
                    "allow_unverified_email": false
                },
                "mapping_mode": "jit_human",
                "jit_template": {
                    "name_prefix": "oidc-v2-",
                    "name_source": "email_local",
                    "allowed_models": ["claude-opus-4-1"]
                },
                "token_ttl_secs": 600,
                "enabled": true
            })),
            &[("if-match", "W/\"0\"")],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "patch jit rule: {patched_jit_rule}");
    assert_eq!(patched_jit_rule["revision"], 1);
    assert_eq!(patched_jit_rule["name"], "jit-renamed");
    assert_eq!(
        patched_jit_rule["match_claims"]["audiences_any"],
        json!(["ci"])
    );
    assert_eq!(
        patched_jit_rule["match_claims"]["exact_claims"]["hd"],
        "example.com"
    );
    assert_eq!(
        patched_jit_rule["match_claims"]["exact_claims"]["tier"],
        "staff"
    );
    assert_eq!(
        patched_jit_rule["jit_template"]["name_source"],
        "email_local"
    );
    assert_eq!(
        patched_jit_rule["jit_template"]["allowed_upstreams"],
        json!([upstream_id])
    );
    assert_eq!(
        patched_jit_rule["jit_template"]["default_limits"][0]["cap_micros"].as_i64(),
        Some(high_precision_cap)
    );
    for invalid in [" ", "\0ci", "outside-issuer"] {
        let (status, _, body) = server
            .client
            .json(
                "PATCH",
                "/admin/v1/federation/rules/rule-jit-patch",
                Some(json!({"match_claims": {"audiences_any": [invalid]}})),
                &[("if-match", "W/\"1\"")],
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    let (status, _, body) = server
        .client
        .json(
            "PATCH",
            "/admin/v1/federation/issuers/patch-issuer",
            Some(json!({"audiences": ["cc-lb"]})),
            &[("if-match", "W/\"0\"")],
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("used by a federation rule"));

    // 3b. allow_fallback_subject requires explicit_principal + non-empty sub_exact
    for bad_rule in [
        json!({
            "id": "bad-fallback-jit",
            "issuer_id": "patch-issuer",
            "name": "bad-fallback-jit",
            "match_claims": { "sub_exact": "svc-1.access", "allow_fallback_subject": true },
            "mapping_mode": "jit_human",
            "jit_template": { "name_source": "sub" },
            "token_ttl_secs": 900,
            "enabled": true
        }),
        json!({
            "id": "bad-fallback-no-sub",
            "issuer_id": "patch-issuer",
            "name": "bad-fallback-no-sub",
            "match_claims": { "allow_fallback_subject": true },
            "mapping_mode": "explicit_principal",
            "target_principal_id": principal_id,
            "token_ttl_secs": 900,
            "enabled": true
        }),
    ] {
        let (bad_status, _, bad_body) = server
            .client
            .post_json("/admin/v1/federation/rules", bad_rule)
            .await;
        assert_eq!(bad_status, StatusCode::BAD_REQUEST, "{bad_body}");
    }

    let (ok_fb_status, _, ok_fb_rule) = server
        .client
        .post_json(
            "/admin/v1/federation/rules",
            json!({
                "id": "ok-fallback-rule",
                "issuer_id": "patch-issuer",
                "name": "ok-fallback-rule",
                "match_claims": { "sub_exact": "svc-1.access", "allow_fallback_subject": true },
                "mapping_mode": "explicit_principal",
                "target_principal_id": principal_id,
                "token_ttl_secs": 900,
                "enabled": true
            }),
        )
        .await;
    assert_eq!(ok_fb_status, StatusCode::CREATED, "{ok_fb_rule}");
    assert_eq!(ok_fb_rule["match_claims"]["allow_fallback_subject"], true);

    // 8. Audit events recorded for federation mutations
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
