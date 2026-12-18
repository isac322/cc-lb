use std::{future::Future, sync::Arc, time::Duration};

use cc_lb_clock::SystemClock;
use cc_lb_config::{AdminAuthConfig, AdminAuthProviderConfig};
use cc_lb_storage_api::{
    AuditQueryScope, MetaStore, RBAC_BREAK_GLASS_AUTHORITY, RBAC_BUILTIN_ADMIN_ID,
    RBAC_BUILTIN_VIEWER_ID, RbacActorKind, RbacActorRow, RbacBindingRow, RbacMode,
    RbacPendingProposal, RbacRoleKind, RbacRoleRow, RbacSettingsRow, RbacSnapshot, RbacStore,
    RbacWriteOp, RbacWritePlan, Storage,
};
use cc_lb_storage_postgres::PostgresStorage;
use cc_lb_storage_sqlite::{SqliteStorage, open_sqlite};
use sqlx::PgPool;
use tokio::sync::Barrier;
use uuid::Uuid;

use super::{
    AdmissionProfile,
    catalog::{
        BINDINGS_WRITE, CATALOG, Catalog, ESCALATE, MANAGER, Permission, ROLES_READ, ROLES_WRITE,
    },
    planner::{Operation, enroll, plan},
    policy::WriteContext,
    startup::reconcile,
};
use crate::auth::{AdminActorKind, AdminIdentity};

#[path = "../../tests/pg_template_helper.rs"]
mod pg_template_helper;

const ISSUER: &str = "https://test.example";
const TEST_NOW: u64 = 123;
const TEST_ROUTE: &str = "/test";

fn access_provider() -> AdminAuthProviderConfig {
    AdminAuthProviderConfig::CloudflareAccess {
        id: "access".into(),
        team_domain: ISSUER.into(),
        audiences: vec!["test".into()],
        header: "cf-access-jwt-assertion".into(),
    }
}

fn recovery_provider() -> AdminAuthProviderConfig {
    AdminAuthProviderConfig::StaticToken {
        id: "recovery".into(),
        token_env: "TEST_ADMIN_TOKEN".into(),
    }
}

fn profile(human: bool) -> AdmissionProfile {
    let provider = if human {
        access_provider()
    } else {
        recovery_provider()
    };
    AdmissionProfile::from_config(&AdminAuthConfig {
        providers: vec![provider],
    })
    .unwrap()
}

fn context(profile: &AdmissionProfile) -> WriteContext<'_> {
    WriteContext {
        profile,
        catalog: CATALOG,
        now: TEST_NOW,
        id: Uuid::from_u128(123),
        route: TEST_ROUTE,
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
        view_as_role: None,
    }
}

fn token() -> AdminIdentity {
    identity("recovery", AdminActorKind::BreakGlass)
}

#[test]
fn m_def_missing_default_never_blocks_enrollment_and_any_live_default_binds_humans_only() {
    let profile = profile(true);
    let context = context(&profile);
    let mut snapshot = store(&profile);

    // A missing/non-live default never blocks enrollment and records missing_default_role.
    snapshot.settings.default_role_id = Some("deleted-or-missing-role".to_owned());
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
        "missing_default_role"
    );

    // Any live role (including roles with starred/admin permissions) binds newly enrolled humans,
    // never service identities.
    snapshot.settings.default_role_id = Some(RBAC_BUILTIN_ADMIN_ID.to_owned());
    let human = enroll(
        &snapshot,
        &context,
        &identity("new-human", AdminActorKind::Human),
    )
    .unwrap();
    assert!(matches!(
        human.ops.as_slice(),
        [
            RbacWriteOp::InsertActor { .. },
            RbacWriteOp::InsertBinding { role_id, .. }
        ] if role_id == RBAC_BUILTIN_ADMIN_ID
    ));
    assert!(human.audit[0].payload.as_ref().unwrap()["default_skipped"].is_null());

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
    let next_epoch = CATALOG.epoch + 1;
    let rename_only = Catalog {
        epoch: next_epoch,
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
            catalog_epoch: Some(epoch),
            ..
        }] if *epoch == next_epoch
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

