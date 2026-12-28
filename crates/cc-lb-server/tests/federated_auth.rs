use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use cc_lb_storage_api::{
    AuditStore, FederationIssuerCreate, FederationJitTemplate, FederationMappingMode,
    FederationMatchClaims, FederationRuleCreate, FederationSigningKeyCreate, FederationStore,
    PrincipalCreate, PrincipalKind, PrincipalStore,
    principal::{Limit, LimitKind},
};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair as _};
use serde_json::{Value, json};

use crate::common;

const MESSAGE_BODY: &str = r#"{"model":"claude-3-5-sonnet-20241022","max_tokens":16,"messages":[{"role":"user","content":"hi"}]}"#;

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock is valid")
        .as_secs()
}

struct MockOidcIdp {
    kid: String,
    issuer: String,
    key_pair: Ed25519KeyPair,
}

impl MockOidcIdp {
    fn new(kid: &str, issuer: &str) -> Self {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("ed25519 keygen");
        let key_pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("valid pkcs8");
        Self {
            kid: kid.to_owned(),
            issuer: issuer.to_owned(),
            key_pair,
        }
    }

    fn inline_jwks_json(&self) -> String {
        let x = URL_SAFE_NO_PAD.encode(self.key_pair.public_key().as_ref());
        json!({
            "keys": [{
                "kty": "OKP",
                "crv": "Ed25519",
                "alg": "EdDSA",
                "use": "sig",
                "kid": self.kid,
                "x": x
            }]
        })
        .to_string()
    }

    fn sign_assertion(&self, claims: Value) -> String {
        self.sign_with_header(
            json!({
                "alg": "EdDSA",
                "typ": "JWT",
                "kid": self.kid,
            }),
            claims,
        )
    }

    fn sign_with_header(&self, header: Value, claims: Value) -> String {
        let header_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&header).unwrap());
        let claims_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap());
        let input = format!("{header_b64}.{claims_b64}");
        let sig = self.key_pair.sign(input.as_bytes());
        format!("{input}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref()))
    }
}

async fn exchange_token(
    client: &reqwest::Client,
    url: &str,
    grant_type: &str,
    assertion: &str,
) -> reqwest::Response {
    let body: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", grant_type)
        .append_pair("assertion", assertion)
        .finish();
    client
        .post(url)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .expect("token exchange request")
}

#[tokio::test]
async fn federation_exchange_rule_specificity() {
    let server = common::spawn_inprocess_server_with_principal_limits_and_messages_cap(
        "",
        Vec::new(),
        fake_anthropic::AppConfig::default(),
        1 << 20,
    )
    .await;
    let client = reqwest::Client::new();
    let now = now_unix_secs();
    let idp = MockOidcIdp::new("k8s-key", "https://k8s.example.test");
    let issuer = server
        .storage
        .create_federation_issuer(
            FederationIssuerCreate {
                id: None,
                name: "k8s".into(),
                issuer_url: idp.issuer.clone(),
                jwks_uri: None,
                inline_jwks: Some(idp.inline_jwks_json()),
                proxy_header: None,
                fallback_subject_claim: None,
                audiences: vec!["a".into(), "b".into()],
                enabled: true,
                seeded_by_config: false,
            },
            now,
        )
        .await
        .expect("create issuer");
    for (name, subject, audience, ttl) in [
        ("00-catch-all", None, None, 900),
        (
            "10-specific",
            Some("system:serviceaccount:ci:build"),
            None,
            600,
        ),
        ("20-tie", Some("system:serviceaccount:ci:deploy"), None, 600),
        ("30-tie", Some("system:serviceaccount:ci:deploy"), None, 600),
        (
            "40-for-b",
            Some("system:serviceaccount:ci:audience"),
            Some("b"),
            300,
        ),
        (
            "50-for-a",
            Some("system:serviceaccount:ci:audience"),
            Some("a"),
            450,
        ),
    ] {
        let principal = client
            .post(format!("http://{}/admin/v1/principals", server.admin_addr))
            .bearer_auth(server.admin_token)
            .json(&json!({"name": name, "kind": "machine"}))
            .send()
            .await
            .expect("create target principal")
            .error_for_status()
            .expect("target principal created")
            .json::<Value>()
            .await
            .expect("principal response");
        let principal_id = principal["id"]
            .as_str()
            .expect("principal ID")
            .parse()
            .expect("UUID");
        server
            .storage
            .create_federation_rule(
                FederationRuleCreate {
                    id: Some(name.into()),
                    issuer_id: issuer.id.clone(),
                    name: name.into(),
                    match_claims: FederationMatchClaims {
                        sub_exact: subject.map(str::to_owned),
                        audiences_any: audience.map(str::to_owned).into_iter().collect(),
                        ..Default::default()
                    },
                    mapping_mode: FederationMappingMode::ExplicitPrincipal,
                    target_principal_id: Some(principal_id),
                    jit_template: None,
                    token_ttl_secs: ttl,
                    enabled: true,
                    seeded_by_config: false,
                },
                now,
            )
            .await
            .expect("create rule");
    }
    let url = format!("http://{}/v1/oauth/token", server.proxy_addr);
    let mut denied_body = None;
    for (subject, aud, hint, ttl) in [
        ("deploy", json!(["a"]), None, None),
        ("build", json!(["a"]), None, Some(600)),
        ("audience", json!(["a"]), None, Some(450)),
        ("audience", json!("a"), None, Some(450)),
        ("audience", json!(["a", "b"]), None, None),
        ("audience", json!(["a", "b"]), Some("40-for-b"), Some(300)),
        ("audience", json!(["a"]), Some("40-for-b"), None),
    ] {
        let assertion = idp.sign_assertion(json!({
            "iss": idp.issuer, "aud": aud, "email": "ci@example.test",
            "sub": format!("system:serviceaccount:ci:{subject}"), "exp": now + 1200, "iat": now
        }));
        let mut request = url::form_urlencoded::Serializer::new(String::new());
        request
            .append_pair("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer")
            .append_pair("assertion", &assertion);
        if let Some(hint) = hint {
            request.append_pair("federation_rule_id", hint);
        }
        let resp = client
            .post(&url)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(request.finish())
            .send()
            .await
            .expect("exchange request");
        let after_exchange_now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_secs();
        assert_eq!(
            resp.status(),
            if ttl.is_some() { 200 } else { 403 },
            "{subject}: {aud}"
        );
        let body: Value = resp.json().await.expect("exchange response");
        if let Some(ttl) = ttl {
            // The matched rule's TTL is exact in the JWT (`exp - iat`);
            // `expires_in` is `exp - response_now`, so a wall-clock second
            // boundary between signing and responding lowers it by the elapsed
            // seconds (same bound as
            // `federated_token_exchange_explicit_jit_security_and_rotation_e2e`).
            let jwt = body["access_token"].as_str().expect("access token");
            let claims: Value = serde_json::from_slice(
                &base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .decode(jwt.split('.').nth(1).expect("jwt payload segment"))
                    .expect("decode jwt payload"),
            )
            .expect("parse jwt claims");
            let iat = claims["iat"].as_u64().expect("jwt iat");
            let exp = claims["exp"].as_u64().expect("jwt exp");
            assert_eq!(exp - iat, ttl, "{subject}: {aud}");
            let expires_in = body["expires_in"].as_u64().expect("expires_in u64");
            let min_expires_in = exp.saturating_sub(after_exchange_now);
            assert!(
                (min_expires_in..=ttl).contains(&expires_in),
                "{subject}: {aud}: expires_in ({expires_in}) outside [{min_expires_in}, {ttl}]"
            );
        } else {
            assert_eq!(body["error"], "access_denied");
            if let Some(previous) = &denied_body {
                assert_eq!(&body, previous);
            } else {
                denied_body = Some(body);
            }
        }
    }
    let audits = server
        .storage
        .query_recent_audit(
            cc_lb_storage_api::AuditQueryScope::All,
            0,
            u64::MAX,
            50,
            true,
        )
        .await
        .expect("read denial audit");
    let ambiguous = audits
        .iter()
        .filter_map(|entry| entry.payload.as_ref())
        .find(|payload| {
            payload["outcome"] == "ambiguous_rule"
                && payload["candidate_rule_ids"] == json!(["20-tie", "30-tie"])
        });
    assert!(
        ambiguous.is_some(),
        "expected ambiguous denial audit with only the tied candidates"
    );
}

