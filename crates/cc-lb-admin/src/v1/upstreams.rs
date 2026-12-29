use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use super::api_key::poll_enqueue::enqueue_usage_poll;
#[cfg(test)]
use axum::Router;
use axum::{
    Extension, Json,
    extract::{Path, Query, State, rejection::JsonRejection},
    http::{
        HeaderMap, HeaderValue, Method, StatusCode,
        header::{self, ETAG, IF_MATCH},
    },
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use cc_lb_aead::{AeadEncryptedField, OAuthTokenBundle};
use cc_lb_clock::Clock;
use cc_lb_control::AuditPayload;
use cc_lb_control::anthropic_api_key::{RemediationErrorBody, RemediationErrorInner};
use cc_lb_control::anthropic_compat::{
    CLAUDE_CODE_STABLE_VERSION_FALLBACK, CLAUDE_CODE_STABLE_VERSION_KEY, claude_code_user_agent,
};
use cc_lb_control::anthropic_metadata::make_metadata_http_client;
use cc_lb_control::subscription_metadata_hook::{
    MetadataRefreshRecords, fetch_metadata_only, store_organization_metadata,
    store_subscription_metadata,
};
use cc_lb_control::xai_subscription::{XaiBootstrap, XaiCreditBalances};
use cc_lb_oauth_protocol::{
    GeminiOAuthOperation, GeminiOAuthProfile, OAuthAccountIdentity, XAI_GROK_CLIENT_VERSION,
    account_id_from_access_token, resolve_gemini_oauth_target,
};
use cc_lb_quota::{
    UnifiedQuotaObservation, build_subscription_quota_samples, parse_anthropic_unified_headers,
};
use cc_lb_scheduler::error::SchedulerError;
use cc_lb_scheduler::jobs::oauth_refresh::OAuthRefreshTimes;
use cc_lb_scheduler::jobs::warmup::UpstreamWarmupJob;
use cc_lb_scheduler::worker::{AdaptiveJob, SchedulerPushTask};
use cc_lb_storage_api::upstream::{
    UpstreamKind, UpstreamLinkRecord, UpstreamLinkRelation, UpstreamWarmupDialectPlugin,
    VertexApiVersion, VertexCredentialType, VertexTarget, VertexUpstreamConfig,
};
use cc_lb_storage_api::{
    OAuthTokensCreate, OrganizationMetadataRecord, Provider, RemediationCode, Storage,
    StorageError, SubscriptionQuotaSample, SubscriptionQuotaWindow, UpstreamApiKeyDetailsRecord,
    UpstreamApiKeyStore, UpstreamCreate, UpstreamRecord, UpstreamStatusUpdate, UpstreamStore,
    UpstreamSubscriptionMetadataRecord, UpstreamSubscriptionPlanInputs, UpstreamUpdate,
    WarmupAttemptOutcome, WarmupDispatchKind, WarmupLane, WarmupPermanentFailureReason,
    WarmupSkipReason, WarmupTransientFailureReason,
};
use cc_lb_vertex_auth::{parse_credential, vertex_credential_aad};
use http_body_util::Full;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use super::add_dynamic_rebind_headers;
use super::api_key::access::{ApiKeyAccessResponse, api_key_access_response};
use super::api_key::preflight::{
    ApiKeyUpdateRequest, KeyCheck, PREFLIGHT_ROUTE, PreparedApiKeyUpdate, configured_project_id,
    gate_key, no_store, normalize_key_input, prepare_api_key_update,
    reject_fallbacks_with_custom_base_url, validate_base_url_input, validate_workspace_input,
    vertex_api_key_preflight, vertex_config, vertex_credential_preflight,
};
use super::oauth::{
    OAuthReconnectProjection, oauth_inventory_credential, provider_account_identity_from_bootstrap,
};
use super::post_commit::{PostCommitAborted, complete_after_commit, rebuild_after_audit_failure};
use super::upstream_warmup::WarmupDialectPluginResponse;
use crate::ports::{WarmupAttemptInput, WarmupAttemptResult};
use crate::{
    AdminState, WarmupDialectDispatchErrorKind, WarmupNativeDispatchOutcome,
    audit::{AdminAuditEvent, record_admin_audit},
    auth::AdminIdentity,
    rbac::routes::{GrantedProjection, ProtectedRouter, UPSTREAM_ACCOUNT_READ},
};

const DEFAULT_LIMIT: usize = 100;
const MAX_LIMIT: usize = 1000;
const STORE_PAGE_LIMIT: usize = 1000;
const METADATA_REFRESH_TIMEOUT: Duration = Duration::from_secs(30);
const FIRE_NOW_REQUEST_TIMEOUT_SECS: u64 = 30;

fn vertex_preflight_failure_code(
    outcome: &cc_lb_control::anthropic_api_key::PreflightOutcome,
) -> RemediationCode {
    outcome
        .wire
        .remediation
        .first()
        .map(|remediation| remediation.code)
        .or_else(|| {
            (outcome.wire.verdict
                == cc_lb_control::anthropic_api_key::PreflightVerdict::Unreachable)
                .then_some(RemediationCode::ProbeUnreachable)
        })
        .unwrap_or(RemediationCode::KeyInvalid)
}
fn warmup_unsupported_detail(kind: UpstreamKind) -> String {
    match kind.provider() {
        Provider::Xai => format!("warmup is not supported for {}", kind.as_str()),
        Provider::Anthropic | Provider::Openai | Provider::Gemini | Provider::Muse => {
            "warmup is supported only for OAuth upstreams".to_owned()
        }
    }
}

async fn write_warmup_status_after_success(
    storage: &dyn Storage,
    upstream_id: Uuid,
    clock: &dyn Clock,
) {
    let status = UpstreamStatusUpdate {
        last_warmup_at_unix_secs: Some(Some(cc_lb_clock::unix_secs(clock.now()))),
        ..UpstreamStatusUpdate::default()
    };
    if let Err(error) = UpstreamStore::set_status(storage, upstream_id, status).await {
        tracing::warn!(target: "warmup", upstream_id = %upstream_id, %error, "fire_now writeback failed");
    }
}

pub(crate) fn router() -> ProtectedRouter {
    ProtectedRouter::new()
        .route(
            "/admin/v1/upstreams",
            post(create_upstream).get(list_upstreams),
        )
        .route(
            "/admin/v1/upstreams/catalog",
            get(super::wif::get_upstream_catalog),
        )
        .route(
            PREFLIGHT_ROUTE,
            post(super::api_key::preflight::preflight_candidate),
        )
        .route(
            "/admin/v1/upstreams/wif/inspect-stage1",
            post(super::wif::inspect_wif_stage1),
        )
        .route(
            "/admin/v1/upstreams/wif/preflight",
            post(super::wif::wif_candidate_preflight),
        )
        .route(
            "/admin/v1/upstreams/limit-resets",
            get(super::limit_resets::list_upstream_limit_resets),
        )
        .route(
            "/admin/v1/upstreams/{id}",
            get(get_upstream)
                .put(update_upstream)
                .patch(update_upstream)
                .delete(delete_upstream),
        )
        .route(
            "/admin/v1/upstreams/{id}/api-key",
            put(put_upstream_api_key),
        )
        .route(
            "/admin/v1/upstreams/{id}/google-credential",
            put(put_upstream_google_credential),
        )
        .route(
            "/admin/v1/upstreams/{id}/oauth-credential",
            put(put_upstream_oauth_credential),
        )
        .route(
            "/admin/v1/upstreams/{id}/wif-credential",
            put(super::wif::put_upstream_wif_credential),
        )
        .route(
            "/admin/v1/upstreams/{id}/destination",
            put(put_upstream_destination),
        )
        .route(
            "/admin/v1/upstreams/{id}/subscription-metadata",
            get(get_upstream_subscription_metadata),
        )
        .route(
            "/admin/v1/upstreams/{id}/subscription-metadata/refresh",
            post(refresh_upstream_subscription_metadata),
        )
        .route(
            "/admin/v1/upstreams/{id}/warmup/fire-now",
            post(fire_now_upstream_warmup),
        )
        .route(
            "/admin/v1/upstreams/{id}/limit-resets",
            get(super::limit_resets::get_upstream_limit_resets),
        )
        .route(
            "/admin/v1/upstreams/{id}/limit-resets/history",
            get(super::limit_resets::get_upstream_limit_reset_history),
        )
        .route(
            "/admin/v1/upstreams/{id}/limit-resets/claim",
            post(super::limit_resets::claim_upstream_limit_reset),
        )
        .route(
            "/admin/v1/upstreams/{id}/warmup",
            get(super::upstream_warmup::get_upstream_warmup),
        )
        .route(
            "/admin/v1/upstreams/{id}/warmup/attempts",
            get(super::upstream_warmup::list_upstream_warmup_attempts),
        )
        .route(
            "/admin/v1/upstreams/{id}/warmup-dialect-plugin",
            delete(delete_upstream_warmup_dialect_plugin),
        )
        .route(
            "/admin/v1/upstreams/{id}/preflight",
            post(super::api_key::recheck::recheck_upstream_api_key),
        )
        .route(
            "/admin/v1/upstreams/{id}/workspaces",
            get(super::api_key::workspaces::list_upstream_workspaces),
        )
        .route(
            "/admin/v1/upstreams/{id}/usage",
            get(super::api_key::usage::get_upstream_usage),
        )
        .route(
            "/admin/v1/upstreams/{id}/links",
            get(list_upstream_links).post(create_upstream_link),
        )
        .route(
            "/admin/v1/upstreams/{id}/links/{peer_id}",
            delete(delete_upstream_link),
        )
        .route(
            "/admin/v1/upstreams/{id}/credit-grant",
            put(super::api_key::usage::put_upstream_credit_grant)
                .delete(super::api_key::usage::delete_upstream_credit_grant),
        )
        .merge(super::api_key::reporting::router())
}

/// Keep only field presence, including explicit null, without retaining a secret.
#[derive(Default, Deserialize)]
#[serde(default)]
struct CredentialFields {
    #[serde(deserialize_with = "field_present")]
    base_url: bool,
    #[serde(deserialize_with = "field_present")]
    clear_base_url: bool,
    #[serde(deserialize_with = "field_present")]
    api_key_value: bool,
    #[serde(deserialize_with = "field_present")]
    oauth_token_bundle: bool,
    #[serde(deserialize_with = "field_present")]
    oauth_tokens: bool,
    #[serde(deserialize_with = "field_present")]
    google_credential: bool,
    #[serde(deserialize_with = "field_present")]
    wif_config: bool,
    #[serde(deserialize_with = "field_present")]
    credential_mode: bool,
}

fn field_present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    serde::de::IgnoredAny::deserialize(deserializer).map(|_| true)
}

impl CredentialFields {
    fn reject(&self) -> Result<(), UpstreamError> {
        self.reject_with_base_url(true)
    }

    fn reject_with_base_url(&self, forbid_base_url: bool) -> Result<(), UpstreamError> {
        let (field, reason) = if self.api_key_value {
            ("api_key_value", "Use PUT /admin/v1/upstreams/{id}/api-key")
        } else if self.oauth_token_bundle {
            (
                "oauth_token_bundle",
                "Use PUT /admin/v1/upstreams/{id}/oauth-credential",
            )
        } else if self.oauth_tokens {
            (
                "oauth_tokens",
                "Use PUT /admin/v1/upstreams/{id}/oauth-credential",
            )
        } else if self.google_credential {
            (
                "google_credential",
                "Use PUT /admin/v1/upstreams/{id}/google-credential",
            )
        } else if forbid_base_url && self.base_url {
            (
                "base_url",
                "Use PUT /admin/v1/upstreams/{id}/destination or set base_url when installing credentials",
            )
        } else if self.clear_base_url {
            (
                "clear_base_url",
                "Use PUT /admin/v1/upstreams/{id}/destination",
            )
        } else if self.wif_config {
            (
                "wif_config",
                "Use PUT /admin/v1/upstreams/{id}/wif-credential",
            )
        } else if self.credential_mode {
            (
                "credential_mode",
                "Use PUT /admin/v1/upstreams/{id}/wif-credential or credential endpoints",
            )
        } else {
            return Ok(());
        };
        Err(UpstreamError::InvalidInput {
            field: field.to_owned(),
            reason: reason.to_owned(),
        })
    }
}

/// What no other field of the body took. serde does not support
/// `deny_unknown_fields` next to `flatten`.
#[derive(Deserialize)]
#[serde(transparent)]
struct UnknownFields(BTreeMap<String, serde::de::IgnoredAny>);

impl UnknownFields {
    fn reject(&self) -> Result<(), UpstreamError> {
        match self.0.keys().next() {
            Some(field) => Err(UpstreamError::UnknownField {
                field: field.clone(),
            }),
            None => Ok(()),
        }
    }
}

/// Reads a plugin selection strictly. The stored type is lenient, so the
/// `config_set` of a GET response would be ignored and the configuration lost.
fn warmup_dialect_plugin_input<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<UpstreamWarmupDialectPlugin>, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        wasm_registry_id: Uuid,
        #[serde(default)]
        config: serde_json::Value,
        wire_version: Option<u8>,
    }
    let input = Option::<Input>::deserialize(deserializer)?;
    Ok(input.map(|input| UpstreamWarmupDialectPlugin {
        wasm_registry_id: input.wasm_registry_id,
        config: input.config,
        wire_version: input.wire_version,
    }))
}

#[derive(Deserialize)]
struct UpstreamCreateBody {
    name: String,
    kind: UpstreamKind,
    location: Option<String>,
    express: Option<bool>,
    api_version: Option<VertexApiVersion>,
    fallback_locations: Option<Vec<Box<str>>>,
    vertex_credential_type: Option<VertexCredentialType>,
    project_id: Option<String>,
    warmup_enabled: Option<bool>,
    #[serde(default, deserialize_with = "warmup_dialect_plugin_input")]
    warmup_dialect_plugin: Option<UpstreamWarmupDialectPlugin>,
    workspace_id: Option<String>,
    #[serde(default)]
    openai_org_id: Option<String>,
    credential_mode: Option<cc_lb_domain::CredentialMode>,
    wif_config: Option<cc_lb_domain::WifConfig>,
    base_url: Option<String>,
    skip_preflight: Option<bool>,
    #[serde(default)]
    allow_unverified: bool,
    #[serde(flatten)]
    forbidden: CredentialFields,
    #[serde(flatten)]
    unknown: UnknownFields,
}

#[derive(Deserialize)]
struct UpstreamUpdateBody {
    name: Option<String>,
    location: Option<String>,
    express: Option<bool>,
    api_version: Option<VertexApiVersion>,
    /// Missing or explicit `null` preserves the list; an empty list clears it.
    fallback_locations: Option<Vec<Box<str>>>,
    project_id: Option<String>,
    enabled: Option<bool>,
    warmup_enabled: Option<bool>,
    #[serde(default, deserialize_with = "warmup_dialect_plugin_input")]
    warmup_dialect_plugin: Option<UpstreamWarmupDialectPlugin>,
    /// Missing or explicit `null` preserves the workspace.
    workspace_id: Option<String>,
    #[serde(default)]
    clear_workspace_id: bool,
    #[serde(default)]
    openai_org_id: Option<String>,
    #[serde(default)]
    clear_openai_org_id: bool,
    /// Removes the project of an OpenAI WIF upstream.
    #[serde(default)]
    clear_project_id: bool,
    /// Store a workspace or project change without probing.
    #[serde(default)]
    skip_preflight: bool,
    #[serde(flatten)]
    forbidden: CredentialFields,
    #[serde(flatten)]
    unknown: UnknownFields,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PutApiKeyBody {
    api_key_value: String,
    base_url: Option<String>,
    #[serde(default)]
    clear_base_url: bool,
    workspace_id: Option<String>,
    #[serde(default)]
    clear_workspace_id: bool,
    #[serde(default)]
    skip_preflight: bool,
}

impl std::fmt::Debug for PutApiKeyBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PutApiKeyBody")
            .field("api_key_value", &"[REDACTED]")
            .field("workspace_id", &self.workspace_id)
            .field("clear_workspace_id", &self.clear_workspace_id)
            .field("skip_preflight", &self.skip_preflight)
            .finish()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PutGoogleCredentialBody {
    google_credential: String,
    vertex_credential_type: VertexCredentialType,
    base_url: Option<String>,
    #[serde(default)]
    clear_base_url: bool,
    #[serde(default)]
    skip_preflight: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PutOAuthCredentialBody {
    /// The accepted shape depends on the upstream kind, so it is parsed only
    /// after the upstream is loaded. The raw text keeps duplicate fields, which
    /// the typed parse rejects.
    #[serde(alias = "oauth_token_bundle")]
    oauth_tokens: Box<serde_json::value::RawValue>,
    project_id: Option<String>,
    base_url: Option<String>,
    #[serde(default)]
    clear_base_url: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PutDestinationBody {
    base_url: Option<String>,
    #[serde(default)]
    clear_base_url: bool,
}

#[derive(Deserialize)]
#[serde(remote = "OAuthTokenBundle")]
struct ImportedOAuthBundle {
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    expires_at_unix_secs: u64,
    /// Only a token exchange knows it.
    #[serde(skip)]
    issued_at_unix_secs: Option<u64>,
    refresh_token_expires_at_unix_secs: Option<u64>,
    account_id: Option<String>,
    project_id: Option<String>,
    #[serde(default)]
    oauth_profile: cc_lb_aead::GeminiOAuthProfile,
    #[serde(default)]
    scopes: Vec<String>,
    #[serde(default)]
    never_refresh: bool,
    /// Only the key exchange may set the inference key.
    #[serde(skip)]
    muse: Option<cc_lb_aead::MuseMintedKey>,
}

#[derive(Debug, Deserialize)]
struct ListQuery {
    after: Option<String>,
    limit: Option<usize>,
    providers: Option<String>,
}

#[derive(Debug, Serialize)]
struct VertexResponse {
    project_id: Option<String>,
    location: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    api_version: Option<VertexApiVersion>,
    express: bool,
    fallback_locations: Vec<Box<str>>,
    credential_type: Option<VertexCredentialType>,
    quota_project_id: Option<String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum UpstreamLinkDirection {
    Outgoing,
    Incoming,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct UpstreamLinkView {
    peer_id: String,
    peer_name: String,
    peer_kind: UpstreamKind,
    peer_credential_mode: cc_lb_domain::CredentialMode,
    peer_enabled: bool,
    direction: UpstreamLinkDirection,
    relation: UpstreamLinkRelation,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    created_at_unix_secs: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateUpstreamLinkBody {
    target_upstream_id: String,
    #[serde(default)]
    relation: Option<UpstreamLinkRelation>,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DeleteUpstreamLinkQuery {
    relation: Option<String>,
}

#[derive(Debug, Serialize)]
pub(super) struct UpstreamResponse {
    id: String,
    name: String,
    kind: UpstreamKind,
    credential_mode: cc_lb_domain::CredentialMode,
    base_url: Option<Url>,
    enabled: bool,
    warmup_enabled: bool,
    warmup_dialect_plugin: Option<WarmupDialectPluginResponse>,
    spec_revision: u64,
    status: UpstreamStatusResponse,
    #[serde(skip_serializing_if = "Option::is_none")]
    oauth_reconnect: Option<OAuthReconnectProjection>,
    /// Inventory only: absent without account access, null for an unknown plan.
    #[serde(skip_serializing_if = "Option::is_none")]
    subscription_plan: Option<Option<SubscriptionPlanProjection>>,
    /// Inventory only: absent without account access or for an unknown email.
    #[serde(skip_serializing_if = "Option::is_none")]
    account_email: Option<String>,
    /// API-key upstreams with a details row only.
    #[serde(skip_serializing_if = "Option::is_none")]
    api_key_access: Option<ApiKeyAccessResponse>,
    /// Recognizable fragment of the stored key; never the key itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    key_hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    openai_org_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    openai_project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    vertex: Option<VertexResponse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wif_config: Option<cc_lb_domain::WifConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wif_principal: Option<cc_lb_storage_api::WifPrincipal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wif_recheck: Option<cc_lb_storage_api::WifRecheckStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    links: Vec<UpstreamLinkView>,
}

#[derive(Debug, Serialize)]
struct UpstreamStatusResponse {
    last_apply_error: Option<String>,
    last_apply_at_unix_secs: Option<u64>,
    last_warmup_at_unix_secs: Option<u64>,
}

#[derive(Debug, Serialize)]
struct SubscriptionPlanProjection {
    #[serde(skip_serializing_if = "Option::is_none")]
    plan: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plan_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    organization_metadata: Option<OrganizationPlanProjection>,
}

#[derive(Debug, Serialize)]
struct OrganizationPlanProjection {
    organization_type: Option<String>,
    rate_limit_tier: Option<String>,
}

#[derive(Debug, Serialize)]
struct SubscriptionMetadataResponse {
    upstream_id: String,
    subscription_metadata: Option<UpstreamSubscriptionMetadataRecord>,
    organization_metadata: Option<OrganizationMetadataRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    xai_credit_balances: Option<XaiCreditBalances>,
    #[serde(flatten)]
    account_identity: OAuthAccountIdentity,
}

#[derive(Debug, Serialize)]
struct FireNowFiredResponse {
    fired: bool,
    lane: WarmupLane,
    cycle_key: i64,
    outcome: WarmupAttemptOutcome,
}

#[derive(Debug, Serialize)]
struct FireNowNotFiredResponse {
    fired: bool,
    lane: WarmupLane,
    #[serde(flatten)]
    outcome: WarmupAttemptOutcome,
}

#[derive(Debug, Deserialize)]
struct FireNowQuery {
    lane: Option<String>,
}

#[derive(Debug)]
pub(crate) enum UpstreamError {
    StorageUnavailable,
    NotFound,
    BadRequest {
        error: &'static str,
        detail: String,
    },
    WifPreflightFailed {
        detail: String,
        stages: Box<super::wif::WifPreflightStages>,
    },
    WifStage3Unverified {
        detail: String,
        stages: Box<super::wif::WifPreflightStages>,
    },
    MissingIfMatch,
    StaleRevision {
        current_revision: u64,
    },
    InvalidInput {
        field: String,
        reason: String,
    },
    /// A field that the route does not accept.
    UnknownField {
        field: String,
    },
    NameConflict {
        name: String,
        existing_id: Uuid,
    },
    Conflict {
        detail: String,
    },
    NotOauthUpstream,
    CredentialDecrypt,
    /// Failure carrying a remediation code; renders the nested
    /// `{"error":{"code","message"}}` body.
    Remediation {
        status: StatusCode,
        code: RemediationCode,
        message: String,
    },
    NotApiKeyUpstream,
    /// The stored API-key credential could not be decrypted.
    ApiKeyCredentialDecrypt,
    RefreshUnavailable,
    RefreshFailed {
        detail: String,
    },
    StaleOAuthCredential,
    MetadataRefreshTimeout,
    WarmupUnavailable,
    /// Claim body account/org no longer matches the live OAuth identity.
    StaleIdentity,
    /// Provider rejected the claim with a 4xx — a definite non-consumption.
    ProviderRejected {
        status: u16,
    },
    /// OpenAI rejected the consume request; only a safe reason reaches the client.
    OpenAiClaimRejected {
        status: u16,
        reason: Option<String>,
    },
    /// Provider answered a non-success status on a read path.
    ProviderError {
        status: u16,
    },
    /// The request never reached the provider.
    ProviderUnreachable {
        detail: String,
    },
    /// Provider answered 2xx with a body outside the contract.
    ProviderMalformed {
        detail: String,
    },
    ProviderTimeout,
    /// The claim may have been applied but the outcome never arrived.
    ClaimOutcomeUnknown,
    Internal {
        detail: String,
    },
    AuditWriteFailed,
    Storage(StorageError),
}

impl UpstreamError {
    /// HTTP status this error maps to; mirrors `into_response` so callers
    /// (e.g. audit recording) can log the outcome without consuming it.
    pub(crate) fn status(&self) -> StatusCode {
        match self {
            Self::StorageUnavailable => StatusCode::NOT_IMPLEMENTED,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::BadRequest { .. }
            | Self::InvalidInput { .. }
            | Self::WifPreflightFailed { .. } => StatusCode::BAD_REQUEST,
            Self::WifStage3Unverified { .. } | Self::UnknownField { .. } => {
                StatusCode::UNPROCESSABLE_ENTITY
            }
            Self::MissingIfMatch => StatusCode::PRECONDITION_REQUIRED,
            Self::StaleRevision { .. }
            | Self::NameConflict { .. }
            | Self::Conflict { .. }
            | Self::StaleOAuthCredential
            | Self::StaleIdentity => StatusCode::CONFLICT,
            Self::NotOauthUpstream => StatusCode::BAD_REQUEST,
            Self::CredentialDecrypt | Self::ApiKeyCredentialDecrypt => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
            Self::Remediation { status, .. } => *status,
            Self::NotApiKeyUpstream => StatusCode::BAD_REQUEST,
            Self::RefreshUnavailable | Self::WarmupUnavailable => StatusCode::SERVICE_UNAVAILABLE,
            Self::RefreshFailed { .. }
            | Self::ProviderError { .. }
            | Self::ProviderUnreachable { .. }
            | Self::ProviderMalformed { .. } => StatusCode::BAD_GATEWAY,
            Self::MetadataRefreshTimeout | Self::ProviderTimeout | Self::ClaimOutcomeUnknown => {
                StatusCode::GATEWAY_TIMEOUT
            }
            Self::ProviderRejected { status } => {
                StatusCode::from_u16(*status).unwrap_or(StatusCode::BAD_REQUEST)
            }
            Self::OpenAiClaimRejected { .. } => StatusCode::UNPROCESSABLE_ENTITY,
            Self::Internal { .. } | Self::AuditWriteFailed | Self::Storage(_) => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
        }
    }

    /// Stable machine-readable error code matching the `"error"` field in
    /// `into_response`; safe for audit payloads (no provider/user content).
    pub(crate) fn error_code(&self) -> &'static str {
        match self {
            Self::StorageUnavailable => "storage_unavailable",
            Self::NotFound => "upstream_not_found",
            Self::BadRequest { error, .. } => error,
            Self::WifPreflightFailed { .. } => "wif_preflight_failed",
            Self::WifStage3Unverified { .. } => "wif_stage3_unverified",
            Self::MissingIfMatch => "if_match_required",
            Self::StaleRevision { .. } => "stale_revision",
            Self::InvalidInput { .. } => "invalid_input",
            Self::UnknownField { .. } => "validation_failed",
            Self::NameConflict { .. } => "upstream_name_conflict",
            Self::Conflict { .. } => "conflict",
            Self::NotOauthUpstream => "not_oauth_upstream",
            Self::CredentialDecrypt => "oauth_credential_decrypt_failed",
            Self::Remediation { code, .. } => code.as_str(),
            Self::NotApiKeyUpstream => "not_api_key_upstream",
            Self::ApiKeyCredentialDecrypt => "api_key_credential_decrypt_failed",
            Self::RefreshUnavailable => "oauth_refresh_unavailable",
            Self::RefreshFailed { .. } => "oauth_refresh_failed",
            Self::StaleOAuthCredential => "stale_oauth_credential",
            Self::MetadataRefreshTimeout => "metadata_refresh_timeout",
            Self::WarmupUnavailable => "warmup_unavailable",
            Self::StaleIdentity => "stale_identity",
            Self::ProviderRejected { .. } | Self::OpenAiClaimRejected { .. } => "provider_rejected",
            Self::ProviderError { .. } => "provider_error",
            Self::ProviderUnreachable { .. } => "provider_unreachable",
            Self::ProviderMalformed { .. } => "provider_malformed_response",
            Self::ProviderTimeout => "provider_timeout",
            Self::ClaimOutcomeUnknown => "claim_outcome_unknown",
            Self::Internal { .. } => "internal_error",
            Self::AuditWriteFailed => "audit_write_failed",
            Self::Storage(_) => "storage_error",
        }
    }
}

impl IntoResponse for UpstreamError {
    fn into_response(self) -> Response {
        match self {
            Self::StorageUnavailable => (
                StatusCode::NOT_IMPLEMENTED,
                Json(json!({ "error": "storage_unavailable" })),
            )
                .into_response(),
            Self::NotFound => (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "upstream_not_found" })),
            )
                .into_response(),
            Self::BadRequest { error, detail } => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": error, "detail": detail })),
            )
                .into_response(),
            Self::WifPreflightFailed { detail, stages } => (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": "wif_preflight_failed",
                    "detail": detail,
                    "stages": stages,
                })),
            )
                .into_response(),
            Self::WifStage3Unverified { detail, stages } => (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({
                    "error": "wif_stage3_unverified",
                    "detail": detail,
                    "stages": stages,
                })),
            )
                .into_response(),
            Self::MissingIfMatch => (
                StatusCode::PRECONDITION_REQUIRED,
                Json(json!({ "error": "if_match_required" })),
            )
                .into_response(),
            Self::StaleRevision { current_revision } => (
                StatusCode::CONFLICT,
                Json(json!({ "error": "stale_revision", "current_revision": current_revision })),
            )
                .into_response(),
            Self::InvalidInput { field, reason } => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid_input", "field": field, "reason": reason })),
            )
                .into_response(),
            Self::UnknownField { field } => crate::routes::validation_failed(
                StatusCode::UNPROCESSABLE_ENTITY,
                &format!("unknown field `{field}`"),
            ),
            Self::NameConflict { name, existing_id } => (
                StatusCode::CONFLICT,
                Json(json!({
                    "error": "upstream_name_conflict",
                    "name": name,
                    "existing_upstream_id": existing_id,
                    "detail": "An active upstream already uses this name."
                })),
            )
                .into_response(),
            Self::Conflict { detail } => (
                StatusCode::CONFLICT,
                Json(json!({ "error": "conflict", "detail": detail })),
            )
                .into_response(),
            Self::NotOauthUpstream => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "not_oauth_upstream" })),
            )
                .into_response(),
            Self::CredentialDecrypt => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "oauth_credential_decrypt_failed" })),
            )
                .into_response(),
            Self::Remediation {
                status,
                code,
                message,
            } => (
                status,
                Json(RemediationErrorBody {
                    error: RemediationErrorInner { code, message },
                }),
            )
                .into_response(),
            Self::NotApiKeyUpstream => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "not_api_key_upstream" })),
            )
                .into_response(),
            Self::ApiKeyCredentialDecrypt => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "api_key_credential_decrypt_failed" })),
            )
                .into_response(),
            Self::RefreshUnavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "error": "oauth_refresh_unavailable" })),
            )
                .into_response(),
            Self::RefreshFailed { detail } => (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": "oauth_refresh_failed", "detail": detail })),
            )
                .into_response(),
            Self::StaleOAuthCredential => (
                StatusCode::CONFLICT,
                Json(json!({
                    "error": "stale_oauth_credential",
                    "detail": "Reconnect the upstream to refresh account metadata."
                })),
            )
                .into_response(),
            Self::MetadataRefreshTimeout => (
                StatusCode::GATEWAY_TIMEOUT,
                Json(json!({ "error": "metadata_refresh_timeout" })),
            )
                .into_response(),
            Self::WarmupUnavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "error": "warmup_unavailable" })),
            )
                .into_response(),
            Self::StaleIdentity => (
                StatusCode::CONFLICT,
                Json(json!({
                    "error": "stale_identity",
                    "detail": "submitted account_id/organization_id no longer match the live OAuth identity; refetch limit-resets"
                })),
            )
                .into_response(),
            Self::ProviderRejected { status } => (
                StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST),
                Json(json!({ "error": "provider_rejected", "provider_status": status })),
            )
                .into_response(),
            Self::OpenAiClaimRejected { status, reason } => {
                #[derive(Serialize)]
                struct Rejection {
                    error: &'static str,
                    provider_status: u16,
                    #[serde(skip_serializing_if = "Option::is_none")]
                    reason: Option<String>,
                }

                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(Rejection {
                        error: "provider_rejected",
                        provider_status: status,
                        reason,
                    }),
                )
                    .into_response()
            }
            Self::ProviderError { status } => (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": "provider_error", "provider_status": status })),
            )
                .into_response(),
            Self::ProviderUnreachable { detail } => (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": "provider_unreachable", "detail": detail })),
            )
                .into_response(),
            Self::ProviderMalformed { detail } => (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": "provider_malformed_response", "detail": detail })),
            )
                .into_response(),
            Self::ProviderTimeout => (
                StatusCode::GATEWAY_TIMEOUT,
                Json(json!({ "error": "provider_timeout" })),
            )
                .into_response(),
            Self::ClaimOutcomeUnknown => (
                StatusCode::GATEWAY_TIMEOUT,
                Json(json!({
                    "error": "claim_outcome_unknown",
                    "detail": "the claim may have been applied but the outcome never arrived; recheck limit-resets before retrying"
                })),
            )
                .into_response(),
            Self::Internal { detail } => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "internal_error", "detail": detail })),
            )
                .into_response(),
            Self::AuditWriteFailed => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "audit_write_failed" })),
            )
                .into_response(),
            Self::Storage(error) => {
                tracing::error!(error = %error, "admin v1 upstream storage operation failed");
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
        }
    }
}

