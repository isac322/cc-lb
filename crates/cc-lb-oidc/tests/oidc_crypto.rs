use std::collections::HashMap;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use cc_lb_oidc::{
    FEDERATED_AUTH_KIND, FederatedAccessClaims, FederatedSigningKeyPair, FederatedTokenError,
    FederatedTokenVerifier,
};

#[cfg(feature = "fetch")]
mod fetch_tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use base64::Engine as _;
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
    use cc_lb_oidc::{
        JwksCache, JwksFetchPolicy, JwksSource, OidcVerificationConfig, OidcVerificationError,
        OidcVerifier,
    };
    use ring::rand::SystemRandom;
    use ring::signature::{
        ECDSA_P256_SHA256_FIXED_SIGNING, ECDSA_P384_SHA384_FIXED_SIGNING, EcdsaKeyPair,
        Ed25519KeyPair, KeyPair as _, RSA_PKCS1_SHA256, RSA_PSS_SHA256, RsaKeyPair,
    };
    use serde_json::{Value, json};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const TEST_RSA_N: &str = "w63MnzLXxLyjN_x5_44pkBeNkbY5kg88mwirAa7lzgrYjSRy36qTl8c7rXSMxhh9Qns9RDBNMQRRxcmAdv-zsBtSrwehh30yDBog01zPJ_hB3vKYDL8OW6t830A0FNzyEHWLxwNXKMpO5vaVvyWLWGZcIXLnnuY_0g9fAvvjk1LoAF8W15YuoT7LagXSxwUwBErlScqEjeHETG0cTc7r5764EiFDcVn7QpIU2OKN-B_ackbzoFSQzRJ4DgOaMJCRHoDrsq3F3q-LmaFE2oJ2NuLqwM-kYt7k-P2kXiD2J39fH6IHmnY1cRrHIQp6jtFaGImArK_mtGyAbPF2lCS9JQ";
    const TEST_RSA_E: &str = "AQAB";
    const TEST_RSA_PKCS8_B64: &str = concat!(
        "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQDDrcyfMtfEvKM3",
        "/Hn/jimQF42RtjmSDzybCKsBruXOCtiNJHLfqpOXxzutdIzGGH1Cez1EME0xBFHF",
        "yYB2/7OwG1KvB6GHfTIMGiDTXM8n+EHe8pgMvw5bq3zfQDQU3PIQdYvHA1coyk7m",
        "9pW/JYtYZlwhcuee5j/SD18C++OTUugAXxbXli6hPstqBdLHBTAESuVJyoSN4cRM",
        "bRxNzuvnvrgSIUNxWftCkhTY4o34H9pyRvOgVJDNEngOA5owkJEegOuyrcXer4uZ",
        "oUTagnY24urAz6Ri3uT4/aReIPYnf18fogeadjVxGschCnqO0VoYiYCsr+a0bIBs",
        "8XaUJL0lAgMBAAECggEAK9cVgBlpBBfrTZDQWHQmVbUhL6Mu9M1bG7TuczsXG3mM",
        "mNqwrfHOjXPCqBLzszIrZiisSkm0EaZRF8oUcRTK0krc1IAWLX/cJZ/4+MHTW7Yg",
        "M+4QKNLpSZp7KJ1+zanOxedAAL972JSy5sYaOLAVryGHxKq0wAIADHULKWT70Lae",
        "9hKj2p3tadKfFkyvZOa4CdgF9dmB7ZQEjXbT2qGJ6575XapFaih6CZtLkRhVM8cD",
        "uwCtqzFr+dpnMUcF5v0Vy6Ql1DGGb8TDycnNSrbl2zLFpXQxrqC4UQ8nK8po1JpR",
        "6hC04mmsTya2Zuz9UzeCysOs+MDs/5HuO/r0owTloQKBgQDs74yTlWw2F0t5JALv",
        "JfJ8pHrijbgsBaEI61/Q/P/5/dyV3nNsKFxQWBolWYq28+72m2l4SY5CvNAvkklP",
        "VYyvOBD0MQmdwu7W+gPpvEUqfQ8FR2UNxRSfkEOPuBbUZLDcEA0dTs8RUsoaByGC",
        "A22S1yy2NDsv12qxUvFO3pw4/QKBgQDTbG71nGl4FMkqMQX7BFRK7ZOVfQSg1Y+o",
        "k1zzI2INkByYBG+qeCehbgLAQkUFsDPCCETppzx1uUBChqxXVsCjjpC4H688A6Lv",
        "IEsGnlT/ZKnhY/lTztztfNJGz3kGobZSBs0OpUtrctcb2v9NCBI77Sj6ccwn4vib",
        "TahXTrWBSQKBgQDqYTWQsNlw0K5qUYNNix5KynJ9NnAfrBnWtu/7zqpxY/0XjAxl",
        "y682E1EZ7W/Y94lGDgrRYQIHZrwSswUuI5SdqDqtNO0sUK7vnjbMut843qlDMZL3",
        "giOajJ0oyJRc2pZRutceTN1tZ5ZhFPjCoh18irrCKvz5oID8lO38dR3ZCQKBgGCo",
        "cEolyio2Boodg4hxQEBJQXHUiCsnt9fwF0ypXoio3Am77XlYGXY6H1PaeEfTeLY6",
        "pZbU+FUx7mj7vQrpBIVCBnPHOIwNdY4xi1tpQ57HXMtIs5JXPrXsnQ32iHQ5tmrl",
        "5RXPCB4FkMaRZqrHB98R2+wz3oxVvibyaAYSW/TRAoGAQNiF+bFcV9iiWD8GnnXY",
        "Qy8aa+Ql6+Ka0Uu0WbddsRLtRljPehRfY1Pbg0JPX/NFlqo8JRTmHpynkPLUdVyW",
        "u8hBuGVrfkbc6LXy7eZZzYW+4QRn2hfjSBBwXdOZhzMu+MZg+SYnb+jLuHKqhzRi",
        "Ru1/xX6fklokVrNAjgSdXyo="
    );

    fn sign_compact(header: Value, claims: Value, signer: impl FnOnce(&[u8]) -> Vec<u8>) -> String {
        let h = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&header).unwrap());
        let c = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap());
        let input = format!("{h}.{c}");
        let sig = signer(input.as_bytes());
        format!("{input}.{}", URL_SAFE_NO_PAD.encode(sig))
    }

    #[tokio::test]
    async fn oidc_verifier_accepts_all_five_asymmetric_algorithms() {
        let rng = SystemRandom::new();
        let rsa_der = STANDARD.decode(TEST_RSA_PKCS8_B64).unwrap();
        let rsa_key = RsaKeyPair::from_pkcs8(&rsa_der).unwrap();

        let p256_pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let p256_key =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, p256_pkcs8.as_ref(), &rng)
                .unwrap();
        let p256_pub = p256_key.public_key().as_ref();
        assert_eq!(p256_pub[0], 0x04);

        let p384_pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P384_SHA384_FIXED_SIGNING, &rng).unwrap();
        let p384_key =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P384_SHA384_FIXED_SIGNING, p384_pkcs8.as_ref(), &rng)
                .unwrap();
        let p384_pub = p384_key.public_key().as_ref();
        assert_eq!(p384_pub[0], 0x04);

        let ed_pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let ed_key = Ed25519KeyPair::from_pkcs8(ed_pkcs8.as_ref()).unwrap();

        let jwks = json!({
            "keys": [
                {
                    "kid": "k-rs256", "kty": "RSA", "alg": "RS256", "use": "sig",
                    "n": TEST_RSA_N, "e": TEST_RSA_E
                },
                {
                    "kid": "k-ps256", "kty": "RSA", "alg": "PS256", "use": "sig",
                    "n": TEST_RSA_N, "e": TEST_RSA_E
                },
                {
                    "kid": "k-es256", "kty": "EC", "crv": "P-256", "alg": "ES256", "use": "sig",
                    "x": URL_SAFE_NO_PAD.encode(&p256_pub[1..33]),
                    "y": URL_SAFE_NO_PAD.encode(&p256_pub[33..65]),
                },
                {
                    "kid": "k-es384", "kty": "EC", "crv": "P-384", "alg": "ES384", "use": "sig",
                    "x": URL_SAFE_NO_PAD.encode(&p384_pub[1..49]),
                    "y": URL_SAFE_NO_PAD.encode(&p384_pub[49..97]),
                },
                {
                    "kid": "k-eddsa", "kty": "OKP", "crv": "Ed25519", "alg": "EdDSA", "use": "sig",
                    "x": URL_SAFE_NO_PAD.encode(ed_key.public_key().as_ref()),
                }
            ]
        });

        let cache = Arc::new(JwksCache::with_source_and_policy(
            JwksSource::Inline(jwks.to_string()),
            JwksFetchPolicy::strict(),
        ));
        let verifier = OidcVerifier::new(
            OidcVerificationConfig::new(
                "https://idp.example.com".to_owned(),
                vec!["cc-lb".to_owned()],
            ),
            cache,
        );

        let now = 1_700_000_000_u64;
        let claims = json!({
            "iss": "https://idp.example.com",
            "aud": ["other", "cc-lb"],
            "sub": "user-1",
            "email": "user@example.com",
            "email_verified": true,
            "groups": ["eng"],
            "iat": now,
            "exp": now + 300,
        });

        let tokens = [
            sign_compact(
                json!({"alg": "RS256", "kid": "k-rs256"}),
                claims.clone(),
                |m| {
                    let mut out = vec![0; rsa_key.public().modulus_len()];
                    rsa_key.sign(&RSA_PKCS1_SHA256, &rng, m, &mut out).unwrap();
                    out
                },
            ),
            sign_compact(
                json!({"alg": "PS256", "kid": "k-ps256"}),
                claims.clone(),
                |m| {
                    let mut out = vec![0; rsa_key.public().modulus_len()];
                    rsa_key.sign(&RSA_PSS_SHA256, &rng, m, &mut out).unwrap();
                    out
                },
            ),
            sign_compact(
                json!({"alg": "ES256", "kid": "k-es256"}),
                claims.clone(),
                |m| p256_key.sign(&rng, m).unwrap().as_ref().to_vec(),
            ),
            sign_compact(
                json!({"alg": "ES384", "kid": "k-es384"}),
                claims.clone(),
                |m| p384_key.sign(&rng, m).unwrap().as_ref().to_vec(),
            ),
            sign_compact(json!({"alg": "EdDSA", "kid": "k-eddsa"}), claims, |m| {
                ed_key.sign(m).as_ref().to_vec()
            }),
        ];

        for token in tokens {
            let verified = verifier
                .verify_with_clock(&token, || Some(now))
                .await
                .expect("valid asymmetric token verifies");
            assert_eq!(verified.sub, "user-1");
            assert_eq!(verified.email.as_deref(), Some("user@example.com"));
            assert_eq!(verified.email_verified, Some(true));
            assert_eq!(verified.groups, vec!["eng"]);
        }
    }

    #[tokio::test]
    async fn oidc_verifier_rejects_alg_confusion_enc_use_skew_and_toctou() {
        let rng = SystemRandom::new();
        let rsa_der = STANDARD.decode(TEST_RSA_PKCS8_B64).unwrap();
        let rsa_key = RsaKeyPair::from_pkcs8(&rsa_der).unwrap();

        let jwks = json!({
            "keys": [
                {
                    "kid": "sig-rsa", "kty": "RSA", "alg": "RS256", "use": "sig",
                    "n": TEST_RSA_N, "e": TEST_RSA_E
                },
                {
                    "kid": "enc-rsa", "kty": "RSA", "alg": "RS256", "use": "enc",
                    "n": TEST_RSA_N, "e": TEST_RSA_E
                }
            ]
        });

        let mock = MockServer::start().await;
        let fetches = Arc::new(AtomicUsize::new(0));
        let fetches_srv = Arc::clone(&fetches);
        Mock::given(method("GET"))
            .and(path("/jwks.json"))
            .respond_with(move |_: &wiremock::Request| {
                fetches_srv.fetch_add(1, Ordering::SeqCst);
                ResponseTemplate::new(200).set_body_json(jwks.clone())
            })
            .mount(&mock)
            .await;

        let cache = Arc::new(JwksCache::with_policy(
            format!("{}/jwks.json", mock.uri()),
            JwksFetchPolicy::https_or_loopback_http(),
        ));
        let verifier = OidcVerifier::new(
            OidcVerificationConfig::new(
                "https://idp.example.com".to_owned(),
                vec!["cc-lb".to_owned()],
            ),
            cache,
        );

        let now = 1_700_000_000_u64;
        let valid_claims = json!({
            "iss": "https://idp.example.com",
            "aud": "cc-lb",
            "sub": "user-1",
            "exp": now + 100,
            "nbf": now,
        });

        // 1. alg=none and HS256 rejected
        let none_tok = sign_compact(
            json!({"alg": "none", "kid": "sig-rsa"}),
            valid_claims.clone(),
            |_| Vec::new(),
        );
        let hs_tok = sign_compact(
            json!({"alg": "HS256", "kid": "sig-rsa"}),
            valid_claims.clone(),
            |_| b"hmac".to_vec(),
        );
        assert!(matches!(
            verifier.verify_with_clock(&none_tok, || Some(now)).await,
            Err(OidcVerificationError::InvalidToken)
        ));
        assert!(matches!(
            verifier.verify_with_clock(&hs_tok, || Some(now)).await,
            Err(OidcVerificationError::InvalidToken)
        ));

        // 2. JWK with use="enc" is skipped -> UnknownKid -> InvalidToken
        let enc_tok = sign_compact(
            json!({"alg": "RS256", "kid": "enc-rsa"}),
            valid_claims.clone(),
            |m| {
                let mut out = vec![0; rsa_key.public().modulus_len()];
                rsa_key.sign(&RSA_PKCS1_SHA256, &rng, m, &mut out).unwrap();
                out
            },
        );
        assert!(matches!(
            verifier.verify_with_clock(&enc_tok, || Some(now)).await,
            Err(OidcVerificationError::InvalidToken)
        ));

        // 3. PS256 against JWK specifying alg="RS256" rejected
        let alg_mismatch_tok = sign_compact(
            json!({"alg": "PS256", "kid": "sig-rsa"}),
            valid_claims.clone(),
            |m| {
                let mut out = vec![0; rsa_key.public().modulus_len()];
                rsa_key.sign(&RSA_PSS_SHA256, &rng, m, &mut out).unwrap();
                out
            },
        );
        assert!(matches!(
            verifier
                .verify_with_clock(&alg_mismatch_tok, || Some(now))
                .await,
            Err(OidcVerificationError::InvalidToken)
        ));

        // 4. Clock skew boundary: leeway=60s
        let exp_at_boundary = json!({
            "iss": "https://idp.example.com",
            "aud": "cc-lb",
            "sub": "user-1",
            "exp": now - 60,
            "nbf": now + 60,
        });
        let boundary_tok = sign_compact(
            json!({"alg": "RS256", "kid": "sig-rsa"}),
            exp_at_boundary,
            |m| {
                let mut out = vec![0; rsa_key.public().modulus_len()];
                rsa_key.sign(&RSA_PKCS1_SHA256, &rng, m, &mut out).unwrap();
                out
            },
        );
        assert!(
            verifier
                .verify_with_clock(&boundary_tok, || Some(now))
                .await
                .is_ok()
        );

        let past_leeway = json!({
            "iss": "https://idp.example.com",
            "aud": "cc-lb",
            "sub": "user-1",
            "exp": now - 61,
        });
        let expired_tok = sign_compact(
            json!({"alg": "RS256", "kid": "sig-rsa"}),
            past_leeway,
            |m| {
                let mut out = vec![0; rsa_key.public().modulus_len()];
                rsa_key.sign(&RSA_PKCS1_SHA256, &rng, m, &mut out).unwrap();
                out
            },
        );
        assert!(matches!(
            verifier.verify_with_clock(&expired_tok, || Some(now)).await,
            Err(OidcVerificationError::InvalidToken)
        ));

        // 5. TOCTOU expiry: valid before JWKS lookup, expired after JWKS lookup
        let toctou_tok = sign_compact(
            json!({"alg": "RS256", "kid": "sig-rsa"}),
            valid_claims,
            |m| {
                let mut out = vec![0; rsa_key.public().modulus_len()];
                rsa_key.sign(&RSA_PKCS1_SHA256, &rng, m, &mut out).unwrap();
                out
            },
        );
        let tick = AtomicUsize::new(0);
        let toctou_res = verifier
            .verify_with_clock(&toctou_tok, || {
                if tick.fetch_add(1, Ordering::SeqCst) == 0 {
                    Some(now)
                } else {
                    Some(now + 200)
                }
            })
            .await;
        assert!(matches!(
            toctou_res,
            Err(OidcVerificationError::InvalidToken)
        ));
    }

    #[tokio::test]
    async fn oidc_verifier_handles_opt_in_fallback_subject_claim() {
        let rng = SystemRandom::new();
        let rsa_der = STANDARD.decode(TEST_RSA_PKCS8_B64).unwrap();
        let rsa_key = RsaKeyPair::from_pkcs8(&rsa_der).unwrap();

        let jwks = json!({
            "keys": [
                {
                    "kid": "sig-rsa", "kty": "RSA", "alg": "RS256", "use": "sig",
                    "n": TEST_RSA_N, "e": TEST_RSA_E
                }
            ]
        });

        let mock = MockServer::start().await;
        let fetches = Arc::new(AtomicUsize::new(0));
        let fetches_srv = Arc::clone(&fetches);
        Mock::given(method("GET"))
            .and(path("/jwks.json"))
            .respond_with(move |_: &wiremock::Request| {
                fetches_srv.fetch_add(1, Ordering::SeqCst);
                ResponseTemplate::new(200).set_body_json(jwks.clone())
            })
            .mount(&mock)
            .await;

        let now = 1_700_000_000_u64;
        let sign_claims = |claims: Value| {
            sign_compact(json!({"alg": "RS256", "kid": "sig-rsa"}), claims, |m| {
                let mut out = vec![0; rsa_key.public().modulus_len()];
                rsa_key.sign(&RSA_PKCS1_SHA256, &rng, m, &mut out).unwrap();
                out
            })
        };

        let service_tok = sign_claims(json!({
            "iss": "https://team.cloudflareaccess.com",
            "aud": ["aud-1"],
            "sub": "",
            "common_name": "svc-123.access",
            "type": "app",
            "exp": now + 300,
        }));

        // 1. Default fail-closed (fallback_subject_claim = None): rejects before any JWKS fetch.
        let strict_verifier = OidcVerifier::new(
            OidcVerificationConfig::new(
                "https://team.cloudflareaccess.com".to_owned(),
                vec!["aud-1".to_owned()],
            ),
            Arc::new(JwksCache::with_policy(
                format!("{}/jwks.json", mock.uri()),
                JwksFetchPolicy::https_or_loopback_http(),
            )),
        );
        assert!(matches!(
            strict_verifier
                .verify_with_clock(&service_tok, || Some(now))
                .await,
            Err(OidcVerificationError::InvalidToken)
        ));
        assert_eq!(fetches.load(Ordering::SeqCst), 0);

        // 2. Opt-in fallback_subject_claim = Some("common_name")
        let fallback_verifier = OidcVerifier::new(
            OidcVerificationConfig::new(
                "https://team.cloudflareaccess.com".to_owned(),
                vec!["aud-1".to_owned()],
            )
            .with_fallback_subject_claim(Some("common_name".to_owned())),
            Arc::new(JwksCache::with_policy(
                format!("{}/jwks.json", mock.uri()),
                JwksFetchPolicy::https_or_loopback_http(),
            )),
        );

        let verified_svc = fallback_verifier
            .verify_with_clock(&service_tok, || Some(now))
            .await
            .expect("service token with empty sub and common_name verifies");
        assert_eq!(verified_svc.sub, "svc-123.access");
        assert!(verified_svc.used_fallback_subject);
        assert_eq!(fetches.load(Ordering::SeqCst), 1);

        // 3. Non-empty sub never falls back to common_name
        let human_tok = sign_claims(json!({
            "iss": "https://team.cloudflareaccess.com",
            "aud": ["aud-1"],
            "sub": "human-1",
            "common_name": "ignored.access",
            "email": "alice@example.com",
            "exp": now + 300,
        }));
        let verified_human = fallback_verifier
            .verify_with_clock(&human_tok, || Some(now))
            .await
            .expect("human token keeps primary sub");
        assert_eq!(verified_human.sub, "human-1");
        assert!(!verified_human.used_fallback_subject);

        // 4. Empty/whitespace/non-string/missing fallback claim rejected before JWKS fetch
        let fetches_before_invalid = fetches.load(Ordering::SeqCst);
        for bad_claims in [
            json!({"iss": "https://team.cloudflareaccess.com", "aud": ["aud-1"], "sub": "", "exp": now + 300}),
            json!({"iss": "https://team.cloudflareaccess.com", "aud": ["aud-1"], "sub": "   ", "common_name": "  ", "exp": now + 300}),
            json!({"iss": "https://team.cloudflareaccess.com", "aud": ["aud-1"], "sub": "", "common_name": 123, "exp": now + 300}),
            json!({"iss": "https://team.cloudflareaccess.com", "aud": ["aud-1"], "sub": "", "common_name": ["a"], "exp": now + 300}),
        ] {
            let bad_tok = sign_claims(bad_claims);
            assert!(matches!(
                fallback_verifier
                    .verify_with_clock(&bad_tok, || Some(now))
                    .await,
                Err(OidcVerificationError::InvalidToken)
            ));
        }
        assert_eq!(fetches.load(Ordering::SeqCst), fetches_before_invalid);
    }
}

