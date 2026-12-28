use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use crate::{CacheScore, SubscriptionQuotaCandidateSnapshot};

/// Upstream backends supported by the proxy routing contract.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Upstream {
    /// Direct Anthropic API endpoint.
    AnthropicDirect {
        /// Operator-configured base URL override for this upstream.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_url: Option<Url>,
    },
    /// Direct OpenAI API endpoint.
    OpenaiDirect {
        /// Operator-configured base URL override for this upstream.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_url: Option<Url>,
    },
    /// Direct Gemini API endpoint.
    GeminiDirect {
        /// Operator-configured base URL override for this upstream.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_url: Option<Url>,
    },
    /// Direct xAI endpoint.
    XaiDirect {
        /// Operator-configured base URL override for this upstream.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_url: Option<Url>,
    },
    /// Direct Muse (Meta Model API) endpoint.
    MuseDirect {
        /// Operator-configured base URL override for this upstream.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_url: Option<Url>,
    },
}

/// Provider implemented by an upstream.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    /// Anthropic API provider.
    Anthropic,
    /// OpenAI API provider.
    Openai,
    /// Gemini API provider.
    Gemini,
    /// xAI API provider.
    Xai,
    /// Muse (Meta Model API) provider.
    Muse,
}

impl Provider {
    /// Stable lowercase wire identifier for this provider.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::Openai => "openai",
            Self::Gemini => "gemini",
            Self::Xai => "xai",
            Self::Muse => "muse",
        }
    }
}

/// Reconciled identity bound to one selected upstream's plugin dialect.
///
/// Credential material is deliberately excluded. Optional Gemini metadata is
/// copied from the stored OAuth bundle, never inferred from a URL or name.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UpstreamIdentity {
    /// Provider implemented by the selected upstream.
    pub provider: Provider,
    /// Stable six-kind upstream name, such as `gemini_oauth`.
    pub credential_kind: String,
    /// Stable identifier of the stored upstream record.
    pub upstream_id: String,
    /// Operator-configured upstream name.
    pub name: String,
    /// Operator-configured base URL, when present.
    pub base_url: Option<String>,
    /// Stored Gemini OAuth profile, absent for other credential kinds.
    pub gemini_oauth_profile: Option<String>,
    /// Stored Code Assist project identifier, when available.
    pub code_assist_project_id: Option<String>,
}

/// Credential kind used by an upstream.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialKind {
    /// Anthropic API key credential.
    ApiKey,
    /// Anthropic OAuth credential.
    Oauth,
}

/// Restrictions advertised by the token exchange. A matching permission
/// still depends on the service account's own project and model access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InferenceScope {
    list: bool,
    infer: bool,
}

impl InferenceScope {
    /// Missing, malformed or unrecognized grants convey no restriction.
    pub fn from_grant(kind: UpstreamKind, scopes: &[String]) -> Option<Self> {
        if scopes.is_empty() {
            return None;
        }
        let has = |name| scopes.iter().any(|s| s == name);
        match kind {
            UpstreamKind::OpenaiApiKey
                if scopes
                    .iter()
                    .all(|s| s.starts_with("api.") && !s.contains('*')) =>
            {
                Some(Self {
                    list: has("api.model.read"),
                    infer: has("api.model.request"),
                })
            }
            UpstreamKind::AnthropicApiKey
                if scopes.iter().all(|s| {
                    matches!(
                        s.as_str(),
                        "workspace:inference"
                            | "workspace:developer"
                            | "org:admin"
                            | "workspace:manage_tunnels"
                    )
                }) =>
            {
                let infer = has("workspace:inference") || has("workspace:developer");
                Some(Self { list: infer, infer })
            }
            _ => None,
        }
    }

    /// Only apply grants to operations covered by their permission contract.
    pub fn denies(self, path: &str) -> bool {
        if path == "/v1/models" || path.starts_with("/v1/models/") {
            !self.list
        } else {
            !self.infer
                && matches!(
                    path,
                    "/v1/messages"
                        | "/v1/messages/count_tokens"
                        | "/v1/complete"
                        | "/v1/responses"
                        | "/v1/responses/compact"
                        | "/v1/responses/input_tokens"
                        | "/v1/chat/completions"
                        | "/v1/completions"
                        | "/v1/embeddings"
                        | "/v1/images/generations"
                        | "/v1/images/edits"
                        | "/v1/images/variations"
                        | "/v1/audio/speech"
                        | "/v1/audio/transcriptions"
                        | "/v1/audio/translations"
                        | "/v1/realtime"
                        | "/v1/realtime/calls"
                )
        }
    }
}

