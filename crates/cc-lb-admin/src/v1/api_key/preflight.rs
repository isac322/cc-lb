//! Candidate-key preflight (`POST /admin/v1/upstreams/preflight`) and the
//! key-check step shared by API-key create and PUT.
//!
//! Every input is validated locally before any outbound request: the key is
//! normalized and prefix-gated, `base_url` must be http(s) without userinfo,
//! and a workspace id must be well formed. Only then does the probe chain run.

use axum::{
    Extension, Json,
    extract::{State, rejection::JsonRejection},
    http::{HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use cc_lb_control::AuditPayload;
use cc_lb_control::anthropic_api_key::{
    KeyInputError, NormalizedApiKey, PreflightCapabilities, PreflightClassification,
    PreflightInput, PreflightMode, PreflightOutcome, PreflightVerdict, PreflightWireResponse,
    PreflightWorkspaces, ProbeTransport, WARMUP_MODEL, WireInference, endpoint_operator_message,
    http_status, key_hint, normalize_api_key, operator_message, prefix_gate, run_preflight,
    validate_base_url, validate_workspace_id,
};
use cc_lb_domain::{
    CredentialMode, VertexApiVersion, VertexTarget, VertexUpstreamConfig, VertexValidationError,
    WifConfig, vertex::MAX_FALLBACK_LOCATIONS,
};
use cc_lb_storage_api::{
    ApiKeyAccessWrite, ApiKeyCapabilities, ApiKeyClass, ApiKeyInference, ApiKeyOrgCapability,
    ApiKeyResolution, ApiKeyWorkspace, ApiKeyWorkspaceMode, Provider, ProviderProjectSource,
    RemediationCode, UpstreamApiKeyDetailsRecord, UpstreamKind, UpstreamRecord,
};
use cc_lb_vertex_auth::{
    CanonicalCredential, MintError, TokenTransport, mint_once, parse_credential,
};
#[cfg(test)]
use cc_lb_vertex_auth::{TokenEndpoint, TokenRequest, TokenResponse};
use http_body_util::{BodyExt, Full, Limited};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use super::recheck::stored_api_key;
use crate::AdminState;
use crate::auth::AdminIdentity;
use crate::v1::upstreams::{
    UpstreamError, audit_upstream_action, destination_update, effective_base_url,
};

pub(crate) const PREFLIGHT_ROUTE: &str = "/admin/v1/upstreams/preflight";
#[derive(Clone, Default, Deserialize)]
pub(crate) struct PreflightRequest {
    #[serde(default)]
    pub(crate) api_key_value: Option<String>,
    #[serde(default)]
    pub(crate) credential_mode: Option<CredentialMode>,
    #[serde(default)]
    pub(crate) wif_config: Option<WifConfig>,
    #[serde(default)]
    pub(crate) workspace_id: Option<String>,
    #[serde(default)]
    pub(crate) base_url: Option<String>,
    #[serde(default)]
    pub(crate) kind: Option<UpstreamKind>,
    #[serde(default)]
    pub(crate) project_id: Option<String>,
    #[serde(default)]
    pub(crate) location: Option<String>,
    #[serde(default)]
    pub(crate) express: Option<bool>,
    #[serde(default)]
    pub(crate) google_credential: Option<String>,
    #[serde(default)]
    pub(crate) api_version: Option<VertexApiVersion>,
}

impl std::fmt::Debug for PreflightRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreflightRequest")
            .field(
                "api_key_value",
                &self.api_key_value.as_ref().map(|_| "[REDACTED]"),
            )
            .field("credential_mode", &self.credential_mode)
            .field("wif_config", &self.wif_config)
            .field("workspace_id", &self.workspace_id)
            .field("base_url", &self.base_url)
            .field("kind", &self.kind)
            .field("project_id", &self.project_id)
            .field("location", &self.location)
            .field("express", &self.express)
            .field(
                "google_credential",
                &self.google_credential.as_ref().map(|_| "[REDACTED]"),
            )
            .field("api_version", &self.api_version)
            .finish()
    }
}
/// `POST /admin/v1/upstreams/preflight`: probes a pasted key. The verdict is
/// data (always 200); only request-shape errors are 4xx. Nothing but the
/// audit row is persisted. Every answer carries `Cache-Control: no-store`.
pub(crate) async fn preflight_candidate(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    body: Result<Json<PreflightRequest>, JsonRejection>,
) -> Response {
    let response = match body {
        Ok(Json(body)) => match preflight(&state, &identity, body).await {
            Ok(response) => response,
            Err(error) => error.into_response(),
        },
        Err(rejection) => (
            rejection.status(),
            Json(json!({
                "error": "validation_failed",
                "field": null,
                "message": rejection.body_text(),
            })),
        )
            .into_response(),
    };
    no_store(response)
}

/// Marks a response as never cacheable.
pub(crate) fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn preflight(
    state: &AdminState,
    identity: &AdminIdentity,
    body: PreflightRequest,
) -> Result<Response, UpstreamError> {
    let kind = body.kind.unwrap_or(UpstreamKind::AnthropicApiKey);
    let is_wif = body.credential_mode == Some(CredentialMode::Wif) || body.wif_config.is_some();
    if is_wif {
        if body
            .credential_mode
            .is_some_and(|mode| mode != CredentialMode::Wif)
        {
            return Err(UpstreamError::InvalidInput {
                field: "credential_mode".to_owned(),
                reason: "wif_config requires credential_mode 'wif'".to_owned(),
            });
        }
        if body.api_key_value.is_some() {
            return Err(UpstreamError::InvalidInput {
                field: "api_key_value".to_owned(),
                reason: "api_key_value is not valid for WIF preflight".to_owned(),
            });
        }
        if body.google_credential.is_some() {
            return Err(UpstreamError::InvalidInput {
                field: "google_credential".to_owned(),
                reason: "google_credential is not valid for WIF preflight".to_owned(),
            });
        }
        let wif_config = body
            .wif_config
            .as_ref()
            .ok_or_else(|| UpstreamError::InvalidInput {
                field: "wif_config".to_owned(),
                reason: "WIF preflight requires wif_config".to_owned(),
            })?;
        let base_url = destination_update(
            kind,
            body.base_url
                .as_deref()
                .map(str::trim)
                .filter(|raw| !raw.is_empty()),
            false,
        )?
        .flatten();
        let vertex = if kind == UpstreamKind::VertexCredential {
            Some(vertex_config(
                kind,
                body.project_id.as_deref(),
                body.location.as_deref(),
                body.express,
                body.api_version,
                Vec::new(),
            )?)
        } else {
            if body.location.is_some()
                || body.express.is_some()
                || body.api_version.is_some()
                || body.project_id.is_some()
            {
                return Err(UpstreamError::InvalidInput {
                    field: "vertex".to_owned(),
                    reason: "Vertex fields are supported only for Vertex upstreams".to_owned(),
                });
            }
            None
        };
        let workspace_id = body.workspace_id.as_deref().filter(|id| !id.is_empty());
        let outcome = wif_provider_preflight(
            state,
            kind,
            wif_config,
            base_url.as_ref(),
            workspace_id,
            vertex.as_ref(),
            None,
        )
        .await?;
        return finish_preflight_audit_with_detail(state, identity, outcome.provider, true).await;
    }
    if body
        .credential_mode
        .is_some_and(|mode| mode != kind.default_credential_mode())
    {
        return Err(UpstreamError::InvalidInput {
            field: "credential_mode".to_owned(),
            reason: format!(
                "credential_mode `{}` is incompatible with `{}`",
                body.credential_mode.unwrap().as_str(),
                kind.as_str()
            ),
        });
    }
    if matches!(
        kind,
        UpstreamKind::VertexApiKey | UpstreamKind::VertexCredential
    ) {
        let outcome = vertex_preflight(state, &body, kind).await?;
        return finish_preflight_audit(state, identity, outcome).await;
    }
    if body.location.is_some()
        || body.express.is_some()
        || body.google_credential.is_some()
        || body.api_version.is_some()
    {
        return Err(UpstreamError::InvalidInput {
            field: "vertex".to_owned(),
            reason: "Vertex fields are supported only for Vertex upstreams".to_owned(),
        });
    }
    if kind != UpstreamKind::AnthropicApiKey && !is_provider_native_kind(kind) {
        return Err(UpstreamError::NotApiKeyUpstream);
    }
    let key = normalize_key_input(body.api_key_value.as_deref())?;
    let base_url = match body
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
    {
        Some(raw) => {
            let url = Url::parse(raw).map_err(|_| UpstreamError::InvalidInput {
                field: "base_url".to_owned(),
                reason: "base_url must be an absolute http or https URL".to_owned(),
            })?;
            validate_base_url_input(&url)?;
            url
        }
        None => effective_base_url(None, kind)?,
    };
    let workspace_id = body.workspace_id.as_deref().filter(|id| !id.is_empty());
    let now_unix_secs = now_unix_secs(state);
    let outcome = if is_provider_native_kind(kind) {
        provider_native_preflight(state, &key, &base_url, kind, None, now_unix_secs).await
    } else {
        run_preflight(
            &state.anthropic_org_api,
            PreflightInput {
                key: &key,
                base_url: &base_url,
                workspace_id,
                mode: PreflightMode::Candidate,
                now_unix_secs,
            },
        )
        .await
    };
    finish_preflight_audit(state, identity, outcome).await
}
async fn finish_preflight_audit(
    state: &AdminState,
    identity: &AdminIdentity,
    outcome: PreflightOutcome,
) -> Result<Response, UpstreamError> {
    finish_preflight_audit_with_detail(state, identity, outcome, false).await
}

async fn finish_preflight_audit_with_detail(
    state: &AdminState,
    identity: &AdminIdentity,
    outcome: PreflightOutcome,
    include_detail: bool,
) -> Result<Response, UpstreamError> {
    let wire = outcome.wire;
    let payload = AuditPayload::UpstreamPreflight {
        key_hint: wire.key_hint.clone(),
        verdict: verdict_label(wire.verdict).to_owned(),
        remediation: wire
            .remediation
            .iter()
            .map(|remediation| remediation.code.as_str())
            .collect(),
    };
    audit_upstream_action(
        state,
        identity,
        &payload,
        PREFLIGHT_ROUTE,
        None,
        StatusCode::OK,
    )
    .await?;
    Ok(if include_detail {
        preflight_wire_response_with_detail(wire, outcome.access.last_error.as_deref())
    } else {
        preflight_wire_response(wire, &outcome.access)
    })
}

pub(super) fn preflight_wire_response(
    wire: PreflightWireResponse,
    access: &ApiKeyAccessWrite,
) -> Response {
    preflight_wire_response_with_detail(
        wire,
        matches!(
            access.provider,
            Some(Provider::Xai | Provider::Openai | Provider::Muse)
        )
        .then_some(access.last_error.as_deref())
        .flatten(),
    )
}

fn preflight_wire_response_with_detail(
    wire: PreflightWireResponse,
    detail: Option<&str>,
) -> Response {
    preflight_wire_body(wire, detail, None)
}

pub(super) fn stored_wif_wire_response(
    wire: PreflightWireResponse,
    detail: Option<&str>,
    exchange_verified: bool,
) -> Response {
    preflight_wire_body(wire, detail, Some(exchange_verified))
}

fn preflight_wire_body(
    wire: PreflightWireResponse,
    detail: Option<&str>,
    wif_exchange_verified: Option<bool>,
) -> Response {
    #[derive(Serialize)]
    struct WireWithDetail<'a> {
        #[serde(flatten)]
        result: PreflightWireResponse,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        wif_exchange_verified: Option<bool>,
    }
    Json(WireWithDetail {
        result: wire,
        detail,
        wif_exchange_verified,
    })
    .into_response()
}

pub(crate) fn vertex_config(
    kind: UpstreamKind,
    project_id: Option<&str>,
    location: Option<&str>,
    express: Option<bool>,
    api_version: Option<VertexApiVersion>,
    fallback_locations: Vec<Box<str>>,
) -> Result<VertexUpstreamConfig, UpstreamError> {
    let express = express.unwrap_or(false);
    let target = if express {
        if project_id.is_some() || location.is_some() {
            return Err(UpstreamError::InvalidInput {
                field: "project_id".to_owned(),
                reason: "Express upstreams do not accept project_id or location".to_owned(),
            });
        }
        VertexTarget::Express
    } else {
        let project_id = project_id.ok_or_else(|| UpstreamError::InvalidInput {
            field: "project_id".to_owned(),
            reason: "Regional Vertex upstreams require project_id".to_owned(),
        })?;
        let location = location.ok_or_else(|| UpstreamError::InvalidInput {
            field: "location".to_owned(),
            reason: "Regional Vertex upstreams require location".to_owned(),
        })?;
        VertexTarget::Regional {
            project_id: project_id.to_owned().into_boxed_str(),
            location: location.to_owned().into_boxed_str(),
        }
    };
    let config = VertexUpstreamConfig {
        target,
        api_version: api_version.unwrap_or_default(),
        fallback_locations,
    };
    config
        .validate(kind == UpstreamKind::VertexCredential)
        .map_err(|error| {
            // An invalid location is the primary's fault only if the primary is invalid.
            let primary_is_valid = matches!(
                &config.target,
                VertexTarget::Regional { location, .. }
                    if cc_lb_domain::validate_location(location).is_ok()
            );
            let field = match error {
                VertexValidationError::InvalidFallbackLocations => "fallback_locations",
                VertexValidationError::InvalidLocation if primary_is_valid => "fallback_locations",
                VertexValidationError::InvalidProjectId => "project_id",
                VertexValidationError::InvalidLocation => "location",
                VertexValidationError::CredentialRequiresRegional => "express",
            };
            let reason = if field == "fallback_locations" {
                format!(
                    "fallback_locations must list at most {MAX_FALLBACK_LOCATIONS} distinct Google Cloud locations other than the primary location, and Express does not support them"
                )
            } else {
                "invalid Vertex target".to_owned()
            };
            UpstreamError::InvalidInput {
                field: field.to_owned(),
                reason,
            }
        })?;
    Ok(config)
}