async fn sqlite_fixture() -> (tempfile::TempDir, SqliteStorage) {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}", dir.path().join("rbac.db").display());
    let storage = open_sqlite(&url, Arc::new(SystemClock)).await.unwrap();
    storage.initialize().await.unwrap();
    (dir, storage)
}

pub(super) async fn with_postgres<F>(scenario: impl FnOnce(PostgresStorage) -> F + Send + 'static)
where
    F: Future<Output = ()> + Send + 'static,
{
    let Ok(url) = std::env::var("CI_POSTGRES_URL") else {
        eprintln!("skip: CI_POSTGRES_URL not set");
        return;
    };
    let fixture = pg_template_helper::IsolatedPg::create_templated(&url)
        .await
        .unwrap();
    let pool = fixture.pool(4).await.unwrap();
    let storage = PostgresStorage::new(pool.clone(), Arc::new(SystemClock));
    let result = tokio::spawn(async move {
        storage.initialize().await.unwrap();
        scenario(storage).await;
    })
    .await;
    pool.close().await;
    fixture.drop().await.unwrap();
    result.unwrap();
}

fn live_context(profile: &AdmissionProfile, catalog: Catalog) -> WriteContext<'_> {
    WriteContext {
        id: Uuid::now_v7(),
        catalog,
        ..context(profile)
    }
}

async fn run_startup(
    storage: &dyn RbacStore,
    profile: &AdmissionProfile,
    catalog: Catalog,
) -> RbacSnapshot {
    let ctx = live_context(profile, catalog);
    storage
        .rbac_write(&|snapshot| reconcile(snapshot, &ctx), ctx.now)
        .await
        .unwrap()
        .unwrap()
}

async fn seed_rows(storage: &dyn RbacStore, ops: Vec<RbacWriteOp>) -> RbacSnapshot {
    storage
        .rbac_write(
            &|_| {
                Ok(RbacWritePlan {
                    ops: ops.clone(),
                    audit: Vec::new(),
                })
            },
            TEST_NOW,
        )
        .await
        .unwrap()
        .unwrap()
}

fn seed_actor(subject: &str, kind: RbacActorKind) -> RbacWriteOp {
    RbacWriteOp::InsertActor {
        id: subject.into(),
        authority: ISSUER.into(),
        subject: subject.into(),
        kind,
        email: None,
        display_name: None,
    }
}

fn seed_binding(subject: &str, role_id: &str) -> RbacWriteOp {
    RbacWriteOp::InsertBinding {
        id: format!("{subject}/{role_id}"),
        actor_id: subject.into(),
        role_id: role_id.into(),
    }
}

fn stored_role<'a>(snapshot: &'a RbacSnapshot, role_id: &str) -> &'a RbacRoleRow {
    snapshot.roles.iter().find(|row| row.id == role_id).unwrap()
}

fn stored_actor<'a>(snapshot: &'a RbacSnapshot, subject: &str) -> &'a RbacActorRow {
    snapshot
        .actors
        .iter()
        .find(|row| row.subject == subject)
        .unwrap()
}

#[tokio::test]
async fn m_lm_racing_unbinds_keep_one_human_manager_sqlite() {
    let (_dir, storage) = sqlite_fixture().await;
    assert_racing_unbinds_keep_one_manager(&storage).await;
}

#[tokio::test]
async fn m_lm_racing_unbinds_keep_one_human_manager_postgres() {
    with_postgres(async |storage| assert_racing_unbinds_keep_one_manager(&storage).await).await;
}

