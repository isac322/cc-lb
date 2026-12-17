use crate::credential::{
    CLOUD_PLATFORM_SCOPE, CanonicalCredential, GOOGLE_TOKEN_URI, credential_type_label,
};
use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use cc_lb_clock::{ClockHandle, unix_secs};
pub use cc_lb_credential_runtime::MintError;
use cc_lb_credential_runtime::{
    CachedCredentialSource, CredentialMinter, CredentialRegistry, FailurePolicy, MintedCredential,
    RefreshPolicy, form_urlencoded, generate_iam_access_token, parse_google_token_response,
};
pub use cc_lb_credential_runtime::{
    TokenEndpoint, TokenRequest, TokenResponse, TokenTransport, TransportError,
};
use cc_lb_domain::vertex::{VERTEX_CREDENTIAL_INVALID_CLIENT, VERTEX_CREDENTIAL_INVALID_GRANT};
use cc_lb_upstream::{CoarseMintError, DynamicCredentialSource, MintedBearer};
use http::HeaderValue;
use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;
use zeroize::Zeroizing;

pub const VERTEX_FAILURE_POLICY: FailurePolicy = FailurePolicy::LatchTerminal {
    invalid_grant_reason: VERTEX_CREDENTIAL_INVALID_GRANT,
    invalid_client_reason: VERTEX_CREDENTIAL_INVALID_CLIENT,
};

pub trait VertexMintErrorExt {
    fn terminal_reason(self) -> Option<&'static str>;
}

impl VertexMintErrorExt for MintError {
    fn terminal_reason(self) -> Option<&'static str> {
        self.terminal_reason_with(VERTEX_FAILURE_POLICY)
    }
}

#[derive(Clone)]
pub struct BearerToken {
    pub header: HeaderValue,
    pub id: u64,
    pub expires_at_unix: u64,
}

impl From<MintedBearer> for BearerToken {
    fn from(value: MintedBearer) -> Self {
        let id = value.id();
        let expires_at_unix = value.expires_at_unix();
        Self {
            header: value.into_header(),
            id,
            expires_at_unix,
        }
    }
}

impl fmt::Debug for BearerToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BearerToken")
            .field("id", &self.id)
            .field("expires_at_unix", &self.expires_at_unix)
            .field("header", &"[REDACTED]")
            .finish()
    }
}

#[async_trait]
pub trait BearerSource: Send + Sync {
    async fn bearer(&self) -> Result<BearerToken, MintError>;
    fn invalidate_if_current(&self, token_id: u64) -> bool;
    fn quota_project(&self) -> Option<&str>;
    fn scrub_secrets<'a>(&self, text: &'a str) -> Cow<'a, str> {
        Cow::Borrowed(text)
    }
}

#[derive(Clone)]
pub struct GoogleStaticMinter {
    credential: Arc<CanonicalCredential>,
    transport: Arc<dyn TokenTransport>,
    clock: ClockHandle,
}

impl fmt::Debug for GoogleStaticMinter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoogleStaticMinter")
            .field("credential_type", &credential_type_label(&self.credential))
            .field("principal_hint", &"[REDACTED]")
            .finish()
    }
}

impl GoogleStaticMinter {
    pub fn new(
        credential: CanonicalCredential,
        transport: Arc<dyn TokenTransport>,
        clock: ClockHandle,
    ) -> Self {
        Self {
            credential: Arc::new(credential),
            transport,
            clock,
        }
    }

    pub fn credential(&self) -> &CanonicalCredential {
        &self.credential
    }
}

#[async_trait]
impl CredentialMinter for GoogleStaticMinter {
    async fn mint(&self) -> Result<MintedCredential, MintError> {
        mint_credential(&self.credential, &self.transport, &self.clock).await
    }

    fn metric_provider(&self) -> &'static str {
        "vertex"
    }

    fn metric_auth_kind(&self) -> &'static str {
        credential_type_label(&self.credential)
    }

    fn legacy_vertex_credential_type(&self) -> Option<&'static str> {
        Some(credential_type_label(&self.credential))
    }

    fn quota_project(&self) -> Option<&str> {
        self.credential.quota_project_id()
    }

    fn failure_policy(&self) -> FailurePolicy {
        VERTEX_FAILURE_POLICY
    }

    fn refresh_policy(&self) -> RefreshPolicy {
        RefreshPolicy::DEFAULT
    }
}