#[tokio::test]
async fn federated_token_exchange_explicit_jit_security_and_rotation_e2e() {
    let server = common::spawn_inprocess_server_with_principal_limits_and_messages_cap(
        "",
        Vec::new(),
        fake_anthropic::AppConfig::default(),
        1 << 20,
    )
    .await;
    let client = reqwest::Client::new();
    let now = now_unix_secs();

    let idp = MockOidcIdp::new("idp-key-1", "https://idp.example.test");
    let issuer = server
        .storage
        .create_federation_issuer(
            FederationIssuerCreate {
                id: Some("example-idp".to_owned()),
                name: "example-idp".to_owned(),
                issuer_url: idp.issuer.clone(),
                jwks_uri: None,
                inline_jwks: Some(idp.inline_jwks_json()),
                proxy_header: None,
                fallback_subject_claim: None,
                audiences: vec!["https://cc-lb.local".to_owned()],
                enabled: true,
                seeded_by_config: false,
            },
            now,
        )
        .await
        .expect("create federation issuer");

    // 1. Explicit principal rule with email_domain + verified email enforcement.
    let explicit_principal = PrincipalStore::create(
        &*server.storage,
        PrincipalCreate {
            name: "explicit-team".to_owned(),
            kind: PrincipalKind::Machine,
            allowed_models: vec![],
            allowed_upstreams: vec![],
            default_limits: vec![],
            cache_keepalive: None,
            openai_oauth_compat: None,
        },
        now,
    )
    .await
    .expect("create explicit principal");

    // Trigger immediate Admin DynamicView rebuild so explicit_principal exists in PrincipalView.
    let admin_rebind = client
        .post(format!(
            "http://{}/admin/v1/principals/{}/enable",
            server.admin_addr, explicit_principal.id
        ))
        .header("authorization", format!("Bearer {}", server.admin_token))
        .header("if-match", "0")
        .send()
        .await
        .expect("enable triggers rebind");
    assert_eq!(admin_rebind.status(), 200);

    server
        .storage
        .create_federation_rule(
            FederationRuleCreate {
                id: Some("rule-explicit".to_owned()),
                issuer_id: issuer.id.clone(),
                name: "01-explicit-ci".to_owned(),
                match_claims: FederationMatchClaims {
                    sub_prefix: Some("repo:org/".to_owned()),
                    exact_claims: BTreeMap::from([("env".to_owned(), "ci".to_owned())]),
                    ..Default::default()
                },
                mapping_mode: FederationMappingMode::ExplicitPrincipal,
                target_principal_id: Some(explicit_principal.id),
                jit_template: None,
                token_ttl_secs: 900,
                enabled: true,
                seeded_by_config: false,
            },
            now,
        )
        .await
        .expect("create explicit rule");

    // 2. JIT rule with rate limit (2 requests / 60s) to verify accounting continuity across tokens.
    server
        .storage
        .create_federation_rule(
            FederationRuleCreate {
                id: Some("rule-jit".to_owned()),
                issuer_id: issuer.id.clone(),
                name: "02-jit-engineers".to_owned(),
                match_claims: FederationMatchClaims {
                    email_domain: Some("runbear.test".to_owned()),
                    ..Default::default()
                },
                mapping_mode: FederationMappingMode::JitHuman,
                target_principal_id: None,
                jit_template: Some(FederationJitTemplate {
                    name_prefix: Some("eng".to_owned()),
                    name_source: cc_lb_storage_api::FederationJitNameSource::Email,
                    allowed_models: vec![],
                    allowed_upstreams: vec![],
                    default_limits: vec![Limit {
                        kind: LimitKind::Requests,
                        window_secs: 60,
                        cap_micros: 2,
                    }],
                }),
                token_ttl_secs: 900,
                enabled: true,
                seeded_by_config: false,
            },
            now,
        )
        .await
        .expect("create jit rule");

    // --- Test explicit principal exchange on BOTH /v1/oauth/token and /anthropic/v1/oauth/token ---
    let ci_assertion = idp.sign_assertion(json!({
        "iss": idp.issuer,
        "aud": "https://cc-lb.local",
        "sub": "repo:org/app:ref:main",
        "env": "ci",
        "exp": now + 1200,
        "iat": now,
    }));
    let resp = exchange_token(
        &client,
        &format!("http://{}/v1/oauth/token", server.proxy_addr),
        "urn:ietf:params:oauth:grant-type:jwt-bearer",
        &ci_assertion,
    )
    .await;
    let after_exchange_now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system time")
        .as_secs();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let token_body: Value = resp.json().await.expect("token json");
    let ci_jwt = token_body["access_token"].as_str().unwrap().to_owned();
    assert_eq!(token_body["token_type"], "Bearer");
    // `expires_in` is computed as `exp - response_now` after the prepared audit
    // write, so crossing a wall-clock second boundary yields `exp - (iat + Δ)`.
    // Assert the exact JWT TTL (`exp - iat == 900`) and that `expires_in` lies
    // within `[exp - after_exchange_now, 900]`.
    let jwt_payload_b64 = ci_jwt.split('.').nth(1).expect("jwt payload segment");
    let jwt_payload_bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(jwt_payload_b64)
        .expect("decode jwt payload");
    let jwt_claims: Value = serde_json::from_slice(&jwt_payload_bytes).expect("parse jwt claims");
    let jwt_iat = jwt_claims["iat"].as_u64().expect("jwt iat");
    let jwt_exp = jwt_claims["exp"].as_u64().expect("jwt exp");
    assert_eq!(jwt_exp - jwt_iat, 900);
    let expires_in = token_body["expires_in"].as_u64().expect("expires_in u64");
    let min_expires_in = jwt_exp.saturating_sub(after_exchange_now);
    assert!(
        (min_expires_in..=900).contains(&expires_in),
        "expires_in ({expires_in}) out of exact wall-clock bound [{min_expires_in}, 900] (iat={jwt_iat}, exp={jwt_exp}, after={after_exchange_now})"
    );

    // Also test /anthropic/v1/oauth/token alias.
    let resp_alias = exchange_token(
        &client,
        &format!("http://{}/anthropic/v1/oauth/token", server.proxy_addr),
        "urn:ietf:params:oauth:grant-type:jwt-bearer",
        &ci_assertion,
    )
    .await;
    assert_eq!(resp_alias.status(), 200);

    // Proxy /v1/messages using federated at+jwt via both x-api-key and Authorization: Bearer.
    let msg_xapikey = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("x-api-key", &ci_jwt)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .body(MESSAGE_BODY)
        .send()
        .await
        .expect("proxy x-api-key");
    assert_eq!(msg_xapikey.status(), 200);

    let msg_bearer = client
        .post(format!(
            "http://{}/anthropic/v1/messages",
            server.proxy_addr
        ))
        .header("authorization", format!("Bearer {ci_jwt}"))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .body(MESSAGE_BODY)
        .send()
        .await
        .expect("proxy bearer");
    assert_eq!(msg_bearer.status(), 200);

    // --- Security rejections on token exchange ---
    // Wrong grant_type -> 400 unsupported_grant_type
    let bad_grant = exchange_token(
        &client,
        &format!("http://{}/v1/oauth/token", server.proxy_addr),
        "client_credentials",
        &ci_assertion,
    )
    .await;
    assert_eq!(bad_grant.status(), 400);
    let bad_grant_json: Value = bad_grant.json().await.unwrap();
    assert_eq!(bad_grant_json["error"], "unsupported_grant_type");

    // 32 KiB+ oversized body -> 413
    let huge = "a".repeat(33 * 1024);
    let oversized = exchange_token(
        &client,
        &format!("http://{}/v1/oauth/token", server.proxy_addr),
        "urn:ietf:params:oauth:grant-type:jwt-bearer",
        &huge,
    )
    .await;
    assert_eq!(oversized.status(), 413);

    // alg: none -> 400
    let alg_none_header = URL_SAFE_NO_PAD.encode(br#"{"alg":"none","typ":"JWT"}"#);
    let alg_none_claims = URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&json!({
            "iss": idp.issuer,
            "aud": "https://cc-lb.local",
            "sub": "repo:org/app:ref:main",
            "env": "ci",
            "exp": now + 300,
        }))
        .unwrap(),
    );
    let alg_none = format!("{alg_none_header}.{alg_none_claims}.");
    let alg_none_resp = exchange_token(
        &client,
        &format!("http://{}/v1/oauth/token", server.proxy_addr),
        "urn:ietf:params:oauth:grant-type:jwt-bearer",
        &alg_none,
    )
    .await;
    assert_eq!(alg_none_resp.status(), 400);

    // Unverified email rejected -> 403 access_denied (matches no rule)
    let unverified_assertion = idp.sign_assertion(json!({
        "iss": idp.issuer,
        "aud": "https://cc-lb.local",
        "sub": "human-alice",
        "email": "alice@runbear.test",
        "email_verified": false,
        "exp": now + 300,
    }));
    let unverified_resp = exchange_token(
        &client,
        &format!("http://{}/v1/oauth/token", server.proxy_addr),
        "urn:ietf:params:oauth:grant-type:jwt-bearer",
        &unverified_assertion,
    )
    .await;
    assert_eq!(unverified_resp.status(), 403);

    // Wrong audience / expired / tampered signature -> 400 invalid_grant
    let bad_aud = idp.sign_assertion(json!({
        "iss": idp.issuer,
        "aud": "https://wrong.audience",
        "sub": "human-alice",
        "email": "alice@runbear.test",
        "email_verified": true,
        "exp": now + 300,
    }));
    assert_eq!(
        exchange_token(
            &client,
            &format!("http://{}/v1/oauth/token", server.proxy_addr),
            "urn:ietf:params:oauth:grant-type:jwt-bearer",
            &bad_aud
        )
        .await
        .status(),
        400
    );

    let expired_assertion = idp.sign_assertion(json!({
        "iss": idp.issuer,
        "aud": "https://cc-lb.local",
        "sub": "human-alice",
        "email": "alice@runbear.test",
        "email_verified": true,
        "exp": now.saturating_sub(300),
    }));
    assert_eq!(
        exchange_token(
            &client,
            &format!("http://{}/v1/oauth/token", server.proxy_addr),
            "urn:ietf:params:oauth:grant-type:jwt-bearer",
            &expired_assertion
        )
        .await
        .status(),
        400
    );

    let mut tampered = ci_assertion.clone();
    tampered.pop();
    tampered.push(if ci_assertion.ends_with('A') {
        'B'
    } else {
        'A'
    });
    assert_eq!(
        exchange_token(
            &client,
            &format!("http://{}/v1/oauth/token", server.proxy_addr),
            "urn:ietf:params:oauth:grant-type:jwt-bearer",
            &tampered
        )
        .await
        .status(),
        400
    );

    // --- JIT Human provisioning + LimitEngine continuity across two distinct JWT exchanges ---
    let jit_assertion = idp.sign_assertion(json!({
        "iss": idp.issuer,
        "aud": "https://cc-lb.local",
        "sub": "human-alice",
        "email": "alice@runbear.test",
        "email_verified": true,
        "exp": now + 300,
    }));
    let jit_token_1: Value = exchange_token(
        &client,
        &format!("http://{}/v1/oauth/token", server.proxy_addr),
        "urn:ietf:params:oauth:grant-type:jwt-bearer",
        &jit_assertion,
    )
    .await
    .json()
    .await
    .unwrap();
    let jwt_1 = jit_token_1["access_token"].as_str().unwrap().to_owned();

    let jit_token_2: Value = exchange_token(
        &client,
        &format!("http://{}/v1/oauth/token", server.proxy_addr),
        "urn:ietf:params:oauth:grant-type:jwt-bearer",
        &jit_assertion,
    )
    .await
    .json()
    .await
    .unwrap();
    let jwt_2 = jit_token_2["access_token"].as_str().unwrap().to_owned();
    assert_ne!(jwt_1, jwt_2);

    // Use up the 2-request limit across two different JWTs (jwt_1 and jwt_2).
    for (tok, expected_status) in [(&jwt_1, 200u16), (&jwt_2, 200u16), (&jwt_2, 429u16)] {
        let r = client
            .post(format!("http://{}/v1/messages", server.proxy_addr))
            .header("x-api-key", tok)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .body(MESSAGE_BODY)
            .send()
            .await
            .unwrap();
        assert_eq!(
            r.status().as_u16(),
            expected_status,
            "unexpected status for JIT token request"
        );
    }

    // Disabling the JIT principal blocks BOTH new token exchange (403) AND proxy calls (403).
    let ext = server
        .storage
        .get_external_identity(&idp.issuer, "human-alice")
        .await
        .unwrap()
        .expect("JIT external identity persisted");
    let disable_resp = client
        .post(format!(
            "http://{}/admin/v1/principals/{}/disable",
            server.admin_addr, ext.principal_id
        ))
        .header("authorization", format!("Bearer {}", server.admin_token))
        .header("if-match", "0")
        .send()
        .await
        .unwrap();
    assert_eq!(disable_resp.status(), 200);

    let re_exchange_disabled = exchange_token(
        &client,
        &format!("http://{}/v1/oauth/token", server.proxy_addr),
        "urn:ietf:params:oauth:grant-type:jwt-bearer",
        &jit_assertion,
    )
    .await;
    assert_eq!(re_exchange_disabled.status(), 403);

    let proxy_disabled = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("x-api-key", &jwt_1)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .body(MESSAGE_BODY)
        .send()
        .await
        .unwrap();
    assert_eq!(proxy_disabled.status(), 403);

    // --- Signing key rotation & retirement ---
    let keys_before = server.storage.list_federation_signing_keys().await.unwrap();
    assert_eq!(keys_before.len(), 1);
    let old_kid = keys_before[0].kid.clone();

    let next_pair = cc_lb_oidc::FederatedSigningKeyPair::generate("fed-rotated-2".to_owned())
        .expect("generate rotated signing key");
    let aead = cc_lb_aead::AeadService::from_master_key([0x5a; 32]); // won't matter if we decrypt? Wait: common uses AEAD key from env/config; we only rotate & check verify_only -> retire on old_kid!
    // Use public key only in storage since next_key won't be used to sign until needed, or read server's key? Wait: ci_jwt signed with old_kid should stay valid under verify_only!
    let _ = aead;
    let fake_ciphertext = URL_SAFE_NO_PAD.encode(b"placeholder-for-rotate-test");
    let _ = next_pair;
    server
        .storage
        .rotate_federation_signing_key(
            FederationSigningKeyCreate {
                kid: "fed-rotated-2".to_owned(),
                algorithm: "EdDSA".to_owned(),
                public_key_b64: URL_SAFE_NO_PAD.encode([7u8; 32]),
                private_key_ciphertext: fake_ciphertext,
            },
            now + 10,
        )
        .await
        .expect("rotate signing key");

    // Rebind DynamicView cleanly via Admin API no-op update.
    let p_latest = PrincipalStore::get_by_id(&*server.storage, explicit_principal.id)
        .await
        .unwrap()
        .unwrap();
    let rebind_ok = client
        .post(format!(
            "http://{}/admin/v1/principals/{}/enable",
            server.admin_addr, explicit_principal.id
        ))
        .header("authorization", format!("Bearer {}", server.admin_token))
        .header("if-match", p_latest.revision.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(rebind_ok.status(), 200);

    // Old ci_jwt still works while old_kid is verify_only!
    let still_valid = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("x-api-key", &ci_jwt)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .body(MESSAGE_BODY)
        .send()
        .await
        .unwrap();
    assert_eq!(still_valid.status(), 200);

    // Retire old_kid and rebind DynamicView -> old ci_jwt must fail with 401!
    server
        .storage
        .retire_federation_signing_key(&old_kid, now + 20)
        .await
        .expect("retire old key");
    let p_latest = PrincipalStore::get_by_id(&*server.storage, explicit_principal.id)
        .await
        .unwrap()
        .unwrap();
    let rebind_retire = client
        .post(format!(
            "http://{}/admin/v1/principals/{}/enable",
            server.admin_addr, explicit_principal.id
        ))
        .header("authorization", format!("Bearer {}", server.admin_token))
        .header("if-match", p_latest.revision.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(rebind_retire.status(), 200);

    let after_retire = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("x-api-key", &ci_jwt)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .body(MESSAGE_BODY)
        .send()
        .await
        .unwrap();
    assert_eq!(after_retire.status(), 401);
}

#[tokio::test]
async fn federated_qa_protocol_abuse_scrubbing_sse_and_audit() {
    use sqlx::{Row as _, sqlite::SqlitePoolOptions};
    use std::time::Duration;

    let recorder = fake_anthropic::RequestRecorder::new();
    let server = common::spawn_inprocess_server_with_fake_config(
        "",
        fake_anthropic::AppConfig {
            recorder: recorder.clone(),
            ..fake_anthropic::AppConfig::default()
        },
    )
    .await;
    let client = reqwest::Client::new();
    let now = now_unix_secs();

    // QA-01: Token routes reject non-POST with 405 and unauthenticated /v1/messages rejects 401 before upstream.
    for path in ["/v1/oauth/token", "/anthropic/v1/oauth/token"] {
        let resp = client
            .get(format!("http://{}{path}", server.proxy_addr))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 405, "{path} GET must return 405");
    }
    let unauth = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .body(MESSAGE_BODY)
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), 401);
    assert_eq!(recorder.count("/v1/messages"), 0);

    // Setup IdP, one Machine principal and one Human principal.
    let idp = MockOidcIdp::new("idp-qa-key", "https://qa-idp.example.test");
    let issuer = server
        .storage
        .create_federation_issuer(
            FederationIssuerCreate {
                id: Some("qa-idp".to_owned()),
                name: "qa-idp".to_owned(),
                issuer_url: idp.issuer.clone(),
                jwks_uri: None,
                inline_jwks: Some(idp.inline_jwks_json()),
                proxy_header: None,
                fallback_subject_claim: None,
                audiences: vec!["https://cc-lb.local".to_owned()],
                enabled: true,
                seeded_by_config: false,
            },
            now,
        )
        .await
        .unwrap();

    let machine_p = PrincipalStore::create(
        &*server.storage,
        PrincipalCreate {
            name: "qa-machine".to_owned(),
            kind: PrincipalKind::Machine,
            allowed_models: vec!["claude-3-5-sonnet-20241022".to_owned()],
            allowed_upstreams: vec![],
            default_limits: vec![],
            cache_keepalive: None,
            openai_oauth_compat: None,
        },
        now,
    )
    .await
    .unwrap();
    let human_p = PrincipalStore::create(
        &*server.storage,
        PrincipalCreate {
            name: "qa-human".to_owned(),
            kind: PrincipalKind::Human,
            allowed_models: vec!["claude-3-5-sonnet-20241022".to_owned()],
            allowed_upstreams: vec![],
            default_limits: vec![],
            cache_keepalive: None,
            openai_oauth_compat: None,
        },
        now,
    )
    .await
    .unwrap();

    server
        .storage
        .create_federation_rule(
            FederationRuleCreate {
                id: Some("qa-rule-machine".to_owned()),
                issuer_id: issuer.id.clone(),
                name: "01-machine".to_owned(),
                match_claims: FederationMatchClaims {
                    sub_exact: Some("svc:runner".to_owned()),
                    ..Default::default()
                },
                mapping_mode: FederationMappingMode::ExplicitPrincipal,
                target_principal_id: Some(machine_p.id),
                jit_template: None,
                token_ttl_secs: 900,
                enabled: true,
                seeded_by_config: false,
            },
            now,
        )
        .await
        .unwrap();
    server
        .storage
        .create_federation_rule(
            FederationRuleCreate {
                id: Some("qa-rule-human".to_owned()),
                issuer_id: issuer.id.clone(),
                name: "02-human".to_owned(),
                match_claims: FederationMatchClaims {
                    email: Some("dev@example.com".to_owned()),
                    ..Default::default()
                },
                mapping_mode: FederationMappingMode::ExplicitPrincipal,
                target_principal_id: Some(human_p.id),
                jit_template: None,
                token_ttl_secs: 900,
                enabled: true,
                seeded_by_config: false,
            },
            now,
        )
        .await
        .unwrap();

    // QA-02: JSON payload with WIF metadata fields + tight IdP exp clamping + headers.
    let machine_assertion = idp.sign_assertion(json!({
        "iss": idp.issuer,
        "aud": "https://cc-lb.local",
        "sub": "svc:runner",
        "exp": now + 120,
        "iat": now,
    }));
    let json_exchange = client
        .post(format!("http://{}/v1/oauth/token", server.proxy_addr))
        .json(&json!({
            "grant_type": "urn:ietf:params:oauth:grant-type:jwt-bearer",
            "assertion": machine_assertion,
            "federation_rule_id": "qa-rule-machine",
            "organization_id": "org_test",
            "service_account_id": "sa_test",
            "workspace_id": "ws_test"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(json_exchange.status(), 200);
    assert_eq!(
        json_exchange
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        json_exchange
            .headers()
            .get("pragma")
            .and_then(|v| v.to_str().ok()),
        Some("no-cache")
    );
    let machine_json: Value = json_exchange.json().await.unwrap();
    let expires_in = machine_json["expires_in"].as_u64().unwrap();
    assert!(
        (110..=125).contains(&expires_in),
        "expected expires_in clamped to IdP exp (~120s), got {expires_in}"
    );
    let machine_jwt = machine_json["access_token"].as_str().unwrap().to_owned();

    // >16 KiB assertion inside a <32 KiB JSON body -> 400
    let big_assertion = "x".repeat(17 * 1024);
    let big_resp = client
        .post(format!("http://{}/v1/oauth/token", server.proxy_addr))
        .json(&json!({
            "grant_type": "urn:ietf:params:oauth:grant-type:jwt-bearer",
            "assertion": big_assertion,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(big_resp.status(), 400);

    // Exchange human JWT via form-urlencoded.
    let human_assertion = idp.sign_assertion(json!({
        "iss": idp.issuer,
        "aud": "https://cc-lb.local",
        "sub": "human-dev",
        "email": "dev@example.com",
        "email_verified": true,
        "exp": now + 600,
    }));
    let human_resp = exchange_token(
        &client,
        &format!("http://{}/anthropic/v1/oauth/token", server.proxy_addr),
        "urn:ietf:params:oauth:grant-type:jwt-bearer",
        &human_assertion,
    )
    .await;
    assert_eq!(human_resp.status(), 200);
    let human_jwt = human_resp.json::<Value>().await.unwrap()["access_token"]
        .as_str()
        .unwrap()
        .to_owned();

    // QA-07: GET /api/oauth/usage allows Human federated token (200) and rejects Machine federated token (403).
    let usage_human = client
        .get(format!("http://{}/api/oauth/usage", server.proxy_addr))
        .bearer_auth(&human_jwt)
        .send()
        .await
        .unwrap();
    assert_eq!(usage_human.status(), 200);
    let usage_machine = client
        .get(format!("http://{}/api/oauth/usage", server.proxy_addr))
        .bearer_auth(&machine_jwt)
        .send()
        .await
        .unwrap();
    assert_eq!(usage_machine.status(), 403);

    // QA-06: Cross-surface confusion rejects 401.
    assert_eq!(
        client
            .post(format!("http://{}/v1/messages", server.proxy_addr))
            .bearer_auth(&human_assertion)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .body(MESSAGE_BODY)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        client
            .get(format!("http://{}/admin/v1/principals", server.admin_addr))
            .bearer_auth(&human_jwt)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        client
            .post(format!("http://{}/v1/messages", server.proxy_addr))
            .bearer_auth(server.admin_token)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .body(MESSAGE_BODY)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );

    // QA-08: Static key coexistence + conflicting vs identical dual headers + upstream scrubbing.
    assert_eq!(
        client
            .post(format!("http://{}/v1/messages", server.proxy_addr))
            .header("x-api-key", &server.managed_key.plaintext)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .body(MESSAGE_BODY)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let conflicting_dual = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("x-api-key", &human_jwt)
        .bearer_auth(&server.managed_key.plaintext)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .body(MESSAGE_BODY)
        .send()
        .await
        .unwrap();
    assert_ne!(conflicting_dual.status(), 200);
    assert_eq!(conflicting_dual.status(), 401);

    let identical_dual = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("x-api-key", &human_jwt)
        .bearer_auth(&human_jwt)
        .header("cf-access-jwt-assertion", &human_assertion)
        .header(
            "cookie",
            "theme=dark; CF_Authorization=secret.cf.token; CF_AppSession=sess123",
        )
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .body(MESSAGE_BODY)
        .send()
        .await
        .unwrap();
    assert_eq!(identical_dual.status(), 200);

    // Inspect recorded upstream requests: zero downstream tokens or ingress headers leaked!
    let captured = recorder.snapshot();
    assert!(!captured.is_empty());
    for req in &captured {
        if req.path.starts_with("/v1/messages") {
            assert!(req.header("cf-access-jwt-assertion").is_none());
            if let Some(cookie) = req.header("cookie") {
                assert!(!cookie.contains("CF_Authorization"));
                assert!(!cookie.contains("CF_AppSession"));
            }
            if let Some(auth_h) = req.header("authorization") {
                assert!(!auth_h.contains(&human_jwt));
                assert!(!auth_h.contains(&machine_jwt));
            }
            if let Some(xkey_h) = req.header("x-api-key") {
                assert_ne!(xkey_h, human_jwt);
                assert_ne!(xkey_h, machine_jwt);
            }
        }
    }

    // QA-09: Federated SSE streaming succeeds cleanly.
    let sse_resp = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .bearer_auth(&human_jwt)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .body(r#"{"model":"claude-3-5-sonnet-20241022","max_tokens":16,"stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), 200);
    let sse_ct = sse_resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    assert!(
        sse_ct.contains("text/event-stream"),
        "content-type: {sse_ct}"
    );
    let sse_body = sse_resp.text().await.unwrap();
    assert!(sse_body.contains("message_start"));
    assert!(sse_body.contains("message_stop"));

    // QA-06 via REAL Admin HTTP API: rotate -> both tokens valid -> retire old -> old 401, new 200.
    let initial_kid = server.storage.list_federation_signing_keys().await.unwrap()[0]
        .kid
        .clone();
    let rotate_res = client
        .post(format!(
            "http://{}/admin/v1/federation/signing-keys/rotate",
            server.admin_addr
        ))
        .bearer_auth(server.admin_token)
        .send()
        .await
        .unwrap();
    assert_eq!(rotate_res.status(), 200);
    let new_kid = rotate_res.json::<Value>().await.unwrap()["signing_key"]["kid"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(initial_kid, new_kid);

    let rotated_human_jwt = exchange_token(
        &client,
        &format!("http://{}/v1/oauth/token", server.proxy_addr),
        "urn:ietf:params:oauth:grant-type:jwt-bearer",
        &human_assertion,
    )
    .await
    .json::<Value>()
    .await
    .unwrap()["access_token"]
        .as_str()
        .unwrap()
        .to_owned();

    for tok in [&human_jwt, &rotated_human_jwt] {
        assert_eq!(
            client
                .post(format!("http://{}/v1/messages", server.proxy_addr))
                .bearer_auth(tok)
                .header("anthropic-version", "2023-06-01")
                .header("content-type", "application/json")
                .body(MESSAGE_BODY)
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
    }

    let retire_res = client
        .post(format!(
            "http://{}/admin/v1/federation/signing-keys/{initial_kid}/retire",
            server.admin_addr
        ))
        .bearer_auth(server.admin_token)
        .send()
        .await
        .unwrap();
    assert_eq!(retire_res.status(), 200);
    assert_eq!(
        client
            .post(format!("http://{}/v1/messages", server.proxy_addr))
            .bearer_auth(&human_jwt)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .body(MESSAGE_BODY)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        client
            .post(format!("http://{}/v1/messages", server.proxy_addr))
            .bearer_auth(&rotated_human_jwt)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .body(MESSAGE_BODY)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    // QA-07: Narrow allowed_models via Admin API -> unexpired rotated_human_jwt immediately returns 403.
    let narrow_models = client
        .put(format!(
            "http://{}/admin/v1/principals/{}/allowed_models",
            server.admin_addr, human_p.id
        ))
        .bearer_auth(server.admin_token)
        .json(&json!({
            "models": ["claude-haiku-3-5"],
            "expected_revision": 0
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(narrow_models.status(), 200);
    assert_eq!(
        client
            .post(format!("http://{}/v1/messages", server.proxy_addr))
            .bearer_auth(&rotated_human_jwt)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .body(MESSAGE_BODY)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );

    // QA-11: Synchronous audit_log_v1 + async request_events_v1 verification + secret redaction.
    let pool = SqlitePoolOptions::new()
        .max_connections(2)
        .acquire_timeout(Duration::from_secs(5))
        .connect(&format!("sqlite://{}", server.sqlite_path.display()))
        .await
        .unwrap();

    let audit_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let audit_rows = loop {
        let rows = sqlx::query(
            "SELECT admin_action, api_key_id, principal_id, payload
             FROM audit_log_v1
             WHERE admin_action LIKE 'federation_%'",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        if rows
            .iter()
            .any(|r| r.get::<String, _>("admin_action") == "federation_token_exchange")
        {
            break rows;
        }
        assert!(
            tokio::time::Instant::now() < audit_deadline,
            "expected federation_token_exchange audit row within 5s"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    for row in &audit_rows {
        assert!(row.get::<Option<String>, _>("api_key_id").is_none());
        let payload = row.get::<Option<String>, _>("payload").unwrap_or_default();
        assert!(!payload.contains(&human_assertion));
        assert!(!payload.contains(&machine_assertion));
        assert!(!payload.contains(&human_jwt));
        assert!(!payload.contains(&rotated_human_jwt));
        assert!(!payload.contains("PRIVATE KEY"));
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let count_row = sqlx::query(
            "SELECT COUNT(*) AS cnt FROM request_events_v1 WHERE principal_id = ? AND key_id IS NULL",
        )
        .bind(human_p.id.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
        if count_row.get::<i64, _>("cnt") >= 2 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for federated request_events_v1 rows with key_id IS NULL"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn federated_websocket_handshake_and_revocation() {
    use futures_util::{SinkExt, StreamExt};
    use std::time::Duration;
    use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

    let fake_ws = crate::openai_oauth_public_media::spawn().await;
    let server = common::spawn_inprocess_server_with_principal_limits_and_messages_cap(
        "",
        Vec::new(),
        fake_anthropic::AppConfig::default(),
        1 << 20,
    )
    .await;
    let client = reqwest::Client::new();
    let now = now_unix_secs();

    let upstream_id = common::create_upstream_with_credential(
        &client,
        server.admin_addr,
        server.admin_token,
        json!({
            "name": "ws-oauth",
            "kind": "openai_oauth",
            "base_url": fake_ws.base,
        }),
        common::FixtureCredential::OAuth(json!({
            "access_token": "test-access",
            "refresh_token": "",
            "expires_at_unix_secs": 4102444800u64,
            "account_id": "acct-test",
            "scopes": [],
            "never_refresh": true
        })),
    )
    .await;
    let upstream_uuid = uuid::Uuid::parse_str(&upstream_id).unwrap();

    let idp = MockOidcIdp::new("idp-ws", "https://ws-idp.example.test");
    let issuer = server
        .storage
        .create_federation_issuer(
            FederationIssuerCreate {
                id: Some("ws-idp".to_owned()),
                name: "ws-idp".to_owned(),
                issuer_url: idp.issuer.clone(),
                jwks_uri: None,
                inline_jwks: Some(idp.inline_jwks_json()),
                proxy_header: None,
                fallback_subject_claim: None,
                audiences: vec!["https://cc-lb.local".to_owned()],
                enabled: true,
                seeded_by_config: false,
            },
            now,
        )
        .await
        .unwrap();
    let ws_principal = PrincipalStore::create(
        &*server.storage,
        PrincipalCreate {
            name: "ws-user".to_owned(),
            kind: PrincipalKind::Human,
            allowed_models: vec![],
            allowed_upstreams: vec![upstream_uuid],
            default_limits: vec![],
            cache_keepalive: None,
            openai_oauth_compat: None,
        },
        now,
    )
    .await
    .unwrap();
    server
        .storage
        .create_federation_rule(
            FederationRuleCreate {
                id: Some("ws-rule".to_owned()),
                issuer_id: issuer.id.clone(),
                name: "ws-rule".to_owned(),
                match_claims: FederationMatchClaims {
                    sub_exact: Some("ws-sub".to_owned()),
                    ..Default::default()
                },
                mapping_mode: FederationMappingMode::ExplicitPrincipal,
                target_principal_id: Some(ws_principal.id),
                jit_template: None,
                token_ttl_secs: 900,
                enabled: true,
                seeded_by_config: false,
            },
            now,
        )
        .await
        .unwrap();

    let assertion = idp.sign_assertion(json!({
        "iss": idp.issuer,
        "aud": "https://cc-lb.local",
        "sub": "ws-sub",
        "exp": now + 600,
    }));
    let jwt = exchange_token(
        &client,
        &format!("http://{}/v1/oauth/token", server.proxy_addr),
        "urn:ietf:params:oauth:grant-type:jwt-bearer",
        &assertion,
    )
    .await
    .json::<Value>()
    .await
    .unwrap()["access_token"]
        .as_str()
        .unwrap()
        .to_owned();

    // Connect WebSocket with federated at+jwt.
    let mut ws_req = format!(
        "ws://{}/openai/backend-api/codex/responses",
        server.proxy_addr
    )
    .into_client_request()
    .unwrap();
    ws_req
        .headers_mut()
        .insert("authorization", format!("Bearer {jwt}").parse().unwrap());
    let (mut socket, _) = tokio::time::timeout(
        Duration::from_secs(10),
        tokio_tungstenite::connect_async(ws_req),
    )
    .await
    .expect("ws connect timeout")
    .unwrap();
    socket
        .send(Message::Text(
            r#"{"type":"response.create","model":"gpt-test","stream_id":"fed-ws-1","input":"hi"}"#
                .into(),
        ))
        .await
        .unwrap();
    let frame1 = tokio::time::timeout(Duration::from_secs(10), socket.next())
        .await
        .expect("frame1 timeout")
        .unwrap()
        .unwrap();
    let frame2 = tokio::time::timeout(Duration::from_secs(10), socket.next())
        .await
        .expect("frame2 timeout")
        .unwrap()
        .unwrap();
    assert!(matches!(frame1, Message::Text(_)));
    assert!(matches!(frame2, Message::Text(_)));

    // Disable principal -> next turn on existing WS rejects & new WS handshake rejects 403!
    let disable_resp = client
        .post(format!(
            "http://{}/admin/v1/principals/{}/disable",
            server.admin_addr, ws_principal.id
        ))
        .bearer_auth(server.admin_token)
        .header("if-match", "0")
        .send()
        .await
        .unwrap();
    assert_eq!(disable_resp.status(), 200);

    socket
        .send(Message::Text(
            r#"{"type":"response.create","model":"gpt-test","stream_id":"fed-ws-2","input":"after-disable"}"#
                .into(),
        ))
        .await
        .unwrap();
    let err_frame = tokio::time::timeout(Duration::from_secs(10), socket.next())
        .await
        .expect("err_frame timeout")
        .unwrap()
        .unwrap();
    let err_text = match err_frame {
        Message::Text(t) => t.to_string(),
        other => panic!("expected error text frame after disable, got {other:?}"),
    };
    assert!(
        err_text.contains("403") || err_text.contains("disabled") || err_text.contains("error"),
        "unexpected post-disable WS frame: {err_text}"
    );

    let mut blocked_req = format!(
        "ws://{}/openai/backend-api/codex/responses",
        server.proxy_addr
    )
    .into_client_request()
    .unwrap();
    blocked_req
        .headers_mut()
        .insert("authorization", format!("Bearer {jwt}").parse().unwrap());
    let blocked_err = tokio::time::timeout(
        Duration::from_secs(10),
        tokio_tungstenite::connect_async(blocked_req),
    )
    .await
    .expect("blocked ws connect timeout")
    .expect_err("disabled principal WS handshake must fail");
    let err_str = blocked_err.to_string();
    assert!(
        err_str.contains("403"),
        "expected 403 handshake rejection, got: {err_str}"
    );
}

#[tokio::test]
async fn hiding_an_issuer_from_connect_leaves_sign_in_alone() {
    let server =
        common::spawn_inprocess_server_with_fake_config("", fake_anthropic::AppConfig::default())
            .await;
    let client = reqwest::Client::new();
    let now = now_unix_secs();
    let idp = MockOidcIdp::new("hidden-kid", "https://hidden.example.test");
    let admin = format!("http://{}/admin/v1/federation", server.admin_addr);
    for (path, body) in [
        (
            "issuers",
            json!({
                "id": "hidden-idp",
                "name": "hidden-idp",
                "issuer_url": idp.issuer,
                "inline_jwks": idp.inline_jwks_json(),
                "audiences": ["cc-lb"],
                "proxy_header": "x-goog-iap-jwt-assertion",
            }),
        ),
        (
            "rules",
            json!({
                "issuer_id": "hidden-idp",
                "name": "everyone",
                "mapping_mode": "jit_human",
                "jit_template": {},
            }),
        ),
    ] {
        let created = client
            .post(format!("{admin}/{path}"))
            .bearer_auth(server.admin_token)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(created.status(), 201);
    }
    let assertion = |subject: &str| {
        idp.sign_assertion(json!({
            "iss": idp.issuer,
            "aud": "cc-lb",
            "sub": subject,
            "email": format!("{subject}@example.test"),
            "exp": now + 900,
            "iat": now,
        }))
    };
    let call = async |name: &str, value: &str| {
        client
            .post(format!("http://{}/v1/messages", server.proxy_addr))
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .header(name, value)
            .body(MESSAGE_BODY)
            .send()
            .await
            .unwrap()
            .status()
    };
    let exchange_url = format!("http://{}/v1/oauth/token", server.proxy_addr);
    let exchange = async |subject: &str| -> String {
        let response = exchange_token(
            &client,
            &exchange_url,
            "urn:ietf:params:oauth:grant-type:jwt-bearer",
            &assertion(subject),
        )
        .await;
        assert_eq!(response.status(), 200, "{subject}");
        let body: Value = response.json().await.unwrap();
        body["access_token"].as_str().unwrap().to_owned()
    };

    let issued_before = exchange("before").await;
    let header_before = assertion("before");
    assert_eq!(call("x-goog-iap-jwt-assertion", &header_before).await, 200);
    let fingerprint = server
        .storage
        .federation_revision_fingerprint()
        .await
        .unwrap();

    let hidden = client
        .put(format!("{admin}/connect"))
        .bearer_auth(server.admin_token)
        .header("if-match", "W/\"0\"")
        .json(&json!({ "default_issuer_id": null, "hidden_issuer_ids": ["hidden-idp"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(hidden.status(), 200);

    assert_eq!(call("x-api-key", &issued_before).await, 200);
    assert_eq!(call("x-goog-iap-jwt-assertion", &header_before).await, 200);
    let issued_after = exchange("after").await;
    assert_eq!(call("x-api-key", &issued_after).await, 200);
    assert_eq!(
        call("x-goog-iap-jwt-assertion", &assertion("after")).await,
        200
    );
    // Serving state follows this fingerprint, so no cached sign-in was dropped.
    assert_eq!(
        server
            .storage
            .federation_revision_fingerprint()
            .await
            .unwrap(),
        fingerprint
    );
}

#[tokio::test]
async fn federation_bootstrap_idempotency_never_reenables_disabled_records() {
    let dir = tempfile::tempdir().unwrap();
    let sqlite_path = dir.path().join("bootstrap_idempotency.sqlite");
    let storage = cc_lb_storage_sqlite::open_sqlite(
        &format!("sqlite://{}", sqlite_path.display()),
        std::sync::Arc::new(cc_lb_clock::SystemClock),
    )
    .await
    .unwrap();
    use cc_lb_storage_api::MetaStore as _;
    storage.initialize().await.unwrap();
    let idp = MockOidcIdp::new("boot-kid", "https://boot-idp.example.test");

    let cfg = cc_lb_config::FederationConfig {
        enabled: true,
        token_issuer: "cc-lb".to_owned(),
        allow_loopback_jwks_http: false,
        issuers: vec![cc_lb_config::FederationIssuerBootstrapConfig {
            id: Some("boot-issuer".to_owned()),
            name: "boot-issuer".to_owned(),
            issuer_url: idp.issuer.clone(),
            jwks_uri: None,
            inline_jwks: Some(idp.inline_jwks_json()),
            proxy_header: None,
            fallback_subject_claim: None,
            audiences: vec!["cc-lb".to_owned()],
            enabled: true,
        }],
        rules: vec![cc_lb_config::FederationRuleBootstrapConfig {
            id: Some("boot-rule".to_owned()),
            issuer_id: "boot-issuer".to_owned(),
            name: "boot-rule".to_owned(),
            match_claims: cc_lb_config::FederationMatchClaimsConfig {
                email_domain: Some("example.test".to_owned()),
                audiences_any: vec![" cc-lb ".to_owned(), "cc-lb".to_owned()],
                ..Default::default()
            },
            mapping_mode: cc_lb_config::FederationMappingModeConfig::JitHuman,
            target_principal_id: None,
            target_principal_name: None,
            jit_template: Some(cc_lb_config::FederationJitTemplateConfig::default()),
            token_ttl_secs: 900,
            enabled: true,
        }],
    };

    let now = now_unix_secs();
    cc_lb_runtime_sync::federation_bootstrap::bootstrap_federation_config(&storage, &cfg, now)
        .await
        .unwrap();

    // Admin disables both issuer and rule.
    storage
        .update_federation_issuer(
            "boot-issuer",
            0,
            cc_lb_storage_api::FederationIssuerUpdate {
                enabled: Some(false),
                ..Default::default()
            },
            now + 5,
        )
        .await
        .unwrap()
        .unwrap();
    storage
        .update_federation_rule(
            "boot-rule",
            0,
            cc_lb_storage_api::FederationRuleUpdate {
                enabled: Some(false),
                ..Default::default()
            },
            now + 5,
        )
        .await
        .unwrap()
        .unwrap();

    // Second boot with enabled=true in config must keep both disabled!
    cc_lb_runtime_sync::federation_bootstrap::bootstrap_federation_config(&storage, &cfg, now + 10)
        .await
        .unwrap();
    let issuer = storage
        .get_federation_issuer("boot-issuer")
        .await
        .unwrap()
        .unwrap();
    let rule = storage
        .get_federation_rule("boot-rule")
        .await
        .unwrap()
        .unwrap();
    assert!(!issuer.enabled);
    assert_eq!(issuer.revision, 1);
    assert!(!rule.enabled);
    assert_eq!(rule.revision, 1);
    assert_eq!(rule.match_claims.audiences_any, ["cc-lb"]);
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn federated_postgres_multi_replica_and_split_mode_propagation() {
    use axum::{Router, routing::post};
    use cc_lb_aead::AeadService;
    use cc_lb_config::{AdminAuthProviderConfig, Config, PostgresPoolConfig, StorageConfig};
    use cc_lb_server::app::{ProxyRole, build_app_with_storage, build_proxy_app_with_storage};
    use cc_lb_storage_api::Storage as StorageTrait;
    use cc_lb_storage_postgres::adapter::retry::RetryPolicy;
    use cc_lb_storage_postgres::{PostgresManagedKeyStore, PostgresStorage};
    use sqlx::postgres::PgPoolOptions;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::net::TcpListener;

    let Ok(admin_pg_url) =
        std::env::var("TEST_DATABASE_URL").or_else(|_| std::env::var("CI_POSTGRES_URL"))
    else {
        eprintln!("skipped: TEST_DATABASE_URL / CI_POSTGRES_URL unset");
        return;
    };

    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let db =
        common::IsolatedPostgresDb::create(&admin_pg_url, "cc_lb_fed_qa", "CC_LB_PG_FULL_TEMPLATE")
            .await
            .expect("create isolated PG DB");

    // Fake Anthropic upstream responding 200 to /v1/messages.
    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    let upstream_app = Router::new().route(
        "/v1/messages",
        post(|| async {
            (
                [(axum::http::header::CONTENT_TYPE, "application/json")],
                r#"{"id":"msg_pg","type":"message","role":"assistant","model":"claude-3-5-sonnet-20241022","content":[{"type":"text","text":"ok"}],"stop_reason":"end_turn","usage":{"input_tokens":5,"output_tokens":3}}"#,
            )
        }),
    );
    let upstream_task =
        tokio::spawn(async move { axum::serve(upstream_listener, upstream_app).await });

    let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
    let pool = PgPoolOptions::new()
        .max_connections(16)
        .connect(&db.url)
        .await
        .expect("connect isolated PG");
    let managed_a: Arc<dyn cc_lb_storage_api::ManagedKeyStore> =
        Arc::new(PostgresManagedKeyStore::new(
            pool.clone(),
            Arc::new(RetryPolicy::default()),
            clock.clone(),
        ));
    let storage_a: Arc<dyn StorageTrait> =
        Arc::new(PostgresStorage::new(pool.clone(), clock.clone()));
    storage_a.initialize().await.expect("PG migrations");
    common::seed_app_testing_storage(
        storage_a.as_ref(),
        Some(url::Url::parse(&format!("http://{upstream_addr}")).unwrap()),
        &*clock,
    )
    .await
    .expect("seed upstream");

    let mut cfg = Config::default();
    cfg.listener.proxy_addr = "127.0.0.1:0".parse().unwrap();
    cfg.listener.admin_addr = "127.0.0.1:0".parse().unwrap();
    cfg.storage = StorageConfig::Postgres {
        url: db.url.clone(),
        pool: PostgresPoolConfig::default(),
    };
    cfg.admin.auth.providers = vec![AdminAuthProviderConfig::StaticToken {
        id: "test".to_owned(),
        token_env: common::TEST_NONEMPTY_ENV.to_owned(),
    }];
    let aead = Arc::new(AeadService::from_master_key([0u8; 32]));

    let app_a = build_app_with_storage(
        cfg.clone(),
        None,
        managed_a,
        storage_a,
        aead.clone(),
        clock.clone(),
    )
    .await
    .expect("build replica A (admin + proxy)");

    let pool_b = PgPoolOptions::new()
        .max_connections(16)
        .connect(&db.url)
        .await
        .expect("connect pool B");
    let managed_b: Arc<dyn cc_lb_storage_api::ManagedKeyStore> =
        Arc::new(PostgresManagedKeyStore::new(
            pool_b.clone(),
            Arc::new(RetryPolicy::default()),
            clock.clone(),
        ));
    let storage_b: Arc<dyn StorageTrait> = Arc::new(PostgresStorage::new(pool_b, clock.clone()));
    let proxy_b =
        build_proxy_app_with_storage(cfg, ProxyRole::ProxyOnly, managed_b, storage_b, aead, clock)
            .await
            .expect("build split replica B (proxy only)");

    let pa_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let admin_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let pb_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_a_addr = pa_listener.local_addr().unwrap();
    let admin_a_addr = admin_listener.local_addr().unwrap();
    let proxy_b_addr = pb_listener.local_addr().unwrap();

    let t_pa = tokio::spawn({
        let router = app_a.router.clone();
        async move { axum::serve(pa_listener, router).await }
    });
    let t_ad = tokio::spawn({
        let router = app_a.admin_router.clone();
        async move { axum::serve(admin_listener, router).await }
    });
    let t_pb = tokio::spawn({
        let router = proxy_b.router.clone();
        async move { axum::serve(pb_listener, router).await }
    });
    let _keep_apps = (&app_a, &proxy_b);

    let client = reqwest::Client::new();
    let now = now_unix_secs();
    let idp = MockOidcIdp::new("pg-idp-kid", "https://pg-idp.example.test");
    let admin_token = std::env::var(common::TEST_NONEMPTY_ENV).unwrap();
    let admin_token = admin_token.as_str();

    // 1. Admin (on Replica A) creates issuer and JIT rule.
    assert_eq!(
        client
            .post(format!("http://{admin_a_addr}/admin/v1/federation/issuers"))
            .bearer_auth(admin_token)
            .json(&json!({
                "id": "pg-issuer",
                "name": "pg-issuer",
                "issuer_url": idp.issuer,
                "inline_jwks": idp.inline_jwks_json(),
                "audiences": ["https://cc-lb.local"],
                "enabled": true
            }))
            .send()
            .await
            .unwrap()
            .status(),
        201
    );
    assert_eq!(
        client
            .post(format!("http://{admin_a_addr}/admin/v1/federation/rules"))
            .bearer_auth(admin_token)
            .json(&json!({
                "id": "pg-rule-jit",
                "issuer_id": "pg-issuer",
                "name": "pg-jit",
                "match_claims": { "email_domain": "pg.example" },
                "mapping_mode": "jit_human",
                "jit_template": {},
                "token_ttl_secs": 900,
                "enabled": true
            }))
            .send()
            .await
            .unwrap()
            .status(),
        201
    );

    // 2. Exchange JIT token on Replica A -> IMMEDIATELY call Proxy B (cross-replica read-your-own-writes)!
    let assertion = idp.sign_assertion(json!({
        "iss": idp.issuer,
        "aud": "https://cc-lb.local",
        "sub": "pg-user-1",
        "email": "u1@pg.example",
        "email_verified": true,
        "exp": now + 600,
    }));
    let jwt_1 = exchange_token(
        &client,
        &format!("http://{proxy_a_addr}/v1/oauth/token"),
        "urn:ietf:params:oauth:grant-type:jwt-bearer",
        &assertion,
    )
    .await
    .json::<Value>()
    .await
    .unwrap()["access_token"]
        .as_str()
        .unwrap()
        .to_owned();

    // Poll briefly up to 3s for signing key sync if NOTIFY hasn't arrived yet; once signing key is loaded, on-miss PrincipalStore fallback resolves the brand-new JIT principal immediately!
    let mut reached_200 = false;
    for _ in 0..30 {
        let r = client
            .post(format!("http://{proxy_b_addr}/v1/messages"))
            .bearer_auth(&jwt_1)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .body(MESSAGE_BODY)
            .send()
            .await
            .unwrap();
        if r.status() == 200 {
            reached_200 = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        reached_200,
        "split Proxy B must accept freshly JIT-provisioned token from Proxy A"
    );

    // 3. Disable JIT principal on Admin A -> Proxy B converges and returns 403!
    let identities_json: Value = client
        .get(format!(
            "http://{admin_a_addr}/admin/v1/federation/identities"
        ))
        .bearer_auth(admin_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let jit_principal_id = identities_json["identities"][0]["principal_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        client
            .post(format!(
                "http://{admin_a_addr}/admin/v1/principals/{jit_principal_id}/disable"
            ))
            .bearer_auth(admin_token)
            .header("if-match", "0")
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let mut disabled_rejected = false;
    for _ in 0..40 {
        let r = client
            .post(format!("http://{proxy_b_addr}/v1/messages"))
            .bearer_auth(&jwt_1)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .body(MESSAGE_BODY)
            .send()
            .await
            .unwrap();
        if r.status() == 403 {
            disabled_rejected = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        disabled_rejected,
        "split Proxy B must return 403 after principal disable"
    );

    // 4. Rotate + Retire signing key on Admin A -> Proxy B converges and rejects jwt_1 with 401!
    let keys_json: Value = client
        .get(format!(
            "http://{admin_a_addr}/admin/v1/federation/signing-keys"
        ))
        .bearer_auth(admin_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let old_kid = keys_json["signing_keys"][0]["kid"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        client
            .post(format!(
                "http://{admin_a_addr}/admin/v1/federation/signing-keys/rotate"
            ))
            .bearer_auth(admin_token)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .post(format!(
                "http://{admin_a_addr}/admin/v1/federation/signing-keys/{old_kid}/retire"
            ))
            .bearer_auth(admin_token)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    let mut retired_rejected = false;
    for _ in 0..40 {
        let r = client
            .post(format!("http://{proxy_b_addr}/v1/messages"))
            .bearer_auth(&jwt_1)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .body(MESSAGE_BODY)
            .send()
            .await
            .unwrap();
        if r.status() == 401 {
            retired_rejected = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        retired_rejected,
        "split Proxy B must reject retired signing key"
    );

    t_pa.abort();
    t_ad.abort();
    t_pb.abort();
    upstream_task.abort();
    let _ = db.drop().await;
}

#[tokio::test]
async fn federated_token_exchange_rate_limit_isolated_per_peer_ip() {
    use axum::body::Body;
    use axum::extract::ConnectInfo;
    use axum::http::Request;
    use cc_lb_aead::AeadService;
    use cc_lb_config::{AdminAuthProviderConfig, Config, StorageConfig};
    use cc_lb_server::app::build_app_with_storage;
    use std::net::SocketAddr;
    use std::sync::Arc;
    use tokio::net::TcpListener;
    use tower::ServiceExt as _;

    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let dir = tempfile::tempdir().unwrap();
    let sqlite_path = dir.path().join("rate_limit_ip.sqlite");
    let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
    let storage = cc_lb_storage_sqlite::open_sqlite(
        &format!("sqlite://{}", sqlite_path.display()),
        clock.clone(),
    )
    .await
    .unwrap();
    use cc_lb_storage_api::MetaStore as _;
    storage.initialize().await.unwrap();

    let mut cfg = Config::default();
    cfg.listener.proxy_addr = "127.0.0.1:0".parse().unwrap();
    cfg.listener.admin_addr = "127.0.0.1:0".parse().unwrap();
    cfg.storage = StorageConfig::Sqlite {
        path: sqlite_path.clone(),
    };
    cfg.admin.auth.providers = vec![AdminAuthProviderConfig::StaticToken {
        id: "test".to_owned(),
        token_env: common::TEST_NONEMPTY_ENV.to_owned(),
    }];

    let storage_arc: Arc<dyn cc_lb_storage_api::Storage> = Arc::new(storage.clone());
    let managed_arc: Arc<dyn cc_lb_storage_api::ManagedKeyStore> = Arc::new(storage);
    let aead = Arc::new(AeadService::from_master_key([0u8; 32]));
    let app = build_app_with_storage(
        cfg,
        None,
        managed_arc,
        Arc::clone(&storage_arc),
        aead,
        clock,
    )
    .await
    .expect("build app for per-ip rate limit test");

    let peer_a = SocketAddr::from(([198, 51, 100, 1], 40001));
    let peer_b = SocketAddr::from(([198, 51, 100, 2], 40002));
    let make_req = |peer: SocketAddr| {
        let mut req = Request::builder()
            .method("POST")
            .uri("/v1/oauth/token")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"grant_type":"urn:ietf:params:oauth:grant-type:jwt-bearer","assertion":"not-a-jwt"}"#,
            ))
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(peer));
        req
    };

    // Check early duplicate-form rejection auditing before peer_a exhausts the global
    // rejection-audit burst bucket (`REJECT_AUDIT_BURST = 10`).
    let mut dup_form_req = Request::builder()
        .method("POST")
        .uri("/v1/oauth/token")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(
            "grant_type=urn:ietf:params:oauth:grant-type:jwt-bearer&assertion=a.b.c&assertion=x.y.z",
        ))
        .unwrap();
    dup_form_req.extensions_mut().insert(ConnectInfo(peer_b));
    let dup_form_resp = app.router.clone().oneshot(dup_form_req).await.unwrap();
    assert_eq!(dup_form_resp.status(), 400);
    let dup_bytes = axum::body::to_bytes(dup_form_resp.into_body(), 4096)
        .await
        .unwrap();
    let dup_json: Value = serde_json::from_slice(&dup_bytes).unwrap();
    assert_eq!(dup_json["error"], "invalid_request");

    // Early invalid_request (form duplicate) must be recorded in federation denial audit logs.
    let denial_audits = storage_arc
        .query_recent_audit(
            cc_lb_storage_api::AuditQueryScope::All,
            0,
            u64::MAX,
            50,
            true,
        )
        .await
        .unwrap();
    assert!(
        denial_audits.iter().any(|entry| {
            entry.admin_action.as_deref() == Some("federation_token_exchange_denied")
                && entry.status == 400
                && entry
                    .payload
                    .as_ref()
                    .and_then(|p| p.get("outcome"))
                    .and_then(|v| v.as_str())
                    == Some("invalid_request")
        }),
        "early form parse rejection must be audited"
    );

    let mut burst = tokio::task::JoinSet::new();
    for _ in 0..20 {
        let router = app.router.clone();
        let req = make_req(peer_a);
        burst.spawn(async move { router.oneshot(req).await.unwrap().status() });
    }
    while let Some(res) = burst.join_next().await {
        assert_eq!(
            res.unwrap(),
            400,
            "peer_a burst requests should fail validation before rate limit"
        );
    }
    let blocked_a = app.router.clone().oneshot(make_req(peer_a)).await.unwrap();
    assert_eq!(blocked_a.status(), 429, "peer_a 21st request must hit 429");
    assert!(blocked_a.headers().contains_key("retry-after"));

    // Rate limit must be enforced BEFORE buffering/parsing oversized bodies (>32 KiB).
    let oversized_body = vec![b'a'; 64 * 1024];
    let mut oversized_req = Request::builder()
        .method("POST")
        .uri("/v1/oauth/token")
        .header("content-type", "application/json")
        .body(Body::from(oversized_body))
        .unwrap();
    oversized_req.extensions_mut().insert(ConnectInfo(peer_a));
    let oversized_resp = app.router.clone().oneshot(oversized_req).await.unwrap();
    assert_eq!(
        oversized_resp.status(),
        429,
        "rate-limited caller sending >32KiB body must get 429 before body buffering"
    );

    // Distinct peer_b must have its own independent rate-limit bucket (not 429).
    let resp_b = app.router.clone().oneshot(make_req(peer_b)).await.unwrap();
    assert_eq!(
        resp_b.status(),
        400,
        "peer_b must not be throttled by peer_a's exhausted bucket"
    );

    // Also verify into_make_service_with_connect_info::<SocketAddr>() over real TCP (127.0.0.1).
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn({
        let router = app.router.clone();
        async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
        }
    });
    let client = reqwest::Client::new();
    let mut tcp_burst = tokio::task::JoinSet::new();
    for _ in 0..20 {
        let c = client.clone();
        tcp_burst.spawn(async move {
            c.post(format!("http://{addr}/v1/oauth/token"))
                .json(&json!({
                    "grant_type": "urn:ietf:params:oauth:grant-type:jwt-bearer",
                    "assertion": "not-a-jwt"
                }))
                .send()
                .await
                .unwrap()
                .status()
        });
    }
    while let Some(res) = tcp_burst.join_next().await {
        assert_eq!(res.unwrap(), 400, "loopback tcp burst before 429");
    }
    let r21 = client
        .post(format!("http://{addr}/v1/oauth/token"))
        .json(&json!({
            "grant_type": "urn:ietf:params:oauth:grant-type:jwt-bearer",
            "assertion": "not-a-jwt"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r21.status(), 429);
    srv.abort();
}

#[tokio::test]
async fn federation_disabled_flag_disables_existing_proxy_tokens_and_exchange() {
    use std::sync::Arc;

    use cc_lb_aead::AeadService;
    use cc_lb_config::{AdminAuthProviderConfig, Config, StorageConfig};
    use cc_lb_oidc::{FEDERATED_AUTH_KIND, FederatedAccessClaims, FederatedSigningKeyPair};
    use cc_lb_runtime_sync::federation_bootstrap::encrypt_signing_key_pkcs8;
    use cc_lb_server::app::build_app_with_storage;
    use cc_lb_server::federation::JWT_BEARER_GRANT_TYPE;
    use cc_lb_storage_api::{FederationSigningKeyCreate, FederationStore as _};

    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let dir = tempfile::tempdir().unwrap();
    let sqlite_path = dir.path().join("fed_disabled.sqlite");
    let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
    let storage = cc_lb_storage_sqlite::open_sqlite(
        &format!("sqlite://{}", sqlite_path.display()),
        clock.clone(),
    )
    .await
    .unwrap();
    use cc_lb_storage_api::MetaStore as _;
    storage.initialize().await.unwrap();

    let now = now_unix_secs();
    let principal = PrincipalStore::create(
        &storage,
        PrincipalCreate {
            name: "disabled-fed-user".to_owned(),
            kind: PrincipalKind::Human,
            allowed_models: vec![],
            allowed_upstreams: vec![],
            default_limits: vec![],
            cache_keepalive: None,
            openai_oauth_compat: None,
        },
        now,
    )
    .await
    .unwrap();

    let aead = Arc::new(AeadService::from_master_key([0u8; 32]));
    let kp = FederatedSigningKeyPair::generate("disabled-kid".to_owned()).unwrap();
    let ct = encrypt_signing_key_pkcs8(&aead, kp.kid(), kp.pkcs8_bytes()).unwrap();
    storage
        .get_or_init_active_signing_key(
            FederationSigningKeyCreate {
                kid: kp.kid().to_owned(),
                algorithm: "EdDSA".to_owned(),
                public_key_b64: kp.public_key_b64().to_owned(),
                private_key_ciphertext: ct,
            },
            now,
        )
        .await
        .unwrap();

    let jwt = kp
        .sign(&FederatedAccessClaims {
            iss: "cc-lb".to_owned(),
            sub: principal.id.to_string(),
            jti: "jti-disabled-test".to_owned(),
            iat: now,
            exp: now + 600,
            auth_kind: FEDERATED_AUTH_KIND.to_owned(),
            rule_id: "fdrl-disabled".to_owned(),
            authority: "https://idp.example.test".to_owned(),
            ext_sub: "alice".to_owned(),
        })
        .unwrap();

    let mut cfg = Config::default();
    cfg.federation.enabled = false;
    cfg.listener.proxy_addr = "127.0.0.1:0".parse().unwrap();
    cfg.listener.admin_addr = "127.0.0.1:0".parse().unwrap();
    cfg.storage = StorageConfig::Sqlite { path: sqlite_path };
    cfg.admin.auth.providers = vec![AdminAuthProviderConfig::StaticToken {
        id: "test".to_owned(),
        token_env: common::TEST_NONEMPTY_ENV.to_owned(),
    }];

    let storage_arc: Arc<dyn cc_lb_storage_api::Storage> = Arc::new(storage.clone());
    let managed_arc: Arc<dyn cc_lb_storage_api::ManagedKeyStore> = Arc::new(storage);
    let app = build_app_with_storage(cfg, None, managed_arc, storage_arc, aead, clock)
        .await
        .expect("build app with federation.enabled = false");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn({
        let router = app.router.clone();
        async move { axum::serve(listener, router).await }
    });

    let client = reqwest::Client::new();
    let ex_resp = exchange_token(
        &client,
        &format!("http://{addr}/v1/oauth/token"),
        JWT_BEARER_GRANT_TYPE,
        "a.b.c",
    )
    .await;
    assert_eq!(ex_resp.status(), 403);

    // Pre-existing valid Ed25519 at+jwt in storage must NOT authenticate when federation.enabled = false.
    let proxy_resp = client
        .post(format!("http://{addr}/v1/messages"))
        .bearer_auth(&jwt)
        .json(&json!({
            "model": "claude-3-5-sonnet-20241022",
            "max_tokens": 16,
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(proxy_resp.status(), 401);
    srv.abort();
}

#[tokio::test]
async fn proxy_header_federation_e2e_auth_precedence_jit_cache_and_stripping() {
    let recorder = fake_anthropic::RequestRecorder::new();
    let server = common::spawn_inprocess_server_with_fake_config(
        "",
        fake_anthropic::AppConfig {
            recorder: recorder.clone(),
            ..fake_anthropic::AppConfig::default()
        },
    )
    .await;
    let client = reqwest::Client::new();
    let now = now_unix_secs();

    // Create a static principal + managed `cclb_` key to verify precedence & coexistence.
    let static_principal_resp = client
        .post(format!("http://{}/admin/v1/principals", server.admin_addr))
        .bearer_auth(server.admin_token)
        .json(&json!({
            "name": "static-service-caller",
            "kind": "machine",
        }))
        .send()
        .await
        .expect("create static principal");
    assert_eq!(static_principal_resp.status(), 201);
    let static_principal: Value = static_principal_resp.json().await.unwrap();
    let static_principal_id = static_principal["id"].as_str().unwrap().to_owned();

    let static_key_resp = client
        .post(format!(
            "http://{}/admin/v1/principals/{static_principal_id}/keys",
            server.admin_addr
        ))
        .bearer_auth(server.admin_token)
        .json(&json!({ "label": "static-ci" }))
        .send()
        .await
        .expect("issue static key");
    assert_eq!(static_key_resp.status(), 201);
    let static_key_body: Value = static_key_resp.json().await.unwrap();
    let static_key = static_key_body["plaintext_key"]
        .as_str()
        .unwrap()
        .to_owned();

    // Register IAP issuer with custom non-cf header (`x-goog-iap-jwt-assertion`) via Admin API so
    // DynamicView rebuilds synchronously with `proxy_auth_headers`.
    let iap_idp = MockOidcIdp::new("iap-kid-1", "https://iap.example.test");
    let issuer_resp = client
        .post(format!(
            "http://{}/admin/v1/federation/issuers",
            server.admin_addr
        ))
        .bearer_auth(server.admin_token)
        .json(&json!({
            "id": "iap-proxy-idp",
            "name": "iap-proxy-idp",
            "issuer_url": iap_idp.issuer,
            "inline_jwks": iap_idp.inline_jwks_json(),
            "audiences": ["https://cc-lb-proxy.example.test", "other-proxy"],
            "proxy_header": "X-Goog-IAP-Jwt-Assertion",
            "enabled": true,
        }))
        .send()
        .await
        .expect("create iap issuer");
    assert_eq!(issuer_resp.status(), 201);

    let rule_resp = client
        .post(format!(
            "http://{}/admin/v1/federation/rules",
            server.admin_addr
        ))
        .bearer_auth(server.admin_token)
        .json(&json!({
            "id": "iap-jit-rule",
            "issuer_id": "iap-proxy-idp",
            "name": "01-iap-jit-users",
            "match_claims": {
                "email_domain": "runbear.test",
                "audiences_any": ["https://cc-lb-proxy.example.test"],
                "allow_unverified_email": true,
            },
            "mapping_mode": "jit_human",
            "jit_template": {
                "allowed_models": [],
                "allowed_upstreams": [],
                "default_limits": [],
            },
            "token_ttl_secs": 900,
            "enabled": true,
        }))
        .send()
        .await
        .expect("create iap jit rule");
    assert_eq!(rule_resp.status(), 201);
    let alternate = client
        .post(format!(
            "http://{}/admin/v1/federation/rules",
            server.admin_addr
        ))
        .bearer_auth(server.admin_token)
        .json(&json!({
            "id": "iap-alternate-rule",
            "issuer_id": "iap-proxy-idp",
            "name": "00-iap-alternate",
            "match_claims": {
                "email_domain": "runbear.test",
                "allow_unverified_email": true,
                "audiences_any": ["other-proxy"],
            },
            "mapping_mode": "explicit_principal",
            "target_principal_id": static_principal_id,
        }))
        .send()
        .await
        .expect("create alternate audience rule");
    assert_eq!(alternate.status(), 201);

    // Also create an exchange-only issuer (no proxy_header) + matching rule to confirm it cannot be
    // abused via proxy headers.
    let exchange_idp = MockOidcIdp::new("ex-kid-1", "https://exchange-only.example.test");
    let ex_issuer_resp = client
        .post(format!(
            "http://{}/admin/v1/federation/issuers",
            server.admin_addr
        ))
        .bearer_auth(server.admin_token)
        .json(&json!({
            "id": "exchange-only-idp",
            "name": "exchange-only-idp",
            "issuer_url": exchange_idp.issuer,
            "inline_jwks": exchange_idp.inline_jwks_json(),
            "audiences": ["https://cc-lb-proxy.example.test"],
            "enabled": true,
        }))
        .send()
        .await
        .expect("create exchange-only issuer");
    assert_eq!(ex_issuer_resp.status(), 201);

    let alice_iap_jwt = iap_idp.sign_assertion(json!({
        "iss": iap_idp.issuer,
        "aud": ["https://cc-lb-proxy.example.test"],
        "sub": "alice-sub-1",
        "email": "alice@runbear.test",
        "exp": now + 900,
        "iat": now,
    }));

    // 1. Valid IAP header with NO API key authenticates, JIT-creates principal with default plugins,
    //    and strips the custom `x-goog-iap-jwt-assertion` header before forwarding upstream.
    let ok_no_key = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .header("x-goog-iap-jwt-assertion", &alice_iap_jwt)
        .body(MESSAGE_BODY)
        .send()
        .await
        .expect("iap proxy call without key");
    assert_eq!(ok_no_key.status(), 200);
    assert_eq!(recorder.count("/v1/messages"), 1);

    // Inspect created JIT principal via federation identities & verify default plugin inheritance.
    let identities_resp = client
        .get(format!(
            "http://{}/admin/v1/federation/identities",
            server.admin_addr
        ))
        .bearer_auth(server.admin_token)
        .send()
        .await
        .expect("list identities");
    assert_eq!(identities_resp.status(), 200);
    let identities_body: Value = identities_resp.json().await.unwrap();
    let alice_identity = identities_body["identities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|id| id["subject"] == "alice-sub-1" && id["issuer_id"] == "iap-proxy-idp")
        .expect("JIT external identity created via proxy header");
    assert_eq!(alice_identity["email_snapshot"], "alice@runbear.test");
    let jit_principal_id = alice_identity["principal_id"].as_str().unwrap().to_owned();

    let principals_resp = client
        .get(format!("http://{}/admin/v1/principals", server.admin_addr))
        .bearer_auth(server.admin_token)
        .send()
        .await
        .expect("list principals");
    assert_eq!(principals_resp.status(), 200);
    let principals_body: Value = principals_resp.json().await.unwrap();
    let alice_principal = principals_body["principals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == jit_principal_id)
        .expect("JIT human principal must exist in principals list");
    assert_eq!(alice_principal["kind"], "human");
    assert_eq!(alice_principal["name"], "alice@runbear.test");

    let default_chains_resp = client
        .get(format!(
            "http://{}/admin/v1/plugins/default-chains?slot=router",
            server.admin_addr
        ))
        .bearer_auth(server.admin_token)
        .send()
        .await
        .expect("get default chains");
    assert_eq!(default_chains_resp.status(), 200);
    let default_chains: Value = default_chains_resp.json().await.unwrap();
    let jit_chains_resp = client
        .get(format!(
            "http://{}/admin/v1/principals/{jit_principal_id}/plugin-chain?slot=router",
            server.admin_addr
        ))
        .bearer_auth(server.admin_token)
        .send()
        .await
        .expect("get jit plugin chain");
    assert_eq!(jit_chains_resp.status(), 200);
    let jit_chains: Value = jit_chains_resp.json().await.unwrap();
    assert_eq!(
        jit_chains["entries"].as_array().unwrap().len(),
        default_chains["entries"].as_array().unwrap().len()
    );
    if !default_chains["entries"].as_array().unwrap().is_empty() {
        assert_eq!(
            jit_chains["entries"][0]["wasm_registry_id"],
            default_chains["entries"][0]["wasm_registry_id"]
        );
    }

    // 2. Placeholder key ("warp") falls back to `proxy_header` and hits the warm cache without
    //    creating another principal.
    let ok_placeholder = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .header("x-api-key", "warp")
        .header("x-goog-iap-jwt-assertion", &alice_iap_jwt)
        .body(MESSAGE_BODY)
        .send()
        .await
        .expect("iap proxy call with warp placeholder");
    assert_eq!(ok_placeholder.status(), 200);
    assert_eq!(recorder.count("/v1/messages"), 2);

    // 3. Invalid `cclb_` key fails closed with 401 EVEN when a valid IAP header is present.
    let invalid_cclb = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .header("x-api-key", "cclb_invalid_should_never_fallback")
        .header("x-goog-iap-jwt-assertion", &alice_iap_jwt)
        .body(MESSAGE_BODY)
        .send()
        .await
        .expect("invalid cclb fails closed");
    assert_eq!(invalid_cclb.status(), 401);

    // 4. Invalid compact JWT in Authorization/x-api-key also fails closed with 401.
    let invalid_jwt_key = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .header(
            "authorization",
            "Bearer eyJhbGciOiJFZERTQSJ9.eyJzdWIiOiJ4In0.bogus",
        )
        .header("x-goog-iap-jwt-assertion", &alice_iap_jwt)
        .body(MESSAGE_BODY)
        .send()
        .await
        .expect("invalid jwt bearer fails closed");
    assert_eq!(invalid_jwt_key.status(), 401);

    // 5. Valid static `cclb_` key takes precedence over a malformed IAP header and succeeds.
    let valid_cclb = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .header("x-api-key", &static_key)
        .header("x-goog-iap-jwt-assertion", "not-a-valid-jwt")
        .body(MESSAGE_BODY)
        .send()
        .await
        .expect("valid cclb key wins precedence");
    assert_eq!(valid_cclb.status(), 200);
    assert_eq!(recorder.count("/v1/messages"), 3);

    // 6. Verify none of the 3 forwarded upstream requests leaked `x-goog-iap-jwt-assertion`.
    for req in recorder.snapshot() {
        if req.path.starts_with("/v1/messages") {
            assert!(
                req.header("x-goog-iap-jwt-assertion").is_none(),
                "custom proxy_header must be stripped before upstream dispatch"
            );
        }
    }

    // 7. Wrong-aud, expired, forged, and exchange-only-issuer JWTs reject with 401.
    let wrong_aud_jwt = iap_idp.sign_assertion(json!({
        "iss": iap_idp.issuer,
        "aud": "https://wrong-audience.example.test",
        "sub": "alice-sub-1",
        "email": "alice@runbear.test",
        "exp": now + 900,
        "iat": now,
    }));
    let expired_jwt = iap_idp.sign_assertion(json!({
        "iss": iap_idp.issuer,
        "aud": "https://cc-lb-proxy.example.test",
        "sub": "alice-sub-1",
        "email": "alice@runbear.test",
        "exp": now.saturating_sub(3600),
        "iat": now.saturating_sub(7200),
    }));
    let exchange_only_jwt = exchange_idp.sign_assertion(json!({
        "iss": exchange_idp.issuer,
        "aud": "https://cc-lb-proxy.example.test",
        "sub": "alice-sub-1",
        "email": "alice@runbear.test",
        "exp": now + 900,
        "iat": now,
    }));
    for (label, bad_jwt) in [
        ("forged", "eyJhbGciOiJFZERTQSJ9.eyJzdWIiOiJmYWtlIn0.invalid"),
        ("wrong-aud", wrong_aud_jwt.as_str()),
        ("expired", expired_jwt.as_str()),
        ("exchange-only-issuer", exchange_only_jwt.as_str()),
    ] {
        let resp = client
            .post(format!("http://{}/v1/messages", server.proxy_addr))
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .header("x-goog-iap-jwt-assertion", bad_jwt)
            .body(MESSAGE_BODY)
            .send()
            .await
            .expect("invalid assertion response");
        assert_eq!(resp.status(), 401, "{label} must return 401");
    }

    // 8. Valid JWT whose claims match no rule returns 403.
    let unmatched_jwt = iap_idp.sign_assertion(json!({
        "iss": iap_idp.issuer,
        "aud": "https://cc-lb-proxy.example.test",
        "sub": "bob-sub-2",
        "email": "bob@other.test",
        "exp": now + 900,
        "iat": now,
    }));
    let unmatched_resp = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .header("x-goog-iap-jwt-assertion", &unmatched_jwt)
        .body(MESSAGE_BODY)
        .send()
        .await
        .expect("unmatched rule response");
    assert_eq!(unmatched_resp.status(), 403);

    // 9. Disabling the JIT principal takes effect immediately even with warm cache (`403`).
    let disable_resp = client
        .post(format!(
            "http://{}/admin/v1/principals/{jit_principal_id}/disable",
            server.admin_addr
        ))
        .bearer_auth(server.admin_token)
        .header("if-match", "0")
        .send()
        .await
        .expect("disable jit principal");
    assert_eq!(disable_resp.status(), 200);

    let blocked_disabled = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .header("x-goog-iap-jwt-assertion", &alice_iap_jwt)
        .body(MESSAGE_BODY)
        .send()
        .await
        .expect("disabled principal call");
    assert_eq!(blocked_disabled.status(), 403);

    // Re-enable principal (`200`), then clear `proxy_header` via PATCH (`401`).
    let enable_resp = client
        .post(format!(
            "http://{}/admin/v1/principals/{jit_principal_id}/enable",
            server.admin_addr
        ))
        .bearer_auth(server.admin_token)
        .header("if-match", "1")
        .send()
        .await
        .expect("re-enable jit principal");
    assert_eq!(enable_resp.status(), 200);

    let recovered = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .header("x-goog-iap-jwt-assertion", &alice_iap_jwt)
        .body(MESSAGE_BODY)
        .send()
        .await
        .expect("re-enabled principal call");
    assert_eq!(recovered.status(), 200);
    assert_eq!(recorder.count("/v1/messages"), 4);

    // 10. Unlinking the external identity invalidates the warm cache and triggers re-provisioning.
    let alice_identity_id = alice_identity["id"].as_str().unwrap();
    let unlink_resp = client
        .delete(format!(
            "http://{}/admin/v1/federation/identities/{alice_identity_id}",
            server.admin_addr
        ))
        .bearer_auth(server.admin_token)
        .send()
        .await
        .expect("unlink external identity");
    assert_eq!(unlink_resp.status(), 204);

    let after_unlink = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .header("x-goog-iap-jwt-assertion", &alice_iap_jwt)
        .body(MESSAGE_BODY)
        .send()
        .await
        .expect("call after identity unlink");
    assert_eq!(after_unlink.status(), 200);
    assert_eq!(recorder.count("/v1/messages"), 5);

    let identities_after_unlink: Value = client
        .get(format!(
            "http://{}/admin/v1/federation/identities",
            server.admin_addr
        ))
        .bearer_auth(server.admin_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rebound = identities_after_unlink["identities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|id| id["subject"] == "alice-sub-1" && id["issuer_id"] == "iap-proxy-idp")
        .expect("new external identity after unlink");
    assert_ne!(rebound["principal_id"], jit_principal_id);

    // 11. Disabling the issuer still strips its configured proxy_header on static key requests.
    let disable_issuer_resp = client
        .patch(format!(
            "http://{}/admin/v1/federation/issuers/iap-proxy-idp",
            server.admin_addr
        ))
        .bearer_auth(server.admin_token)
        .header("if-match", "W/\"0\"")
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .expect("disable iap issuer");
    assert_eq!(disable_issuer_resp.status(), 200);

    let static_with_disabled_issuer_hdr = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .header("x-api-key", &static_key)
        .header("x-goog-iap-jwt-assertion", "should-be-stripped")
        .body(MESSAGE_BODY)
        .send()
        .await
        .expect("static key while issuer disabled");
    assert_eq!(static_with_disabled_issuer_hdr.status(), 200);
    assert_eq!(recorder.count("/v1/messages"), 6);
    for req in recorder.snapshot() {
        if req.path.starts_with("/v1/messages") {
            assert!(
                req.header("x-goog-iap-jwt-assertion").is_none(),
                "disabled issuer's proxy_header must still be stripped upstream"
            );
        }
    }

    let clear_header_resp = client
        .patch(format!(
            "http://{}/admin/v1/federation/issuers/iap-proxy-idp",
            server.admin_addr
        ))
        .bearer_auth(server.admin_token)
        .header("if-match", "W/\"1\"")
        .json(&json!({ "enabled": true, "proxy_header": null }))
        .send()
        .await
        .expect("clear proxy_header");
    assert_eq!(clear_header_resp.status(), 200);

    let after_clear = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .header("x-goog-iap-jwt-assertion", &alice_iap_jwt)
        .body(MESSAGE_BODY)
        .send()
        .await
        .expect("after proxy_header cleared");
    assert_eq!(after_clear.status(), 401);
    assert_eq!(recorder.count("/v1/messages"), 6);

    // Re-enable proxy_header, then pre-create an active principal colliding on "bob@runbear.test"
    // and authenticate a second federated user with that email to prove collision disambiguation
    // falls back to -<8hex>.
    let clear_etag = clear_header_resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
        .unwrap_or_else(|| "W/\"2\"".to_string());
    let restore_header_resp = client
        .patch(format!(
            "http://{}/admin/v1/federation/issuers/iap-proxy-idp",
            server.admin_addr
        ))
        .bearer_auth(server.admin_token)
        .header("if-match", &clear_etag)
        .json(&json!({ "enabled": true, "proxy_header": "x-goog-iap-jwt-assertion" }))
        .send()
        .await
        .expect("restore proxy_header");
    assert_eq!(restore_header_resp.status(), 200);

    let manual_bob_resp = client
        .post(format!("http://{}/admin/v1/principals", server.admin_addr))
        .bearer_auth(server.admin_token)
        .json(&json!({
            "name": "bob@runbear.test",
            "kind": "human",
            "allowed_models": [],
            "default_limits": [],
        }))
        .send()
        .await
        .expect("create manual colliding principal");
    assert_eq!(manual_bob_resp.status(), 201);
    let bob_iap_jwt = iap_idp.sign_assertion(json!({
        "iss": iap_idp.issuer,
        "aud": "https://cc-lb-proxy.example.test",
        "sub": "bob-sub-2",
        "email": "bob@runbear.test",
        "exp": now + 900,
        "iat": now,
    }));
    let bob_resp = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .header("x-goog-iap-jwt-assertion", &bob_iap_jwt)
        .body(MESSAGE_BODY)
        .send()
        .await
        .expect("iap proxy call for colliding name");
    assert_eq!(bob_resp.status(), 200);
    assert_eq!(recorder.count("/v1/messages"), 7);
    let bob_identity = server
        .storage
        .get_external_identity(&iap_idp.issuer, "bob-sub-2")
        .await
        .expect("lookup bob identity")
        .expect("bob identity provisioned");
    let bob_principal_resp = client
        .get(format!(
            "http://{}/admin/v1/principals/{}",
            server.admin_addr, bob_identity.principal_id
        ))
        .bearer_auth(server.admin_token)
        .send()
        .await
        .expect("get bob principal");
    assert_eq!(bob_principal_resp.status(), 200);
    let bob_principal: Value = bob_principal_resp.json().await.unwrap();
    let bob_name = bob_principal["name"].as_str().expect("bob principal name");
    assert!(
        bob_name.starts_with("bob@runbear.test-")
            && bob_name.len() == "bob@runbear.test-".len() + 8,
        "colliding JIT principal name must disambiguate cleanly, got {bob_name}",
    );
}

#[tokio::test]
async fn federated_xai_http_and_websocket_work_with_jwt_and_proxy_header() {
    use axum::{
        Router,
        extract::{
            Request, State,
            ws::{Message as AxumWsMessage, WebSocket, WebSocketUpgrade},
        },
        response::IntoResponse,
        routing::post,
    };
    use futures_util::{SinkExt, StreamExt};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::{Message as ClientWsMessage, client::IntoClientRequest};

    type XaiRecordedCall = (String, String, Option<String>);

    #[derive(Clone, Default)]
    struct XaiFakeState(Arc<Mutex<Vec<XaiRecordedCall>>>);

    async fn xai_http_responses(
        State(state): State<XaiFakeState>,
        req: Request,
    ) -> impl IntoResponse {
        let iap_hdr = req
            .headers()
            .get("x-goog-iap-jwt-assertion")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let auth = req
            .headers()
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        state
            .0
            .lock()
            .unwrap()
            .push(("HTTP".to_owned(), auth, iap_hdr));
        axum::Json(json!({
            "id": "resp_xai_fed_http",
            "object": "response",
            "status": "completed",
            "model": "grok-4.7",
            "usage": {
                "input_tokens": 12,
                "output_tokens": 5,
                "total_tokens": 17,
                "cost_in_usd_ticks": 120_000
            }
        }))
    }

    async fn xai_ws_responses(
        State(state): State<XaiFakeState>,
        headers: axum::http::HeaderMap,
        ws: WebSocketUpgrade,
    ) -> impl IntoResponse {
        let iap_hdr = headers
            .get("x-goog-iap-jwt-assertion")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let auth = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        ws.on_upgrade(move |mut socket: WebSocket| async move {
            if let Some(Ok(AxumWsMessage::Text(_))) = socket.recv().await {
                state
                    .0
                    .lock()
                    .unwrap()
                    .push(("WS".to_owned(), auth, iap_hdr));
                let _ = socket
                    .send(AxumWsMessage::Text(
                        r#"{"type":"response.created","response":{"id":"resp_xai_fed_ws","object":"response","status":"in_progress"}}"#.into(),
                    ))
                    .await;
                let _ = socket
                    .send(AxumWsMessage::Text(
                        r#"{"type":"response.completed","response":{"id":"resp_xai_fed_ws","object":"response","status":"completed","usage":{"input_tokens":10,"output_tokens":4,"total_tokens":14}}}"#.into(),
                    ))
                    .await;
            }
        })
    }

    let xai_state = XaiFakeState::default();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fake_addr = listener.local_addr().unwrap();
    let app = Router::new()
        .route(
            "/v1/responses",
            post(xai_http_responses).get(xai_ws_responses),
        )
        .with_state(xai_state.clone());
    let fake_task = tokio::spawn(async move { axum::serve(listener, app).await });

    let server = common::spawn_inprocess_server_with_principal_limits_and_messages_cap(
        "",
        Vec::new(),
        fake_anthropic::AppConfig::default(),
        1 << 20,
    )
    .await;
    let client = reqwest::Client::new();
    let now = now_unix_secs();

    let upstream_id: uuid::Uuid = common::create_upstream_with_credential(
        &client,
        server.admin_addr,
        server.admin_token,
        json!({
            "name": "xai-fed-test",
            "kind": "xai_api_key",
            "base_url": format!("http://{fake_addr}"),
        }),
        common::FixtureCredential::ApiKey("xai-upstream-secret-key"),
    )
    .await
    .parse()
    .unwrap();

    let idp = MockOidcIdp::new("idp-xai", "https://xai-idp.example.test");
    let issuer = server
        .storage
        .create_federation_issuer(
            FederationIssuerCreate {
                id: Some("xai-idp".to_owned()),
                name: "xai-idp".to_owned(),
                issuer_url: idp.issuer.clone(),
                jwks_uri: None,
                inline_jwks: Some(idp.inline_jwks_json()),
                proxy_header: Some("x-goog-iap-jwt-assertion".to_owned()),
                fallback_subject_claim: None,
                audiences: vec!["https://cc-lb.local".to_owned()],
                enabled: true,
                seeded_by_config: false,
            },
            now,
        )
        .await
        .unwrap();
    let principal = PrincipalStore::create(
        &*server.storage,
        PrincipalCreate {
            name: "xai-fed-user".to_owned(),
            kind: PrincipalKind::Human,
            allowed_models: vec![],
            allowed_upstreams: vec![upstream_id],
            default_limits: vec![],
            cache_keepalive: None,
            openai_oauth_compat: None,
        },
        now,
    )
    .await
    .unwrap();
    server
        .storage
        .create_federation_rule(
            FederationRuleCreate {
                id: Some("xai-fed-rule".to_owned()),
                issuer_id: issuer.id.clone(),
                name: "xai-fed-rule".to_owned(),
                match_claims: FederationMatchClaims {
                    sub_exact: Some("xai-fed-sub".to_owned()),
                    ..Default::default()
                },
                mapping_mode: FederationMappingMode::ExplicitPrincipal,
                target_principal_id: Some(principal.id),
                jit_template: None,
                token_ttl_secs: 900,
                enabled: true,
                seeded_by_config: false,
            },
            now,
        )
        .await
        .unwrap();

    let assertion = idp.sign_assertion(json!({
        "iss": idp.issuer,
        "aud": "https://cc-lb.local",
        "sub": "xai-fed-sub",
        "exp": now + 600,
    }));
    let jwt = exchange_token(
        &client,
        &format!("http://{}/v1/oauth/token", server.proxy_addr),
        "urn:ietf:params:oauth:grant-type:jwt-bearer",
        &assertion,
    )
    .await
    .json::<Value>()
    .await
    .unwrap()["access_token"]
        .as_str()
        .unwrap()
        .to_owned();

    // 1) HTTP POST /xai/v1/responses via Bearer federated JWT
    let http_jwt = client
        .post(format!("http://{}/xai/v1/responses", server.proxy_addr))
        .bearer_auth(&jwt)
        .json(&json!({"model": "grok-4.7", "input": "hi"}))
        .send()
        .await
        .unwrap();
    assert_eq!(http_jwt.status(), 200);

    // 2) HTTP POST /xai/v1/responses via IAP/WARP proxy_header + placeholder key "warp"
    let http_iap = client
        .post(format!("http://{}/xai/v1/responses", server.proxy_addr))
        .bearer_auth("warp")
        .header("x-goog-iap-jwt-assertion", &assertion)
        .json(&json!({"model": "grok-4.7", "input": "hi iap"}))
        .send()
        .await
        .unwrap();
    assert_eq!(http_iap.status(), 200);

    // 3) WebSocket GET /xai/v1/responses via Bearer federated JWT and proxy_header
    for use_proxy_header in [false, true] {
        let mut ws_req = format!("ws://{}/xai/v1/responses", server.proxy_addr)
            .into_client_request()
            .unwrap();
        if use_proxy_header {
            ws_req
                .headers_mut()
                .insert("authorization", "Bearer warp".parse().unwrap());
            ws_req
                .headers_mut()
                .insert("x-goog-iap-jwt-assertion", assertion.parse().unwrap());
        } else {
            ws_req
                .headers_mut()
                .insert("authorization", format!("Bearer {jwt}").parse().unwrap());
        }
        let (mut socket, _) = tokio::time::timeout(
            Duration::from_secs(10),
            tokio_tungstenite::connect_async(ws_req),
        )
        .await
        .expect("xai ws connect timeout")
        .unwrap();
        socket
            .send(ClientWsMessage::Text(
                r#"{"type":"response.create","model":"grok-4.7","input":"ws hi"}"#.into(),
            ))
            .await
            .unwrap();
        let f1 = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("xai ws frame1")
            .unwrap()
            .unwrap();
        let f2 = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("xai ws frame2")
            .unwrap()
            .unwrap();
        assert!(matches!(f1, ClientWsMessage::Text(_)));
        assert!(matches!(f2, ClientWsMessage::Text(_)));
    }

    let recorded = xai_state.0.lock().unwrap().clone();
    assert_eq!(recorded.len(), 4);
    for (transport, auth, iap) in &recorded {
        assert_eq!(
            auth, "Bearer xai-upstream-secret-key",
            "unexpected auth for {transport}"
        );
        assert!(iap.is_none(), "proxy_header leaked to upstream {transport}");
    }
    fake_task.abort();
}

#[tokio::test]
async fn fallback_subject_claim_service_token_e2e_and_fail_closed_invariants() {
    let recorder = fake_anthropic::RequestRecorder::new();
    let server = common::spawn_inprocess_server_with_fake_config(
        "",
        fake_anthropic::AppConfig {
            recorder: recorder.clone(),
            ..fake_anthropic::AppConfig::default()
        },
    )
    .await;
    let client = reqwest::Client::new();
    let now = now_unix_secs();

    let svc_principal_resp = client
        .post(format!("http://{}/admin/v1/principals", server.admin_addr))
        .bearer_auth(server.admin_token)
        .json(&json!({
            "name": "homelab-service-token",
            "kind": "machine",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(svc_principal_resp.status(), 201);
    let svc_principal_id = svc_principal_resp.json::<Value>().await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let primary_principal_resp = client
        .post(format!("http://{}/admin/v1/principals", server.admin_addr))
        .bearer_auth(server.admin_token)
        .json(&json!({
            "name": "alice-primary-principal",
            "kind": "machine",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(primary_principal_resp.status(), 201);
    let primary_principal_id = primary_principal_resp.json::<Value>().await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let idp = MockOidcIdp::new("cf-kid-1", "https://team.cloudflareaccess.com");

    // 1. Start with fallback_subject_claim omitted (None -> fail-closed) and proxy_header enabled.
    let issuer_resp = client
        .post(format!(
            "http://{}/admin/v1/federation/issuers",
            server.admin_addr
        ))
        .bearer_auth(server.admin_token)
        .json(&json!({
            "id": "cf-access",
            "name": "cf-access",
            "issuer_url": idp.issuer,
            "inline_jwks": idp.inline_jwks_json(),
            "proxy_header": "cf-access-jwt-assertion",
            "audiences": ["cf-aud-tag"],
            "enabled": true,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(issuer_resp.status(), 201);
    let issuer_json: Value = issuer_resp.json().await.unwrap();
    let mut issuer_rev = issuer_json["revision"].as_u64().unwrap();

    // Add both a JIT human rule (even with sub_exact!) and an explicit_principal prefix rule
    // to prove fallback-subject tokens never match either.
    assert_eq!(
        client
            .post(format!(
                "http://{}/admin/v1/federation/rules",
                server.admin_addr
            ))
            .bearer_auth(server.admin_token)
            .json(&json!({
                "id": "cf-jit-human",
                "issuer_id": "cf-access",
                "name": "00-cf-jit",
                "match_claims": {
                    "sub_exact": "svc-123.access",
                    "allow_unverified_email": true,
                },
                "mapping_mode": "jit_human",
                "jit_template": { "name_source": "sub" },
                "token_ttl_secs": 900,
                "enabled": true,
            }))
            .send()
            .await
            .unwrap()
            .status(),
        201
    );
    assert_eq!(
        client
            .post(format!(
                "http://{}/admin/v1/federation/rules",
                server.admin_addr
            ))
            .bearer_auth(server.admin_token)
            .json(&json!({
                "id": "cf-human-domain",
                "issuer_id": "cf-access",
                "name": "01-cf-human-domain",
                "match_claims": {
                    "email_domain": "example.com",
                    "allow_unverified_email": true,
                },
                "mapping_mode": "jit_human",
                "jit_template": { "name_source": "email" },
                "token_ttl_secs": 900,
                "enabled": true,
            }))
            .send()
            .await
            .unwrap()
            .status(),
        201
    );
    assert_eq!(
        client
            .post(format!(
                "http://{}/admin/v1/federation/rules",
                server.admin_addr
            ))
            .bearer_auth(server.admin_token)
            .json(&json!({
                "id": "cf-svc-prefix",
                "issuer_id": "cf-access",
                "name": "02-cf-svc-prefix",
                "match_claims": { "sub_prefix": "svc-" },
                "mapping_mode": "explicit_principal",
                "target_principal_id": svc_principal_id,
                "token_ttl_secs": 900,
                "enabled": true,
            }))
            .send()
            .await
            .unwrap()
            .status(),
        201
    );
    // Existing explicit_principal + sub_exact rule without allow_fallback_subject (default false)
    // must keep matching primary `sub` tokens but must NEVER accept fallback-subject tokens.
    assert_eq!(
        client
            .post(format!(
                "http://{}/admin/v1/federation/rules",
                server.admin_addr
            ))
            .bearer_auth(server.admin_token)
            .json(&json!({
                "id": "cf-primary-alice",
                "issuer_id": "cf-access",
                "name": "02b-cf-primary-alice",
                "match_claims": { "sub_exact": "alice-primary" },
                "mapping_mode": "explicit_principal",
                "target_principal_id": primary_principal_id,
                "token_ttl_secs": 900,
                "enabled": true,
            }))
            .send()
            .await
            .unwrap()
            .status(),
        201
    );

    let service_token_jwt = idp.sign_assertion(json!({
        "iss": idp.issuer,
        "aud": ["cf-aud-tag"],
        "sub": "",
        "common_name": "svc-123.access",
        "type": "app",
        "exp": now + 600,
        "iat": now,
    }));

    // With fallback_subject_claim = None, both token exchange and proxy_header reject.
    let denied_ex = exchange_token(
        &client,
        &format!("http://{}/v1/oauth/token", server.proxy_addr),
        "urn:ietf:params:oauth:grant-type:jwt-bearer",
        &service_token_jwt,
    )
    .await;
    assert_eq!(denied_ex.status(), 400);

    let denied_hdr = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .header("cf-access-jwt-assertion", &service_token_jwt)
        .body(MESSAGE_BODY)
        .send()
        .await
        .unwrap();
    assert_eq!(denied_hdr.status(), 401);

    // 2. Enable fallback_subject_claim = "common_name" -> still denied (403) while only jit_human
    //    and explicit_principal(sub_prefix) rules exist.
    let patch_enable = client
        .patch(format!(
            "http://{}/admin/v1/federation/issuers/cf-access",
            server.admin_addr
        ))
        .bearer_auth(server.admin_token)
        .header("if-match", format!("W/\"{issuer_rev}\""))
        .json(&json!({ "fallback_subject_claim": "common_name" }))
        .send()
        .await
        .unwrap();
    assert_eq!(patch_enable.status(), 200);
    issuer_rev = patch_enable.json::<Value>().await.unwrap()["revision"]
        .as_u64()
        .unwrap();

    let denied_no_exact_ex = exchange_token(
        &client,
        &format!("http://{}/v1/oauth/token", server.proxy_addr),
        "urn:ietf:params:oauth:grant-type:jwt-bearer",
        &service_token_jwt,
    )
    .await;
    assert_eq!(denied_no_exact_ex.status(), 403);

    let denied_no_exact_hdr = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .header("cf-access-jwt-assertion", &service_token_jwt)
        .body(MESSAGE_BODY)
        .send()
        .await
        .unwrap();
    assert_eq!(denied_no_exact_hdr.status(), 403);

    // 2b. Collision check: an empty-sub fallback token whose common_name matches an existing
    //     primary `sub_exact` rule (`alice-primary`, allow_fallback_subject = false) is REJECTED
    //     on both exchange and proxy_header paths, whereas a real primary `sub` token succeeds.
    let colliding_fallback_jwt = idp.sign_assertion(json!({
        "iss": idp.issuer,
        "aud": ["cf-aud-tag"],
        "sub": "",
        "common_name": "alice-primary",
        "type": "app",
        "exp": now + 600,
        "iat": now,
    }));
    let denied_colliding_ex = exchange_token(
        &client,
        &format!("http://{}/v1/oauth/token", server.proxy_addr),
        "urn:ietf:params:oauth:grant-type:jwt-bearer",
        &colliding_fallback_jwt,
    )
    .await;
    assert_eq!(denied_colliding_ex.status(), 403);

    let denied_colliding_hdr = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .header("cf-access-jwt-assertion", &colliding_fallback_jwt)
        .body(MESSAGE_BODY)
        .send()
        .await
        .unwrap();
    assert_eq!(denied_colliding_hdr.status(), 403);

    let real_primary_alice_jwt = idp.sign_assertion(json!({
        "iss": idp.issuer,
        "aud": ["cf-aud-tag"],
        "sub": "alice-primary",
        "exp": now + 600,
        "iat": now,
    }));
    let ok_primary_ex = exchange_token(
        &client,
        &format!("http://{}/v1/oauth/token", server.proxy_addr),
        "urn:ietf:params:oauth:grant-type:jwt-bearer",
        &real_primary_alice_jwt,
    )
    .await;
    assert_eq!(ok_primary_ex.status(), 200);

    // 3. Add explicit_principal rule with sub_exact AND allow_fallback_subject: true ->
    //    both RFC 7523 exchange and proxy_header succeed, and cf-access-jwt-assertion is stripped upstream.
    assert_eq!(
        client
            .post(format!(
                "http://{}/admin/v1/federation/rules",
                server.admin_addr
            ))
            .bearer_auth(server.admin_token)
            .json(&json!({
                "id": "cf-svc-exact",
                "issuer_id": "cf-access",
                "name": "03-cf-svc-exact",
                "match_claims": {
                    "sub_exact": "svc-123.access",
                    "allow_fallback_subject": true,
                },
                "mapping_mode": "explicit_principal",
                "target_principal_id": svc_principal_id,
                "token_ttl_secs": 900,
                "enabled": true,
            }))
            .send()
            .await
            .unwrap()
            .status(),
        201
    );

    let ok_ex = exchange_token(
        &client,
        &format!("http://{}/v1/oauth/token", server.proxy_addr),
        "urn:ietf:params:oauth:grant-type:jwt-bearer",
        &service_token_jwt,
    )
    .await;
    assert_eq!(ok_ex.status(), 200);
    let fed_bearer = ok_ex.json::<Value>().await.unwrap()["access_token"]
        .as_str()
        .unwrap()
        .to_owned();

    let ok_bearer_msg = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .bearer_auth(&fed_bearer)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .body(MESSAGE_BODY)
        .send()
        .await
        .unwrap();
    assert_eq!(ok_bearer_msg.status(), 200);

    let ok_hdr_msg = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .bearer_auth("warp")
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .header("cf-access-jwt-assertion", &service_token_jwt)
        .body(MESSAGE_BODY)
        .send()
        .await
        .unwrap();
    assert_eq!(ok_hdr_msg.status(), 200);
    assert_eq!(recorder.count("/v1/messages"), 2);
    for req in recorder.snapshot() {
        if req.path.starts_with("/v1/messages") {
            assert!(
                req.header("cf-access-jwt-assertion").is_none(),
                "proxy_header must be stripped before upstream forwarding"
            );
        }
    }

    // 4. Normal human token on the same issuer keeps primary `sub` and works with `jit_human`
    //    even if `common_name` is also present.
    let human_jwt = idp.sign_assertion(json!({
        "iss": idp.issuer,
        "aud": ["cf-aud-tag"],
        "sub": "human-alice",
        "common_name": "svc-123.access",
        "email": "alice@example.com",
        "exp": now + 600,
        "iat": now,
    }));
    let ok_human = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .header("cf-access-jwt-assertion", &human_jwt)
        .body(MESSAGE_BODY)
        .send()
        .await
        .unwrap();
    assert_eq!(ok_human.status(), 200);

    // 5. Clearing fallback_subject_claim via PATCH invalidates proxy_header_cache immediately.
    let patch_clear = client
        .patch(format!(
            "http://{}/admin/v1/federation/issuers/cf-access",
            server.admin_addr
        ))
        .bearer_auth(server.admin_token)
        .header("if-match", format!("W/\"{issuer_rev}\""))
        .json(&json!({ "fallback_subject_claim": null }))
        .send()
        .await
        .unwrap();
    assert_eq!(patch_clear.status(), 200);

    let after_clear = client
        .post(format!("http://{}/v1/messages", server.proxy_addr))
        .bearer_auth("warp")
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .header("cf-access-jwt-assertion", &service_token_jwt)
        .body(MESSAGE_BODY)
        .send()
        .await
        .unwrap();
    assert_eq!(after_clear.status(), 401);
}
