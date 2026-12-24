use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bytes::Bytes;
use cc_lb_clock::{Clock, ClockHandle, TestClock, unix_secs};
use cc_lb_credential_runtime::{
    AnthropicGrant, CachedCredentialSource, CredentialMinter, FailurePolicy, MintError,
    MintedCredential, OpenaiGrant, RefreshPolicy,
};
use cc_lb_domain::{ANTHROPIC_WORKSPACE_ID_HEADER, Upstream};
use cc_lb_oauth_protocol::{GeminiOAuthOperation, GeminiOAuthProfile, resolve_gemini_oauth_target};
use cc_lb_upstream::{
    CoarseMintError, DialectError, DialectShapeContext, DynamicCredentialSource,
    GeminiEnvelopeRequest, MintedBearer, RetryDecision, ShapedRequest, ShapedRequestBuilder,
    SignedRequest, Signer, SignerError, SignerFactory, UpstreamDialect, UpstreamError,
    shape_request, sign_request,
};
use http::header::{AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, USER_AGENT};
use http::{HeaderMap, HeaderValue, Method, StatusCode};
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    AnthropicKeySigner, AnthropicKeySignerFactory, GeminiSubscriptionSigner,
    OpenaiSubscriptionSigner, ProviderKeyKind, ProviderKeySigner, ProviderKeySignerFactory,
    XAI_GROK_CLIENT_VERSION,
};

const LEGACY_DAILY_USER_AGENT: &str =
    "antigravity/hub/2.19.1 (aidev_client; os_type=darwin; arch=arm64; cl=963137146)";

fn shaped_request() -> ShapedRequest {
    let ctx = DialectShapeContext {
        request_id: "req-1".to_owned(),
        downstream_headers: HeaderMap::new(),
        method: Method::POST,
        path: "/v1/messages".to_owned(),
        query: None,
        body_bytes: Bytes::from_static(b"{}"),
    };
    let principal = cc_lb_domain::Principal {
        id: "principal".to_owned(),
        kind: cc_lb_domain::PrincipalKind::ApiKey,
    };
    shape_request(
        &DirectDialect,
        &ctx,
        &Upstream::AnthropicDirect { base_url: None },
        &principal,
    )
    .expect("shape request")
}

struct DirectDialect;

impl UpstreamDialect for DirectDialect {
    fn shape(
        &self,
        _context: &DialectShapeContext,
        _upstream: &Upstream,
        _principal: &cc_lb_domain::Principal,
        builder: &mut ShapedRequestBuilder,
    ) -> Result<ShapedRequest, DialectError> {
        Ok(builder.shaped_request(
            "https://api.anthropic.com/v1/messages"
                .parse()
                .expect("url"),
            Method::POST,
            HeaderMap::new(),
            Bytes::from_static(b"{}"),
        ))
    }
}

const KEY: &str = "sk-ant-api03-SECRETVALUE1234-AAAA";
const WORKSPACE: &str = "wrkspc_P";

fn header_values<'a>(signed: &'a SignedRequest, name: &str) -> Vec<&'a str> {
    signed
        .headers()
        .get_all(name)
        .iter()
        .map(|value| value.to_str().expect("ascii header"))
        .collect()
}

fn hostile_shaped_request() -> ShapedRequest {
    let mut shaped = shaped_request();
    let headers = shaped.headers_mut();
    headers.insert("x-api-key", HeaderValue::from_static("sk-cclb-downstream"));
    headers.insert(
        AUTHORIZATION,
        HeaderValue::from_static("Bearer sk-cclb-downstream"),
    );
    headers.insert(
        "x-openai-actor-authorization",
        HeaderValue::from_static("1"),
    );
    headers.append(
        ANTHROPIC_WORKSPACE_ID_HEADER,
        HeaderValue::from_static("wrkspc_EVIL"),
    );
    headers.append(
        ANTHROPIC_WORKSPACE_ID_HEADER,
        HeaderValue::from_static("wrkspc_EVIL2"),
    );
    shaped
}

#[derive(Debug)]
struct QueueMinter {
    provider: &'static str,
    quota_project: Option<String>,
    tokens: Mutex<VecDeque<MintedCredential>>,
}

#[async_trait]
impl CredentialMinter for QueueMinter {
    async fn mint(&self) -> Result<MintedCredential, MintError> {
        self.tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front()
            .ok_or(MintError::Transport)
    }

    fn metric_provider(&self) -> &'static str {
        self.provider
    }

    fn metric_auth_kind(&self) -> &'static str {
        "wif"
    }

    fn quota_project(&self) -> Option<&str> {
        self.quota_project.as_deref()
    }

    fn failure_policy(&self) -> FailurePolicy {
        FailurePolicy::ReplicaLocalBackoffOnly
    }

    fn refresh_policy(&self) -> RefreshPolicy {
        RefreshPolicy::PROPORTIONAL_DEFAULT
    }
}

#[tokio::test]
async fn anthropic_dynamic_bearer_signer_injects_sensitive_bearer_refreshes_on_401_and_scrubs() {
    let test_clock = Arc::new(TestClock::new_at_secs(1_700_000_000));
    let clock: ClockHandle = test_clock.clone();
    let minter = Arc::new(QueueMinter {
        provider: "anthropic",
        quota_project: None,
        tokens: Mutex::new(VecDeque::from([
            MintedCredential {
                secret: Zeroizing::new("sk-ant-oat01-first-secret-value".to_owned()),
                expires_at_unix: 1_700_003_600,
                quota_project: None,
                anthropic_grant: None,
                openai_grant: None,
            },
            MintedCredential {
                secret: Zeroizing::new("sk-ant-oat01-refreshed-secret-val".to_owned()),
                expires_at_unix: 1_700_007_200,
                quota_project: None,
                anthropic_grant: None,
                openai_grant: None,
            },
        ])),
    });
    let source = CachedCredentialSource::new(minter, clock);
    let signer =
        AnthropicKeySigner::new_dynamic(source, Some("wrkspc_WIF"), Some("oauth-2025-04-20"))
            .expect("dynamic anthropic signer");

    let mut shaped = hostile_shaped_request();
    shaped
        .headers_mut()
        .insert("request-id", HeaderValue::from_static("req-inbound"));
    let signed1 = sign_request(&signer, shaped).await.expect("first sign");
    let auth1 = signed1.headers().get(AUTHORIZATION).expect("authorization");
    assert!(auth1.is_sensitive());
    assert_eq!(auth1, "Bearer sk-ant-oat01-first-secret-value");
    assert!(!signed1.headers().contains_key("x-api-key"));
    assert!(!signed1.headers().contains_key("request-id"));
    assert_eq!(
        header_values(&signed1, ANTHROPIC_WORKSPACE_ID_HEADER),
        vec!["wrkspc_WIF"]
    );
    assert_eq!(
        header_values(&signed1, "anthropic-beta"),
        vec!["oauth-2025-04-20"]
    );

    test_clock.advance_secs(31);
    let RetryDecision::Refresh { new_signer } = signer
        .on_unauthorized(&UpstreamError::Unauthorized {
            status: StatusCode::UNAUTHORIZED,
            body: None,
        })
        .await
    else {
        panic!("expected Refresh decision on dynamic 401");
    };
    let signed2 = sign_request(new_signer.as_ref(), hostile_shaped_request())
        .await
        .expect("second sign");
    assert_eq!(
        signed2.headers().get(AUTHORIZATION),
        Some(&HeaderValue::from_static(
            "Bearer sk-ant-oat01-refreshed-secret-val"
        ))
    );
    let scrubbed = new_signer.scrub_secrets(
        "upstream leaked sk-ant-oat01-first-secret-value and sk-ant-oat01-refreshed-secret-val",
    );
    assert_eq!(scrubbed, "upstream leaked [REDACTED] and [REDACTED]");
}

