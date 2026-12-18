use axum::{
    Json,
    extract::{Extension, FromRequestParts, Path, State, rejection::ExtensionRejection},
    http::{HeaderValue, Method, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use cc_lb_storage_api::{
    RBAC_BUILTIN_VIEWER_ID, RbacMode, RbacRejection, RbacRoleRow, RbacSnapshot, StorageError,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    catalog::CATALOG,
    planner::{Operation, permission_delta, plan},
    policy::{WriteContext, actor_bindings, reject},
    routes::ProtectedRouter,
};
use crate::{
    AdminState,
    auth::{AdminIdentity, WriteAdmission, record_policy_decision},
    v1::principals::parse_revision,
};

pub(crate) fn router() -> ProtectedRouter {
    ProtectedRouter::new()
        .route("/admin/v1/rbac/roles", get(list_roles).post(create_role))
        .route(
            "/admin/v1/rbac/roles/{id}",
            put(save_role).delete(delete_role),
        )
        .route("/admin/v1/rbac/roles/{id}/proposal", get(get_proposal))
        .route("/admin/v1/rbac/roles/{id}/apply", post(apply))
        .route("/admin/v1/rbac/actors", get(list_actors))
        .route("/admin/v1/rbac/actors/{actor_id}/bindings", post(bind))
        .route(
            "/admin/v1/rbac/actors/{actor_id}/bindings/builtin",
            put(replace_builtin),
        )
        .route(
            "/admin/v1/rbac/actors/{actor_id}/bindings/{binding_id}",
            delete(unbind),
        )
        .route(
            "/admin/v1/rbac/actors/{actor_id}/disable",
            post(disable_actor),
        )
        .route(
            "/admin/v1/rbac/actors/{actor_id}/enable",
            post(enable_actor),
        )
        .route("/admin/v1/rbac/settings", get(get_settings))
        .route(
            "/admin/v1/rbac/settings/default",
            put(set_default).delete(clear_default),
        )
        .route("/admin/v1/rbac/settings/mode", post(transition_mode))
}

pub(crate) enum ApiError {
    StorageUnavailable,
    InvalidProfile,
    InvalidIfMatch,
    InvalidViewAsRole,
    MissingCommittedTarget,
    Storage(StorageError),
    Policy(RbacRejection),
}

impl From<StorageError> for ApiError {
    fn from(error: StorageError) -> Self {
        Self::Storage(error)
    }
}

impl From<RbacRejection> for ApiError {
    fn from(error: RbacRejection) -> Self {
        Self::Policy(error)
    }
}

impl ApiError {
    pub(crate) fn status(&self) -> StatusCode {
        match self {
            Self::StorageUnavailable
            | Self::InvalidProfile
            | Self::Storage(StorageError::Unavailable { .. }) => StatusCode::SERVICE_UNAVAILABLE,
            Self::InvalidIfMatch | Self::InvalidViewAsRole => StatusCode::BAD_REQUEST,
            Self::Storage(StorageError::Conflict { .. }) => StatusCode::CONFLICT,
            Self::Storage(_) | Self::MissingCommittedTarget => StatusCode::INTERNAL_SERVER_ERROR,
            Self::Policy(error) => match error.code.as_str() {
                "forbidden" | "actor_disabled" | "actor_kind_mismatch" => StatusCode::FORBIDDEN,
                "rbac_not_found" => StatusCode::NOT_FOUND,
                "if_match_required" => StatusCode::PRECONDITION_REQUIRED,
                "unknown_permission" | "invalid_role_name" | "builtin_role_required" => {
                    StatusCode::BAD_REQUEST
                }
                "rbac_profile_mismatch" => StatusCode::SERVICE_UNAVAILABLE,
                _ => StatusCode::CONFLICT,
            },
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.status();
        let body = match self {
            Self::StorageUnavailable => json!({"error": "storage_unavailable"}),
            Self::InvalidProfile => json!({"error": "rbac_profile_unavailable"}),
            Self::InvalidIfMatch => json!({"error": "invalid_if_match"}),
            Self::InvalidViewAsRole => json!({
                "error": "invalid_view_as_role",
                "message": "Invalid X-CC-LB-View-As-Role header."
            }),
            Self::MissingCommittedTarget => {
                tracing::error!("committed RBAC snapshot is missing its target");
                json!({"error": "rbac_policy_error"})
            }
            Self::Storage(StorageError::Conflict { .. }) => json!({"error": "rbac_conflict"}),
            Self::Storage(error) => {
                tracing::warn!(%error, "admin policy storage operation failed");
                json!({"error": "rbac_storage_error"})
            }
            Self::Policy(error) => {
                json!({"error": error.code, "message": error.message, "details": error.details})
            }
        };
        (status, Json(body)).into_response()
    }
}

struct Writer {
    state: AdminState,
    identity: AdminIdentity,
    admission: WriteAdmission,
    method: Method,
    if_match: Option<HeaderValue>,
}

impl FromRequestParts<AdminState> for Writer {
    type Rejection = ExtensionRejection;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AdminState,
    ) -> Result<Self, Self::Rejection> {
        let Extension(identity) = Extension::from_request_parts(parts, state).await?;
        let Extension(admission) = Extension::from_request_parts(parts, state).await?;
        Ok(Self {
            state: state.clone(),
            identity,
            admission,
            method: parts.method.clone(),
            if_match: parts.headers.get(header::IF_MATCH).cloned(),
        })
    }
}

impl Writer {
    fn etag(&self) -> Result<Option<u64>, ApiError> {
        self.if_match
            .as_ref()
            .map(|value| {
                value
                    .to_str()
                    .ok()
                    .and_then(parse_revision)
                    .ok_or(ApiError::InvalidIfMatch)
            })
            .transpose()
    }

    async fn commit(&self, id: Uuid, operation: Operation) -> Result<RbacSnapshot, ApiError> {
        let context = WriteContext {
            profile: &self.admission.profile,
            catalog: CATALOG,
            now: cc_lb_clock::unix_secs(self.state.clock.now()),
            id,
            route: self.admission.path.as_str(),
        };
        let storage = self
            .state
            .storage
            .as_deref()
            .ok_or(ApiError::StorageUnavailable)?;
        storage
            .rbac_write(
                &|snapshot| plan(snapshot, &context, &self.identity, &operation),
                context.now,
            )
            .await?
            .map_err(|rejection| {
                let error = ApiError::from(rejection);
                if error.status() == StatusCode::FORBIDDEN {
                    record_policy_decision(
                        &self.state,
                        &self.identity,
                        "authz_denied",
                        self.method.as_str(),
                        context.route,
                        self.admission.rule.audit_permission(),
                        StatusCode::FORBIDDEN,
                    );
                }
                error
            })
    }
}

async fn snapshot(state: &AdminState) -> Result<RbacSnapshot, ApiError> {
    Ok(state
        .storage
        .as_deref()
        .ok_or(ApiError::StorageUnavailable)?
        .rbac_snapshot()
        .await?)
}

fn json_with_etag(status: StatusCode, etag: u64, body: impl Serialize) -> Response {
    (
        status,
        [
            (header::ETAG, format!("W/\"{etag}\"")),
            (header::CACHE_CONTROL, "no-store".to_owned()),
        ],
        Json(body),
    )
        .into_response()
}

fn role_view(role: &RbacRoleRow) -> Value {
    let permissions = CATALOG.grants(role.permissions.iter().map(String::as_str));
    let unresolved_permission_count = role
        .permissions
        .iter()
        .filter(|name| CATALOG.resolve(name).is_none())
        .count();
    json!({
        "id": role.id, "key": role.key, "name": role.name, "kind": role.kind,
        "etag": role.etag, "permissions": permissions, "unresolved_permission_count": unresolved_permission_count,
        "proposal_pending": role.pending.is_some(),
    })
}

async fn list_roles(State(state): State<AdminState>) -> Result<impl IntoResponse, ApiError> {
    let snapshot = snapshot(&state).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "catalog_epoch": snapshot.settings.catalog_epoch,
            "catalog": CATALOG.permissions,
            "roles": snapshot.roles.iter().map(role_view).collect::<Vec<_>>(),
        })),
    ))
}

