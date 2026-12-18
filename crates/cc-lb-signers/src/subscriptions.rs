use std::borrow::Cow;
use std::fmt;

use async_trait::async_trait;
use bytes::Bytes;
use cc_lb_clock::{Clock, ClockHandle, unix_secs};
use cc_lb_oauth_protocol::{
    GeminiOAuthOperation, GeminiOAuthProfile, GeminiOAuthTarget, resolve_gemini_oauth_target,
};
use cc_lb_upstream::{
    GeminiEnvelopeRequest, RetryDecision, ShapedRequest, SignedRequest, Signer, SignerError,
    SigningCapability, UpstreamError, scrub_secret, scrub_url_query_api_key,
};
use http::header::{AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, HeaderValue, USER_AGENT};
use secrecy::{ExposeSecret, SecretString};
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;

pub use cc_lb_oauth_protocol::XAI_GROK_CLIENT_VERSION;

use crate::composable::strip_provider_credential_headers;
use crate::providers::{ProviderKeyKind, ProviderKeySigner};

const LEGACY_DAILY_USER_AGENT: &str =
    "antigravity/hub/2.19.1 (aidev_client; os_type=darwin; arch=arm64; cl=963137146)";

fn check_access_token_expiry(
    expires_at_unix_secs: Option<u64>,
    never_refresh: bool,
    clock: &dyn Clock,
) -> Result<(), SignerError> {
    let skew = if never_refresh { 0 } else { 30 };
    if expires_at_unix_secs
        .is_some_and(|deadline| deadline <= unix_secs(clock.now()).saturating_add(skew))
    {
        return Err(if never_refresh {
            SignerError::SigningFailed {
                reason: "oauth access token expired; reauthorization required".to_owned(),
            }
        } else {
            SignerError::ExpiredToken {
                reason: "oauth access token expired".to_owned(),
            }
        });
    }
    Ok(())
}

/// Signs Grok subscription requests with an expiring bearer token.
#[derive(Clone)]
pub struct XaiSubscriptionSigner {
    signer: ProviderKeySigner,
    expires_at_unix_secs: u64,
    never_refresh: bool,
    clock: ClockHandle,
}

impl XaiSubscriptionSigner {
    /// Builds a bearer signer for one xAI OAuth token generation.
    pub fn new(
        access_token: &str,
        expires_at_unix_secs: u64,
        never_refresh: bool,
        clock: ClockHandle,
    ) -> Result<Self, SignerError> {
        Ok(Self {
            signer: ProviderKeySigner::new(ProviderKeyKind::XaiOauth, access_token)?,
            expires_at_unix_secs,
            never_refresh,
            clock,
        })
    }
}

#[async_trait]
impl Signer for XaiSubscriptionSigner {
    async fn sign(
        &self,
        shaped: ShapedRequest,
        capability: &mut SigningCapability,
    ) -> Result<SignedRequest, SignerError> {
        check_access_token_expiry(
            Some(self.expires_at_unix_secs),
            self.never_refresh,
            self.clock.as_ref(),
        )?;
        self.signer.sign(shaped, capability).await
    }

    async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
        RetryDecision::Fail
    }

    fn scrub_secrets<'a>(&self, text: &'a str) -> Cow<'a, str> {
        self.signer.scrub_secrets(text)
    }
}

/// Signs requests for an OpenAI ChatGPT subscription upstream.
///
/// The configured access token replaces downstream credential headers. The
/// request body and unrelated headers are preserved.
#[derive(Clone)]
pub struct OpenaiSubscriptionSigner {
    access_token: SecretString,
    authorization_header: HeaderValue,
    account_header: Option<HeaderValue>,
    expires_at_unix_secs: Option<u64>,
    never_refresh: bool,
    clock: ClockHandle,
    oauth_token_generation: Option<u64>,
}

impl OpenaiSubscriptionSigner {
    /// Attaches the stored OAuth token generation of this signer's credential
    /// to every request it signs.
    #[must_use]
    pub fn with_oauth_token_generation(mut self, generation: u64) -> Self {
        self.oauth_token_generation = Some(generation);
        self
    }

