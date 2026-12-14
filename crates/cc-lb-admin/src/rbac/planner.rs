use std::collections::BTreeSet;

use cc_lb_storage_api::{
    RBAC_BUILTIN_VIEWER_ID, RbacActorKind, RbacActorRow, RbacBindingRow, RbacMode, RbacRejection,
    RbacRoleKind, RbacRoleRow, RbacSnapshot, RbacWriteOp, RbacWritePlan,
};
use serde_json::{Value, json};

use super::{
    catalog::{BINDINGS_READ, BINDINGS_WRITE, Catalog, ESCALATE, MANAGER, ROLES_READ, ROLES_WRITE},
    policy::{
        GrantChange, Plan, WriteContext, actor_bindings, adopted_permissions,
        check_enforce_readiness, check_etag, check_manager_projection, enrolled_actor, forbidden,
        missing_precondition, reject, stored_kind, verify_actor, write_fences,
    },
};
use crate::{
    audit::{AdminAuditEvent, admin_audit_entry},
    auth::{AdminActorKind, AdminIdentity},
};

pub(super) const ROLE_MUTATION: &[&str] = &[ROLES_WRITE, BINDINGS_WRITE];

pub(super) enum Operation {
    CreateRole {
        key: String,
        name: String,
        permissions: Vec<String>,
    },
    SaveRole {
        id: String,
        etag: Option<u64>,
        name: Option<String>,
        permissions: Vec<String>,
        remove_unresolved: bool,
    },
    DeleteRole {
        id: String,
        etag: Option<u64>,
    },
    Apply {
        id: String,
        etag: Option<u64>,
        epoch: Option<u64>,
        release: Option<String>,
    },
    Bind {
        actor_id: String,
        etag: Option<u64>,
        role_id: String,
        role_etag: Option<u64>,
        replace_builtin: bool,
    },
    Unbind {
        actor_id: String,
        etag: Option<u64>,
        binding_id: String,
    },
    SetDisabled {
        actor_id: String,
        etag: Option<u64>,
        disabled: bool,
    },
    SetDefault {
        etag: Option<u64>,
        selection: Option<(String, Option<u64>)>,
    },
    TransitionMode {
        etag: Option<u64>,
        from: Option<RbacMode>,
        to: RbacMode,
    },
}

struct Authority<'a> {
    identity: &'a AdminIdentity,
    enrolled: Option<&'a RbacActorRow>,
    grants: BTreeSet<&'static str>,
}

impl<'a> Authority<'a> {
    fn resolve(
        catalog: Catalog,
        snapshot: &'a RbacSnapshot,
        identity: &'a AdminIdentity,
    ) -> Result<Self, RbacRejection> {
        let (enrolled, grants) = if identity.kind == AdminActorKind::BreakGlass {
            (None, BTreeSet::new())
        } else {
            let actor = enrolled_actor(snapshot, identity).ok_or_else(forbidden)?;
            verify_actor(actor, identity)?;
            (
                Some(actor),
                catalog.grants(adopted_permissions(snapshot, &actor.id)),
            )
        };
        Ok(Self {
            identity,
            enrolled,
            grants,
        })
    }

    fn has(&self, grant: &str) -> bool {
        self.identity.kind == AdminActorKind::BreakGlass || self.grants.contains(grant)
    }

    fn require(&self, grants: &[&str]) -> Result<(), RbacRejection> {
        if grants.iter().all(|grant| self.has(grant)) {
            Ok(())
        } else {
            Err(forbidden())
        }
    }

    fn possess(&self, catalog: Catalog, names: &[String]) -> Result<(), RbacRejection> {
        let mut lacks_permission = false;
        for name in names {
            let grant = catalog.resolve(name).ok_or_else(unknown_permission)?;
            lacks_permission |= !self.has(grant);
        }
        if lacks_permission && !self.has(ESCALATE) {
            Err(forbidden())
        } else {
            Ok(())
        }
    }

    fn may_read_actor(&self, actor: &RbacActorRow) -> bool {
        self.has(BINDINGS_READ) || self.enrolled.is_some_and(|own| own.id == actor.id)
    }
}