/// Upstream record kind exposed to router plugins for candidate selection.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpstreamKind {
    /// Anthropic API-key upstream.
    #[default]
    AnthropicApiKey,
    /// Anthropic OAuth upstream.
    AnthropicOauth,
    /// OpenAI API-key upstream.
    OpenaiApiKey,
    /// OpenAI OAuth subscription upstream.
    OpenaiOauth,
    /// Gemini API-key upstream.
    GeminiApiKey,
    /// Gemini OAuth subscription upstream.
    GeminiOauth,
    /// Gemini Vertex AI API-key upstream.
    VertexApiKey,
    /// Gemini Vertex AI credential upstream.
    VertexCredential,
    /// xAI API-key upstream.
    XaiApiKey,
    /// xAI OAuth subscription upstream.
    XaiOauth,
    /// Muse (Meta Model API) API-key upstream.
    MuseApiKey,
    /// Muse Code OAuth subscription upstream.
    MuseOauth,
}
impl UpstreamKind {
    /// Returns the provider implemented by this upstream.
    pub const fn provider(self) -> Provider {
        match self {
            Self::AnthropicApiKey | Self::AnthropicOauth => Provider::Anthropic,
            Self::OpenaiApiKey | Self::OpenaiOauth => Provider::Openai,
            Self::GeminiApiKey
            | Self::GeminiOauth
            | Self::VertexApiKey
            | Self::VertexCredential => Provider::Gemini,
            Self::XaiApiKey | Self::XaiOauth => Provider::Xai,
            Self::MuseApiKey | Self::MuseOauth => Provider::Muse,
        }
    }

    /// Returns the credential kind used by this upstream.
    pub const fn credential_kind(self) -> CredentialKind {
        match self {
            Self::AnthropicApiKey
            | Self::OpenaiApiKey
            | Self::GeminiApiKey
            | Self::XaiApiKey
            | Self::MuseApiKey
            | Self::VertexApiKey
            | Self::VertexCredential => CredentialKind::ApiKey,
            Self::AnthropicOauth
            | Self::OpenaiOauth
            | Self::GeminiOauth
            | Self::XaiOauth
            | Self::MuseOauth => CredentialKind::Oauth,
        }
    }

    /// Returns the stable snake_case wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AnthropicApiKey => "anthropic_api_key",
            Self::AnthropicOauth => "anthropic_oauth",
            Self::OpenaiApiKey => "openai_api_key",
            Self::OpenaiOauth => "openai_oauth",
            Self::GeminiApiKey => "gemini_api_key",
            Self::GeminiOauth => "gemini_oauth",
            Self::VertexApiKey => "vertex_api_key",
            Self::VertexCredential => "vertex_credential",
            Self::XaiApiKey => "xai_api_key",
            Self::XaiOauth => "xai_oauth",
            Self::MuseApiKey => "muse_api_key",
            Self::MuseOauth => "muse_oauth",
        }
    }

    /// Returns the default [`CredentialMode`] for newly created records of this kind.
    pub const fn default_credential_mode(self) -> CredentialMode {
        match self {
            Self::AnthropicOauth
            | Self::OpenaiOauth
            | Self::GeminiOauth
            | Self::XaiOauth
            | Self::MuseOauth => CredentialMode::Oauth,
            Self::AnthropicApiKey
            | Self::OpenaiApiKey
            | Self::GeminiApiKey
            | Self::VertexApiKey
            | Self::VertexCredential
            | Self::XaiApiKey
            | Self::MuseApiKey => CredentialMode::StoredSecret,
        }
    }

    /// Returns `true` when this upstream kind supports Workload Identity Federation (`wif`) mode.
    pub const fn supports_wif(self) -> bool {
        matches!(
            self,
            Self::AnthropicApiKey
                | Self::OpenaiApiKey
                | Self::GeminiApiKey
                | Self::VertexCredential
        )
    }
}

/// How an upstream obtains its outbound authentication credential.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialMode {
    /// Static API key or static Google service-account/ADC JSON sealed in storage.
    #[default]
    StoredSecret,
    /// Interactive OAuth refresh/access token bundle managed in storage.
    Oauth,
    /// Two-stage Workload Identity Federation exchanging a runtime subject assertion.
    Wif,
}

impl CredentialMode {
    /// Stable lowercase wire identifier used in storage, APIs, and metrics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StoredSecret => "stored_secret",
            Self::Oauth => "oauth",
            Self::Wif => "wif",
        }
    }
}