pub struct TokenSource {
    credential: Arc<CanonicalCredential>,
    inner: Arc<CachedCredentialSource>,
}

impl fmt::Debug for TokenSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenSource")
            .field("credential_type", &credential_type_label(&self.credential))
            .field("principal_hint", &"[REDACTED]")
            .finish()
    }
}

impl TokenSource {
    pub fn new(
        credential: CanonicalCredential,
        transport: Arc<dyn TokenTransport>,
        clock: ClockHandle,
    ) -> Arc<Self> {
        let minter = Arc::new(GoogleStaticMinter::new(
            credential,
            transport,
            clock.clone(),
        ));
        let credential = Arc::clone(&minter.credential);
        let inner = CachedCredentialSource::new(minter, clock);
        Arc::new(Self { credential, inner })
    }

    pub fn from_cached(
        credential: Arc<CanonicalCredential>,
        inner: Arc<CachedCredentialSource>,
    ) -> Arc<Self> {
        Arc::new(Self { credential, inner })
    }

    pub fn credential(&self) -> &CanonicalCredential {
        &self.credential
    }

    pub fn inner(&self) -> &Arc<CachedCredentialSource> {
        &self.inner
    }

    pub fn is_terminal(&self) -> bool {
        self.inner.is_terminal()
    }

    pub fn terminal_reason(&self) -> Option<&'static str> {
        self.inner.terminal_reason()
    }

    pub fn quota_project(&self) -> Option<&str> {
        self.inner.quota_project()
    }

    pub fn invalidate_if_current(&self, token_id: u64) -> bool {
        self.inner.invalidate_if_current(token_id)
    }

    pub async fn bearer(&self) -> Result<BearerToken, MintError> {
        self.inner.bearer().await.map(BearerToken::from)
    }

    pub fn scrub_secrets<'a>(&self, text: &'a str) -> Cow<'a, str> {
        self.inner.scrub_secrets(text)
    }
}

#[async_trait]
impl BearerSource for Arc<TokenSource> {
    async fn bearer(&self) -> Result<BearerToken, MintError> {
        self.as_ref().bearer().await
    }

    fn invalidate_if_current(&self, token_id: u64) -> bool {
        self.as_ref().invalidate_if_current(token_id)
    }

    fn quota_project(&self) -> Option<&str> {
        self.as_ref().quota_project()
    }

    fn scrub_secrets<'a>(&self, text: &'a str) -> Cow<'a, str> {
        self.as_ref().scrub_secrets(text)
    }
}

#[async_trait]
impl DynamicCredentialSource for TokenSource {
    async fn credential(&self) -> Result<MintedBearer, CoarseMintError> {
        self.inner.credential().await
    }

    fn invalidate_if_current(&self, token_id: u64) -> bool {
        self.inner.invalidate_if_current(token_id)
    }

    fn quota_project(&self) -> Option<&str> {
        self.inner.quota_project()
    }

    fn scrub_secrets<'a>(&self, text: &'a str) -> Cow<'a, str> {
        self.inner.scrub_secrets(text)
    }
}

async fn mint_credential(
    credential: &CanonicalCredential,
    transport: &Arc<dyn TokenTransport>,
    clock: &ClockHandle,
) -> Result<MintedCredential, MintError> {
    match credential {
        CanonicalCredential::ServiceAccount(_) => {
            let now = unix_secs(clock.now());
            let assertion = Zeroizing::new(make_jwt(credential, now)?);
            let body = form_urlencoded(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", assertion.as_str()),
            ]);
            let response = transport
                .post(
                    TokenEndpoint::OAuth2Token,
                    TokenRequest {
                        body,
                        content_type: "application/x-www-form-urlencoded",
                        headers: vec![],
                    },
                )
                .await
                .map_err(|_| MintError::Transport)?;
            parse_google_token_response(response, now, false)
        }
        CanonicalCredential::AuthorizedUser(user) => {
            let body = form_urlencoded(&[
                ("grant_type", "refresh_token"),
                ("client_id", &user.client_id),
                ("client_secret", user.client_secret.as_str()),
                ("refresh_token", user.refresh_token.as_str()),
            ]);
            let now = unix_secs(clock.now());
            let response = transport
                .post(
                    TokenEndpoint::OAuth2Token,
                    TokenRequest {
                        body,
                        content_type: "application/x-www-form-urlencoded",
                        headers: vec![],
                    },
                )
                .await
                .map_err(|_| MintError::Transport)?;
            parse_google_token_response(response, now, false)
        }
        CanonicalCredential::ImpersonatedServiceAccount(imp) => {
            generate_iam_access_token(
                transport,
                &imp.target_email,
                &imp.delegates,
                &[CLOUD_PLATFORM_SCOPE],
                imp.source_credentials.quota_project_id(),
                unix_secs(clock.now()),
                || Box::pin(mint_credential(&imp.source_credentials, transport, clock)),
            )
            .await
        }
    }
}

