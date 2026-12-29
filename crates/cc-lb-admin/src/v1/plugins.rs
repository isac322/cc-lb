use std::{io, sync::Arc};

use axum::{
    Json,
    extract::{Extension, Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::IntoResponse,
    routing::{get, post, put},
};
use cc_lb_control::AuditPayload;
use cc_lb_plugin_wire::metadata::HookMetadata;
use cc_lb_storage_api::{
    BUILTIN_SUBSCRIPTION_PREFERENCE_ID, DefaultPrincipalPluginChainEntry,
    DefaultPrincipalPluginChainPositionInput, PluginChainConflictReason, PluginChainEntry,
    PluginChainEntryInput, PluginMetadata, PluginSlotKind, PrincipalStore,
    ReplaceDefaultPrincipalShapeInput, Storage, StorageError, WasmRegistryEntry,
    WasmRegistryReference, WasmRegistryReferenceFingerprint,
    sparse_order::{self, ChainInsertPosition, OrderError},
    validate_plugin_chain_config,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::add_dynamic_rebind_headers;
use super::post_commit::{PostCommitAborted, complete_after_commit, rebuild_after_audit_failure};
use super::wasm_cache::wasm_cache_path;
use crate::{
    AdminState,
    audit::{AdminAuditEvent, record_admin_audit},
    auth::AdminIdentity,
    rbac::routes::ProtectedRouter,
    routes::validation_failed,
};

const DEFAULT_LIMIT: usize = 100;
const MAX_LIMIT: usize = 1000;

pub(crate) fn router() -> ProtectedRouter {
    ProtectedRouter::new()
        .route("/admin/v1/plugins/registry", get(list_registry))
        .route(
            "/admin/v1/plugins/registry/{id}/references",
            get(get_registry_references),
        )
        .route(
            "/admin/v1/plugins/registry/{id}",
            get(get_registry)
                .patch(patch_registry)
                .delete(delete_registry),
        )
        .route(
            "/admin/v1/plugins/registry/{id}/delete-with-references",
            post(delete_registry_with_references),
        )
        .route(
            "/admin/v1/principals/{principal_id}/plugin-chain",
            get(list_chain).post(insert_chain),
        )
        .route(
            "/admin/v1/principals/{principal_id}/plugin-chain/reorder",
            post(reorder_chain),
        )
        .route(
            "/admin/v1/plugin-chain-entries/{id}",
            get(get_chain).delete(delete_chain),
        )
        .route(
            "/admin/v1/plugins/default-chains",
            get(list_default_chain).post(insert_default_chain),
        )
        .route(
            "/admin/v1/plugins/default-chains/shape",
            put(replace_default_shape),
        )
        .route(
            "/admin/v1/plugins/default-chains/reorder",
            post(reorder_default_chain),
        )
        .route(
            "/admin/v1/plugins/default-chain-entries/{id}",
            get(get_default_chain).delete(delete_default_chain),
        )
}

#[derive(Debug, Deserialize)]
struct RegistryQuery {
    after: Option<Uuid>,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct SlotQuery {
    slot: PluginSlotKind,
}

/// Fields of [`RegistryEntryResponse`] that PATCH accepts back with their
/// stored value only.
const REGISTRY_READ_ONLY_FIELDS: [&str; 14] = [
    "id",
    "sha256_hex",
    "name",
    "original_filename",
    "version",
    "size_bytes",
    "uploaded_at_unix_secs",
    "kind",
    "description",
    "usage",
    "hook_metadata",
    "is_builtin",
    "metadata",
    "supported_slots",
];

/// Fields of [`RegistryEntryResponse`] that PATCH accepts back with any value:
/// they change without a new revision, or this version computes them. For
/// `revision` itself, `If-Match` decides.
const REGISTRY_IGNORED_FIELDS: [&str; 5] = [
    "refcount",
    "revision",
    "supported_providers",
    "provider_hooks",
    "provider_hook_credential_kinds",
];

#[derive(Debug, Deserialize)]
struct PatchRegistryBody {
    /// Required. `null` clears the label.
    #[serde(default, deserialize_with = "deserialize_present_nullable")]
    label: Option<Option<String>>,
    #[serde(flatten)]
    rest: serde_json::Map<String, Value>,
}

#[derive(Debug, Deserialize)]
struct DeleteRegistryQuery {
    cascade: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InsertChainBody {
    slot: PluginSlotKind,
    wasm_registry_id: Uuid,
    config: Option<Value>,
    position: Option<Position>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Position {
    Named(String),
    Before { before: Uuid },
    After { after: Uuid },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InsertDefaultChainBody {
    slot: PluginSlotKind,
    wasm_registry_id: Uuid,
    config: Option<Value>,
    position: Option<Position>,
}

fn deserialize_present_nullable<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplaceDefaultShapeBody {
    expected_entry_id: Option<Uuid>,
    expected_revision: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_present_nullable")]
    wasm_registry_id: Option<Option<Uuid>>,
    config: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReorderBody {
    entries: Vec<ReorderEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReorderEntry {
    id: Uuid,
    order: i64,
    expected_revision: u64,
}

enum IfMatchError {
    Missing,
    Malformed,
}

#[derive(Debug, Serialize)]
struct RegistryListResponse {
    entries: Vec<RegistryEntryResponse>,
}

#[derive(Debug, Serialize)]
struct RegistryEntryResponse {
    id: Uuid,
    sha256_hex: String,
    name: String,
    original_filename: String,
    version: Option<String>,
    label: Option<String>,
    size_bytes: u64,
    refcount: i64,
    revision: u64,
    uploaded_at_unix_secs: u64,
    kind: String,
    description: String,
    usage: String,
    hook_metadata: std::collections::BTreeMap<String, HookMetadata>,
    is_builtin: bool,
    metadata: Option<PluginMetadata>,
    supported_slots: Vec<String>,
    supported_providers: Vec<String>,
    provider_hooks: std::collections::BTreeMap<String, Vec<String>>,
    provider_hook_credential_kinds:
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, Vec<String>>>,
}

#[derive(Debug, Serialize)]
struct RegistryReferencesResponse {
    registry: RegistryEntryResponse,
    refcount: i64,
    reference_fingerprint: String,
    references: Vec<WasmRegistryReference>,
}

#[derive(Debug, Serialize)]
struct RegistryCascadeDeleteResponse {
    deleted: RegistryEntryResponse,
    reference_fingerprint: String,
    removed_references: Vec<WasmRegistryReference>,
}

#[derive(Debug, Serialize)]
struct ChainListResponse {
    entries: Vec<PluginChainEntry>,
}

#[derive(Debug, Serialize)]
struct DefaultChainListResponse {
    entries: Vec<DefaultPrincipalPluginChainEntry>,
}

#[derive(Debug, Serialize)]
struct DefaultShapeReplaceResponse {
    entry: Option<DefaultPrincipalPluginChainEntry>,
}

struct PluginChainAuditMetadata {
    wasm_registry_id: String,
    sha256_hex: String,
    supported_slots: Vec<String>,
}

async fn list_registry(
    State(state): State<AdminState>,
    Query(query): Query<RegistryQuery>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT);
    let storage_entries = match all_registry_entries(storage).await {
        Ok(entries) => entries,
        Err(error) => return storage_error(error),
    };
    let mut all = storage_entries;
    if !all
        .iter()
        .any(|entry| entry.id == BUILTIN_SUBSCRIPTION_PREFERENCE_ID)
    {
        all.push(WasmRegistryEntry::builtin_subscription_preference(0));
    }
    all.sort_by_key(|entry| entry.id);
    let total = all.len();
    let start = query
        .after
        .and_then(|id| {
            all.iter()
                .position(|entry| entry.id == id)
                .map(|idx| idx + 1)
        })
        .unwrap_or(0);
    let page = all.into_iter().skip(start).take(limit).collect::<Vec<_>>();
    let mut entries = Vec::with_capacity(page.len());
    for entry in page {
        let size_bytes = match registry_size_bytes(storage, entry.sha256).await {
            Ok(size_bytes) => size_bytes,
            Err(error) => return storage_error(error),
        };
        entries.push(registry_response(entry, size_bytes));
    }
    let mut headers = HeaderMap::new();
    insert_header(&mut headers, "x-total-count", &total.to_string());
    (headers, Json(RegistryListResponse { entries })).into_response()
}

async fn get_registry(
    State(state): State<AdminState>,
    Path(id): Path<Uuid>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    match storage.get_registry_entry_by_id(id).await {
        Ok(Some(entry)) => registry_with_etag(storage, entry).await,
        Ok(None) => error(StatusCode::NOT_FOUND, "unknown_registry_entry"),
        Err(error) => storage_error(error),
    }
}

/// Refuses a value that PATCH does not write and that differs from the stored
/// one. A missing or changed entry is left to the update, which writes only at
/// `expected_revision`, the revision compared here.
async fn refuse_changed_read_only_field(
    storage: &dyn Storage,
    id: Uuid,
    expected_revision: u64,
    sent: &serde_json::Map<String, Value>,
) -> Option<axum::response::Response> {
    let read_only: Vec<_> = sent
        .iter()
        .filter(|(field, value)| {
            REGISTRY_READ_ONLY_FIELDS.contains(&field.as_str()) && !value.is_null()
        })
        .collect();
    if read_only.is_empty() {
        return None;
    }
    let entry = match storage.get_registry_entry_by_id(id).await {
        Ok(entry) => entry.filter(|entry| entry.revision == expected_revision)?,
        Err(error) => return Some(storage_error(error)),
    };
    let size_bytes = match registry_size_bytes(storage, entry.sha256).await {
        Ok(size_bytes) => size_bytes,
        Err(error) => return Some(storage_error(error)),
    };
    let stored = json!(registry_response(entry, size_bytes));
    let (field, _) = read_only
        .into_iter()
        .find(|(field, value)| stored[field.as_str()] != **value)?;
    Some(validation_failed(
        StatusCode::UNPROCESSABLE_ENTITY,
        &format!("read-only field `{field}` cannot be changed"),
    ))
}

async fn patch_registry(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<PatchRegistryBody>,
) -> axum::response::Response {
    if let Some(field) = body.rest.keys().find(|field| {
        !REGISTRY_READ_ONLY_FIELDS.contains(&field.as_str())
            && !REGISTRY_IGNORED_FIELDS.contains(&field.as_str())
    }) {
        return validation_failed(
            StatusCode::UNPROCESSABLE_ENTITY,
            &format!("unknown field `{field}`"),
        );
    }
    let Some(label) = body.label else {
        return validation_failed(
            StatusCode::UNPROCESSABLE_ENTITY,
            "missing field `label`; send null to clear it",
        );
    };
    let Some(expected_revision) = if_match_revision(&headers) else {
        return error(StatusCode::PRECONDITION_REQUIRED, "if_match_required");
    };
    let Some(storage_handle) = state.storage.clone() else {
        return storage_unavailable();
    };
    if id == BUILTIN_SUBSCRIPTION_PREFERENCE_ID {
        return builtin_plugin_immutable();
    }
    if let Some(refusal) =
        refuse_changed_read_only_field(&*storage_handle, id, expected_revision, &body.rest).await
    {
        return refusal;
    }
    match storage_handle
        .update_registry_label(id, expected_revision, label)
        .await
    {
        Ok(entry) => {
            let state = state.clone();
            let post_commit_tracker = state.post_commit_tracker.clone();
            let storage_handle = Arc::clone(&storage_handle);
            finish_after_commit(&post_commit_tracker, async move {
                let wasm_registry_id = entry.id.to_string();
                let audit_payload = json!({
                    "wasm_registry_id": wasm_registry_id,
                    "label": entry.label,
                });
                let payload = AuditPayload::PluginRegistryLabelUpdate {
                    wasm_registry_id,
                    label: entry.label.clone(),
                };
                let action = payload.to_string();
                let route = format!("/admin/v1/plugins/registry/{id}");
                if let Some(response) = audit_committed_change(
                    &state,
                    AdminAuditEvent {
                        identity: Some(&identity),
                        system_component: None,
                        action: &action,
                        route: &route,
                        target_principal_id: None,
                        target_upstream: None,
                        api_key_id: None,
                        status: StatusCode::OK.as_u16(),
                        payload: Some(audit_payload),
                    },
                )
                .await
                {
                    return response;
                }
                let mut response = registry_with_etag(&*storage_handle, entry).await;
                add_dynamic_rebind_headers(&mut response, &state).await;
                response
            })
            .await
        }
        Err(error) => storage_mutation_error(error),
    }
}

async fn get_registry_references(
    State(state): State<AdminState>,
    Path(id): Path<Uuid>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let entry = match storage.get_registry_entry_by_id(id).await {
        Ok(Some(entry)) => entry,
        Ok(None) => return error(StatusCode::NOT_FOUND, "unknown_registry_entry"),
        Err(error) => return storage_error(error),
    };
    let size_bytes = match registry_size_bytes(storage, entry.sha256).await {
        Ok(size_bytes) => size_bytes,
        Err(error) => return storage_error(error),
    };
    let references = match storage.list_registry_references(id).await {
        Ok(references) => references,
        Err(error) => return storage_error(error),
    };
    let reference_fingerprint = fingerprint_hex(&references.fingerprint);
    Json(RegistryReferencesResponse {
        refcount: entry.refcount,
        registry: registry_response(entry, size_bytes),
        reference_fingerprint,
        references: references.references,
    })
    .into_response()
}

async fn delete_registry(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Path(id): Path<Uuid>,
    Query(query): Query<DeleteRegistryQuery>,
    headers: HeaderMap,
) -> axum::response::Response {
    if query.cascade.as_deref() == Some("references") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_cascade",
                "detail": "Use POST /admin/v1/plugins/registry/{id}/delete-with-references"
            })),
        )
            .into_response();
    }
    let Some(expected_revision) = if_match_revision(&headers) else {
        return error(StatusCode::PRECONDITION_REQUIRED, "if_match_required");
    };
    let Some(storage_handle) = state.storage.clone() else {
        return storage_unavailable();
    };
    if id == BUILTIN_SUBSCRIPTION_PREFERENCE_ID {
        return builtin_plugin_immutable();
    }
    match storage_handle
        .delete_registry_entry(id, expected_revision)
        .await
    {
        Ok(Some(deleted)) => {
            let state = state.clone();
            let post_commit_tracker = state.post_commit_tracker.clone();
            finish_after_commit(&post_commit_tracker, async move {
                remove_wasm_cache_file(&state, deleted.sha256).await;
                let payload = AuditPayload::PluginRegistryDelete {
                    sha256: hex::encode(deleted.sha256),
                };
                let action = payload.to_string();
                let route = format!("/admin/v1/plugins/registry/{id}");
                if let Some(response) = audit_committed_change(
                    &state,
                    AdminAuditEvent {
                        identity: Some(&identity),
                        system_component: None,
                        action: &action,
                        route: &route,
                        target_principal_id: None,
                        target_upstream: None,
                        api_key_id: None,
                        status: StatusCode::NO_CONTENT.as_u16(),
                        payload: None,
                    },
                )
                .await
                {
                    return response;
                }
                let mut response = StatusCode::NO_CONTENT.into_response();
                add_dynamic_rebind_headers(&mut response, &state).await;
                response
            })
            .await
        }
        Ok(None) => error(StatusCode::NOT_FOUND, "unknown_registry_entry"),
        Err(StorageError::PluginRegistryReferenced { id }) => plugin_registry_referenced(id),
        Err(StorageError::StalePluginRegistryRevision { current }) => stale_revision(current),
        Err(error) => storage_mutation_error(error),
    }
}

async fn delete_registry_with_references(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> axum::response::Response {
    let Some(expected_revision) = if_match_revision(&headers) else {
        return error(StatusCode::PRECONDITION_REQUIRED, "if_match_required");
    };
    let Some(storage_handle) = state.storage.clone() else {
        return storage_unavailable();
    };
    if id == BUILTIN_SUBSCRIPTION_PREFERENCE_ID {
        return builtin_plugin_immutable();
    }
    let Some(fingerprint) = reference_fingerprint_header(&headers) else {
        return error(
            StatusCode::PRECONDITION_REQUIRED,
            "reference_fingerprint_required",
        );
    };
    match storage_handle
        .cascade_delete_registry_entry(id, expected_revision, fingerprint)
        .await
    {
        Ok(Some(deleted)) => {
            let post_commit_tracker = state.post_commit_tracker.clone();
            finish_after_commit(&post_commit_tracker, async move {
                let size_bytes =
                    match registry_size_bytes(&*storage_handle, deleted.entry.sha256).await {
                        Ok(size_bytes) => size_bytes,
                        Err(error) => return post_commit_storage_error(&state, error).await,
                    };
                remove_wasm_cache_file(&state, deleted.entry.sha256).await;
                let payload = AuditPayload::PluginRegistryDelete {
                    sha256: hex::encode(deleted.entry.sha256),
                };
                let action = payload.to_string();
                let route = format!("/admin/v1/plugins/registry/{id}/delete-with-references");
                if let Some(response) = audit_committed_change(
                    &state,
                    AdminAuditEvent {
                        identity: Some(&identity),
                        system_component: None,
                        action: &action,
                        route: &route,
                        target_principal_id: None,
                        target_upstream: None,
                        api_key_id: None,
                        status: StatusCode::OK.as_u16(),
                        payload: None,
                    },
                )
                .await
                {
                    return response;
                }
                let reference_fingerprint = fingerprint_hex(
                    &WasmRegistryReferenceFingerprint::from_references(&deleted.references),
                );
                let mut response = Json(RegistryCascadeDeleteResponse {
                    deleted: registry_response(deleted.entry, size_bytes),
                    reference_fingerprint,
                    removed_references: deleted.references,
                })
                .into_response();
                add_dynamic_rebind_headers(&mut response, &state).await;
                response
            })
            .await
        }
        Ok(None) => error(StatusCode::NOT_FOUND, "unknown_registry_entry"),
        Err(StorageError::StalePluginRegistryRevision { current }) => stale_revision(current),
        Err(StorageError::StalePluginRegistryReferences) => references_changed(),
        Err(error) => storage_mutation_error(error),
    }
}

async fn list_chain(
    State(state): State<AdminState>,
    Path(principal_id): Path<Uuid>,
    Query(query): Query<SlotQuery>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    match storage
        .list_chain_for_principal(principal_id, query.slot)
        .await
    {
        Ok(entries) => Json(ChainListResponse { entries }).into_response(),
        Err(error) => storage_error(error),
    }
}

async fn insert_chain(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Path(principal_id): Path<Uuid>,
    Json(body): Json<InsertChainBody>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let slot = body.slot;
    let audit_metadata = match storage
        .get_registry_entry_by_id(body.wasm_registry_id)
        .await
    {
        Ok(Some(entry)) => {
            if !entry.supported_slots.contains(&slot) {
                return unsupported_slot(&entry.name, slot);
            }
            Some(plugin_chain_audit_metadata(&entry))
        }
        Ok(None) => None,
        Err(error) => return storage_error(error),
    };
    let existing = match storage.list_chain_for_principal(principal_id, slot).await {
        Ok(entries) => entries,
        Err(error) => return storage_error(error),
    };
    let order = match compute_order_from_pairs(
        &existing
            .iter()
            .map(|entry| (entry.id, entry.order))
            .collect::<Vec<_>>(),
        body.position.as_ref(),
    ) {
        Ok(order) => order,
        Err(response) => return *response,
    };
    let config = body.config.unwrap_or_else(|| json!({}));
    if let Err(err) = validate_plugin_chain_config(&config) {
        return storage_error(err);
    }
    let input = PluginChainEntryInput {
        principal_id,
        slot,
        order,
        wasm_registry_id: body.wasm_registry_id,
        config,
    };
    match storage.insert_chain_entry(input).await {
        Ok(entry) => {
            let state = state.clone();
            let post_commit_tracker = state.post_commit_tracker.clone();
            finish_after_commit(&post_commit_tracker, async move {
                let audit_metadata = audit_metadata
                    .unwrap_or_else(|| empty_plugin_chain_audit_metadata(entry.wasm_registry_id));
                let target_principal_id = principal_id.to_string();
                let payload = AuditPayload::PluginChainUpdate {
                    principal_id: target_principal_id.clone(),
                    slots_changed: vec![slot.as_str()],
                    wasm_registry_id: audit_metadata.wasm_registry_id,
                    sha256_hex: audit_metadata.sha256_hex,
                    supported_slots: audit_metadata.supported_slots,
                };
                let action = payload.to_string();
                let route = format!("/admin/v1/principals/{principal_id}/plugin-chain");
                if let Some(response) = audit_committed_change(
                    &state,
                    AdminAuditEvent {
                        identity: Some(&identity),
                        system_component: None,
                        action: &action,
                        route: &route,
                        target_principal_id: Some(&target_principal_id),
                        target_upstream: None,
                        api_key_id: None,
                        status: StatusCode::CREATED.as_u16(),
                        payload: None,
                    },
                )
                .await
                {
                    return response;
                }
                let mut headers = HeaderMap::new();
                insert_header(
                    &mut headers,
                    header::LOCATION,
                    &format!("/admin/v1/plugin-chain-entries/{}", entry.id),
                );
                insert_header(&mut headers, header::ETAG, &etag(entry.revision));
                let mut response = (StatusCode::CREATED, headers, Json(entry)).into_response();
                add_dynamic_rebind_headers(&mut response, &state).await;
                response
            })
            .await
        }
        Err(StorageError::PrincipalNotFound { id }) => unknown_principal(id),
        Err(StorageError::PluginChainConflict {
            reason: PluginChainConflictReason::InvalidOrderGap,
        }) => invalid_order(),
        Err(StorageError::PluginChainConflict {
            reason: PluginChainConflictReason::SlotIsSingleton { existing_entry_id },
        }) if slot == PluginSlotKind::Shape => slot_singleton(existing_entry_id),
        Err(StorageError::PluginChainConflict {
            reason: PluginChainConflictReason::UnsupportedSlot,
        }) => unsupported_slot_conflict(slot),
        Err(StorageError::PluginRegistryNotFound { .. }) => {
            error(StatusCode::NOT_FOUND, "unknown_registry_entry")
        }
        Err(error) => storage_error(error),
    }
}

async fn get_chain(
    State(state): State<AdminState>,
    Path(id): Path<Uuid>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    match find_chain_entry(storage, id).await {
        Ok(Some(entry)) => chain_with_etag(entry),
        Ok(None) => error(StatusCode::NOT_FOUND, "unknown_plugin_chain_entry"),
        Err(error) => storage_error(error),
    }
}

async fn reorder_chain(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Path(principal_id): Path<Uuid>,
    Json(body): Json<ReorderBody>,
) -> axum::response::Response {
    let Some(storage_handle) = state.storage.clone() else {
        return storage_unavailable();
    };
    let storage: &dyn Storage = &*storage_handle;
    let orders = body
        .entries
        .iter()
        .map(|entry| entry.order)
        .collect::<Vec<_>>();
    if sparse_order::needs_rebalance(&orders) {
        return needs_rebalance();
    }
    let (slot, existing) = match infer_reorder_chain(storage, principal_id, &body.entries).await {
        Ok(result) => result,
        Err(response) => return *response,
    };
    if let Err(response) = revalidate_chain_registry_slots(storage, principal_id, &existing).await {
        return *response;
    }
    let new_orders = body
        .entries
        .into_iter()
        .map(|entry| (entry.id, entry.order, entry.expected_revision))
        .collect();
    match storage.reorder_chain(principal_id, slot, new_orders).await {
        Ok(entries) => {
            let state = state.clone();
            let post_commit_tracker = state.post_commit_tracker.clone();
            let storage_handle = Arc::clone(&storage_handle);
            finish_after_commit(&post_commit_tracker, async move {
                let audit_metadata =
                    match first_plugin_chain_audit_metadata(&*storage_handle, &entries).await {
                        Ok(metadata) => metadata,
                        Err(error) => return post_commit_storage_error(&state, error).await,
                    };
                let target_principal_id = principal_id.to_string();
                let payload = AuditPayload::PluginChainUpdate {
                    principal_id: target_principal_id.clone(),
                    slots_changed: vec![slot.as_str()],
                    wasm_registry_id: audit_metadata.wasm_registry_id,
                    sha256_hex: audit_metadata.sha256_hex,
                    supported_slots: audit_metadata.supported_slots,
                };
                let action = payload.to_string();
                let route = format!("/admin/v1/principals/{principal_id}/plugin-chain/reorder");
                if let Some(response) = audit_committed_change(
                    &state,
                    AdminAuditEvent {
                        identity: Some(&identity),
                        system_component: None,
                        action: &action,
                        route: &route,
                        target_principal_id: Some(&target_principal_id),
                        target_upstream: None,
                        api_key_id: None,
                        status: StatusCode::OK.as_u16(),
                        payload: None,
                    },
                )
                .await
                {
                    return response;
                }
                let mut response = Json(ChainListResponse { entries }).into_response();
                add_dynamic_rebind_headers(&mut response, &state).await;
                response
            })
            .await
        }
        Err(StorageError::PluginChainConflict {
            reason: PluginChainConflictReason::InvalidOrderGap,
        }) => invalid_order(),
        Err(error) => storage_mutation_error(error),
    }
}

async fn delete_chain(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> axum::response::Response {
    let expected_revision = match required_if_match_revision(&headers) {
        Ok(revision) => revision,
        Err(IfMatchError::Missing) => {
            return error(StatusCode::PRECONDITION_REQUIRED, "if_match_required");
        }
        Err(IfMatchError::Malformed) => return error(StatusCode::BAD_REQUEST, "invalid_if_match"),
    };
    let Some(storage_handle) = state.storage.clone() else {
        return storage_unavailable();
    };
    match storage_handle
        .delete_chain_entry(id, expected_revision)
        .await
    {
        Ok(Some(entry)) => {
            let state = state.clone();
            let post_commit_tracker = state.post_commit_tracker.clone();
            let storage_handle = Arc::clone(&storage_handle);
            finish_after_commit(&post_commit_tracker, async move {
                let audit_metadata = match fetch_plugin_chain_audit_metadata(
                    &*storage_handle,
                    entry.wasm_registry_id,
                )
                .await
                {
                    Ok(metadata) => metadata,
                    Err(error) => return post_commit_storage_error(&state, error).await,
                };
                let target_principal_id = entry.principal_id.to_string();
                let payload = AuditPayload::PluginChainUpdate {
                    principal_id: target_principal_id.clone(),
                    slots_changed: vec![entry.slot.as_str()],
                    wasm_registry_id: audit_metadata.wasm_registry_id,
                    sha256_hex: audit_metadata.sha256_hex,
                    supported_slots: audit_metadata.supported_slots,
                };
                let action = payload.to_string();
                let route = format!("/admin/v1/plugin-chain-entries/{id}");
                if let Some(response) = audit_committed_change(
                    &state,
                    AdminAuditEvent {
                        identity: Some(&identity),
                        system_component: None,
                        action: &action,
                        route: &route,
                        target_principal_id: Some(&target_principal_id),
                        target_upstream: None,
                        api_key_id: None,
                        status: StatusCode::NO_CONTENT.as_u16(),
                        payload: None,
                    },
                )
                .await
                {
                    return response;
                }
                let mut response = StatusCode::NO_CONTENT.into_response();
                add_dynamic_rebind_headers(&mut response, &state).await;
                response
            })
            .await
        }
        Ok(None) => error(StatusCode::NOT_FOUND, "unknown_plugin_chain_entry"),
        Err(StorageError::StalePluginChainRevision { current }) => stale_revision(current),
        Err(error) => storage_error(error),
    }
}

async fn list_default_chain(
    State(state): State<AdminState>,
    Query(query): Query<SlotQuery>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    match storage.list_default_principal_chain(query.slot).await {
        Ok(entries) => Json(DefaultChainListResponse { entries }).into_response(),
        Err(error) => storage_error(error),
    }
}

async fn insert_default_chain(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Json(body): Json<InsertDefaultChainBody>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let slot = body.slot;
    let audit_metadata = match storage
        .get_registry_entry_by_id(body.wasm_registry_id)
        .await
    {
        Ok(Some(entry)) => {
            if !entry.supported_slots.contains(&slot) {
                return unsupported_slot(&entry.name, slot);
            }
            plugin_chain_audit_metadata(&entry)
        }
        Ok(None) => return error(StatusCode::NOT_FOUND, "unknown_registry_entry"),
        Err(error) => return storage_error(error),
    };
    let position = match parse_insert_position(body.position.as_ref()) {
        Ok(position) => position,
        Err(response) => return *response,
    };
    let config = body.config.unwrap_or_else(|| json!({}));
    if let Err(err) = validate_plugin_chain_config(&config) {
        return storage_error(err);
    }
    let input = DefaultPrincipalPluginChainPositionInput {
        slot,
        wasm_registry_id: body.wasm_registry_id,
        config,
        position,
    };
    match storage.insert_default_principal_chain_entry_at(input).await {
        Ok(entry) => {
            let state = state.clone();
            let post_commit_tracker = state.post_commit_tracker.clone();
            let audit_event_payload = json!({
                "operation": "insert",
                "slot": slot.as_str(),
                "entry_id": entry.id,
                "wasm_registry_id": entry.wasm_registry_id,
            });
            finish_after_commit(&post_commit_tracker, async move {
                let payload = AuditPayload::DefaultPrincipalPluginChainUpdate {
                    slots_changed: vec![slot.as_str()],
                    wasm_registry_id: audit_metadata.wasm_registry_id,
                    sha256_hex: audit_metadata.sha256_hex,
                    supported_slots: audit_metadata.supported_slots,
                };
                let action = payload.to_string();
                let route = "/admin/v1/plugins/default-chains";
                if let Some(response) = audit_committed_change(
                    &state,
                    AdminAuditEvent {
                        identity: Some(&identity),
                        system_component: None,
                        action: &action,
                        route,
                        target_principal_id: None,
                        target_upstream: None,
                        api_key_id: None,
                        status: StatusCode::CREATED.as_u16(),
                        payload: Some(audit_event_payload),
                    },
                )
                .await
                {
                    return response;
                }
                let mut headers = HeaderMap::new();
                insert_header(
                    &mut headers,
                    header::LOCATION,
                    &format!("/admin/v1/plugins/default-chain-entries/{}", entry.id),
                );
                insert_header(&mut headers, header::ETAG, &etag(entry.revision));
                let mut response = (StatusCode::CREATED, headers, Json(entry)).into_response();
                add_dynamic_rebind_headers(&mut response, &state).await;
                response
            })
            .await
        }
        Err(StorageError::InvalidInput {
            ref field,
            ref reason,
        }) if field == "position" => error(StatusCode::BAD_REQUEST, reason),
        Err(StorageError::PluginChainConflict {
            reason: PluginChainConflictReason::NeedsRebalance,
        }) => needs_rebalance(),
        Err(StorageError::PluginChainConflict {
            reason: PluginChainConflictReason::InvalidOrderGap,
        }) => invalid_order(),
        Err(StorageError::PluginChainConflict {
            reason: PluginChainConflictReason::RouterDepthExceeded { max_depth },
        }) => router_depth_exceeded(max_depth),
        Err(StorageError::PluginChainConflict {
            reason: PluginChainConflictReason::UnsupportedSlot,
        }) => unsupported_slot_conflict(slot),
        Err(StorageError::PluginChainConflict {
            reason: PluginChainConflictReason::DuplicateBuiltinEntry { existing_entry_id },
        }) => duplicate_builtin_entry(existing_entry_id),
        Err(StorageError::PluginChainConflict {
            reason: PluginChainConflictReason::SlotIsSingleton { existing_entry_id },
        }) if slot == PluginSlotKind::Shape => slot_singleton(existing_entry_id),
        Err(StorageError::PluginRegistryNotFound { .. }) => {
            error(StatusCode::NOT_FOUND, "unknown_registry_entry")
        }
        Err(error) => storage_error(error),
    }
}

async fn replace_default_shape(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Json(body): Json<ReplaceDefaultShapeBody>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let Some(wasm_registry_id) = body.wasm_registry_id else {
        return error(StatusCode::BAD_REQUEST, "missing_wasm_registry_id");
    };
    if body.expected_entry_id.is_some() != body.expected_revision.is_some() {
        return error(StatusCode::BAD_REQUEST, "invalid_replace_precondition");
    }
    let audit_metadata = match wasm_registry_id {
        Some(wasm_registry_id) => match storage.get_registry_entry_by_id(wasm_registry_id).await {
            Ok(Some(entry)) => {
                if !entry.supported_slots.contains(&PluginSlotKind::Shape) {
                    return unsupported_slot(&entry.name, PluginSlotKind::Shape);
                }
                plugin_chain_audit_metadata(&entry)
            }
            Ok(None) => return error(StatusCode::NOT_FOUND, "unknown_registry_entry"),
            Err(error) => return storage_error(error),
        },
        None => empty_plugin_chain_audit_metadata(Uuid::nil()),
    };
    let config = body.config.unwrap_or_else(|| json!({}));
    if let Err(err) = validate_plugin_chain_config(&config) {
        return storage_error(err);
    }
    let operation = if wasm_registry_id.is_none() {
        "clear"
    } else if body.expected_entry_id.is_some() {
        "replace"
    } else {
        "set"
    };
    let input = ReplaceDefaultPrincipalShapeInput {
        expected_entry_id: body.expected_entry_id,
        expected_revision: body.expected_revision,
        wasm_registry_id,
        config,
    };
    match storage.replace_default_principal_shape(input).await {
        Ok(entry) => {
            let state = state.clone();
            let post_commit_tracker = state.post_commit_tracker.clone();
            let audit_event_payload = json!({
                "operation": operation,
                "slot": PluginSlotKind::Shape.as_str(),
                "previous_entry_id": body.expected_entry_id,
                "entry_id": entry.as_ref().map(|item| item.id),
                "wasm_registry_id": entry.as_ref().map(|item| item.wasm_registry_id),
            });
            finish_after_commit(&post_commit_tracker, async move {
                let payload = AuditPayload::DefaultPrincipalPluginChainUpdate {
                    slots_changed: vec![PluginSlotKind::Shape.as_str()],
                    wasm_registry_id: audit_metadata.wasm_registry_id,
                    sha256_hex: audit_metadata.sha256_hex,
                    supported_slots: audit_metadata.supported_slots,
                };
                let action = payload.to_string();
                let route = "/admin/v1/plugins/default-chains/shape";
                if let Some(response) = audit_committed_change(
                    &state,
                    AdminAuditEvent {
                        identity: Some(&identity),
                        system_component: None,
                        action: &action,
                        route,
                        target_principal_id: None,
                        target_upstream: None,
                        api_key_id: None,
                        status: StatusCode::OK.as_u16(),
                        payload: Some(audit_event_payload),
                    },
                )
                .await
                {
                    return response;
                }
                let mut headers = HeaderMap::new();
                if let Some(ref created) = entry {
                    insert_header(&mut headers, header::ETAG, &etag(created.revision));
                }
                let mut response = (
                    StatusCode::OK,
                    headers,
                    Json(DefaultShapeReplaceResponse { entry }),
                )
                    .into_response();
                add_dynamic_rebind_headers(&mut response, &state).await;
                response
            })
            .await
        }
        Err(StorageError::StalePluginChainRevision { current }) => stale_revision(current),
        Err(StorageError::PluginChainConflict {
            reason: PluginChainConflictReason::UnsupportedSlot,
        }) => unsupported_slot_conflict(PluginSlotKind::Shape),
        Err(StorageError::PluginChainConflict {
            reason: PluginChainConflictReason::SlotIsSingleton { existing_entry_id },
        }) => slot_singleton(existing_entry_id),
        Err(StorageError::PluginRegistryNotFound { .. }) => {
            error(StatusCode::NOT_FOUND, "unknown_registry_entry")
        }
        Err(error) => storage_error(error),
    }
}

async fn get_default_chain(
    State(state): State<AdminState>,
    Path(id): Path<Uuid>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    match storage.get_default_principal_chain_entry(id).await {
        Ok(Some(entry)) => default_chain_with_etag(entry),
        Ok(None) => error(StatusCode::NOT_FOUND, "unknown_default_plugin_chain_entry"),
        Err(error) => storage_error(error),
    }
}

async fn reorder_default_chain(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Json(body): Json<ReorderBody>,
) -> axum::response::Response {
    let Some(storage_handle) = state.storage.clone() else {
        return storage_unavailable();
    };
    let storage: &dyn Storage = &*storage_handle;
    let orders = body
        .entries
        .iter()
        .map(|entry| entry.order)
        .collect::<Vec<_>>();
    if sparse_order::needs_rebalance(&orders) {
        return needs_rebalance();
    }
    let (slot, existing) = match infer_default_reorder_chain(storage, &body.entries).await {
        Ok(result) => result,
        Err(response) => return *response,
    };
    if let Err(response) = revalidate_default_chain_registry_slots(storage, &existing).await {
        return *response;
    }
    let new_orders = body
        .entries
        .into_iter()
        .map(|entry| (entry.id, entry.order, entry.expected_revision))
        .collect();
    match storage
        .reorder_default_principal_chain(slot, new_orders)
        .await
    {
        Ok(entries) => {
            let state = state.clone();
            let post_commit_tracker = state.post_commit_tracker.clone();
            let storage_handle = Arc::clone(&storage_handle);
            let audit_event_payload = json!({
                "operation": "reorder",
                "slot": slot.as_str(),
                "entry_ids": entries.iter().map(|entry| entry.id).collect::<Vec<_>>(),
            });
            finish_after_commit(&post_commit_tracker, async move {
                let audit_metadata = match entries.first() {
                    Some(first) => {
                        match fetch_plugin_chain_audit_metadata(
                            &*storage_handle,
                            first.wasm_registry_id,
                        )
                        .await
                        {
                            Ok(metadata) => metadata,
                            Err(error) => return post_commit_storage_error(&state, error).await,
                        }
                    }
                    None => empty_plugin_chain_audit_metadata(Uuid::nil()),
                };
                let payload = AuditPayload::DefaultPrincipalPluginChainUpdate {
                    slots_changed: vec![slot.as_str()],
                    wasm_registry_id: audit_metadata.wasm_registry_id,
                    sha256_hex: audit_metadata.sha256_hex,
                    supported_slots: audit_metadata.supported_slots,
                };
                let action = payload.to_string();
                let route = "/admin/v1/plugins/default-chains/reorder";
                if let Some(response) = audit_committed_change(
                    &state,
                    AdminAuditEvent {
                        identity: Some(&identity),
                        system_component: None,
                        action: &action,
                        route,
                        target_principal_id: None,
                        target_upstream: None,
                        api_key_id: None,
                        status: StatusCode::OK.as_u16(),
                        payload: Some(audit_event_payload),
                    },
                )
                .await
                {
                    return response;
                }
                let mut response = Json(DefaultChainListResponse { entries }).into_response();
                add_dynamic_rebind_headers(&mut response, &state).await;
                response
            })
            .await
        }
        Err(StorageError::PluginChainConflict {
            reason: PluginChainConflictReason::InvalidOrderGap,
        }) => invalid_order(),
        Err(error) => storage_mutation_error(error),
    }
}

async fn delete_default_chain(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> axum::response::Response {
    let expected_revision = match required_if_match_revision(&headers) {
        Ok(revision) => revision,
        Err(IfMatchError::Missing) => {
            return error(StatusCode::PRECONDITION_REQUIRED, "if_match_required");
        }
        Err(IfMatchError::Malformed) => return error(StatusCode::BAD_REQUEST, "invalid_if_match"),
    };
    let Some(storage_handle) = state.storage.clone() else {
        return storage_unavailable();
    };
    match storage_handle
        .delete_default_principal_chain_entry(id, expected_revision)
        .await
    {
        Ok(Some(entry)) => {
            let state = state.clone();
            let post_commit_tracker = state.post_commit_tracker.clone();
            let storage_handle = Arc::clone(&storage_handle);
            let audit_event_payload = json!({
                "operation": "delete",
                "slot": entry.slot.as_str(),
                "entry_id": entry.id,
                "wasm_registry_id": entry.wasm_registry_id,
            });
            finish_after_commit(&post_commit_tracker, async move {
                let audit_metadata = match fetch_plugin_chain_audit_metadata(
                    &*storage_handle,
                    entry.wasm_registry_id,
                )
                .await
                {
                    Ok(metadata) => metadata,
                    Err(error) => return post_commit_storage_error(&state, error).await,
                };
                let payload = AuditPayload::DefaultPrincipalPluginChainUpdate {
                    slots_changed: vec![entry.slot.as_str()],
                    wasm_registry_id: audit_metadata.wasm_registry_id,
                    sha256_hex: audit_metadata.sha256_hex,
                    supported_slots: audit_metadata.supported_slots,
                };
                let action = payload.to_string();
                let route = format!("/admin/v1/plugins/default-chain-entries/{id}");
                if let Some(response) = audit_committed_change(
                    &state,
                    AdminAuditEvent {
                        identity: Some(&identity),
                        system_component: None,
                        action: &action,
                        route: &route,
                        target_principal_id: None,
                        target_upstream: None,
                        api_key_id: None,
                        status: StatusCode::NO_CONTENT.as_u16(),
                        payload: Some(audit_event_payload),
                    },
                )
                .await
                {
                    return response;
                }
                let mut response = StatusCode::NO_CONTENT.into_response();
                add_dynamic_rebind_headers(&mut response, &state).await;
                response
            })
            .await
        }
        Ok(None) => error(StatusCode::NOT_FOUND, "unknown_default_plugin_chain_entry"),
        Err(StorageError::StalePluginChainRevision { current }) => stale_revision(current),
        Err(error) => storage_error(error),
    }
}

async fn all_registry_entries(
    storage: &dyn Storage,
) -> Result<Vec<WasmRegistryEntry>, StorageError> {
    let mut all = Vec::new();
    let mut after = None;
    loop {
        let page = storage.list_registry(after, DEFAULT_LIMIT).await?;
        if page.is_empty() {
            break;
        }
        after = page.last().map(|entry| entry.id);
        all.extend(page);
    }
    Ok(all)
}

async fn find_chain_entry(
    storage: &dyn Storage,
    id: Uuid,
) -> Result<Option<PluginChainEntry>, StorageError> {
    let mut offset = 0;
    loop {
        let principals = PrincipalStore::list(storage, offset, DEFAULT_LIMIT, true).await?;
        if principals.is_empty() {
            return Ok(None);
        }
        offset += principals.len();
        for principal in principals {
            for slot in [PluginSlotKind::Router, PluginSlotKind::Shape] {
                let entries = storage.list_chain_for_principal(principal.id, slot).await?;
                if let Some(entry) = entries.into_iter().find(|entry| entry.id == id) {
                    return Ok(Some(entry));
                }
            }
        }
    }
}

fn registry_entry_unsupported_slot(
    registry_entry: &WasmRegistryEntry,
    slot: PluginSlotKind,
) -> bool {
    !registry_entry.is_builtin && !registry_entry.supported_slots.contains(&slot)
}

async fn infer_reorder_chain(
    storage: &dyn Storage,
    principal_id: Uuid,
    entries: &[ReorderEntry],
) -> Result<(PluginSlotKind, Vec<PluginChainEntry>), Box<axum::response::Response>> {
    for slot in [PluginSlotKind::Router, PluginSlotKind::Shape] {
        let chain = storage
            .list_chain_for_principal(principal_id, slot)
            .await
            .map_err(|error| Box::new(storage_error(error)))?;
        if entries
            .iter()
            .all(|entry| chain.iter().any(|candidate| candidate.id == entry.id))
        {
            return Ok((slot, chain));
        }
    }
    Err(Box::new(error(
        StatusCode::BAD_REQUEST,
        "entry_not_in_chain",
    )))
}

async fn revalidate_chain_registry_slots(
    storage: &dyn Storage,
    principal_id: Uuid,
    entries: &[PluginChainEntry],
) -> Result<(), Box<axum::response::Response>> {
    for entry in entries {
        match storage
            .get_registry_entry_by_id(entry.wasm_registry_id)
            .await
        {
            Ok(Some(registry_entry)) => {
                if registry_entry_unsupported_slot(&registry_entry, entry.slot) {
                    return Err(Box::new(chain_drift_detected(
                        principal_id,
                        entry.wasm_registry_id,
                        entry.slot,
                        &registry_entry,
                    )));
                }
            }
            Ok(None) => {}
            Err(error) => return Err(Box::new(storage_error(error))),
        }
    }
    Ok(())
}

async fn infer_default_reorder_chain(
    storage: &dyn Storage,
    entries: &[ReorderEntry],
) -> Result<(PluginSlotKind, Vec<DefaultPrincipalPluginChainEntry>), Box<axum::response::Response>>
{
    for slot in [PluginSlotKind::Router, PluginSlotKind::Shape] {
        let chain = storage
            .list_default_principal_chain(slot)
            .await
            .map_err(|error| Box::new(storage_error(error)))?;
        if entries
            .iter()
            .all(|entry| chain.iter().any(|candidate| candidate.id == entry.id))
        {
            return Ok((slot, chain));
        }
    }
    Err(Box::new(error(
        StatusCode::BAD_REQUEST,
        "entry_not_in_chain",
    )))
}

async fn revalidate_default_chain_registry_slots(
    storage: &dyn Storage,
    entries: &[DefaultPrincipalPluginChainEntry],
) -> Result<(), Box<axum::response::Response>> {
    for entry in entries {
        match storage
            .get_registry_entry_by_id(entry.wasm_registry_id)
            .await
        {
            Ok(Some(registry_entry)) => {
                if registry_entry_unsupported_slot(&registry_entry, entry.slot) {
                    return Err(Box::new(chain_drift_detected(
                        Uuid::nil(),
                        entry.wasm_registry_id,
                        entry.slot,
                        &registry_entry,
                    )));
                }
            }
            Ok(None) => {}
            Err(error) => return Err(Box::new(storage_error(error))),
        }
    }
    Ok(())
}

fn parse_insert_position(
    position: Option<&Position>,
) -> Result<Option<ChainInsertPosition>, Box<axum::response::Response>> {
    match position {
        None => Ok(None),
        Some(Position::Named(value)) if value == "last" => Ok(Some(ChainInsertPosition::Last)),
        Some(Position::Named(value)) if value == "first" => Ok(Some(ChainInsertPosition::First)),
        Some(Position::Before { before }) => Ok(Some(ChainInsertPosition::Before(*before))),
        Some(Position::After { after }) => Ok(Some(ChainInsertPosition::After(*after))),
        Some(Position::Named(_)) => {
            Err(Box::new(error(StatusCode::BAD_REQUEST, "invalid_position")))
        }
    }
}

fn compute_order_from_pairs(
    entries: &[(Uuid, i64)],
    position: Option<&Position>,
) -> Result<i64, Box<axum::response::Response>> {
    let parsed = parse_insert_position(position)?;
    sparse_order::compute_insert_order(entries, parsed.as_ref()).map_err(|err| match err {
        OrderError::UnknownBeforeEntry => {
            Box::new(error(StatusCode::BAD_REQUEST, "unknown_before_entry"))
        }
        OrderError::UnknownAfterEntry => {
            Box::new(error(StatusCode::BAD_REQUEST, "unknown_after_entry"))
        }
        OrderError::NeedsRebalance => Box::new(needs_rebalance()),
    })
}

async fn registry_with_etag(
    storage: &dyn Storage,
    entry: WasmRegistryEntry,
) -> axum::response::Response {
    let size_bytes = match registry_size_bytes(storage, entry.sha256).await {
        Ok(size_bytes) => size_bytes,
        Err(error) => return storage_error(error),
    };
    let mut headers = HeaderMap::new();
    insert_header(&mut headers, header::ETAG, &etag(entry.revision));
    (headers, Json(registry_response(entry, size_bytes))).into_response()
}

fn chain_with_etag(entry: PluginChainEntry) -> axum::response::Response {
    let mut headers = HeaderMap::new();
    insert_header(&mut headers, header::ETAG, &etag(entry.revision));
    (headers, Json(entry)).into_response()
}

fn default_chain_with_etag(entry: DefaultPrincipalPluginChainEntry) -> axum::response::Response {
    let mut headers = HeaderMap::new();
    insert_header(&mut headers, header::ETAG, &etag(entry.revision));
    (headers, Json(entry)).into_response()
}

async fn registry_size_bytes(storage: &dyn Storage, sha256: [u8; 32]) -> Result<u64, StorageError> {
    Ok(storage
        .get_blob_bytes(sha256)
        .await?
        .map(|bytes| bytes.len() as u64)
        .unwrap_or(0))
}

fn registry_response(entry: WasmRegistryEntry, size_bytes: u64) -> RegistryEntryResponse {
    let supported_slots = supported_slot_strings(&entry.supported_slots);
    let provider_hooks = if entry.id == BUILTIN_SUBSCRIPTION_PREFERENCE_ID {
        cc_lb_domain::BUILTIN_SUBSCRIPTION_PREFERENCE_SUPPORTED_PROVIDERS
            .into_iter()
            .map(|provider| (provider.as_str().to_owned(), vec!["filter".to_owned()]))
            .collect()
    } else {
        provider_hooks(&entry.hook_metadata)
    };
    let supported_providers = provider_hooks.keys().cloned().collect();
    let provider_hook_credential_kinds = provider_hook_credential_kinds(&provider_hooks);
    RegistryEntryResponse {
        id: entry.id,
        sha256_hex: hex::encode(entry.sha256),
        name: entry.name,
        original_filename: entry.original_filename,
        version: entry.version,
        label: entry.label,
        size_bytes,
        refcount: entry.refcount,
        revision: entry.revision,
        uploaded_at_unix_secs: entry.uploaded_at_unix_secs,
        kind: entry.kind,
        description: entry.description,
        usage: entry.usage,
        hook_metadata: entry.hook_metadata,
        is_builtin: entry.is_builtin,
        metadata: entry.metadata,
        supported_slots,
        supported_providers,
        provider_hooks,
        provider_hook_credential_kinds,
    }
}

fn provider_hook_credential_kinds(
    provider_hooks: &std::collections::BTreeMap<String, Vec<String>>,
) -> std::collections::BTreeMap<String, std::collections::BTreeMap<String, Vec<String>>> {
    provider_hooks
        .iter()
        .map(|(provider, hooks)| {
            let mut by_hook = std::collections::BTreeMap::new();
            for hook in hooks {
                let kinds = if hook == "shape_envelope_gemini" && provider == "gemini" {
                    vec!["gemini_oauth".to_owned()]
                } else {
                    match provider.as_str() {
                        "anthropic" => {
                            vec!["anthropic_api_key".to_owned(), "anthropic_oauth".to_owned()]
                        }
                        "openai" => vec!["openai_api_key".to_owned(), "openai_oauth".to_owned()],
                        "xai" => vec!["xai_api_key".to_owned(), "xai_oauth".to_owned()],
                        "muse" => vec!["muse_api_key".to_owned(), "muse_oauth".to_owned()],
                        "gemini" => vec![
                            "gemini_api_key".to_owned(),
                            "gemini_oauth".to_owned(),
                            "vertex_api_key".to_owned(),
                            "vertex_credential".to_owned(),
                        ],
                        _ => Vec::new(),
                    }
                };
                by_hook.insert(hook.clone(), kinds);
            }
            (provider.clone(), by_hook)
        })
        .collect()
}

fn provider_hooks(
    hooks: &std::collections::BTreeMap<String, HookMetadata>,
) -> std::collections::BTreeMap<String, Vec<String>> {
    use cc_lb_plugin_wire::schema::HookKind;
    let mut providers: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for name in hooks.keys() {
        let Some((hook, provider)) = HookKind::parse_entrypoint(name) else {
            continue;
        };
        providers
            .entry(provider.as_str().to_owned())
            .or_default()
            .push(hook.as_str().to_owned());
    }
    for hooks in providers.values_mut() {
        hooks.sort();
        hooks.dedup();
    }
    providers
}

async fn fetch_plugin_chain_audit_metadata(
    storage: &dyn Storage,
    wasm_registry_id: Uuid,
) -> Result<PluginChainAuditMetadata, StorageError> {
    let Some(entry) = storage.get_registry_entry_by_id(wasm_registry_id).await? else {
        return Ok(empty_plugin_chain_audit_metadata(wasm_registry_id));
    };
    Ok(plugin_chain_audit_metadata(&entry))
}

async fn first_plugin_chain_audit_metadata(
    storage: &dyn Storage,
    entries: &[PluginChainEntry],
) -> Result<PluginChainAuditMetadata, StorageError> {
    let Some(entry) = entries.first() else {
        return Ok(empty_plugin_chain_audit_metadata(Uuid::nil()));
    };
    fetch_plugin_chain_audit_metadata(storage, entry.wasm_registry_id).await
}

fn plugin_chain_audit_metadata(entry: &WasmRegistryEntry) -> PluginChainAuditMetadata {
    PluginChainAuditMetadata {
        wasm_registry_id: entry.id.to_string(),
        sha256_hex: hex::encode(entry.sha256),
        supported_slots: supported_slot_strings(&entry.supported_slots),
    }
}

fn empty_plugin_chain_audit_metadata(wasm_registry_id: Uuid) -> PluginChainAuditMetadata {
    PluginChainAuditMetadata {
        wasm_registry_id: wasm_registry_id.to_string(),
        sha256_hex: String::new(),
        supported_slots: Vec::new(),
    }
}

fn supported_slot_strings(slots: &[PluginSlotKind]) -> Vec<String> {
    slots.iter().map(|slot| slot.as_str().to_owned()).collect()
}

fn if_match_revision(headers: &HeaderMap) -> Option<u64> {
    let value = headers.get(header::IF_MATCH)?.to_str().ok()?.trim();
    parse_revision(value)
}

fn reference_fingerprint_header(headers: &HeaderMap) -> Option<WasmRegistryReferenceFingerprint> {
    let value = headers
        .get("x-reference-fingerprint")?
        .to_str()
        .ok()?
        .trim();
    let bytes = hex::decode(value).ok()?;
    let bytes: [u8; 32] = bytes.try_into().ok()?;
    Some(WasmRegistryReferenceFingerprint::from_bytes(bytes))
}

fn fingerprint_hex(fingerprint: &WasmRegistryReferenceFingerprint) -> String {
    hex::encode(fingerprint.as_bytes())
}

fn required_if_match_revision(headers: &HeaderMap) -> Result<u64, IfMatchError> {
    let Some(value) = headers.get(header::IF_MATCH) else {
        return Err(IfMatchError::Missing);
    };
    value
        .to_str()
        .ok()
        .and_then(parse_revision)
        .ok_or(IfMatchError::Malformed)
}

fn parse_revision(value: &str) -> Option<u64> {
    let trimmed = value.trim();
    if let Some(inner) = trimmed
        .strip_prefix("W/\"")
        .and_then(|v| v.strip_suffix('"'))
    {
        return inner.parse().ok();
    }
    if let Some(inner) = trimmed.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        return inner.parse().ok();
    }
    trimmed.parse().ok()
}

fn etag(revision: u64) -> String {
    format!("W/\"{revision}\"")
}

fn insert_header(
    headers: &mut HeaderMap,
    name: impl axum::http::header::IntoHeaderName,
    value: &str,
) {
    if let Ok(value) = HeaderValue::from_str(value) {
        headers.insert(name, value);
    }
}

fn needs_rebalance() -> axum::response::Response {
    (
        StatusCode::CONFLICT,
        Json(json!({ "error": "needs_rebalance", "hint": "call /reorder to rebalance first" })),
    )
        .into_response()
}

fn storage_mutation_error(error: StorageError) -> axum::response::Response {
    match error {
        StorageError::StalePluginRegistryRevision { current }
        | StorageError::StalePluginChainRevision { current } => stale_revision(current),
        StorageError::PluginRegistryReferenced { id } => plugin_registry_referenced(id),
        StorageError::PluginChainConflict {
            reason: PluginChainConflictReason::InvalidOrderGap,
        } => invalid_order(),
        StorageError::PluginChainConflict {
            reason: PluginChainConflictReason::SlotIsSingleton { existing_entry_id },
        } => slot_singleton(existing_entry_id),
        error => storage_error(error),
    }
}

async fn remove_wasm_cache_file(state: &AdminState, sha256: [u8; 32]) {
    let sha256_hex = hex::encode(sha256);
    let cache_path = wasm_cache_path(state, &sha256_hex);
    match tokio::fs::remove_file(&cache_path).await {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(%error, path = %cache_path.display(), sha256 = %sha256_hex, "failed to remove wasm cache file after registry delete")
        }
    }
}

fn builtin_plugin_immutable() -> axum::response::Response {
    (
        StatusCode::CONFLICT,
        Json(json!({ "error": "builtin_plugin_immutable" })),
    )
        .into_response()
}

fn plugin_registry_referenced(id: String) -> axum::response::Response {
    (
        StatusCode::CONFLICT,
        Json(json!({ "error": "plugin_registry_referenced", "id": id })),
    )
        .into_response()
}

fn stale_revision(current: u64) -> axum::response::Response {
    (
        StatusCode::PRECONDITION_FAILED,
        Json(json!({ "error": "stale_revision", "current": current })),
    )
        .into_response()
}

fn references_changed() -> axum::response::Response {
    (
        StatusCode::CONFLICT,
        Json(json!({ "error": "references_changed" })),
    )
        .into_response()
}

fn unknown_principal(id: String) -> axum::response::Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "unknown_principal", "id": id })),
    )
        .into_response()
}

