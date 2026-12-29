use std::sync::Arc;
use std::time::Duration;

#[cfg(test)]
use axum::Router;
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use cc_lb_aead::{AeadEncryptedField, AeadService, EncryptedOAuthTokens, OAuthTokenBundle};
use cc_lb_config::{AnthropicOAuthConfig, AntigravityOAuthConfig, OpenAiOAuthConfig};
use cc_lb_control::anthropic_compat::{
    CLAUDE_CODE_STABLE_VERSION_FALLBACK, CLAUDE_CODE_STABLE_VERSION_KEY, claude_code_user_agent,
};
use cc_lb_control::anthropic_metadata::make_metadata_http_client;
use cc_lb_control::muse_subscription::{MuseBootstrap, metadata_record, quota_samples};
use cc_lb_control::xai_subscription::{XaiBootstrap, XaiSubscriptionObservation, xai_quota_fence};
use cc_lb_control::{AuditPayload, MetadataRefreshRecords, fetch_metadata_only};
use cc_lb_oauth_protocol::{
    OAuthAccountIdentity, XAI_OAUTH_CLIENT_ID, XAI_OAUTH_DEVICE_CODE_URL, XAI_OAUTH_DEVICE_GRANT,
    XAI_OAUTH_SCOPE, XAI_OAUTH_TOKEN_URL, gemini_identity_from_responses, gemini_identity_is_bound,
    oauth_account_from_bootstrap, openai_identity_from_token, parse_token_endpoint_response,
    xai_identity_from_token,
};
use cc_lb_scheduler::error::SchedulerError;
use cc_lb_scheduler::jobs::oauth_refresh::{OAuthRefreshJob, OAuthRefreshTimes};
use cc_lb_scheduler::jobs::oauth_usage_poll::OAuthUsagePollCronJob;
use cc_lb_scheduler::worker::{AdaptiveJob, CronJob, SchedulerPushTask};
use cc_lb_storage_api::upstream::{UpstreamKind, UpstreamWarmupDialectPlugin};
use cc_lb_storage_api::{
    AuditActorFields, OAuthCredentials, OAuthPkceStore, OAuthTokensCreate,
    OrganizationMetadataRecord, Storage, StorageError, StorageResult, StoredOAuthPkceFlow,
    UpstreamCreate, UpstreamRecord, UpstreamStore, UpstreamSubscriptionMetadataRecord, WarmupLane,
    validate_identifier,
};
use oauth2::{AuthUrl, ClientId, TokenUrl};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use super::add_dynamic_rebind_headers;
use super::post_commit::{PostCommitAborted, complete_after_commit, rebuild_after_audit_failure};
use crate::AdminState;
use crate::audit::{AdminAuditEvent, record_admin_audit};
use crate::auth::AdminIdentity;
use crate::oauth_pkce::{
    HyperOAuthHttpClient, LongLivedFallbackReason, OAuthTokenError, OAuthTokenMode,
    PkceExchangeOutcome, PkceHandshakeState, complete_pkce_flow, complete_pkce_form_flow,
    start_pkce_flow, start_pkce_flow_without_code,
};

mod muse;
pub(super) use muse::{prepare_muse_import, publish_muse_import};

const PKCE_FLOW_TTL_SECS: u64 = 900;

const METADATA_REFRESH_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_OAUTH_UPSTREAM_BASE_URL: &str = "https://api.anthropic.com";

pub(crate) fn router() -> crate::rbac::routes::ProtectedRouter {
    crate::rbac::routes::ProtectedRouter::new()
        .route("/admin/v1/oauth/draft/start", post(start_oauth_draft))
        .route("/admin/v1/oauth/draft/complete", post(complete_oauth_draft))
        .route(
            "/admin/v1/upstreams/from-oauth-draft",
            post(create_upstream_from_oauth_draft),
        )
        .route("/admin/v1/upstreams/{id}/oauth/start", post(start_oauth))
        .route(
            "/admin/v1/upstreams/{id}/oauth/complete",
            post(complete_oauth),
        )
        .route(
            "/admin/v1/upstreams/{id}/oauth/status",
            get(get_oauth_status),
        )
}

#[derive(Serialize)]
struct UpstreamOAuthStatusResponse {
    upstream_id: String,
    kind: UpstreamKind,
    has_credentials: bool,
    status: &'static str,
    expires_at_unix_secs: Option<u64>,
    refresh_token_present: bool,
    refresh_token_expires_at_unix_secs: Option<u64>,
    scopes: Vec<String>,
    /// `None` when there are no decryptable credentials.
    mode: Option<OAuthTokenMode>,
    can_refresh: bool,
    #[serde(flatten)]
    account_identity: OAuthAccountIdentity,
}

/// Inventory fields used by the reconnect classifier, without scopes or identity.
#[derive(Debug, Serialize)]
pub(super) struct OAuthReconnectProjection {
    has_credentials: bool,
    status: &'static str,
    expires_at_unix_secs: Option<u64>,
    refresh_token_present: bool,
    refresh_token_expires_at_unix_secs: Option<u64>,
    mode: Option<OAuthTokenMode>,
    can_refresh: bool,
}

impl OAuthReconnectProjection {
    fn unavailable(status: &'static str, has_credentials: bool) -> Self {
        Self {
            has_credentials,
            status,
            expires_at_unix_secs: None,
            refresh_token_present: false,
            refresh_token_expires_at_unix_secs: None,
            mode: None,
            can_refresh: false,
        }
    }

    fn from_bundle(bundle: &OAuthTokenBundle, now: u64) -> Self {
        Self {
            has_credentials: true,
            // A Muse key has no expiry; only a rejection ends it.
            status: if bundle.muse.is_none() && bundle.expires_at_unix_secs <= now {
                "expired"
            } else {
                "active"
            },
            expires_at_unix_secs: bundle.known_expires_at_unix_secs(),
            refresh_token_present: !bundle.refresh_token.is_empty(),
            // A stored refresh deadline cannot drive warnings for access-only grants.
            refresh_token_expires_at_unix_secs: if bundle.never_refresh {
                None
            } else {
                bundle.refresh_token_expires_at_unix_secs
            },
            mode: bundle
                .muse
                .is_none()
                .then(|| OAuthTokenMode::from_never_refresh(bundle.never_refresh)),
            can_refresh: !bundle.never_refresh,
        }
    }
}

fn read_oauth_bundle(
    state: &AdminState,
    upstream: &UpstreamRecord,
) -> Result<OAuthTokenBundle, OAuthReconnectProjection> {
    let Some(encrypted) = upstream.oauth_credentials.as_ref() else {
        return Err(OAuthReconnectProjection::unavailable("missing", false));
    };
    encrypted
        .decrypt(state.aead.as_ref(), upstream.id.as_bytes())
        .map_err(|error| {
            tracing::warn!(
                error = %error,
                upstream_id = %upstream.id,
                "upstream oauth credential decrypt failed"
            );
            OAuthReconnectProjection::unavailable("corrupted", true)
        })
}