#[tokio::test]
async fn anthropic_wif_messages_signing_denies_only_a_complete_restricted_grant() {
    for scopes_complete in [false, true] {
        let source = CachedCredentialSource::new(
            Arc::new(QueueMinter {
                provider: "anthropic",
                quota_project: None,
                tokens: Mutex::new(VecDeque::from([MintedCredential {
                    secret: Zeroizing::new("anthropic-wif-token".to_owned()),
                    expires_at_unix: 1_300,
                    quota_project: None,
                    anthropic_grant: Some(Arc::new(AnthropicGrant {
                        scopes: vec!["org:admin".to_owned()],
                        workspace_id: None,
                        scopes_complete,
                    })),
                    openai_grant: None,
                }])),
            }),
            Arc::new(TestClock::new_at_secs(1_000)),
        );
        let signer = AnthropicKeySigner::new_dynamic(source, None, None).unwrap();
        let result = sign_request(&signer, hostile_shaped_request()).await;
        if scopes_complete {
            assert!(matches!(
                result,
                Err(SignerError::MissingCredentials { reason })
                    if reason == "credential scope excludes this operation"
            ));
        } else {
            assert_eq!(
                result.unwrap().headers()[AUTHORIZATION],
                "Bearer anthropic-wif-token"
            );
        }
    }
}

#[tokio::test]
async fn provider_dynamic_bearer_signers_handle_openai_and_gemini_paths_and_quota_project() {
    let clock: ClockHandle = Arc::new(TestClock::new_at_secs(1_700_000_000));
    let gemini_minter = Arc::new(QueueMinter {
        provider: "gemini",
        quota_project: Some("gcp-quota-proj".to_owned()),
        tokens: Mutex::new(VecDeque::from([MintedCredential {
            secret: Zeroizing::new("ya29.gemini-dynamic-bearer".to_owned()),
            expires_at_unix: 1_700_003_600,
            quota_project: Some("gcp-quota-proj".to_owned()),
            anthropic_grant: None,
            openai_grant: None,
        }])),
    });
    let gemini_signer = ProviderKeySigner::new_dynamic(
        ProviderKeyKind::Gemini,
        CachedCredentialSource::new(gemini_minter, clock),
    )
    .expect("gemini dynamic signer");

    for path in [
        "/v1beta/models/gemini-2.5-flash:generateContent",
        "/v1beta/openai/chat/completions",
    ] {
        let mut shaped = hostile_shaped_request();
        shaped.set_url(
            format!("https://generativelanguage.googleapis.com{path}?key=secret")
                .parse()
                .expect("url"),
        );
        let signed = sign_request(&gemini_signer, shaped).await.expect("signed");
        let auth = signed
            .headers()
            .get(AUTHORIZATION)
            .expect("bearer on all paths");
        assert!(auth.is_sensitive());
        assert_eq!(auth, "Bearer ya29.gemini-dynamic-bearer");
        assert!(!signed.headers().contains_key("x-goog-api-key"));
        assert_eq!(
            signed.headers().get("x-goog-user-project"),
            Some(&HeaderValue::from_static("gcp-quota-proj"))
        );
    }
}

fn openai_wif_token(secret: &str, expires_at_unix: u64, scope: Option<&str>) -> MintedCredential {
    MintedCredential {
        secret: Zeroizing::new(secret.to_owned()),
        expires_at_unix,
        quota_project: None,
        anthropic_grant: None,
        openai_grant: scope.map(|scope| {
            Arc::new(OpenaiGrant {
                scopes: vec![scope.to_owned()],
                expires_at_unix,
            })
        }),
    }
}

fn openai_responses_handshake() -> ShapedRequest {
    let mut shaped = shaped_request();
    shaped.set_url(
        "https://api.openai.com/v1/responses?test=1"
            .parse()
            .unwrap(),
    );
    shaped.set_method(Method::GET);
    shaped
}

struct FinishSoftRefreshBeforeSigning {
    source: Arc<CachedCredentialSource>,
    clock: Arc<TestClock>,
}

#[async_trait]
impl DynamicCredentialSource for FinishSoftRefreshBeforeSigning {
    async fn credential(&self) -> Result<MintedBearer, CoarseMintError> {
        let selected = self.source.credential().await?;
        self.clock.advance_secs(40);
        let refreshed = self.source.credential().await?;
        assert_ne!(selected.id(), refreshed.id(), "soft refresh completed");
        Ok(selected)
    }

    fn invalidate_if_current(&self, token_id: u64) -> bool {
        self.source.invalidate_if_current(token_id)
    }
}

#[tokio::test]
async fn wif_signing_uses_selected_bearer_scope_when_soft_refresh_replaces_it() {
    for (old_scope, new_scope, denied) in [
        ("api.model.read", "api.model.request", true),
        ("api.model.request", "api.model.read", false),
    ] {
        let clock = Arc::new(TestClock::new_at_secs(1_000));
        let source = CachedCredentialSource::new(
            Arc::new(QueueMinter {
                provider: "openai",
                quota_project: None,
                tokens: Mutex::new(VecDeque::from([
                    openai_wif_token("selected-token", 1_300, Some(old_scope)),
                    openai_wif_token("soft-refreshed-token", 1_600, Some(new_scope)),
                ])),
            }),
            clock.clone(),
        );
        source.bearer().await.unwrap();
        clock.advance_secs(210);
        let signer = ProviderKeySigner::new_dynamic(
            ProviderKeyKind::Openai,
            Arc::new(FinishSoftRefreshBeforeSigning { source, clock }),
        )
        .unwrap();
        let signed = sign_request(&signer, openai_responses_handshake()).await;
        if denied {
            assert!(matches!(
                signed,
                Err(SignerError::MissingCredentials { reason })
                    if reason == "credential scope excludes this operation"
            ));
        } else {
            assert_eq!(
                signed.unwrap().headers()[AUTHORIZATION],
                "Bearer selected-token"
            );
        }
    }
}

#[tokio::test]
async fn wif_responses_handshake_resign_checks_the_new_bearers_scope() {
    let clock = Arc::new(TestClock::new_at_secs(1_000));
    let source = CachedCredentialSource::new(
        Arc::new(QueueMinter {
            provider: "openai",
            quota_project: None,
            tokens: Mutex::new(VecDeque::from([
                openai_wif_token("unscoped-token", 1_300, None),
                openai_wif_token("models-only-token", 1_600, Some("api.model.read")),
            ])),
        }),
        clock,
    );
    let signer = ProviderKeySigner::new_dynamic(ProviderKeyKind::Openai, source).unwrap();
    let shaped = openai_responses_handshake();
    let signed = sign_request(&signer, shaped.clone()).await.unwrap();
    assert_eq!(signed.headers()[AUTHORIZATION], "Bearer unscoped-token");

    let RetryDecision::Refresh { new_signer } = signer
        .on_unauthorized(&UpstreamError::Unauthorized {
            status: StatusCode::UNAUTHORIZED,
            body: None,
        })
        .await
    else {
        panic!("expected one fresh bearer");
    };
    assert!(matches!(
        sign_request(new_signer.as_ref(), shaped).await,
        Err(SignerError::MissingCredentials { reason })
            if reason == "credential scope excludes this operation"
    ));

    let mut models = openai_responses_handshake();
    models.set_url("https://api.openai.com/v1/models".parse().unwrap());
    let signed = sign_request(new_signer.as_ref(), models).await.unwrap();
    assert_eq!(signed.headers()[AUTHORIZATION], "Bearer models-only-token");
}

