use axum::{
    Json, Router,
    body::Body,
    extract::{Extension, MatchedPath, Path, Query, State},
    handler::Handler as _,
    http::{Request, Response, StatusCode, header},
    middleware::{self, Next},
    response::IntoResponse,
    routing::{any, get, post, put},
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use cc_lb_storage_api::{
    AuditCategory, AuditCursor, AuditPageEntry, AuditPageQuery, AuditQueryScope, Storage,
    StorageError,
};
use http_body_util::BodyExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tracing::Instrument as _;

#[cfg(feature = "embed-spa")]
use crate::static_assets::{serve_asset, serve_index};
use crate::{
    AdminState,
    audit::{AdminAuditEvent, record_admin_audit},
    auth::{AdminIdentity, AuthLayerState, require_admin_auth, require_admin_authentication},
    rbac::routes::ProtectedRouter,
    v1::post_commit::{PostCommitAborted, complete_after_commit},
};

pub fn with_request_tracing(router: Router) -> Router {
    router.layer(middleware::from_fn(admin_request_middleware))
}

pub(crate) fn protected_routes() -> ProtectedRouter {
    ProtectedRouter::new()
        .route("/admin/v1/audit", get(query_audit))
        .route("/admin/v1/config/editor", get(get_config_editor))
        .route("/admin/v1/config/draft", put(put_config_draft))
        .route(
            "/admin/v1/config/draft/validate",
            post(validate_config_draft),
        )
        .route("/admin/v1/config/save", post(save_config_file))
        .route(
            "/admin/v1/config/draft/download",
            post(download_config_draft),
        )
        .route("/admin/v1/config/history", get(get_config_history))
        .route(
            "/admin/v1/config/history/{revision}",
            get(get_config_version),
        )
        .route(
            "/admin/v1/dashboard/summary",
            get(crate::dashboard_routes::handle_dashboard_summary),
        )
        .route(
            "/admin/v1/dashboard/usage",
            get(crate::dashboard_routes::handle_dashboard_usage),
        )
        .route(
            "/admin/v1/events/recent",
            get(crate::events_routes::handle_recent_events),
        )
        .route(
            "/admin/v1/events/histogram",
            get(crate::events_routes::handle_events_histogram),
        )
        .route(
            "/admin/v1/events/oldest",
            get(crate::events_routes::handle_oldest_event),
        )
        .route(
            "/admin/v1/events/delta",
            get(crate::events_routes::handle_events_delta),
        )
        .route(
            "/admin/v1/events/stream",
            get(crate::events_routes::handle_events_stream),
        )
        .merge(crate::events_detail_route::router())
        .merge(crate::subscription_quotas::router())
        .merge(crate::v1::plugins::router())
        .merge(crate::v1::plugins_wasm::router())
        .merge(crate::v1::oauth::router())
        .merge(crate::v1::connect::router())
        .merge(crate::v1::federation::router())
        .merge(crate::v1::principals::router())
        .merge(crate::v1::keys::router())
        .merge(crate::v1::router::router())
        .merge(crate::v1::status::router())
        .merge(crate::v1::upstreams::router())
        .merge(crate::rbac::http::router())
}

pub fn build_router(state: AdminState) -> Router {
    let router = Router::new()
        .merge(protect_routes(protected_routes().into_router(), &state))
        .route("/admin/health", get(health));
    #[cfg(feature = "embed-spa")]
    let router = router
        .route("/", get(serve_index))
        .route("/{*file}", get(serve_asset));
    router.with_state(state)
}

/// Puts `routes` behind authentication and authorization.
///
/// A path or method that matches no route has nothing to authorize, so those
/// fallbacks only authenticate. A registered route without a permission
/// mapping still goes through authorization, which refuses it.
fn protect_routes(routes: Router<AdminState>, state: &AdminState) -> Router<AdminState> {
    let authenticate = middleware::from_fn_with_state(state.clone(), require_admin_authentication);
    let not_found = any(|| async { StatusCode::NOT_FOUND }).layer(authenticate.clone());
    routes
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            admin_mutation_shutdown_gate,
        ))
        .route_layer(middleware::from_fn_with_state(
            AuthLayerState::new(state.clone()),
            require_admin_auth,
        ))
        .method_not_allowed_fallback(
            (|| async { StatusCode::METHOD_NOT_ALLOWED }).layer(authenticate),
        )
        .route("/admin/v1", not_found.clone())
        .route("/admin/v1/", not_found.clone())
        .route("/admin/v1/{*unmapped}", not_found)
        .layer(middleware::map_response(json_extractor_rejection))
}

