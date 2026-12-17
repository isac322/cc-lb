use std::{sync::Arc, time::Duration};

use axum::{
    extract::{MatchedPath, Request},
    http::StatusCode,
};
use cc_lb_storage_api::RbacRequestView;
use serde_json::json;
use uuid::Uuid;

use super::{AdminActorKind, AdminIdentity};
use crate::{
    AdminState,
    audit::{AdminAuditEvent, admin_audit_entry},
    rbac::{
        AdmissionProfile,
        catalog::{CATALOG, MANAGER},
        http::ApiError,
        planner::enroll,
        policy::{
            WriteContext, adopted_permissions, enrolled_actor, forbidden, profile_fence,
            verify_actor,
        },
        routes::{GrantedProjection, RouteRule, rule},
    },
};

const POLICY_AUDIT_TIMEOUT: Duration = Duration::from_secs(2);

#[cfg(test)]
mod tests;

#[derive(Clone)]
pub(crate) struct AuthLayerState {
    pub admin: AdminState,
    profile: Option<Arc<AdmissionProfile>>,
}

impl AuthLayerState {
    pub(crate) fn new(admin: AdminState) -> Self {
        let config = &admin.config.admin.auth;
        let profile = if config.providers.is_empty() {
            None
        } else {
            AdmissionProfile::from_config(config)
                .inspect_err(|error| tracing::warn!(%error, "invalid admin admission profile"))
                .ok()
                .map(Arc::new)
        };
        Self { admin, profile }
    }
}

#[derive(Clone)]
pub(crate) struct WriteAdmission {
    pub profile: Arc<AdmissionProfile>,
    pub path: MatchedPath,
    pub rule: RouteRule,
}

pub(super) async fn authorize(
    layer: &AuthLayerState,
    identity: &AdminIdentity,
    request: &mut Request,
) -> Result<(), ApiError> {
    let matched_path = request.extensions().get::<MatchedPath>().cloned();
    let path = matched_path.as_ref().map_or("unknown", MatchedPath::as_str);
    let method = request.method().as_str();
    let decision = rule(request.method(), path);
    let Some(decision) = decision else {
        record_policy_decision(
            &layer.admin,
            identity,
            "authz_denied",
            method,
            path,
            None,
            StatusCode::FORBIDDEN,
        );
        return Err(ApiError::from(forbidden()));
    };
    let result = request_view(layer, identity, path).await;
    let view = match result {
        Ok(view) => view,
        Err(error) => {
            record_policy_decision(
                &layer.admin,
                identity,
                "authz_denied",
                method,
                path,
                decision.audit_permission(),
                error.status(),
            );
            return Err(error);
        }
    };
    let is_break_glass = identity.kind == AdminActorKind::BreakGlass;
    let has = |permission| is_break_glass || CATALOG.includes(&view.permissions, permission);
    let denied = match decision {
        RouteRule::Session => None,
        RouteRule::Ordinary(permission) | RouteRule::WithProjection { permission, .. } => {
            match view.settings.mode {
                cc_lb_storage_api::RbacMode::Off => None,
                cc_lb_storage_api::RbacMode::Shadow => {
                    if !has(permission) {
                        record_policy_decision(
                            &layer.admin,
                            identity,
                            "shadow_would_deny",
                            method,
                            path,
                            Some(permission),
                            StatusCode::OK,
                        );
                    }
                    None
                }
                cc_lb_storage_api::RbacMode::Enforce => (!has(permission)).then_some(permission),
            }
        }
        RouteRule::Management(permissions) => permissions
            .iter()
            .copied()
            .find(|permission| !has(permission)),
        RouteRule::ModeTransition => {
            if !is_break_glass && identity.kind != AdminActorKind::Human {
                Some(MANAGER[0])
            } else {
                MANAGER.into_iter().find(|permission| !has(permission))
            }
        }
    };
    if let Some(permission) = denied {
        record_policy_decision(
            &layer.admin,
            identity,
            "authz_denied",
            method,
            path,
            Some(permission),
            StatusCode::FORBIDDEN,
        );
        return Err(ApiError::from(forbidden()));
    }
    match decision {
        RouteRule::Session => {
            request.extensions_mut().insert(Arc::new(view));
        }
        RouteRule::Management(_) | RouteRule::ModeTransition => {
            request.extensions_mut().insert(WriteAdmission {
                profile: Arc::clone(layer.profile.as_ref().expect("profile fence passed")),
                path: matched_path.expect("mapped path"),
                rule: decision,
            });
        }
        RouteRule::WithProjection { projection, .. } => {
            if view.settings.mode != cc_lb_storage_api::RbacMode::Enforce || has(projection) {
                request
                    .extensions_mut()
                    .insert(GrantedProjection(projection));
            }
        }
        RouteRule::Ordinary(_) => {}
    }
    Ok(())
}

