use std::collections::HashMap;
use std::sync::Arc;

use axum::{
    Extension, Json,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header::ETAG},
    response::{IntoResponse, Response},
};
use cc_lb_config::{
    UpstreamWifConfig, UpstreamWifIdentityConfig, UpstreamWifIdentityKind, WifTargetProvider,
};
use cc_lb_control::AuditPayload;
use cc_lb_control::anthropic_api_key::{PreflightOutcome, PreflightVerdict, WireInference};
use cc_lb_domain::{
    CredentialMode, Provider, UpstreamKind, VertexApiVersion, WifConfig, WifExchangeConfig,
};
use cc_lb_provider_spi::ProviderWifDescriptor;
use cc_lb_providers::builtin_provider_registry;
use cc_lb_storage_api::{
    StorageError, UpstreamStore, UpstreamWarmupDialectPlugin, UpstreamWifCreate,
    VertexUpstreamConfig, WarmupLane,
};
use cc_lb_wif::{Stage2Transport, SubjectTokenKind, decode_unverified_jwt_claims};
use cc_lb_wif_runtime::{
    HardenedHttpsTransport, LocalPlatformTransport, WifRuntimeError, build_identity_probe_provider,
    build_two_stage_minter, classify_issuer_reachability, fetch_gcp_metadata_project_id,
    identity_kind_restriction, resolve_wif_config, validate_wif_base_url,
};
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use super::add_dynamic_rebind_headers;
use super::api_key::preflight::{
    no_store, probe_wif_minted_outcome, reject_fallbacks_with_custom_base_url,
    validate_wif_workspace_id, vertex_config,
};
use super::post_commit::{complete_after_commit, rebuild_after_audit_failure};
use super::upstreams::{
    UpstreamError, api_key_details_after_commit, audit_upstream_action, destination_update,
    etag_value, key_handling_response, list_all_upstreams, respond_with_etag, stale_or_conflict,
    storage_arc, upstream_for_write, upstream_response,
};
use super::wif_guide::{InspectStage1Request, build_inspect_response, resolve_exchange_kind};
use crate::AdminState;
use crate::auth::AdminIdentity;

#[derive(Debug, Serialize)]
struct CatalogWifIdentity {
    id: String,
    label: String,
    kind: UpstreamWifIdentityKind,
    target_summary: String,
    available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    restriction_reason: Option<String>,
    #[serde(default)]
    allowed_providers: Vec<WifTargetProvider>,
    compatible_providers: Vec<WifTargetProvider>,
    supports_google_direct: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    fixed_audience: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    issuer_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    jwks_public_hint: Option<bool>,
    upstream_count: usize,
}

#[derive(Debug, Serialize)]
struct WifRuntimeCapabilities {
    enabled: bool,
    file_roots_configured: bool,
    k8s_token_request_enabled: bool,
    cloud_metadata_enabled: bool,
    spiffe_socket_enabled: bool,
    preflight_supported: bool,
    identities: Vec<CatalogWifIdentity>,
}

#[derive(Debug, Serialize)]
struct CatalogWifDescriptor {
    auth_kind_id: String,
    exchange_kinds: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token_endpoint: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_audience: Option<&'static str>,
    supports_live_websocket: bool,
    default_upstream_hosts: Vec<&'static str>,
    summary: String,
}

impl From<&ProviderWifDescriptor> for CatalogWifDescriptor {
    fn from(descriptor: &ProviderWifDescriptor) -> Self {
        Self {
            auth_kind_id: descriptor.auth_kind_id.as_str().to_owned(),
            exchange_kinds: descriptor.exchange_kinds.to_vec(),
            token_endpoint: descriptor.token_endpoint,
            default_audience: descriptor.default_audience,
            supports_live_websocket: descriptor.supports_live_websocket,
            default_upstream_hosts: descriptor.default_upstream_hosts.to_vec(),
            summary: descriptor.summary.as_ref().to_owned(),
        }
    }
}

#[derive(Debug, Serialize)]
struct UpstreamCatalogKindEntry {
    kind: UpstreamKind,
    provider: Provider,
    default_mode: CredentialMode,
    supported_modes: Vec<CredentialMode>,
    supports_wif: bool,
    supports_warmup: bool,
    wif_descriptors: Vec<CatalogWifDescriptor>,
}