async fn admin_mutation_shutdown_gate(
    axum::extract::State(state): axum::extract::State<AdminState>,
    request: Request<Body>,
    next: Next,
) -> Response<Body> {
    let method = request.method();
    if method == axum::http::Method::GET
        || method == axum::http::Method::HEAD
        || method == axum::http::Method::OPTIONS
    {
        return next.run(request).await;
    }
    let Some(_permit) = state.post_commit_tracker.try_begin_request() else {
        return (
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({ "error": "server_shutting_down" })),
        )
            .into_response();
    };
    next.run(request).await
}

async fn admin_request_middleware(request: Request<Body>, next: Next) -> Response<Body> {
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(MatchedPath::as_str)
        .unwrap_or("unknown")
        .to_owned();
    let method = request.method().clone();
    let span = tracing::info_span!(
        "admin.request",
        otel.name = tracing::field::Empty,
        otel.kind = "server",
        http.request.method = %method,
        http.route = %route,
        http.response.status_code = tracing::field::Empty,
        otel.status_code = tracing::field::Empty,
        error.type = tracing::field::Empty,
        cc_lb.request.id = tracing::field::Empty,
    );
    span.record("otel.name", format!("{method} {route}").as_str());
    if let Some(request_id) = request
        .headers()
        .get("request-id")
        .or_else(|| request.headers().get("x-request-id"))
        .and_then(|value| value.to_str().ok())
    {
        span.record("cc_lb.request.id", request_id);
    }

    let response = next.run(request).instrument(span.clone()).await;
    let status = response.status();
    span.record("http.response.status_code", i64::from(status.as_u16()));
    if status.is_server_error() {
        span.record("otel.status_code", "ERROR");
    }
    if status.is_client_error() || status.is_server_error() {
        span.record("error.type", status.as_str());
    }
    response
}

async fn json_extractor_rejection(response: Response<Body>) -> Response<Body> {
    let status = response.status();
    if !matches!(
        status,
        StatusCode::BAD_REQUEST
            | StatusCode::UNSUPPORTED_MEDIA_TYPE
            | StatusCode::UNPROCESSABLE_ENTITY
    ) || !response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/plain"))
    {
        return response;
    }

    let (parts, body) = response.into_parts();
    let message = body
        .collect()
        .await
        .map(|collected| String::from_utf8_lossy(&collected.to_bytes()).into_owned())
        .unwrap_or_else(|_| "request validation failed".to_owned());
    validation_failed(parts.status, &message)
}

/// The answer to a body that a route does not accept. `field` is set only when
/// `message` is about a field name: other messages quote a value, which can be
/// a secret.
pub(crate) fn validation_failed(status: StatusCode, message: &str) -> axum::response::Response {
    let mut parts = message.split('`');
    let field = parts
        .next()
        .filter(|before| {
            // A quoted string value can hold the same words.
            !before.contains('"')
                && [
                    "unknown field ",
                    "missing field ",
                    "duplicate field ",
                    "read-only field ",
                ]
                .iter()
                .any(|words| before.ends_with(words))
        })
        .and_then(|_| parts.next());
    (
        status,
        Json(json!({
            "error": "validation_failed",
            "field": field,
            "message": message,
        })),
    )
        .into_response()
}

async fn health(State(state): State<AdminState>) -> Json<Value> {
    let uptime = state.start_time.elapsed().as_secs();
    let version = env!("CARGO_PKG_VERSION");

    Json(json!({
        "status": "ok",
        "version": version,
        "git_sha": state.build.git_sha,
        "uptime_secs": uptime,
    }))
}

#[derive(Deserialize, Serialize)]
struct AuditQuery {
    category: Option<AuditCategory>,
    #[serde(skip_serializing)]
    before: Option<String>,
    principal_id: Option<String>,
    since: Option<u64>,
    after: Option<u64>,
    until: Option<u64>,
    #[serde(skip_serializing)]
    limit: Option<usize>,
    actor_authority: Option<String>,
    actor_subject: Option<String>,
    #[serde(default)]
    admin_only: bool,
}

#[derive(Serialize)]
struct AuditResponse {
    entries: Vec<AuditPageEntry>,
    next_cursor: Option<String>,
}

