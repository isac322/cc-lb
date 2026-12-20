//! Pure, I/O-free two-stage Workload Identity Federation (WIF) protocol logic.
//!
//! Stage 1 acquires a short-lived workload identity proof ([`SubjectToken`]) via an injected
//! [`SubjectTokenProvider`]. Stage 2 verifies audience bindings (confused-deputy defense) and
//! exchanges the proof with hardcoded provider HTTPS endpoints via [`Stage2Transport`].

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::fmt;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use base64::Engine as _;
pub use cc_lb_credential_runtime::MintedCredential;
use cc_lb_credential_runtime::{
    AnthropicGrant, CLOUD_PLATFORM_SCOPE, CredentialMinter, FailurePolicy, MAX_RESPONSE_BYTES,
    MintError, OpenaiGrant, RefreshPolicy, TokenEndpoint, TokenRequest, TokenResponse,
    TokenTransport, TransportError, generate_iam_access_token, parse_google_sts_token_response,
};
use cc_lb_domain::{
    OpenaiSubjectTokenType, UpstreamKind, WifConfig, WifExchangeConfig, WifSubjectSource,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use thiserror::Error;
use url::Url;
use zeroize::Zeroizing;

/// Upper bound on Stage 1 / Stage 2 WIF token payloads accepted in memory (64 KiB).
pub const MAX_WIF_TOKEN_BYTES: usize = MAX_RESPONSE_BYTES;

/// Hardcoded Anthropic RFC 7523 token endpoint.
pub const ANTHROPIC_WIF_TOKEN_ENDPOINT: &str = "https://api.anthropic.com/v1/oauth/token";
/// Hardcoded OpenAI RFC 8693 token endpoint.
pub const OPENAI_WIF_TOKEN_ENDPOINT: &str = "https://auth.openai.com/oauth/token";
/// Hardcoded Google Cloud STS RFC 8693 token endpoint.
pub const GOOGLE_STS_TOKEN_ENDPOINT: &str = "https://sts.googleapis.com/v1/token";

const GRANT_TYPE_JWT_BEARER: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";
const GRANT_TYPE_TOKEN_EXCHANGE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
const TOKEN_TYPE_ACCESS_TOKEN: &str = "urn:ietf:params:oauth:token-type:access_token";
const TOKEN_TYPE_JWT: &str = "urn:ietf:params:oauth:token-type:jwt";
const TOKEN_TYPE_AWS4_REQUEST: &str = "urn:ietf:params:aws:token-type:aws4_request";

/// Clock function returning current Unix seconds.
pub type UnixClockFn = Arc<dyn Fn() -> u64 + Send + Sync>;

fn system_unix_clock() -> UnixClockFn {
    Arc::new(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    })
}

/// Classification of the Stage 1 credential yielded by a [`SubjectTokenProvider`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SubjectTokenKind {
    /// Compact OIDC / SPIFFE / ServiceAccount JWT (`header.payload.signature`).
    Jwt,
    /// Pre-signed AWS STS `GetCallerIdentity` URL/headers JSON envelope for Google STS AWS federation.
    AwsSigV4Json,
    /// Direct GCP access token from metadata `/token` (bypasses Stage 2 exchange).
    GcpAccessToken,
}

/// Short-lived identity proof returned by a Stage 1 [`SubjectTokenProvider`].
#[derive(Clone)]
pub struct SubjectToken {
    /// Raw assertion string, zeroized on drop.
    pub token: Zeroizing<String>,
    /// Structural kind of [`Self::token`].
    pub kind: SubjectTokenKind,
    /// Optional expiration Unix timestamp supplied by the Stage 1 source.
    pub expires_at_unix_secs: Option<u64>,
}

impl fmt::Debug for SubjectToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubjectToken")
            .field("token", &"[REDACTED]")
            .field("kind", &self.kind)
            .field("expires_at_unix_secs", &self.expires_at_unix_secs)
            .finish()
    }
}

/// Error produced during Stage 1 acquisition or Stage 2 exchange.
#[derive(Debug, Error)]
pub enum WifError {
    /// Stage 1 runtime source failed to supply a valid subject token.
    #[error("stage 1 subject token acquisition failed: {0}")]
    Stage1(String),
    /// Confused-deputy audience verification rejected the subject token before Stage 2 dispatch.
    #[error("subject token audience mismatch: {0}")]
    AudienceMismatch(String),
    /// Subject token shape was incompatible with the configured Stage 2 exchange.
    #[error("invalid subject token: {0}")]
    InvalidSubjectToken(String),
    /// Stage 2 HTTP transport failed.
    #[error("stage 2 transport failed: {0}")]
    Transport(#[from] TransportError),
    /// Stage 2 endpoint rejected the exchange request or returned an invalid payload.
    #[error("stage 2 token exchange failed ({0})")]
    Stage2(MintError),
    /// Google IAM impersonation failed after exchanging the federated subject.
    #[error("stage 2 IAM impersonation failed ({0})")]
    Iam(#[from] MintError),
    /// Invalid provider / WIF configuration prevented minting.
    #[error("invalid WIF configuration: {0}")]
    Config(String),
}

impl WifError {
    /// Returns the reason to stop minting until the WIF configuration is rechecked.
    pub const fn terminal_reason(&self) -> Option<&'static str> {
        self.to_mint_error()
            .terminal_reason_with(FailurePolicy::Wif)
    }

    /// Converts a WIF failure to the credential runtime's error type.
    pub const fn to_mint_error(&self) -> MintError {
        match self {
            Self::Stage2(mint) => *mint,
            // OAuth codes from the IAM API are not rejections of the WIF exchange.
            Self::Iam(
                MintError::UnauthorizedClient
                | MintError::UnsupportedGrantType
                | MintError::InvalidScope,
            ) => MintError::Transport,
            Self::Iam(mint) => *mint,
            Self::Transport(
                TransportError::Timeout
                | TransportError::Network
                | TransportError::Redirect
                | TransportError::InvalidEndpoint,
            )
            | Self::Stage1(_)
            | Self::AudienceMismatch(_)
            | Self::InvalidSubjectToken(_)
            | Self::Config(_) => MintError::Transport,
        }
    }
}

/// Stage 1 runtime adapter trait (implemented in `cc-lb-wif-runtime`).
#[async_trait]
pub trait SubjectTokenProvider: Send + Sync + fmt::Debug {
    /// Acquires a fresh Stage 1 workload proof (`SubjectToken`).
    async fn fetch_subject_token(&self) -> Result<SubjectToken, WifError>;
}

/// Stage 2 HTTPS request payload sent to provider token endpoints.
#[derive(Clone)]
pub struct Stage2Request {
    /// Validated HTTPS destination URL (fixed provider constant).
    pub url: Url,
    /// Content-Type header (`application/json` or `application/x-www-form-urlencoded`).
    pub content_type: &'static str,
    /// Additional outbound headers (e.g., `authorization` for IAM impersonation).
    pub headers: Vec<(String, String)>,
    /// Encoded request body bytes.
    pub body: Vec<u8>,
}

impl fmt::Debug for Stage2Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stage2Request")
            .field("url", &self.url.as_str())
            .field("content_type", &self.content_type)
            .field("body", &"[REDACTED]")
            .finish()
    }
}

