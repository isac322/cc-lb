use cc_lb_storage_api::{
    RbacActorKind, RbacActorRow, RbacBindingRow, RbacMode, RbacRejection, RbacSettingsRow,
    RbacSnapshot, RbacWritePlan,
};
use serde_json::json;
use uuid::Uuid;

use super::{
    AdmissionProfile,
    catalog::{Catalog, MANAGER},
};
use crate::auth::{AdminActorKind, AdminIdentity};

pub(crate) type Plan = Result<RbacWritePlan, RbacRejection>;

pub(crate) struct WriteContext<'a> {
    pub profile: &'a AdmissionProfile,
    pub catalog: Catalog,
    pub now: u64,
    pub id: Uuid,
    pub route: &'a str,
}

pub(super) fn reject(code: &str, message: impl Into<String>) -> RbacRejection {
    RbacRejection {
        code: code.to_owned(),
        message: message.into(),
        details: serde_json::Value::Null,
    }
}

pub(crate) fn forbidden() -> RbacRejection {
    reject(
        "forbidden",
        "The actor does not have the required permissions.",
    )
}

pub(super) fn missing_precondition() -> RbacRejection {
    reject(
        "if_match_required",
        "Supply all reviewed preconditions for this change.",
    )
}

pub(super) fn check_etag(
    expected: Option<u64>,
    actual: u64,
    may_read: bool,
) -> Result<(), RbacRejection> {
    if expected.ok_or_else(missing_precondition)? != actual {
        let mut error = reject(
            "stale_etag",
            "The target changed. Refresh it before retrying.",
        );
        if may_read {
            error.details = json!({"current_etag": actual});
        }
        return Err(error);
    }
    Ok(())
}

pub(crate) fn profile_fence(
    profile: &AdmissionProfile,
    settings: &RbacSettingsRow,
) -> Result<(), RbacRejection> {
    if !profile.matches(settings.admission_profile_fingerprint.as_deref()) {
        return Err(reject(
            "rbac_profile_mismatch",
            "The admin admission profile does not match the policy database.",
        ));
    }
    Ok(())
}

pub(super) fn write_fences(
    ctx: &WriteContext<'_>,
    settings: &RbacSettingsRow,
) -> Result<(), RbacRejection> {
    profile_fence(ctx.profile, settings)?;
    if ctx.catalog.epoch != settings.catalog_epoch {
        return Err(epoch_mismatch());
    }
    Ok(())
}

pub(super) fn epoch_mismatch() -> RbacRejection {
    reject(
        "rbac_catalog_epoch_mismatch",
        "Use an admin binary that can write this policy catalog epoch.",
    )
}

pub(super) fn stored_kind(kind: AdminActorKind) -> Option<RbacActorKind> {
    match kind {
        AdminActorKind::Human => Some(RbacActorKind::Human),
        AdminActorKind::Service => Some(RbacActorKind::Service),
        AdminActorKind::BreakGlass => None,
    }
}

pub(crate) fn verify_actor(
    actor: &RbacActorRow,
    identity: &AdminIdentity,
) -> Result<(), RbacRejection> {
    if actor.disabled_at_unix_secs.is_some() {
        return Err(reject("actor_disabled", "The admin actor is disabled."));
    }
    if stored_kind(identity.kind) != Some(actor.kind) {
        return Err(reject(
            "actor_kind_mismatch",
            "The verified identity does not match the enrolled actor kind.",
        ));
    }
    Ok(())
}

pub(crate) fn enrolled_actor<'a>(
    snapshot: &'a RbacSnapshot,
    identity: &AdminIdentity,
) -> Option<&'a RbacActorRow> {
    snapshot
        .actors
        .iter()
        .find(|actor| actor.authority == identity.authority && actor.subject == identity.subject)
}

pub(super) fn actor_bindings<'a>(
    snapshot: &'a RbacSnapshot,
    actor_id: &'a str,
) -> impl Iterator<Item = &'a RbacBindingRow> {
    snapshot
        .bindings
        .iter()
        .filter(move |binding| binding.actor_id == actor_id)
}

pub(crate) fn adopted_permissions<'a>(
    snapshot: &'a RbacSnapshot,
    actor_id: &'a str,
) -> impl Iterator<Item = &'a str> {
    actor_bindings(snapshot, actor_id)
        .filter_map(|binding| {
            snapshot
                .roles
                .iter()
                .find(|role| role.id == binding.role_id)
        })
        .flat_map(|role| role.permissions.iter().map(String::as_str))
}

#[derive(Clone, Copy)]
pub(super) enum GrantChange<'a> {
    None,
    Role {
        role_id: &'a str,
        permissions: &'a [String],
    },
    Bindings {
        actor_id: &'a str,
        remove: &'a [&'a RbacBindingRow],
        add: &'a [String],
    },
}

pub(super) fn has_standing_manager(
    ctx: &WriteContext<'_>,
    snapshot: &RbacSnapshot,
    change: GrantChange<'_>,
) -> bool {
    snapshot.actors.iter().any(|actor| {
        if actor.kind != RbacActorKind::Human
            || actor.disabled_at_unix_secs.is_some()
            || !ctx.profile.admits_humans_from(&actor.authority)
        {
            return false;
        }
        let (removed, added) = match change {
            GrantChange::Bindings {
                actor_id,
                remove,
                add,
            } if actor_id == actor.id => (remove, add),
            _ => (&[][..], &[][..]),
        };
        let permissions = added.iter().chain(
            actor_bindings(snapshot, &actor.id)
                .filter(|binding| !removed.iter().any(|removed| removed.id == binding.id))
                .filter_map(|binding| {
                    if let GrantChange::Role {
                        role_id,
                        permissions,
                    } = change
                        && role_id == binding.role_id
                    {
                        return Some(permissions);
                    }
                    snapshot
                        .roles
                        .iter()
                        .find(|role| role.id == binding.role_id)
                        .map(|role| role.permissions.as_slice())
                })
                .flatten(),
        );
        let mut missing = MANAGER;
        let mut count = missing.len();
        for grant in permissions.filter_map(|name| ctx.catalog.resolve(name)) {
            if let Some(index) = missing[..count].iter().position(|needed| *needed == grant) {
                count -= 1;
                missing[index] = missing[count];
                if count == 0 {
                    return true;
                }
            }
        }
        false
    })
}

pub(super) fn check_manager_projection(
    ctx: &WriteContext<'_>,
    snapshot: &RbacSnapshot,
    change: GrantChange<'_>,
) -> Result<(), RbacRejection> {
    if ctx.profile.human_enabled()
        && (snapshot.settings.mode == RbacMode::Enforce
            || has_standing_manager(ctx, snapshot, GrantChange::None))
        && !has_standing_manager(ctx, snapshot, change)
    {
        return Err(reject(
            "last_standing_manager",
            "This change would leave no standing human manager.",
        ));
    }
    Ok(())
}

pub(super) fn check_enforce_readiness(
    ctx: &WriteContext<'_>,
    snapshot: &RbacSnapshot,
) -> Result<(), RbacRejection> {
    if ctx.profile.human_enabled() && !has_standing_manager(ctx, snapshot, GrantChange::None) {
        return Err(reject(
            "standing_manager_required",
            "Enforce mode requires a standing human manager for this admission profile.",
        ));
    }
    Ok(())
}
