use std::{sync::Arc, time::Duration};

use axum::{
    extract::{MatchedPath, Request},
    http::{HeaderMap, StatusCode},
};
use cc_lb_storage_api::{RbacMode, RbacRequestView, RbacRoleKind};
use serde::Serialize;
use serde_json::json;
use uuid::Uuid;

use super::{AdminActorKind, AdminIdentity};
use crate::{
    AdminState,
    audit::{AdminAuditEvent, admin_audit_entry},
    rbac::{
        AdmissionProfile,
        catalog::{CATALOG, MANAGER, ROLES_READ},
        http::ApiError,
        planner::enroll,
        policy::{
            WriteContext, adopted_permissions, enrolled_actor, forbidden, profile_fence, reject,
            verify_actor,
        },
        routes::{GrantedProjection, RouteRule, rule},
    },
};

pub(crate) const VIEW_AS_ROLE_HEADER: &str = "x-cc-lb-view-as-role";

const POLICY_AUDIT_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ViewAsRole {
    pub role_id: String,
    pub role_name: String,
    pub role_kind: RbacRoleKind,
}

fn parse_view_as_header(headers: &HeaderMap) -> Result<Option<String>, ApiError> {
    let mut values = headers.get_all(VIEW_AS_ROLE_HEADER).iter();
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(ApiError::InvalidViewAsRole);
    }
    let raw = first.to_str().map_err(|_| ApiError::InvalidViewAsRole)?;
    if raw.is_empty() || raw.trim() != raw {
        return Err(ApiError::InvalidViewAsRole);
    }
    Ok(Some(raw.to_owned()))
}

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
    identity: &mut AdminIdentity,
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
    let requested_view_as = parse_view_as_header(request.headers())?;
    let result = request_view(layer, identity, path).await;
    let mut view = match result {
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
    let view_as = if let Some(role_id) = requested_view_as {
        let storage = layer
            .admin
            .storage
            .as_deref()
            .ok_or(ApiError::StorageUnavailable)?;
        let profile = layer.profile.as_deref().ok_or(ApiError::InvalidProfile)?;
        // Resolve caller actor/grants and target role from one consistent snapshot
        // so concurrent policy writes cannot combine grants from two epochs.
        let snapshot = storage.rbac_snapshot().await?;
        profile_fence(profile, &snapshot.settings)?;
        let (snapshot_actor, caller_grants) = if is_break_glass {
            (None, CATALOG.desired(false))
        } else {
            let actor = match enrolled_actor(&snapshot, identity) {
                Some(actor) => {
                    if let Err(error) = verify_actor(actor, identity) {
                        let api_err = ApiError::from(error);
                        record_policy_decision(
                            &layer.admin,
                            identity,
                            "authz_denied",
                            method,
                            path,
                            decision.audit_permission(),
                            api_err.status(),
                        );
                        return Err(api_err);
                    }
                    actor
                }
                None => {
                    record_policy_decision(
                        &layer.admin,
                        identity,
                        "authz_denied",
                        method,
                        path,
                        Some(ROLES_READ),
                        StatusCode::FORBIDDEN,
                    );
                    return Err(ApiError::from(forbidden()));
                }
            };
            (
                Some(actor.clone()),
                CATALOG.grants(adopted_permissions(&snapshot, &actor.id)),
            )
        };
        if !is_break_glass && !caller_grants.contains(ROLES_READ) {
            identity.view_as_role = Some(role_id);
            record_policy_decision(
                &layer.admin,
                identity,
                "authz_denied",
                method,
                path,
                Some(ROLES_READ),
                StatusCode::FORBIDDEN,
            );
            return Err(ApiError::from(forbidden()));
        }
        let Some(target_role) = snapshot.roles.iter().find(|role| role.id == role_id) else {
            return Err(ApiError::from(reject(
                "rbac_not_found",
                "The requested view-as role does not exist.",
            )));
        };
        let role_grants = CATALOG.grants(target_role.permissions.iter().map(String::as_str));
        view.actor = snapshot_actor;
        view.settings = snapshot.settings;
        view.permissions = caller_grants
            .intersection(&role_grants)
            .map(|permission| (*permission).to_owned())
            .collect();
        identity.view_as_role = Some(target_role.id.clone());
        Some(ViewAsRole {
            role_id: target_role.id.clone(),
            role_name: target_role.name.clone(),
            role_kind: target_role.kind,
        })
    } else {
        None
    };

    let effective_break_glass = is_break_glass && view_as.is_none();
    let enforce_ordinary = view.settings.mode == RbacMode::Enforce || view_as.is_some();
    let has = |permission| effective_break_glass || CATALOG.includes(&view.permissions, permission);
    let denied = match decision {
        RouteRule::Session => None,
        RouteRule::Ordinary(permission) | RouteRule::WithProjection { permission, .. } => {
            if enforce_ordinary {
                (!has(permission)).then_some(permission)
            } else {
                match view.settings.mode {
                    RbacMode::Off => None,
                    RbacMode::Shadow => {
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
                    RbacMode::Enforce => unreachable!("handled by enforce_ordinary"),
                }
            }
        }
        RouteRule::Management(permissions) => permissions
            .iter()
            .copied()
            .find(|permission| !has(permission)),
        RouteRule::ModeTransition => {
            if !effective_break_glass && identity.kind != AdminActorKind::Human {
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
    if let Some(view_as) = view_as {
        request.extensions_mut().insert(view_as);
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
            if !enforce_ordinary || has(projection) {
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
