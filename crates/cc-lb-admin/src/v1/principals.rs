use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::IntoResponse,
    routing::{get, post},
};
use cc_lb_control::AuditPayload;
use cc_lb_domain::{OpenaiOauthCompatOverride, TerminalStrategy};
use cc_lb_storage_api::principal::Limit;
use cc_lb_storage_api::{
    CacheKeepaliveConfig, LimitInput, PrincipalCreate, PrincipalKind, PrincipalRecord,
    PrincipalStore, PrincipalUpdate, StorageError,
};
use serde::{Deserialize, Serialize, de::IgnoredAny};
use serde_json::json;
use uuid::Uuid;

use super::add_dynamic_rebind_headers;
use super::post_commit::{PostCommitAborted, complete_after_commit, rebuild_after_audit_failure};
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
        .route(
            "/admin/v1/principals",
            post(create_principal).get(list_principals),
        )
        .route(
            "/admin/v1/principals/{id}",
            get(get_principal)
                .patch(update_principal)
                .delete(delete_principal),
        )
        .route("/admin/v1/principals/{id}/enable", post(enable_principal))
        .route("/admin/v1/principals/{id}/disable", post(disable_principal))
        .route(
            "/admin/v1/principals/{id}/router-terminal",
            get(get_router_terminal).put(update_router_terminal),
        )
        .route(
            "/admin/v1/principals/{id}/allowed_models",
            get(get_allowed_models).put(update_allowed_models),
        )
        .merge(super::principal_cache_keepalive::router())
}

