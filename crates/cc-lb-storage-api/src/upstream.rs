use async_trait::async_trait;
use cc_lb_aead::EncryptedOAuthTokens;
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

pub use cc_lb_domain::{
    CredentialKind, CredentialMode, Provider, VertexApiVersion, VertexCredentialType, VertexTarget,
    VertexUpstreamConfig, WifConfig, canonical_wif_config_hash, canonical_wif_config_json,
};

use crate::{AuditActorFields, AuditEntry, StorageError, StorageResult};

pub use cc_lb_domain::UpstreamKind;

/// A provider definitively rejected the configured WIF token exchange.
pub const WIF_RECONFIGURATION_REQUIRED: &str = "wif_reconfiguration_required";

/// The operator-visible result of a delegated check of a stored WIF credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WifRecheckState {
    Pending,
    Ok,
    Rejected,
    Unreachable,
    Superseded,
}

impl WifRecheckState {
    pub fn from_storage(value: &str) -> StorageResult<Self> {
        match value {
            "pending" => Ok(Self::Pending),
            "ok" => Ok(Self::Ok),
            "rejected" => Ok(Self::Rejected),
            "unreachable" => Ok(Self::Unreachable),
            "superseded" => Ok(Self::Superseded),
            _ => Err(StorageError::Corrupted {
                message: "invalid WIF recheck state".into(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WifRecheckStatus {
    pub recheck_id: Uuid,
    pub status: WifRecheckState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WifRecheckLease {
    pub recheck_id: Uuid,
    pub upstream_id: Uuid,
    pub revision: u64,
    pub token: Uuid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifRecheckOutcome {
    Exchanged,
    /// A definitive exchange rejection. This may latch the credential failure.
    Terminal,
    /// The saved config is not allowed by the credential worker's policy.
    Rejected,
    /// The worker could not establish whether the configured exchange works.
    Unreachable,
    Superseded,
}

impl WifRecheckOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Exchanged => "ok",
            Self::Terminal | Self::Rejected => "rejected",
            Self::Unreachable => "unreachable",
            Self::Superseded => "superseded",
        }
    }

    /// Audit the worker's actual revision-fenced outcome, without provider
    /// response bodies or credentials. The recheck ID identifies the request.
    pub fn completion_audit(self, lease: WifRecheckLease, ts: u64) -> AuditEntry {
        let actor = AuditActorFields::system("wif_recheck");
        let verdict = self.as_str();
        AuditEntry {
            ts,
            request_id: lease.recheck_id.to_string(),
            route: format!("/admin/v1/upstreams/{}/preflight", lease.upstream_id),
            upstream: lease.upstream_id.to_string(),
            status: match self {
                Self::Exchanged => 200,
                Self::Terminal | Self::Rejected => 422,
                Self::Unreachable => 502,
                Self::Superseded => 409,
            },
            admin_action: Some(format!(
                "upstream_recheck(id={}, recheck_id={}, verdict={verdict})",
                lease.upstream_id, lease.recheck_id,
            )),
            actor: Some(actor.actor),
            actor_authority: Some(actor.authority),
            actor_subject: Some(actor.subject),
            actor_kind: Some(actor.kind),
            payload: Some(serde_json::json!({
                "upstream_id": lease.upstream_id,
                "recheck_id": lease.recheck_id,
                "spec_revision": lease.revision,
                "verdict": verdict,
            })),
            ..Default::default()
        }
    }
}

/// Explicit, durable checks of saved WIF credentials. No caller-supplied
/// credential configuration or destinations cross the delegation boundary.
#[async_trait]
pub trait WifRecheckStore: Send + Sync {
    /// Queue the current revision or return its already pending request.
    async fn enqueue_wif_recheck(
        &self,
        upstream_id: Uuid,
        revision: u64,
        requested_by: &str,
    ) -> StorageResult<Uuid>;

    /// Read one specific recheck of this upstream, or the latest when `recheck_id` is absent.
    async fn get_wif_recheck(
        &self,
        upstream_id: Uuid,
        recheck_id: Option<Uuid>,
    ) -> StorageResult<Option<WifRecheckStatus>>;

    async fn claim_wif_recheck(&self, token: Uuid) -> StorageResult<Option<WifRecheckLease>>;

    /// Settle a live lease, atomically applying any credential recovery at
    /// the checked revision. Returns false when the worker no longer owns it.
    async fn finish_wif_recheck(
        &self,
        lease: WifRecheckLease,
        outcome: WifRecheckOutcome,
    ) -> StorageResult<bool>;
}

/// Returns whether a credential failure reason is terminal for an upstream kind.
pub fn credential_failure_is_terminal(kind: UpstreamKind, reason: Option<&str>) -> bool {
    credential_failure_is_terminal_for_mode(kind, kind.default_credential_mode(), reason)
}

/// Returns whether a credential failure reason is terminal for `(kind, credential_mode)`.
///
/// For WIF, only a definitive token exchange configuration failure latches.
pub fn credential_failure_is_terminal_for_mode(
    kind: UpstreamKind,
    credential_mode: CredentialMode,
    reason: Option<&str>,
) -> bool {
    if credential_mode == CredentialMode::Wif {
        return reason == Some(WIF_RECONFIGURATION_REQUIRED);
    }
    match kind {
        UpstreamKind::VertexCredential => {
            cc_lb_domain::vertex_credential_requires_replacement(reason)
        }
        UpstreamKind::AnthropicOauth
        | UpstreamKind::OpenaiOauth
        | UpstreamKind::GeminiOauth
        | UpstreamKind::XaiOauth
        | UpstreamKind::MuseOauth => cc_lb_oauth_protocol::refresh_requires_reconnect(reason),
        _ => false,
    }
}

/// Returns whether the current credential failure must not be cleared by a
/// later non-terminal status update.
pub fn has_sticky_credential_failure(kind: UpstreamKind, reason: Option<&str>) -> bool {
    credential_failure_is_terminal(kind, reason)
}

/// Mode-aware version of [`has_sticky_credential_failure`].
pub fn has_sticky_credential_failure_for_mode(
    kind: UpstreamKind,
    credential_mode: CredentialMode,
    reason: Option<&str>,
) -> bool {
    credential_failure_is_terminal_for_mode(kind, credential_mode, reason)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpstreamWarmupDialectPlugin {
    pub wasm_registry_id: Uuid,
    #[serde(default)]
    pub config: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wire_version: Option<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpstreamRecord {
    pub id: Uuid,
    pub name: String,
    pub kind: UpstreamKind,
    pub base_url: Option<Url>,
    pub enabled: bool,
    pub oauth_credentials: Option<EncryptedOAuthTokens>,
    #[serde(default)]
    pub oauth_never_refresh: bool,
    pub api_key_ciphertext: Option<Vec<u8>>,
    pub last_apply_error: Option<String>,
    pub last_apply_at_unix_secs: Option<u64>,
    pub deleted_at_unix_secs: Option<u64>,
    pub revision: u64,
    /// First spec revision whose billing observations apply to this target.
    #[serde(default)]
    pub billing_identity_revision: u64,
    /// Changes on WIF credential replacement or recovery, independent of continuation ownership.
    #[serde(default)]
    pub wif_auth_revision: u64,
    #[serde(default)]
    pub owner_epoch: u64,
    pub oauth_token_generation: u64,
    pub created_at_unix_secs: u64,
    pub updated_at_unix_secs: u64,
    #[serde(default)]
    pub warmup_enabled: bool,
    #[serde(default)]
    pub warmup_dialect_plugin: Option<UpstreamWarmupDialectPlugin>,
    #[serde(default)]
    pub last_warmup_at_unix_secs: Option<u64>,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub vertex: Option<VertexUpstreamConfig>,
    #[serde(default)]
    pub vertex_credential_type: Option<VertexCredentialType>,
    #[serde(default)]
    pub vertex_quota_project_id: Option<String>,
    #[serde(default)]
    pub credential_mode: CredentialMode,
    #[serde(default)]
    pub wif_config: Option<WifConfig>,
    #[serde(default)]
    pub wif_config_hash: Option<String>,
}

impl UpstreamRecord {
    /// The Vertex locations to choose from, primary first, or empty when there
    /// is no choice. A custom origin serves one location, so only a configured
    /// list can offer more there.
    pub fn vertex_location_choices(&self) -> Vec<&str> {
        let Some(config) = self
            .vertex
            .as_ref()
            .filter(|config| self.base_url.is_none() || !config.fallback_locations.is_empty())
        else {
            return Vec::new();
        };
        let locations: Vec<&str> = config.locations().collect();
        if locations.len() > 1 {
            locations
        } else {
            Vec::new()
        }
    }

    /// Fingerprint of the stored OAuth credential ciphertext. Every
    /// credential write — refresh, reauthorization, replacement — advances
    /// `oauth_token_generation` and produces new ciphertext (random nonce).
    /// The fingerprint identifies the actual ciphertext for state bound to
    /// a specific credential, like the polled `cedar_ember` snapshot.
    pub fn oauth_credential_fingerprint(&self) -> Option<u64> {
        use std::hash::{Hash, Hasher};
        self.oauth_credentials.as_ref().map(|credentials| {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            credentials.ciphertext().hash(&mut hasher);
            hasher.finish()
        })
    }
}

/// Initial OAuth credential committed together with a new upstream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthTokensCreate {
    /// Token bundle sealed with AAD = the upstream id.
    pub tokens: EncryptedOAuthTokens,
    /// Mirrors `OAuthTokenBundle.never_refresh` for the stored credential.
    pub never_refresh: bool,
}

/// Spec and initial credential for a new upstream.
///
/// [`UpstreamStore::create`] commits the spec row and the credential row in
/// one transaction, so no reader ever observes the upstream without its
/// credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamCreate {
    /// Caller-assigned id. Credentials are sealed with AAD = `id` before the
    /// insert, so the id must exist before storage sees the record. A
    /// duplicate id is rejected with [`crate::StorageError::Conflict`].
    pub id: Uuid,
    pub name: String,
    pub kind: UpstreamKind,
    pub base_url: Option<Url>,
    /// API-key ciphertext sealed with AAD = `id`.
    pub api_key_ciphertext: Option<Vec<u8>>,
    /// Initial OAuth credential; stored with `oauth_token_generation == 1`.
    pub oauth_tokens: Option<OAuthTokensCreate>,
    pub warmup_enabled: bool,
    pub warmup_dialect_plugin: Option<UpstreamWarmupDialectPlugin>,
    pub workspace_id: Option<String>,
    /// Capability/access snapshot written in the same transaction as the spec
    /// row. `None` creates no details row (reads as "not checked").
    pub vertex: Option<VertexUpstreamConfig>,
    pub vertex_credential_type: Option<VertexCredentialType>,
    pub vertex_quota_project_id: Option<String>,
    pub api_key_access: Option<crate::upstream_api_key::ApiKeyAccessWrite>,
}

/// Spec and non-secret WIF configuration for creating a keyless WIF upstream atomically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamWifCreate {
    pub id: Uuid,
    pub name: String,
    pub kind: UpstreamKind,
    pub base_url: Option<Url>,
    pub warmup_enabled: bool,
    pub warmup_dialect_plugin: Option<UpstreamWarmupDialectPlugin>,
    pub workspace_id: Option<String>,
    pub vertex: Option<VertexUpstreamConfig>,
    pub vertex_quota_project_id: Option<String>,
    pub wif_config: WifConfig,
}

/// Optional target and reporting-scope updates applied atomically with a WIF
/// credential write inside the same revision-checked transaction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WifCredentialWriteOptions {
    /// `None` preserves; `Some(None)` clears; `Some(Some(url))` sets.
    pub base_url_update: Option<Option<Url>>,
    /// Regional Vertex target project ID update (`vertex_credential` only).
    pub vertex_project_id: Option<String>,
    /// Regional Vertex target location update (`vertex_credential` only).
    pub vertex_location: Option<String>,
    /// Ordered fallback locations (`vertex_credential` only). `None` preserves;
    /// an empty list clears. A write that changes nothing else keeps `owner_epoch`.
    pub vertex_fallback_locations: Option<Vec<Box<str>>>,
    /// Atomic OpenAI reporting scope update (`openai_api_key` only).
    pub openai_reporting_scope: Option<OpenAiReportingScopeUpdate>,
    /// An exchange verified this exact credential before the revision-checked save.
    pub verified_exchange: bool,
}

/// Atomic update to an OpenAI upstream's reporting organization/project scope,
/// applied inside the revision-checked [`UpstreamUpdate`] transaction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenAiReportingScopeUpdate {
    /// `None` preserves; `Some(None)` clears; `Some(Some(org_id))` sets.
    pub openai_org_id: Option<Option<String>>,
    /// `None` preserves; `Some(None)` clears; `Some(Some(project_id))` sets.
    pub project_id: Option<Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpstreamUpdate {
    pub name: Option<String>,
    /// `None` preserves the override; `Some(None)` clears it;
    /// `Some(Some(url))` sets a new override.
    pub base_url: Option<Option<Url>>,
    pub enabled: Option<bool>,
    pub api_key_ciphertext: Option<Vec<u8>>,
    pub oauth_tokens: Option<OAuthTokensCreate>,
    /// The caller verified that the replacement credential belongs to the
    /// stored account, so quota readings and bound resources stay valid.
    pub same_account: bool,
    pub oauth_token_generation: Option<u64>,
    pub warmup_enabled: Option<bool>,
    pub warmup_dialect_plugin: Option<UpstreamWarmupDialectPlugin>,
    /// `None` preserves the workspace; `Some(None)` clears it;
    /// `Some(Some(id))` sets it.
    pub workspace_id: Option<Option<String>>,
    /// Capability/access snapshot written in the same transaction as the spec
    /// update. `None` leaves the details row untouched.
    pub api_key_access: Option<crate::upstream_api_key::ApiKeyAccessWrite>,
    /// OpenAI organization/project reporting scope written in the same
    /// revision-checked transaction as the spec update.
    pub openai_reporting_scope: Option<OpenAiReportingScopeUpdate>,
    /// Vertex connection configuration; `Some(None)` clears it.
    pub vertex: Option<Option<VertexUpstreamConfig>>,
    pub vertex_credential_type: Option<Option<VertexCredentialType>>,
    pub vertex_quota_project_id: Option<Option<String>>,
    /// Zeroes usage-poll failures and clears the usage-poll schedule and
    /// success/attempt timestamps. Usage rows are kept.
    pub reset_api_key_poll_state: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpstreamStatusUpdate {
    /// Nonterminal status updates cannot overwrite sticky credential failures.
    /// Credential replacement clears them. A WIF terminal update requires the
    /// current spec revision and advances it when the upstream becomes terminal.
    pub last_apply_error: Option<Option<String>>,
    pub last_apply_at_unix_secs: Option<Option<u64>>,
    /// When `Some(value)`, write `value` to `upstream_status_v1.last_warmup_at`.
    /// `Some(None)` clears it; `None` leaves it untouched.
    pub last_warmup_at_unix_secs: Option<Option<u64>>,
    /// When `Some(value)`, only apply the status update if the stored OAuth
    /// token generation still equals `value`; a mismatch is a conflict.
    pub expected_oauth_token_generation: Option<u64>,
    pub expected_spec_revision: Option<u64>,
}

/// Relation kind for directional links between two peer upstreams (`upstream_links_v1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpstreamLinkRelation {
    SubscriptionCredits,
}

impl UpstreamLinkRelation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SubscriptionCredits => "subscription_credits",
        }
    }
}

