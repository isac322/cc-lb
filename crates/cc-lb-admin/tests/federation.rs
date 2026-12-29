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

#[tokio::test]
async fn connect_offers_no_provider_while_federation_is_off() {
    let mut config = cc_lb_config::Config::default();
    config.federation.enabled = false;
    config.proxy_keys.disabled = true;
    config.listener.public_proxy_url = Some("https://llm.example.com/".into());
    let server = admin_test_common::spawn_admin_server_with_config(config).await;
    let (status, _, issuer) = server
        .client
        .post_json(
            "/admin/v1/federation/issuers",
            json!({
                "id": "one",
                "name": "one",
                "issuer_url": "https://one.example.com",
                "audiences": ["cc-lb"]
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{issuer}");
    let (status, _, rule) = server
        .client
        .post_json(
            "/admin/v1/federation/rules",
            json!({
                "issuer_id": "one",
                "name": "one",
                "match_claims": { "email_domain": "example.com" },
                "mapping_mode": "jit_human",
                "jit_template": {}
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{rule}");

    let (status, _, body) = server.client.get("/admin/v1/connect").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "public_proxy_url": "https://llm.example.com",
            "proxy_keys_disabled": true,
            "federation_enabled": false,
            "has_principals": false,
            "default_issuer_id": null,
            "issuers": [],
            "rules": []
        })
    );
}

#[tokio::test]
async fn connect_choice_is_validated_revisioned_and_audited() {
    const URI: &str = "/admin/v1/federation/connect";
    let server = admin_test_common::spawn_admin_server().await;
    for id in ["one", "two"] {
        let (status, _, created) = server
            .client
            .post_json(
                "/admin/v1/federation/issuers",
                json!({
                    "id": id,
                    "name": id,
                    "issuer_url": format!("https://{id}.example.com"),
                    "inline_jwks": "{\"keys\":[]}",
                    "audiences": ["cc-lb"]
                }),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
    }
    let put = async |if_match: Option<&str>, body: Value| {
        let headers: Vec<_> = if_match.map(|tag| ("if-match", tag)).into_iter().collect();
        server.client.json("PUT", URI, Some(body), &headers).await
    };
    let choice = |default: Value, hidden: Value| json!({ "default_issuer_id": default, "hidden_issuer_ids": hidden });

    let (status, headers, body) = server.client.get(URI).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["etag"], "W/\"0\"");
    assert_eq!(
        body,
        json!({ "default_issuer_id": null, "hidden_issuer_ids": [], "revision": 0 })
    );

    for refused in [
        choice(json!(1), json!([])),
        choice(json!(null), json!(null)),
        choice(json!(null), json!("one")),
        choice(json!(null), json!([1])),
        choice(json!("gone"), json!([])),
        choice(json!(null), json!(["gone"])),
        choice(json!("one"), json!(["one"])),
        json!({ "default_issuer_id": "one" }),
        json!({ "hidden_issuer_ids": [] }),
        json!([]),
        json!([null, null, []]),
        json!([null, [], null]),
    ] {
        let (status, _, body) = put(Some("W/\"0\""), refused.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}: {body}");
        assert_eq!(body["error"], "invalid_input");
    }
    let mut misspelled = choice(json!(null), json!([]));
    misspelled["hidden_issuers"] = json!(["one"]);
    let (status, _, body) = put(Some("W/\"0\""), misspelled).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "invalid_input");
    assert_eq!(body["field"], "body");
    let reason = body["reason"].as_str().unwrap();
    assert!(
        reason.contains("unknown field `hidden_issuers`"),
        "{reason}"
    );

    let wanted = choice(json!("one"), json!(["two", "two"]));
    let (status, _, _) = put(None, wanted.clone()).await;
    assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
    let (status, headers, body) = put(Some("W/\"0\""), wanted.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(headers["etag"], "W/\"1\"");
    let saved = json!({ "default_issuer_id": "one", "hidden_issuer_ids": ["two"], "revision": 1 });
    assert_eq!(body, saved);
    let (status, _, body) = put(Some("W/\"0\""), choice(json!(null), json!([]))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "stale_revision");
    assert_eq!(body["current_revision"], 1);
    assert_eq!(server.client.get(URI).await.2, saved);

    let (_, _, issuer) = server.client.get("/admin/v1/federation/issuers/one").await;
    assert_eq!(issuer["revision"], 0);

    let audits = server
        .storage
        .query_recent_audit(AuditQueryScope::All, 0, u64::MAX, 50, true)
        .await
        .unwrap();
    let payloads: Vec<_> = audits
        .iter()
        .filter(|entry| entry.admin_action.as_deref() == Some("federation_connect_update"))
        .map(|entry| entry.payload.clone().unwrap())
        .collect();
    assert_eq!(
        payloads,
        [json!({
            "revision": 1,
            "before": choice(json!(null), json!([])),
            "after": choice(json!("one"), json!(["two"])),
        })]
    );

    // The body of a GET can be sent back unchanged.
    let (status, _, body) = put(Some("W/\"1\""), saved.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["default_issuer_id"], saved["default_issuer_id"]);
    assert_eq!(body["hidden_issuer_ids"], saved["hidden_issuer_ids"]);
}

#[tokio::test]
async fn federation_admin_hardening_regression() {
    let server = admin_test_common::spawn_admin_server().await;

    // Create two principals: one stays live, one will be soft-deleted.
    let (_, _, live_principal) = server
        .client
        .post_json(
            "/admin/v1/principals",
            json!({
                "name": "fed-live-principal",
                "kind": "machine",
                "allowed_models": [],
                "default_limits": []
            }),
        )
        .await;
    let live_pid = live_principal["id"].as_str().unwrap().to_owned();

    let (_, _, dead_principal) = server
        .client
        .post_json(
            "/admin/v1/principals",
            json!({
                "name": "fed-soft-delete-principal",
                "kind": "machine",
                "allowed_models": [],
                "default_limits": []
            }),
        )
        .await;
    let dead_pid = dead_principal["id"].as_str().unwrap().to_owned();

    // A7: Reject malformed URLs, non-loopback HTTP URLs, and invalid inline_jwks on POST.
    for bad_issuer in [
        json!({ "name": "bad-empty-url", "issuer_url": "   ", "audiences": ["cc-lb"] }),
        json!({ "name": "bad-syntax-url", "issuer_url": "not-a-url", "audiences": ["cc-lb"] }),
        json!({ "name": "bad-http-url", "issuer_url": "http://169.254.169.254/latest", "audiences": ["cc-lb"] }),
        json!({ "name": "bad-ftp-url", "issuer_url": "ftp://idp.example.com", "audiences": ["cc-lb"] }),
        json!({ "name": "bad-jwks-uri", "issuer_url": "https://idp.example.com", "jwks_uri": "http://evil.example.com/jwks", "audiences": ["cc-lb"] }),
        json!({ "name": "bad-jwks-json", "issuer_url": "https://idp.example.com", "inline_jwks": "{bad", "audiences": ["cc-lb"] }),
        json!({ "name": "bad-jwks-shape", "issuer_url": "https://idp.example.com", "inline_jwks": "{\"keys\":123}", "audiences": ["cc-lb"] }),
    ] {
        let (st, _, body) = server
            .client
            .post_json("/admin/v1/federation/issuers", bad_issuer.clone())
            .await;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "expected 400 for {bad_issuer}: {body}"
        );
        assert_eq!(body["error"], "invalid_input");
    }

    // Create valid HTTPS issuer + loopback HTTP issuer.
    let (st, _, issuer) = server
        .client
        .post_json(
            "/admin/v1/federation/issuers",
            json!({
                "id": "hardening-issuer",
                "name": "hardening-issuer",
                "issuer_url": "https://accounts.example.com",
                "jwks_uri": "https://accounts.example.com/certs",
                "audiences": ["cc-lb"],
                "enabled": true
            }),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "create issuer: {issuer}");

    let (st, _, loopback_issuer) = server
        .client
        .post_json(
            "/admin/v1/federation/issuers",
            json!({
                "id": "loopback-issuer",
                "name": "loopback-issuer",
                "issuer_url": "http://127.0.0.1:9999/oidc",
                "jwks_uri": "http://localhost:9999/jwks.json",
                "inline_jwks": "{\"keys\":[]}",
                "audiences": ["cc-lb"],
                "enabled": true
            }),
        )
        .await;
    assert_eq!(
        st,
        StatusCode::CREATED,
        "loopback issuer: {loopback_issuer}"
    );

    // A7 on PATCH: reject invalid jwks_uri / inline_jwks while preserving on valid input.
    let (st, _, body) = server
        .client
        .json(
            "PATCH",
            "/admin/v1/federation/issuers/hardening-issuer",
            Some(json!({ "inline_jwks": "not-json" })),
            &[("if-match", "W/\"0\"")],
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");

    // A3: missing If-Match -> 428 if_match_required; malformed If-Match -> 400 invalid_if_match (no expected_revision fallback).
    for (method, path, body) in [
        (
            "PATCH",
            "/admin/v1/federation/issuers/hardening-issuer",
            Some(json!({ "enabled": false })),
        ),
        (
            "DELETE",
            "/admin/v1/federation/issuers/hardening-issuer",
            None,
        ),
    ] {
        let (st, _, resp) = server.client.json(method, path, body, &[]).await;
        assert_eq!(
            st,
            StatusCode::PRECONDITION_REQUIRED,
            "{method} {path}: {resp}"
        );
        assert_eq!(resp["error"], "if_match_required");
    }
    let (st, _, resp) = server
        .client
        .json(
            "PATCH",
            "/admin/v1/federation/issuers/hardening-issuer",
            Some(json!({ "expected_revision": 0, "enabled": false })),
            &[("if-match", "not-a-rev")],
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{resp}");
    assert_eq!(resp["error"], "invalid_if_match");

    // A2: stale revision -> 409 stale_revision with current_revision.
    let (st, _, resp) = server
        .client
        .json(
            "PATCH",
            "/admin/v1/federation/issuers/hardening-issuer",
            Some(json!({ "enabled": false })),
            &[("if-match", "W/\"99\"")],
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "{resp}");
    assert_eq!(resp["error"], "stale_revision");
    assert_eq!(resp["current_revision"], 0);

    // A5: nonexistent issuer_id always yields 400 invalid_input regardless of audiences_any.
    for claims in [json!({}), json!({ "audiences_any": ["cc-lb"] })] {
        let (st, _, resp) = server
            .client
            .post_json(
                "/admin/v1/federation/rules",
                json!({
                    "issuer_id": "nonexistent-issuer",
                    "name": "missing-parent",
                    "match_claims": claims,
                    "mapping_mode": "jit_human",
                    "jit_template": { "allowed_models": [] },
                    "token_ttl_secs": 900,
                    "enabled": true
                }),
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{resp}");
        assert_eq!(resp["error"], "invalid_input");
        assert_eq!(resp["field"], "issuer_id");
    }

    // A1: create explicit_principal rule targeting dead_pid, switch to jit_human without null, switch back, verify cross-mode rejection.
    let (st, _, created_rule) = server
        .client
        .post_json(
            "/admin/v1/federation/rules",
            json!({
                "id": "hardening-rule",
                "issuer_id": "hardening-issuer",
                "name": "hardening-rule",
                "match_claims": { "sub_exact": "svc-1" },
                "mapping_mode": "explicit_principal",
                "target_principal_id": dead_pid,
                "token_ttl_secs": 900,
                "enabled": true
            }),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{created_rule}");

    // Missing/malformed/stale If-Match on rule routes (A2/A3).
    let (st, _, resp) = server
        .client
        .json(
            "DELETE",
            "/admin/v1/federation/rules/hardening-rule",
            None,
            &[],
        )
        .await;
    assert_eq!(st, StatusCode::PRECONDITION_REQUIRED);
    assert_eq!(resp["error"], "if_match_required");

    let (st, _, resp) = server
        .client
        .json(
            "PATCH",
            "/admin/v1/federation/rules/hardening-rule",
            Some(json!({ "expected_revision": 0, "enabled": false })),
            &[("if-match", "W/\"bad\"")],
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(resp["error"], "invalid_if_match");

    let (st, _, resp) = server
        .client
        .json(
            "PATCH",
            "/admin/v1/federation/rules/hardening-rule",
            Some(json!({ "enabled": false })),
            &[("if-match", "W/\"42\"")],
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(resp["error"], "stale_revision");
    assert_eq!(resp["current_revision"], 0);

    // Explicit cross-mode payload rejected (A1).
    let (st, _, resp) = server
        .client
        .json(
            "PATCH",
            "/admin/v1/federation/rules/hardening-rule",
            Some(json!({
                "mapping_mode": "jit_human",
                "target_principal_id": live_pid,
                "jit_template": { "allowed_models": [] }
            })),
            &[("if-match", "W/\"0\"")],
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{resp}");
    assert_eq!(resp["error"], "invalid_input");

    // Mode switch explicit_principal -> jit_human clears stale target_principal_id automatically (rev 0 -> 1).
    let (st, _, switched_jit) = server
        .client
        .json(
            "PATCH",
            "/admin/v1/federation/rules/hardening-rule",
            Some(json!({
                "mapping_mode": "jit_human",
                "jit_template": { "allowed_models": [] }
            })),
            &[("if-match", "W/\"0\"")],
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{switched_jit}");
    assert!(switched_jit.get("target_principal_id").is_none());

    // Switch back jit_human -> explicit_principal clears stale jit_template automatically (rev 1 -> 2).
    let (st, _, switched_explicit) = server
        .client
        .json(
            "PATCH",
            "/admin/v1/federation/rules/hardening-rule",
            Some(json!({
                "mapping_mode": "explicit_principal",
                "target_principal_id": dead_pid
            })),
            &[("if-match", "W/\"1\"")],
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{switched_explicit}");
    assert!(switched_explicit.get("jit_template").is_none());

    // Soft-delete dead_pid, then verify disabling succeeds while keeping/activating fails.
    let (st, _, resp) = server
        .client
        .delete(&format!("/admin/v1/principals/{dead_pid}"), "W/\"0\"")
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{resp}");

    let (st, _, resp) = server
        .client
        .json(
            "PATCH",
            "/admin/v1/federation/rules/hardening-rule",
            Some(json!({ "name": "still-enabled-rename" })),
            &[("if-match", "W/\"2\"")],
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{resp}");
    assert_eq!(resp["error"], "principal_not_found");

    // Disabling an explicit_principal rule whose target principal was soft-deleted succeeds (rev 2 -> 3).
    let (st, _, disabled_rule) = server
        .client
        .json(
            "PATCH",
            "/admin/v1/federation/rules/hardening-rule",
            Some(json!({ "enabled": false })),
            &[("if-match", "W/\"2\"")],
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{disabled_rule}");
    assert_eq!(disabled_rule["enabled"], false);

    // Editing disabled rule metadata succeeds, while re-enabling targeting soft-deleted principal fails (rev 3 -> 4).
    let (st, _, renamed_disabled) = server
        .client
        .json(
            "PATCH",
            "/admin/v1/federation/rules/hardening-rule",
            Some(json!({ "name": "hardening-rule-disabled" })),
            &[("if-match", "W/\"3\"")],
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{renamed_disabled}");

    let (st, _, resp) = server
        .client
        .json(
            "PATCH",
            "/admin/v1/federation/rules/hardening-rule",
            Some(json!({ "enabled": true })),
            &[("if-match", "W/\"4\"")],
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{resp}");
    assert_eq!(resp["error"], "principal_not_found");

    // Re-point to live_pid and re-enable (rev 4 -> 5), generating principal-attributed update audit (A6).
    let (st, _, retargeted) = server
        .client
        .json(
            "PATCH",
            "/admin/v1/federation/rules/hardening-rule",
            Some(json!({
                "target_principal_id": live_pid,
                "enabled": true
            })),
            &[("if-match", "W/\"4\"")],
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{retargeted}");

    // Also create a second explicit_principal rule targeting live_pid to test create audit attribution (A6).
    let (st, _, live_rule) = server
        .client
        .post_json(
            "/admin/v1/federation/rules",
            json!({
                "id": "live-rule",
                "issuer_id": "hardening-issuer",
                "name": "live-rule",
                "match_claims": { "sub_exact": "svc-live" },
                "mapping_mode": "explicit_principal",
                "target_principal_id": live_pid,
                "token_ttl_secs": 900,
                "enabled": true
            }),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{live_rule}");

    // A8 + A6: Bind 3 identities to live_pid, verify limit/offset pagination, unlink 1 and verify principal audit.
    let live_uuid = Uuid::parse_str(&live_pid).unwrap();
    let mut ext_ids = Vec::new();
    for idx in 0..3 {
        let rec = server
            .storage
            .bind_external_identity(
                "https://accounts.example.com",
                &format!("sub-{idx}"),
                live_uuid,
                Some("hardening-issuer"),
                None,
                None,
                1_950_000_000 + idx as u64,
            )
            .await
            .unwrap();
        ext_ids.push(rec.id);
    }

    let (st, _, unpaginated) = server
        .client
        .get(&format!(
            "/admin/v1/federation/identities?principal_id={live_pid}"
        ))
        .await;
    assert_eq!(st, StatusCode::OK, "{unpaginated}");
    assert_eq!(unpaginated["identities"].as_array().unwrap().len(), 3);

    let (st, _, paged) = server
        .client
        .get(&format!(
            "/admin/v1/federation/identities?principal_id={live_pid}&limit=1&offset=1"
        ))
        .await;
    assert_eq!(st, StatusCode::OK, "{paged}");
    let paged_arr = paged["identities"].as_array().unwrap();
    assert_eq!(paged_arr.len(), 1);
    assert_eq!(paged_arr[0]["id"], ext_ids[1].to_string());

    let (st, _, _) = server
        .client
        .delete(
            &format!("/admin/v1/federation/identities/{}", ext_ids[0]),
            "W/\"0\"",
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    // A6: Principal-scoped audit query must include create rule, update rule, and identity unlink.
    let (st, _, audit) = server
        .client
        .get(&format!(
            "/admin/v1/audit?principal_id={live_pid}&admin_only=true"
        ))
        .await;
    assert_eq!(st, StatusCode::OK, "{audit}");
    let entries = audit["entries"].as_array().unwrap();
    let actions: Vec<&str> = entries
        .iter()
        .filter_map(|e| e["admin_action"].as_str())
        .collect();
    assert!(
        actions.contains(&"federation_rule_create"),
        "expected federation_rule_create in {actions:?}"
    );
    assert!(
        actions.contains(&"federation_rule_update"),
        "expected federation_rule_update in {actions:?}"
    );
    assert!(
        actions.contains(&"federation_identity_unlink"),
        "expected federation_identity_unlink in {actions:?}"
    );
}

/// A condition or setting that is misspelled or `null` must not disappear from a
/// rule or an issuer: the result would accept more than the request says.
#[tokio::test]
async fn unknown_and_null_fields_are_refused_and_change_nothing() {
    let server = admin_test_common::spawn_admin_server().await;
    let issuer = json!({
        "id": "strict-issuer",
        "name": "strict-issuer",
        "issuer_url": "https://accounts.example.com",
        "audiences": ["cc-lb"],
    });
    let (status, _, body) = server
        .client
        .post_json("/admin/v1/federation/issuers", issuer.clone())
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let rule = json!({
        "id": "strict-rule",
        "issuer_id": "strict-issuer",
        "name": "strict-rule",
        "match_claims": { "sub_exact": "svc-1", "groups_any": ["staff"] },
        "mapping_mode": "jit_human",
        "jit_template": { "allowed_models": ["claude-*"] },
    });
    let (status, _, body) = server
        .client
        .post_json("/admin/v1/federation/rules", rule.clone())
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let issuers_before = server.storage.list_federation_issuers().await.unwrap();
    let rules_before = server.storage.list_federation_rules(None).await.unwrap();
    let merged = |base: &Value, id: &str, change: &Value| {
        let mut body = base.clone();
        body["id"] = json!(id);
        body["name"] = json!(id);
        for (key, value) in change.as_object().unwrap() {
            body[key] = value.clone();
        }
        body
    };

    for (change, field) in [
        (json!({ "enable": false }), "enable"),
        (json!({ "audience": ["other"] }), "audience"),
    ] {
        let mut create = merged(&issuer, "other-issuer", &change);
        create["issuer_url"] = json!("https://other.example.com");
        for (method, path, body) in [
            ("POST", "/admin/v1/federation/issuers", create),
            (
                "PATCH",
                "/admin/v1/federation/issuers/strict-issuer",
                change,
            ),
        ] {
            let (status, _, response) = server
                .client
                .json(method, path, Some(body.clone()), &[("if-match", "W/\"0\"")])
                .await;
            assert_eq!(
                status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{method} {body}: {response}"
            );
            assert_eq!(response["error"], "validation_failed", "{method} {body}");
            assert_eq!(response["field"], field, "{method} {body}");
        }
    }

    // `None` stands for a refused `null`: its answer names the path, not a field.
    let cases = [
        (json!({ "enable": false }), Some("enable")),
        (json!({ "match_claim": {} }), Some("match_claim")),
        (
            json!({ "match_claims": { "exact_claim": { "repository": "me/app" } } }),
            Some("exact_claim"),
        ),
        (
            json!({ "jit_template": { "allowed_model": ["claude-*"] } }),
            Some("allowed_model"),
        ),
        (
            json!({ "jit_template": { "default_limits": [
                { "kind": "requests", "window_secs": 60, "cap_micros": 1, "model": "claude-*" }
            ] } }),
            Some("model"),
        ),
        (json!({ "match_claims": { "groups_any": null } }), None),
        (json!({ "match_claims": { "audiences_any": null } }), None),
        (json!({ "match_claims": { "exact_claims": null } }), None),
        (
            json!({ "match_claims": { "allow_unverified_email": null } }),
            None,
        ),
        (
            json!({ "match_claims": { "allow_fallback_subject": null } }),
            None,
        ),
        (json!({ "jit_template": { "name_source": null } }), None),
        (json!({ "jit_template": { "allowed_models": null } }), None),
        (
            json!({ "jit_template": { "allowed_upstreams": null } }),
            None,
        ),
        (json!({ "jit_template": { "default_limits": null } }), None),
    ];
    let mut requests = Vec::new();
    for (change, field) in cases {
        requests.push((
            "POST",
            "/admin/v1/federation/rules",
            merged(&rule, "other-rule", &change),
            field,
        ));
        requests.push((
            "PATCH",
            "/admin/v1/federation/rules/strict-rule",
            change,
            field,
        ));
    }
    requests.push((
        "POST",
        "/admin/v1/federation/rules",
        merged(&rule, "other-rule", &json!({ "match_claims": null })),
        None,
    ));
    // A rule cannot move to another issuer.
    requests.push((
        "PATCH",
        "/admin/v1/federation/rules/strict-rule",
        json!({ "issuer_id": "strict-issuer" }),
        Some("issuer_id"),
    ));
    for (method, path, body, field) in requests {
        let (status, _, response) = server
            .client
            .json(method, path, Some(body.clone()), &[("if-match", "W/\"0\"")])
            .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{method} {body}: {response}"
        );
        assert_eq!(response["error"], "validation_failed", "{method} {body}");
        assert_eq!(response["field"], json!(field), "{method} {body}");
    }

    assert_eq!(
        server.storage.list_federation_issuers().await.unwrap(),
        issuers_before
    );
    assert_eq!(
        server.storage.list_federation_rules(None).await.unwrap(),
        rules_before
    );
}

#[tokio::test]
async fn catch_all_rules_and_clearing_nullable_fields_still_work() {
    let server = admin_test_common::spawn_admin_server().await;
    let (status, _, body) = server
        .client
        .post_json(
            "/admin/v1/federation/issuers",
            json!({
                "id": "open-issuer",
                "name": "open-issuer",
                "issuer_url": "https://accounts.example.com",
                "audiences": ["cc-lb"],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let nullable = json!({
        "sub_exact": null,
        "sub_prefix": null,
        "email": null,
        "email_domain": null,
    });
    for (id, match_claims) in [
        ("omitted", None),
        ("empty", Some(json!({}))),
        ("nulls", Some(nullable.clone())),
    ] {
        let mut rule = json!({
            "id": id,
            "issuer_id": "open-issuer",
            "name": id,
            "mapping_mode": "jit_human",
            "jit_template": { "name_prefix": null },
        });
        if let Some(match_claims) = match_claims {
            rule["match_claims"] = match_claims;
        }
        let (status, _, body) = server
            .client
            .post_json("/admin/v1/federation/rules", rule)
            .await;
        assert_eq!(status, StatusCode::CREATED, "{id}: {body}");
    }
    for rule in server.storage.list_federation_rules(None).await.unwrap() {
        assert_eq!(rule.match_claims, Default::default(), "{}", rule.id);
        assert_eq!(rule.jit_template, Some(Default::default()), "{}", rule.id);
    }

    let (status, _, body) = server
        .client
        .json(
            "PATCH",
            "/admin/v1/federation/rules/empty",
            Some(json!({
                "match_claims": {
                    "sub_exact": "user@example.com",
                    "sub_prefix": "user",
                    "email": "user@example.com",
                    "email_domain": "example.com",
                    "groups_any": ["staff"],
                },
                "jit_template": { "name_prefix": "sso-" },
            })),
            &[("if-match", "W/\"0\"")],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["match_claims"]["email_domain"], "example.com");
    assert_eq!(body["jit_template"]["name_prefix"], "sso-");
    let (status, _, body) = server
        .client
        .json(
            "PATCH",
            "/admin/v1/federation/rules/empty",
            Some(json!({
                "match_claims": nullable,
                "jit_template": { "name_prefix": null },
            })),
            &[("if-match", "W/\"1\"")],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rule = server
        .storage
        .get_federation_rule("empty")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rule.match_claims.groups_any, ["staff"]);
    assert_eq!(
        cc_lb_storage_api::FederationMatchClaims {
            groups_any: Vec::new(),
            ..rule.match_claims
        },
        Default::default()
    );
    assert_eq!(rule.jit_template, Some(Default::default()));
}