async fn assert_racing_unbinds_keep_one_manager(storage: &dyn RbacStore) {
    let profile = AdmissionProfile::from_config(&AdminAuthConfig {
        providers: vec![access_provider(), recovery_provider()],
    })
    .unwrap();
    run_startup(storage, &profile, CATALOG).await;
    let mut ops = vec![RbacWriteOp::UpdateSettings {
        mode: Some(RbacMode::Enforce),
        default_role_id: None,
        catalog_epoch: None,
        admission_profile_fingerprint: None,
    }];
    for (subject, kind) in [
        ("alice", RbacActorKind::Human),
        ("bob", RbacActorKind::Human),
        ("robot", RbacActorKind::Service),
    ] {
        ops.push(seed_actor(subject, kind));
        ops.push(seed_binding(subject, RBAC_BUILTIN_ADMIN_ID));
    }
    let before = seed_rows(storage, ops).await;
    let start = &Barrier::new(2);
    let unbind = |subject: &'static str| {
        let actor = stored_actor(&before, subject);
        let operation = Operation::Unbind {
            actor_id: actor.id.clone(),
            etag: Some(actor.etag),
            binding_id: format!("{subject}/{RBAC_BUILTIN_ADMIN_ID}"),
        };
        let ctx = live_context(&profile, CATALOG);
        async move {
            let caller = identity(subject, AdminActorKind::Human);
            start.wait().await;
            storage
                .rbac_write(
                    &|snapshot| plan(snapshot, &ctx, &caller, &operation),
                    ctx.now,
                )
                .await
                .unwrap()
        }
    };
    let (alice, bob) = tokio::join!(unbind("alice"), unbind("bob"));
    let (committed, rejected, survivor, removed) = match (alice, bob) {
        (Ok(committed), Err(rejected)) => (committed, rejected, "bob", "alice"),
        (Err(rejected), Ok(committed)) => (committed, rejected, "alice", "bob"),
        result => panic!("expected exactly one committed unbind: {result:?}"),
    };
    assert_eq!(rejected.code, "last_standing_manager");
    assert_eq!(storage.rbac_snapshot().await.unwrap(), committed);
    for subject in [survivor, "robot"] {
        let view = storage.rbac_request_view(ISSUER, subject).await.unwrap();
        assert!(
            MANAGER
                .iter()
                .all(|p| view.permissions.iter().any(|g| g == p))
        );
    }
    let view = storage.rbac_request_view(ISSUER, removed).await.unwrap();
    assert!(view.permissions.is_empty());
}

const NEXT_RELEASE: Catalog = Catalog {
    epoch: CATALOG.epoch + 1,
    release: "rbac-test-next-release",
    ..CATALOG
};

async fn seed_prior_role(
    storage: &dyn RbacStore,
    profile: &AdmissionProfile,
    role_id: &str,
    omitted: &str,
) -> RbacSnapshot {
    let initial = run_startup(storage, profile, CATALOG).await;
    let permissions = stored_role(&initial, role_id)
        .permissions
        .iter()
        .filter(|name| name.as_str() != omitted)
        .cloned()
        .collect();
    seed_rows(
        storage,
        vec![RbacWriteOp::ReplaceRole {
            role_id: role_id.into(),
            name: None,
            permissions: Some(permissions),
        }],
    )
    .await
}

#[tokio::test]
async fn m_epoch_racing_startups_stage_one_proposal_sqlite() {
    let (_dir, storage) = sqlite_fixture().await;
    assert_racing_startups_stage_one_proposal(&storage).await;
}

#[tokio::test]
async fn m_epoch_racing_startups_stage_one_proposal_postgres() {
    with_postgres(async |storage| assert_racing_startups_stage_one_proposal(&storage).await).await;
}