impl std::fmt::Display for UpstreamLinkRelation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for UpstreamLinkRelation {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "subscription_credits" => Ok(Self::SubscriptionCredits),
            other => Err(format!("unknown upstream link relation `{other}`")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpstreamLinkRecord {
    pub source_upstream_id: Uuid,
    pub target_upstream_id: Uuid,
    pub relation: UpstreamLinkRelation,
    pub note: Option<String>,
    pub created_at_unix_secs: u64,
}

/// Ownership and generation predicate guarding [`UpstreamStore::complete_refresh_fenced`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthRefreshFence {
    pub expected_generation: u64,
    pub lease_meta_key: String,
    /// Stable holder prefix across heartbeat renewals (e.g. `held:{generation}:{holder}:`).
    /// Must be non-empty.
    pub expected_lease_prefix: String,
}

#[async_trait]
pub trait UpstreamStore: Send + Sync {
    async fn create(&self, create: UpstreamCreate) -> StorageResult<UpstreamRecord>;
    async fn create_wif(&self, _create: UpstreamWifCreate) -> StorageResult<UpstreamRecord> {
        Err(crate::StorageError::Fatal {
            message: "create_wif requires a WIF-aware storage implementation".to_owned(),
        })
    }
    async fn set_wif_credential(
        &self,
        _id: Uuid,
        _expected_revision: u64,
        _wif_config: WifConfig,
    ) -> StorageResult<UpstreamRecord> {
        Err(crate::StorageError::Fatal {
            message: "set_wif_credential requires a WIF-aware storage implementation".to_owned(),
        })
    }
    async fn set_wif_credential_with_destination(
        &self,
        id: Uuid,
        expected_revision: u64,
        wif_config: WifConfig,
        base_url_update: Option<Option<Url>>,
    ) -> StorageResult<UpstreamRecord> {
        self.set_wif_credential_with_options(
            id,
            expected_revision,
            wif_config,
            WifCredentialWriteOptions {
                base_url_update,
                ..WifCredentialWriteOptions::default()
            },
        )
        .await
    }
    async fn set_wif_credential_with_options(
        &self,
        id: Uuid,
        expected_revision: u64,
        wif_config: WifConfig,
        options: WifCredentialWriteOptions,
    ) -> StorageResult<UpstreamRecord> {
        if options == WifCredentialWriteOptions::default() {
            return self
                .set_wif_credential(id, expected_revision, wif_config)
                .await;
        }
        Err(crate::StorageError::Fatal {
            message: "set_wif_credential_with_options requires a WIF-aware storage implementation"
                .to_owned(),
        })
    }
    /// Returns the live (non-soft-deleted) record with this name.
    ///
    /// Soft-deleted rows are never returned; look them up by id with [`Self::get_by_id`].
    /// Names are unique only among live rows, so a soft-deleted name is reusable.
    async fn get_by_name(&self, name: &str) -> StorageResult<Option<UpstreamRecord>>;
    async fn get_by_id(&self, id: Uuid) -> StorageResult<Option<UpstreamRecord>>;
    async fn list(&self, after: Option<Uuid>, limit: usize) -> StorageResult<Vec<UpstreamRecord>>;
    async fn update(
        &self,
        id: Uuid,
        expected_revision: u64,
        update: UpstreamUpdate,
    ) -> StorageResult<UpstreamRecord>;
    async fn set_status(&self, id: Uuid, status: UpstreamStatusUpdate) -> StorageResult<()>;
    /// Applies a successful WIF recheck to the live credential at `expected_revision`.
    /// Returns `true` when applied, including on healthy or disabled upstreams.
    /// Advances the spec and WIF auth revisions, clears any terminal auth failure,
    /// and makes any retained billing stop due for recovery once enabled.
    async fn clear_wif_credential_failure(
        &self,
        _id: Uuid,
        _expected_revision: u64,
    ) -> StorageResult<bool> {
        Err(crate::StorageError::Fatal {
            message: "clear_wif_credential_failure requires a WIF-aware storage implementation"
                .to_owned(),
        })
    }
    async fn store_oauth_tokens(
        &self,
        id: Uuid,
        expected_revision: u64,
        tokens: EncryptedOAuthTokens,
        never_refresh: bool,
    ) -> StorageResult<UpstreamRecord>;
    /// Same as [`UpstreamStore::store_oauth_tokens`], and in the same
    /// transaction deletes the upstream's current subscription quota readings
    /// when it is an OpenAI or Gemini OAuth upstream. Checkpoint history is
    /// kept. Use it only when the stored credential now belongs to a
    /// different quota subject than the one the current readings describe.
    async fn store_oauth_tokens_and_reset_quota(
        &self,
        _id: Uuid,
        _expected_revision: u64,
        _tokens: EncryptedOAuthTokens,
        _never_refresh: bool,
    ) -> StorageResult<UpstreamRecord> {
        Err(crate::StorageError::Fatal {
            message: "store_oauth_tokens_and_reset_quota requires an atomic storage implementation"
                .to_owned(),
        })
    }
    async fn complete_refresh(
        &self,
        id: Uuid,
        holder: Uuid,
        tokens: EncryptedOAuthTokens,
    ) -> StorageResult<UpstreamRecord>;
    async fn complete_refresh_fenced(
        &self,
        _id: Uuid,
        _holder: Uuid,
        _tokens: EncryptedOAuthTokens,
        _fence: &OAuthRefreshFence,
    ) -> StorageResult<UpstreamRecord> {
        Err(crate::StorageError::Fatal {
            message: "complete_refresh_fenced requires an atomic storage implementation".to_owned(),
        })
    }
    async fn read_oauth_token_generation(&self, id: Uuid) -> StorageResult<Option<u64>> {
        Ok(self
            .get_by_id(id)
            .await?
            .map(|record| record.oauth_token_generation))
    }
    async fn set_last_apply_error(&self, id: Uuid, error: Option<String>) -> StorageResult<()>;
    async fn soft_delete(&self, id: Uuid, expected_revision: u64) -> StorageResult<()>;
    async fn hard_delete(&self, id: Uuid) -> StorageResult<()>;
    async fn clear_warmup_dialect_plugin(
        &self,
        id: Uuid,
        expected_revision: u64,
    ) -> StorageResult<Option<UpstreamRecord>>;
    async fn list_links_for_upstreams(
        &self,
        _ids: &[Uuid],
    ) -> StorageResult<Vec<UpstreamLinkRecord>> {
        Err(crate::StorageError::Fatal {
            message: "list_links_for_upstreams requires a link-aware storage implementation"
                .to_owned(),
        })
    }
    async fn upsert_link(
        &self,
        _source_upstream_id: Uuid,
        _target_upstream_id: Uuid,
        _relation: UpstreamLinkRelation,
        _note: Option<String>,
        _created_at_unix_secs: u64,
    ) -> StorageResult<UpstreamLinkRecord> {
        Err(crate::StorageError::Fatal {
            message: "upsert_link requires a link-aware storage implementation".to_owned(),
        })
    }
    async fn delete_link(
        &self,
        _source_upstream_id: Uuid,
        _target_upstream_id: Uuid,
        _relation: UpstreamLinkRelation,
    ) -> StorageResult<bool> {
        Err(crate::StorageError::Fatal {
            message: "delete_link requires a link-aware storage implementation".to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::UpstreamKind;
    use crate::{CredentialKind, Provider};

    #[test]
    fn gemini_oauth_has_gemini_oauth_classification() {
        assert_eq!(UpstreamKind::GeminiOauth.provider(), Provider::Gemini);
        assert_eq!(
            UpstreamKind::GeminiOauth.credential_kind(),
            CredentialKind::Oauth
        );
        assert_eq!(UpstreamKind::GeminiOauth.as_str(), "gemini_oauth");
    }
}