#[derive(Debug, Deserialize)]
struct ListQuery {
    after: Option<usize>,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreatePrincipalBody {
    name: String,
    kind: PrincipalKind,
    #[serde(default)]
    allowed_models: Vec<String>,
    #[serde(default)]
    allowed_upstreams: Vec<Uuid>,
    #[serde(default)]
    default_limits: Vec<LimitInput>,
    #[serde(default)]
    openai_oauth_compat: Option<OpenaiOauthCompatOverride>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdatePrincipalBody {
    name: Option<String>,
    allowed_models: Option<Vec<String>>,
    allowed_upstreams: Option<Vec<Uuid>>,
    default_limits: Option<Vec<LimitInput>>,
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    openai_oauth_compat: Option<Option<OpenaiOauthCompatOverride>>,
    // The rest lets the body of a GET be sent back. Only the stored values are accepted.
    id: Option<Uuid>,
    kind: Option<PrincipalKind>,
    enabled: Option<bool>,
    #[serde(rename = "revision")]
    _revision: Option<IgnoredAny>,
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CacheKeepaliveBody {
    // Explicit null clears the configuration; omission is a malformed PUT.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    cache_keepalive: Option<CacheKeepaliveConfig>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AllowedModelsBody {
    models: Vec<String>,
    expected_revision: u64,
    // Part of the GET body; `expected_revision` decides.
    #[serde(rename = "revision")]
    _revision: Option<IgnoredAny>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RouterTerminalBody {
    strategy: String,
    // Part of the GET body; `If-Match` decides.
    #[serde(rename = "revision")]
    _revision: Option<IgnoredAny>,
}

#[derive(Debug, Serialize)]
struct PrincipalResponse {
    id: String,
    name: String,
    kind: PrincipalKind,
    enabled: bool,
    revision: u64,
    allowed_models: Vec<String>,
    allowed_upstreams: Vec<Uuid>,
    default_limits: Vec<Limit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_keepalive: Option<CacheKeepaliveConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    openai_oauth_compat: Option<OpenaiOauthCompatOverride>,
}

#[derive(Debug, Serialize)]
struct PrincipalSummaryResponse {
    id: String,
    name: String,
    kind: PrincipalKind,
    enabled: bool,
    revision: u64,
}

#[derive(Debug, Serialize)]
struct RouterTerminalResponse {
    strategy: TerminalStrategy,
    revision: u64,
}

#[derive(Debug, Serialize)]
struct AllowedModelsResponse {
    models: Vec<String>,
    revision: u64,
}

#[derive(Debug, Serialize)]
struct ListResponse {
    principals: Vec<PrincipalResponse>,
}

async fn create_principal(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    body: Result<Json<serde_json::Value>, axum::extract::rejection::JsonRejection>,
) -> axum::response::Response {
    let raw = match extract_principal_json(body) {
        Ok(raw) => raw,
        Err(error) => return error.into_response(),
    };
    let body: CreatePrincipalBody = match parse_principal_body(&raw) {
        Ok(body) => body,
        Err(error) => return error.into_response(),
    };
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let default_limits: Vec<_> = body.default_limits.into_iter().map(Limit::from).collect();
    if let Err(error) = cc_lb_storage_api::validate_limits("default_limits", &default_limits) {
        return storage_error(error);
    }
    let name = body.name.clone();

    let input = PrincipalCreate {
        name: body.name,
        kind: body.kind,
        allowed_models: body.allowed_models,
        allowed_upstreams: body.allowed_upstreams,
        default_limits,
        cache_keepalive: None,
        openai_oauth_compat: body.openai_oauth_compat,
    };

    match PrincipalStore::create(storage, input, cc_lb_clock::unix_secs(state.clock.now())).await {
        Ok(record) => {
            let principal_id = record.id.to_string();
            let payload = AuditPayload::PrincipalCreate {
                principal_id: principal_id.clone(),
                principal_kind: principal_kind_name(record.kind).to_owned(),
            };
            let action = payload.to_string();
            let audit = PrincipalMutationAudit {
                action,
                route: "/admin/v1/principals".to_owned(),
                principal_id,
                status: StatusCode::CREATED,
            };
            complete_principal_mutation(state.clone(), identity, audit, move || {
                let location = format!("/admin/v1/principals/{}", record.id);
                let mut headers = HeaderMap::new();
                insert_header(&mut headers, header::LOCATION, &location);
                insert_header(&mut headers, header::ETAG, &etag(record.revision));
                (StatusCode::CREATED, headers, Json(summary_response(record))).into_response()
            })
            .await
        }
        Err(error @ StorageError::Conflict { .. }) => {
            match PrincipalStore::get_by_name(storage, &name).await {
                Ok(Some(existing)) => principal_name_conflict(name, existing.id),
                Ok(None) => storage_error(error),
                Err(lookup_error) => storage_error(lookup_error),
            }
        }
        Err(error) => storage_error(error),
    }
}

async fn list_principals(
    State(state): State<AdminState>,
    Query(query): Query<ListQuery>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let offset = query.after.unwrap_or(0);
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT);

    let total = match PrincipalStore::count(storage, false).await {
        Ok(total) => total,
        Err(error) => return storage_error(error),
    };
    match PrincipalStore::list(storage, offset, limit, false).await {
        Ok(records) => {
            let mut headers = HeaderMap::new();
            insert_header(&mut headers, "x-total-count", &total.to_string());
            (
                headers,
                Json(ListResponse {
                    principals: records.into_iter().map(principal_response).collect(),
                }),
            )
                .into_response()
        }
        Err(error) => storage_error(error),
    }
}

async fn get_principal(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let Ok(id) = id.parse() else {
        return error_response(StatusCode::BAD_REQUEST, "invalid_principal_id");
    };

    match PrincipalStore::get_by_id(storage, id).await {
        Ok(Some(record)) if record.deleted_at_unix_secs.is_none() => {
            let mut headers = HeaderMap::new();
            insert_header(&mut headers, header::ETAG, &etag(record.revision));
            (headers, Json(principal_response(record))).into_response()
        }
        Ok(_) => error_response(StatusCode::NOT_FOUND, "unknown_principal"),
        Err(error) => storage_error(error),
    }
}

async fn update_principal(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Extension(identity): Extension<AdminIdentity>,
    body: Result<Json<serde_json::Value>, axum::extract::rejection::JsonRejection>,
) -> axum::response::Response {
    let raw = match extract_principal_json(body) {
        Ok(raw) => raw,
        Err(error) => return error.into_response(),
    };
    let body: UpdatePrincipalBody = match parse_principal_body(&raw) {
        Ok(body) => body,
        Err(error) => return error.into_response(),
    };
    let Some(expected_revision) = if_match_revision(&headers) else {
        return error_response(StatusCode::PRECONDITION_REQUIRED, "if_match_required");
    };
    let fields_changed = update_fields_changed(&body);
    let default_limits: Option<Vec<_>> = body
        .default_limits
        .map(|limits| limits.into_iter().map(Limit::from).collect());
    if let Some(limits) = default_limits.as_deref()
        && let Err(error) = cc_lb_storage_api::validate_limits("default_limits", limits)
    {
        return storage_error(error);
    }
    if (body.id.is_some() || body.kind.is_some() || body.enabled.is_some())
        && let Some(refusal) = refuse_changed_read_only_field(
            &state,
            &id,
            expected_revision,
            (body.id, body.kind, body.enabled),
        )
        .await
    {
        return refusal;
    }
    let route = format!("/admin/v1/principals/{id}");
    update_principal_record(
        state,
        id,
        route,
        expected_revision,
        PrincipalUpdate {
            name: body.name,
            allowed_models: body.allowed_models,
            allowed_upstreams: body.allowed_upstreams,
            default_limits,
            router_terminal_strategy: None,
            cache_keepalive: None,
            openai_oauth_compat: body.openai_oauth_compat,
        },
        fields_changed,
        identity,
    )
    .await
}

/// Refuses a value that PATCH does not write and that differs from the stored
/// one. A missing or changed record is left to the update, which writes only
/// at `expected_revision`, the revision compared here.
async fn refuse_changed_read_only_field(
    state: &AdminState,
    id: &str,
    expected_revision: u64,
    (sent_id, kind, enabled): (Option<Uuid>, Option<PrincipalKind>, Option<bool>),
) -> Option<axum::response::Response> {
    let storage = state.storage.as_deref()?;
    let record = match PrincipalStore::get_by_id(storage, id.parse().ok()?).await {
        Ok(record) => record?,
        Err(error) => return Some(storage_error(error)),
    };
    if record.deleted_at_unix_secs.is_some() || record.revision != expected_revision {
        return None;
    }
    let message = if sent_id.is_some_and(|id| id != record.id) {
        "read-only field `id` cannot be changed"
    } else if kind.is_some_and(|kind| kind != record.kind) {
        "read-only field `kind` cannot be changed"
    } else if enabled.is_some_and(|enabled| enabled != record.enabled) {
        "read-only field `enabled` cannot be changed here; use POST /admin/v1/principals/{id}/enable or /disable"
    } else {
        return None;
    };
    Some(validation_failed(StatusCode::UNPROCESSABLE_ENTITY, message))
}

pub(super) async fn update_cache_keepalive(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Extension(identity): Extension<AdminIdentity>,
    body: Result<Json<serde_json::Value>, axum::extract::rejection::JsonRejection>,
) -> axum::response::Response {
    let raw = match extract_principal_json(body) {
        Ok(raw) => raw,
        Err(error) => return error.into_response(),
    };
    let Some(expected_revision) = if_match_revision(&headers) else {
        return error_response(StatusCode::PRECONDITION_REQUIRED, "if_match_required");
    };
    if has_non_null_llm_judge(&raw) {
        return unsupported_llm_judge_response();
    }
    let body: CacheKeepaliveBody = match deserialize_principal_body(&raw) {
        Ok(body) => body,
        Err(error) => return error.into_response(),
    };
    if let Some(field) = unknown_keepalive_field(&raw["cache_keepalive"], &body) {
        return validation_failed(
            StatusCode::UNPROCESSABLE_ENTITY,
            &format!("unknown field `{field}`"),
        );
    }
    let route = format!("/admin/v1/principals/{id}/cache-keepalive");
    update_principal_record(
        state,
        id,
        route,
        expected_revision,
        PrincipalUpdate {
            cache_keepalive: Some(body.cache_keepalive),
            ..PrincipalUpdate::default()
        },
        vec!["cache_keepalive"],
        identity,
    )
    .await
}

async fn enable_principal(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Extension(identity): Extension<AdminIdentity>,
) -> axum::response::Response {
    set_enabled(state, id, headers, true, identity).await
}

async fn disable_principal(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Extension(identity): Extension<AdminIdentity>,
) -> axum::response::Response {
    set_enabled(state, id, headers, false, identity).await
}

async fn set_enabled(
    state: AdminState,
    id: String,
    headers: HeaderMap,
    enabled: bool,
    identity: AdminIdentity,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let Some(expected_revision) = if_match_revision(&headers) else {
        return error_response(StatusCode::PRECONDITION_REQUIRED, "if_match_required");
    };
    let Ok(id) = id.parse() else {
        return error_response(StatusCode::BAD_REQUEST, "invalid_principal_id");
    };

    match PrincipalStore::set_enabled(
        storage,
        id,
        expected_revision,
        enabled,
        cc_lb_clock::unix_secs(state.clock.now()),
    )
    .await
    {
        Ok(Some(record)) => {
            let principal_id = record.id.to_string();
            let payload = AuditPayload::PrincipalUpdate {
                principal_id: principal_id.clone(),
                fields_changed: vec!["enabled"],
            };
            let action = payload.to_string();
            let route = if enabled {
                format!("/admin/v1/principals/{principal_id}/enable")
            } else {
                format!("/admin/v1/principals/{principal_id}/disable")
            };
            let audit = PrincipalMutationAudit {
                action,
                route,
                principal_id,
                status: StatusCode::OK,
            };
            complete_principal_mutation(state.clone(), identity, audit, move || {
                respond_with_etag(record)
            })
            .await
        }
        Ok(None) => error_response(StatusCode::NOT_FOUND, "unknown_principal"),
        Err(error) => storage_mutation_error(error),
    }
}

async fn delete_principal(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Extension(identity): Extension<AdminIdentity>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let Some(expected_revision) = if_match_revision(&headers) else {
        return error_response(StatusCode::PRECONDITION_REQUIRED, "if_match_required");
    };
    let Ok(id) = id.parse() else {
        return error_response(StatusCode::BAD_REQUEST, "invalid_principal_id");
    };

    match PrincipalStore::soft_delete(
        storage,
        id,
        expected_revision,
        cc_lb_clock::unix_secs(state.clock.now()),
    )
    .await
    {
        Ok(Some(record)) => {
            let principal_id = record.id.to_string();
            let payload = AuditPayload::PrincipalDelete {
                principal_id: principal_id.clone(),
            };
            let action = payload.to_string();
            let route = format!("/admin/v1/principals/{principal_id}");
            let audit = PrincipalMutationAudit {
                action,
                route,
                principal_id,
                status: StatusCode::NO_CONTENT,
            };
            complete_principal_mutation(state.clone(), identity, audit, || {
                StatusCode::NO_CONTENT.into_response()
            })
            .await
        }
        Ok(None) => error_response(StatusCode::NOT_FOUND, "unknown_principal"),
        Err(error) => storage_mutation_error(error),
    }
}

async fn update_allowed_models(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    Extension(identity): Extension<AdminIdentity>,
    Json(body): Json<AllowedModelsBody>,
) -> axum::response::Response {
    let route = format!("/admin/v1/principals/{id}/allowed_models");
    update_principal_record(
        state,
        id,
        route,
        body.expected_revision,
        PrincipalUpdate {
            allowed_models: Some(body.models),
            ..PrincipalUpdate::default()
        },
        vec!["allowed_models"],
        identity,
    )
    .await
}

async fn get_allowed_models(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let Ok(id) = id.parse() else {
        return error_response(StatusCode::BAD_REQUEST, "invalid_principal_id");
    };

    match PrincipalStore::get_by_id(storage, id).await {
        Ok(Some(record)) if record.deleted_at_unix_secs.is_none() => {
            let mut headers = HeaderMap::new();
            insert_header(&mut headers, header::ETAG, &etag(record.revision));
            (
                headers,
                Json(AllowedModelsResponse {
                    models: record.allowed_models,
                    revision: record.revision,
                }),
            )
                .into_response()
        }
        Ok(_) => error_response(StatusCode::NOT_FOUND, "unknown_principal"),
        Err(error) => storage_error(error),
    }
}

async fn get_router_terminal(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let Ok(id) = id.parse() else {
        return error_response(StatusCode::BAD_REQUEST, "invalid_principal_id");
    };

    match PrincipalStore::get_by_id(storage, id).await {
        Ok(Some(record)) if record.deleted_at_unix_secs.is_none() => {
            router_terminal_with_etag(record)
        }
        Ok(_) => error_response(StatusCode::NOT_FOUND, "unknown_principal"),
        Err(error) => storage_error(error),
    }
}

async fn update_router_terminal(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Extension(identity): Extension<AdminIdentity>,
    Json(body): Json<RouterTerminalBody>,
) -> axum::response::Response {
    let Some(expected_revision) = if_match_revision(&headers) else {
        return error_response(StatusCode::PRECONDITION_REQUIRED, "if_match_required");
    };
    let strategy = match parse_router_terminal_strategy(&body.strategy) {
        Ok(strategy) => strategy,
        Err(response) => return response,
    };
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let Ok(id) = id.parse() else {
        return error_response(StatusCode::BAD_REQUEST, "invalid_principal_id");
    };

    match PrincipalStore::update(
        storage,
        id,
        expected_revision,
        PrincipalUpdate {
            router_terminal_strategy: Some(strategy),
            ..PrincipalUpdate::default()
        },
        cc_lb_clock::unix_secs(state.clock.now()),
    )
    .await
    {
        Ok(Some(record)) => {
            let principal_id = record.id.to_string();
            let payload = AuditPayload::PrincipalUpdate {
                principal_id: principal_id.clone(),
                fields_changed: vec!["router_terminal_strategy"],
            };
            let action = payload.to_string();
            let route = format!("/admin/v1/principals/{principal_id}/router-terminal");
            let audit = PrincipalMutationAudit {
                action,
                route,
                principal_id,
                status: StatusCode::OK,
            };
            complete_principal_mutation(state.clone(), identity, audit, move || {
                router_terminal_with_etag(record)
            })
            .await
        }
        Ok(None) => error_response(StatusCode::NOT_FOUND, "unknown_principal"),
        Err(error) => storage_mutation_error(error),
    }
}

async fn update_principal_record(
    state: AdminState,
    id: String,
    route: String,
    expected_revision: u64,
    update: PrincipalUpdate,
    fields_changed: Vec<&'static str>,
    identity: AdminIdentity,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let Ok(id) = id.parse() else {
        return error_response(StatusCode::BAD_REQUEST, "invalid_principal_id");
    };

    match PrincipalStore::update(
        storage,
        id,
        expected_revision,
        update,
        cc_lb_clock::unix_secs(state.clock.now()),
    )
    .await
    {
        Ok(Some(record)) => {
            let principal_id = record.id.to_string();
            let payload = AuditPayload::PrincipalUpdate {
                principal_id: principal_id.clone(),
                fields_changed,
            };
            let action = payload.to_string();
            let audit = PrincipalMutationAudit {
                action,
                route,
                principal_id,
                status: StatusCode::OK,
            };
            complete_principal_mutation(state.clone(), identity, audit, move || {
                respond_with_etag(record)
            })
            .await
        }
        Ok(None) => error_response(StatusCode::NOT_FOUND, "unknown_principal"),
        Err(error) => storage_mutation_error(error),
    }
}

/// Audit metadata for a committed principal mutation.
struct PrincipalMutationAudit {
    action: String,
    route: String,
    principal_id: String,
    status: StatusCode,
}

/// Finishes a committed principal mutation: audit, then rebuild the dynamic
/// view, then answer with `respond`. Runs through [`complete_after_commit`] so
/// a client disconnect cannot abandon it. An audit failure still rebuilds the
/// view before returning the unchanged `audit_write_failed` error.
async fn complete_principal_mutation<R>(
    state: AdminState,
    identity: AdminIdentity,
    audit: PrincipalMutationAudit,
    respond: R,
) -> axum::response::Response
where
    R: FnOnce() -> axum::response::Response + Send + 'static,
{
    let post_commit_tracker = state.post_commit_tracker.clone();
    let continuation = async move {
        let PrincipalMutationAudit {
            action,
            route,
            principal_id,
            status,
        } = audit;
        if let Err(error) = record_admin_audit(
            &state,
            AdminAuditEvent {
                identity: Some(&identity),
                system_component: None,
                action: &action,
                route: &route,
                target_principal_id: Some(&principal_id),
                target_upstream: None,
                api_key_id: None,
                status: status.as_u16(),
                payload: None,
            },
        )
        .await
        {
            tracing::error!(error = %error, action = %action, "admin audit write failed");
            rebuild_after_audit_failure(&state).await;
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "audit_write_failed");
        }
        let mut response = respond();
        add_dynamic_rebind_headers(&mut response, &state).await;
        response
    };
    match complete_after_commit(&post_commit_tracker, continuation).await {
        Ok(response) => response,
        Err(PostCommitAborted) => {
            error_response(StatusCode::INTERNAL_SERVER_ERROR, "storage_error")
        }
    }
}

fn respond_with_etag(record: PrincipalRecord) -> axum::response::Response {
    let mut headers = HeaderMap::new();
    insert_header(&mut headers, header::ETAG, &etag(record.revision));
    (headers, Json(principal_response(record))).into_response()
}

fn router_terminal_with_etag(record: PrincipalRecord) -> axum::response::Response {
    let mut headers = HeaderMap::new();
    insert_header(&mut headers, header::ETAG, &etag(record.revision));
    let response = RouterTerminalResponse {
        strategy: record.router_terminal_strategy,
        revision: record.revision,
    };
    (headers, Json(response)).into_response()
}

fn principal_response(record: PrincipalRecord) -> PrincipalResponse {
    PrincipalResponse {
        id: record.id.to_string(),
        name: record.name,
        kind: record.kind,
        enabled: record.enabled,
        revision: record.revision,
        allowed_models: record.allowed_models,
        allowed_upstreams: record.allowed_upstreams,
        default_limits: record.default_limits,
        cache_keepalive: record.cache_keepalive,
        openai_oauth_compat: record.openai_oauth_compat,
    }
}

fn summary_response(record: PrincipalRecord) -> PrincipalSummaryResponse {
    PrincipalSummaryResponse {
        id: record.id.to_string(),
        name: record.name,
        kind: record.kind,
        enabled: record.enabled,
        revision: record.revision,
    }
}

fn update_fields_changed(body: &UpdatePrincipalBody) -> Vec<&'static str> {
    let mut fields = Vec::new();
    if body.name.is_some() {
        fields.push("name");
    }
    if body.allowed_models.is_some() {
        fields.push("allowed_models");
    }
    if body.allowed_upstreams.is_some() {
        fields.push("allowed_upstreams");
    }
    if body.default_limits.is_some() {
        fields.push("default_limits");
    }
    if body.openai_oauth_compat.is_some() {
        fields.push("openai_oauth_compat");
    }
    fields
}

#[allow(clippy::result_large_err)]
fn parse_router_terminal_strategy(
    value: &str,
) -> Result<TerminalStrategy, axum::response::Response> {
    match value {
        "first-pick" => Ok(TerminalStrategy::FirstPick),
        "random" => Ok(TerminalStrategy::Random),
        _ => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_router_terminal_strategy",
                "allowed": ["first-pick", "random"]
            })),
        )
            .into_response()),
    }
}

