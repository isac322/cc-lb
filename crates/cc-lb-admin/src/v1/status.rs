use std::collections::BTreeMap;

use axum::{
    Extension, Json, extract::State, http::StatusCode, response::IntoResponse, routing::get,
};
use cc_lb_control::ApplyStatus;
use cc_lb_domain::ReplicaIdentity;
use cc_lb_storage_api::principal::Limit;
use cc_lb_storage_api::upstream::UpstreamKind;
use cc_lb_storage_api::{
    PluginChainEntry, PluginRegistryStore, PluginSlotKind, PrincipalKind, PrincipalRecord,
    PrincipalStore, Storage, StorageError, UpstreamRecord, UpstreamStore, WasmRegistryEntry,
};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    AdminState,
    audit::{AdminAuditEvent, record_admin_audit},
    auth::AdminIdentity,
    rbac::routes::ProtectedRouter,
};

const STORE_PAGE_LIMIT: usize = 1000;
const EXPORT_SCHEMA_VERSION: u64 = 1;

pub(crate) fn router() -> ProtectedRouter {
    ProtectedRouter::new()
        .route("/admin/v1/status", get(status))
        .route("/admin/v1/export", get(export))
}

#[derive(Debug, Serialize)]
struct StatusResponse {
    version: &'static str,
    git_sha: &'static str,
    uptime_secs: u64,
    build: BuildInfo,
    replica_id: Option<String>,
    generation: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    public_proxy_url: Option<String>,
    proxy_keys_disabled: bool,
    upstreams: Vec<StatusUpstream>,
}

#[derive(Debug, Serialize)]
struct BuildInfo {
    rust_version: &'static str,
    profile: &'static str,
    target: &'static str,
}

#[derive(Debug, Serialize)]
struct StatusUpstream {
    id: String,
    name: String,
    status: &'static str,
    last_apply_at_unix_secs: u64,
    last_apply_error: Option<String>,
}

#[derive(Debug, Serialize)]
struct ExportResponse {
    exported_at_unix_secs: u64,
    schema_version: u64,
    upstreams: Vec<ExportUpstream>,
    principals: Vec<ExportPrincipal>,
    plugins: ExportPlugins,
}

#[derive(Debug, Serialize)]
struct ExportUpstream {
    name: String,
    kind: UpstreamKind,
    credential_mode: cc_lb_domain::CredentialMode,
    enabled: bool,
    oauth_credentials_present: bool,
    expires_at_unix_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wif_config: Option<cc_lb_domain::WifConfig>,
    revision: u64,
}

#[derive(Debug, Serialize)]
struct ExportPrincipal {
    name: String,
    kind: PrincipalKind,
    allowed_models: Vec<String>,
    default_limits: Vec<Limit>,
    enabled: bool,
    revision: u64,
}

#[derive(Debug, Serialize)]
struct ExportPlugins {
    registry: Vec<ExportRegistryEntry>,
    chains: BTreeMap<String, ExportPrincipalChains>,
    default_chains: ExportPrincipalChains,
}

#[derive(Debug, Serialize)]
struct ExportRegistryEntry {
    sha256_hex: String,
    name: String,
    original_filename: String,
    label: Option<String>,
    size_bytes: u64,
    refcount: i64,
    supported_slots: Vec<String>,
}

#[derive(Debug, Serialize)]
struct ExportPrincipalChains {
    #[serde(rename = "Router")]
    router: Vec<ExportChainEntry>,
    #[serde(rename = "Shape", skip_serializing_if = "Vec::is_empty")]
    shape: Vec<ExportChainEntry>,
}

#[derive(Debug, Serialize)]
struct ExportChainEntry {
    wasm_registry_name: String,
    order: i64,
    config: Value,
}

pub(crate) async fn status(State(state): State<AdminState>) -> axum::response::Response {
    match build_status(&state).await {
        Ok(response) => Json(response).into_response(),
        Err(error) => status_error_response(error),
    }
}