impl AuditQuery {
    // Bind the position to the filters without putting actor details in the URL.
    fn encode_position(&self, cursor: AuditCursor) -> String {
        let mut bytes = [0; 48];
        bytes[..8].copy_from_slice(&cursor.ts.to_be_bytes());
        bytes[8..16].copy_from_slice(&cursor.id.to_be_bytes());
        let filters = serde_json::to_vec(self).expect("audit filters serialize");
        bytes[16..].copy_from_slice(&Sha256::digest(filters));
        URL_SAFE_NO_PAD.encode(bytes)
    }

    fn decode_position(&self, value: &str) -> Option<AuditCursor> {
        let mut bytes = [0; 48];
        if URL_SAFE_NO_PAD.decode_slice(value, &mut bytes).ok()? != bytes.len() {
            return None;
        }
        let cursor = AuditCursor {
            ts: u64::from_be_bytes(bytes[..8].try_into().ok()?),
            id: i64::from_be_bytes(bytes[8..16].try_into().ok()?),
        };
        (cursor.id > 0 && i64::try_from(cursor.ts).is_ok() && self.encode_position(cursor) == value)
            .then_some(cursor)
    }
}

async fn query_audit(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Query(query): Query<AuditQuery>,
) -> axum::response::Response {
    if query.actor_authority.is_some() != query.actor_subject.is_some() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "validation_failed",
                "field": "actor_subject",
                "message": "actor_authority and actor_subject must be provided together",
            })),
        )
            .into_response();
    }
    if query.principal_id.is_some() && query.actor_authority.is_some() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "validation_failed",
                "field": "principal_id",
                "message": "principal_id cannot be combined with actor identity filters",
            })),
        )
            .into_response();
    }
    let Some(storage) = &state.storage else {
        return StatusCode::NOT_IMPLEMENTED.into_response();
    };

    let since = query.since.unwrap_or(0).max(
        query
            .after
            .map(|after| after.saturating_add(1))
            .unwrap_or(0),
    );
    let until = query.until.unwrap_or(u64::MAX);
    let limit = query.limit.unwrap_or(100).min(1000);
    let before = match query.before.as_deref() {
        None => None,
        Some(value) => {
            let Some(cursor) = query.decode_position(value) else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "error": "validation_failed",
                        "field": "before",
                        "message": "Invalid audit cursor. Restart with the current filters.",
                    })),
                )
                    .into_response();
            };
            Some(cursor)
        }
    };

    let result = {
        let scope = match (
            query.actor_authority.as_deref(),
            query.actor_subject.as_deref(),
        ) {
            (Some(authority), Some(subject)) => AuditQueryScope::Actor { authority, subject },
            (None, None) => query
                .principal_id
                .as_deref()
                .map_or(AuditQueryScope::All, AuditQueryScope::Principal),
            _ => unreachable!("actor query fields were validated above"),
        };
        storage
            .query_audit_page(AuditPageQuery {
                scope,
                since,
                until,
                limit,
                admin_only: query.admin_only || query.category.is_some(),
                category: query.category,
                before,
            })
            .await
    };
    let page = match result {
        Ok(page) => page,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };

    let action = "audit_query";
    if let Err(error) = record_admin_audit(
        &state,
        AdminAuditEvent {
            identity: Some(&identity),
            system_component: None,
            action,
            route: "/admin/v1/audit",
            target_principal_id: None,
            target_upstream: None,
            api_key_id: None,
            status: StatusCode::OK.as_u16(),
            payload: Some(json!({
                "principal_id": query.principal_id,
                "since": since,
                "until": until,
                "limit": limit,
                "actor_subject": query.actor_subject,
                "admin_only": query.admin_only,
                "category": query.category,
            })),
        },
    )
    .await
    {
        return audit_write_failed_response(action, &error);
    }

    Json(AuditResponse {
        entries: page.entries,
        next_cursor: page.next_cursor.map(|cursor| query.encode_position(cursor)),
    })
    .into_response()
}

async fn get_config_editor(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
) -> axum::response::Response {
    match crate::settings::editor_response(&state).await {
        Ok(response) => {
            let action = "config_editor_read";
            if let Err(error) = record_admin_audit(
                &state,
                AdminAuditEvent {
                    identity: Some(&identity),
                    system_component: None,
                    action,
                    route: "/admin/v1/config/editor",
                    target_principal_id: None,
                    target_upstream: None,
                    api_key_id: None,
                    status: StatusCode::OK.as_u16(),
                    payload: None,
                },
            )
            .await
            {
                return audit_write_failed_response(action, &error);
            }
            ([(header::CACHE_CONTROL, "no-store")], Json(response)).into_response()
        }
        Err(error) => settings_error_response(error, false),
    }
}