fn invalid_order() -> axum::response::Response {
    (
        StatusCode::CONFLICT,
        Json(json!({ "error": "invalid_order" })),
    )
        .into_response()
}

fn slot_singleton(existing_entry_id: Uuid) -> axum::response::Response {
    (
        StatusCode::CONFLICT,
        Json(json!({
            "error": "slot_singleton",
            "existing_entry_id": existing_entry_id.to_string()
        })),
    )
        .into_response()
}

fn chain_drift_detected(
    principal_id: Uuid,
    wasm_registry_id: Uuid,
    slot: PluginSlotKind,
    registry_entry: &WasmRegistryEntry,
) -> axum::response::Response {
    (
        StatusCode::CONFLICT,
        Json(json!({
            "error": "chain_drift_detected",
            "principal_id": principal_id,
            "wasm_registry_id": wasm_registry_id,
            "chain_slot": slot.as_str(),
            "supported_slots": supported_slot_strings(&registry_entry.supported_slots),
        })),
    )
        .into_response()
}

fn unsupported_slot(plugin_name: &str, slot: PluginSlotKind) -> axum::response::Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "error": "unsupported_slot",
            "plugin_name": plugin_name,
            "slot": slot.as_str(),
        })),
    )
        .into_response()
}

fn unsupported_slot_conflict(slot: PluginSlotKind) -> axum::response::Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "error": "unsupported_slot",
            "slot": slot.as_str(),
        })),
    )
        .into_response()
}