async fn export(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
) -> axum::response::Response {
    match build_export(&state, cc_lb_clock::unix_secs(state.clock.now())).await {
        Ok(response) => {
            let action = "config_export";
            if let Err(error) = record_admin_audit(
                &state,
                AdminAuditEvent {
                    identity: Some(&identity),
                    system_component: None,
                    action,
                    route: "/admin/v1/export",
                    target_principal_id: None,
                    target_upstream: None,
                    api_key_id: None,
                    status: StatusCode::OK.as_u16(),
                    payload: Some(json!({})),
                },
            )
            .await
            {
                tracing::error!(error = %error, action, "admin audit write failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": "audit_write_failed" })),
                )
                    .into_response();
            }
            Json(response).into_response()
        }
        Err(error) => status_error_response(error),
    }
}

async fn build_status(state: &AdminState) -> Result<StatusResponse, StatusError> {
    let storage = storage(state)?;
    let view = state.dynamic_view.load();
    let upstream_records = all_upstreams(storage).await?;
    let mut upstreams = if state.dynamic_view_rebinder.is_none()
        && view.upstream_status_snapshot.entries.is_empty()
    {
        upstream_records
            .into_iter()
            .filter(|record| record.deleted_at_unix_secs.is_none())
            .map(|record| {
                let (status, last_apply_error) = if !record.enabled {
                    ("disabled", record.last_apply_error)
                } else if record.last_apply_error.is_some() {
                    ("error", record.last_apply_error)
                } else if let Err(message) = cc_lb_control::validate_upstream(&record, &state.aead)
                {
                    ("error", Some(message))
                } else if record.credential_mode == cc_lb_domain::CredentialMode::Wif {
                    let wif_err = record
                        .wif_config
                        .as_ref()
                        .ok_or_else(|| "WIF upstream missing wif_config".to_owned())
                        .and_then(|wif| {
                            cc_lb_wif_runtime::resolve_wif_config(
                                record.kind,
                                wif,
                                &state.config.upstream_wif,
                            )
                            .map_err(|error| error.to_string())?;
                            cc_lb_wif_runtime::validate_wif_base_url(
                                record.kind,
                                record.base_url.as_ref(),
                                &state.config.upstream_wif.allowed_upstream_hosts,
                            )
                            .map_err(|error| error.to_string())
                        });
                    match wif_err {
                        Ok(()) => ("active", None),
                        Err(message) => ("error", Some(message)),
                    }
                } else {
                    ("active", None)
                };
                StatusUpstream {
                    id: record.id.to_string(),
                    name: record.name,
                    status,
                    last_apply_at_unix_secs: record
                        .last_apply_at_unix_secs
                        .unwrap_or(record.updated_at_unix_secs),
                    last_apply_error,
                }
            })
            .collect::<Vec<_>>()
    } else {
        let upstreams_by_name = upstream_records
            .iter()
            .map(|record| (record.name.clone(), record.id.to_string()))
            .collect::<BTreeMap<_, _>>();
        view.upstream_status_snapshot
            .entries
            .iter()
            .map(|(name, entry)| StatusUpstream {
                id: upstreams_by_name.get(name).cloned().unwrap_or_default(),
                name: name.clone(),
                status: apply_status_label(entry.status),
                last_apply_at_unix_secs: entry.last_apply_at_unix_secs,
                last_apply_error: entry.last_apply_error.clone(),
            })
            .collect::<Vec<_>>()
    };
    upstreams.sort_by(|left, right| left.name.cmp(&right.name));

    let replica_identity = state
        .lifecycle
        .as_ref()
        .and_then(|ports| ports.replica_identity.clone());

    Ok(StatusResponse {
        version: env!("CARGO_PKG_VERSION"),
        git_sha: state.build.git_sha,
        uptime_secs: state.start_time.elapsed().as_secs(),
        build: build_info(state),
        replica_id: replica_identity.map(replica_id),
        generation: view.generation,
        public_proxy_url: state.config.listener.normalized_public_proxy_url(),
        proxy_keys_disabled: state.config.proxy_keys.disabled,
        upstreams,
    })
}