/// Fallback locations each have their own Google host, so a fixed custom host
/// cannot serve them.
pub(crate) fn reject_fallbacks_with_custom_base_url(
    vertex: Option<&VertexUpstreamConfig>,
    base_url: Option<&Url>,
) -> Result<(), UpstreamError> {
    if base_url.is_some() && vertex.is_some_and(|config| !config.fallback_locations.is_empty()) {
        return Err(UpstreamError::InvalidInput {
            field: "fallback_locations".to_owned(),
            reason: "fallback_locations cannot be combined with a custom base_url; clear one of them first".to_owned(),
        });
    }
    Ok(())
}

pub(crate) async fn vertex_preflight(
    state: &AdminState,
    body: &PreflightRequest,
    kind: UpstreamKind,
) -> Result<PreflightOutcome, UpstreamError> {
    vertex_preflight_with_transport(state, body, kind, || vertex_token_transport(state)).await
}

fn vertex_token_transport(_state: &AdminState) -> std::sync::Arc<dyn TokenTransport> {
    std::sync::Arc::new(cc_lb_wif_runtime::HardenedHttpsTransport::new())
}

pub(in crate::v1) async fn vertex_api_key_preflight(
    state: &AdminState,
    config: &VertexUpstreamConfig,
    base_url: Option<&Url>,
    key: &NormalizedApiKey,
) -> PreflightOutcome {
    let default_origin;
    let origin = match base_url {
        Some(url) => url,
        None => {
            default_origin = vertex_default_origin(config);
            &default_origin
        }
    };
    let result = vertex_probe(state, origin, config, "x-goog-api-key", key.as_str(), None).await;
    provider_outcome_with_hint(
        key_hint(key.as_str()),
        now_unix_secs(state),
        UpstreamKind::VertexApiKey,
        vertex_project_id(config),
        result,
    )
}

pub(crate) async fn vertex_credential_preflight(
    state: &AdminState,
    config: &VertexUpstreamConfig,
    base_url: Option<&Url>,
    credential: &CanonicalCredential,
) -> Result<PreflightOutcome, UpstreamError> {
    let default_origin;
    let origin = match base_url {
        Some(url) => url,
        None => {
            default_origin = vertex_default_origin(config);
            &default_origin
        }
    };
    vertex_credential_outcome(
        state,
        config,
        origin,
        credential,
        vertex_token_transport(state),
    )
    .await
}

fn vertex_default_origin(config: &VertexUpstreamConfig) -> Url {
    Url::parse(&cc_lb_domain::vertex_origin(&config.target)).expect("Vertex origin is a valid URL")
}

fn vertex_project_id(config: &VertexUpstreamConfig) -> Option<&str> {
    match &config.target {
        VertexTarget::Regional { project_id, .. } => Some(project_id),
        VertexTarget::Express => None,
    }
}

async fn vertex_preflight_with_transport(
    state: &AdminState,
    body: &PreflightRequest,
    kind: UpstreamKind,
    transport: impl FnOnce() -> std::sync::Arc<dyn TokenTransport>,
) -> Result<PreflightOutcome, UpstreamError> {
    let config = vertex_config(
        kind,
        body.project_id.as_deref(),
        body.location.as_deref(),
        body.express,
        body.api_version,
        Vec::new(),
    )?;
    let custom = body
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| {
            let url = Url::parse(value).map_err(|_| UpstreamError::InvalidInput {
                field: "base_url".to_owned(),
                reason: "base_url must be an absolute http or https URL".to_owned(),
            })?;
            validate_base_url_input(&url)?;
            let mut origin = url;
            origin.set_path("/");
            origin.set_query(None);
            origin.set_fragment(None);
            Ok::<Url, UpstreamError>(origin)
        })
        .transpose()?;
    match kind {
        UpstreamKind::VertexApiKey => {
            if body.google_credential.is_some() {
                return Err(UpstreamError::InvalidInput {
                    field: "google_credential".to_owned(),
                    reason: "Vertex API-key upstreams require api_key_value".to_owned(),
                });
            }
            let key = normalize_key_input(body.api_key_value.as_deref())?;
            gate_key(&key)?;
            Ok(vertex_api_key_preflight(state, &config, custom.as_ref(), &key).await)
        }
        UpstreamKind::VertexCredential => {
            if body.api_key_value.is_some() {
                return Err(UpstreamError::InvalidInput {
                    field: "api_key_value".to_owned(),
                    reason: "Vertex credential upstreams require google_credential".to_owned(),
                });
            }
            let raw =
                body.google_credential
                    .as_deref()
                    .ok_or_else(|| UpstreamError::InvalidInput {
                        field: "google_credential".to_owned(),
                        reason: "google_credential is required".to_owned(),
                    })?;
            let credential =
                parse_credential(raw.as_bytes()).map_err(|error| UpstreamError::InvalidInput {
                    field: "google_credential".to_owned(),
                    reason: error.code().to_owned(),
                })?;
            let base_url = custom.unwrap_or_else(|| vertex_default_origin(&config));
            vertex_credential_outcome(state, &config, &base_url, &credential, transport()).await
        }
        _ => unreachable!(),
    }
}

async fn vertex_credential_outcome(
    state: &AdminState,
    config: &VertexUpstreamConfig,
    origin: &Url,
    credential: &CanonicalCredential,
    transport: std::sync::Arc<dyn TokenTransport>,
) -> Result<PreflightOutcome, UpstreamError> {
    let result = match mint_once(credential, transport, state.clock.clone()).await {
        Ok(token) => {
            let bearer = token
                .header
                .to_str()
                .map_err(|_| UpstreamError::InvalidInput {
                    field: "google_credential".to_owned(),
                    reason: "invalid Google credential".to_owned(),
                })?;
            vertex_probe(state, origin, config, "authorization", bearer, None).await
        }
        Err(error) => {
            tracing::warn!(error_kind = %error, "Vertex credential preflight mint failed");
            let code = match error {
                MintError::PermissionDenied => RemediationCode::KeyForbidden,
                MintError::InvalidClient
                | MintError::UnauthorizedClient
                | MintError::InvalidScope
                | MintError::Unauthorized
                | MintError::InvalidGrant
                | MintError::InvalidGrantTerminal => RemediationCode::KeyInvalid,
                _ => RemediationCode::ProbeUnreachable,
            };
            ProviderProbeResult::Rejected { code }
        }
    };
    Ok(provider_outcome_with_hint(
        None,
        now_unix_secs(state),
        UpstreamKind::VertexCredential,
        vertex_project_id(config),
        result,
    ))
}

async fn vertex_probe(
    state: &AdminState,
    base_url: &Url,
    config: &VertexUpstreamConfig,
    header_name: &'static str,
    header_raw: &str,
    quota_project: Option<&str>,
) -> ProviderProbeResult {
    let header_value = HeaderValue::from_str(header_raw).ok();
    let Some(header_value) = header_value else {
        return ProviderProbeResult::Unreachable { timed_out: false };
    };
    let (project, location) = match &config.target {
        VertexTarget::Express => (None, None),
        VertexTarget::Regional {
            project_id,
            location,
        } => (Some(project_id.as_ref()), Some(location.as_ref())),
    };
    let prefix = format!("/{}/", config.api_version.as_str());
    let path = match (project, location) {
        (Some(project), Some(location)) => format!(
            "{prefix}projects/{project}/locations/{location}/publishers/google/models/gemini-3.5-flash"
        ),
        _ => format!("{prefix}publishers/google/models/gemini-3.5-flash"),
    };
    // countTokens proves authentication, project access, and API enablement
    // without a billed model call. Generation was dropped from the probe:
    // its server-side latency has an unbounded tail, so a slow but valid
    // credential was rejected as unreachable (#1366).
    let mut count = base_url.clone();
    count.set_path(&format!("{path}:countTokens"));
    count.set_query(None);
    provider_request_with_headers(
        state,
        Method::POST,
        count,
        header_name,
        header_value,
        quota_project
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(|qp| ("x-goog-user-project", qp)),
        Some(json!({"contents": [{"role": "user", "parts": [{"text": "ping"}]}]})),
    )
    .await
    .map(|(status, _, body)| vertex_status_result(status, &body))
    .unwrap_or_else(|error| error)
}

pub(crate) fn validate_wif_workspace_id(
    kind: UpstreamKind,
    workspace_id: Option<&str>,
) -> Result<Option<&str>, UpstreamError> {
    let trimmed = workspace_id.map(str::trim).filter(|id| !id.is_empty());
    if kind != UpstreamKind::AnthropicApiKey && trimmed.is_some() {
        return Err(UpstreamError::InvalidInput {
            field: "workspace_id".to_owned(),
            reason: "workspace_id is supported only for Anthropic upstreams".to_owned(),
        });
    }
    if let Some(id) = trimmed
        && !validate_workspace_id(id)
    {
        return Err(UpstreamError::InvalidInput {
            field: "workspace_id".to_owned(),
            reason: "invalid Anthropic workspace_id".to_owned(),
        });
    }
    Ok(trimmed)
}

pub(super) struct WifPreflight {
    pub(super) provider: PreflightOutcome,
    pub(super) exchanged: bool,
}

impl WifPreflight {
    pub(super) async fn resume_after_recheck(
        &self,
        store: &dyn cc_lb_storage_api::Storage,
        record: &UpstreamRecord,
    ) -> Result<u64, UpstreamError> {
        // A valid exchange can resume billing recovery, but only metered
        // inference in the leased worker may lift the billing stop.
        if self.exchanged
            && store
                .clear_wif_credential_failure(record.id, record.revision)
                .await?
        {
            return Ok(record.revision + 1);
        }
        Ok(record.revision)
    }
}

pub(super) fn validate_wif_provider_preflight<'a>(
    state: &AdminState,
    kind: UpstreamKind,
    wif_config: &WifConfig,
    base_url: Option<&Url>,
    workspace_id: Option<&'a str>,
) -> Result<Option<&'a str>, UpstreamError> {
    if !kind.supports_wif() {
        return Err(UpstreamError::InvalidInput {
            field: "kind".to_owned(),
            reason: format!("upstream kind `{}` does not support WIF", kind.as_str()),
        });
    }
    if let Err(error) =
        cc_lb_wif_runtime::resolve_wif_config(kind, wif_config, &state.config.upstream_wif)
    {
        return match error {
            cc_lb_wif_runtime::WifRuntimeError::Disabled(detail) => {
                Err(UpstreamError::BadRequest {
                    error: "wif_policy_disabled",
                    detail,
                })
            }
            other => Err(UpstreamError::InvalidInput {
                field: "wif_config".to_owned(),
                reason: other.to_string(),
            }),
        };
    }
    crate::v1::wif::validate_wif_base_url_for_state(state, kind, base_url)?;
    validate_wif_workspace_id(kind, workspace_id)
}

pub(super) async fn wif_provider_preflight(
    state: &AdminState,
    kind: UpstreamKind,
    wif_config: &WifConfig,
    base_url: Option<&Url>,
    workspace_id: Option<&str>,
    vertex: Option<&VertexUpstreamConfig>,
    stored: Option<&UpstreamRecord>,
) -> Result<WifPreflight, UpstreamError> {
    let workspace_id =
        validate_wif_provider_preflight(state, kind, wif_config, base_url, workspace_id)?;
    let now = now_unix_secs(state);
    let minted = match crate::v1::wif::mint_wif_for_preflight(state, kind, wif_config, stored).await
    {
        Ok(minted) => minted,
        Err(UpstreamError::BadRequest {
            error: "wif_preflight_failed",
            detail,
        }) => {
            let mut outcome = provider_outcome_with_hint(
                None,
                now,
                kind,
                vertex.and_then(vertex_project_id),
                ProviderProbeResult::Rejected {
                    code: RemediationCode::KeyInvalid,
                },
            );
            outcome.access.last_error = Some(detail);
            return Ok(WifPreflight {
                provider: outcome,
                exchanged: false,
            });
        }
        Err(other) => return Err(other),
    };
    let mut outcome = probe_wif_minted_outcome(
        state,
        kind,
        minted.secret.as_str(),
        minted.quota_project.as_deref(),
        base_url,
        workspace_id,
        vertex,
    )
    .await?;
    if stored.is_some()
        && let Some(grant) = minted.anthropic_grant.as_ref()
        && let cc_lb_domain::WifExchangeConfig::AnthropicRfc7523 {
            service_account_id,
            workspace_id: exchange_workspace,
            ..
        } = &wif_config.exchange
    {
        use cc_lb_storage_api::{ProviderReportState, WifPrincipal};

        let mut principal = WifPrincipal {
            scopes: grant.scopes.clone(),
            service_account: None,
            organization: None,
            workspace: None,
            checked_at_unix_secs: now,
        };
        let on_org_origin = base_url.is_none_or(|url| state.anthropic_org_api.applies_to(url));
        let (capability, report_state) = if !on_org_origin {
            (
                ApiKeyOrgCapability::NotApplicable,
                ProviderReportState::NotApplicable,
            )
        } else if !principal.has_org_admin() {
            outcome.access.provider_report_status_metadata =
                Some(cc_lb_control::anthropic_api_key::WIF_REPORT_SCOPE_HINT.to_owned());
            (ApiKeyOrgCapability::Denied, ProviderReportState::Denied)
        } else {
            state
                .anthropic_org_api
                .refresh_wif_principal(
                    minted.secret.as_str(),
                    service_account_id,
                    grant
                        .workspace_id
                        .as_deref()
                        .or(exchange_workspace.as_deref()),
                    &mut principal,
                )
                .await;
            (ApiKeyOrgCapability::Ok, ProviderReportState::Estimated)
        };
        outcome.access.provider = Some(cc_lb_storage_api::Provider::Anthropic);
        outcome.access.usage_report_state = Some(capability);
        outcome.access.provider_report_state = Some(report_state);
        outcome.access.wif_principal = Some(principal);
    }
    Ok(WifPreflight {
        provider: outcome,
        exchanged: true,
    })
}