pub(super) fn oauth_inventory_credential(
    state: &AdminState,
    upstream: &UpstreamRecord,
    now: u64,
) -> Option<(OAuthReconnectProjection, Option<OAuthTokenBundle>)> {
    if upstream.kind.credential_kind() != cc_lb_domain::CredentialKind::Oauth {
        return None;
    }
    Some(match read_oauth_bundle(state, upstream) {
        Ok(bundle) => (
            OAuthReconnectProjection::from_bundle(&bundle, now),
            Some(bundle),
        ),
        Err(projection) => (projection, None),
    })
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum OAuthProvider {
    #[default]
    Anthropic,
    Openai,
    Gemini,
    Xai,
    Muse,
}

impl OAuthProvider {
    /// Device-code providers whose one-use grant is polled under a flow lease.
    fn uses_leased_device_flow(self) -> bool {
        match self {
            Self::Xai | Self::Muse => true,
            Self::Anthropic | Self::Openai | Self::Gemini => false,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartRequest {
    #[serde(default)]
    provider: OAuthProvider,
    #[serde(default)]
    flow: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenAiFlow {
    DeviceCode,
    Browser,
}

fn parse_openai_flow(value: Option<&str>) -> Result<OpenAiFlow, ()> {
    match value.unwrap_or("device_code") {
        "device_code" => Ok(OpenAiFlow::DeviceCode),
        "browser" => Ok(OpenAiFlow::Browser),
        _ => Err(()),
    }
}

fn unsupported_flow_response() -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "unsupported_flow" })),
    )
        .into_response()
}
// `revision` is echoed so the frontend can refresh its cached `If-Match`
// before a cancel-cleanup DELETE. start_oauth does not currently mutate
// the upstream, but the contract stays correct if it ever does.
#[derive(Serialize)]
struct StartResponse {
    authorize_url: Option<String>,
    state_token: String,
    revision: u64,
    provider: OAuthProvider,
    flow: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    verification_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    poll_interval_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at_unix_secs: Option<u64>,
}
#[derive(Serialize)]
struct DraftStartResponse {
    authorize_url: Option<String>,
    state_token: String,
    provider: OAuthProvider,
    flow: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    verification_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    poll_interval_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at_unix_secs: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompleteRequest {
    state_token: String,
    #[serde(default)]
    code: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateFromDraftRequest {
    state_token: String,
    name: String,
    #[serde(default)]
    base_url: Option<Url>,
}

#[derive(Serialize)]
struct CompleteResponse {
    upstream_id: Uuid,
    /// `None` when the provider reports no token lifetime.
    expires_at_unix_secs: Option<u64>,
    access_token_fingerprint: String,
    /// `None` for Muse, like the status endpoint.
    mode: Option<OAuthTokenMode>,
    long_lived_fallback: bool,
    fallback_reason: Option<LongLivedFallbackReason>,
    granted_expires_in_secs: Option<u64>,
}

#[derive(Serialize)]
struct DraftCompleteResponse {
    state_token: String,
    suggested_name: String,
    subscription_metadata: Option<UpstreamSubscriptionMetadataRecord>,
    organization_metadata: Option<OrganizationMetadataRecord>,
    /// `None` for Muse, like the status endpoint.
    mode: Option<OAuthTokenMode>,
    long_lived_fallback: bool,
    fallback_reason: Option<LongLivedFallbackReason>,
    granted_expires_in_secs: Option<u64>,
    provider: OAuthProvider,
    #[serde(flatten)]
    account_identity: OAuthAccountIdentity,
}

#[derive(Serialize)]
struct UpstreamResponse {
    id: String,
    name: String,
    kind: UpstreamKind,
    base_url: Option<Url>,
    enabled: bool,
    warmup_enabled: bool,
    warmup_dialect_plugin: Option<UpstreamWarmupDialectPlugin>,
    spec_revision: u64,
    status: UpstreamStatusResponse,
}

#[derive(Serialize)]
struct UpstreamStatusResponse {
    last_apply_error: Option<String>,
    last_apply_at_unix_secs: Option<u64>,
    last_warmup_at_unix_secs: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct DeviceState {
    device_auth_id: String,
    user_code: String,
    poll_interval_secs: u64,
    expires_at_unix_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next_poll_at_unix_secs: Option<u64>,
    /// Redeemed Muse grant whose key exchange has not succeeded yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    muse_grant: Option<cc_lb_oauth_protocol::MuseImportedGrant>,
}

#[derive(Clone, Serialize, Deserialize)]
struct InFlightPkce {
    #[serde(default)]
    provider: OAuthProvider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    handshake: Option<PkceHandshakeState>,
    created_at_unix_secs: u64,
    initiated_by: AuditActorFields,
    target: PkceTarget,
    #[serde(default)]
    device: Option<DeviceState>,
}

#[derive(Clone, Serialize, Deserialize)]
enum PkceTarget {
    ExistingUpstream {
        upstream_id: Uuid,
        upstream_name: String,
        expected_revision: u64,
    },
    PendingDraft {
        completed: Option<Box<DraftCompletion>>,
    },
}

#[derive(Clone, Serialize, Deserialize)]
struct DraftCompletion {
    encrypted_tokens: EncryptedOAuthTokens,
    subscription_metadata_record: UpstreamSubscriptionMetadataRecord,
    organization_metadata_record: Option<OrganizationMetadataRecord>,
    // Kept in serialized drafts for rolling-upgrade compatibility with older
    // replicas whose DraftCompletion deserializer requires this field.
    #[serde(default)]
    fetched_at_unix_secs: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    xai_quota_samples: Vec<cc_lb_storage_api::SubscriptionQuotaSample>,
}

#[derive(Serialize, Deserialize)]
struct StateToken {
    upstream_id: Uuid,
    nonce: String,
}

async fn start_oauth(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Path(upstream_id): Path<Uuid>,
    Json(payload): Json<StartRequest>,
) -> Response {
    let Some(storage) = state.storage.as_ref() else {
        return StatusCode::NOT_IMPLEMENTED.into_response();
    };
    let upstream = match UpstreamStore::get_by_id(storage.as_ref(), upstream_id).await {
        Ok(Some(upstream)) => upstream,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "upstream_not_found" })),
            )
                .into_response();
        }
        Err(error) => return storage_error_response(&error),
    };
    if !matches!(
        upstream.kind,
        UpstreamKind::AnthropicOauth
            | UpstreamKind::OpenaiOauth
            | UpstreamKind::GeminiOauth
            | UpstreamKind::XaiOauth
            | UpstreamKind::MuseOauth
    ) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "wrong_kind" })),
        )
            .into_response();
    }
    if matches!(
        upstream.kind,
        UpstreamKind::OpenaiOauth | UpstreamKind::XaiOauth | UpstreamKind::MuseOauth
    ) {
        let flow = match parse_openai_flow(payload.flow.as_deref()) {
            Ok(flow)
                if upstream.kind == UpstreamKind::OpenaiOauth || flow == OpenAiFlow::DeviceCode =>
            {
                flow
            }
            _ => return unsupported_flow_response(),
        };
        let storage = Arc::clone(storage);
        let post_commit_tracker = state.post_commit_tracker.clone();
        return match complete_after_commit(&post_commit_tracker, async move {
            start_provider_oauth(
                &state,
                storage.as_ref(),
                &identity,
                upstream,
                upstream_id,
                Some(flow),
            )
            .await
        })
        .await
        {
            Ok(response) => response,
            Err(PostCommitAborted) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        };
    }
    if payload
        .flow
        .as_deref()
        .is_some_and(|flow| !(upstream.kind == UpstreamKind::GeminiOauth && flow == "browser"))
    {
        return unsupported_flow_response();
    }
    if upstream.kind == UpstreamKind::GeminiOauth {
        let storage = Arc::clone(storage);
        let post_commit_tracker = state.post_commit_tracker.clone();
        return match complete_after_commit(&post_commit_tracker, async move {
            start_provider_oauth(
                &state,
                storage.as_ref(),
                &identity,
                upstream,
                upstream_id,
                None,
            )
            .await
        })
        .await
        {
            Ok(response) => response,
            Err(PostCommitAborted) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        };
    }
    let upstream_revision = upstream.revision;

    let oauth = state
        .config
        .oauth
        .anthropic
        .clone()
        .unwrap_or_else(AnthropicOAuthConfig::default);
    let authorize_endpoint = match AuthUrl::new(oauth.auth_url.to_string()) {
        Ok(url) => url,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    let token_endpoint = match TokenUrl::new(oauth.token_url.to_string()) {
        Ok(url) => url,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    let scopes = oauth.scopes.clone();
    let handshake = start_pkce_flow(
        ClientId::new(oauth.client_id.clone()),
        authorize_endpoint,
        token_endpoint,
        scopes,
        oauth.redirect_uri.clone(),
    );
    let mut handshake_state = handshake.into_state();
    let state_token = match encode_state(upstream_id) {
        Ok(state_token) => state_token,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    handshake_state
        .authorize_url
        .query_pairs_mut()
        .append_pair("state", &state_token);

    let now = cc_lb_clock::unix_secs(state.clock.now());
    let in_flight = InFlightPkce {
        provider: OAuthProvider::Anthropic,
        handshake: Some(handshake_state.clone()),
        created_at_unix_secs: now,
        initiated_by: identity.audit_fields(),
        target: PkceTarget::ExistingUpstream {
            upstream_id,
            upstream_name: upstream.name.clone(),
            expected_revision: upstream.revision,
        },
        device: None,
    };
    if let Err(response) =
        persist_pkce_flow(&state, storage.as_ref(), &state_token, &in_flight).await
    {
        return response;
    }

    let target_upstream = upstream.name.clone();
    let audit_action = AuditPayload::UpstreamOauthStart {
        upstream_id: upstream_id.to_string(),
        upstream_name: upstream.name,
    }
    .to_string();
    let route = format!("/admin/v1/upstreams/{upstream_id}/oauth/start");
    let authorize_url = handshake_state.authorize_url.to_string();
    let post_commit_tracker = state.post_commit_tracker.clone();
    match complete_after_commit(&post_commit_tracker, async move {
        if let Err(error) = record_admin_audit(
            &state,
            AdminAuditEvent {
                identity: Some(&identity),
                system_component: None,
                action: &audit_action,
                route: &route,
                target_principal_id: None,
                target_upstream: Some(&target_upstream),
                api_key_id: None,
                status: StatusCode::OK.as_u16(),
                payload: None,
            },
        )
        .await
        {
            tracing::error!(
                error = %error,
                action = %audit_action,
                "admin audit write failed"
            );
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "audit_write_failed" })),
            )
                .into_response();
        }

        Json(StartResponse {
            authorize_url: Some(authorize_url),
            state_token,
            revision: upstream_revision,
            provider: OAuthProvider::Anthropic,
            flow: "paste_code",
            verification_url: None,
            user_code: None,
            poll_interval_secs: None,
            expires_at_unix_secs: None,
        })
        .into_response()
    })
    .await
    {
        Ok(response) => response,
        Err(PostCommitAborted) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn start_oauth_draft(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Json(payload): Json<StartRequest>,
) -> Response {
    let Some(storage) = state.storage.as_ref() else {
        return StatusCode::NOT_IMPLEMENTED.into_response();
    };
    if payload.provider.uses_leased_device_flow() {
        let provider = payload.provider;
        if payload
            .flow
            .as_deref()
            .is_some_and(|flow| flow != "device_code")
        {
            return unsupported_flow_response();
        }
        let now = cc_lb_clock::unix_secs(state.clock.now());
        let Some((device, verification_url)) = start_leased_device(provider, now).await else {
            return device_unavailable(provider, "device_login_unavailable");
        };
        let Ok(state_token) = encode_state(Uuid::nil()) else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        let in_flight = InFlightPkce {
            provider,
            handshake: None,
            created_at_unix_secs: now,
            initiated_by: identity.audit_fields(),
            target: PkceTarget::PendingDraft { completed: None },
            device: Some(device.clone()),
        };
        if let Err(response) =
            persist_pkce_flow(&state, storage.as_ref(), &state_token, &in_flight).await
        {
            return response;
        }
        return Json(DraftStartResponse {
            authorize_url: None,
            state_token,
            provider,
            flow: "device_code",
            verification_url: Some(verification_url),
            user_code: Some(device.user_code),
            poll_interval_secs: Some(device.poll_interval_secs),
            expires_at_unix_secs: Some(device.expires_at_unix_secs),
        })
        .into_response();
    }
    if payload.provider == OAuthProvider::Openai {
        let flow = match parse_openai_flow(payload.flow.as_deref()) {
            Ok(flow) => flow,
            Err(()) => return unsupported_flow_response(),
        };
        let config = state.config.oauth.openai.clone().unwrap_or_default();
        if flow == OpenAiFlow::Browser {
            let auth_url = match AuthUrl::new(config.authorize_url.to_string()) {
                Ok(value) => value,
                Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            };
            let token_url = match TokenUrl::new(config.token_url.to_string()) {
                Ok(value) => value,
                Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            };
            let state_token = match encode_state(Uuid::nil()) {
                Ok(value) => value,
                Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            };
            let mut handshake = start_pkce_flow_without_code(
                ClientId::new(config.client_id.clone()),
                auth_url,
                token_url,
                vec![
                    "openid".to_owned(),
                    "profile".to_owned(),
                    "email".to_owned(),
                    "offline_access".to_owned(),
                ],
                config.browser_redirect_uri.clone(),
            )
            .into_state();
            // Keep these OpenAI Codex CLI parameters in sync with
            // `build_authorize_url` in github.com/openai/codex:
            // https://github.com/openai/codex/blob/main/codex-rs/login/src/server.rs#L580-L625
            handshake
                .authorize_url
                .query_pairs_mut()
                .append_pair("id_token_add_organizations", "true")
                .append_pair("codex_cli_simplified_flow", "true")
                .append_pair("state", &state_token);
            let now = cc_lb_clock::unix_secs(state.clock.now());
            let in_flight = InFlightPkce {
                provider: OAuthProvider::Openai,
                handshake: Some(handshake.clone()),
                created_at_unix_secs: now,
                initiated_by: identity.audit_fields(),
                target: PkceTarget::PendingDraft { completed: None },
                device: None,
            };
            if let Err(response) =
                persist_pkce_flow(&state, storage.as_ref(), &state_token, &in_flight).await
            {
                return response;
            }
            return Json(DraftStartResponse {
                authorize_url: Some(handshake.authorize_url.to_string()),
                state_token,
                provider: OAuthProvider::Openai,
                flow: "paste_code",
                verification_url: None,
                user_code: None,
                poll_interval_secs: None,
                expires_at_unix_secs: None,
            })
            .into_response();
        }
        let device =
            match request_openai_device_code(&config, cc_lb_clock::unix_secs(state.clock.now()))
                .await
            {
                Ok(device) => device,
                Err(error) => {
                    return (
                        if error == "device_login_unavailable" {
                            StatusCode::NOT_FOUND
                        } else {
                            StatusCode::BAD_GATEWAY
                        },
                        Json(json!({ "error": error })),
                    )
                        .into_response();
                }
            };
        let auth_url = match AuthUrl::new(config.authorize_url.to_string()) {
            Ok(value) => value,
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        };
        let token_url = match TokenUrl::new(config.token_url.to_string()) {
            Ok(value) => value,
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        };
        let handshake_state = start_pkce_flow_without_code(
            ClientId::new(config.client_id.clone()),
            auth_url,
            token_url,
            Vec::new(),
            config.device_redirect_uri,
        )
        .into_state();
        let state_token = match encode_state(Uuid::nil()) {
            Ok(value) => value,
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        };
        let now = cc_lb_clock::unix_secs(state.clock.now());
        let in_flight = InFlightPkce {
            provider: OAuthProvider::Openai,
            handshake: Some(handshake_state),
            created_at_unix_secs: now,
            initiated_by: identity.audit_fields(),
            target: PkceTarget::PendingDraft { completed: None },
            device: Some(device.clone()),
        };
        if let Err(response) =
            persist_pkce_flow(&state, storage.as_ref(), &state_token, &in_flight).await
        {
            return response;
        }
        return Json(DraftStartResponse {
            authorize_url: None,
            state_token,
            provider: OAuthProvider::Openai,
            flow: "device_code",
            verification_url: Some(config.device_verification_url.to_string()),
            user_code: Some(device.user_code),
            poll_interval_secs: Some(device.poll_interval_secs),
            expires_at_unix_secs: Some(device.expires_at_unix_secs),
        })
        .into_response();
    }
    if payload
        .flow
        .as_deref()
        .is_some_and(|flow| payload.provider != OAuthProvider::Gemini || flow != "browser")
    {
        return unsupported_flow_response();
    }
    if payload.provider == OAuthProvider::Gemini {
        let Some(config) = state.config.oauth.antigravity.clone() else {
            return provider_flow_error(
                OAuthProvider::Gemini,
                "oauth_client_not_configured",
                StatusCode::BAD_REQUEST,
            );
        };
        if config.missing_client_credentials().is_some() {
            return provider_flow_error(
                OAuthProvider::Gemini,
                "oauth_client_not_configured",
                StatusCode::BAD_REQUEST,
            );
        }
        let auth_url = match AuthUrl::new(config.authorize_url.to_string()) {
            Ok(value) => value,
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        };
        let token_url = match TokenUrl::new(config.token_url.to_string()) {
            Ok(value) => value,
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        };
        let scopes = config.scopes.clone();
        let mut handshake = start_pkce_flow_without_code(
            ClientId::new(config.client_id.clone()),
            auth_url,
            token_url,
            scopes,
            config.redirect_uri.clone(),
        )
        .into_state();
        handshake
            .authorize_url
            .query_pairs_mut()
            .append_pair("access_type", "offline")
            .append_pair("prompt", "consent");
        let state_token = match encode_state(Uuid::nil()) {
            Ok(value) => value,
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        };
        handshake
            .authorize_url
            .query_pairs_mut()
            .append_pair("state", &state_token);
        let now = cc_lb_clock::unix_secs(state.clock.now());
        let in_flight = InFlightPkce {
            provider: OAuthProvider::Gemini,
            handshake: Some(handshake.clone()),
            created_at_unix_secs: now,
            initiated_by: identity.audit_fields(),
            target: PkceTarget::PendingDraft { completed: None },
            device: None,
        };
        if let Err(response) =
            persist_pkce_flow(&state, storage.as_ref(), &state_token, &in_flight).await
        {
            return response;
        }
        return Json(DraftStartResponse {
            authorize_url: Some(handshake.authorize_url.to_string()),
            state_token,
            provider: OAuthProvider::Gemini,
            flow: "browser",
            verification_url: None,
            user_code: None,
            poll_interval_secs: None,
            expires_at_unix_secs: None,
        })
        .into_response();
    }
    let oauth = state
        .config
        .oauth
        .anthropic
        .clone()
        .unwrap_or_else(AnthropicOAuthConfig::default);
    let authorize_endpoint = match AuthUrl::new(oauth.auth_url.to_string()) {
        Ok(url) => url,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    let token_endpoint = match TokenUrl::new(oauth.token_url.to_string()) {
        Ok(url) => url,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    let scopes = oauth.scopes.clone();
    let handshake = start_pkce_flow(
        ClientId::new(oauth.client_id.clone()),
        authorize_endpoint,
        token_endpoint,
        scopes,
        oauth.redirect_uri.clone(),
    );
    let mut handshake_state = handshake.into_state();
    let state_token = match encode_state(Uuid::nil()) {
        Ok(state_token) => state_token,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    handshake_state
        .authorize_url
        .query_pairs_mut()
        .append_pair("state", &state_token);

    let now = cc_lb_clock::unix_secs(state.clock.now());
    let in_flight = InFlightPkce {
        provider: OAuthProvider::Anthropic,
        handshake: Some(handshake_state.clone()),
        created_at_unix_secs: now,
        initiated_by: identity.audit_fields(),
        target: PkceTarget::PendingDraft { completed: None },
        device: None,
    };
    if let Err(response) =
        persist_pkce_flow(&state, storage.as_ref(), &state_token, &in_flight).await
    {
        return response;
    }

    let authorize_url = handshake_state.authorize_url.to_string();
    let post_commit_tracker = state.post_commit_tracker.clone();
    match complete_after_commit(&post_commit_tracker, async move {
        if let Err(error) = record_admin_audit(
            &state,
            AdminAuditEvent {
                identity: Some(&identity),
                system_component: None,
                action: "upstream_oauth_draft_start",
                route: "/admin/v1/oauth/draft/start",
                target_principal_id: None,
                target_upstream: None,
                api_key_id: None,
                status: StatusCode::OK.as_u16(),
                payload: None,
            },
        )
        .await
        {
            tracing::error!(
                error = %error,
                action = "upstream_oauth_draft_start",
                "admin audit write failed"
            );
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "audit_write_failed" })),
            )
                .into_response();
        }

        Json(DraftStartResponse {
            authorize_url: Some(authorize_url),
            state_token,
            provider: OAuthProvider::Anthropic,
            flow: "paste_code",
            verification_url: None,
            user_code: None,
            poll_interval_secs: None,
            expires_at_unix_secs: None,
        })
        .into_response()
    })
    .await
    {
        Ok(response) => response,
        Err(PostCommitAborted) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn complete_oauth_draft(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Json(payload): Json<CompleteRequest>,
) -> Response {
    complete_oauth_draft_at(state, identity, payload, XAI_OAUTH_TOKEN_URL, None).await
}

async fn complete_oauth_draft_at(
    state: AdminState,
    identity: AdminIdentity,
    payload: CompleteRequest,
    xai_token_endpoint: &str,
    xai_auxiliary_base: Option<Url>,
) -> Response {
    let Some(storage) = state.storage.as_ref() else {
        return StatusCode::NOT_IMPLEMENTED.into_response();
    };
    let in_flight = match load_pkce_flow(&state, storage.as_ref(), &payload.state_token).await {
        Ok(in_flight) => in_flight,
        Err(response) => return response,
    };
    let Some((in_flight, mut snapshot)) = in_flight else {
        return invalid_state_response(
            "state token expired or already used — restart the OAuth flow",
        );
    };
    match &in_flight.target {
        PkceTarget::PendingDraft { completed: None } => {}
        PkceTarget::PendingDraft { completed: Some(_) } => {
            return invalid_state_response("OAuth draft has already been completed");
        }
        PkceTarget::ExistingUpstream { .. } => {
            return invalid_state_response("state token is for an existing upstream");
        }
    }
    let initiated_by = in_flight.initiated_by.actor.clone();

    let provider = in_flight.provider;
    let storage = Arc::clone(storage);
    let response = async {
        let mut muse_exchange = None;
        let (
            credentials,
            account_identity,
            mode,
            long_lived_fallback,
            fallback_reason,
            granted_expires_in_secs,
        ) = if provider == OAuthProvider::Xai {
            let (credentials, identity) = match complete_xai_device(
                &state,
                storage.as_ref(),
                &payload.state_token,
                &in_flight,
                &mut snapshot.encrypted_payload,
                xai_token_endpoint,
            )
            .await
            {
                Ok(value) => value,
                Err(response) => return *response,
            };
            (
                credentials,
                identity,
                OAuthTokenMode::Refreshing,
                false,
                None,
                None,
            )
        } else if provider == OAuthProvider::Muse {
            // Runs detached: a disconnect must not lose the one-use device code
            // between redeeming it and sealing the token into the flow.
            let endpoints = muse::MuseEndpoints::current();
            let completion = {
                let (state, storage) = (state.clone(), Arc::clone(&storage));
                let (state_token, flow) = (payload.state_token.clone(), in_flight.clone());
                let sealed = snapshot.encrypted_payload.clone();
                complete_after_commit(&state.post_commit_tracker.clone(), async move {
                    muse::complete_muse_device(
                        &state,
                        storage.as_ref(),
                        &state_token,
                        &flow,
                        sealed,
                        &endpoints,
                    )
                    .await
                })
                .await
            };
            let login = match completion {
                Ok(Ok((login, sealed))) => {
                    snapshot.encrypted_payload = sealed;
                    login
                }
                Ok(Err(response)) => return *response,
                Err(PostCommitAborted) => {
                    return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                }
            };
            let credentials = login.credentials();
            let identity = muse::identity(&login.exchange);
            muse_exchange = Some(login.exchange);
            (
                credentials,
                identity,
                OAuthTokenMode::Refreshing,
                false,
                None,
                None,
            )
        } else if provider == OAuthProvider::Openai {
            let Some(handshake) = in_flight.handshake.clone() else {
                return invalid_state_response("missing PKCE handshake");
            };
            let config = state.config.oauth.openai.clone().unwrap_or_default();
            let (handshake, authorization_code, redirect_uri) =
                if let Some(device) = in_flight.device.clone() {
                    if cc_lb_clock::unix_secs(state.clock.now()) >= device.expires_at_unix_secs {
                        return provider_flow_error(
                            provider,
                            "device_code_expired",
                            StatusCode::BAD_REQUEST,
                        );
                    }
                    let poll = match poll_openai_device_code(&config, &device).await {
                        Ok(poll) => poll,
                        Err(error) => return oauth_provider_error_response(provider, error),
                    };
                    let (authorization_code, code_verifier) = match poll {
                        OpenAiDevicePoll::Pending => {
                            if let Err(response) = persist_pkce_flow(
                                &state,
                                storage.as_ref(),
                                &payload.state_token,
                                &in_flight,
                            )
                            .await
                            {
                                return response;
                            }
                            return (
                                StatusCode::ACCEPTED,
                                Json(json!({
                                    "status": "pending",
                                    "poll_interval_secs": device.poll_interval_secs
                                })),
                            )
                                .into_response();
                        }
                        OpenAiDevicePoll::SlowDown => {
                            return provider_flow_error(
                                provider,
                                "slow_down",
                                StatusCode::TOO_MANY_REQUESTS,
                            );
                        }
                        OpenAiDevicePoll::Expired => {
                            return provider_flow_error(
                                provider,
                                "device_code_expired",
                                StatusCode::BAD_REQUEST,
                            );
                        }
                        OpenAiDevicePoll::Denied => {
                            return provider_flow_error(
                                provider,
                                "access_denied",
                                StatusCode::BAD_REQUEST,
                            );
                        }
                        OpenAiDevicePoll::Authorized {
                            authorization_code,
                            code_verifier,
                        } => (authorization_code, code_verifier),
                    };
                    (
                        handshake.with_verifier(code_verifier),
                        authorization_code,
                        config.device_redirect_uri.clone(),
                    )
                } else {
                    let Some(code) = payload.code.as_deref() else {
                        return invalid_state_response("authorization code is required");
                    };
                    let authorization_code =
                        match parse_openai_browser_code(code, &payload.state_token) {
                            Ok(code) => code,
                            Err("state_mismatch") => {
                                return provider_flow_error(
                                    provider,
                                    "state_mismatch",
                                    StatusCode::BAD_REQUEST,
                                );
                            }
                            Err(_) => {
                                return invalid_state_response("authorization code is required");
                            }
                        };
                    (
                        handshake,
                        authorization_code,
                        config.browser_redirect_uri.clone(),
                    )
                };
            let (credentials, account_identity) = match complete_pkce_form_flow(
                handshake,
                authorization_code,
                None,
                redirect_uri,
                Arc::new(HyperOAuthHttpClient::new()),
                &*state.clock,
            )
            .await
            {
                Ok((credentials, account_identity)) => (credentials, account_identity),
                Err(error) => {
                    return oauth_provider_error_response(
                        provider,
                        ProviderCompletionError::token(error),
                    );
                }
            };
            (
                credentials,
                account_identity,
                OAuthTokenMode::Refreshing,
                false,
                None,
                None,
            )
        } else if provider == OAuthProvider::Gemini {
            let Some(config) = state.config.oauth.antigravity.clone() else {
                return provider_flow_error(
                    provider,
                    "oauth_client_not_configured",
                    StatusCode::BAD_REQUEST,
                );
            };
            if config.missing_client_credentials().is_some() {
                return provider_flow_error(
                    provider,
                    "oauth_client_not_configured",
                    StatusCode::BAD_REQUEST,
                );
            }
            let Some(input) = payload.code.as_deref() else {
                return invalid_state_response("authorization code is required");
            };
            let code = match parse_gemini_browser_code(
                input,
                &payload.state_token,
                &config.redirect_uri,
            ) {
                Ok(code) => code,
                Err("state_mismatch") => {
                    return provider_flow_error(
                        provider,
                        "state_mismatch",
                        StatusCode::BAD_REQUEST,
                    );
                }
                Err(_) => return invalid_state_response("invalid authorization callback"),
            };
            let Some(handshake) = in_flight.handshake.clone() else {
                return invalid_state_response("missing PKCE handshake");
            };
            let (credentials, account_identity) =
                match complete_gemini_oauth(handshake, code, &config, &*state.clock).await {
                    Ok(value) => value,
                    Err(error) => return oauth_provider_error_response(provider, error),
                };
            (
                credentials,
                account_identity,
                OAuthTokenMode::Refreshing,
                false,
                None,
                None,
            )
        } else {
            let handshake = match in_flight
                .handshake
                .clone()
                .and_then(|handshake| handshake.into_handshake().ok())
            {
                Some(handshake) => handshake,
                None => {
                    return invalid_state_response(
                        "stored PKCE handshake is corrupted — restart the OAuth flow",
                    );
                }
            };
            let Some(code) = payload.code.as_deref() else {
                return invalid_state_response("authorization code is required");
            };
            let code = normalize_oauth_code(code);
            match complete_pkce_flow(
                handshake,
                code,
                payload.state_token.clone(),
                Arc::new(HyperOAuthHttpClient::new()),
                &*state.clock,
            )
            .await
            {
                Ok(PkceExchangeOutcome {
                    credentials,
                    mode,
                    long_lived_fallback,
                    fallback_reason,
                    granted_expires_in_secs,
                }) => (
                    credentials,
                    OAuthAccountIdentity::default(),
                    mode,
                    long_lived_fallback,
                    fallback_reason,
                    granted_expires_in_secs,
                ),
                Err(error) => return token_exchange_error_response(error),
            }
        };
        if fallback_reason == Some(LongLivedFallbackReason::Clamped) {
            tracing::warn!(
                initiated_by = %initiated_by,
                ?granted_expires_in_secs,
                "oauth draft complete: provider granted a shorter token lifetime than \
                 requested; storing as a refreshing credential"
            );
        }

        // The refresh token is stored even for long-lived credentials: it may be
        // useful later, but it must never be used to refresh (that would revoke
        // the 365-day access token). `mode.never_refresh()` is the single source
        // of truth — a clamped grant is already demoted to refreshing mode by the
        // exchange, so it is stored refreshable without a second check here.
        let bundle = OAuthTokenBundle {
            access_token: credentials.access_token,
            refresh_token: credentials.refresh_token,
            // Always the lifetime the token endpoint granted; the requested
            // lifetime is never substituted.
            expires_at_unix_secs: credentials.expires_at,
            issued_at_unix_secs: credentials.issued_at_unix_secs,
            refresh_token_expires_at_unix_secs: credentials.refresh_token_expires_at_unix_secs,
            account_id: account_identity.account_id.clone().or_else(|| {
                (!provider.uses_leased_device_flow())
                    .then(|| account_identity.account_email.clone())
                    .flatten()
            }),
            project_id: account_identity.project_id.clone(),
            oauth_profile: if provider == OAuthProvider::Gemini {
                cc_lb_aead::GeminiOAuthProfile::Antigravity
            } else {
                cc_lb_aead::GeminiOAuthProfile::default()
            },
            scopes: credentials.scopes,
            never_refresh: mode.never_refresh() || muse_exchange.is_some(),
            muse: muse_exchange.as_deref().and_then(|exchange| {
                muse::minted_key(exchange, cc_lb_clock::unix_secs(state.clock.now()))
            }),
        };
        let encrypted_tokens = match AeadEncryptedField::<OAuthTokenBundle>::encrypt(
            &state.aead,
            &bundle,
            Uuid::nil().as_bytes(),
        ) {
            Ok(encrypted) => encrypted,
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        };
        // The one-use device code is already consumed. Register the
        // continuation before optional HTTP reads so a disconnect cannot lose
        // the exchanged grant or interrupt its audit.
        let exchange_tracker = provider
            .uses_leased_device_flow()
            .then(|| state.post_commit_tracker.clone());
        let finish_exchange = async move {
            let mut account_identity = account_identity;
            let mut xai_quota_samples = Vec::new();

            let records = if provider == OAuthProvider::Anthropic {
                let version = storage
                    .get_compatibility_kv(CLAUDE_CODE_STABLE_VERSION_KEY)
                    .await
                    .map(|record| record.map(|record| record.value))
                    .unwrap_or(None)
                    .unwrap_or_else(|| CLAUDE_CODE_STABLE_VERSION_FALLBACK.to_owned());
                let user_agent = claude_code_user_agent(&version);
                let client = make_metadata_http_client();
                let cancel = CancellationToken::new();
                match tokio::time::timeout(
                    METADATA_REFRESH_TIMEOUT,
                    fetch_metadata_only(
                        &client,
                        Uuid::nil(),
                        &bundle.access_token,
                        &user_agent,
                        &cancel,
                        &*state.clock,
                    ),
                )
                .await
                {
                    Ok(records) => records,
                    Err(_) => {
                        return (
                            StatusCode::GATEWAY_TIMEOUT,
                            Json(json!({ "error": "metadata_refresh_timeout" })),
                        )
                            .into_response();
                    }
                }
            } else if provider == OAuthProvider::Xai {
                // The draft has no chosen inference endpoint yet. An explicit
                // custom origin is observed once the upstream is created.
                let observation = XaiSubscriptionObservation::fetch(
                    xai_auxiliary_base.as_ref(),
                    &bundle.access_token,
                )
                .await;
                let observed_at = now_observation_millis(&state);
                xai_quota_samples = observation.quota_samples(Uuid::nil(), observed_at);
                let (record, identity) = observation.metadata_record(
                    Uuid::nil(),
                    1,
                    account_identity,
                    None,
                    observed_at,
                );
                account_identity = identity;
                MetadataRefreshRecords {
                    subscription_metadata_record: record,
                    organization_metadata_record: None,
                }
            } else if let Some(exchange) = muse_exchange.as_deref() {
                let observed_at = now_observation_millis(&state);
                xai_quota_samples = quota_samples(exchange, observed_at, Uuid::nil());
                let (record, identity) =
                    metadata_record(Uuid::nil(), 1, exchange, None, observed_at);
                account_identity = identity;
                MetadataRefreshRecords {
                    subscription_metadata_record: record,
                    organization_metadata_record: None,
                }
            } else {
                provider_metadata_records(
                    Uuid::nil(),
                    &account_identity,
                    cc_lb_clock::unix_millis(state.clock.now()),
                )
            };
            let suggested_name = account_identity
                .account_email
                .as_deref()
                .and_then(email_local_part)
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    records
                        .organization_metadata_record
                        .as_ref()
                        .map(|record| suggest_name(record, record.account_email.as_deref()))
                        .unwrap_or_else(|| "OAuth Upstream".to_owned())
                });
            let completion = DraftCompletion {
                encrypted_tokens,
                subscription_metadata_record: records.subscription_metadata_record.clone(),
                organization_metadata_record: records.organization_metadata_record.clone(),
                fetched_at_unix_secs: cc_lb_clock::unix_secs(state.clock.now()),
                xai_quota_samples,
            };

            let mut in_flight = in_flight;
            match &mut in_flight.target {
                PkceTarget::PendingDraft { completed } if completed.is_none() => {
                    *completed = Some(Box::new(completion));
                }
                PkceTarget::PendingDraft { .. } => {
                    return invalid_state_response("OAuth draft has already been completed");
                }
                PkceTarget::ExistingUpstream { .. } => {
                    return invalid_state_response("state token is for an existing upstream");
                }
            }
            if !provider.uses_leased_device_flow()
                && let Err(response) =
                    persist_pkce_flow(&state, storage.as_ref(), &payload.state_token, &in_flight)
                        .await
            {
                return response;
            }
            let state_token = payload.state_token;
            let post_commit_tracker = state.post_commit_tracker.clone();
            let save_and_reply = async move {
                if provider.uses_leased_device_flow()
                    && let Err(response) = commit_device_success(
                        &state.aead,
                        state.clock.as_ref(),
                        storage.as_ref(),
                        &state_token,
                        snapshot.encrypted_payload,
                        DeviceSuccess::Draft(&in_flight),
                    )
                    .await
                {
                    return *response;
                }

                if let Err(error) = record_admin_audit(
                    &state,
                    AdminAuditEvent {
                        identity: Some(&identity),
                        system_component: None,
                        action: "upstream_oauth_draft_complete",
                        route: "/admin/v1/oauth/draft/complete",
                        target_principal_id: None,
                        target_upstream: None,
                        api_key_id: None,
                        status: StatusCode::OK.as_u16(),
                        payload: Some(json!({ "initiated_by": initiated_by })),
                    },
                )
                .await
                {
                    tracing::error!(
                        error = %error,
                        action = "upstream_oauth_draft_complete",
                        "admin audit write failed"
                    );
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "error": "audit_write_failed" })),
                    )
                        .into_response();
                }

                Json(DraftCompleteResponse {
                    state_token,
                    suggested_name,
                    subscription_metadata: Some(records.subscription_metadata_record),
                    organization_metadata: records.organization_metadata_record,
                    mode: (provider != OAuthProvider::Muse).then_some(mode),
                    long_lived_fallback,
                    fallback_reason,
                    granted_expires_in_secs,
                    provider: in_flight.provider,
                    account_identity,
                })
                .into_response()
            };
            if provider.uses_leased_device_flow() {
                save_and_reply.await
            } else {
                complete_after_commit(&post_commit_tracker, save_and_reply)
                    .await
                    .unwrap_or_else(|PostCommitAborted| {
                        StatusCode::INTERNAL_SERVER_ERROR.into_response()
                    })
            }
        };
        if let Some(tracker) = exchange_tracker {
            complete_after_commit(&tracker, finish_exchange)
                .await
                .unwrap_or_else(|PostCommitAborted| {
                    StatusCode::INTERNAL_SERVER_ERROR.into_response()
                })
        } else {
            finish_exchange.await
        }
    }
    .await;
    finish_provider_completion(provider, response)
}