async fn build_export(
    state: &AdminState,
    exported_at_unix_secs: u64,
) -> Result<ExportResponse, StatusError> {
    let storage = storage(state)?;
    let upstreams = all_upstreams(storage).await?;
    let principals = all_principals(storage).await?;
    let registry = all_registry(storage).await?;
    let registry_export = export_registry(storage, &registry).await?;
    let registry_by_id = registry
        .iter()
        .map(|entry| (entry.id, entry.name.clone()))
        .collect::<BTreeMap<_, _>>();
    let chains = export_chains(storage, &principals, &registry_by_id).await?;
    let default_chains = export_default_chains(storage, &registry_by_id).await?;

    Ok(ExportResponse {
        exported_at_unix_secs,
        schema_version: EXPORT_SCHEMA_VERSION,
        upstreams: upstreams.into_iter().map(export_upstream).collect(),
        principals: principals.into_iter().map(export_principal).collect(),
        plugins: ExportPlugins {
            registry: registry_export,
            chains,
            default_chains,
        },
    })
}

fn storage(state: &AdminState) -> Result<&dyn Storage, StatusError> {
    state
        .storage
        .as_deref()
        .ok_or(StatusError::StorageUnavailable)
}

async fn all_upstreams(storage: &dyn Storage) -> Result<Vec<UpstreamRecord>, StorageError> {
    let mut all = Vec::new();
    let mut after = None;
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
    all.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(all)
}

async fn all_principals(storage: &dyn Storage) -> Result<Vec<PrincipalRecord>, StorageError> {
    let mut all = Vec::new();
    let mut offset = 0;
    loop {
        let page = PrincipalStore::list(storage, offset, STORE_PAGE_LIMIT, false).await?;
        if page.is_empty() {
            break;
        }
        offset += page.len();
        let page_len = page.len();
        all.extend(page);
        if page_len < STORE_PAGE_LIMIT {
            break;
        }
    }
    all.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(all)
}

async fn all_registry(storage: &dyn Storage) -> Result<Vec<WasmRegistryEntry>, StorageError> {
    let mut all = Vec::new();
    let mut after = None;
    loop {
        let page = PluginRegistryStore::list_registry(storage, after, STORE_PAGE_LIMIT).await?;
        if page.is_empty() {
            break;
        }
        after = page.last().map(|entry| entry.id);
        let page_len = page.len();
        all.extend(page);
        if page_len < STORE_PAGE_LIMIT {
            break;
        }
    }
    all.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(all)
}

async fn export_chains(
    storage: &dyn Storage,
    principals: &[PrincipalRecord],
    registry_by_id: &BTreeMap<uuid::Uuid, String>,
) -> Result<BTreeMap<String, ExportPrincipalChains>, StorageError> {
    let mut chains = BTreeMap::new();
    for principal in principals {
        let router = storage
            .list_chain_for_principal(principal.id, PluginSlotKind::Router)
            .await?;
        let shape = storage
            .list_chain_for_principal(principal.id, PluginSlotKind::Shape)
            .await?;
        if router.is_empty() && shape.is_empty() {
            continue;
        }
        chains.insert(
            principal.name.clone(),
            ExportPrincipalChains {
                router: export_chain_entries(router, registry_by_id),
                shape: export_chain_entries(shape, registry_by_id),
            },
        );
    }
    Ok(chains)
}

async fn export_default_chains(
    storage: &dyn Storage,
    registry_by_id: &BTreeMap<uuid::Uuid, String>,
) -> Result<ExportPrincipalChains, StorageError> {
    let router = storage
        .list_default_principal_chain(PluginSlotKind::Router)
        .await?;
    let shape = storage
        .list_default_principal_chain(PluginSlotKind::Shape)
        .await?;
    Ok(ExportPrincipalChains {
        router: export_default_chain_entries(router, registry_by_id),
        shape: export_default_chain_entries(shape, registry_by_id),
    })
}

fn export_default_chain_entries(
    entries: Vec<cc_lb_storage_api::DefaultPrincipalPluginChainEntry>,
    registry_by_id: &BTreeMap<uuid::Uuid, String>,
) -> Vec<ExportChainEntry> {
    let mut exported = entries
        .into_iter()
        .map(|entry| ExportChainEntry {
            wasm_registry_name: registry_by_id
                .get(&entry.wasm_registry_id)
                .cloned()
                .unwrap_or_default(),
            order: entry.order,
            config: normalize_json(entry.config),
        })
        .collect::<Vec<_>>();
    exported.sort_by_key(|entry| entry.order);
    exported
}

