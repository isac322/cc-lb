use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use cc_lb_domain::{UpstreamKind, VertexTarget, VertexUpstreamConfig};
use cc_lb_upstream::{
    DynamicCredentialSource, RetryDecision, ShapedRequest, SignedRequest, Signer, SignerError,
    SigningCapability, UpstreamError,
};
use cc_lb_vertex_rewrite::{
    VertexRoute, build_url, ingress_path, rewrite_request_body_for_route, route_query,
};
use http::header::{AUTHORIZATION, HeaderValue};
use secrecy::SecretString;
use url::Url;

use crate::composable::{
    AuthMaterial, ComposableSigner, ProviderHeaderPolicy, RequestRewriter, ResolvedCredential,
};

/// The configured credential used to authenticate a Vertex request.
#[derive(Clone)]
pub enum VertexCredentialSource {
    /// A configured Vertex API key, sent as `x-goog-api-key`.
    ApiKey(HeaderValue),
    /// A process-local dynamic bearer token source (static service account or WIF).
    Bearer(Arc<dyn DynamicCredentialSource>),
}

impl fmt::Debug for VertexCredentialSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("VertexCredentialSource([REDACTED])")
    }
}

#[derive(Clone, Debug)]
pub struct VertexHeaderPolicy {
    pub upstream_id: String,
    pub kind: UpstreamKind,
    pub quota_project: Option<String>,
}

impl ProviderHeaderPolicy for VertexHeaderPolicy {
    fn apply_headers(
        &self,
        shaped: &mut ShapedRequest,
        credential: ResolvedCredential,
    ) -> Result<(), SignerError> {
        let headers = shaped.headers_mut();
        if credential.is_dynamic_bearer {
            headers.insert(AUTHORIZATION, credential.header_value);
            let quota = self
                .quota_project
                .as_deref()
                .or(credential.quota_project.as_deref());
            if let Some(quota) = quota {
                let value =
                    HeaderValue::from_str(quota).map_err(|_| SignerError::SigningFailed {
                        reason: "invalid Vertex quota project".to_owned(),
                    })?;
                headers.insert("x-goog-user-project", value);
            }
        } else {
            headers.insert("x-goog-api-key", credential.header_value);
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct VertexRequestRewriter {
    pub kind: UpstreamKind,
    pub cfg: VertexUpstreamConfig,
    pub base_url: Option<Url>,
}

impl RequestRewriter for VertexRequestRewriter {
    fn rewrite(
        &self,
        shaped: &mut ShapedRequest,
    ) -> Result<Vec<(&'static str, HeaderValue)>, SignerError> {
        if !matches!(
            self.kind,
            UpstreamKind::VertexApiKey | UpstreamKind::VertexCredential
        ) {
            return Err(signing_error(
                "Vertex signer used for a non-Vertex upstream",
            ));
        }
        let (route, model) = ingress_path(shaped.url().path())
            .map_err(|_| signing_error("invalid Vertex ingress route"))?;
        if matches!(route, VertexRoute::CachedCreate)
            && matches!(self.cfg.target, VertexTarget::Express)
        {
            return Err(signing_error(
                "cached contents are unavailable on Vertex Express",
            ));
        }
        let query = route_query(shaped.url(), route);
        let url = build_url(&self.cfg, self.base_url.as_ref(), route, model, &query)
            .map_err(|_| signing_error("invalid Vertex route"))?;
        let mut request_type = None;
        if let Some(rewritten) = rewrite_request_body_for_route(shaped.body(), &self.cfg, route)
            .map_err(|_| signing_error("invalid Vertex request body"))?
        {
            request_type = rewritten.shared_request_type;
            if rewritten.body.as_ref() != shaped.body().as_ref() {
                shaped.set_body(rewritten.body);
                shaped.headers_mut().remove("content-length");
            }
        }
        if shaped.vertex_priority_retry()
            && self.cfg.priority_retry
            && matches!(route, VertexRoute::Generate | VertexRoute::Stream)
        {
            request_type.get_or_insert("priority");
        }
        shaped.set_url(url);
        Ok(request_type
            .map(|tier| {
                (
                    "x-vertex-ai-llm-shared-request-type",
                    HeaderValue::from_static(tier),
                )
            })
            .into_iter()
            .collect())
    }
}

#[derive(Clone)]
pub struct VertexSigner {
    inner: ComposableSigner<VertexHeaderPolicy, VertexRequestRewriter>,
}

impl fmt::Debug for VertexSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VertexSigner")
            .field("upstream_id", &self.inner.policy().upstream_id)
            .field("kind", &self.inner.policy().kind)
            .field("credential", &"[REDACTED]")
            .finish()
    }
}

impl VertexSigner {
    /// Constructs a signer from persisted Vertex configuration and credential source.
    pub fn new(
        upstream_id: &str,
        kind: UpstreamKind,
        cfg: VertexUpstreamConfig,
        base_url: Option<Url>,
        quota_project: Option<String>,
        source: VertexCredentialSource,
    ) -> Self {
        let auth = match source {
            VertexCredentialSource::ApiKey(mut header_value) => {
                header_value.set_sensitive(true);
                let raw = SecretString::new(Box::from(header_value.to_str().unwrap_or_default()));
                AuthMaterial::StaticSecret { raw, header_value }
            }
            VertexCredentialSource::Bearer(dynamic) => AuthMaterial::Dynamic(dynamic),
        };
        let policy = VertexHeaderPolicy {
            upstream_id: upstream_id.to_owned(),
            kind,
            quota_project,
        };
        let rewriter = VertexRequestRewriter {
            kind,
            cfg,
            base_url,
        };
        Self {
            inner: ComposableSigner::new("VertexSigner", auth, policy, rewriter),
        }
    }
}

fn signing_error(reason: &'static str) -> SignerError {
    SignerError::SigningFailed {
        reason: reason.to_owned(),
    }
}

#[async_trait]
impl Signer for VertexSigner {
    async fn sign(
        &self,
        shaped: ShapedRequest,
        capability: &mut SigningCapability,
    ) -> Result<SignedRequest, SignerError> {
        self.inner.sign(shaped, capability).await
    }

