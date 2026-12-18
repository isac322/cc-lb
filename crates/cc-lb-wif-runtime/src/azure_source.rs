use std::sync::Arc;

use async_trait::async_trait;
use cc_lb_wif::{SubjectToken, SubjectTokenKind, SubjectTokenProvider, WifError};
use http::Method;
use serde::Deserialize;
use url::Url;
use zeroize::Zeroizing;

use crate::transport::LocalPlatformTransport;

const DEFAULT_AZURE_IMDS_BASE: &str = "http://169.254.169.254";
const AZURE_IMDS_API_VERSION: &str = "2018-02-01";

/// Stage 1 provider querying Azure Instance Metadata Service (IMDS) for an Entra Managed Identity token.
#[derive(Clone, Debug)]
pub struct AzureImdsSubjectProvider {
    resource: String,
    client_id: Option<String>,
    object_id: Option<String>,
    msi_res_id: Option<String>,
    transport: Arc<LocalPlatformTransport>,
    base_url: Url,
}

#[derive(Deserialize)]
struct AzureImdsResponse {
    access_token: String,
    expires_on: Option<String>,
    expires_in: Option<String>,
}

impl AzureImdsSubjectProvider {
    /// Creates a new Azure IMDS Stage 1 provider targeting `resource`.
    pub fn new(
        resource: impl Into<String>,
        client_id: Option<String>,
        object_id: Option<String>,
        msi_res_id: Option<String>,
        transport: Arc<LocalPlatformTransport>,
    ) -> Result<Self, WifError> {
        let resource = resource.into().trim().to_owned();
        if resource.is_empty() {
            return Err(WifError::Config(
                "azure_imds resource must be non-empty".to_owned(),
            ));
        }
        let selector_count = [&client_id, &object_id, &msi_res_id]
            .into_iter()
            .filter(|opt| opt.as_ref().is_some_and(|s| !s.trim().is_empty()))
            .count();
        if selector_count > 1 {
            return Err(WifError::Config(
                "azure_imds permits at most one of client_id, object_id, or msi_res_id".to_owned(),
            ));
        }
        let base_url = Url::parse(DEFAULT_AZURE_IMDS_BASE)
            .map_err(|e| WifError::Config(format!("invalid default Azure IMDS URL: {e}")))?;
        Ok(Self {
            resource,
            client_id: client_id.filter(|s| !s.trim().is_empty()),
            object_id: object_id.filter(|s| !s.trim().is_empty()),
            msi_res_id: msi_res_id.filter(|s| !s.trim().is_empty()),
            transport,
            base_url,
        })
    }

    /// Overrides the IMDS base URL (for mock HTTP testing).
    pub fn with_base_url(mut self, base_url: Url) -> Self {
        self.base_url = base_url;
        self
    }

    fn build_url(&self) -> Url {
        let mut url = self.base_url.clone();
        url.set_path("/metadata/identity/oauth2/token");
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("api-version", AZURE_IMDS_API_VERSION);
            query.append_pair("resource", &self.resource);
            if let Some(id) = &self.client_id {
                query.append_pair("client_id", id.trim());
            } else if let Some(id) = &self.object_id {
                query.append_pair("object_id", id.trim());
            } else if let Some(id) = &self.msi_res_id {
                query.append_pair("msi_res_id", id.trim());
            }
        }
        url
    }
}

#[async_trait]
impl SubjectTokenProvider for AzureImdsSubjectProvider {
    async fn fetch_subject_token(&self) -> Result<SubjectToken, WifError> {
        let url = self.build_url();
        let headers = vec![("Metadata".to_owned(), "true".to_owned())];
        let resp = self
            .transport
            .send(Method::GET, &url, None, &headers, Vec::new(), None)
            .await?;
        if resp.status < 200 || resp.status >= 300 {
            return Err(WifError::Stage1(format!(
                "Azure IMDS returned HTTP {}",
                resp.status
            )));
        }
        let parsed: AzureImdsResponse = serde_json::from_slice(&resp.body)
            .map_err(|e| WifError::Stage1(format!("failed parsing Azure IMDS response: {e}")))?;
        if parsed.access_token.trim().is_empty() {
            return Err(WifError::Stage1(
                "Azure IMDS returned an empty access_token".to_owned(),
            ));
        }
        let expires_at_unix_secs = parsed
            .expires_on
            .as_deref()
            .and_then(|s| s.parse::<u64>().ok())
            .or_else(|| {
                parsed
                    .expires_in
                    .as_deref()
                    .and_then(|s| s.parse::<u64>().ok())
                    .map(|ttl| chrono::Utc::now().timestamp().max(0) as u64 + ttl)
            });
        Ok(SubjectToken {
            token: Zeroizing::new(parsed.access_token),
            kind: SubjectTokenKind::Jwt,
            expires_at_unix_secs,
        })
    }
}
