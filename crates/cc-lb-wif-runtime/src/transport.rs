use std::net::{IpAddr, Ipv6Addr};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use cc_lb_credential_runtime::{
    MAX_RESPONSE_BYTES, TokenEndpoint, TokenRequest, TokenResponse, TokenTransport, TransportError,
};
use cc_lb_wif::{Stage2Request, Stage2Response, Stage2Transport, WifError};
use http::{HeaderName, HeaderValue, Method, Request};
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper_rustls::HttpsConnectorBuilder;
use hyper_util::client::legacy::{Client, connect::HttpConnector};
use hyper_util::rt::TokioExecutor;
use rustls::pki_types::CertificateDer;
use url::{Host, Url};

const STAGE2_TIMEOUT: Duration = Duration::from_secs(30);
const STAGE1_TIMEOUT: Duration = Duration::from_secs(10);
const OAUTH2_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";

type HttpsClient = Client<hyper_rustls::HttpsConnector<HttpConnector>, Full<Bytes>>;
type PlainHttpClient = Client<HttpConnector, Full<Bytes>>;

fn install_crypto_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

enum BoundedResponse {
    Complete {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    },
    Oversized,
}

async fn execute_bounded_http<C>(
    client: &Client<C, Full<Bytes>>,
    request: Request<Full<Bytes>>,
    timeout: Duration,
) -> Result<BoundedResponse, TransportError>
where
    C: hyper_util::client::legacy::connect::Connect + Clone + Send + Sync + 'static,
{
    let exchange = async {
        let response = client
            .request(request)
            .await
            .map_err(|_| TransportError::Network)?;
        if response.status().is_redirection() {
            return Err(TransportError::Redirect);
        }
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned()))
            })
            .collect();
        match Limited::new(response.into_body(), MAX_RESPONSE_BYTES.saturating_add(1))
            .collect()
            .await
        {
            Ok(collected) => Ok(BoundedResponse::Complete {
                status,
                headers,
                body: collected.to_bytes().to_vec(),
            }),
            Err(error) if error.downcast_ref::<LengthLimitError>().is_some() => {
                Ok(BoundedResponse::Oversized)
            }
            Err(_) => Err(TransportError::Network),
        }
    };
    tokio::time::timeout(timeout, exchange)
        .await
        .map_err(|_| TransportError::Timeout)?
}

fn build_request(
    method: Method,
    url: &Url,
    content_type: Option<&'static str>,
    headers: &[(String, String)],
    body: Vec<u8>,
) -> Result<Request<Full<Bytes>>, TransportError> {
    let mut builder = Request::builder().method(method).uri(url.as_str());
    if let Some(ct) = content_type {
        builder = builder
            .header(http::header::CONTENT_TYPE, ct)
            .header(http::header::CONTENT_LENGTH, body.len());
    }
    for (name, value) in headers {
        let header_name =
            HeaderName::try_from(name.as_str()).map_err(|_| TransportError::InvalidEndpoint)?;
        let header_value =
            HeaderValue::try_from(value.as_str()).map_err(|_| TransportError::InvalidEndpoint)?;
        builder = builder.header(header_name, header_value);
    }
    builder
        .body(Full::new(Bytes::from(body)))
        .map_err(|_| TransportError::InvalidEndpoint)
}

fn is_allowed_stage2_url(url: &Url) -> bool {
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    matches!(
        url.host_str(),
        Some(
            "api.anthropic.com"
                | "auth.openai.com"
                | "sts.googleapis.com"
                | "iamcredentials.googleapis.com"
                | "oauth2.googleapis.com"
        )
    )
}

fn token_endpoint_url(endpoint: TokenEndpoint) -> Result<Url, TransportError> {
    match endpoint {
        TokenEndpoint::OAuth2Token => {
            Url::parse(OAUTH2_TOKEN_URL).map_err(|_| TransportError::InvalidEndpoint)
        }
        TokenEndpoint::IamGenerateAccessToken { email } => {
            if email.is_empty()
                || email.contains('/')
                || email.contains('\\')
                || email.contains('?')
                || email.contains('#')
                || email.chars().any(char::is_whitespace)
            {
                return Err(TransportError::InvalidEndpoint);
            }
            let mut url = Url::parse("https://iamcredentials.googleapis.com/")
                .map_err(|_| TransportError::InvalidEndpoint)?;
            url.set_path(&format!(
                "/v1/projects/-/serviceAccounts/{email}:generateAccessToken"
            ));
            Ok(url)
        }
    }
}