    async fn on_unauthorized(&self, err: &UpstreamError) -> RetryDecision {
        self.inner.on_unauthorized(err).await
    }

    fn scrub_secrets<'a>(&self, text: &'a str) -> Cow<'a, str> {
        self.inner.scrub_secrets(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use cc_lb_clock::{ClockHandle, TestClock};
    use cc_lb_credential_runtime::{
        CachedCredentialSource, CredentialMinter, FailurePolicy, MintError, MintedCredential,
        RefreshPolicy,
    };
    use cc_lb_domain::{Principal, PrincipalKind, Upstream, VertexApiVersion};
    use cc_lb_upstream::{
        DialectError, DialectShapeContext, ShapedRequestBuilder, UpstreamDialect, shape_request,
        sign_request,
    };
    use zeroize::Zeroizing;

    fn regional() -> VertexUpstreamConfig {
        VertexUpstreamConfig {
            priority_retry: false,
            target: VertexTarget::Regional {
                project_id: "demo-project".into(),
                location: "us-central1".into(),
            },
            api_version: VertexApiVersion::V1Beta1,
        }
    }

    #[derive(Debug)]
    struct StaticMinter(&'static str);

    #[async_trait]
    impl CredentialMinter for StaticMinter {
        async fn mint(&self) -> Result<MintedCredential, MintError> {
            Ok(MintedCredential {
                secret: Zeroizing::new(self.0.to_owned()),
                expires_at_unix: 1_700_003_600,
                quota_project: None,
                anthropic_grant: None,
            })
        }
        fn metric_provider(&self) -> &'static str {
            "vertex"
        }
        fn metric_auth_kind(&self) -> &'static str {
            "service_account"
        }
        fn failure_policy(&self) -> FailurePolicy {
            FailurePolicy::ReplicaLocalBackoffOnly
        }
        fn refresh_policy(&self) -> RefreshPolicy {
            RefreshPolicy::PROPORTIONAL_DEFAULT
        }
    }

    #[test]
    fn qa_sec_3_debug_output_redacts_api_key() {
        let signer = VertexSigner::new(
            "upstream",
            UpstreamKind::VertexApiKey,
            regional(),
            None,
            None,
            VertexCredentialSource::ApiKey(HeaderValue::from_static("secret-key")),
        );
        assert!(!format!("{signer:?}").contains("secret-key"));
    }

    #[test]
    fn qa_sec_5_credential_material_is_not_in_debug_or_route() {
        let signer = VertexSigner::new(
            "upstream",
            UpstreamKind::VertexApiKey,
            regional(),
            None,
            None,
            VertexCredentialSource::ApiKey(HeaderValue::from_static("private-key-material")),
        );
        assert!(!format!("{signer:?}").contains("private-key-material"));
    }

