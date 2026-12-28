use axum::body::{Body, to_bytes};
use bytes::Bytes;
use cc_lb_domain::{
    Principal, PrincipalKind, Upstream, UpstreamKind, VertexApiVersion, VertexTarget,
    VertexUpstreamConfig,
};
use cc_lb_signers::{
    AnthropicKeySigner, AnthropicKeySignerFactory, VertexCredentialSource, VertexSigner,
};
use cc_lb_upstream::{
    DialectError, DialectShapeContext, RetryDecision, ShapedRequest, ShapedRequestBuilder, Signer,
    SignerFactory, UpstreamDialect, UpstreamError, shape_request, sign_request,
};
use fake_anthropic::{AppConfig, app};
use http::header::{AUTHORIZATION, HeaderMap, HeaderValue, USER_AGENT};
use http::{Method, Request, StatusCode};
use serde_json::Value;
use tower::ServiceExt;

struct DirectAnthropicDialect {
    url: &'static str,
    body: &'static [u8],
    include_auth_headers: bool,
}

impl UpstreamDialect for DirectAnthropicDialect {
    fn shape(
        &self,
        _context: &DialectShapeContext,
        _upstream: &Upstream,
        _principal: &Principal,
        builder: &mut ShapedRequestBuilder,
    ) -> Result<ShapedRequest, DialectError> {
        let mut headers = HeaderMap::new();
        if self.include_auth_headers {
            headers.insert(USER_AGENT, HeaderValue::from_static("test-agent"));
            headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer original"));
        }
        Ok(builder.shaped_request(
            self.url.parse().expect("url"),
            Method::POST,
            headers,
            Bytes::from_static(self.body),
        ))
    }
}

struct VertexDirectDialect;

