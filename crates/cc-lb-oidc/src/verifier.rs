use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;

use crate::jwks::{JwksCache, JwksError};
use crate::jws::{CompactJwt, JwsError, MAX_COMPACT_JWT_BYTES};

pub const DEFAULT_CLOCK_SKEW_LEEWAY_SECS: u64 = 60;

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Audience {
    One(String),
    Many(Vec<String>),
}

impl Audience {
    pub fn matches_any(&self, expected: &[String]) -> bool {
        match self {
            Self::One(actual) => expected.iter().any(|candidate| candidate == actual),
            Self::Many(actual) => actual
                .iter()
                .any(|audience| expected.iter().any(|candidate| candidate == audience)),
        }
    }
}

#[derive(Debug, Clone)]
pub struct OidcVerificationConfig {
    pub issuer: String,
    pub audiences: Vec<String>,
    pub fallback_subject_claim: Option<String>,
    pub clock_skew_leeway_secs: u64,
    pub max_compact_jwt_bytes: usize,
}

impl OidcVerificationConfig {
    pub fn new(issuer: String, audiences: Vec<String>) -> Self {
        Self {
            issuer,
            audiences,
            fallback_subject_claim: None,
            clock_skew_leeway_secs: DEFAULT_CLOCK_SKEW_LEEWAY_SECS,
            max_compact_jwt_bytes: MAX_COMPACT_JWT_BYTES,
        }
    }

    #[must_use]
    pub fn with_fallback_subject_claim(mut self, claim: Option<String>) -> Self {
        self.fallback_subject_claim = claim;
        self
    }
}

#[derive(Debug, Clone)]
pub struct VerifiedOidcClaims {
    pub iss: String,
    pub sub: String,
    pub used_fallback_subject: bool,
    pub exp: u64,
    pub nbf: Option<u64>,
    pub iat: Option<u64>,
    pub email: Option<String>,
    pub email_verified: Option<bool>,
    pub groups: Vec<String>,
    pub audiences: Vec<String>,
    pub raw_claims: serde_json::Value,
}

#[derive(Debug, thiserror::Error)]
pub enum OidcVerificationError {
    #[error("invalid OIDC assertion token")]
    InvalidToken,
    #[error("OIDC JWKS unavailable")]
    JwksUnavailable,
}

#[derive(Deserialize)]
struct RawStandardClaims {
    #[serde(rename = "iss")]
    issuer: String,
    #[serde(rename = "aud")]
    audience: Audience,
    #[serde(default)]
    sub: String,
    exp: u64,
    #[serde(default)]
    nbf: Option<u64>,
    #[serde(default)]
    iat: Option<u64>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    email_verified: Option<serde_json::Value>,
    #[serde(default)]
    groups: Option<Vec<String>>,
}

pub struct OidcVerifier {
    config: OidcVerificationConfig,
    jwks: Arc<JwksCache>,
}

impl OidcVerifier {
    pub fn new(config: OidcVerificationConfig, jwks: Arc<JwksCache>) -> Self {
        Self { config, jwks }
    }

    pub async fn verify(&self, token: &str) -> Result<VerifiedOidcClaims, OidcVerificationError> {
        self.verify_with_clock(token, || {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .map(|d| d.as_secs())
        })
        .await
    }