    /// Builds a signer for an access-only credential.
    pub fn new(
        access_token: &str,
        account_id: Option<&str>,
        expires_at_unix_secs: Option<u64>,
        clock: ClockHandle,
    ) -> Result<Self, SignerError> {
        Self::new_with_policy(access_token, account_id, expires_at_unix_secs, true, clock)
    }

    /// Builds a signer for a rotating OAuth credential.
    pub fn new_refreshing(
        access_token: &str,
        account_id: Option<&str>,
        expires_at_unix_secs: u64,
        clock: ClockHandle,
    ) -> Result<Self, SignerError> {
        Self::new_with_policy(
            access_token,
            account_id,
            Some(expires_at_unix_secs),
            false,
            clock,
        )
    }

    fn new_with_policy(
        access_token: &str,
        account_id: Option<&str>,
        expires_at_unix_secs: Option<u64>,
        never_refresh: bool,
        clock: ClockHandle,
    ) -> Result<Self, SignerError> {
        let mut authorization_header = HeaderValue::from_str(&format!("Bearer {access_token}"))
            .map_err(|_| SignerError::SigningFailed {
                reason: "openai access token is not a valid header value".to_owned(),
            })?;
        authorization_header.set_sensitive(true);
        let account_header = account_id
            .map(|account_id| {
                HeaderValue::from_str(account_id).map_err(|_| SignerError::SigningFailed {
                    reason: "openai account id is not a valid header value".to_owned(),
                })
            })
            .transpose()?;
        Ok(Self {
            access_token: SecretString::new(Box::from(access_token)),
            authorization_header,
            account_header,
            expires_at_unix_secs,
            never_refresh,
            clock,
            oauth_token_generation: None,
        })
    }
}

impl fmt::Debug for OpenaiSubscriptionSigner {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OpenaiSubscriptionSigner")
            .field("credential", &"[REDACTED]")
            .finish()
    }
}

#[async_trait]
impl Signer for OpenaiSubscriptionSigner {
    async fn sign(
        &self,
        mut shaped: ShapedRequest,
        capability: &mut SigningCapability,
    ) -> Result<SignedRequest, SignerError> {
        check_access_token_expiry(
            self.expires_at_unix_secs,
            self.never_refresh,
            self.clock.as_ref(),
        )?;
        let headers = shaped.headers_mut();
        strip_provider_credential_headers(headers);
        headers.insert(AUTHORIZATION, self.authorization_header.clone());
        match &self.account_header {
            Some(account) => {
                headers.insert("ChatGPT-Account-ID", account.clone());
            }
            None => {
                headers.remove("ChatGPT-Account-ID");
            }
        }
        let signed = SignedRequest::from_shaped(shaped, capability);
        Ok(match self.oauth_token_generation {
            Some(generation) => signed.with_oauth_token_generation(generation),
            None => signed,
        })
    }

    async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
        RetryDecision::Fail
    }

    fn scrub_secrets<'a>(&self, text: &'a str) -> Cow<'a, str> {
        scrub_secret(self.access_token.expose_secret(), text)
    }
}

/// Signs requests for a Gemini Code Assist subscription upstream.
#[derive(Clone)]
pub struct GeminiSubscriptionSigner {
    access_token: SecretString,
    authorization_header: HeaderValue,
    project_id: Option<String>,
    expires_at_unix_secs: Option<u64>,
    never_refresh: bool,
    clock: ClockHandle,
    content_target: GeminiOAuthTarget,
    antigravity: Option<AntigravityRequestProfile>,
    catalog_endpoint: Option<Url>,
}

#[derive(Clone)]
struct AntigravityRequestProfile {
    user_agent: HeaderValue,
    content_type: HeaderValue,
}

impl GeminiSubscriptionSigner {
    pub fn with_catalog_endpoint(mut self, endpoint: Url) -> Self {
        self.catalog_endpoint = Some(endpoint);
        self
    }