pub(crate) async fn probe_wif_minted_outcome(
    state: &AdminState,
    kind: UpstreamKind,
    bearer_token: &str,
    quota_project: Option<&str>,
    base_url: Option<&Url>,
    workspace_id: Option<&str>,
    vertex: Option<&VertexUpstreamConfig>,
) -> Result<PreflightOutcome, UpstreamError> {
    let now = now_unix_secs(state);
    let project_id = vertex.and_then(vertex_project_id);
    let result = match kind {
        UpstreamKind::VertexCredential => {
            let config = vertex.ok_or_else(|| UpstreamError::InvalidInput {
                field: "vertex".to_owned(),
                reason: "Vertex WIF upstream requires Vertex target configuration".to_owned(),
            })?;
            let default_origin;
            let origin = match base_url {
                Some(url) => url,
                None => {
                    default_origin = vertex_default_origin(config);
                    &default_origin
                }
            };
            vertex_probe(
                state,
                origin,
                config,
                "authorization",
                &format!("Bearer {bearer_token}"),
                quota_project,
            )
            .await
        }
        UpstreamKind::OpenaiApiKey | UpstreamKind::GeminiApiKey => {
            let origin = effective_base_url(base_url, kind)?;
            let extra_quota_project = (kind == UpstreamKind::GeminiApiKey)
                .then_some(quota_project)
                .flatten();
            return Ok(provider_native_preflight_inner(
                state,
                None,
                bearer_token,
                true,
                extra_quota_project,
                &origin,
                kind,
                None,
                now,
            )
            .await);
        }
        UpstreamKind::AnthropicApiKey => {
            let origin = effective_base_url(base_url, kind)?;
            anthropic_wif_probe(state, &origin, bearer_token, workspace_id).await
        }
        _ => unreachable!(),
    };
    Ok(provider_outcome_with_hint(
        None, now, kind, project_id, result,
    ))
}

pub(crate) async fn vertex_api_key_preflight_bearer(
    state: &AdminState,
    config: &VertexUpstreamConfig,
    base_url: Option<&Url>,
    bearer_token: &str,
    quota_project: Option<&str>,
) -> PreflightOutcome {
    let default_origin;
    let origin = match base_url {
        Some(url) => url,
        None => {
            default_origin = vertex_default_origin(config);
            &default_origin
        }
    };
    let result = vertex_probe(
        state,
        origin,
        config,
        "authorization",
        &format!("Bearer {bearer_token}"),
        quota_project,
    )
    .await;
    provider_outcome_with_hint(
        None,
        now_unix_secs(state),
        UpstreamKind::VertexCredential,
        vertex_project_id(config),
        result,
    )
}

async fn anthropic_wif_probe(
    state: &AdminState,
    base_url: &Url,
    bearer_token: &str,
    workspace_id: Option<&str>,
) -> ProviderProbeResult {
    let Ok(auth_value) = HeaderValue::from_str(&format!("Bearer {bearer_token}")) else {
        return ProviderProbeResult::Unreachable { timed_out: false };
    };
    let mut url = cc_lb_upstream::upstream_request_url(base_url, "/v1/messages/count_tokens", None);
    url.set_fragment(None);
    let mut builder = axum::http::Request::builder()
        .method(Method::POST)
        .uri(url.as_str())
        .header("authorization", auth_value)
        .header("anthropic-version", "2023-06-01")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(ws) = workspace_id {
        let Ok(ws_value) = HeaderValue::from_str(ws) else {
            return ProviderProbeResult::Rejected {
                code: RemediationCode::WorkspaceNotFound,
            };
        };
        builder = builder.header("anthropic-workspace-id", ws_value);
    }
    let body = serde_json::to_vec(&json!({
        "model": WARMUP_MODEL,
        "messages": [{"role": "user", "content": "ping"}]
    }))
    .map(|v| Full::new(Bytes::from(v)))
    .unwrap_or_else(|_| Full::new(Bytes::new()));
    let Ok(request) = builder.body(body) else {
        return ProviderProbeResult::Unreachable { timed_out: false };
    };
    let exchange = async {
        let response = state
            .anthropic_org_api
            .http()
            .request(request)
            .await
            .map_err(|_| ProviderProbeResult::Unreachable { timed_out: false })?;
        let status = response.status();
        let _body = Limited::new(
            response.into_body(),
            state.anthropic_org_api.limits().max_body_bytes,
        )
        .collect()
        .await
        .map_err(|_| ProviderProbeResult::Unreachable { timed_out: false })?
        .to_bytes();
        Ok::<_, ProviderProbeResult>(status)
    };
    let status =
        match tokio::time::timeout(state.anthropic_org_api.limits().per_probe, exchange).await {
            Ok(Ok(status)) => status,
            Ok(Err(err)) => return err,
            Err(_) => return ProviderProbeResult::Unreachable { timed_out: true },
        };
    provider_status_result(status).unwrap_or(ProviderProbeResult::Ok)
}

