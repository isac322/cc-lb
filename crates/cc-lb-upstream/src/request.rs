use std::sync::Arc;

use bytes::Bytes;
use cc_lb_domain::{Principal, Upstream};
use http::{HeaderMap, Method};
use url::Url;

use crate::{
    DialectError, DialectShapeContext, GeminiEnvelopeHook, Signer, SignerError, UpstreamDialect,
};

/// Per-attempt directive telling the engine whether plugin response/SSE
/// transform hooks should run for the shaped request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResponseTransformDirective {
    /// Run plugin `transform_response` and `transform_sse_event` hooks normally.
    #[default]
    Default,
    /// Skip plugin `transform_response` and `transform_sse_event` hooks while
    /// keeping host-native response transforms intact.
    Bypass,
}

/// Request produced by an upstream dialect before credentials are applied.
#[derive(Clone, Debug)]
pub struct ShapedRequest {
    url: Url,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
    upstream_id: Option<uuid::Uuid>,
    gemini_envelope_hook: Option<Arc<dyn GeminiEnvelopeHook>>,
    response_transform_directive: ResponseTransformDirective,
    keeps_client_trace: bool,
    _seal: crate::private::Seal,
}

impl ShapedRequest {
    /// Returns the destination URL.
    pub fn url(&self) -> &Url {
        &self.url
    }

    /// Replaces the destination URL.
    pub fn set_url(&mut self, url: Url) {
        self.url = url;
    }

    /// Returns the HTTP method.
    pub fn method(&self) -> &Method {
        &self.method
    }

    /// Replaces the HTTP method.
    pub fn set_method(&mut self, method: Method) {
        self.method = method;
    }

    /// Returns the request headers.
    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    /// Returns mutable request headers for signer-owned changes.
    pub fn headers_mut(&mut self) -> &mut HeaderMap {
        &mut self.headers
    }

    /// Returns the request body.
    pub fn body(&self) -> &Bytes {
        &self.body
    }

    /// Replaces the request body.
    pub fn set_body(&mut self, body: Bytes) {
        self.body = body;
    }

    /// Attaches the stable upstream ID selected for this dispatch attempt.
    pub fn set_upstream_id(&mut self, upstream_id: uuid::Uuid) {
        self.upstream_id = Some(upstream_id);
    }

    /// Returns the optional upstream ID attached to this request.
    pub fn upstream_id(&self) -> Option<uuid::Uuid> {
        self.upstream_id
    }

    /// Attaches a prebound final Code Assist envelope hook.
    ///
    /// Signers for other providers ignore this capability.
    pub fn set_gemini_envelope_hook(&mut self, hook: Arc<dyn GeminiEnvelopeHook>) {
        self.gemini_envelope_hook = Some(hook);
    }

    /// Takes the optional hook so the signer can invoke it without cloning it.
    pub fn take_gemini_envelope_hook(&mut self) -> Option<Arc<dyn GeminiEnvelopeHook>> {
        self.gemini_envelope_hook.take()
    }

    /// Returns the per-attempt directive controlling plugin response/SSE hooks.
    pub fn response_transform_directive(&self) -> ResponseTransformDirective {
        self.response_transform_directive
    }

    /// Sets the per-attempt directive controlling plugin response/SSE hooks.
    pub fn set_response_transform_directive(&mut self, directive: ResponseTransformDirective) {
        self.response_transform_directive = directive;
    }
}

/// Dialect-facing capability used to construct shaped requests.
#[derive(Debug)]
pub struct ShapedRequestBuilder {
    _seal: crate::private::Seal,
}

impl ShapedRequestBuilder {
    /// Creates a shaped request from dialect-owned parts.
    pub fn shaped_request(
        &mut self,
        url: Url,
        method: Method,
        headers: HeaderMap,
        body: Bytes,
    ) -> ShapedRequest {
        ShapedRequest {
            url,
            method,
            headers,
            body,
            upstream_id: None,
            gemini_envelope_hook: None,
            response_transform_directive: ResponseTransformDirective::Default,
            keeps_client_trace: false,
            _seal: crate::private::Seal,
        }
    }
}