    pub fn new(
        access_token: &str,
        project_id: Option<&str>,
        expires_at_unix_secs: Option<u64>,
        clock: ClockHandle,
    ) -> Result<Self, SignerError> {
        Self::new_with_policy(access_token, project_id, expires_at_unix_secs, true, clock)
    }

    #[cfg(test)]
    pub fn new_refreshing(
        access_token: &str,
        project_id: Option<&str>,
        expires_at_unix_secs: u64,
        clock: ClockHandle,
    ) -> Result<Self, SignerError> {
        Self::new_with_policy(
            access_token,
            project_id,
            Some(expires_at_unix_secs),
            false,
            clock,
        )
    }

    fn new_with_policy(
        access_token: &str,
        project_id: Option<&str>,
        expires_at_unix_secs: Option<u64>,
        never_refresh: bool,
        clock: ClockHandle,
    ) -> Result<Self, SignerError> {
        let target = resolve_gemini_oauth_target(
            GeminiOAuthProfile::GeminiCli,
            None,
            None,
            None,
            GeminiOAuthOperation::GenerateContent,
        )
        .map_err(|_| SignerError::SigningFailed {
            reason: "Gemini Code Assist URL is invalid".to_owned(),
        })?;
        Self::new_with_target_policy(
            access_token,
            project_id,
            expires_at_unix_secs,
            never_refresh,
            clock,
            target,
        )
    }

    fn new_with_target_policy(
        access_token: &str,
        project_id: Option<&str>,
        expires_at_unix_secs: Option<u64>,
        never_refresh: bool,
        clock: ClockHandle,
        content_target: GeminiOAuthTarget,
    ) -> Result<Self, SignerError> {
        let mut authorization_header = HeaderValue::from_str(&format!("Bearer {access_token}"))
            .map_err(|_| SignerError::SigningFailed {
                reason: "gemini access token is not a valid header value".to_owned(),
            })?;
        authorization_header.set_sensitive(true);
        Ok(Self {
            access_token: SecretString::new(Box::from(access_token)),
            authorization_header,
            project_id: project_id.map(str::to_owned),
            expires_at_unix_secs,
            never_refresh,
            clock,
            content_target,
            antigravity: None,
            catalog_endpoint: None,
        })
    }

    pub fn new_for_target(
        access_token: &str,
        project_id: Option<&str>,
        expires_at_unix_secs: Option<u64>,
        clock: ClockHandle,
        target: GeminiOAuthTarget,
    ) -> Result<Self, SignerError> {
        Self::new_with_target_policy(
            access_token,
            project_id,
            expires_at_unix_secs,
            true,
            clock,
            target,
        )
    }

    pub fn new_refreshing_for_target(
        access_token: &str,
        project_id: Option<&str>,
        expires_at_unix_secs: u64,
        clock: ClockHandle,
        target: GeminiOAuthTarget,
    ) -> Result<Self, SignerError> {
        Self::new_with_target_policy(
            access_token,
            project_id,
            Some(expires_at_unix_secs),
            false,
            clock,
            target,
        )
    }

    pub fn with_antigravity_user_agent(mut self, user_agent: &str) -> Result<Self, SignerError> {
        let user_agent =
            HeaderValue::from_str(user_agent).map_err(|_| SignerError::SigningFailed {
                reason: "antigravity user agent is not a valid header value".to_owned(),
            })?;
        self.antigravity = Some(AntigravityRequestProfile {
            user_agent,
            content_type: HeaderValue::from_static("application/json"),
        });
        Ok(self)
    }

    #[cfg(test)]
    pub fn new_antigravity(
        access_token: &str,
        project_id: Option<&str>,
        expires_at_unix_secs: Option<u64>,
        clock: ClockHandle,
        code_assist_url: &str,
        user_agent: &str,
    ) -> Result<Self, SignerError> {
        Self::new_antigravity_with_policy(
            access_token,
            project_id,
            expires_at_unix_secs,
            true,
            clock,
            code_assist_url,
            user_agent,
        )
    }

