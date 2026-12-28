pub mod anthropic;
pub mod gemini;
pub mod openai;
pub mod vertex;
pub mod xai;

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use cc_lb_domain::Upstream;
use cc_lb_upstream::{
    DynamicCredentialSource, RetryDecision, ShapedRequest, SignedRequest, Signer, SignerError,
    SignerFactory, SigningCapability, UpstreamError,
};

use crate::composable::{
    AuthMaterial, ComposableSigner, NoopRewriter, ProviderHeaderPolicy, ResolvedCredential,
};

/// Provider API-key header strategy for native OpenAI- and Gemini-compatible
/// upstreams.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProviderKeyKind {
    /// Sends `Authorization: Bearer <key>`.
    Openai,
    /// Sends `x-goog-api-key: <key>` (or `Bearer` on `/v1beta/openai/`).
    Gemini,
    /// Sends an xAI API key as a bearer credential.
    Xai,
    /// Sends a Grok subscription token and supplies a default client version.
    XaiOauth,
    /// Sends a Meta Model API key, including one minted for a Muse Code
    /// subscription, as a bearer credential. Client identity headers are never
    /// added or changed.
    Muse,
}

#[derive(Clone, Debug)]
enum ProviderPolicy {
    Openai(openai::OpenaiHeaderPolicy),
    Gemini(gemini::GeminiHeaderPolicy),
    Xai(xai::XaiHeaderPolicy),
}

impl ProviderHeaderPolicy for ProviderPolicy {
    fn apply_headers(
        &self,
        shaped: &mut ShapedRequest,
        credential: ResolvedCredential,
    ) -> Result<(), SignerError> {
        match self {
            Self::Openai(p) => p.apply_headers(shaped, credential),
            Self::Gemini(p) => p.apply_headers(shaped, credential),
            Self::Xai(p) => p.apply_headers(shaped, credential),
        }
    }
}

/// Signs requests for OpenAI-, Gemini-, and xAI-compatible upstreams.
///
/// Downstream credential headers are stripped before injecting the configured
/// upstream credential. Request bodies and unrelated headers are preserved.
#[derive(Clone)]
pub struct ProviderKeySigner {
    kind: ProviderKeyKind,
    inner: ComposableSigner<ProviderPolicy, NoopRewriter>,
}

impl ProviderKeySigner {
    /// Builds a provider signer with a prebuilt, sensitive header value.
    pub fn new(kind: ProviderKeyKind, api_key: &str) -> Result<Self, SignerError> {
        let (policy, auth) = match kind {
            ProviderKeyKind::Openai | ProviderKeyKind::Muse => (
                ProviderPolicy::Openai(openai::OpenaiHeaderPolicy),
                AuthMaterial::static_bearer(
                    api_key,
                    "provider api key is not a valid header value",
                )?,
            ),
            ProviderKeyKind::Gemini => {
                let mut gemini_bearer_value =
                    http::HeaderValue::from_str(&format!("Bearer {api_key}")).map_err(|_| {
                        SignerError::SigningFailed {
                            reason: "provider api key is not a valid bearer header value"
                                .to_owned(),
                        }
                    })?;
                gemini_bearer_value.set_sensitive(true);
                (
                    ProviderPolicy::Gemini(gemini::GeminiHeaderPolicy {
                        static_openai_compat_bearer: Some(gemini_bearer_value),
                    }),
                    AuthMaterial::static_api_key(
                        api_key,
                        "provider api key is not a valid header value",
                    )?,
                )
            }
            ProviderKeyKind::Xai => (
                ProviderPolicy::Xai(xai::XaiHeaderPolicy {
                    default_client_version: false,
                }),
                AuthMaterial::static_bearer(
                    api_key,
                    "provider api key is not a valid header value",
                )?,
            ),
            ProviderKeyKind::XaiOauth => (
                ProviderPolicy::Xai(xai::XaiHeaderPolicy {
                    default_client_version: true,
                }),
                AuthMaterial::static_bearer(
                    api_key,
                    "provider api key is not a valid header value",
                )?,
            ),
        };
        Ok(Self {
            kind,
            inner: ComposableSigner::new("ProviderKeySigner", auth, policy, NoopRewriter),
        })
    }

    /// Builds a provider signer backed by a dynamic bearer credential source (e.g., WIF).
    pub fn new_dynamic(
        kind: ProviderKeyKind,
        source: Arc<dyn DynamicCredentialSource>,
    ) -> Result<Self, SignerError> {
        let policy = match kind {
            ProviderKeyKind::Openai => ProviderPolicy::Openai(openai::OpenaiHeaderPolicy),
            ProviderKeyKind::Gemini => ProviderPolicy::Gemini(gemini::GeminiHeaderPolicy {
                static_openai_compat_bearer: None,
            }),
            ProviderKeyKind::Xai | ProviderKeyKind::XaiOauth => {
                return Err(SignerError::SigningFailed {
                    reason: "xAI does not support dynamic bearer credential sources".to_owned(),
                });
            }
            ProviderKeyKind::Muse => {
                return Err(SignerError::SigningFailed {
                    reason: "Muse does not support dynamic bearer credential sources".to_owned(),
                });
            }
        };
        Ok(Self {
            kind,
            inner: ComposableSigner::new(
                "ProviderKeySigner",
                AuthMaterial::Dynamic(source),
                policy,
                NoopRewriter,
            ),
        })
    }
}

impl fmt::Debug for ProviderKeySigner {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProviderKeySigner")
            .field("kind", &self.kind)
            .field("credential", &"[REDACTED]")
            .finish()
    }
}

#[async_trait]
impl Signer for ProviderKeySigner {
    async fn sign(
        &self,
        mut shaped: ShapedRequest,
        capability: &mut SigningCapability,
    ) -> Result<SignedRequest, SignerError> {
        if self.kind == ProviderKeyKind::Gemini {
            gemini::ensure_gemini_stream_alt_sse(&mut shaped);
        }
        self.inner.sign(shaped, capability).await
    }

    async fn on_unauthorized(&self, err: &UpstreamError) -> RetryDecision {
        self.inner.on_unauthorized(err).await
    }

    fn scrub_secrets<'a>(&self, text: &'a str) -> Cow<'a, str> {
        self.inner.scrub_secrets(text)
    }
}

/// Hands out one prebuilt [`ProviderKeySigner`].
#[derive(Clone)]
pub struct ProviderKeySignerFactory {
    signer: Arc<ProviderKeySigner>,
}

impl ProviderKeySignerFactory {
    /// Builds a provider signer factory for `api_key`.
    pub fn new(kind: ProviderKeyKind, api_key: &str) -> Result<Self, SignerError> {
        Ok(Self {
            signer: Arc::new(ProviderKeySigner::new(kind, api_key)?),
        })
    }
}

impl fmt::Debug for ProviderKeySignerFactory {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProviderKeySignerFactory")
            .field("credential", &"[REDACTED]")
            .finish()
    }
}

#[async_trait]
impl SignerFactory for ProviderKeySignerFactory {
    async fn build(&self, _upstream: &Upstream) -> Result<Arc<dyn Signer>, SignerError> {
        let signer: Arc<dyn Signer> = self.signer.clone();
        Ok(signer)
    }
}