pub(crate) fn enroll(
    snapshot: &RbacSnapshot,
    ctx: &WriteContext<'_>,
    identity: &AdminIdentity,
) -> Plan {
    write_fences(ctx, &snapshot.settings)?;
    let kind = stored_kind(identity.kind).ok_or_else(forbidden)?;
    if let Some(actor) = enrolled_actor(snapshot, identity) {
        verify_actor(actor, identity)?;
        return Ok(RbacWritePlan::default());
    }
    let id = ctx.id.to_string();
    let mut ops = vec![RbacWriteOp::InsertActor {
        id: id.clone(),
        authority: identity.authority.clone(),
        subject: identity.subject.clone(),
        kind,
        email: identity.email.clone(),
        display_name: identity.display_name.clone(),
    }];
    let mut binding = Value::Null;
    let mut default_skipped = None;
    if kind == RbacActorKind::Human && snapshot.settings.default_role_id.is_some() {
        if let Some(viewer) = snapshot
            .roles
            .iter()
            .find(|role| role.id == RBAC_BUILTIN_VIEWER_ID)
            && snapshot.settings.default_role_id.as_deref() == Some(viewer.id.as_str())
            && ctx.catalog.viewer_eligible(&viewer.permissions)
        {
            ops.push(RbacWriteOp::InsertBinding {
                id: id.clone(),
                actor_id: id.clone(),
                role_id: viewer.id.clone(),
            });
            binding = json!({"id": id, "role_id": viewer.id, "source": "default"});
        } else {
            default_skipped = Some("ineligible_viewer");
        }
    }
    Ok(audited(
        ctx,
        Some(identity),
        ops,
        "rbac_actor_enroll",
        json!({
            "actor_id": id, "after": {"kind": kind, "binding": binding}, "default_skipped": default_skipped,
        }),
    ))
}

