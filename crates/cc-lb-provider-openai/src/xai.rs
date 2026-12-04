use super::*;

static AUTH_KINDS: LazyLock<[AuthKindDescriptor; 2]> = LazyLock::new(|| {
    [
        AuthKindDescriptor {
            id: AuthKindId::XAI_API_KEY,
            display_name: Cow::Borrowed("xAI API Key"),
            auth_mode: AuthMode::ApiKey,
            metric_label: Cow::Borrowed("xai_api_key"),
            default_base_url: Cow::Borrowed("https://api.x.ai/"),
            default_control_base_url: None,
            default_preflight_base_url: None,
            requires_vertex_config: false,
        },
        AuthKindDescriptor {
            id: AuthKindId::XAI_OAUTH,
            display_name: Cow::Borrowed("Grok subscription"),
            auth_mode: AuthMode::Oauth,
            metric_label: Cow::Borrowed("xai_oauth"),
            default_base_url: Cow::Borrowed("https://cli-chat-proxy.grok.com/"),
            default_control_base_url: None,
            default_preflight_base_url: None,
            requires_vertex_config: false,
        },
    ]
});

/// xAI Grok adapter using the OpenAI-compatible proxy error envelope.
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
        OpenaiProviderAdapter.format_error_body(req)
    }
}