/// Hardened HTTPS-only transport shared by Stage 2 WIF exchanges and Google static credentials.
///
/// Enforces webpki roots with `aws-lc-rs` crypto, HTTPS-only URLs, hardcoded Stage 2 endpoints,
/// redirect rejection (`TransportError::Redirect`), 64 KiB response capping, and 30s timeout.
#[derive(Clone)]
pub struct HardenedHttpsTransport {
    client: HttpsClient,
    timeout: Duration,
}

impl std::fmt::Debug for HardenedHttpsTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HardenedHttpsTransport")
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl Default for HardenedHttpsTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl HardenedHttpsTransport {
    /// Creates a new [`HardenedHttpsTransport`] with 30-second timeout.
    pub fn new() -> Self {
        install_crypto_provider();
        let connector = HttpsConnectorBuilder::new()
            .with_provider_and_webpki_roots(rustls::crypto::aws_lc_rs::default_provider())
            .expect("the aws-lc-rs provider supports rustls' default protocol versions")
            .https_only()
            .enable_http1()
            .enable_http2()
            .build();
        Self {
            client: Client::builder(TokioExecutor::new()).build(connector),
            timeout: STAGE2_TIMEOUT,
        }
    }

    async fn post_url(
        &self,
        url: &Url,
        content_type: &'static str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<(u16, Vec<(String, String)>, Vec<u8>), TransportError> {
        if !is_allowed_stage2_url(url) {
            return Err(TransportError::InvalidEndpoint);
        }
        let req = build_request(Method::POST, url, Some(content_type), headers, body)?;
        match execute_bounded_http(&self.client, req, self.timeout).await? {
            BoundedResponse::Complete {
                status,
                headers,
                body,
            } => Ok((status, headers, body)),
            BoundedResponse::Oversized => Ok((
                200,
                Vec::new(),
                vec![0; MAX_RESPONSE_BYTES.saturating_add(1)],
            )),
        }
    }
}

#[async_trait]
impl Stage2Transport for HardenedHttpsTransport {
    async fn post(&self, request: Stage2Request) -> Result<Stage2Response, TransportError> {
        let (status, headers, body) = self
            .post_url(
                &request.url,
                request.content_type,
                &request.headers,
                request.body,
            )
            .await?;
        Ok(Stage2Response {
            status,
            headers,
            body,
        })
    }
}

#[async_trait]
impl TokenTransport for HardenedHttpsTransport {
    async fn post(
        &self,
        endpoint: TokenEndpoint,
        request: TokenRequest,
    ) -> Result<TokenResponse, TransportError> {
        let url = token_endpoint_url(endpoint)?;
        let (status, headers, body) = self
            .post_url(&url, request.content_type, &request.headers, request.body)
            .await?;
        Ok(TokenResponse {
            status,
            headers,
            body,
        })
    }
}

/// Hardened Stage 1 transport for cluster-local / IMDS / loopback identity endpoints.
///
/// Separate from [`HardenedHttpsTransport`], reads no proxy environment variables, rejects
/// redirects, caps responses at 64 KiB, and refuses plaintext HTTP to non-local hosts.
#[derive(Clone)]
pub struct LocalPlatformTransport {
    https_client: HttpsClient,
    http_client: PlainHttpClient,
    timeout: Duration,
}