fn router_depth_exceeded(max_depth: usize) -> axum::response::Response {
    (
        StatusCode::CONFLICT,
        Json(json!({
            "error": "router_chain_depth_exceeded",
            "max_depth": max_depth,
        })),
    )
        .into_response()
}

fn duplicate_builtin_entry(existing_entry_id: Uuid) -> axum::response::Response {
    (
        StatusCode::CONFLICT,
        Json(json!({
            "error": "duplicate_builtin_entry",
            "existing_entry_id": existing_entry_id.to_string(),
        })),
    )
        .into_response()
}

fn storage_error(storage_error: StorageError) -> axum::response::Response {
    match storage_error {
        StorageError::Conflict { message } => (
            StatusCode::CONFLICT,
            Json(json!({ "error": "storage_conflict", "message": message })),
        )
            .into_response(),
        StorageError::InvalidInput { field, reason } => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_input", "field": field, "reason": reason })),
        )
            .into_response(),
        source => {
            tracing::error!(error = %source, "admin v1 plugin storage operation failed");
            error(StatusCode::INTERNAL_SERVER_ERROR, "storage_error")
        }
    }
}

fn storage_unavailable() -> axum::response::Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(header::RETRY_AFTER, "1")],
        Json(json!({ "error": "storage_unavailable" })),
    )
        .into_response()
}