#[test]
fn ed25519_federated_token_signs_verifies_rotates_and_rejects_tampering() {
    let k1 = FederatedSigningKeyPair::generate("kid-1".to_owned()).unwrap();
    let k2 = FederatedSigningKeyPair::generate("kid-2".to_owned()).unwrap();

    let mut keys = HashMap::new();
    keys.insert("kid-1".to_owned(), Arc::new(k1.verifying_key()));
    let verifier = FederatedTokenVerifier::with_keys("cc-lb", keys);

    let now = 1_700_000_000_u64;
    let claims = FederatedAccessClaims {
        iss: "cc-lb".to_owned(),
        sub: "11111111-1111-4111-8111-111111111111".to_owned(),
        jti: "jti-1".to_owned(),
        iat: now,
        exp: now + 900,
        auth_kind: FEDERATED_AUTH_KIND.to_owned(),
        rule_id: "fdrl_1".to_owned(),
        authority: "https://idp.example.com".to_owned(),
        ext_sub: "alice".to_owned(),
    };

    let t1 = k1.sign(&claims).unwrap();
    let verified = verifier.verify_at(&t1, now + 10).unwrap();
    assert_eq!(verified.kid, "kid-1");
    assert_eq!(verified.claims, claims);

    // Tampered payload rejected
    let mut parts: Vec<&str> = t1.split('.').collect();
    let mut bad_claims = claims.clone();
    bad_claims.sub = "22222222-2222-4222-8222-222222222222".to_owned();
    let tampered_payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&bad_claims).unwrap());
    parts[1] = &tampered_payload;
    assert_eq!(
        verifier.verify_at(&parts.join("."), now + 10).unwrap_err(),
        FederatedTokenError::SignatureMismatch
    );

    // Expired rejected
    assert_eq!(
        verifier.verify_at(&t1, now + 900).unwrap_err(),
        FederatedTokenError::Expired
    );

    // Rotation: active k2 + verify_only k1 -> both verify; retiring k1 rejects t1
    let mut both = HashMap::new();
    both.insert("kid-1".to_owned(), Arc::new(k1.verifying_key()));
    both.insert("kid-2".to_owned(), Arc::new(k2.verifying_key()));
    verifier.replace_keys(both);
    let t2 = k2.sign(&claims).unwrap();
    assert!(verifier.verify_at(&t1, now + 10).is_ok());
    assert!(verifier.verify_at(&t2, now + 10).is_ok());

    let mut only_k2 = HashMap::new();
    only_k2.insert("kid-2".to_owned(), Arc::new(k2.verifying_key()));
    verifier.replace_keys(only_k2);
    assert!(!verifier.has_kid("kid-1"));
    assert!(verifier.has_kid("kid-2"));
    assert_eq!(
        verifier.verify_at(&t1, now + 10).unwrap_err(),
        FederatedTokenError::UnknownKid
    );
    assert!(verifier.verify_at(&t2, now + 10).is_ok());
}