pub(crate) async fn provider_native_preflight(
    state: &AdminState,
    key: &NormalizedApiKey,
    base_url: &Url,
    kind: UpstreamKind,
    project_id: Option<&str>,
    now_unix_secs: u64,
) -> PreflightOutcome {
    provider_native_preflight_inner(
        state,
        key_hint(key.as_str()),
        key.as_str(),
        false,
        None,
        base_url,
        kind,
        project_id,
        now_unix_secs,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn provider_native_preflight_inner(
    state: &AdminState,
    hint: Option<String>,
    header_secret: &str,
    force_bearer: bool,
    quota_project: Option<&str>,
    base_url: &Url,
    kind: UpstreamKind,
    project_id: Option<&str>,
    now_unix_secs: u64,
) -> PreflightOutcome {
    let extra_header = (kind == UpstreamKind::GeminiApiKey && force_bearer)
        .then_some(quota_project)
        .flatten()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| ("x-goog-user-project", value));
    let (header_name, header_value) = match kind {
        UpstreamKind::OpenaiApiKey | UpstreamKind::XaiApiKey | UpstreamKind::MuseApiKey => {
            ("authorization", format!("Bearer {header_secret}"))
        }
        UpstreamKind::GeminiApiKey if force_bearer => {
            ("authorization", format!("Bearer {header_secret}"))
        }
        UpstreamKind::GeminiApiKey => ("x-goog-api-key", header_secret.to_owned()),
        _ => {
            return provider_outcome_with_hint(
                hint,
                now_unix_secs,
                kind,
                project_id,
                ProviderProbeResult::Rejected {
                    code: RemediationCode::KeyInvalid,
                },
            );
        }
    };
    let header_value = match HeaderValue::from_str(&header_value) {
        Ok(value) => value,
        Err(_) => {
            return provider_outcome_with_hint(
                hint,
                now_unix_secs,
                kind,
                project_id,
                ProviderProbeResult::Unreachable { timed_out: false },
            );
        }
    };

    // Discovery is deliberately kept as the first request. A model-list
    // rejection is a useful provider-native authentication result and must not
    // be hidden by a follow-up inference request.
    let models_url = provider_probe_url(base_url, kind);
    let (status, zero_rpm, body) = match provider_request_with_headers(
        state,
        Method::GET,
        models_url,
        header_name,
        header_value.clone(),
        extra_header,
        None,
    )
    .await
    {
        Ok(response) => response,
        Err(result) => {
            return provider_outcome_with_hint(hint, now_unix_secs, kind, project_id, result);
        }
    };
    if let Some(result) = provider_probe_status(kind, status, zero_rpm, &body) {
        return provider_outcome_with_hint(hint, now_unix_secs, kind, project_id, result);
    }
    let models = match provider_model_candidates(kind, &body) {
        ProviderModelDiscovery::Candidates(models) => models,
        // The endpoint accepted the credentials, so a list without a model to
        // probe leaves inference unverified; it does not mean unreachable.
        ProviderModelDiscovery::NoUsableModel => {
            return provider_outcome_with_hint(
                hint,
                now_unix_secs,
                kind,
                project_id,
                ProviderProbeResult::Unverified,
            );
        }
        ProviderModelDiscovery::InvalidPayload => {
            return provider_outcome_with_hint(
                hint,
                now_unix_secs,
                kind,
                project_id,
                ProviderProbeResult::Unreachable { timed_out: false },
            );
        }
    };

    let mut result = ProviderProbeResult::Unreachable { timed_out: false };
    for model in models {
        let (candidate, explicit_invalid_xai_key) = match kind {
            UpstreamKind::OpenaiApiKey | UpstreamKind::XaiApiKey => {
                let url = provider_inference_url(base_url, kind, &model, None);
                match provider_request(
                    state,
                    Method::POST,
                    url,
                    header_name,
                    header_value.clone(),
                    Some(provider_inference_payload(kind, &model, None)),
                )
                .await
                {
                    Ok((status, zero_rpm, body)) => {
                        let probed = if kind == UpstreamKind::OpenaiApiKey {
                            openai_inference_probe_status(status)
                        } else {
                            provider_probe_status(kind, status, zero_rpm, &body)
                        };
                        (
                            probed.unwrap_or(ProviderProbeResult::Ok),
                            kind == UpstreamKind::XaiApiKey
                                && is_explicit_xai_invalid_key(status, &body),
                        )
                    }
                    Err(result) => (result, false),
                }
            }
            // Counting tokens is free. A pasted key may belong to a
            // subscription, which must never receive inference from cc-lb.
            UpstreamKind::MuseApiKey => {
                let counted = provider_request(
                    state,
                    Method::POST,
                    provider_inference_url(base_url, kind, &model, None),
                    header_name,
                    header_value.clone(),
                    Some(provider_inference_payload(kind, &model, None)),
                )
                .await
                .map(|(status, _, body)| {
                    muse_probe_status(status, &body).unwrap_or(ProviderProbeResult::Ok)
                })
                .unwrap_or_else(|result| result);
                let counted = match counted {
                    // The model list already proved the key, so a missing model
                    // or an outage of this endpoint only leaves it unconfirmed.
                    ProviderProbeResult::Unreachable { .. } => ProviderProbeResult::Unverified,
                    other => other,
                };
                (counted, false)
            }
            UpstreamKind::GeminiApiKey => {
                let generate = provider_request_with_headers(
                    state,
                    Method::POST,
                    provider_inference_url(base_url, kind, &model, Some("generateContent")),
                    header_name,
                    header_value.clone(),
                    extra_header,
                    Some(provider_inference_payload(
                        UpstreamKind::GeminiApiKey,
                        &model,
                        Some("generateContent"),
                    )),
                )
                .await
                .map(|(status, _, _)| {
                    provider_status_result(status).unwrap_or(ProviderProbeResult::Ok)
                })
                .unwrap_or_else(|result| result);
                let count_tokens = provider_request_with_headers(
                    state,
                    Method::POST,
                    provider_inference_url(base_url, kind, &model, Some("countTokens")),
                    header_name,
                    header_value.clone(),
                    extra_header,
                    Some(provider_inference_payload(
                        UpstreamKind::GeminiApiKey,
                        &model,
                        Some("countTokens"),
                    )),
                )
                .await
                .map(|(status, _, _)| {
                    provider_status_result(status).unwrap_or(ProviderProbeResult::Ok)
                })
                .unwrap_or_else(|result| result);
                (combine_provider_results([generate, count_tokens]), false)
            }
            _ => (
                ProviderProbeResult::Rejected {
                    code: RemediationCode::KeyInvalid,
                },
                false,
            ),
        };
        let try_next = if kind == UpstreamKind::XaiApiKey {
            !explicit_invalid_xai_key
                && (matches!(
                    &candidate,
                    ProviderProbeResult::Unreachable { timed_out: false }
                ) || matches!(
                    &candidate,
                    ProviderProbeResult::Rejected {
                        code: RemediationCode::KeyInvalid
                    }
                ))
        } else if kind == UpstreamKind::OpenaiApiKey {
            matches!(candidate, ProviderProbeResult::Unverified)
        } else if kind == UpstreamKind::MuseApiKey {
            // Meta grants access per model.
            matches!(
                candidate,
                ProviderProbeResult::Unverified
                    | ProviderProbeResult::Rejected {
                        code: RemediationCode::KeyForbidden
                    }
            )
        } else {
            matches!(
                candidate,
                ProviderProbeResult::Rejected {
                    code: RemediationCode::KeyInvalid
                }
            )
        };
        result = candidate;
        if !try_next || matches!(candidate, ProviderProbeResult::Ok) {
            break;
        }
    }
    provider_outcome_with_hint(hint, now_unix_secs, kind, project_id, result)
}

async fn provider_request(
    state: &AdminState,
    method: Method,
    url: Url,
    header_name: &'static str,
    header_value: HeaderValue,
    payload: Option<Value>,
) -> Result<(StatusCode, bool, Bytes), ProviderProbeResult> {
    provider_request_with_headers(state, method, url, header_name, header_value, None, payload)
        .await
}

async fn provider_request_with_headers(
    state: &AdminState,
    method: Method,
    url: Url,
    header_name: &'static str,
    header_value: HeaderValue,
    extra_header: Option<(&'static str, &str)>,
    payload: Option<Value>,
) -> Result<(StatusCode, bool, Bytes), ProviderProbeResult> {
    let body = match payload {
        Some(payload) => serde_json::to_vec(&payload)
            .map(Bytes::from)
            .map(Full::new)
            .map_err(|error| {
                tracing::warn!(error_kind = "request_serialization", error = ?error, "Vertex preflight request serialization failed");
                ProviderProbeResult::Unreachable { timed_out: false }
            })?,
        None => Full::new(Bytes::new()),
    };
    let mut builder = axum::http::Request::builder()
        .method(method)
        .uri(url.as_str())
        .header(header_name, header_value)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some((extra_name, extra_val)) = extra_header
        && let Ok(val) = HeaderValue::from_str(extra_val)
    {
        builder = builder.header(extra_name, val);
    }
    let request = builder
        .body(body)
        .map_err(|error| {
            tracing::warn!(error_kind = "request_build", error = ?error, "Vertex preflight request construction failed");
            ProviderProbeResult::Unreachable { timed_out: false }
        })?;
    let exchange = async {
        let response = state
            .anthropic_org_api
            .http()
            .request(request)
            .await
            .map_err(|error| {
                let error_kind = if error.is_connect() {
                    "connect"
                } else {
                    "transport"
                };
                tracing::warn!(%error_kind, error = ?error, "Vertex preflight provider request failed");
                ProviderProbeResult::Unreachable { timed_out: false }
            })?;
        let status = response.status();
        let zero_rpm = response
            .headers()
            .get("x-ratelimit-limit-requests")
            .is_some_and(|limit| limit == "0");
        let body = Limited::new(
            response.into_body(),
            state.anthropic_org_api.limits().max_body_bytes,
        )
        .collect()
        .await
        .map_err(|error| {
            tracing::warn!(error_kind = "response_body", error = ?error, "Vertex preflight provider response read failed");
            ProviderProbeResult::Unreachable { timed_out: false }
        })?
        .to_bytes();
        Ok::<_, ProviderProbeResult>((status, zero_rpm, body))
    };
    tokio::time::timeout(state.anthropic_org_api.limits().per_probe, exchange)
        .await
        .map_err(|_| {
            tracing::warn!(
                error_kind = "timeout",
                "Vertex preflight provider request timed out"
            );
            ProviderProbeResult::Unreachable { timed_out: true }
        })?
}

fn vertex_status_result(status: StatusCode, body: &[u8]) -> ProviderProbeResult {
    if status.is_success() {
        return ProviderProbeResult::Ok;
    }
    if status == StatusCode::BAD_REQUEST {
        let invalid = serde_json::from_slice::<Value>(body)
            .ok()
            .is_some_and(|value| {
                fn has_reason(value: &Value) -> bool {
                    match value {
                        Value::Object(map) => map.iter().any(|(key, value)| {
                            (key == "reason" && value.as_str() == Some("API_KEY_INVALID"))
                                || has_reason(value)
                        }),
                        Value::Array(values) => values.iter().any(has_reason),
                        _ => false,
                    }
                }
                has_reason(&value)
            });
        return if invalid {
            ProviderProbeResult::Rejected {
                code: RemediationCode::KeyInvalid,
            }
        } else {
            ProviderProbeResult::Unverified
        };
    }
    match status {
        StatusCode::UNAUTHORIZED => ProviderProbeResult::Rejected {
            code: RemediationCode::KeyInvalid,
        },
        StatusCode::FORBIDDEN => ProviderProbeResult::Rejected {
            code: RemediationCode::KeyForbidden,
        },
        StatusCode::NOT_FOUND => ProviderProbeResult::Unverified,
        StatusCode::TOO_MANY_REQUESTS => ProviderProbeResult::RateLimited,
        status if status.is_server_error() => ProviderProbeResult::Unreachable { timed_out: false },
        _ => ProviderProbeResult::Unverified,
    }
}

/// Reads a Muse model-list or token-count answer; `None` is a success.
fn muse_probe_status(status: StatusCode, body: &[u8]) -> Option<ProviderProbeResult> {
    use cc_lb_provider_muse::error::{
        is_muse_billing_error, is_muse_client_attestation_denied, is_muse_invalid_api_key,
    };
    if status.is_success() {
        return None;
    }
    let value = serde_json::from_slice::<Value>(body).ok();
    let field = |name: &str| {
        value
            .as_ref()
            .and_then(|value| value.get("error")?.get(name)?.as_str())
    };
    let (error_type, code) = (field("type"), field("code"));
    Some(if is_muse_client_attestation_denied(status, code) {
        ProviderProbeResult::SubscriptionOnly
    } else if is_muse_billing_error(status, error_type, code) {
        ProviderProbeResult::NotFunded
    } else if is_muse_invalid_api_key(status, error_type, code)
        || status == StatusCode::UNAUTHORIZED
    {
        ProviderProbeResult::Rejected {
            code: RemediationCode::KeyInvalid,
        }
    } else if status == StatusCode::FORBIDDEN {
        ProviderProbeResult::Rejected {
            code: RemediationCode::KeyForbidden,
        }
    } else if status == StatusCode::TOO_MANY_REQUESTS {
        ProviderProbeResult::RateLimited
    } else {
        ProviderProbeResult::Unreachable { timed_out: false }
    })
}

fn is_explicit_xai_invalid_key(status: StatusCode, body: &[u8]) -> bool {
    if status == StatusCode::UNAUTHORIZED {
        return true;
    }
    let Some(value) = serde_json::from_slice::<Value>(body).ok() else {
        return false;
    };
    cc_lb_provider_xai::error::parse_xai_flat_error_value(&value).is_some_and(|fields| {
        cc_lb_provider_xai::error::is_xai_invalid_api_key_fields(
            status,
            fields.code,
            fields.message,
        )
    })
}

fn provider_probe_status(
    kind: UpstreamKind,
    status: StatusCode,
    zero_rpm: bool,
    body: &[u8],
) -> Option<ProviderProbeResult> {
    if kind == UpstreamKind::MuseApiKey {
        return muse_probe_status(status, body);
    }
    if kind == UpstreamKind::XaiApiKey
        && matches!(
            status,
            StatusCode::BAD_REQUEST | StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS
        )
    {
        let value = serde_json::from_slice::<Value>(body).ok();
        let fields = value
            .as_ref()
            .and_then(cc_lb_provider_xai::error::parse_xai_flat_error_value);
        let code = fields.and_then(|fields| fields.code).or_else(|| {
            value
                .as_ref()
                .and_then(|value| value.get("code"))
                .and_then(Value::as_str)
        });
        let error = fields.and_then(|fields| fields.message).or_else(|| {
            value
                .as_ref()
                .and_then(|value| value.get("error"))
                .and_then(Value::as_str)
        });
        if (status == StatusCode::FORBIDDEN
            && cc_lb_provider_xai::error::is_xai_spending_limit_code(code))
            || (status == StatusCode::TOO_MANY_REQUESTS
                && (zero_rpm
                    || error.is_some_and(cc_lb_provider_xai::error::xai_error_has_zero_rpm)))
        {
            return Some(ProviderProbeResult::NotFunded);
        }
        if status == StatusCode::BAD_REQUEST
            && !cc_lb_provider_xai::error::is_xai_invalid_api_key_fields(status, code, error)
        {
            return Some(ProviderProbeResult::Unreachable { timed_out: false });
        }
    }
    provider_status_result(status)
}

fn openai_inference_probe_status(status: StatusCode) -> Option<ProviderProbeResult> {
    match status {
        // GET /v1/models already returned 200 OK with the same Bearer credential;
        // 400/404 on /v1/chat/completions indicates model or parameter incompatibility,
        // whereas invalid credentials return 401/403.
        StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND => Some(ProviderProbeResult::Unverified),
        _ => provider_status_result(status),
    }
}

fn provider_status_result(status: StatusCode) -> Option<ProviderProbeResult> {
    match status {
        status if status.is_success() => None,
        StatusCode::UNAUTHORIZED => Some(ProviderProbeResult::Rejected {
            code: RemediationCode::KeyInvalid,
        }),
        StatusCode::FORBIDDEN => Some(ProviderProbeResult::Rejected {
            code: RemediationCode::KeyForbidden,
        }),
        StatusCode::TOO_MANY_REQUESTS => Some(ProviderProbeResult::RateLimited),
        status if status.is_server_error() => {
            Some(ProviderProbeResult::Unreachable { timed_out: false })
        }
        _ => Some(ProviderProbeResult::Rejected {
            code: RemediationCode::KeyInvalid,
        }),
    }
}

const MAX_PROVIDER_MODEL_CANDIDATES: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
enum ProviderModelDiscovery {
    Candidates(Vec<String>),
    /// The catalog is valid, but lists no model that the probe can use.
    NoUsableModel,
    InvalidPayload,
}

fn provider_model_candidates(kind: UpstreamKind, body: &[u8]) -> ProviderModelDiscovery {
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return ProviderModelDiscovery::InvalidPayload,
    };
    let models = match kind {
        UpstreamKind::OpenaiApiKey | UpstreamKind::XaiApiKey | UpstreamKind::MuseApiKey => {
            value.get("data").and_then(Value::as_array)
        }
        UpstreamKind::GeminiApiKey => value.get("models").and_then(Value::as_array),
        _ => None,
    };
    let Some(models) = models else {
        return ProviderModelDiscovery::InvalidPayload;
    };
    let field = match kind {
        UpstreamKind::OpenaiApiKey | UpstreamKind::XaiApiKey | UpstreamKind::MuseApiKey => "id",
        UpstreamKind::GeminiApiKey => "name",
        _ => return ProviderModelDiscovery::InvalidPayload,
    };
    let mut saw_model_entry = false;
    let mut candidates = Vec::new();
    for model in models {
        let Some(name) = model
            .get(field)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        saw_model_entry = true;
        let compatible = !is_non_generating_model(name)
            && (kind != UpstreamKind::GeminiApiKey || is_probeable_gemini_model(name))
            && (kind != UpstreamKind::OpenaiApiKey || !is_openai_chat_incompatible_model(name))
            && (kind != UpstreamKind::MuseApiKey || !is_muse_non_text_model(name));
        if compatible && !candidates.iter().any(|candidate| candidate == name) {
            candidates.push(name.to_owned());
        }
    }
    if kind == UpstreamKind::OpenaiApiKey {
        candidates.sort_by_key(|candidate| openai_chat_candidate_rank(candidate));
    }
    if matches!(
        kind,
        UpstreamKind::XaiApiKey | UpstreamKind::OpenaiApiKey | UpstreamKind::MuseApiKey
    ) {
        candidates.truncate(MAX_PROVIDER_MODEL_CANDIDATES);
        return if !candidates.is_empty() {
            ProviderModelDiscovery::Candidates(candidates)
        } else if models.is_empty() || saw_model_entry {
            ProviderModelDiscovery::NoUsableModel
        } else {
            ProviderModelDiscovery::InvalidPayload
        };
    }
    for model in models {
        let Some(name) = model
            .get(field)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        if is_probeable_gemini_model(name) && !candidates.iter().any(|candidate| candidate == name)
        {
            candidates.push(name.to_owned());
        }
        if candidates.len() >= MAX_PROVIDER_MODEL_CANDIDATES {
            break;
        }
    }
    candidates.truncate(MAX_PROVIDER_MODEL_CANDIDATES);
    if !candidates.is_empty() {
        ProviderModelDiscovery::Candidates(candidates)
    } else if models.is_empty() || saw_model_entry {
        ProviderModelDiscovery::NoUsableModel
    } else {
        ProviderModelDiscovery::InvalidPayload
    }
}

/// Whether a catalog name can be placed in a probe path unchanged. Custom base
/// URLs may list names with several segments or a tag.
fn is_probeable_gemini_model(name: &str) -> bool {
    name.split('/').all(|segment| {
        !matches!(segment, "" | "." | "..")
            && segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':' | b'@'))
    })
}

fn is_non_generating_model(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    [
        "embedding",
        "moderation",
        "rerank",
        "transcri",
        "whisper",
        "text-to-speech",
        "tts",
        "dall-e",
        "image",
        "video",
    ]
    .iter()
    .any(|marker| model.contains(marker))
}

fn is_muse_non_text_model(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    model.starts_with("sam")
        || ["voice", "realtime"]
            .iter()
            .any(|kind| model.contains(kind))
}

fn is_openai_chat_incompatible_model(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    [
        "babbage",
        "davinci",
        "instruct",
        "realtime",
        "audio",
        "sora",
        "codex",
        "computer-use",
        "deep-research",
        "search-preview",
        "search-api",
    ]
    .iter()
    .any(|marker| model.contains(marker))
        || model.ends_with("-pro")
        || model.contains("-pro-")
}

fn openai_chat_candidate_rank(model: &str) -> u8 {
    let model = model.to_ascii_lowercase();
    if matches!(
        model.as_str(),
        "gpt-4o-mini" | "gpt-4.1-mini" | "gpt-4.1-nano" | "gpt-5-mini" | "gpt-5-nano"
    ) {
        return 0;
    }
    if matches!(
        model.as_str(),
        "gpt-4o" | "gpt-4.1" | "gpt-5" | "gpt-3.5-turbo"
    ) {
        return 1;
    }
    if [
        "gpt-4o-mini-",
        "gpt-4.1-mini-",
        "gpt-4.1-nano-",
        "gpt-5-mini-",
        "gpt-5-nano-",
    ]
    .iter()
    .any(|prefix| model.starts_with(prefix))
    {
        return 2;
    }
    if model.starts_with("gpt-") || model.starts_with("chatgpt-") {
        return 3;
    }
    4
}

fn provider_inference_url(
    base_url: &Url,
    kind: UpstreamKind,
    model: &str,
    operation: Option<&str>,
) -> Url {
    let path = match kind {
        UpstreamKind::OpenaiApiKey => "/v1/chat/completions".to_owned(),
        UpstreamKind::XaiApiKey => "/v1/responses".to_owned(),
        UpstreamKind::MuseApiKey => "/v1/messages/count_tokens".to_owned(),
        UpstreamKind::GeminiApiKey => {
            let model = model.strip_prefix("models/").unwrap_or(model);
            format!(
                "/v1beta/models/{model}:{}",
                operation.unwrap_or("generateContent")
            )
        }
        _ => "/".to_owned(),
    };
    let mut url = cc_lb_upstream::upstream_request_url(base_url, &path, None);
    url.set_fragment(None);
    url
}