fn error(status: StatusCode, code: &str) -> axum::response::Response {
    (status, Json(json!({ "error": code }))).into_response()
}

fn audit_write_failed(storage_error: StorageError, action: &str) -> axum::response::Response {
    tracing::error!(error = %storage_error, action, "admin audit write failed");
    error(StatusCode::INTERNAL_SERVER_ERROR, "audit_write_failed")
}

/// Finishes a committed mutation on a task that a dropped request cannot cancel.
async fn finish_after_commit<F>(
    tracker: &cc_lb_control::PostCommitTracker,
    continuation: F,
) -> axum::response::Response
where
    F: Future<Output = axum::response::Response> + Send + 'static,
{
    match complete_after_commit(tracker, continuation).await {
        Ok(response) => response,
        Err(PostCommitAborted) => error(StatusCode::INTERNAL_SERVER_ERROR, "storage_error"),
    }
}

/// Appends the audit row for a committed routing-relevant change. When the
/// write fails, the serving view is still rebuilt from committed storage and
/// the unchanged audit-failure response is returned as `Some`.
async fn audit_committed_change(
    state: &AdminState,
    event: AdminAuditEvent<'_>,
) -> Option<axum::response::Response> {
    let action = event.action;
    match record_admin_audit(state, event).await {
        Ok(()) => None,
        Err(error) => {
            let response = audit_write_failed(error, action);
            rebuild_after_audit_failure(state).await;
            Some(response)
        }
    }
}

