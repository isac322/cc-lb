use std::{collections::BTreeSet, sync::Arc};

use axum::{
    Json,
    extract::{Extension, State},
    http::header,
    response::IntoResponse,
    routing::get,
};
use cc_lb_storage_api::{RbacMode, RbacRequestView};
use serde::Serialize;

use crate::{
    AdminState,
    auth::{AdminActorKind, AdminAuthMode, AdminIdentity, ViewAsRole},
    rbac::{catalog::CATALOG, routes::ProtectedRouter},
};

pub(crate) fn router() -> ProtectedRouter {
    ProtectedRouter::new().route("/admin/v1/auth/session", get(auth_session))
}

#[derive(Serialize)]
struct AuthSessionResponse {
    authority: String,
    subject: String,
    kind: AdminActorKind,
    provider_id: String,
    email: Option<String>,
    display_name: Option<String>,
    expires_at_unix_secs: Option<u64>,
    auth_mode: AdminAuthMode,
    permissions: BTreeSet<&'static str>,
    catalog_epoch: u64,
    mode: RbacMode,
    actor_id: Option<String>,
    actor_etag: Option<u64>,
    settings_etag: u64,
    view_as: Option<ViewAsRole>,
}

async fn auth_session(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Extension(view): Extension<Arc<RbacRequestView>>,
    view_as: Option<Extension<ViewAsRole>>,
) -> impl IntoResponse {
    let view_as = view_as.map(|Extension(role)| role);
    let permissions = if identity.kind == AdminActorKind::BreakGlass && view_as.is_none() {
        CATALOG.desired(false)
    } else {
        CATALOG.grants(view.permissions.iter().map(String::as_str))
    };
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(AuthSessionResponse {
            authority: identity.authority,
            subject: identity.subject,
            kind: identity.kind,
            provider_id: identity.provider_id,
            email: identity.email,
            display_name: identity.display_name,
            expires_at_unix_secs: identity.expires_at_unix_secs,
            auth_mode: state.admin_auth.mode(),
            permissions,
            catalog_epoch: view.settings.catalog_epoch,
            mode: view.settings.mode,
            actor_id: view.actor.as_ref().map(|actor| actor.id.clone()),
            actor_etag: view.actor.as_ref().map(|actor| actor.etag),
            settings_etag: view.settings.etag,
            view_as,
        }),
    )
}