#[derive(Debug, Serialize)]
struct UpstreamCatalogResponse {
    wif_runtime: WifRuntimeCapabilities,
    kinds: Vec<UpstreamCatalogKindEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PutWifCredentialBody {
    pub(super) wif_config: WifConfig,
    pub(super) base_url: Option<String>,
    #[serde(default)]
    pub(super) clear_base_url: bool,
    pub(super) openai_org_id: Option<String>,
    #[serde(default)]
    pub(super) clear_openai_org_id: bool,
    pub(super) project_id: Option<String>,
    #[serde(default)]
    pub(super) clear_project_id: bool,
    pub(super) vertex_project_id: Option<String>,
    pub(super) vertex_location: Option<String>,
    /// Missing preserves the list; an empty list clears it.
    pub(super) fallback_locations: Option<Vec<Box<str>>>,
    #[serde(default)]
    pub(super) skip_preflight: bool,
    #[serde(default)]
    pub(super) allow_unverified: bool,
}

pub(super) struct CreateWifParams {
    pub(super) name: String,
    pub(super) kind: UpstreamKind,
    pub(super) base_url: Option<String>,
    pub(super) workspace_id: Option<String>,
    pub(super) openai_org_id: Option<String>,
    pub(super) project_id: Option<String>,
    pub(super) vertex: Option<VertexUpstreamConfig>,
    pub(super) warmup_enabled: bool,
    pub(super) warmup_dialect_plugin: Option<UpstreamWarmupDialectPlugin>,
    pub(super) wif_config: WifConfig,
    pub(super) skip_preflight: bool,
    pub(super) allow_unverified: bool,
}

const ALL_UPSTREAM_KINDS: [UpstreamKind; 12] = [
    UpstreamKind::AnthropicApiKey,
    UpstreamKind::AnthropicOauth,
    UpstreamKind::OpenaiApiKey,
    UpstreamKind::OpenaiOauth,
    UpstreamKind::GeminiApiKey,
    UpstreamKind::GeminiOauth,
    UpstreamKind::XaiApiKey,
    UpstreamKind::XaiOauth,
    UpstreamKind::MuseApiKey,
    UpstreamKind::MuseOauth,
    UpstreamKind::VertexApiKey,
    UpstreamKind::VertexCredential,
];

fn identity_target_summary(identity: &UpstreamWifIdentityConfig) -> String {
    match identity.kind {
        // Never leak filesystem paths (`path`, `socket_path`) via catalog API responses.
        UpstreamWifIdentityKind::File => "Configured projected token file".to_owned(),
        UpstreamWifIdentityKind::K8sTokenRequest => format!(
            "ns: {} · sa: {}",
            identity.namespace.as_deref().unwrap_or("default"),
            identity.service_account.as_deref().unwrap_or("default")
        ),
        UpstreamWifIdentityKind::GcpMetadata => match identity.service_account.as_deref() {
            Some(sa) if sa != "default" => format!("metadata SA {sa}"),
            _ => "metadata default SA".to_owned(),
        },
        UpstreamWifIdentityKind::AwsSts => match identity.region.as_deref() {
            Some(region) => format!("AWS STS ({region})"),
            None => "AWS STS (default region)".to_owned(),
        },
        UpstreamWifIdentityKind::AzureImds => {
            if let Some(cid) = identity.client_id.as_deref() {
                format!("Managed Identity client_id {cid}")
            } else if let Some(oid) = identity.object_id.as_deref() {
                format!("Managed Identity object_id {oid}")
            } else if identity.msi_res_id.is_some() {
                "Managed Identity resource ID".to_owned()
            } else {
                "System-assigned Managed Identity".to_owned()
            }
        }
        UpstreamWifIdentityKind::SpiffeSocket => identity
            .spiffe_id
            .clone()
            .unwrap_or_else(|| "SPIFFE Workload API socket".to_owned()),
    }
}

fn build_catalog_identity(
    identity: &UpstreamWifIdentityConfig,
    cfg: &UpstreamWifConfig,
    upstream_count: usize,
) -> CatalogWifIdentity {
    let restriction_reason = identity_kind_restriction(cfg, identity.kind).map(str::to_owned);
    let available = restriction_reason.is_none();
    let compatible_providers = WifTargetProvider::ALL
        .iter()
        .copied()
        .filter(|provider| {
            identity.kind.supports_target_provider(*provider)
                && (identity.allowed_providers.is_empty()
                    || identity.allowed_providers.contains(provider))
        })
        .collect();
    CatalogWifIdentity {
        id: identity.id.clone(),
        label: identity
            .label
            .clone()
            .unwrap_or_else(|| identity.id.clone()),
        kind: identity.kind,
        target_summary: identity_target_summary(identity),
        available,
        restriction_reason,
        allowed_providers: identity.allowed_providers.clone(),
        compatible_providers,
        supports_google_direct: identity.kind == UpstreamWifIdentityKind::GcpMetadata,
        fixed_audience: identity.fixed_audience.clone(),
        issuer_url: identity.issuer_url.clone(),
        jwks_public_hint: identity.jwks_public_hint,
        upstream_count,
    }
}

pub(super) async fn get_upstream_catalog(State(state): State<AdminState>) -> Response {
    let registry = builtin_provider_registry();
    let cfg = &state.config.upstream_wif;
    let mut identity_counts: HashMap<String, usize> = HashMap::new();
    if state.storage.is_some()
        && let Ok(upstreams) = list_all_upstreams(&state).await
    {
        for record in upstreams {
            if record.deleted_at_unix_secs.is_none()
                && record.credential_mode == CredentialMode::Wif
                && let Some(id) = record
                    .wif_config
                    .as_ref()
                    .and_then(|w| w.identity_id.as_ref())
            {
                *identity_counts.entry(id.clone()).or_insert(0) += 1;
            }
        }
    }
    let identities = cfg
        .identities
        .iter()
        .map(|entry| {
            let count = identity_counts.get(&entry.id).copied().unwrap_or(0);
            build_catalog_identity(entry, cfg, count)
        })
        .collect();
    let wif_runtime = WifRuntimeCapabilities {
        enabled: cfg.enabled,
        file_roots_configured: !cfg.allowed_file_roots.is_empty(),
        k8s_token_request_enabled: cfg.allow_k8s_token_request,
        cloud_metadata_enabled: cfg.allow_cloud_metadata,
        spiffe_socket_enabled: cfg.allow_spiffe_socket,
        preflight_supported: state.lifecycle.is_some(),
        identities,
    };
    let kinds = ALL_UPSTREAM_KINDS
        .iter()
        .copied()
        .map(|kind| {
            let mut supported_modes = vec![kind.default_credential_mode()];
            if kind.supports_wif() && !supported_modes.contains(&CredentialMode::Wif) {
                supported_modes.push(CredentialMode::Wif);
            }
            let wif_descriptors = registry
                .wif_descriptor_for_upstream_kind(kind)
                .into_iter()
                .map(CatalogWifDescriptor::from)
                .collect();
            UpstreamCatalogKindEntry {
                kind,
                provider: kind.provider(),
                default_mode: kind.default_credential_mode(),
                supported_modes,
                supports_wif: kind.supports_wif(),
                supports_warmup: !WarmupLane::lanes_for_kind(kind).is_empty(),
                wif_descriptors,
            }
        })
        .collect();
    no_store(Json(UpstreamCatalogResponse { wif_runtime, kinds }).into_response())
}

pub(super) fn wif_quota_project(wif_config: &WifConfig) -> Option<String> {
    match &wif_config.exchange {
        WifExchangeConfig::GoogleSts {
            quota_project_id, ..
        }
        | WifExchangeConfig::GoogleDirectMetadata {
            quota_project_id, ..
        } => quota_project_id.clone(),
        _ => None,
    }
}

pub(super) fn validate_wif_base_url_for_state(
    state: &AdminState,
    kind: UpstreamKind,
    base_url: Option<&Url>,
) -> Result<(), UpstreamError> {
    validate_wif_base_url(
        kind,
        base_url,
        &state.config.upstream_wif.allowed_upstream_hosts,
    )
    .map_err(|error| UpstreamError::InvalidInput {
        field: "base_url".to_owned(),
        reason: error.to_string(),
    })
}

#[derive(Clone, Copy, Debug)]
pub(super) struct WifPreflightOptions {
    pub(super) skip_preflight: bool,
    pub(super) allow_unverified: bool,
}

pub(super) async fn validate_and_preflight_wif(
    state: &AdminState,
    kind: UpstreamKind,
    wif_config: &WifConfig,
    base_url: Option<&Url>,
    workspace_id: Option<&str>,
    vertex: Option<&VertexUpstreamConfig>,
    options: WifPreflightOptions,
) -> Result<&'static str, UpstreamError> {
    if !kind.supports_wif() {
        return Err(UpstreamError::InvalidInput {
            field: "kind".to_owned(),
            reason: format!("upstream kind `{}` does not support WIF", kind.as_str()),
        });
    }
    wif_config
        .validate_for_kind(kind)
        .map_err(|error| UpstreamError::InvalidInput {
            field: "wif_config".to_owned(),
            reason: error.to_string(),
        })?;
    resolve_wif_config(kind, wif_config, &state.config.upstream_wif).map_err(map_runtime_error)?;
    validate_wif_base_url_for_state(state, kind, base_url)?;
    // Verify runtime minter construction independently of live preflight so unimplemented
    // or invalid runtime sources cannot be admitted even with `skip_preflight: true`.
    let probe_stage1 = Arc::new(LocalPlatformTransport::new());
    let probe_stage2: Arc<dyn Stage2Transport> = Arc::new(HardenedHttpsTransport::new());
    build_two_stage_minter(
        kind,
        wif_config,
        &state.config.upstream_wif,
        probe_stage1,
        probe_stage2,
    )
    .map_err(map_runtime_error)?;
    if !options.skip_preflight {
        let verdict = run_wif_live_preflight(
            state,
            kind,
            wif_config,
            base_url,
            workspace_id,
            vertex,
            options.allow_unverified,
        )
        .await?;
        Ok(verdict)
    } else {
        Ok("wif_unverified")
    }
}