/// Returns the error of a failed post-commit read after rebuilding the serving
/// view, because the domain change it follows has already committed.
async fn post_commit_storage_error(
    state: &AdminState,
    storage_error_value: StorageError,
) -> axum::response::Response {
    let response = storage_error(storage_error_value);
    if let Err(error) = super::apply_dynamic_view_after_mutation(state).await {
        tracing::error!(
            error = %error,
            "admin v1 dynamic view rebind deferred after post-commit storage error"
        );
    }
    response
}

#[cfg(test)]
mod provider_capability_tests {
    use super::*;

    /// A field that joins the response must also be accepted by PATCH.
    #[test]
    fn registry_patch_names_every_field_of_the_response() {
        let entry = WasmRegistryEntry::builtin_subscription_preference(0);
        let response = json!(registry_response(entry, 0));
        let mut named: Vec<_> = REGISTRY_READ_ONLY_FIELDS
            .into_iter()
            .chain(REGISTRY_IGNORED_FIELDS)
            .chain(["label"])
            .collect();
        named.sort_unstable();
        let returned: Vec<_> = response.as_object().unwrap().keys().collect();
        assert_eq!(named, returned);
    }

    #[test]
    fn registry_capabilities_map_qualified_hooks_to_their_provider() {
        let metadata = cc_lb_plugin_wire::metadata::PluginMetadata::parse(br#"{
            "name":"test","version":"1","description":"test","usage":"test",
            "hooks":{
                "shape_anthropic":{"wire_version":2,"description":"Anthropic","usage":"test","mode":"active"},
                "transform_response_openai":{"wire_version":2,"description":"OpenAI","usage":"test","mode":"active"}
            }
        }"#).expect("valid metadata");
        let providers = provider_hooks(&metadata.hooks);
        assert_eq!(providers.get("anthropic"), Some(&vec!["shape".to_owned()]));
        assert_eq!(
            providers.get("openai"),
            Some(&vec!["transform_response".to_owned()])
        );
        assert!(!providers.contains_key("gemini"));
    }