/// Stage 2 HTTPS response capped at [`MAX_WIF_TOKEN_BYTES`].
#[derive(Clone)]
pub struct Stage2Response {
    /// HTTP status code returned by the Stage 2 endpoint.
    pub status: u16,
    /// Response headers (`date`, etc.).
    pub headers: Vec<(String, String)>,
    /// Redacted body bytes capped at 64 KiB.
    pub body: Vec<u8>,
}

impl fmt::Debug for Stage2Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stage2Response")
            .field("status", &self.status)
            .field("body", &"[REDACTED]")
            .finish()
    }
}

/// Stage 2 hardened HTTPS transport trait (no redirects, 64 KiB body cap, timeouts).
#[async_trait]
pub trait Stage2Transport: Send + Sync + fmt::Debug {
    /// Dispatches a POST request to a validated HTTPS token endpoint.
    async fn post(&self, request: Stage2Request) -> Result<Stage2Response, TransportError>;
}

/// Non-secret standard OIDC / cloud claims extracted from an unverified Stage 1 JWT payload.
///
/// Used purely for operator preflight inspection and setup guidance; NEVER forwards or exposes the raw JWT.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnverifiedJwtClaims {
    /// Token issuer (`iss` claim).
    pub iss: Option<String>,
    /// Token subject (`sub` claim).
    pub sub: Option<String>,
    /// Normalized `aud` claim entries.
    #[serde(default)]
    pub aud: Vec<String>,
    /// Expiration timestamp (`exp` Unix seconds).
    pub exp: Option<i64>,
    /// Issued-at timestamp (`iat` Unix seconds).
    pub iat: Option<i64>,
    /// Optional email claim (`email`).
    pub email: Option<String>,
    /// Authorized party (`azp`).
    pub azp: Option<String>,
    /// Azure v1 application ID (`appid`).
    pub appid: Option<String>,
    /// Azure managed identity object ID (`oid`).
    pub oid: Option<String>,
    /// GCP metadata compute engine project ID (`google.compute_engine.project_id`).
    pub google_project_id: Option<String>,
    /// Kubernetes ServiceAccount namespace claim (`kubernetes.io.namespace`).
    pub k8s_namespace: Option<String>,
    /// Kubernetes ServiceAccount name claim (`kubernetes.io.serviceaccount.name`).
    pub k8s_service_account: Option<String>,
}

fn parse_unverified_jwt_payload(jwt: &str) -> Result<serde_json::Value, WifError> {
    let trimmed = jwt.trim();
    let mut parts = trimmed.split('.');
    let _header = parts
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| WifError::InvalidSubjectToken("missing JWT header segment".to_owned()))?;
    let payload_b64 = parts
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| WifError::InvalidSubjectToken("missing JWT payload segment".to_owned()))?;
    let _sig = parts
        .next()
        .ok_or_else(|| WifError::InvalidSubjectToken("missing JWT signature segment".to_owned()))?;
    if parts.next().is_some() {
        return Err(WifError::InvalidSubjectToken(
            "JWT contains more than 3 segments".to_owned(),
        ));
    }

    let payload_bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload_b64)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(payload_b64))
        .map_err(|_| WifError::InvalidSubjectToken("invalid base64url JWT payload".to_owned()))?;
    if payload_bytes.len() > MAX_WIF_TOKEN_BYTES {
        return Err(WifError::InvalidSubjectToken(
            "JWT payload exceeds safety limit".to_owned(),
        ));
    }

    serde_json::from_slice(&payload_bytes)
        .map_err(|_| WifError::InvalidSubjectToken("JWT payload is not valid JSON".to_owned()))
}