async fn create_upstream_from_oauth_draft(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Json(payload): Json<CreateFromDraftRequest>,
) -> Response {
    if let Err(error) = validate_identifier("upstream.name", &payload.name) {
        let (field, reason) = match error {
            StorageError::InvalidInput { field, reason } => (field, reason),
            other => ("upstream.name".to_owned(), other.to_string()),
        };
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_input", "field": field, "reason": reason })),
        )
            .into_response();
    }
    let Some(storage) = state.storage.as_ref() else {
        return StatusCode::NOT_IMPLEMENTED.into_response();
    };
    let in_flight = match load_pkce_flow(&state, storage.as_ref(), &payload.state_token).await {
        Ok(in_flight) => in_flight,
        Err(response) => return response,
    };
    let draft = in_flight.and_then(|(flow, snapshot)| match flow.target {
        PkceTarget::PendingDraft {
            completed: Some(completion),
        } => Some((
            flow.provider,
            *completion,
            flow.initiated_by.actor,
            snapshot,
        )),
        _ => None,
    });
    let Some((provider, completion, initiated_by, snapshot)) = draft else {
        return invalid_state_response("OAuth draft is missing or incomplete");
    };
    let name = payload.name.clone();
    let has_custom_base_url = payload.base_url.is_some();
    let mut base_url = match payload.base_url {
        Some(base_url) => Some(base_url),
        None => {
            let value = match provider {
                OAuthProvider::Anthropic => DEFAULT_OAUTH_UPSTREAM_BASE_URL,
                OAuthProvider::Openai => "https://chatgpt.com/backend-api/codex",
                OAuthProvider::Gemini => "https://daily-cloudcode-pa.googleapis.com",
                OAuthProvider::Xai => "https://cli-chat-proxy.grok.com/",
                OAuthProvider::Muse => "https://api.meta.ai/",
            };
            match Url::parse(value) {
                Ok(base_url) => Some(base_url),
                Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            }
        }
    };
    // The draft tokens are sealed with the nil AAD; rebind them to the
    // preallocated upstream id before the insert so the spec row and its
    // credential land in one storage transaction. No upstream exists yet, so a
    // crypto failure only has to discard the PKCE flow.
    let id = Uuid::new_v4();
    let bundle = match completion
        .encrypted_tokens
        .decrypt(state.aead.as_ref(), Uuid::nil().as_bytes())
    {
        Ok(bundle) => bundle,
        Err(error) => {
            return discard_oauth_draft(
                storage.as_ref(),
                &payload.state_token,
                format!("draft token decrypt failed: {error}"),
                None,
            )
            .await;
        }
    };
    // Meta names the origin each key belongs to.
    if !has_custom_base_url
        && let Some(origin) = bundle
            .muse
            .as_ref()
            .and_then(|key| cc_lb_oauth_protocol::muse_api_origin(&key.api_origin))
    {
        base_url = Some(origin);
    }
    let tokens = match AeadEncryptedField::<OAuthTokenBundle>::encrypt(
        state.aead.as_ref(),
        &bundle,
        id.as_bytes(),
    ) {
        Ok(encrypted) => encrypted,
        Err(error) => {
            return discard_oauth_draft(
                storage.as_ref(),
                &payload.state_token,
                format!("draft token re-encrypt failed: {error}"),
                None,
            )
            .await;
        }
    };
    let storage = Arc::clone(storage);
    let state_token = payload.state_token;
    let post_commit_tracker = state.post_commit_tracker.clone();
    match complete_after_commit(&post_commit_tracker, async move {
        if provider.uses_leased_device_flow()
            && let Err(response) =
                consume_device_flow(storage.as_ref(), &state_token, &snapshot.encrypted_payload)
                    .await
        {
            return *response;
        }
        let result = UpstreamStore::create(
            storage.as_ref(),
            UpstreamCreate {
                id,
                name: payload.name,
                kind: match provider {
                    OAuthProvider::Anthropic => UpstreamKind::AnthropicOauth,
                    OAuthProvider::Openai => UpstreamKind::OpenaiOauth,
                    OAuthProvider::Gemini => UpstreamKind::GeminiOauth,
                    OAuthProvider::Xai => UpstreamKind::XaiOauth,
                    OAuthProvider::Muse => UpstreamKind::MuseOauth,
                },
                base_url,
                api_key_ciphertext: None,
                oauth_tokens: Some(OAuthTokensCreate {
                    tokens,
                    never_refresh: bundle.never_refresh,
                }),
                warmup_enabled: !matches!(provider, OAuthProvider::Xai | OAuthProvider::Muse),
                warmup_dialect_plugin: None,
                workspace_id: None,
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                api_key_access: None,
            },
        )
        .await;
        let result = if provider.uses_leased_device_flow() {
            settle_device_draft_insert(
                storage.as_ref(),
                state.clock.as_ref(),
                &snapshot,
                result,
                || UpstreamStore::get_by_id(storage.as_ref(), id),
            )
            .await
        } else {
            result
        };
        let created = match result {
            Ok(created) => created,
            Err(error @ StorageError::Conflict { .. }) => {
                match UpstreamStore::get_by_name(storage.as_ref(), &name).await {
                    Ok(Some(existing)) => {
                        return (
                            StatusCode::CONFLICT,
                            Json(json!({
                                "error": "upstream_name_conflict",
                                "name": name,
                                "existing_upstream_id": existing.id,
                                "detail": "An active upstream already uses this name."
                            })),
                        )
                            .into_response();
                    }
                    Ok(None) => return storage_error_response(&error),
                    Err(lookup_error) => return storage_error_response(&lookup_error),
                }
            }
            Err(error) => return storage_error_response(&error),
        };
        if let Err(error) = seed_oauth_bootstrap_tasks(&state, &created).await {
            return rollback_oauth_draft_creation(
                &state,
                storage.as_ref(),
                &state_token,
                created.id,
                format!("oauth scheduler seed failed: {error}"),
            )
            .await;
        }
        let _fetched_at_unix_secs = completion.fetched_at_unix_secs;
        let mut subscription_record = completion.subscription_metadata_record;
        subscription_record.upstream_id = created.id;
        if let Err(error) = storage
            .put_upstream_subscription_metadata(&subscription_record)
            .await
        {
            return rollback_oauth_draft_creation(
                &state,
                storage.as_ref(),
                &state_token,
                created.id,
                format!("subscription metadata storage failed: {error}"),
            )
            .await;
        }
        if provider == OAuthProvider::Xai {
            let mut samples = completion.xai_quota_samples;
            if let Some(base_url) = created.base_url.as_ref().filter(|url| {
                !matches!(url.host_str(), Some("api.x.ai" | "cli-chat-proxy.grok.com"))
            }) {
                let observed_at = now_observation_millis(&state);
                let observation =
                    XaiSubscriptionObservation::fetch(Some(base_url), &bundle.access_token).await;
                let custom_samples = observation.quota_samples(created.id, observed_at);
                if !custom_samples.is_empty() {
                    samples = custom_samples;
                }
                let mut claims = xai_identity_from_token(&bundle.access_token);
                claims.account_id.clone_from(&bundle.account_id);
                let (record, _) = observation.metadata_record(
                    created.id,
                    created.oauth_token_generation,
                    claims,
                    Some(&subscription_record),
                    observed_at,
                );
                store_onboarding_metadata(
                    storage.as_ref(),
                    &created,
                    &record,
                    Some(&subscription_record),
                )
                .await;
            }
            publish_onboarding_quota(
                storage.as_ref(),
                &state.dynamic_view,
                &created,
                &xai_quota_fence(&created),
                &mut samples,
            )
            .await;
        } else if provider == OAuthProvider::Muse {
            let mut samples = completion.xai_quota_samples;
            publish_onboarding_quota(
                storage.as_ref(),
                &state.dynamic_view,
                &created,
                &cc_lb_control::muse_subscription::muse_quota_fence(&created),
                &mut samples,
            )
            .await;
        }
        if let Some(organization_record) = completion.organization_metadata_record.as_ref()
            && let Err(error) = storage.put_organization_metadata(organization_record).await
        {
            return rollback_oauth_draft_creation(
                &state,
                storage.as_ref(),
                &state_token,
                created.id,
                format!("organization metadata storage failed: {error}"),
            )
            .await;
        }

        if !provider.uses_leased_device_flow()
            && let Err(response) = delete_pkce_flow(storage.as_ref(), &state_token).await
        {
            // The upstream and its metadata are committed even though PKCE
            // cleanup failed; keep routing in step before returning the error.
            rebuild_after_committed_failure(&state, "oauth draft pkce cleanup").await;
            return response;
        }

        let target_upstream = created.name.clone();
        if let Err(error) = record_admin_audit(
            &state,
            AdminAuditEvent {
                identity: Some(&identity),
                system_component: None,
                action: "upstream_create_from_oauth_draft",
                route: "/admin/v1/upstreams/from-oauth-draft",
                target_principal_id: None,
                target_upstream: Some(&target_upstream),
                api_key_id: None,
                status: StatusCode::CREATED.as_u16(),
                payload: Some(json!({ "initiated_by": initiated_by })),
            },
        )
        .await
        {
            tracing::error!(
                error = %error,
                action = "upstream_create_from_oauth_draft",
                "admin audit write failed"
            );
            rebuild_after_audit_failure(&state).await;
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "audit_write_failed" })),
            )
                .into_response();
        }

        let mut response = (StatusCode::CREATED, Json(upstream_response(&created))).into_response();
        if let Ok(location) = HeaderValue::from_str(&format!("/admin/v1/upstreams/{}", created.id))
        {
            response.headers_mut().insert(header::LOCATION, location);
        }
        add_dynamic_rebind_headers(&mut response, &state).await;
        response
    })
    .await
    {
        Ok(response) => response,
        Err(PostCommitAborted) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn complete_oauth(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Path(upstream_id): Path<Uuid>,
    Json(payload): Json<CompleteRequest>,
) -> Response {
    let decoded = match decode_state(&payload.state_token) {
        Ok(decoded) => decoded,
        Err(_) => {
            tracing::warn!(%upstream_id, "oauth complete: state token failed base64/json decode");
            return invalid_state_response("state token could not be decoded");
        }
    };
    if decoded.upstream_id != upstream_id {
        tracing::warn!(
            %upstream_id,
            state_upstream_id = %decoded.upstream_id,
            "oauth complete: decoded state upstream_id mismatches path"
        );
        return invalid_state_response("state token does not match this upstream");
    }
    let Some(storage) = state.storage.as_ref() else {
        return StatusCode::NOT_IMPLEMENTED.into_response();
    };
    let in_flight = match load_pkce_flow(&state, storage.as_ref(), &payload.state_token).await {
        Ok(in_flight) => in_flight,
        Err(response) => return response,
    };
    let Some((in_flight, snapshot)) = in_flight else {
        tracing::warn!(
            %upstream_id,
            "oauth complete: state token not in pkce flow store (expired or already consumed)"
        );
        return invalid_state_response(
            "state token expired or already used — restart the OAuth flow",
        );
    };
    let (target_upstream_id, upstream_name, expected_revision) = match &in_flight.target {
        PkceTarget::ExistingUpstream {
            upstream_id,
            upstream_name,
            expected_revision,
        } => (*upstream_id, upstream_name.clone(), *expected_revision),
        PkceTarget::PendingDraft { .. } => {
            return invalid_state_response("state token is for an OAuth draft");
        }
    };
    if target_upstream_id != upstream_id {
        return invalid_state_response("state token does not match this upstream");
    }

    let current = match UpstreamStore::get_by_id(storage.as_ref(), upstream_id).await {
        Ok(Some(upstream)) => upstream,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return storage_error_response(&error),
    };
    if matches!(
        current.kind,
        UpstreamKind::OpenaiOauth
            | UpstreamKind::GeminiOauth
            | UpstreamKind::XaiOauth
            | UpstreamKind::MuseOauth
    ) {
        let storage = Arc::clone(storage);
        let post_commit_tracker = state.post_commit_tracker.clone();
        return match complete_after_commit(&post_commit_tracker, async move {
            complete_provider_oauth(
                &state,
                storage.as_ref(),
                &identity,
                upstream_id,
                current,
                (in_flight, snapshot),
                payload,
            )
            .await
        })
        .await
        {
            Ok(response) => response,
            Err(PostCommitAborted) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        };
    }
    if current.kind != UpstreamKind::AnthropicOauth {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "wrong_kind",
                "detail": "this upstream is not configured for Anthropic OAuth",
            })),
        )
            .into_response();
    }

    let handshake = match in_flight
        .handshake
        .and_then(|handshake| handshake.into_handshake().ok())
    {
        Some(handshake) => handshake,
        None => {
            return invalid_state_response(
                "stored PKCE handshake is corrupted — restart the OAuth flow",
            );
        }
    };
    // Anthropic's callback shows `<code>#<state>`; users may also paste the full callback URL.
    let Some(code) = payload.code.as_deref() else {
        return invalid_state_response("authorization code is required");
    };
    let code = normalize_oauth_code(code);
    let PkceExchangeOutcome {
        credentials,
        mode,
        long_lived_fallback,
        fallback_reason,
        granted_expires_in_secs,
    } = match complete_pkce_flow(
        handshake,
        code,
        payload.state_token.clone(),
        Arc::new(HyperOAuthHttpClient::new()),
        &*state.clock,
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(error) => {
            tracing::warn!(%upstream_id, %error, "oauth complete: token exchange rejected by provider");
            return token_exchange_error_response(error);
        }
    };
    if fallback_reason == Some(LongLivedFallbackReason::Clamped) {
        tracing::warn!(
            %upstream_id,
            ?granted_expires_in_secs,
            "oauth complete: provider granted a shorter token lifetime than \
             requested; storing as a refreshing credential"
        );
    }

    if let Err(response) = delete_pkce_flow(storage.as_ref(), &payload.state_token).await {
        return response;
    }

    let access_token_fingerprint = access_token_fingerprint(&credentials.access_token);
    // The refresh token is stored even for long-lived credentials: it may be
    // useful later, but it must never be used to refresh (that would revoke
    // the 365-day access token). `mode.never_refresh()` is the single source
    // of truth — a clamped grant is already demoted to refreshing mode by the
    // exchange, so it is stored refreshable without a second check here.
    let bundle = OAuthTokenBundle {
        access_token: credentials.access_token,
        refresh_token: credentials.refresh_token,
        // Always the lifetime the token endpoint granted; the requested
        // lifetime is never substituted.
        expires_at_unix_secs: credentials.expires_at,
        issued_at_unix_secs: credentials.issued_at_unix_secs,
        refresh_token_expires_at_unix_secs: credentials.refresh_token_expires_at_unix_secs,
        account_id: None,
        project_id: None,
        oauth_profile: cc_lb_aead::GeminiOAuthProfile::default(),
        scopes: credentials.scopes,
        never_refresh: mode.never_refresh(),
        muse: None,
    };
    let encrypted = match cc_lb_aead::AeadEncryptedField::<OAuthTokenBundle>::encrypt(
        &state.aead,
        &bundle,
        upstream_id.as_bytes(),
    ) {
        Ok(encrypted) => encrypted,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    let updated = match storage
        .store_oauth_tokens(
            upstream_id,
            expected_revision,
            encrypted,
            bundle.never_refresh,
        )
        .await
    {
        Ok(updated) => updated,
        Err(StorageError::Conflict { .. }) => {
            let current_revision = current_revision(storage.as_ref(), upstream_id)
                .await
                .unwrap_or(current.revision);
            return (
                StatusCode::CONFLICT,
                Json(json!({ "error": "stale_revision", "current_revision": current_revision })),
            )
                .into_response();
        }
        Err(error) => return storage_error_response(&error),
    };

    let post_commit_tracker = state.post_commit_tracker.clone();
    match complete_after_commit(&post_commit_tracker, async move {
        if let Err(error) =
            seed_oauth_reconnect_tasks(&state, &updated, OAuthRefreshTimes::of(&bundle)).await
        {
            // The new credential is committed even though seeding failed;
            // keep routing in step before returning the seed error.
            rebuild_after_committed_failure(&state, "oauth reconnect scheduler seeding").await;
            return scheduler_error_response(&error);
        }

        let target_upstream = upstream_name.clone();
        let audit_action = AuditPayload::UpstreamOauthComplete {
            upstream_id: upstream_id.to_string(),
            upstream_name,
            expires_at_unix_secs: bundle.expires_at_unix_secs,
            access_token_fingerprint: access_token_fingerprint.clone(),
        }
        .to_string();
        let route = format!("/admin/v1/upstreams/{upstream_id}/oauth/complete");
        if let Err(error) = record_admin_audit(
            &state,
            AdminAuditEvent {
                identity: Some(&identity),
                system_component: None,
                action: &audit_action,
                route: &route,
                target_principal_id: None,
                target_upstream: Some(&target_upstream),
                api_key_id: None,
                status: StatusCode::OK.as_u16(),
                payload: None,
            },
        )
        .await
        {
            tracing::error!(
                error = %error,
                action = %audit_action,
                "admin audit write failed"
            );
            rebuild_after_audit_failure(&state).await;
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "audit_write_failed" })),
            )
                .into_response();
        }

        let mut response = Json(CompleteResponse {
            upstream_id: updated.id,
            expires_at_unix_secs: Some(bundle.expires_at_unix_secs),
            access_token_fingerprint,
            mode: Some(mode),
            long_lived_fallback,
            fallback_reason,
            granted_expires_in_secs,
        })
        .into_response();
        add_dynamic_rebind_headers(&mut response, &state).await;
        response
    })
    .await
    {
        Ok(response) => response,
        Err(PostCommitAborted) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn get_oauth_status(
    State(state): State<AdminState>,
    Path(upstream_id): Path<Uuid>,
) -> Response {
    let Some(storage) = state.storage.as_ref() else {
        return StatusCode::NOT_IMPLEMENTED.into_response();
    };
    let upstream = match UpstreamStore::get_by_id(storage.as_ref(), upstream_id).await {
        Ok(Some(upstream)) => upstream,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return storage_error_response(&error),
    };

    let credentials = if upstream.kind.credential_kind() == cc_lb_domain::CredentialKind::Oauth {
        read_oauth_bundle(&state, &upstream)
    } else {
        Err(OAuthReconnectProjection::unavailable("wrong_kind", false))
    };
    let (projection, scopes, account_identity) = match credentials {
        Ok(bundle) => {
            let account_identity =
                provider_account_identity(storage.as_ref(), &upstream, &bundle).await;
            let projection = OAuthReconnectProjection::from_bundle(
                &bundle,
                cc_lb_clock::unix_secs(state.clock.now()),
            );
            (projection, bundle.scopes, account_identity)
        }
        Err(projection) => (projection, Vec::new(), OAuthAccountIdentity::default()),
    };
    Json(UpstreamOAuthStatusResponse {
        upstream_id: upstream.id.to_string(),
        kind: upstream.kind,
        has_credentials: projection.has_credentials,
        status: projection.status,
        expires_at_unix_secs: projection.expires_at_unix_secs,
        refresh_token_present: projection.refresh_token_present,
        refresh_token_expires_at_unix_secs: projection.refresh_token_expires_at_unix_secs,
        scopes,
        mode: projection.mode,
        can_refresh: projection.can_refresh,
        account_identity,
    })
    .into_response()
}

fn provider_metadata_records(
    upstream_id: Uuid,
    account_identity: &OAuthAccountIdentity,
    observed_at_unix_millis: u128,
) -> MetadataRefreshRecords {
    MetadataRefreshRecords {
        subscription_metadata_record: UpstreamSubscriptionMetadataRecord {
            upstream_id,
            organization_uuid: None,
            organization_role: None,
            workspace_role: None,
            observed_at_unix_millis: i64::try_from(observed_at_unix_millis).unwrap_or(i64::MAX),
            last_error: None,
            raw_roles: None,
            account_email: None,
            // Retain only display metadata, never the original ID token or provider response.
            raw_bootstrap: Some(json!({ "oauth_account": account_identity }).to_string()),
        },
        organization_metadata_record: None,
    }
}

pub(super) async fn provider_account_identity(
    storage: &dyn Storage,
    upstream: &UpstreamRecord,
    bundle: &OAuthTokenBundle,
) -> OAuthAccountIdentity {
    let metadata = storage
        .get_upstream_subscription_metadata(upstream.id)
        .await
        .ok()
        .flatten();
    provider_account_identity_from_bootstrap(
        upstream,
        bundle,
        metadata
            .as_ref()
            .and_then(|record| record.raw_bootstrap.as_deref()),
    )
}

pub(super) fn provider_account_identity_from_bootstrap(
    upstream: &UpstreamRecord,
    bundle: &OAuthTokenBundle,
    raw_bootstrap: Option<&str>,
) -> OAuthAccountIdentity {
    match upstream.kind {
        UpstreamKind::OpenaiOauth => {
            let (mut identity, _) = oauth_account_from_bootstrap(raw_bootstrap);
            let claims = openai_identity_from_token(&bundle.access_token);
            let account_id = bundle
                .account_id
                .clone()
                .or_else(|| claims.account_id.clone());
            if account_id.is_none() || identity.account_id != account_id {
                identity = OAuthAccountIdentity::default();
            }
            if claims.account_id == account_id {
                identity.account_email = identity.account_email.or(claims.account_email);
                identity.account_name = identity.account_name.or(claims.account_name);
                identity.plan = identity.plan.or(claims.plan);
            }
            identity.account_id = account_id;
            identity
        }
        UpstreamKind::XaiOauth => raw_bootstrap
            .and_then(|raw| {
                XaiBootstrap::bound_from_raw(
                    raw,
                    bundle.account_id.as_deref(),
                    upstream.oauth_token_generation,
                )
            })
            .map(|bootstrap| bootstrap.oauth_account)
            .unwrap_or_else(|| {
                let mut claims = xai_identity_from_token(&bundle.access_token);
                claims.account_id.clone_from(&bundle.account_id);
                claims
            }),
        UpstreamKind::MuseOauth => raw_bootstrap
            .and_then(|raw| {
                MuseBootstrap::bound_from_raw(
                    raw,
                    bundle.account_id.as_deref(),
                    upstream.oauth_token_generation,
                )
            })
            .map(|bootstrap| bootstrap.oauth_account)
            .unwrap_or_else(|| OAuthAccountIdentity {
                account_id: bundle.account_id.clone(),
                account_email: bundle.account_id.clone(),
                ..OAuthAccountIdentity::default()
            }),
        UpstreamKind::GeminiOauth => {
            let (mut identity, metadata_generation) = oauth_account_from_bootstrap(raw_bootstrap);
            if !gemini_identity_is_bound(
                &identity,
                bundle.account_id.as_deref(),
                bundle.project_id.as_deref(),
                metadata_generation,
                upstream.oauth_token_generation,
            ) {
                identity = OAuthAccountIdentity::default();
            }
            identity.account_email = identity.account_email.or_else(|| {
                bundle
                    .account_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|email| !email.is_empty())
                    .map(str::to_owned)
            });
            identity.project_id = bundle.project_id.clone();
            identity
        }
        _ => oauth_account_from_bootstrap(raw_bootstrap).0,
    }
}

