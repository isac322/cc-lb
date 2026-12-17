//! Non-secret Workload Identity Federation (WIF) domain model and validation.

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::UpstreamKind;

/// Schema version for [`WifConfig`].
pub const WIF_CONFIG_SCHEMA_VERSION: u8 = 1;

/// Non-secret two-stage Workload Identity Federation configuration stored per upstream.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WifConfig {
    /// Config schema version (must equal [`WIF_CONFIG_SCHEMA_VERSION`]).
    #[serde(default = "default_wif_schema_version")]
    pub version: u8,
    /// Stage 1 runtime subject assertion source.
    pub subject_source: WifSubjectSource,
    /// Stage 2 upstream provider token exchange parameters.
    pub exchange: WifExchangeConfig,
}

const fn default_wif_schema_version() -> u8 {
    WIF_CONFIG_SCHEMA_VERSION
}

/// Stage 1 runtime source that acquires the short-lived workload identity proof.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WifSubjectSource {
    /// Projected/mounted token file on local filesystem (symlink-safe reader, root-jailed).
    File {
        /// Absolute file path inside `[upstream_wif.allowed_file_roots]`.
        path: String,
    },
    /// In-cluster Kubernetes ServiceAccount TokenRequest API.
    K8sTokenRequest {
        /// Kubernetes namespace containing the target ServiceAccount.
        namespace: String,
        /// Target Kubernetes ServiceAccount name.
        service_account: String,
        /// Explicit OIDC audience requested on the TokenRequest (`audiences` field).
        audience: String,
        /// Optional requested lifetime in seconds (`>= 600` per Kubernetes API).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expiration_seconds: Option<u32>,
    },
    /// GCP / GKE metadata server (`169.254.169.254`).
    GcpMetadata {
        /// Service account email or `"default"`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        service_account: Option<String>,
        /// Target OIDC audience for `/identity` requests (not used for direct `/token` mode).
        #[serde(default)]
        audience: String,
    },
    /// AWS STS `GetCallerIdentity` assertion signed from IMDSv2 / IRSA / Pod Identity / ECS.
    AwsSts {
        /// Expected OIDC / federated audience parameter.
        audience: String,
        /// Optional STS regional endpoint region (e.g., `us-east-1`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        region: Option<String>,
    },
    /// Azure Instance Metadata Service (IMDS) Managed Identity token endpoint.
    AzureImds {
        /// Target Entra resource URI (`resource` query parameter).
        resource: String,
        /// Optional User-Assigned Managed Identity client ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_id: Option<String>,
        /// Optional User-Assigned Managed Identity object ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        object_id: Option<String>,
        /// Optional Azure Resource Manager resource ID (`msi_res_id`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        msi_res_id: Option<String>,
    },
    /// SPIFFE Workload API `FetchJWTSVID` over a Unix Domain Socket.
    SpiffeSocket {
        /// Target audience list (non-empty) passed to `FetchJWTSVID`.
        audience: Vec<String>,
        /// Optional specific SPIFFE ID (`spiffe://...`) selector.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spiffe_id: Option<String>,
    },
}

/// OpenAI RFC 8693 `subject_token_type` identifier.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OpenaiSubjectTokenType {
    /// `urn:ietf:params:oauth:token-type:jwt`
    #[default]
    Jwt,
    /// `urn:ietf:params:oauth:token-type:id_token`
    IdToken,
}

impl OpenaiSubjectTokenType {
    /// RFC 8693 URN string sent to OpenAI's `/oauth/token` endpoint.
    pub const fn as_urn(self) -> &'static str {
        match self {
            Self::Jwt => "urn:ietf:params:oauth:token-type:jwt",
            Self::IdToken => "urn:ietf:params:oauth:token-type:id_token",
        }
    }
}

