use cc_lb_upstream::{ShapedRequest, SignerError};
use http::header::{AUTHORIZATION, HeaderValue};

use crate::composable::{ProviderHeaderPolicy, ResolvedCredential};

#[derive(Clone, Debug, Default)]
pub struct GeminiHeaderPolicy {
    /// For static API keys, OpenAI-compat routes use `Bearer <api_key>`.
    pub static_openai_compat_bearer: Option<HeaderValue>,
}

impl ProviderHeaderPolicy for GeminiHeaderPolicy {
    fn apply_headers(
        &self,
        shaped: &mut ShapedRequest,
        credential: ResolvedCredential,
    ) -> Result<(), SignerError> {
        let gemini_openai_compat = shaped.url().path().starts_with("/v1beta/openai/");
        let quota_project = credential.quota_project.clone();
        let headers = shaped.headers_mut();
        if credential.is_dynamic_bearer {
            headers.insert(AUTHORIZATION, credential.header_value);
            if let Some(quota) = quota_project {
                let value =
                    HeaderValue::from_str(&quota).map_err(|_| SignerError::SigningFailed {
                        reason: "invalid Gemini quota project".to_owned(),
                    })?;
                headers.insert("x-goog-user-project", value);
            }
        } else if let Some(value) = self
            .static_openai_compat_bearer
            .as_ref()
            .filter(|_| gemini_openai_compat)
        {
            headers.insert(AUTHORIZATION, value.clone());
        } else {
            headers.insert("x-goog-api-key", credential.header_value);
        }
        Ok(())
    }
}

pub(crate) fn ensure_gemini_stream_alt_sse(shaped: &mut ShapedRequest) {
    let path = shaped.url().path();
    if path != "/v1internal:streamGenerateContent" && !path.ends_with(":streamGenerateContent") {
        return;
    }
    let has_alt = shaped.url().query().is_some_and(|q| {
        q.split('&')
            .any(|pair| pair == "alt" || pair.starts_with("alt="))
    });
    if !has_alt {
        let mut url = shaped.url().clone();
        let next_query = match url.query() {
            Some(existing) if !existing.is_empty() => format!("{existing}&alt=sse"),
            _ => "alt=sse".to_owned(),
        };
        url.set_query(Some(&next_query));
        shaped.set_url(url);
    }
}