#[allow(clippy::result_large_err)]
async fn persist_pkce_flow(
    state: &AdminState,
    storage: &dyn Storage,
    state_token: &str,
    in_flight: &InFlightPkce,
) -> Result<(), Response> {
    let encrypted_payload = seal_pkce_payload(&state.aead, state_token, in_flight)
        .ok_or_else(|| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    let flow = StoredOAuthPkceFlow {
        state_token: state_token.to_owned(),
        encrypted_payload,
        created_at_unix_secs: in_flight.created_at_unix_secs,
        expires_at_unix_secs: in_flight
            .created_at_unix_secs
            .saturating_add(PKCE_FLOW_TTL_SECS),
    };
    storage
        .put_pkce_flow(&flow)
        .await
        .map_err(|error| storage_error_response(&error))
}

#[allow(clippy::result_large_err)]
async fn load_pkce_flow(
    state: &AdminState,
    storage: &dyn Storage,
    state_token: &str,
) -> Result<Option<(InFlightPkce, StoredOAuthPkceFlow)>, Response> {
    let now = cc_lb_clock::unix_secs(state.clock.now());
    let Some(flow) = storage
        .get_pkce_flow(state_token, now)
        .await
        .map_err(|error| storage_error_response(&error))?
    else {
        return Ok(None);
    };
    let in_flight = open_pkce_payload(&state.aead, &flow).ok_or_else(|| {
        invalid_state_response("stored PKCE handshake is corrupted — restart the OAuth flow")
    })?;
    Ok(Some((in_flight, flow)))
}

fn open_pkce_payload(aead: &AeadService, flow: &StoredOAuthPkceFlow) -> Option<InFlightPkce> {
    let payload = aead
        .decrypt(&flow.encrypted_payload, flow.state_token.as_bytes())
        .ok()?;
    serde_json::from_slice(&payload).ok()
}

async fn settle_device_draft_insert<F>(
    storage: &dyn OAuthPkceStore,
    clock: &dyn cc_lb_clock::Clock,
    snapshot: &StoredOAuthPkceFlow,
    result: StorageResult<UpstreamRecord>,
    lookup: impl FnOnce() -> F,
) -> StorageResult<UpstreamRecord>
where
    F: Future<Output = StorageResult<Option<UpstreamRecord>>>,
{
    let Err(insert_error) = result else {
        return result;
    };
    // Both UpstreamStore implementations report validation and constraint
    // rejections before the insert transaction can commit.
    if matches!(
        insert_error,
        StorageError::Conflict { .. } | StorageError::InvalidInput { .. }
    ) {
        if snapshot.expires_at_unix_secs > cc_lb_clock::unix_secs(clock.now()) {
            storage.insert_pkce_flow_if_absent(snapshot).await?;
        }
        return Err(insert_error);
    }
    // An ambiguous COMMIT can still complete after an empty read. Recover
    // an observed row, but never restore the draft in this branch.
    lookup().await?.ok_or(insert_error)
}

fn seal_pkce_payload(
    aead: &AeadService,
    state_token: &str,
    flow: &InFlightPkce,
) -> Option<Vec<u8>> {
    let payload = serde_json::to_vec(flow).ok()?;
    aead.encrypt(&payload, state_token.as_bytes()).ok()
}

#[allow(clippy::result_large_err)]
async fn delete_pkce_flow(storage: &dyn Storage, state_token: &str) -> Result<(), Response> {
    storage
        .delete_pkce_flow(state_token)
        .await
        .map_err(|error| storage_error_response(&error))
}

async fn replace_device_flow(
    aead: &AeadService,
    storage: &dyn OAuthPkceStore,
    state_token: &str,
    snapshot: &[u8],
    flow: &InFlightPkce,
) -> Result<(), Box<Response>> {
    let replacement = seal_pkce_payload(aead, state_token, flow)
        .ok_or_else(|| Box::new(StatusCode::INTERNAL_SERVER_ERROR.into_response()))?;
    check_device_flow_mutation(
        storage
            .replace_pkce_flow_if_current(state_token, snapshot, &replacement)
            .await,
    )
}

enum DeviceSuccess<'a> {
    Draft(&'a InFlightPkce),
    Reconnect {
        upstream_id: Uuid,
        expected_revision: u64,
    },
}

async fn commit_device_success(
    aead: &AeadService,
    clock: &dyn cc_lb_clock::Clock,
    storage: &dyn OAuthPkceStore,
    state_token: &str,
    mut expected: Vec<u8>,
    success: DeviceSuccess<'_>,
) -> Result<(), Box<Response>> {
    const MAX_ATTEMPTS: usize = 4;
    let replacement = match &success {
        DeviceSuccess::Draft(completed) => Some(
            seal_pkce_payload(aead, state_token, completed)
                .ok_or_else(|| Box::new(StatusCode::INTERNAL_SERVER_ERROR.into_response()))?,
        ),
        DeviceSuccess::Reconnect { .. } => None,
    };
    for attempt in 1..=MAX_ATTEMPTS {
        let result = if let Some(replacement) = &replacement {
            storage
                .replace_pkce_flow_if_current(state_token, &expected, replacement)
                .await
        } else {
            storage
                .delete_pkce_flow_if_current(state_token, &expected)
                .await
        };
        if result.map_err(|error| Box::new(storage_error_response(&error)))? {
            return Ok(());
        }
        if attempt == MAX_ATTEMPTS {
            break;
        }
        // A successful exchange takes priority over another poll for the same
        // target, but never overwrites a completed or different flow.
        let Some(current) = storage
            .get_pkce_flow(state_token, cc_lb_clock::unix_secs(clock.now()))
            .await
            .map_err(|error| Box::new(storage_error_response(&error)))?
        else {
            break;
        };
        let same_pending_target = match (&success, open_pkce_payload(aead, &current)) {
            (
                DeviceSuccess::Draft(completed),
                Some(InFlightPkce {
                    provider,
                    target: PkceTarget::PendingDraft { completed: None },
                    ..
                }),
            ) => completed.provider == provider,
            (
                DeviceSuccess::Reconnect {
                    upstream_id,
                    expected_revision,
                },
                Some(InFlightPkce {
                    provider: OAuthProvider::Xai | OAuthProvider::Muse,
                    target:
                        PkceTarget::ExistingUpstream {
                            upstream_id: current_id,
                            expected_revision: current_revision,
                            ..
                        },
                    ..
                }),
            ) => *upstream_id == current_id && *expected_revision == current_revision,
            _ => false,
        };
        if !same_pending_target {
            break;
        }
        expected = current.encrypted_payload;
    }
    check_device_flow_mutation(Ok(false))
}

async fn consume_device_flow(
    storage: &dyn Storage,
    state_token: &str,
    snapshot: &[u8],
) -> Result<(), Box<Response>> {
    check_device_flow_mutation(
        storage
            .delete_pkce_flow_if_current(state_token, snapshot)
            .await,
    )
}

fn check_device_flow_mutation(result: Result<bool, StorageError>) -> Result<(), Box<Response>> {
    match result {
        Ok(true) => Ok(()),
        Ok(false) => Err(Box::new(invalid_state_response(
            "OAuth device authorization changed or was used",
        ))),
        Err(error) => Err(Box::new(storage_error_response(&error))),
    }
}

fn encode_state(upstream_id: Uuid) -> Result<String, serde_json::Error> {
    let token = StateToken {
        upstream_id,
        nonce: Uuid::new_v4().to_string(),
    };
    serde_json::to_vec(&token).map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
}

fn decode_state(value: &str) -> Result<StateToken, ()> {
    let bytes = URL_SAFE_NO_PAD.decode(value).map_err(|_| ())?;
    serde_json::from_slice(&bytes).map_err(|_| ())
}

fn invalid_state_response(detail: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "invalid_state", "detail": detail })),
    )
        .into_response()
}

fn token_exchange_error_response(error: OAuthTokenError) -> Response {
    match error {
        OAuthTokenError::TokenEndpoint {
            status,
            code,
            description,
        } => {
            // Pass through Anthropic's structured OAuth2 error code when present,
            // otherwise default to `invalid_grant` (the most common cause: expired
            // or already-used authorization code, PKCE mismatch).
            let error_code = code.clone().unwrap_or_else(|| "invalid_grant".to_owned());
            let detail = match description.as_deref() {
                Some(desc) => {
                    format!("Anthropic rejected the authorization code ({status}): {desc}")
                }
                None => match code.as_deref() {
                    Some(c) => {
                        format!("Anthropic rejected the authorization code ({status}, {c})")
                    }
                    None => format!("Anthropic rejected the authorization code (HTTP {status})"),
                },
            };
            (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": error_code,
                    "detail": detail,
                    "provider_status": status.as_u16(),
                })),
            )
                .into_response()
        }
        OAuthTokenError::Http { reason } => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "error": "token_endpoint_unreachable",
                "detail": format!("Failed to reach Anthropic token endpoint: {reason}"),
            })),
        )
            .into_response(),
        OAuthTokenError::Json { reason } => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "error": "invalid_token_response",
                "detail": format!("Anthropic returned an unparseable token response: {reason}"),
            })),
        )
            .into_response(),
    }
}

fn storage_error_response(error: &StorageError) -> Response {
    match error {
        StorageError::Unavailable { .. } | StorageError::Transient { .. } => {
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
        StorageError::InvalidInput { field, reason } => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_input", "field": field, "detail": reason })),
        )
            .into_response(),
        StorageError::Conflict { .. } => {
            (StatusCode::CONFLICT, Json(json!({ "error": "conflict" }))).into_response()
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

fn scheduler_error_response(error: &SchedulerError) -> Response {
    tracing::error!(%error, "admin oauth scheduler seed failed");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

pub(super) async fn seed_oauth_reconnect_tasks(
    state: &AdminState,
    upstream: &UpstreamRecord,
    refresh_times: OAuthRefreshTimes,
) -> Result<(), SchedulerError> {
    let Some(scheduler) = state.scheduler.as_ref() else {
        return Ok(());
    };
    let seed_secs = cc_lb_clock::unix_secs(state.clock.now());
    seed_oauth_usage_poll(state, upstream, seed_secs).await?;
    // Reconnect must not immediately refresh the token just exchanged. Seed
    // the next refresh at the same cadence used by the refresh worker. The
    // generation suffix keeps a stale task for an older credential from
    // suppressing this replacement task.
    if !upstream.oauth_never_refresh {
        let task = oauth_reconnect_refresh_task(
            upstream.id,
            refresh_times,
            upstream.oauth_token_generation,
        );
        match scheduler.push_adaptive_task(task).await {
            Ok(()) | Err(SchedulerError::Conflict(_)) => {}
            Err(error) => return Err(error),
        }
    }
    if !WarmupLane::lanes_for_kind(upstream.kind).is_empty()
        && upstream.warmup_enabled
        && upstream.oauth_credentials.is_some()
        && upstream.deleted_at_unix_secs.is_none()
    {
        super::upstreams::push_warmup_bootstrap_tasks(state, upstream, seed_secs).await?;
    }
    Ok(())
}

fn oauth_reconnect_refresh_task(
    upstream_id: Uuid,
    refresh_times: OAuthRefreshTimes,
    generation: u64,
) -> SchedulerPushTask<AdaptiveJob> {
    let expires_at_unix_secs = refresh_times.expires_at_unix_secs;
    let job = OAuthRefreshJob::for_credential(upstream_id, generation, expires_at_unix_secs);
    let idempotency_key = job.generation_idempotency_key(generation, expires_at_unix_secs);
    SchedulerPushTask {
        args: AdaptiveJob::OAuthRefresh(job),
        idempotency_key: Some(idempotency_key),
        run_at_unix_secs: Some(refresh_times.due_at_unix_secs),
        max_attempts: None,
    }
}

async fn seed_oauth_usage_poll(
    state: &AdminState,
    upstream: &UpstreamRecord,
    seed_secs: u64,
) -> Result<(), SchedulerError> {
    let Some(scheduler) = state.scheduler.as_ref() else {
        return Ok(());
    };
    let mut job = OAuthUsagePollCronJob::new(seed_secs);
    if matches!(
        upstream.kind,
        UpstreamKind::OpenaiOauth | UpstreamKind::GeminiOauth
    ) {
        job.upstream_id = Some(upstream.id);
    }
    let task = SchedulerPushTask {
        args: CronJob::OAuthUsagePoll(job),
        idempotency_key: Some(format!(
            "oauth_usage_poll:connect:{}:{}",
            upstream.id, upstream.oauth_token_generation
        )),
        run_at_unix_secs: Some(seed_secs),
        max_attempts: None,
    };
    match scheduler.push_cron_task(task).await {
        Ok(()) | Err(SchedulerError::Conflict(_)) => Ok(()),
        Err(error) => Err(error),
    }
}

pub(super) async fn seed_oauth_bootstrap_tasks(
    state: &AdminState,
    upstream: &UpstreamRecord,
) -> Result<(), SchedulerError> {
    let Some(scheduler) = state.scheduler.as_ref() else {
        return Ok(());
    };
    let seed_secs = cc_lb_clock::unix_secs(state.clock.now());
    seed_oauth_usage_poll(state, upstream, seed_secs).await?;
    // A long-lived (365-day) credential must never be refreshed: scheduling a
    // refresh would revoke the 365-day access token within seconds. Only the
    // OAuth refresh bootstrap is skipped — a long-lived upstream is otherwise
    // fully managed and still receives its warmup bootstrap below.
    if !upstream.oauth_never_refresh {
        for task in oauth_bootstrap_tasks(upstream.id, upstream.oauth_token_generation, seed_secs) {
            match scheduler.push_adaptive_task(task).await {
                Ok(()) | Err(SchedulerError::Conflict(_)) => {}
                Err(error) => return Err(error),
            }
        }
    }
    if !WarmupLane::lanes_for_kind(upstream.kind).is_empty()
        && upstream.warmup_enabled
        && upstream.oauth_credentials.is_some()
        && upstream.deleted_at_unix_secs.is_none()
    {
        super::upstreams::push_warmup_bootstrap_tasks(state, upstream, seed_secs).await?;
    }
    Ok(())
}

fn oauth_bootstrap_tasks(
    upstream_id: Uuid,
    expected_generation: u64,
    seed_secs: u64,
) -> [SchedulerPushTask<AdaptiveJob>; 1] {
    [SchedulerPushTask {
        args: AdaptiveJob::OAuthRefresh(OAuthRefreshJob::with_expected_generation(
            upstream_id,
            expected_generation,
        )),
        idempotency_key: Some(format!(
            "adaptive:oauth_refresh:{upstream_id}:bootstrap:{seed_secs}"
        )),
        run_at_unix_secs: Some(seed_secs),
        max_attempts: None,
    }]
}

/// Hard-deletes an upstream that was already created atomically with its
/// OAuth credential when a later onboarding step (bootstrap task seeding or
/// subscription/organization metadata storage) fails, then discards the PKCE
/// draft. Crypto failures happen before the create and never reach this.
/// The serving view is rebuilt after compensation in both outcomes: a failed
/// delete leaves the upstream committed, and a successful delete must not
/// leave a view that another rebuild published meanwhile still serving it.
async fn rollback_oauth_draft_creation(
    state: &AdminState,
    storage: &dyn Storage,
    state_token: &str,
    upstream_id: Uuid,
    detail: String,
) -> Response {
    let rollback_error = UpstreamStore::hard_delete(storage, upstream_id).await.err();
    let response = discard_oauth_draft(storage, state_token, detail, rollback_error).await;
    rebuild_after_committed_failure(state, "oauth draft rollback").await;
    response
}

/// Rebuilds the serving replica's dynamic view from the committed state left
/// after a post-commit step failed (and any compensation ran). The caller
/// still returns that step's original error response unchanged.
pub(super) async fn rebuild_after_committed_failure(state: &AdminState, step: &'static str) {
    if let Err(error) = super::apply_dynamic_view_after_mutation(state).await {
        tracing::error!(
            error = %error,
            step,
            "admin v1 dynamic view rebind deferred after oauth post-commit failure"
        );
    }
}

/// Deletes the PKCE draft flow and returns the 500 `oauth_draft_create_failed`
/// response, folding any cleanup or rollback failure into `detail`.
async fn discard_oauth_draft(
    storage: &dyn Storage,
    state_token: &str,
    detail: String,
    rollback_error: Option<StorageError>,
) -> Response {
    let pkce_delete_error = storage.delete_pkce_flow(state_token).await.err();
    let detail = match pkce_delete_error {
        Some(error) => format!("{detail}; pkce flow cleanup failed: {error}"),
        None => detail,
    };
    let detail = match rollback_error {
        Some(error) => format!("{detail}; rollback delete failed: {error}"),
        None => detail,
    };
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": "oauth_draft_create_failed", "detail": detail })),
    )
        .into_response()
}

fn upstream_response(record: &UpstreamRecord) -> UpstreamResponse {
    UpstreamResponse {
        id: record.id.to_string(),
        name: record.name.clone(),
        kind: record.kind,
        base_url: record.base_url.clone(),
        enabled: record.enabled,
        warmup_enabled: record.warmup_enabled,
        warmup_dialect_plugin: record.warmup_dialect_plugin.clone(),
        spec_revision: record.revision,
        status: UpstreamStatusResponse {
            last_apply_error: record.last_apply_error.clone(),
            last_apply_at_unix_secs: record.last_apply_at_unix_secs,
            last_warmup_at_unix_secs: record.last_warmup_at_unix_secs,
        },
    }
}

fn suggest_name(meta: &OrganizationMetadataRecord, account_email: Option<&str>) -> String {
    let rate_suffix = rate_suffix(meta.rate_limit_tier.as_deref());
    if let Some(name) = meta
        .organization_name
        .as_deref()
        .and_then(non_generic_org_name)
    {
        return format!("{name}{rate_suffix}");
    }
    if let (Some(email_local_part), Some(short_type)) = (
        account_email.and_then(email_local_part),
        meta.organization_type.as_deref().and_then(short_org_type),
    ) {
        return format!("{email_local_part}-{short_type}{rate_suffix}");
    }
    meta.organization_type
        .clone()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "OAuth Upstream".to_owned())
}

fn non_generic_org_name(name: &str) -> Option<&str> {
    let trimmed = name.trim();
    (!trimmed.is_empty() && !trimmed.ends_with("'s Organization")).then_some(trimmed)
}

fn email_local_part(email: &str) -> Option<&str> {
    let local_part = email.split('@').next()?.trim();
    (!local_part.is_empty()).then_some(local_part)
}

fn short_org_type(org_type: &str) -> Option<&'static str> {
    match org_type {
        "claude_free" => Some("free"),
        "claude_max" => Some("max"),
        "claude_team" => Some("team"),
        "claude_pro" => Some("pro"),
        "claude_enterprise" => Some("enterprise"),
        _ => None,
    }
}

fn rate_suffix(rate_limit_tier: Option<&str>) -> &'static str {
    match rate_limit_tier {
        Some("5x") => "-5x",
        Some("20x") => "-20x",
        _ => "",
    }
}

