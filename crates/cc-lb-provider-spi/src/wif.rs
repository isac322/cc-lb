use std::borrow::Cow;

use crate::AuthKindId;

/// Provider-owned Workload Identity Federation (WIF) capability metadata for one [`AuthKindId`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderWifDescriptor {
    /// Upstream authentication kind supporting WIF (`anthropic_api_key`, `openai_api_key`, etc.).
    pub auth_kind_id: AuthKindId,
    /// Stage 2 exchange kinds accepted by this provider (`anthropic_rfc7523`, `openai_rfc8693`, ...).
    pub exchange_kinds: &'static [&'static str],
    /// Hardcoded HTTPS Stage 2 token exchange endpoint for this provider/kind, when fixed.
    pub token_endpoint: Option<&'static str>,
    /// Default Stage 1 OIDC audience hint / expectation (when provider specifies one).
    pub default_audience: Option<&'static str>,
    /// Whether this `(auth_kind, wif)` combination is eligible for Gemini/OpenAI Live WebSocket routing.
    pub supports_live_websocket: bool,
    /// Default upstream inference hostnames permitted when forwarding minted WIF Bearer tokens.
    pub default_upstream_hosts: &'static [&'static str],
    /// Optional label shown in Admin API catalogs and diagnostics.
    pub summary: Cow<'static, str>,
}
