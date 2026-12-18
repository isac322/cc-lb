use std::sync::Arc;

use async_trait::async_trait;
use cc_lb_wif::{SubjectToken, SubjectTokenKind, SubjectTokenProvider, WifError};
use http::Method;
use serde::Deserialize;
use url::Url;
use zeroize::Zeroizing;

use crate::transport::LocalPlatformTransport;

const DEFAULT_GCP_METADATA_BASE: &str = "http://metadata.google.internal";

/// Mode determining whether GCP Metadata returns an OIDC identity JWT or a direct access token.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GcpMetadataMode {
    /// `/computeMetadata/v1/instance/service-accounts/{sa}/identity?audience=...&format=full`
    IdentityJwt,
    /// `/computeMetadata/v1/instance/service-accounts/{sa}/token`
    DirectAccessToken,
}

/// Stage 1 provider querying the GCE / GKE instance metadata server.
#[derive(Clone, Debug)]
pub struct GcpMetadataSubjectProvider {
    service_account: String,
    audience: String,
    scopes: Vec<String>,
    mode: GcpMetadataMode,
    transport: Arc<LocalPlatformTransport>,
    base_url: Url,
}

#[derive(Deserialize)]
struct MetadataTokenPayload {
    access_token: String,
    expires_in: Option<u64>,
}

impl GcpMetadataSubjectProvider {
    /// Creates a new GCP/GKE instance metadata Stage 1 provider.
    pub fn new(
        service_account: Option<&str>,
        audience: impl Into<String>,
        scopes: Vec<String>,
        mode: GcpMetadataMode,
        transport: Arc<LocalPlatformTransport>,
    ) -> Result<Self, WifError> {
        let sa = service_account
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default");
        if sa.contains('/') || sa.contains('\\') || sa.contains('?') || sa.contains('#') {
            return Err(WifError::Config(
                "GCP metadata service_account must not contain path separators".to_owned(),
            ));
        }
        let base_url = Url::parse(DEFAULT_GCP_METADATA_BASE)
            .map_err(|e| WifError::Config(format!("invalid default GCP metadata URL: {e}")))?;
        Ok(Self {
            service_account: sa.to_owned(),
            audience: audience.into(),
            scopes,
            mode,
            transport,
            base_url,
        })
    }

    /// Overrides the metadata server base URL (for mock HTTP testing).
    pub fn with_base_url(mut self, base_url: Url) -> Self {
        self.base_url = base_url;
        self
    }

    fn build_url(&self) -> Result<Url, WifError> {
        let mut url = self.base_url.clone();
        match self.mode {
            GcpMetadataMode::IdentityJwt => {
                url.set_path(&format!(
                    "/computeMetadata/v1/instance/service-accounts/{}/identity",
                    self.service_account
                ));
                url.query_pairs_mut()
                    .append_pair("audience", &self.audience)
                    .append_pair("format", "full");
            }
            GcpMetadataMode::DirectAccessToken => {
                url.set_path(&format!(
                    "/computeMetadata/v1/instance/service-accounts/{}/token",
                    self.service_account
                ));
                if !self.scopes.is_empty() {
                    let joined = self.scopes.join(",");
                    url.query_pairs_mut().append_pair("scopes", &joined);
                }
            }
        }
        Ok(url)
    }
}

#[async_trait]
impl SubjectTokenProvider for GcpMetadataSubjectProvider {
    async fn fetch_subject_token(&self) -> Result<SubjectToken, WifError> {
        let url = self.build_url()?;
        let headers = vec![("metadata-flavor".to_owned(), "Google".to_owned())];
        let response = self
            .transport
            .send(Method::GET, &url, None, &headers, Vec::new(), None)
            .await?;
        if response.status < 200 || response.status >= 300 {
            return Err(WifError::Stage1(format!(
                "GCP metadata server returned HTTP {}",
                response.status
            )));
        }

        match self.mode {
            GcpMetadataMode::IdentityJwt => {
                let raw = String::from_utf8(response.body).map_err(|_| {
                    WifError::Stage1("GCP metadata /identity response was not UTF-8".to_owned())
                })?;
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(WifError::Stage1(
                        "GCP metadata /identity returned empty token".to_owned(),
                    ));
                }
                Ok(SubjectToken {
                    token: Zeroizing::new(trimmed.to_owned()),
                    kind: SubjectTokenKind::Jwt,
                    expires_at_unix_secs: None,
                })
            }
            GcpMetadataMode::DirectAccessToken => {
                let payload: MetadataTokenPayload = serde_json::from_slice(&response.body)
                    .map_err(|_| {
                        WifError::Stage1(
                            "GCP metadata /token response was not valid JSON".to_owned(),
                        )
                    })?;
                let trimmed = payload.access_token.trim();
                if trimmed.is_empty() {
                    return Err(WifError::Stage1(
                        "GCP metadata /token returned empty access_token".to_owned(),
                    ));
                }
                let expires_at = payload.expires_in.map(|secs| {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    now.saturating_add(secs)
                });
                Ok(SubjectToken {
                    token: Zeroizing::new(trimmed.to_owned()),
                    kind: SubjectTokenKind::GcpAccessToken,
                    expires_at_unix_secs: expires_at,
                })
            }
        }
    }
}

/// Fetches the current GCP/GKE project ID from the instance metadata server as best effort.
///
/// GKE Workload Identity's `/identity?format=full` JWT omits the `google.compute_engine`
/// block, so `/computeMetadata/v1/project/project-id` supplies the runtime project ID cleanly.
pub async fn fetch_gcp_metadata_project_id(transport: &LocalPlatformTransport) -> Option<String> {
    let base_url = Url::parse(DEFAULT_GCP_METADATA_BASE).ok()?;
    fetch_gcp_metadata_project_id_from_base(transport, &base_url).await
}

/// Fetches and validates `/computeMetadata/v1/project/project-id` from an explicit base URL.
pub async fn fetch_gcp_metadata_project_id_from_base(
    transport: &LocalPlatformTransport,
    base_url: &Url,
) -> Option<String> {
    let mut url = base_url.clone();
    url.set_path("/computeMetadata/v1/project/project-id");
    let headers = vec![("metadata-flavor".to_owned(), "Google".to_owned())];
    let response = transport
        .send(Method::GET, &url, None, &headers, Vec::new(), None)
        .await
        .ok()?;
    if response.status < 200 || response.status >= 300 {
        return None;
    }
    let raw = String::from_utf8(response.body).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.starts_with('<')
        || !trimmed.bytes().all(|b| b.is_ascii_graphic())
    {
        return None;
    }
    Some(trimmed.to_owned())
}
