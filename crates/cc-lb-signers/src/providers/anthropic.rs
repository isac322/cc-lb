use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use cc_lb_domain::{ANTHROPIC_WORKSPACE_ID_HEADER, Upstream};
use cc_lb_upstream::{
    DynamicCredentialSource, RetryDecision, ShapedRequest, SignedRequest, Signer, SignerError,
    SignerFactory, SigningCapability, UpstreamError,
};
use http::header::{AUTHORIZATION, HeaderValue};

use crate::composable::{
    AuthMaterial, ComposableSigner, NoopRewriter, ProviderHeaderPolicy, ResolvedCredential,
};

const API_KEY_HEADER: &str = "x-api-key";

#[derive(Clone, Debug)]
pub struct AnthropicHeaderPolicy {
    pub workspace_header: Option<HeaderValue>,
    pub bearer_extra_beta: Option<HeaderValue>,
}

impl ProviderHeaderPolicy for AnthropicHeaderPolicy {
    fn extra_strip_headers(&self) -> &'static [&'static str] {
        // Cloudflare edge rejects Anthropic requests carrying an inbound `request-id` header.
        &["request-id"]
    }

    fn apply_headers(
        &self,
        shaped: &mut ShapedRequest,
        credential: ResolvedCredential,
    ) -> Result<(), SignerError> {
        let headers = shaped.headers_mut();
        if credential.is_dynamic_bearer {
            headers.insert(AUTHORIZATION, credential.header_value);
            if let Some(beta) = &self.bearer_extra_beta {
                append_anthropic_beta(headers, beta);
            }
        } else {
            headers.insert(API_KEY_HEADER, credential.header_value);
        }
        // The workspace is upstream configuration: a downstream caller can
        // never choose it. `insert` replaces every downstream value.
        match &self.workspace_header {
            Some(workspace) => {
                headers.insert(ANTHROPIC_WORKSPACE_ID_HEADER, workspace.clone());
            }
            None => {
                headers.remove(ANTHROPIC_WORKSPACE_ID_HEADER);
            }
        }
        Ok(())
    }
}

fn append_anthropic_beta(headers: &mut http::HeaderMap, required_beta: &HeaderValue) {
    let Ok(required) = required_beta.to_str() else {
        return;
    };
    let already_present = headers
        .get_all("anthropic-beta")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|token| token.trim() == required);
    if !already_present {
        headers.append("anthropic-beta", required_beta.clone());
    }
}

/// Signs requests for one Anthropic API-key or dynamic WIF bearer upstream.
///
/// Static outbound header values are built once at construction.
#[derive(Clone)]
pub struct AnthropicKeySigner {
    inner: ComposableSigner<AnthropicHeaderPolicy, NoopRewriter>,
}

impl AnthropicKeySigner {
    /// Builds a signer for `api_key`, acting in `workspace_id` when one is set.
    pub fn new(api_key: &str, workspace_id: Option<&str>) -> Result<Self, SignerError> {
        let auth =
            AuthMaterial::static_api_key(api_key, "anthropic api key is not a valid header value")?;
        let workspace_header = parse_workspace_header(workspace_id)?;
        Ok(Self {
            inner: ComposableSigner::new(
                "AnthropicKeySigner",
                auth,
                AnthropicHeaderPolicy {
                    workspace_header,
                    bearer_extra_beta: None,
                },
                NoopRewriter,
            ),
        })
    }

    /// Builds a dynamic bearer signer for Anthropic (used by WIF).
    pub fn new_dynamic(
        source: Arc<dyn DynamicCredentialSource>,
        workspace_id: Option<&str>,
        bearer_extra_beta: Option<&str>,
    ) -> Result<Self, SignerError> {
        let workspace_header = parse_workspace_header(workspace_id)?;
        let bearer_extra_beta = bearer_extra_beta
            .map(|beta| {
                HeaderValue::from_str(beta).map_err(|_| SignerError::SigningFailed {
                    reason: "anthropic beta header is not a valid header value".to_owned(),
                })
            })
            .transpose()?;
        Ok(Self {
            inner: ComposableSigner::new(
                "AnthropicKeySigner",
                AuthMaterial::Dynamic(source),
                AnthropicHeaderPolicy {
                    workspace_header,
                    bearer_extra_beta,
                },
                NoopRewriter,
            ),
        })
    }
}

fn parse_workspace_header(workspace_id: Option<&str>) -> Result<Option<HeaderValue>, SignerError> {
    workspace_id
        .map(|id| {
            HeaderValue::from_str(id).map_err(|_| SignerError::SigningFailed {
                reason: "anthropic workspace id is not a valid header value".to_owned(),
            })
        })
        .transpose()
}

impl fmt::Debug for AnthropicKeySigner {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AnthropicKeySigner")
            .field("credential", &"[REDACTED]")
            .finish()
    }
}

#[async_trait]
impl Signer for AnthropicKeySigner {
    async fn sign(
        &self,
        shaped: ShapedRequest,
        capability: &mut SigningCapability,
    ) -> Result<SignedRequest, SignerError> {
        self.inner.sign(shaped, capability).await
    }

    async fn on_unauthorized(&self, err: &UpstreamError) -> RetryDecision {
        self.inner.on_unauthorized(err).await
    }

    fn scrub_secrets<'a>(&self, text: &'a str) -> Cow<'a, str> {
        self.inner.scrub_secrets(text)
    }
}

/// Hands out one prebuilt [`AnthropicKeySigner`]; `build` is a refcount bump.
#[derive(Clone)]
pub struct AnthropicKeySignerFactory {
    signer: Arc<AnthropicKeySigner>,
}

impl AnthropicKeySignerFactory {
    /// Builds the signer for `api_key`, acting in `workspace_id` when one is set.
    pub fn new(api_key: &str, workspace_id: Option<&str>) -> Result<Self, SignerError> {
        Ok(Self {
            signer: Arc::new(AnthropicKeySigner::new(api_key, workspace_id)?),
        })
    }
}

impl fmt::Debug for AnthropicKeySignerFactory {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AnthropicKeySignerFactory")
            .field("credential", &"[REDACTED]")
            .finish()
    }
}

#[async_trait]
impl SignerFactory for AnthropicKeySignerFactory {
    async fn build(&self, _upstream: &Upstream) -> Result<Arc<dyn Signer>, SignerError> {
        let signer: Arc<dyn Signer> = self.signer.clone();
        Ok(signer)
    }
}