impl From<StorageError> for UpstreamError {
    fn from(error: StorageError) -> Self {
        match error {
            StorageError::Conflict { message } => Self::Conflict { detail: message },
            StorageError::InvalidInput { field, reason } => Self::InvalidInput { field, reason },
            other => Self::Storage(other),
        }
    }
}

impl From<SchedulerError> for UpstreamError {
    fn from(error: SchedulerError) -> Self {
        Self::Internal {
            detail: error.to_string(),
        }
    }
}

impl From<PostCommitAborted> for UpstreamError {
    fn from(_: PostCommitAborted) -> Self {
        Self::Internal {
            detail: "admin post-commit continuation aborted".to_owned(),
        }
    }
}

pub(super) fn destination_update(
    kind: UpstreamKind,
    base_url: Option<&str>,
    clear_base_url: bool,
) -> Result<Option<Option<Url>>, UpstreamError> {
    if clear_base_url {
        if base_url.is_some() {
            return Err(UpstreamError::BadRequest {
                error: "conflicting_base_url",
                detail: "provide either base_url or clear_base_url, not both".to_owned(),
            });
        }
        return Ok(Some(None));
    }
    let Some(base_url) = base_url else {
        return Ok(None);
    };
    let mut url = Url::parse(base_url).map_err(|_| UpstreamError::InvalidInput {
        field: "base_url".to_owned(),
        reason: "base_url must be an absolute http or https URL".to_owned(),
    })?;
    validate_base_url_input(&url)?;
    if matches!(
        kind,
        UpstreamKind::VertexApiKey | UpstreamKind::VertexCredential
    ) {
        url.set_path("/");
        url.set_query(None);
        url.set_fragment(None);
    }
    Ok(Some(Some(url)))
}

fn validate_vertex_fields(
    kind: UpstreamKind,
    project_id: Option<&str>,
    location: Option<&str>,
    express: Option<bool>,
    api_version: Option<VertexApiVersion>,
    fallback_locations: Option<Vec<Box<str>>>,
) -> Result<Option<VertexUpstreamConfig>, UpstreamError> {
    let has_vertex_fields = location.is_some()
        || express.is_some()
        || api_version.is_some()
        || fallback_locations.is_some();
    if !matches!(
        kind,
        UpstreamKind::VertexApiKey | UpstreamKind::VertexCredential
    ) {
        if has_vertex_fields {
            return Err(UpstreamError::InvalidInput {
                field: "vertex".to_owned(),
                reason: "Vertex fields are supported only for Vertex upstreams".to_owned(),
            });
        }
        return Ok(None);
    }
    vertex_config(
        kind,
        project_id,
        location,
        express,
        api_version,
        fallback_locations.unwrap_or_default(),
    )
    .map(Some)
}

async fn validate_warmup_plugin(
    storage: &dyn Storage,
    kind: UpstreamKind,
    plugin: Option<&UpstreamWarmupDialectPlugin>,
) -> Result<(), UpstreamError> {
    let Some(plugin) = plugin else {
        return Ok(());
    };
    // Legacy Anthropic validation remains in storage. Other providers require
    // their own shape export, not merely a response hook in the shape slot.
    let hook = match kind {
        UpstreamKind::OpenaiOauth => "shape_openai",
        UpstreamKind::GeminiOauth => "shape_gemini",
        UpstreamKind::MuseOauth => "shape_muse",
        _ => return Ok(()),
    };
    let registry = storage
        .get_registry_entry_by_id(plugin.wasm_registry_id)
        .await?
        .ok_or_else(|| UpstreamError::BadRequest {
            error: "unknown_registry_entry",
            detail: format!("warmup plugin {} does not exist", plugin.wasm_registry_id),
        })?;
    if !registry
        .supported_slots
        .contains(&cc_lb_storage_api::PluginSlotKind::Shape)
        || !registry.hook_metadata.contains_key(hook)
    {
        return Err(UpstreamError::BadRequest {
            error: "warmup_plugin_unsupported_provider",
            detail: format!("warmup plugin {} must export cc_lb_{hook}", registry.name),
        });
    }
    Ok(())
}

async fn create_upstream(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Json(mut body): Json<UpstreamCreateBody>,
) -> Result<Response, UpstreamError> {
    let is_wif_create = body.credential_mode == Some(cc_lb_domain::CredentialMode::Wif);
    if is_wif_create {
        // WIF creation accepts `wif_config`, `credential_mode`, and optional `base_url`;
        // still forbid stored secrets / `clear_base_url`.
        body.forbidden.credential_mode = false;
        body.forbidden.wif_config = false;
        body.forbidden.reject_with_base_url(false)?;
    } else {
        if body.base_url.is_some() {
            body.forbidden.base_url = true;
        }
        if body.wif_config.is_some() {
            body.forbidden.wif_config = true;
        }
        if let Some(requested_mode) = body.credential_mode
            && requested_mode != body.kind.default_credential_mode()
        {
            return Err(UpstreamError::InvalidInput {
                field: "credential_mode".to_owned(),
                reason: format!(
                    "credential_mode `{}` does not match `{}`",
                    requested_mode.as_str(),
                    body.kind.as_str()
                ),
            });
        }
        body.forbidden.credential_mode = false;
        body.forbidden.reject()?;
    }
    body.unknown.reject()?;
    let storage = storage(&state)?;
    let kind = body.kind;
    match (kind, body.vertex_credential_type, is_wif_create) {
        (UpstreamKind::VertexCredential, None, false) => {
            return Err(UpstreamError::InvalidInput {
                field: "vertex_credential_type".to_owned(),
                reason: "Select a Vertex credential type".to_owned(),
            });
        }
        (UpstreamKind::VertexCredential, Some(_), true) => {
            return Err(UpstreamError::InvalidInput {
                field: "vertex_credential_type".to_owned(),
                reason: "Vertex WIF upstreams do not use static vertex_credential_type".to_owned(),
            });
        }
        (UpstreamKind::VertexCredential, _, _) | (_, None, _) => {}
        (_, Some(_), _) => {
            return Err(UpstreamError::InvalidInput {
                field: "vertex_credential_type".to_owned(),
                reason: "Only Vertex credential upstreams have a credential type".to_owned(),
            });
        }
    }
    let vertex = validate_vertex_fields(
        kind,
        body.project_id.as_deref(),
        body.location.as_deref(),
        body.express,
        body.api_version,
        body.fallback_locations,
    )?;
    validate_workspace_fields(kind, body.workspace_id.as_deref(), false)?;
    let openai_org_id = match body.openai_org_id.as_deref().map(str::trim) {
        Some(raw) if !raw.is_empty() => {
            if kind != UpstreamKind::OpenaiApiKey {
                return Err(UpstreamError::InvalidInput {
                    field: "openai_org_id".to_owned(),
                    reason: "openai_org_id applies only to openai_api_key upstreams".to_owned(),
                });
            }
            super::api_key::reporting::validate_openai_org_id(raw)?;
            Some(raw.to_owned())
        }
        _ => None,
    };
    let supports_warmup = !WarmupLane::lanes_for_kind(kind).is_empty();
    if !supports_warmup
        && (body.warmup_enabled == Some(true) || body.warmup_dialect_plugin.is_some())
    {
        return Err(UpstreamError::BadRequest {
            error: "warmup_unsupported_kind",
            detail: warmup_unsupported_detail(kind),
        });
    }
    validate_warmup_plugin(storage, kind, body.warmup_dialect_plugin.as_ref()).await?;

    if is_wif_create {
        if vertex.is_none() && body.project_id.is_some() && kind != UpstreamKind::OpenaiApiKey {
            return Err(UpstreamError::BadRequest {
                error: "unexpected_project_id",
                detail: format!("{} does not accept project_id", kind.as_str()),
            });
        }
        let openai_project_id = if kind == UpstreamKind::OpenaiApiKey {
            configured_project_id(kind, body.project_id.as_deref())?
        } else {
            None
        };
        let wif_config = body.wif_config.ok_or_else(|| UpstreamError::InvalidInput {
            field: "wif_config".to_owned(),
            reason: "WIF upstream creation requires wif_config".to_owned(),
        })?;
        return super::wif::create_wif_upstream(
            state,
            identity,
            super::wif::CreateWifParams {
                name: body.name,
                kind,
                base_url: body.base_url,
                workspace_id: body.workspace_id,
                openai_org_id,
                project_id: openai_project_id,
                vertex,
                warmup_enabled: body
                    .warmup_enabled
                    .unwrap_or_else(|| WarmupLane::enabled_by_default(kind)),
                warmup_dialect_plugin: body.warmup_dialect_plugin,
                wif_config,
                skip_preflight: body.skip_preflight.unwrap_or(false),
                allow_unverified: body.allow_unverified,
            },
        )
        .await;
    }

    let api_key_access = if vertex.is_none() {
        configured_project_id(kind, body.project_id.as_deref())?.map(|project_id| {
            KeyCheck::unverified(
                None,
                body.workspace_id.as_deref(),
                kind,
                Some(&project_id),
                cc_lb_clock::unix_secs(state.clock.now()),
            )
            .access
        })
    } else {
        None
    };

    let name = body.name.clone();
    let record = match UpstreamStore::create(
        storage,
        UpstreamCreate {
            id: Uuid::new_v4(),
            name: body.name,
            kind,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: None,
            warmup_enabled: body
                .warmup_enabled
                .unwrap_or_else(|| WarmupLane::enabled_by_default(kind)),
            warmup_dialect_plugin: body.warmup_dialect_plugin,
            workspace_id: body.workspace_id,
            vertex,
            vertex_credential_type: body.vertex_credential_type,
            vertex_quota_project_id: None,
            api_key_access,
        },
    )
    .await
    {
        Ok(record) => record,
        Err(error @ StorageError::Conflict { .. }) => {
            match UpstreamStore::get_by_name(storage, &name).await? {
                Some(existing) => {
                    return Err(UpstreamError::NameConflict {
                        name,
                        existing_id: existing.id,
                    });
                }
                None => return Err(error.into()),
            }
        }
        Err(error) => return Err(error.into()),
    };
    let storage = storage_arc(&state)?;
    if let Some(org_id) = openai_org_id.as_deref() {
        storage
            .set_upstream_openai_reporting_scope(
                record.id,
                Some(Some(org_id)),
                None,
                cc_lb_clock::unix_secs(state.clock.now()),
            )
            .await?;
    }
    let post_commit_tracker = state.post_commit_tracker.clone();
    complete_after_commit(&post_commit_tracker, async move {
        let payload = AuditPayload::UpstreamCreate {
            upstream_id: record.id.to_string(),
            kind: record.kind.as_str().to_owned(),
            key_hint: None,
            verdict: None,
            remediation: Vec::new(),
        };
        if let Err(error) = audit_upstream_action(
            &state,
            &identity,
            &payload,
            "/admin/v1/upstreams",
            Some(&record.name),
            StatusCode::CREATED,
        )
        .await
        {
            rebuild_after_audit_failure(&state).await;
            return Err(error);
        }
        let details = api_key_details_after_commit(storage.as_ref(), &record).await;
        let location = match HeaderValue::from_str(&format!("/admin/v1/upstreams/{}", record.id)) {
            Ok(location) => location,
            Err(error) => {
                return Err(UpstreamError::BadRequest {
                    error: "invalid_location",
                    detail: error.to_string(),
                });
            }
        };
        let mut response = (
            StatusCode::CREATED,
            Json(upstream_response(&record, details.as_ref())),
        )
            .into_response();
        response
            .headers_mut()
            .insert(axum::http::header::LOCATION, location);
        response
            .headers_mut()
            .insert(ETAG, etag_value(record.revision)?);
        add_dynamic_rebind_headers(&mut response, &state).await;
        Ok(key_handling_response(&record, response))
    })
    .await?
}

async fn list_upstreams(
    State(state): State<AdminState>,
    projection: Option<Extension<GrantedProjection>>,
    Query(query): Query<ListQuery>,
) -> Result<Response, UpstreamError> {
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT);
    let providers =
        crate::dashboard::parse_provider_families(query.providers.as_deref()).map_err(|_| {
            UpstreamError::BadRequest {
                error: "invalid_providers",
                detail: "providers must be a comma-separated list of provider names".to_owned(),
            }
        })?;
    let mut all = list_all_upstreams(&state).await?;
    if let Some(providers) = providers {
        all.retain(|record| {
            providers.contains(&crate::dashboard::ProviderFamily::from(
                record.kind.provider(),
            ))
        });
    }
    let total = all.len();
    let page = all
        .iter()
        .filter(|record| {
            query
                .after
                .as_ref()
                .is_none_or(|after| record.id.to_string() > *after)
        })
        .take(limit)
        .collect::<Vec<_>>();
    let api_key_ids = page
        .iter()
        .filter(|record| {
            (record.credential_mode != cc_lb_domain::CredentialMode::Wif
                || matches!(
                    record.kind,
                    UpstreamKind::AnthropicApiKey | UpstreamKind::OpenaiApiKey
                ))
                && matches!(
                    record.kind,
                    UpstreamKind::AnthropicApiKey
                        | UpstreamKind::OpenaiApiKey
                        | UpstreamKind::GeminiApiKey
                        | UpstreamKind::XaiApiKey
                        | UpstreamKind::MuseApiKey
                        | UpstreamKind::VertexApiKey
                        | UpstreamKind::VertexCredential
                )
        })
        .map(|record| record.id)
        .collect::<Vec<_>>();
    let details = if api_key_ids.is_empty() {
        Vec::new()
    } else {
        UpstreamApiKeyStore::list_api_key_details(storage(&state)?, &api_key_ids).await?
    };
    let page_ids = page.iter().map(|record| record.id).collect::<Vec<_>>();
    let by_id = all
        .iter()
        .map(|record| (record.id, record))
        .collect::<HashMap<_, _>>();
    let mut links_by_upstream = hydrate_links_map(storage(&state)?, &page_ids, &by_id).await?;
    let projection_now = projection
        .filter(|Extension(GrantedProjection(permission))| *permission == UPSTREAM_ACCOUNT_READ)
        .map(|_| cc_lb_clock::unix_secs(state.clock.now()));
    let page_owned = page.iter().copied().cloned().collect::<Vec<_>>();
    let mut plan_inputs = match projection_now {
        Some(_) => subscription_plan_inputs(storage(&state)?, &page_owned).await,
        None => None,
    };
    let page = page
        .iter()
        .map(|record| {
            let details = details
                .iter()
                .find(|details| details.upstream_id == record.id);
            let mut response = upstream_response(record, details);
            response.wif_principal =
                wif_principal_projection(record, details, projection_now.is_some());
            response.links = links_by_upstream.remove(&record.id).unwrap_or_default();
            if let Some((reconnect, bundle)) =
                projection_now.and_then(|now| oauth_inventory_credential(&state, record, now))
            {
                response.oauth_reconnect = Some(reconnect);
                let (plan, account_email) = plan_inputs
                    .as_mut()
                    .map(|rows| {
                        subscription_account_projection(
                            record,
                            bundle.as_ref(),
                            rows.remove(&record.id),
                        )
                    })
                    .unwrap_or_default();
                response.subscription_plan = Some(plan);
                response.account_email = account_email.filter(|email| !email.trim().is_empty());
            }
            response
        })
        .collect::<Vec<_>>();

    let mut response = Json(json!({ "upstreams": page })).into_response();
    response.headers_mut().insert(
        "X-Total-Count",
        HeaderValue::from_str(&total.to_string()).map_err(|error| UpstreamError::BadRequest {
            error: "invalid_total_count",
            detail: error.to_string(),
        })?,
    );
    Ok(no_store(response))
}

async fn subscription_plan_inputs(
    storage: &dyn Storage,
    page: &[UpstreamRecord],
) -> Option<HashMap<Uuid, UpstreamSubscriptionPlanInputs>> {
    let mut anthropic_ids = Vec::new();
    let mut identity_ids = Vec::new();
    for record in page {
        match record.kind {
            UpstreamKind::AnthropicOauth => anthropic_ids.push(record.id),
            UpstreamKind::OpenaiOauth
            | UpstreamKind::GeminiOauth
            | UpstreamKind::XaiOauth
            | UpstreamKind::MuseOauth => {
                identity_ids.push(record.id);
            }
            _ => {}
        }
    }
    if anthropic_ids.is_empty() && identity_ids.is_empty() {
        return None;
    }
    match storage
        .list_upstream_subscription_plan_inputs(&anthropic_ids, &identity_ids)
        .await
    {
        Ok(rows) => Some(rows.into_iter().map(|row| (row.upstream_id, row)).collect()),
        Err(error) => {
            // The optional plan observation must not hide the upstream inventory.
            tracing::warn!(%error, "upstream inventory plan inputs unavailable");
            None
        }
    }
}

/// The plan and the account email, from the same sources as the account detail.
fn subscription_account_projection(
    upstream: &UpstreamRecord,
    bundle: Option<&OAuthTokenBundle>,
    inputs: Option<UpstreamSubscriptionPlanInputs>,
) -> (Option<SubscriptionPlanProjection>, Option<String>) {
    if upstream.kind == UpstreamKind::AnthropicOauth {
        let Some(inputs) = inputs else {
            return (None, None);
        };
        let plan = (inputs.organization_type.is_some() || inputs.rate_limit_tier.is_some())
            .then_some(SubscriptionPlanProjection {
                plan: None,
                plan_name: None,
                organization_metadata: Some(OrganizationPlanProjection {
                    organization_type: inputs.organization_type,
                    rate_limit_tier: inputs.rate_limit_tier,
                }),
            });
        return (plan, inputs.account_email);
    }
    let Some(bundle) = bundle else {
        return (None, None);
    };
    let identity = provider_account_identity_from_bootstrap(
        upstream,
        bundle,
        inputs.as_ref().and_then(|row| row.raw_bootstrap.as_deref()),
    );
    let plan = (identity.plan.is_some() || identity.plan_name.is_some()).then_some(
        SubscriptionPlanProjection {
            plan: identity.plan,
            plan_name: identity.plan_name,
            organization_metadata: None,
        },
    );
    (plan, identity.account_email)
}

#[derive(Deserialize)]
struct UpstreamDetailQuery {
    recheck_id: Option<Uuid>,
}

async fn get_upstream(
    State(state): State<AdminState>,
    projection: Option<Extension<GrantedProjection>>,
    Path(id): Path<String>,
    Query(query): Query<UpstreamDetailQuery>,
) -> Result<Response, UpstreamError> {
    let record = find_upstream(&state, &id)
        .await?
        .ok_or(UpstreamError::NotFound)?;
    let storage = storage(&state)?;
    let details = api_key_details(storage, &record).await?;
    let mut payload = upstream_response(&record, details.as_ref());
    if record.kind == UpstreamKind::AnthropicApiKey
        && record.credential_mode == cc_lb_domain::CredentialMode::Wif
    {
        let details = storage.get_api_key_details(record.id).await?;
        let can_read_account =
            projection.is_some_and(|Extension(GrantedProjection(permission))| {
                permission == UPSTREAM_ACCOUNT_READ
            });
        payload.wif_principal =
            wif_principal_projection(&record, details.as_ref(), can_read_account);
    }
    if record.credential_mode == cc_lb_domain::CredentialMode::Wif {
        payload.wif_recheck = storage.get_wif_recheck(record.id, query.recheck_id).await?;
    }
    payload.links = load_links_for_single_upstream(storage, record.id).await?;
    let mut response = Json(payload).into_response();
    response
        .headers_mut()
        .insert(axum::http::header::ETAG, etag_value(record.revision)?);
    Ok(response)
}

async fn get_upstream_subscription_metadata(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> Result<Json<SubscriptionMetadataResponse>, UpstreamError> {
    let storage = storage(&state)?;
    let upstream_id = id
        .parse::<Uuid>()
        .map_err(|error| UpstreamError::BadRequest {
            error: "invalid_upstream_id",
            detail: error.to_string(),
        })?;
    let mut response = subscription_metadata_response(storage, upstream_id).await?;
    if let Some(upstream) = UpstreamStore::get_by_id(storage, upstream_id).await? {
        match upstream.kind {
            UpstreamKind::XaiOauth => {
                let bundle = decrypt_oauth_bundle(&state, &upstream).ok();
                let bound = bundle.as_ref().and_then(|bundle| {
                    XaiBootstrap::bound(
                        response.subscription_metadata.as_ref()?,
                        bundle.account_id.as_deref(),
                        upstream.oauth_token_generation,
                    )
                });
                if let Some(bound) = bound {
                    response.account_identity = bound.oauth_account;
                    response.xai_credit_balances = bound.xai_credit_balances;
                } else {
                    response.subscription_metadata = None;
                    if let Some(bundle) = bundle {
                        response.account_identity =
                            cc_lb_oauth_protocol::xai_identity_from_token(&bundle.access_token);
                        response.account_identity.account_id = bundle.account_id;
                    }
                }
            }
            UpstreamKind::OpenaiOauth | UpstreamKind::GeminiOauth | UpstreamKind::MuseOauth => {
                if let Ok(bundle) = decrypt_oauth_bundle(&state, &upstream) {
                    response.account_identity =
                        super::oauth::provider_account_identity(storage, &upstream, &bundle).await;
                }
            }
            _ => {}
        }
    }
    Ok(Json(response))
}

async fn refresh_upstream_subscription_metadata(
    State(state): State<AdminState>,
    Path(upstream_id): Path<Uuid>,
    Extension(identity): Extension<AdminIdentity>,
) -> Result<Json<SubscriptionMetadataResponse>, UpstreamError> {
    refresh_subscription_metadata(
        state,
        upstream_id,
        identity,
        |id, access_token, user_agent, clock| async move {
            fetch_metadata_only(
                &make_metadata_http_client(),
                id,
                &access_token,
                &user_agent,
                &CancellationToken::new(),
                clock.as_ref(),
            )
            .await
        },
    )
    .await
}

async fn refresh_subscription_metadata<F>(
    state: AdminState,
    upstream_id: Uuid,
    identity: AdminIdentity,
    fetch: impl FnOnce(Uuid, String, String, cc_lb_clock::ClockHandle) -> F,
) -> Result<Json<SubscriptionMetadataResponse>, UpstreamError>
where
    F: Future<Output = MetadataRefreshRecords> + Send,
{
    let storage = storage_arc(&state)?;
    let upstream = UpstreamStore::get_by_id(storage.as_ref(), upstream_id)
        .await?
        .ok_or(UpstreamError::NotFound)?;
    if upstream.kind != UpstreamKind::AnthropicOauth || upstream.oauth_credentials.is_none() {
        return Err(UpstreamError::NotOauthUpstream);
    }

    let bundle = decrypt_oauth_bundle(&state, &upstream)?;
    let now = cc_lb_clock::unix_secs(state.clock.now());
    if bundle.needs_refresh_before_use(now) {
        return Err(UpstreamError::StaleOAuthCredential);
    }
    let user_agent = metadata_user_agent(storage.as_ref()).await?;
    // One deadline covers the fetch and both metadata writes, as before the
    // writes were split around the post-commit boundary.
    let deadline = tokio::time::Instant::now() + METADATA_REFRESH_TIMEOUT;
    let (written, records) = tokio::time::timeout_at(deadline, async {
        let records = fetch(
            upstream_id,
            bundle.access_token,
            user_agent,
            state.clock.clone(),
        )
        .await;
        store_subscription_metadata(storage.as_ref(), upstream.oauth_token_generation, &records)
            .await
            .map(|written| (written, records))
    })
    .await
    .map_err(|_| UpstreamError::MetadataRefreshTimeout)?
    .map_err(|error| UpstreamError::RefreshFailed {
        detail: error.to_string(),
    })?;

    // The subscription record is committed: the organization write, the
    // audit and the response read outlive a dropped request.
    let post_commit_tracker = state.post_commit_tracker.clone();
    complete_after_commit(&post_commit_tracker, async move {
        match tokio::time::timeout_at(deadline, async {
            // The credential or the record changed meanwhile: what is stored
            // is newer than this read.
            if !written {
                return Ok(());
            }
            store_organization_metadata(storage.as_ref(), &records).await
        })
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                return Err(UpstreamError::RefreshFailed {
                    detail: error.to_string(),
                });
            }
            Err(_) => return Err(UpstreamError::MetadataRefreshTimeout),
        }
        let action = "upstream_subscription_metadata_refresh";
        let route = format!("/admin/v1/upstreams/{upstream_id}/subscription-metadata/refresh");
        if let Err(error) = record_admin_audit(
            &state,
            AdminAuditEvent {
                identity: Some(&identity),
                system_component: None,
                action,
                route: &route,
                target_principal_id: None,
                target_upstream: Some(&upstream.name),
                api_key_id: None,
                status: StatusCode::OK.as_u16(),
                payload: None,
            },
        )
        .await
        {
            tracing::error!(error = %error, action, "admin audit write failed");
            return Err(UpstreamError::AuditWriteFailed);
        }

        subscription_metadata_response(storage.as_ref(), upstream_id)
            .await
            .map(Json)
    })
    .await?
}

async fn fire_now_upstream_warmup(
    State(state): State<AdminState>,
    Path(upstream_id): Path<Uuid>,
    Query(query): Query<FireNowQuery>,
    Extension(identity): Extension<AdminIdentity>,
) -> Result<Response, UpstreamError> {
    let lane = match query.lane.as_deref() {
        None => WarmupLane::Primary,
        Some(value) => super::upstream_warmup::parse_lane(value).map_err(|detail| {
            UpstreamError::BadRequest {
                error: "invalid_warmup_lane",
                detail,
            }
        })?,
    };
    let storage = storage_arc(&state)?;
    let upstream = UpstreamStore::get_by_id(storage.as_ref(), upstream_id)
        .await?
        .ok_or(UpstreamError::NotFound)?;
    let target_upstream = upstream.name.clone();
    let stage =
        fire_now_upstream_warmup_inner(&state, storage.clone(), upstream_id, upstream, lane)
            .await?;
    // Every stage has committed a warmup attempt row (or needs no write);
    // the remaining persistence and the audit outlive a dropped request.
    let post_commit_tracker = state.post_commit_tracker.clone();
    complete_after_commit(&post_commit_tracker, async move {
        let response = match stage {
            FireNowStage::Finished(response) => response,
            FireNowStage::Attempted(attempted) => {
                match finish_fire_now_attempt(
                    &state,
                    storage.as_ref(),
                    upstream_id,
                    lane,
                    attempted,
                )
                .await
                {
                    Ok(response) => response,
                    Err(error) => return Err(error),
                }
            }
            FireNowStage::SplitDispatch {
                split_warmup,
                holder,
                candidate_cycle_key,
            } => {
                match split_warmup
                    .enqueue_manual_warmup(upstream_id, lane, holder.clone(), candidate_cycle_key)
                    .await
                {
                    Ok(ticket) => match split_warmup.wait_manual_warmup(ticket).await {
                        Ok(result) => split_manual_warmup_settled_response(
                            upstream_id,
                            lane,
                            &holder,
                            candidate_cycle_key,
                            result,
                        ),
                        Err(crate::ports::SplitManualWarmupError::ExpiredBeforeStart(detail)) => {
                            split_manual_warmup_expired_response(upstream_id, lane, &holder, detail)
                        }
                        Err(
                            crate::ports::SplitManualWarmupError::OutcomeUnknown(detail)
                            | crate::ports::SplitManualWarmupError::Unavailable(detail),
                        ) => {
                            split_manual_warmup_unknown_response(upstream_id, lane, &holder, detail)
                        }
                    },
                    Err(crate::ports::SplitManualWarmupError::Unavailable(_)) => {
                        return Err(UpstreamError::WarmupUnavailable);
                    }
                    Err(crate::ports::SplitManualWarmupError::ExpiredBeforeStart(detail)) => {
                        split_manual_warmup_expired_response(upstream_id, lane, &holder, detail)
                    }
                    Err(crate::ports::SplitManualWarmupError::OutcomeUnknown(detail)) => {
                        split_manual_warmup_unknown_response(upstream_id, lane, &holder, detail)
                    }
                }
            }
        };
        let status = response.status().as_u16();
        let action = "upstream_warmup_fire_now";
        let route = format!("/admin/v1/upstreams/{upstream_id}/warmup/fire-now");
        if let Err(error) = record_admin_audit(
            &state,
            AdminAuditEvent {
                identity: Some(&identity),
                system_component: None,
                action,
                route: &route,
                target_principal_id: None,
                target_upstream: Some(&target_upstream),
                api_key_id: None,
                status,
                payload: None,
            },
        )
        .await
        {
            tracing::error!(error = %error, action, "admin audit write failed");
            return Err(UpstreamError::AuditWriteFailed);
        }
        Ok(response)
    })
    .await?
}

/// Where a fire-now request stands once the request future hands off.
enum FireNowStage {
    /// The final response is known; any attempt row is already written.
    Finished(Response),
    /// The dispatch attempt row is committed; quota observations, warmup
    /// status and the response still follow.
    Attempted(FireNowAttempted),
    /// DB-only split dispatch moves enqueue, bounded bridge wait, and audit
    /// into `complete_after_commit` so client disconnects still audit outcomes.
    SplitDispatch {
        split_warmup: Arc<dyn crate::ports::SplitManualWarmupPort>,
        holder: String,
        candidate_cycle_key: i64,
    },
}

fn split_manual_warmup_expired_response(
    upstream_id: Uuid,
    lane: WarmupLane,
    holder: &str,
    detail: String,
) -> Response {
    tracing::warn!(
        target: "warmup",
        upstream_id = %upstream_id,
        holder = %holder,
        error = %detail,
        action = "split_dispatch_expired_before_start"
    );
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({
            "fired": false,
            "lane": lane,
            "error": "warmup_expired_before_start",
            "detail": detail,
        })),
    )
        .into_response()
}

fn split_manual_warmup_unknown_response(
    upstream_id: Uuid,
    lane: WarmupLane,
    holder: &str,
    detail: String,
) -> Response {
    tracing::warn!(
        target: "warmup",
        upstream_id = %upstream_id,
        holder = %holder,
        error = %detail,
        action = "split_dispatch_outcome_unknown"
    );
    (
        StatusCode::GATEWAY_TIMEOUT,
        Json(json!({
            "fired": false,
            "lane": lane,
            "error": "warmup_outcome_unknown",
            "detail": detail,
        })),
    )
        .into_response()
}

fn split_manual_warmup_settled_response(
    upstream_id: Uuid,
    lane: WarmupLane,
    holder: &str,
    candidate_cycle_key: i64,
    result: cc_lb_control::ManualWarmupJobResult,
) -> Response {
    tracing::info!(
        target: "warmup",
        upstream_id = %upstream_id,
        holder = %holder,
        outcome = ?result.outcome,
        dispatch_error = result.error_detail.as_deref(),
        action = "split_dispatch_result"
    );
    match result.outcome {
        WarmupAttemptOutcome::Success(_) => {
            let response_cycle_key = result.cycle_key.unwrap_or(candidate_cycle_key);
            Json(FireNowFiredResponse {
                fired: true,
                lane,
                cycle_key: response_cycle_key,
                outcome: result.outcome,
            })
            .into_response()
        }
        WarmupAttemptOutcome::PermanentFailure(_) => {
            fire_now_not_fired_response(StatusCode::BAD_GATEWAY, lane, result.outcome)
        }
        WarmupAttemptOutcome::TransientFailure(_) => {
            fire_now_not_fired_response(StatusCode::SERVICE_UNAVAILABLE, lane, result.outcome)
        }
        WarmupAttemptOutcome::Skipped(_) => {
            fire_now_not_fired_response(StatusCode::ACCEPTED, lane, result.outcome)
        }
    }
}