/// Invokes an upstream dialect with a temporary shaped-request capability.
pub fn shape_request(
    dialect: &dyn UpstreamDialect,
    context: &DialectShapeContext,
    upstream: &Upstream,
    principal: &Principal,
) -> Result<ShapedRequest, DialectError> {
    let mut builder = ShapedRequestBuilder {
        _seal: crate::private::Seal,
    };
    let mut shaped = dialect.shape(context, upstream, principal, &mut builder)?;
    // Muse treats trace headers as client identity.
    shaped.keeps_client_trace = matches!(upstream, Upstream::MuseDirect { .. });
    Ok(shaped)
}

/// Request after a signer has consumed and sealed a shaped request.
#[derive(Clone, Debug)]
pub struct SignedRequest {
    url: Url,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
    upstream_id: Option<uuid::Uuid>,
    oauth_token_generation: Option<u64>,
    keeps_client_trace: bool,
    _seal: crate::private::Seal,
}

impl SignedRequest {
    /// Seals an owned shaped request after the signer has applied credentials.
    pub fn from_shaped(shaped: ShapedRequest, _capability: &mut SigningCapability) -> Self {
        Self {
            url: shaped.url,
            method: shaped.method,
            headers: shaped.headers,
            body: shaped.body,
            upstream_id: shaped.upstream_id,
            oauth_token_generation: None,
            keeps_client_trace: shaped.keeps_client_trace,
            _seal: crate::private::Seal,
        }
    }

    /// Returns the optional stable upstream ID preserved from shaping.
    pub fn upstream_id(&self) -> Option<uuid::Uuid> {
        self.upstream_id
    }

    /// Stored OAuth token generation of the exact credential that signed this
    /// request, when the signer tracks one.
    pub fn oauth_token_generation(&self) -> Option<u64> {
        self.oauth_token_generation
    }

    /// Records the stored OAuth token generation of the credential that
    /// signed this request.
    #[must_use]
    pub fn with_oauth_token_generation(mut self, generation: u64) -> Self {
        self.oauth_token_generation = Some(generation);
        self
    }

    /// Whether the provider must receive the client's trace headers exactly as
    /// sent, so the dispatcher neither replaces nor adds them.
    pub fn keeps_client_trace(&self) -> bool {
        self.keeps_client_trace
    }

    /// Returns the destination URL.
    pub fn url(&self) -> &Url {
        &self.url
    }

    /// Returns the HTTP method.
    pub fn method(&self) -> &Method {
        &self.method
    }

    /// Returns the signed request headers.
    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    /// Returns the signed request body.
    pub fn body(&self) -> &Bytes {
        &self.body
    }

    /// Consumes the signed request into relay-ready parts.
    pub fn into_parts(self) -> (Url, Method, HeaderMap, Bytes) {
        (self.url, self.method, self.headers, self.body)
    }
}

/// Signer-facing capability used to seal shaped requests.
#[derive(Debug)]
pub struct SigningCapability {
    _seal: crate::private::Seal,
}

/// Invokes a signer with a temporary signing capability.
pub async fn sign_request(
    signer: &dyn Signer,
    shaped: ShapedRequest,
) -> Result<SignedRequest, SignerError> {
    let mut capability = SigningCapability {
        _seal: crate::private::Seal,
    };
    signer.sign(shaped, &mut capability).await
}

#[cfg(test)]
mod tests {
    use super::*;

    struct UnchangedEnvelope;

    impl GeminiEnvelopeHook for UnchangedEnvelope {
        fn shape_envelope_gemini(
            &self,
            _request: crate::GeminiEnvelopeRequest<'_>,
        ) -> Result<crate::GeminiEnvelopeResult, SignerError> {
            Ok(crate::GeminiEnvelopeResult::default())
        }
    }