fn provider_inference_payload(kind: UpstreamKind, model: &str, operation: Option<&str>) -> Value {
    match (kind, operation) {
        (UpstreamKind::OpenaiApiKey, _) => json!({
            "model": model,
            "messages": [{"role": "user", "content": "ping"}],
            "max_completion_tokens": 16,
            "stream": false
        }),
        (UpstreamKind::XaiApiKey, _) => json!({
            "model": model,
            "input": "ping",
            "max_output_tokens": 16,
            "store": false
        }),
        (UpstreamKind::MuseApiKey, _) => json!({
            "model": model,
            "messages": [{"role": "user", "content": "ping"}]
        }),
        (UpstreamKind::GeminiApiKey, Some("countTokens")) => json!({
            "contents": [{"parts": [{"text": "ping"}]}]
        }),
        (UpstreamKind::GeminiApiKey, _) => json!({
            "contents": [{"parts": [{"text": "ping"}]}],
            "generationConfig": {"maxOutputTokens": 1}
        }),
        _ => json!({}),
    }
}

fn combine_provider_results<const N: usize>(
    results: [ProviderProbeResult; N],
) -> ProviderProbeResult {
    if let Some(result) = results.iter().find_map(|result| match result {
        ProviderProbeResult::Rejected { .. } => Some(*result),
        _ => None,
    }) {
        return result;
    }
    if let Some(result) = results.iter().find_map(|result| match result {
        ProviderProbeResult::Unverified => Some(*result),
        _ => None,
    }) {
        return result;
    }
    if let Some(result) = results.iter().find_map(|result| match result {
        ProviderProbeResult::Unreachable { .. } => Some(*result),
        _ => None,
    }) {
        return result;
    }
    if results
        .iter()
        .any(|result| matches!(result, ProviderProbeResult::RateLimited))
    {
        ProviderProbeResult::RateLimited
    } else {
        ProviderProbeResult::Ok
    }
}

#[derive(Debug, Clone, Copy)]
enum ProviderProbeResult {
    Ok,
    Rejected {
        code: RemediationCode,
    },
    NotFunded,
    Unverified,
    /// The key is valid, but the provider serves it only to its own client.
    SubscriptionOnly,
    RateLimited,
    Unreachable {
        timed_out: bool,
    },
}

fn provider_probe_url(base_url: &Url, kind: UpstreamKind) -> Url {
    let probe_path = match kind {
        UpstreamKind::OpenaiApiKey | UpstreamKind::XaiApiKey | UpstreamKind::MuseApiKey => {
            "/v1/models"
        }
        UpstreamKind::GeminiApiKey => "/v1beta/models",
        _ => "/",
    };
    let mut url = cc_lb_upstream::upstream_request_url(base_url, probe_path, None);
    url.set_fragment(None);
    url
}

fn provider_for_kind(kind: UpstreamKind) -> Option<Provider> {
    match kind {
        UpstreamKind::OpenaiApiKey => Some(Provider::Openai),
        UpstreamKind::XaiApiKey => Some(Provider::Xai),
        UpstreamKind::MuseApiKey => Some(Provider::Muse),
        UpstreamKind::GeminiApiKey
        | UpstreamKind::VertexApiKey
        | UpstreamKind::VertexCredential => Some(Provider::Gemini),
        _ => None,
    }
}

pub(crate) fn configured_project_id(
    kind: UpstreamKind,
    project_id: Option<&str>,
) -> Result<Option<String>, UpstreamError> {
    let Some(project_id) = project_id else {
        return Ok(None);
    };
    if !matches!(
        kind,
        UpstreamKind::OpenaiApiKey
            | UpstreamKind::GeminiApiKey
            | UpstreamKind::VertexApiKey
            | UpstreamKind::VertexCredential
    ) {
        return Err(UpstreamError::BadRequest {
            error: "unexpected_project_id",
            detail: "project_id is supported only for OpenAI and Gemini API-key upstreams"
                .to_owned(),
        });
    }
    let project_id = project_id.trim();
    if project_id.is_empty() {
        return Err(UpstreamError::BadRequest {
            error: "missing_project_id",
            detail: "API-key project_id must be non-empty".to_owned(),
        });
    }
    Ok(Some(project_id.to_owned()))
}

pub(crate) fn preserve_provider_metadata(
    access: &mut ApiKeyAccessWrite,
    existing: Option<&UpstreamApiKeyDetailsRecord>,
    replace_project: bool,
) {
    let Some(existing) = existing else {
        return;
    };
    if replace_project {
        access.provider_report_state = None;
        access.provider_report_status_metadata = None;
    } else {
        if existing.project_id.is_some() {
            access.project_id = existing.project_id.clone();
        }
        if existing.project_source.is_some() {
            access.project_source = existing.project_source;
        }
        access.provider_report_state = existing.provider_report_state;
        access.provider_report_status_metadata = existing.provider_report_status_metadata.clone();
    }
}

#[cfg(test)]
mod preserve_provider_metadata_tests {
    use super::*;
    use cc_lb_storage_api::ProviderReportState;

    fn existing_details() -> UpstreamApiKeyDetailsRecord {
        UpstreamApiKeyDetailsRecord {
            upstream_id: uuid::Uuid::nil(),
            verified: true,
            key_class: ApiKeyClass::Unknown,
            key_hint: "sk-test-...".to_owned(),
            api_key_id: None,
            needs_workspace: false,
            capabilities: ApiKeyCapabilities::not_checked(),
            remediation: Vec::new(),
            usage_report_state: None,
            provider: Some(Provider::Openai),
            project_id: Some("project-old".to_owned()),
            project_source: Some(ProviderProjectSource::Configured),
            provider_report_state: Some(ProviderReportState::Reported),
            provider_report_status_metadata: Some("old-report".to_owned()),
            wif_principal: None,
            openai_org_id: None,
            last_error: None,
            checked_at_unix_secs: Some(1),
            last_attempt_at_unix_secs: Some(1),
            access_revision: 1,
            usage_poll_failures: 0,
            usage_next_poll_after_unix_secs: None,
            usage_last_success_at_unix_secs: None,
            usage_last_attempt_at_unix_secs: None,
            usage_poll_claim_token: None,
            usage_poll_claim_lease_until_unix_secs: None,
            created_at_unix_secs: 1,
            updated_at_unix_secs: 1,
        }
    }

    #[test]
    fn project_change_resets_report_metadata_but_same_scope_preserves_it() {
        let key = normalize_api_key("sk-ant-api03-abcdefghijklmnopqrstuvwxyz").unwrap();
        let existing = existing_details();

        let mut changed = provider_outcome_with_hint(
            key_hint(key.as_str()),
            42,
            UpstreamKind::OpenaiApiKey,
            Some("project-new"),
            ProviderProbeResult::Ok,
        )
        .access;
        changed.provider_report_state = Some(ProviderReportState::Estimated);
        changed.provider_report_status_metadata = Some("new-report".to_owned());
        preserve_provider_metadata(&mut changed, Some(&existing), true);
        assert_eq!(changed.provider, Some(Provider::Openai));
        assert_eq!(changed.project_id.as_deref(), Some("project-new"));
        assert_eq!(changed.provider_report_state, None);
        assert_eq!(changed.provider_report_status_metadata, None);

        let mut unchanged = provider_outcome_with_hint(
            key_hint(key.as_str()),
            42,
            UpstreamKind::OpenaiApiKey,
            Some("project-new"),
            ProviderProbeResult::Ok,
        )
        .access;
        preserve_provider_metadata(&mut unchanged, Some(&existing), false);
        assert_eq!(unchanged.project_id.as_deref(), Some("project-old"));
        assert_eq!(
            unchanged.provider_report_state,
            Some(ProviderReportState::Reported)
        );
        assert_eq!(
            unchanged.provider_report_status_metadata.as_deref(),
            Some("old-report")
        );
    }
}

pub(crate) fn operator_message_for_kind(
    kind: UpstreamKind,
    code: Option<RemediationCode>,
    timed_out: bool,
) -> String {
    if matches!(
        kind,
        UpstreamKind::VertexApiKey | UpstreamKind::VertexCredential
    ) {
        return match code {
            Some(RemediationCode::KeyForbidden) => {
                "Vertex access denied; grant Cloud IAM roles/aiplatform.user and configure a quota project"
                    .to_owned()
            }
            Some(RemediationCode::KeyInvalid) => {
                "Vertex credential rejected; verify Cloud IAM roles/aiplatform.user and quota-project permissions"
                    .to_owned()
            }
            _ if timed_out => "Vertex preflight timed out".to_owned(),
            _ => {
                "Vertex credential could not be verified; check Cloud IAM roles/aiplatform.user and quota-project permissions"
                    .to_owned()
            }
        };
    }
    if kind == UpstreamKind::AnthropicApiKey {
        return match code {
            Some(code) => endpoint_operator_message(code, true).to_owned(),
            None if timed_out => operator_message(RemediationCode::ProbeUnreachable).to_owned(),
            None => operator_message(RemediationCode::ProbeUnreachable).to_owned(),
        };
    }
    match code {
        Some(RemediationCode::KeyForbidden) => "provider denied this API key".to_owned(),
        Some(_) => "provider rejected this API key".to_owned(),
        None if timed_out => "API-key probe timed out".to_owned(),
        None => "could not reach the provider API".to_owned(),
    }
}

fn provider_outcome_with_hint(
    hint: Option<String>,
    now_unix_secs: u64,
    kind: UpstreamKind,
    project_id: Option<&str>,
    result: ProviderProbeResult,
) -> PreflightOutcome {
    let (verdict, inference, remediation, last_error, checked, transport) = match result {
        ProviderProbeResult::Ok => (
            PreflightVerdict::Ok,
            WireInference::Ok,
            Vec::new(),
            None,
            true,
            None,
        ),
        ProviderProbeResult::Rejected { code } => (
            PreflightVerdict::Rejected,
            WireInference::Denied,
            vec![code],
            Some(operator_message_for_kind(kind, Some(code), false)),
            true,
            None,
        ),
        ProviderProbeResult::NotFunded => (
            PreflightVerdict::Rejected,
            WireInference::Denied,
            vec![RemediationCode::KeyForbidden],
            Some(match kind {
                UpstreamKind::MuseApiKey => {
                    "Meta reports a billing problem for this key; check billing in the Model API dashboard"
                        .to_owned()
                }
                _ => "API key is not funded on api.x.ai".to_owned(),
            }),
            true,
            None,
        ),
        ProviderProbeResult::Unverified => (
            PreflightVerdict::Ok,
            WireInference::Unverified,
            Vec::new(),
            Some(match kind {
                UpstreamKind::XaiApiKey => {
                    "no compatible text model available to verify inference".to_owned()
                }
                UpstreamKind::OpenaiApiKey => {
                    "authenticated via /v1/models; no compatible chat model verified inference"
                        .to_owned()
                }
                UpstreamKind::GeminiApiKey => {
                    "authenticated via /v1beta/models; no model available to verify inference"
                        .to_owned()
                }
                UpstreamKind::MuseApiKey => {
                    "authenticated via /v1/models; token counting did not confirm a text model"
                        .to_owned()
                }
                _ => operator_message_for_kind(kind, None, false),
            }),
            true,
            None,
        ),
        ProviderProbeResult::SubscriptionOnly => (
            PreflightVerdict::Ok,
            WireInference::SubscriptionOnly,
            Vec::new(),
            None,
            true,
            None,
        ),
        ProviderProbeResult::RateLimited => (
            PreflightVerdict::Ok,
            WireInference::OkLimited,
            Vec::new(),
            None,
            true,
            None,
        ),
        ProviderProbeResult::Unreachable { timed_out } => (
            PreflightVerdict::Unreachable,
            WireInference::Unverified,
            vec![RemediationCode::ProbeUnreachable],
            Some(operator_message_for_kind(kind, None, timed_out)),
            false,
            Some(ProbeTransport { timed_out }),
        ),
    };
    let workspace = ApiKeyWorkspace {
        mode: ApiKeyWorkspaceMode::Required,
        id: None,
        name: None,
    };
    let capabilities = ApiKeyCapabilities {
        inference: match inference {
            WireInference::Ok | WireInference::OkLimited => ApiKeyInference::Ok,
            WireInference::Denied => ApiKeyInference::Denied,
            WireInference::Unverified => ApiKeyInference::Unverified,
            WireInference::SubscriptionOnly => ApiKeyInference::SubscriptionOnly,
        },
        workspace: workspace.clone(),
        workspace_list: ApiKeyOrgCapability::NotApplicable,
        api_key_resolution: ApiKeyResolution::NotApplicable,
        key_type: None,
    };
    let wire = PreflightWireResponse {
        verdict,
        key_hint: hint.clone(),
        classification: PreflightClassification {
            key_class: ApiKeyClass::Unknown,
            needs_workspace: false,
            workspace,
            key_type: None,
        },
        workspaces: PreflightWorkspaces {
            state: ApiKeyOrgCapability::NotApplicable,
            items: Vec::new(),
        },
        capabilities: PreflightCapabilities {
            inference,
            workspace_list: ApiKeyOrgCapability::NotApplicable,
            usage_report: ApiKeyOrgCapability::NotApplicable,
            api_key_resolution: ApiKeyResolution::NotApplicable,
        },
        remediation: remediation
            .iter()
            .copied()
            .map(|code| cc_lb_control::anthropic_api_key::Remediation { code })
            .collect(),
        checked_at: now_unix_secs,
    };
    PreflightOutcome {
        wire,
        access: ApiKeyAccessWrite {
            verified: verdict == PreflightVerdict::Ok
                && !matches!(inference, WireInference::Unverified),
            key_class: ApiKeyClass::Unknown,
            key_hint: hint.unwrap_or_default(),
            api_key_id: None,
            needs_workspace: false,
            capabilities,
            remediation,
            usage_report_state: Some(ApiKeyOrgCapability::NotApplicable),
            provider: provider_for_kind(kind),
            project_id: project_id.map(ToOwned::to_owned),
            project_source: provider_for_kind(kind).map(|_| {
                project_id
                    .map(|_| ProviderProjectSource::Configured)
                    .unwrap_or(ProviderProjectSource::Unverified)
            }),
            provider_report_state: None,
            provider_report_status_metadata: None,
            wif_principal: None,
            last_error,
            checked_at_unix_secs: checked.then_some(now_unix_secs),
            last_attempt_at_unix_secs: now_unix_secs,
        },
        transport,
    }
}