/// Stage 2 upstream provider token exchange configuration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WifExchangeConfig {
    /// Anthropic RFC 7523 JWT-bearer exchange at `https://api.anthropic.com/v1/oauth/token`.
    AnthropicRfc7523 {
        /// Federation rule ID (`fdrl_...`).
        federation_rule_id: String,
        /// Anthropic organization UUID/ID.
        organization_id: String,
        /// Target Anthropic service account ID (`svac_...`).
        service_account_id: String,
        /// Optional Anthropic workspace ID (`wrkspc_...`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_id: Option<String>,
        /// Expected `aud` claim verified on Stage 1 JWT before transmitting to Stage 2.
        expected_audience: String,
    },
    /// OpenAI RFC 8693 token exchange at `https://auth.openai.com/oauth/token`.
    OpenaiRfc8693 {
        /// OpenAI Workload Identity Provider ID configured in OpenAI Org settings.
        identity_provider_id: String,
        /// OpenAI Platform service account ID.
        service_account_id: String,
        /// RFC 8693 `subject_token_type` (`jwt` or `id_token`).
        #[serde(default)]
        subject_token_type: OpenaiSubjectTokenType,
        /// Expected `aud` claim verified on Stage 1 JWT before transmitting to Stage 2.
        expected_audience: String,
    },
    /// Google Cloud Security Token Service (STS RFC 8693) + optional IAM impersonation.
    GoogleSts {
        /// Full resource name: `//iam.googleapis.com/projects/.../locations/global/workloadIdentityPools/.../providers/...`.
        workload_identity_provider: String,
        /// Optional Google Service Account email for `generateAccessToken` impersonation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        service_account_email: Option<String>,
        /// Optional quota project ID sent via `x-goog-user-project` on upstream inference calls.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quota_project_id: Option<String>,
        /// OAuth scopes requested (defaults to `https://www.googleapis.com/auth/cloud-platform`).
        #[serde(default)]
        scopes: Vec<String>,
    },
    /// Direct GCP metadata `/token` minting on GKE / GCE without STS hop.
    GoogleDirectMetadata {
        /// Service account email or `"default"`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        service_account: Option<String>,
        /// Optional quota project ID sent via `x-goog-user-project`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quota_project_id: Option<String>,
        /// Expected OAuth scopes (checked against metadata config if specified).
        #[serde(default)]
        scopes: Vec<String>,
    },
}

impl WifExchangeConfig {
    /// Canonical exchange kind name used by `ProviderWifDescriptor`.
    pub const fn kind_str(&self) -> &'static str {
        match self {
            Self::AnthropicRfc7523 { .. } => "anthropic_rfc7523",
            Self::OpenaiRfc8693 { .. } => "openai_rfc8693",
            Self::GoogleSts { .. } => "google_sts",
            Self::GoogleDirectMetadata { .. } => "google_direct_metadata",
        }
    }

    /// Returns the expected audience string enforced against Stage 1 proofs, when applicable.
    pub fn expected_audience(&self) -> Option<&str> {
        match self {
            Self::AnthropicRfc7523 {
                expected_audience, ..
            } => Some(expected_audience.as_str()),
            Self::OpenaiRfc8693 {
                expected_audience, ..
            } => Some(expected_audience.as_str()),
            Self::GoogleSts {
                workload_identity_provider,
                ..
            } => Some(workload_identity_provider.as_str()),
            Self::GoogleDirectMetadata { .. } => None,
        }
    }
}

/// Validation failure returned by [`WifConfig::validate_for_kind`].
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("invalid WIF config `{field}`: {message}")]
pub struct WifValidationError {
    /// Dotted field path of the offending field.
    pub field: String,
    /// Human-readable reason.
    pub message: String,
}

impl WifValidationError {
    fn new(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            message: message.into(),
        }
    }
}