    #[cfg(test)]
    pub fn new_antigravity_refreshing(
        access_token: &str,
        project_id: Option<&str>,
        expires_at_unix_secs: u64,
        clock: ClockHandle,
        code_assist_url: &str,
        user_agent: &str,
    ) -> Result<Self, SignerError> {
        Self::new_antigravity_with_policy(
            access_token,
            project_id,
            Some(expires_at_unix_secs),
            false,
            clock,
            code_assist_url,
            user_agent,
        )
    }

    #[cfg(test)]
    fn new_antigravity_with_policy(
        access_token: &str,
        project_id: Option<&str>,
        expires_at_unix_secs: Option<u64>,
        never_refresh: bool,
        clock: ClockHandle,
        code_assist_url: &str,
        user_agent: &str,
    ) -> Result<Self, SignerError> {
        let base_url = Url::parse(code_assist_url).map_err(|_| SignerError::SigningFailed {
            reason: "antigravity Code Assist URL is invalid".to_owned(),
        })?;
        let target = resolve_gemini_oauth_target(
            GeminiOAuthProfile::Antigravity,
            None,
            Some(&base_url),
            None,
            GeminiOAuthOperation::GenerateContent,
        )
        .map_err(|_| SignerError::SigningFailed {
            reason: "antigravity Code Assist URL is invalid".to_owned(),
        })?;
        Self::new_with_target_policy(
            access_token,
            project_id,
            expires_at_unix_secs,
            never_refresh,
            clock,
            target,
        )?
        .with_antigravity_user_agent(user_agent)
    }
}

fn antigravity_thinking_tier(request: &Value) -> Option<&'static str> {
    let generation = request
        .get("generationConfig")
        .or_else(|| request.get("generation_config"))?;
    let thinking = generation
        .get("thinkingConfig")
        .or_else(|| generation.get("thinking_config"))?;
    let level = thinking
        .get("thinkingLevel")
        .or_else(|| thinking.get("thinking_level"))?
        .as_str()?;
    ["low", "medium", "high", "xhigh"]
        .into_iter()
        .find(|tier| level.eq_ignore_ascii_case(tier))
}

fn qualify_antigravity_tiered_model(raw_model: &str, request: &Value) -> Option<String> {
    let candidate = raw_model.strip_prefix("models/").unwrap_or(raw_model);
    if !ANTIGRAVITY_TIERED_FAMILIES.contains(&candidate) {
        return None;
    }
    let tier = antigravity_thinking_tier(request)?;
    Some(format!("{candidate}-{tier}"))
}

const ANTIGRAVITY_TIERED_FAMILIES: [&str; 7] = [
    "gemini-3.8-flash",
    "gemini-3.7-flash",
    "gemini-3.6-flash",
    "gemini-3.1-pro",
    "gemini-4-carbon",
    "gemini-4-argon",
    "gemini-4-hydrogen",
];