async fn request_view(
    layer: &AuthLayerState,
    identity: &AdminIdentity,
    path: &str,
) -> Result<RbacRequestView, ApiError> {
    let state = &layer.admin;
    let storage = state
        .storage
        .as_deref()
        .ok_or(ApiError::StorageUnavailable)?;
    let profile = layer.profile.as_deref().ok_or(ApiError::InvalidProfile)?;
    let view = storage
        .rbac_request_view(&identity.authority, &identity.subject)
        .await?;
    profile_fence(profile, &view.settings)?;
    if identity.kind == AdminActorKind::BreakGlass {
        return Ok(view);
    }
    if let Some(actor) = &view.actor {
        verify_actor(actor, identity)?;
        return Ok(view);
    }
    // An older compatible reader may serve without enrolling a previously unseen identity.
    if view.settings.catalog_epoch > CATALOG.epoch {
        return Ok(view);
    }
    let context = WriteContext {
        profile,
        catalog: CATALOG,
        now: cc_lb_clock::unix_secs(state.clock.now()),
        id: Uuid::now_v7(),
        route: path,
    };
    let snapshot = storage
        .rbac_write(
            &|snapshot| enroll(snapshot, &context, identity),
            context.now,
        )
        .await??;
    let actor = enrolled_actor(&snapshot, identity).ok_or(ApiError::MissingCommittedTarget)?;
    let permissions = CATALOG
        .grants(adopted_permissions(&snapshot, &actor.id))
        .into_iter()
        .map(str::to_owned)
        .collect();
    Ok(RbacRequestView {
        actor: Some(actor.clone()),
        permissions,
        settings: snapshot.settings,
    })
}

pub(crate) fn record_policy_decision(
    state: &AdminState,
    identity: &AdminIdentity,
    action: &'static str,
    method: &str,
    path: &str,
    permission: Option<&str>,
    status: StatusCode,
) {
    let Some(storage) = &state.storage else {
        return;
    };
    let Ok(permit) = state
        .admin_auth
        .policy_audit_slots
        .clone()
        .try_acquire_owned()
    else {
        return;
    };
    let entry = admin_audit_entry(
        cc_lb_clock::unix_secs(state.clock.now()),
        Uuid::now_v7(),
        AdminAuditEvent {
            identity: Some(identity),
            system_component: None,
            action,
            route: path,
            target_principal_id: None,
            target_upstream: None,
            api_key_id: None,
            status: status.as_u16(),
            payload: Some(json!({"method": method, "path": path, "permission": permission})),
        },
    );
    let storage = Arc::clone(storage);
    tokio::spawn(async move {
        let _permit = permit;
        match tokio::time::timeout(POLICY_AUDIT_TIMEOUT, storage.append_audit(&entry)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::warn!(%error, action, "admin authorization audit write failed")
            }
            Err(_) => tracing::warn!(action, "admin authorization audit write timed out"),
        }
    });
}