fn map_runtime_error(error: WifRuntimeError) -> UpstreamError {
    match error {
        WifRuntimeError::Disabled(detail) => UpstreamError::BadRequest {
            error: "wif_policy_disabled",
            detail,
        },
        WifRuntimeError::InvalidBaseUrl(reason) => UpstreamError::InvalidInput {
            field: "base_url".to_owned(),
            reason,
        },
        WifRuntimeError::Config(reason) => UpstreamError::InvalidInput {
            field: "wif_config".to_owned(),
            reason,
        },
        WifRuntimeError::Wif(err) => UpstreamError::BadRequest {
            error: "wif_preflight_failed",
            detail: err.to_string(),
        },
    }
}

fn probe_audience_for_inspect(
    identity: &UpstreamWifIdentityConfig,
    provider: WifTargetProvider,
    exchange_kind: &str,
) -> &'static str {
    if identity.kind == UpstreamWifIdentityKind::AzureImds {
        return "api://cc-lb-wif-probe";
    }
    match (provider, exchange_kind) {
        (WifTargetProvider::Anthropic, _) => "https://api.anthropic.com",
        (WifTargetProvider::Openai, _) => "https://api.openai.com/v1",
        (_, "google_direct_metadata") => "https://accounts.google.com",
        (_, "google_sts") => match identity.kind {
            UpstreamWifIdentityKind::GcpMetadata => "https://accounts.google.com",
            _ => {
                "//iam.googleapis.com/projects/0/locations/global/workloadIdentityPools/probe/providers/probe"
            }
        },
        _ => "https://accounts.google.com",
    }
}