pub(super) fn plan(
    snapshot: &RbacSnapshot,
    ctx: &WriteContext<'_>,
    identity: &AdminIdentity,
    operation: &Operation,
) -> Plan {
    write_fences(ctx, &snapshot.settings)?;
    let caller = Authority::resolve(ctx.catalog, snapshot, identity)?;
    let (ops, action, delta) = match operation {
        Operation::CreateRole {
            key,
            name,
            permissions,
        } => {
            caller.require(&[ROLES_WRITE])?;
            require_name(key)?;
            require_name(name)?;
            if matches!(key.as_str(), "viewer" | "admin")
                || snapshot.roles.iter().any(|role| role.key == *key)
            {
                return Err(reject(
                    "role_key_conflict",
                    "The role key is reserved or already in use.",
                ));
            }
            let permissions = client_permissions(ctx.catalog, permissions)?;
            caller.possess(ctx.catalog, &permissions)?;
            let id = ctx.id.to_string();
            let delta = json!({"role_id": id, "after": {"key": key, "name": name, "permissions": permissions}});
            (
                vec![RbacWriteOp::InsertRole {
                    id,
                    key: key.clone(),
                    name: name.clone(),
                    kind: RbacRoleKind::Custom,
                    permissions,
                }],
                "rbac_role_create",
                delta,
            )
        }
        Operation::SaveRole {
            id,
            etag,
            name,
            permissions,
            remove_unresolved,
        } => {
            caller.require(ROLE_MUTATION)?;
            let role = role(snapshot, id)?;
            check_etag(*etag, role.etag, caller.has(ROLES_READ))?;
            require_custom(role)?;
            if let Some(name) = name {
                require_name(name)?;
            }
            let destination = client_permissions(ctx.catalog, permissions)?;
            if !remove_unresolved
                && role
                    .permissions
                    .iter()
                    .any(|name| ctx.catalog.resolve(name).is_none())
            {
                return Err(reject(
                    "unresolved_permissions",
                    "This role contains unresolved permissions. Review the change and explicitly remove them.",
                ));
            }
            let permissions = preserve_spellings(
                ctx.catalog,
                &role.permissions,
                destination.iter().map(String::as_str).collect(),
            );
            caller.possess(ctx.catalog, &permissions)?;
            check_manager_projection(
                ctx,
                snapshot,
                GrantChange::Role {
                    role_id: id,
                    permissions: &permissions,
                },
            )?;
            let delta = json!({"role_id": id, "before": {"name": role.name, "permissions": role.permissions}, "after": {"name": name.as_deref().unwrap_or(&role.name), "permissions": permissions}});
            (
                vec![RbacWriteOp::ReplaceRole {
                    role_id: id.clone(),
                    name: name.clone(),
                    permissions: Some(permissions),
                }],
                "rbac_role_save",
                delta,
            )
        }
        Operation::DeleteRole { id, etag } => {
            caller.require(ROLE_MUTATION)?;
            let role = role(snapshot, id)?;
            check_etag(*etag, role.etag, caller.has(ROLES_READ))?;
            require_custom(role)?;
            check_manager_projection(
                ctx,
                snapshot,
                GrantChange::Role {
                    role_id: id,
                    permissions: &[],
                },
            )?;
            let bindings: Vec<_> = snapshot
                .bindings
                .iter()
                .filter(|binding| binding.role_id == *id)
                .map(|binding| &binding.id)
                .collect();
            let delta = json!({"role_id": id, "before": {"key": role.key, "name": role.name, "permissions": role.permissions, "binding_ids": bindings}, "after": null});
            (
                vec![RbacWriteOp::SoftDeleteRole {
                    role_id: id.clone(),
                }],
                "rbac_role_delete",
                delta,
            )
        }
        Operation::Apply {
            id,
            etag,
            epoch,
            release,
        } => {
            caller.require(ROLE_MUTATION)?;
            let role = role(snapshot, id)?;
            check_etag(*etag, role.etag, caller.has(ROLES_READ))?;
            let epoch = epoch.ok_or_else(missing_precondition)?;
            let release = release.as_ref().ok_or_else(missing_precondition)?;
            let proposal = role
                .pending
                .as_ref()
                .filter(|proposal| {
                    role.kind == RbacRoleKind::Builtin
                        && epoch == proposal.epoch
                        && epoch == ctx.catalog.epoch
                        && *release == proposal.release
                })
                .ok_or_else(|| {
                    reject(
                        "stale_proposal",
                        "The reviewed proposal is no longer pending.",
                    )
                })?;
            caller.possess(ctx.catalog, &proposal.permissions)?;
            if snapshot.settings.default_role_id.as_deref() == Some(id.as_str())
                && !ctx.catalog.viewer_eligible(&proposal.permissions)
            {
                return Err(reject(
                    "clear_viewer_default_first",
                    "Clear the Viewer default before applying this proposal.",
                ));
            }
            check_manager_projection(
                ctx,
                snapshot,
                GrantChange::Role {
                    role_id: id,
                    permissions: &proposal.permissions,
                },
            )?;
            let delta = json!({"role_id": id, "before": role.permissions, "after": proposal.permissions, "release": release, "epoch": epoch});
            (
                vec![
                    RbacWriteOp::ReplaceRole {
                        role_id: id.clone(),
                        name: None,
                        permissions: Some(proposal.permissions.clone()),
                    },
                    RbacWriteOp::SetPending {
                        role_id: id.clone(),
                        proposal: None,
                    },
                ],
                "rbac_builtin_apply",
                delta,
            )
        }
        Operation::Bind {
            actor_id,
            etag,
            role_id,
            role_etag,
            replace_builtin,
        } => {
            caller.require(&[BINDINGS_WRITE])?;
            let actor = actor(snapshot, actor_id)?;
            check_etag(*etag, actor.etag, caller.may_read_actor(actor))?;
            if actor.disabled_at_unix_secs.is_some() {
                return Err(reject("actor_disabled", "The target actor is disabled."));
            }
            let role = role(snapshot, role_id)?;
            check_etag(*role_etag, role.etag, caller.has(ROLES_READ))?;
            caller.possess(ctx.catalog, &role.permissions)?;
            if *replace_builtin && role.kind != RbacRoleKind::Builtin {
                return Err(reject(
                    "builtin_role_required",
                    "Select a built-in role for this replacement.",
                ));
            }
            let mut remove = Vec::new();
            for binding in actor_bindings(snapshot, actor_id) {
                if binding.role_id == *role_id {
                    if *replace_builtin {
                        return Ok(RbacWritePlan::default());
                    }
                    return Err(reject(
                        "binding_conflict",
                        "This role is already assigned to the actor.",
                    ));
                }
                if role.kind == RbacRoleKind::Builtin
                    && snapshot.roles.iter().any(|bound| {
                        bound.id == binding.role_id && bound.kind == RbacRoleKind::Builtin
                    })
                {
                    if !replace_builtin {
                        return Err(reject(
                            "builtin_binding_exists",
                            "Replace the actor's existing built-in assignment.",
                        ));
                    }
                    remove.push(binding);
                }
            }
            check_manager_projection(
                ctx,
                snapshot,
                GrantChange::Bindings {
                    actor_id,
                    remove: &remove,
                    add: &role.permissions,
                },
            )?;
            let mut ops = retire_bindings(&remove);
            let id = ctx.id.to_string();
            let delta = json!({"actor_id": actor_id, "before": binding_refs(&remove), "after": [{"id": id, "role_id": role_id}], "source": "explicit"});
            ops.push(RbacWriteOp::InsertBinding {
                id,
                actor_id: actor_id.clone(),
                role_id: role_id.clone(),
            });
            (
                ops,
                if *replace_builtin {
                    "rbac_binding_replace_builtin"
                } else {
                    "rbac_binding_create"
                },
                delta,
            )
        }
        Operation::Unbind {
            actor_id,
            etag,
            binding_id,
        } => {
            caller.require(&[BINDINGS_WRITE])?;
            let actor = actor(snapshot, actor_id)?;
            check_etag(*etag, actor.etag, caller.may_read_actor(actor))?;
            let binding = actor_bindings(snapshot, actor_id)
                .find(|binding| binding.id == *binding_id)
                .ok_or_else(|| {
                    reject(
                        "rbac_not_found",
                        "No live assignment matches this actor and binding ID.",
                    )
                })?;
            let remove = [binding];
            check_manager_projection(
                ctx,
                snapshot,
                GrantChange::Bindings {
                    actor_id,
                    remove: &remove,
                    add: &[],
                },
            )?;
            (
                retire_bindings(&remove),
                "rbac_binding_delete",
                json!({"actor_id": actor_id, "before": binding_refs(&remove), "after": []}),
            )
        }
        Operation::SetDisabled {
            actor_id,
            etag,
            disabled,
        } => {
            caller.require(&[BINDINGS_WRITE])?;
            let actor = actor(snapshot, actor_id)?;
            check_etag(*etag, actor.etag, caller.may_read_actor(actor))?;
            if actor.disabled_at_unix_secs.is_some() == *disabled {
                return Ok(RbacWritePlan::default());
            }
            let remove: Vec<_> = if *disabled {
                actor_bindings(snapshot, actor_id).collect()
            } else {
                Vec::new()
            };
            check_manager_projection(
                ctx,
                snapshot,
                GrantChange::Bindings {
                    actor_id,
                    remove: &remove,
                    add: &[],
                },
            )?;
            let mut ops = retire_bindings(&remove);
            ops.push(RbacWriteOp::UpdateActor {
                actor_id: actor_id.clone(),
                disabled: Some(*disabled),
            });
            let delta = json!({"actor_id": actor_id, "before": {"disabled_at_unix_secs": actor.disabled_at_unix_secs, "bindings": binding_refs(&remove)}, "after": {"disabled_at_unix_secs": disabled.then_some(ctx.now), "bindings": []}});
            (
                ops,
                if *disabled {
                    "rbac_actor_disable"
                } else {
                    "rbac_actor_enable"
                },
                delta,
            )
        }
        Operation::SetDefault { etag, selection } => {
            caller.require(&[BINDINGS_WRITE])?;
            check_etag(*etag, snapshot.settings.etag, true)?;
            let next = if let Some((id, role_etag)) = selection {
                if id != RBAC_BUILTIN_VIEWER_ID {
                    return Err(reject(
                        "viewer_default_required",
                        "Only the built-in Viewer role can be the default.",
                    ));
                }
                let viewer = role(snapshot, id)?;
                check_etag(*role_etag, viewer.etag, caller.has(ROLES_READ))?;
                if !ctx.catalog.viewer_eligible(&viewer.permissions) {
                    return Err(reject(
                        "viewer_default_ineligible",
                        "The adopted Viewer role is not eligible as the default.",
                    ));
                }
                caller.possess(ctx.catalog, &viewer.permissions)?;
                Some(id.to_owned())
            } else {
                None
            };
            if next == snapshot.settings.default_role_id {
                return Ok(RbacWritePlan::default());
            }
            let delta = json!({"before": {"default_role_id": snapshot.settings.default_role_id}, "after": {"default_role_id": next}});
            (
                vec![RbacWriteOp::UpdateSettings {
                    mode: None,
                    default_role_id: Some(next),
                    catalog_epoch: None,
                    admission_profile_fingerprint: None,
                }],
                "rbac_default_change",
                delta,
            )
        }
        Operation::TransitionMode { etag, from, to } => {
            caller.require(&MANAGER)?;
            let break_glass = identity.kind == AdminActorKind::BreakGlass;
            if !break_glass
                && (identity.kind != AdminActorKind::Human
                    || !ctx.profile.admits_humans_from(&identity.authority))
            {
                return Err(forbidden());
            }
            let from = from.ok_or_else(missing_precondition)?;
            let downgrade = mode_rank(from) > mode_rank(*to);
            if downgrade && !break_glass {
                return Err(forbidden());
            }
            check_etag(*etag, snapshot.settings.etag, true)?;
            if from != snapshot.settings.mode {
                return Err(reject(
                    "stale_mode",
                    "The source mode no longer matches the current mode.",
                ));
            }
            if !downgrade && mode_rank(from) + 1 != mode_rank(*to) {
                return Err(reject(
                    "invalid_mode_transition",
                    "Advance the mode one step at a time: off, shadow, then enforce.",
                ));
            }
            if *to == RbacMode::Enforce {
                check_enforce_readiness(ctx, snapshot)?;
            }
            (
                vec![RbacWriteOp::UpdateSettings {
                    mode: Some(*to),
                    default_role_id: None,
                    catalog_epoch: None,
                    admission_profile_fingerprint: None,
                }],
                "rbac_mode_change",
                json!({"before": from, "after": to}),
            )
        }
    };
    Ok(audited(ctx, Some(identity), ops, action, delta))
}