async fn put_config_draft(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Json(request): Json<crate::settings::PutConfigDraftRequest>,
) -> axum::response::Response {
    let storage = match config_storage(&state) {
        Ok(storage) => storage,
        Err(error) => return settings_error_response(error, true),
    };
    let result =
        crate::settings::put_draft(storage, request, cc_lb_clock::unix_secs(state.clock.now()))
            .await;
    match result {
        Ok(response) => {
            let post_commit_tracker = state.post_commit_tracker.clone();
            match complete_after_commit(&post_commit_tracker, async move {
                let action = "config_draft_put";
                if let Err(error) = record_admin_audit(
                    &state,
                    AdminAuditEvent {
                        identity: Some(&identity),
                        system_component: None,
                        action,
                        route: "/admin/v1/config/draft",
                        target_principal_id: None,
                        target_upstream: None,
                        api_key_id: None,
                        status: StatusCode::OK.as_u16(),
                        payload: None,
                    },
                )
                .await
                {
                    return audit_write_failed_response(action, &error);
                }
                Json(response).into_response()
            })
            .await
            {
                Ok(response) => response,
                Err(PostCommitAborted) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            }
        }
        Err(error) => settings_error_response(error, true),
    }
}

async fn validate_config_draft(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Json(request): Json<crate::settings::ValidateConfigDraftRequest>,
) -> axum::response::Response {
    let result = crate::settings::validate_draft(&state, request).await;
    match result {
        Ok(response) => {
            let post_commit_tracker = state.post_commit_tracker.clone();
            match complete_after_commit(&post_commit_tracker, async move {
                let action = "config_draft_validate";
                if let Err(error) = record_admin_audit(
                    &state,
                    AdminAuditEvent {
                        identity: Some(&identity),
                        system_component: None,
                        action,
                        route: "/admin/v1/config/draft/validate",
                        target_principal_id: None,
                        target_upstream: None,
                        api_key_id: None,
                        status: StatusCode::OK.as_u16(),
                        payload: None,
                    },
                )
                .await
                {
                    return audit_write_failed_response(action, &error);
                }
                Json(response).into_response()
            })
            .await
            {
                Ok(response) => response,
                Err(PostCommitAborted) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            }
        }
        Err(error) => settings_error_response(error, true),
    }
}

async fn save_config_file(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Json(request): Json<crate::settings::SaveConfigFileRequest>,
) -> axum::response::Response {
    let saved_at_unix_secs = cc_lb_clock::unix_secs(state.clock.now());
    let result = crate::settings::write_config_file(&state, request).await;
    match result {
        Ok(written) => {
            let post_commit_tracker = state.post_commit_tracker.clone();
            match complete_after_commit(&post_commit_tracker, async move {
                let response = written.finish(saved_at_unix_secs).await;
                let action = "config_save";
                if let Err(error) = record_admin_audit(
                    &state,
                    AdminAuditEvent {
                        identity: Some(&identity),
                        system_component: None,
                        action,
                        route: "/admin/v1/config/save",
                        target_principal_id: None,
                        target_upstream: None,
                        api_key_id: None,
                        status: StatusCode::OK.as_u16(),
                        payload: Some(json!({
                            "revision": response.revision,
                            "saved_at_unix_secs": response.saved_at_unix_secs,
                            "fingerprint": response.fingerprint.clone(),
                        })),
                    },
                )
                .await
                {
                    tracing::error!(
                        %error,
                        action,
                        "config file was saved but its success audit could not be recorded"
                    );
                }
                Json(response).into_response()
            })
            .await
            {
                Ok(response) => response,
                Err(PostCommitAborted) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            }
        }
        Err(error) => {
            let status = settings_error_status(&error);
            let reason = settings_error_code(&error);
            let action = "config_save_failed";
            if let Err(audit_error) = record_admin_audit(
                &state,
                AdminAuditEvent {
                    identity: Some(&identity),
                    system_component: None,
                    action,
                    route: "/admin/v1/config/save",
                    target_principal_id: None,
                    target_upstream: None,
                    api_key_id: None,
                    status: status.as_u16(),
                    payload: Some(json!({ "reason": reason })),
                },
            )
            .await
            {
                return audit_write_failed_response(action, &audit_error);
            }
            settings_error_response(error, true)
        }
    }
}