pub(super) async fn inspect_wif_stage1(
    State(state): State<AdminState>,
    body: Result<Json<InspectStage1Request>, JsonRejection>,
) -> Response {
    let body = match body {
        Ok(Json(req)) => req,
        Err(rejection) => {
            return no_store(super::upstreams::json_body_error(
                rejection,
                "invalid_wif_inspect_request",
            ));
        }
    };
    let Some(identity) = state
        .config
        .upstream_wif
        .identities
        .iter()
        .find(|entry| entry.id == body.identity_id)
    else {
        return no_store(
            UpstreamError::InvalidInput {
                field: "identity_id".to_owned(),
                reason: format!("unknown WIF identity_id `{}`", body.identity_id),
            }
            .into_response(),
        );
    };

    let exchange_kind = resolve_exchange_kind(body.provider, body.exchange_kind.as_deref());
    let preliminary = build_inspect_response(
        identity,
        body.provider,
        exchange_kind,
        false,
        None,
        None,
        classify_issuer_reachability(identity.issuer_url.as_deref(), identity.jwks_public_hint),
    );
    if !preliminary.compatible {
        return no_store(Json(preliminary).into_response());
    }

    let (probe_ok, probe_error, decoded_claims) = if state.lifecycle.is_none() {
        (
            false,
            Some("Split admin-server mode cannot invoke live Stage 1 workload sources; showing deployment configuration values."
                .to_owned()),
            None,
        )
    } else if let Some(reason) =
        identity_kind_restriction(&state.config.upstream_wif, identity.kind)
    {
        (false, Some(reason.to_owned()), None)
    } else {
        const STAGE1_INSPECT_PROBE_TIMEOUT: std::time::Duration =
            std::time::Duration::from_millis(1500);
        let probe_aud = probe_audience_for_inspect(identity, body.provider, exchange_kind);
        let stage1_transport = Arc::new(LocalPlatformTransport::new());
        match build_identity_probe_provider(
            identity,
            &state.config.upstream_wif,
            probe_aud,
            Arc::clone(&stage1_transport),
        ) {
            Ok(provider) => match tokio::time::timeout(
                STAGE1_INSPECT_PROBE_TIMEOUT,
                provider.fetch_subject_token(),
            )
            .await
            {
                Ok(Ok(subject)) => match subject.kind {
                    SubjectTokenKind::Jwt => match decode_unverified_jwt_claims(&subject.token) {
                        Ok(mut claims) => {
                            if identity.kind == UpstreamWifIdentityKind::GcpMetadata
                                && claims.google_project_id.is_none()
                                && let Ok(Some(project_id)) = tokio::time::timeout(
                                    std::time::Duration::from_millis(500),
                                    fetch_gcp_metadata_project_id(&stage1_transport),
                                )
                                .await
                            {
                                claims.google_project_id = Some(project_id);
                            }
                            (true, None, Some(claims))
                        }
                        Err(err) => (false, Some(err.to_string()), None),
                    },
                    SubjectTokenKind::AwsSigV4Json | SubjectTokenKind::GcpAccessToken => {
                        (true, None, None)
                    }
                },
                Ok(Err(err)) => (false, Some(err.to_string()), None),
                Err(_) => (
                    false,
                    Some("stage 1 live probe timed out after 1.5s".to_owned()),
                    None,
                ),
            },
            Err(err) => (false, Some(err.to_string()), None),
        }
    };

    let reachability = classify_issuer_reachability(
        decoded_claims
            .as_ref()
            .and_then(|c| c.iss.as_deref())
            .or(identity.issuer_url.as_deref()),
        identity.jwks_public_hint,
    );
    let response = build_inspect_response(
        identity,
        body.provider,
        exchange_kind,
        probe_ok,
        probe_error,
        decoded_claims.as_ref(),
        reachability,
    );
    no_store(Json(response).into_response())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WifCandidatePreflightRequest {
    kind: UpstreamKind,
    wif_config: WifConfig,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    location: Option<String>,
    #[serde(default)]
    express: Option<bool>,
    #[serde(default)]
    api_version: Option<VertexApiVersion>,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StageCheckStatus {
    Passed,
    Failed,
    Skipped,
    Unverified,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub(crate) struct WifPreflightStageResult {
    pub(crate) status: StageCheckStatus,
    pub(crate) detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) summary: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub(crate) struct WifPreflightStages {
    pub(crate) stage1: WifPreflightStageResult,
    pub(crate) stage2: WifPreflightStageResult,
    pub(crate) stage3: WifPreflightStageResult,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
struct WifCandidatePreflightResponse {
    verdict: &'static str,
    detail: String,
    checked_at: u64,
    stages: WifPreflightStages,
}

pub(super) async fn wif_candidate_preflight(
    State(state): State<AdminState>,
    body: Result<Json<WifCandidatePreflightRequest>, JsonRejection>,
) -> Response {
    let body = match body {
        Ok(Json(req)) => req,
        Err(rejection) => {
            return no_store(super::upstreams::json_body_error(
                rejection,
                "invalid_wif_preflight_request",
            ));
        }
    };
    let result = execute_wif_candidate_preflight(&state, body).await;
    no_store(result.into_response())
}

async fn execute_wif_three_stage_preflight(
    state: &AdminState,
    kind: UpstreamKind,
    wif_config: &WifConfig,
    base_url: Option<&Url>,
    workspace_id: Option<&str>,
    vertex: Option<&VertexUpstreamConfig>,
) -> Result<WifCandidatePreflightResponse, UpstreamError> {
    let checked_at = cc_lb_clock::unix_secs(state.clock.now());
    if state.lifecycle.is_none() {
        return Ok(WifCandidatePreflightResponse {
            verdict: "failed",
            detail: "Split admin-server mode cannot execute live Stage 1 probes".to_owned(),
            checked_at,
            stages: WifPreflightStages {
                stage1: WifPreflightStageResult {
                    status: StageCheckStatus::Failed,
                    detail: "WIF live preflight requires proxy runtime lifecycle ports (unavailable in split admin-server mode)".to_owned(),
                    summary: None,
                },
                stage2: WifPreflightStageResult {
                    status: StageCheckStatus::Skipped,
                    detail: "Skipped after Stage 1 check could not run".to_owned(),
                    summary: None,
                },
                stage3: WifPreflightStageResult {
                    status: StageCheckStatus::Skipped,
                    detail: "Skipped after Stage 1 check could not run".to_owned(),
                    summary: None,
                },
            },
        });
    }

    let stage1_transport = Arc::new(LocalPlatformTransport::new());
    let stage2_transport: Arc<dyn Stage2Transport> = Arc::new(HardenedHttpsTransport::new());
    let minter = build_two_stage_minter(
        kind,
        wif_config,
        &state.config.upstream_wif,
        stage1_transport,
        stage2_transport,
    )
    .map_err(map_runtime_error)?;

    // Stage 1: acquire runtime workload identity proof
    let subject = match minter.fetch_stage1_subject().await {
        Ok(subject) => subject,
        Err(err) => {
            let detail = err.to_string();
            return Ok(WifCandidatePreflightResponse {
                verdict: "failed",
                detail: detail.clone(),
                checked_at,
                stages: WifPreflightStages {
                    stage1: WifPreflightStageResult {
                        status: StageCheckStatus::Failed,
                        detail,
                        summary: None,
                    },
                    stage2: WifPreflightStageResult {
                        status: StageCheckStatus::Skipped,
                        detail: "Skipped because Stage 1 proof acquisition failed".to_owned(),
                        summary: None,
                    },
                    stage3: WifPreflightStageResult {
                        status: StageCheckStatus::Skipped,
                        detail: "Skipped because Stage 1 proof acquisition failed".to_owned(),
                        summary: None,
                    },
                },
            });
        }
    };

    let stage1_summary = match subject.kind {
        SubjectTokenKind::Jwt => decode_unverified_jwt_claims(&subject.token).ok().map(|c| {
            format!(
                "iss: {} · sub: {}",
                c.iss.as_deref().unwrap_or("unknown"),
                c.sub.as_deref().unwrap_or("unknown")
            )
        }),
        SubjectTokenKind::AwsSigV4Json => {
            Some("AWS SigV4 GetCallerIdentity envelope signed".to_owned())
        }
        SubjectTokenKind::GcpAccessToken => Some("GCP metadata access token fetched".to_owned()),
    };
    let stage1_res = WifPreflightStageResult {
        status: StageCheckStatus::Passed,
        detail: "Acquired Stage 1 workload proof".to_owned(),
        summary: stage1_summary,
    };

    // Stage 2: exchange proof with upstream federation endpoint
    let minted = match minter.exchange_stage2_subject(&subject).await {
        Ok(minted) => minted,
        Err(err) => {
            let detail = err.to_string();
            return Ok(WifCandidatePreflightResponse {
                verdict: "failed",
                detail: detail.clone(),
                checked_at,
                stages: WifPreflightStages {
                    stage1: stage1_res,
                    stage2: WifPreflightStageResult {
                        status: StageCheckStatus::Failed,
                        detail,
                        summary: None,
                    },
                    stage3: WifPreflightStageResult {
                        status: StageCheckStatus::Skipped,
                        detail: "Skipped because Stage 2 token exchange failed".to_owned(),
                        summary: None,
                    },
                },
            });
        }
    };

    let is_direct = matches!(
        wif_config.exchange,
        WifExchangeConfig::GoogleDirectMetadata { .. }
    );
    let stage2_res = WifPreflightStageResult {
        status: StageCheckStatus::Passed,
        detail: if is_direct {
            "Direct metadata token validated (STS hop bypassed)".to_owned()
        } else {
            "Federated upstream token minted".to_owned()
        },
        summary: Some(format!("Expires at unix {}", minted.expires_at_unix)),
    };

    // Stage 3: verify upstream inference endpoint accepts the minted bearer credential
    let outcome = if kind == UpstreamKind::VertexCredential && vertex.is_none() {
        None
    } else {
        Some(
            probe_wif_minted_outcome(
                state,
                kind,
                minted.secret.as_str(),
                minted.quota_project.as_deref(),
                base_url,
                workspace_id,
                vertex,
            )
            .await?,
        )
    };

    let (stage3_res, verdict, overall_detail) = stage3_preflight_outcome(outcome);

    Ok(WifCandidatePreflightResponse {
        verdict,
        detail: overall_detail,
        checked_at,
        stages: WifPreflightStages {
            stage1: stage1_res,
            stage2: stage2_res,
            stage3: stage3_res,
        },
    })
}

async fn execute_wif_candidate_preflight(
    state: &AdminState,
    body: WifCandidatePreflightRequest,
) -> Result<Response, UpstreamError> {
    if !body.kind.supports_wif() {
        return Err(UpstreamError::InvalidInput {
            field: "kind".to_owned(),
            reason: format!(
                "upstream kind `{}` does not support WIF",
                body.kind.as_str()
            ),
        });
    }
    body.wif_config
        .validate_for_kind(body.kind)
        .map_err(|error| UpstreamError::InvalidInput {
            field: "wif_config".to_owned(),
            reason: error.to_string(),
        })?;
    let workspace_id = validate_wif_workspace_id(body.kind, body.workspace_id.as_deref())?;
    let has_vertex_fields = body.project_id.is_some()
        || body.location.is_some()
        || body.express.is_some()
        || body.api_version.is_some();
    let vertex = if body.kind == UpstreamKind::VertexCredential {
        if has_vertex_fields {
            Some(vertex_config(
                body.kind,
                body.project_id.as_deref(),
                body.location.as_deref(),
                body.express,
                body.api_version,
                Vec::new(),
            )?)
        } else {
            None
        }
    } else if has_vertex_fields {
        return Err(UpstreamError::InvalidInput {
            field: "vertex".to_owned(),
            reason: "Vertex fields are supported only for Vertex upstreams".to_owned(),
        });
    } else {
        None
    };
    let parsed_base_url = parse_optional_create_base_url(body.kind, body.base_url.as_deref())?;
    validate_wif_base_url_for_state(state, body.kind, parsed_base_url.as_ref())?;
    resolve_wif_config(body.kind, &body.wif_config, &state.config.upstream_wif)
        .map_err(map_runtime_error)?;

    let response = execute_wif_three_stage_preflight(
        state,
        body.kind,
        &body.wif_config,
        parsed_base_url.as_ref(),
        workspace_id,
        vertex.as_ref(),
    )
    .await?;
    Ok(Json(response).into_response())
}

fn stage3_preflight_outcome(
    outcome: Option<PreflightOutcome>,
) -> (WifPreflightStageResult, &'static str, String) {
    match outcome {
        None => {
            let detail =
                "Stage 1 & Stage 2 verified (Vertex API probe skipped: Vertex project/location not provided)"
                    .to_owned();
            (
                WifPreflightStageResult {
                    status: StageCheckStatus::Skipped,
                    detail,
                    summary: None,
                },
                "ok",
                "Stage 1 & Stage 2 succeeded (Stage 3 Vertex probe skipped: Vertex project/location not provided)"
                    .to_owned(),
            )
        }
        Some(outcome) if outcome.wire.verdict == PreflightVerdict::Ok => {
            if outcome.wire.capabilities.inference == WireInference::Unverified {
                (
                    WifPreflightStageResult {
                        status: StageCheckStatus::Unverified,
                        detail: "Auth was not rejected, but the inference probe could not confirm the target or model (unverified)"
                            .to_owned(),
                        summary: outcome.access.last_error,
                    },
                    "ok",
                    "Stage 1 & Stage 2 verified (Stage 3 unverified)".to_owned(),
                )
            } else {
                (
                    WifPreflightStageResult {
                        status: StageCheckStatus::Passed,
                        detail: "Upstream inference probe accepted minted bearer credential"
                            .to_owned(),
                        summary: None,
                    },
                    "ok",
                    "All 3 WIF verification stages succeeded".to_owned(),
                )
            }
        }
        Some(outcome) => {
            let msg = outcome
                .access
                .last_error
                .unwrap_or_else(|| format!("Upstream probe ended with {:?}", outcome.wire.verdict));
            (
                WifPreflightStageResult {
                    status: StageCheckStatus::Failed,
                    detail: msg.clone(),
                    summary: None,
                },
                "failed",
                msg,
            )
        }
    }
}

pub(super) async fn mint_wif_for_preflight(
    state: &AdminState,
    kind: UpstreamKind,
    wif_config: &WifConfig,
    stored: Option<&cc_lb_storage_api::UpstreamRecord>,
) -> Result<cc_lb_wif::MintedCredential, UpstreamError> {
    // Split admin-server deployments run without runtime proxy lifecycle ports
    // and must fail closed instead of attempting token acquisition/exchanges.
    if state.lifecycle.is_none() {
        return Err(UpstreamError::BadRequest {
            error: "wif_preflight_unavailable_in_split_mode",
            detail: "WIF live preflight cannot run in split admin-server mode; re-submit with skip_preflight: true"
                .to_owned(),
        });
    }
    let stage1 = Arc::new(LocalPlatformTransport::new());
    let stage2: Arc<dyn Stage2Transport> = Arc::new(HardenedHttpsTransport::new());
    let minter =
        build_two_stage_minter(kind, wif_config, &state.config.upstream_wif, stage1, stage2)
            .map_err(|error| match error {
                WifRuntimeError::Disabled(detail) => UpstreamError::BadRequest {
                    error: "wif_policy_disabled",
                    detail,
                },
                WifRuntimeError::InvalidBaseUrl(reason) => UpstreamError::InvalidInput {
                    field: "base_url".to_owned(),
                    reason,
                },
                WifRuntimeError::Config(reason) => UpstreamError::InvalidInput {
                    field: "wif_config".to_owned(),
                    reason,
                },
                WifRuntimeError::Wif(err) => UpstreamError::BadRequest {
                    error: "wif_preflight_failed",
                    detail: err.to_string(),
                },
            })?;
    match minter.mint_wif().await {
        Ok(credential) => Ok(credential),
        Err(error) => {
            // Only an explicit check of the saved credential can affect routing.
            if let Some(record) = stored
                && record.enabled
                && let Some(reason) = error.terminal_reason()
            {
                let update = cc_lb_storage_api::UpstreamStatusUpdate {
                    last_apply_error: Some(Some(reason.to_owned())),
                    expected_spec_revision: Some(record.revision),
                    ..Default::default()
                };
                match storage_arc(state)?.set_status(record.id, update).await {
                    Ok(()) => {
                        if let Err(error) = super::apply_dynamic_view_after_mutation(state).await {
                            tracing::error!(%error, "WIF credential exclusion awaits reconciliation");
                        }
                    }
                    Err(StorageError::Conflict { .. }) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            Err(UpstreamError::BadRequest {
                error: "wif_preflight_failed",
                detail: error.to_string(),
            })
        }
    }
}

fn finalize_wif_stage3_for_submit(
    result: WifCandidatePreflightResponse,
    allow_unverified: bool,
) -> Result<&'static str, UpstreamError> {
    if result.verdict != "ok" {
        return Err(UpstreamError::WifPreflightFailed {
            detail: result.detail,
            stages: Box::new(result.stages),
        });
    }
    if result.stages.stage3.status == StageCheckStatus::Unverified {
        if !allow_unverified {
            return Err(UpstreamError::WifStage3Unverified {
                detail: result.stages.stage3.detail.clone(),
                stages: Box::new(result.stages),
            });
        }
        return Ok("wif_stage3_unverified");
    }
    Ok("wif_verified")
}

pub(super) async fn run_wif_live_preflight(
    state: &AdminState,
    kind: UpstreamKind,
    wif_config: &WifConfig,
    base_url: Option<&Url>,
    workspace_id: Option<&str>,
    vertex: Option<&VertexUpstreamConfig>,
    allow_unverified: bool,
) -> Result<&'static str, UpstreamError> {
    if state.lifecycle.is_none() {
        return Err(UpstreamError::BadRequest {
            error: "wif_preflight_unavailable_in_split_mode",
            detail: "WIF live preflight cannot run in split admin-server mode; re-submit with skip_preflight: true"
                .to_owned(),
        });
    }
    let result =
        execute_wif_three_stage_preflight(state, kind, wif_config, base_url, workspace_id, vertex)
            .await?;
    finalize_wif_stage3_for_submit(result, allow_unverified)
}

fn parse_optional_create_base_url(
    kind: UpstreamKind,
    raw: Option<&str>,
) -> Result<Option<Url>, UpstreamError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    destination_update(kind, Some(trimmed), false).map(|opt| opt.flatten())
}

pub(super) async fn create_wif_upstream(
    state: AdminState,
    identity: AdminIdentity,
    params: CreateWifParams,
) -> Result<Response, UpstreamError> {
    let storage = storage_arc(&state)?;
    let trimmed_name = params.name.trim();
    if let Some(existing) = UpstreamStore::get_by_name(storage.as_ref(), trimmed_name).await? {
        return Err(UpstreamError::NameConflict {
            name: trimmed_name.to_owned(),
            existing_id: existing.id,
        });
    }
    let base_url = parse_optional_create_base_url(params.kind, params.base_url.as_deref())?;
    reject_fallbacks_with_custom_base_url(params.vertex.as_ref(), base_url.as_ref())?;
    let verdict = validate_and_preflight_wif(
        &state,
        params.kind,
        &params.wif_config,
        base_url.as_ref(),
        params.workspace_id.as_deref(),
        params.vertex.as_ref(),
        WifPreflightOptions {
            skip_preflight: params.skip_preflight,
            allow_unverified: params.allow_unverified,
        },
    )
    .await?;

    let vertex_quota_project_id = if params.kind == UpstreamKind::VertexCredential {
        wif_quota_project(&params.wif_config)
    } else {
        None
    };
    let post_commit_tracker = state.post_commit_tracker.clone();
    complete_after_commit(&post_commit_tracker, async move {
        let name = params.name.clone();
        let record = match UpstreamStore::create_wif(
            storage.as_ref(),
            UpstreamWifCreate {
                id: Uuid::new_v4(),
                name: params.name,
                kind: params.kind,
                base_url,
                warmup_enabled: params.warmup_enabled,
                warmup_dialect_plugin: params.warmup_dialect_plugin,
                workspace_id: params.workspace_id,
                vertex: params.vertex,
                vertex_quota_project_id,
                wif_config: params.wif_config,
            },
        )
        .await
        {
            Ok(record) => record,
            Err(error @ StorageError::Conflict { .. }) => {
                match UpstreamStore::get_by_name(storage.as_ref(), &name).await? {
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

        if params.openai_org_id.is_some() || params.project_id.is_some() {
            storage
                .set_upstream_openai_reporting_scope(
                    record.id,
                    params.openai_org_id.as_deref().map(Some),
                    params.project_id.as_deref().map(Some),
                    cc_lb_clock::unix_secs(state.clock.now()),
                )
                .await?;
        }

        let payload = AuditPayload::UpstreamCreate {
            upstream_id: record.id.to_string(),
            kind: record.kind.as_str().to_owned(),
            key_hint: None,
            verdict: Some(verdict.to_owned()),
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

pub(super) async fn put_upstream_wif_credential(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Extension(identity): Extension<AdminIdentity>,
    body: Result<Json<PutWifCredentialBody>, JsonRejection>,
) -> Response {
    let result = match body {
        Ok(Json(body)) => {
            install_upstream_wif_credential(state, &id, &headers, identity, body).await
        }
        Err(rejection) => {
            return no_store(super::upstreams::json_body_error(
                rejection,
                "invalid_wif_credential_request",
            ));
        }
    };
    no_store(result.into_response())
}

async fn install_upstream_wif_credential(
    state: AdminState,
    id: &str,
    headers: &HeaderMap,
    identity: AdminIdentity,
    body: PutWifCredentialBody,
) -> Result<Response, UpstreamError> {
    let current = upstream_for_write(&state, id, headers).await?;
    let base_url_update =
        destination_update(current.kind, body.base_url.as_deref(), body.clear_base_url)?;
    let effective_base_url = match &base_url_update {
        Some(next) => next.as_ref(),
        None => current.base_url.as_ref(),
    };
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
    let openai_project_id_update = if body.clear_project_id && body.project_id.is_some() {
        return Err(UpstreamError::BadRequest {
            error: "conflicting_project_id",
            detail: "provide either project_id or clear_project_id, not both".to_owned(),
        });
    } else if body.clear_project_id {
        if current.kind != UpstreamKind::OpenaiApiKey {
            return Err(UpstreamError::InvalidInput {
                field: "project_id".to_owned(),
                reason: "project_id applies only to openai_api_key upstreams".to_owned(),
            });
        }
        Some(None)
    } else if let Some(raw) = body.project_id.as_deref().map(str::trim) {
        if current.kind != UpstreamKind::OpenaiApiKey {
            return Err(UpstreamError::InvalidInput {
                field: "project_id".to_owned(),
                reason: "project_id applies only to openai_api_key upstreams".to_owned(),
            });
        }
        (!raw.is_empty()).then_some(Some(raw.to_owned()))
    } else {
        None
    };
    let vertex_project_update = body.vertex_project_id.as_deref().map(str::trim);
    let vertex_location_update = body.vertex_location.as_deref().map(str::trim);
    let updates_vertex = vertex_project_update.is_some()
        || vertex_location_update.is_some()
        || body.fallback_locations.is_some();
    if updates_vertex && current.kind != UpstreamKind::VertexCredential {
        return Err(UpstreamError::InvalidInput {
            field: if vertex_project_update.is_some() {
                "vertex_project_id".to_owned()
            } else if vertex_location_update.is_some() {
                "vertex_location".to_owned()
            } else {
                "fallback_locations".to_owned()
            },
            reason: "vertex target updates apply only to vertex_credential upstreams".to_owned(),
        });
    }
    let effective_vertex = if updates_vertex {
        let base_vertex = current
            .vertex
            .as_ref()
            .ok_or_else(|| UpstreamError::BadRequest {
                error: "invalid_vertex_config",
                detail: "Vertex upstream is missing its configuration".to_owned(),
            })?;
        let (next_project, next_location, is_express) = match &base_vertex.target {
            cc_lb_domain::VertexTarget::Regional {
                project_id,
                location,
            } => (
                vertex_project_update.unwrap_or(project_id.as_ref()),
                vertex_location_update.unwrap_or(location.as_ref()),
                false,
            ),
            cc_lb_domain::VertexTarget::Express => (
                vertex_project_update.unwrap_or_default(),
                vertex_location_update.unwrap_or_default(),
                true,
            ),
        };
        let validated = vertex_config(
            current.kind,
            Some(next_project),
            Some(next_location),
            Some(is_express),
            Some(base_vertex.api_version),
            body.fallback_locations
                .clone()
                .unwrap_or_else(|| base_vertex.fallback_locations.clone()),
        )?;
        Some(validated)
    } else {
        current.vertex.clone()
    };
    reject_fallbacks_with_custom_base_url(effective_vertex.as_ref(), effective_base_url)?;
    let vertex_project_update = vertex_project_update.map(str::to_owned);
    let vertex_location_update = vertex_location_update.map(str::to_owned);
    let verdict = validate_and_preflight_wif(
        &state,
        current.kind,
        &body.wif_config,
        effective_base_url,
        current.workspace_id.as_deref(),
        effective_vertex.as_ref(),
        WifPreflightOptions {
            skip_preflight: body.skip_preflight,
            allow_unverified: body.allow_unverified,
        },
    )
    .await?;

    let openai_reporting_scope = (openai_org_id_update.is_some()
        || openai_project_id_update.is_some())
    .then_some(cc_lb_storage_api::OpenAiReportingScopeUpdate {
        openai_org_id: openai_org_id_update.clone(),
        project_id: openai_project_id_update.clone(),
    });
    let storage = storage_arc(&state)?;
    let post_commit_tracker = state.post_commit_tracker.clone();
    complete_after_commit(&post_commit_tracker, async move {
        let updated = match UpstreamStore::set_wif_credential_with_options(
            storage.as_ref(),
            current.id,
            current.revision,
            body.wif_config,
            cc_lb_storage_api::WifCredentialWriteOptions {
                base_url_update,
                vertex_project_id: vertex_project_update.clone(),
                vertex_location: vertex_location_update.clone(),
                vertex_fallback_locations: body.fallback_locations,
                openai_reporting_scope,
                verified_exchange: verdict == "wif_verified",
            },
        )
        .await
        {
            Ok(updated) => updated,
            Err(StorageError::Conflict { message }) => {
                return stale_or_conflict(
                    &state,
                    &current.id.to_string(),
                    current.revision,
                    message,
                )
                .await;
            }
            Err(error) => return Err(error.into()),
        };

        let mut fields_changed = vec!["wif_config"];
        let previous_vertex = current.vertex.as_ref();
        let updated_vertex = updated.vertex.as_ref();
        let target_changed = updated_vertex.map(|config| &config.target)
            != previous_vertex.map(|config| &config.target);
        if vertex_project_update.is_some() && target_changed {
            fields_changed.push("project_id");
        }
        if vertex_location_update.is_some() && target_changed {
            fields_changed.push("location");
        }
        if updated_vertex.map(|config| &config.fallback_locations)
            != previous_vertex.map(|config| &config.fallback_locations)
        {
            fields_changed.push("fallback_locations");
        }
        if openai_org_id_update.is_some() {
            fields_changed.push("openai_org_id");
        }
        if openai_project_id_update.is_some() {
            fields_changed.push("project_id");
        }
        if updated.credential_mode != current.credential_mode {
            fields_changed.push("credential_mode");
        }
        if updated.vertex_credential_type != current.vertex_credential_type {
            fields_changed.push("vertex_credential_type");
        }
        if updated.vertex_quota_project_id != current.vertex_quota_project_id {
            fields_changed.push("vertex_quota_project_id");
        }
        if updated.base_url != current.base_url {
            fields_changed.push("base_url");
        }
        let payload = AuditPayload::UpstreamUpdate {
            upstream_id: updated.id.to_string(),
            fields_changed,
            key_hint: None,
            verdict: Some(verdict.to_owned()),
            remediation: Vec::new(),
            old_host: current
                .base_url
                .as_ref()
                .and_then(|u| u.host_str().map(str::to_owned)),
            new_host: updated
                .base_url
                .as_ref()
                .and_then(|u| u.host_str().map(str::to_owned)),
        };
        let route = format!("/admin/v1/upstreams/{}/wif-credential", updated.id);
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
        let details = api_key_details_after_commit(storage.as_ref(), &updated).await;
        let mut response = respond_with_etag(&updated, details.as_ref());
        add_dynamic_rebind_headers(&mut response, &state).await;
        Ok(key_handling_response(&updated, response))
    })
    .await?
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU16, Ordering};

    use axum::{
        Router,
        extract::State as AxumState,
        http::{HeaderMap, StatusCode},
        routing::any,
    };
    use cc_lb_domain::{VertexTarget, VertexUpstreamConfig};
    use cc_lb_wif::MintedCredential;
    use secrecy::zeroize::Zeroizing;

    use super::*;

    #[test]
    fn stage3_preflight_outcome_marks_skipped_when_vertex_target_omitted() {
        let (stage3, verdict, detail) = stage3_preflight_outcome(None);
        assert_eq!(stage3.status, StageCheckStatus::Skipped);
        assert_eq!(verdict, "ok");
        assert!(detail.contains("Stage 3 Vertex probe skipped"));
    }

    #[tokio::test]
    async fn verify_wif_stage3_probes_vertex_with_quota_project_and_enforces_status() {
        #[derive(Clone)]
        struct ProbeMock {
            status: Arc<AtomicU16>,
            last_quota: Arc<std::sync::Mutex<Option<String>>>,
        }

        async fn handler(
            AxumState(mock): AxumState<ProbeMock>,
            headers: HeaderMap,
        ) -> (StatusCode, &'static str) {
            let quota = headers
                .get("x-goog-user-project")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            *mock.last_quota.lock().unwrap() = quota;
            let code = StatusCode::from_u16(mock.status.load(Ordering::Relaxed)).unwrap();
            match code {
                StatusCode::OK => (code, r#"{"totalTokens":2}"#),
                StatusCode::NOT_FOUND => (code, r#"{"error":{"status":"NOT_FOUND"}}"#),
                _ => (code, r#"{"error":{"status":"PERMISSION_DENIED"}}"#),
            }
        }

        let status = Arc::new(AtomicU16::new(200));
        let last_quota = Arc::new(std::sync::Mutex::new(None));
        let mock = ProbeMock {
            status: Arc::clone(&status),
            last_quota: Arc::clone(&last_quota),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new()
                    .route("/{*path}", any(handler))
                    .with_state(mock),
            )
            .await
            .unwrap();
        });

        let state = crate::routes::tests::test_state_without_storage();
        let base_url = Url::parse(&format!("http://{addr}")).unwrap();
        let vertex = VertexUpstreamConfig {
            target: VertexTarget::Regional {
                project_id: "project-9860b797-ff6a-42bc-bcc".into(),
                location: "global".into(),
            },
            api_version: VertexApiVersion::V1Beta1,
            fallback_locations: Vec::new(),
        };
        let minted = MintedCredential {
            secret: Zeroizing::new("ya29.stage1".to_owned()),
            expires_at_unix: 1_900_000_000,
            quota_project: Some("project-9860b797-ff6a-42bc-bcc".to_owned()),
            anthropic_grant: None,
            openai_grant: None,
        };

        let ok_outcome = probe_wif_minted_outcome(
            &state,
            UpstreamKind::VertexCredential,
            minted.secret.as_str(),
            minted.quota_project.as_deref(),
            Some(&base_url),
            None,
            Some(&vertex),
        )
        .await
        .expect("200 probe outcome");
        assert_eq!(
            last_quota.lock().unwrap().as_deref(),
            Some("project-9860b797-ff6a-42bc-bcc")
        );
        let (ok_stage3, ok_verdict, ok_detail) = stage3_preflight_outcome(Some(ok_outcome));
        assert_eq!(ok_stage3.status, StageCheckStatus::Passed);
        assert_eq!(ok_verdict, "ok");
        assert_eq!(ok_detail, "All 3 WIF verification stages succeeded");
        let ok_resp = WifCandidatePreflightResponse {
            verdict: ok_verdict,
            detail: ok_detail,
            checked_at: 1,
            stages: WifPreflightStages {
                stage1: WifPreflightStageResult {
                    status: StageCheckStatus::Passed,
                    detail: "ok".to_owned(),
                    summary: None,
                },
                stage2: WifPreflightStageResult {
                    status: StageCheckStatus::Passed,
                    detail: "ok".to_owned(),
                    summary: None,
                },
                stage3: ok_stage3,
            },
        };
        finalize_wif_stage3_for_submit(ok_resp, false).expect("200 OK must pass stage 3");

        status.store(403, Ordering::Relaxed);
        let denied_outcome = probe_wif_minted_outcome(
            &state,
            UpstreamKind::VertexCredential,
            minted.secret.as_str(),
            minted.quota_project.as_deref(),
            Some(&base_url),
            None,
            Some(&vertex),
        )
        .await
        .expect("403 probe outcome");
        let (denied_stage3, denied_verdict, denied_detail) =
            stage3_preflight_outcome(Some(denied_outcome));
        assert_eq!(denied_stage3.status, StageCheckStatus::Failed);
        assert_eq!(denied_verdict, "failed");
        let denied_resp = WifCandidatePreflightResponse {
            verdict: denied_verdict,
            detail: denied_detail,
            checked_at: 1,
            stages: WifPreflightStages {
                stage1: WifPreflightStageResult {
                    status: StageCheckStatus::Passed,
                    detail: "ok".to_owned(),
                    summary: None,
                },
                stage2: WifPreflightStageResult {
                    status: StageCheckStatus::Passed,
                    detail: "ok".to_owned(),
                    summary: None,
                },
                stage3: denied_stage3,
            },
        };
        let err = finalize_wif_stage3_for_submit(denied_resp, false)
            .expect_err("403 must fail stage 3 preflight");
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);
        assert_eq!(err.error_code(), "wif_preflight_failed");

        status.store(404, Ordering::Relaxed);
        let outcome = probe_wif_minted_outcome(
            &state,
            UpstreamKind::VertexCredential,
            minted.secret.as_str(),
            minted.quota_project.as_deref(),
            Some(&base_url),
            None,
            Some(&vertex),
        )
        .await
        .expect("404 probe outcome");
        let (stage3, verdict, _) = stage3_preflight_outcome(Some(outcome));
        assert_eq!(stage3.status, StageCheckStatus::Unverified);
        assert_eq!(verdict, "ok");

        // Verify structured stages + 422 wif_stage3_unverified + allow_unverified=true pass-through
        let unverified_resp = WifCandidatePreflightResponse {
            verdict: "ok",
            detail: "Stage 1 & Stage 2 verified (Stage 3 unverified)".to_owned(),
            checked_at: 1,
            stages: WifPreflightStages {
                stage1: WifPreflightStageResult {
                    status: StageCheckStatus::Passed,
                    detail: "ok".to_owned(),
                    summary: None,
                },
                stage2: WifPreflightStageResult {
                    status: StageCheckStatus::Passed,
                    detail: "ok".to_owned(),
                    summary: None,
                },
                stage3,
            },
        };
        let pause_err = finalize_wif_stage3_for_submit(unverified_resp.clone(), false)
            .expect_err("unverified must pause by default");
        assert_eq!(pause_err.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(pause_err.error_code(), "wif_stage3_unverified");
        let pause_http = pause_err.into_response();
        assert_eq!(pause_http.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let passed_verdict = finalize_wif_stage3_for_submit(unverified_resp, true)
            .expect("allow_unverified=true must permit submit");
        assert_eq!(passed_verdict, "wif_stage3_unverified");

        let failed_resp = WifCandidatePreflightResponse {
            verdict: "failed",
            detail: "Audience mismatch".to_owned(),
            checked_at: 1,
            stages: WifPreflightStages {
                stage1: WifPreflightStageResult {
                    status: StageCheckStatus::Passed,
                    detail: "ok".to_owned(),
                    summary: None,
                },
                stage2: WifPreflightStageResult {
                    status: StageCheckStatus::Failed,
                    detail: "Audience mismatch".to_owned(),
                    summary: None,
                },
                stage3: WifPreflightStageResult {
                    status: StageCheckStatus::Skipped,
                    detail: "skipped".to_owned(),
                    summary: None,
                },
            },
        };
        let fail_err = finalize_wif_stage3_for_submit(failed_resp, true)
            .expect_err("stage2 failure must reject even when allow_unverified=true");
        assert_eq!(fail_err.status(), StatusCode::BAD_REQUEST);
        assert_eq!(fail_err.error_code(), "wif_preflight_failed");

        server.abort();
    }
}