struct FireNowAttempted {
    warmup_enabled: bool,
    observed_next_reset: Option<u64>,
    oauth_token_generation: Option<u64>,
    holder: String,
    candidate_cycle_key: i64,
    dispatch_attempt: FireNowDispatchAttempt,
    record: crate::ports::WarmupAttemptOutcomeSnapshot,
}

async fn fire_now_upstream_warmup_inner(
    state: &AdminState,
    storage: Arc<dyn Storage>,
    upstream_id: Uuid,
    upstream: UpstreamRecord,
    lane: WarmupLane,
) -> Result<FireNowStage, UpstreamError> {
    let kind_lanes = WarmupLane::lanes_for_kind(upstream.kind);
    if kind_lanes.is_empty() {
        return Ok(FireNowStage::Finished(
            (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": "warmup_unsupported_for_kind",
                    "kind": upstream.kind.as_str(),
                })),
            )
                .into_response(),
        ));
    }
    if !kind_lanes.contains(&lane) {
        return Ok(FireNowStage::Finished(
            (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": "warmup_lane_unsupported",
                    "kind": upstream.kind.as_str(),
                    "lane": lane.as_str(),
                })),
            )
                .into_response(),
        ));
    }
    let now_unix_secs = unix_now_secs_i64(&*state.clock)?;
    if !upstream.warmup_enabled {
        let _ = record_fire_now_skip(
            state,
            storage.as_ref(),
            &upstream,
            lane,
            now_unix_secs,
            WarmupSkipReason::UpstreamDisabled,
            None,
        )
        .await?;
        return Ok(FireNowStage::Finished(
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "warmup_disabled" })),
            )
                .into_response(),
        ));
    }
    if upstream.oauth_credentials.is_none() {
        let outcome = record_fire_now_failure(
            state,
            storage.as_ref(),
            &upstream,
            lane,
            now_unix_secs,
            now_unix_secs,
            None,
            WarmupPermanentFailureReason::OauthCredentialsMissing,
            WarmupDispatchKind::NotDispatched,
            None,
            None,
        )
        .await?;
        return Ok(FireNowStage::Finished(fire_now_not_fired_response(
            StatusCode::BAD_REQUEST,
            lane,
            outcome,
        )));
    }

    let holder = format!("fire-now:{}", Uuid::new_v4());
    tracing::info!(target: "warmup", upstream_id = %upstream_id, holder = %holder, lane = lane.as_str(), action = "dispatch_requested");

    // Only non-primary lanes depend on the credential profile; the primary
    // lane never needs the plaintext credential here.
    let bundle = if lane == WarmupLane::Primary {
        None
    } else {
        match decrypt_oauth_bundle(state, &upstream) {
            Ok(bundle) => Some(bundle),
            Err(_) => {
                let outcome = record_fire_now_failure(
                    state,
                    storage.as_ref(),
                    &upstream,
                    lane,
                    now_unix_secs,
                    now_unix_secs,
                    Some(holder.as_str()),
                    WarmupPermanentFailureReason::CredentialDecryptFailed,
                    WarmupDispatchKind::NotDispatched,
                    Some(StatusCode::BAD_GATEWAY),
                    Some("upstream oauth credential decrypt failed"),
                )
                .await?;
                return Ok(FireNowStage::Finished(fire_now_not_fired_response(
                    StatusCode::BAD_GATEWAY,
                    lane,
                    outcome,
                )));
            }
        }
    };
    let latest_quota = storage
        .list_latest_subscription_quota_for_upstreams(&[upstream_id])
        .await?;
    let reported_windows =
        super::upstream_warmup::lane_reported_windows(upstream.kind, lane, &latest_quota);
    if let Some(reason) = super::upstream_warmup::lane_ineligible_reason(
        upstream.kind,
        lane,
        bundle.as_ref(),
        &reported_windows,
    ) {
        let detail = match reason {
            super::upstream_warmup::WarmupLaneIneligibleReason::ProfileUnsupported => {
                "credential profile does not serve this quota group"
            }
            super::upstream_warmup::WarmupLaneIneligibleReason::QuotaGroupAbsent => {
                "every target window of this quota group is reported absent"
            }
        };
        tracing::info!(target: "warmup", upstream_id = %upstream_id, holder = %holder, lane = lane.as_str(), reason = detail, action = "dispatch_skipped");
        let outcome = record_fire_now_skip(
            state,
            storage.as_ref(),
            &upstream,
            lane,
            now_unix_secs,
            WarmupSkipReason::QuotaGroupUnavailable,
            Some(detail),
        )
        .await?;
        return Ok(FireNowStage::Finished(fire_now_not_fired_response(
            StatusCode::ACCEPTED,
            lane,
            outcome,
        )));
    }
    // The reset each target window reported before the request, so the
    // post-request check can tell a new window from one already running.
    // Unused rolling windows (zero usage, reset = observation + window) are
    // left out: their reset is later than a chained start's reset.
    let previous_resets: Vec<(SubscriptionQuotaWindow, i64)> = lane
        .target_windows(upstream.kind)
        .iter()
        .filter_map(|window| {
            let latest = latest_window_quota(&latest_quota, *window)?;
            if latest.sample_kind == cc_lb_storage_api::SubscriptionQuotaSampleKind::Absent {
                return None;
            }
            let reset = cycle_key_from_latest_observation(latest)?;
            let observed_at = i64::try_from(latest.observed_at_unix_millis / 1_000).ok()?;
            // Same rolling contract as the scheduler preflight: zero usage
            // and a reset at least one window length after the observation.
            let rolling =
                latest.utilization == Some(0.0) && reset - observed_at >= window_secs(*window) - 60;
            (!rolling).then_some((*window, reset))
        })
        .collect();
    // An unused rolling window has no running cycle, so it gives no candidate
    // key; a chained start (`expired + D`) then classifies as `cycle_advanced`.
    let candidate_cycle_key = lane
        .target_windows(upstream.kind)
        .first()
        .and_then(|first| {
            previous_resets
                .iter()
                .find(|(window, _)| window == first)
                .map(|(_, reset)| *reset)
        })
        .unwrap_or(now_unix_secs);
    if state.warmup_dialect_dispatcher.is_none()
        && let Some(split_warmup) = state
            .lifecycle
            .as_ref()
            .and_then(|ports| ports.split_manual_warmup.as_ref())
            .cloned()
    {
        return Ok(FireNowStage::SplitDispatch {
            split_warmup,
            holder,
            candidate_cycle_key,
        });
    }
    if upstream.warmup_dialect_plugin.is_some()
        && (state.runtime.is_none()
            || state.data_dir.is_none()
            || state.warmup_dialect_dispatcher.is_none())
    {
        tracing::warn!(target: "warmup", upstream_id = %upstream_id, holder = %holder, action = "cycle_abandoned", reason = "dialect_plugin_failed");
        let outcome = record_fire_now_failure(
            state,
            storage.as_ref(),
            &upstream,
            lane,
            now_unix_secs,
            candidate_cycle_key,
            Some(holder.as_str()),
            WarmupPermanentFailureReason::DialectPluginFailed,
            WarmupDispatchKind::NotDispatched,
            Some(StatusCode::BAD_GATEWAY),
            Some("warmup dialect dispatcher unavailable"),
        )
        .await?;
        return Ok(FireNowStage::Finished(fire_now_not_fired_response(
            StatusCode::BAD_GATEWAY,
            lane,
            outcome,
        )));
    }
    let dialect_dispatch_bundle = upstream.warmup_dialect_plugin.as_ref().and_then(|_| {
        let runtime = state.runtime.as_ref()?;
        let data_dir = state.data_dir.as_deref()?;
        let dispatcher = state.warmup_dialect_dispatcher.as_deref()?;
        Some((runtime, data_dir, dispatcher))
    });
    let dialect_plugin_used = dialect_dispatch_bundle.is_some();
    tracing::info!(target: "warmup", upstream_id = %upstream_id, holder = %holder, lane = lane.as_str(), cycle_key = %candidate_cycle_key, dialect_plugin_used = dialect_plugin_used, action = "dispatch_start");
    let mut dispatch_attempt =
        if let Some((runtime, data_dir, dispatcher)) = dialect_dispatch_bundle {
            match tokio::time::timeout(
                Duration::from_secs(FIRE_NOW_REQUEST_TIMEOUT_SECS),
                dispatcher.dispatch_warmup_with_dialect(runtime, data_dir, &upstream, lane),
            )
            .await
            {
                Ok(Ok(outcome)) => fire_now_response_attempt(
                    outcome.status,
                    outcome.headers,
                    WarmupDispatchKind::DialectPlugin,
                    upstream.kind,
                ),
                Ok(Err(error)) => match error.kind {
                    WarmupDialectDispatchErrorKind::Transient => {
                        FireNowDispatchAttempt::TransientFailure {
                            reason: WarmupTransientFailureReason::DialectPluginTransient,
                            dispatch_kind: WarmupDispatchKind::DialectPlugin,
                            status: StatusCode::SERVICE_UNAVAILABLE,
                            error_detail: error.detail,
                        }
                    }
                    WarmupDialectDispatchErrorKind::Permanent => {
                        FireNowDispatchAttempt::PermanentFailure {
                            reason: WarmupPermanentFailureReason::DialectPluginFailed,
                            dispatch_kind: WarmupDispatchKind::DialectPlugin,
                            status: StatusCode::BAD_GATEWAY,
                            error_detail: error.detail,
                        }
                    }
                },
                Err(_) => FireNowDispatchAttempt::TransientFailure {
                    reason: WarmupTransientFailureReason::RequestTimeout,
                    dispatch_kind: WarmupDispatchKind::DialectPlugin,
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    error_detail: "warmup dispatch timed out".to_owned(),
                },
            }
        } else if let Some(dispatcher) = state.warmup_dialect_dispatcher.as_deref() {
            match tokio::time::timeout(
                Duration::from_secs(FIRE_NOW_REQUEST_TIMEOUT_SECS),
                dispatcher.dispatch_warmup_native(&upstream, lane),
            )
            .await
            {
                Ok(Ok(outcome)) => fire_now_attempt_from_native_outcome(outcome),
                Ok(Err(error)) => FireNowDispatchAttempt::PermanentFailure {
                    reason: WarmupPermanentFailureReason::RequestBuildFailed,
                    dispatch_kind: WarmupDispatchKind::NotDispatched,
                    status: StatusCode::BAD_GATEWAY,
                    error_detail: error.detail,
                },
                Err(_) => FireNowDispatchAttempt::TransientFailure {
                    reason: WarmupTransientFailureReason::RequestTimeout,
                    dispatch_kind: WarmupDispatchKind::Http,
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    error_detail: "warmup dispatch timed out".to_owned(),
                },
            }
        } else {
            return Err(UpstreamError::WarmupUnavailable);
        };
    if WarmupLane::start_needs_usage_poll(upstream.kind)
        && matches!(
            &dispatch_attempt,
            FireNowDispatchAttempt::Response { status, .. } if status.is_success()
        )
        && let Some(verifier) = state.warmup_window_verifier.as_ref()
    {
        let request_completed_at_unix_secs = unix_now_secs_i64(&*state.clock)?;
        const FIRE_NOW_VERIFY_DEADLINE_SECS: i64 = 27;
        let remaining =
            FIRE_NOW_VERIFY_DEADLINE_SECS - (request_completed_at_unix_secs - now_unix_secs);
        // The web client aborts fire-now after 30 s; the attempt row must be
        // written before that, so verification only gets the remaining budget.
        let check = if remaining < 13 {
            crate::WarmupWindowCheck::Unknown
        } else {
            match tokio::time::timeout(
                Duration::from_secs(remaining as u64),
                verifier.verify_warmup_window(
                    &upstream,
                    lane,
                    &previous_resets,
                    request_completed_at_unix_secs,
                ),
            )
            .await
            {
                Ok(check) => check,
                Err(_) => crate::WarmupWindowCheck::Unknown,
            }
        };
        match check {
            crate::WarmupWindowCheck::Started { observations } => {
                if let FireNowDispatchAttempt::Response {
                    observations: response_observations,
                    verified_observations,
                    ..
                } = &mut dispatch_attempt
                {
                    *response_observations = observations;
                    *verified_observations = true;
                }
            }
            crate::WarmupWindowCheck::NotStarted { windows } => {
                let detail = format!(
                    "warm-up returned {} but {} did not start",
                    fire_now_attempt_status(&dispatch_attempt).as_u16(),
                    windows
                        .iter()
                        .map(|window| window.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                if let FireNowDispatchAttempt::Response {
                    status,
                    dispatch_kind,
                    ..
                } = &dispatch_attempt
                {
                    dispatch_attempt = FireNowDispatchAttempt::PermanentFailure {
                        reason: WarmupPermanentFailureReason::WindowNotStarted,
                        dispatch_kind: *dispatch_kind,
                        status: *status,
                        error_detail: detail,
                    };
                }
            }
            crate::WarmupWindowCheck::Unknown => {}
        }
    }
    let record = record_warmup_attempt(
        state,
        WarmupAttemptInput {
            storage: storage.as_ref(),
            upstream: &upstream,
            lane,
            scheduled_for_unix_secs: now_unix_secs,
            lease_holder: Some(holder.as_str()),
            expected_cycle_key: Some(candidate_cycle_key),
            attempted_at_unix_secs: now_unix_secs,
            completed_at_unix_secs: Some(unix_now_secs_i64(&*state.clock)?),
            dispatch_kind: fire_now_attempt_dispatch_kind(&dispatch_attempt),
            result: execution_result_from_fire_now_attempt(&dispatch_attempt),
        },
    )
    .await?;
    let now_i64 = unix_now_secs_i64(&*state.clock)?;
    let observed_next_reset = match &dispatch_attempt {
        FireNowDispatchAttempt::Response { observations, .. } => {
            Some(next_fire_now_evaluation_secs(
                upstream.kind,
                lane,
                &latest_quota,
                observations,
                now_i64,
            ))
            .and_then(|secs| u64::try_from(secs).ok())
        }
        _ => None,
    };
    Ok(FireNowStage::Attempted(FireNowAttempted {
        warmup_enabled: upstream.warmup_enabled,
        observed_next_reset,
        oauth_token_generation: matches!(
            upstream.kind,
            UpstreamKind::OpenaiOauth | UpstreamKind::GeminiOauth | UpstreamKind::MuseOauth
        )
        .then_some(upstream.oauth_token_generation),
        holder,
        candidate_cycle_key,
        dispatch_attempt,
        record,
    }))
}

/// Post-commit half of a dispatched fire-now: persists the response's quota
/// observations and the warmup status, then builds the response.
async fn finish_fire_now_attempt(
    state: &AdminState,
    storage: &dyn Storage,
    upstream_id: Uuid,
    lane: WarmupLane,
    FireNowAttempted {
        warmup_enabled,
        observed_next_reset,
        oauth_token_generation,
        holder,
        candidate_cycle_key,
        dispatch_attempt,
        record,
    }: FireNowAttempted,
) -> Result<Response, UpstreamError> {
    if let FireNowDispatchAttempt::Response {
        headers,
        observations,
        verified_observations,
        ..
    } = &dispatch_attempt
    {
        if !verified_observations && !headers.is_empty() {
            record_fire_now_subscription_quota_observations(
                state,
                storage,
                upstream_id,
                headers,
                oauth_token_generation,
            )
            .await?;
        } else if !verified_observations {
            record_fire_now_unified_quota_observations(
                state,
                storage,
                upstream_id,
                observations,
                oauth_token_generation,
            )
            .await?;
        }
    }
    let status = fire_now_attempt_status(&dispatch_attempt);
    tracing::info!(target: "warmup", upstream_id = %upstream_id, holder = %holder, status = %status, outcome = ?record.outcome, dispatch_error = record.error_detail.as_deref(), action = "dispatch_result");

    match record.outcome {
        WarmupAttemptOutcome::Success(_) => {
            let response_cycle_key = record.cycle_key.unwrap_or(candidate_cycle_key);
            tracing::info!(target: "warmup", upstream_id = %upstream_id, holder = %holder, cycle_key = %candidate_cycle_key, response_cycle_key = %response_cycle_key, action = "dispatch_succeeded");
            write_warmup_status_after_success(storage, upstream_id, &*state.clock).await;
            if warmup_enabled
                && let Some(scheduler) = state.scheduler.as_ref()
                && let Some(cycle_key_u64) = observed_next_reset
            {
                let now_u64 = cc_lb_clock::unix_secs(state.clock.now());
                if cycle_key_u64 > now_u64 {
                    let prefix = UpstreamWarmupJob::lane_key_prefix(upstream_id, lane);
                    let task = cc_lb_scheduler::jobs::warmup::next_warmup_task(
                        upstream_id,
                        cycle_key_u64,
                        lane,
                    );
                    if let Err(error) = scheduler
                        .reconcile_pending_adaptive_task_for_prefix(
                            &prefix,
                            task,
                            now_u64,
                            cc_lb_scheduler::worker::PendingReconcileMode::ReplacePending,
                        )
                        .await
                    {
                        tracing::warn!(
                            target: "warmup",
                            upstream_id = %upstream_id,
                            lane = lane.as_str(),
                            %error,
                            "fire-now warmup schedule reconcile failed"
                        );
                    }
                }
            }
            Ok(Json(FireNowFiredResponse {
                fired: true,
                lane,
                cycle_key: response_cycle_key,
                outcome: record.outcome,
            })
            .into_response())
        }
        WarmupAttemptOutcome::PermanentFailure(reason) => {
            tracing::warn!(target: "warmup", upstream_id = %upstream_id, reason = ?reason, action = "cycle_abandoned");
            Ok(fire_now_not_fired_response(
                StatusCode::BAD_GATEWAY,
                lane,
                record.outcome,
            ))
        }
        WarmupAttemptOutcome::TransientFailure(_) => Ok(fire_now_not_fired_response(
            StatusCode::SERVICE_UNAVAILABLE,
            lane,
            record.outcome,
        )),
        WarmupAttemptOutcome::Skipped(_) => Ok(fire_now_not_fired_response(
            StatusCode::ACCEPTED,
            lane,
            record.outcome,
        )),
    }
}

fn fire_now_not_fired_response(
    status: StatusCode,
    lane: WarmupLane,
    outcome: WarmupAttemptOutcome,
) -> Response {
    (
        status,
        Json(FireNowNotFiredResponse {
            fired: false,
            lane,
            outcome,
        }),
    )
        .into_response()
}

/// Matches `next_warmup_evaluation_after_success` in `cc-lb-server`:
/// response-present windows override cached snapshots, while omitted target
/// windows retain fresh cached future resets (or bound the fallback by the
/// shortest present window duration).
fn next_fire_now_evaluation_secs(
    kind: UpstreamKind,
    lane: WarmupLane,
    latest_quota: &[SubscriptionQuotaSample],
    observations: &[UnifiedQuotaObservation],
    now_unix_secs: i64,
) -> i64 {
    const MAX_AGE_SECS: i64 = 180;
    const MAX_FUTURE_SKEW_SECS: i64 = 5;
    let mut earliest_reset: Option<i64> = None;
    let mut shortest_present_duration: Option<i64> = None;
    let mut unknown_target = false;

    for window in lane.target_windows(kind) {
        let latest = latest_window_quota(latest_quota, *window);
        let response_present = observations
            .iter()
            .any(|observation| observation.window == *window);
        if !response_present
            && latest.is_some_and(|sample| {
                sample.sample_kind == cc_lb_storage_api::SubscriptionQuotaSampleKind::Absent
            })
        {
            continue;
        }
        let duration = window_secs(*window);
        shortest_present_duration =
            Some(shortest_present_duration.map_or(duration, |current| current.min(duration)));
        let response_reset = observations
            .iter()
            .filter(|observation| observation.window == *window)
            .filter_map(|observation| observation.resets_at_unix_secs)
            .filter_map(|reset| i64::try_from(reset).ok())
            .filter(|reset| *reset > now_unix_secs)
            .min();
        let target_reset = if response_present {
            response_reset
        } else {
            latest
                .filter(|sample| {
                    sample.sample_kind == cc_lb_storage_api::SubscriptionQuotaSampleKind::Sample
                        && i64::try_from(sample.observed_at_unix_millis / 1_000)
                            .ok()
                            .is_some_and(|observed_at| {
                                let age_secs = now_unix_secs - observed_at;
                                (-MAX_FUTURE_SKEW_SECS..=MAX_AGE_SECS).contains(&age_secs)
                            })
                })
                .and_then(cycle_key_from_latest_observation)
                .filter(|reset| *reset > now_unix_secs)
        };
        match target_reset {
            Some(reset) => {
                earliest_reset = Some(earliest_reset.map_or(reset, |current| current.min(reset)));
            }
            None => unknown_target = true,
        }
    }

    let fallback = now_unix_secs.saturating_add(shortest_present_duration.unwrap_or(7 * 86_400));
    match earliest_reset {
        Some(reset) if unknown_target => reset.min(fallback),
        Some(reset) => reset,
        None => fallback,
    }
}

fn latest_window_quota(
    latest_quota: &[SubscriptionQuotaSample],
    window: SubscriptionQuotaWindow,
) -> Option<&SubscriptionQuotaSample> {
    latest_quota
        .iter()
        .filter(|record| record.window == window)
        .max_by_key(|record| record.observed_at_unix_millis)
}

fn cycle_key_from_latest_observation(latest: &SubscriptionQuotaSample) -> Option<i64> {
    latest
        .resets_at_unix_secs
        .and_then(|resets_at| i64::try_from(resets_at).ok())
}

/// Length of a quota window: five hours for the 5h windows, seven days otherwise.
fn window_secs(window: SubscriptionQuotaWindow) -> i64 {
    match window {
        SubscriptionQuotaWindow::FiveHour
        | SubscriptionQuotaWindow::GeminiFiveHour
        | SubscriptionQuotaWindow::ThirdPartyFiveHour
        | SubscriptionQuotaWindow::MuseFiveHour => 5 * 60 * 60,
        _ => 7 * 24 * 60 * 60,
    }
}

async fn record_fire_now_subscription_quota_observations(
    state: &AdminState,
    storage: &dyn Storage,
    upstream_id: Uuid,
    headers: &HeaderMap,
    oauth_token_generation: Option<u64>,
) -> Result<(), UpstreamError> {
    if headers.is_empty() {
        return Ok(());
    }
    let observed_at_unix_millis = unix_now_millis(&*state.clock)?;
    if let Some(quota_ingestion) = state
        .lifecycle
        .as_ref()
        .and_then(|ports| ports.subscription_quota_ingestion.as_deref())
    {
        let observed_at = UNIX_EPOCH
            .checked_add(Duration::from_millis(observed_at_unix_millis))
            .ok_or_else(|| invalid_warmup_state("warmup observed timestamp overflow"))?;
        quota_ingestion.ingest_subscription_quota_headers(
            headers,
            upstream_id,
            observed_at,
            oauth_token_generation,
        );
        return Ok(());
    }
    let records = build_subscription_quota_samples(headers, upstream_id, observed_at_unix_millis);
    store_fire_now_quota(storage, upstream_id, oauth_token_generation, &records).await?;
    Ok(())
}
async fn record_fire_now_unified_quota_observations(
    state: &AdminState,
    storage: &dyn Storage,
    upstream_id: Uuid,
    observations: &[UnifiedQuotaObservation],
    oauth_token_generation: Option<u64>,
) -> Result<(), UpstreamError> {
    let observed_at_unix_millis = unix_now_millis(&*state.clock)?;
    if let Some(quota_ingestion) = state
        .lifecycle
        .as_ref()
        .and_then(|ports| ports.subscription_quota_ingestion.as_deref())
    {
        let observed_at = UNIX_EPOCH
            .checked_add(Duration::from_millis(observed_at_unix_millis))
            .ok_or_else(|| invalid_warmup_state("warmup observed timestamp overflow"))?;
        quota_ingestion.ingest_subscription_quota_observations(
            observations,
            upstream_id,
            observed_at,
            oauth_token_generation,
        );
        return Ok(());
    }
    let records = observations
        .iter()
        .cloned()
        .map(|observation| {
            cc_lb_quota::unified_observation_to_sample(
                upstream_id,
                observation,
                observed_at_unix_millis,
            )
        })
        .collect::<Vec<_>>();
    store_fire_now_quota(storage, upstream_id, oauth_token_generation, &records).await?;
    Ok(())
}

async fn store_fire_now_quota(
    storage: &dyn Storage,
    upstream_id: Uuid,
    oauth_token_generation: Option<u64>,
    records: &[SubscriptionQuotaSample],
) -> Result<(), UpstreamError> {
    if !records.is_empty() {
        if let Some(generation) = oauth_token_generation {
            storage
                .record_oauth_subscription_quota(upstream_id, generation, records)
                .await?;
        } else {
            storage.record_subscription_quota_samples(records).await?;
        }
    }
    Ok(())
}

enum FireNowDispatchAttempt {
    Response {
        status: StatusCode,
        dispatch_kind: WarmupDispatchKind,
        headers: HeaderMap,
        observations: Vec<UnifiedQuotaObservation>,
        error_detail: Option<String>,
        verified_observations: bool,
    },
    TransientFailure {
        reason: WarmupTransientFailureReason,
        dispatch_kind: WarmupDispatchKind,
        status: StatusCode,
        error_detail: String,
    },
    PermanentFailure {
        reason: WarmupPermanentFailureReason,
        dispatch_kind: WarmupDispatchKind,
        status: StatusCode,
        error_detail: String,
    },
}

fn fire_now_attempt_from_native_outcome(
    outcome: WarmupNativeDispatchOutcome,
) -> FireNowDispatchAttempt {
    match outcome {
        WarmupNativeDispatchOutcome::Response {
            status,
            dispatch_kind,
            observations,
            error_detail,
        } => FireNowDispatchAttempt::Response {
            status,
            dispatch_kind,
            headers: HeaderMap::new(),
            observations,
            error_detail,
            verified_observations: false,
        },
        WarmupNativeDispatchOutcome::TransientFailure {
            dispatch_kind,
            reason,
            status,
            error_detail,
        } => FireNowDispatchAttempt::TransientFailure {
            reason,
            dispatch_kind,
            status,
            error_detail,
        },
        WarmupNativeDispatchOutcome::PermanentFailure {
            dispatch_kind,
            reason,
            status,
            error_detail,
        } => FireNowDispatchAttempt::PermanentFailure {
            reason,
            dispatch_kind,
            status,
            error_detail,
        },
    }
}

fn fire_now_response_attempt(
    status: StatusCode,
    headers: HeaderMap,
    dispatch_kind: WarmupDispatchKind,
    kind: UpstreamKind,
) -> FireNowDispatchAttempt {
    let observations = match kind {
        UpstreamKind::OpenaiOauth => cc_lb_quota::parse_openai_codex_quota_headers(&headers),
        UpstreamKind::GeminiOauth | UpstreamKind::MuseOauth => Vec::new(),
        _ => parse_anthropic_unified_headers(&headers),
    };
    FireNowDispatchAttempt::Response {
        status,
        dispatch_kind,
        headers,
        observations,
        error_detail: None,
        verified_observations: false,
    }
}

fn execution_result_from_fire_now_attempt(
    attempt: &FireNowDispatchAttempt,
) -> WarmupAttemptResult<'_> {
    match attempt {
        FireNowDispatchAttempt::Response {
            status,
            observations,
            error_detail,
            ..
        } => WarmupAttemptResult::Response {
            status: *status,
            observations,
            error_detail: error_detail.as_deref(),
        },
        FireNowDispatchAttempt::TransientFailure {
            reason,
            status,
            error_detail,
            ..
        } => WarmupAttemptResult::TransientFailure {
            reason: *reason,
            http_status: Some(*status),
            error_detail: Some(error_detail.as_str()),
        },
        FireNowDispatchAttempt::PermanentFailure {
            reason,
            status,
            error_detail,
            ..
        } => WarmupAttemptResult::PermanentFailure {
            reason: *reason,
            http_status: Some(*status),
            error_detail: Some(error_detail.as_str()),
        },
    }
}

fn fire_now_attempt_status(attempt: &FireNowDispatchAttempt) -> StatusCode {
    match attempt {
        FireNowDispatchAttempt::Response { status, .. }
        | FireNowDispatchAttempt::TransientFailure { status, .. }
        | FireNowDispatchAttempt::PermanentFailure { status, .. } => *status,
    }
}

fn fire_now_attempt_dispatch_kind(attempt: &FireNowDispatchAttempt) -> WarmupDispatchKind {
    match attempt {
        FireNowDispatchAttempt::Response { dispatch_kind, .. }
        | FireNowDispatchAttempt::TransientFailure { dispatch_kind, .. }
        | FireNowDispatchAttempt::PermanentFailure { dispatch_kind, .. } => *dispatch_kind,
    }
}

async fn record_fire_now_skip(
    state: &AdminState,
    storage: &dyn Storage,
    upstream: &UpstreamRecord,
    lane: WarmupLane,
    now_unix_secs: i64,
    reason: WarmupSkipReason,
    error_detail: Option<&str>,
) -> Result<WarmupAttemptOutcome, UpstreamError> {
    record_warmup_attempt(
        state,
        WarmupAttemptInput {
            storage,
            upstream,
            lane,
            scheduled_for_unix_secs: now_unix_secs,
            lease_holder: None,
            expected_cycle_key: None,
            attempted_at_unix_secs: now_unix_secs,
            completed_at_unix_secs: Some(now_unix_secs),
            dispatch_kind: WarmupDispatchKind::NotDispatched,
            result: WarmupAttemptResult::Skipped {
                reason,
                cycle_key: None,
                error_detail,
            },
        },
    )
    .await
    .map(|record| record.outcome)
}

#[allow(clippy::too_many_arguments)]
async fn record_fire_now_failure(
    state: &AdminState,
    storage: &dyn Storage,
    upstream: &UpstreamRecord,
    lane: WarmupLane,
    now_unix_secs: i64,
    candidate_cycle_key: i64,
    holder: Option<&str>,
    reason: WarmupPermanentFailureReason,
    dispatch_kind: WarmupDispatchKind,
    status: Option<StatusCode>,
    error_detail: Option<&str>,
) -> Result<WarmupAttemptOutcome, UpstreamError> {
    record_warmup_attempt(
        state,
        WarmupAttemptInput {
            storage,
            upstream,
            lane,
            scheduled_for_unix_secs: now_unix_secs,
            lease_holder: holder,
            expected_cycle_key: Some(candidate_cycle_key),
            attempted_at_unix_secs: now_unix_secs,
            completed_at_unix_secs: Some(now_unix_secs),
            dispatch_kind,
            result: WarmupAttemptResult::PermanentFailure {
                reason,
                http_status: status,
                error_detail,
            },
        },
    )
    .await
    .map(|record| record.outcome)
}

async fn record_warmup_attempt(
    state: &AdminState,
    input: WarmupAttemptInput<'_>,
) -> Result<crate::ports::WarmupAttemptOutcomeSnapshot, UpstreamError> {
    let warmup_port = state
        .lifecycle
        .as_ref()
        .and_then(|ports| ports.warmup.as_deref())
        .ok_or(UpstreamError::WarmupUnavailable)?;

    Ok(warmup_port.record_attempt(input).await)
}

pub(super) fn upstream_base_url(upstream: &UpstreamRecord) -> Result<Url, UpstreamError> {
    if let Some(base_url) = upstream.base_url.as_ref() {
        return Ok(base_url.clone());
    }
    let descriptor = cc_lb_providers::builtin_provider_registry()
        .auth_kind_for_upstream_kind(upstream.kind)
        .ok_or_else(|| invalid_warmup_state("unknown upstream kind"))?;
    if descriptor.requires_vertex_config
        && let Some(config) = upstream.vertex.as_ref()
    {
        return Url::parse(&cc_lb_domain::vertex_origin(&config.target))
            .map_err(|error| invalid_warmup_state(&error.to_string()));
    }
    descriptor
        .control_base_url_parsed()
        .map_err(|error| invalid_warmup_state(&format!("invalid default warmup URL: {error}")))
}