async fn assert_racing_startups_stage_one_proposal(storage: &dyn Storage) {
    let profile = profile(false);
    let before = seed_prior_role(storage, &profile, RBAC_BUILTIN_ADMIN_ID, "plugins:upload").await;
    let start = &Barrier::new(2);
    let reconcile_next = || async {
        start.wait().await;
        run_startup(storage, &profile, NEXT_RELEASE).await
    };
    let (one, two) = tokio::join!(reconcile_next(), reconcile_next());

    let after = storage.rbac_snapshot().await.unwrap();
    assert_eq!(one, after);
    assert_eq!(two, after);
    assert_eq!(after.settings.catalog_epoch, NEXT_RELEASE.epoch);
    let old_admin = stored_role(&before, RBAC_BUILTIN_ADMIN_ID);
    let admin = stored_role(&after, RBAC_BUILTIN_ADMIN_ID);
    assert_eq!(admin.permissions, old_admin.permissions);
    let proposal = admin.pending.as_ref().unwrap();
    assert_eq!(proposal.epoch, NEXT_RELEASE.epoch);
    assert_eq!(proposal.release, NEXT_RELEASE.release);
    assert_eq!(
        proposal.permissions,
        NEXT_RELEASE.desired(false).into_iter().collect::<Vec<_>>()
    );
    assert_eq!(
        stored_role(&after, RBAC_BUILTIN_VIEWER_ID),
        stored_role(&before, RBAC_BUILTIN_VIEWER_ID)
    );
    let audits = storage
        .query_recent_audit(
            AuditQueryScope::AdminActionRoute {
                action: "rbac_release_stage",
                route: TEST_ROUTE,
            },
            TEST_NOW,
            TEST_NOW + 1,
            10,
            true,
        )
        .await
        .unwrap();
    assert_eq!(
        audits.len(),
        1,
        "only one startup should publish the proposal"
    );
}

