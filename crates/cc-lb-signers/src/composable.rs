use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use cc_lb_upstream::{
    CoarseMintError, DynamicCredentialSource, RetryDecision, ShapedRequest, SignedRequest, Signer,
    SignerError, SigningCapability, UpstreamError, scrub_secret, scrub_url_query_api_key,
};
use http::HeaderMap;
use http::header::HeaderValue;
use secrecy::{ExposeSecret, SecretString};

/// Removes inbound credential headers before injecting upstream credentials.
pub fn strip_provider_credential_headers(headers: &mut HeaderMap) {
    for name in [
        "authorization",
        "x-api-key",
        "x-goog-api-key",
        "api-key",
        "x-openai-actor-authorization",
        "x-goog-user-project",
        "x-goog-iam-authorization-token",
        "x-goog-iam-authority-selector",
        "x-vertex-ai-llm-request-type",
        "x-vertex-ai-llm-shared-request-type",
    ] {
        headers.remove(name);
    }
}

/// Static vs dynamic credential material used by [`ComposableSigner`].
#[derive(Clone)]
pub enum AuthMaterial {
    /// Pre-validated static header credential (API key or static bearer).
    StaticSecret {
        raw: SecretString,
        header_value: HeaderValue,
    },
    /// Dynamically minted short-lived bearer token backed by a process-local cache.
    Dynamic(Arc<dyn DynamicCredentialSource>),
}

impl AuthMaterial {
    pub fn static_api_key(secret: &str, reason: &'static str) -> Result<Self, SignerError> {
        let mut header_value =
            HeaderValue::from_str(secret).map_err(|_| SignerError::SigningFailed {
                reason: reason.to_owned(),
            })?;
        header_value.set_sensitive(true);
        Ok(Self::StaticSecret {
            raw: SecretString::new(Box::from(secret)),
            header_value,
        })
    }

    pub fn static_bearer(secret: &str, reason: &'static str) -> Result<Self, SignerError> {
        let mut header_value =
            HeaderValue::from_str(&format!("Bearer {secret}")).map_err(|_| {
                SignerError::SigningFailed {
                    reason: reason.to_owned(),
                }
            })?;
        header_value.set_sensitive(true);
        Ok(Self::StaticSecret {
            raw: SecretString::new(Box::from(secret)),
            header_value,
        })
    }
}

impl fmt::Debug for AuthMaterial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Resolved credential ready for header injection into one outbound request.
pub struct ResolvedCredential {
    pub header_value: HeaderValue,
    pub is_dynamic_bearer: bool,
    pub quota_project: Option<String>,
}

/// Provider-specific header injection contract applied after rewriting and URL scrubbing.
pub trait ProviderHeaderPolicy: Send + Sync + fmt::Debug {
    fn extra_strip_headers(&self) -> &'static [&'static str] {
        &[]
    }

    fn apply_headers(
        &self,
        shaped: &mut ShapedRequest,
        credential: ResolvedCredential,
    ) -> Result<(), SignerError>;
}