impl WifConfig {
    /// Validates structural, security (confused-deputy), and provider-compatibility invariants.
    pub fn validate_for_kind(&self, kind: UpstreamKind) -> Result<(), WifValidationError> {
        if self.version != WIF_CONFIG_SCHEMA_VERSION {
            return Err(WifValidationError::new(
                "version",
                format!("unsupported WIF config version {}", self.version),
            ));
        }
        if !kind.supports_wif() {
            return Err(WifValidationError::new(
                "kind",
                format!("upstream kind `{}` does not support WIF", kind.as_str()),
            ));
        }

        self.validate_exchange_matches_kind(kind)?;
        self.validate_subject_source()?;
        self.validate_audience_binding()?;
        Ok(())
    }

    fn validate_exchange_matches_kind(&self, kind: UpstreamKind) -> Result<(), WifValidationError> {
        match (kind, &self.exchange) {
            (
                UpstreamKind::AnthropicApiKey,
                WifExchangeConfig::AnthropicRfc7523 {
                    federation_rule_id,
                    organization_id,
                    service_account_id,
                    workspace_id,
                    expected_audience,
                },
            ) => {
                validate_token_field("exchange.federation_rule_id", federation_rule_id)?;
                validate_token_field("exchange.organization_id", organization_id)?;
                validate_token_field("exchange.service_account_id", service_account_id)?;
                if let Some(ws) = workspace_id.as_deref() {
                    validate_token_field("exchange.workspace_id", ws)?;
                }
                validate_audience("exchange.expected_audience", expected_audience)?;
                reject_cross_provider_audience(
                    "exchange.expected_audience",
                    expected_audience,
                    "anthropic",
                )?;
            }
            (
                UpstreamKind::OpenaiApiKey,
                WifExchangeConfig::OpenaiRfc8693 {
                    identity_provider_id,
                    service_account_id,
                    expected_audience,
                    ..
                },
            ) => {
                validate_token_field("exchange.identity_provider_id", identity_provider_id)?;
                validate_token_field("exchange.service_account_id", service_account_id)?;
                validate_audience("exchange.expected_audience", expected_audience)?;
                reject_cross_provider_audience(
                    "exchange.expected_audience",
                    expected_audience,
                    "openai",
                )?;
            }
            (
                UpstreamKind::VertexCredential | UpstreamKind::GeminiApiKey,
                WifExchangeConfig::GoogleSts {
                    workload_identity_provider,
                    service_account_email,
                    quota_project_id,
                    scopes,
                },
            ) => {
                validate_google_wip(workload_identity_provider)?;
                if let Some(email) = service_account_email.as_deref() {
                    validate_url_segment("exchange.service_account_email", email)?;
                }
                if let Some(project) = quota_project_id.as_deref() {
                    validate_token_field("exchange.quota_project_id", project)?;
                }
                validate_scopes("exchange.scopes", scopes)?;
            }
            (
                UpstreamKind::VertexCredential | UpstreamKind::GeminiApiKey,
                WifExchangeConfig::GoogleDirectMetadata {
                    service_account,
                    quota_project_id,
                    scopes,
                },
            ) => {
                if !matches!(self.subject_source, WifSubjectSource::GcpMetadata { .. }) {
                    return Err(WifValidationError::new(
                        "subject_source",
                        "google_direct_metadata requires subject_source.kind = gcp_metadata",
                    ));
                }
                if let Some(sa) = service_account.as_deref() {
                    validate_url_segment("exchange.service_account", sa)?;
                }
                if let Some(project) = quota_project_id.as_deref() {
                    validate_token_field("exchange.quota_project_id", project)?;
                }
                validate_scopes("exchange.scopes", scopes)?;
            }
            _ => {
                return Err(WifValidationError::new(
                    "exchange.kind",
                    format!(
                        "exchange kind `{}` is not valid for upstream kind `{}`",
                        self.exchange.kind_str(),
                        kind.as_str()
                    ),
                ));
            }
        }
        Ok(())
    }