async fn current_revision(storage: &dyn Storage, upstream_id: Uuid) -> Option<u64> {
    UpstreamStore::get_by_id(storage, upstream_id)
        .await
        .ok()
        .flatten()
        .map(|upstream| upstream.revision)
}

fn access_token_fingerprint(access_token: &str) -> String {
    let digest = Sha256::digest(access_token.as_bytes());
    to_hex(&digest[..4])
}

fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn normalize_oauth_code(input: &str) -> String {
    let trimmed = input.trim();
    if let Ok(url) = Url::parse(trimmed)
        && let Some((_, value)) = url.query_pairs().find(|(k, _)| k == "code")
    {
        return value.into_owned();
    }
    trimmed.split('#').next().unwrap_or(trimmed).to_string()
}
fn parse_openai_browser_code(input: &str, expected_state: &str) -> Result<String, &'static str> {
    let trimmed = input.trim();
    if let Ok(url) = Url::parse(trimmed) {
        if let Some(state) = url
            .query_pairs()
            .find(|(key, _)| key == "state")
            .map(|(_, value)| value.into_owned())
            && state != expected_state
        {
            return Err("state_mismatch");
        }
        return url
            .query_pairs()
            .find(|(key, _)| key == "code")
            .map(|(_, value)| value.into_owned())
            .filter(|code| !code.trim().is_empty())
            .ok_or("missing_code");
    }
    let code = trimmed.split('#').next().unwrap_or(trimmed).trim();
    (!code.is_empty())
        .then(|| code.to_owned())
        .ok_or("missing_code")
}

fn parse_gemini_browser_code(
    input: &str,
    expected_state: &str,
    redirect_uri: &Url,
) -> Result<String, &'static str> {
    let trimmed = input.trim();
    if let Ok(callback) = Url::parse(trimmed) {
        if callback.origin() != redirect_uri.origin() || callback.path() != redirect_uri.path() {
            return Err("invalid_redirect_uri");
        }
        let states = callback
            .query_pairs()
            .filter(|(key, _)| key == "state")
            .collect::<Vec<_>>();
        if states.len() != 1
            || states
                .first()
                .is_none_or(|(_, state)| state != expected_state)
        {
            return Err("state_mismatch");
        }
        let codes = callback
            .query_pairs()
            .filter(|(key, _)| key == "code")
            .collect::<Vec<_>>();
        return codes
            .first()
            .filter(|_| codes.len() == 1)
            .map(|(_, code)| code.trim().to_owned())
            .filter(|code| !code.is_empty())
            .ok_or("missing_code");
    }
    (!trimmed.is_empty() && !trimmed.chars().any(|ch| matches!(ch, '?' | '#' | '&')))
        .then(|| trimmed.to_owned())
        .ok_or("missing_code")
}

async fn request_openai_device_code(
    config: &OpenAiOAuthConfig,
    now: u64,
) -> Result<DeviceState, &'static str> {
    #[derive(Serialize)]
    struct Request<'a> {
        client_id: &'a str,
    }
    #[derive(Deserialize)]
    struct Response {
        device_auth_id: Option<String>,
        user_code: Option<String>,
        #[serde(default)]
        interval: Option<serde_json::Value>,
        #[serde(default)]
        expires_in: Option<u64>,
        #[serde(default)]
        expires_at: Option<String>,
    }
    let response = http_client()
        .post(config.device_usercode_url.clone())
        .json(&Request {
            client_id: &config.client_id,
        })
        .send()
        .await
        .map_err(|_| "device_login_unavailable")?;
    if response.status() == StatusCode::NOT_FOUND {
        return Err("device_login_unavailable");
    }
    if !response.status().is_success() {
        return Err("device_login_failed");
    }
    let body = response
        .json::<Response>()
        .await
        .map_err(|_| "device_login_failed")?;
    let device_auth_id = body.device_auth_id.ok_or("device_login_failed")?;
    let user_code = body.user_code.ok_or("device_login_failed")?;
    let poll_interval_secs = match body.interval {
        Some(value) => value
            .as_u64()
            .or_else(|| {
                value
                    .as_str()
                    .and_then(|interval| interval.parse::<u64>().ok())
            })
            .ok_or("device_login_failed")?,
        None => 5,
    }
    .max(1);
    let expires_at_unix_secs = match body.expires_at {
        Some(value) => chrono::DateTime::parse_from_rfc3339(&value)
            .ok()
            .and_then(|value| u64::try_from(value.timestamp()).ok())
            .ok_or("device_login_failed")?,
        None => now.saturating_add(body.expires_in.unwrap_or(PKCE_FLOW_TTL_SECS)),
    };
    Ok(DeviceState {
        device_auth_id,
        user_code,
        poll_interval_secs,
        expires_at_unix_secs,
        next_poll_at_unix_secs: None,
        muse_grant: None,
    })
}

enum OpenAiDevicePoll {
    Pending,
    Authorized {
        authorization_code: String,
        code_verifier: String,
    },
    Denied,
    SlowDown,
    Expired,
}

async fn poll_openai_device_code(
    config: &OpenAiOAuthConfig,
    device: &DeviceState,
) -> Result<OpenAiDevicePoll, ProviderCompletionError> {
    #[derive(Serialize)]
    struct Request<'a> {
        device_auth_id: &'a str,
        user_code: &'a str,
    }
    #[derive(Deserialize)]
    struct Response {
        authorization_code: Option<String>,
        code_verifier: Option<String>,
    }
    let response = http_client()
        .post(config.device_token_url.clone())
        .json(&Request {
            device_auth_id: &device.device_auth_id,
            user_code: &device.user_code,
        })
        .send()
        .await
        .map_err(|_| {
            ProviderCompletionError::failed(
                "device_poll",
                "Device authorization",
                "device_poll_failed",
            )
        })?;
    let status = response.status();
    let body = response.bytes().await.map_err(|_| {
        ProviderCompletionError::failed("device_poll", "Device authorization", "device_poll_failed")
    })?;
    let error_body = serde_json::from_slice::<serde_json::Value>(&body).ok();
    let provider_error = error_body.as_ref().and_then(|value| {
        value
            .get("error")
            .and_then(serde_json::Value::as_str)
            .or_else(|| value.get("code").and_then(serde_json::Value::as_str))
            .filter(|code| {
                code.len() <= 80
                    && *code != device.device_auth_id
                    && *code != device.user_code
                    && code
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
            })
            .map(str::to_owned)
    });
    if status == StatusCode::TOO_MANY_REQUESTS || provider_error.as_deref() == Some("slow_down") {
        return Ok(OpenAiDevicePoll::SlowDown);
    }
    if status == StatusCode::GONE
        || matches!(
            provider_error.as_deref(),
            Some("expired_token" | "expired" | "device_code_expired")
        )
    {
        return Ok(OpenAiDevicePoll::Expired);
    }
    if status == StatusCode::UNAUTHORIZED || provider_error.as_deref() == Some("access_denied") {
        return Ok(OpenAiDevicePoll::Denied);
    }
    if status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND {
        return Ok(OpenAiDevicePoll::Pending);
    }
    if !status.is_success() {
        let mut error = ProviderCompletionError::failed(
            "device_poll",
            "Device authorization",
            "device_poll_failed",
        );
        error.provider_code = provider_error;
        error.provider_status = Some(status.as_u16());
        error.detail = format!(
            "Device authorization was rejected (HTTP {}).",
            status.as_u16()
        );
        return Err(error);
    }
    let body = serde_json::from_slice::<Response>(&body).map_err(|_| {
        ProviderCompletionError::failed("device_poll", "Device authorization", "device_poll_failed")
    })?;
    match (body.authorization_code, body.code_verifier) {
        (Some(authorization_code), Some(code_verifier)) => Ok(OpenAiDevicePoll::Authorized {
            authorization_code,
            code_verifier,
        }),
        _ => Ok(OpenAiDevicePoll::Pending),
    }
}

async fn complete_gemini_oauth(
    handshake: PkceHandshakeState,
    code: String,
    config: &AntigravityOAuthConfig,
    clock: &dyn cc_lb_clock::Clock,
) -> Result<(cc_lb_storage_api::OAuthCredentials, OAuthAccountIdentity), ProviderCompletionError> {
    let (credentials, _) = complete_pkce_form_flow(
        handshake,
        code,
        Some(&config.client_secret),
        config.redirect_uri.clone(),
        Arc::new(HyperOAuthHttpClient::new()),
        clock,
    )
    .await
    .map_err(ProviderCompletionError::token)?;
    let client = http_client();
    let mut identity = gemini_account_identity(&client, config, &credentials.access_token).await?;
    let base = config.code_assist_url.as_str().trim_end_matches('/');
    let endpoint = format!("{}/v1internal", base.trim_end_matches("/v1internal"));
    let load = provider_completion_json(
        client
            .post(format!("{endpoint}:loadCodeAssist"))
            .bearer_auth(&credentials.access_token)
            .header(reqwest::header::USER_AGENT, &config.user_agent)
            .json(&json!({ "metadata": { "ideType": "ANTIGRAVITY" } })),
        "load_code_assist",
        "loadCodeAssist",
        &credentials.access_token,
    )
    .await?;
    let current_tier = load.get("currentTier").filter(|tier| !tier.is_null());
    if current_tier.is_none()
        && load
            .get("ineligibleTiers")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|tiers| {
                tiers.iter().any(|tier| {
                    tier.get("reasonCode").and_then(serde_json::Value::as_str)
                        == Some("VALIDATION_REQUIRED")
                        && tier
                            .get("validationUrl")
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|url| !url.is_empty())
                })
            })
    {
        let mut error = gemini_setup_error(&load, &credentials);
        error.code = "account_validation_required";
        return Err(error);
    }
    let tier_identity = gemini_identity_from_responses(&load, &serde_json::Value::Null);
    let plan = tier_identity.plan.as_deref();
    let (project_id, plan) = if let Some(project_id) = gemini_project_from_response(&load) {
        (project_id, plan.unwrap_or("free-tier").to_owned())
    } else {
        let default_tier = load
            .get("allowedTiers")
            .and_then(serde_json::Value::as_array)
            .and_then(|tiers| {
                tiers.iter().find(|tier| {
                    tier.get("isDefault").and_then(serde_json::Value::as_bool) == Some(true)
                })
            });
        let tier_id = default_tier
            .and_then(|tier| tier.get("id"))
            .and_then(serde_json::Value::as_str)
            .or(plan)
            .unwrap_or("free-tier");
        let onboard_body = json!({
            "tier_id": tier_id,
            "metadata": { "ide_type": "ANTIGRAVITY", "ide_version": "2.24.0", "ide_name": "antigravity" }
        });
        let mut onboard = provider_completion_json(
            client
                .post(format!("{endpoint}:onboardUser"))
                .bearer_auth(&credentials.access_token)
                .header(reqwest::header::ACCEPT, "*/*")
                .header(
                    reqwest::header::USER_AGENT,
                    format!("{} google-api-nodejs-client/10.3.0", config.user_agent),
                )
                .header("X-Goog-Api-Client", "gl-node/22.21.1")
                .json(&onboard_body),
            "onboard_user",
            "onboardUser",
            &credentials.access_token,
        )
        .await?;
        let operation_name = onboard
            .get("name")
            .and_then(serde_json::Value::as_str)
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
        let mut project_id = onboard
            .get("response")
            .and_then(gemini_project_from_response);
        for _ in 0..5 {
            if onboard.get("done").and_then(serde_json::Value::as_bool) == Some(true) {
                break;
            }
            let Some(name) = operation_name.as_deref() else {
                break;
            };
            tokio::time::sleep(Duration::from_secs(2)).await;
            onboard = provider_completion_json(
                client
                    .get(format!("{endpoint}/{name}"))
                    .bearer_auth(&credentials.access_token)
                    .header(reqwest::header::USER_AGENT, &config.user_agent),
                "onboard_user",
                "onboardUser",
                &credentials.access_token,
            )
            .await?;
            project_id = onboard
                .get("response")
                .and_then(gemini_project_from_response)
                .or(project_id);
        }
        (
            project_id.ok_or_else(|| gemini_setup_error(&load, &credentials))?,
            tier_id.to_owned(),
        )
    };
    identity.plan_name = (tier_identity.plan.as_deref() == Some(plan.as_str()))
        .then_some(tier_identity.plan_name)
        .flatten();
    identity.plan = Some(plan);
    identity.project_id = Some(project_id);
    Ok((credentials, identity))
}

async fn gemini_account_identity(
    client: &reqwest::Client,
    config: &AntigravityOAuthConfig,
    access_token: &str,
) -> Result<OAuthAccountIdentity, ProviderCompletionError> {
    let userinfo = provider_completion_json(
        client
            .get(config.userinfo_url.clone())
            .bearer_auth(access_token)
            .header(reqwest::header::USER_AGENT, &config.user_agent),
        "userinfo",
        "Google userinfo",
        access_token,
    )
    .await?;
    let identity = gemini_identity_from_responses(&serde_json::Value::Null, &userinfo);
    if identity.account_email.is_none() {
        return Err(ProviderCompletionError {
            code: "missing_account_identity",
            stage: "userinfo",
            provider_code: None,
            detail: "Google userinfo did not return an account email.".to_owned(),
            status: StatusCode::BAD_REQUEST,
            provider_status: None,
        });
    }
    Ok(identity)
}