#[tokio::test]
async fn sign_replaces_downstream_credentials_with_configured_key() {
    let mut shaped = shaped_request();
    shaped
        .headers_mut()
        .insert("x-api-key", HeaderValue::from_static("sk-cclb-downstream"));
    shaped.headers_mut().insert(
        AUTHORIZATION,
        HeaderValue::from_static("Bearer sk-cclb-downstream"),
    );
    shaped.headers_mut().insert(
        "x-openai-actor-authorization",
        HeaderValue::from_static("1"),
    );
    let signer = AnthropicKeySigner::new("sk-ant-configured", None).expect("signer");

    let signed = sign_request(&signer, shaped).await.expect("sign request");

    assert_eq!(
        signed
            .headers()
            .get("x-api-key")
            .and_then(|value| value.to_str().ok()),
        Some("sk-ant-configured")
    );
    assert!(!signed.headers().contains_key(AUTHORIZATION));
    assert!(
        !signed
            .headers()
            .contains_key("x-openai-actor-authorization")
    );
}

#[tokio::test]
async fn sign_preserves_unrelated_headers_and_strips_request_id() {
    let mut shaped = shaped_request();
    shaped.headers_mut().insert(
        "anthropic-beta",
        HeaderValue::from_static("prompt-caching-2024-07-31"),
    );
    shaped
        .headers_mut()
        .insert("request-id", HeaderValue::from_static("req-inbound-1"));
    let signer = AnthropicKeySigner::new("sk-ant-configured", None).expect("signer");

    let signed = sign_request(&signer, shaped).await.expect("sign request");

    assert_eq!(
        signed
            .headers()
            .get("anthropic-beta")
            .and_then(|value| value.to_str().ok()),
        Some("prompt-caching-2024-07-31")
    );
    assert!(!signed.headers().contains_key("request-id"));
}

#[tokio::test]
async fn sgn_01_sign_sets_configured_workspace_over_downstream_values() {
    let signer = AnthropicKeySigner::new(KEY, Some(WORKSPACE)).expect("signer");

    let signed = sign_request(&signer, hostile_shaped_request())
        .await
        .expect("sign request");

    assert_eq!(header_values(&signed, "x-api-key"), vec![KEY]);
    assert_eq!(
        header_values(&signed, ANTHROPIC_WORKSPACE_ID_HEADER),
        vec![WORKSPACE]
    );
    assert!(!signed.headers().contains_key(AUTHORIZATION));
    assert!(
        !signed
            .headers()
            .contains_key("x-openai-actor-authorization")
    );
}

#[tokio::test]
async fn sgn_02_sign_without_workspace_strips_downstream_workspace() {
    let signer = AnthropicKeySigner::new(KEY, None).expect("signer");

    let signed = sign_request(&signer, hostile_shaped_request())
        .await
        .expect("sign request");

    assert_eq!(header_values(&signed, "x-api-key"), vec![KEY]);
    assert!(
        !signed.headers().contains_key(ANTHROPIC_WORKSPACE_ID_HEADER),
        "{:?}",
        signed.headers()
    );
}

#[tokio::test]
async fn sgn_07_sign_reuses_prebuilt_header_bytes() {
    let factory = AnthropicKeySignerFactory::new(KEY, Some(WORKSPACE)).expect("factory");
    let upstream = Upstream::AnthropicDirect { base_url: None };
    let first_signer = factory.build(&upstream).await.expect("first build");
    let second_signer = factory.build(&upstream).await.expect("second build");
    assert!(
        std::ptr::addr_eq(Arc::as_ptr(&first_signer), Arc::as_ptr(&second_signer)),
        "build hands out the prebuilt signer"
    );

    let first = sign_request(first_signer.as_ref(), shaped_request())
        .await
        .expect("first sign");
    let second = sign_request(first_signer.as_ref(), shaped_request())
        .await
        .expect("second sign");

    for name in ["x-api-key", ANTHROPIC_WORKSPACE_ID_HEADER] {
        let first_value = first.headers().get(name).expect("first header");
        let second_value = second.headers().get(name).expect("second header");
        assert_eq!(first_value, second_value);
        assert_eq!(
            first_value.as_bytes().as_ptr(),
            second_value.as_bytes().as_ptr(),
            "{name} reuses the prebuilt bytes"
        );
    }
}

#[tokio::test]
async fn sec_02_signed_key_header_is_sensitive() {
    let signer = AnthropicKeySigner::new(KEY, Some(WORKSPACE)).expect("signer");

    let signed = sign_request(&signer, shaped_request())
        .await
        .expect("sign request");

    let key_header = signed.headers().get("x-api-key").expect("key header");
    assert!(key_header.is_sensitive());
    let rendered = format!("{:?}", signed.headers());
    assert!(!rendered.contains("SECRETVALUE"), "{rendered}");
    assert!(rendered.contains("Sensitive"), "{rendered}");
}

#[test]
fn invalid_header_values_fail_without_echoing_input() {
    for (key, workspace) in [
        ("sk-ant-api03-SECRETVALUE1234\n", None),
        (KEY, Some("wrkspc_SECRETVALUE1234\r\nx-evil: 1")),
    ] {
        let error = AnthropicKeySignerFactory::new(key, workspace).expect_err("rejected");
        assert!(matches!(error, SignerError::SigningFailed { .. }));
        assert!(!error.to_string().contains("SECRETVALUE"), "{error}");
    }
}

#[tokio::test]
async fn scrub_secrets_masks_stored_key_and_borrows_clean_text() {
    let signer = AnthropicKeySignerFactory::new(KEY, None)
        .expect("factory")
        .build(&Upstream::AnthropicDirect { base_url: None })
        .await
        .expect("build");

    let echoed = format!("invalid x-api-key: {KEY}");
    let scrubbed = signer.scrub_secrets(&echoed);
    assert_eq!(scrubbed, "invalid x-api-key: [REDACTED]");

    let clean = "invalid x-api-key";
    assert!(matches!(signer.scrub_secrets(clean), Cow::Borrowed(_)));
}

#[test]
fn sec_09_debug_redacts_signer_and_factory() {
    let secret = "sk-ant-api03-SECRETVALUE1234";
    for rendered in [
        format!(
            "{:?}",
            AnthropicKeySigner::new(secret, Some(WORKSPACE)).expect("signer")
        ),
        format!(
            "{:?}",
            AnthropicKeySignerFactory::new(secret, Some(WORKSPACE)).expect("factory")
        ),
    ] {
        assert!(!rendered.contains("SECRETVALUE"), "{rendered}");
        assert!(rendered.contains("[REDACTED]"), "{rendered}");
    }
}

#[tokio::test]
async fn xai_oauth_defaults_client_version_and_preserves_explicit_versions() {
    for (kind, incoming, expected) in [
        (ProviderKeyKind::Xai, None, None),
        (ProviderKeyKind::Xai, Some("2.0.0"), Some("2.0.0")),
        (
            ProviderKeyKind::XaiOauth,
            None,
            Some(XAI_GROK_CLIENT_VERSION),
        ),
        (ProviderKeyKind::XaiOauth, Some("2.0.0"), Some("2.0.0")),
    ] {
        let mut shaped = shaped_request();
        if let Some(version) = incoming {
            shaped
                .headers_mut()
                .insert("x-grok-client-version", HeaderValue::from_static(version));
        }
        shaped
            .headers_mut()
            .insert("x-api-key", HeaderValue::from_static("downstream"));
        let body = shaped.body().clone();
        let signer = ProviderKeySigner::new(kind, "test-token").expect("valid signer");
        let signed = sign_request(&signer, shaped).await.expect("valid request");
        assert_eq!(signed.body(), &body);
        assert_eq!(
            signed.headers().get(AUTHORIZATION),
            Some(&HeaderValue::from_static("Bearer test-token"))
        );
        assert!(!signed.headers().contains_key("x-api-key"));
        assert_eq!(
            signed
                .headers()
                .get("x-grok-client-version")
                .map(|v| v.to_str().unwrap()),
            expected
        );
        assert!(!signed.headers().contains_key("x-grok-client-identifier"));
        assert!(!signed.headers().contains_key("x-xai-token-auth"));
    }
}