/// Decodes non-secret standard claims from a compact JWT payload without verifying signatures.
pub fn decode_unverified_jwt_claims(jwt: &str) -> Result<UnverifiedJwtClaims, WifError> {
    let claims = parse_unverified_jwt_payload(jwt)?;
    let str_claim = |key: &str| {
        claims
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    let aud = match claims.get("aud") {
        Some(serde_json::Value::String(s)) => vec![s.clone()],
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    };
    let google_project_id = claims
        .pointer("/google/compute_engine/project_id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    let k8s_namespace = claims
        .get("kubernetes.io")
        .and_then(|v| v.get("namespace"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    let k8s_service_account = claims
        .get("kubernetes.io")
        .and_then(|v| v.get("serviceaccount"))
        .and_then(|v| v.get("name"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);

    Ok(UnverifiedJwtClaims {
        iss: str_claim("iss"),
        sub: str_claim("sub"),
        aud,
        exp: claims.get("exp").and_then(serde_json::Value::as_i64),
        iat: claims.get("iat").and_then(serde_json::Value::as_i64),
        email: str_claim("email"),
        azp: str_claim("azp"),
        appid: str_claim("appid"),
        oid: str_claim("oid"),
        google_project_id,
        k8s_namespace,
        k8s_service_account,
    })
}

/// Decodes the unverified JWT payload segment and checks `aud` against `expected_aud`.
///
/// This is a pre-flight confused-deputy defense ensuring a token minted for another audience
/// (e.g., internal service or another provider) is never forwarded to a provider token endpoint.
pub fn verify_jwt_audience(jwt: &str, expected_aud: &str) -> Result<(), WifError> {
    if expected_aud.trim().is_empty() || expected_aud.contains('*') {
        return Err(WifError::AudienceMismatch(
            "expected audience must be explicit and non-wildcard".to_owned(),
        ));
    }
    let claims = parse_unverified_jwt_payload(jwt)?;
    let aud = claims.get("aud").ok_or_else(|| {
        WifError::AudienceMismatch("subject JWT contains no `aud` claim".to_owned())
    })?;

    let matches = match aud {
        serde_json::Value::String(s) => audience_equals(s, expected_aud),
        serde_json::Value::Array(items) => items
            .iter()
            .filter_map(serde_json::Value::as_str)
            .any(|s| audience_equals(s, expected_aud)),
        _ => false,
    };

    if !matches {
        return Err(WifError::AudienceMismatch(format!(
            "subject JWT `aud` claim does not contain expected `{expected_aud}`"
        )));
    }
    Ok(())
}

fn strip_iam_prefix(s: &str) -> Option<&str> {
    s.strip_prefix("https://iam.googleapis.com/")
        .or_else(|| s.strip_prefix("//iam.googleapis.com/"))
}

fn audience_equals(actual: &str, expected: &str) -> bool {
    if actual == expected {
        return true;
    }
    matches!(
        (strip_iam_prefix(actual), strip_iam_prefix(expected)),
        (Some(a), Some(b)) if a == b
    )
}

#[derive(Deserialize)]
struct OAuthTokenResponseBody {
    access_token: String,
    #[serde(default)]
    token_type: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
    #[serde(default)]
    expires_at: serde_json::Value,
    #[serde(default)]
    scope: serde_json::Value,
    #[serde(default)]
    workspace_id: serde_json::Value,
}

#[derive(Clone, Copy)]
enum GrantProvider {
    Anthropic,
    Openai,
}

fn parse_standard_oauth_exchange_response(
    response: Stage2Response,
    now: u64,
    provider: GrantProvider,
    assertion: &str,
) -> Result<MintedCredential, WifError> {
    if response.body.len() > MAX_WIF_TOKEN_BYTES {
        return Err(WifError::Stage2(MintError::ResponseTooLarge));
    }
    if matches!(response.status, 400 | 401 | 403) {
        let error = serde_json::from_slice::<serde_json::Value>(&response.body);
        let code = error
            .as_ref()
            .ok()
            .and_then(|value| value.get("error"))
            .and_then(serde_json::Value::as_str);
        let mapped = match code {
            Some("invalid_grant") => MintError::InvalidGrant,
            Some("invalid_client") => MintError::InvalidClient,
            Some("unauthorized_client") => MintError::UnauthorizedClient,
            Some("unsupported_grant_type") => MintError::UnsupportedGrantType,
            Some("invalid_scope") => MintError::InvalidScope,
            _ => match response.status {
                401 => MintError::Unauthorized,
                403 => MintError::PermissionDenied,
                _ => MintError::Transport,
            },
        };
        return Err(WifError::Stage2(mapped));
    }
    if !(200..300).contains(&response.status) {
        return Err(WifError::Stage2(MintError::Transport));
    }

    let parsed: OAuthTokenResponseBody = serde_json::from_slice(&response.body)
        .map_err(|_| WifError::Stage2(MintError::MalformedResponse))?;
    if let Some(token_type) = parsed.token_type.as_deref()
        && !token_type.eq_ignore_ascii_case("bearer")
    {
        return Err(WifError::Stage2(MintError::InvalidTokenType));
    }
    if parsed.access_token.is_empty()
        || http::HeaderValue::from_str(&format!("Bearer {}", parsed.access_token)).is_err()
    {
        return Err(WifError::Stage2(MintError::InvalidAccessToken));
    }

    let ttl = match parsed.expires_in {
        Some(secs) if secs > 0 => {
            u64::try_from(secs).map_err(|_| WifError::Stage2(MintError::InvalidExpiry))?
        }
        Some(_) => return Err(WifError::Stage2(MintError::InvalidExpiry)),
        None => 3600,
    };

    let expires_at_unix = now.saturating_add(ttl);
    let anthropic_grant = matches!(provider, GrantProvider::Anthropic).then(|| {
        let safe = |value: &str| {
            value.len() <= 128
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b":_-".contains(&byte))
                && matches!(
                    cc_lb_upstream::scrub_secrets_all(&[&parsed.access_token, assertion], value),
                    std::borrow::Cow::Borrowed(_)
                )
        };
        let raw_scope = parsed.scope.as_str().unwrap_or_default();
        let scopes: Vec<String> = raw_scope
            .split_ascii_whitespace()
            .filter(|value| value.contains(':') && safe(value))
            .take(32)
            .map(str::to_owned)
            .collect();
        Arc::new(AnthropicGrant {
            scopes_complete: parsed.expires_in.is_some()
                && !scopes.is_empty()
                && raw_scope.split(' ').eq(scopes.iter().map(String::as_str)),
            scopes,
            workspace_id: parsed
                .workspace_id
                .as_str()
                .filter(|value| value.starts_with("wrkspc_") && safe(value))
                .map(str::to_owned),
        })
    });
    let openai_grant = match provider {
        GrantProvider::Anthropic => None,
        GrantProvider::Openai => {
            let scope_expiry = if parsed.expires_at.is_null() {
                parsed.expires_in.map(|_| expires_at_unix)
            } else {
                parsed.expires_at.as_u64().map(|at| at.min(expires_at_unix))
            };
            scope_expiry
                .filter(|&at| at > now)
                .zip(parsed.scope.as_str())
                .and_then(|(at, scope)| {
                    parse_openai_scopes(scope, &parsed.access_token, assertion).map(|scopes| {
                        Arc::new(OpenaiGrant {
                            scopes,
                            expires_at_unix: at,
                        })
                    })
                })
        }
    };
    Ok(MintedCredential {
        secret: Zeroizing::new(parsed.access_token),
        expires_at_unix,
        quota_project: None,
        anthropic_grant,
        openai_grant,
    })
}

fn parse_openai_scopes(scope: &str, access_token: &str, assertion: &str) -> Option<Vec<String>> {
    const MAX_SCOPES: usize = 32;
    const MAX_SCOPE_LEN: usize = 128;
    if scope.len() > MAX_SCOPES * (MAX_SCOPE_LEN + 1) - 1 {
        return None;
    }
    // RFC 6749 §3.3: case-sensitive scope tokens separated by ASCII spaces.
    // Never turn a partially parsed or redacted list into a denial.
    let scopes = scope.split(' ');
    if scopes.clone().count() > MAX_SCOPES
        || !scopes.clone().all(|value| {
            !value.is_empty()
                && value.len() <= MAX_SCOPE_LEN
                && value
                    .bytes()
                    .all(|byte| matches!(byte, b'!' | b'#'..=b'[' | b']'..=b'~'))
        })
        || !matches!(
            cc_lb_upstream::scrub_secrets_all(&[access_token, assertion], scope),
            std::borrow::Cow::Borrowed(_)
        )
    {
        return None;
    }
    Some(scopes.map(str::to_owned).collect())
}

fn require_jwt_subject<'a>(
    subject: &'a SubjectToken,
    expected_aud: Option<&str>,
) -> Result<&'a str, WifError> {
    if subject.kind != SubjectTokenKind::Jwt {
        return Err(WifError::InvalidSubjectToken(
            "expected compact JWT subject assertion".to_owned(),
        ));
    }
    let jwt = subject.token.trim();
    if jwt.is_empty() || jwt.len() > MAX_WIF_TOKEN_BYTES {
        return Err(WifError::InvalidSubjectToken(
            "subject JWT is empty or exceeds size cap".to_owned(),
        ));
    }
    if let Some(aud) = expected_aud {
        verify_jwt_audience(jwt, aud)?;
    }
    Ok(jwt)
}

struct Stage2TokenTransportAdapter {
    transport: Arc<dyn Stage2Transport>,
}

#[async_trait]
impl TokenTransport for Stage2TokenTransportAdapter {
    async fn post(
        &self,
        endpoint: TokenEndpoint,
        request: TokenRequest,
    ) -> Result<TokenResponse, TransportError> {
        let raw_url = match endpoint {
            TokenEndpoint::OAuth2Token => GOOGLE_STS_TOKEN_ENDPOINT.to_owned(),
            TokenEndpoint::IamGenerateAccessToken { email } => format!(
                "https://iamcredentials.googleapis.com/v1/projects/-/serviceAccounts/{email}:generateAccessToken"
            ),
        };
        let url = Url::parse(&raw_url).map_err(|_| TransportError::InvalidEndpoint)?;
        let resp = self
            .transport
            .post(Stage2Request {
                url,
                content_type: request.content_type,
                headers: request.headers,
                body: request.body,
            })
            .await?;
        Ok(TokenResponse {
            status: resp.status,
            headers: resp.headers,
            body: resp.body,
        })
    }
}

/// Parameters for an Anthropic RFC 7523 `jwt-bearer` Stage 2 exchange.
#[derive(Clone, Copy, Debug)]
pub struct AnthropicRfc7523Params<'a> {
    /// Anthropic Workload Identity Federation rule ID.
    pub federation_rule_id: &'a str,
    /// Anthropic organization ID owning the service account.
    pub organization_id: &'a str,
    /// Target Anthropic service account ID.
    pub service_account_id: &'a str,
    /// Optional workspace ID binding inside the organization.
    pub workspace_id: Option<&'a str>,
    /// Exact expected `aud` claim verified on the subject JWT before sending Stage 2.
    pub expected_audience: &'a str,
}

/// Executes Anthropic RFC 7523 `jwt-bearer` Stage 2 exchange.
pub async fn exchange_anthropic_rfc7523(
    transport: &dyn Stage2Transport,
    subject: &SubjectToken,
    params: AnthropicRfc7523Params<'_>,
    now: u64,
) -> Result<MintedCredential, WifError> {
    let assertion = require_jwt_subject(subject, Some(params.expected_audience))?;
    let mut payload = json!({
        "grant_type": GRANT_TYPE_JWT_BEARER,
        "assertion": assertion,
        "federation_rule_id": params.federation_rule_id,
        "organization_id": params.organization_id,
        "service_account_id": params.service_account_id,
    });
    if let Some(ws) = params.workspace_id {
        payload["workspace_id"] = json!(ws);
    }
    let body =
        Zeroizing::new(serde_json::to_vec(&payload).map_err(|e| WifError::Config(e.to_string()))?);
    let url =
        Url::parse(ANTHROPIC_WIF_TOKEN_ENDPOINT).map_err(|e| WifError::Config(e.to_string()))?;
    let response = transport
        .post(Stage2Request {
            url,
            content_type: "application/json",
            headers: Vec::new(),
            body: body.to_vec(),
        })
        .await?;
    parse_standard_oauth_exchange_response(response, now, GrantProvider::Anthropic, assertion)
}

/// Executes OpenAI RFC 8693 `token-exchange` Stage 2 exchange.
pub async fn exchange_openai_rfc8693(
    transport: &dyn Stage2Transport,
    subject: &SubjectToken,
    identity_provider_id: &str,
    service_account_id: &str,
    subject_token_type: OpenaiSubjectTokenType,
    expected_audience: &str,
    now: u64,
) -> Result<MintedCredential, WifError> {
    let token = require_jwt_subject(subject, Some(expected_audience))?;
    let payload = json!({
        "grant_type": GRANT_TYPE_TOKEN_EXCHANGE,
        "subject_token_type": subject_token_type.as_urn(),
        "subject_token": token,
        "identity_provider_id": identity_provider_id,
        "service_account_id": service_account_id,
    });
    let body =
        Zeroizing::new(serde_json::to_vec(&payload).map_err(|e| WifError::Config(e.to_string()))?);
    let url = Url::parse(OPENAI_WIF_TOKEN_ENDPOINT).map_err(|e| WifError::Config(e.to_string()))?;
    let response = transport
        .post(Stage2Request {
            url,
            content_type: "application/json",
            headers: Vec::new(),
            body: body.to_vec(),
        })
        .await?;
    parse_standard_oauth_exchange_response(response, now, GrantProvider::Openai, token)
}

/// Executes Google Cloud STS RFC 8693 exchange (plus optional IAM Service Account impersonation).
#[allow(clippy::too_many_arguments)]
pub async fn exchange_google_sts(
    transport: Arc<dyn Stage2Transport>,
    subject_provider: &dyn SubjectTokenProvider,
    workload_identity_provider: &str,
    expected_audience: Option<&str>,
    service_account_email: Option<&str>,
    quota_project_id: Option<&str>,
    scopes: &[String],
    clock: &UnixClockFn,
) -> Result<MintedCredential, WifError> {
    let scope_list: Vec<&str> = if scopes.is_empty() {
        vec![CLOUD_PLATFORM_SCOPE]
    } else {
        scopes.iter().map(String::as_str).collect()
    };
    let scope_param = scope_list.join(" ");
    let jwt_expected_aud = expected_audience.unwrap_or(workload_identity_provider);

    let exchange_sts = || async {
        let subject = subject_provider.fetch_subject_token().await?;
        let subject_token_type = match subject.kind {
            SubjectTokenKind::Jwt => {
                require_jwt_subject(&subject, Some(jwt_expected_aud))?;
                TOKEN_TYPE_JWT
            }
            SubjectTokenKind::AwsSigV4Json => {
                if subject.token.trim().is_empty() || subject.token.len() > MAX_WIF_TOKEN_BYTES {
                    return Err(WifError::InvalidSubjectToken(
                        "AWS SigV4 token payload is invalid".to_owned(),
                    ));
                }
                TOKEN_TYPE_AWS4_REQUEST
            }
            SubjectTokenKind::GcpAccessToken => {
                return Err(WifError::InvalidSubjectToken(
                    "direct GCP access tokens cannot be submitted to Google STS".to_owned(),
                ));
            }
        };

        let body = Zeroizing::new(
            serde_json::to_vec(&json!({
                "grantType": GRANT_TYPE_TOKEN_EXCHANGE,
                "audience": workload_identity_provider,
                "scope": scope_param,
                "requestedTokenType": TOKEN_TYPE_ACCESS_TOKEN,
                "subjectToken": subject.token.as_str(),
                "subjectTokenType": subject_token_type,
            }))
            .map_err(|e| WifError::Config(e.to_string()))?,
        );
        let url =
            Url::parse(GOOGLE_STS_TOKEN_ENDPOINT).map_err(|e| WifError::Config(e.to_string()))?;
        let response = transport
            .post(Stage2Request {
                url,
                content_type: "application/json",
                headers: Vec::new(),
                body: body.to_vec(),
            })
            .await?;
        parse_google_sts_token_response(
            TokenResponse {
                status: response.status,
                headers: response.headers,
                body: response.body,
            },
            clock(),
        )
        .map_err(WifError::Stage2)
    };

    let mut credential = match service_account_email {
        None => exchange_sts().await?,
        Some(email) => {
            let token_transport: Arc<dyn TokenTransport> = Arc::new(Stage2TokenTransportAdapter {
                transport: Arc::clone(&transport),
            });
            generate_iam_access_token(
                &token_transport,
                email,
                &[],
                &scope_list,
                quota_project_id,
                clock(),
                exchange_sts,
            )
            .await?
        }
    };
    credential.quota_project = quota_project_id.map(str::to_owned);
    Ok(credential)
}

/// Validates and packages a direct GCP metadata `/token` bearer credential (no STS hop).
pub fn package_google_direct_metadata(
    subject: &SubjectToken,
    quota_project_id: Option<&str>,
    now: u64,
) -> Result<MintedCredential, WifError> {
    if subject.kind != SubjectTokenKind::GcpAccessToken {
        return Err(WifError::InvalidSubjectToken(
            "expected direct GCP access token from metadata server".to_owned(),
        ));
    }
    if subject.token.is_empty()
        || http::HeaderValue::from_str(&format!("Bearer {}", subject.token.as_str())).is_err()
    {
        return Err(WifError::Stage2(MintError::InvalidAccessToken));
    }
    let expires_at_unix = subject
        .expires_at_unix_secs
        .filter(|exp| *exp > now)
        .ok_or(WifError::Stage2(MintError::InvalidExpiry))?;
    Ok(MintedCredential {
        secret: subject.token.clone(),
        expires_at_unix,
        quota_project: quota_project_id.map(str::to_owned),
        anthropic_grant: None,
        openai_grant: None,
    })
}

/// Validates and packages a direct GCP metadata `/token` bearer credential (no STS hop).
pub async fn mint_google_direct_metadata(
    subject_provider: &dyn SubjectTokenProvider,
    quota_project_id: Option<&str>,
    now: u64,
) -> Result<MintedCredential, WifError> {
    let subject = subject_provider.fetch_subject_token().await?;
    package_google_direct_metadata(&subject, quota_project_id, now)
}

#[derive(Debug)]
struct PreFetchedSubjectProvider {
    token: SubjectToken,
}

#[async_trait]
impl SubjectTokenProvider for PreFetchedSubjectProvider {
    async fn fetch_subject_token(&self) -> Result<SubjectToken, WifError> {
        Ok(self.token.clone())
    }
}

/// [`CredentialMinter`] implementation orchestrating Stage 1 acquisition and Stage 2 exchange.
pub struct TwoStageWifMinter {
    kind: UpstreamKind,
    config: WifConfig,
    subject_provider: Arc<dyn SubjectTokenProvider>,
    stage2_transport: Arc<dyn Stage2Transport>,
    clock: UnixClockFn,
}

impl fmt::Debug for TwoStageWifMinter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TwoStageWifMinter")
            .field("kind", &self.kind.as_str())
            .field("subject_source", &self.subject_provider)
            .field("exchange_kind", &self.config.exchange.kind_str())
            .finish()
    }
}