impl fmt::Display for CredentialMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error returned when parsing a [`CredentialMode`] string fails.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("invalid credential_mode `{0}`")]
pub struct ParseCredentialModeError(String);

impl FromStr for CredentialMode {
    type Err = ParseCredentialModeError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw {
            "stored_secret" => Ok(Self::StoredSecret),
            "oauth" => Ok(Self::Oauth),
            "wif" => Ok(Self::Wif),
            other => Err(ParseCredentialModeError(other.to_owned())),
        }
    }
}

/// Available upstream candidate for routing decisions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpstreamCandidate {
    /// Stable upstream identifier.
    pub upstream_id: Uuid,
    /// Operator-facing upstream name.
    pub name: String,
    /// Upstream kind used to select compatible routing strategies.
    pub kind: UpstreamKind,
    /// Latest subscription quota snapshots for this candidate.
    #[serde(default)]
    pub subscription_quotas: Vec<SubscriptionQuotaCandidateSnapshot>,
    /// Unix timestamp in seconds for the candidate observation snapshot.
    pub observed_at_unix_secs: u64,
    /// Predicted cache utility for this candidate, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_score: Option<CacheScore>,
    /// Resolved upstream base URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Plan-capacity ratio relative to Claude Pro.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_capacity_ratio: Option<f64>,
    /// Anthropic-reported organization type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization_type: Option<String>,
    /// Anthropic-reported rate-limit tier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit_tier: Option<String>,
    /// Anthropic-reported seat tier for team plans.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat_tier: Option<String>,
}

/// Stable registry id for the built-in subscription-preference router filter.
pub const BUILTIN_SUBSCRIPTION_PREFERENCE_ID: Uuid = Uuid::from_u128(2);
/// Stable registry name for the built-in subscription-preference router filter.
pub const BUILTIN_SUBSCRIPTION_PREFERENCE_NAME: &str = "subscription-preference";
/// Providers whose subscription quota semantics are supported by the built-in
/// subscription-preference filter (single source of truth for runtime and admin).
pub const BUILTIN_SUBSCRIPTION_PREFERENCE_SUPPORTED_PROVIDERS: [Provider; 5] = [
    Provider::Anthropic,
    Provider::Openai,
    Provider::Gemini,
    Provider::Xai,
    Provider::Muse,
];

/// Anthropic request/response header naming the workspace an org-scoped API key acts in.
pub const ANTHROPIC_WORKSPACE_ID_HEADER: &str = "anthropic-workspace-id";

/// Anthropic identity header slots projected into lifecycle header snapshots.
pub const ANTHROPIC_IDENTITY_HEADERS: &[&str] = &[
    "anthropic-organization-id",
    "anthropic-account-uuid",
    ANTHROPIC_WORKSPACE_ID_HEADER,
];

#[cfg(test)]
mod tests {
    use super::UpstreamKind;
    use crate::{CredentialKind, CredentialMode, Provider};

    #[test]
    fn anthropic_api_key_has_provider_neutral_classification() {
        assert_eq!(
            UpstreamKind::AnthropicApiKey.provider(),
            Provider::Anthropic
        );
        assert_eq!(
            UpstreamKind::AnthropicApiKey.credential_kind(),
            CredentialKind::ApiKey
        );
    }

    #[test]
    fn anthropic_oauth_has_provider_neutral_classification() {
        assert_eq!(UpstreamKind::AnthropicOauth.provider(), Provider::Anthropic);
        assert_eq!(
            UpstreamKind::AnthropicOauth.credential_kind(),
            CredentialKind::Oauth
        );
    }

    #[test]
    fn gemini_oauth_has_gemini_oauth_classification() {
        assert_eq!(UpstreamKind::GeminiOauth.provider(), Provider::Gemini);
        assert_eq!(
            UpstreamKind::GeminiOauth.credential_kind(),
            CredentialKind::Oauth
        );
        assert_eq!(UpstreamKind::GeminiOauth.as_str(), "gemini_oauth");
    }

    #[test]
    fn upstream_kind_wire_names_remain_exact() {
        assert_eq!(UpstreamKind::AnthropicApiKey.as_str(), "anthropic_api_key");
        assert_eq!(UpstreamKind::AnthropicOauth.as_str(), "anthropic_oauth");
    }
    #[test]
    fn muse_kinds_map_to_provider_credential_and_mode() {
        for (kind, credential, mode, wire_name) in [
            (
                UpstreamKind::MuseApiKey,
                CredentialKind::ApiKey,
                CredentialMode::StoredSecret,
                "muse_api_key",
            ),
            (
                UpstreamKind::MuseOauth,
                CredentialKind::Oauth,
                CredentialMode::Oauth,
                "muse_oauth",
            ),
        ] {
            assert_eq!(kind.provider(), Provider::Muse);
            assert_eq!(kind.credential_kind(), credential);
            assert_eq!(kind.default_credential_mode(), mode);
            assert_eq!(kind.as_str(), wire_name);
            assert_eq!(
                serde_json::to_value(kind).expect("kind serializes"),
                wire_name
            );
            assert!(!kind.supports_wif());
        }
        assert_eq!(
            serde_json::to_value(Provider::Muse).expect("provider serializes"),
            Provider::Muse.as_str()
        );
    }