    #[test]
    fn envelope_hook_is_optional_shared_by_clones_and_taken_once() {
        let mut builder = ShapedRequestBuilder {
            _seal: crate::private::Seal,
        };
        let mut shaped = builder.shaped_request(
            "https://cloudcode-pa.googleapis.com/v1internal:generateContent"
                .parse()
                .expect("URL"),
            Method::POST,
            HeaderMap::new(),
            Bytes::from_static(b"{}"),
        );
        assert!(shaped.take_gemini_envelope_hook().is_none());
        let hook: Arc<dyn GeminiEnvelopeHook> = Arc::new(UnchangedEnvelope);
        shaped.set_gemini_envelope_hook(Arc::clone(&hook));
        let mut cloned = shaped.clone();
        assert!(Arc::ptr_eq(
            &hook,
            &cloned.take_gemini_envelope_hook().expect("cloned hook")
        ));
        assert!(cloned.take_gemini_envelope_hook().is_none());
        assert!(Arc::ptr_eq(
            &hook,
            &shaped.take_gemini_envelope_hook().expect("original hook")
        ));
        assert!(shaped.take_gemini_envelope_hook().is_none());
    }

    #[test]
    fn shaped_request_accessors_and_mutators_preserve_parts() {
        // Given
        let mut builder = ShapedRequestBuilder {
            _seal: crate::private::Seal,
        };
        let mut headers = HeaderMap::new();
        headers.insert("x-test", "one".parse().expect("header"));
        let mut shaped = builder.shaped_request(
            "https://example.test/v1/messages".parse().expect("url"),
            Method::POST,
            headers,
            Bytes::from_static(b"first"),
        );

        // When
        shaped.set_url("https://example.test/v1/complete".parse().expect("url"));
        shaped.set_method(Method::PUT);
        shaped
            .headers_mut()
            .insert("x-test", "two".parse().expect("header"));
        shaped.set_body(Bytes::from_static(b"second"));

        // Then
        assert_eq!(shaped.url().path(), "/v1/complete");
        assert_eq!(shaped.method(), Method::PUT);
        assert_eq!(shaped.headers()["x-test"], "two");
        assert_eq!(shaped.body(), &Bytes::from_static(b"second"));
    }

    #[test]
    fn signed_request_exposes_and_consumes_signed_parts() {
        // Given
        let mut builder = ShapedRequestBuilder {
            _seal: crate::private::Seal,
        };
        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Bearer token".parse().expect("header"));
        let shaped = builder.shaped_request(
            "https://api.example.test/v1/messages".parse().expect("url"),
            Method::POST,
            headers,
            Bytes::from_static(b"{}"),
        );
        let mut capability = SigningCapability {
            _seal: crate::private::Seal,
        };

        // When
        let signed = SignedRequest::from_shaped(shaped, &mut capability);
        assert_eq!(signed.oauth_token_generation(), None);
        let signed = signed.with_oauth_token_generation(7);
        assert_eq!(signed.oauth_token_generation(), Some(7));
        let cloned = signed.clone();
        assert_eq!(cloned.oauth_token_generation(), Some(7));
        let (url, method, headers, body) = signed.into_parts();

        // Then
        assert_eq!(url.as_str(), "https://api.example.test/v1/messages");
        assert_eq!(method, Method::POST);
        assert_eq!(headers["authorization"], "Bearer token");
        assert_eq!(body, Bytes::from_static(b"{}"));
    }

    #[test]
    fn shaped_and_signed_request_preserve_optional_upstream_id() {
        let mut builder = ShapedRequestBuilder {
            _seal: crate::private::Seal,
        };
        let mut shaped = builder.shaped_request(
            "https://api.example.test/v1/messages".parse().expect("url"),
            Method::POST,
            HeaderMap::new(),
            Bytes::from_static(b"{}"),
        );
        assert_eq!(shaped.upstream_id(), None);
        let id = uuid::Uuid::new_v4();
        shaped.set_upstream_id(id);
        assert_eq!(shaped.upstream_id(), Some(id));

        let mut capability = SigningCapability {
            _seal: crate::private::Seal,
        };
        let signed = SignedRequest::from_shaped(shaped, &mut capability);
        assert_eq!(signed.upstream_id(), Some(id));
    }
}