/// The configured `base_url` override for preflight requests, or the provider default host.
pub(super) fn effective_base_url(
    base_url: Option<&Url>,
    kind: UpstreamKind,
) -> Result<Url, UpstreamError> {
    if let Some(base_url) = base_url {
        return Ok(base_url.clone());
    }
    let descriptor = cc_lb_providers::builtin_provider_registry()
        .auth_kind_for_upstream_kind(kind)
        .ok_or_else(|| invalid_warmup_state("unknown upstream kind"))?;
    descriptor
        .preflight_base_url_parsed()
        .map_err(|error| invalid_warmup_state(&format!("invalid default preflight URL: {error}")))
}

fn invalid_warmup_state(message: &str) -> UpstreamError {
    UpstreamError::Storage(StorageError::Fatal {
        message: message.to_owned(),
    })
}

async fn update_upstream(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Extension(identity): Extension<AdminIdentity>,
    Json(body): Json<UpstreamUpdateBody>,
) -> Result<Response, UpstreamError> {
    body.forbidden.reject()?;
    body.unknown.reject()?;
    let current = upstream_for_write(&state, &id, &headers).await?;
    let is_openai_wif = current.kind == UpstreamKind::OpenaiApiKey
        && current.credential_mode == cc_lb_domain::CredentialMode::Wif;
    if body.clear_project_id {
        if body.project_id.is_some() {
            return Err(UpstreamError::BadRequest {
                error: "conflicting_project_id",
                detail: "provide either project_id or clear_project_id, not both".to_owned(),
            });
        }
        if !is_openai_wif {
            return Err(UpstreamError::InvalidInput {
                field: "project_id".to_owned(),
                reason: "clear_project_id applies only to openai_api_key upstreams in WIF mode"
                    .to_owned(),
            });
        }
    }
    validate_workspace_fields(
        current.kind,
        body.workspace_id.as_deref(),
        body.clear_workspace_id,
    )?;
    let vertex = if let Some(config) = current.vertex.as_ref() {
        let current_express = matches!(config.target, VertexTarget::Express);
        if body
            .express
            .is_some_and(|express| express != current_express)
        {
            return Err(UpstreamError::InvalidInput {
                field: "express".to_owned(),
                reason: "express is immutable".to_owned(),
            });
        }
        let (project_id, location) = match &config.target {
            VertexTarget::Express => (None, None),
            VertexTarget::Regional {
                project_id,
                location,
            } => (Some(project_id.as_ref()), Some(location.as_ref())),
        };
        Some(vertex_config(
            current.kind,
            body.project_id.as_deref().or(project_id),
            body.location.as_deref().or(location),
            Some(current_express),
            body.api_version.or(Some(config.api_version)),
            body.fallback_locations
                .clone()
                .unwrap_or_else(|| config.fallback_locations.clone()),
        )?)
    } else {
        validate_vertex_fields(
            current.kind,
            body.project_id.as_deref(),
            body.location.as_deref(),
            body.express,
            body.api_version,
            body.fallback_locations.clone(),
        )?
    };
    reject_fallbacks_with_custom_base_url(vertex.as_ref(), current.base_url.as_ref())?;
    let supports_warmup = !WarmupLane::lanes_for_kind(current.kind).is_empty();
    if !supports_warmup
        && (body.warmup_enabled == Some(true) || body.warmup_dialect_plugin.is_some())
    {
        return Err(UpstreamError::BadRequest {
            error: "warmup_unsupported_kind",
            detail: warmup_unsupported_detail(current.kind),
        });
    }
    if body.warmup_enabled == Some(true) && current.oauth_credentials.is_none() {
        return Err(UpstreamError::BadRequest {
            error: "warmup_requires_oauth_credentials",
            detail: "complete OAuth before enabling warmup".to_owned(),
        });
    }
    let storage = storage(&state)?;
    validate_warmup_plugin(storage, current.kind, body.warmup_dialect_plugin.as_ref()).await?;

    let mut vertex_check = None;
    let mut oauth_tokens = None;
    let mut oauth_refresh_times = None;
    let api_key = match current.kind {
        UpstreamKind::VertexApiKey | UpstreamKind::VertexCredential => {
            if !body.skip_preflight
                && (body.project_id.is_some()
                    || body.location.is_some()
                    || body.api_version.is_some())
                && let Some(config) = vertex.as_ref()
            {
                vertex_check =
                    check_stored_vertex(&state, &current, config, current.base_url.as_ref())
                        .await?;
            }
            PreparedApiKeyUpdate::default()
        }
        UpstreamKind::AnthropicApiKey
        | UpstreamKind::OpenaiApiKey
        | UpstreamKind::GeminiApiKey
        | UpstreamKind::XaiApiKey
        | UpstreamKind::MuseApiKey => {
            if current.credential_mode == cc_lb_domain::CredentialMode::Wif {
                if body.project_id.is_some() && current.kind != UpstreamKind::OpenaiApiKey {
                    return Err(UpstreamError::BadRequest {
                        error: "unexpected_project_id",
                        detail: format!(
                            "{} in WIF mode does not accept project_id",
                            current.kind.as_str()
                        ),
                    });
                }
                let workspace_id = if body.clear_workspace_id {
                    Some(None)
                } else {
                    body.workspace_id.clone().map(Some)
                };
                PreparedApiKeyUpdate {
                    workspace_id,
                    ..PreparedApiKeyUpdate::default()
                }
            } else if body.workspace_id.is_some()
                || body.clear_workspace_id
                || body.project_id.is_some()
            {
                let existing_details = storage.get_api_key_details(current.id).await?;
                prepare_api_key_update(
                    &state,
                    &current,
                    ApiKeyUpdateRequest {
                        api_key_value: None,
                        workspace_id: body.workspace_id.as_deref(),
                        clear_workspace_id: body.clear_workspace_id,
                        project_id: body.project_id.as_deref(),
                        existing_details: existing_details.as_ref(),
                        base_url: current.base_url.as_ref(),
                        skip_preflight: body.skip_preflight,
                    },
                )
                .await?
            } else {
                PreparedApiKeyUpdate::default()
            }
        }
        _ => {
            if let Some(project_id) = body.project_id.as_deref() {
                if current.kind != UpstreamKind::GeminiOauth {
                    return Err(UpstreamError::BadRequest {
                        error: "unexpected_project_id",
                        detail: format!("{} does not accept project_id", current.kind.as_str()),
                    });
                }
                let project_id = project_id.trim();
                if project_id.is_empty() {
                    return Err(UpstreamError::BadRequest {
                        error: "missing_project_id",
                        detail: "Gemini OAuth project_id must be non-empty".to_owned(),
                    });
                }
                let mut bundle = decrypt_oauth_bundle(&state, &current)?;
                if bundle.project_id.as_deref() != Some(project_id) {
                    bundle.project_id = Some(project_id.to_owned());
                    oauth_refresh_times = Some(OAuthRefreshTimes::of(&bundle));
                    oauth_tokens = Some(encrypt_oauth_tokens(&state, current.id, &bundle)?);
                }
            }
            PreparedApiKeyUpdate::default()
        }
    };

    let fields_changed = changed_fields(&body);
    let openai_org_id_update = if body.clear_openai_org_id && body.openai_org_id.is_some() {
        return Err(UpstreamError::BadRequest {
            error: "conflicting_openai_org_id",
            detail: "provide either openai_org_id or clear_openai_org_id, not both".to_owned(),
        });
    } else if body.clear_openai_org_id {
        if current.kind != UpstreamKind::OpenaiApiKey {
            return Err(UpstreamError::InvalidInput {
                field: "openai_org_id".to_owned(),
                reason: "openai_org_id applies only to openai_api_key upstreams".to_owned(),
            });
        }
        Some(None)
    } else if let Some(raw) = body.openai_org_id.as_deref().map(str::trim) {
        if current.kind != UpstreamKind::OpenaiApiKey {
            return Err(UpstreamError::InvalidInput {
                field: "openai_org_id".to_owned(),
                reason: "openai_org_id applies only to openai_api_key upstreams".to_owned(),
            });
        }
        super::api_key::reporting::validate_openai_org_id(raw)?;
        Some(Some(raw.to_owned()))
    } else {
        None
    };
    let openai_wif_project_update = if body.clear_project_id {
        Some(None)
    } else if is_openai_wif && body.project_id.is_some() {
        configured_project_id(current.kind, body.project_id.as_deref())?.map(Some)
    } else {
        None
    };
    let openai_reporting_scope =
        if openai_org_id_update.is_some() || openai_wif_project_update.is_some() {
            Some(cc_lb_storage_api::OpenAiReportingScopeUpdate {
                openai_org_id: openai_org_id_update,
                project_id: openai_wif_project_update,
            })
        } else {
            None
        };
    write_upstream(
        state,
        identity,
        current,
        UpstreamUpdate {
            name: body.name,
            enabled: body.enabled,
            oauth_tokens,
            warmup_enabled: body.warmup_enabled,
            warmup_dialect_plugin: body.warmup_dialect_plugin,
            workspace_id: api_key.workspace_id,
            openai_reporting_scope,
            vertex: vertex.map(Some),
            api_key_access: vertex_check.map(|check| check.access),
            reset_api_key_poll_state: api_key.reset_poll_state,
            ..UpstreamUpdate::default()
        },
        fields_changed,
        api_key.check,
        ("", oauth_refresh_times),
    )
    .await
}

async fn put_upstream_destination(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Extension(identity): Extension<AdminIdentity>,
    body: Result<Json<PutDestinationBody>, JsonRejection>,
) -> Response {
    let result = match body {
        Ok(Json(body)) => update_upstream_destination(state, &id, &headers, identity, body).await,
        Err(rejection) => return json_body_error(rejection, "invalid_destination_request"),
    };
    no_store(result.into_response())
}

async fn update_upstream_destination(
    state: AdminState,
    id: &str,
    headers: &HeaderMap,
    identity: AdminIdentity,
    body: PutDestinationBody,
) -> Result<Response, UpstreamError> {
    let current = upstream_for_write(&state, id, headers).await?;
    let base_url = destination_update(current.kind, body.base_url.as_deref(), body.clear_base_url)?
        .ok_or_else(|| UpstreamError::InvalidInput {
            field: "base_url".to_owned(),
            reason: "provide base_url or clear_base_url: true".to_owned(),
        })?;
    reject_fallbacks_with_custom_base_url(current.vertex.as_ref(), base_url.as_ref())?;
    let mut reset_api_key_poll_state = false;
    let check = if base_url == current.base_url {
        None
    } else if current.credential_mode == cc_lb_domain::CredentialMode::Wif {
        super::wif::validate_wif_base_url_for_state(&state, current.kind, base_url.as_ref())?;
        reset_api_key_poll_state = true;
        None
    } else {
        match current.kind {
            UpstreamKind::VertexApiKey | UpstreamKind::VertexCredential => {
                let config = vertex_config_for_write(&current)?;
                let check =
                    check_stored_vertex(&state, &current, config, base_url.as_ref()).await?;
                reset_api_key_poll_state = check.is_some();
                check
            }
            UpstreamKind::AnthropicApiKey
            | UpstreamKind::OpenaiApiKey
            | UpstreamKind::GeminiApiKey
            | UpstreamKind::XaiApiKey
            | UpstreamKind::MuseApiKey => {
                let existing_details = storage(&state)?.get_api_key_details(current.id).await?;
                let prepared = prepare_api_key_update(
                    &state,
                    &current,
                    ApiKeyUpdateRequest {
                        api_key_value: None,
                        workspace_id: None,
                        clear_workspace_id: false,
                        project_id: None,
                        existing_details: existing_details.as_ref(),
                        base_url: base_url.as_ref(),
                        skip_preflight: false,
                    },
                )
                .await?;
                reset_api_key_poll_state = prepared.reset_poll_state;
                prepared.check
            }
            UpstreamKind::AnthropicOauth
            | UpstreamKind::OpenaiOauth
            | UpstreamKind::GeminiOauth
            | UpstreamKind::XaiOauth
            | UpstreamKind::MuseOauth => {
                if current.oauth_credentials.is_some() {
                    let bundle = decrypt_oauth_bundle(&state, &current)?;
                    probe_oauth_destination(&state, current.kind, base_url.as_ref(), &bundle)
                        .await?;
                }
                None
            }
        }
    };
    write_upstream(
        state,
        identity,
        current,
        UpstreamUpdate {
            base_url: Some(base_url),
            reset_api_key_poll_state,
            ..UpstreamUpdate::default()
        },
        Vec::new(),
        check,
        ("/destination", None),
    )
    .await
}

fn vertex_config_for_write(
    current: &UpstreamRecord,
) -> Result<&VertexUpstreamConfig, UpstreamError> {
    current
        .vertex
        .as_ref()
        .ok_or_else(|| UpstreamError::BadRequest {
            error: "invalid_vertex_config",
            detail: "Vertex upstream is missing its configuration".to_owned(),
        })
}

async fn check_stored_vertex(
    state: &AdminState,
    current: &UpstreamRecord,
    config: &VertexUpstreamConfig,
    base_url: Option<&Url>,
) -> Result<Option<KeyCheck>, UpstreamError> {
    if current.credential_mode == cc_lb_domain::CredentialMode::Wif {
        let wif_config = current
            .wif_config
            .as_ref()
            .ok_or_else(|| UpstreamError::Internal {
                detail: "vertex WIF upstream missing wif_config".to_owned(),
            })?;
        let minted = super::wif::mint_wif_for_preflight(
            state,
            UpstreamKind::VertexCredential,
            wif_config,
            None,
        )
        .await?;
        let outcome = super::api_key::preflight::vertex_api_key_preflight_bearer(
            state,
            config,
            base_url,
            minted.secret.as_str(),
            minted.quota_project.as_deref(),
        )
        .await;
        require_vertex_probe_ok(outcome)?;
        return Ok(None);
    }
    let Some(ciphertext) = current.api_key_ciphertext.as_deref() else {
        return Ok(None);
    };
    let check = if current.kind == UpstreamKind::VertexApiKey {
        let bytes = state
            .aead
            .decrypt(ciphertext, current.id.as_bytes())
            .map_err(|_| UpstreamError::ApiKeyCredentialDecrypt)?;
        let key = String::from_utf8(bytes).map_err(|_| UpstreamError::ApiKeyCredentialDecrypt)?;
        check_vertex_api_key(state, config, base_url, &normalize_key_input(Some(&key))?).await?
    } else {
        let bytes = state
            .aead
            .decrypt(ciphertext, &vertex_credential_aad(&current.id.to_string()))
            .map_err(|_| UpstreamError::ApiKeyCredentialDecrypt)?;
        let credential =
            parse_credential(&bytes).map_err(|_| UpstreamError::ApiKeyCredentialDecrypt)?;
        require_vertex_probe_ok(
            vertex_credential_preflight(state, config, base_url, &credential).await?,
        )?
    };
    Ok(Some(check))
}

async fn put_upstream_api_key(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Extension(identity): Extension<AdminIdentity>,
    Json(body): Json<PutApiKeyBody>,
) -> Response {
    let result = install_upstream_api_key(state, &id, &headers, identity, body).await;
    no_store(result.into_response())
}

async fn install_upstream_api_key(
    state: AdminState,
    id: &str,
    headers: &HeaderMap,
    identity: AdminIdentity,
    body: PutApiKeyBody,
) -> Result<Response, UpstreamError> {
    let current = upstream_for_write(&state, id, headers).await?;
    let base_url = destination_update(current.kind, body.base_url.as_deref(), body.clear_base_url)?;
    let target = base_url.as_ref().unwrap_or(&current.base_url).as_ref();
    reject_fallbacks_with_custom_base_url(current.vertex.as_ref(), target)?;
    validate_workspace_fields(
        current.kind,
        body.workspace_id.as_deref(),
        body.clear_workspace_id,
    )?;
    let api_key = match current.kind {
        UpstreamKind::VertexApiKey => {
            let config = vertex_config_for_write(&current)?;
            if body.api_key_value.trim_start().starts_with(['{', '[']) {
                return Err(UpstreamError::InvalidInput {
                    field: "api_key_value".to_owned(),
                    reason: "Vertex API-key value must not be credential JSON".to_owned(),
                });
            }
            let key = normalize_key_input(Some(&body.api_key_value))?;
            gate_key(&key)?;
            let check = if body.skip_preflight {
                let project_id = match &config.target {
                    VertexTarget::Express => None,
                    VertexTarget::Regional { project_id, .. } => Some(project_id.as_ref()),
                };
                KeyCheck::unverified(
                    Some(&key),
                    None,
                    current.kind,
                    project_id,
                    cc_lb_clock::unix_secs(state.clock.now()),
                )
            } else {
                check_vertex_api_key(&state, config, target, &key).await?
            };
            PreparedApiKeyUpdate {
                new_key: Some(key),
                check: Some(check),
                reset_poll_state: true,
                ..PreparedApiKeyUpdate::default()
            }
        }
        UpstreamKind::AnthropicApiKey
        | UpstreamKind::OpenaiApiKey
        | UpstreamKind::GeminiApiKey
        | UpstreamKind::XaiApiKey
        | UpstreamKind::MuseApiKey => {
            let existing_details = if current.credential_mode == cc_lb_domain::CredentialMode::Wif {
                None
            } else {
                storage(&state)?.get_api_key_details(current.id).await?
            };
            prepare_api_key_update(
                &state,
                &current,
                ApiKeyUpdateRequest {
                    api_key_value: Some(&body.api_key_value),
                    workspace_id: body.workspace_id.as_deref(),
                    clear_workspace_id: body.clear_workspace_id,
                    project_id: None,
                    existing_details: existing_details.as_ref(),
                    base_url: target,
                    skip_preflight: body.skip_preflight,
                },
            )
            .await?
        }
        _ => return Err(UpstreamError::NotApiKeyUpstream),
    };
    let api_key_ciphertext = api_key
        .new_key
        .as_ref()
        .map(|key| encrypt_plaintext_value(&state, key.as_str(), current.id.as_bytes()))
        .transpose()?;
    let mut fields_changed = vec!["api_key_ciphertext"];
    if current.credential_mode == cc_lb_domain::CredentialMode::Wif {
        fields_changed.extend(["credential_mode", "wif_config"]);
    }
    write_upstream(
        state,
        identity,
        current,
        UpstreamUpdate {
            base_url,
            api_key_ciphertext,
            workspace_id: api_key.workspace_id,
            reset_api_key_poll_state: api_key.reset_poll_state,
            same_account: api_key.same_account,
            ..UpstreamUpdate::default()
        },
        fields_changed,
        api_key.check,
        ("/api-key", None),
    )
    .await
}

async fn put_upstream_google_credential(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Extension(identity): Extension<AdminIdentity>,
    body: Result<Json<PutGoogleCredentialBody>, JsonRejection>,
) -> Response {
    let result = match body {
        Ok(Json(body)) => {
            install_upstream_google_credential(state, &id, &headers, identity, body).await
        }
        Err(rejection) => {
            return credential_body_error(rejection, "invalid_google_credential_request");
        }
    };
    no_store(result.into_response())
}

async fn install_upstream_google_credential(
    state: AdminState,
    id: &str,
    headers: &HeaderMap,
    identity: AdminIdentity,
    body: PutGoogleCredentialBody,
) -> Result<Response, UpstreamError> {
    let current = upstream_for_write(&state, id, headers).await?;
    if current.kind != UpstreamKind::VertexCredential {
        return Err(UpstreamError::BadRequest {
            error: "not_vertex_credential_upstream",
            detail: "Only Vertex credential upstreams accept Google credentials".to_owned(),
        });
    }
    let credential = parse_credential(body.google_credential.as_bytes()).map_err(|error| {
        UpstreamError::InvalidInput {
            field: "google_credential".to_owned(),
            reason: error.code().to_owned(),
        }
    })?;
    if credential.credential_type() != body.vertex_credential_type {
        return Err(UpstreamError::InvalidInput {
            field: "vertex_credential_type".to_owned(),
            reason: "Must match the supplied Google credential type".to_owned(),
        });
    }
    let base_url = destination_update(current.kind, body.base_url.as_deref(), body.clear_base_url)?;
    let target = base_url.as_ref().unwrap_or(&current.base_url).as_ref();
    let config = vertex_config_for_write(&current)?;
    reject_fallbacks_with_custom_base_url(Some(config), target)?;
    let check = if body.skip_preflight {
        let project_id = match &config.target {
            VertexTarget::Regional { project_id, .. } => Some(project_id.as_ref()),
            VertexTarget::Express => None,
        };
        KeyCheck::unverified(
            None,
            None,
            current.kind,
            project_id,
            cc_lb_clock::unix_secs(state.clock.now()),
        )
    } else {
        require_vertex_probe_ok(
            vertex_credential_preflight(&state, config, target, &credential).await?,
        )?
    };
    let bytes = serde_json::to_vec(&credential).map_err(|_| UpstreamError::BadRequest {
        error: "credential_parse_failed",
        detail: "invalid Google credential".to_owned(),
    })?;
    let ciphertext = state
        .aead
        .encrypt(&bytes, &vertex_credential_aad(&current.id.to_string()))
        .map_err(|error| UpstreamError::BadRequest {
            error: "credential_encryption_failed",
            detail: error.to_string(),
        })?;
    let mut fields_changed = vec!["google_credential"];
    if current.vertex_credential_type != Some(body.vertex_credential_type) {
        fields_changed.push("vertex_credential_type");
    }
    if current.credential_mode == cc_lb_domain::CredentialMode::Wif {
        fields_changed.extend(["credential_mode", "wif_config"]);
    }
    write_upstream(
        state,
        identity,
        current,
        UpstreamUpdate {
            base_url,
            api_key_ciphertext: Some(ciphertext),
            vertex_credential_type: Some(Some(body.vertex_credential_type)),
            vertex_quota_project_id: Some(credential.quota_project_id().map(str::to_owned)),
            reset_api_key_poll_state: true,
            ..UpstreamUpdate::default()
        },
        fields_changed,
        Some(check),
        ("/google-credential", None),
    )
    .await
}

async fn put_upstream_oauth_credential(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Extension(identity): Extension<AdminIdentity>,
    body: Result<Json<PutOAuthCredentialBody>, JsonRejection>,
) -> Response {
    let result = match body {
        Ok(Json(body)) => {
            install_upstream_oauth_credential(state, &id, &headers, identity, body).await
        }
        Err(rejection) => {
            return credential_body_error(rejection, "invalid_oauth_credential_request");
        }
    };
    no_store(result.into_response())
}

fn safe_json_rejection_detail(rejection: &JsonRejection) -> &'static str {
    match rejection {
        JsonRejection::JsonDataError(_) => "Request body does not match the expected JSON schema",
        JsonRejection::JsonSyntaxError(_) => "Malformed JSON request body",
        JsonRejection::MissingJsonContentType(_) => "Expected Content-Type: application/json",
        JsonRejection::BytesRejection(_) => "Failed to read request body",
        _ => "Invalid JSON request body",
    }
}

/// JSON rejection response for secret-bearing credential endpoints. Never emits
/// `rejection.body_text()` so malformed scalar values cannot echo credentials.
pub(super) fn credential_body_error(rejection: JsonRejection, error: &'static str) -> Response {
    let status = match rejection.status() {
        StatusCode::UNPROCESSABLE_ENTITY => StatusCode::BAD_REQUEST,
        other => other,
    };
    let detail = safe_json_rejection_detail(&rejection);
    no_store((status, Json(json!({"error": error, "detail": detail}))).into_response())
}

/// JSON rejection response for non-secret admin endpoints, surfacing Axum's diagnostic detail.
pub(super) fn json_body_error(rejection: JsonRejection, error: &'static str) -> Response {
    let status = match rejection.status() {
        StatusCode::UNPROCESSABLE_ENTITY => StatusCode::BAD_REQUEST,
        other => other,
    };
    let detail = rejection.body_text();
    no_store((status, Json(json!({"error": error, "detail": detail}))).into_response())
}

async fn install_upstream_oauth_credential(
    state: AdminState,
    id: &str,
    headers: &HeaderMap,
    identity: AdminIdentity,
    body: PutOAuthCredentialBody,
) -> Result<Response, UpstreamError> {
    let current = upstream_for_write(&state, id, headers).await?;
    let base_url = destination_update(current.kind, body.base_url.as_deref(), body.clear_base_url)?;
    // The parser's message could quote a credential.
    let invalid_tokens = |_: serde_json::Error| UpstreamError::BadRequest {
        error: "invalid_oauth_credential_request",
        detail: "Request body does not match the expected JSON schema".to_owned(),
    };
    if current.kind == UpstreamKind::MuseOauth {
        let oauth_tokens = serde_json::from_str(body.oauth_tokens.get()).map_err(invalid_tokens)?;
        return install_muse_credential(
            state,
            identity,
            current,
            oauth_tokens,
            body.project_id.is_some(),
            base_url,
        )
        .await;
    }
    let mut bundle = ImportedOAuthBundle::deserialize(&mut serde_json::Deserializer::from_str(
        body.oauth_tokens.get(),
    ))
    .map_err(invalid_tokens)?;
    prepare_imported_oauth_bundle(
        current.kind,
        &mut bundle,
        body.project_id.as_deref(),
        cc_lb_clock::unix_secs(state.clock.now()),
    )?;
    if let Some(target) = base_url.as_ref() {
        probe_oauth_destination(&state, current.kind, target.as_ref(), &bundle).await?;
    }
    let oauth_refresh_times = OAuthRefreshTimes::of(&bundle);
    let oauth_tokens = encrypt_oauth_tokens(&state, current.id, &bundle)?;
    drop(bundle);
    let mut fields_changed = vec!["oauth_tokens"];
    if current.kind == UpstreamKind::GeminiOauth {
        fields_changed.push("project_id");
    }
    write_upstream(
        state,
        identity,
        current,
        UpstreamUpdate {
            base_url,
            oauth_tokens: Some(oauth_tokens),
            ..UpstreamUpdate::default()
        },
        fields_changed,
        None,
        ("/oauth-credential", Some(oauth_refresh_times)),
    )
    .await
}

/// Imports a Muse Code login. The key exchange proves the token and names the
/// account; the OAuth token itself never goes to an inference destination.
async fn install_muse_credential(
    state: AdminState,
    identity: AdminIdentity,
    current: UpstreamRecord,
    oauth_tokens: serde_json::Value,
    has_project_id: bool,
    base_url: Option<Option<Url>>,
) -> Result<Response, UpstreamError> {
    if has_project_id {
        return Err(UpstreamError::BadRequest {
            error: "unexpected_project_id",
            detail: "Muse OAuth does not accept project_id".to_owned(),
        });
    }
    let destination = base_url
        .as_ref()
        .map_or(current.base_url.as_ref(), Option::as_ref);
    let import =
        match super::oauth::prepare_muse_import(&state, &current, destination, &oauth_tokens).await
        {
            Ok(import) => import,
            Err(response) => return Ok(response),
        };
    drop(oauth_tokens);
    if let Some(target) = base_url.as_ref() {
        probe_oauth_destination(&state, current.kind, target.as_ref(), &import.bundle).await?;
    }
    let tokens = encrypt_oauth_tokens(&state, current.id, &import.bundle)?;
    let refresh_times = OAuthRefreshTimes::of(&import.bundle);
    // `prepare_muse_import` rejects any other account than the stored one.
    let same_account = current.oauth_credentials.is_some();
    let (updated, response) = write_upstream_record(
        state.clone(),
        identity,
        current,
        UpstreamUpdate {
            base_url,
            oauth_tokens: Some(tokens),
            same_account,
            ..UpstreamUpdate::default()
        },
        vec!["oauth_tokens"],
        None,
        ("/oauth-credential", Some(refresh_times)),
    )
    .await?;
    // A newer login may already own the upstream. Only the record this import
    // committed may fence the readings of its exchange.
    super::oauth::publish_muse_import(&state, &updated, &import).await;
    Ok(response)
}

/// Check the proposed request destination with a read-only catalog call. The
/// probe client does not follow redirects, refresh the token, or write status.
async fn probe_oauth_destination(
    state: &AdminState,
    kind: UpstreamKind,
    base_url: Option<&Url>,
    bundle: &OAuthTokenBundle,
) -> Result<(), UpstreamError> {
    if bundle.expires_at_unix_secs <= cc_lb_clock::unix_secs(state.clock.now()) {
        return Err(UpstreamError::StaleOAuthCredential);
    }
    let (method, mut url, body) = if kind == UpstreamKind::GeminiOauth {
        let (profile, default) = match bundle.oauth_profile {
            cc_lb_aead::GeminiOAuthProfile::GeminiCli => (
                GeminiOAuthProfile::GeminiCli,
                state
                    .config
                    .oauth
                    .gemini
                    .as_ref()
                    .map(|config| &config.code_assist_url),
            ),
            cc_lb_aead::GeminiOAuthProfile::Antigravity => (
                GeminiOAuthProfile::Antigravity,
                state
                    .config
                    .oauth
                    .antigravity
                    .as_ref()
                    .map(|config| &config.code_assist_url),
            ),
        };
        let target = resolve_gemini_oauth_target(
            profile,
            base_url,
            None,
            default,
            GeminiOAuthOperation::FetchAvailableModels,
        )
        .map_err(|_| invalid_warmup_state("invalid Gemini OAuth catalog URL"))?;
        (
            Method::POST,
            target.into_endpoint(),
            bytes::Bytes::from(json!({"project": bundle.project_id}).to_string()),
        )
    } else {
        let mut url = match base_url {
            Some(url) => url.clone(),
            None => cc_lb_providers::builtin_provider_registry()
                .auth_kind_for_upstream_kind(kind)
                .ok_or(UpstreamError::NotOauthUpstream)?
                .default_base_url_parsed()
                .map_err(|_| invalid_warmup_state("invalid default OAuth destination"))?,
        };
        match kind {
            UpstreamKind::OpenaiOauth => {
                let path = format!("{}/models", url.path().trim_end_matches('/'));
                url.set_path(&path);
            }
            UpstreamKind::AnthropicOauth | UpstreamKind::XaiOauth => url.set_path("/v1/models"),
            // Only the exchanged key may leave for an inference destination.
            UpstreamKind::MuseOauth if bundle.muse.is_some() => url.set_path("/v1/models"),
            _ => return Err(UpstreamError::NotOauthUpstream),
        }
        url.set_query(None);
        (Method::GET, url, bytes::Bytes::new())
    };
    url.set_fragment(None);
    let mut request = axum::http::Request::builder()
        .method(method)
        .header(
            header::AUTHORIZATION,
            format!("Bearer {}", bundle.inference_secret()),
        )
        .header(header::ACCEPT, "application/json");
    match kind {
        UpstreamKind::AnthropicOauth => {
            request = request
                .header("anthropic-version", "2023-06-01")
                .header("anthropic-beta", "oauth-2025-04-20");
        }
        UpstreamKind::OpenaiOauth => {
            if !url.query_pairs().any(|(key, _)| key == "client_version") {
                url.query_pairs_mut()
                    .append_pair("client_version", "0.180.0");
            }
            if let Some(account_id) = bundle.account_id.as_deref() {
                request = request.header("chatgpt-account-id", account_id);
            }
        }
        UpstreamKind::GeminiOauth => {
            request = request.header(header::CONTENT_TYPE, "application/json");
            if bundle.oauth_profile == cc_lb_aead::GeminiOAuthProfile::Antigravity {
                request = request.header(
                    header::USER_AGENT,
                    state
                        .config
                        .oauth
                        .antigravity
                        .as_ref()
                        .map(|config| config.user_agent.as_str())
                        .unwrap_or(cc_lb_oauth_protocol::ANTIGRAVITY_OAUTH_USER_AGENT),
                );
            }
        }
        UpstreamKind::XaiOauth => {
            request = request.header("x-grok-client-version", XAI_GROK_CLIENT_VERSION);
        }
        UpstreamKind::MuseOauth => {}
        _ => return Err(UpstreamError::NotOauthUpstream),
    }
    let request = request
        .uri(url.as_str())
        .body(Full::new(body))
        .map_err(|_| UpstreamError::BadRequest {
            error: "invalid_oauth_probe",
            detail:
                "The destination or OAuth credential cannot be used to build a provider request"
                    .to_owned(),
        })?;
    let response = tokio::time::timeout(
        state.anthropic_org_api.limits().per_probe,
        state.anthropic_org_api.http().request(request),
    )
    .await
    .map_err(|_| UpstreamError::ProviderTimeout)?
    .map_err(|_| UpstreamError::ProviderUnreachable {
        detail: "Could not contact the credential destination".to_owned(),
    })?;
    if !response.status().is_success() {
        return Err(UpstreamError::ProviderError {
            status: response.status().as_u16(),
        });
    }
    Ok(())
}

