//! Provider-agnostic runtime interface for short-lived dynamic bearer credentials.

use std::borrow::Cow;
use std::fmt;

use async_trait::async_trait;
use cc_lb_domain::InferenceScope;
use http::HeaderValue;
use thiserror::Error;

/// A dynamically minted bearer authorization header with forced sensitivity redaction.
#[derive(Clone)]
pub struct MintedBearer {
    id: u64,
    header: HeaderValue,
    expires_at_unix: u64,
    inference_scope: Option<InferenceScope>,
}

impl MintedBearer {
    /// Builds a [`MintedBearer`] from a raw bearer token string, prepending
    /// `"Bearer "` and marking the header value sensitive.
    pub fn from_token(
        id: u64,
        raw_token: &str,
        expires_at_unix: u64,
    ) -> Result<Self, CoarseMintError> {
        let mut header = HeaderValue::from_str(&format!("Bearer {raw_token}"))
            .map_err(|_| CoarseMintError::InvalidToken)?;
        header.set_sensitive(true);
        Ok(Self {
            id,
            header,
            expires_at_unix,
            inference_scope: None,
        })
    }

    /// Builds a [`MintedBearer`] from a pre-formatted header value, forcing
    /// `set_sensitive(true)`.
    pub fn from_header_value(id: u64, mut header: HeaderValue, expires_at_unix: u64) -> Self {
        header.set_sensitive(true);
        Self {
            id,
            header,
            expires_at_unix,
            inference_scope: None,
        }
    }

    /// Attaches a currently valid, explicit scope from this token's own grant.
    #[must_use]
    pub fn with_inference_scope(mut self, scope: InferenceScope) -> Self {
        self.inference_scope = Some(scope);
        self
    }

    /// Tests whether this token's grant excludes the outbound operation.
    pub fn scope_denies(&self, path: &str) -> bool {
        self.inference_scope.is_some_and(|scope| scope.denies(path))
    }

    /// Monotonic token generation identifier assigned by the owning source.
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// Returns a cloned sensitive `Authorization` header value (`Bearer <token>`).
    pub fn header(&self) -> HeaderValue {
        self.header.clone()
    }

    /// Consumes `self` and returns the sensitive `Authorization` header value.
    pub fn into_header(self) -> HeaderValue {
        self.header
    }

    /// Absolute expiration timestamp in Unix seconds.
    pub const fn expires_at_unix(&self) -> u64 {
        self.expires_at_unix
    }
}

impl fmt::Debug for MintedBearer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MintedBearer")
            .field("id", &self.id)
            .field("expires_at_unix", &self.expires_at_unix)
            .field("header", &"[REDACTED]")
            .finish()
    }
}

/// Coarse credential minting failure visible across the signer SPI boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum CoarseMintError {
    /// Transient transport, rate-limit, or temporary upstream failure.
    #[error("transient credential mint failure")]
    Transient,
    /// Invalid grant accompanied by local-vs-provider clock skew.
    #[error("credential mint failed due to clock skew")]
    ClockSkew,
    /// Source is currently in exponential backoff after a recent failure.
    #[error("credential source is in backoff")]
    Backoff,
    /// Upstream rejected the minted token as lacking permissions (HTTP 403).
    #[error("credential mint permission denied")]
    PermissionDenied,
    /// Minted credential or response format is invalid.
    #[error("invalid credential token format")]
    InvalidToken,
    /// Permanent credential failure that requires operator remediation.
    #[error("terminal credential failure: {reason}")]
    Terminal {
        /// Machine-readable terminal failure reason.
        reason: &'static str,
    },
}

impl CoarseMintError {
    /// Returns the stable terminal reason when this error represents a permanent failure.
    pub const fn terminal_reason(self) -> Option<&'static str> {
        match self {
            Self::Terminal { reason } => Some(reason),
            Self::Transient
            | Self::ClockSkew
            | Self::Backoff
            | Self::PermissionDenied
            | Self::InvalidToken => None,
        }
    }
}

/// Process-local source of short-lived dynamic bearer credentials.
#[async_trait]
pub trait DynamicCredentialSource: Send + Sync {
    /// Returns a currently valid bearer token, minting or single-flight waiting if needed.
    async fn credential(&self) -> Result<MintedBearer, CoarseMintError>;

    /// Invalidates the cached token only if its generation matches `token_id`.
    fn invalidate_if_current(&self, token_id: u64) -> bool;

    /// Optional billing/quota project identifier attached to this credential source.
    fn quota_project(&self) -> Option<&str> {
        None
    }

    /// Masks any active or recently rotated bearer token secret inside `text`.
    fn scrub_secrets<'a>(&self, text: &'a str) -> Cow<'a, str> {
        Cow::Borrowed(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minted_bearer_marks_header_sensitive_and_redacts_debug() {
        let token = MintedBearer::from_token(42, "ya29.super-secret-bearer-token", 1_700_003_600)
            .expect("valid bearer");
        assert_eq!(token.id(), 42);
        assert_eq!(token.expires_at_unix(), 1_700_003_600);
        assert!(token.header().is_sensitive());
        assert_eq!(
            token.header().to_str().expect("utf8"),
            "Bearer ya29.super-secret-bearer-token"
        );
        let debug = format!("{token:?}");
        assert!(!debug.contains("ya29.super-secret-bearer-token"));
        assert!(debug.contains("[REDACTED]"));
    }

    #[test]
    fn minted_bearer_from_header_value_forces_sensitive() {
        let raw = HeaderValue::from_static("Bearer another-secret-value");
        assert!(!raw.is_sensitive());
        let wrapped = MintedBearer::from_header_value(7, raw, 1_700_001_000);
        assert!(wrapped.into_header().is_sensitive());
    }
}