pub async fn mint_once(
    credential: &CanonicalCredential,
    transport: Arc<dyn TokenTransport>,
    clock: ClockHandle,
) -> Result<BearerToken, MintError> {
    let minted = mint_credential(credential, &transport, &clock).await?;
    let bearer = MintedBearer::from_token(0, &minted.secret, minted.expires_at_unix)
        .map_err(|_| MintError::InvalidAccessToken)?;
    Ok(BearerToken::from(bearer))
}

fn make_jwt(credential: &CanonicalCredential, now: u64) -> Result<String, MintError> {
    let sa = credential
        .service_account()
        .ok_or(MintError::MalformedResponse)?;
    let header = if let Some(kid) = &sa.private_key_id {
        json!({"alg":"RS256","typ":"JWT","kid":kid})
    } else {
        json!({"alg":"RS256","typ":"JWT"})
    };
    let payload = json!({
        "iss": sa.client_email,
        "scope": CLOUD_PLATFORM_SCOPE,
        "aud": GOOGLE_TOKEN_URI,
        "iat": now.saturating_sub(30),
        "exp": now.saturating_add(3300),
    });
    let encoded = |value: Value| -> Result<String, MintError> {
        Ok(URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&value).map_err(|_| MintError::MalformedResponse)?))
    };
    let signing = format!("{}.{}", encoded(header)?, encoded(payload)?);
    let der = credential
        .private_key()
        .ok_or(MintError::MalformedResponse)?;
    let pair = RsaKeyPair::from_pkcs8(der).map_err(|_| MintError::MalformedResponse)?;
    let mut signature = vec![0; pair.public().modulus_len()];
    pair.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        signing.as_bytes(),
        &mut signature,
    )
    .map_err(|_| MintError::MalformedResponse)?;
    Ok(format!("{signing}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

pub struct TokenRegistry {
    inner: CredentialRegistry,
}

impl Default for TokenRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl TokenRegistry {
    pub fn new() -> Self {
        Self {
            inner: CredentialRegistry::new(),
        }
    }

    pub fn get(&self, upstream_id: &str, ciphertext: &[u8]) -> Option<Arc<CachedCredentialSource>> {
        self.inner.get(upstream_id, ciphertext)
    }

    pub fn source_for(
        &self,
        upstream_id: impl Into<String>,
        ciphertext: &[u8],
        credential: CanonicalCredential,
        transport: Arc<dyn TokenTransport>,
        clock: ClockHandle,
    ) -> Arc<CachedCredentialSource> {
        let minter = Arc::new(GoogleStaticMinter::new(
            credential,
            transport,
            clock.clone(),
        ));
        self.inner
            .source_for(upstream_id, ciphertext, minter, clock)
    }

    pub fn retain_live(&self, live: &std::collections::HashSet<String>) {
        self.inner.retain_live(live);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use cc_lb_clock::TestClock;
    use std::sync::{Arc, Mutex};

    struct CaptureTransport {
        calls: Mutex<Vec<(TokenEndpoint, TokenRequest)>>,
        responses: Mutex<Vec<TokenResponse>>,
    }

    #[async_trait]
    impl TokenTransport for CaptureTransport {
        async fn post(
            &self,
            endpoint: TokenEndpoint,
            request: TokenRequest,
        ) -> Result<TokenResponse, TransportError> {
            self.calls.lock().expect("calls").push((endpoint, request));
            self.responses
                .lock()
                .expect("responses")
                .pop()
                .ok_or(TransportError::Network)
        }
    }

    #[tokio::test]
    async fn impersonation_reuses_source_bearer_header_without_duplication() {
        let source_key = include_str!("../../cc-lb-server/tests/fixtures/tls/key-a.pem");
        let raw = format!(
            r#"{{"type":"impersonated_service_account","service_account_impersonation_url":"https://iamcredentials.googleapis.com/v1/projects/-/serviceAccounts/target@project.iam.gserviceaccount.com:generateAccessToken","source_credentials":{{"type":"service_account","client_email":"source@project.iam.gserviceaccount.com","private_key":{source_key:?},"private_key_id":"kid-1"}}}}"#
        );
        let credential = crate::parse_credential(raw.as_bytes()).expect("credential");
        let transport = Arc::new(CaptureTransport {
            calls: Mutex::new(Vec::new()),
            responses: Mutex::new(vec![
                TokenResponse {
                    status: 200,
                    headers: vec![],
                    body: br#"{"accessToken":"impersonated-token","expireTime":"2030-01-01T00:00:00Z"}"#
                        .to_vec(),
                },
                TokenResponse {
                    status: 200,
                    headers: vec![],
                    body: br#"{"access_token":"source-token","token_type":"Bearer","expires_in":3600}"#
                        .to_vec(),
                },
            ]),
        });
        let clock: cc_lb_clock::ClockHandle = Arc::new(TestClock::new_at_secs(1_700_000_000));

        mint_once(&credential, transport.clone(), clock)
            .await
            .expect("mint");

        let calls = transport.calls.lock().expect("calls");
        assert_eq!(calls.len(), 2);
        assert!(matches!(
            calls[1].0,
            TokenEndpoint::IamGenerateAccessToken { .. }
        ));
        let iam_request = &calls[1].1;
        assert_eq!(
            iam_request
                .headers
                .iter()
                .find(|(name, _)| name == "authorization")
                .map(|(_, value)| value.as_str()),
            Some("Bearer source-token")
        );
    }

    #[tokio::test]
    async fn qa_tok_impersonated_revoked_source_reaches_terminal_invalid_grant() {
        let credential = crate::parse_credential(
            br#"{"type":"impersonated_service_account","service_account_impersonation_url":"https://iamcredentials.googleapis.com/v1/projects/-/serviceAccounts/target@project.iam.gserviceaccount.com:generateAccessToken","source_credentials":{"type":"authorized_user","client_id":"client-id","client_secret":"CLIENT-SECRET","refresh_token":"REVOKED"}}"#,
        )
        .expect("credential");
        let transport = Arc::new(CaptureTransport {
            calls: Mutex::new(Vec::new()),
            responses: Mutex::new(vec![
                TokenResponse {
                    status: 400,
                    headers: vec![],
                    body: br#"{"error":"invalid_grant"}"#.to_vec(),
                },
                TokenResponse {
                    status: 400,
                    headers: vec![],
                    body: br#"{"error":"invalid_grant"}"#.to_vec(),
                },
            ]),
        });
        let test_clock: Arc<TestClock> = Arc::new(TestClock::new_at_secs(1_700_000_000));
        let source = TokenSource::new(credential, transport.clone(), test_clock.clone());

        assert!(source.bearer().await.is_err());
        test_clock.advance_secs(31);
        assert!(source.bearer().await.is_err());
        assert!(matches!(
            source.bearer().await,
            Err(MintError::InvalidGrantTerminal)
        ));
        assert_eq!(transport.calls.lock().expect("calls").len(), 2);
    }

    #[tokio::test]
    async fn qa_tok_impersonated_source_401_is_terminal_invalid_client() {
        let credential = crate::parse_credential(
            br#"{"type":"impersonated_service_account","service_account_impersonation_url":"https://iamcredentials.googleapis.com/v1/projects/-/serviceAccounts/target@project.iam.gserviceaccount.com:generateAccessToken","source_credentials":{"type":"authorized_user","client_id":"client-id","client_secret":"CLIENT-SECRET","refresh_token":"REVOKED"}}"#,
        )
        .expect("credential");
        let transport = Arc::new(CaptureTransport {
            calls: Mutex::new(Vec::new()),
            responses: Mutex::new(vec![TokenResponse {
                status: 401,
                headers: vec![],
                body: br#"{"error":"invalid_client"}"#.to_vec(),
            }]),
        });
        let clock: cc_lb_clock::ClockHandle = Arc::new(TestClock::new_at_secs(1_700_000_000));
        let source = TokenSource::new(credential, transport, clock);
        assert!(matches!(
            source.bearer().await,
            Err(MintError::InvalidClient)
        ));
        assert_eq!(
            source.terminal_reason(),
            Some(VERTEX_CREDENTIAL_INVALID_CLIENT)
        );
    }
}
