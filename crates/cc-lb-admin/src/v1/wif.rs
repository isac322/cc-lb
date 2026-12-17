use std::sync::Arc;

use axum::{
    Extension, Json,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header::ETAG},
    response::{IntoResponse, Response},
};
use cc_lb_control::AuditPayload;
use cc_lb_domain::{CredentialMode, Provider, UpstreamKind, WifConfig, WifExchangeConfig};
use cc_lb_provider_spi::ProviderWifDescriptor;
use cc_lb_providers::builtin_provider_registry;
use cc_lb_storage_api::{
    StorageError, UpstreamStore, UpstreamWarmupDialectPlugin, UpstreamWifCreate,
    VertexUpstreamConfig, WarmupLane,
};
use cc_lb_wif::Stage2Transport;
use cc_lb_wif_runtime::{
    HardenedHttpsTransport, LocalPlatformTransport, WifRuntimeError, build_two_stage_minter,
    ensure_source_allowed_by_config, validate_wif_base_url,
};
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use super::add_dynamic_rebind_headers;
use super::api_key::preflight::{no_store, validate_base_url_input};
use super::post_commit::{complete_after_commit, rebuild_after_audit_failure};
use super::upstreams::{
    UpstreamError, api_key_details_after_commit, audit_upstream_action, destination_update,
    etag_value, key_handling_response, respond_with_etag, stale_or_conflict, storage_arc,
    upstream_for_write, upstream_response,
};
use crate::AdminState;
use crate::auth::AdminIdentity;

#[derive(Debug, Serialize)]
struct WifRuntimeCapabilities {
    enabled: bool,
    file_roots_configured: bool,
    k8s_token_request_enabled: bool,
    cloud_metadata_enabled: bool,
    spiffe_socket_enabled: bool,
    preflight_supported: bool,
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
    #[serde(default)]
    pub(super) skip_preflight: bool,
}

pub(super) struct CreateWifParams {
    pub(super) name: String,
    pub(super) kind: UpstreamKind,
    pub(super) base_url: Option<String>,
    pub(super) workspace_id: Option<String>,
    pub(super) vertex: Option<VertexUpstreamConfig>,
    pub(super) warmup_enabled: bool,
    pub(super) warmup_dialect_plugin: Option<UpstreamWarmupDialectPlugin>,
    pub(super) wif_config: WifConfig,
    pub(super) skip_preflight: bool,
}

const ALL_UPSTREAM_KINDS: [UpstreamKind; 10] = [
    UpstreamKind::AnthropicApiKey,
    UpstreamKind::AnthropicOauth,
    UpstreamKind::OpenaiApiKey,
    UpstreamKind::OpenaiOauth,
    UpstreamKind::GeminiApiKey,
    UpstreamKind::GeminiOauth,
    UpstreamKind::XaiApiKey,
    UpstreamKind::XaiOauth,
    UpstreamKind::VertexApiKey,
    UpstreamKind::VertexCredential,
];

pub(super) async fn get_upstream_catalog(State(state): State<AdminState>) -> Response {
    let registry = builtin_provider_registry();
    let cfg = &state.config.upstream_wif;
    let wif_runtime = WifRuntimeCapabilities {
        enabled: cfg.enabled,
        file_roots_configured: !cfg.allowed_file_roots.is_empty(),
        k8s_token_request_enabled: cfg.allow_k8s_token_request,
        cloud_metadata_enabled: cfg.allow_cloud_metadata,
        spiffe_socket_enabled: cfg.allow_spiffe_socket,
        preflight_supported: state.lifecycle.is_some(),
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

pub(super) async fn validate_and_preflight_wif(
    state: &AdminState,
    kind: UpstreamKind,
    wif_config: &WifConfig,
    base_url: Option<&Url>,
    skip_preflight: bool,
) -> Result<(), UpstreamError> {
    if !kind.supports_wif() {
        return Err(UpstreamError::InvalidInput {
            field: "kind".to_owned(),
            reason: format!("upstream kind `{}` does not support WIF", kind.as_str()),
        });
    }
    if kind == UpstreamKind::GeminiApiKey {
        return Err(UpstreamError::InvalidInput {
            field: "kind".to_owned(),
            reason: "gemini direct WIF will be enabled in the next release step".to_owned(),
        });
    }
    wif_config
        .validate_for_kind(kind)
        .map_err(|error| UpstreamError::InvalidInput {
            field: "wif_config".to_owned(),
            reason: error.to_string(),
        })?;
    if let Err(error) =
        ensure_source_allowed_by_config(&state.config.upstream_wif, &wif_config.subject_source)
    {
        return Err(UpstreamError::BadRequest {
            error: "wif_policy_disabled",
            detail: error.to_string(),
        });
    }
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
    if !skip_preflight {
        run_wif_live_preflight(state, kind, wif_config).await?;
    }
    Ok(())
}

pub(super) async fn run_wif_live_preflight(
    state: &AdminState,
    kind: UpstreamKind,
    wif_config: &WifConfig,
) -> Result<(), UpstreamError> {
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
    minter
        .mint_wif()
        .await
        .map_err(|error| UpstreamError::BadRequest {
            error: "wif_preflight_failed",
            detail: error.to_string(),
        })?;
    Ok(())
}

fn parse_optional_create_base_url(raw: Option<&str>) -> Result<Option<Url>, UpstreamError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let url = Url::parse(trimmed).map_err(|_| UpstreamError::InvalidInput {
        field: "base_url".to_owned(),
        reason: "base_url must be an absolute http or https URL".to_owned(),
    })?;
    validate_base_url_input(&url)?;
    Ok(Some(url))
}

pub(super) async fn create_wif_upstream(
    state: AdminState,
    identity: AdminIdentity,
    params: CreateWifParams,
) -> Result<Response, UpstreamError> {
    let storage = storage_arc(&state)?;
    let base_url = parse_optional_create_base_url(params.base_url.as_deref())?;
    validate_and_preflight_wif(
        &state,
        params.kind,
        &params.wif_config,
        base_url.as_ref(),
        params.skip_preflight,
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

        let payload = AuditPayload::UpstreamCreate {
            upstream_id: record.id.to_string(),
            kind: record.kind.as_str().to_owned(),
            key_hint: None,
            verdict: Some(
                if params.skip_preflight {
                    "wif_unverified"
                } else {
                    "wif_verified"
                }
                .to_owned(),
            ),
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
            return super::upstreams::credential_body_error(
                rejection,
                "invalid_wif_credential_request",
            );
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
    validate_and_preflight_wif(
        &state,
        current.kind,
        &body.wif_config,
        effective_base_url,
        body.skip_preflight,
    )
    .await?;

    let storage = storage_arc(&state)?;
    let post_commit_tracker = state.post_commit_tracker.clone();
    complete_after_commit(&post_commit_tracker, async move {
        let updated = match UpstreamStore::set_wif_credential_with_destination(
            storage.as_ref(),
            current.id,
            current.revision,
            body.wif_config,
            base_url_update,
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

        let mut fields_changed = vec!["credential_mode", "wif_config"];
        if updated.base_url != current.base_url {
            fields_changed.push("base_url");
        }
        let payload = AuditPayload::UpstreamUpdate {
            upstream_id: updated.id.to_string(),
            fields_changed,
            key_hint: None,
            verdict: Some(
                if body.skip_preflight {
                    "wif_unverified"
                } else {
                    "wif_verified"
                }
                .to_owned(),
            ),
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
