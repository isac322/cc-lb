use std::net::IpAddr;

use cc_lb_config::UpstreamWifConfig;
use cc_lb_domain::{UpstreamKind, WifSubjectSource};
use cc_lb_wif::WifError;
use thiserror::Error;
use url::{Host, Url};

/// Errors raised when validating deployment WIF policy or building runtime WIF minters.
#[derive(Debug, Error)]
pub enum WifRuntimeError {
    /// WIF is globally disabled or the specific Stage 1 source is disabled by deployment config.
    #[error("WIF policy disabled: {0}")]
    Disabled(String),
    /// Upstream destination URL violates WIF host/TLS allowlist policy.
    #[error("invalid WIF upstream base_url: {0}")]
    InvalidBaseUrl(String),
    /// Underlying WIF configuration or protocol setup error.
    #[error("WIF setup failed: {0}")]
    Config(String),
    /// Stage 1 source failed during runtime execution.
    #[error(transparent)]
    Wif(#[from] WifError),
}

/// Ensures `[upstream_wif]` enables the requested Stage 1 [`WifSubjectSource`].
pub fn ensure_source_allowed_by_config(
    config: &UpstreamWifConfig,
    source: &WifSubjectSource,
) -> Result<(), WifRuntimeError> {
    if !config.enabled {
        return Err(WifRuntimeError::Disabled(
            "upstream_wif.enabled must be true in deployment config".to_owned(),
        ));
    }
    match source {
        WifSubjectSource::File { .. } => {
            if config.allowed_file_roots.is_empty() {
                return Err(WifRuntimeError::Disabled(
                    "upstream_wif.allowed_file_roots must configure at least one root directory"
                        .to_owned(),
                ));
            }
        }
        WifSubjectSource::K8sTokenRequest { .. } => {
            if !config.allow_k8s_token_request {
                return Err(WifRuntimeError::Disabled(
                    "upstream_wif.allow_k8s_token_request must be true".to_owned(),
                ));
            }
        }
        WifSubjectSource::GcpMetadata { .. }
        | WifSubjectSource::AwsSts { .. }
        | WifSubjectSource::AzureImds { .. } => {
            if !config.allow_cloud_metadata {
                return Err(WifRuntimeError::Disabled(
                    "upstream_wif.allow_cloud_metadata must be true".to_owned(),
                ));
            }
        }
        WifSubjectSource::SpiffeSocket { .. } => {
            if !config.allow_spiffe_socket {
                return Err(WifRuntimeError::Disabled(
                    "upstream_wif.allow_spiffe_socket must be true".to_owned(),
                ));
            }
        }
    }
    Ok(())
}

/// Validates an optional upstream `base_url` before forwarding minted WIF Bearer credentials.
///
/// Always validates both at admin write time and at runtime view build time:
/// - `None` uses the hardcoded provider default endpoint and is accepted for WIF-capable kinds.
/// - `Some(url)` rejects userinfo, non-HTTPS URLs (except loopback explicitly present in
///   `allowed_upstream_hosts`), and hosts neither in the provider's official default set nor in
///   `allowed_upstream_hosts`.
pub fn validate_wif_base_url(
    kind: UpstreamKind,
    base_url: Option<&Url>,
    allowed_upstream_hosts: &[String],
) -> Result<(), WifRuntimeError> {
    if !kind.supports_wif() {
        return Err(WifRuntimeError::InvalidBaseUrl(format!(
            "upstream kind `{}` does not support WIF",
            kind.as_str()
        )));
    }
    let Some(url) = base_url else {
        return Ok(());
    };
    if !url.username().is_empty() || url.password().is_some() {
        return Err(WifRuntimeError::InvalidBaseUrl(
            "WIF upstream base_url must not contain userinfo".to_owned(),
        ));
    }
    let raw_host = url.host_str().ok_or_else(|| {
        WifRuntimeError::InvalidBaseUrl("WIF upstream base_url missing host".to_owned())
    })?;
    let host = normalize_host(raw_host);
    let is_loopback = is_loopback_host(url.host());
    let is_default_host = is_provider_default_host(kind, &host);
    let is_allowlisted = allowed_upstream_hosts
        .iter()
        .any(|allowed| normalize_host(allowed) == host);

    if !is_default_host && !is_allowlisted {
        return Err(WifRuntimeError::InvalidBaseUrl(format!(
            "host `{host}` is neither a default endpoint for `{}` nor listed in upstream_wif.allowed_upstream_hosts",
            kind.as_str()
        )));
    }

    match url.scheme() {
        "https" => Ok(()),
        "http" if is_loopback && is_allowlisted => Ok(()),
        other => Err(WifRuntimeError::InvalidBaseUrl(format!(
            "scheme `{other}` is forbidden for WIF upstream `{}` (HTTPS required)",
            url.as_str()
        ))),
    }
}

fn normalize_host(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    stripped.trim_end_matches('.').to_ascii_lowercase()
}

fn is_loopback_host(host: Option<Host<&str>>) -> bool {
    match host {
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
        Some(Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
        None => false,
    }
}

fn is_provider_default_host(kind: UpstreamKind, host: &str) -> bool {
    match kind {
        UpstreamKind::AnthropicApiKey => host == "api.anthropic.com",
        UpstreamKind::OpenaiApiKey => host == "api.openai.com",
        UpstreamKind::GeminiApiKey => host == "generativelanguage.googleapis.com",
        UpstreamKind::VertexCredential => {
            host == "aiplatform.googleapis.com" || is_regional_aiplatform_host(host)
        }
        UpstreamKind::AnthropicOauth
        | UpstreamKind::OpenaiOauth
        | UpstreamKind::GeminiOauth
        | UpstreamKind::XaiApiKey
        | UpstreamKind::XaiOauth
        | UpstreamKind::VertexApiKey => false,
    }
}

fn is_regional_aiplatform_host(host: &str) -> bool {
    let Some(region) = host.strip_suffix("-aiplatform.googleapis.com") else {
        return false;
    };
    !region.is_empty()
        && !region.starts_with('-')
        && !region.ends_with('-')
        && region
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