/// Optional request-shape transformation applied before credential resolution.
///
/// Any returned headers are injected after [`strip_provider_credential_headers`]
/// so rewriters can emit provider control headers (such as Vertex PayGo shared
/// request type) while still blocking client spoofing.
pub trait RequestRewriter: Send + Sync + fmt::Debug {
    fn rewrite(
        &self,
        shaped: &mut ShapedRequest,
    ) -> Result<Vec<(&'static str, HeaderValue)>, SignerError>;
}

/// Unified signer combining URL/body rewriting, credential resolution, and header policy.
pub struct ComposableSigner<P: ProviderHeaderPolicy, R: RequestRewriter = NoopRewriter> {
    name: &'static str,
    auth: AuthMaterial,
    policy: P,
    rewriter: R,
    attempted_token_id: Arc<AtomicU64>,
}

impl<P: ProviderHeaderPolicy + Clone, R: RequestRewriter + Clone> Clone for ComposableSigner<P, R> {
    fn clone(&self) -> Self {
        Self {
            name: self.name,
            auth: self.auth.clone(),
            policy: self.policy.clone(),
            rewriter: self.rewriter.clone(),
            attempted_token_id: Arc::new(AtomicU64::new(
                self.attempted_token_id.load(Ordering::Relaxed),
            )),
        }
    }
}

impl<P: ProviderHeaderPolicy, R: RequestRewriter> fmt::Debug for ComposableSigner<P, R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct(self.name)
            .field("policy", &self.policy)
            .field("credential", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct NoopRewriter;

impl RequestRewriter for NoopRewriter {
    fn rewrite(
        &self,
        _shaped: &mut ShapedRequest,
    ) -> Result<Vec<(&'static str, HeaderValue)>, SignerError> {
        Ok(Vec::new())
    }
}

impl<P: ProviderHeaderPolicy, R: RequestRewriter> ComposableSigner<P, R> {
    pub fn new(name: &'static str, auth: AuthMaterial, policy: P, rewriter: R) -> Self {
        Self {
            name,
            auth,
            policy,
            rewriter,
            attempted_token_id: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn policy(&self) -> &P {
        &self.policy
    }

    async fn resolve_credential(&self, path: &str) -> Result<ResolvedCredential, SignerError> {
        match &self.auth {
            AuthMaterial::StaticSecret { header_value, .. } => Ok(ResolvedCredential {
                header_value: header_value.clone(),
                is_dynamic_bearer: false,
                quota_project: None,
            }),
            AuthMaterial::Dynamic(source) => {
                let bearer = source.credential().await.map_err(|err| match err {
                    CoarseMintError::Terminal { reason } => SignerError::MissingCredentials {
                        reason: reason.to_owned(),
                    },
                    other => SignerError::SigningFailed {
                        reason: format!("could not mint upstream access token ({other})"),
                    },
                })?;
                if bearer.scope_denies(path) {
                    return Err(SignerError::MissingCredentials {
                        reason: "credential scope excludes this operation".to_owned(),
                    });
                }
                self.attempted_token_id
                    .store(bearer.id(), Ordering::Relaxed);
                Ok(ResolvedCredential {
                    header_value: bearer.into_header(),
                    is_dynamic_bearer: true,
                    quota_project: source.quota_project().map(str::to_owned),
                })
            }
        }
    }
}

#[async_trait]
impl<P, R> Signer for ComposableSigner<P, R>
where
    P: ProviderHeaderPolicy + Clone + 'static,
    R: RequestRewriter + Clone + 'static,
{
    async fn sign(
        &self,
        mut shaped: ShapedRequest,
        capability: &mut SigningCapability,
    ) -> Result<SignedRequest, SignerError> {
        let mut url = shaped.url().clone();
        scrub_url_query_api_key(&mut url);
        shaped.set_url(url);
        let derived_headers = self.rewriter.rewrite(&mut shaped)?;
        let credential = self.resolve_credential(shaped.url().path()).await?;
        let headers = shaped.headers_mut();
        strip_provider_credential_headers(headers);
        for extra in self.policy.extra_strip_headers() {
            headers.remove(*extra);
        }
        self.policy.apply_headers(&mut shaped, credential)?;
        let headers = shaped.headers_mut();
        for (name, value) in derived_headers {
            headers.insert(name, value);
        }
        Ok(SignedRequest::from_shaped(shaped, capability))
    }

    async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
        if let AuthMaterial::Dynamic(source) = &self.auth {
            let token_id = self.attempted_token_id.load(Ordering::Relaxed);
            if token_id != 0 && source.invalidate_if_current(token_id) {
                return RetryDecision::Refresh {
                    new_signer: Arc::new(self.clone()),
                };
            }
        }
        RetryDecision::Fail
    }

    fn scrub_secrets<'a>(&self, text: &'a str) -> Cow<'a, str> {
        match &self.auth {
            AuthMaterial::StaticSecret { raw, .. } => scrub_secret(raw.expose_secret(), text),
            AuthMaterial::Dynamic(source) => source.scrub_secrets(text),
        }
    }
}
