use cc_lb_config::{AdminAuthConfig, AdminAuthProviderConfig};
use cc_lb_storage_api::{
    RBAC_BREAK_GLASS_AUTHORITY, RBAC_BUILTIN_ADMIN_ID, RBAC_BUILTIN_VIEWER_ID, RbacActorKind,
    RbacActorRow, RbacBindingRow, RbacMode, RbacPendingProposal, RbacRoleKind, RbacRoleRow,
    RbacSettingsRow, RbacSnapshot, RbacWriteOp,
};
use uuid::Uuid;

use super::{
    AdmissionProfile,
    catalog::{BINDINGS_WRITE, CATALOG, Catalog, ESCALATE, MANAGER, Permission, ROLES_WRITE},
    planner::{Operation, enroll, plan},
    policy::WriteContext,
    startup::reconcile,
};
use crate::auth::{AdminActorKind, AdminIdentity};

const ISSUER: &str = "https://test.example";

fn profile(human: bool) -> AdmissionProfile {
    let providers = if human {
        vec![AdminAuthProviderConfig::CloudflareAccess {
            id: "access".into(),
            team_domain: ISSUER.into(),
            audiences: vec!["test".into()],
            header: "cf-access-jwt-assertion".into(),
        }]
    } else {
        vec![AdminAuthProviderConfig::StaticToken {
            id: "recovery".into(),
            token_env: "TEST_ADMIN_TOKEN".into(),
        }]
    };
    AdmissionProfile::from_config(&AdminAuthConfig { providers }).unwrap()
}

fn context(profile: &AdmissionProfile) -> WriteContext<'_> {
    WriteContext {
        profile,
        catalog: CATALOG,
        now: 123,
        id: Uuid::from_u128(123),
        route: "/test",
    }
}

fn store(profile: &AdmissionProfile) -> RbacSnapshot {
    RbacSnapshot {
        settings: RbacSettingsRow {
            mode: RbacMode::Off,
            default_role_id: None,
            etag: 5,
            catalog_epoch: CATALOG.epoch,
            admission_profile_fingerprint: Some(profile.fingerprint().to_owned()),
        },
        roles: vec![
            role(
                RBAC_BUILTIN_ADMIN_ID,
                "admin",
                RbacRoleKind::Builtin,
                &CATALOG.desired(false).into_iter().collect::<Vec<_>>(),
            ),
            role(
                RBAC_BUILTIN_VIEWER_ID,
                "viewer",
                RbacRoleKind::Builtin,
                &CATALOG.desired(true).into_iter().collect::<Vec<_>>(),
            ),
        ],
        actors: Vec::new(),
        bindings: Vec::new(),
    }
}

fn role(id: &str, key: &str, kind: RbacRoleKind, permissions: &[&str]) -> RbacRoleRow {
    let mut permissions: Vec<_> = permissions.iter().map(|name| (*name).to_owned()).collect();
    permissions.sort_unstable();
    RbacRoleRow {
        id: id.into(),
        key: key.into(),
        name: key.into(),
        kind,
        etag: 5,
        permissions,
        pending: None,
        created_at_unix_secs: 1,
    }
}

fn actor(subject: &str, authority: &str, kind: RbacActorKind) -> RbacActorRow {
    RbacActorRow {
        id: subject.into(),
        authority: authority.into(),
        subject: subject.into(),
        kind,
        email: None,
        display_name: None,
        first_seen_at_unix_secs: 1,
        disabled_at_unix_secs: None,
        etag: 5,
    }
}

fn binding(actor: &str, role: &str) -> RbacBindingRow {
    RbacBindingRow {
        id: format!("{actor}/{role}"),
        actor_id: actor.into(),
        role_id: role.into(),
        created_at_unix_secs: 1,
    }
}

fn identity(subject: &str, kind: AdminActorKind) -> AdminIdentity {
    let authority = if kind == AdminActorKind::BreakGlass {
        RBAC_BREAK_GLASS_AUTHORITY
    } else {
        ISSUER
    };
    AdminIdentity {
        authority: authority.into(),
        subject: subject.into(),
        kind,
        provider_id: "verified-provider".into(),
        email: None,
        display_name: None,
        groups: Vec::new(),
        expires_at_unix_secs: None,
    }
}

fn token() -> AdminIdentity {
    identity("recovery", AdminActorKind::BreakGlass)
}