fn gemini_project_id(value: Option<&serde_json::Value>) -> Option<String> {
    let value = value?;
    value
        .as_str()
        .or_else(|| value.get("id").and_then(serde_json::Value::as_str))
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

fn gemini_project_from_response(value: &serde_json::Value) -> Option<String> {
    ["cloudaicompanionProject", "projectId", "project"]
        .iter()
        .find_map(|key| gemini_project_id(value.get(key)))
}

fn gemini_setup_error(
    load: &serde_json::Value,
    credentials: &cc_lb_storage_api::OAuthCredentials,
) -> ProviderCompletionError {
    let mut error = ProviderCompletionError::missing_project();
    let Some(tiers) = load
        .get("ineligibleTiers")
        .and_then(serde_json::Value::as_array)
        .filter(|tiers| !tiers.is_empty())
    else {
        return error;
    };
    let reasons = tiers
        .iter()
        .flat_map(|tier| {
            [
                tier.get("reasonMessage").or_else(|| tier.get("reasonCode")),
                tier.get("validationErrorMessage"),
            ]
        })
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .filter(|reason| !reason.trim().is_empty())
        .map(|reason| {
            let mut reason = reason.to_owned();
            for token in [&credentials.access_token, &credentials.refresh_token] {
                if !token.is_empty() {
                    reason = reason.replace(token, "[redacted]");
                }
            }
            reason
                .chars()
                .filter(|ch| !ch.is_control())
                .take(240)
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join(", ");
    error.code = "ineligible_tier";
    error.stage = "load_code_assist";
    error.detail = if reasons.is_empty() {
        "Google reported that this account is ineligible for Code Assist.".to_owned()
    } else {
        format!("Code Assist account eligibility: {reasons}")
    };
    error
}

struct ProviderCompletionError {
    code: &'static str,
    stage: &'static str,
    provider_code: Option<String>,
    detail: String,
    status: StatusCode,
    provider_status: Option<u16>,
}

impl ProviderCompletionError {
    fn token(error: OAuthTokenError) -> Self {
        match error {
            OAuthTokenError::TokenEndpoint {
                status,
                code,
                description,
            } => {
                let reason = description.or_else(|| code.clone());
                Self {
                    code: "token_exchange_rejected",
                    stage: "token_exchange",
                    provider_code: code,
                    detail: reason.map_or_else(
                        || format!("Token exchange was rejected (HTTP {}).", status.as_u16()),
                        |reason| {
                            format!(
                                "Token exchange was rejected (HTTP {}): {reason}",
                                status.as_u16()
                            )
                        },
                    ),
                    status: StatusCode::BAD_REQUEST,
                    provider_status: Some(status.as_u16()),
                }
            }
            OAuthTokenError::Http { .. } => Self::failed(
                "token_exchange",
                "Token endpoint",
                "token_endpoint_unreachable",
            ),
            OAuthTokenError::Json { .. } => {
                Self::failed("token_exchange", "Token endpoint", "invalid_token_response")
            }
        }
    }

    fn failed(stage: &'static str, label: &str, code: &'static str) -> Self {
        Self {
            code,
            stage,
            provider_code: None,
            detail: format!("{label} could not be completed."),
            status: StatusCode::BAD_GATEWAY,
            provider_status: None,
        }
    }

    fn missing_project() -> Self {
        Self {
            code: "missing_project_id",
            stage: "onboard_user",
            provider_code: None,
            detail: "Code Assist did not return a usable project ID.".to_owned(),
            status: StatusCode::BAD_REQUEST,
            provider_status: None,
        }
    }
}

async fn provider_completion_json(
    request: reqwest::RequestBuilder,
    stage: &'static str,
    label: &str,
    access_token: &str,
) -> Result<serde_json::Value, ProviderCompletionError> {
    let failed = || {
        ProviderCompletionError::failed(
            stage,
            label,
            match stage {
                "userinfo" => "userinfo_failed",
                "load_code_assist" => "load_code_assist_failed",
                _ => "onboard_user_failed",
            },
        )
    };
    let response = request.send().await.map_err(|_| failed())?;
    let status = response.status();
    let body = response.bytes().await.map_err(|_| failed())?;
    let value = serde_json::from_slice::<serde_json::Value>(&body).ok();
    if !status.is_success()
        || value
            .as_ref()
            .is_some_and(|value| value.get("error").is_some())
    {
        let error_value = value.as_ref().and_then(|value| value.get("error"));
        let provider_code = error_value
            .and_then(|error| {
                error
                    .as_str()
                    .or_else(|| error.get("status").and_then(serde_json::Value::as_str))
            })
            .filter(|code| {
                code.len() <= 80
                    && *code != access_token
                    && code
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
            })
            .map(str::to_owned);
        let reason = value
            .as_ref()
            .and_then(|value| {
                value
                    .get("error_description")
                    .and_then(serde_json::Value::as_str)
            })
            .or_else(|| {
                error_value
                    .and_then(|value| value.get("message").and_then(serde_json::Value::as_str))
            })
            .or(provider_code.as_deref())
            .map(|reason| {
                reason
                    .replace(access_token, "[redacted]")
                    .chars()
                    .filter(|ch| !ch.is_control())
                    .take(240)
                    .collect::<String>()
            });
        let mut error = failed();
        error.detail = reason.map_or_else(
            || format!("{label} was rejected (HTTP {}).", status.as_u16()),
            |reason| format!("{label} was rejected (HTTP {}): {reason}", status.as_u16()),
        );
        error.provider_code = provider_code;
        error.provider_status = Some(status.as_u16());
        return Err(error);
    }
    value.ok_or_else(failed)
}

#[derive(Clone)]
struct CompletionFailureLog {
    provider: OAuthProvider,
    stage: &'static str,
    provider_code: Option<String>,
    code: &'static str,
}

fn finish_provider_completion(provider: OAuthProvider, response: Response) -> Response {
    if provider != OAuthProvider::Anthropic
        && (response.status().is_client_error() || response.status().is_server_error())
    {
        let failure = response.extensions().get::<CompletionFailureLog>();
        tracing::warn!(
            provider = ?failure.map(|failure| failure.provider).unwrap_or(provider),
            stage = failure.map(|failure| failure.stage).unwrap_or("completion"),
            provider_error_code = failure.and_then(|failure| failure.provider_code.as_deref()).unwrap_or("unknown"),
            error = failure.map(|failure| failure.code).unwrap_or("completion_failed"),
            "OAuth completion failed"
        );
    }
    response
}

fn oauth_provider_error_response(
    provider: OAuthProvider,
    error: ProviderCompletionError,
) -> Response {
    let failure = CompletionFailureLog {
        provider,
        stage: error.stage,
        provider_code: error.provider_code.clone(),
        code: error.code,
    };
    let mut response = (
        error.status,
        Json(json!({
            "error": error.code,
            "detail": error.detail,
            "stage": error.stage,
            "provider_error": error.provider_code,
            "provider_status": error.provider_status,
        })),
    )
        .into_response();
    response.extensions_mut().insert(failure);
    response
}

fn provider_flow_error(
    provider: OAuthProvider,
    code: &'static str,
    status: StatusCode,
) -> Response {
    let detail = match code {
        "oauth_client_not_configured" => {
            "Configure oauth.antigravity.client_id and oauth.antigravity.client_secret before starting Gemini subscription OAuth."
        }
        "device_code_expired" => "The device code expired. Start a new connection.",
        "access_denied" => "The provider denied this connection.",
        "slow_down" => "Wait before checking the device connection again.",
        "state_mismatch" => {
            "The callback belongs to a different connection. Use the current login link."
        }
        "missing_existing_identity" => "The saved account identity could not be verified.",
        "missing_account_identity" => "The provider did not return an account identity.",
        "account_mismatch" if provider == OAuthProvider::Muse => {
            "Reconnect with the same Meta account as the saved upstream."
        }
        "account_mismatch" => "Reconnect with the same xAI account as the saved upstream.",
        "origin_changed" => cc_lb_control::muse_key_exchange::MUSE_ORIGIN_CHANGED,
        "credential_rejected" => "Meta rejected this login. Sign in to Muse Code again.",
        "muse_exchange_failed" => "Meta did not answer the key exchange. Try again.",
        "muse_key_unavailable" => {
            "Meta did not issue an API key for this account. Check the account's Muse Code plan and billing."
        }
        _ => "The connection could not be completed.",
    };
    oauth_provider_error_response(
        provider,
        ProviderCompletionError {
            code,
            stage: if code.starts_with("device_") || matches!(code, "slow_down" | "access_denied") {
                "device_poll"
            } else {
                "identity"
            },
            provider_code: matches!(code, "slow_down" | "access_denied").then(|| code.to_owned()),
            detail: detail.to_owned(),
            status,
            provider_status: None,
        },
    )
}
async fn complete_provider_oauth(
    state: &AdminState,
    storage: &dyn Storage,
    identity: &AdminIdentity,
    upstream_id: Uuid,
    current: UpstreamRecord,
    loaded: (InFlightPkce, StoredOAuthPkceFlow),
    payload: CompleteRequest,
) -> Response {
    let (in_flight, mut snapshot) = loaded;
    let provider = in_flight.provider;
    let response = async {
        if (current.kind == UpstreamKind::OpenaiOauth
            && in_flight.provider != OAuthProvider::Openai)
            || (current.kind == UpstreamKind::GeminiOauth
                && in_flight.provider != OAuthProvider::Gemini)
            || (current.kind == UpstreamKind::XaiOauth && provider != OAuthProvider::Xai)
            || (current.kind == UpstreamKind::MuseOauth && provider != OAuthProvider::Muse)
        {
            return invalid_state_response("state token provider does not match this upstream");
        }
        let expected_revision = match &in_flight.target {
            PkceTarget::ExistingUpstream {
                expected_revision, ..
            } => *expected_revision,
            PkceTarget::PendingDraft { .. } => {
                return invalid_state_response("state token is for an OAuth draft");
            }
        };
        if expected_revision != current.revision {
            return (
                StatusCode::CONFLICT,
                Json(json!({ "error": "stale_revision", "current_revision": current.revision })),
            )
                .into_response();
        }
        let device_bundle = if provider.uses_leased_device_flow() {
            match device_reconnect_bundle(state, &current, upstream_id, provider) {
                Some(bundle) => Some(bundle),
                None => {
                    if let Err(response) = consume_device_flow(
                        storage,
                        &payload.state_token,
                        &snapshot.encrypted_payload,
                    )
                    .await
                    {
                        return *response;
                    }
                    return missing_existing_identity(provider);
                }
            }
        } else {
            None
        };
        let mut muse_exchange = None;
        let (credentials, account_identity) = if provider == OAuthProvider::Xai {
            match complete_xai_device(
                state,
                storage,
                &payload.state_token,
                &in_flight,
                &mut snapshot.encrypted_payload,
                XAI_OAUTH_TOKEN_URL,
            )
            .await
            {
                Ok(value) => value,
                Err(response) => return *response,
            }
        } else if provider == OAuthProvider::Muse {
            let sealed = std::mem::take(&mut snapshot.encrypted_payload);
            match muse::complete_muse_device(
                state,
                storage,
                &payload.state_token,
                &in_flight,
                sealed,
                &muse::MuseEndpoints::current(),
            )
            .await
            {
                Ok((login, sealed)) => {
                    snapshot.encrypted_payload = sealed;
                    let credentials = login.credentials();
                    let identity = muse::identity(&login.exchange);
                    muse_exchange = Some(login.exchange);
                    (credentials, identity)
                }
                Err(response) => return *response,
            }
        } else if current.kind == UpstreamKind::OpenaiOauth {
            let Some(handshake) = in_flight.handshake.clone() else {
                return invalid_state_response("missing PKCE handshake");
            };
            let config = state.config.oauth.openai.clone().unwrap_or_default();
            let (handshake, authorization_code, redirect_uri) = if let Some(device) =
                in_flight.device.clone()
            {
                let poll_interval_secs = Some(device.poll_interval_secs);
                if cc_lb_clock::unix_secs(state.clock.now()) >= device.expires_at_unix_secs {
                    return provider_flow_error(
                        provider,
                        "device_code_expired",
                        StatusCode::BAD_REQUEST,
                    );
                }
                let poll = match poll_openai_device_code(&config, &device).await {
                    Ok(result) => result,
                    Err(error) => return oauth_provider_error_response(in_flight.provider, error),
                };
                let (authorization_code, code_verifier) = match poll {
                    OpenAiDevicePoll::Pending => {
                        if let Err(response) =
                            persist_pkce_flow(state, storage, &payload.state_token, &in_flight)
                                .await
                        {
                            return response;
                        }
                        return (
                            StatusCode::ACCEPTED,
                            Json(json!({
                                "status": "pending",
                                "poll_interval_secs": poll_interval_secs
                            })),
                        )
                            .into_response();
                    }
                    OpenAiDevicePoll::SlowDown => {
                        return provider_flow_error(
                            provider,
                            "slow_down",
                            StatusCode::TOO_MANY_REQUESTS,
                        );
                    }
                    OpenAiDevicePoll::Expired => {
                        return provider_flow_error(
                            provider,
                            "device_code_expired",
                            StatusCode::BAD_REQUEST,
                        );
                    }
                    OpenAiDevicePoll::Denied => {
                        return provider_flow_error(
                            provider,
                            "access_denied",
                            StatusCode::BAD_REQUEST,
                        );
                    }
                    OpenAiDevicePoll::Authorized {
                        authorization_code,
                        code_verifier,
                    } => (authorization_code, code_verifier),
                };
                (
                    handshake.with_verifier(code_verifier),
                    authorization_code,
                    config.device_redirect_uri.clone(),
                )
            } else {
                let Some(code) = payload.code.as_deref() else {
                    return invalid_state_response("authorization code is required");
                };
                let authorization_code = match parse_openai_browser_code(code, &payload.state_token)
                {
                    Ok(code) => code,
                    Err("state_mismatch") => {
                        return provider_flow_error(
                            provider,
                            "state_mismatch",
                            StatusCode::BAD_REQUEST,
                        );
                    }
                    Err(_) => {
                        return invalid_state_response("authorization code is required");
                    }
                };
                (
                    handshake,
                    authorization_code,
                    config.browser_redirect_uri.clone(),
                )
            };
            let (credentials, account_identity) = match complete_pkce_form_flow(
                handshake,
                authorization_code,
                None,
                redirect_uri,
                Arc::new(HyperOAuthHttpClient::new()),
                &*state.clock,
            )
            .await
            {
                Ok(value) => value,
                Err(error) => {
                    return oauth_provider_error_response(
                        in_flight.provider,
                        ProviderCompletionError::token(error),
                    );
                }
            };
            (credentials, account_identity)
        } else {
            let Some(config) = state.config.oauth.antigravity.clone() else {
                return provider_flow_error(
                    provider,
                    "oauth_client_not_configured",
                    StatusCode::BAD_REQUEST,
                );
            };
            if config.missing_client_credentials().is_some() {
                return provider_flow_error(
                    provider,
                    "oauth_client_not_configured",
                    StatusCode::BAD_REQUEST,
                );
            }
            let Some(code) = payload.code.as_deref() else {
                return invalid_state_response("authorization code is required");
            };
            let Some(handshake) = in_flight.handshake else {
                return invalid_state_response("missing PKCE handshake");
            };
            let (credentials, account_identity) = match complete_gemini_oauth(
                handshake,
                match parse_gemini_browser_code(code, &payload.state_token, &config.redirect_uri) {
                    Ok(code) => code,
                    Err("state_mismatch") => {
                        return provider_flow_error(
                            provider,
                            "state_mismatch",
                            StatusCode::BAD_REQUEST,
                        );
                    }
                    Err(_) => return invalid_state_response("invalid authorization callback"),
                },
                &config,
                &*state.clock,
            )
            .await
            {
                Ok(value) => value,
                Err(error) => return oauth_provider_error_response(in_flight.provider, error),
            };
            (credentials, account_identity)
        };
        let mut old_bundle = if let Some(bundle) = device_bundle {
            bundle
        } else {
            let Some(mut bundle) = decrypt_saved_oauth_bundle(state, &current, upstream_id) else {
                return provider_flow_error(
                    provider,
                    "missing_existing_identity",
                    StatusCode::CONFLICT,
                );
            };
            if bundle
                .account_id
                .as_deref()
                .is_none_or(|value| value.trim().is_empty())
            {
                bundle.account_id = if current.kind == UpstreamKind::OpenaiOauth {
                    cc_lb_oauth_protocol::account_id_from_access_token(&bundle.access_token)
                } else {
                    let config = state.config.oauth.antigravity.clone().unwrap_or_default();
                    gemini_account_identity(&http_client(), &config, &bundle.access_token)
                        .await
                        .ok()
                        .and_then(|identity| identity.account_email)
                };
            }
            bundle
        };
        let new_account = match reconnect_account_id(
            provider,
            old_bundle.account_id.as_deref(),
            &account_identity,
        )
        .and_then(|account| {
            muse::ensure_key_origin(
                muse_exchange.as_deref(),
                old_bundle.muse.as_ref(),
                current.base_url.as_ref(),
            )?;
            Ok(account)
        }) {
            Ok(account) => account.to_owned(),
            Err(response) => {
                if provider.uses_leased_device_flow()
                    && let Err(response) = consume_device_flow(
                        storage,
                        &payload.state_token,
                        &snapshot.encrypted_payload,
                    )
                    .await
                {
                    return *response;
                }
                return response;
            }
        };
        let reset_quota = current.kind == UpstreamKind::GeminiOauth
            && (old_bundle.project_id != account_identity.project_id
                || old_bundle.oauth_profile != cc_lb_aead::GeminiOAuthProfile::Antigravity);
        old_bundle.access_token = credentials.access_token;
        old_bundle.refresh_token = credentials.refresh_token;
        old_bundle.expires_at_unix_secs = credentials.expires_at;
        old_bundle.issued_at_unix_secs = credentials.issued_at_unix_secs;
        old_bundle.refresh_token_expires_at_unix_secs =
            credentials.refresh_token_expires_at_unix_secs;
        old_bundle.account_id = Some(new_account);
        old_bundle.project_id = account_identity.project_id.clone();
        old_bundle.scopes = credentials.scopes;
        old_bundle.never_refresh = muse_exchange.is_some();
        old_bundle.muse = muse_exchange.as_deref().and_then(|exchange| {
            muse::minted_key(exchange, cc_lb_clock::unix_secs(state.clock.now()))
        });
        if current.kind == UpstreamKind::GeminiOauth {
            old_bundle.oauth_profile = cc_lb_aead::GeminiOAuthProfile::Antigravity;
        }
        let encrypted = match AeadEncryptedField::<OAuthTokenBundle>::encrypt(
            &state.aead,
            &old_bundle,
            upstream_id.as_bytes(),
        ) {
            Ok(value) => value,
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        };
        let updated = match persist_reconnect_grant(
            &state.aead,
            state.clock.as_ref(),
            storage,
            provider,
            &current,
            snapshot,
            (encrypted, reset_quota),
        )
        .await
        {
            Ok(updated) => updated,
            Err(response) => return *response,
        };
        if provider == OAuthProvider::Xai {
            let observed_at = now_observation_millis(state);
            let observation = XaiSubscriptionObservation::fetch(
                updated.base_url.as_ref(),
                &old_bundle.access_token,
            )
            .await;
            match storage
                .get_upstream_subscription_metadata(upstream_id)
                .await
            {
                Ok(previous) => {
                    let (record, _) = observation.metadata_record(
                        upstream_id,
                        updated.oauth_token_generation,
                        account_identity,
                        previous.as_ref(),
                        observed_at,
                    );
                    store_onboarding_metadata(storage, &updated, &record, previous.as_ref()).await;
                }
                Err(error) => {
                    tracing::warn!(%upstream_id, %error, "xAI subscription metadata read failed")
                }
            }
            let mut samples = observation.quota_samples(upstream_id, observed_at);
            publish_onboarding_quota(
                storage,
                &state.dynamic_view,
                &updated,
                &xai_quota_fence(&updated),
                &mut samples,
            )
            .await;
        } else if let Some(exchange) = muse_exchange.as_deref() {
            muse::publish_exchange(state, storage, &updated, exchange).await;
        } else {
            let records = provider_metadata_records(
                upstream_id,
                &account_identity,
                cc_lb_clock::unix_millis(state.clock.now()),
            );
            if let Err(error) = storage
                .put_upstream_subscription_metadata(&records.subscription_metadata_record)
                .await
            {
                rebuild_after_committed_failure(state, "oauth reconnect identity persistence")
                    .await;
                return storage_error_response(&error);
            }
        }
        if let Err(error) =
            seed_oauth_reconnect_tasks(state, &updated, OAuthRefreshTimes::of(&old_bundle)).await
        {
            rebuild_after_committed_failure(state, "oauth reconnect scheduler seeding").await;
            return scheduler_error_response(&error);
        }
        let access_token_fingerprint = access_token_fingerprint(&old_bundle.access_token);
        let audit_action = AuditPayload::UpstreamOauthComplete {
            upstream_id: upstream_id.to_string(),
            upstream_name: current.name.clone(),
            // 0 records an unknown expiry.
            expires_at_unix_secs: old_bundle.known_expires_at_unix_secs().unwrap_or(0),
            access_token_fingerprint: access_token_fingerprint.clone(),
        }
        .to_string();
        let route = format!("/admin/v1/upstreams/{upstream_id}/oauth/complete");
        if let Err(error) = record_admin_audit(
            state,
            AdminAuditEvent {
                identity: Some(identity),
                system_component: None,
                action: &audit_action,
                route: &route,
                target_principal_id: None,
                target_upstream: Some(&current.name),
                api_key_id: None,
                status: StatusCode::OK.as_u16(),
                payload: None,
            },
        )
        .await
        {
            tracing::error!(error = %error, "admin audit write failed");
            rebuild_after_audit_failure(state).await;
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "audit_write_failed" })),
            )
                .into_response();
        }
        let mut response = Json(CompleteResponse {
            upstream_id: updated.id,
            expires_at_unix_secs: old_bundle.known_expires_at_unix_secs(),
            access_token_fingerprint,
            mode: (provider != OAuthProvider::Muse).then_some(OAuthTokenMode::Refreshing),
            long_lived_fallback: false,
            fallback_reason: None,
            granted_expires_in_secs: None,
        })
        .into_response();
        add_dynamic_rebind_headers(&mut response, state).await;
        response
    }
    .await;
    finish_provider_completion(provider, response)
}

fn now_observation_millis(state: &AdminState) -> u64 {
    u64::try_from(cc_lb_clock::unix_millis(state.clock.now())).unwrap_or(u64::MAX)
}

async fn store_onboarding_metadata(
    storage: &dyn Storage,
    upstream: &UpstreamRecord,
    record: &UpstreamSubscriptionMetadataRecord,
    previous: Option<&UpstreamSubscriptionMetadataRecord>,
) {
    if previous
        .is_some_and(|stored| stored.observed_at_unix_millis > record.observed_at_unix_millis)
    {
        return;
    }
    if let Err(error) = storage
        .compare_and_put_upstream_subscription_metadata(
            record,
            upstream.oauth_token_generation,
            previous,
        )
        .await
    {
        tracing::warn!(upstream_id = %upstream.id, %error, "subscription metadata write failed");
    }
}

async fn publish_onboarding_quota(
    storage: &dyn Storage,
    dynamic_view: &cc_lb_control::DynamicViewHolder,
    upstream: &UpstreamRecord,
    fence: &cc_lb_storage_api::SubscriptionQuotaPollFence,
    samples: &mut [cc_lb_storage_api::SubscriptionQuotaSample],
) {
    if samples.is_empty() {
        return;
    }
    for sample in &mut *samples {
        sample.upstream_id = upstream.id;
    }
    match storage.record_subscription_quota_poll(samples, fence).await {
        Ok(true) => {
            let view = dynamic_view.load();
            for sample in samples {
                view.subscription_quota_cache.upsert_observation(sample);
            }
        }
        Ok(false) => {}
        Err(error) => {
            tracing::warn!(upstream_id = %upstream.id, %error, "subscription quota write failed");
        }
    }
}

async fn persist_reconnect_grant(
    aead: &AeadService,
    clock: &dyn cc_lb_clock::Clock,
    storage: &dyn Storage,
    provider: OAuthProvider,
    current: &UpstreamRecord,
    snapshot: StoredOAuthPkceFlow,
    (encrypted, reset_quota): (EncryptedOAuthTokens, bool),
) -> Result<UpstreamRecord, Box<Response>> {
    if provider.uses_leased_device_flow() {
        commit_device_success(
            aead,
            clock,
            storage,
            &snapshot.state_token,
            snapshot.encrypted_payload,
            DeviceSuccess::Reconnect {
                upstream_id: current.id,
                expected_revision: current.revision,
            },
        )
        .await?;
    } else {
        delete_pkce_flow(storage, &snapshot.state_token)
            .await
            .map_err(Box::new)?;
    }
    let result = if reset_quota {
        storage
            .store_oauth_tokens_and_reset_quota(current.id, current.revision, encrypted, false)
            .await
    } else {
        let never_refresh = provider == OAuthProvider::Muse;
        storage
            .store_oauth_tokens(current.id, current.revision, encrypted, never_refresh)
            .await
    };
    match result {
        Ok(value) => Ok(value),
        Err(StorageError::Conflict { .. }) => Err(Box::new(
            (
                StatusCode::CONFLICT,
                Json(json!({ "error": "stale_revision" })),
            )
                .into_response(),
        )),
        Err(error) => Err(Box::new(storage_error_response(&error))),
    }
}

fn decrypt_saved_oauth_bundle(
    state: &AdminState,
    upstream: &UpstreamRecord,
    upstream_id: Uuid,
) -> Option<OAuthTokenBundle> {
    upstream
        .oauth_credentials
        .as_ref()?
        .decrypt(state.aead.as_ref(), upstream_id.as_bytes())
        .ok()
}

fn device_reconnect_bundle(
    state: &AdminState,
    upstream: &UpstreamRecord,
    upstream_id: Uuid,
    provider: OAuthProvider,
) -> Option<OAuthTokenBundle> {
    let mut bundle = decrypt_saved_oauth_bundle(state, upstream, upstream_id)?;
    if provider == OAuthProvider::Xai
        && bundle
            .account_id
            .as_deref()
            .is_none_or(|value| value.trim().is_empty())
    {
        bundle.account_id = xai_identity_from_token(&bundle.access_token).account_id;
    }
    bundle
        .account_id
        .as_deref()
        .filter(|value| !value.trim().is_empty())?;
    Some(bundle)
}

fn missing_existing_identity(provider: OAuthProvider) -> Response {
    provider_flow_error(provider, "missing_existing_identity", StatusCode::CONFLICT)
}

#[allow(clippy::result_large_err)]
fn reconnect_account_id<'a>(
    provider: OAuthProvider,
    old_account: Option<&str>,
    identity: &'a OAuthAccountIdentity,
) -> Result<&'a str, Response> {
    let Some(old_account) = old_account else {
        return Err(provider_flow_error(
            provider,
            "missing_existing_identity",
            StatusCode::CONFLICT,
        ));
    };
    let account_id = identity.account_id.as_deref();
    let account_id = if provider == OAuthProvider::Xai {
        // An email match does not prove ownership of xAI's account-bound state.
        account_id
    } else {
        account_id.or(identity.account_email.as_deref())
    };
    let Some(new_account) = account_id.filter(|value| !value.trim().is_empty()) else {
        return Err(provider_flow_error(
            provider,
            "missing_account_identity",
            StatusCode::BAD_REQUEST,
        ));
    };
    if (provider == OAuthProvider::Xai && old_account != new_account)
        || (provider == OAuthProvider::Muse
            && old_account.trim().to_lowercase() != new_account.trim().to_lowercase())
    {
        return Err(provider_flow_error(
            provider,
            "account_mismatch",
            StatusCode::CONFLICT,
        ));
    }
    if provider == OAuthProvider::Openai && old_account != new_account {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({
                "error": "account_mismatch",
                "detail": "Reconnect with the same ChatGPT account as the saved upstream.",
                "previous_account_id": old_account,
                "account_id": new_account,
            })),
        )
            .into_response());
    }
    if provider == OAuthProvider::Gemini && !new_account.eq_ignore_ascii_case(old_account) {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({
                "error": "account_mismatch",
                "detail": "Reconnect with the same Google account as the saved upstream.",
                "previous_email": old_account,
                "email": new_account,
            })),
        )
            .into_response());
    }
    Ok(new_account)
}