impl UpstreamDialect for VertexDirectDialect {
    fn shape(
        &self,
        _context: &DialectShapeContext,
        _upstream: &Upstream,
        _principal: &Principal,
        builder: &mut ShapedRequestBuilder,
    ) -> Result<ShapedRequest, DialectError> {
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer inherited"));
        headers.insert("x-api-key", HeaderValue::from_static("stale-key"));
        headers.insert(
            "x-openai-actor-authorization",
            HeaderValue::from_static("1"),
        );
        headers.insert(
            "x-goog-user-project",
            HeaderValue::from_static("stale-project"),
        );
        Ok(builder.shaped_request(
            "https://gemini.example/v1beta/models/gemini-2.5-flash:generateContent?alt=json"
                .parse()
                .expect("url"),
            Method::POST,
            headers,
            Bytes::from_static(br#"{"contents":[]}"#),
        ))
    }
}

#[test]
fn debug_redacts_key() {
    let signer = AnthropicKeySigner::new("sk-ant-secret-value", None).expect("signer");
    let factory = AnthropicKeySignerFactory::new("sk-ant-secret-value", None).expect("factory");
    let debug = format!("{:?}", signer);
    let factory_debug = format!("{:?}", factory);

    assert!(debug.contains("[REDACTED]"));
    assert!(!debug.contains("sk-ant-secret-value"));
    assert!(factory_debug.contains("[REDACTED]"));
    assert!(!factory_debug.contains("sk-ant-secret-value"));
}

#[tokio::test]
async fn on_unauthorized_returns_fail() {
    let signer = AnthropicKeySigner::new("sk-ant-test-key", None).expect("signer");
    let decision = signer
        .on_unauthorized(&UpstreamError::Unauthorized {
            status: http::StatusCode::UNAUTHORIZED,
            body: Some(Bytes::from_static(b"unauthorized")),
        })
        .await;

    assert!(matches!(decision, RetryDecision::Fail));
}

#[tokio::test]
async fn sign_does_not_modify_body() {
    let ctx = DialectShapeContext {
        request_id: "req-2".to_owned(),
        downstream_headers: HeaderMap::new(),
        method: Method::POST,
        path: "/v1/messages".to_owned(),
        query: None,
        body_bytes: Bytes::from_static(b"{}"),
    };
    let principal = Principal {
        id: "alice".to_owned(),
        kind: PrincipalKind::ApiKey,
    };
    let dialect = DirectAnthropicDialect {
        url: "https://api.anthropic.com/v1/messages",
        body: b"\x00\x01binary body\xff",
        include_auth_headers: false,
    };
    let shaped = shape_request(
        &dialect,
        &ctx,
        &Upstream::AnthropicDirect { base_url: None },
        &principal,
    )
    .expect("shape request");

    let signer = AnthropicKeySignerFactory::new("sk-ant-test-key", None)
        .expect("factory")
        .build(&Upstream::AnthropicDirect { base_url: None })
        .await
        .expect("signer");
    let signed = sign_request(signer.as_ref(), shaped)
        .await
        .expect("signed request");

    assert_eq!(
        signed.body(),
        &Bytes::from_static(b"\x00\x01binary body\xff")
    );
}

#[tokio::test]
async fn sign_sets_api_key_and_drops_inherited_authorization() {
    let ctx = DialectShapeContext {
        request_id: "req-1".to_owned(),
        downstream_headers: HeaderMap::new(),
        method: Method::POST,
        path: "/v1/messages".to_owned(),
        query: None,
        body_bytes: Bytes::from_static(b"{}"),
    };
    let principal = Principal {
        id: "alice".to_owned(),
        kind: PrincipalKind::ApiKey,
    };
    let dialect = DirectAnthropicDialect {
        url: "https://api.anthropic.com/v1/messages",
        body: br#"{"model":"claude-3-5-sonnet-20241022"}"#,
        include_auth_headers: true,
    };
    let shaped = shape_request(
        &dialect,
        &ctx,
        &Upstream::AnthropicDirect { base_url: None },
        &principal,
    )
    .expect("shape request");

    let signer = AnthropicKeySignerFactory::new("sk-ant-test-key", None)
        .expect("factory")
        .build(&Upstream::AnthropicDirect { base_url: None })
        .await
        .expect("signer");
    let signed = sign_request(signer.as_ref(), shaped)
        .await
        .expect("signed request");

    assert_eq!(signed.method(), &Method::POST);
    assert_eq!(
        signed.url().as_str(),
        "https://api.anthropic.com/v1/messages"
    );
    assert_eq!(
        signed.body(),
        &Bytes::from_static(br#"{"model":"claude-3-5-sonnet-20241022"}"#)
    );
    assert_eq!(
        signed
            .headers()
            .get("x-api-key")
            .and_then(|value| value.to_str().ok()),
        Some("sk-ant-test-key")
    );
    assert_eq!(
        signed
            .headers()
            .get(USER_AGENT)
            .and_then(|value| value.to_str().ok()),
        Some("test-agent")
    );
    assert!(
        !signed.headers().contains_key(AUTHORIZATION),
        "a credential inherited from the shaped request must not reach the upstream"
    );
}

#[tokio::test]
async fn fake_anthropic_accepts_signed_request() {
    let ctx = DialectShapeContext {
        request_id: "req-e2e".to_owned(),
        downstream_headers: HeaderMap::new(),
        method: Method::POST,
        path: "/v1/messages".to_owned(),
        query: None,
        body_bytes: Bytes::from_static(b"{}"),
    };
    let principal = Principal {
        id: "alice".to_owned(),
        kind: PrincipalKind::ApiKey,
    };
    let dialect = DirectAnthropicDialect {
        url: "http://127.0.0.1/v1/messages",
        body: br#"{"model":"claude-3-5-sonnet-20241022","messages":[{"role":"user","content":"hi"}],"max_tokens":10}"#,
        include_auth_headers: false,
    };
    let shaped = shape_request(
        &dialect,
        &ctx,
        &Upstream::AnthropicDirect { base_url: None },
        &principal,
    )
    .expect("shape request");

    let signer = AnthropicKeySignerFactory::new("sk-ant-test-key", None)
        .expect("factory")
        .build(&Upstream::AnthropicDirect { base_url: None })
        .await
        .expect("signer");
    let signed = sign_request(signer.as_ref(), shaped)
        .await
        .expect("signed request");

    let app = app(AppConfig::default());
    let (url, method, headers, body) = signed.into_parts();
    let mut builder = Request::builder().method(method).uri(url.path());
    for (name, value) in &headers {
        builder = builder.header(name, value);
    }

    let response = app
        .oneshot(builder.body(Body::from(body)).expect("request builds"))
        .await
        .expect("response returned");

    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body bytes");
    let value: Value = serde_json::from_slice(&body).expect("json body");
    assert_eq!(value["type"], "message");
}

#[tokio::test]
async fn qa_url_1_public_signer_routes_url_and_strips_client_credentials() {
    let context = DialectShapeContext {
        request_id: "request-1".to_owned(),
        downstream_headers: HeaderMap::new(),
        method: Method::POST,
        path: "/v1beta/models/gemini-2.5-flash:generateContent".to_owned(),
        query: Some("alt=json".to_owned()),
        body_bytes: Bytes::from_static(b"{}"),
    };
    let principal = Principal {
        id: "alice".to_owned(),
        kind: PrincipalKind::ApiKey,
    };
    let upstream = Upstream::GeminiDirect { base_url: None };
    let shaped = shape_request(&VertexDirectDialect, &context, &upstream, &principal)
        .expect("shape request");
    let signer = VertexSigner::new(
        "vertex-upstream",
        UpstreamKind::VertexApiKey,
        VertexUpstreamConfig {
            target: VertexTarget::Regional {
                project_id: "demo-project".into(),
                location: "us-central1".into(),
            },
            api_version: VertexApiVersion::V1Beta1,
            fallback_locations: Vec::new(),
        },
        None,
        None,
        VertexCredentialSource::ApiKey(HeaderValue::from_static("vertex-key")),
    );

    let signed = sign_request(&signer, shaped).await.expect("sign request");
    assert_eq!(
        signed.url().as_str(),
        "https://us-central1-aiplatform.googleapis.com/v1beta1/projects/demo-project/locations/us-central1/publishers/google/models/gemini-2.5-flash:generateContent?alt=json"
    );
    assert_eq!(
        signed.headers().get("x-goog-api-key"),
        Some(&HeaderValue::from_static("vertex-key"))
    );
    assert!(!signed.headers().contains_key(AUTHORIZATION));
    assert!(!signed.headers().contains_key("x-api-key"));
    assert!(
        !signed
            .headers()
            .contains_key("x-openai-actor-authorization")
    );
    assert!(!signed.headers().contains_key("x-goog-user-project"));
}
