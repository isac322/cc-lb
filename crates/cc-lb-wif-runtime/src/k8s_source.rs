use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use cc_lb_wif::{SubjectToken, SubjectTokenKind, SubjectTokenProvider, WifError};
use http::Method;
use serde::Deserialize;
use serde_json::json;
use url::Url;
use zeroize::Zeroizing;

use crate::file_source::read_bounded_platform_file;
use crate::transport::LocalPlatformTransport;

const DEFAULT_SA_TOKEN_PATH: &str = "/var/run/secrets/kubernetes.io/serviceaccount/token";
const DEFAULT_SA_CA_PATH: &str = "/var/run/secrets/kubernetes.io/serviceaccount/ca.crt";

/// Stage 1 provider calling the in-cluster Kubernetes `ServiceAccount` TokenRequest API.
#[derive(Clone, Debug)]
pub struct K8sTokenRequestProvider {
    namespace: String,
    service_account: String,
    audience: String,
    expiration_seconds: Option<u32>,
    transport: Arc<LocalPlatformTransport>,
    endpoint_override: Option<Url>,
    sa_token_path: PathBuf,
    ca_cert_path: PathBuf,
    use_ca_bundle: bool,
}

#[derive(Deserialize)]
struct TokenRequestResponse {
    status: Option<TokenRequestStatus>,
}

#[derive(Deserialize)]
struct TokenRequestStatus {
    token: Option<String>,
}

impl K8sTokenRequestProvider {
    /// Creates a new Kubernetes TokenRequest Stage 1 provider reading default in-cluster paths
    /// and `KUBERNETES_SERVICE_HOST` / `KUBERNETES_SERVICE_PORT`.
    pub fn new(
        namespace: impl Into<String>,
        service_account: impl Into<String>,
        audience: impl Into<String>,
        expiration_seconds: Option<u32>,
        transport: Arc<LocalPlatformTransport>,
    ) -> Self {
        Self {
            namespace: namespace.into(),
            service_account: service_account.into(),
            audience: audience.into(),
            expiration_seconds,
            transport,
            endpoint_override: None,
            sa_token_path: PathBuf::from(DEFAULT_SA_TOKEN_PATH),
            ca_cert_path: PathBuf::from(DEFAULT_SA_CA_PATH),
            use_ca_bundle: true,
        }
    }

    /// Configures custom API server base URL, SA token path, and optional CA bundle path (for tests).
    pub fn with_overrides(
        mut self,
        endpoint: Url,
        sa_token_path: PathBuf,
        ca_cert_path: Option<PathBuf>,
    ) -> Self {
        self.endpoint_override = Some(endpoint);
        self.sa_token_path = sa_token_path;
        match ca_cert_path {
            Some(path) => {
                self.ca_cert_path = path;
                self.use_ca_bundle = true;
            }
            None => {
                self.use_ca_bundle = false;
            }
        }
        self
    }

    fn resolve_request_url(&self) -> Result<Url, WifError> {
        validate_k8s_path_segment("namespace", &self.namespace)?;
        validate_k8s_path_segment("service_account", &self.service_account)?;
        let path = format!(
            "/apis/authentication.k8s.io/v1/namespaces/{}/serviceaccounts/{}/token",
            self.namespace, self.service_account
        );
        if let Some(base) = &self.endpoint_override {
            let mut url = base.clone();
            url.set_path(&path);
            return Ok(url);
        }
        let host = std::env::var("KUBERNETES_SERVICE_HOST").map_err(|_| {
            WifError::Stage1("KUBERNETES_SERVICE_HOST is not set in environment".to_owned())
        })?;
        let port = std::env::var("KUBERNETES_SERVICE_PORT").unwrap_or_else(|_| "443".to_owned());
        let formatted_host = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host
        };
        Url::parse(&format!("https://{formatted_host}:{port}{path}"))
            .map_err(|e| WifError::Stage1(format!("invalid Kubernetes API server URL: {e}")))
    }
}