fn export_chain_entries(
    entries: Vec<PluginChainEntry>,
    registry_by_id: &BTreeMap<uuid::Uuid, String>,
) -> Vec<ExportChainEntry> {
    let mut exported = entries
        .into_iter()
        .map(|entry| ExportChainEntry {
            wasm_registry_name: registry_by_id
                .get(&entry.wasm_registry_id)
                .cloned()
                .unwrap_or_default(),
            order: entry.order,
            config: normalize_json(entry.config),
        })
        .collect::<Vec<_>>();
    exported.sort_by_key(|entry| entry.order);
    exported
}

fn export_upstream(record: UpstreamRecord) -> ExportUpstream {
    ExportUpstream {
        name: record.name,
        kind: record.kind,
        credential_mode: record.credential_mode,
        enabled: record.enabled,
        oauth_credentials_present: record.oauth_credentials.is_some(),
        // UpstreamRecord does not expose OAuth expiry as plaintext metadata; do not decrypt it here.
        expires_at_unix_secs: None,
        wif_config: record.wif_config,
        revision: record.revision,
    }
}

fn export_principal(record: PrincipalRecord) -> ExportPrincipal {
    ExportPrincipal {
        name: record.name,
        kind: record.kind,
        allowed_models: record.allowed_models,
        default_limits: record.default_limits,
        enabled: record.enabled,
        revision: record.revision,
    }
}

async fn export_registry(
    storage: &dyn Storage,
    registry: &[WasmRegistryEntry],
) -> Result<Vec<ExportRegistryEntry>, StorageError> {
    let mut exported = Vec::with_capacity(registry.len());
    for entry in registry {
        let size_bytes = storage
            .get_blob_bytes(entry.sha256)
            .await?
            .map(|bytes| bytes.len() as u64)
            .unwrap_or(0);
        exported.push(export_registry_entry(entry.clone(), size_bytes));
    }
    Ok(exported)
}

fn export_registry_entry(entry: WasmRegistryEntry, size_bytes: u64) -> ExportRegistryEntry {
    ExportRegistryEntry {
        sha256_hex: hex::encode(entry.sha256),
        name: entry.name,
        original_filename: entry.original_filename,
        label: entry.label,
        size_bytes,
        refcount: entry.refcount,
        supported_slots: entry
            .supported_slots
            .into_iter()
            .map(|slot| slot.as_str().to_owned())
            .collect(),
    }
}

fn build_info(state: &AdminState) -> BuildInfo {
    BuildInfo {
        rust_version: state.build.rustc,
        profile: state.build.profile,
        target: state.build.target,
    }
}

fn replica_id(identity: ReplicaIdentity) -> String {
    identity.id.to_string()
}

fn apply_status_label(status: ApplyStatus) -> &'static str {
    match status {
        ApplyStatus::Active => "active",
        ApplyStatus::Disabled => "disabled",
        ApplyStatus::Error => "error",
    }
}

fn normalize_json(value: Value) -> Value {
    match value {
        Value::Object(object) => {
            let sorted = object
                .into_iter()
                .map(|(key, value)| {
                    let normalized = if sensitive_key(&key) {
                        Value::String("[REDACTED]".to_owned())
                    } else {
                        normalize_json(value)
                    };
                    (key, normalized)
                })
                .collect::<BTreeMap<_, _>>();
            json!(sorted)
        }
        Value::Array(values) => Value::Array(values.into_iter().map(normalize_json).collect()),
        other => other,
    }
}

fn sensitive_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    key.contains("secret") || key.contains("token") || key.contains("password")
}

fn status_error_response(error: StatusError) -> axum::response::Response {
    match error {
        StatusError::StorageUnavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "storage_unavailable" })),
        )
            .into_response(),
        StatusError::Storage(source) => {
            tracing::error!(error = %source, "admin v1 status storage operation failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "storage_error" })),
            )
                .into_response()
        }
    }
}

#[derive(Debug)]
enum StatusError {
    StorageUnavailable,
    Storage(StorageError),
}

impl From<StorageError> for StatusError {
    fn from(error: StorageError) -> Self {
        Self::Storage(error)
    }
}