fn prepare_imported_oauth_bundle(
    kind: UpstreamKind,
    bundle: &mut OAuthTokenBundle,
    project_id: Option<&str>,
    now: u64,
) -> Result<(), UpstreamError> {
    if !matches!(
        kind,
        UpstreamKind::OpenaiOauth | UpstreamKind::GeminiOauth | UpstreamKind::XaiOauth
    ) {
        return Err(UpstreamError::BadRequest {
            error: "unexpected_oauth_tokens",
            detail: "OAuth token import is supported only for OpenAI, Gemini, and xAI OAuth"
                .to_owned(),
        });
    }
    if bundle.access_token.trim().is_empty() {
        return Err(UpstreamError::BadRequest {
            error: "invalid_oauth_tokens",
            detail: "access_token must be non-empty".to_owned(),
        });
    }
    if kind == UpstreamKind::XaiOauth && bundle.refresh_token.is_empty() {
        bundle.never_refresh = true;
    }
    if bundle.never_refresh {
        if !bundle.refresh_token.is_empty() || bundle.refresh_token_expires_at_unix_secs.is_some() {
            return Err(UpstreamError::BadRequest {
                error: "invalid_oauth_tokens",
                detail: "access-only OAuth imports must not include a refresh token or refresh-token expiry"
                    .to_owned(),
            });
        }
    } else {
        if bundle.refresh_token.trim().is_empty() {
            return Err(UpstreamError::BadRequest {
                error: "invalid_oauth_tokens",
                detail: "refresh_token must be non-empty".to_owned(),
            });
        }
        if bundle
            .refresh_token_expires_at_unix_secs
            .is_some_and(|deadline| deadline <= now)
        {
            return Err(UpstreamError::BadRequest {
                error: "refresh_token_expired",
                detail: "refresh_token_expires_at_unix_secs must be in the future".to_owned(),
            });
        }
    }

    if kind == UpstreamKind::GeminiOauth {
        let missing_project_id = || UpstreamError::BadRequest {
            error: "missing_project_id",
            detail: "Gemini OAuth requires a non-empty project_id".to_owned(),
        };
        let request = project_id.map(str::trim);
        let from_bundle = bundle.project_id.as_deref().map(str::trim);
        if request == Some("") || from_bundle == Some("") {
            return Err(missing_project_id());
        }
        if let (Some(request), Some(from_bundle)) = (request, from_bundle)
            && request != from_bundle
        {
            return Err(UpstreamError::BadRequest {
                error: "project_id_mismatch",
                detail: "request project_id does not match oauth_tokens.project_id".to_owned(),
            });
        }
        let project_id = request.or(from_bundle).ok_or_else(missing_project_id)?;
        if bundle.project_id.as_deref() != Some(project_id) {
            bundle.project_id = Some(project_id.to_owned());
        }
    } else {
        if project_id.is_some() || bundle.project_id.is_some() {
            let provider = if kind == UpstreamKind::OpenaiOauth {
                "OpenAI"
            } else {
                "xAI"
            };
            return Err(UpstreamError::BadRequest {
                error: "unexpected_project_id",
                detail: format!("{provider} OAuth does not accept project_id"),
            });
        }
        if bundle
            .account_id
            .as_deref()
            .is_none_or(|account_id| account_id.trim().is_empty())
        {
            bundle.account_id = if kind == UpstreamKind::OpenaiOauth {
                account_id_from_access_token(&bundle.access_token)
            } else {
                cc_lb_oauth_protocol::xai_identity_from_token(&bundle.access_token).account_id
            };
        }
    }
    Ok(())
}

fn encrypt_oauth_tokens(
    state: &AdminState,
    id: Uuid,
    bundle: &OAuthTokenBundle,
) -> Result<OAuthTokensCreate, UpstreamError> {
    let tokens =
        AeadEncryptedField::<OAuthTokenBundle>::encrypt(&state.aead, bundle, id.as_bytes())
            .map_err(|_| UpstreamError::CredentialDecrypt)?;
    Ok(OAuthTokensCreate {
        tokens,
        never_refresh: bundle.never_refresh,
    })
}

fn validate_workspace_fields(
    kind: UpstreamKind,
    workspace_id: Option<&str>,
    clear_workspace_id: bool,
) -> Result<(), UpstreamError> {
    if workspace_id.is_some() && clear_workspace_id {
        return Err(UpstreamError::InvalidInput {
            field: "workspace_id".to_owned(),
            reason: "provide either workspace_id or clear_workspace_id, not both".to_owned(),
        });
    }
    if workspace_id.is_none() && !clear_workspace_id {
        return Ok(());
    }
    match kind {
        UpstreamKind::AnthropicApiKey
        | UpstreamKind::OpenaiApiKey
        | UpstreamKind::GeminiApiKey
        | UpstreamKind::XaiApiKey => workspace_id.map_or(Ok(()), validate_workspace_input),
        UpstreamKind::MuseApiKey => Err(UpstreamError::InvalidInput {
            field: "workspace_id".to_owned(),
            reason: "workspace_id is not supported for Muse".to_owned(),
        }),
        UpstreamKind::VertexApiKey | UpstreamKind::VertexCredential => {
            Err(UpstreamError::InvalidInput {
                field: "workspace_id".to_owned(),
                reason: "workspace_id is not supported for Vertex".to_owned(),
            })
        }
        _ => Err(UpstreamError::NotApiKeyUpstream),
    }
}

async fn check_vertex_api_key(
    state: &AdminState,
    config: &VertexUpstreamConfig,
    base_url: Option<&Url>,
    key: &cc_lb_control::anthropic_api_key::NormalizedApiKey,
) -> Result<KeyCheck, UpstreamError> {
    require_vertex_probe_ok(vertex_api_key_preflight(state, config, base_url, key).await)
}

fn require_vertex_probe_ok(
    outcome: cc_lb_control::anthropic_api_key::PreflightOutcome,
) -> Result<KeyCheck, UpstreamError> {
    if outcome.wire.verdict != cc_lb_control::anthropic_api_key::PreflightVerdict::Ok {
        let code = vertex_preflight_failure_code(&outcome);
        return Err(UpstreamError::Remediation {
            status: cc_lb_control::anthropic_api_key::http_status(code)
                .unwrap_or(StatusCode::BAD_REQUEST),
            code,
            message: cc_lb_control::anthropic_api_key::operator_message(code).to_owned(),
        });
    }
    Ok(KeyCheck::from_outcome(outcome, None))
}

pub(super) async fn upstream_for_write(
    state: &AdminState,
    id: &str,
    headers: &HeaderMap,
) -> Result<UpstreamRecord, UpstreamError> {
    let expected_revision = parse_if_match(headers)?;
    let id = Uuid::parse_str(id).map_err(|_| UpstreamError::NotFound)?;
    let current = UpstreamStore::get_by_id(storage(state)?, id)
        .await?
        .filter(|upstream| upstream.deleted_at_unix_secs.is_none())
        .ok_or(UpstreamError::NotFound)?;
    if current.revision != expected_revision {
        return Err(UpstreamError::StaleRevision {
            current_revision: current.revision,
        });
    }
    Ok(current)
}

