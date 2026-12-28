use bytes::Bytes;
use cc_lb_domain::{CacheBreakpoint, CachePricingSummary, OpenaiOauthCompatPolicy, Provider};
use cc_lb_routing::RoutingContext;
use cc_lb_upstream::DialectShapeContext;
use http::{HeaderMap, Method};

/// Provider selected by a provider-prefixed proxy route.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProviderScope(pub Provider);
/// Marker for the native Codex backend API surface.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CodexBackendSurface;

/// Parsed downstream request data passed into plugins.
#[derive(Clone, Debug)]
pub struct RequestContext {
    /// Stable request identifier used for logs, audit rows, and upstream traceability.
    pub request_id: String,
    /// Session / thread identifier that stays constant across multiple requests
    /// belonging to the same conversation. Populated at request parse time
    /// from `x-claude-code-session-id` and friends. `None` for stateless
    /// requests that do not carry a session header.
    ///
    pub thread_id: Option<String>,
    /// Raw service tier requested in the downstream request body.
    pub requested_service_tier: Option<String>,
    /// Downstream request headers after hop-by-hop stripping.
    pub downstream_headers: HeaderMap,
    /// Downstream HTTP method.
    pub method: Method,
    /// Provider selected by a prefixed proxy route, if any.
    pub provider_scope: Option<Provider>,
    /// Whether this request arrived through the native Codex backend alias.
    pub codex_backend: bool,
    /// Downstream request path, such as `/v1/messages`.
    pub path: String,
    /// Raw downstream query string without the leading `?`.
    pub query: Option<String>,
    /// Buffered request body bytes, required by SigV4 and other signing schemes.
    pub body_bytes: Bytes,
    /// Effective per-principal OpenAI subscription compatibility policy.
    pub openai_oauth_compat: Option<OpenaiOauthCompatPolicy>,
    /// Body-derived features that require an API-key upstream when available.
    pub compat_api_key_only_features: Vec<crate::openai_compat::request::ApiKeyOnlyFeature>,
    /// Cache breakpoints extracted from the request for prompt cache optimization.
    pub cache_breakpoints: Vec<CacheBreakpoint>,
    /// Canonical model identifier resolved from the request.
    pub canonical_model_id: String,
    /// Pricing summary for the canonical model, loaded by the host from the
    /// in-memory price catalog before router plugins run.
    pub cache_pricing: CachePricingSummary,
}

impl RequestContext {
    /// Starts a construction flow that remains source-compatible as fields are added.
    pub fn builder() -> ParsedRequestBuilder {
        ParsedRequestBuilder::new()
    }

    /// Projects the request data required by dialect shaping and signing.
    pub fn dialect_shape_context(&self) -> DialectShapeContext {
        DialectShapeContext {
            request_id: self.request_id.clone(),
            downstream_headers: self.downstream_headers.clone(),
            method: self.method.clone(),
            path: self.path.clone(),
            query: self.query.clone(),
            body_bytes: self.body_bytes.clone(),
        }
    }

    /// Projects the request data available to routing filters and routers.
    pub fn routing_context(&self, now_unix_millis: u64) -> RoutingContext {
        RoutingContext {
            now_unix_millis,
            request_id: self.request_id.clone(),
            thread_id: self.thread_id.clone(),
            requested_service_tier: self.requested_service_tier.clone(),
            downstream_headers: self.downstream_headers.clone(),
            method: self.method.clone(),
            path: self.path.clone(),
            query: self.query.clone(),
            body_bytes: self.body_bytes.clone(),
            canonical_model_id: self.canonical_model_id.clone(),
            cache_pricing: self.cache_pricing.clone(),
        }
    }
}

/// Forward-compatible constructor for the engine's parsed downstream request.
pub struct ParsedRequestBuilder {
    request_id: String,
    thread_id: Option<String>,
    requested_service_tier: Option<String>,
    downstream_headers: HeaderMap,
    method: Method,
    provider_scope: Option<Provider>,
    codex_backend: bool,
    path: String,
    query: Option<String>,
    body_bytes: Bytes,
    openai_oauth_compat: Option<OpenaiOauthCompatPolicy>,
    compat_api_key_only_features: Vec<crate::openai_compat::request::ApiKeyOnlyFeature>,
    cache_breakpoints: Vec<CacheBreakpoint>,
    canonical_model_id: String,
    cache_pricing: CachePricingSummary,
}