fn mode_rank(mode: RbacMode) -> u8 {
    match mode {
        RbacMode::Off => 0,
        RbacMode::Shadow => 1,
        RbacMode::Enforce => 2,
    }
}

fn actor<'a>(snapshot: &'a RbacSnapshot, id: &str) -> Result<&'a RbacActorRow, RbacRejection> {
    snapshot
        .actors
        .iter()
        .find(|actor| actor.id == id)
        .ok_or_else(|| reject("rbac_not_found", "The actor does not exist."))
}

fn role<'a>(snapshot: &'a RbacSnapshot, id: &str) -> Result<&'a RbacRoleRow, RbacRejection> {
    snapshot
        .roles
        .iter()
        .find(|role| role.id == id)
        .ok_or_else(|| reject("rbac_not_found", "The live role does not exist."))
}

fn require_custom(role: &RbacRoleRow) -> Result<(), RbacRejection> {
    if role.kind != RbacRoleKind::Custom {
        return Err(reject(
            "builtin_role_immutable",
            "Built-in roles can change only through a release proposal.",
        ));
    }
    Ok(())
}

fn require_name(value: &str) -> Result<(), RbacRejection> {
    if value.trim().is_empty() {
        return Err(reject(
            "invalid_role_name",
            "Role keys and names cannot be empty.",
        ));
    }
    Ok(())
}