/// Result of checking a key before it is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeyCheck {
    /// Capability snapshot written to the details row.
    pub(crate) access: ApiKeyAccessWrite,
    /// Workspace the spec stores: the selected one, otherwise none.
    pub(crate) workspace_id: Option<String>,
    /// `None` when the probe was skipped.
    pub(crate) verdict: Option<PreflightVerdict>,
}

impl KeyCheck {
    /// `supplied` is the workspace the operator chose (or the stored one for a
    /// host-only re-probe). A key the probe could not classify (`unknown`,
    /// e.g. on a custom host that sends no workspace header) keeps it: only
    /// a positively workspace-bound key rejects an explicit workspace.
    pub(crate) fn from_outcome(mut outcome: PreflightOutcome, supplied: Option<&str>) -> Self {
        if outcome.access.key_class == ApiKeyClass::Unknown
            && let Some(id) = supplied
        {
            outcome.access.capabilities.workspace = ApiKeyWorkspace {
                mode: ApiKeyWorkspaceMode::Selected,
                id: Some(id.to_owned()),
                name: None,
            };
        }
        let workspace = &outcome.access.capabilities.workspace;
        let workspace_id = (workspace.mode == ApiKeyWorkspaceMode::Selected)
            .then(|| workspace.id.clone())
            .flatten();
        Self {
            access: outcome.access,
            workspace_id,
            verdict: Some(outcome.wire.verdict),
        }
    }

    /// Snapshot stored by `skip_preflight`: nothing is known about the key,
    /// so it reads as "not checked" until a Re-check.
    pub(crate) fn unverified(
        key: Option<&NormalizedApiKey>,
        workspace_id: Option<&str>,
        kind: UpstreamKind,
        project_id: Option<&str>,
        now_unix_secs: u64,
    ) -> Self {
        let mut capabilities = ApiKeyCapabilities::not_checked();
        if let Some(id) = workspace_id {
            capabilities.workspace = ApiKeyWorkspace {
                mode: ApiKeyWorkspaceMode::Selected,
                id: Some(id.to_owned()),
                name: None,
            };
        }
        Self {
            access: ApiKeyAccessWrite {
                verified: false,
                key_class: ApiKeyClass::Unknown,
                key_hint: key
                    .and_then(|key| key_hint(key.as_str()))
                    .unwrap_or_default(),
                api_key_id: None,
                needs_workspace: false,
                capabilities,
                remediation: vec![RemediationCode::UsageNeverChecked],
                usage_report_state: None,
                provider: provider_for_kind(kind),
                project_id: project_id.map(ToOwned::to_owned),
                project_source: provider_for_kind(kind).map(|_| {
                    project_id
                        .map(|_| ProviderProjectSource::Configured)
                        .unwrap_or(ProviderProjectSource::Unverified)
                }),
                provider_report_state: None,
                provider_report_status_metadata: None,
                wif_principal: None,
                last_error: None,
                checked_at_unix_secs: None,
                last_attempt_at_unix_secs: now_unix_secs,
            },
            workspace_id: workspace_id.map(ToOwned::to_owned),
            verdict: None,
        }
    }

    pub(crate) fn key_hint(&self) -> Option<String> {
        Some(self.access.key_hint.clone()).filter(|hint| !hint.is_empty())
    }

    pub(crate) fn verdict_label(&self) -> Option<String> {
        self.verdict
            .map(|verdict| verdict_label(verdict).to_owned())
    }

    pub(crate) fn remediation_labels(&self) -> Vec<&'static str> {
        self.access
            .remediation
            .iter()
            .map(|code| code.as_str())
            .collect()
    }

    /// `checked_at` of a successful organization or provider-native check;
    /// such a check enqueues an immediate usage poll.
    pub(crate) fn usage_reported_at(&self) -> Option<u64> {
        let successful = self.access.provider == Some(Provider::Openai)
            && self.verdict == Some(PreflightVerdict::Ok)
            || self.access.usage_report_state == Some(ApiKeyOrgCapability::Ok);
        successful
            .then_some(self.access.checked_at_unix_secs)
            .flatten()
    }
}

/// Workspace, access and optional credential changes prepared for storage.
#[derive(Default)]
pub(crate) struct PreparedApiKeyUpdate {
    /// The replacement key, when `api_key_value` was sent.
    pub(crate) new_key: Option<NormalizedApiKey>,
    /// `Some` when the spec's workspace changes.
    pub(crate) workspace_id: Option<Option<String>>,
    /// `Some` when the key was (re-)checked or stored unverified.
    pub(crate) check: Option<KeyCheck>,
    /// Key, workspace, project, or host changed: the usage-poll state restarts.
    pub(crate) reset_poll_state: bool,
    /// `new_key` is the stored Muse key again, so the account cannot differ.
    pub(crate) same_account: bool,
}

/// What a PUT asks of an API-key upstream's key, workspace, and host.
pub(crate) struct ApiKeyUpdateRequest<'a> {
    pub(crate) api_key_value: Option<&'a str>,
    pub(crate) workspace_id: Option<&'a str>,
    pub(crate) clear_workspace_id: bool,
    pub(crate) project_id: Option<&'a str>,
    pub(crate) existing_details: Option<&'a UpstreamApiKeyDetailsRecord>,
    /// The spec's `base_url` after the PUT.
    pub(crate) base_url: Option<&'a Url>,
    pub(crate) skip_preflight: bool,
}

/// Validates a PUT on an API-key upstream and re-probes when the key, the
/// workspace, project, or host changes.
///
/// A new key, workspace, or project must pass the check (failures persist
/// nothing). A `base_url`-only change re-probes the stored key at the new host
/// and stores whatever it finds; it never fails the PUT.
pub(crate) async fn prepare_api_key_update(
    state: &AdminState,
    current: &UpstreamRecord,
    request: ApiKeyUpdateRequest<'_>,
) -> Result<PreparedApiKeyUpdate, UpstreamError> {
    let new_key = request
        .api_key_value
        .map(|raw| normalize_key_input(Some(raw)))
        .transpose()?;
    let configured_project = configured_project_id(current.kind, request.project_id)?;
    let existing_project_id = request
        .existing_details
        .and_then(|details| details.project_id.as_deref())
        .map(str::trim)
        .filter(|id| !id.is_empty());
    if let Some(id) = request.workspace_id {
        validate_workspace_input(id)?;
    }
    if let Some(key) = new_key.as_ref() {
        gate_key(key)?;
    }
    let target_workspace = if request.clear_workspace_id {
        None
    } else {
        request
            .workspace_id
            .map(ToOwned::to_owned)
            .or_else(|| current.workspace_id.clone())
    };
    let workspace_changed = target_workspace != current.workspace_id;
    let host_changed = request.base_url != current.base_url.as_ref();
    let project_changed =
        request.project_id.is_some() && configured_project.as_deref() != existing_project_id;
    if new_key.is_none() && !workspace_changed && !host_changed && !project_changed {
        return Ok(PreparedApiKeyUpdate::default());
    }

    let now = now_unix_secs(state);
    if new_key.is_none() && current.api_key_ciphertext.is_none() {
        return Ok(PreparedApiKeyUpdate {
            workspace_id: workspace_changed.then(|| target_workspace.clone()),
            check: project_changed.then(|| {
                KeyCheck::unverified(
                    None,
                    target_workspace.as_deref(),
                    current.kind,
                    configured_project.as_deref(),
                    now,
                )
            }),
            ..PreparedApiKeyUpdate::default()
        });
    }
    let stored_key;
    let key = match new_key.as_ref() {
        Some(key) => key,
        None => {
            stored_key = stored_api_key(state, current)?;
            &stored_key
        }
    };
    let base_url = effective_base_url(request.base_url, current.kind)?;
    let project_for_check = configured_project.as_deref().or_else(|| {
        request
            .existing_details
            .filter(|details| details.project_source == Some(ProviderProjectSource::Configured))
            .and_then(|details| details.project_id.as_deref())
    });
    let mut check = if request.skip_preflight {
        KeyCheck::unverified(
            Some(key),
            target_workspace.as_deref(),
            current.kind,
            project_for_check,
            now,
        )
    } else if new_key.is_some() || workspace_changed || project_changed {
        probe_strict(
            state,
            key,
            &base_url,
            StrictProbeContext {
                workspace_id: target_workspace.as_deref(),
                explicit_workspace: request.workspace_id.is_some(),
                kind: current.kind,
                project_id: project_for_check,
                now_unix_secs: now,
            },
        )
        .await?
    } else {
        // Host-only change: probe the stored key exactly as the signer will
        // send it and keep the workspace (D-Z8).
        let outcome = if is_provider_native_kind(current.kind) {
            provider_native_preflight(state, key, &base_url, current.kind, project_for_check, now)
                .await
        } else {
            run_preflight(
                &state.anthropic_org_api,
                PreflightInput {
                    key,
                    base_url: &base_url,
                    workspace_id: None,
                    mode: PreflightMode::StoredKey {
                        stored_workspace_id: current.workspace_id.as_deref(),
                    },
                    now_unix_secs: now,
                },
            )
            .await
        };
        let mut check = KeyCheck::from_outcome(outcome, current.workspace_id.as_deref());
        check.workspace_id = current.workspace_id.clone();
        check
    };
    if is_provider_native_kind(current.kind) {
        preserve_provider_metadata(
            &mut check.access,
            request.existing_details,
            request.project_id.is_some(),
        );
    }
    let workspace_id =
        (check.workspace_id != current.workspace_id).then(|| check.workspace_id.clone());
    let same_account = current.kind == UpstreamKind::MuseApiKey
        && new_key.as_ref().is_some_and(|key| {
            stored_api_key(state, current).is_ok_and(|stored| stored.as_str() == key.as_str())
        });
    Ok(PreparedApiKeyUpdate {
        new_key,
        workspace_id,
        check: Some(check),
        reset_poll_state: true,
        same_account,
    })
}

/// Runs P0-P4 for a candidate and accepts only `ok`. `explicit_workspace`
/// marks a workspace the operator sent, which a bound key refuses (D-Z4).
pub(crate) fn is_provider_native_kind(kind: UpstreamKind) -> bool {
    matches!(
        kind,
        UpstreamKind::OpenaiApiKey
            | UpstreamKind::GeminiApiKey
            | UpstreamKind::XaiApiKey
            | UpstreamKind::MuseApiKey
    )
}
struct StrictProbeContext<'a> {
    workspace_id: Option<&'a str>,
    explicit_workspace: bool,
    kind: UpstreamKind,
    project_id: Option<&'a str>,
    now_unix_secs: u64,
}

async fn probe_strict(
    state: &AdminState,
    key: &NormalizedApiKey,
    base_url: &Url,
    context: StrictProbeContext<'_>,
) -> Result<KeyCheck, UpstreamError> {
    let outcome = if is_provider_native_kind(context.kind) {
        provider_native_preflight(
            state,
            key,
            base_url,
            context.kind,
            context.project_id,
            context.now_unix_secs,
        )
        .await
    } else {
        run_preflight(
            &state.anthropic_org_api,
            PreflightInput {
                key,
                base_url,
                workspace_id: context.workspace_id,
                mode: PreflightMode::Candidate,
                now_unix_secs: context.now_unix_secs,
            },
        )
        .await
    };
    match outcome.wire.verdict {
        PreflightVerdict::Ok => {
            if context.explicit_workspace && outcome.access.key_class == ApiKeyClass::WorkspaceBound
            {
                return Err(UpstreamError::InvalidInput {
                    field: "workspace_id".to_owned(),
                    reason: "this key sets its own workspace; remove workspace_id".to_owned(),
                });
            }
            Ok(KeyCheck::from_outcome(outcome, context.workspace_id))
        }
        PreflightVerdict::NeedsWorkspace | PreflightVerdict::Rejected => {
            let code = outcome
                .wire
                .remediation
                .first()
                .map(|remediation| remediation.code)
                .unwrap_or(RemediationCode::KeyInvalid);
            let on_anthropic = state.anthropic_org_api.applies_to(base_url);
            Err(UpstreamError::Remediation {
                status: http_status(code).unwrap_or(StatusCode::BAD_REQUEST),
                code,
                message: outcome
                    .access
                    .last_error
                    .unwrap_or_else(|| endpoint_operator_message(code, on_anthropic).to_owned()),
            })
        }
        PreflightVerdict::Unreachable => Err(remediation_error(
            RemediationCode::ProbeUnreachable,
            outcome
                .transport
                .is_some_and(|transport| transport.timed_out),
        )),
    }
}

/// Nested remediation failure for `code`; an unreachable probe that timed out
/// answers 504, other unreachable probes 502.
pub(crate) fn remediation_error(code: RemediationCode, timed_out: bool) -> UpstreamError {
    let status = if code == RemediationCode::ProbeUnreachable && timed_out {
        StatusCode::GATEWAY_TIMEOUT
    } else {
        http_status(code).unwrap_or(StatusCode::BAD_REQUEST)
    };
    UpstreamError::Remediation {
        status,
        code,
        message: operator_message(code).to_owned(),
    }
}

/// D-INP01/02: trim, then refuse an empty, non-printable, or oversized key.
pub(crate) fn normalize_key_input(raw: Option<&str>) -> Result<NormalizedApiKey, UpstreamError> {
    normalize_api_key(raw.unwrap_or_default()).map_err(|error| match error {
        KeyInputError::Missing => UpstreamError::BadRequest {
            error: "missing_api_key",
            detail: "api-key upstreams require api_key_value".to_owned(),
        },
        KeyInputError::InvalidCharacters => UpstreamError::InvalidInput {
            field: "api_key_value".to_owned(),
            reason: "API keys contain no spaces or line breaks".to_owned(),
        },
        KeyInputError::TooLong => UpstreamError::InvalidInput {
            field: "api_key_value".to_owned(),
            reason: "API keys are at most 512 bytes".to_owned(),
        },
    })
}