    #[tokio::test]
    async fn vertex_dynamic_bearer_sets_sensitive_header_and_scrubs_secrets() {
        struct StubDialect;
        impl UpstreamDialect for StubDialect {
            fn shape(
                &self,
                _: &DialectShapeContext,
                _: &Upstream,
                _: &Principal,
                builder: &mut ShapedRequestBuilder,
            ) -> Result<ShapedRequest, DialectError> {
                Ok(builder.shaped_request(
                    "https://gemini.example/v1beta/models/gemini-2.5-flash:generateContent"
                        .parse()
                        .expect("url"),
                    http::Method::POST,
                    http::HeaderMap::new(),
                    Bytes::from_static(br#"{"contents":[]}"#),
                ))
            }
        }
        let clock: ClockHandle = Arc::new(TestClock::new_at_secs(1_700_000_000));
        let source = CachedCredentialSource::new(
            Arc::new(StaticMinter("ya29.dynamic-vertex-token-secret")),
            clock,
        );
        let signer = VertexSigner::new(
            "up-vertex",
            UpstreamKind::VertexCredential,
            regional(),
            None,
            Some("quota-proj".to_owned()),
            VertexCredentialSource::Bearer(source),
        );
        let ctx = DialectShapeContext {
            request_id: "r1".to_owned(),
            downstream_headers: http::HeaderMap::new(),
            method: http::Method::POST,
            path: "/v1beta/models/gemini-2.5-flash:generateContent".to_owned(),
            query: None,
            body_bytes: Bytes::from_static(b"{}"),
        };
        let shaped = shape_request(
            &StubDialect,
            &ctx,
            &Upstream::GeminiDirect { base_url: None },
            &Principal {
                id: "alice".to_owned(),
                kind: PrincipalKind::ApiKey,
            },
        )
        .expect("shaped");
        let signed = sign_request(&signer, shaped).await.expect("signed");
        let auth_hdr = signed.headers().get(AUTHORIZATION).expect("auth");
        assert!(auth_hdr.is_sensitive());
        assert_eq!(auth_hdr, "Bearer ya29.dynamic-vertex-token-secret");
        assert_eq!(
            signed.headers().get("x-goog-user-project"),
            Some(&HeaderValue::from_static("quota-proj"))
        );
        let scrubbed =
            signer.scrub_secrets("upstream rejected token ya29.dynamic-vertex-token-secret");
        assert_eq!(scrubbed, "upstream rejected token [REDACTED]");
    }

    #[tokio::test]
    async fn qa_body_10_signer_attaches_shared_request_type_header_and_blocks_spoofing() {
        struct PassthroughDialect;

        impl UpstreamDialect for PassthroughDialect {
            fn shape(
                &self,
                context: &DialectShapeContext,
                _upstream: &Upstream,
                _principal: &Principal,
                builder: &mut ShapedRequestBuilder,
            ) -> Result<ShapedRequest, DialectError> {
                let mut url = format!("http://proxy.test{}", context.path);
                if let Some(query) = &context.query {
                    url.push('?');
                    url.push_str(query);
                }
                Ok(builder.shaped_request(
                    Url::parse(&url).expect("url"),
                    context.method.clone(),
                    context.downstream_headers.clone(),
                    context.body_bytes.clone(),
                ))
            }
        }

        let signer = VertexSigner::new(
            "upstream",
            UpstreamKind::VertexApiKey,
            regional(),
            None,
            None,
            VertexCredentialSource::ApiKey(HeaderValue::from_static("test-key")),
        );
        let mut headers = http::HeaderMap::new();
        headers.insert(
            "x-vertex-ai-llm-shared-request-type",
            HeaderValue::from_static("flex"),
        );
        let ctx = DialectShapeContext {
            request_id: "req-vertex-tier".to_owned(),
            downstream_headers: headers,
            method: http::Method::POST,
            path: "/gemini/v1beta/models/gemini-4-neon:streamGenerateContent".to_owned(),
            query: Some("alt=sse".to_owned()),
            body_bytes: Bytes::from_static(
                br#"{"serviceTier":"priority","contents":[{"parts":[{"text":"hi"}]}]}"#,
            ),
        };
        let principal = Principal {
            id: "principal".to_owned(),
            kind: PrincipalKind::ApiKey,
        };
        let shaped = shape_request(
            &PassthroughDialect,
            &ctx,
            &Upstream::AnthropicDirect { base_url: None },
            &principal,
        )
        .expect("shape request");
        let signed = sign_request(&signer, shaped).await.unwrap();
        assert_eq!(
            signed
                .headers()
                .get("x-vertex-ai-llm-shared-request-type")
                .and_then(|v| v.to_str().ok()),
            Some("priority")
        );
        let parsed: serde_json::Value = serde_json::from_slice(signed.body()).unwrap();
        assert!(parsed.get("serviceTier").is_none());
        assert_eq!(parsed["contents"][0]["role"].as_str(), Some("user"));
    }
}