fn unknown_permission() -> RbacRejection {
    reject(
        "unknown_permission",
        "The policy contains a permission this catalog cannot accept.",
    )
}

fn client_permissions(catalog: Catalog, names: &[String]) -> Result<Vec<String>, RbacRejection> {
    if names.iter().any(|name| catalog.permission(name).is_none()) {
        return Err(unknown_permission());
    }
    Ok(names
        .iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .cloned()
        .collect())
}

// Only additions take a current spelling. Never rewrite an unchanged adopted grant.
pub(super) fn preserve_spellings(
    catalog: Catalog,
    adopted: &[String],
    desired: BTreeSet<&str>,
) -> Vec<String> {
    let mut missing = desired.clone();
    let mut names = Vec::with_capacity(adopted.len().max(desired.len()));
    for name in adopted {
        if let Some(grant) = catalog.resolve(name)
            && desired.contains(grant)
        {
            missing.remove(grant);
            names.push(name.clone());
        }
    }
    names.extend(missing.into_iter().map(str::to_owned));
    names.sort_unstable();
    names
}

pub(super) fn permission_delta<'a>(
    before: &'a [String],
    after: &'a [String],
) -> (Vec<&'a str>, Vec<&'a str>) {
    let before: BTreeSet<_> = before.iter().map(String::as_str).collect();
    let after: BTreeSet<_> = after.iter().map(String::as_str).collect();
    (
        after.difference(&before).copied().collect(),
        before.difference(&after).copied().collect(),
    )
}

fn binding_refs(bindings: &[&RbacBindingRow]) -> Vec<Value> {
    bindings
        .iter()
        .map(|binding| json!({"id": binding.id, "role_id": binding.role_id}))
        .collect()
}

fn retire_bindings(bindings: &[&RbacBindingRow]) -> Vec<RbacWriteOp> {
    bindings
        .iter()
        .map(|binding| RbacWriteOp::SoftDeleteBinding {
            binding_id: binding.id.clone(),
        })
        .collect()
}

pub(super) fn audited(
    ctx: &WriteContext<'_>,
    identity: Option<&AdminIdentity>,
    ops: Vec<RbacWriteOp>,
    action: &str,
    payload: Value,
) -> RbacWritePlan {
    let audit = admin_audit_entry(
        ctx.now,
        ctx.id,
        AdminAuditEvent {
            identity,
            system_component: Some("admin-rbac"),
            action,
            route: ctx.route,
            target_principal_id: None,
            target_upstream: None,
            api_key_id: None,
            status: 200,
            payload: Some(payload),
        },
    );
    RbacWritePlan {
        ops,
        audit: vec![audit],
    }
}
