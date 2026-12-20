#![forbid(unsafe_code)]

mod cache;
mod google_iam;
mod minter;
mod registry;

pub use cache::CachedCredentialSource;
pub use google_iam::{
    CLOUD_PLATFORM_SCOPE, GOOGLE_TOKEN_URI, form_urlencoded, generate_iam_access_token,
    parse_google_sts_token_response, parse_google_token_response,
};
pub use minter::{
    AnthropicGrant, CredentialMinter, FailurePolicy, MAX_RESPONSE_BYTES, MintError,
    MintedCredential, OpenaiGrant, RefreshPolicy, TokenEndpoint, TokenRequest, TokenResponse,
    TokenTransport, TransportError,
};
pub use registry::CredentialRegistry;