impl TwoStageWifMinter {
    /// Validates `config` against `kind` and constructs a ready [`TwoStageWifMinter`].
    pub fn new(
        kind: UpstreamKind,
        config: WifConfig,
        subject_provider: Arc<dyn SubjectTokenProvider>,
        stage2_transport: Arc<dyn Stage2Transport>,
    ) -> Result<Self, WifError> {
        Self::with_clock(
            kind,
            config,
            subject_provider,
            stage2_transport,
            system_unix_clock(),
        )
    }

    /// Same as [`Self::new`] with an explicit deterministic clock for unit tests.
    pub fn with_clock(
        kind: UpstreamKind,
        config: WifConfig,
        subject_provider: Arc<dyn SubjectTokenProvider>,
        stage2_transport: Arc<dyn Stage2Transport>,
        clock: UnixClockFn,
    ) -> Result<Self, WifError> {
        config
            .validate_for_kind(kind)
            .map_err(|e| WifError::Config(e.to_string()))?;
        if matches!(
            config.exchange,
            WifExchangeConfig::GoogleDirectMetadata { .. }
        ) && !matches!(
            config.subject_source,
            Some(WifSubjectSource::GcpMetadata { .. })
        ) {
            return Err(WifError::Config(
                "google_direct_metadata requires gcp_metadata subject source".to_owned(),
            ));
        }
        Ok(Self {
            kind,
            config,
            subject_provider,
            stage2_transport,
            clock,
        })
    }