#[test]
fn m_def_unavailable_adopted_default_never_blocks_enrollment_or_grants_access() {
    let profile = profile(true);
    let context = context(&profile);
    let mut snapshot = store(&profile);
    snapshot.settings.default_role_id = Some(RBAC_BUILTIN_VIEWER_ID.to_owned());
    for unsafe_name in [
        "plugins:upload",
        "admin_role_bindings:write",
        "retired:unknown",
    ] {
        snapshot.roles[1].permissions = vec![unsafe_name.to_owned()];
        let human = enroll(
            &snapshot,
            &context,
            &identity("viewer", AdminActorKind::Human),
        )
        .unwrap();
        assert!(matches!(
            human.ops.as_slice(),
            [RbacWriteOp::InsertActor { .. }]
        ));
        assert_eq!(
            human.audit[0].payload.as_ref().unwrap()["default_skipped"],
            "ineligible_viewer"
        );
        let service = enroll(
            &snapshot,
            &context,
            &identity("robot", AdminActorKind::Service),
        )
        .unwrap();
        assert!(matches!(
            service.ops.as_slice(),
            [RbacWriteOp::InsertActor { .. }]
        ));
        assert!(service.audit[0].payload.as_ref().unwrap()["default_skipped"].is_null());
    }
}

#[test]
fn m_mode_break_glass_can_downgrade_directly_but_cannot_skip_forward() {
    let profile = profile(false);
    let context = context(&profile);
    let mut snapshot = store(&profile);
    let transition = |from, to| Operation::TransitionMode {
        etag: Some(5),
        from: Some(from),
        to,
    };
    assert_eq!(
        plan(
            &snapshot,
            &context,
            &token(),
            &transition(RbacMode::Off, RbacMode::Enforce)
        )
        .unwrap_err()
        .code,
        "invalid_mode_transition"
    );
    snapshot.settings.mode = RbacMode::Enforce;
    assert!(
        plan(
            &snapshot,
            &context,
            &token(),
            &transition(RbacMode::Enforce, RbacMode::Off)
        )
        .is_ok()
    );
}

fn save(id: &str, names: &[&str]) -> Operation {
    Operation::SaveRole {
        id: id.into(),
        etag: Some(5),
        name: None,
        permissions: names.iter().map(|name| (*name).to_owned()).collect(),
        remove_unresolved: false,
    }
}

fn apply(id: &str, catalog: Catalog) -> Operation {
    Operation::Apply {
        id: id.into(),
        etag: Some(5),
        epoch: Some(catalog.epoch),
        release: Some(catalog.release.into()),
    }
}

#[test]
fn m_spell_stages_additions_beside_old_spellings_and_apply_keeps_them() {
    let profile = profile(false);
    let mut ctx = context(&profile);
    let mut snapshot = store(&profile);
    snapshot.roles[0].permissions = vec!["config:read".into(), "retired:unknown".into()];
    snapshot.roles[1].permissions.clear();
    snapshot.roles.push(role(
        "custom",
        "custom",
        RbacRoleKind::Custom,
        &["config:read"],
    ));
    let rename_only = Catalog {
        epoch: 2,
        release: "rename",
        aliases: &[("config:read", "config:read_redacted")],
        permissions: &[Permission {
            name: "config:read_redacted",
            starred: false,
            viewer: false,
        }],
    };
    ctx.catalog = rename_only;
    let rename = reconcile(&snapshot, &ctx).unwrap();
    assert!(
        matches!(&rename.ops[0], RbacWriteOp::SetPending { proposal: Some(proposal), .. } if proposal.permissions == ["config:read"])
    );
    assert_eq!(
        rename.audit[0].payload.as_ref().unwrap()["proposals"][0]["removed"][0],
        "retired:unknown"
    );
    snapshot.roles[0].permissions.pop();
    let pure_rename = reconcile(&snapshot, &ctx).unwrap();
    assert!(matches!(
        pure_rename.ops.as_slice(),
        [RbacWriteOp::UpdateSettings {
            catalog_epoch: Some(2),
            ..
        }]
    ));
    ctx.catalog = Catalog {
        release: "addition",
        permissions: &[
            Permission {
                name: "config:read_redacted",
                starred: false,
                viewer: false,
            },
            Permission {
                name: "price_catalog:read",
                starred: false,
                viewer: false,
            },
        ],
        ..rename_only
    };
    let stage = reconcile(&snapshot, &ctx).unwrap();
    let RbacWriteOp::SetPending {
        proposal: Some(proposal),
        ..
    } = &stage.ops[0]
    else {
        panic!("expected stage")
    };
    assert_eq!(proposal.permissions, ["config:read", "price_catalog:read"]);
    assert_eq!(snapshot.roles[0].permissions, ["config:read"]);
    snapshot.roles[0].pending = Some(proposal.clone());
    snapshot.settings.catalog_epoch = ctx.catalog.epoch;
    assert!(reconcile(&snapshot, &ctx).unwrap().ops.is_empty());
    let adoption = plan(
        &snapshot,
        &ctx,
        &token(),
        &apply(RBAC_BUILTIN_ADMIN_ID, ctx.catalog),
    )
    .unwrap();
    let [
        RbacWriteOp::ReplaceRole {
            permissions: Some(names),
            ..
        },
        RbacWriteOp::SetPending { proposal: None, .. },
    ] = adoption.ops.as_slice()
    else {
        panic!("expected adoption and proposal clear")
    };
    assert_eq!(names, &proposal.permissions);
    assert_eq!(
        ctx.catalog
            .grants(names.iter().map(String::as_str))
            .into_iter()
            .collect::<Vec<_>>(),
        ["config:read_redacted", "price_catalog:read"]
    );
    assert_eq!(
        CATALOG
            .grants(names.iter().map(String::as_str))
            .into_iter()
            .collect::<Vec<_>>(),
        ["config:read"]
    );
    let saved = plan(
        &snapshot,
        &ctx,
        &token(),
        &save("custom", &["config:read_redacted", "price_catalog:read"]),
    )
    .unwrap();
    assert!(
        matches!(&saved.ops[0], RbacWriteOp::ReplaceRole { permissions: Some(names), .. } if names == &proposal.permissions)
    );
    assert_eq!(
        plan(&snapshot, &ctx, &token(), &save("custom", &["config:read"]))
            .unwrap_err()
            .code,
        "unknown_permission"
    );
}