async fn commit_operation(
    storage: &dyn RbacStore,
    ctx: &WriteContext<'_>,
    caller: &AdminIdentity,
    operation: &Operation,
) -> RbacSnapshot {
    storage
        .rbac_write(&|snapshot| plan(snapshot, ctx, caller, operation), ctx.now)
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn m_defmove_default_edits_preserve_bindings_sqlite() {
    let (_dir, storage) = sqlite_fixture().await;
    assert_default_edits_preserve_bindings(&storage).await;
}

#[tokio::test]
async fn m_defmove_default_edits_preserve_bindings_postgres() {
    with_postgres(async |storage| assert_default_edits_preserve_bindings(&storage).await).await;
}

async fn assert_default_edits_preserve_bindings(storage: &dyn RbacStore) {
    let profile = profile(true);
    let initial = seed_prior_role(storage, &profile, RBAC_BUILTIN_VIEWER_ID, "plugins:read").await;
    let enroll_human = |subject| {
        let ctx = live_context(&profile, CATALOG);
        async move {
            let human = identity(subject, AdminActorKind::Human);
            storage
                .rbac_write(&|snapshot| enroll(snapshot, &ctx, &human), ctx.now)
                .await
                .unwrap()
                .unwrap()
        }
    };
    let set_default = |settings_etag, selection| {
        let ctx = live_context(&profile, CATALOG);
        async move {
            commit_operation(
                storage,
                &ctx,
                &token(),
                &Operation::SetDefault {
                    etag: Some(settings_etag),
                    selection,
                },
            )
            .await
        }
    };
    let viewer = stored_role(&initial, RBAC_BUILTIN_VIEWER_ID);
    let selection = || Some((viewer.id.clone(), Some(viewer.etag)));
    set_default(initial.settings.etag, selection()).await;
    let alice = enroll_human("alice").await;
    let [binding] = alice.bindings.as_slice() else {
        panic!("Alice should have one default binding");
    };
    assert_eq!(binding.actor_id, stored_actor(&alice, "alice").id);
    assert_eq!(binding.role_id, RBAC_BUILTIN_VIEWER_ID);

    let cleared = set_default(alice.settings.etag, None).await;
    assert!(cleared.settings.default_role_id.is_none());
    assert_eq!(cleared.bindings, alice.bindings);
    let bob = enroll_human("bob").await;
    assert_eq!(bob.bindings, alice.bindings);
    let restored = set_default(bob.settings.etag, selection()).await;
    assert_eq!(
        restored.settings.default_role_id.as_deref(),
        Some(RBAC_BUILTIN_VIEWER_ID)
    );
    assert_eq!(restored.bindings, alice.bindings);
    let carol = enroll_human("carol").await;
    assert_eq!(carol.bindings.len(), 2);
    assert!(carol.bindings.contains(binding));
    assert!(carol.bindings.iter().any(|row| {
        row.actor_id == stored_actor(&carol, "carol").id && row.role_id == RBAC_BUILTIN_VIEWER_ID
    }));

    let staged = run_startup(storage, &profile, NEXT_RELEASE).await;
    for subject in ["alice", "carol"] {
        let view = storage.rbac_request_view(ISSUER, subject).await.unwrap();
        assert_eq!(view.permissions, viewer.permissions);
    }
    let ctx = live_context(&profile, NEXT_RELEASE);
    let adopted = commit_operation(
        storage,
        &ctx,
        &token(),
        &Operation::Apply {
            id: viewer.id.clone(),
            etag: Some(stored_role(&staged, &viewer.id).etag),
            epoch: Some(NEXT_RELEASE.epoch),
            release: Some(NEXT_RELEASE.release.into()),
        },
    )
    .await;

    assert_eq!(adopted.bindings, carol.bindings);
    for subject in ["alice", "carol"] {
        let view = storage.rbac_request_view(ISSUER, subject).await.unwrap();
        assert_eq!(
            view.permissions,
            NEXT_RELEASE.desired(true).into_iter().collect::<Vec<_>>()
        );
    }
    assert!(
        storage
            .rbac_request_view(ISSUER, "bob")
            .await
            .unwrap()
            .permissions
            .is_empty()
    );
}

async fn pg_waiter(pool: &PgPool, holder: i32) -> i32 {
    loop {
        let waiter = sqlx::query_scalar(
            "SELECT pid FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid))",
        )
        .bind(holder)
        .fetch_optional(pool)
        .await
        .unwrap();
        if let Some(pid) = waiter {
            return pid;
        }
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn m_rel_bind_waits_for_apply_and_checks_new_adopted_list_postgres() {
    with_postgres(assert_bind_sees_after_apply).await;
}

async fn assert_bind_sees_after_apply(storage: PostgresStorage) {
    let profile = profile(true);
    let admin_id = RBAC_BUILTIN_ADMIN_ID;
    run_startup(&storage, &profile, CATALOG).await;
    let before = seed_rows(
        &storage,
        vec![
            RbacWriteOp::UpdateSettings {
                mode: Some(RbacMode::Enforce),
                default_role_id: None,
                catalog_epoch: None,
                admission_profile_fingerprint: None,
            },
            RbacWriteOp::ReplaceRole {
                role_id: admin_id.into(),
                name: None,
                permissions: Some(vec!["usage:read".into()]),
            },
            RbacWriteOp::SetPending {
                role_id: admin_id.into(),
                proposal: Some(RbacPendingProposal {
                    release: CATALOG.release.into(),
                    epoch: CATALOG.epoch,
                    permissions: vec!["usage:read".into(), "plugins:upload".into()],
                }),
            },
            RbacWriteOp::InsertRole {
                id: "manager".into(),
                key: "manager".into(),
                name: "Manager".into(),
                kind: RbacRoleKind::Custom,
                permissions: MANAGER.map(str::to_owned).into(),
            },
            RbacWriteOp::InsertRole {
                id: "delegation".into(),
                key: "delegation".into(),
                name: "Delegation".into(),
                kind: RbacRoleKind::Custom,
                permissions: [BINDINGS_WRITE, ROLES_READ].map(str::to_owned).into(),
            },
            seed_actor("manager", RbacActorKind::Human),
            seed_actor("viewer", RbacActorKind::Human),
            seed_actor("early", RbacActorKind::Human),
            seed_actor("late", RbacActorKind::Human),
            seed_binding("manager", "manager"),
            seed_binding("viewer", RBAC_BUILTIN_VIEWER_ID),
            seed_binding("viewer", "delegation"),
        ],
    )
    .await;
    let delegate = identity("viewer", AdminActorKind::Human);
    let reviewed_etag = stored_role(&before, admin_id).etag;
    let bind = |subject: &str, role_etag| Operation::Bind {
        actor_id: subject.into(),
        etag: Some(stored_actor(&before, subject).etag),
        role_id: admin_id.into(),
        role_etag: Some(role_etag),
        replace_builtin: false,
    };
    commit_operation(
        &storage,
        &live_context(&profile, CATALOG),
        &delegate,
        &bind("early", reviewed_etag),
    )
    .await;
    assert_eq!(
        storage
            .rbac_request_view(ISSUER, "early")
            .await
            .unwrap()
            .permissions,
        ["usage:read"]
    );

    let mut gate = storage.pool().begin().await.unwrap();
    let gate_pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *gate)
        .await
        .unwrap();
    // Apply can read the policy and acquire the settings lock, but cannot
    // replace the adopted permissions until this separate transaction commits.
    sqlx::query("LOCK TABLE rbac_role_permissions IN SHARE MODE")
        .execute(&mut *gate)
        .await
        .unwrap();

    let apply_op = Operation::Apply {
        id: admin_id.into(),
        etag: Some(reviewed_etag),
        epoch: Some(CATALOG.epoch),
        release: Some(CATALOG.release.into()),
    };
    let manager = identity("manager", AdminActorKind::Human);
    let apply_ctx = live_context(&profile, CATALOG);
    let bind_ctx = live_context(&profile, CATALOG);
    let stale_bind = bind("late", reviewed_etag);
    let (applied, rejected) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(
            commit_operation(&storage, &apply_ctx, &manager, &apply_op),
            async {
                let apply_pid = pg_waiter(storage.pool(), gate_pid).await;
                let (result, ()) = tokio::join!(
                    async {
                        storage
                            .rbac_write(
                                &|snapshot| {
                                    let stale = plan(snapshot, &bind_ctx, &delegate, &stale_bind)
                                        .expect_err("Apply superseded the reviewed Admin role");
                                    let current_etag = stored_role(snapshot, admin_id).etag;
                                    assert_eq!(stale.code, "stale_etag");
                                    assert_eq!(stale.details["current_etag"], current_etag);

                                    // Review the fresh etag too so CAS cannot mask a stale
                                    // permission list in this same writer snapshot.
                                    let refreshed = bind("late", current_etag);
                                    plan(snapshot, &bind_ctx, &delegate, &refreshed)
                                },
                                bind_ctx.now,
                            )
                            .await
                    },
                    async {
                        pg_waiter(storage.pool(), apply_pid).await;
                        gate.commit().await.unwrap();
                    }
                );
                result.unwrap().unwrap_err()
            }
        )
    })
    .await
    .expect("bind must wait for Apply's policy lock");

    assert_eq!(
        rejected.code, "forbidden",
        "Viewer lacks the new Admin grant"
    );
    assert_eq!(storage.rbac_snapshot().await.unwrap(), applied);
    commit_operation(
        &storage,
        &bind_ctx,
        &token(),
        &bind("late", stored_role(&applied, admin_id).etag),
    )
    .await;
    for subject in ["early", "late"] {
        let view = storage.rbac_request_view(ISSUER, subject).await.unwrap();
        assert_eq!(view.permissions, ["plugins:upload", "usage:read"]);
    }
    let viewer = storage.rbac_request_view(ISSUER, "viewer").await.unwrap();
    assert!(
        !viewer
            .permissions
            .iter()
            .any(|name| name == "plugins:upload")
    );
}