fn wrap_gemini_code_assist_request(
    shaped: &mut ShapedRequest,
    project_id: Option<&str>,
    antigravity: Option<&AntigravityRequestProfile>,
    target: &GeminiOAuthTarget,
) -> Result<bool, SignerError> {
    let path = shaped.url().path();
    let is_stream =
        path == "/v1internal:streamGenerateContent" || path.ends_with(":streamGenerateContent");
    let is_generate = path == "/v1internal:generateContent" || path.ends_with(":generateContent");
    let is_count = path == "/v1internal:countTokens" || path.ends_with(":countTokens");
    if !is_stream && !is_generate && !is_count {
        return Ok(false);
    }

    let original =
        serde_json::from_slice::<Value>(shaped.body()).map_err(|_| SignerError::SigningFailed {
            reason: "Gemini Code Assist request body must be valid JSON".to_owned(),
        })?;
    let model = path
        .strip_prefix("/v1beta/models/")
        .or_else(|| path.strip_prefix("/v1/models/"))
        .and_then(|model_path| {
            model_path
                .strip_suffix(":generateContent")
                .or_else(|| model_path.strip_suffix(":streamGenerateContent"))
                .or_else(|| model_path.strip_suffix(":countTokens"))
        })
        .or_else(|| original.get("model").and_then(Value::as_str))
        .or_else(|| {
            original
                .get("generateContentRequest")
                .and_then(|request| request.get("model"))
                .and_then(Value::as_str)
        })
        .map(|model| model.strip_prefix("models/").unwrap_or(model).to_owned())
        .ok_or_else(|| SignerError::SigningFailed {
            reason: "Gemini Code Assist request has no model".to_owned(),
        })?;

    let mut envelope = if is_count {
        let model = Value::String(format!("models/{model}"));
        let request = if original.get("model").is_none()
            && let Some(request) = original.get("request").and_then(Value::as_object)
        {
            let mut request = request.clone();
            request.insert("model".to_owned(), model);
            Value::Object(request)
        } else if let Some(inner) = original
            .get("generateContentRequest")
            .and_then(Value::as_object)
        {
            let mut inner = inner.clone();
            inner.insert("model".to_owned(), model);
            Value::Object(inner)
        } else if let Some(mut object) = original.as_object().cloned() {
            object.remove("project");
            object.insert("model".to_owned(), model);
            Value::Object(object)
        } else {
            return Err(SignerError::SigningFailed {
                reason: "Gemini Code Assist countTokens request must be a JSON object".to_owned(),
            });
        };
        json!({ "request": request })
    } else {
        let already_wrapped = original.get("request").is_some() && original.get("model").is_some();
        if already_wrapped {
            let mut envelope = original;
            if let Some(project_id) = project_id {
                envelope["project"] = Value::String(project_id.to_owned());
            }
            envelope
        } else {
            let project = project_id
                .map(|project_id| Value::String(project_id.to_owned()))
                .or_else(|| original.get("project").cloned());
            match project {
                Some(project) => json!({
                    "model": model,
                    "project": project,
                    "request": original,
                }),
                None => json!({
                    "model": model,
                    "request": original,
                }),
            }
        }
    };
    if antigravity.is_some()
        && !is_count
        && let Some(envelope) = envelope.as_object_mut()
    {
        if let Some(model) = envelope.get("model").and_then(Value::as_str)
            && let Some(request) = envelope.get("request")
            && let Some(qualified_model) = qualify_antigravity_tiered_model(model, request)
        {
            envelope.insert("model".to_owned(), Value::String(qualified_model));
        }
        envelope.insert(
            "userAgent".to_owned(),
            Value::String("antigravity".to_owned()),
        );
        let has_request_id = envelope
            .get("requestId")
            .and_then(Value::as_str)
            .is_some_and(|id| !id.is_empty());
        if !has_request_id {
            envelope.insert(
                "requestId".to_owned(),
                Value::String(format!("agent-{}", Uuid::new_v4())),
            );
        }
    }
    let body = serde_json::to_vec(&envelope).map_err(|_| SignerError::SigningFailed {
        reason: "Gemini Code Assist request could not be serialized".to_owned(),
    })?;
    let is_antigravity_host = shaped.url().host_str() == Some("daily-cloudcode-pa.googleapis.com");
    let operation = if is_stream {
        GeminiOAuthOperation::StreamGenerateContent
    } else if is_count {
        GeminiOAuthOperation::CountTokens
    } else {
        GeminiOAuthOperation::GenerateContent
    };
    let mut url = target.endpoint_for(operation);
    url.set_query(shaped.url().query());
    scrub_url_query_api_key(&mut url);
    if is_stream
        && !url.query().is_some_and(|query| {
            query
                .split('&')
                .any(|pair| pair == "alt" || pair.starts_with("alt="))
        })
    {
        url.query_pairs_mut().append_pair("alt", "sse");
    }
    shaped.set_url(url);
    shaped.set_body(Bytes::from(body));
    let headers = shaped.headers_mut();
    headers.remove(CONTENT_LENGTH);
    if antigravity.is_none() && is_antigravity_host {
        let keep_existing_ua = headers
            .get(USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ua| ua.starts_with("antigravity/") || ua.starts_with("GeminiCLI/"));
        if !keep_existing_ua {
            headers.insert(
                USER_AGENT,
                HeaderValue::from_static(LEGACY_DAILY_USER_AGENT),
            );
        }
    }
    Ok(true)
}