#[test]
fn m_epoch_fences_every_writer_including_break_glass() {
    let profile = profile(false);
    let mut snapshot = store(&profile);
    snapshot.settings.catalog_epoch = 5;
    let mut ctx = context(&profile);
    ctx.catalog.epoch = 4;
    assert_eq!(
        reconcile(&snapshot, &ctx).unwrap_err().code,
        "rbac_catalog_epoch_mismatch"
    );
    assert_eq!(
        enroll(&snapshot, &ctx, &identity("alice", AdminActorKind::Human))
            .unwrap_err()
            .code,
        "rbac_catalog_epoch_mismatch"
    );
    for op in [
        apply(RBAC_BUILTIN_ADMIN_ID, ctx.catalog),
        Operation::Bind {
            actor_id: "alice".into(),
            etag: Some(5),
            role_id: RBAC_BUILTIN_ADMIN_ID.into(),
            role_etag: Some(5),
            replace_builtin: false,
        },
        Operation::TransitionMode {
            etag: Some(5),
            from: Some(RbacMode::Off),
            to: RbacMode::Shadow,
        },
        Operation::SetDefault {
            etag: Some(5),
            selection: None,
        },
    ] {
        assert_eq!(
            plan(&snapshot, &ctx, &token(), &op).unwrap_err().code,
            "rbac_catalog_epoch_mismatch"
        );
    }
    ctx.catalog.epoch = 5;
    assert!(reconcile(&snapshot, &ctx).unwrap().ops.is_empty());
    snapshot.settings.catalog_epoch = 6;
    assert_eq!(
        reconcile(&snapshot, &ctx).unwrap_err().code,
        "rbac_catalog_epoch_mismatch"
    );
}

#[test]
fn m_lm_resolves_one_admitted_enabled_human_not_service_or_split_powers() {
    let human_profile = profile(true);
    let ctx = context(&human_profile);
    let mut snapshot = store(&human_profile);
    snapshot.roles.push(role(
        "first",
        "first",
        RbacRoleKind::Custom,
        &[ROLES_WRITE, BINDINGS_WRITE],
    ));
    snapshot
        .roles
        .push(role("second", "second", RbacRoleKind::Custom, &[ESCALATE]));
    snapshot.actors = vec![
        actor("a", ISSUER, RbacActorKind::Human),
        actor("b", ISSUER, RbacActorKind::Human),
        actor("service", ISSUER, RbacActorKind::Service),
        actor("outside", "https://retired.example", RbacActorKind::Human),
    ];
    snapshot.bindings = vec![
        binding("a", "first"),
        binding("a", "second"),
        binding("b", "second"),
        binding("service", RBAC_BUILTIN_ADMIN_ID),
        binding("outside", RBAC_BUILTIN_ADMIN_ID),
    ];
    let unbind = Operation::Unbind {
        actor_id: "a".into(),
        etag: Some(5),
        binding_id: "a/second".into(),
    };
    let disable = Operation::SetDisabled {
        actor_id: "a".into(),
        etag: Some(5),
        disabled: true,
    };
    let delete = Operation::DeleteRole {
        id: "first".into(),
        etag: Some(5),
    };
    for mode in [RbacMode::Off, RbacMode::Shadow, RbacMode::Enforce] {
        snapshot.settings.mode = mode;
        for op in [&unbind, &disable, &delete, &save("first", &[ROLES_WRITE])] {
            assert_eq!(
                plan(&snapshot, &ctx, &token(), op).unwrap_err().code,
                "last_standing_manager"
            );
        }
    }
    assert!(reconcile(&snapshot, &ctx).is_ok());
    snapshot.bindings.remove(1);
    assert_eq!(
        reconcile(&snapshot, &ctx).unwrap_err().code,
        "standing_manager_required"
    );
    snapshot.settings.mode = RbacMode::Shadow;
    let enforce = Operation::TransitionMode {
        etag: Some(5),
        from: Some(RbacMode::Shadow),
        to: RbacMode::Enforce,
    };
    assert_eq!(
        plan(&snapshot, &ctx, &token(), &enforce).unwrap_err().code,
        "standing_manager_required"
    );
    let static_profile = profile(false);
    assert_eq!(
        plan(&snapshot, &context(&static_profile), &token(), &enforce)
            .unwrap_err()
            .code,
        "rbac_profile_mismatch"
    );
    snapshot.settings.admission_profile_fingerprint = Some(static_profile.fingerprint().into());
    assert!(plan(&snapshot, &context(&static_profile), &token(), &enforce).is_ok());
}