#[tokio::test]
async fn muse_signer_replaces_the_credential_and_never_touches_client_identity() {
    let identity = [
        ("user-agent", "muse-build/1.5.1"),
        ("x-client-id", "tbh:exec"),
        ("x-tbh-root-session-id", "session"),
        ("x-meta-ai-gateway-session-id", "gateway"),
    ];
    let signer = ProviderKeySigner::new(ProviderKeyKind::Muse, "LLM_1_test").expect("valid signer");
    for present in [true, false] {
        let mut shaped = shaped_request();
        shaped
            .headers_mut()
            .insert("x-api-key", HeaderValue::from_static("downstream"));
        for (name, value) in identity {
            shaped.headers_mut().remove(name);
            if present {
                shaped
                    .headers_mut()
                    .insert(name, HeaderValue::from_static(value));
            }
        }
        let body = shaped.body().clone();
        let signed = sign_request(&signer, shaped).await.expect("valid request");
        assert_eq!(signed.body(), &body);
        assert_eq!(
            signed.headers().get(AUTHORIZATION),
            Some(&HeaderValue::from_static("Bearer LLM_1_test"))
        );
        assert!(!signed.headers().contains_key("x-api-key"));
        for (name, value) in identity {
            assert_eq!(
                signed.headers().get(name).map(|v| v.to_str().unwrap()),
                present.then_some(value),
                "{name}"
            );
        }
    }
}

#[tokio::test]
async fn provider_signers_replace_only_credential_headers_and_preserve_body() {
    let mut shaped = shaped_request();
    shaped
        .headers_mut()
        .insert(AUTHORIZATION, HeaderValue::from_static("Bearer downstream"));
    shaped
        .headers_mut()
        .insert("x-api-key", HeaderValue::from_static("downstream"));
    shaped
        .headers_mut()
        .insert("x-goog-api-key", HeaderValue::from_static("downstream"));
    shaped
        .headers_mut()
        .insert("api-key", HeaderValue::from_static("downstream"));
    shaped.headers_mut().insert(
        "x-openai-actor-authorization",
        HeaderValue::from_static("1"),
    );
    shaped
        .headers_mut()
        .insert("x-request-id", HeaderValue::from_static("request"));
    let body = shaped.body().clone();
    let signer = ProviderKeySigner::new(ProviderKeyKind::Openai, "openai-secret").expect("signer");
    let signed = sign_request(&signer, shaped).await.expect("sign request");

    assert_eq!(signed.body(), &body);
    assert_eq!(
        signed.headers().get(AUTHORIZATION),
        Some(&HeaderValue::from_static("Bearer openai-secret"))
    );
    assert!(!signed.headers().contains_key("x-api-key"));
    assert!(!signed.headers().contains_key("x-goog-api-key"));
    assert!(!signed.headers().contains_key("api-key"));
    assert!(
        !signed
            .headers()
            .contains_key("x-openai-actor-authorization")
    );
    assert_eq!(
        signed.headers().get("x-request-id"),
        Some(&HeaderValue::from_static("request"))
    );

    let mut shaped = shaped_request();
    shaped
        .headers_mut()
        .insert(AUTHORIZATION, HeaderValue::from_static("Bearer downstream"));
    shaped
        .headers_mut()
        .insert("x-api-key", HeaderValue::from_static("downstream"));
    shaped
        .headers_mut()
        .insert("api-key", HeaderValue::from_static("downstream"));
    shaped.headers_mut().insert(
        "x-openai-actor-authorization",
        HeaderValue::from_static("1"),
    );
    let signer = ProviderKeySigner::new(ProviderKeyKind::Gemini, "gemini-secret").expect("signer");
    let signed = sign_request(&signer, shaped).await.expect("sign request");

    assert_eq!(
        signed.headers().get("x-goog-api-key"),
        Some(&HeaderValue::from_static("gemini-secret"))
    );
    assert!(!signed.headers().contains_key(AUTHORIZATION));
    assert!(!signed.headers().contains_key("x-api-key"));
    assert!(!signed.headers().contains_key("api-key"));
    assert!(
        !signed
            .headers()
            .contains_key("x-openai-actor-authorization")
    );
}

#[tokio::test]
async fn gemini_openai_compat_uses_sensitive_bearer_without_rewriting_path_or_body() {
    let signer = ProviderKeySigner::new(ProviderKeyKind::Gemini, "gemini-secret").expect("signer");
    for path in [
        "/v1beta/openai/chat/completions",
        "/v1beta/openai/embeddings",
        "/v1beta/openai/images/generations",
        "/v1beta/openai/models",
        "/v1beta/openai/models/gemini-test",
    ] {
        let mut shaped = hostile_shaped_request();
        let body = shaped.body().clone();
        shaped.set_url(
            format!(
                "https://generativelanguage.googleapis.com{path}?key=downstream&access_token=downstream&%61uth_token=downstream&keep=1&auth_token=downstream"
            )
            .parse()
            .expect("URL"),
        );
        let signed = sign_request(&signer, shaped).await.expect("sign request");
        assert_eq!(signed.url().path(), path);
        assert_eq!(signed.url().query(), Some("keep=1"));
        assert_eq!(signed.body(), &body);
        assert_eq!(
            signed.headers().get(AUTHORIZATION),
            Some(&HeaderValue::from_static("Bearer gemini-secret"))
        );
        assert!(signed.headers()[AUTHORIZATION].is_sensitive());
        assert!(!signed.headers().contains_key("x-goog-api-key"));
        assert!(!signed.headers().contains_key("x-api-key"));
    }
}

#[test]
fn provider_signer_debug_redacts_key() {
    let secret = "provider-secret-value";
    let rendered = format!(
        "{:?}",
        ProviderKeySignerFactory::new(ProviderKeyKind::Gemini, secret).expect("factory")
    );
    assert!(!rendered.contains(secret));
    assert!(rendered.contains("[REDACTED]"));
}

#[tokio::test]
async fn refreshing_subscription_signers_reject_near_expiry_with_refreshable_error() {
    let clock = Arc::new(cc_lb_clock::SystemClock);
    let deadline = unix_secs(clock.now()).saturating_add(1);
    let signer = OpenaiSubscriptionSigner::new_refreshing(
        "openai-access-token",
        Some("account-123"),
        deadline,
        clock,
    )
    .expect("signer");
    let error = sign_request(&signer, shaped_request())
        .await
        .expect_err("near-expiry rotating token must request refresh");
    assert!(matches!(error, SignerError::ExpiredToken { .. }));
}

#[tokio::test]
async fn refreshing_gemini_signer_rejects_near_expiry_with_refreshable_error() {
    let clock = Arc::new(cc_lb_clock::SystemClock);
    let deadline = unix_secs(clock.now()).saturating_add(1);
    let signer = GeminiSubscriptionSigner::new_refreshing(
        "gemini-access-token",
        Some("project-123"),
        deadline,
        clock,
    )
    .expect("signer");
    let error = sign_request(&signer, shaped_request())
        .await
        .expect_err("near-expiry rotating token must request refresh");
    assert!(matches!(error, SignerError::ExpiredToken { .. }));
}

