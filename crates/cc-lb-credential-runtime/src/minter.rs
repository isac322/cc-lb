use std::fmt;

use async_trait::async_trait;
use cc_lb_domain::UpstreamKind;
use cc_lb_upstream::CoarseMintError;
use zeroize::Zeroizing;

/// Upper bound on credential-minting and token-exchange HTTP response bodies.
pub const MAX_RESPONSE_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenEndpoint {
    OAuth2Token,
    IamGenerateAccessToken { email: String },
}

#[derive(Clone)]
pub struct TokenRequest {
    pub body: Vec<u8>,
    pub content_type: &'static str,
    pub headers: Vec<(String, String)>,
}

impl fmt::Debug for TokenRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenRequest")
            .field("content_type", &self.content_type)
            .field(
                "headers",
                &self.headers.iter().map(|(k, _)| k).collect::<Vec<_>>(),
            )
            .field("body", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone)]
pub struct TokenResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl fmt::Debug for TokenResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenResponse")
            .field("status", &self.status)
            .field(
                "headers",
                &self.headers.iter().map(|(k, _)| k).collect::<Vec<_>>(),
            )
            .field("body", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportError {
    Timeout,
    Network,
    Redirect,
    InvalidEndpoint,
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Timeout => "token_transport_timeout",
            Self::Network => "token_transport_network",
            Self::Redirect => "token_transport_redirect",
            Self::InvalidEndpoint => "token_transport_invalid_endpoint",
        })
    }
}

impl std::error::Error for TransportError {}

#[async_trait]
pub trait TokenTransport: Send + Sync {
    async fn post(
        &self,
        endpoint: TokenEndpoint,
        request: TokenRequest,
    ) -> Result<TokenResponse, TransportError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailurePolicy {
    /// Static secret credentials latch permanently on invalid_client / two-strike invalid_grant.
    LatchTerminal {
        invalid_grant_reason: &'static str,
        invalid_client_reason: &'static str,
    },
    /// Only explicit configuration failures from the WIF exchange are terminal.
    Wif,
    /// All mint failures back off locally.
    ReplicaLocalBackoffOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefreshPolicy {
    Fixed {
        hard_margin_secs: u64,
        soft_margin_secs: u64,
    },
    Proportional {
        max_hard_secs: u64,
        max_soft_secs: u64,
    },
}

impl RefreshPolicy {
    pub const DEFAULT: Self = Self::Fixed {
        hard_margin_secs: 60,
        soft_margin_secs: 240,
    };

    pub const PROPORTIONAL_DEFAULT: Self = Self::Proportional {
        max_hard_secs: 60,
        max_soft_secs: 240,
    };

    pub fn margins(self, ttl_secs: u64) -> (u64, u64) {
        match self {
            Self::Fixed {
                hard_margin_secs,
                soft_margin_secs,
            } => (hard_margin_secs, soft_margin_secs.max(hard_margin_secs)),
            Self::Proportional {
                max_hard_secs,
                max_soft_secs,
            } => {
                let hard = (ttl_secs / 6).max(10).min(max_hard_secs);
                let soft = (ttl_secs / 3)
                    .max(hard.saturating_mul(2))
                    .min(max_soft_secs);
                (hard, soft)
            }
        }
    }
}

/// Non-secret claims returned with an Anthropic WIF access token.
#[derive(Debug)]
pub struct AnthropicGrant {
    pub scopes: Vec<String>,
    pub workspace_id: Option<String>,
    /// False when parsing discarded any scope or the response omitted its lifetime.
    pub scopes_complete: bool,
}

/// Explicit scope restrictions returned by the OpenAI WIF token exchange.
pub struct OpenaiGrant {
    pub scopes: Vec<String>,
    pub expires_at_unix: u64,
}

#[derive(Clone)]
pub struct MintedCredential {
    pub secret: Zeroizing<String>,
    pub expires_at_unix: u64,
    pub quota_project: Option<String>,
    pub anthropic_grant: Option<std::sync::Arc<AnthropicGrant>>,
    pub openai_grant: Option<std::sync::Arc<OpenaiGrant>>,
}

impl MintedCredential {
    pub(crate) fn routing_scopes(&self) -> Option<(UpstreamKind, &[String], u64)> {
        if let Some(grant) = &self.openai_grant {
            return Some((
                UpstreamKind::OpenaiApiKey,
                &grant.scopes,
                grant.expires_at_unix,
            ));
        }
        let grant = self.anthropic_grant.as_ref()?;
        grant.scopes_complete.then_some((
            UpstreamKind::AnthropicApiKey,
            &grant.scopes,
            self.expires_at_unix,
        ))
    }
}

impl fmt::Debug for MintedCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MintedCredential")
            .field("secret", &"[REDACTED]")
            .field("expires_at_unix", &self.expires_at_unix)
            .field("quota_project", &self.quota_project)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MintError {
    Transport,
    InvalidGrant,
    /// An invalid grant accompanied by a response clock more than 30 seconds
    /// away from the local clock. This is transient and must not count toward
    /// the terminal invalid-grant strike latch.
    InvalidGrantClockSkew,
    InvalidGrantTerminal,
    InvalidClient,
    UnauthorizedClient,
    UnsupportedGrantType,
    InvalidScope,
    Unauthorized,
    PermissionDenied,
    ResponseTooLarge,
    MalformedResponse,
    InvalidTokenType,
    InvalidAccessToken,
    InvalidExpiry,
    IamUnauthorized,
    Backoff,
}

impl MintError {
    pub const fn terminal_reason_with(self, policy: FailurePolicy) -> Option<&'static str> {
        match policy {
            FailurePolicy::LatchTerminal {
                invalid_grant_reason,
                invalid_client_reason,
            } => match self {
                Self::InvalidGrantTerminal => Some(invalid_grant_reason),
                Self::InvalidClient
                | Self::UnauthorizedClient
                | Self::InvalidScope
                | Self::Unauthorized => Some(invalid_client_reason),
                _ => None,
            },
            FailurePolicy::Wif => match self {
                Self::UnauthorizedClient | Self::UnsupportedGrantType | Self::InvalidScope => {
                    Some("wif_reconfiguration_required")
                }
                _ => None,
            },
            FailurePolicy::ReplicaLocalBackoffOnly => None,
        }
    }

    pub const fn outcome_with(self, policy: FailurePolicy) -> &'static str {
        if self.terminal_reason_with(policy).is_some() {
            "terminal"
        } else {
            "transient"
        }
    }