#[test]
fn m_lm_cannot_replace_or_apply_away_the_last_admin_assignment() {
    let profile = profile(true);
    let ctx = context(&profile);
    let mut snapshot = store(&profile);
    snapshot
        .actors
        .push(actor("a", ISSUER, RbacActorKind::Human));
    let bind = |id, replace_builtin| Operation::Bind {
        actor_id: "a".into(),
        etag: Some(5),
        role_id: String::from(id),
        role_etag: Some(5),
        replace_builtin,
    };
    assert!(
        plan(
            &snapshot,
            &ctx,
            &token(),
            &bind(RBAC_BUILTIN_ADMIN_ID, false)
        )
        .is_ok()
    );
    snapshot.bindings.push(binding("a", RBAC_BUILTIN_ADMIN_ID));
    assert_eq!(
        plan(
            &snapshot,
            &ctx,
            &token(),
            &bind(RBAC_BUILTIN_VIEWER_ID, true)
        )
        .unwrap_err()
        .code,
        "last_standing_manager"
    );
    snapshot.roles[0].pending = Some(RbacPendingProposal {
        release: ctx.catalog.release.into(),
        epoch: ctx.catalog.epoch,
        permissions: MANAGER[..2].iter().map(|name| (*name).into()).collect(),
    });
    assert_eq!(
        plan(
            &snapshot,
            &ctx,
            &token(),
            &apply(RBAC_BUILTIN_ADMIN_ID, ctx.catalog)
        )
        .unwrap_err()
        .code,
        "last_standing_manager"
    );
}

#[test]
fn m_dest_writers_cannot_round_trip_a_filtered_role() {
    let profile = profile(false);
    let ctx = context(&profile);
    let mut snapshot = store(&profile);
    snapshot.roles.push(role(
        "custom",
        "custom",
        RbacRoleKind::Custom,
        &["usage:read", "future:unknown"],
    ));
    let mut remove = save("custom", &["usage:read"]);
    assert_eq!(
        plan(&snapshot, &ctx, &token(), &remove).unwrap_err().code,
        "unresolved_permissions"
    );
    if let Operation::SaveRole {
        remove_unresolved, ..
    } = &mut remove
    {
        *remove_unresolved = true;
    }
    assert!(
        matches!(&plan(&snapshot, &ctx, &token(), &remove).unwrap().ops[0], RbacWriteOp::ReplaceRole { permissions: Some(names), .. } if names == &["usage:read"])
    );
}

#[test]
fn m_seed_never_repairs_a_missing_builtin_or_replaces_the_profile() {
    let profile_a = profile(true);
    let profile_b = profile(false);
    let ctx = context(&profile_a);
    let mut snapshot = store(&profile_a);
    snapshot.roles.pop();
    assert_eq!(
        reconcile(&snapshot, &ctx).unwrap_err().code,
        "rbac_missing_builtin"
    );
    let mismatch = reconcile(&snapshot, &context(&profile_b)).unwrap_err();
    assert!(mismatch.message.contains(profile_a.fingerprint()));
    assert!(mismatch.message.contains("settings etag 5"));
    assert!(!mismatch.message.contains(profile_b.fingerprint()));
    snapshot.settings.catalog_epoch = 0;
    snapshot.settings.admission_profile_fingerprint = None;
    assert_eq!(
        reconcile(&snapshot, &ctx).unwrap_err().code,
        "rbac_inconsistent_seed"
    );
    snapshot.roles.clear();
    let seed = reconcile(&snapshot, &ctx).unwrap();
    assert!(
        matches!(&seed.ops[..], [RbacWriteOp::InsertRole { id: viewer, .. }, RbacWriteOp::InsertRole { id: admin, .. }, RbacWriteOp::UpdateSettings { admission_profile_fingerprint: Some(fingerprint), .. }] if viewer == RBAC_BUILTIN_VIEWER_ID && admin == RBAC_BUILTIN_ADMIN_ID && fingerprint == profile_a.fingerprint())
    );
}