impl ParsedRequestBuilder {
    /// Creates an empty builder whose defaults preserve the parsed-request empty state.
    pub fn new() -> Self {
        Self {
            request_id: String::new(),
            thread_id: None,
            requested_service_tier: None,
            downstream_headers: HeaderMap::new(),
            method: Method::GET,
            provider_scope: None,
            codex_backend: false,
            path: String::new(),
            query: None,
            body_bytes: Bytes::new(),
            openai_oauth_compat: None,
            compat_api_key_only_features: Vec::new(),
            cache_breakpoints: Vec::new(),
            canonical_model_id: String::new(),
            cache_pricing: CachePricingSummary::default(),
        }
    }

    /// Sets the stable request identifier.
    pub fn request_id(mut self, request_id: String) -> Self {
        self.request_id = request_id;
        self
    }

    /// Sets the optional conversation identifier.
    pub fn thread_id(mut self, thread_id: Option<String>) -> Self {
        self.thread_id = thread_id;
        self
    }

    /// Sets the raw service tier requested in the downstream body.
    pub fn requested_service_tier(mut self, requested_service_tier: Option<String>) -> Self {
        self.requested_service_tier = requested_service_tier;
        self
    }

    /// Sets the stripped downstream headers.
    pub fn downstream_headers(mut self, downstream_headers: HeaderMap) -> Self {
        self.downstream_headers = downstream_headers;
        self
    }

    /// Sets the downstream HTTP method.
    pub fn method(mut self, method: Method) -> Self {
        self.method = method;
        self
    }
    /// Sets the provider selected by a prefixed proxy route.
    pub fn provider_scope(mut self, provider_scope: Option<Provider>) -> Self {
        self.provider_scope = provider_scope;
        self
    }
    /// Sets whether this request arrived through the native Codex backend alias.
    pub fn codex_backend(mut self, codex_backend: bool) -> Self {
        self.codex_backend = codex_backend;
        self
    }

    /// Sets the downstream request path.
    pub fn path(mut self, path: String) -> Self {
        self.path = path;
        self
    }

    /// Sets the raw query string.
    pub fn query(mut self, query: Option<String>) -> Self {
        self.query = query;
        self
    }

    /// Sets the buffered request body.
    pub fn body_bytes(mut self, body_bytes: Bytes) -> Self {
        self.body_bytes = body_bytes;
        self
    }
    pub fn openai_oauth_compat(mut self, policy: Option<OpenaiOauthCompatPolicy>) -> Self {
        self.openai_oauth_compat = policy;
        self
    }
    pub fn compat_api_key_only_features(
        mut self,
        features: Vec<crate::openai_compat::request::ApiKeyOnlyFeature>,
    ) -> Self {
        self.compat_api_key_only_features = features;
        self
    }

    /// Sets prompt-cache breakpoints.
    pub fn cache_breakpoints(mut self, cache_breakpoints: Vec<CacheBreakpoint>) -> Self {
        self.cache_breakpoints = cache_breakpoints;
        self
    }

    /// Sets the canonical model identifier.
    pub fn canonical_model_id(mut self, canonical_model_id: String) -> Self {
        self.canonical_model_id = canonical_model_id;
        self
    }

    /// Sets the model pricing summary.
    pub fn cache_pricing(mut self, cache_pricing: CachePricingSummary) -> Self {
        self.cache_pricing = cache_pricing;
        self
    }

    /// Builds the parsed request context.
    pub fn build(self) -> RequestContext {
        RequestContext {
            request_id: self.request_id,
            thread_id: self.thread_id,
            requested_service_tier: self.requested_service_tier,
            downstream_headers: self.downstream_headers,
            method: self.method,
            provider_scope: self.provider_scope,
            path: self.path,
            codex_backend: self.codex_backend,
            query: self.query,
            body_bytes: self.body_bytes,
            openai_oauth_compat: self.openai_oauth_compat,
            compat_api_key_only_features: self.compat_api_key_only_features,
            cache_breakpoints: self.cache_breakpoints,
            canonical_model_id: self.canonical_model_id,
            cache_pricing: self.cache_pricing,
        }
    }
}

impl Default for ParsedRequestBuilder {
    fn default() -> Self {
        Self::new()
    }
}
