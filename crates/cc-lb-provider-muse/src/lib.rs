//! Isolated Muse (Meta Model API) provider adapter implementing [`ProviderAdapter`].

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

/// Default Meta Model API base URL, shared by API-key and subscription upstreams.
pub const DEFAULT_MUSE_BASE_URL: &str = "https://api.meta.ai/";

static AUTH_KINDS: LazyLock<[AuthKindDescriptor; 2]> = LazyLock::new(|| {
    [
        AuthKindDescriptor {
            id: AuthKindId::MUSE_API_KEY,
            display_name: Cow::Borrowed("Muse API Key"),
            auth_mode: AuthMode::ApiKey,
            metric_label: Cow::Borrowed("muse_api_key"),
            default_base_url: Cow::Borrowed(DEFAULT_MUSE_BASE_URL),
            default_control_base_url: None,
            default_preflight_base_url: None,
            requires_vertex_config: false,
        },
        AuthKindDescriptor {
            id: AuthKindId::MUSE_OAUTH,
            display_name: Cow::Borrowed("Muse Code subscription"),
            auth_mode: AuthMode::Oauth,
            metric_label: Cow::Borrowed("muse_oauth"),
            default_base_url: Cow::Borrowed(DEFAULT_MUSE_BASE_URL),
            default_control_base_url: None,
            default_preflight_base_url: None,
            requires_vertex_config: false,
        },
    ]
});

/// Isolated [`ProviderAdapter`] implementation for Muse (Meta Model API).
#[derive(Clone, Copy, Debug, Default)]
pub struct MuseProviderAdapter;

impl ProviderAdapter for MuseProviderAdapter {
    fn provider_id(&self) -> ProviderId {
        ProviderId::MUSE
    }

    fn display_name(&self) -> &str {
        "Muse (Meta)"
    }

    fn wire_provider(&self) -> Option<Provider> {
        Some(Provider::Muse)
    }

    fn auth_kinds(&self) -> &[AuthKindDescriptor] {
        AUTH_KINDS.as_slice()
    }

    /// Formats the OpenAI envelope used by every Muse route except Messages.
    /// Messages routes use [`format_messages_error_body`].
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

/// Formats the Anthropic envelope that Muse uses on `/v1/messages` and
/// `/v1/messages/count_tokens`.
pub fn format_messages_error_body(req: ErrorFormatRequest<'_>) -> Bytes {
    let mut error = json!({
        "type": req.error_type,
        "message": req.message,
    });
    if let Some(limit_kind) = req.limit_kind {
        error["limit_kind"] = json!(limit_kind);
    }
    Bytes::from(json!({"type": "error", "error": error}).to_string())
}

#[cfg(test)]
mod tests {
    use http::StatusCode;
    use serde_json::Value;

    use super::*;

    const LIMIT_REJECTION: ErrorFormatRequest<'static> = ErrorFormatRequest {
        status: StatusCode::TOO_MANY_REQUESTS,
        error_type: "rate_limit_error",
        message: "limit hit",
        limit_kind: Some("requests"),
    };

    #[test]
    fn exposes_api_key_and_subscription_on_the_same_origin() {
        let adapter = MuseProviderAdapter;
        assert_eq!(adapter.provider_id(), ProviderId::MUSE);
        assert_eq!(adapter.wire_provider(), Some(Provider::Muse));

        let [api_key, oauth] = adapter.auth_kinds() else {
            panic!("Muse has exactly two auth kinds");
        };
        assert_eq!(api_key.id, AuthKindId::MUSE_API_KEY);
        assert_eq!(api_key.auth_mode, AuthMode::ApiKey);
        assert_eq!(oauth.id, AuthKindId::MUSE_OAUTH);
        assert_eq!(oauth.auth_mode, AuthMode::Oauth);
        assert_eq!(api_key.default_base_url, DEFAULT_MUSE_BASE_URL);
        assert_eq!(oauth.default_base_url, DEFAULT_MUSE_BASE_URL);
    }

    #[test]
    fn formats_openai_envelope_by_default() {
        let payload: Value =
            serde_json::from_slice(&MuseProviderAdapter.format_error_body(LIMIT_REJECTION))
                .expect("json");
        assert_eq!(
            payload,
            json!({"error": {
                "message": "limit hit",
                "type": "rate_limit_error",
                "code": "rate_limit_error",
                "param": null,
                "limit_kind": "requests",
            }})
        );
    }

    #[test]
    fn formats_anthropic_envelope_for_messages() {
        let payload: Value =
            serde_json::from_slice(&format_messages_error_body(LIMIT_REJECTION)).expect("json");
        assert_eq!(
            payload,
            json!({"type": "error", "error": {
                "type": "rate_limit_error",
                "message": "limit hit",
                "limit_kind": "requests",
            }})
        );
    }
}
