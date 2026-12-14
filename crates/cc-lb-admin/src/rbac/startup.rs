use cc_lb_config::AdminAuthConfig;
use cc_lb_storage_api::{
    RBAC_BUILTIN_ADMIN_ID, RBAC_BUILTIN_VIEWER_ID, RbacMode, RbacPendingProposal, RbacRoleKind,
    RbacSnapshot, RbacWriteOp, RbacWritePlan, Storage, StorageError,
};
use serde_json::json;
use uuid::Uuid;

use super::{
    AdmissionProfile, AdmissionProfileError,
    catalog::CATALOG,
    planner::{audited, permission_delta, preserve_spellings},
    policy::{Plan, WriteContext, check_enforce_readiness, epoch_mismatch, reject},
};

const BUILTINS: [(&str, &str, &str); 2] = [
    (RBAC_BUILTIN_VIEWER_ID, "viewer", "Viewer"),
    (RBAC_BUILTIN_ADMIN_ID, "admin", "Admin"),
];

#[derive(Debug, thiserror::Error)]
pub enum RbacStartupError {
    #[error(transparent)]
    AdmissionProfile(#[from] AdmissionProfileError),
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error("{0}")]
    Policy(String),
}

/// Reconcile the admin policy after storage migration and before readiness.
/// Pass the same effective config used to construct the authenticator. An
/// unconfigured authenticator cannot admit a caller and does not claim policy.
pub async fn reconcile_startup(
    storage: &dyn Storage,
    auth_config: &AdminAuthConfig,
    now: u64,
) -> Result<(), RbacStartupError> {
    if auth_config.providers.is_empty() {
        return Ok(());
    }
    let profile = AdmissionProfile::from_config(auth_config)?;
    let context = WriteContext {
        profile: &profile,
        catalog: CATALOG,
        now,
        id: Uuid::now_v7(),
        route: "/admin/v1/rbac",
    };
    storage
        .rbac_write(&|snapshot| reconcile(snapshot, &context), now)
        .await?
        .map_err(|rejection| RbacStartupError::Policy(rejection.message))?;
    Ok(())
}

pub(super) fn reconcile(snapshot: &RbacSnapshot, ctx: &WriteContext<'_>) -> Plan {
    let settings = &snapshot.settings;
    let target_epoch = ctx.catalog.epoch;
    if settings.catalog_epoch == 0 && settings.admission_profile_fingerprint.is_none() {
        if settings.mode != RbacMode::Off
            || settings.default_role_id.is_some()
            || !snapshot.roles.is_empty()
            || !snapshot.actors.is_empty()
            || !snapshot.bindings.is_empty()
        {
            return Err(reject(
                "rbac_inconsistent_seed",
                "The uninitialized policy is not empty. Repair the policy database before serving admin requests.",
            ));
        }
        let mut ops = Vec::with_capacity(BUILTINS.len() + 1);
        for (id, key, name) in BUILTINS {
            ops.push(RbacWriteOp::InsertRole {
                id: id.into(),
                key: key.into(),
                name: name.into(),
                kind: RbacRoleKind::Builtin,
                permissions: ctx
                    .catalog
                    .desired(id == RBAC_BUILTIN_VIEWER_ID)
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
            });
        }
        ops.push(RbacWriteOp::UpdateSettings {
            mode: None,
            default_role_id: None,
            catalog_epoch: Some(target_epoch),
            admission_profile_fingerprint: Some(ctx.profile.fingerprint().to_owned()),
        });
        return Ok(audited(
            ctx,
            None,
            ops,
            "rbac_policy_seed",
            json!({
                "before": {"catalog_epoch": settings.catalog_epoch, "admission_profile_fingerprint": null},
                "after": {"catalog_epoch": target_epoch, "admission_profile_fingerprint": ctx.profile.fingerprint()},
                "builtins": [RBAC_BUILTIN_VIEWER_ID, RBAC_BUILTIN_ADMIN_ID],
                "release": ctx.catalog.release,
            }),
        ));
    }
    if !ctx
        .profile
        .matches(settings.admission_profile_fingerprint.as_deref())
    {
        return Err(reject(
            "rbac_profile_mismatch",
            format!(
                "Admin admission does not match the policy database: stored fingerprint {}, settings etag {}. Restore the matching configuration or drain the admin fleet and use deployment profile replacement.",
                settings
                    .admission_profile_fingerprint
                    .as_deref()
                    .unwrap_or("(unset)"),
                settings.etag,
            ),
        ));
    }
    if settings.catalog_epoch == 0 || settings.catalog_epoch > target_epoch {
        return Err(epoch_mismatch());
    }
    if settings.mode == RbacMode::Enforce {
        check_enforce_readiness(ctx, snapshot)?;
    }
    let mut ops = Vec::new();
    let mut changes = Vec::new();
    for (id, key, _) in BUILTINS {
        let role = snapshot.roles.iter().find(|role| role.id == id && role.key == key && role.kind == RbacRoleKind::Builtin)
            .ok_or_else(|| reject("rbac_missing_builtin", format!("The initialized policy is missing built-in role {id}. Repair the policy database before serving admin requests.")))?;
        if settings.catalog_epoch == target_epoch {
            continue;
        }
        let names = preserve_spellings(
            ctx.catalog,
            &role.permissions,
            ctx.catalog.desired(id == RBAC_BUILTIN_VIEWER_ID),
        );
        let (added, removed) = permission_delta(&role.permissions, &names);
        if !added.is_empty() || !removed.is_empty() || role.pending.is_some() {
            changes.push(
                json!({"role_id": id, "before": role.pending, "added": added, "removed": removed}),
            );
            let proposal = if added.is_empty() && removed.is_empty() {
                None
            } else {
                Some(RbacPendingProposal {
                    release: ctx.catalog.release.to_owned(),
                    epoch: target_epoch,
                    permissions: names,
                })
            };
            ops.push(RbacWriteOp::SetPending {
                role_id: id.to_owned(),
                proposal,
            });
        }
    }
    if settings.catalog_epoch == target_epoch {
        return Ok(RbacWritePlan::default());
    }
    ops.push(RbacWriteOp::UpdateSettings {
        mode: None,
        default_role_id: None,
        catalog_epoch: Some(target_epoch),
        admission_profile_fingerprint: None,
    });
    Ok(audited(
        ctx,
        None,
        ops,
        "rbac_release_stage",
        json!({
            "before": {"catalog_epoch": settings.catalog_epoch}, "after": {"catalog_epoch": target_epoch},
            "release": ctx.catalog.release, "proposals": changes,
        }),
    ))
}