fn if_match_revision(headers: &HeaderMap) -> Option<u64> {
    let value = headers.get(header::IF_MATCH)?.to_str().ok()?.trim();
    parse_revision(value)
}

pub(crate) fn parse_revision(value: &str) -> Option<u64> {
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

fn storage_mutation_error(error: StorageError) -> axum::response::Response {
    if let StorageError::Conflict { message } = &error
        && let Some(current_revision) = current_revision_from_message(message)
    {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "error": "stale_revision", "current_revision": current_revision })),
        )
            .into_response();
    }
    storage_error(error)
}

fn current_revision_from_message(message: &str) -> Option<u64> {
    let digits = message
        .chars()
        .rev()
        .take_while(|character| character.is_ascii_digit())
        .collect::<String>();
    if digits.is_empty() {
        return None;
    }
    digits.chars().rev().collect::<String>().parse().ok()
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
            tracing::error!(error = %source, "admin v1 principal storage operation failed");
            error_response(StatusCode::INTERNAL_SERVER_ERROR, "storage_error")
        }
    }
}

fn principal_name_conflict(name: String, existing_id: Uuid) -> axum::response::Response {
    (
        StatusCode::CONFLICT,
        Json(json!({
            "error": "principal_name_conflict",
            "name": name,
            "existing_principal_id": existing_id,
            "detail": "An active principal already uses this name."
        })),
    )
        .into_response()
}