    pub async fn verify_with_clock(
        &self,
        token: &str,
        mut now_secs_fn: impl FnMut() -> Option<u64>,
    ) -> Result<VerifiedOidcClaims, OidcVerificationError> {
        let jwt = CompactJwt::parse(token, self.config.max_compact_jwt_bytes)
            .map_err(|_| OidcVerificationError::InvalidToken)?;

        // Pre-JWKS claim checks prevent unauthenticated callers with bogus iss/aud/exp
        // or missing subject from triggering outbound JWKS fetches or unknown-kid cache churn.
        let standard: RawStandardClaims = sonic_rs::from_slice(&jwt.claims_bytes)
            .map_err(|_| OidcVerificationError::InvalidToken)?;
        if standard.issuer != self.config.issuer
            || !standard.audience.matches_any(&self.config.audiences)
        {
            return Err(OidcVerificationError::InvalidToken);
        }
        let (resolved_sub, used_fallback_subject, preparsed_raw_claims) =
            if !standard.sub.trim().is_empty() {
                (standard.sub, false, None)
            } else {
                let Some(fallback_claim) = self.config.fallback_subject_claim.as_deref() else {
                    return Err(OidcVerificationError::InvalidToken);
                };
                let raw: serde_json::Value = serde_json::from_slice(&jwt.claims_bytes)
                    .map_err(|_| OidcVerificationError::InvalidToken)?;
                let Some(fallback_val) = raw
                    .get(fallback_claim)
                    .and_then(serde_json::Value::as_str)
                    .filter(|val| !val.trim().is_empty())
                else {
                    return Err(OidcVerificationError::InvalidToken);
                };
                (fallback_val.to_owned(), true, Some(raw))
            };
        let before_jwks_now = now_secs_fn().ok_or(OidcVerificationError::InvalidToken)?;
        if !within_time_window(
            standard.exp,
            standard.nbf,
            before_jwks_now,
            self.config.clock_skew_leeway_secs,
        ) {
            return Err(OidcVerificationError::InvalidToken);
        }

        let key = self
            .jwks
            .get(&jwt.header.key_id)
            .await
            .map_err(|err| match err {
                JwksError::UnknownKid => OidcVerificationError::InvalidToken,
                JwksError::Request(_)
                | JwksError::InvalidDocument
                | JwksError::DiscoveryIssuerMismatch
                | JwksError::RedirectDisallowed
                | JwksError::UnsafeUrl(_)
                | JwksError::RefreshThrottled => OidcVerificationError::JwksUnavailable,
            })?;

        key.verify(jwt.alg, jwt.signing_input, &jwt.signature)
            .map_err(|err| match err {
                JwsError::SignatureMismatch
                | JwsError::KeyAlgorithmMismatch
                | JwsError::UnsupportedAlgorithm
                | JwsError::InvalidKid
                | JwsError::MalformedToken
                | JwsError::TokenTooLarge
                | JwsError::UnsupportedCriticalHeader => OidcVerificationError::InvalidToken,
            })?;

        // Re-check time window after JWKS resolution to prevent TOCTOU expiry.
        let after_jwks_now = now_secs_fn().ok_or(OidcVerificationError::InvalidToken)?;
        if !within_time_window(
            standard.exp,
            standard.nbf,
            after_jwks_now,
            self.config.clock_skew_leeway_secs,
        ) {
            return Err(OidcVerificationError::InvalidToken);
        }

        let raw_claims: serde_json::Value = match preparsed_raw_claims {
            Some(raw) => raw,
            None => serde_json::from_slice(&jwt.claims_bytes)
                .map_err(|_| OidcVerificationError::InvalidToken)?,
        };
        let email_verified = standard.email_verified.as_ref().and_then(|v| v.as_bool());

        Ok(VerifiedOidcClaims {
            iss: standard.issuer,
            sub: resolved_sub,
            used_fallback_subject,
            exp: standard.exp,
            nbf: standard.nbf,
            iat: standard.iat,
            email: standard.email,
            email_verified,
            groups: standard.groups.unwrap_or_default(),
            audiences: match standard.audience {
                Audience::One(audience) => vec![audience],
                Audience::Many(audiences) => audiences,
            },
            raw_claims,
        })
    }
}

pub fn within_time_window(exp: u64, nbf: Option<u64>, now: u64, leeway_secs: u64) -> bool {
    exp >= now.saturating_sub(leeway_secs)
        && nbf.is_none_or(|not_before| not_before <= now.saturating_add(leeway_secs))
}