#[tokio::test]
async fn oauth_expiry_skew_boundary_is_exact_and_access_only_has_no_skew() {
    let now = 1_700_000_000;
    let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(now));

    for deadline in [now + 30, now + 31] {
        let signer = OpenaiSubscriptionSigner::new_refreshing(
            "openai-access-token",
            Some("account-123"),
            deadline,
            clock.clone(),
        )
        .expect("OpenAI signer");
        let result = sign_request(&signer, shaped_request()).await;
        if deadline == now + 30 {
            assert!(matches!(result, Err(SignerError::ExpiredToken { .. })));
        } else {
            assert!(result.is_ok(), "one second beyond skew must be usable");
        }
    }

    let access_only = OpenaiSubscriptionSigner::new(
        "access-only-token",
        Some("account-123"),
        Some(now + 30),
        clock.clone(),
    )
    .expect("access-only signer");
    assert!(sign_request(&access_only, shaped_request()).await.is_ok());
    clock.set_unix_secs(now + 30);
    assert!(matches!(
        sign_request(&access_only, shaped_request()).await,
        Err(SignerError::SigningFailed { .. })
    ));
}

#[tokio::test]
async fn antigravity_refreshing_constructor_uses_refresh_skew_boundary() {
    let now = 1_700_000_000;
    let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(now));
    for deadline in [now + 30, now + 31] {
        let signer = GeminiSubscriptionSigner::new_antigravity_refreshing(
            "antigravity-access-token",
            Some("project-123"),
            deadline,
            clock.clone(),
            "https://daily-cloudcode-pa.googleapis.com",
            "antigravity/test",
        )
        .expect("Antigravity signer");
        let mut shaped = shaped_request();
        shaped.set_url(
            "https://cloudcode-pa.googleapis.com/v1beta/models/gemini-3-pro:generateContent"
                .parse()
                .expect("URL"),
        );
        shaped.set_body(Bytes::from_static(br#"{"contents":[]}"#));
        let result = sign_request(&signer, shaped).await;
        if deadline == now + 30 {
            assert!(matches!(result, Err(SignerError::ExpiredToken { .. })));
        } else {
            let signed = result.expect("one second beyond skew must sign");
            assert_eq!(
                signed.headers().get(USER_AGENT),
                Some(&HeaderValue::from_static("antigravity/test"))
            );
            let body: Value = serde_json::from_slice(signed.body()).expect("envelope");
            assert_eq!(body["userAgent"], "antigravity");
            assert!(
                !body
                    .as_object()
                    .expect("envelope object")
                    .contains_key("requestType")
            );
            let request_id = body["requestId"].as_str().expect("request ID");
            let uuid = request_id.strip_prefix("agent-").expect("agent prefix");
            assert_eq!(Uuid::parse_str(uuid).expect("UUID").get_version_num(), 4);
        }
    }
}

#[tokio::test]
async fn openai_subscription_signer_sets_bearer_optional_account_and_preserves_body() {
    let mut shaped = shaped_request();
    shaped
        .headers_mut()
        .insert(AUTHORIZATION, HeaderValue::from_static("Bearer downstream"));
    shaped
        .headers_mut()
        .insert("x-api-key", HeaderValue::from_static("downstream"));
    shaped
        .headers_mut()
        .insert("x-goog-api-key", HeaderValue::from_static("downstream"));
    shaped
        .headers_mut()
        .insert("api-key", HeaderValue::from_static("downstream"));
    shaped.headers_mut().insert(
        "x-openai-actor-authorization",
        HeaderValue::from_static("1"),
    );
    shaped
        .headers_mut()
        .insert("x-request-id", HeaderValue::from_static("request"));
    let body = shaped.body().clone();

    let signer = OpenaiSubscriptionSigner::new(
        "openai-access-token",
        Some("account-123"),
        None,
        Arc::new(cc_lb_clock::SystemClock),
    )
    .expect("signer")
    .with_oauth_token_generation(42);
    let signed = sign_request(&signer, shaped).await.expect("sign request");

    assert_eq!(signed.oauth_token_generation(), Some(42));
    assert_eq!(signed.body(), &body);
    assert_eq!(
        signed.headers().get(AUTHORIZATION),
        Some(&HeaderValue::from_static("Bearer openai-access-token"))
    );
    assert_eq!(
        signed.headers().get("ChatGPT-Account-ID"),
        Some(&HeaderValue::from_static("account-123"))
    );
    assert!(!signed.headers().contains_key("x-api-key"));
    assert!(!signed.headers().contains_key("x-goog-api-key"));
    assert!(!signed.headers().contains_key("api-key"));
    assert!(
        !signed
            .headers()
            .contains_key("x-openai-actor-authorization")
    );
    assert_eq!(
        signed.headers().get("x-request-id"),
        Some(&HeaderValue::from_static("request"))
    );

    let signer = OpenaiSubscriptionSigner::new(
        "openai-access-token",
        None,
        None,
        Arc::new(cc_lb_clock::SystemClock),
    )
    .expect("signer without account id");
    let signed = sign_request(&signer, shaped_request())
        .await
        .expect("sign request without account id");
    assert_eq!(signed.oauth_token_generation(), None);
    assert_eq!(
        signed.headers().get(AUTHORIZATION),
        Some(&HeaderValue::from_static("Bearer openai-access-token"))
    );
    assert!(!signed.headers().contains_key("ChatGPT-Account-ID"));
    assert!(!signed.headers().contains_key("x-api-key"));
}

#[tokio::test]
async fn gemini_subscription_signer_sets_bearer_and_preserves_request() {
    let mut shaped = shaped_request();
    shaped
        .headers_mut()
        .insert(AUTHORIZATION, HeaderValue::from_static("Bearer downstream"));
    shaped
        .headers_mut()
        .insert("x-goog-api-key", HeaderValue::from_static("downstream"));
    shaped
        .headers_mut()
        .insert("x-api-key", HeaderValue::from_static("downstream"));
    shaped
        .headers_mut()
        .insert("api-key", HeaderValue::from_static("downstream"));
    shaped.headers_mut().insert(
        "x-openai-actor-authorization",
        HeaderValue::from_static("1"),
    );
    shaped
        .headers_mut()
        .insert("x-request-id", HeaderValue::from_static("request"));
    let body = shaped.body().clone();

    let signer = GeminiSubscriptionSigner::new(
        "gemini-access-token",
        None,
        None,
        Arc::new(cc_lb_clock::SystemClock),
    )
    .expect("signer");
    let signed = sign_request(&signer, shaped).await.expect("sign request");

    assert_eq!(signed.body(), &body);
    assert_eq!(
        signed.headers().get(AUTHORIZATION),
        Some(&HeaderValue::from_static("Bearer gemini-access-token"))
    );
    assert!(!signed.headers().contains_key("x-goog-api-key"));
    assert!(!signed.headers().contains_key("x-api-key"));
    assert!(!signed.headers().contains_key("api-key"));
    assert!(
        !signed
            .headers()
            .contains_key("x-openai-actor-authorization")
    );
    assert_eq!(
        signed.headers().get("x-request-id"),
        Some(&HeaderValue::from_static("request"))
    );
}

struct EnvelopeProbe {
    calls: std::sync::atomic::AtomicUsize,
    fail: bool,
    replace: bool,
}

impl cc_lb_upstream::GeminiEnvelopeHook for EnvelopeProbe {
    fn shape_envelope_gemini(
        &self,
        request: GeminiEnvelopeRequest<'_>,
    ) -> Result<cc_lb_upstream::GeminiEnvelopeResult, SignerError> {
        self.calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(request.url.host_str(), Some("cloudcode-pa.googleapis.com"));
        assert_eq!(request.url.path(), "/v1internal:generateContent");
        assert_eq!(request.url.query(), Some("keep=1"));
        let body: Value = serde_json::from_slice(request.envelope_body).expect("wrapped envelope");
        assert_eq!(body["model"], "gemini-2.5-pro");
        assert_eq!(body["project"], "stored-project");
        assert_eq!(body["request"], json!({"contents":[]}));
        assert_ne!(
            request.headers.get(AUTHORIZATION),
            Some(&HeaderValue::from_static("Bearer stored-access-token"))
        );
        if self.fail {
            return Err(SignerError::SigningFailed {
                reason: "envelope hook rejected request".to_owned(),
            });
        }
        if !self.replace {
            return Ok(cc_lb_upstream::GeminiEnvelopeResult::default());
        }
        let mut headers = HeaderMap::new();
        headers.insert("x-envelope-hook", HeaderValue::from_static("applied"));
        headers.insert(CONTENT_LENGTH, HeaderValue::from_static("999"));
        for name in ["authorization", "x-api-key", "x-goog-api-key", "api-key"] {
            headers.insert(name, HeaderValue::from_static("plugin-credential"));
        }
        Ok(cc_lb_upstream::GeminiEnvelopeResult {
            envelope_body: Some(Bytes::from_static(br#"{"request":{"hook":true}}"#)),
            headers: Some(headers),
        })
    }
}

fn gemini_envelope_request() -> ShapedRequest {
    let mut shaped = shaped_request();
    shaped.set_url(
        "https://cloudcode-pa.googleapis.com/v1beta/models/gemini-2.5-pro:generateContent?key=downstream&keep=1"
            .parse()
            .expect("request URL"),
    );
    shaped.set_body(Bytes::from_static(br#"{"contents":[]}"#));
    shaped
}

#[tokio::test]
async fn gemini_envelope_hook_runs_after_wrapping_before_signing_without_url_control() {
    let signer = GeminiSubscriptionSigner::new(
        "stored-access-token",
        Some("stored-project"),
        None,
        Arc::new(cc_lb_clock::SystemClock),
    )
    .expect("signer");
    for replace in [false, true] {
        let hook = Arc::new(EnvelopeProbe {
            calls: std::sync::atomic::AtomicUsize::new(0),
            fail: false,
            replace,
        });
        let mut shaped = gemini_envelope_request();
        shaped.set_gemini_envelope_hook(hook.clone());
        let signed = sign_request(&signer, shaped)
            .await
            .expect("signed envelope");
        assert_eq!(hook.calls.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(
            signed.url().as_str(),
            "https://cloudcode-pa.googleapis.com/v1internal:generateContent?keep=1"
        );
        assert_eq!(
            signed.headers().get(AUTHORIZATION),
            Some(&HeaderValue::from_static("Bearer stored-access-token"))
        );
        for name in ["x-api-key", "x-goog-api-key", "api-key", "content-length"] {
            assert!(!signed.headers().contains_key(name), "{name}");
        }
        if replace {
            assert_eq!(signed.body().as_ref(), br#"{"request":{"hook":true}}"#);
            assert_eq!(signed.headers()["x-envelope-hook"], "applied");
        } else {
            assert_eq!(
                signed.body().as_ref(),
                br#"{"model":"gemini-2.5-pro","project":"stored-project","request":{"contents":[]}}"#
            );
        }
    }
}

#[tokio::test]
async fn gemini_envelope_hook_is_optional_and_ignored_for_unwrapped_or_api_key_requests() {
    let hook = Arc::new(EnvelopeProbe {
        calls: std::sync::atomic::AtomicUsize::new(0),
        fail: true,
        replace: false,
    });
    let signer = GeminiSubscriptionSigner::new(
        "stored-access-token",
        Some("stored-project"),
        None,
        Arc::new(cc_lb_clock::SystemClock),
    )
    .expect("signer");
    let signed = sign_request(&signer, gemini_envelope_request())
        .await
        .expect("absent hook preserves legacy signing");
    assert_eq!(
        signed.body().as_ref(),
        br#"{"model":"gemini-2.5-pro","project":"stored-project","request":{"contents":[]}}"#
    );
    let mut unwrapped = shaped_request();
    unwrapped.set_gemini_envelope_hook(hook.clone());
    sign_request(&signer, unwrapped)
        .await
        .expect("unrelated operation skips envelope hook");
    let key_signer =
        ProviderKeySigner::new(ProviderKeyKind::Gemini, "stored-key").expect("key signer");
    let mut native = gemini_envelope_request();
    native.set_gemini_envelope_hook(hook.clone());
    let signed = sign_request(&key_signer, native)
        .await
        .expect("API-key signing skips envelope hook");
    assert_eq!(signed.body().as_ref(), br#"{"contents":[]}"#);
    assert_eq!(hook.calls.load(std::sync::atomic::Ordering::Relaxed), 0);
}

#[tokio::test]
async fn gemini_envelope_hook_failure_aborts_signing() {
    let hook = Arc::new(EnvelopeProbe {
        calls: std::sync::atomic::AtomicUsize::new(0),
        fail: true,
        replace: false,
    });
    let mut shaped = gemini_envelope_request();
    shaped.set_gemini_envelope_hook(hook.clone());
    let signer = GeminiSubscriptionSigner::new(
        "stored-access-token",
        Some("stored-project"),
        None,
        Arc::new(cc_lb_clock::SystemClock),
    )
    .expect("signer");
    let error = sign_request(&signer, shaped)
        .await
        .expect_err("failed envelope must not be sent");
    assert!(matches!(
        error,
        SignerError::SigningFailed { reason } if reason == "envelope hook rejected request"
    ));
    assert_eq!(hook.calls.load(std::sync::atomic::Ordering::Relaxed), 1);
}

#[tokio::test]
async fn gemini_subscription_signer_wraps_request_with_project_and_rewrites_path() {
    let mut shaped = shaped_request();
    shaped.set_url(
        "https://daily-cloudcode-pa.googleapis.com/v1beta/models/gemini-2.5-pro:generateContent"
            .parse()
            .expect("url"),
    );
    shaped.set_body(Bytes::from_static(br#"{"contents":[]}"#));
    shaped
        .headers_mut()
        .insert(CONTENT_LENGTH, HeaderValue::from_static("15"));
    shaped
        .headers_mut()
        .insert(USER_AGENT, HeaderValue::from_static("node"));

    let signer = GeminiSubscriptionSigner::new(
        "gemini-access-token",
        Some("project-123"),
        None,
        Arc::new(cc_lb_clock::SystemClock),
    )
    .expect("signer");
    let signed = sign_request(&signer, shaped).await.expect("sign request");
    let body: Value = serde_json::from_slice(signed.body()).expect("json body");

    assert_eq!(signed.url().path(), "/v1internal:generateContent");
    assert_eq!(body["model"], "gemini-2.5-pro");
    assert_eq!(body["project"], "project-123");
    assert_eq!(body["request"], serde_json::json!({"contents": []}));
    assert!(!signed.headers().contains_key(CONTENT_LENGTH));
    assert_eq!(
        signed.headers().get(USER_AGENT),
        Some(&HeaderValue::from_static(LEGACY_DAILY_USER_AGENT))
    );
}

#[tokio::test]
async fn antigravity_signer_uses_profile_endpoint_headers_and_generation_metadata() {
    let signer = GeminiSubscriptionSigner::new_antigravity(
        "antigravity-access-token",
        Some("project-123"),
        None,
        Arc::new(cc_lb_clock::SystemClock),
        "https://daily-cloudcode-pa.googleapis.com",
        "antigravity/hub/2.24.0 (aidev_client; os_type=darwin; arch=arm64; cl=1000335682)",
    )
    .expect("antigravity signer");
    let mut request_ids = Vec::new();
    for (version, operation) in [
        ("v1beta", "generateContent"),
        ("v1beta", "streamGenerateContent"),
        ("v1", "generateContent"),
        ("v1", "streamGenerateContent"),
    ] {
        let mut shaped = shaped_request();
        shaped.set_url(
            format!("https://cloudcode-pa.googleapis.com/{version}/models/gemini-3-pro:{operation}?key=downstream&keep=1")
                .parse()
                .expect("request URL"),
        );
        let original = json!({
            "contents": [],
            "tools": [{"functionDeclarations": [{
                "name": "read_file",
                "parameters": {"type": "OBJECT"}
            }]}]
        });
        shaped.set_body(Bytes::from(
            serde_json::to_vec(&original).expect("request body"),
        ));
        for name in ["authorization", "x-api-key", "x-goog-api-key", "api-key"] {
            shaped
                .headers_mut()
                .insert(name, HeaderValue::from_static("downstream"));
        }
        shaped
            .headers_mut()
            .insert(USER_AGENT, HeaderValue::from_static("GeminiCLI/downstream"));
        shaped
            .headers_mut()
            .insert("x-goog-api-client", HeaderValue::from_static("downstream"));
        shaped
            .headers_mut()
            .insert("client-metadata", HeaderValue::from_static("downstream"));
        shaped
            .headers_mut()
            .insert(CONTENT_LENGTH, HeaderValue::from_static("15"));

        let signed = sign_request(&signer, shaped).await.expect("sign request");
        assert_eq!(
            signed.url().host_str(),
            Some("daily-cloudcode-pa.googleapis.com")
        );
        assert_eq!(signed.url().path(), format!("/v1internal:{operation}"));
        assert_eq!(
            signed.url().query(),
            Some(if operation == "streamGenerateContent" {
                "keep=1&alt=sse"
            } else {
                "keep=1"
            }),
        );
        assert_eq!(
            signed.headers().get(AUTHORIZATION),
            Some(&HeaderValue::from_static("Bearer antigravity-access-token"))
        );
        assert_eq!(
            signed.headers().get(USER_AGENT),
            Some(&HeaderValue::from_static(
                "antigravity/hub/2.24.0 (aidev_client; os_type=darwin; arch=arm64; cl=1000335682)"
            ))
        );
        assert_eq!(
            signed.headers().get(CONTENT_TYPE),
            Some(&HeaderValue::from_static("application/json"))
        );
        for name in [
            "x-api-key",
            "x-goog-api-key",
            "api-key",
            "x-goog-api-client",
            "client-metadata",
            "content-length",
        ] {
            assert!(!signed.headers().contains_key(name), "{name}");
        }
        let body: Value = serde_json::from_slice(signed.body()).expect("JSON envelope");
        assert_eq!(body["model"], "gemini-3-pro");
        assert_eq!(body["project"], "project-123");
        assert_eq!(body["request"], original);
        assert_eq!(body["userAgent"], "antigravity");
        assert!(
            !body
                .as_object()
                .expect("envelope object")
                .contains_key("requestType")
        );
        let request_id = body["requestId"].as_str().expect("request ID");
        let uuid = request_id.strip_prefix("agent-").expect("agent prefix");
        assert_eq!(Uuid::parse_str(uuid).expect("UUID").get_version_num(), 4);
        request_ids.push(request_id.to_owned());
    }
    assert_ne!(request_ids.first(), request_ids.last());
}

fn antigravity_test_signer() -> GeminiSubscriptionSigner {
    GeminiSubscriptionSigner::new_antigravity(
        "antigravity-access-token",
        Some("project-123"),
        None,
        Arc::new(cc_lb_clock::SystemClock),
        "https://daily-cloudcode-pa.googleapis.com",
        "antigravity/test",
    )
    .expect("Antigravity signer")
}

fn gemini_generation_request(path: &str, body: &Value) -> ShapedRequest {
    let mut shaped = shaped_request();
    shaped.set_url(
        format!("https://cloudcode-pa.googleapis.com{path}")
            .parse()
            .expect("generation URL"),
    );
    shaped.set_body(Bytes::from(serde_json::to_vec(body).expect("request body")));
    shaped
}

#[tokio::test]
async fn antigravity_qualifies_bare_tiered_models_from_thinking_level() {
    let signer = antigravity_test_signer();
    for (family, level, expected) in [
        ("gemini-3.8-flash", "HIGH", "gemini-3.8-flash-high"),
        ("gemini-3.7-flash", "xHiGh", "gemini-3.7-flash-xhigh"),
        ("gemini-3.6-flash", "Low", "gemini-3.6-flash-low"),
        ("gemini-3.1-pro", "mEdIuM", "gemini-3.1-pro-medium"),
        ("gemini-4-carbon", "HIGH", "gemini-4-carbon-high"),
        ("gemini-4-argon", "low", "gemini-4-argon-low"),
        ("gemini-4-hydrogen", "XHIGH", "gemini-4-hydrogen-xhigh"),
    ] {
        let original = json!({
            "contents": [],
            "generationConfig": {"thinkingConfig": {"thinkingLevel": level}}
        });
        let path = format!("/v1beta/models/{family}:generateContent");
        let signed = sign_request(&signer, gemini_generation_request(&path, &original))
            .await
            .unwrap_or_else(|error| panic!("{family}, {level}: {error:?}"));
        let body: Value = serde_json::from_slice(signed.body()).expect("envelope");
        assert_eq!(body["model"], expected, "{family}, {level}");
    }

    let snake_case = json!({
        "contents": [],
        "generation_config": {"thinking_config": {
            "thinking_level": "HIGH",
            "thinking_budget": 1024
        }}
    });
    let signed = sign_request(
        &signer,
        gemini_generation_request(
            "/v1beta/models/gemini-4-hydrogen:generateContent",
            &snake_case,
        ),
    )
    .await
    .expect("signed snake_case Gemini request");
    let body: Value = serde_json::from_slice(signed.body()).expect("envelope");
    assert_eq!(body["model"], "gemini-4-hydrogen-high");
    assert_eq!(body["request"], snake_case);

    let budget_only = json!({
        "contents": [],
        "generation_config": {"thinking_config": {"thinking_budget": 1024}}
    });
    let signed = sign_request(
        &signer,
        gemini_generation_request(
            "/v1beta/models/gemini-4-hydrogen:generateContent",
            &budget_only,
        ),
    )
    .await
    .expect("budget-only snake_case request");
    let body: Value = serde_json::from_slice(signed.body()).expect("envelope");
    assert_eq!(body["model"], "gemini-4-hydrogen");
}

#[tokio::test]
async fn antigravity_and_gemini_edge_cases_preserved() {
    let signer = antigravity_test_signer();
    let wrapped = json!({
        "model": "gemini-3-pro",
        "request": {"contents": []},
        "requestId": "caller-req-123",
        "requestType": "custom",
        "userAgent": "other"
    });
    let signed = sign_request(
        &signer,
        gemini_generation_request("/v1internal:generateContent", &wrapped),
    )
    .await
    .expect("preserves caller requestId/requestType");
    let body: Value = serde_json::from_slice(signed.body()).expect("envelope");
    assert_eq!(body["requestId"], "caller-req-123");
    assert_eq!(body["requestType"], "custom");
    assert_eq!(body["userAgent"], "antigravity");

    let suffixed = json!({
        "contents": [],
        "generationConfig": {"thinkingConfig": {"thinkingLevel": "HIGH"}}
    });
    let signed = sign_request(
        &signer,
        gemini_generation_request(
            "/v1beta/models/gemini-3.8-flash-low:generateContent",
            &suffixed,
        ),
    )
    .await
    .expect("suffixed model unchanged");
    let body: Value = serde_json::from_slice(signed.body()).expect("envelope");
    assert_eq!(body["model"], "gemini-3.8-flash-low");

    let custom = GeminiSubscriptionSigner::new_antigravity(
        "access-token",
        Some("project-123"),
        None,
        Arc::new(cc_lb_clock::SystemClock),
        "http://gateway.invalid/custom-prefix",
        "antigravity/custom",
    )
    .expect("custom antigravity");
    let signed = sign_request(
        &custom,
        gemini_generation_request(
            "/v1beta/models/gemini-3.8-flash:countTokens",
            &json!({"generateContentRequest": {"contents": [], "generationConfig": {"thinkingConfig": {"thinkingLevel": "HIGH"}}}}),
        ),
    )
    .await
    .expect("countTokens");
    assert_eq!(
        signed.url().as_str(),
        "http://gateway.invalid/v1internal:countTokens"
    );
    let body: Value = serde_json::from_slice(signed.body()).expect("envelope");
    assert_eq!(body["request"]["model"], "models/gemini-3.8-flash");
}

#[tokio::test]
async fn gemini_subscription_signer_wraps_count_tokens_requests() {
    for original in [
        serde_json::json!({"contents": []}),
        serde_json::json!({"generateContentRequest": {"contents": []}}),
    ] {
        let mut shaped = shaped_request();
        shaped.set_url(
            "https://daily-cloudcode-pa.googleapis.com/v1beta/models/gemini-2.5-flash:countTokens"
                .parse()
                .expect("url"),
        );
        shaped.set_body(Bytes::from(serde_json::to_vec(&original).expect("body")));

        let signer = GeminiSubscriptionSigner::new(
            "gemini-access-token",
            None,
            None,
            Arc::new(cc_lb_clock::SystemClock),
        )
        .expect("signer");
        let signed = sign_request(&signer, shaped).await.expect("sign request");
        let body: Value = serde_json::from_slice(signed.body()).expect("json body");

        assert_eq!(signed.url().path(), "/v1internal:countTokens");
        assert_eq!(
            body,
            serde_json::json!({
                "request": {
                    "model": "models/gemini-2.5-flash",
                    "contents": []
                }
            })
        );
    }
}

#[tokio::test]
async fn gemini_signers_append_alt_sse_on_stream_generate_content_when_missing() {
    let mut shaped = shaped_request();
    shaped.set_url(
        "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-pro:streamGenerateContent?key=leaked&keep=1"
            .parse()
            .expect("url"),
    );
    let key_signer =
        ProviderKeySigner::new(ProviderKeyKind::Gemini, "gemini-secret").expect("signer");
    let signed_key = sign_request(&key_signer, shaped).await.expect("sign key");
    assert_eq!(signed_key.url().query(), Some("keep=1&alt=sse"));

    let mut oauth_shaped = shaped_request();
    oauth_shaped.set_url(
        "https://daily-cloudcode-pa.googleapis.com/v1beta/models/gemini-2.5-pro:streamGenerateContent?key=leaked&keep=1"
            .parse()
            .expect("url"),
    );
    oauth_shaped.set_body(Bytes::from_static(br#"{"contents":[]}"#));
    let oauth_signer = GeminiSubscriptionSigner::new(
        "gemini-access-token",
        Some("project-123"),
        None,
        Arc::new(cc_lb_clock::SystemClock),
    )
    .expect("signer");
    let signed_oauth = sign_request(&oauth_signer, oauth_shaped)
        .await
        .expect("sign oauth");
    assert_eq!(
        signed_oauth.url().path(),
        "/v1internal:streamGenerateContent"
    );
    assert_eq!(signed_oauth.url().query(), Some("keep=1&alt=sse"));
}

#[tokio::test]
async fn gemini_resolved_content_target_preserves_query_and_operation_envelopes() {
    let base: Url = "http://gateway.invalid/gateway/v1internal:loadCodeAssist?base=discard#discard"
        .parse()
        .expect("override URL");
    for profile in [
        GeminiOAuthProfile::GeminiCli,
        GeminiOAuthProfile::Antigravity,
    ] {
        let target = resolve_gemini_oauth_target(
            profile,
            Some(&base),
            None,
            None,
            GeminiOAuthOperation::GenerateContent,
        )
        .expect("resolved target");
        let signer = GeminiSubscriptionSigner::new_for_target(
            "access-token",
            None,
            None,
            Arc::new(cc_lb_clock::SystemClock),
            target,
        )
        .expect("signer");
        let signer = if profile == GeminiOAuthProfile::Antigravity {
            signer
                .with_antigravity_user_agent("antigravity/test")
                .expect("Antigravity headers")
        } else {
            signer
        };
        for action in ["generateContent", "streamGenerateContent", "countTokens"] {
            let shaped = gemini_generation_request(
                &format!("/v1beta/models/gemini-3-pro:{action}?key=downstream&keep=1"),
                &json!({"contents": []}),
            );
            let signed = sign_request(&signer, shaped).await.expect("signed request");
            assert_eq!(signed.url().scheme(), "http");
            assert_eq!(signed.url().host_str(), Some("gateway.invalid"));
            assert_eq!(signed.url().path(), format!("/gateway/v1internal:{action}"));
        }
    }
}

#[tokio::test]
async fn gemini_resolved_catalog_target_preserves_tenant_query_and_credentials() {
    let content_base: Url = "http://content.invalid/content/v1internal"
        .parse()
        .expect("content URL");
    let catalog_base: Url =
        "http://catalog.invalid/metadata/v1internal:loadCodeAssist?tenant=one&key=discard#discard"
            .parse()
            .expect("catalog URL");
    for profile in [
        GeminiOAuthProfile::GeminiCli,
        GeminiOAuthProfile::Antigravity,
    ] {
        let content_target = resolve_gemini_oauth_target(
            profile,
            Some(&content_base),
            None,
            None,
            GeminiOAuthOperation::GenerateContent,
        )
        .expect("resolved content target");
        let catalog_target = resolve_gemini_oauth_target(
            profile,
            Some(&catalog_base),
            None,
            None,
            GeminiOAuthOperation::FetchAvailableModels,
        )
        .expect("resolved catalog target");
        let signer = GeminiSubscriptionSigner::new_for_target(
            "access-token",
            Some("stored-project"),
            None,
            Arc::new(cc_lb_clock::SystemClock),
            content_target,
        )
        .expect("signer")
        .with_catalog_endpoint(catalog_target.endpoint());
        let signer = if profile == GeminiOAuthProfile::Antigravity {
            signer
                .with_antigravity_user_agent("antigravity/test")
                .expect("Antigravity headers")
        } else {
            signer
        };
        for path in ["/v1/models", "/v1beta/models"] {
            let mut shaped = shaped_request();
            shaped.set_method(Method::GET);
            shaped.set_url(
                format!("http://downstream.invalid{path}?tenant=downstream&key=downstream")
                    .parse()
                    .expect("native catalog URL"),
            );
            let signed = sign_request(&signer, shaped).await.expect("signed catalog");
            assert_eq!(signed.method(), Method::POST);
            assert_eq!(signed.url().host_str(), Some("catalog.invalid"));
            assert_eq!(
                signed.url().path(),
                "/metadata/v1internal:fetchAvailableModels"
            );
            assert_eq!(signed.url().query(), Some("tenant=one"));
        }
    }
}