    #[test]
    fn registry_capabilities_map_qualified_filter_to_matching_provider() {
        let metadata = cc_lb_plugin_wire::metadata::PluginMetadata::parse(br#"{
            "name":"test","version":"1","description":"test","usage":"test",
            "hooks":{"filter_anthropic":{"wire_version":3,"description":"shared","usage":"test","mode":"active"}}
        }"#).expect("valid metadata");
        let providers = provider_hooks(&metadata.hooks);
        assert_eq!(providers.get("anthropic"), Some(&vec!["filter".to_owned()]));
        assert!(!providers.contains_key("openai"));
        assert!(!providers.contains_key("gemini"));
    }

    #[test]
    fn provider_hook_credential_kinds_include_vertex_kinds_for_gemini_hooks() {
        let hooks = std::collections::BTreeMap::from([(
            "gemini".to_owned(),
            vec![
                "shape_envelope_gemini".to_owned(),
                "transform_response_gemini".to_owned(),
            ],
        )]);
        let kinds = provider_hook_credential_kinds(&hooks);
        assert_eq!(
            kinds["gemini"]["shape_envelope_gemini"],
            vec!["gemini_oauth".to_owned()]
        );
        assert_eq!(
            kinds["gemini"]["transform_response_gemini"],
            vec![
                "gemini_api_key".to_owned(),
                "gemini_oauth".to_owned(),
                "vertex_api_key".to_owned(),
                "vertex_credential".to_owned(),
            ]
        );
    }
}