    #[test]
    fn qa_kind_1_all_eight_kinds_keep_provider_credential_and_wire_mappings() {
        let mappings = [
            (
                UpstreamKind::AnthropicApiKey,
                Provider::Anthropic,
                CredentialKind::ApiKey,
                "anthropic_api_key",
            ),
            (
                UpstreamKind::AnthropicOauth,
                Provider::Anthropic,
                CredentialKind::Oauth,
                "anthropic_oauth",
            ),
            (
                UpstreamKind::OpenaiApiKey,
                Provider::Openai,
                CredentialKind::ApiKey,
                "openai_api_key",
            ),
            (
                UpstreamKind::OpenaiOauth,
                Provider::Openai,
                CredentialKind::Oauth,
                "openai_oauth",
            ),
            (
                UpstreamKind::GeminiApiKey,
                Provider::Gemini,
                CredentialKind::ApiKey,
                "gemini_api_key",
            ),
            (
                UpstreamKind::GeminiOauth,
                Provider::Gemini,
                CredentialKind::Oauth,
                "gemini_oauth",
            ),
            (
                UpstreamKind::VertexApiKey,
                Provider::Gemini,
                CredentialKind::ApiKey,
                "vertex_api_key",
            ),
            (
                UpstreamKind::VertexCredential,
                Provider::Gemini,
                CredentialKind::ApiKey,
                "vertex_credential",
            ),
        ];
        for (kind, provider, credential, wire_name) in mappings {
            assert_eq!(kind.provider(), provider);
            assert_eq!(kind.credential_kind(), credential);
            assert_eq!(kind.as_str(), wire_name);
        }
    }

    #[test]
    fn upstream_kinds_contract_json_matches_enum() {
        #[derive(serde::Deserialize)]
        struct ContractEntry {
            kind: UpstreamKind,
            provider: Provider,
        }

        const CONTRACT_JSON: &str =
            include_str!("../../../web/src/lib/__contract__/upstream_kinds.json");
        let entries: Vec<ContractEntry> =
            serde_json::from_str(CONTRACT_JSON).expect("upstream_kinds.json must parse");

        // Exhaustive list ensures adding a new UpstreamKind variant forces updating the contract.
        let expected_variants = [
            UpstreamKind::AnthropicApiKey,
            UpstreamKind::AnthropicOauth,
            UpstreamKind::OpenaiApiKey,
            UpstreamKind::OpenaiOauth,
            UpstreamKind::GeminiApiKey,
            UpstreamKind::GeminiOauth,
            UpstreamKind::VertexApiKey,
            UpstreamKind::VertexCredential,
            UpstreamKind::XaiApiKey,
            UpstreamKind::XaiOauth,
            UpstreamKind::MuseApiKey,
            UpstreamKind::MuseOauth,
        ];
        for variant in expected_variants {
            match variant {
                UpstreamKind::AnthropicApiKey
                | UpstreamKind::AnthropicOauth
                | UpstreamKind::OpenaiApiKey
                | UpstreamKind::OpenaiOauth
                | UpstreamKind::GeminiApiKey
                | UpstreamKind::GeminiOauth
                | UpstreamKind::VertexApiKey
                | UpstreamKind::VertexCredential
                | UpstreamKind::XaiApiKey
                | UpstreamKind::XaiOauth
                | UpstreamKind::MuseApiKey
                | UpstreamKind::MuseOauth => {}
            }
        }

        assert_eq!(
            entries.len(),
            expected_variants.len(),
            "upstream_kinds.json entry count drifted from UpstreamKind"
        );
        for entry in &entries {
            assert_eq!(
                entry.kind.provider(),
                entry.provider,
                "provider mismatch for {:?}",
                entry.kind
            );
        }
        for variant in expected_variants {
            assert_eq!(
                entries.iter().filter(|entry| entry.kind == variant).count(),
                1,
                "missing or duplicate contract entry for {:?}",
                variant
            );
        }
    }
}