/// P0: admin, enterprise, and OAuth tokens are refused on every host.
pub(crate) fn gate_key(key: &NormalizedApiKey) -> Result<(), UpstreamError> {
    match prefix_gate(key) {
        Some((_, code)) => Err(remediation_error(code, false)),
        None => Ok(()),
    }
}

/// D-SSRF03: every written `base_url` is http(s) without userinfo.
pub(crate) fn validate_base_url_input(base_url: &Url) -> Result<(), UpstreamError> {
    validate_base_url(base_url).map_err(|reason| UpstreamError::InvalidInput {
        field: "base_url".to_owned(),
        reason: reason.to_owned(),
    })
}

/// A malformed workspace id is refused locally and never sent.
pub(crate) fn validate_workspace_input(workspace_id: &str) -> Result<(), UpstreamError> {
    if validate_workspace_id(workspace_id) {
        Ok(())
    } else {
        Err(remediation_error(
            RemediationCode::WorkspaceIdMalformed,
            false,
        ))
    }
}

fn now_unix_secs(state: &AdminState) -> u64 {
    cc_lb_clock::unix_secs(state.clock.now())
}

pub(crate) const fn verdict_label(verdict: PreflightVerdict) -> &'static str {
    match verdict {
        PreflightVerdict::Ok => "ok",
        PreflightVerdict::NeedsWorkspace => "needs_workspace",
        PreflightVerdict::Rejected => "rejected",
        PreflightVerdict::Unreachable => "unreachable",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn wif_exchange_repair_resumes_billing_checks_even_when_inference_is_denied() {
        use cc_lb_storage_api::{
            ApiKeyStop, ApiKeyStopReason, MetaStore, UpstreamHealthStateStore,
            UpstreamStatusUpdate, UpstreamStore, UpstreamWifCreate, WIF_RECONFIGURATION_REQUIRED,
        };
        use uuid::Uuid;

        for status in [StatusCode::BAD_REQUEST, StatusCode::TOO_MANY_REQUESTS] {
            let clock = std::sync::Arc::new(cc_lb_clock::TestClock::new_at_secs(1_800_000_000));
            let db = cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock)
                .await
                .unwrap();
            db.initialize().await.unwrap();
            let id = Uuid::new_v4();
            let kind = UpstreamKind::AnthropicApiKey;
            let record = db
                .create_wif(UpstreamWifCreate {
                    id,
                    name: id.to_string(),
                    kind,
                    base_url: None,
                    warmup_enabled: false,
                    warmup_dialect_plugin: None,
                    workspace_id: None,
                    vertex: None,
                    vertex_quota_project_id: None,
                    wif_config: WifConfig::for_identity(
                        "qa",
                        cc_lb_domain::WifExchangeConfig::AnthropicRfc7523 {
                            federation_rule_id: "fdrl_test".into(),
                            organization_id: "org_test".into(),
                            service_account_id: "svac_test".into(),
                            workspace_id: None,
                            expected_audience: "https://api.anthropic.com".into(),
                        },
                    ),
                })
                .await
                .unwrap();
            let generation = Uuid::new_v4();
            assert!(
                db.record_api_key_stop(&ApiKeyStop {
                    upstream_id: id,
                    revision: record.revision,
                    billing_identity_revision: record.billing_identity_revision,
                    reason: ApiKeyStopReason::Billing,
                    billing_kind: None,
                    model: "claude-test".into(),
                    generation,
                    failures: 0,
                })
                .await
                .unwrap()
            );
            db.set_status(
                id,
                UpstreamStatusUpdate {
                    expected_spec_revision: Some(record.revision),
                    last_apply_error: Some(Some(WIF_RECONFIGURATION_REQUIRED.into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            let blocked = UpstreamStore::get_by_id(&db, id).await.unwrap().unwrap();
            let mut check = WifPreflight {
                exchanged: false,
                provider: provider_outcome_with_hint(
                    None,
                    1_800_000_000,
                    kind,
                    None,
                    provider_status_result(status).unwrap(),
                ),
            };
            check.resume_after_recheck(&db, &blocked).await.unwrap();
            assert!(
                db.claim_api_key_probe(Uuid::new_v4())
                    .await
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                UpstreamStore::get_by_id(&db, id)
                    .await
                    .unwrap()
                    .unwrap()
                    .last_apply_error
                    .as_deref(),
                Some(WIF_RECONFIGURATION_REQUIRED)
            );
            check.exchanged = true;
            check.resume_after_recheck(&db, &blocked).await.unwrap();
            let restored = UpstreamStore::get_by_id(&db, id).await.unwrap().unwrap();
            assert!(restored.last_apply_error.is_none(), "{status}");
            let due = db
                .claim_api_key_probe(Uuid::new_v4())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(due.generation, generation);
            assert_eq!(due.revision, restored.revision);

            // A background mint can still be in flight when the operator
            // verifies an apparently healthy credential a second time.
            let verified = check.resume_after_recheck(&db, &restored).await.unwrap();
            assert_eq!(verified, restored.revision + 1);
            assert!(matches!(
                db.set_status(
                    id,
                    UpstreamStatusUpdate {
                        last_apply_error: Some(Some(WIF_RECONFIGURATION_REQUIRED.into())),
                        expected_spec_revision: Some(restored.revision),
                        ..Default::default()
                    }
                )
                .await,
                Err(cc_lb_storage_api::StorageError::Conflict { .. })
            ));
            let current = UpstreamStore::get_by_id(&db, id).await.unwrap().unwrap();
            assert!(current.last_apply_error.is_none());
            assert_eq!(current.owner_epoch, restored.owner_epoch);
            assert_eq!(
                current.billing_identity_revision,
                restored.billing_identity_revision
            );
            assert!(current.wif_auth_revision > restored.wif_auth_revision);

            let response = stored_wif_wire_response(
                check.provider.wire,
                check.provider.access.last_error.as_deref(),
                check.exchanged,
            );
            let body = axum::body::to_bytes(response.into_body(), 8192)
                .await
                .unwrap();
            let wire: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(wire["wif_exchange_verified"], true);
            let (verdict, inference) = if status == StatusCode::TOO_MANY_REQUESTS {
                ("ok", "ok_limited")
            } else {
                ("rejected", "denied")
            };
            assert_eq!(wire["verdict"], verdict);
            assert_eq!(wire["capabilities"]["inference"], inference);
        }
    }

    struct FixtureTokenTransport;

    #[async_trait::async_trait]
    impl TokenTransport for FixtureTokenTransport {
        async fn post(
            &self,
            _endpoint: TokenEndpoint,
            _request: TokenRequest,
        ) -> Result<TokenResponse, cc_lb_vertex_auth::TransportError> {
            Ok(TokenResponse {
                status: 200,
                headers: Vec::new(),
                body:
                    br#"{"access_token":"fixture-bearer","token_type":"Bearer","expires_in":3600}"#
                        .to_vec(),
            })
        }
    }

    #[tokio::test]
    async fn vertex_service_account_probe_has_no_principal_hint() {
        use wiremock::matchers::{header, method};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let provider = MockServer::start().await;
        Mock::given(method("POST"))
            .and(header("authorization", "Bearer fixture-bearer"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"totalTokens": 1})))
            .expect(1)
            .mount(&provider)
            .await;
        let state = crate::routes::tests::test_state_without_storage();
        let kind = UpstreamKind::VertexCredential;
        let body = PreflightRequest {
            api_key_value: None,
            credential_mode: None,
            wif_config: None,
            kind: Some(kind),
            project_id: Some("fixture-project".to_owned()),
            location: Some("global".to_owned()),
            express: None,
            google_credential: Some(json!({
                "type": "service_account",
                "client_email": "fixture-principal@fixture-project.iam.gserviceaccount.com",
                "private_key": include_str!("../../../../cc-lb-server/tests/fixtures/tls/key-a.pem"),
            }).to_string()),
            api_version: None,
            workspace_id: None,
            base_url: Some(provider.uri()),
        };
        let outcome = vertex_preflight_with_transport(&state, &body, kind, || {
            std::sync::Arc::new(FixtureTokenTransport)
        })
        .await
        .unwrap();

        assert_eq!(outcome.wire.verdict, PreflightVerdict::Ok);
        assert_eq!(outcome.wire.key_hint, None);
        assert!(outcome.access.key_hint.is_empty());
    }

    fn input_error(raw: &str) -> Option<String> {
        normalize_key_input(Some(raw))
            .err()
            .map(|error| error.error_code().to_owned())
    }
    #[test]
    fn qa_sec_preflight_request_debug_redacts_all_secret_fields() {
        let request = PreflightRequest {
            api_key_value: Some("api-key-secret".to_owned()),
            credential_mode: None,
            wif_config: None,
            workspace_id: None,
            base_url: None,
            kind: Some(UpstreamKind::VertexCredential),
            project_id: None,
            location: None,
            express: None,
            google_credential: Some("private-key-json".to_owned()),
            api_version: None,
        };
        let debug = format!("{request:?}");
        assert!(!debug.contains("api-key-secret"));
        assert!(!debug.contains("private-key-json"));
        assert!(debug.contains("[REDACTED]"));
    }

    /// GATE-08 (T0): the outer trim is accepted; any other control or
    /// non-ASCII character is refused with `invalid_input`.
    #[test]
    fn gate_08_whitespace_and_control_characters() {
        assert_eq!(
            normalize_key_input(Some(" sk-ant-api03-abc\n"))
                .map(|key| key.as_str().to_owned())
                .ok(),
            Some("sk-ant-api03-abc".to_owned())
        );
        for raw in [
            "sk-ant-api03 abc",
            "sk-ant-api03-a\r\nb",
            "sk-ant-api03-a\0b",
            "sk-ant-api03-äbc",
            "sk-ant-api03-a\u{200b}b",
            "Bearer sk-ant-oat01-x",
        ] {
            assert_eq!(
                input_error(raw).as_deref(),
                Some("invalid_input"),
                "{raw:?}"
            );
        }
    }

    /// GATE-09 (T0): empty is `missing_api_key`, over 512 bytes is
    /// `invalid_input`.
    #[test]
    fn gate_09_key_size() {
        assert_eq!(input_error("").as_deref(), Some("missing_api_key"));
        assert_eq!(input_error("   ").as_deref(), Some("missing_api_key"));
        assert!(normalize_key_input(Some("x")).is_ok());
        assert!(normalize_key_input(Some(&"x".repeat(512))).is_ok());
        assert_eq!(
            input_error(&"x".repeat(513)).as_deref(),
            Some("invalid_input")
        );
        assert_eq!(
            normalize_key_input(None)
                .err()
                .map(|error| error.error_code()),
            Some("missing_api_key")
        );
    }

    #[test]
    fn unreachable_status_depends_on_timeout() {
        let status =
            |timed_out| remediation_error(RemediationCode::ProbeUnreachable, timed_out).status();
        assert_eq!(status(false), StatusCode::BAD_GATEWAY);
        assert_eq!(status(true), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(
            remediation_error(RemediationCode::WorkspaceRequired, false).status(),
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn unverified_check_reads_not_checked() {
        let key = normalize_api_key("sk-ant-api03-abcdefghijklmnopqrstuvwxyz");
        assert!(key.is_ok());
        let Ok(key) = key else { return };
        let check = KeyCheck::unverified(
            Some(&key),
            Some("wrkspc_P"),
            UpstreamKind::AnthropicApiKey,
            None,
            42,
        );
        assert!(!check.access.verified);
        assert_eq!(check.access.checked_at_unix_secs, None);
        assert_eq!(check.access.key_hint, "sk-ant-api03-...wxyz");
        assert_eq!(check.workspace_id.as_deref(), Some("wrkspc_P"));
        assert_eq!(check.verdict, None);
        assert_eq!(check.usage_reported_at(), None);
        assert_eq!(check.remediation_labels(), vec!["usage_never_checked"]);
    }

    #[test]
    fn provider_probe_url_replaces_base_path_like_upstream_request_url() {
        let base = Url::parse("https://proxy.example/prefix/v1?ignored=1#frag").unwrap();
        assert_eq!(
            provider_probe_url(&base, UpstreamKind::OpenaiApiKey).as_str(),
            "https://proxy.example/v1/models"
        );
        assert_eq!(
            provider_probe_url(&base, UpstreamKind::GeminiApiKey).as_str(),
            "https://proxy.example/v1beta/models"
        );
    }
    #[test]
    fn provider_model_candidates_prioritize_generation_models() {
        let openai_body = br#"{"data":[{"id":"text-embedding-3-small"},{"id":"gpt-4o"},{"id":"omni-moderation-latest"}]}"#;
        assert_eq!(
            provider_model_candidates(UpstreamKind::OpenaiApiKey, openai_body),
            ProviderModelDiscovery::Candidates(vec!["gpt-4o".to_owned()])
        );
        let gemini_body = br#"{"models":[{"name":"models/text-embedding-004"},{"name":"models/gemini-2.5-flash"},{"name":"models/gemini-embedding-001"}]}"#;
        assert_eq!(
            provider_model_candidates(UpstreamKind::GeminiApiKey, gemini_body),
            ProviderModelDiscovery::Candidates(vec![
                "models/gemini-2.5-flash".to_owned(),
                "models/text-embedding-004".to_owned(),
                "models/gemini-embedding-001".to_owned(),
            ])
        );
    }
    #[test]
    fn provider_native_preflight_runs_openai_minimal_inference() {
        let base = Url::parse("https://proxy.example/prefix").unwrap();
        let url = provider_inference_url(&base, UpstreamKind::OpenaiApiKey, "gpt-test", None);
        assert_eq!(url.as_str(), "https://proxy.example/v1/chat/completions");
        let payload = provider_inference_payload(UpstreamKind::OpenaiApiKey, "gpt-test", None);
        assert_eq!(payload["model"], "gpt-test");
        assert_eq!(payload["messages"][0]["role"], "user");
        assert_eq!(payload["messages"][0]["content"], "ping");
        assert_eq!(payload["max_completion_tokens"], 16);
        assert!(payload.get("max_tokens").is_none());
        assert_eq!(payload["stream"], false);
    }

    #[test]
    fn openai_model_candidates_exclude_non_chat_and_prioritize_lightweight_chat() {
        let body = br#"{"data":[
            {"id":"babbage-002"},
            {"id":"davinci-002"},
            {"id":"gpt-3.5-turbo-instruct"},
            {"id":"gpt-4o-realtime-preview"},
            {"id":"gpt-4o-audio-preview"},
            {"id":"gpt-4o-mini-tts"},
            {"id":"gpt-5-codex"},
            {"id":"o3-pro"},
            {"id":"sora-2"},
            {"id":"gpt-4o"},
            {"id":"gpt-4.1-mini"},
            {"id":"gpt-4o-mini"}
        ]}"#;
        assert_eq!(
            provider_model_candidates(UpstreamKind::OpenaiApiKey, body),
            ProviderModelDiscovery::Candidates(vec![
                "gpt-4.1-mini".to_owned(),
                "gpt-4o-mini".to_owned(),
                "gpt-4o".to_owned(),
            ])
        );

        let incompatible_only = br#"{"data":[
            {"id":"babbage-002"},
            {"id":"gpt-4o-mini-tts"},
            {"id":"gpt-5-codex"},
            {"id":"text-embedding-3-small"}
        ]}"#;
        assert_eq!(
            provider_model_candidates(UpstreamKind::OpenaiApiKey, incompatible_only),
            ProviderModelDiscovery::NoUsableModel
        );
    }

    #[test]
    fn openai_inference_probe_status_classifies_model_mismatch_vs_auth_failure() {
        assert!(matches!(
            openai_inference_probe_status(StatusCode::BAD_REQUEST),
            Some(ProviderProbeResult::Unverified)
        ));
        assert!(matches!(
            openai_inference_probe_status(StatusCode::NOT_FOUND),
            Some(ProviderProbeResult::Unverified)
        ));
        assert!(matches!(
            openai_inference_probe_status(StatusCode::UNAUTHORIZED),
            Some(ProviderProbeResult::Rejected {
                code: RemediationCode::KeyInvalid
            })
        ));
        assert!(matches!(
            openai_inference_probe_status(StatusCode::FORBIDDEN),
            Some(ProviderProbeResult::Rejected {
                code: RemediationCode::KeyForbidden
            })
        ));
        assert!(matches!(
            openai_inference_probe_status(StatusCode::TOO_MANY_REQUESTS),
            Some(ProviderProbeResult::RateLimited)
        ));
        assert!(openai_inference_probe_status(StatusCode::OK).is_none());
    }

    #[test]
    fn provider_native_preflight_runs_gemini_generate_and_count_tokens() {
        let base = Url::parse("https://proxy.example/prefix").unwrap();
        assert_eq!(
            provider_inference_url(
                &base,
                UpstreamKind::GeminiApiKey,
                "models/gemini-test",
                Some("generateContent")
            )
            .as_str(),
            "https://proxy.example/v1beta/models/gemini-test:generateContent"
        );
        assert_eq!(
            provider_inference_url(
                &base,
                UpstreamKind::GeminiApiKey,
                "models/gemini-test",
                Some("countTokens")
            )
            .as_str(),
            "https://proxy.example/v1beta/models/gemini-test:countTokens"
        );
        let generate = provider_inference_payload(
            UpstreamKind::GeminiApiKey,
            "gemini-test",
            Some("generateContent"),
        );
        assert_eq!(generate["contents"][0]["parts"][0]["text"], "ping");
        assert_eq!(generate["generationConfig"]["maxOutputTokens"], 1);
        let count = provider_inference_payload(
            UpstreamKind::GeminiApiKey,
            "gemini-test",
            Some("countTokens"),
        );
        assert_eq!(count["contents"][0]["parts"][0]["text"], "ping");
        assert!(count.get("generationConfig").is_none());
    }

    #[test]
    fn provider_native_preflight_preserves_model_list_failure_classification() {
        assert!(matches!(
            provider_status_result(StatusCode::UNAUTHORIZED),
            Some(ProviderProbeResult::Rejected {
                code: RemediationCode::KeyInvalid
            })
        ));
        assert!(matches!(
            provider_status_result(StatusCode::FORBIDDEN),
            Some(ProviderProbeResult::Rejected {
                code: RemediationCode::KeyForbidden
            })
        ));
        assert!(matches!(
            provider_status_result(StatusCode::TOO_MANY_REQUESTS),
            Some(ProviderProbeResult::RateLimited)
        ));
    }
    #[test]
    fn provider_project_provenance_is_explicit() {
        let key = normalize_api_key("sk-ant-api03-abcdefghijklmnopqrstuvwxyz").unwrap();
        let configured = provider_outcome_with_hint(
            key_hint(key.as_str()),
            42,
            UpstreamKind::OpenaiApiKey,
            Some("project-production"),
            ProviderProbeResult::Ok,
        );
        assert_eq!(configured.access.provider, Some(Provider::Openai));
        assert_eq!(
            configured.access.project_id.as_deref(),
            Some("project-production")
        );
        assert_eq!(
            configured.access.project_source,
            Some(ProviderProjectSource::Configured)
        );

        let unverified = provider_outcome_with_hint(
            key_hint(key.as_str()),
            42,
            UpstreamKind::GeminiApiKey,
            None,
            ProviderProbeResult::Ok,
        );
        assert_eq!(unverified.access.provider, Some(Provider::Gemini));
        assert_eq!(unverified.access.project_id, None);
        assert_eq!(
            unverified.access.project_source,
            Some(ProviderProjectSource::Unverified)
        );
    }

    #[test]
    fn provider_project_id_rejects_empty_values() {
        for value in ["", "   "] {
            assert!(configured_project_id(UpstreamKind::OpenaiApiKey, Some(value)).is_err());
            assert!(configured_project_id(UpstreamKind::GeminiApiKey, Some(value)).is_err());
        }
    }

    #[test]
    fn xai_preflight_filters_video_rejects_project_id_and_checks_explicit_invalid_key() {
        let project_err = configured_project_id(UpstreamKind::XaiApiKey, Some("proj_1"))
            .expect_err("xAI must reject project_id");
        assert!(matches!(
            project_err,
            UpstreamError::BadRequest {
                error: "unexpected_project_id",
                ..
            }
        ));
        assert!(is_non_generating_model("grok-imagine-video"));
        let models_body = br#"{"data":[{"id":"grok-4.7"},{"id":"grok-imagine-video"}]}"#;
        assert_eq!(
            provider_model_candidates(UpstreamKind::XaiApiKey, models_body),
            ProviderModelDiscovery::Candidates(vec!["grok-4.7".to_owned()])
        );
        let media_only_models =
            br#"{"data":[{"id":"grok-imagine-image"},{"id":"grok-imagine-video"}]}"#;
        assert_eq!(
            provider_model_candidates(UpstreamKind::XaiApiKey, media_only_models),
            ProviderModelDiscovery::NoUsableModel,
            "image/video-only xAI model catalog must return NoUsableModel without /v1/responses probes"
        );
        let empty_models = br#"{"data":[]}"#;
        assert_eq!(
            provider_model_candidates(UpstreamKind::XaiApiKey, empty_models),
            ProviderModelDiscovery::NoUsableModel,
        );
        for invalid in [
            b"<html><body>200 OK fallback</body></html>".as_slice(),
            b"{not-json".as_slice(),
            br#"{"status":"ok"}"#.as_slice(),
            br#"{"data":"not-an-array"}"#.as_slice(),
            br#"{"data":[{"unexpected":true}]}"#.as_slice(),
        ] {
            assert_eq!(
                provider_model_candidates(UpstreamKind::XaiApiKey, invalid),
                ProviderModelDiscovery::InvalidPayload,
                "invalid discovery payload must be rejected rather than treated as NoUsableModel: {}",
                String::from_utf8_lossy(invalid)
            );
        }
        assert!(is_explicit_xai_invalid_key(
            StatusCode::BAD_REQUEST,
            br#"{"code":"invalid-argument","error":"Incorrect API key provided: xai-123"}"#
        ));
        assert!(!is_explicit_xai_invalid_key(
            StatusCode::BAD_REQUEST,
            br#"{"code":"invalid-argument","error":"Model not found"}"#
        ));
    }

    #[tokio::test]
    async fn empty_model_list_leaves_the_key_unverified() {
        for (kind, catalog) in [
            (UpstreamKind::OpenaiApiKey, r#"{"data":[]}"#),
            (UpstreamKind::GeminiApiKey, r#"{"models":[]}"#),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base_url =
                Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
            let app = axum::Router::new().fallback(move || async move { catalog });
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let state = crate::routes::tests::test_state_without_storage();
            let probe = async || {
                provider_native_preflight_inner(
                    &state, None, "test-key", false, None, &base_url, kind, None, 42,
                )
                .await
            };

            let outcome = probe().await;
            assert_eq!(outcome.wire.verdict, PreflightVerdict::Ok, "{kind:?}");
            assert_eq!(
                outcome.wire.capabilities.inference,
                WireInference::Unverified,
                "{kind:?}"
            );
            assert!(outcome.wire.remediation.is_empty(), "{kind:?}");
            assert!(!outcome.access.verified, "{kind:?}");
            assert!(
                outcome
                    .access
                    .last_error
                    .as_deref()
                    .is_some_and(|error| error.starts_with("authenticated via")),
                "{kind:?}: {:?}",
                outcome.access.last_error
            );

            // Nothing listens on the port once the server is gone.
            server.abort();
            assert!(server.await.unwrap_err().is_cancelled());
            let outcome = probe().await;
            assert_eq!(
                outcome.wire.verdict,
                PreflightVerdict::Unreachable,
                "{kind:?}"
            );
            assert_eq!(
                outcome.access.remediation,
                [RemediationCode::ProbeUnreachable],
                "{kind:?}"
            );
        }
    }

    #[tokio::test]
    async fn gemini_preflight_probes_only_valid_model_names() {
        use std::sync::{Arc, Mutex};

        for (catalog, expected, inference) in [
            (
                r#"{"models":[{"name":"models/a/../b"},{"name":"models/..\\files"},{"name":"models/%2e%2e"},{"name":"models/gemini-2.5-flash"}]}"#,
                vec![
                    "/v1beta/models",
                    "/v1beta/models/gemini-2.5-flash:generateContent",
                    "/v1beta/models/gemini-2.5-flash:countTokens",
                ],
                WireInference::Ok,
            ),
            (
                r#"{"models":[{"name":"models/team/model:tag"}]}"#,
                vec![
                    "/v1beta/models",
                    "/v1beta/models/team/model:tag:generateContent",
                    "/v1beta/models/team/model:tag:countTokens",
                ],
                WireInference::Ok,
            ),
            (
                r#"{"models":[{"name":"models/a/../b"}]}"#,
                vec!["/v1beta/models"],
                WireInference::Unverified,
            ),
        ] {
            let seen = Arc::new(Mutex::new(Vec::new()));
            let log = Arc::clone(&seen);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let app = axum::Router::new().fallback(move |uri: axum::http::Uri| {
                log.lock().unwrap().push(uri.path().to_owned());
                async move { catalog }
            });
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let state = crate::routes::tests::test_state_without_storage();
            let base_url = Url::parse(&format!("http://{addr}")).unwrap();
            let outcome = provider_native_preflight_inner(
                &state,
                None,
                "test-key",
                false,
                None,
                &base_url,
                UpstreamKind::GeminiApiKey,
                None,
                42,
            )
            .await;
            assert_eq!(*seen.lock().unwrap(), expected, "{catalog}");
            assert_eq!(outcome.wire.capabilities.inference, inference, "{catalog}");
            server.abort();
        }
    }

    #[tokio::test]
    async fn gemini_bearer_preflight_forwards_quota_project_header() {
        use axum::extract::State as AxumState;
        use axum::routing::any;
        use std::sync::{Arc, Mutex};

        type ProbeLog = Arc<Mutex<Vec<(String, Option<String>, Option<String>)>>>;

        let seen: ProbeLog = Arc::new(Mutex::new(Vec::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen_handler = Arc::clone(&seen);
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                axum::Router::new()
                    .route(
                        "/{*path}",
                        any(
                            |AxumState(log): AxumState<ProbeLog>,
                             uri: axum::http::Uri,
                             headers: axum::http::HeaderMap| async move {
                                let auth = headers
                                    .get("authorization")
                                    .and_then(|v| v.to_str().ok())
                                    .map(str::to_owned);
                                let quota = headers
                                    .get("x-goog-user-project")
                                    .and_then(|v| v.to_str().ok())
                                    .map(str::to_owned);
                                log.lock().unwrap().push((uri.path().to_owned(), auth, quota));
                                (
                                    StatusCode::OK,
                                    r#"{"models":[{"name":"models/gemini-2.5-flash","supportedGenerationMethods":["generateContent","countTokens"]}]}"#,
                                )
                            },
                        ),
                    )
                    .with_state(seen_handler),
            )
            .await
            .unwrap();
        });

        let state = crate::routes::tests::test_state_without_storage();
        let base_url = Url::parse(&format!("http://{addr}")).unwrap();
        let _outcome = provider_native_preflight_inner(
            &state,
            None,
            "ya29.test-bearer",
            true,
            Some("quota-proj-123"),
            &base_url,
            UpstreamKind::GeminiApiKey,
            None,
            42,
        )
        .await;

        let calls = seen.lock().unwrap().clone();
        assert!(!calls.is_empty(), "expected Gemini probe requests");
        assert!(
            calls.iter().all(|(_, auth, quota)| {
                auth.as_deref() == Some("Bearer ya29.test-bearer")
                    && quota.as_deref() == Some("quota-proj-123")
            }),
            "every Gemini bearer probe must send Authorization Bearer and x-goog-user-project: {calls:?}"
        );
        server.abort();
    }
}
