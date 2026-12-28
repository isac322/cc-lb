use std::net::{IpAddr, Ipv4Addr};

use cc_lb_config::{UpstreamWifConfig, UpstreamWifIdentityKind, WifTargetProvider};
use cc_lb_domain::{UpstreamKind, WifSubjectSource};
use cc_lb_wif::WifError;
use serde::{Deserialize, Serialize};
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

/// Maps an [`UpstreamKind`] to its corresponding WIF target provider classification.
pub const fn target_provider_for_upstream_kind(kind: UpstreamKind) -> Option<WifTargetProvider> {
    match kind {
        UpstreamKind::AnthropicApiKey => Some(WifTargetProvider::Anthropic),
        UpstreamKind::OpenaiApiKey => Some(WifTargetProvider::Openai),
        UpstreamKind::GeminiApiKey => Some(WifTargetProvider::Gemini),
        UpstreamKind::VertexCredential => Some(WifTargetProvider::Vertex),
        _ => None,
    }
}

/// Maps a domain [`WifSubjectSource`] to its corresponding config [`UpstreamWifIdentityKind`].
pub const fn identity_kind_for_subject_source(
    source: &WifSubjectSource,
) -> UpstreamWifIdentityKind {
    match source {
        WifSubjectSource::File { .. } => UpstreamWifIdentityKind::File,
        WifSubjectSource::K8sTokenRequest { .. } => UpstreamWifIdentityKind::K8sTokenRequest,
        WifSubjectSource::GcpMetadata { .. } => UpstreamWifIdentityKind::GcpMetadata,
        WifSubjectSource::AwsSts { .. } => UpstreamWifIdentityKind::AwsSts,
        WifSubjectSource::AzureImds { .. } => UpstreamWifIdentityKind::AzureImds,
        WifSubjectSource::SpiffeSocket { .. } => UpstreamWifIdentityKind::SpiffeSocket,
    }
}

/// Returns `Some(reason)` when `[upstream_wif]` disables `kind`, or `None` when permitted.
pub fn identity_kind_restriction(
    config: &UpstreamWifConfig,
    kind: UpstreamWifIdentityKind,
) -> Option<&'static str> {
    if !config.enabled {
        return Some("upstream_wif.enabled must be true in deployment config");
    }
    match kind {
        UpstreamWifIdentityKind::File if config.allowed_file_roots.is_empty() => {
            Some("upstream_wif.allowed_file_roots must configure at least one root directory")
        }
        UpstreamWifIdentityKind::K8sTokenRequest if !config.allow_k8s_token_request => {
            Some("upstream_wif.allow_k8s_token_request must be true")
        }
        UpstreamWifIdentityKind::GcpMetadata
        | UpstreamWifIdentityKind::AwsSts
        | UpstreamWifIdentityKind::AzureImds
            if !config.allow_cloud_metadata =>
        {
            Some("upstream_wif.allow_cloud_metadata must be true")
        }
        UpstreamWifIdentityKind::SpiffeSocket if !config.allow_spiffe_socket => {
            Some("upstream_wif.allow_spiffe_socket must be true")
        }
        _ => None,
    }
}

/// Ensures `[upstream_wif]` enables the requested Stage 1 [`WifSubjectSource`].
pub fn ensure_source_allowed_by_config(
    config: &UpstreamWifConfig,
    source: &WifSubjectSource,
) -> Result<(), WifRuntimeError> {
    if let Some(reason) =
        identity_kind_restriction(config, identity_kind_for_subject_source(source))
    {
        return Err(WifRuntimeError::Disabled(reason.to_owned()));
    }
    Ok(())
}

/// Classification of whether an OIDC issuer's discovery/JWKS URL is reachable from external providers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssuerReachability {
    /// Issuer OIDC discovery endpoint is reachable over public HTTPS.
    Public,
    /// Issuer is private/in-cluster/non-public and requires inline JWKS upload.
    Private,
    /// Reachability cannot be inferred because no issuer URL or hint is configured.
    Unknown,
}

impl IssuerReachability {
    /// Canonical lowercase identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
            Self::Unknown => "unknown",
        }
    }
}

/// Infers whether `issuer_url` is publicly reachable by cloud providers or requires inline JWKS upload.
pub fn classify_issuer_reachability(
    issuer_url: Option<&str>,
    jwks_public_hint: Option<bool>,
) -> IssuerReachability {
    if let Some(public) = jwks_public_hint {
        return if public {
            IssuerReachability::Public
        } else {
            IssuerReachability::Private
        };
    }
    let Some(raw) = issuer_url.map(str::trim).filter(|s| !s.is_empty()) else {
        return IssuerReachability::Unknown;
    };
    let Ok(parsed) = Url::parse(raw) else {
        return IssuerReachability::Unknown;
    };
    if parsed.scheme() != "https" {
        return IssuerReachability::Private;
    }
    match parsed.host() {
        Some(Host::Domain(domain)) => {
            let lower = domain.trim_end_matches('.').to_ascii_lowercase();
            let is_private_domain = lower == "localhost"
                || lower.ends_with(".localhost")
                || lower.ends_with(".local")
                || lower.ends_with(".internal")
                || lower.ends_with(".svc")
                || lower.ends_with(".cluster.local")
                || !lower.contains('.');
            if is_private_domain {
                IssuerReachability::Private
            } else {
                IssuerReachability::Public
            }
        }
        Some(Host::Ipv4(ip)) => {
            if is_non_public_ipv4(ip) {
                IssuerReachability::Private
            } else {
                IssuerReachability::Public
            }
        }
        Some(Host::Ipv6(ip)) => {
            let seg0 = ip.segments()[0];
            let is_non_public = ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || (seg0 & 0xfe00) == 0xfc00
                || (seg0 & 0xffc0) == 0xfe80;
            if is_non_public {
                IssuerReachability::Private
            } else {
                IssuerReachability::Public
            }
        }
        None => IssuerReachability::Unknown,
    }
}

fn is_non_public_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    let is_cgnat = octets[0] == 100 && (64..=127).contains(&octets[1]);
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_unspecified()
        || ip.is_documentation()
        || is_cgnat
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
        | UpstreamKind::MuseApiKey
        | UpstreamKind::MuseOauth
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