async fn download_config_draft(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Json(request): Json<crate::settings::DownloadConfigDraftRequest>,
) -> axum::response::Response {
    match crate::settings::download_config_draft(&state, request).await {
        Ok(bytes) => {
            let action = "config_download";
            if let Err(error) = record_admin_audit(
                &state,
                AdminAuditEvent {
                    identity: Some(&identity),
                    system_component: None,
                    action,
                    route: "/admin/v1/config/draft/download",
                    target_principal_id: None,
                    target_upstream: None,
                    api_key_id: None,
                    status: StatusCode::OK.as_u16(),
                    payload: None,
                },
            )
            .await
            {
                return audit_write_failed_response(action, &error);
            }
            (
                [
                    (header::CACHE_CONTROL, "no-store"),
                    (header::CONTENT_TYPE, "application/toml; charset=utf-8"),
                    (
                        header::CONTENT_DISPOSITION,
                        "attachment; filename=\"cc-lb.toml\"",
                    ),
                ],
                bytes,
            )
                .into_response()
        }
        Err(error) => settings_error_response(error, true),
    }
}

#[derive(Deserialize)]
struct ConfigHistoryQuery {
    limit: Option<usize>,
}

async fn get_config_history(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Query(query): Query<ConfigHistoryQuery>,
) -> axum::response::Response {
    let storage = match config_storage(&state) {
        Ok(storage) => storage,
        Err(error) => return settings_error_response(error, false),
    };
    let limit = query.limit.unwrap_or(20);
    match crate::settings::list_history(storage, limit).await {
        Ok(response) => {
            let action = "config_history_read";
            if let Err(error) = record_admin_audit(
                &state,
                AdminAuditEvent {
                    identity: Some(&identity),
                    system_component: None,
                    action,
                    route: "/admin/v1/config/history",
                    target_principal_id: None,
                    target_upstream: None,
                    api_key_id: None,
                    status: StatusCode::OK.as_u16(),
                    payload: Some(json!({ "limit": limit })),
                },
            )
            .await
            {
                return audit_write_failed_response(action, &error);
            }
            Json(response).into_response()
        }
        Err(error) => settings_error_response(error, false),
    }
}

async fn get_config_version(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Path(revision): Path<u64>,
) -> axum::response::Response {
    let storage = match config_storage(&state) {
        Ok(storage) => storage,
        Err(error) => return settings_error_response(error, false),
    };
    match crate::settings::config_version(storage, revision).await {
        Ok(response) => {
            let action = "config_history_read";
            if let Err(error) = record_admin_audit(
                &state,
                AdminAuditEvent {
                    identity: Some(&identity),
                    system_component: None,
                    action,
                    route: "/admin/v1/config/history/{revision}",
                    target_principal_id: None,
                    target_upstream: None,
                    api_key_id: None,
                    status: StatusCode::OK.as_u16(),
                    payload: Some(json!({ "revision": revision })),
                },
            )
            .await
            {
                return audit_write_failed_response(action, &error);
            }
            ([(header::CACHE_CONTROL, "no-store")], Json(response)).into_response()
        }
        Err(error) => settings_error_response(error, false),
    }
}

fn config_storage(state: &AdminState) -> Result<&dyn Storage, crate::settings::SettingsError> {
    state
        .storage
        .as_deref()
        .ok_or(crate::settings::SettingsError::StorageUnavailable)
}