#[test]
fn jose_crit_headers_are_rejected_in_compact_jwt() {
    use cc_lb_oidc::{CompactJwt, JwsError, MAX_COMPACT_JWT_BYTES};
    for header in [
        r#"{"alg":"EdDSA","kid":"k1","typ":"at+jwt","crit":["exp"]}"#,
        r#"{"alg":"EdDSA","kid":"k1","typ":"at+jwt","crit":["x-custom"]}"#,
        r#"{"alg":"EdDSA","kid":"k1","typ":"at+jwt","crit":[]}"#,
        r#"{"alg":"EdDSA","kid":"k1","typ":"at+jwt","crit":null}"#,
        r#"{"alg":"EdDSA","kid":"k1","typ":"at+jwt","crit":"invalid"}"#,
    ] {
        let h = URL_SAFE_NO_PAD.encode(header.as_bytes());
        let c = URL_SAFE_NO_PAD.encode(b"{}");
        let s = URL_SAFE_NO_PAD.encode([1_u8; 64]);
        let tok = format!("{h}.{c}.{s}");
        let err = CompactJwt::parse(&tok, MAX_COMPACT_JWT_BYTES)
            .err()
            .expect("crit header must be rejected");
        assert_eq!(err, JwsError::UnsupportedCriticalHeader);
    }
}