fn storage_unavailable() -> axum::response::Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(header::RETRY_AFTER, "1")],
        Json(json!({ "error": "storage_unavailable" })),
    )
        .into_response()
}

fn error_response(status: StatusCode, code: &str) -> axum::response::Response {
    (status, Json(json!({ "error": code }))).into_response()
}

enum PrincipalBodyError {
    KeepaliveMoved,
    Validation { status: StatusCode, message: String },
}

impl axum::response::IntoResponse for PrincipalBodyError {
    fn into_response(self) -> axum::response::Response {
        match self {
            Self::KeepaliveMoved => (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": "invalid_input",
                    "field": "cache_keepalive",
                    "reason": "Use PUT /admin/v1/principals/{id}/cache-keepalive"
                })),
            )
                .into_response(),
            Self::Validation { status, message } => validation_failed(status, &message),
        }
    }
}

fn extract_principal_json(
    raw: Result<Json<serde_json::Value>, axum::extract::rejection::JsonRejection>,
) -> Result<serde_json::Value, PrincipalBodyError> {
    raw.map(|Json(value)| value)
        .map_err(|rejection| PrincipalBodyError::Validation {
            status: rejection.status(),
            message: rejection.body_text(),
        })
}

fn parse_principal_body<'de, T: Deserialize<'de>>(
    value: &'de serde_json::Value,
) -> Result<T, PrincipalBodyError> {
    if value.get("cache_keepalive").is_some() {
        return Err(PrincipalBodyError::KeepaliveMoved);
    }
    deserialize_principal_body(value)
}

