#![forbid(unsafe_code)]

mod composable;
pub mod providers;
mod subscriptions;

pub use cc_lb_vertex_rewrite::{VertexRouteError, rewrite_live_setup_model, vertex_live_target};
pub use composable::{
    AuthMaterial, ComposableSigner, ProviderHeaderPolicy, RequestRewriter, ResolvedCredential,
    strip_provider_credential_headers,
};
pub use providers::anthropic::{
    AnthropicHeaderPolicy, AnthropicKeySigner, AnthropicKeySignerFactory,
};
pub use providers::vertex::{VertexCredentialSource, VertexHeaderPolicy, VertexSigner};
pub use providers::{ProviderKeyKind, ProviderKeySigner, ProviderKeySignerFactory};
pub use subscriptions::{
    GeminiSubscriptionSigner, OpenaiSubscriptionSigner, XAI_GROK_CLIENT_VERSION,
    XaiSubscriptionSigner,
};

#[cfg(test)]
mod signer_tests;