async fn get_proposal(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let snapshot = snapshot(&state).await?;
    let role = snapshot
        .roles
        .iter()
        .find(|role| role.id == id)
        .ok_or_else(|| reject("rbac_not_found", "The live role does not exist."))?;
    let proposal = role.pending.as_ref().map(|proposal| {
        let (additions, removals) = permission_delta(&role.permissions, &proposal.permissions);
        json!({"release": proposal.release, "epoch": proposal.epoch, "additions": additions,
            "removals": removals, "requires_clear_default": false })
    });
    Ok(json_with_etag(
        StatusCode::OK,
        role.etag,
        json!({"role_id": id, "etag": role.etag, "proposal": proposal}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateRole {
    key: String,
    name: String,
    permissions: Vec<String>,
}

async fn create_role(writer: Writer, Json(body): Json<CreateRole>) -> Result<Response, ApiError> {
    let id = Uuid::now_v7();
    let snapshot = writer
        .commit(
            id,
            Operation::CreateRole {
                key: body.key,
                name: body.name,
                permissions: body.permissions,
            },
        )
        .await?;
    role_result(&snapshot, &id.to_string(), StatusCode::CREATED)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveRole {
    name: Option<String>,
    permissions: Vec<String>,
    #[serde(default)]
    remove_unresolved: bool,
}

async fn save_role(
    writer: Writer,
    Path(id): Path<String>,
    Json(body): Json<SaveRole>,
) -> Result<Response, ApiError> {
    let snapshot = writer
        .commit(
            Uuid::now_v7(),
            Operation::SaveRole {
                id: id.clone(),
                etag: writer.etag()?,
                name: body.name,
                permissions: body.permissions,
                remove_unresolved: body.remove_unresolved,
            },
        )
        .await?;
    role_result(&snapshot, &id, StatusCode::OK)
}

async fn delete_role(writer: Writer, Path(id): Path<String>) -> Result<StatusCode, ApiError> {
    writer
        .commit(
            Uuid::now_v7(),
            Operation::DeleteRole {
                id,
                etag: writer.etag()?,
            },
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyProposal {
    epoch: Option<u64>,
    release: Option<String>,
}

async fn apply(
    writer: Writer,
    Path(id): Path<String>,
    Json(body): Json<ApplyProposal>,
) -> Result<Response, ApiError> {
    let snapshot = writer
        .commit(
            Uuid::now_v7(),
            Operation::Apply {
                id: id.clone(),
                etag: writer.etag()?,
                epoch: body.epoch,
                release: body.release,
            },
        )
        .await?;
    role_result(&snapshot, &id, StatusCode::OK)
}

fn role_result(
    snapshot: &RbacSnapshot,
    id: &str,
    status: StatusCode,
) -> Result<Response, ApiError> {
    let role = snapshot
        .roles
        .iter()
        .find(|role| role.id == id)
        .ok_or(ApiError::MissingCommittedTarget)?;
    Ok(json_with_etag(
        status,
        role.etag,
        json!({"id": role.id, "etag": role.etag}),
    ))
}

async fn list_actors(State(state): State<AdminState>) -> Result<impl IntoResponse, ApiError> {
    let snapshot = snapshot(&state).await?;
    let actors: Vec<_> = snapshot.actors.iter().map(|actor| json!({
        "actor": actor, "bindings": actor_bindings(&snapshot, &actor.id).collect::<Vec<_>>(),
    })).collect();
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"actors": actors})),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectRole {
    role_id: String,
    role_etag: Option<u64>,
}

async fn bind(
    writer: Writer,
    Path(actor_id): Path<String>,
    Json(body): Json<SelectRole>,
) -> Result<Response, ApiError> {
    change_binding(writer, actor_id, body, false).await
}

async fn replace_builtin(
    writer: Writer,
    Path(actor_id): Path<String>,
    Json(body): Json<SelectRole>,
) -> Result<Response, ApiError> {
    change_binding(writer, actor_id, body, true).await
}

async fn change_binding(
    writer: Writer,
    actor_id: String,
    body: SelectRole,
    replace_builtin: bool,
) -> Result<Response, ApiError> {
    let snapshot = writer
        .commit(
            Uuid::now_v7(),
            Operation::Bind {
                actor_id: actor_id.clone(),
                etag: writer.etag()?,
                role_id: body.role_id.clone(),
                role_etag: body.role_etag,
                replace_builtin,
            },
        )
        .await?;
    let binding = actor_bindings(&snapshot, &actor_id)
        .find(|binding| binding.role_id == body.role_id)
        .ok_or(ApiError::MissingCommittedTarget)?;
    let mut response = actor_result(&snapshot, &actor_id, Some(&binding.id))?;
    if !replace_builtin {
        *response.status_mut() = StatusCode::CREATED;
    }
    Ok(response)
}

async fn unbind(
    writer: Writer,
    Path((actor_id, binding_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let snapshot = writer
        .commit(
            Uuid::now_v7(),
            Operation::Unbind {
                actor_id: actor_id.clone(),
                etag: writer.etag()?,
                binding_id,
            },
        )
        .await?;
    actor_result(&snapshot, &actor_id, None)
}

async fn disable_actor(writer: Writer, Path(actor_id): Path<String>) -> Result<Response, ApiError> {
    set_disabled(writer, actor_id, true).await
}

async fn enable_actor(writer: Writer, Path(actor_id): Path<String>) -> Result<Response, ApiError> {
    set_disabled(writer, actor_id, false).await
}

async fn set_disabled(
    writer: Writer,
    actor_id: String,
    disabled: bool,
) -> Result<Response, ApiError> {
    let snapshot = writer
        .commit(
            Uuid::now_v7(),
            Operation::SetDisabled {
                actor_id: actor_id.clone(),
                etag: writer.etag()?,
                disabled,
            },
        )
        .await?;
    actor_result(&snapshot, &actor_id, None)
}

fn actor_result(
    snapshot: &RbacSnapshot,
    id: &str,
    binding_id: Option<&str>,
) -> Result<Response, ApiError> {
    let actor = snapshot
        .actors
        .iter()
        .find(|actor| actor.id == id)
        .ok_or(ApiError::MissingCommittedTarget)?;
    Ok(json_with_etag(
        StatusCode::OK,
        actor.etag,
        json!({"actor_id": id, "etag": actor.etag, "binding_id": binding_id}),
    ))
}

async fn get_settings(State(state): State<AdminState>) -> Result<Response, ApiError> {
    Ok(settings_response(&snapshot(&state).await?))
}

fn settings_response(snapshot: &RbacSnapshot) -> Response {
    let settings = &snapshot.settings;
    // Kept truthful for in-flight legacy SPA tabs during rolling upgrades:
    // true only when adopted Viewer contains solely non-starred viewer permissions.
    let viewer_default_eligible = snapshot
        .roles
        .iter()
        .find(|role| role.id == RBAC_BUILTIN_VIEWER_ID)
        .is_some_and(|viewer| {
            viewer.permissions.iter().all(|name| {
                CATALOG
                    .resolve(name)
                    .and_then(|resolved| CATALOG.permission(resolved))
                    .is_some_and(|permission| permission.viewer && !permission.starred)
            })
        });
    json_with_etag(
        StatusCode::OK,
        settings.etag,
        json!({"mode": settings.mode, "default_role_id": settings.default_role_id,
        "etag": settings.etag, "catalog_epoch": settings.catalog_epoch, "viewer_default_eligible": viewer_default_eligible }),
    )
}

async fn set_default(writer: Writer, Json(body): Json<SelectRole>) -> Result<Response, ApiError> {
    let snapshot = writer
        .commit(
            Uuid::now_v7(),
            Operation::SetDefault {
                etag: writer.etag()?,
                selection: Some((body.role_id, body.role_etag)),
            },
        )
        .await?;
    Ok(settings_response(&snapshot))
}

async fn clear_default(writer: Writer) -> Result<Response, ApiError> {
    let snapshot = writer
        .commit(
            Uuid::now_v7(),
            Operation::SetDefault {
                etag: writer.etag()?,
                selection: None,
            },
        )
        .await?;
    Ok(settings_response(&snapshot))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TransitionMode {
    from: Option<RbacMode>,
    to: RbacMode,
}

async fn transition_mode(
    writer: Writer,
    Json(body): Json<TransitionMode>,
) -> Result<Response, ApiError> {
    let snapshot = writer
        .commit(
            Uuid::now_v7(),
            Operation::TransitionMode {
                etag: writer.etag()?,
                from: body.from,
                to: body.to,
            },
        )
        .await?;
    Ok(settings_response(&snapshot))
}