    pub const fn to_coarse(self, policy: FailurePolicy) -> CoarseMintError {
        if let Some(reason) = self.terminal_reason_with(policy) {
            return CoarseMintError::Terminal { reason };
        }
        match self {
            Self::InvalidGrantClockSkew => CoarseMintError::ClockSkew,
            Self::Backoff => CoarseMintError::Backoff,
            Self::PermissionDenied => CoarseMintError::PermissionDenied,
            Self::InvalidTokenType | Self::InvalidAccessToken => CoarseMintError::InvalidToken,
            Self::Transport
            | Self::InvalidGrant
            | Self::InvalidGrantTerminal
            | Self::InvalidClient
            | Self::UnauthorizedClient
            | Self::UnsupportedGrantType
            | Self::InvalidScope
            | Self::Unauthorized
            | Self::ResponseTooLarge
            | Self::MalformedResponse
            | Self::InvalidExpiry
            | Self::IamUnauthorized => CoarseMintError::Transient,
        }
    }
}

impl fmt::Display for MintError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Transport => "token_transport_failure",
            Self::InvalidGrant => "token_invalid_grant",
            Self::InvalidGrantClockSkew => "token_invalid_grant_clock_skew",
            Self::InvalidGrantTerminal => "token_invalid_grant_terminal",
            Self::InvalidClient => "token_invalid_client",
            Self::UnauthorizedClient => "token_unauthorized_client",
            Self::UnsupportedGrantType => "token_unsupported_grant_type",
            Self::InvalidScope => "token_invalid_scope",
            Self::Unauthorized => "token_unauthorized",
            Self::PermissionDenied => "token_permission_denied",
            Self::ResponseTooLarge => "token_response_too_large",
            Self::MalformedResponse => "token_malformed_response",
            Self::InvalidTokenType => "token_invalid_type",
            Self::InvalidAccessToken => "token_invalid_access_token",
            Self::InvalidExpiry => "token_invalid_expiry",
            Self::IamUnauthorized => "iam_unauthorized",
            Self::Backoff => "token_backoff",
        })
    }
}

impl std::error::Error for MintError {}

#[async_trait]
pub trait CredentialMinter: Send + Sync + fmt::Debug {
    async fn mint(&self) -> Result<MintedCredential, MintError>;
    /// Publishes authoritative scope evidence for the cached bearer. Empty means
    /// unknown. Called under the cache lock; implementations must not block on I/O.
    fn cached_scopes_changed(&self, _scopes: &[String], _expires_at_unix: u64) {}
    fn metric_provider(&self) -> &'static str;
    fn metric_auth_kind(&self) -> &'static str;
    fn legacy_vertex_credential_type(&self) -> Option<&'static str> {
        None
    }
    fn quota_project(&self) -> Option<&str> {
        None
    }
    fn failure_policy(&self) -> FailurePolicy;
    fn refresh_policy(&self) -> RefreshPolicy {
        RefreshPolicy::DEFAULT
    }
}