async fn write_upstream(
    state: AdminState,
    identity: AdminIdentity,
    current: UpstreamRecord,
    update: UpstreamUpdate,
    fields_changed: Vec<&'static str>,
    check: Option<KeyCheck>,
    route: (&'static str, Option<OAuthRefreshTimes>),
) -> Result<Response, UpstreamError> {
    write_upstream_record(
        state,
        identity,
        current,
        update,
        fields_changed,
        check,
        route,
    )
    .await
    .map(|(_, response)| response)
}

/// Like [`write_upstream`], and also returns the record this write committed.
async fn write_upstream_record(
    state: AdminState,
    identity: AdminIdentity,
    current: UpstreamRecord,
    mut update: UpstreamUpdate,
    mut fields_changed: Vec<&'static str>,
    check: Option<KeyCheck>,
    (route_suffix, oauth_refresh_times): (&'static str, Option<OAuthRefreshTimes>),
) -> Result<(UpstreamRecord, Response), UpstreamError> {
    let storage = storage_arc(&state)?;
    let (old_host, new_host) = update.base_url.as_ref().map_or((None, None), |url| {
        (
            current.base_url.as_ref().map(audit_host),
            url.as_ref().map(audit_host),
        )
    });
    if update.base_url.is_some() {
        fields_changed.push("base_url");
    }
    if update.workspace_id.is_some() {
        fields_changed.push("workspace_id");
    }
    let payload = AuditPayload::UpstreamUpdate {
        upstream_id: current.id.to_string(),
        fields_changed,
        key_hint: check.as_ref().and_then(KeyCheck::key_hint),
        verdict: check.as_ref().and_then(KeyCheck::verdict_label),
        remediation: check
            .as_ref()
            .map(KeyCheck::remediation_labels)
            .unwrap_or_default(),
        old_host,
        new_host,
    };
    let checked_at = check.as_ref().and_then(KeyCheck::usage_reported_at);
    if let Some(check) = check {
        update.api_key_access = Some(check.access);
    }
    let oauth_changed = update.oauth_tokens.is_some();
    let updated =
        match UpstreamStore::update(storage.as_ref(), current.id, current.revision, update).await {
            Ok(updated) => updated,
            Err(StorageError::Conflict { message }) => {
                return stale_or_conflict(
                    &state,
                    &current.id.to_string(),
                    current.revision,
                    message,
                )
                .await
                .map(|response| (current, response));
            }
            Err(error) => return Err(error.into()),
        };

    let post_commit_tracker = state.post_commit_tracker.clone();
    complete_after_commit(&post_commit_tracker, async move {
        if oauth_changed {
            let seeded = if matches!(
                updated.kind,
                UpstreamKind::OpenaiOauth | UpstreamKind::GeminiOauth
            ) && let Some(refresh_times) = oauth_refresh_times
            {
                super::oauth::seed_oauth_reconnect_tasks(&state, &updated, refresh_times).await
            } else {
                super::oauth::seed_oauth_bootstrap_tasks(&state, &updated).await
            };
            if let Err(error) = seeded {
                super::oauth::rebuild_after_committed_failure(
                    &state,
                    "OAuth credential change seeding",
                )
                .await;
                return Err(UpstreamError::from(error));
            }
        } else if let Err(error) = seed_warmup_if_toggled(&state, &current, &updated).await {
            if let Err(rebuild_error) = super::apply_dynamic_view_after_mutation(&state).await {
                tracing::error!(
                    error = %rebuild_error,
                    "admin v1 dynamic view rebind deferred after warmup seeding failure"
                );
            }
            return Err(error);
        }
        let route = format!("/admin/v1/upstreams/{}{route_suffix}", updated.id);
        if let Err(error) = audit_upstream_action(
            &state,
            &identity,
            &payload,
            &route,
            Some(&updated.name),
            StatusCode::OK,
        )
        .await
        {
            rebuild_after_audit_failure(&state).await;
            return Err(error);
        }
        if let Some(checked_at) = checked_at {
            enqueue_usage_poll(&state, updated.id, updated.revision, checked_at).await;
        }
        let details = api_key_details_after_commit(storage.as_ref(), &updated).await;
        let mut response = respond_with_etag(&updated, details.as_ref());
        add_dynamic_rebind_headers(&mut response, &state).await;
        let response = key_handling_response(&updated, response);
        Ok((updated, response))
    })
    .await?
}

/// Create and update answers for an API-key upstream follow a key check, so
/// they are never cacheable, like the preflight and re-check answers.
pub(super) fn key_handling_response(record: &UpstreamRecord, response: Response) -> Response {
    if matches!(
        record.kind,
        UpstreamKind::AnthropicApiKey
            | UpstreamKind::OpenaiApiKey
            | UpstreamKind::GeminiApiKey
            | UpstreamKind::XaiApiKey
            | UpstreamKind::MuseApiKey
            | UpstreamKind::VertexApiKey
            | UpstreamKind::VertexCredential
    ) {
        no_store(response)
    } else {
        response
    }
}

/// Host part of a `base_url` for audit rows; never the path or userinfo.
fn audit_host(base_url: &Url) -> String {
    match (base_url.host_str(), base_url.port()) {
        (Some(host), Some(port)) => format!("{}://{host}:{port}", base_url.scheme()),
        (Some(host), None) => format!("{}://{host}", base_url.scheme()),
        (None, _) => base_url.scheme().to_owned(),
    }
}

async fn seed_warmup_if_toggled(
    state: &AdminState,
    before: &UpstreamRecord,
    after: &UpstreamRecord,
) -> Result<(), UpstreamError> {
    if before.warmup_enabled && !after.warmup_enabled {
        cancel_pending_warmup_tasks(state, after.kind, after.id).await;
        return Ok(());
    }
    let toggled_on = !before.warmup_enabled && after.warmup_enabled;
    if !toggled_on {
        return Ok(());
    }
    if WarmupLane::lanes_for_kind(after.kind).is_empty() || after.oauth_credentials.is_none() {
        return Ok(());
    }
    let seed_secs = cc_lb_clock::unix_secs(state.clock.now());
    push_warmup_bootstrap_tasks(state, after, seed_secs)
        .await
        .map_err(Into::into)
}

async fn cancel_pending_warmup_tasks(state: &AdminState, kind: UpstreamKind, upstream_id: Uuid) {
    let Some(scheduler) = state.scheduler.as_ref() else {
        return;
    };
    for &lane in WarmupLane::lanes_for_kind(kind) {
        let prefix = UpstreamWarmupJob::lane_key_prefix(upstream_id, lane);
        if let Err(error) = scheduler
            .cancel_pending_adaptive_tasks_by_prefix(&prefix)
            .await
        {
            tracing::warn!(
                target: "warmup",
                %upstream_id,
                lane = lane.as_str(),
                %error,
                "failed to cancel pending warmup tasks"
            );
        }
    }
}

/// Seeds one bootstrap warm-up task per lane the upstream's credential
/// supports, replacing any stale unstarted `Pending` tasks for that lane.
pub(super) async fn push_warmup_bootstrap_tasks(
    state: &AdminState,
    upstream: &UpstreamRecord,
    seed_secs: u64,
) -> Result<(), SchedulerError> {
    let Some(scheduler) = state.scheduler.as_ref() else {
        return Ok(());
    };
    let lanes = WarmupLane::lanes_for_kind(upstream.kind);
    let bundle = if lanes.iter().any(|lane| *lane != WarmupLane::Primary) {
        super::upstream_warmup::decrypt_lane_bundle(state, upstream)
    } else {
        None
    };
    for task in warmup_bootstrap_tasks(upstream.kind, upstream.id, bundle.as_ref(), seed_secs) {
        let AdaptiveJob::Warmup(job) = &task.args else {
            continue;
        };
        let prefix = UpstreamWarmupJob::lane_key_prefix(job.upstream_id, job.lane);
        scheduler
            .reconcile_pending_adaptive_task_for_prefix(
                &prefix,
                task,
                seed_secs,
                cc_lb_scheduler::worker::PendingReconcileMode::ReplacePending,
            )
            .await?;
    }
    Ok(())
}

/// Bootstrap tasks for every lane of `kind` that `bundle` supports; a missing
/// or undecryptable credential seeds the primary lane alone.
fn warmup_bootstrap_tasks(
    kind: UpstreamKind,
    upstream_id: Uuid,
    bundle: Option<&OAuthTokenBundle>,
    seed_secs: u64,
) -> Vec<SchedulerPushTask<AdaptiveJob>> {
    WarmupLane::lanes_for_kind(kind)
        .iter()
        .copied()
        .filter(|lane| super::upstream_warmup::lane_supported_by_credential(kind, *lane, bundle))
        .map(|lane| {
            let job = UpstreamWarmupJob::new_for_lane(upstream_id, seed_secs, lane);
            SchedulerPushTask {
                args: AdaptiveJob::Warmup(job),
                idempotency_key: Some(job.bootstrap_idempotency_key(seed_secs)),
                run_at_unix_secs: Some(seed_secs),
                max_attempts: None,
            }
        })
        .collect()
}

async fn delete_upstream(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Extension(identity): Extension<AdminIdentity>,
) -> Result<Response, UpstreamError> {
    let expected_revision = parse_if_match(&headers)?;
    let current = find_upstream(&state, &id)
        .await?
        .ok_or(UpstreamError::NotFound)?;
    if current.revision != expected_revision {
        return Err(UpstreamError::StaleRevision {
            current_revision: current.revision,
        });
    }

    let storage = storage(&state)?;
    let result = UpstreamStore::soft_delete(storage, current.id, expected_revision).await;
    match result {
        Ok(()) => {
            let post_commit_tracker = state.post_commit_tracker.clone();
            complete_after_commit(&post_commit_tracker, async move {
                cancel_pending_warmup_tasks(&state, current.kind, current.id).await;
                let payload = AuditPayload::UpstreamDelete {
                    upstream_id: current.id.to_string(),
                };
                let action = payload.to_string();
                let route = format!("/admin/v1/upstreams/{}", current.id);
                if let Err(error) = record_admin_audit(
                    &state,
                    AdminAuditEvent {
                        identity: Some(&identity),
                        system_component: None,
                        action: &action,
                        route: &route,
                        target_principal_id: None,
                        target_upstream: Some(&current.name),
                        api_key_id: None,
                        status: StatusCode::NO_CONTENT.as_u16(),
                        payload: None,
                    },
                )
                .await
                {
                    tracing::error!(error = %error, action = %action, "admin audit write failed");
                    rebuild_after_audit_failure(&state).await;
                    return Err(UpstreamError::AuditWriteFailed);
                }
                let mut response = StatusCode::NO_CONTENT.into_response();
                add_dynamic_rebind_headers(&mut response, &state).await;
                Ok(response)
            })
            .await?
        }
        Err(StorageError::Conflict { message }) => {
            stale_or_conflict(&state, &id, expected_revision, message).await
        }
        Err(error) => Err(error.into()),
    }
}

async fn delete_upstream_warmup_dialect_plugin(
    State(state): State<AdminState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Extension(identity): Extension<AdminIdentity>,
) -> Result<Response, UpstreamError> {
    let expected_revision = parse_if_match(&headers)?;
    let storage = storage(&state)?;
    UpstreamStore::get_by_id(storage, id)
        .await?
        .ok_or(UpstreamError::NotFound)?;

    let cleared = storage
        .clear_warmup_dialect_plugin(id, expected_revision)
        .await?;
    match cleared {
        Some(updated) => {
            let storage = storage_arc(&state)?;
            let post_commit_tracker = state.post_commit_tracker.clone();
            complete_after_commit(&post_commit_tracker, async move {
                let payload = AuditPayload::UpstreamUpdate {
                    upstream_id: updated.id.to_string(),
                    fields_changed: vec!["warmup_dialect_plugin"],
                    key_hint: None,
                    verdict: None,
                    remediation: Vec::new(),
                    old_host: None,
                    new_host: None,
                };
                let action = payload.to_string();
                let route = format!("/admin/v1/upstreams/{}/warmup-dialect-plugin", updated.id);
                if let Err(error) = record_admin_audit(
                    &state,
                    AdminAuditEvent {
                        identity: Some(&identity),
                        system_component: None,
                        action: &action,
                        route: &route,
                        target_principal_id: None,
                        target_upstream: Some(&updated.name),
                        api_key_id: None,
                        status: StatusCode::OK.as_u16(),
                        payload: None,
                    },
                )
                .await
                {
                    tracing::error!(error = %error, action = %action, "admin audit write failed");
                    rebuild_after_audit_failure(&state).await;
                    return Err(UpstreamError::AuditWriteFailed);
                }
                let details = api_key_details_after_commit(storage.as_ref(), &updated).await;
                let mut response = respond_with_etag(&updated, details.as_ref());
                add_dynamic_rebind_headers(&mut response, &state).await;
                Ok(response)
            })
            .await?
        }
        None => {
            stale_or_conflict(
                &state,
                &id.to_string(),
                expected_revision,
                "warmup dialect plugin clear conflicted".to_owned(),
            )
            .await
        }
    }
}

pub(super) async fn stale_or_conflict(
    state: &AdminState,
    id: &str,
    expected_revision: u64,
    detail: String,
) -> Result<Response, UpstreamError> {
    let current = find_upstream(state, id)
        .await?
        .ok_or(UpstreamError::NotFound)?;
    if current.revision != expected_revision {
        Err(UpstreamError::StaleRevision {
            current_revision: current.revision,
        })
    } else {
        Err(UpstreamError::Conflict { detail })
    }
}

pub(super) fn respond_with_etag(
    record: &UpstreamRecord,
    details: Option<&UpstreamApiKeyDetailsRecord>,
) -> Response {
    let mut response = Json(upstream_response(record, details)).into_response();
    if let Ok(etag) = etag_value(record.revision) {
        response.headers_mut().insert(ETAG, etag);
    }
    response
}

pub(super) fn storage(state: &AdminState) -> Result<&dyn Storage, UpstreamError> {
    state
        .storage
        .as_deref()
        .ok_or(UpstreamError::StorageUnavailable)
}

/// The details row of an API-key upstream; `None` for OAuth upstreams.
async fn api_key_details(
    storage: &dyn Storage,
    record: &UpstreamRecord,
) -> Result<Option<UpstreamApiKeyDetailsRecord>, UpstreamError> {
    if (record.credential_mode == cc_lb_domain::CredentialMode::Wif
        && record.kind != UpstreamKind::OpenaiApiKey)
        || !matches!(
            record.kind,
            UpstreamKind::AnthropicApiKey
                | UpstreamKind::OpenaiApiKey
                | UpstreamKind::GeminiApiKey
                | UpstreamKind::XaiApiKey
                | UpstreamKind::MuseApiKey
                | UpstreamKind::VertexApiKey
                | UpstreamKind::VertexCredential
        )
    {
        return Ok(None);
    }
    Ok(UpstreamApiKeyStore::get_api_key_details(storage, record.id).await?)
}

/// Post-commit read of the details row. The mutation and its audit row are
/// already durable, so a transient read failure drops only the display-only
/// `api_key_access`/`key_hint` fields of this response; the response is still
/// built and the serving-view rebuild still runs.
pub(super) async fn api_key_details_after_commit(
    storage: &dyn Storage,
    record: &UpstreamRecord,
) -> Option<UpstreamApiKeyDetailsRecord> {
    match api_key_details(storage, record).await {
        Ok(details) => details,
        Err(error) => {
            tracing::warn!(
                upstream_id = %record.id,
                ?error,
                "admin upstream response omits api-key details after a failed read"
            );
            None
        }
    }
}

/// Writes the audit row of an admin upstream action. `payload` is stored
/// both as the action text and as JSON; neither carries key material.
pub(super) async fn audit_upstream_action(
    state: &AdminState,
    identity: &AdminIdentity,
    payload: &AuditPayload,
    route: &str,
    target_upstream: Option<&str>,
    status: StatusCode,
) -> Result<(), UpstreamError> {
    let action = payload.to_string();
    let payload_json = serde_json::to_value(payload).ok();
    if let Err(error) = record_admin_audit(
        state,
        AdminAuditEvent {
            identity: Some(identity),
            system_component: None,
            action: &action,
            route,
            target_principal_id: None,
            target_upstream,
            api_key_id: None,
            status: status.as_u16(),
            payload: payload_json,
        },
    )
    .await
    {
        tracing::error!(error = %error, action = %action, "admin audit write failed");
        return Err(UpstreamError::AuditWriteFailed);
    }
    Ok(())
}

pub(super) fn storage_arc(state: &AdminState) -> Result<Arc<dyn Storage>, UpstreamError> {
    state
        .storage
        .clone()
        .ok_or(UpstreamError::StorageUnavailable)
}

async fn subscription_metadata_response(
    storage: &dyn Storage,
    upstream_id: Uuid,
) -> Result<SubscriptionMetadataResponse, UpstreamError> {
    let mut subscription_metadata = storage
        .get_upstream_subscription_metadata(upstream_id)
        .await?;
    let mut organization_metadata = match subscription_metadata
        .as_ref()
        .and_then(|metadata| metadata.organization_uuid.as_deref())
    {
        Some(organization_uuid) => storage.get_organization_metadata(organization_uuid).await?,
        None => None,
    };
    // Members of one organization share its row, which names the account read
    // last. Never present another member's account as this upstream's.
    if let Some(organization) = organization_metadata.as_mut() {
        let own_email = storage
            .list_upstream_subscription_plan_inputs(&[upstream_id], &[])
            .await?
            .pop()
            .and_then(|inputs| inputs.account_email);
        if own_email.is_none() || organization.account_email != own_email {
            organization.account_email = own_email;
            organization.account_display_name = None;
            organization.account_uuid = None;
            organization.raw_profile = None;
        }
    }
    if let Some(metadata) = subscription_metadata.as_mut() {
        metadata.account_email = metadata
            .account_email
            .take()
            .filter(|email| !email.is_empty());
    }
    Ok(SubscriptionMetadataResponse {
        upstream_id: upstream_id.to_string(),
        // Provider display identity is attached only after binding it to the
        // current decrypted credential in the read handler.
        account_identity: OAuthAccountIdentity::default(),
        subscription_metadata,
        organization_metadata,
        xai_credit_balances: None,
    })
}

pub(super) async fn fresh_enough_access_token(
    state: &AdminState,
    storage: Arc<dyn Storage>,
    upstream: &UpstreamRecord,
    bundle: OAuthTokenBundle,
) -> Result<String, UpstreamError> {
    let now = cc_lb_clock::unix_secs(state.clock.now());
    if bundle.never_refresh {
        // Long-lived (365-day) credentials must never be refreshed: Anthropic
        // revokes the long-lived grant and returns a short-lived token, so the
        // stored refresh token is retained but never used. An expired
        // long-lived credential can only be recovered by reauthorizing.
        return if bundle.expires_at_unix_secs > now {
            Ok(bundle.access_token)
        } else {
            Err(UpstreamError::RefreshFailed {
                detail: "long-lived oauth credential expired; reauthorization is required"
                    .to_owned(),
            })
        };
    }
    if !bundle.needs_refresh_before_use(now) {
        return Ok(bundle.access_token);
    }
    let refresher = state
        .lazy_refresher
        .as_ref()
        .ok_or(UpstreamError::RefreshUnavailable)?;
    refresher
        .refresh_one(upstream.id)
        .await
        .map_err(|error| UpstreamError::RefreshFailed {
            detail: error.to_string(),
        })?;
    let upstream = UpstreamStore::get_by_id(storage.as_ref(), upstream.id)
        .await?
        .ok_or(UpstreamError::NotFound)?;
    Ok(decrypt_oauth_bundle(state, &upstream)?.access_token)
}

pub(super) fn decrypt_oauth_bundle(
    state: &AdminState,
    upstream: &UpstreamRecord,
) -> Result<OAuthTokenBundle, UpstreamError> {
    upstream
        .oauth_credentials
        .as_ref()
        .ok_or(UpstreamError::NotOauthUpstream)?
        .decrypt(state.aead.as_ref(), upstream.id.as_bytes())
        .map_err(|_| UpstreamError::CredentialDecrypt)
}

pub(super) async fn metadata_user_agent(storage: &dyn Storage) -> Result<String, UpstreamError> {
    let version = storage
        .get_compatibility_kv(CLAUDE_CODE_STABLE_VERSION_KEY)
        .await?
        .map(|record| record.value)
        .unwrap_or_else(|| CLAUDE_CODE_STABLE_VERSION_FALLBACK.to_owned());
    Ok(claude_code_user_agent(&version))
}

fn wif_principal_projection(
    record: &UpstreamRecord,
    details: Option<&UpstreamApiKeyDetailsRecord>,
    can_read_account: bool,
) -> Option<cc_lb_storage_api::WifPrincipal> {
    if record.kind != UpstreamKind::AnthropicApiKey
        || record.credential_mode != cc_lb_domain::CredentialMode::Wif
    {
        return None;
    }
    let mut principal = details?.wif_principal.clone()?;
    if !can_read_account {
        principal.service_account = None;
        principal.organization = None;
    }
    Some(principal)
}

pub(super) fn upstream_response(
    record: &UpstreamRecord,
    details: Option<&UpstreamApiKeyDetailsRecord>,
) -> UpstreamResponse {
    let api_key_access = (record.credential_mode != cc_lb_domain::CredentialMode::Wif)
        .then(|| api_key_access_response(record, details))
        .flatten();
    let key_hint = (record.credential_mode != cc_lb_domain::CredentialMode::Wif
        && record.kind != UpstreamKind::VertexCredential)
        .then_some(api_key_access.as_ref().and(details))
        .flatten()
        .map(|details| details.key_hint.as_str())
        .filter(|hint| !hint.is_empty())
        .map(str::to_owned);
    let vertex = record.vertex.as_ref().map(|config| {
        let (project_id, location, express) = match &config.target {
            VertexTarget::Express => (None, None, true),
            VertexTarget::Regional {
                project_id,
                location,
            } => (
                Some(project_id.to_string()),
                Some(location.to_string()),
                false,
            ),
        };
        VertexResponse {
            project_id,
            location,
            api_version: Some(config.api_version),
            express,
            fallback_locations: config.fallback_locations.clone(),
            credential_type: record.vertex_credential_type,
            quota_project_id: record.vertex_quota_project_id.clone(),
        }
    });
    UpstreamResponse {
        id: record.id.to_string(),
        name: record.name.clone(),
        kind: record.kind,
        credential_mode: record.credential_mode,
        base_url: record.base_url.clone(),
        enabled: record.enabled,
        warmup_enabled: record.warmup_enabled,
        warmup_dialect_plugin: record
            .warmup_dialect_plugin
            .as_ref()
            .map(WarmupDialectPluginResponse::from),
        spec_revision: record.revision,
        status: UpstreamStatusResponse {
            last_apply_error: record.last_apply_error.clone(),
            last_apply_at_unix_secs: record.last_apply_at_unix_secs,
            last_warmup_at_unix_secs: record.last_warmup_at_unix_secs,
        },
        oauth_reconnect: None,
        subscription_plan: None,
        account_email: None,
        api_key_access,
        key_hint,
        openai_org_id: details.and_then(|d| d.openai_org_id.clone()),
        openai_project_id: (record.kind == UpstreamKind::OpenaiApiKey)
            .then_some(details)
            .flatten()
            .and_then(|d| d.project_id.clone()),
        vertex,
        workspace_id: record.workspace_id.clone(),
        wif_config: record.wif_config.clone(),
        wif_principal: None,
        wif_recheck: None,
        links: Vec::new(),
    }
}

fn is_subscription_kind(kind: UpstreamKind) -> bool {
    matches!(
        kind,
        UpstreamKind::AnthropicOauth
            | UpstreamKind::OpenaiOauth
            | UpstreamKind::GeminiOauth
            | UpstreamKind::XaiOauth
            | UpstreamKind::MuseOauth
    )
}

fn build_link_view(
    link: &UpstreamLinkRecord,
    direction: UpstreamLinkDirection,
    peer: &UpstreamRecord,
) -> UpstreamLinkView {
    UpstreamLinkView {
        peer_id: peer.id.to_string(),
        peer_name: peer.name.clone(),
        peer_kind: peer.kind,
        peer_credential_mode: peer.credential_mode,
        peer_enabled: peer.enabled,
        direction,
        relation: link.relation,
        note: link.note.clone(),
        created_at_unix_secs: link.created_at_unix_secs,
    }
}

async fn hydrate_links_map(
    storage: &dyn Storage,
    page_ids: &[Uuid],
    by_id: &HashMap<Uuid, &UpstreamRecord>,
) -> Result<HashMap<Uuid, Vec<UpstreamLinkView>>, UpstreamError> {
    let mut map: HashMap<Uuid, Vec<UpstreamLinkView>> = HashMap::new();
    if page_ids.is_empty() {
        return Ok(map);
    }
    let page_set = page_ids
        .iter()
        .copied()
        .collect::<std::collections::HashSet<_>>();
    let links = UpstreamStore::list_links_for_upstreams(storage, page_ids).await?;
    for link in &links {
        if page_set.contains(&link.source_upstream_id)
            && let Some(peer) = by_id.get(&link.target_upstream_id)
        {
            map.entry(link.source_upstream_id)
                .or_default()
                .push(build_link_view(link, UpstreamLinkDirection::Outgoing, peer));
        }
        if page_set.contains(&link.target_upstream_id)
            && let Some(peer) = by_id.get(&link.source_upstream_id)
        {
            map.entry(link.target_upstream_id)
                .or_default()
                .push(build_link_view(link, UpstreamLinkDirection::Incoming, peer));
        }
    }
    Ok(map)
}

async fn load_links_for_single_upstream(
    storage: &dyn Storage,
    upstream_id: Uuid,
) -> Result<Vec<UpstreamLinkView>, UpstreamError> {
    let links = UpstreamStore::list_links_for_upstreams(storage, &[upstream_id]).await?;
    let mut views = Vec::with_capacity(links.len());
    for link in &links {
        let (direction, peer_id) = if link.source_upstream_id == upstream_id {
            (UpstreamLinkDirection::Outgoing, link.target_upstream_id)
        } else {
            (UpstreamLinkDirection::Incoming, link.source_upstream_id)
        };
        if let Some(peer) = UpstreamStore::get_by_id(storage, peer_id).await? {
            views.push(build_link_view(link, direction, &peer));
        }
    }
    Ok(views)
}

async fn list_upstream_links(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> Result<Response, UpstreamError> {
    let record = find_upstream(&state, &id)
        .await?
        .ok_or(UpstreamError::NotFound)?;
    let links = load_links_for_single_upstream(storage(&state)?, record.id).await?;
    Ok(no_store(Json(json!({ "links": links })).into_response()))
}

async fn create_upstream_link(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Path(id): Path<String>,
    body: Result<Json<CreateUpstreamLinkBody>, JsonRejection>,
) -> Result<Response, UpstreamError> {
    let Json(body) = body.map_err(|rejection| UpstreamError::InvalidInput {
        field: "body".to_owned(),
        reason: rejection.body_text(),
    })?;
    let source = find_upstream(&state, &id)
        .await?
        .ok_or(UpstreamError::NotFound)?;
    let target = find_upstream(&state, &body.target_upstream_id)
        .await?
        .ok_or(UpstreamError::NotFound)?;
    if source.id == target.id {
        return Err(UpstreamError::InvalidInput {
            field: "target_upstream_id".to_owned(),
            reason: "cannot link an upstream to itself".to_owned(),
        });
    }
    let relation = body
        .relation
        .unwrap_or(UpstreamLinkRelation::SubscriptionCredits);
    if relation == UpstreamLinkRelation::SubscriptionCredits {
        if !is_subscription_kind(source.kind) {
            return Err(UpstreamError::InvalidInput {
                field: "source_upstream_id".to_owned(),
                reason: "subscription_credits links must start from an OAuth subscription upstream"
                    .to_owned(),
            });
        }
        if is_subscription_kind(target.kind) {
            return Err(UpstreamError::InvalidInput {
                field: "target_upstream_id".to_owned(),
                reason: "subscription_credits links must target a non-subscription API key, Vertex, or WIF upstream".to_owned(),
            });
        }
        let source_family = crate::dashboard::ProviderFamily::from(source.kind.provider());
        let target_family = crate::dashboard::ProviderFamily::from(target.kind.provider());
        if source_family != target_family {
            return Err(UpstreamError::InvalidInput {
                field: "target_upstream_id".to_owned(),
                reason: "linked upstreams must belong to the same provider family".to_owned(),
            });
        }
    }
    let note = body
        .note
        .map(|raw| raw.trim().to_owned())
        .filter(|trimmed| !trimmed.is_empty());
    if let Some(ref text) = note
        && text.chars().count() > 240
    {
        return Err(UpstreamError::InvalidInput {
            field: "note".to_owned(),
            reason: "note must be at most 240 characters".to_owned(),
        });
    }
    let now = cc_lb_clock::unix_secs(state.clock.now());
    let stored =
        UpstreamStore::upsert_link(storage(&state)?, source.id, target.id, relation, note, now)
            .await?;
    let route = format!("/admin/v1/upstreams/{}/links", source.id);
    let target_upstream = source.id.to_string();
    let payload = AuditPayload::UpstreamLinkCreate {
        source_upstream_id: source.id.to_string(),
        target_upstream_id: target.id.to_string(),
        relation: relation.to_string(),
    };
    if let Err(error) = record_admin_audit(
        &state,
        AdminAuditEvent {
            identity: Some(&identity),
            system_component: None,
            action: "upstream_link_create",
            route: &route,
            target_principal_id: None,
            target_upstream: Some(&target_upstream),
            api_key_id: None,
            status: StatusCode::CREATED.as_u16(),
            payload: serde_json::to_value(&payload).ok(),
        },
    )
    .await
    {
        tracing::error!(error = %error, "admin audit write failed");
        return Err(UpstreamError::AuditWriteFailed);
    }
    let view = build_link_view(&stored, UpstreamLinkDirection::Outgoing, &target);
    Ok(no_store((StatusCode::CREATED, Json(view)).into_response()))
}

async fn delete_upstream_link(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Path((id, peer_id)): Path<(String, String)>,
    Query(query): Query<DeleteUpstreamLinkQuery>,
) -> Result<Response, UpstreamError> {
    let source = find_upstream(&state, &id)
        .await?
        .ok_or(UpstreamError::NotFound)?;
    let peer = find_upstream(&state, &peer_id)
        .await?
        .ok_or(UpstreamError::NotFound)?;
    let relation = match query.relation.as_deref() {
        Some(raw) => {
            raw.parse::<UpstreamLinkRelation>()
                .map_err(|reason| UpstreamError::InvalidInput {
                    field: "relation".to_owned(),
                    reason,
                })?
        }
        None => UpstreamLinkRelation::SubscriptionCredits,
    };
    let store = storage(&state)?;
    let (actual_source, actual_target) =
        if UpstreamStore::delete_link(store, source.id, peer.id, relation).await? {
            (source.id, peer.id)
        } else if UpstreamStore::delete_link(store, peer.id, source.id, relation).await? {
            (peer.id, source.id)
        } else {
            return Err(UpstreamError::NotFound);
        };
    let route = format!("/admin/v1/upstreams/{}/links/{}", source.id, peer.id);
    let target_upstream = source.id.to_string();
    let payload = AuditPayload::UpstreamLinkDelete {
        source_upstream_id: actual_source.to_string(),
        target_upstream_id: actual_target.to_string(),
        relation: relation.to_string(),
    };
    if let Err(error) = record_admin_audit(
        &state,
        AdminAuditEvent {
            identity: Some(&identity),
            system_component: None,
            action: "upstream_link_delete",
            route: &route,
            target_principal_id: None,
            target_upstream: Some(&target_upstream),
            api_key_id: None,
            status: StatusCode::NO_CONTENT.as_u16(),
            payload: serde_json::to_value(&payload).ok(),
        },
    )
    .await
    {
        tracing::error!(error = %error, "admin audit write failed");
        return Err(UpstreamError::AuditWriteFailed);
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

fn parse_if_match(headers: &HeaderMap) -> Result<u64, UpstreamError> {
    let value = headers.get(IF_MATCH).ok_or(UpstreamError::MissingIfMatch)?;
    let raw = value.to_str().map_err(|error| UpstreamError::BadRequest {
        error: "invalid_if_match",
        detail: error.to_string(),
    })?;
    let trimmed = raw.trim();
    let revision = trimmed
        .strip_prefix("W/\"")
        .and_then(|value| value.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
        })
        .unwrap_or(trimmed);
    revision
        .parse::<u64>()
        .map_err(|error| UpstreamError::BadRequest {
            error: "invalid_if_match",
            detail: error.to_string(),
        })
}

pub(super) fn etag_value(revision: u64) -> Result<HeaderValue, UpstreamError> {
    HeaderValue::from_str(&format!("W/\"{revision}\"")).map_err(|error| UpstreamError::BadRequest {
        error: "invalid_etag",
        detail: error.to_string(),
    })
}

fn encrypt_plaintext_value(
    state: &AdminState,
    plaintext: &str,
    aad: &[u8],
) -> Result<Vec<u8>, UpstreamError> {
    state
        .aead
        .encrypt(plaintext.as_bytes(), aad)
        .map_err(|error| UpstreamError::BadRequest {
            error: "credential_encryption_failed",
            detail: error.to_string(),
        })
}

fn changed_fields(body: &UpstreamUpdateBody) -> Vec<&'static str> {
    let mut fields = Vec::new();
    if body.name.is_some() {
        fields.push("name");
    }
    if body.location.is_some() {
        fields.push("location");
    }
    if body.api_version.is_some() {
        fields.push("api_version");
    }
    if body.fallback_locations.is_some() {
        fields.push("fallback_locations");
    }
    if body.project_id.is_some() || body.clear_project_id {
        fields.push("project_id");
    }
    if body.openai_org_id.is_some() || body.clear_openai_org_id {
        fields.push("openai_org_id");
    }
    if body.enabled.is_some() {
        fields.push("enabled");
    }
    if body.warmup_enabled.is_some() {
        fields.push("warmup_enabled");
    }
    if body.warmup_dialect_plugin.is_some() {
        fields.push("warmup_dialect_plugin");
    }
    fields
}

async fn find_upstream(
    state: &AdminState,
    id: &str,
) -> Result<Option<UpstreamRecord>, UpstreamError> {
    Ok(list_all_upstreams(state)
        .await?
        .into_iter()
        .find(|record| record.id.to_string() == id))
}

pub(super) async fn list_all_upstreams(
    state: &AdminState,
) -> Result<Vec<UpstreamRecord>, UpstreamError> {
    let storage = storage(state)?;
    let mut after = None;
    let mut all = Vec::new();
    loop {
        let page = UpstreamStore::list(storage, after, STORE_PAGE_LIMIT).await?;
        if page.is_empty() {
            break;
        }
        after = page.last().map(|record| record.id);
        let page_len = page.len();
        all.extend(page);
        if page_len < STORE_PAGE_LIMIT {
            break;
        }
    }
    Ok(all)
}

fn unix_now_secs_i64(clock: &dyn Clock) -> Result<i64, UpstreamError> {
    i64::try_from(cc_lb_clock::unix_secs(clock.now()))
        .map_err(|_| invalid_warmup_state("current timestamp overflow"))
}

fn unix_now_millis(clock: &dyn Clock) -> Result<u64, UpstreamError> {
    cc_lb_clock::unix_secs(clock.now())
        .checked_mul(1_000)
        .ok_or_else(|| invalid_warmup_state("current timestamp millis overflow"))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use async_trait::async_trait;
    use axum::body::{Body as AxumBody, to_bytes};
    use axum::http::{Method, Request};
    use cc_lb_aead::{AeadEncryptedField, AeadService};
    use cc_lb_config::Config;
    use cc_lb_control::api_keys::principal_view::PrincipalView;
    use cc_lb_control::{
        DynamicView, DynamicViewBuilder, DynamicViewHolder, UpstreamStatusSnapshot,
    };
    use cc_lb_domain::Upstream;
    use cc_lb_storage_api::{
        MetaStore, OAuthTokensCreate, SubscriptionQuotaSampleKind, UpstreamStore,
        UpstreamSubscriptionQuotaStore,
    };
    use cc_lb_upstream::{
        ApiKeyAwareSignerFactory, RetryDecision, ShapedRequest, SignedRequest, Signer, SignerError,
        SignerFactory, SigningCapability, UpstreamError,
    };
    use tokio::net::TcpListener;
    use tower::ServiceExt;

    use super::*;
    use serde_json::Value;

    type TestStorage = cc_lb_storage_sqlite::SqliteStorage;

    async fn error_response_json(error: super::UpstreamError) -> (StatusCode, Value) {
        let response = error.into_response();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("error body collects");
        (
            status,
            serde_json::from_slice(&bytes).expect("error body is JSON"),
        )
    }

    #[tokio::test]
    async fn remediation_error_renders_nested_body_with_its_status() {
        let error = super::UpstreamError::Remediation {
            status: StatusCode::BAD_REQUEST,
            code: RemediationCode::WorkspaceRequired,
            message: "choose a workspace".to_owned(),
        };
        assert_eq!(error.status(), StatusCode::BAD_REQUEST);
        assert_eq!(error.error_code(), "workspace_required");
        assert_eq!(
            error_response_json(error).await,
            (
                StatusCode::BAD_REQUEST,
                json!({ "error": { "code": "workspace_required", "message": "choose a workspace" } })
            )
        );
    }

    #[tokio::test]
    async fn api_key_upstream_errors_render_flat_bodies() {
        let not_api_key = super::UpstreamError::NotApiKeyUpstream;
        assert_eq!(not_api_key.error_code(), "not_api_key_upstream");
        assert_eq!(
            error_response_json(not_api_key).await,
            (
                StatusCode::BAD_REQUEST,
                json!({ "error": "not_api_key_upstream" })
            )
        );
        let decrypt = super::UpstreamError::ApiKeyCredentialDecrypt;
        assert_eq!(decrypt.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(decrypt.error_code(), "api_key_credential_decrypt_failed");
        assert_eq!(
            error_response_json(decrypt).await,
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "api_key_credential_decrypt_failed" })
            )
        );
    }

    /// SEC-09: Debug of the credential writer never prints the key.
    #[test]
    fn sec_09_debug_redacts_api_key_install_body() {
        let body: PutApiKeyBody =
            serde_json::from_value(json!({ "api_key_value": "sk-ant-api03-SECRETVALUE1234" }))
                .expect("key body parses");
        let rendered = format!("{body:?}");
        assert!(!rendered.contains("SECRETVALUE"), "{rendered}");
        assert!(rendered.contains("[REDACTED]"), "{rendered}");
    }

    struct TestContext {
        _dir: tempfile::TempDir,
        state: AdminState,
        storage: Arc<TestStorage>,
        aead: Arc<AeadService>,
        /// `(lane, outcome)` of every attempt recorded through the warmup port.
        recorded_attempts: Arc<std::sync::Mutex<Vec<(WarmupLane, WarmupAttemptOutcome)>>>,
        /// Lane of every provider dispatch (native or dialect).
        dispatched_lanes: Arc<std::sync::Mutex<Vec<WarmupLane>>>,
    }

    struct TestSignerFactory;

    impl ApiKeyAwareSignerFactory for TestSignerFactory {
        fn with_router_choice(
            &self,
            _router_chosen_upstream_name: String,
        ) -> Arc<dyn SignerFactory> {
            Arc::new(TestSignerFactory)
        }
    }

    #[async_trait]
    impl SignerFactory for TestSignerFactory {
        async fn build(&self, _upstream: &Upstream) -> Result<Arc<dyn Signer>, SignerError> {
            Ok(Arc::new(TestSigner))
        }
    }

    struct TestSigner;

    #[async_trait]
    impl Signer for TestSigner {
        async fn sign(
            &self,
            shaped: ShapedRequest,
            capability: &mut SigningCapability,
        ) -> Result<SignedRequest, SignerError> {
            Ok(SignedRequest::from_shaped(shaped, capability))
        }

        async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
            RetryDecision::Fail
        }
    }

    #[derive(Default)]
    struct TestWarmupPort {
        recorded: Arc<std::sync::Mutex<Vec<(WarmupLane, WarmupAttemptOutcome)>>>,
    }

    #[async_trait]
    impl crate::ports::WarmupPort for TestWarmupPort {
        async fn record_attempt(
            &self,
            input: crate::ports::WarmupAttemptInput<'_>,
        ) -> crate::ports::WarmupAttemptOutcomeSnapshot {
            let (outcome, cycle_key, error_detail) = match input.result {
                crate::ports::WarmupAttemptResult::Response {
                    status,
                    error_detail,
                    ..
                } if status.is_success() => (
                    WarmupAttemptOutcome::Success(
                        cc_lb_storage_api::WarmupSuccessReason::CycleAdvanced,
                    ),
                    input.expected_cycle_key,
                    error_detail.map(str::to_owned),
                ),
                crate::ports::WarmupAttemptResult::Response {
                    status,
                    error_detail,
                    ..
                } if status == StatusCode::UNAUTHORIZED => (
                    WarmupAttemptOutcome::PermanentFailure(
                        WarmupPermanentFailureReason::AuthFailed,
                    ),
                    input.expected_cycle_key,
                    error_detail.map(str::to_owned),
                ),
                crate::ports::WarmupAttemptResult::Response { error_detail, .. } => (
                    WarmupAttemptOutcome::TransientFailure(
                        WarmupTransientFailureReason::Upstream5xx,
                    ),
                    input.expected_cycle_key,
                    error_detail.map(str::to_owned),
                ),
                crate::ports::WarmupAttemptResult::TransientFailure {
                    reason,
                    error_detail,
                    ..
                } => (
                    WarmupAttemptOutcome::TransientFailure(reason),
                    input.expected_cycle_key,
                    error_detail.map(str::to_owned),
                ),
                crate::ports::WarmupAttemptResult::PermanentFailure {
                    reason,
                    error_detail,
                    ..
                } => (
                    WarmupAttemptOutcome::PermanentFailure(reason),
                    input.expected_cycle_key,
                    error_detail.map(str::to_owned),
                ),
                crate::ports::WarmupAttemptResult::Skipped {
                    reason,
                    cycle_key,
                    error_detail,
                } => (
                    WarmupAttemptOutcome::Skipped(reason),
                    cycle_key,
                    error_detail.map(str::to_owned),
                ),
            };
            self.recorded
                .lock()
                .expect("recorded attempts lock")
                .push((input.lane, outcome));
            crate::ports::WarmupAttemptOutcomeSnapshot {
                outcome,
                cycle_key,
                error_detail,
            }
        }
    }

    struct TestNativeDispatcher {
        status: StatusCode,
        lanes: Arc<std::sync::Mutex<Vec<WarmupLane>>>,
    }

    #[async_trait]
    impl crate::WarmupDialectDispatcher for TestNativeDispatcher {
        async fn dispatch_warmup_with_dialect(
            &self,
            _runtime: &Arc<cc_lb_runtime_wasmtime::WasmtimeRuntime>,
            _data_dir: &std::path::Path,
            _upstream: &UpstreamRecord,
            lane: WarmupLane,
        ) -> Result<crate::WarmupDialectDispatchOutcome, crate::WarmupDialectDispatchError>
        {
            self.lanes.lock().expect("dispatched lanes lock").push(lane);
            Ok(crate::WarmupDialectDispatchOutcome {
                status: self.status,
                headers: HeaderMap::new(),
            })
        }

        async fn dispatch_warmup_native(
            &self,
            upstream: &UpstreamRecord,
            lane: WarmupLane,
        ) -> Result<WarmupNativeDispatchOutcome, crate::WarmupDialectDispatchError> {
            assert!(matches!(
                upstream.kind,
                UpstreamKind::AnthropicOauth
                    | UpstreamKind::OpenaiOauth
                    | UpstreamKind::GeminiOauth
            ));
            self.lanes.lock().expect("dispatched lanes lock").push(lane);
            Ok(WarmupNativeDispatchOutcome::Response {
                status: self.status,
                dispatch_kind: WarmupDispatchKind::Http,
                observations: Vec::new(),
                error_detail: None,
            })
        }
    }
    type VerifierCalls = Arc<std::sync::Mutex<Vec<(Uuid, WarmupLane)>>>;

    struct TestWarmupWindowVerifier {
        check: crate::WarmupWindowCheck,
        calls: VerifierCalls,
    }

    #[async_trait]
    impl crate::WarmupWindowVerifier for TestWarmupWindowVerifier {
        async fn verify_warmup_window(
            &self,
            upstream: &UpstreamRecord,
            lane: WarmupLane,
            _previous_resets: &[(SubscriptionQuotaWindow, i64)],
            _request_completed_at_unix_secs: i64,
        ) -> crate::WarmupWindowCheck {
            self.calls
                .lock()
                .expect("verifier calls lock")
                .push((upstream.id, lane));
            self.check.clone()
        }
    }

    fn test_verifier(
        check: crate::WarmupWindowCheck,
    ) -> (Arc<TestWarmupWindowVerifier>, VerifierCalls) {
        let calls: VerifierCalls = Arc::default();
        (
            Arc::new(TestWarmupWindowVerifier {
                check,
                calls: calls.clone(),
            }),
            calls,
        )
    }

    async fn test_context_with_dispatcher_and_verifier(
        status: StatusCode,
        verifier: Arc<TestWarmupWindowVerifier>,
    ) -> TestContext {
        let mut context = test_context_with_dispatcher(status).await;
        context.state.warmup_window_verifier = Some(verifier);
        context
    }

    #[tokio::test]
    async fn fire_now_gemini_started_records_cycle_advanced_with_observed_reset() {
        let reset = 4_000_000_123;
        let (verifier, calls) = test_verifier(crate::WarmupWindowCheck::Started {
            observations: vec![UnifiedQuotaObservation {
                window: SubscriptionQuotaWindow::GeminiFiveHour,
                utilization: Some(0.01),
                resets_at_unix_secs: Some(reset),
                ..UnifiedQuotaObservation::default()
            }],
        });
        let context = test_context_with_dispatcher_and_verifier(StatusCode::OK, verifier).await;
        let upstream = create_gemini_oauth_upstream(
            context.storage.as_ref(),
            context.aead.as_ref(),
            cc_lb_oauth_protocol::GeminiOAuthProfile::Antigravity,
        )
        .await;

        let (status, body) = fire_now_response(context.state, upstream.id).await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["outcome"]["status"], "success");
        assert_eq!(body["outcome"]["reason"], "cycle_advanced");
        assert_eq!(
            context.recorded_attempts.lock().expect("lock")[0],
            (
                WarmupLane::Primary,
                WarmupAttemptOutcome::Success(
                    cc_lb_storage_api::WarmupSuccessReason::CycleAdvanced
                )
            )
        );
        assert_eq!(
            *calls.lock().expect("lock"),
            vec![(upstream.id, WarmupLane::Primary)]
        );
    }

    #[tokio::test]
    async fn fire_now_chained_start_after_rolling_reading_records_cycle_advanced() {
        // Before the request the 5h window read as unused and rolling
        // (reset = observation + 5h). The warm-up started a window chained to
        // the just-expired reset, which is earlier than that rolling reset.
        let now = i64::try_from(cc_lb_clock::unix_secs(std::time::SystemTime::now()))
            .expect("now fits i64");
        let chained_reset = u64::try_from(now - 55 + 5 * 60 * 60).expect("positive");
        let (verifier, _calls) = test_verifier(crate::WarmupWindowCheck::Started {
            observations: vec![UnifiedQuotaObservation {
                window: SubscriptionQuotaWindow::GeminiFiveHour,
                utilization: Some(0.0),
                resets_at_unix_secs: Some(chained_reset),
                ..UnifiedQuotaObservation::default()
            }],
        });
        let context = test_context_with_dispatcher_and_verifier(StatusCode::OK, verifier).await;
        let upstream = create_gemini_oauth_upstream(
            context.storage.as_ref(),
            context.aead.as_ref(),
            cc_lb_oauth_protocol::GeminiOAuthProfile::Antigravity,
        )
        .await;
        let mut rolling = quota_sample(
            upstream.id,
            SubscriptionQuotaWindow::GeminiFiveHour,
            SubscriptionQuotaSampleKind::Sample,
        );
        rolling.resets_at_unix_secs = Some(rolling.observed_at_unix_millis / 1_000 + 5 * 60 * 60);
        context
            .storage
            .record_subscription_quota_samples(&[rolling])
            .await
            .expect("quota samples record");

        let (status, body) = fire_now_response(context.state, upstream.id).await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["outcome"]["status"], "success");
        assert_eq!(body["outcome"]["reason"], "cycle_advanced");
    }

    #[tokio::test]
    async fn fire_now_gemini_not_started_records_window_not_started() {
        let (verifier, calls) = test_verifier(crate::WarmupWindowCheck::NotStarted {
            windows: vec![SubscriptionQuotaWindow::GeminiFiveHour],
        });
        let context = test_context_with_dispatcher_and_verifier(StatusCode::OK, verifier).await;
        let upstream = create_gemini_oauth_upstream(
            context.storage.as_ref(),
            context.aead.as_ref(),
            cc_lb_oauth_protocol::GeminiOAuthProfile::Antigravity,
        )
        .await;

        let (status, body) = fire_now_response(context.state, upstream.id).await;

        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(body["fired"], false);
        assert_eq!(body["status"], "permanent_failure");
        assert_eq!(body["reason"], "window_not_started");
        assert_eq!(
            *calls.lock().expect("lock"),
            vec![(upstream.id, WarmupLane::Primary)]
        );
        assert_eq!(
            context.recorded_attempts.lock().expect("lock")[0],
            (
                WarmupLane::Primary,
                WarmupAttemptOutcome::PermanentFailure(
                    WarmupPermanentFailureReason::WindowNotStarted
                )
            )
        );
        let stored = context
            .storage
            .get_by_id(upstream.id)
            .await
            .expect("get upstream");
        assert_eq!(stored.expect("upstream").last_warmup_at_unix_secs, None);
    }

    #[tokio::test]
    async fn fire_now_gemini_unknown_keeps_existing_classification() {
        let (verifier, calls) = test_verifier(crate::WarmupWindowCheck::Unknown);
        let context = test_context_with_dispatcher_and_verifier(StatusCode::OK, verifier).await;
        let upstream = create_gemini_oauth_upstream(
            context.storage.as_ref(),
            context.aead.as_ref(),
            cc_lb_oauth_protocol::GeminiOAuthProfile::Antigravity,
        )
        .await;

        let (status, body) = fire_now_response(context.state, upstream.id).await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["outcome"]["status"], "success");
        assert_eq!(body["outcome"]["reason"], "cycle_advanced");
        assert_eq!(
            *calls.lock().expect("lock"),
            vec![(upstream.id, WarmupLane::Primary)]
        );
    }

    /// Delegates to a dispatcher, then moves the test clock forward to model a
    /// slow provider response.
    struct SlowDispatcher {
        inner: Arc<dyn crate::WarmupDialectDispatcher>,
        clock: Arc<cc_lb_clock::TestClock>,
        elapsed_secs: u64,
    }

    #[async_trait]
    impl crate::WarmupDialectDispatcher for SlowDispatcher {
        async fn dispatch_warmup_with_dialect(
            &self,
            runtime: &Arc<cc_lb_runtime_wasmtime::WasmtimeRuntime>,
            data_dir: &std::path::Path,
            upstream: &UpstreamRecord,
            lane: WarmupLane,
        ) -> Result<crate::WarmupDialectDispatchOutcome, crate::WarmupDialectDispatchError>
        {
            let outcome = self
                .inner
                .dispatch_warmup_with_dialect(runtime, data_dir, upstream, lane)
                .await;
            self.clock.advance_secs(self.elapsed_secs);
            outcome
        }

        async fn dispatch_warmup_native(
            &self,
            upstream: &UpstreamRecord,
            lane: WarmupLane,
        ) -> Result<WarmupNativeDispatchOutcome, crate::WarmupDialectDispatchError> {
            let outcome = self.inner.dispatch_warmup_native(upstream, lane).await;
            self.clock.advance_secs(self.elapsed_secs);
            outcome
        }
    }

    #[tokio::test]
    async fn fire_now_skips_verification_when_the_response_leaves_no_budget() {
        let (verifier, calls) = test_verifier(crate::WarmupWindowCheck::NotStarted {
            windows: vec![SubscriptionQuotaWindow::GeminiFiveHour],
        });
        let mut context = test_context_with_dispatcher_and_verifier(StatusCode::OK, verifier).await;
        let clock = Arc::new(cc_lb_clock::TestClock::new());
        context.state.clock = clock.clone();
        let inner = context
            .state
            .warmup_dialect_dispatcher
            .clone()
            .expect("test dispatcher");
        // 20 s of provider latency leaves 7 s of the 27 s budget, below the
        // 13 s a verification needs.
        context.state.warmup_dialect_dispatcher = Some(Arc::new(SlowDispatcher {
            inner,
            clock,
            elapsed_secs: 20,
        }));
        let upstream = create_gemini_oauth_upstream(
            context.storage.as_ref(),
            context.aead.as_ref(),
            cc_lb_oauth_protocol::GeminiOAuthProfile::Antigravity,
        )
        .await;

        let (status, body) = fire_now_response(context.state, upstream.id).await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["outcome"]["status"], "success");
        assert!(calls.lock().expect("lock").is_empty());
    }

    #[tokio::test]
    async fn fire_now_openai_never_calls_verifier() {
        let (verifier, calls) = test_verifier(crate::WarmupWindowCheck::Unknown);
        let context = test_context_with_dispatcher_and_verifier(StatusCode::OK, verifier).await;
        let mut upstream =
            create_oauth_upstream(context.storage.as_ref(), context.aead.as_ref(), true, None)
                .await;
        upstream.kind = UpstreamKind::OpenaiOauth;

        let stage = fire_now_upstream_warmup_inner(
            &context.state,
            context.storage.clone(),
            upstream.id,
            upstream,
            WarmupLane::Primary,
        )
        .await
        .expect("openai dispatch");

        assert!(matches!(stage, FireNowStage::Attempted(_)));
        assert!(calls.lock().expect("lock").is_empty());
    }

    #[tokio::test]
    async fn fire_now_native_dispatches_openai_oauth_through_bridge() {
        let context = test_context_with_dispatcher(StatusCode::OK).await;
        let mut upstream =
            create_oauth_upstream(context.storage.as_ref(), context.aead.as_ref(), true, None)
                .await;
        upstream.kind = UpstreamKind::OpenaiOauth;
        let stage = fire_now_upstream_warmup_inner(
            &context.state,
            context.storage.clone(),
            upstream.id,
            upstream,
            WarmupLane::Primary,
        )
        .await
        .expect("native bridge dispatch");
        assert!(matches!(stage, FireNowStage::Attempted(_)));
    }

    #[tokio::test]
    async fn fire_now_rejects_non_oauth_400() {
        let context = test_context().await;
        let upstream = create_api_key_upstream(context.storage.as_ref(), true).await;

        let (status, body) = fire_now_response(context.state, upstream.id).await;

        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], "warmup_unsupported_for_kind");
        assert_eq!(body["kind"], "anthropic_api_key");
    }

    #[tokio::test]
    async fn fire_now_rejects_warmup_disabled_400() {
        let context = test_context().await;
        let upstream =
            create_oauth_upstream(context.storage.as_ref(), context.aead.as_ref(), false, None)
                .await;

        let (status, body) = fire_now_response(context.state, upstream.id).await;

        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], "warmup_disabled");
    }

    #[tokio::test]
    async fn fire_now_returns_503_without_dispatcher() {
        let context = test_context().await;
        let upstream =
            create_oauth_upstream(context.storage.as_ref(), context.aead.as_ref(), true, None)
                .await;
        let (status, body) = fire_now_response(context.state, upstream.id).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["error"], "warmup_unavailable");
    }

    #[tokio::test]
    async fn fire_now_split_ambiguous_enqueue_returns_504_with_audit_and_confirmed_unavailable_returns_503()
     {
        use crate::ports::{
            SplitManualWarmupError, SplitManualWarmupPort, SplitManualWarmupTicket,
        };

        struct FixedEnqueuePort {
            err: SplitManualWarmupError,
        }

        #[async_trait::async_trait]
        impl SplitManualWarmupPort for FixedEnqueuePort {
            async fn enqueue_manual_warmup(
                &self,
                _upstream_id: Uuid,
                _lane: WarmupLane,
                _holder: String,
                _candidate_cycle_key: i64,
            ) -> Result<SplitManualWarmupTicket, SplitManualWarmupError> {
                Err(self.err.clone())
            }

            async fn wait_manual_warmup(
                &self,
                _ticket: SplitManualWarmupTicket,
            ) -> Result<cc_lb_control::ManualWarmupJobResult, SplitManualWarmupError> {
                unreachable!("wait_manual_warmup must not run when enqueue fails")
            }
        }

        let mut context = test_context().await;
        let upstream =
            create_oauth_upstream(context.storage.as_ref(), context.aead.as_ref(), true, None)
                .await;

        // Ambiguous enqueue -> 504 warmup_outcome_unknown WITH attributed audit row.
        context.state.lifecycle = Some(crate::AdminPorts {
            local_wif_recheck: false,
            warmup: None,
            subscription_quota_ingestion: None,
            replica_identity: None,
            split_manual_warmup: Some(Arc::new(FixedEnqueuePort {
                err: SplitManualWarmupError::OutcomeUnknown(
                    "enqueue timed out after commit".to_owned(),
                ),
            })),
        });
        let (status, body) = fire_now_response(context.state.clone(), upstream.id).await;
        assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(body["fired"], false);
        assert_eq!(body["error"], "warmup_outcome_unknown");
        context.state.post_commit_tracker.wait_idle().await;
        let audits = cc_lb_storage_api::AuditStore::query_recent_audit(
            context.storage.as_ref(),
            cc_lb_storage_api::AuditQueryScope::All,
            0,
            u64::MAX,
            20,
            true,
        )
        .await
        .expect("query audit rows");
        assert!(
            audits.iter().any(|entry| {
                entry.admin_action.as_deref() == Some("upstream_warmup_fire_now")
                    && entry.status == 504
            }),
            "ambiguous enqueue must persist a 504 fire-now audit row: {audits:?}"
        );

        // Confirmed non-acceptance -> 503 warmup_unavailable and no new audit row.
        let before_count = audits.len();
        context.state.lifecycle = Some(crate::AdminPorts {
            local_wif_recheck: false,
            warmup: None,
            subscription_quota_ingestion: None,
            replica_identity: None,
            split_manual_warmup: Some(Arc::new(FixedEnqueuePort {
                err: SplitManualWarmupError::Unavailable("pool closed before submit".to_owned()),
            })),
        });
        let (status_503, body_503) = fire_now_response(context.state.clone(), upstream.id).await;
        assert_eq!(status_503, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body_503["error"], "warmup_unavailable");
        context.state.post_commit_tracker.wait_idle().await;
        let after_audits = cc_lb_storage_api::AuditStore::query_recent_audit(
            context.storage.as_ref(),
            cc_lb_storage_api::AuditQueryScope::All,
            0,
            u64::MAX,
            20,
            true,
        )
        .await
        .expect("query audit rows after 503");
        assert_eq!(after_audits.len(), before_count);
    }

    #[tokio::test]
    async fn fire_now_returns_200_on_success() {
        let context = test_context_with_dispatcher(StatusCode::OK).await;
        let upstream =
            create_oauth_upstream(context.storage.as_ref(), context.aead.as_ref(), true, None)
                .await;

        let (status, body) = fire_now_response(context.state, upstream.id).await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["fired"], true);
        assert_eq!(body["lane"], "primary");
        assert!(body["cycle_key"].as_i64().is_some());
        assert_eq!(
            *context.dispatched_lanes.lock().expect("lock"),
            vec![WarmupLane::Primary]
        );
        assert_eq!(
            context.recorded_attempts.lock().expect("lock")[0].0,
            WarmupLane::Primary
        );
    }

    #[tokio::test]
    async fn fire_now_rejects_unknown_lane_400() {
        let context = test_context_with_dispatcher(StatusCode::OK).await;
        let upstream =
            create_oauth_upstream(context.storage.as_ref(), context.aead.as_ref(), true, None)
                .await;

        let (status, body) =
            fire_now_response_for_lane(context.state.clone(), upstream.id, Some("gpt_oss")).await;

        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], "invalid_warmup_lane");
        assert!(context.dispatched_lanes.lock().expect("lock").is_empty());
        assert!(context.recorded_attempts.lock().expect("lock").is_empty());
    }

    #[tokio::test]
    async fn fire_now_rejects_third_party_lane_for_anthropic_400() {
        let context = test_context_with_dispatcher(StatusCode::OK).await;
        let upstream =
            create_oauth_upstream(context.storage.as_ref(), context.aead.as_ref(), true, None)
                .await;

        let (status, body) =
            fire_now_response_for_lane(context.state.clone(), upstream.id, Some("third_party"))
                .await;

        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], "warmup_lane_unsupported");
        assert_eq!(body["kind"], "anthropic_oauth");
        assert_eq!(body["lane"], "third_party");
        assert!(context.dispatched_lanes.lock().expect("lock").is_empty());
        assert!(context.recorded_attempts.lock().expect("lock").is_empty());
    }

    #[tokio::test]
    async fn fire_now_third_party_lane_skips_gemini_cli_profile_without_dispatch() {
        let context = test_context_with_dispatcher(StatusCode::OK).await;
        let upstream = create_gemini_oauth_upstream(
            context.storage.as_ref(),
            context.aead.as_ref(),
            cc_lb_oauth_protocol::GeminiOAuthProfile::GeminiCli,
        )
        .await;

        let (status, body) =
            fire_now_response_for_lane(context.state.clone(), upstream.id, Some("third_party"))
                .await;

        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(body["fired"], false);
        assert_eq!(body["lane"], "third_party");
        assert_eq!(body["status"], "skipped");
        assert_eq!(body["reason"], "quota_group_unavailable");
        assert!(context.dispatched_lanes.lock().expect("lock").is_empty());
        assert_eq!(
            *context.recorded_attempts.lock().expect("lock"),
            vec![(
                WarmupLane::ThirdParty,
                WarmupAttemptOutcome::Skipped(WarmupSkipReason::QuotaGroupUnavailable)
            )]
        );
    }

    #[tokio::test]
    async fn fire_now_third_party_lane_skips_when_every_target_window_absent() {
        let context = test_context_with_dispatcher(StatusCode::OK).await;
        let upstream = create_gemini_oauth_upstream(
            context.storage.as_ref(),
            context.aead.as_ref(),
            cc_lb_oauth_protocol::GeminiOAuthProfile::Antigravity,
        )
        .await;
        context
            .storage
            .record_subscription_quota_samples(&[
                quota_sample(
                    upstream.id,
                    SubscriptionQuotaWindow::ThirdPartyFiveHour,
                    SubscriptionQuotaSampleKind::Absent,
                ),
                quota_sample(
                    upstream.id,
                    SubscriptionQuotaWindow::ThirdPartySevenDay,
                    SubscriptionQuotaSampleKind::Absent,
                ),
            ])
            .await
            .expect("quota samples record");

        let (status, body) =
            fire_now_response_for_lane(context.state.clone(), upstream.id, Some("third_party"))
                .await;

        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(body["reason"], "quota_group_unavailable");
        assert!(context.dispatched_lanes.lock().expect("lock").is_empty());

        // The primary lane is unaffected by third-party absence.
        let (status, body) =
            fire_now_response_for_lane(context.state.clone(), upstream.id, Some("primary")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["lane"], "primary");
        assert_eq!(
            *context.dispatched_lanes.lock().expect("lock"),
            vec![WarmupLane::Primary]
        );
    }

    #[tokio::test]
    async fn fire_now_third_party_lane_dispatches_antigravity_with_lane() {
        let context = test_context_with_dispatcher(StatusCode::OK).await;
        let upstream = create_gemini_oauth_upstream(
            context.storage.as_ref(),
            context.aead.as_ref(),
            cc_lb_oauth_protocol::GeminiOAuthProfile::Antigravity,
        )
        .await;
        // One reported window keeps the group eligible.
        context
            .storage
            .record_subscription_quota_samples(&[quota_sample(
                upstream.id,
                SubscriptionQuotaWindow::ThirdPartySevenDay,
                SubscriptionQuotaSampleKind::Absent,
            )])
            .await
            .expect("quota samples record");

        let (status, body) =
            fire_now_response_for_lane(context.state.clone(), upstream.id, Some("third_party"))
                .await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["fired"], true);
        assert_eq!(body["lane"], "third_party");
        assert_eq!(
            *context.dispatched_lanes.lock().expect("lock"),
            vec![WarmupLane::ThirdParty]
        );
        assert_eq!(
            context.recorded_attempts.lock().expect("lock")[0].0,
            WarmupLane::ThirdParty
        );
    }

    #[tokio::test]
    async fn fire_now_third_party_cycle_key_uses_lane_five_hour_reset() {
        let context = test_context_with_dispatcher(StatusCode::OK).await;
        let upstream = create_gemini_oauth_upstream(
            context.storage.as_ref(),
            context.aead.as_ref(),
            cc_lb_oauth_protocol::GeminiOAuthProfile::Antigravity,
        )
        .await;
        let mut gemini = quota_sample(
            upstream.id,
            SubscriptionQuotaWindow::GeminiFiveHour,
            SubscriptionQuotaSampleKind::Sample,
        );
        gemini.resets_at_unix_secs = Some(4_000_000_000);
        // Running windows (with usage) carry the lane's cycle key.
        gemini.utilization = Some(0.2);
        let mut third_party = quota_sample(
            upstream.id,
            SubscriptionQuotaWindow::ThirdPartyFiveHour,
            SubscriptionQuotaSampleKind::Sample,
        );
        third_party.resets_at_unix_secs = Some(4_000_000_777);
        third_party.utilization = Some(0.2);
        context
            .storage
            .record_subscription_quota_samples(&[gemini, third_party])
            .await
            .expect("quota samples record");

        let (status, body) =
            fire_now_response_for_lane(context.state.clone(), upstream.id, Some("third_party"))
                .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["cycle_key"], 4_000_000_777i64);

        let (status, body) =
            fire_now_response_for_lane(context.state.clone(), upstream.id, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["lane"], "primary");
        assert_eq!(body["cycle_key"], 4_000_000_000i64);
    }

    #[tokio::test]
    async fn fire_now_anthropic_dispatches_even_when_both_windows_absent() {
        let context = test_context_with_dispatcher(StatusCode::OK).await;
        let upstream =
            create_oauth_upstream(context.storage.as_ref(), context.aead.as_ref(), true, None)
                .await;
        context
            .storage
            .record_subscription_quota_samples(&[
                quota_sample(
                    upstream.id,
                    SubscriptionQuotaWindow::FiveHour,
                    SubscriptionQuotaSampleKind::Absent,
                ),
                quota_sample(
                    upstream.id,
                    SubscriptionQuotaWindow::SevenDay,
                    SubscriptionQuotaSampleKind::Absent,
                ),
            ])
            .await
            .expect("quota samples record");

        let (status, body) = fire_now_response(context.state.clone(), upstream.id).await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["fired"], true);
        assert_eq!(body["lane"], "primary");
        assert_eq!(
            *context.dispatched_lanes.lock().expect("lock"),
            vec![WarmupLane::Primary]
        );
    }

    async fn create_gemini_oauth_upstream(
        storage: &TestStorage,
        aead: &AeadService,
        profile: cc_lb_oauth_protocol::GeminiOAuthProfile,
    ) -> UpstreamRecord {
        let id = Uuid::new_v4();
        let bundle = OAuthTokenBundle {
            oauth_profile: profile,
            access_token: "test-access-token".to_owned(),
            refresh_token: "test-refresh-token".to_owned(),
            expires_at_unix_secs: u64::MAX / 2,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            account_id: None,
            project_id: Some("test-project".to_owned()),
            scopes: Vec::new(),
            never_refresh: false,
            muse: None,
        };
        let tokens = AeadEncryptedField::<OAuthTokenBundle>::encrypt(aead, &bundle, id.as_bytes())
            .expect("token encryption succeeds");
        storage
            .create(UpstreamCreate {
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                id,
                name: format!("gemini-{}", Uuid::new_v4().simple()),
                kind: UpstreamKind::GeminiOauth,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: Some(OAuthTokensCreate {
                    tokens,
                    never_refresh: false,
                }),
                warmup_enabled: true,
                warmup_dialect_plugin: None,
                workspace_id: None,
                api_key_access: None,
            })
            .await
            .expect("upstream create succeeds")
    }

    fn quota_sample(
        upstream_id: Uuid,
        window: SubscriptionQuotaWindow,
        sample_kind: SubscriptionQuotaSampleKind,
    ) -> SubscriptionQuotaSample {
        let observed_at_unix_millis =
            u64::try_from(cc_lb_clock::unix_millis(std::time::SystemTime::now()))
                .expect("now fits u64");
        SubscriptionQuotaSample {
            upstream_id,
            window,
            source: cc_lb_storage_api::SubscriptionQuotaSource::Api,
            sample_kind,
            observed_at_unix_millis,
            sample_id: Uuid::new_v4(),
            utilization: (sample_kind == SubscriptionQuotaSampleKind::Sample).then_some(0.0),
            status: None,
            resets_at_unix_secs: None,
            surpassed_threshold: None,
            representative_claim: None,
            fallback_percentage: None,
            fallback_available: None,
            overage_in_use: None,
            overage_period_monthly_utilization: None,
            upgrade_paths: None,
            disabled_reason: None,
            extra_usage_enabled: None,
            extra_usage_monthly_limit: None,
            extra_usage_used_credits: None,
            credits: None,
            ingested_at_unix_millis: observed_at_unix_millis,
        }
    }

    #[tokio::test]
    async fn fire_now_returns_502_on_permanent_abandon() {
        let context = test_context_with_dispatcher(StatusCode::UNAUTHORIZED).await;
        let upstream =
            create_oauth_upstream(context.storage.as_ref(), context.aead.as_ref(), true, None)
                .await;

        let (status, body) = fire_now_response(context.state, upstream.id).await;

        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(body["fired"], false);
        assert_eq!(body["reason"], "auth_failed");
    }

    #[tokio::test]
    async fn fire_now_returns_503_on_transient() {
        let context = test_context_with_dispatcher(StatusCode::INTERNAL_SERVER_ERROR).await;
        let upstream =
            create_oauth_upstream(context.storage.as_ref(), context.aead.as_ref(), true, None)
                .await;

        let (status, body) = fire_now_response(context.state, upstream.id).await;

        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["fired"], false);
        assert_eq!(body["reason"], "upstream_5xx");
    }

    async fn test_context_with_dispatcher(status: StatusCode) -> TestContext {
        let mut context = test_context().await;
        context.state.warmup_dialect_dispatcher = Some(Arc::new(TestNativeDispatcher {
            status,
            lanes: context.dispatched_lanes.clone(),
        }));
        context
    }

    async fn test_context() -> TestContext {
        let dir = tempfile::tempdir().expect("storage dir");
        let database_url = format!("sqlite://{}", dir.path().join("upstreams.sqlite").display());
        let storage =
            cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(cc_lb_clock::SystemClock))
                .await
                .expect("storage opens");
        storage.initialize().await.expect("storage initializes");
        let storage = Arc::new(storage);
        let aead = Arc::new(AeadService::from_master_key([8; 32]));
        let warmup_port = TestWarmupPort::default();
        let recorded_attempts = warmup_port.recorded.clone();
        let state = AdminState {
            config_path: None,
            build: crate::AdminBuildInfo {
                git_sha: "test-git-sha",
                rustc: "test-rustc",
                profile: "test-profile",
                target: "test-target",
            },
            startup_config_overrides: Default::default(),
            storage: Some(storage.clone()),
            key_store: None,
            aead: aead.clone(),
            lifecycle: Some(crate::AdminPorts {
                warmup: Some(Arc::new(warmup_port)),
                ..crate::AdminPorts::default()
            }),
            lazy_refresher: None,
            runtime: None,
            data_dir: None,
            warmup_dialect_dispatcher: None,
            warmup_window_verifier: None,
            limit_reset_usage_refresh: None,
            dynamic_view: Arc::new(DynamicViewHolder::new(test_view())),
            config: Arc::new(Config::default()),
            dynamic_view_rebinder: None,
            scheduler: None,
            admin_auth: Arc::new(crate::auth::AdminAuthenticator::new(Vec::new())),
            start_time: std::time::Instant::now(),
            event_bus: None,
            storage_tail: crate::events::storage_tail_channel(),
            clock: Arc::new(cc_lb_clock::SystemClock),
            anthropic_org_api: cc_lb_control::anthropic_api_key::AnthropicOrgApi::production()
                .expect("production Anthropic origin parses"),
            post_commit_tracker: Default::default(),
        };
        TestContext {
            _dir: dir,
            state,
            storage,
            aead,
            recorded_attempts,
            dispatched_lanes: Arc::default(),
        }
    }

    fn test_view() -> Arc<DynamicView> {
        let principal_view = Arc::new(PrincipalView::from_db(&[], HashMap::new()));
        DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(TestSignerFactory))
            .principal_view(principal_view)
            .upstream_status_snapshot(Arc::new(UpstreamStatusSnapshot::default()))
            .build()
    }

    async fn create_api_key_upstream(
        storage: &TestStorage,
        warmup_enabled: bool,
    ) -> UpstreamRecord {
        storage
            .create(UpstreamCreate {
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                id: Uuid::new_v4(),
                name: format!("api-key-{}", Uuid::new_v4().simple()),
                kind: UpstreamKind::AnthropicApiKey,
                base_url: None,
                api_key_ciphertext: Some(vec![1, 2, 3]),
                oauth_tokens: None,
                warmup_enabled,
                warmup_dialect_plugin: None,
                workspace_id: None,
                api_key_access: None,
            })
            .await
            .expect("upstream create succeeds")
    }

    async fn create_oauth_upstream(
        storage: &TestStorage,
        aead: &AeadService,
        warmup_enabled: bool,
        base_url: Option<Url>,
    ) -> UpstreamRecord {
        create_oauth_upstream_with_plugin(storage, aead, warmup_enabled, base_url, None).await
    }

    async fn create_oauth_upstream_with_plugin(
        storage: &TestStorage,
        aead: &AeadService,
        warmup_enabled: bool,
        base_url: Option<Url>,
        warmup_dialect_plugin: Option<UpstreamWarmupDialectPlugin>,
    ) -> UpstreamRecord {
        let id = Uuid::new_v4();
        let bundle = OAuthTokenBundle {
            oauth_profile: Default::default(),
            access_token: "test-access-token".to_owned(),
            refresh_token: "test-refresh-token".to_owned(),
            expires_at_unix_secs: u64::MAX / 2,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            account_id: None,
            project_id: None,
            scopes: Vec::new(),
            never_refresh: false,
            muse: None,
        };
        let tokens = AeadEncryptedField::<OAuthTokenBundle>::encrypt(aead, &bundle, id.as_bytes())
            .expect("token encryption succeeds");
        storage
            .create(UpstreamCreate {
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                id,
                name: format!("oauth-{}", Uuid::new_v4().simple()),
                kind: UpstreamKind::AnthropicOauth,
                base_url,
                api_key_ciphertext: None,
                oauth_tokens: Some(OAuthTokensCreate {
                    tokens,
                    never_refresh: bundle.never_refresh,
                }),
                warmup_enabled,
                warmup_dialect_plugin,
                workspace_id: None,
                api_key_access: None,
            })
            .await
            .expect("upstream create succeeds")
    }

    fn test_admin_identity() -> AdminIdentity {
        AdminIdentity {
            authority: "test".to_owned(),
            subject: "upstream-unit-tests".to_owned(),
            kind: crate::auth::AdminActorKind::Service,
            provider_id: "test".to_owned(),
            email: None,
            display_name: None,
            groups: Vec::new(),
            expires_at_unix_secs: None,
            view_as_role: None,
        }
    }

    async fn fire_now_response(state: AdminState, upstream_id: Uuid) -> (StatusCode, Value) {
        fire_now_response_for_lane(state, upstream_id, None).await
    }

    async fn fire_now_response_for_lane(
        state: AdminState,
        upstream_id: Uuid,
        lane: Option<&str>,
    ) -> (StatusCode, Value) {
        let uri = match lane {
            Some(lane) => format!("/admin/v1/upstreams/{upstream_id}/warmup/fire-now?lane={lane}"),
            None => format!("/admin/v1/upstreams/{upstream_id}/warmup/fire-now"),
        };
        let response = router()
            .into_router()
            .with_state(state)
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(uri)
                    .extension(test_admin_identity())
                    .body(AxumBody::empty())
                    .expect("request builds"),
            )
            .await
            .expect("request completes");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body read succeeds");
        let body = serde_json::from_slice(&bytes).expect("response body is json");
        (status, body)
    }

    async fn create_upstream_response(context: &TestContext, body: Value) -> (StatusCode, Value) {
        write_upstream_response(context, Method::POST, "/admin/v1/upstreams", None, body).await
    }

    async fn write_upstream_response(
        context: &TestContext,
        method: Method,
        uri: &str,
        revision: Option<u64>,
        body: Value,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .extension(test_admin_identity());
        if let Some(revision) = revision {
            request = request.header(IF_MATCH, etag_value(revision).expect("etag"));
        }
        let response = router()
            .into_router()
            .with_state(context.state.clone())
            .oneshot(
                request
                    .body(AxumBody::from(body.to_string()))
                    .expect("request builds"),
            )
            .await
            .expect("request completes");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body read succeeds");
        let body = serde_json::from_slice(&bytes).expect("response is json");
        (status, body)
    }

    fn oauth_create_body(kind: &str, warmup_enabled: Option<bool>) -> Value {
        let mut body = json!({
            "name": format!("oauth-warmup-{kind}-{}", Uuid::new_v4().simple()),
            "kind": kind,
        });
        if let Some(warmup_enabled) = warmup_enabled {
            body["warmup_enabled"] = json!(warmup_enabled);
        }
        body
    }

    fn api_key_create_body(kind: &str, warmup_enabled: Option<bool>) -> Value {
        let mut body = json!({
            "name": format!("api-key-warmup-{kind}-{}", Uuid::new_v4().simple()),
            "kind": kind,
        });
        if let Some(warmup_enabled) = warmup_enabled {
            body["warmup_enabled"] = json!(warmup_enabled);
        }
        body
    }

    async fn spawn_warmup_server(status: StatusCode) -> (Url, tokio::task::JoinHandle<()>) {
        let app = Router::new().route(
            "/v1/messages",
            post(move || async move { status.into_response() }),
        );
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener binds");
        let addr = listener.local_addr().expect("local addr is available");
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("server runs");
        });
        let base_url = Url::parse(&format!("http://{addr}/")).expect("base URL parses");
        (base_url, server)
    }

    #[tokio::test]
    async fn spec_routes_reject_credentials_and_api_key_install_bumps_revision() {
        let context = test_context().await;
        for (field, value) in [
            ("api_key_value", json!("test-api-key")),
            (
                "oauth_token_bundle",
                json!({"access_token": "test-access-token"}),
            ),
            ("oauth_tokens", json!({"access_token": "test-access-token"})),
            ("google_credential", json!("test-google-credential")),
        ] {
            for value in [value, Value::Null] {
                let name = "spec-route-rejects-credentials";
                let mut body = json!({"name": name, "kind": "xai_oauth"});
                body[field] = value;
                let (status, rejected) = create_upstream_response(&context, body).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
                assert_eq!(rejected["field"], field);
                assert!(context.storage.get_by_name(name).await.unwrap().is_none());
            }
        }

        let (status, shell) =
            create_upstream_response(&context, api_key_create_body("xai_api_key", None)).await;
        assert_eq!(status, StatusCode::CREATED, "{shell}");
        let id: Uuid = serde_json::from_value(shell["id"].clone()).unwrap();
        let uri = format!("/admin/v1/upstreams/{id}");
        let before = context.storage.get_by_id(id).await.unwrap().unwrap();
        assert!(before.api_key_ciphertext.is_none());
        for method in [Method::PUT, Method::PATCH] {
            for field in [
                "api_key_value",
                "oauth_token_bundle",
                "oauth_tokens",
                "google_credential",
            ] {
                let mut body = json!({"name": "must-not-change"});
                body[field] = Value::Null;
                let (status, rejected) = write_upstream_response(
                    &context,
                    method.clone(),
                    &uri,
                    Some(before.revision),
                    body,
                )
                .await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
                assert_eq!(rejected["field"], field);
                assert_eq!(
                    context.storage.get_by_id(id).await.unwrap().unwrap(),
                    before
                );
            }
        }
        let (status, installed) = install_test_key(&context, &shell).await;
        assert_eq!(status, StatusCode::OK, "{installed}");
        assert!(!installed.to_string().contains("test-api-key"));
        assert_eq!(installed["spec_revision"], before.revision + 1);
        let after = context.storage.get_by_id(id).await.unwrap().unwrap();
        assert_eq!(
            context
                .aead
                .decrypt(after.api_key_ciphertext.as_deref().unwrap(), id.as_bytes())
                .unwrap(),
            b"test-api-key"
        );
        let (status, rejected) = install_test_key(&context, &shell).await;
        assert_eq!(status, StatusCode::CONFLICT, "{rejected}");
        assert_eq!(context.storage.get_by_id(id).await.unwrap().unwrap(), after);

        for kind in [
            "anthropic_oauth",
            "openai_oauth",
            "gemini_oauth",
            "xai_oauth",
            "muse_oauth",
        ] {
            let (status, shell) =
                create_upstream_response(&context, oauth_create_body(kind, None)).await;
            assert_eq!(status, StatusCode::CREATED, "{shell}");
            let id = serde_json::from_value(shell["id"].clone()).unwrap();
            let record = context.storage.get_by_id(id).await.unwrap().unwrap();
            assert!(record.oauth_credentials.is_none());
        }
    }

    async fn install_test_key(context: &TestContext, shell: &Value) -> (StatusCode, Value) {
        let id = shell["id"].as_str().unwrap();
        let revision = shell["spec_revision"].as_u64().unwrap();
        write_upstream_response(
            context,
            Method::PUT,
            &format!("/admin/v1/upstreams/{id}/api-key"),
            Some(revision),
            json!({"api_key_value": "test-api-key", "skip_preflight": true}),
        )
        .await
    }

    #[tokio::test]
    async fn metadata_refresh_uses_only_a_stored_fresh_token() {
        let mut context = test_context().await;
        let now = 1_700_000_000;
        context.state.clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(now));
        let upstream =
            create_oauth_upstream(context.storage.as_ref(), &context.aead, false, None).await;
        let id = upstream.id;
        let mut revision = upstream.revision;
        for (expires_at, stale) in [(now - 1, true), (now + 60, true), (now + 61, false)] {
            let mut bundle = decrypt_oauth_bundle(&context.state, &upstream).unwrap();
            bundle.expires_at_unix_secs = expires_at;
            bundle.access_token = "existing-access-token".to_owned();
            let ciphertext = AeadEncryptedField::<OAuthTokenBundle>::encrypt(
                &context.aead,
                &bundle,
                id.as_bytes(),
            )
            .unwrap();
            let before = context
                .storage
                .store_oauth_tokens(id, revision, ciphertext, false)
                .await
                .unwrap();
            revision = before.revision;
            let result = refresh_subscription_metadata(
                context.state.clone(),
                id,
                test_admin_identity(),
                |requested_id, access_token, _user_agent, _clock| async move {
                    assert!(
                        !stale,
                        "a stale credential must not reach the metadata provider"
                    );
                    assert_eq!(requested_id, id);
                    assert_eq!(access_token, "existing-access-token");
                    MetadataRefreshRecords {
                        subscription_metadata_record: UpstreamSubscriptionMetadataRecord {
                            upstream_id: id,
                            organization_uuid: None,
                            organization_role: Some("member".to_owned()),
                            workspace_role: None,
                            observed_at_unix_millis: i64::try_from(now * 1000).unwrap(),
                            last_error: None,
                            raw_roles: None,
                            account_email: None,
                            raw_bootstrap: None,
                        },
                        organization_metadata_record: None,
                    }
                },
            )
            .await;
            if stale {
                let error = result.unwrap_err();
                assert_eq!(error.status(), StatusCode::CONFLICT);
                let (status, body) = write_upstream_response(
                    &context,
                    Method::POST,
                    &format!("/admin/v1/upstreams/{id}/subscription-metadata/refresh"),
                    None,
                    json!({}),
                )
                .await;
                assert_eq!(status, StatusCode::CONFLICT, "{body}");
                assert_eq!(body["error"], "stale_oauth_credential");
                assert!(
                    storage(&context.state)
                        .unwrap()
                        .get_upstream_subscription_metadata(id)
                        .await
                        .unwrap()
                        .is_none()
                );
            } else {
                let Json(response) = result.unwrap();
                assert_eq!(
                    response
                        .subscription_metadata
                        .unwrap()
                        .organization_role
                        .as_deref(),
                    Some("member"),
                );
            }
            let after = context.storage.get_by_id(id).await.unwrap().unwrap();
            assert_eq!(after.oauth_credentials, before.oauth_credentials);
            assert_eq!(after.oauth_token_generation, before.oauth_token_generation);
        }
    }

    struct ClaimRefresher {
        storage: Arc<TestStorage>,
        token: cc_lb_aead::EncryptedOAuthTokens,
        revision: u64,
        calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl cc_lb_signer_anthropic_oauth::LazyRefreshHandle for ClaimRefresher {
        async fn refresh_one(
            &self,
            id: Uuid,
        ) -> Result<(), cc_lb_signer_anthropic_oauth::LazyRefreshError> {
            self.calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.storage
                .store_oauth_tokens(id, self.revision, self.token.clone(), false)
                .await
                .expect("store refreshed claim token");
            Ok(())
        }
    }

    #[tokio::test]
    async fn limit_reset_claim_still_refreshes_a_near_expiry_token() {
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        const RENEWED: &str = "fixture-renewed-access-token";

        let provider = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/oauth/profile"))
            .and(header("authorization", format!("Bearer {RENEWED}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "account": {"uuid": "fixture-account"},
                "organization": {"uuid": "fixture-org"},
            })))
            .expect(1)
            .mount(&provider)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/organizations/fixture-org/reset_rate_limits"))
            .and(header("authorization", format!("Bearer {RENEWED}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "result": "reset", "cleared": ["five_hour"], "resets_left": 0,
            })))
            .expect(1)
            .mount(&provider)
            .await;

        let mut context = test_context().await;
        let now = 1_700_000_000;
        context.state.clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(now));
        let upstream = create_oauth_upstream(
            context.storage.as_ref(),
            &context.aead,
            false,
            Some(Url::parse(&provider.uri()).unwrap()),
        )
        .await;
        let id = upstream.id;
        let mut bundle = decrypt_oauth_bundle(&context.state, &upstream).unwrap();
        bundle.expires_at_unix_secs = now + 30;
        bundle.never_refresh = false;
        let near_expiry =
            AeadEncryptedField::encrypt(&context.aead, &bundle, id.as_bytes()).unwrap();
        let before = context
            .storage
            .store_oauth_tokens(id, upstream.revision, near_expiry, false)
            .await
            .unwrap();
        bundle.access_token = RENEWED.to_owned();
        bundle.expires_at_unix_secs = now + 3600;
        let refresher = Arc::new(ClaimRefresher {
            storage: context.storage.clone(),
            token: AeadEncryptedField::encrypt(&context.aead, &bundle, id.as_bytes()).unwrap(),
            revision: before.revision,
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        context.state.lazy_refresher = Some(refresher.clone());

        let (status, body) = write_upstream_response(
            &context,
            Method::POST,
            &format!("/admin/v1/upstreams/{id}/limit-resets/claim"),
            None,
            json!({
                "account_id": "fixture-account",
                "organization_id": "fixture-org",
                "grant_id": "fixture-grant",
                "request_id": Uuid::new_v4(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"], "reset");
        assert_eq!(
            refresher.calls.load(std::sync::atomic::Ordering::Relaxed),
            1
        );
        let after = context.storage.get_by_id(id).await.unwrap().unwrap();
        assert_eq!(
            after.oauth_token_generation,
            before.oauth_token_generation + 1
        );
        assert_eq!(
            decrypt_oauth_bundle(&context.state, &after)
                .unwrap()
                .access_token,
            RENEWED
        );
    }

    #[tokio::test]
    async fn muse_rejects_unsupported_fields_and_wif() {
        let context = test_context().await;
        for (kind, rejected_fields) in [
            (
                "muse_api_key",
                vec![
                    ("warmup_enabled", json!(true), "warmup_unsupported_kind"),
                    ("project_id", json!("project"), "unexpected_project_id"),
                ],
            ),
            (
                "muse_oauth",
                vec![("project_id", json!("project"), "unexpected_project_id")],
            ),
        ] {
            for (field, value, error) in rejected_fields {
                let name = format!("rejected-{kind}-{field}");
                let mut body = json!({"name": name, "kind": kind});
                body[field] = value;
                let (status, rejected) = create_upstream_response(&context, body).await;
                assert_eq!(
                    status,
                    StatusCode::BAD_REQUEST,
                    "{kind} {field}: {rejected}"
                );
                assert_eq!(rejected["error"], error, "{kind} {field}: {rejected}");
                assert!(context.storage.get_by_name(&name).await.unwrap().is_none());
            }
        }
        for body in [
            json!({"name": "muse-workspace", "kind": "muse_api_key", "workspace_id": "wrkspc_01"}),
            json!({"name": "muse-wif", "kind": "muse_api_key", "credential_mode": "wif"}),
        ] {
            let (status, rejected) = create_upstream_response(&context, body.clone()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
            let name = body["name"].as_str().unwrap();
            assert!(context.storage.get_by_name(name).await.unwrap().is_none());
        }
    }

    /// Serves `GET /v1/models` and `POST /v1/messages/count_tokens` and records
    /// every request, so a generation call would show up in the log.
    async fn muse_probe_server(
        models: (StatusCode, Value),
        count_tokens: Arc<std::sync::Mutex<(StatusCode, Value)>>,
    ) -> (
        String,
        Arc<std::sync::Mutex<Vec<String>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = calls.clone();
        let app = Router::new().fallback(move |request: Request<AxumBody>| {
            let call = format!("{} {}", request.method(), request.uri().path());
            log.lock().unwrap().push(call.clone());
            let (status, body) = match call.as_str() {
                "GET /v1/models" => models.clone(),
                "POST /v1/messages/count_tokens" => count_tokens.lock().unwrap().clone(),
                _ => (StatusCode::INTERNAL_SERVER_ERROR, Value::Null),
            };
            async move {
                assert_eq!(request.headers()["authorization"], "Bearer test-api-key");
                for header in ["x-client-id", "x-tbh-session-id", "user-agent"] {
                    assert!(!request.headers().contains_key(header), "{header}");
                }
                (status, Json(body))
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}/", listener.local_addr().expect("address"));
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve");
        });
        (base, calls, server)
    }

    async fn post_preflight(context: &TestContext, uri: &str, body: Value) -> Value {
        let (status, body) = write_upstream_response(context, Method::POST, uri, None, body).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    #[tokio::test]
    async fn muse_preflight_classifies_keys_without_any_generation_request() {
        let models = || {
            (
                StatusCode::OK,
                json!({"object": "list", "data": [
                    {"id": "muse-image-1"}, {"id": "muse-voice-1"}, {"id": "muse-spark-1.3"},
                ]}),
            )
        };
        let error = |status, error_type: &str, code: Value| {
            (
                status,
                json!({"error": {"message": "refused", "type": error_type, "code": code}}),
            )
        };
        let unused = (StatusCode::INTERNAL_SERVER_ERROR, Value::Null);
        for (models, counted, verdict, inference, call_count) in [
            (
                models(),
                (StatusCode::OK, json!({"input_tokens": 1})),
                "ok",
                "ok",
                2,
            ),
            (
                models(),
                error(
                    StatusCode::FORBIDDEN,
                    "permission_error",
                    json!("client_attestation_denied"),
                ),
                "ok",
                "subscription_only",
                2,
            ),
            (
                models(),
                error(
                    StatusCode::TOO_MANY_REQUESTS,
                    "rate_limit_error",
                    json!("rate_limit_exceeded"),
                ),
                "ok",
                "ok_limited",
                2,
            ),
            (
                models(),
                error(
                    StatusCode::NOT_FOUND,
                    "invalid_request_error",
                    json!("model_not_found"),
                ),
                "ok",
                "unverified",
                2,
            ),
            (
                models(),
                error(
                    StatusCode::PAYMENT_REQUIRED,
                    "billing_error",
                    json!("billing_not_configured"),
                ),
                "rejected",
                "denied",
                2,
            ),
            (
                error(
                    StatusCode::UNAUTHORIZED,
                    "authentication_error",
                    json!("invalid_api_key"),
                ),
                unused.clone(),
                "rejected",
                "denied",
                1,
            ),
            (
                (StatusCode::BAD_GATEWAY, Value::Null),
                unused.clone(),
                "unreachable",
                "unverified",
                1,
            ),
        ] {
            let context = test_context().await;
            let (base, calls, server) =
                muse_probe_server(models, Arc::new(std::sync::Mutex::new(counted))).await;
            let body = post_preflight(
                &context,
                PREFLIGHT_ROUTE,
                json!({"api_key_value": "test-api-key", "kind": "muse_api_key", "base_url": base}),
            )
            .await;
            server.abort();
            assert_eq!(body["verdict"], verdict, "{body}");
            assert_eq!(body["capabilities"]["inference"], inference, "{body}");
            let calls = calls.lock().unwrap();
            assert_eq!(calls.len(), call_count, "{calls:?}");
            assert_eq!(calls[0], "GET /v1/models");
            assert!(
                calls[1..]
                    .iter()
                    .all(|call| call == "POST /v1/messages/count_tokens"),
                "{calls:?}"
            );
        }
    }

    #[tokio::test]
    async fn muse_recheck_clears_an_invalid_stop_and_keeps_the_subscription_mark() {
        use cc_lb_storage_api::{ApiKeyInference, UpstreamHealthStateStore as _};

        let context = test_context().await;
        let denied = json!({"error": {
            "message": "refused",
            "type": "permission_error",
            "code": "client_attestation_denied",
        }});
        let counted = Arc::new(std::sync::Mutex::new((StatusCode::FORBIDDEN, denied)));
        let (base, calls, server) = muse_probe_server(
            (
                StatusCode::OK,
                json!({"object": "list", "data": [{"id": "muse-spark-1.3"}]}),
            ),
            counted.clone(),
        )
        .await;
        let (status, shell) =
            create_upstream_response(&context, api_key_create_body("muse_api_key", None)).await;
        assert_eq!(status, StatusCode::CREATED, "{shell}");
        let id = shell["id"].as_str().expect("upstream id");
        let (status, installed) = write_upstream_response(
            &context,
            Method::PUT,
            &format!("/admin/v1/upstreams/{id}/api-key"),
            shell["spec_revision"].as_u64(),
            json!({"api_key_value": "test-api-key", "base_url": base, "skip_preflight": true}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{installed}");
        let id: Uuid = id.parse().expect("uuid");
        let record = context.storage.get_by_id(id).await.unwrap().unwrap();
        assert!(
            context
                .storage
                .record_api_key_stop(&cc_lb_storage_api::ApiKeyStop {
                    upstream_id: id,
                    revision: record.revision,
                    billing_identity_revision: record.billing_identity_revision,
                    reason: cc_lb_storage_api::ApiKeyStopReason::Invalid,
                    billing_kind: None,
                    model: String::new(),
                    generation: Uuid::new_v4(),
                    failures: 0,
                })
                .await
                .unwrap()
        );

        let recheck = format!("/admin/v1/upstreams/{id}/preflight");
        let first = post_preflight(&context, &recheck, Value::Null).await;
        assert_eq!(first["verdict"], "ok", "{first}");
        assert_eq!(first["capabilities"]["inference"], "subscription_only");
        assert!(
            context
                .storage
                .list_api_key_stops()
                .await
                .unwrap()
                .is_empty()
        );

        // A free check that succeeds cannot withdraw Meta's refusal.
        *counted.lock().unwrap() = (StatusCode::OK, json!({"input_tokens": 1}));
        let second = post_preflight(&context, &recheck, Value::Null).await;
        assert_eq!(second["capabilities"]["inference"], "subscription_only");
        let details = context
            .storage
            .get_api_key_details(id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            details.capabilities.inference,
            ApiKeyInference::SubscriptionOnly
        );
        assert!(details.verified);
        assert_eq!(details.last_error, None);
        server.abort();
        assert!(
            calls.lock().unwrap().iter().all(|call| {
                call == "GET /v1/models" || call == "POST /v1/messages/count_tokens"
            })
        );
    }

    #[tokio::test]
    async fn xai_preflight_checks_discovery_and_responses_without_storing_output() {
        for (status, failure, limit, expected_verdict) in [
            (StatusCode::OK, json!({}), "10", "ok"),
            (
                StatusCode::FORBIDDEN,
                json!({"code": "personal-team-blocked:spending-limit"}),
                "10",
                "rejected",
            ),
            (StatusCode::TOO_MANY_REQUESTS, json!({}), "0", "rejected"),
            (
                StatusCode::TOO_MANY_REQUESTS,
                json!({"code":"resource-exhausted","error":"Requests per Minute (actual/limit): 0/0\nYour rate limit tier is determined based on your historical API spend."}),
                "10",
                "rejected",
            ),
            (
                StatusCode::TOO_MANY_REQUESTS,
                json!({"code":"resource-exhausted","error":"Requests per Minute (actual/limit): 10/10"}),
                "10",
                "ok",
            ),
            (
                StatusCode::BAD_REQUEST,
                json!({"code": "invalid-argument", "error": "Incorrect API key provided."}),
                "10",
                "rejected",
            ),
        ] {
            let context = test_context().await;
            let app = Router::new()
                .route(
                    "/v1/models",
                    get(|| async { Json(json!({"data": [{"id": "grok-test"}]})) }),
                )
                .route(
                    "/v1/responses",
                    post(move |headers: HeaderMap, Json(body): Json<Value>| {
                        let failure = failure.clone();
                        async move {
                            assert_eq!(headers["authorization"], "Bearer test-api-key");
                            assert_eq!(body["model"], "grok-test");
                            assert_eq!(body["store"], false);
                            (
                                status,
                                [("x-ratelimit-limit-requests", limit)],
                                Json(failure),
                            )
                        }
                    }),
                );
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let base = format!("http://{}/", listener.local_addr().expect("address"));
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.expect("serve");
            });
            let response = router().into_router().with_state(context.state.clone()).oneshot(
                Request::builder().method(Method::POST).uri(PREFLIGHT_ROUTE)
                    .header("content-type", "application/json")
                    .extension(test_admin_identity())
                    .body(AxumBody::from(json!({"api_key_value": "test-api-key", "kind": "xai_api_key", "base_url": base}).to_string()))
                    .expect("request"),
            ).await.expect("response");
            let bytes = to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("body");
            let body: Value = serde_json::from_slice(&bytes).expect("JSON");
            let (status_code, shell) =
                create_upstream_response(&context, api_key_create_body("xai_api_key", None)).await;
            assert_eq!(status_code, StatusCode::CREATED, "{shell}");
            let id = shell["id"].as_str().expect("upstream id");
            let (status_code, created) = write_upstream_response(
                &context,
                Method::PUT,
                &format!("/admin/v1/upstreams/{id}/api-key"),
                shell["spec_revision"].as_u64(),
                json!({"api_key_value": "test-api-key", "base_url": base, "skip_preflight": true}),
            )
            .await;
            assert_eq!(status_code, StatusCode::OK, "{created}");
            let id = created["id"].as_str().expect("upstream id");
            let rechecked = router()
                .into_router()
                .with_state(context.state.clone())
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri(format!("/admin/v1/upstreams/{id}/preflight"))
                        .extension(test_admin_identity())
                        .body(AxumBody::empty())
                        .expect("request"),
                )
                .await
                .expect("recheck");
            let bytes = to_bytes(rechecked.into_body(), usize::MAX)
                .await
                .expect("recheck body");
            let rechecked: Value = serde_json::from_slice(&bytes).expect("JSON");
            server.abort();
            assert_eq!(rechecked["verdict"], expected_verdict, "{rechecked}");
            assert_eq!(body["verdict"], expected_verdict, "{body}");
            if matches!(
                status,
                StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS
            ) && expected_verdict == "rejected"
            {
                assert_eq!(body["detail"], "API key is not funded on api.x.ai");
            }
        }
    }

    #[tokio::test]
    async fn xai_preflight_distinguishes_media_only_catalog_from_invalid_discovery_payload() {
        use axum::body::Bytes;
        use std::sync::atomic::{AtomicUsize, Ordering};

        for (discovery_body, content_type, expected_verdict, expected_inference) in [
            (
                br#"{"data":[{"id":"grok-imagine-image"},{"id":"grok-imagine-video"}]}"#.as_slice(),
                "application/json",
                "ok",
                "unverified",
            ),
            (
                b"<html><body>fallback page</body></html>".as_slice(),
                "text/html",
                "unreachable",
                "unverified",
            ),
            (
                b"{not-valid-json".as_slice(),
                "application/json",
                "unreachable",
                "unverified",
            ),
            (
                br#"{"ok":true}"#.as_slice(),
                "application/json",
                "unreachable",
                "unverified",
            ),
        ] {
            let context = test_context().await;
            let response_probes = Arc::new(AtomicUsize::new(0));
            let response_probes_clone = Arc::clone(&response_probes);
            let app = Router::new()
                .route(
                    "/v1/models",
                    get(move || async move {
                        (
                            StatusCode::OK,
                            [("content-type", content_type)],
                            Bytes::from_static(discovery_body),
                        )
                    }),
                )
                .route(
                    "/v1/responses",
                    post(move || {
                        let counter = Arc::clone(&response_probes_clone);
                        async move {
                            counter.fetch_add(1, Ordering::Relaxed);
                            (StatusCode::OK, Json(json!({})))
                        }
                    }),
                );
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let base = format!("http://{}/", listener.local_addr().expect("address"));
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.expect("serve");
            });
            let response = router()
                .into_router()
                .with_state(context.state.clone())
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri(PREFLIGHT_ROUTE)
                        .header("content-type", "application/json")
                        .extension(test_admin_identity())
                        .body(AxumBody::from(
                            json!({
                                "api_key_value": "test-api-key",
                                "kind": "xai_api_key",
                                "base_url": base,
                            })
                            .to_string(),
                        ))
                        .expect("request"),
                )
                .await
                .expect("response");
            server.abort();
            let bytes = to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("body");
            let body: Value = serde_json::from_slice(&bytes).expect("JSON");
            assert_eq!(body["verdict"], expected_verdict, "{body}");
            assert_eq!(
                body["capabilities"]["inference"], expected_inference,
                "{body}"
            );
            assert_eq!(
                response_probes.load(Ordering::Relaxed),
                0,
                "neither media-only nor invalid discovery should probe /v1/responses"
            );
        }
    }

    #[tokio::test]
    async fn fire_now_with_dialect_plugin_returns_502_when_runtime_unavailable() {
        let context = test_context().await;
        let (base_url, server) = spawn_warmup_server(StatusCode::OK).await;
        let plugin = UpstreamWarmupDialectPlugin {
            wasm_registry_id: Uuid::new_v4(),
            config: serde_json::Value::Null,
            wire_version: Some(1),
        };
        let upstream = create_oauth_upstream_with_plugin(
            context.storage.as_ref(),
            context.aead.as_ref(),
            true,
            Some(base_url),
            Some(plugin),
        )
        .await;

        let (status, body) = fire_now_response(context.state, upstream.id).await;

        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(body["fired"], false);
        assert_eq!(body["reason"], "dialect_plugin_failed");
        server.abort();
    }

    #[tokio::test]
    async fn create_upstream_defaults_warmup_enabled_for_all_oauth_kinds() {
        for kind in ["anthropic_oauth", "openai_oauth", "gemini_oauth"] {
            let context = test_context().await;
            let (status, body) =
                create_upstream_response(&context, oauth_create_body(kind, None)).await;

            assert_eq!(status, StatusCode::CREATED, "{kind}");
            assert_eq!(body["warmup_enabled"], true, "{kind}");
            let upstream_id: Uuid = body["id"]
                .as_str()
                .expect("id is a string")
                .parse()
                .expect("id is a uuid");
            let stored = context
                .storage
                .get_by_id(upstream_id)
                .await
                .expect("read succeeds")
                .expect("upstream exists");
            assert!(stored.warmup_enabled, "{kind}");
            assert!(
                stored.oauth_credentials.is_none(),
                "{kind}: a spec create does not install credentials"
            );
        }
    }

    #[tokio::test]
    async fn muse_subscription_warmup_is_opt_in() {
        for (requested, expected) in [(None, false), (Some(false), false), (Some(true), true)] {
            let context = test_context().await;
            let (status, body) =
                create_upstream_response(&context, oauth_create_body("muse_oauth", requested))
                    .await;
            assert_eq!(status, StatusCode::CREATED, "{requested:?}: {body}");
            assert_eq!(body["warmup_enabled"], expected, "{requested:?}");
        }
    }

    #[tokio::test]
    async fn create_upstream_preserves_explicitly_disabled_warmup_for_all_oauth_kinds() {
        for kind in ["anthropic_oauth", "openai_oauth", "gemini_oauth"] {
            let context = test_context().await;
            let (status, body) =
                create_upstream_response(&context, oauth_create_body(kind, Some(false))).await;

            assert_eq!(status, StatusCode::CREATED, "{kind}");
            assert_eq!(body["warmup_enabled"], false, "{kind}");
            let upstream_id: Uuid = body["id"]
                .as_str()
                .expect("id is a string")
                .parse()
                .expect("id is a uuid");
            let stored = context
                .storage
                .get_by_id(upstream_id)
                .await
                .expect("read succeeds")
                .expect("upstream exists");
            assert!(!stored.warmup_enabled, "{kind}");
        }
    }

    #[tokio::test]
    async fn create_upstream_keeps_warmup_disabled_for_all_api_key_kinds_when_omitted_or_false() {
        for warmup_enabled in [None, Some(false)] {
            for kind in ["anthropic_api_key", "openai_api_key", "gemini_api_key"] {
                let context = test_context().await;
                let (status, body) =
                    create_upstream_response(&context, api_key_create_body(kind, warmup_enabled))
                        .await;

                assert_eq!(status, StatusCode::CREATED, "{kind} {warmup_enabled:?}");
                assert_eq!(body["warmup_enabled"], false, "{kind} {warmup_enabled:?}");
                let upstream_id: Uuid = body["id"]
                    .as_str()
                    .expect("id is a string")
                    .parse()
                    .expect("id is a uuid");
                let stored = context
                    .storage
                    .get_by_id(upstream_id)
                    .await
                    .expect("read succeeds")
                    .expect("upstream exists");
                assert!(!stored.warmup_enabled, "{kind} {warmup_enabled:?}");
            }
        }
    }

    #[tokio::test]
    async fn create_upstream_rejects_explicitly_enabled_warmup_for_all_api_key_kinds() {
        for kind in ["anthropic_api_key", "openai_api_key", "gemini_api_key"] {
            let context = test_context().await;
            let body = json!({
                "name": format!("api-key-warmup-rejected-{kind}"),
                "kind": kind,
                "warmup_enabled": true,
            });
            let (status, response_body) = create_upstream_response(&context, body).await;

            assert_eq!(status, StatusCode::BAD_REQUEST, "{kind}");
            assert_eq!(response_body["error"], "warmup_unsupported_kind", "{kind}");
        }
    }

    #[tokio::test]
    async fn install_api_key_binds_ciphertext_to_upstream_id() {
        let context = test_context().await;
        let (status, shell) =
            create_upstream_response(&context, api_key_create_body("anthropic_api_key", None))
                .await;
        assert_eq!(status, StatusCode::CREATED, "{shell}");
        let (status, body) = install_test_key(&context, &shell).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let upstream_id: Uuid = shell["id"]
            .as_str()
            .expect("id is a string")
            .parse()
            .expect("id is a uuid");
        let stored = context
            .storage
            .get_by_id(upstream_id)
            .await
            .expect("read succeeds")
            .expect("upstream exists");
        assert_eq!(body["spec_revision"].as_u64(), Some(stored.revision));
        let ciphertext = stored
            .api_key_ciphertext
            .as_deref()
            .expect("api-key ciphertext stored");
        let plaintext = context
            .aead
            .decrypt(ciphertext, upstream_id.as_bytes())
            .expect("ciphertext decrypts under the upstream id");
        assert_eq!(plaintext, b"test-api-key");
        assert!(
            context
                .aead
                .decrypt(ciphertext, stored.name.as_bytes())
                .is_err(),
            "ciphertext must not decrypt under the upstream name"
        );
    }

    #[tokio::test]
    async fn install_api_key_reports_null_last_apply_error() {
        let context = test_context().await;
        let (status, shell) =
            create_upstream_response(&context, api_key_create_body("anthropic_api_key", None))
                .await;
        assert_eq!(status, StatusCode::CREATED, "{shell}");
        let (status, body) = install_test_key(&context, &shell).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"].get("last_apply_error"), Some(&Value::Null));
        assert_eq!(
            body["status"].get("last_apply_at_unix_secs"),
            Some(&Value::Null)
        );
    }

    #[test]
    fn upstream_response_preserves_provider_oauth_reconnect_status() {
        for kind in [UpstreamKind::OpenaiOauth, UpstreamKind::GeminiOauth] {
            let mut record = UpstreamRecord {
                kind,
                last_apply_error: Some("status_401".to_owned()),
                last_apply_at_unix_secs: Some(1234),
                last_warmup_at_unix_secs: Some(5678),
                ..UpstreamRecord::default()
            };
            let response = upstream_response(&record, None);
            assert_eq!(
                response.status.last_apply_error.as_deref(),
                Some("status_401"),
                "{kind:?}"
            );
            assert_eq!(response.status.last_apply_at_unix_secs, Some(1234));
            assert_eq!(response.status.last_warmup_at_unix_secs, Some(5678));

            record.last_apply_error = Some("network".to_owned());
            let transient = upstream_response(&record, None);
            assert_eq!(
                transient.status.last_apply_error.as_deref(),
                Some("network")
            );
        }
    }

    #[tokio::test]
    async fn install_api_key_missing_secret_leaves_upstream_unchanged() {
        let context = test_context().await;
        let (status, shell) =
            create_upstream_response(&context, api_key_create_body("anthropic_api_key", None))
                .await;
        assert_eq!(status, StatusCode::CREATED, "{shell}");
        let id: Uuid = shell["id"].as_str().unwrap().parse().unwrap();
        let before = context.storage.get_by_id(id).await.unwrap().unwrap();
        let (status, error) = write_upstream_response(
            &context,
            Method::PUT,
            &format!("/admin/v1/upstreams/{id}/api-key"),
            Some(before.revision),
            json!({"api_key_value": "", "skip_preflight": true}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
        assert_eq!(error["error"], "missing_api_key");
        assert_eq!(
            context.storage.get_by_id(id).await.unwrap().unwrap(),
            before
        );
    }

    #[tokio::test]
    async fn update_warmup_enabled_bootstraps_when_currently_null() {
        let context = test_context().await;
        let upstream =
            create_oauth_upstream(context.storage.as_ref(), context.aead.as_ref(), false, None)
                .await;

        let response = router()
            .into_router()
            .with_state(context.state)
            .oneshot(
                Request::builder()
                    .method(Method::PATCH)
                    .uri(format!("/admin/v1/upstreams/{}", upstream.id))
                    .header("content-type", "application/json")
                    .header("if-match", format!("W/\"{}\"", upstream.revision))
                    .extension(test_admin_identity())
                    .body(AxumBody::from(r#"{"warmup_enabled":true}"#.to_owned()))
                    .expect("request builds"),
            )
            .await
            .expect("request completes");

        assert_eq!(response.status(), StatusCode::OK);
        let stored = context
            .storage
            .get_by_id(upstream.id)
            .await
            .expect("read succeeds")
            .expect("upstream exists");
        assert!(stored.warmup_enabled);
    }

    fn bootstrap_bundle(profile: cc_lb_oauth_protocol::GeminiOAuthProfile) -> OAuthTokenBundle {
        OAuthTokenBundle {
            oauth_profile: profile,
            access_token: "test-access-token".to_owned(),
            refresh_token: "test-refresh-token".to_owned(),
            expires_at_unix_secs: u64::MAX / 2,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            account_id: None,
            project_id: None,
            scopes: Vec::new(),
            never_refresh: false,
            muse: None,
        }
    }

    fn bootstrap_task_summary(
        tasks: &[SchedulerPushTask<AdaptiveJob>],
    ) -> Vec<(String, WarmupLane, u64, Option<u64>)> {
        tasks
            .iter()
            .map(|task| {
                let AdaptiveJob::Warmup(job) = &task.args else {
                    panic!("expected warmup job");
                };
                (
                    task.idempotency_key.clone().expect("bootstrap key"),
                    job.lane,
                    job.cycle_key,
                    task.run_at_unix_secs,
                )
            })
            .collect()
    }

    #[test]
    fn warmup_bootstrap_tasks_seed_primary_only_for_single_lane_kinds() {
        let upstream_id =
            Uuid::parse_str("12345678-1234-5678-1234-567812345678").expect("uuid parses");
        let seed_secs = 1_800_000_000;
        let antigravity = bootstrap_bundle(cc_lb_oauth_protocol::GeminiOAuthProfile::Antigravity);

        for kind in [UpstreamKind::AnthropicOauth, UpstreamKind::OpenaiOauth] {
            for bundle in [None, Some(&antigravity)] {
                let tasks = warmup_bootstrap_tasks(kind, upstream_id, bundle, seed_secs);
                assert_eq!(
                    bootstrap_task_summary(&tasks),
                    vec![(
                        "adaptive:warmup:12345678-1234-5678-1234-567812345678:bootstrap:1800000000"
                            .to_owned(),
                        WarmupLane::Primary,
                        seed_secs,
                        Some(seed_secs),
                    )],
                    "{kind:?}"
                );
            }
        }
        assert!(
            warmup_bootstrap_tasks(UpstreamKind::AnthropicApiKey, upstream_id, None, seed_secs)
                .is_empty()
        );
    }

    #[test]
    fn warmup_bootstrap_tasks_seed_third_party_only_for_antigravity_gemini() {
        let upstream_id =
            Uuid::parse_str("12345678-1234-5678-1234-567812345678").expect("uuid parses");
        let seed_secs = 1_800_000_000;
        let primary = (
            "adaptive:warmup:12345678-1234-5678-1234-567812345678:bootstrap:1800000000".to_owned(),
            WarmupLane::Primary,
            seed_secs,
            Some(seed_secs),
        );
        let third_party = (
            "adaptive:warmup_third_party:12345678-1234-5678-1234-567812345678:bootstrap:1800000000"
                .to_owned(),
            WarmupLane::ThirdParty,
            seed_secs,
            Some(seed_secs),
        );

        let antigravity = bootstrap_bundle(cc_lb_oauth_protocol::GeminiOAuthProfile::Antigravity);
        let tasks = warmup_bootstrap_tasks(
            UpstreamKind::GeminiOauth,
            upstream_id,
            Some(&antigravity),
            seed_secs,
        );
        assert_eq!(
            bootstrap_task_summary(&tasks),
            vec![primary.clone(), third_party]
        );

        let gemini_cli = bootstrap_bundle(cc_lb_oauth_protocol::GeminiOAuthProfile::GeminiCli);
        let tasks = warmup_bootstrap_tasks(
            UpstreamKind::GeminiOauth,
            upstream_id,
            Some(&gemini_cli),
            seed_secs,
        );
        assert_eq!(bootstrap_task_summary(&tasks), vec![primary.clone()]);

        // An undecryptable credential never seeds the third-party lane.
        let tasks = warmup_bootstrap_tasks(UpstreamKind::GeminiOauth, upstream_id, None, seed_secs);
        assert_eq!(bootstrap_task_summary(&tasks), vec![primary]);
    }

    #[tokio::test]
    async fn update_warmup_enabled_rejects_when_oauth_credentials_missing() {
        let context = test_context().await;
        let upstream = context
            .storage
            .create(UpstreamCreate {
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                id: Uuid::new_v4(),
                name: format!("oauth-no-creds-{}", Uuid::new_v4().simple()),
                kind: UpstreamKind::AnthropicOauth,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                api_key_access: None,
            })
            .await
            .expect("create succeeds");
        assert!(upstream.oauth_credentials.is_none());

        let response = router()
            .into_router()
            .with_state(context.state)
            .oneshot(
                Request::builder()
                    .method(Method::PATCH)
                    .uri(format!("/admin/v1/upstreams/{}", upstream.id))
                    .header("content-type", "application/json")
                    .header("if-match", format!("W/\"{}\"", upstream.revision))
                    .extension(test_admin_identity())
                    .body(AxumBody::from(r#"{"warmup_enabled":true}"#.to_owned()))
                    .expect("request builds"),
            )
            .await
            .expect("request completes");

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body read succeeds");
        let body: Value = serde_json::from_slice(&bytes).expect("response is json");
        assert_eq!(body["error"], "warmup_requires_oauth_credentials");
        let stored = context
            .storage
            .get_by_id(upstream.id)
            .await
            .expect("read succeeds")
            .expect("upstream exists");
        assert!(!stored.warmup_enabled);
    }

    #[tokio::test]
    async fn fire_now_returns_400_when_oauth_credentials_missing() {
        let context = test_context().await;
        let upstream = context
            .storage
            .create(UpstreamCreate {
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                id: Uuid::new_v4(),
                name: format!("oauth-fire-no-creds-{}", Uuid::new_v4().simple()),
                kind: UpstreamKind::AnthropicOauth,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: None,
                warmup_enabled: true,
                warmup_dialect_plugin: None,
                workspace_id: None,
                api_key_access: None,
            })
            .await
            .expect("create succeeds");
        assert!(upstream.oauth_credentials.is_none());

        let response = router()
            .into_router()
            .with_state(context.state)
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!(
                        "/admin/v1/upstreams/{}/warmup/fire-now",
                        upstream.id
                    ))
                    .extension(test_admin_identity())
                    .body(AxumBody::empty())
                    .expect("request builds"),
            )
            .await
            .expect("request completes");

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body read succeeds");
        let body: Value = serde_json::from_slice(&bytes).expect("response is json");
        assert_eq!(body["fired"], false);
        assert_eq!(body["reason"], "oauth_credentials_missing");
    }

    #[test]
    fn next_fire_now_evaluation_preserves_earliest_target_when_response_omits_shorter_window() {
        let now = 1_800_000_000_i64;
        let now_ms = (now as u64) * 1_000;
        let five_hour_reset = now + 3_600;
        let weekly_reset = now + 6 * 86_400;
        let sample = |window, sample_kind, observed_at_ms, resets_at| SubscriptionQuotaSample {
            upstream_id: Uuid::nil(),
            window,
            source: cc_lb_storage_api::SubscriptionQuotaSource::Api,
            sample_kind,
            observed_at_unix_millis: observed_at_ms,
            sample_id: Uuid::nil(),
            utilization: Some(0.1),
            status: Some(cc_lb_storage_api::SubscriptionQuotaStatus::Allowed),
            resets_at_unix_secs: resets_at,
            surpassed_threshold: None,
            representative_claim: None,
            fallback_percentage: None,
            fallback_available: None,
            overage_in_use: None,
            overage_period_monthly_utilization: None,
            upgrade_paths: None,
            disabled_reason: None,
            extra_usage_enabled: None,
            extra_usage_monthly_limit: None,
            extra_usage_used_credits: None,
            credits: None,
            ingested_at_unix_millis: observed_at_ms,
        };
        let weekly_obs = [UnifiedQuotaObservation {
            window: SubscriptionQuotaWindow::SevenDay,
            resets_at_unix_secs: Some(weekly_reset as u64),
            ..UnifiedQuotaObservation::default()
        }];

        // Fresh 5h snapshot preserved when response reports only 7d.
        let latest_with_fresh_5h = [sample(
            SubscriptionQuotaWindow::FiveHour,
            cc_lb_storage_api::SubscriptionQuotaSampleKind::Sample,
            now_ms - 30_000,
            Some(five_hour_reset as u64),
        )];
        assert_eq!(
            next_fire_now_evaluation_secs(
                UpstreamKind::OpenaiOauth,
                WarmupLane::Primary,
                &latest_with_fresh_5h,
                &weekly_obs,
                now,
            ),
            five_hour_reset
        );

        // Stale 5h snapshot bounds fallback to now + 5h instead of 7d.
        let latest_with_stale_5h = [sample(
            SubscriptionQuotaWindow::FiveHour,
            cc_lb_storage_api::SubscriptionQuotaSampleKind::Sample,
            now_ms - 300_000,
            Some(five_hour_reset as u64),
        )];
        assert_eq!(
            next_fire_now_evaluation_secs(
                UpstreamKind::OpenaiOauth,
                WarmupLane::Primary,
                &latest_with_stale_5h,
                &weekly_obs,
                now,
            ),
            now + 5 * 3_600
        );

        // Explicitly absent 5h selects the reported 7d reset.
        let latest_with_absent_5h = [sample(
            SubscriptionQuotaWindow::FiveHour,
            cc_lb_storage_api::SubscriptionQuotaSampleKind::Absent,
            now_ms,
            None,
        )];
        assert_eq!(
            next_fire_now_evaluation_secs(
                UpstreamKind::OpenaiOauth,
                WarmupLane::Primary,
                &latest_with_absent_5h,
                &weekly_obs,
                now,
            ),
            weekly_reset
        );
    }
}