fn settings_error_response(
    error: crate::settings::SettingsError,
    include_current_revision: bool,
) -> axum::response::Response {
    match error {
        crate::settings::SettingsError::StorageUnavailable => {
            storage_unavailable_response("storage_unavailable")
        }
        crate::settings::SettingsError::Storage(source) => {
            tracing::error!(error = %source, "admin config storage operation failed");
            storage_error_response(&source, "storage_error")
        }
        crate::settings::SettingsError::StaleDraftRevision { current } => {
            if include_current_revision {
                (
                    StatusCode::CONFLICT,
                    Json(json!({ "error": "stale_draft_revision", "current_revision": current })),
                )
                    .into_response()
            } else {
                dashboard_error(StatusCode::CONFLICT, "stale_draft_revision")
            }
        }
        crate::settings::SettingsError::DraftNotValidated => {
            dashboard_error(StatusCode::CONFLICT, "draft_not_validated")
        }
        crate::settings::SettingsError::FileChanged {
            current_fingerprint,
        } => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "file_changed",
                "current_fingerprint": current_fingerprint,
            })),
        )
            .into_response(),
        crate::settings::SettingsError::FileNotWritable(reason) => (
            StatusCode::CONFLICT,
            Json(json!({ "error": "file_not_writable", "reason": reason })),
        )
            .into_response(),
        crate::settings::SettingsError::ConfigPathMissing => {
            dashboard_error(StatusCode::CONFLICT, "config_path_missing")
        }
        crate::settings::SettingsError::VersionNotFound => {
            dashboard_error(StatusCode::NOT_FOUND, "config_version_not_found")
        }
        crate::settings::SettingsError::VersionWithoutConfig => {
            dashboard_error(StatusCode::CONFLICT, "config_version_not_stored")
        }
        crate::settings::SettingsError::DeploymentOwned(field) => (
            StatusCode::CONFLICT,
            Json(json!({ "error": "deployment_owned_config", "field": field })),
        )
            .into_response(),
        crate::settings::SettingsError::Validation(report) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "validation_failed", "validation": report })),
        )
            .into_response(),
        crate::settings::SettingsError::Io(source) => {
            tracing::error!(error = %source, "admin config file operation failed");
            dashboard_error(StatusCode::INTERNAL_SERVER_ERROR, "config_io_error")
        }
        crate::settings::SettingsError::Config(_) => {
            tracing::error!("admin config processing failed");
            dashboard_error(StatusCode::BAD_REQUEST, "config_invalid")
        }
        crate::settings::SettingsError::Schema(source) => {
            tracing::error!(error = %source, "admin config schema serialization failed");
            dashboard_error(StatusCode::INTERNAL_SERVER_ERROR, "schema_error")
        }
    }
}

fn settings_error_status(error: &crate::settings::SettingsError) -> StatusCode {
    match error {
        crate::settings::SettingsError::StorageUnavailable => StatusCode::SERVICE_UNAVAILABLE,
        crate::settings::SettingsError::Storage(_)
        | crate::settings::SettingsError::Io(_)
        | crate::settings::SettingsError::Schema(_) => StatusCode::INTERNAL_SERVER_ERROR,
        crate::settings::SettingsError::StaleDraftRevision { .. }
        | crate::settings::SettingsError::DraftNotValidated
        | crate::settings::SettingsError::FileChanged { .. }
        | crate::settings::SettingsError::FileNotWritable(_)
        | crate::settings::SettingsError::ConfigPathMissing
        | crate::settings::SettingsError::VersionWithoutConfig
        | crate::settings::SettingsError::DeploymentOwned(_) => StatusCode::CONFLICT,
        crate::settings::SettingsError::VersionNotFound => StatusCode::NOT_FOUND,
        crate::settings::SettingsError::Validation(_)
        | crate::settings::SettingsError::Config(_) => StatusCode::BAD_REQUEST,
    }
}

fn settings_error_code(error: &crate::settings::SettingsError) -> &'static str {
    match error {
        crate::settings::SettingsError::StorageUnavailable => "storage_unavailable",
        crate::settings::SettingsError::Storage(_) => "storage_error",
        crate::settings::SettingsError::StaleDraftRevision { .. } => "stale_draft_revision",
        crate::settings::SettingsError::DraftNotValidated => "draft_not_validated",
        crate::settings::SettingsError::FileChanged { .. } => "file_changed",
        crate::settings::SettingsError::FileNotWritable(_) => "file_not_writable",
        crate::settings::SettingsError::ConfigPathMissing => "config_path_missing",
        crate::settings::SettingsError::VersionNotFound => "config_version_not_found",
        crate::settings::SettingsError::VersionWithoutConfig => "config_version_not_stored",
        crate::settings::SettingsError::DeploymentOwned(_) => "deployment_owned_config",
        crate::settings::SettingsError::Validation(_) => "validation_failed",
        crate::settings::SettingsError::Io(_) => "config_io_error",
        crate::settings::SettingsError::Config(_) => "config_invalid",
        crate::settings::SettingsError::Schema(_) => "schema_error",
    }
}

fn storage_error_response(source: &StorageError, error: &str) -> axum::response::Response {
    tracing::error!(%source, "admin storage operation failed");
    dashboard_error(StatusCode::INTERNAL_SERVER_ERROR, error)
}

fn storage_unavailable_response(error: &str) -> axum::response::Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(header::RETRY_AFTER, "1")],
        Json(json!({ "error": error })),
    )
        .into_response()
}