fn deserialize_principal_body<'de, T: Deserialize<'de>>(
    value: &'de serde_json::Value,
) -> Result<T, PrincipalBodyError> {
    T::deserialize(value).map_err(|error| PrincipalBodyError::Validation {
        status: StatusCode::UNPROCESSABLE_ENTITY,
        message: error.to_string(),
    })
}

fn has_non_null_llm_judge(body: &serde_json::Value) -> bool {
    body.get("cache_keepalive")
        .and_then(|keepalive| keepalive.get("classifier"))
        .and_then(|classifier| classifier.get("llm_judge"))
        .is_some_and(|judge| !judge.is_null())
}

fn unsupported_llm_judge_response() -> axum::response::Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "error": "unsupported_cache_keepalive_llm_judge",
            "field": "cache_keepalive.classifier.llm_judge",
            "reason": "llm_judge is not implemented in this release"
        })),
    )
        .into_response()
}

/// The first sent field that the configuration does not have. `CacheKeepaliveConfig`
/// also reads stored rows and ignores such a field. It serializes every field it
/// knows, so the comparison needs no list of names.
fn unknown_keepalive_field<'a>(
    sent: &'a serde_json::Value,
    body: &CacheKeepaliveBody,
) -> Option<&'a str> {
    let known = serde_json::to_value(body.cache_keepalive.as_ref()?).ok()?;
    let fields =
        |sent: &'a serde_json::Value| sent.as_object().into_iter().flat_map(|map| map.keys());
    fields(sent)
        .find(|field| known.get(field.as_str()).is_none())
        .or_else(|| {
            fields(&sent["classifier"]).find(|field| {
                // A null `llm_judge` is accepted; any other was refused before.
                known["classifier"].get(field.as_str()).is_none() && *field != "llm_judge"
            })
        })
        .map(String::as_str)
}

fn principal_kind_name(kind: PrincipalKind) -> &'static str {
    match kind {
        PrincipalKind::Machine => "machine",
        PrincipalKind::Human => "human",
        PrincipalKind::Admin => "admin",
    }
}
