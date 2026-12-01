use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use cc_lb_storage_api::{
    FederationIssuerCreate, FederationJitTemplate, FederationMappingMode, FederationMatchClaims,
    FederationRuleCreate, FederationSigningKeyCreate, FederationStore, PrincipalCreate,
    PrincipalKind, PrincipalStore,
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
async fn federated_token_exchange_explicit_jit_security_and_rotation_e2e() {
    let server = common::spawn_inprocess_server().await;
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
        "exp": now + 300,
        "iat": now,
    }));
    let resp = exchange_token(
        &client,
        &format!("http://{}/v1/oauth/token", server.proxy_addr),
        "urn:ietf:params:oauth:grant-type:jwt-bearer",
        &ci_assertion,
    )
    .await;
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
    assert_eq!(token_body["expires_in"], 900);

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