#[async_trait]
impl SubjectTokenProvider for K8sTokenRequestProvider {
    async fn fetch_subject_token(&self) -> Result<SubjectToken, WifError> {
        let url = self.resolve_request_url()?;
        let sa_token_path = self.sa_token_path.clone();
        let ca_cert_path = self.ca_cert_path.clone();
        let use_ca = self.use_ca_bundle;

        let (caller_token, ca_pem) = tokio::task::spawn_blocking(move || {
            let token_bytes = read_bounded_platform_file(&sa_token_path)?;
            let token_str = String::from_utf8(token_bytes.to_vec()).map_err(|_| {
                WifError::Stage1("Kubernetes caller SA token is not UTF-8".to_owned())
            })?;
            let caller = Zeroizing::new(token_str.trim().to_owned());
            if caller.is_empty() {
                return Err(WifError::Stage1(
                    "Kubernetes caller SA token file is empty".to_owned(),
                ));
            }
            let ca = if use_ca {
                Some(read_bounded_platform_file(&ca_cert_path)?)
            } else {
                None
            };
            Ok((caller, ca))
        })
        .await
        .map_err(|e| WifError::Stage1(format!("K8s file read task failed: {e}")))??;

        let mut spec = json!({
            "audiences": [self.audience],
        });
        if let Some(exp) = self.expiration_seconds {
            spec["expirationSeconds"] = json!(exp);
        }
        let body = serde_json::to_vec(&json!({
            "apiVersion": "authentication.k8s.io/v1",
            "kind": "TokenRequest",
            "spec": spec,
        }))
        .map_err(|e| WifError::Stage1(format!("failed serializing K8s TokenRequest: {e}")))?;

        let headers = vec![
            (
                "authorization".to_owned(),
                format!("Bearer {}", caller_token.as_str()),
            ),
            ("accept".to_owned(), "application/json".to_owned()),
        ];

        let response = self
            .transport
            .send(
                Method::POST,
                &url,
                Some("application/json"),
                &headers,
                body,
                ca_pem.as_deref().map(Vec::as_slice),
            )
            .await?;

        if response.status < 200 || response.status >= 300 {
            return Err(WifError::Stage1(format!(
                "Kubernetes TokenRequest API returned HTTP {}",
                response.status
            )));
        }

        let parsed: TokenRequestResponse =
            serde_json::from_slice(&response.body).map_err(|_| {
                WifError::Stage1("Kubernetes TokenRequest response was not valid JSON".to_owned())
            })?;
        let minted = parsed
            .status
            .and_then(|s| s.token)
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                WifError::Stage1("Kubernetes TokenRequest response missing status.token".to_owned())
            })?;

        Ok(SubjectToken {
            token: Zeroizing::new(minted),
            kind: SubjectTokenKind::Jwt,
            expires_at_unix_secs: None,
        })
    }
}

fn validate_k8s_path_segment(field: &str, value: &str) -> Result<(), WifError> {
    if value.is_empty()
        || value == "."
        || value == ".."
        || value.contains('/')
        || value.contains('\\')
        || value.contains('?')
        || value.contains('#')
        || value.contains('%')
        || value
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Err(WifError::Config(format!(
            "Kubernetes {field} must be a safe URL path segment"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_only_safe_k8s_path_segments() {
        let transport = Arc::new(LocalPlatformTransport::new());
        for bad in ["../admin", "a/b", "sa?x=1", "sa#frag", "sa%2f", ".", ".."] {
            let ns_bad = K8sTokenRequestProvider::new(
                bad,
                "proxy",
                "https://api.openai.com/v1",
                Some(900),
                transport.clone(),
            );
            assert!(ns_bad.resolve_request_url().is_err(), "ns `{bad}`");

            let sa_bad = K8sTokenRequestProvider::new(
                "prod",
                bad,
                "https://api.openai.com/v1",
                Some(900),
                transport.clone(),
            );
            assert!(sa_bad.resolve_request_url().is_err(), "sa `{bad}`");
        }

        let valid = K8sTokenRequestProvider::new(
            "prod",
            "cc-lb-proxy",
            "https://api.openai.com/v1",
            Some(900),
            transport,
        )
        .with_overrides(
            Url::parse("https://kubernetes.default.svc").expect("url"),
            PathBuf::from("/var/run/token"),
            None,
        );
        let url = valid.resolve_request_url().expect("valid url");
        assert_eq!(
            url.path(),
            "/apis/authentication.k8s.io/v1/namespaces/prod/serviceaccounts/cc-lb-proxy/token"
        );
    }
}