    /// Executes only Stage 1 subject assertion acquisition.
    pub async fn fetch_stage1_subject(&self) -> Result<SubjectToken, WifError> {
        self.subject_provider.fetch_subject_token().await
    }

    /// Executes only Stage 2 upstream provider exchange using a pre-fetched Stage 1 [`SubjectToken`].
    pub async fn exchange_stage2_subject(
        &self,
        subject: &SubjectToken,
    ) -> Result<MintedCredential, WifError> {
        let now = (self.clock)();
        match &self.config.exchange {
            WifExchangeConfig::AnthropicRfc7523 {
                federation_rule_id,
                organization_id,
                service_account_id,
                workspace_id,
                expected_audience,
            } => {
                exchange_anthropic_rfc7523(
                    &*self.stage2_transport,
                    subject,
                    AnthropicRfc7523Params {
                        federation_rule_id,
                        organization_id,
                        service_account_id,
                        workspace_id: workspace_id.as_deref(),
                        expected_audience,
                    },
                    now,
                )
                .await
            }
            WifExchangeConfig::OpenaiRfc8693 {
                identity_provider_id,
                service_account_id,
                subject_token_type,
                expected_audience,
            } => {
                exchange_openai_rfc8693(
                    &*self.stage2_transport,
                    subject,
                    identity_provider_id,
                    service_account_id,
                    *subject_token_type,
                    expected_audience,
                    now,
                )
                .await
            }
            WifExchangeConfig::GoogleSts {
                workload_identity_provider,
                expected_audience,
                service_account_email,
                quota_project_id,
                scopes,
            } => {
                let provider = PreFetchedSubjectProvider {
                    token: subject.clone(),
                };
                exchange_google_sts(
                    Arc::clone(&self.stage2_transport),
                    &provider,
                    workload_identity_provider,
                    expected_audience.as_deref(),
                    service_account_email.as_deref(),
                    quota_project_id.as_deref(),
                    scopes,
                    &self.clock,
                )
                .await
            }
            WifExchangeConfig::GoogleDirectMetadata {
                quota_project_id, ..
            } => package_google_direct_metadata(subject, quota_project_id.as_deref(), now),
        }
    }

    /// Performs a two-stage WIF mint preserving full [`WifError`] diagnostics for admin preflight.
    pub async fn mint_wif(&self) -> Result<MintedCredential, WifError> {
        match &self.config.exchange {
            WifExchangeConfig::GoogleSts {
                workload_identity_provider,
                expected_audience,
                service_account_email,
                quota_project_id,
                scopes,
            } => {
                exchange_google_sts(
                    Arc::clone(&self.stage2_transport),
                    &*self.subject_provider,
                    workload_identity_provider,
                    expected_audience.as_deref(),
                    service_account_email.as_deref(),
                    quota_project_id.as_deref(),
                    scopes,
                    &self.clock,
                )
                .await
            }
            _ => {
                let subject = self.fetch_stage1_subject().await?;
                self.exchange_stage2_subject(&subject).await
            }
        }
    }
}

#[async_trait]
impl CredentialMinter for TwoStageWifMinter {
    async fn mint(&self) -> Result<MintedCredential, MintError> {
        self.mint_wif().await.map_err(|e| e.to_mint_error())
    }