impl std::fmt::Debug for LocalPlatformTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalPlatformTransport")
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl Default for LocalPlatformTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalPlatformTransport {
    /// Creates a new [`LocalPlatformTransport`] with 10-second Stage 1 timeout.
    pub fn new() -> Self {
        install_crypto_provider();
        let https_connector = HttpsConnectorBuilder::new()
            .with_provider_and_webpki_roots(rustls::crypto::aws_lc_rs::default_provider())
            .expect("the aws-lc-rs provider supports rustls' default protocol versions")
            .https_only()
            .enable_http1()
            .enable_http2()
            .build();
        let mut http_connector = HttpConnector::new();
        http_connector.enforce_http(true);
        Self {
            https_client: Client::builder(TokioExecutor::new()).build(https_connector),
            http_client: Client::builder(TokioExecutor::new()).build(http_connector),
            timeout: STAGE1_TIMEOUT,
        }
    }

    /// Executes a Stage 1 local/platform request, optionally trusting an explicit PEM CA bundle.
    pub async fn send(
        &self,
        method: Method,
        url: &Url,
        content_type: Option<&'static str>,
        headers: &[(String, String)],
        body: Vec<u8>,
        custom_ca_pem: Option<&[u8]>,
    ) -> Result<Stage2Response, WifError> {
        if !url.username().is_empty() || url.password().is_some() {
            return Err(WifError::Stage1(
                "Stage 1 URL must not include userinfo".to_owned(),
            ));
        }
        let req =
            build_request(method, url, content_type, headers, body).map_err(WifError::Transport)?;

        let bounded = match url.scheme() {
            "https" => {
                if let Some(ca_pem) = custom_ca_pem {
                    let client = custom_ca_client(ca_pem)?;
                    execute_bounded_http(&client, req, self.timeout).await
                } else {
                    execute_bounded_http(&self.https_client, req, self.timeout).await
                }
            }
            "http" => {
                if !is_local_metadata_or_loopback(url) {
                    return Err(WifError::Stage1(format!(
                        "plaintext HTTP is forbidden for non-local Stage 1 endpoint `{}`",
                        url.as_str()
                    )));
                }
                execute_bounded_http(&self.http_client, req, self.timeout).await
            }
            other => {
                return Err(WifError::Stage1(format!(
                    "unsupported Stage 1 URL scheme `{other}`"
                )));
            }
        }
        .map_err(WifError::Transport)?;

        match bounded {
            BoundedResponse::Complete {
                status,
                headers,
                body,
            } => Ok(Stage2Response {
                status,
                headers,
                body,
            }),
            BoundedResponse::Oversized => Err(WifError::Stage1(
                "Stage 1 response exceeded 64 KiB cap".to_owned(),
            )),
        }
    }
}

fn custom_ca_client(ca_pem: &[u8]) -> Result<HttpsClient, WifError> {
    install_crypto_provider();
    let mut reader = std::io::BufReader::new(ca_pem);
    let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| WifError::Stage1(format!("failed parsing Stage 1 CA PEM: {e}")))?;
    if certs.is_empty() {
        return Err(WifError::Stage1(
            "Stage 1 CA bundle contained no certificates".to_owned(),
        ));
    }
    let mut roots = rustls::RootCertStore::empty();
    let (added, _) = roots.add_parsable_certificates(certs);
    if added == 0 {
        return Err(WifError::Stage1(
            "Stage 1 CA bundle contained zero valid certificates".to_owned(),
        ));
    }
    let tls_config = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("the aws-lc-rs provider supports rustls' default protocol versions")
    .with_root_certificates(roots)
    .with_no_client_auth();
    let connector = HttpsConnectorBuilder::new()
        .with_tls_config(tls_config)
        .https_only()
        .enable_http1()
        .enable_http2()
        .build();
    Ok(Client::builder(TokioExecutor::new()).build(connector))
}

pub(crate) fn is_local_metadata_or_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(domain)) => {
            domain.eq_ignore_ascii_case("localhost")
                || domain.eq_ignore_ascii_case("metadata.google.internal")
        }
        Some(Host::Ipv4(ip)) => {
            let ip_addr = IpAddr::V4(ip);
            ip_addr.is_loopback()
                || ip == std::net::Ipv4Addr::new(169, 254, 169, 254)
                || ip == std::net::Ipv4Addr::new(169, 254, 170, 2)
                || ip == std::net::Ipv4Addr::new(169, 254, 170, 23)
        }
        Some(Host::Ipv6(ip)) => {
            ip.is_loopback()
                || ip
                    == "fd00:ec2::254"
                        .parse::<Ipv6Addr>()
                        .unwrap_or(Ipv6Addr::UNSPECIFIED)
                || ip
                    == "fd00:ec2::23"
                        .parse::<Ipv6Addr>()
                        .unwrap_or(Ipv6Addr::UNSPECIFIED)
        }
        None => false,
    }
}
