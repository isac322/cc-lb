//! Isolated xAI (Grok) provider adapter implementing [`ProviderAdapter`].

#![deny(unsafe_code)]
#![warn(missing_docs)]

use std::borrow::Cow;
use std::sync::LazyLock;

use bytes::Bytes;
use cc_lb_domain::Provider;
use cc_lb_provider_spi::{
    AuthKindDescriptor, AuthKindId, AuthMode, ErrorFormatRequest, ProviderAdapter, ProviderId,
};
use serde_json::json;

pub mod error;

/// Default xAI public API base URL.
pub const DEFAULT_XAI_BASE_URL: &str = "https://api.x.ai/";
/// Default xAI Grok CLI subscription proxy base URL.
pub const DEFAULT_XAI_GROK_CLI_BASE_URL: &str = "https://cli-chat-proxy.grok.com/";

static AUTH_KINDS: LazyLock<[AuthKindDescriptor; 2]> = LazyLock::new(|| {
    [
        AuthKindDescriptor {
            id: AuthKindId::XAI_API_KEY,
            display_name: Cow::Borrowed("xAI API Key"),
            auth_mode: AuthMode::ApiKey,
            metric_label: Cow::Borrowed("xai_api_key"),
            default_base_url: Cow::Borrowed(DEFAULT_XAI_BASE_URL),
            default_control_base_url: None,
            default_preflight_base_url: None,
            requires_vertex_config: false,
        },
        AuthKindDescriptor {
            id: AuthKindId::XAI_OAUTH,
            display_name: Cow::Borrowed("Grok subscription"),
            auth_mode: AuthMode::Oauth,
            metric_label: Cow::Borrowed("xai_oauth"),
            default_base_url: Cow::Borrowed(DEFAULT_XAI_GROK_CLI_BASE_URL),
            default_control_base_url: None,
            default_preflight_base_url: None,
            requires_vertex_config: false,
        },
    ]
});

/// Isolated [`ProviderAdapter`] implementation for xAI (Grok).
#[derive(Clone, Copy, Debug, Default)]
pub struct XaiProviderAdapter;

impl ProviderAdapter for XaiProviderAdapter {
    fn provider_id(&self) -> ProviderId {
        ProviderId::XAI
    }

    fn display_name(&self) -> &str {
        "xAI (Grok)"
    }

    fn wire_provider(&self) -> Option<Provider> {
        Some(Provider::Xai)
    }

    fn auth_kinds(&self) -> &[AuthKindDescriptor] {
        AUTH_KINDS.as_slice()
    }

    fn format_error_body(&self, req: ErrorFormatRequest<'_>) -> Bytes {
        let mut error = json!({
            "message": req.message,
            "type": req.error_type,
            "code": req.error_type,
            "param": null,
        });
        if let Some(limit_kind) = req.limit_kind {
            error["limit_kind"] = json!(limit_kind);
        }
        Bytes::from(json!({"error": error}).to_string())
    }
}

#[cfg(test)]
mod tests {
    use http::StatusCode;
    use serde_json::Value;

    use super::*;

    #[test]
    fn exposes_xai_api_key_and_grok_subscription_defaults() {
        let adapter = XaiProviderAdapter;
        assert_eq!(adapter.provider_id(), ProviderId::XAI);
        assert_eq!(adapter.wire_provider(), Some(Provider::Xai));
        let api_key = &adapter.auth_kinds()[0];
        let oauth = &adapter.auth_kinds()[1];
        assert_eq!(api_key.id, AuthKindId::XAI_API_KEY);
        assert_eq!(api_key.default_base_url, DEFAULT_XAI_BASE_URL);
        assert_eq!(oauth.id, AuthKindId::XAI_OAUTH);
        assert_eq!(oauth.default_base_url, DEFAULT_XAI_GROK_CLI_BASE_URL);
    }

    #[test]
    fn formats_openai_compatible_proxy_error_envelope() {
        let adapter = XaiProviderAdapter;
        let payload: Value =
            serde_json::from_slice(&adapter.format_error_body(ErrorFormatRequest {
                status: StatusCode::TOO_MANY_REQUESTS,
                error_type: "rate_limit_exceeded",
                message: "limit hit",
                limit_kind: Some("requests"),
            }))
            .expect("json");
        assert_eq!(payload["error"]["message"], "limit hit");
        assert_eq!(payload["error"]["type"], "rate_limit_exceeded");
        assert_eq!(payload["error"]["code"], "rate_limit_exceeded");
        assert!(payload["error"]["param"].is_null());
        assert_eq!(payload["error"]["limit_kind"], "requests");
    }
}