#[derive(Deserialize)]
struct DeviceAuthorization {
    device_code: String,
    user_code: String,
    verification_uri: Url,
    verification_uri_complete: Option<Url>,
    expires_in: u64,
    interval: Option<u64>,
}

fn device_request(
    client: &reqwest::Client,
    endpoint: &str,
    fields: &[(&str, &str)],
) -> reqwest::RequestBuilder {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields.iter().copied())
        .finish();
    client
        .post(endpoint)
        .timeout(METADATA_REFRESH_TIMEOUT)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(body)
}

async fn start_leased_device(provider: OAuthProvider, now: u64) -> Option<(DeviceState, String)> {
    match provider {
        OAuthProvider::Xai => {
            start_xai_device(&http_client(), XAI_OAUTH_DEVICE_CODE_URL, now).await
        }
        OAuthProvider::Muse => muse::start_muse_device(now).await,
        OAuthProvider::Anthropic | OAuthProvider::Openai | OAuthProvider::Gemini => None,
    }
}

async fn start_xai_device(
    client: &reqwest::Client,
    endpoint: &str,
    now: u64,
) -> Option<(DeviceState, String)> {
    let fields = [
        ("client_id", XAI_OAUTH_CLIENT_ID),
        ("scope", XAI_OAUTH_SCOPE),
    ];
    start_device(client, endpoint, &fields, 5, now).await
}

async fn start_device(
    client: &reqwest::Client,
    endpoint: &str,
    fields: &[(&str, &str)],
    min_interval: u64,
    now: u64,
) -> Option<(DeviceState, String)> {
    let response = device_request(client, endpoint, fields)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .inspect_err(|error| tracing::warn!(?error, "device authorization request failed"))
        .ok()?;
    let granted: DeviceAuthorization = response
        .json()
        .await
        .inspect_err(|error| tracing::warn!(?error, "device authorization response was not usable"))
        .ok()?;
    if granted.device_code.is_empty() || granted.user_code.is_empty() || granted.expires_in == 0 {
        return None;
    }
    let verification_url = granted
        .verification_uri_complete
        .unwrap_or(granted.verification_uri);
    if !matches!(verification_url.scheme(), "http" | "https") {
        return None;
    }
    let interval = granted.interval.unwrap_or(5).max(min_interval);
    let expires_at_unix_secs = now.saturating_add(granted.expires_in.min(PKCE_FLOW_TTL_SECS));
    Some((
        DeviceState {
            device_auth_id: granted.device_code,
            user_code: granted.user_code,
            poll_interval_secs: interval,
            expires_at_unix_secs,
            next_poll_at_unix_secs: Some(now.saturating_add(interval).min(expires_at_unix_secs)),
            muse_grant: None,
        },
        verification_url.to_string(),
    ))
}

enum DevicePollError {
    Pending,
    SlowDown,
    Expired,
    Denied,
    Unavailable,
}

/// Sends one RFC 8628 token poll and returns the successful response body.
async fn poll_device_grant(
    client: &reqwest::Client,
    endpoint: &str,
    (grant_type, client_id): (&str, &str),
    device: &DeviceState,
    now: u64,
) -> Result<bytes::Bytes, DevicePollError> {
    use DevicePollError as PollError;
    if now >= device.expires_at_unix_secs {
        return Err(PollError::Expired);
    }
    let response = device_request(
        client,
        endpoint,
        &[
            ("grant_type", grant_type),
            ("device_code", &device.device_auth_id),
            ("client_id", client_id),
        ],
    )
    .send()
    .await
    .map_err(|_| PollError::Unavailable)?;
    let status = response.status();
    let body = response.bytes().await.map_err(|_| PollError::Unavailable)?;
    if !status.is_success() {
        let error: serde_json::Value =
            serde_json::from_slice(&body).map_err(|_| PollError::Unavailable)?;
        return Err(
            match error.get("error").and_then(serde_json::Value::as_str) {
                Some("authorization_pending") => PollError::Pending,
                Some("slow_down") => PollError::SlowDown,
                Some("expired_token") => PollError::Expired,
                Some("access_denied") => PollError::Denied,
                _ => PollError::Unavailable,
            },
        );
    }
    Ok(body)
}

async fn poll_xai_device(
    client: &reqwest::Client,
    endpoint: &str,
    device: &DeviceState,
    now: u64,
) -> Result<(OAuthCredentials, OAuthAccountIdentity), DevicePollError> {
    use DevicePollError as PollError;
    let body = poll_device_grant(
        client,
        endpoint,
        (XAI_OAUTH_DEVICE_GRANT, XAI_OAUTH_CLIENT_ID),
        device,
        now,
    )
    .await?;
    let tokens = parse_token_endpoint_response(&body).map_err(|_| PollError::Unavailable)?;
    let Some(refresh_token) = tokens
        .refresh_token
        .filter(|value| !value.trim().is_empty())
    else {
        return Err(PollError::Unavailable);
    };
    if tokens.access_token.trim().is_empty() || tokens.expires_in == 0 {
        return Err(PollError::Unavailable);
    }
    let identity = tokens
        .id_token
        .as_deref()
        .map(xai_identity_from_token)
        .unwrap_or_default();
    let claims = xai_identity_from_token(&tokens.access_token);
    let identity = OAuthAccountIdentity {
        account_id: identity.account_id.or(claims.account_id),
        account_email: identity.account_email.or(claims.account_email),
        ..identity
    };
    Ok((
        OAuthCredentials {
            access_token: tokens.access_token,
            refresh_token,
            expires_at: now.saturating_add(tokens.expires_in),
            issued_at_unix_secs: Some(now),
            refresh_token_expires_at_unix_secs: tokens
                .refresh_token_expires_in
                .map(|duration| now.saturating_add(duration)),
            scopes: tokens
                .scope
                .as_deref()
                .unwrap_or(XAI_OAUTH_SCOPE)
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
        },
        identity,
    ))
}

async fn complete_xai_device(
    state: &AdminState,
    storage: &dyn Storage,
    state_token: &str,
    flow: &InFlightPkce,
    snapshot: &mut Vec<u8>,
    endpoint: &str,
) -> Result<(OAuthCredentials, OAuthAccountIdentity), Box<Response>> {
    complete_device_grant(
        state,
        storage,
        state_token,
        flow,
        snapshot,
        |device, now| async move { poll_xai_device(&http_client(), endpoint, &device, now).await },
    )
    .await
}

/// Claims the flow, runs one `poll`, and settles every non-success outcome. On
/// success the claim is still held and `snapshot` names it.
async fn complete_device_grant<T, Poll, Polled>(
    state: &AdminState,
    storage: &dyn Storage,
    state_token: &str,
    flow: &InFlightPkce,
    snapshot: &mut Vec<u8>,
    poll: Poll,
) -> Result<T, Box<Response>>
where
    Poll: FnOnce(DeviceState, u64) -> Polled,
    Polled: Future<Output = Result<T, DevicePollError>>,
{
    use DevicePollError as PollError;
    let provider = flow.provider;
    let Some(device) = flow.device.as_ref() else {
        return Err(Box::new(invalid_state_response(
            "missing device authorization",
        )));
    };
    let now = cc_lb_clock::unix_secs(state.clock.now());
    if let Some(next_poll) = device
        .next_poll_at_unix_secs
        .filter(|next_poll| now < *next_poll)
    {
        return Err(Box::new(device_pending(next_poll - now)));
    }
    // A redeemed grant outlives its device code.
    if device.muse_grant.is_none() && now >= device.expires_at_unix_secs {
        return Err(Box::new(provider_flow_error(
            provider,
            "device_code_expired",
            StatusCode::BAD_REQUEST,
        )));
    }
    // Claim the grant before sending a request so a pending result cannot take
    // ownership away from a concurrent successful exchange. A dropped poll
    // becomes eligible again after the lease, which outlasts the HTTP timeout.
    let lease_secs = METADATA_REFRESH_TIMEOUT
        .as_secs()
        .saturating_mul(2)
        .saturating_add(1);
    let lease_deadline = now.saturating_add(lease_secs);
    let mut claimed = flow.clone();
    if let Some(device) = &mut claimed.device {
        device.next_poll_at_unix_secs = Some(lease_deadline);
    }
    let lease = seal_pkce_payload(&state.aead, state_token, &claimed)
        .ok_or_else(|| Box::new(StatusCode::INTERNAL_SERVER_ERROR.into_response()))?;
    let acquired = storage
        .replace_pkce_flow_if_current(state_token, snapshot, &lease)
        .await
        .map_err(|error| Box::new(storage_error_response(&error)))?;
    if !acquired {
        return Err(Box::new(device_pending(device.poll_interval_secs)));
    }
    *snapshot = lease;
    let now = cc_lb_clock::unix_secs(state.clock.now());
    // Storage contention can spend part of the lease before the claim returns.
    // Do not start an exchange unless its full timeout fits within the lease.
    if now.saturating_add(METADATA_REFRESH_TIMEOUT.as_secs().saturating_add(1)) >= lease_deadline {
        return Err(Box::new(device_pending(
            lease_deadline.saturating_sub(now).max(1),
        )));
    }
    let result = poll(device.clone(), now).await;
    match result {
        Ok(granted) => Ok(granted),
        Err(PollError::Pending | PollError::SlowDown) => {
            let interval = if matches!(result, Err(PollError::SlowDown)) {
                device.poll_interval_secs.saturating_add(5)
            } else {
                device.poll_interval_secs
            };
            if let Some(device) = &mut claimed.device {
                device.poll_interval_secs = interval;
                let now = cc_lb_clock::unix_secs(state.clock.now());
                device.next_poll_at_unix_secs = Some(
                    now.saturating_add(interval)
                        .min(device.expires_at_unix_secs),
                );
            }
            replace_device_flow(&state.aead, storage, state_token, snapshot, &claimed).await?;
            Err(Box::new(device_pending(interval)))
        }
        Err(PollError::Expired | PollError::Denied) => {
            let error = if matches!(result, Err(PollError::Expired)) {
                // Preserve the draft, but end the lease and avoid polling an
                // authorization the provider has already marked as expired.
                if let Some(device) = &mut claimed.device {
                    device.expires_at_unix_secs = now;
                    device.next_poll_at_unix_secs = None;
                }
                replace_device_flow(&state.aead, storage, state_token, snapshot, &claimed).await?;
                "device_code_expired"
            } else {
                consume_device_flow(storage, state_token, snapshot).await?;
                "access_denied"
            };
            Err(Box::new(provider_flow_error(
                provider,
                error,
                StatusCode::BAD_REQUEST,
            )))
        }
        Err(PollError::Unavailable) => {
            Err(Box::new(device_unavailable(provider, "device_poll_failed")))
        }
    }
}

fn device_unavailable(provider: OAuthProvider, code: &'static str) -> Response {
    provider_flow_error(provider, code, StatusCode::BAD_GATEWAY)
}

fn device_pending(interval: u64) -> Response {
    (
        StatusCode::ACCEPTED,
        Json(json!({
            "status": "pending",
            "poll_interval_secs": interval
        })),
    )
        .into_response()
}

async fn start_provider_oauth(
    state: &AdminState,
    storage: &dyn Storage,
    identity: &AdminIdentity,
    upstream: UpstreamRecord,
    upstream_id: Uuid,
    requested_flow: Option<OpenAiFlow>,
) -> Response {
    let provider = match upstream.kind {
        UpstreamKind::OpenaiOauth => OAuthProvider::Openai,
        UpstreamKind::XaiOauth => OAuthProvider::Xai,
        UpstreamKind::MuseOauth => OAuthProvider::Muse,
        _ => OAuthProvider::Gemini,
    };
    if provider.uses_leased_device_flow()
        && device_reconnect_bundle(state, &upstream, upstream_id, provider).is_none()
    {
        return missing_existing_identity(provider);
    }
    let state_token = match encode_state(upstream_id) {
        Ok(value) => value,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    let now = cc_lb_clock::unix_secs(state.clock.now());
    let (handshake, device, verification_url) = if provider.uses_leased_device_flow() {
        match start_leased_device(provider, now).await {
            Some((device, verification_url)) => (None, Some(device), Some(verification_url)),
            None => return device_unavailable(provider, "device_login_unavailable"),
        }
    } else if provider == OAuthProvider::Openai {
        let config = state.config.oauth.openai.clone().unwrap_or_default();
        if requested_flow == Some(OpenAiFlow::Browser) {
            let (Ok(auth), Ok(token)) = (
                AuthUrl::new(config.authorize_url.to_string()),
                TokenUrl::new(config.token_url.to_string()),
            ) else {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            };
            let mut handshake = start_pkce_flow_without_code(
                ClientId::new(config.client_id),
                auth,
                token,
                vec![
                    "openid".to_owned(),
                    "profile".to_owned(),
                    "email".to_owned(),
                    "offline_access".to_owned(),
                ],
                config.browser_redirect_uri,
            )
            .into_state();
            // Keep these OpenAI Codex CLI parameters in sync with
            // `build_authorize_url` in github.com/openai/codex:
            // https://github.com/openai/codex/blob/main/codex-rs/login/src/server.rs#L580-L625
            handshake
                .authorize_url
                .query_pairs_mut()
                .append_pair("id_token_add_organizations", "true")
                .append_pair("codex_cli_simplified_flow", "true")
                .append_pair("state", &state_token);
            (Some(handshake), None, None)
        } else {
            let device = match request_openai_device_code(&config, now).await {
                Ok(device) => device,
                Err(error) => {
                    return (
                        if error == "device_login_unavailable" {
                            StatusCode::NOT_FOUND
                        } else {
                            StatusCode::BAD_GATEWAY
                        },
                        Json(json!({ "error": error })),
                    )
                        .into_response();
                }
            };
            let (Ok(auth), Ok(token)) = (
                AuthUrl::new(config.authorize_url.to_string()),
                TokenUrl::new(config.token_url.to_string()),
            ) else {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            };
            (
                Some(
                    start_pkce_flow_without_code(
                        ClientId::new(config.client_id),
                        auth,
                        token,
                        Vec::new(),
                        config.device_redirect_uri,
                    )
                    .into_state(),
                ),
                Some(device),
                Some(config.device_verification_url.to_string()),
            )
        }
    } else {
        let Some(config) = state.config.oauth.antigravity.clone() else {
            return provider_flow_error(
                provider,
                "oauth_client_not_configured",
                StatusCode::BAD_REQUEST,
            );
        };
        if config.missing_client_credentials().is_some() {
            return provider_flow_error(
                provider,
                "oauth_client_not_configured",
                StatusCode::BAD_REQUEST,
            );
        }
        let (Ok(auth), Ok(token)) = (
            AuthUrl::new(config.authorize_url.to_string()),
            TokenUrl::new(config.token_url.to_string()),
        ) else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        let mut handshake = start_pkce_flow_without_code(
            ClientId::new(config.client_id),
            auth,
            token,
            config.scopes,
            config.redirect_uri,
        )
        .into_state();
        handshake
            .authorize_url
            .query_pairs_mut()
            .append_pair("access_type", "offline")
            .append_pair("prompt", "consent")
            .append_pair("state", &state_token);
        (Some(handshake), None, None)
    };
    let in_flight = InFlightPkce {
        provider,
        handshake: handshake.clone(),
        created_at_unix_secs: now,
        initiated_by: identity.audit_fields(),
        target: PkceTarget::ExistingUpstream {
            upstream_id,
            upstream_name: upstream.name.clone(),
            expected_revision: upstream.revision,
        },
        device: device.clone(),
    };
    if let Err(response) = persist_pkce_flow(state, storage, &state_token, &in_flight).await {
        return response;
    }
    let audit_action = AuditPayload::UpstreamOauthStart {
        upstream_id: upstream_id.to_string(),
        upstream_name: upstream.name.clone(),
    }
    .to_string();
    let route = format!("/admin/v1/upstreams/{upstream_id}/oauth/start");
    if record_admin_audit(
        state,
        AdminAuditEvent {
            identity: Some(identity),
            system_component: None,
            action: &audit_action,
            route: &route,
            target_principal_id: None,
            target_upstream: Some(&upstream.name),
            api_key_id: None,
            status: StatusCode::OK.as_u16(),
            payload: None,
        },
    )
    .await
    .is_err()
    {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "audit_write_failed" })),
        )
            .into_response();
    }
    Json(StartResponse {
        authorize_url: handshake
            .as_ref()
            .filter(|_| device.is_none())
            .map(|handshake| handshake.authorize_url.to_string()),
        state_token,
        revision: upstream.revision,
        provider,
        flow: if device.is_some() {
            "device_code"
        } else if provider == OAuthProvider::Gemini {
            "browser"
        } else {
            "paste_code"
        },
        verification_url,
        user_code: device.as_ref().map(|value| value.user_code.clone()),
        poll_interval_secs: device.as_ref().map(|value| value.poll_interval_secs),
        expires_at_unix_secs: device.map(|value| value.expires_at_unix_secs),
    })
    .into_response()
}

/// reqwest is built with `rustls-no-provider`, so install the workspace
/// provider before building a client instead of relying on another TLS
/// client having installed it first.
fn http_client() -> reqwest::Client {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    reqwest::Client::new()
}

#[cfg(test)]
mod tests {
    use cc_lb_aead::EncryptedOAuthTokens;
    use cc_lb_storage_api::{OrganizationMetadataRecord, UpstreamSubscriptionMetadataRecord};
    use uuid::Uuid;

    #[tokio::test]
    async fn xai_device_draft_saves_the_grant_when_client_disconnects_during_enrichment() {
        use super::*;
        use cc_lb_control::api_keys::principal_view::PrincipalView;
        use cc_lb_control::{DynamicViewBuilder, DynamicViewHolder};
        use tokio::sync::Notify;

        struct TestSigner;
        impl cc_lb_upstream::ApiKeyAwareSignerFactory for TestSigner {
            fn with_router_choice(&self, _: String) -> Arc<dyn cc_lb_upstream::SignerFactory> {
                Arc::new(Self)
            }
        }
        #[async_trait::async_trait]
        impl cc_lb_upstream::SignerFactory for TestSigner {
            async fn build(
                &self,
                _: &cc_lb_domain::Upstream,
            ) -> Result<Arc<dyn cc_lb_upstream::Signer>, cc_lb_upstream::SignerError> {
                Err(cc_lb_upstream::SignerError::MissingCredentials {
                    reason: "test does not sign proxy requests".to_owned(),
                })
            }
        }

        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let app = Router::new()
            .route("/token", post(|| async { Json(json!({
                "access_token": "fixture-access", "refresh_token": "fixture-refresh", "expires_in": 3600
            })) }))
            .route("/v1/settings", get({
                let entered = entered.clone();
                let release = release.clone();
                move || async move {
                    entered.notify_one();
                    release.notified().await;
                    Json(json!({"subscription_tier_display": "SuperGrok"}))
                }
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let base: Url = format!("http://{}/", listener.local_addr().unwrap())
            .parse()
            .unwrap();
        let endpoint = base.join("token").unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(140));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                .await
                .unwrap(),
        );
        cc_lb_storage_api::MetaStore::initialize(storage.as_ref())
            .await
            .unwrap();
        let aead = Arc::new(AeadService::from_master_key([7; 32]));
        let state = AdminState {
            config_path: None,
            build: crate::AdminBuildInfo {
                git_sha: "test",
                rustc: "test",
                profile: "test",
                target: "test",
            },
            startup_config_overrides: Default::default(),
            storage: Some(storage.clone()),
            key_store: None,
            aead: aead.clone(),
            lifecycle: None,
            lazy_refresher: None,
            runtime: None,
            data_dir: None,
            warmup_dialect_dispatcher: None,
            warmup_window_verifier: None,
            limit_reset_usage_refresh: None,
            dynamic_view: Arc::new(DynamicViewHolder::new(
                DynamicViewBuilder::new(0)
                    .signer_factory(Arc::new(TestSigner))
                    .principal_view(Arc::new(PrincipalView::from_db(&[], Default::default())))
                    .build(),
            )),
            config: Arc::new(cc_lb_config::Config::default()),
            dynamic_view_rebinder: None,
            scheduler: None,
            admin_auth: Arc::new(crate::auth::AdminAuthenticator::new(Vec::new())),
            start_time: std::time::Instant::now(),
            event_bus: None,
            storage_tail: crate::events::storage_tail_channel(),
            clock,
            anthropic_org_api: cc_lb_control::anthropic_api_key::AnthropicOrgApi::production()
                .unwrap(),
            post_commit_tracker: Default::default(),
        };
        let identity = AdminIdentity {
            authority: "fixture".to_owned(),
            subject: "fixture".to_owned(),
            kind: crate::auth::AdminActorKind::Service,
            provider_id: "fixture".to_owned(),
            email: None,
            display_name: None,
            groups: Vec::new(),
            expires_at_unix_secs: None,
            view_as_role: None,
        };
        let state_token = "xai-draft-disconnect";
        let flow = InFlightPkce {
            provider: OAuthProvider::Xai,
            handshake: None,
            created_at_unix_secs: 140,
            initiated_by: identity.audit_fields(),
            target: PkceTarget::PendingDraft { completed: None },
            device: Some(DeviceState {
                device_auth_id: "fixture-device".to_owned(),
                poll_interval_secs: 5,
                expires_at_unix_secs: 200,
                ..Default::default()
            }),
        };
        assert!(
            persist_pkce_flow(&state, storage.as_ref(), state_token, &flow)
                .await
                .is_ok()
        );
        let tracker = state.post_commit_tracker.clone();
        let request = tokio::spawn(async move {
            complete_oauth_draft_at(
                state,
                identity,
                CompleteRequest {
                    state_token: state_token.to_owned(),
                    code: None,
                },
                endpoint.as_str(),
                Some(base),
            )
            .await
        });
        tokio::time::timeout(Duration::from_secs(3), entered.notified())
            .await
            .expect("request reached auxiliary enrichment after exchanging the token");
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());
        release.notify_one();
        tokio::time::timeout(Duration::from_secs(3), tracker.wait_idle())
            .await
            .unwrap();
        let saved = storage
            .get_pkce_flow(state_token, 140)
            .await
            .unwrap()
            .unwrap();
        let draft = open_pkce_payload(&aead, &saved).unwrap();
        let PkceTarget::PendingDraft {
            completed: Some(completion),
        } = draft.target
        else {
            panic!("disconnect lost the exchanged device grant");
        };
        let bundle = completion
            .encrypted_tokens
            .decrypt(&aead, Uuid::nil().as_bytes())
            .unwrap();
        assert_eq!(bundle.refresh_token, "fixture-refresh");
        assert!(
            completion
                .subscription_metadata_record
                .raw_bootstrap
                .as_deref()
                .unwrap()
                .contains("SuperGrok")
        );
        server.abort();
    }