fn dashboard_error(status: StatusCode, error: &str) -> axum::response::Response {
    (status, Json(json!({ "error": error }))).into_response()
}

fn audit_write_failed_response(action: &str, error: &StorageError) -> axum::response::Response {
    tracing::error!(%error, action, "admin audit write failed");
    dashboard_error(StatusCode::INTERNAL_SERVER_ERROR, "audit_write_failed")
}

#[cfg(test)]
pub(crate) mod tests {
    use opentelemetry::Value;
    use opentelemetry::trace::{Status, TracerProvider as _};
    use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};
    use tower::ServiceExt as _;
    use tracing_subscriber::prelude::*;

    use super::*;

    #[test]
    fn admin_status_is_exported_as_integer_without_changing_error_classification() {
        let exporter = InMemorySpanExporter::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(exporter.clone())
            .build();
        let subscriber = tracing_subscriber::registry()
            .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("admin-status")));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("admin test runtime");
        tracing::subscriber::with_default(subscriber, || {
            runtime.block_on(async {
                for status in [
                    StatusCode::OK,
                    StatusCode::BAD_REQUEST,
                    StatusCode::SERVICE_UNAVAILABLE,
                ] {
                    let router = with_request_tracing(
                        Router::new()
                            .route("/admin/status-test", get(move || async move { status })),
                    );
                    let response = router
                        .oneshot(
                            Request::builder()
                                .uri("/admin/status-test")
                                .body(Body::empty())
                                .expect("admin request"),
                        )
                        .await
                        .expect("admin handler response");
                    assert_eq!(response.status(), status);
                }
            });
        });
        provider.force_flush().expect("flush admin spans");
        let spans = exporter.get_finished_spans().expect("exported admin spans");
        assert_eq!(spans.len(), 3);
        for (span, status) in spans.into_iter().zip([
            StatusCode::OK,
            StatusCode::BAD_REQUEST,
            StatusCode::SERVICE_UNAVAILABLE,
        ]) {
            let attribute = |name| {
                span.attributes
                    .iter()
                    .find(|attribute| attribute.key.as_str() == name)
                    .map(|attribute| &attribute.value)
            };
            assert_eq!(
                attribute("http.response.status_code"),
                Some(&Value::I64(i64::from(status.as_u16()))),
            );
            assert_eq!(
                attribute("http.route"),
                Some(&Value::String("/admin/status-test".into())),
            );
            let expected_error = if status.is_success() {
                None
            } else {
                Some(Value::String(status.as_str().to_owned().into()))
            };
            assert_eq!(attribute("error.type"), expected_error.as_ref());
            assert_eq!(
                matches!(span.status, Status::Error { .. }),
                status.is_server_error(),
            );
        }
        provider.shutdown().expect("shutdown admin provider");
    }

    struct NoopSignerFactory;

    impl cc_lb_upstream::ApiKeyAwareSignerFactory for NoopSignerFactory {
        fn with_router_choice(
            &self,
            _router_chosen_upstream_name: String,
        ) -> std::sync::Arc<dyn cc_lb_upstream::SignerFactory> {
            std::sync::Arc::new(NoopSignerFactory)
        }
    }

    #[async_trait::async_trait]
    impl cc_lb_upstream::SignerFactory for NoopSignerFactory {
        async fn build(
            &self,
            _upstream: &cc_lb_domain::Upstream,
        ) -> Result<std::sync::Arc<dyn cc_lb_upstream::Signer>, cc_lb_upstream::SignerError>
        {
            Err(cc_lb_upstream::SignerError::MissingCredentials {
                reason: "noop test signer factory".to_owned(),
            })
        }
    }

    pub(crate) fn test_state_without_storage() -> AdminState {
        use std::collections::HashMap;
        use std::sync::Arc;

        use cc_lb_aead::AeadService;
        use cc_lb_clock::SystemClock;
        use cc_lb_config::Config;
        use cc_lb_control::api_keys::principal_view::PrincipalView;
        use cc_lb_control::{
            DynamicViewBuilder, DynamicViewHolder, anthropic_api_key::AnthropicOrgApi,
        };

        let view = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(NoopSignerFactory))
            .principal_view(Arc::new(PrincipalView::from_db(&[], HashMap::new())))
            .build();
        AdminState {
            config_path: None,
            build: crate::AdminBuildInfo {
                git_sha: "test-git-sha",
                rustc: "test-rustc",
                profile: "test-profile",
                target: "test-target",
            },
            startup_config_overrides: Default::default(),
            storage: None,
            key_store: None,
            aead: Arc::new(AeadService::from_master_key([0; 32])),
            lifecycle: None,
            lazy_refresher: None,
            runtime: None,
            data_dir: None,
            warmup_dialect_dispatcher: None,
            warmup_window_verifier: None,
            limit_reset_usage_refresh: None,
            dynamic_view: Arc::new(DynamicViewHolder::new(view)),
            config: Arc::new(Config::default()),
            dynamic_view_rebinder: None,
            scheduler: None,
            admin_auth: Arc::new(crate::auth::AdminAuthenticator::new(vec![Arc::new(
                crate::auth::static_token::StaticTokenProvider::new(
                    "test",
                    "test-admin-token".to_owned(),
                ),
            )])),
            start_time: std::time::Instant::now(),
            event_bus: None,
            storage_tail: crate::events::storage_tail_channel(),
            clock: Arc::new(SystemClock),
            anthropic_org_api: AnthropicOrgApi::production()
                .expect("production Anthropic origin parses"),
            post_commit_tracker: Default::default(),
        }
    }

    /// Pins the intentionally unauthenticated admin listener allowlist documented in
    /// `AGENTS.md` and `web/PRODUCT.md`.
    #[tokio::test]
    async fn admin_unauthenticated_surface_matches_documented_allowlist() {
        let router = build_router(test_state_without_storage());

        let health_response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/admin/health")
                    .body(Body::empty())
                    .expect("health request"),
            )
            .await
            .expect("health response");
        assert_eq!(health_response.status(), StatusCode::OK);

        #[cfg(feature = "embed-spa")]
        {
            let spa_response = router
                .clone()
                .oneshot(
                    Request::builder()
                        .uri("/")
                        .body(Body::empty())
                        .expect("spa index request"),
                )
                .await
                .expect("spa index response");
            assert_ne!(spa_response.status(), StatusCode::UNAUTHORIZED);
        }

        for path in [
            "/admin/v1/status",
            "/admin/v1/upstreams",
            "/admin/v1/connect",
            "/admin/v1/federation/issuers",
            "/admin/v1/principals",
            "/admin/v1/principals/test/keys",
            "/admin/v1/audit",
            "/admin/v1/dashboard/summary",
            "/admin/v1/events/recent",
            "/admin/v1/config/editor",
        ] {
            let response = router
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(path)
                        .body(Body::empty())
                        .expect("protected admin request"),
                )
                .await
                .expect("protected admin response");
            assert_eq!(
                response.status(),
                StatusCode::UNAUTHORIZED,
                "route {path} must reject unauthenticated callers"
            );
        }

        let authed_response = router
            .oneshot(
                Request::builder()
                    .uri("/admin/v1/status")
                    .header(header::AUTHORIZATION, "Bearer test-admin-token")
                    .body(Body::empty())
                    .expect("authenticated status request"),
            )
            .await
            .expect("authenticated status response");
        assert_ne!(authed_response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn registered_route_without_a_permission_mapping_stays_forbidden() {
        let state = test_state_without_storage();
        let routes = protected_routes()
            .into_router()
            .route("/admin/v1/forgotten-get", get(|| async { "reached" }))
            .route("/admin/v1/forgotten-any", any(|| async { "reached" }));
        let router = protect_routes(routes, &state).with_state(state);

        for (method, path, authenticated, expected) in [
            (
                "GET",
                "/admin/v1/forgotten-get",
                true,
                StatusCode::FORBIDDEN,
            ),
            (
                "GET",
                "/admin/v1/forgotten-any",
                true,
                StatusCode::FORBIDDEN,
            ),
            (
                "PATCH",
                "/admin/v1/forgotten-any",
                true,
                StatusCode::FORBIDDEN,
            ),
            (
                "GET",
                "/admin/v1/forgotten-get",
                false,
                StatusCode::UNAUTHORIZED,
            ),
            (
                "GET",
                "/admin/v1/forgotten-any",
                false,
                StatusCode::UNAUTHORIZED,
            ),
        ] {
            let mut request = Request::builder().method(method).uri(path);
            if authenticated {
                request = request.header(header::AUTHORIZATION, "Bearer test-admin-token");
            }
            let response = router
                .clone()
                .oneshot(request.body(Body::empty()).expect("request"))
                .await
                .expect("response");
            assert_eq!(response.status(), expected, "{method} {path}");
        }
    }
}