    fn metric_provider(&self) -> &'static str {
        self.kind.provider().as_str()
    }

    fn metric_auth_kind(&self) -> &'static str {
        match self.kind {
            UpstreamKind::AnthropicApiKey => "anthropic_wif",
            UpstreamKind::OpenaiApiKey => "openai_wif",
            UpstreamKind::GeminiApiKey => "gemini_wif",
            UpstreamKind::VertexCredential => "vertex_wif",
            _ => "wif",
        }
    }

    fn quota_project(&self) -> Option<&str> {
        match &self.config.exchange {
            WifExchangeConfig::GoogleSts {
                quota_project_id, ..
            }
            | WifExchangeConfig::GoogleDirectMetadata {
                quota_project_id, ..
            } => quota_project_id.as_deref(),
            _ => None,
        }
    }

    fn failure_policy(&self) -> FailurePolicy {
        FailurePolicy::Wif
    }

    fn refresh_policy(&self) -> RefreshPolicy {
        RefreshPolicy::PROPORTIONAL_DEFAULT
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use super::*;

    fn fake_jwt_with_aud(aud_json: &str) -> String {
        let header = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256"}"#);
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(format!(r#"{{"sub":"sa-1","aud":{aud_json}}}"#).as_bytes());
        format!("{header}.{payload}.sig")
    }

    #[derive(Debug)]
    struct StaticSubjectProvider {
        token: SubjectToken,
    }

    #[async_trait]
    impl SubjectTokenProvider for StaticSubjectProvider {
        async fn fetch_subject_token(&self) -> Result<SubjectToken, WifError> {
            Ok(self.token.clone())
        }
    }

    type RecordedStage2Request = (String, Vec<(String, String)>, Vec<u8>);

    #[derive(Debug)]
    struct RecordingStage2Transport {
        responses: Mutex<VecDeque<Result<Stage2Response, TransportError>>>,
        requests: Mutex<Vec<RecordedStage2Request>>,
    }

    impl RecordingStage2Transport {
        fn new(responses: Vec<Result<Stage2Response, TransportError>>) -> Arc<Self> {
            Arc::new(Self {
                responses: Mutex::new(VecDeque::from(responses)),
                requests: Mutex::new(Vec::new()),
            })
        }
    }

    #[async_trait]
    impl Stage2Transport for RecordingStage2Transport {
        async fn post(&self, request: Stage2Request) -> Result<Stage2Response, TransportError> {
            let url = request.url.to_string();
            self.requests
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((url, request.headers, request.body));
            self.responses
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop_front()
                .unwrap_or(Err(TransportError::Network))
        }
    }

    #[test]
    fn jwt_audience_guard_accepts_string_or_array_and_rejects_mismatch() {
        let single = fake_jwt_with_aud(r#""https://api.openai.com/v1""#);
        verify_jwt_audience(&single, "https://api.openai.com/v1").expect("exact match");
        assert!(matches!(
            verify_jwt_audience(&single, "https://api.anthropic.com"),
            Err(WifError::AudienceMismatch(_))
        ));

        let arr = fake_jwt_with_aud(r#"["https://other","https://api.anthropic.com"]"#);
        verify_jwt_audience(&arr, "https://api.anthropic.com").expect("array match");

        let wip = "//iam.googleapis.com/projects/1/locations/global/workloadIdentityPools/p/providers/k8s";
        let gcp = fake_jwt_with_aud(
            r#""https://iam.googleapis.com/projects/1/locations/global/workloadIdentityPools/p/providers/k8s""#,
        );
        verify_jwt_audience(&gcp, wip).expect("https iam URL matches //iam resource name");
    }

    #[tokio::test]
    async fn anthropic_wif_minter_posts_rfc7523_and_rejects_wrong_audience_before_http() {
        let bad_subject: Arc<dyn SubjectTokenProvider> = Arc::new(StaticSubjectProvider {
            token: SubjectToken {
                token: Zeroizing::new(fake_jwt_with_aud(r#""https://wrong.example.com""#)),
                kind: SubjectTokenKind::Jwt,
                expires_at_unix_secs: None,
            },
        });
        let transport = RecordingStage2Transport::new(vec![]);
        let cfg = WifConfig::inline(
            WifSubjectSource::File {
                path: "/var/run/secrets/token".to_owned(),
            },
            WifExchangeConfig::AnthropicRfc7523 {
                federation_rule_id: "fdrl_1".to_owned(),
                organization_id: "org_1".to_owned(),
                service_account_id: "svac_1".to_owned(),
                workspace_id: Some("wrkspc_1".to_owned()),
                expected_audience: "https://api.anthropic.com".to_owned(),
            },
        );
        let minter = TwoStageWifMinter::with_clock(
            UpstreamKind::AnthropicApiKey,
            cfg.clone(),
            bad_subject,
            transport.clone(),
            Arc::new(|| 1_700_000_000),
        )
        .expect("valid config");
        assert!(matches!(
            minter.mint_wif().await,
            Err(WifError::AudienceMismatch(_))
        ));
        assert!(
            transport
                .requests
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty(),
            "wrong audience must abort BEFORE HTTP post"
        );

        let good_subject: Arc<dyn SubjectTokenProvider> = Arc::new(StaticSubjectProvider {
            token: SubjectToken {
                token: Zeroizing::new(fake_jwt_with_aud(r#""https://api.anthropic.com""#)),
                kind: SubjectTokenKind::Jwt,
                expires_at_unix_secs: None,
            },
        });
        let transport = RecordingStage2Transport::new(vec![Ok(Stage2Response {
            status: 200,
            headers: vec![],
            body:
                br#"{"access_token":"sk-ant-oat01-minted","token_type":"bearer","expires_in":900,"scope":"org:admin workspace:developer workspace:sk-ant-oat01-minted","workspace_id":"wrkspc_Test"}"#
                    .to_vec(),
        })]);
        let minter = TwoStageWifMinter::with_clock(
            UpstreamKind::AnthropicApiKey,
            cfg,
            good_subject,
            transport.clone(),
            Arc::new(|| 1_700_000_000),
        )
        .expect("valid");
        let minted = minter.mint().await.expect("mint succeeds");
        assert_eq!(minted.secret.as_str(), "sk-ant-oat01-minted");
        let grant = minted.anthropic_grant.expect("Anthropic exchange grant");
        assert_eq!(grant.scopes, ["org:admin", "workspace:developer"]);
        assert!(
            !grant.scopes_complete,
            "redacted grants cannot prove denial"
        );
        assert_eq!(grant.workspace_id.as_deref(), Some("wrkspc_Test"));
        assert_eq!(minted.expires_at_unix, 1_700_000_900);
        assert_eq!(minter.failure_policy(), FailurePolicy::Wif);
        assert_eq!(minter.refresh_policy(), RefreshPolicy::PROPORTIONAL_DEFAULT);
        let reqs = transport.requests.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].0, ANTHROPIC_WIF_TOKEN_ENDPOINT);
        let parsed: serde_json::Value = serde_json::from_slice(&reqs[0].2).expect("json body");
        assert_eq!(parsed["grant_type"], GRANT_TYPE_JWT_BEARER);
        assert_eq!(parsed["federation_rule_id"], "fdrl_1");
        assert_eq!(parsed["organization_id"], "org_1");
        assert_eq!(parsed["service_account_id"], "svac_1");
        assert_eq!(parsed["workspace_id"], "wrkspc_1");
    }

    #[tokio::test]
    async fn openai_wif_minter_posts_rfc8693_json() {
        let subject: Arc<dyn SubjectTokenProvider> = Arc::new(StaticSubjectProvider {
            token: SubjectToken {
                token: Zeroizing::new(fake_jwt_with_aud(r#""https://api.openai.com/v1""#)),
                kind: SubjectTokenKind::Jwt,
                expires_at_unix_secs: None,
            },
        });
        let transport = RecordingStage2Transport::new(vec![Ok(Stage2Response {
            status: 200,
            headers: vec![],
            body: br#"{"access_token":"oa-wif-token","token_type":"Bearer","expires_in":1800,"expires_at":1700001792,"scope":"api.model.read api.model.request"}"#
                .to_vec(),
        })]);
        let cfg = WifConfig::inline(
            WifSubjectSource::K8sTokenRequest {
                namespace: "prod".to_owned(),
                service_account: "proxy".to_owned(),
                audience: "https://api.openai.com/v1".to_owned(),
                expiration_seconds: Some(1800),
            },
            WifExchangeConfig::OpenaiRfc8693 {
                identity_provider_id: "idp_abc".to_owned(),
                service_account_id: "sa_xyz".to_owned(),
                subject_token_type: OpenaiSubjectTokenType::Jwt,
                expected_audience: "https://api.openai.com/v1".to_owned(),
            },
        );
        let minter = TwoStageWifMinter::with_clock(
            UpstreamKind::OpenaiApiKey,
            cfg,
            subject,
            transport.clone(),
            Arc::new(|| 1_700_000_000),
        )
        .expect("valid");
        let minted = minter.mint().await.expect("mint succeeds");
        assert_eq!(minted.secret.as_str(), "oa-wif-token");
        let grant = minted.openai_grant.expect("OpenAI exchange grant");
        assert_eq!(grant.scopes, ["api.model.read", "api.model.request"]);
        assert_eq!(grant.expires_at_unix, 1_700_001_792);
        let reqs = transport.requests.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(reqs[0].0, OPENAI_WIF_TOKEN_ENDPOINT);
        let parsed: serde_json::Value = serde_json::from_slice(&reqs[0].2).expect("json body");
        assert_eq!(parsed["grant_type"], GRANT_TYPE_TOKEN_EXCHANGE);
        assert_eq!(parsed["subject_token_type"], TOKEN_TYPE_JWT);
        assert_eq!(parsed["identity_provider_id"], "idp_abc");
        assert_eq!(parsed["service_account_id"], "sa_xyz");
    }

    #[test]
    fn openai_scope_omission_or_bad_metadata_does_not_invalidate_the_bearer() {
        let valid = json!({
            "access_token": "synthetic-openai-bearer",
            "token_type": "Bearer",
            "expires_in": 3600,
        });
        let parse = |body: serde_json::Value| {
            parse_standard_oauth_exchange_response(
                Stage2Response {
                    status: 200,
                    headers: vec![],
                    body: serde_json::to_vec(&body).unwrap(),
                },
                1_700_000_000,
                GrantProvider::Openai,
                "synthetic-stage-one-assertion",
            )
            .expect("usable bearer")
        };
        assert!(parse(valid.clone()).openai_grant.is_none());
        for scope in [
            json!(null),
            json!(["api.model.read"]),
            json!(""),
            json!("api.model.read  api.model.request"),
            json!("api.model.read\tapi.model.request"),
            json!("api.model.read synthetic-openai-bearer"),
            json!("api.model.read synthetic-stage-one-assertion"),
            json!(vec!["api.model.read"; 33].join(" ")),
        ] {
            let mut body = valid.clone();
            body["scope"] = scope;
            assert!(parse(body).openai_grant.is_none());
        }
        let mut expired = valid;
        expired["scope"] = json!("api.model.read");
        expired["expires_at"] = json!(1_700_000_000);
        assert!(parse(expired).openai_grant.is_none());
    }

    #[test]
    fn token_exchange_preserves_explicit_oauth_errors_without_latching_ambiguous_codes() {
        let cases: [(&[u8], MintError, Option<&str>); 5] = [
            (
                br#"{"error":"unauthorized_client"}"#,
                MintError::UnauthorizedClient,
                Some("wif_reconfiguration_required"),
            ),
            (
                br#"{"error":"unsupported_grant_type"}"#,
                MintError::UnsupportedGrantType,
                Some("wif_reconfiguration_required"),
            ),
            (
                br#"{"error":"invalid_scope"}"#,
                MintError::InvalidScope,
                Some("wif_reconfiguration_required"),
            ),
            (
                br#"{"error":"invalid_client"}"#,
                MintError::InvalidClient,
                None,
            ),
            (
                br#"{"error":"invalid_grant"}"#,
                MintError::InvalidGrant,
                None,
            ),
        ];

        for status in [400, 401, 403] {
            for (body, expected, reason) in cases {
                let standard = parse_standard_oauth_exchange_response(
                    Stage2Response {
                        status,
                        headers: vec![],
                        body: body.to_vec(),
                    },
                    1_700_000_000,
                    GrantProvider::Openai,
                    "",
                )
                .expect_err("Anthropic/OpenAI token rejection");
                let google = parse_google_sts_token_response(
                    TokenResponse {
                        status,
                        headers: vec![],
                        body: body.to_vec(),
                    },
                    1_700_000_000,
                )
                .map_err(WifError::Stage2)
                .expect_err("Google STS token rejection");
                for error in [standard, google] {
                    assert_eq!(error.to_mint_error(), expected, "HTTP {status}");
                    assert_eq!(error.terminal_reason(), reason, "HTTP {status}");
                }
            }
        }

        let nested_code = br#"{"error":{"code":"unauthorized_client"}}"#.as_slice();
        let exact_code = br#"{"error":"unauthorized_client"}"#.as_slice();
        for (status, body, expected) in [
            (401, nested_code, MintError::Unauthorized),
            (403, nested_code, MintError::PermissionDenied),
            (429, exact_code, MintError::Transport),
            (500, exact_code, MintError::Transport),
        ] {
            let standard = parse_standard_oauth_exchange_response(
                Stage2Response {
                    status,
                    headers: vec![],
                    body: body.to_vec(),
                },
                1_700_000_000,
                GrantProvider::Openai,
                "",
            )
            .expect_err("non-OAuth rejection");
            let google = parse_google_sts_token_response(
                TokenResponse {
                    status,
                    headers: vec![],
                    body: body.to_vec(),
                },
                1_700_000_000,
            )
            .map_err(WifError::Stage2)
            .expect_err("non-OAuth rejection");
            for error in [standard, google] {
                assert_eq!(error.to_mint_error(), expected, "HTTP {status}");
                assert_eq!(error.terminal_reason(), None);
            }
        }
    }

    #[tokio::test]
    async fn iam_impersonation_errors_do_not_latch_but_sts_errors_do() {
        let audience = "//iam.googleapis.com/projects/123/locations/global/workloadIdentityPools/p/providers/k8s";
        let subject_provider = StaticSubjectProvider {
            token: SubjectToken {
                token: Zeroizing::new(fake_jwt_with_aud(&format!(r#""{audience}""#))),
                kind: SubjectTokenKind::Jwt,
                expires_at_unix_secs: None,
            },
        };
        let reply = |status, body: &[u8]| {
            Ok(Stage2Response {
                status,
                headers: vec![],
                body: body.to_vec(),
            })
        };
        let clock: UnixClockFn = Arc::new(|| 1_700_000_000);
        let exchange = |transport: Arc<dyn Stage2Transport>| {
            exchange_google_sts(
                transport,
                &subject_provider,
                audience,
                None,
                Some("runner@proj.iam.gserviceaccount.com"),
                None,
                &[],
                &clock,
            )
        };

        let transport = RecordingStage2Transport::new(vec![
            reply(
                200,
                br#"{"access_token":"sts-token","token_type":"Bearer","expires_in":3600}"#,
            ),
            reply(400, br#"{"error":"invalid_scope"}"#),
        ]);
        let error = exchange(transport).await.expect_err("IAM error");
        assert!(matches!(error, WifError::Iam(MintError::InvalidScope)));
        assert_eq!(error.terminal_reason(), None);

        let transport =
            RecordingStage2Transport::new(vec![reply(403, br#"{"error":"invalid_scope"}"#)]);
        let error = exchange(transport).await.expect_err("STS error");
        assert!(matches!(error, WifError::Stage2(MintError::InvalidScope)));
        assert_eq!(
            error.terminal_reason(),
            Some("wif_reconfiguration_required")
        );
    }

    #[tokio::test]
    async fn google_sts_with_iam_impersonation_sets_quota_project() {
        let wip = "//iam.googleapis.com/projects/123456/locations/global/workloadIdentityPools/p/providers/k8s";
        let subject: Arc<dyn SubjectTokenProvider> = Arc::new(StaticSubjectProvider {
            token: SubjectToken {
                token: Zeroizing::new(fake_jwt_with_aud(&format!(r#""{wip}""#))),
                kind: SubjectTokenKind::Jwt,
                expires_at_unix_secs: None,
            },
        });
        let transport = RecordingStage2Transport::new(vec![
            Ok(Stage2Response {
                status: 200,
                headers: vec![],
                body:
                    br#"{"access_token":"sts-fed-token","token_type":"Bearer","expires_in":3600}"#
                        .to_vec(),
            }),
            Ok(Stage2Response {
                status: 200,
                headers: vec![(
                    "date".to_owned(),
                    "Tue, 14 Nov 2023 22:13:20 GMT".to_owned(),
                )],
                body: br#"{"accessToken":"ya29.impersonated","expireTime":"2023-11-14T23:13:20Z"}"#
                    .to_vec(),
            }),
        ]);
        let cfg = WifConfig::inline(
            WifSubjectSource::File {
                path: "/var/run/secrets/gcp".to_owned(),
            },
            WifExchangeConfig::GoogleSts {
                workload_identity_provider: wip.to_owned(),
                expected_audience: None,
                service_account_email: Some("runner@proj.iam.gserviceaccount.com".to_owned()),
                quota_project_id: Some("billing-proj".to_owned()),
                scopes: vec![CLOUD_PLATFORM_SCOPE.to_owned()],
            },
        );
        let minter = TwoStageWifMinter::with_clock(
            UpstreamKind::VertexCredential,
            cfg,
            subject,
            transport.clone(),
            Arc::new(|| 1_700_000_000),
        )
        .expect("valid");
        let minted = minter.mint().await.expect("sts + iam succeeds");
        assert_eq!(minted.secret.as_str(), "ya29.impersonated");
        assert_eq!(minted.quota_project.as_deref(), Some("billing-proj"));
        let reqs = transport.requests.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[0].0, GOOGLE_STS_TOKEN_ENDPOINT);
        assert!(
            reqs[1]
                .0
                .contains("runner@proj.iam.gserviceaccount.com:generateAccessToken")
        );
    }

    #[tokio::test]
    async fn oversized_stage2_response_fails_cleanly() {
        let subject: Arc<dyn SubjectTokenProvider> = Arc::new(StaticSubjectProvider {
            token: SubjectToken {
                token: Zeroizing::new(fake_jwt_with_aud(r#""https://api.openai.com/v1""#)),
                kind: SubjectTokenKind::Jwt,
                expires_at_unix_secs: None,
            },
        });
        let transport = RecordingStage2Transport::new(vec![Ok(Stage2Response {
            status: 200,
            headers: vec![],
            body: vec![b'x'; MAX_WIF_TOKEN_BYTES + 1],
        })]);
        let cfg = WifConfig::inline(
            WifSubjectSource::File {
                path: "/var/run/secrets/oa".to_owned(),
            },
            WifExchangeConfig::OpenaiRfc8693 {
                identity_provider_id: "idp".to_owned(),
                service_account_id: "sa".to_owned(),
                subject_token_type: OpenaiSubjectTokenType::Jwt,
                expected_audience: "https://api.openai.com/v1".to_owned(),
            },
        );
        let minter = TwoStageWifMinter::new(UpstreamKind::OpenaiApiKey, cfg, subject, transport)
            .expect("valid");
        let err = minter
            .mint_wif()
            .await
            .expect_err("oversized body rejected");
        assert!(matches!(err, WifError::Stage2(MintError::ResponseTooLarge)));
    }

    #[test]
    fn decode_unverified_jwt_claims_extracts_standard_and_cloud_fields() {
        let header = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256"}"#);
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
            br#"{
                "iss":"https://accounts.google.com",
                "sub":"109876543210987654321",
                "aud":"https://api.anthropic.com",
                "exp":1700003600,
                "iat":1700000000,
                "email":"proxy@my-proj.iam.gserviceaccount.com",
                "google":{"compute_engine":{"project_id":"my-proj"}},
                "kubernetes.io":{"namespace":"cc-lb","serviceaccount":{"name":"proxy"}}
            }"#,
        );
        let jwt = format!("{header}.{payload}.sig");
        let claims = decode_unverified_jwt_claims(&jwt).expect("decode claims");
        assert_eq!(claims.iss.as_deref(), Some("https://accounts.google.com"));
        assert_eq!(claims.sub.as_deref(), Some("109876543210987654321"));
        assert_eq!(claims.aud, vec!["https://api.anthropic.com"]);
        assert_eq!(claims.exp, Some(1_700_003_600));
        assert_eq!(claims.iat, Some(1_700_000_000));
        assert_eq!(
            claims.email.as_deref(),
            Some("proxy@my-proj.iam.gserviceaccount.com")
        );
        assert_eq!(claims.google_project_id.as_deref(), Some("my-proj"));
        assert_eq!(claims.k8s_namespace.as_deref(), Some("cc-lb"));
        assert_eq!(claims.k8s_service_account.as_deref(), Some("proxy"));
    }

    #[tokio::test]
    async fn google_sts_supports_custom_expected_audience_while_keeping_sts_audience() {
        let wip = "//iam.googleapis.com/projects/123456/locations/global/workloadIdentityPools/p/providers/entra";
        let entra_aud = "api://00000000-0000-0000-0000-000000000042";
        let subject: Arc<dyn SubjectTokenProvider> = Arc::new(StaticSubjectProvider {
            token: SubjectToken {
                token: Zeroizing::new(fake_jwt_with_aud(&format!(r#""{entra_aud}""#))),
                kind: SubjectTokenKind::Jwt,
                expires_at_unix_secs: None,
            },
        });
        let transport = RecordingStage2Transport::new(vec![Ok(Stage2Response {
            status: 200,
            headers: vec![],
            body: br#"{"access_token":"sts-entra-token","token_type":"Bearer","expires_in":3600}"#
                .to_vec(),
        })]);
        let cfg = WifConfig::inline(
            WifSubjectSource::AzureImds {
                resource: entra_aud.to_owned(),
                client_id: None,
                object_id: None,
                msi_res_id: None,
            },
            WifExchangeConfig::GoogleSts {
                workload_identity_provider: wip.to_owned(),
                expected_audience: Some(entra_aud.to_owned()),
                service_account_email: None,
                quota_project_id: Some("billing-proj".to_owned()),
                scopes: vec![],
            },
        );
        let minter = TwoStageWifMinter::with_clock(
            UpstreamKind::VertexCredential,
            cfg,
            subject,
            transport.clone(),
            Arc::new(|| 1_700_000_000),
        )
        .expect("valid azure_imds + google_sts config");

        let subj = minter.fetch_stage1_subject().await.expect("stage 1");
        let minted = minter
            .exchange_stage2_subject(&subj)
            .await
            .expect("stage 2");
        assert_eq!(minted.secret.as_str(), "sts-entra-token");

        let reqs = transport.requests.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(reqs.len(), 1);
        let body: serde_json::Value = serde_json::from_slice(&reqs[0].2).unwrap();
        assert_eq!(body["audience"], wip);
    }
}