    use super::{DraftCompletion, oauth_bootstrap_tasks, suggest_name};

    #[tokio::test]
    async fn xai_device_grant_uses_rfc8628_forms_and_extracts_identity() {
        use super::*;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/device",
                post(|body: String| async move {
                    let args: std::collections::HashMap<_, _> =
                        url::form_urlencoded::parse(body.as_bytes()).collect();
                    assert_eq!(
                        args.get("client_id").map(AsRef::as_ref),
                        Some(XAI_OAUTH_CLIENT_ID)
                    );
                    assert_eq!(args.get("scope").map(AsRef::as_ref), Some(XAI_OAUTH_SCOPE));
                    Json(json!({
                        "device_code": "fixture-auth-id",
                        "user_code": "FIXTURE",
                        "expires_in": 60,
                        "interval": 1,
                        "verification_uri": "https://example.test/device",
                        "verification_uri_complete": "https://example.test/device?user_code=FIXTURE"
                    }))
                }),
            )
            .route(
                "/token",
                post(move |body: String| {
                    let calls = Arc::clone(&calls);
                    async move {
                        let args: std::collections::HashMap<_, _> =
                            url::form_urlencoded::parse(body.as_bytes()).collect();
                        assert_eq!(
                            args.get("client_id").map(AsRef::as_ref),
                            Some(XAI_OAUTH_CLIENT_ID)
                        );
                        assert_eq!(
                            args.get("grant_type").map(AsRef::as_ref),
                            Some(XAI_OAUTH_DEVICE_GRANT)
                        );
                        assert_eq!(
                            args.get("device_code").map(AsRef::as_ref),
                            Some("fixture-auth-id")
                        );
                        let failure = match calls.fetch_add(1, Ordering::SeqCst) {
                            0 => "authorization_pending",
                            1 => "slow_down",
                            2 => "access_denied",
                            3 => "expired_token",
                            _ => {
                                let claims = URL_SAFE_NO_PAD.encode(
                                    br#"{"sub":"fixture-sub","email":"fixture@example.test"}"#,
                                );
                                return (
                                    StatusCode::OK,
                                    Json(json!({
                                        "access_token":"fixture-access",
                                        "refresh_token":"fixture-refresh",
                                        "expires_in":30,
                                        "id_token":format!("e30.{claims}.")
                                    })),
                                );
                            }
                        };
                        (StatusCode::BAD_REQUEST, Json(json!({"error": failure})))
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("address");
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve");
        });
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let client = reqwest::Client::new();
        let (device, verification_url) =
            start_xai_device(&client, &format!("http://{addr}/device"), 100)
                .await
                .expect("start");
        assert_eq!(
            verification_url,
            "https://example.test/device?user_code=FIXTURE"
        );
        assert_eq!(device.user_code, "FIXTURE");
        assert_eq!(device.poll_interval_secs, 5);
        let endpoint = format!("http://{addr}/token");
        assert!(matches!(
            poll_xai_device(&client, &endpoint, &device, 105).await,
            Err(DevicePollError::Pending)
        ));
        assert!(matches!(
            poll_xai_device(&client, &endpoint, &device, 110).await,
            Err(DevicePollError::SlowDown)
        ));
        assert!(matches!(
            poll_xai_device(&client, &endpoint, &device, 120).await,
            Err(DevicePollError::Denied)
        ));
        assert!(matches!(
            poll_xai_device(&client, &endpoint, &device, 130).await,
            Err(DevicePollError::Expired)
        ));
        let state_token = "expiring-xai-claim";
        let aead = AeadService::from_master_key([7; 32]);
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(140));
        let storage = cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
            .await
            .expect("open storage");
        let mut claimed = InFlightPkce {
            provider: OAuthProvider::Xai,
            handshake: None,
            created_at_unix_secs: 100,
            initiated_by: AuditActorFields::system("fixture"),
            target: PkceTarget::PendingDraft { completed: None },
            device: Some(DeviceState {
                next_poll_at_unix_secs: Some(141),
                ..device.clone()
            }),
        };
        let snapshot = seal_pkce_payload(&aead, state_token, &claimed).expect("seal claimed draft");
        storage
            .put_pkce_flow(&StoredOAuthPkceFlow {
                state_token: state_token.to_owned(),
                encrypted_payload: snapshot.clone(),
                created_at_unix_secs: 100,
                expires_at_unix_secs: 100 + PKCE_FLOW_TTL_SECS,
            })
            .await
            .expect("store claimed draft");
        let Ok((tokens, identity)) = poll_xai_device(&client, &endpoint, &device, 140).await else {
            panic!("expected an authorized grant")
        };
        server.abort();
        assert_eq!(tokens.refresh_token, "fixture-refresh");
        assert_eq!(tokens.expires_at, 170);
        assert_eq!(identity.account_id.as_deref(), Some("fixture-sub"));
        assert_eq!(
            identity.account_email.as_deref(),
            Some("fixture@example.test")
        );

        clock.advance_secs(2);
        let mut competing = claimed.clone();
        competing
            .device
            .as_mut()
            .expect("device")
            .next_poll_at_unix_secs = Some(200);
        replace_device_flow(&aead, &storage, state_token, &snapshot, &competing)
            .await
            .expect("poller B takes over the elapsed claim");
        let competing_snapshot = storage
            .get_pkce_flow(state_token, 142)
            .await
            .unwrap()
            .expect("competing claim");
        let bundle = OAuthTokenBundle {
            access_token: tokens.access_token,
            refresh_token: tokens.refresh_token,
            expires_at_unix_secs: tokens.expires_at,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: tokens.refresh_token_expires_at_unix_secs,
            account_id: identity.account_id.clone(),
            project_id: None,
            oauth_profile: Default::default(),
            scopes: tokens.scopes,
            never_refresh: false,
            muse: None,
        };
        let records = provider_metadata_records(Uuid::nil(), &identity, 142_000);
        claimed.target = PkceTarget::PendingDraft {
            completed: Some(Box::new(DraftCompletion {
                encrypted_tokens: AeadEncryptedField::encrypt(
                    &aead,
                    &bundle,
                    Uuid::nil().as_bytes(),
                )
                .expect("seal received credentials"),
                subscription_metadata_record: records.subscription_metadata_record,
                organization_metadata_record: records.organization_metadata_record,
                fetched_at_unix_secs: 142,
                xai_quota_samples: Vec::new(),
            })),
        };
        commit_device_success(
            &aead,
            clock.as_ref(),
            &storage,
            state_token,
            snapshot,
            DeviceSuccess::Draft(&claimed),
        )
        .await
        .expect("poller A's success supersedes poller B's claim");
        competing
            .device
            .as_mut()
            .expect("device")
            .next_poll_at_unix_secs = Some(147);
        assert!(
            replace_device_flow(
                &aead,
                &storage,
                state_token,
                &competing_snapshot.encrypted_payload,
                &competing
            )
            .await
            .is_err(),
            "poller B must not overwrite the completed draft with pending state"
        );
        assert!(
            !storage
                .delete_pkce_flow_if_current(state_token, &competing_snapshot.encrypted_payload)
                .await
                .unwrap(),
            "poller B must not delete the completed draft with a terminal result"
        );
        let saved = storage
            .get_pkce_flow(state_token, 142)
            .await
            .unwrap()
            .expect("saved draft");
        let draft = AeadEncryptedField::<InFlightPkce>::from_ciphertext(saved.encrypted_payload)
            .decrypt(&aead, state_token.as_bytes())
            .expect("open saved draft");
        let PkceTarget::PendingDraft {
            completed: Some(completion),
        } = draft.target
        else {
            panic!("draft did not save the successful exchange");
        };
        let saved = completion
            .encrypted_tokens
            .decrypt(&aead, Uuid::nil().as_bytes())
            .unwrap();
        assert_eq!(saved.account_id.as_deref(), Some("fixture-sub"));
        assert_eq!(saved.refresh_token, "fixture-refresh");
    }

    #[tokio::test]
    async fn xai_draft_is_not_restored_after_ambiguous_insert() {
        use super::*;

        async fn create_with_lost_ack(
            storage: &dyn UpstreamStore,
            create: UpstreamCreate,
        ) -> StorageResult<UpstreamRecord> {
            storage.create(create).await?;
            Err(StorageError::Unavailable {
                message: "test lost commit acknowledgement".to_owned(),
            })
        }

        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(100));
        let storage = cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
            .await
            .expect("open storage");
        cc_lb_storage_api::MetaStore::initialize(&storage)
            .await
            .expect("initialize storage");
        let snapshot = StoredOAuthPkceFlow {
            state_token: "already-consumed-draft".to_owned(),
            encrypted_payload: b"fixture-ciphertext".to_vec(),
            created_at_unix_secs: 100,
            expires_at_unix_secs: 200,
        };
        let id = Uuid::new_v4();
        let result = create_with_lost_ack(
            &storage,
            UpstreamCreate {
                id,
                name: "created-xai-upstream".to_owned(),
                kind: UpstreamKind::XaiOauth,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                api_key_access: None,
            },
        )
        .await;
        assert!(
            matches!(&result, Err(StorageError::Unavailable { message }) if message == "test lost commit acknowledgement")
        );
        let created =
            settle_device_draft_insert(&storage, clock.as_ref(), &snapshot, result, || {
                storage.get_by_id(id)
            })
            .await
            .expect("recover the committed row");
        assert_eq!(created.id, id);
        assert_eq!(
            storage
                .get_pkce_flow(&snapshot.state_token, 100)
                .await
                .unwrap(),
            None
        );

        let result = settle_device_draft_insert(
            &storage,
            clock.as_ref(),
            &snapshot,
            Err(StorageError::Unavailable {
                message: "unknown insert outcome".to_owned(),
            }),
            || storage.get_by_id(Uuid::new_v4()),
        )
        .await;
        assert!(
            matches!(result, Err(StorageError::Unavailable { message }) if message == "unknown insert outcome")
        );
        assert_eq!(
            storage
                .get_pkce_flow(&snapshot.state_token, 100)
                .await
                .unwrap(),
            None
        );

        let result = settle_device_draft_insert(
            &storage,
            clock.as_ref(),
            &snapshot,
            Err(StorageError::Unavailable {
                message: "unknown insert outcome".to_owned(),
            }),
            || async {
                Err(StorageError::Unavailable {
                    message: "lookup unavailable".to_owned(),
                })
            },
        )
        .await;
        assert!(
            matches!(result, Err(StorageError::Unavailable { message }) if message == "lookup unavailable")
        );
        assert_eq!(
            storage
                .get_pkce_flow(&snapshot.state_token, 100)
                .await
                .unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn xai_reconnect_success_supersedes_new_claim() {
        use super::*;

        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(100));
        let storage = cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
            .await
            .unwrap();
        cc_lb_storage_api::MetaStore::initialize(&storage)
            .await
            .unwrap();
        let aead = AeadService::from_master_key([7; 32]);
        let id = Uuid::new_v4();
        let mut bundle = OAuthTokenBundle {
            access_token: "old-access".to_owned(),
            refresh_token: "old-refresh".to_owned(),
            expires_at_unix_secs: 200,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            account_id: Some("same-subject".to_owned()),
            project_id: None,
            oauth_profile: Default::default(),
            scopes: Vec::new(),
            never_refresh: false,
            muse: None,
        };
        let current = storage
            .create(UpstreamCreate {
                id,
                name: "existing-xai".to_owned(),
                kind: UpstreamKind::XaiOauth,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: Some(OAuthTokensCreate {
                    tokens: AeadEncryptedField::encrypt(&aead, &bundle, id.as_bytes()).unwrap(),
                    never_refresh: false,
                }),
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                api_key_access: None,
            })
            .await
            .unwrap();
        let state_token = "reconnect-poll-claim";
        let mut claimed = InFlightPkce {
            provider: OAuthProvider::Xai,
            handshake: None,
            created_at_unix_secs: 100,
            initiated_by: AuditActorFields::system("fixture"),
            target: PkceTarget::ExistingUpstream {
                upstream_id: id,
                upstream_name: current.name.clone(),
                expected_revision: current.revision,
            },
            device: Some(DeviceState {
                device_auth_id: "device".to_owned(),
                user_code: "code".to_owned(),
                expires_at_unix_secs: 200,
                poll_interval_secs: 5,
                next_poll_at_unix_secs: Some(101),
                muse_grant: None,
            }),
        };
        let snapshot = StoredOAuthPkceFlow {
            state_token: state_token.to_owned(),
            encrypted_payload: seal_pkce_payload(&aead, state_token, &claimed).unwrap(),
            created_at_unix_secs: 100,
            expires_at_unix_secs: 100 + PKCE_FLOW_TTL_SECS,
        };
        storage.put_pkce_flow(&snapshot).await.unwrap();
        clock.advance_secs(2);
        claimed.device.as_mut().unwrap().next_poll_at_unix_secs = Some(163);
        replace_device_flow(
            &aead,
            &storage,
            state_token,
            &snapshot.encrypted_payload,
            &claimed,
        )
        .await
        .expect("poller B takes over the elapsed claim");
        let competing = storage
            .get_pkce_flow(state_token, 102)
            .await
            .unwrap()
            .unwrap();

        bundle.access_token = "new-access".to_owned();
        bundle.refresh_token = "new-refresh".to_owned();
        let encrypted = AeadEncryptedField::encrypt(&aead, &bundle, id.as_bytes()).unwrap();
        persist_reconnect_grant(
            &aead,
            clock.as_ref(),
            &storage,
            OAuthProvider::Xai,
            &current,
            snapshot,
            (encrypted, false),
        )
        .await
        .expect("poller A saves its successful reconnect");
        claimed.device.as_mut().unwrap().next_poll_at_unix_secs = Some(107);
        assert!(
            replace_device_flow(
                &aead,
                &storage,
                state_token,
                &competing.encrypted_payload,
                &claimed
            )
            .await
            .is_err(),
            "poller B cannot restore a consumed reconnect"
        );
        assert_eq!(storage.get_pkce_flow(state_token, 102).await.unwrap(), None);
        let updated = storage.get_by_id(id).await.unwrap().unwrap();
        let saved = updated
            .oauth_credentials
            .unwrap()
            .decrypt(&aead, id.as_bytes())
            .unwrap();
        assert_eq!(saved.access_token, "new-access");
        assert_eq!(saved.refresh_token, "new-refresh");
        assert_eq!(saved.account_id.as_deref(), Some("same-subject"));
    }

    #[tokio::test]
    async fn xai_reconnect_requires_same_known_subject() {
        use http_body_util::BodyExt as _;

        use super::{OAuthAccountIdentity, OAuthProvider, StatusCode, reconnect_account_id};

        let identity = OAuthAccountIdentity {
            account_id: Some("fixture-subject".to_owned()),
            account_email: Some("changed@example.test".to_owned()),
            ..OAuthAccountIdentity::default()
        };
        assert_eq!(
            reconnect_account_id(OAuthProvider::Xai, Some("fixture-subject"), &identity).ok(),
            Some("fixture-subject")
        );
        let email_only = OAuthAccountIdentity {
            account_email: identity.account_email.clone(),
            ..OAuthAccountIdentity::default()
        };
        for (old_account, identity, status, code) in [
            (
                Some("other-subject"),
                &identity,
                StatusCode::CONFLICT,
                "account_mismatch",
            ),
            (
                None,
                &identity,
                StatusCode::CONFLICT,
                "missing_existing_identity",
            ),
            (
                Some("changed@example.test"),
                &email_only,
                StatusCode::BAD_REQUEST,
                "missing_account_identity",
            ),
        ] {
            let error = reconnect_account_id(OAuthProvider::Xai, old_account, identity)
                .expect_err("reject reconnect without a matching stored account");
            assert_eq!(error.status(), status);
            let bytes = error.into_body().collect().await.expect("body").to_bytes();
            let body: serde_json::Value = serde_json::from_slice(&bytes).expect("JSON response");
            assert_eq!(body["error"], code);
        }
    }

    #[test]
    fn draft_completion_preserves_fetched_at_unix_secs_for_rolling_upgrades() {
        let completion = DraftCompletion {
            encrypted_tokens: EncryptedOAuthTokens::from_ciphertext(vec![1, 2, 3]),
            subscription_metadata_record: UpstreamSubscriptionMetadataRecord {
                upstream_id: Uuid::nil(),
                organization_uuid: None,
                organization_role: None,
                workspace_role: None,
                observed_at_unix_millis: 0,
                last_error: None,
                raw_roles: None,
                account_email: None,
                raw_bootstrap: None,
            },
            organization_metadata_record: None,
            fetched_at_unix_secs: 1_700_000_000,
            xai_quota_samples: Vec::new(),
        };

        let mut json = serde_json::to_value(&completion).expect("serialize DraftCompletion");
        assert_eq!(json["fetched_at_unix_secs"], 1_700_000_000);

        json.as_object_mut()
            .expect("json object")
            .remove("fetched_at_unix_secs");
        let decoded: DraftCompletion =
            serde_json::from_value(json).expect("deserialize DraftCompletion without field");
        assert_eq!(decoded.fetched_at_unix_secs, 0);
    }

    #[test]
    fn suggest_name_uses_non_generic_org_name_with_rate_suffix() {
        let meta = org_meta(
            Some("Example Org"),
            Some("claude_team"),
            Some("5x"),
            Some("operator@example.com"),
        );

        assert_eq!(
            suggest_name(&meta, meta.account_email.as_deref()),
            "Example Org-5x"
        );
    }

    #[test]
    fn suggest_name_falls_back_to_email_and_short_org_type_for_generic_org() {
        let meta = org_meta(
            Some("Example's Organization"),
            Some("claude_max"),
            Some("20x"),
            Some("operator@example.com"),
        );

        assert_eq!(
            suggest_name(&meta, meta.account_email.as_deref()),
            "operator-max-20x"
        );

        let free_meta = org_meta(
            Some("Example's Organization"),
            Some("claude_free"),
            None,
            Some("operator@example.com"),
        );
        assert_eq!(
            suggest_name(&free_meta, free_meta.account_email.as_deref()),
            "operator-free"
        );
    }

    #[test]
    fn oauth_bootstrap_tasks_seed_refresh_with_seed_suffix() {
        let upstream_id =
            Uuid::parse_str("12345678-1234-5678-1234-567812345678").expect("uuid parses");
        let seed_secs = 123_456;

        let [refresh] = oauth_bootstrap_tasks(upstream_id, 3, seed_secs);

        assert_eq!(
            refresh.idempotency_key.as_deref(),
            Some("adaptive:oauth_refresh:12345678-1234-5678-1234-567812345678:bootstrap:123456")
        );
        assert_eq!(refresh.run_at_unix_secs, Some(seed_secs));
        let cc_lb_scheduler::worker::AdaptiveJob::OAuthRefresh(refresh_job) = refresh.args else {
            panic!("expected oauth refresh job");
        };
        assert_eq!(refresh_job.upstream_id, upstream_id);
        assert_eq!(refresh_job.expected_generation, Some(3));
    }

    fn org_meta(
        organization_name: Option<&str>,
        organization_type: Option<&str>,
        rate_limit_tier: Option<&str>,
        account_email: Option<&str>,
    ) -> OrganizationMetadataRecord {
        OrganizationMetadataRecord {
            organization_uuid: "org-1".to_owned(),
            organization_name: organization_name.map(str::to_owned),
            organization_type: organization_type.map(str::to_owned),
            rate_limit_tier: rate_limit_tier.map(str::to_owned),
            seat_tier: None,
            has_extra_usage_enabled: None,
            billing_type: None,
            subscription_created_at_unix_secs: None,
            account_email: account_email.map(str::to_owned),
            account_display_name: None,
            account_uuid: None,
            overage_credit_amount_minor_units: None,
            overage_credit_currency: None,
            overage_credit_granted: None,
            overage_credit_eligible: None,
            observed_at_unix_millis: 0,
            last_error: None,
            raw_profile: None,
            raw_overage_grant: None,
        }
    }
}