impl fmt::Debug for GeminiSubscriptionSigner {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("GeminiSubscriptionSigner")
            .field("credential", &"[REDACTED]")
            .finish()
    }
}

#[async_trait]
impl Signer for GeminiSubscriptionSigner {
    async fn sign(
        &self,
        mut shaped: ShapedRequest,
        capability: &mut SigningCapability,
    ) -> Result<SignedRequest, SignerError> {
        check_access_token_expiry(
            self.expires_at_unix_secs,
            self.never_refresh,
            self.clock.as_ref(),
        )?;
        if shaped.method() == http::Method::GET
            && (shaped.url().path().starts_with("/v1beta/models/")
                || shaped.url().path().starts_with("/v1/models/"))
        {
            return Err(SignerError::SigningFailed {
                reason: "Gemini OAuth single-model metadata is not supported".to_owned(),
            });
        }
        if shaped.method() == http::Method::GET
            && matches!(shaped.url().path(), "/v1beta/models" | "/v1/models")
        {
            let project = self
                .project_id
                .as_deref()
                .filter(|project| !project.trim().is_empty())
                .ok_or_else(|| SignerError::SigningFailed {
                    reason: "Gemini OAuth catalog requires a stored project".to_owned(),
                })?;
            let endpoint =
                self.catalog_endpoint
                    .clone()
                    .ok_or_else(|| SignerError::SigningFailed {
                        reason: "Gemini OAuth catalog endpoint was not resolved".to_owned(),
                    })?;
            shaped.set_url(endpoint);
            shaped.set_method(http::Method::POST);
            shaped.set_body(Bytes::from(
                serde_json::to_vec(&json!({"project": project})).map_err(|_| {
                    SignerError::SigningFailed {
                        reason: "Gemini OAuth catalog body could not be serialized".to_owned(),
                    }
                })?,
            ));
            shaped.headers_mut().remove(CONTENT_LENGTH);
            shaped
                .headers_mut()
                .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        }
        let wrapped = wrap_gemini_code_assist_request(
            &mut shaped,
            self.project_id.as_deref(),
            self.antigravity.as_ref(),
            &self.content_target,
        )?;
        if !wrapped {
            let mut url = shaped.url().clone();
            scrub_url_query_api_key(&mut url);
            shaped.set_url(url);
        }
        if wrapped && let Some(hook) = shaped.take_gemini_envelope_hook() {
            let result = hook.shape_envelope_gemini(GeminiEnvelopeRequest {
                url: shaped.url(),
                headers: shaped.headers(),
                envelope_body: shaped.body(),
            })?;
            if let Some(body) = result.envelope_body {
                shaped.set_body(body);
                shaped.headers_mut().remove(CONTENT_LENGTH);
            }
            if let Some(mut headers) = result.headers {
                headers.remove(CONTENT_LENGTH);
                *shaped.headers_mut() = headers;
            }
        }
        let headers = shaped.headers_mut();
        strip_provider_credential_headers(headers);
        headers.insert(AUTHORIZATION, self.authorization_header.clone());
        if let Some(profile) = &self.antigravity {
            headers.remove("x-goog-api-client");
            headers.remove("client-metadata");
            headers.insert(USER_AGENT, profile.user_agent.clone());
            headers.insert(CONTENT_TYPE, profile.content_type.clone());
        }
        Ok(SignedRequest::from_shaped(shaped, capability))
    }

    async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
        RetryDecision::Fail
    }

    fn scrub_secrets<'a>(&self, text: &'a str) -> Cow<'a, str> {
        scrub_secret(self.access_token.expose_secret(), text)
    }
}