    fn validate_subject_source(&self) -> Result<(), WifValidationError> {
        match &self.subject_source {
            WifSubjectSource::File { path } => {
                validate_clean_non_empty("subject_source.path", path)?;
                if !path.starts_with('/') {
                    return Err(WifValidationError::new(
                        "subject_source.path",
                        "must be an absolute path",
                    ));
                }
            }
            WifSubjectSource::K8sTokenRequest {
                namespace,
                service_account,
                audience,
                expiration_seconds,
            } => {
                validate_url_segment("subject_source.namespace", namespace)?;
                validate_url_segment("subject_source.service_account", service_account)?;
                validate_audience("subject_source.audience", audience)?;
                if let Some(exp) = expiration_seconds
                    && *exp < 600
                {
                    return Err(WifValidationError::new(
                        "subject_source.expiration_seconds",
                        "must be at least 600 seconds",
                    ));
                }
            }
            WifSubjectSource::GcpMetadata {
                service_account,
                audience,
            } => {
                if let Some(sa) = service_account.as_deref() {
                    validate_url_segment("subject_source.service_account", sa)?;
                }
                if !matches!(
                    self.exchange,
                    WifExchangeConfig::GoogleDirectMetadata { .. }
                ) {
                    validate_audience("subject_source.audience", audience)?;
                }
            }
            WifSubjectSource::AwsSts { audience, region } => {
                validate_audience("subject_source.audience", audience)?;
                if let Some(r) = region.as_deref() {
                    validate_token_field("subject_source.region", r)?;
                }
            }
            WifSubjectSource::AzureImds {
                resource,
                client_id,
                object_id,
                msi_res_id,
            } => {
                validate_audience("subject_source.resource", resource)?;
                let specified = [
                    client_id.is_some(),
                    object_id.is_some(),
                    msi_res_id.is_some(),
                ]
                .into_iter()
                .filter(|b| *b)
                .count();
                if specified > 1 {
                    return Err(WifValidationError::new(
                        "subject_source",
                        "specify at most one of client_id, object_id, or msi_res_id",
                    ));
                }
                if let Some(v) = client_id.as_deref() {
                    validate_token_field("subject_source.client_id", v)?;
                }
                if let Some(v) = object_id.as_deref() {
                    validate_token_field("subject_source.object_id", v)?;
                }
                if let Some(v) = msi_res_id.as_deref() {
                    validate_clean_non_empty("subject_source.msi_res_id", v)?;
                }
            }
            WifSubjectSource::SpiffeSocket {
                audience,
                spiffe_id,
            } => {
                if audience.is_empty() {
                    return Err(WifValidationError::new(
                        "subject_source.audience",
                        "must contain at least one audience",
                    ));
                }
                for item in audience {
                    validate_audience("subject_source.audience", item)?;
                }
                if let Some(id) = spiffe_id.as_deref() {
                    validate_token_field("subject_source.spiffe_id", id)?;
                    if !id.starts_with("spiffe://") {
                        return Err(WifValidationError::new(
                            "subject_source.spiffe_id",
                            "must start with `spiffe://`",
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    fn validate_audience_binding(&self) -> Result<(), WifValidationError> {
        let Some(expected) = self.exchange.expected_audience() else {
            return Ok(());
        };
        match &self.subject_source {
            WifSubjectSource::File { .. } => Ok(()),
            WifSubjectSource::K8sTokenRequest { audience, .. }
            | WifSubjectSource::GcpMetadata { audience, .. }
            | WifSubjectSource::AwsSts { audience, .. } => {
                if !google_or_exact_audience_matches(audience, expected, &self.exchange) {
                    return Err(WifValidationError::new(
                        "subject_source.audience",
                        "Stage 1 audience must match Stage 2 expected_audience to prevent confused-deputy token forwarding",
                    ));
                }
                Ok(())
            }
            WifSubjectSource::AzureImds { resource, .. } => {
                if !google_or_exact_audience_matches(resource, expected, &self.exchange) {
                    return Err(WifValidationError::new(
                        "subject_source.resource",
                        "Azure IMDS resource must match Stage 2 expected_audience",
                    ));
                }
                Ok(())
            }
            WifSubjectSource::SpiffeSocket { audience, .. } => {
                if !audience
                    .iter()
                    .any(|a| google_or_exact_audience_matches(a, expected, &self.exchange))
                {
                    return Err(WifValidationError::new(
                        "subject_source.audience",
                        "SPIFFE audience must include Stage 2 expected_audience",
                    ));
                }
                Ok(())
            }
        }
    }
}

fn google_or_exact_audience_matches(
    stage1_aud: &str,
    stage2_expected: &str,
    exchange: &WifExchangeConfig,
) -> bool {
    if stage1_aud == stage2_expected {
        return true;
    }
    if matches!(exchange, WifExchangeConfig::GoogleSts { .. }) {
        // Google STS accepts both `//iam.googleapis.com/<wip>` and `https://iam.googleapis.com/<wip>`.
        let stripped1 = stage1_aud
            .strip_prefix("https://iam.googleapis.com/")
            .or_else(|| stage1_aud.strip_prefix("//iam.googleapis.com/"));
        let stripped2 = stage2_expected
            .strip_prefix("https://iam.googleapis.com/")
            .or_else(|| stage2_expected.strip_prefix("//iam.googleapis.com/"));
        if let (Some(a), Some(b)) = (stripped1, stripped2) {
            return a == b;
        }
    }
    false
}

fn validate_clean_non_empty(field: &str, value: &str) -> Result<(), WifValidationError> {
    if value.trim().is_empty() {
        return Err(WifValidationError::new(field, "must not be empty"));
    }
    if value.bytes().any(|b| b == 0 || b.is_ascii_control()) {
        return Err(WifValidationError::new(
            field,
            "must not contain control characters",
        ));
    }
    Ok(())
}

fn validate_token_field(field: &str, value: &str) -> Result<(), WifValidationError> {
    validate_clean_non_empty(field, value)?;
    if value.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(WifValidationError::new(
            field,
            "must not contain whitespace",
        ));
    }
    Ok(())
}

fn validate_url_segment(field: &str, value: &str) -> Result<(), WifValidationError> {
    validate_token_field(field, value)?;
    if value == "."
        || value == ".."
        || value.contains('/')
        || value.contains('\\')
        || value.contains('?')
        || value.contains('#')
        || value.contains('%')
    {
        return Err(WifValidationError::new(
            field,
            "must be a safe URL path segment without `/`, `\\`, `?`, `#`, `%`, `.`, or `..`",
        ));
    }
    Ok(())
}

fn validate_audience(field: &str, value: &str) -> Result<(), WifValidationError> {
    validate_token_field(field, value)?;
    if value == "*" || value.contains('*') {
        return Err(WifValidationError::new(
            field,
            "wildcard audiences are forbidden",
        ));
    }
    Ok(())
}

fn reject_cross_provider_audience(
    field: &str,
    audience: &str,
    owner: &str,
) -> Result<(), WifValidationError> {
    let lower = audience.to_ascii_lowercase();
    let other_markers: &[&str] = match owner {
        "anthropic" => &["openai.com", "sts.googleapis.com", "iam.googleapis.com"],
        "openai" => &[
            "anthropic.com",
            "platform.claude.com",
            "sts.googleapis.com",
            "iam.googleapis.com",
        ],
        _ => &[],
    };
    if other_markers.iter().any(|marker| lower.contains(marker)) {
        return Err(WifValidationError::new(
            field,
            format!("audience `{audience}` belongs to a different provider than `{owner}`"),
        ));
    }
    Ok(())
}

fn validate_google_wip(wip: &str) -> Result<(), WifValidationError> {
    validate_token_field("exchange.workload_identity_provider", wip)?;
    if !wip.starts_with("//iam.googleapis.com/projects/")
        || !wip.contains("/locations/")
        || !wip.contains("/workloadIdentityPools/")
        || !wip.contains("/providers/")
    {
        return Err(WifValidationError::new(
            "exchange.workload_identity_provider",
            "must match `//iam.googleapis.com/projects/<number>/locations/global/workloadIdentityPools/<pool>/providers/<provider>`",
        ));
    }
    Ok(())
}

fn validate_scopes(field: &str, scopes: &[String]) -> Result<(), WifValidationError> {
    let mut seen = BTreeSet::new();
    for scope in scopes {
        validate_token_field(field, scope)?;
        if !seen.insert(scope.as_str()) {
            return Err(WifValidationError::new(field, "duplicate scope"));
        }
    }
    Ok(())
}

/// Returns the deterministic canonical JSON string representation for [`WifConfig`].
///
/// Uses `serde_json::to_vec` so struct declaration order and hash stability follow ADR 0002.
pub fn canonical_wif_config_json(config: &WifConfig) -> Result<String, serde_json::Error> {
    let bytes = serde_json::to_vec(config)?;
    Ok(String::from_utf8(bytes).unwrap_or_default())
}

/// Returns the SHA-256 hex digest of [`canonical_wif_config_json`].
pub fn canonical_wif_config_hash(config: &WifConfig) -> Result<String, serde_json::Error> {
    let bytes = serde_json::to_vec(config)?;
    let digest = Sha256::digest(&bytes);
    Ok(hex::encode(digest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_anthropic_file() -> WifConfig {
        WifConfig {
            version: 1,
            subject_source: WifSubjectSource::File {
                path: "/var/run/secrets/tokens/anthropic".to_owned(),
            },
            exchange: WifExchangeConfig::AnthropicRfc7523 {
                federation_rule_id: "fdrl_01".to_owned(),
                organization_id: "org_01".to_owned(),
                service_account_id: "svac_01".to_owned(),
                workspace_id: Some("wrkspc_01".to_owned()),
                expected_audience: "https://api.anthropic.com".to_owned(),
            },
        }
    }

    #[test]
    fn canonical_hash_is_deterministic_across_round_trips() {
        let cfg = sample_anthropic_file();
        let json = canonical_wif_config_json(&cfg).expect("serialize");
        let parsed: WifConfig = serde_json::from_str(&json).expect("round-trip");
        assert_eq!(parsed, cfg);
        assert_eq!(
            canonical_wif_config_hash(&cfg).expect("hash1"),
            canonical_wif_config_hash(&parsed).expect("hash2")
        );
    }

    #[test]
    fn rejects_mismatched_stage1_and_stage2_audiences() {
        let cfg = WifConfig {
            version: 1,
            subject_source: WifSubjectSource::K8sTokenRequest {
                namespace: "default".to_owned(),
                service_account: "cc-lb".to_owned(),
                audience: "https://wrong.example.com".to_owned(),
                expiration_seconds: Some(900),
            },
            exchange: WifExchangeConfig::OpenaiRfc8693 {
                identity_provider_id: "idp_1".to_owned(),
                service_account_id: "sa_1".to_owned(),
                subject_token_type: OpenaiSubjectTokenType::Jwt,
                expected_audience: "https://api.openai.com/v1".to_owned(),
            },
        };
        let err = cfg
            .validate_for_kind(UpstreamKind::OpenaiApiKey)
            .expect_err("audience mismatch must fail");
        assert_eq!(err.field, "subject_source.audience");
    }

    #[test]
    fn rejects_cross_provider_audience_and_incompatible_exchange() {
        let mut cross = sample_anthropic_file();
        if let WifExchangeConfig::AnthropicRfc7523 {
            expected_audience, ..
        } = &mut cross.exchange
        {
            *expected_audience = "https://api.openai.com/v1".to_owned();
        }
        assert!(
            cross
                .validate_for_kind(UpstreamKind::AnthropicApiKey)
                .is_err()
        );
        assert!(cross.validate_for_kind(UpstreamKind::XaiApiKey).is_err());
        assert!(
            sample_anthropic_file()
                .validate_for_kind(UpstreamKind::OpenaiApiKey)
                .is_err()
        );
    }

    #[test]
    fn google_sts_accepts_https_or_slash_iam_audience() {
        let cfg = WifConfig {
            version: 1,
            subject_source: WifSubjectSource::K8sTokenRequest {
                namespace: "prod".to_owned(),
                service_account: "proxy".to_owned(),
                audience: "https://iam.googleapis.com/projects/123456/locations/global/workloadIdentityPools/p/providers/k8s".to_owned(),
                expiration_seconds: Some(3600),
            },
            exchange: WifExchangeConfig::GoogleSts {
                workload_identity_provider: "//iam.googleapis.com/projects/123456/locations/global/workloadIdentityPools/p/providers/k8s".to_owned(),
                service_account_email: Some("sa@proj.iam.gserviceaccount.com".to_owned()),
                quota_project_id: Some("proj-123".to_owned()),
                scopes: vec!["https://www.googleapis.com/auth/cloud-platform".to_owned()],
            },
        };
        cfg.validate_for_kind(UpstreamKind::VertexCredential)
            .expect("vertex sts valid");
        cfg.validate_for_kind(UpstreamKind::GeminiApiKey)
            .expect("gemini sts valid");
    }

    #[test]
    fn rejects_url_path_injection_in_url_segments() {
        for bad in [
            "../admin", "a/b", "sa?x=1", "sa#frag", "sa%2f", ".", "..", "a\\b",
        ] {
            let k8s_ns = WifConfig {
                version: 1,
                subject_source: WifSubjectSource::K8sTokenRequest {
                    namespace: bad.to_owned(),
                    service_account: "proxy".to_owned(),
                    audience: "https://api.openai.com/v1".to_owned(),
                    expiration_seconds: Some(900),
                },
                exchange: WifExchangeConfig::OpenaiRfc8693 {
                    identity_provider_id: "idp_1".to_owned(),
                    service_account_id: "sa_1".to_owned(),
                    subject_token_type: OpenaiSubjectTokenType::Jwt,
                    expected_audience: "https://api.openai.com/v1".to_owned(),
                },
            };
            assert!(
                k8s_ns
                    .validate_for_kind(UpstreamKind::OpenaiApiKey)
                    .is_err(),
                "namespace `{bad}` must fail"
            );

            let k8s_sa = WifConfig {
                version: 1,
                subject_source: WifSubjectSource::K8sTokenRequest {
                    namespace: "prod".to_owned(),
                    service_account: bad.to_owned(),
                    audience: "https://api.openai.com/v1".to_owned(),
                    expiration_seconds: Some(900),
                },
                exchange: WifExchangeConfig::OpenaiRfc8693 {
                    identity_provider_id: "idp_1".to_owned(),
                    service_account_id: "sa_1".to_owned(),
                    subject_token_type: OpenaiSubjectTokenType::Jwt,
                    expected_audience: "https://api.openai.com/v1".to_owned(),
                },
            };
            assert!(
                k8s_sa
                    .validate_for_kind(UpstreamKind::OpenaiApiKey)
                    .is_err(),
                "service_account `{bad}` must fail"
            );

            let gcp_sa = WifConfig {
                version: 1,
                subject_source: WifSubjectSource::GcpMetadata {
                    service_account: Some(bad.to_owned()),
                    audience: String::new(),
                },
                exchange: WifExchangeConfig::GoogleDirectMetadata {
                    service_account: Some(bad.to_owned()),
                    quota_project_id: None,
                    scopes: vec![],
                },
            };
            assert!(
                gcp_sa
                    .validate_for_kind(UpstreamKind::VertexCredential)
                    .is_err(),
                "GCP SA `{bad}` must fail"
            );
        }
    }
}
