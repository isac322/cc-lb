use std::sync::Arc;

use anyhow::{Context, Result, anyhow, ensure};
use cc_lb_storage_api::{
    AuditEntry, AuditQueryScope, AuditStore, MetaStore, PrincipalStore, RBAC_BREAK_GLASS_AUTHORITY,
    RBAC_BUILTIN_ADMIN_ID, RBAC_BUILTIN_VIEWER_ID, RbacActorKind, RbacMode, RbacPendingProposal,
    RbacRejection, RbacRoleKind, RbacSnapshot, RbacStore, RbacWriteOp, RbacWritePlan, Storage,
    StorageError, StorageResult, UpstreamStore, UpstreamUpdate,
};
use serde_json::json;
use tokio::sync::Barrier;

use super::{
    plugin_registry_store, principal_store::principal_create, upstream_store::create_named,
};
use crate::harness::{ConformanceBackend, with_conformance_fixture};

const NOW: u64 = 1_900_000_000;
const AUTHORITY: &str = "https://accounts.example.test";
const OLD_GRANTS: [&str; 2] = ["config:read", "request_events:list"];
const NEW_GRANTS: [&str; 2] = ["config:read", "plugins:upload"];

type WriteResult = StorageResult<Result<RbacSnapshot, RbacRejection>>;

pub async fn run_all<B: ConformanceBackend>(backend: Arc<B>) -> Result<()> {
    with_conformance_fixture(Arc::clone(&backend), |storage| async move {
        let storage = storage.as_ref();
        let seed = assert_seed(storage).await.context("M-SEED")?;
        storage.initialize().await?;
        ensure!(
            storage.rbac_snapshot().await? == seed,
            "migration rerun changed seed"
        );
        settings_and_role_constraints(storage)
            .await
            .context("M-DEF / M-FP")?;
        unique_live_keys_and_pairs(storage)
            .await
            .context("M-UNIQ")?;
        delete_role(&*backend, storage).await.context("M-DEL")?;
        read_and_apply(storage)
            .await
            .context("M-READ / M-REL / M-DROP")?;
        audit_is_atomic(&*backend, storage).await.context("M-AUD")?;
        serialize_planners(storage)
            .await
            .context("policy writer serialization")
    })
    .await
}

pub async fn upgrade_preserves_existing_rows<S: Storage>(storage: &S) -> Result<()> {
    let principal = PrincipalStore::create(storage, principal_create(7), NOW).await?;
    let upstream = create_named(storage, "upstream-before-rbac").await?;
    ensure!(
        storage.rbac_snapshot().await.is_err(),
        "historical fixture already has RBAC"
    );

    storage.initialize().await?;
    let seed = assert_seed(storage).await?;
    storage.initialize().await?;
    ensure!(storage.rbac_snapshot().await? == seed);
    ensure!(PrincipalStore::get_by_id(storage, principal.id).await? == Some(principal.clone()));
    let old_upstream = UpstreamStore::get_by_id(storage, upstream.id)
        .await?
        .context("migration dropped the existing upstream")?;
    ensure!(old_upstream.name == upstream.name && old_upstream.revision == upstream.revision);

    let disabled =
        PrincipalStore::set_enabled(storage, principal.id, principal.revision, false, NOW)
            .await?
            .context("existing principal disappeared")?;
    ensure!(matches!(
        PrincipalStore::set_enabled(storage, principal.id, principal.revision, true, NOW).await,
        Err(StorageError::Conflict { .. })
    ));
    ensure!(PrincipalStore::get_by_id(storage, principal.id).await? == Some(disabled.clone()));
    PrincipalStore::soft_delete(storage, principal.id, disabled.revision, NOW).await?;
    let recreated = PrincipalStore::create(storage, principal_create(7), NOW).await?;
    ensure!(recreated.name == principal.name && recreated.id != principal.id);

    let renamed = UpstreamStore::update(
        storage,
        upstream.id,
        upstream.revision,
        UpstreamUpdate {
            name: Some("upstream-after-rbac".into()),
            ..Default::default()
        },
    )
    .await?;
    ensure!(matches!(
        UpstreamStore::update(
            storage,
            upstream.id,
            upstream.revision,
            UpstreamUpdate::default()
        )
        .await,
        Err(StorageError::Conflict { .. })
    ));
    let still_renamed = UpstreamStore::get_by_id(storage, upstream.id)
        .await?
        .context("upstream missing")?;
    ensure!(
        still_renamed.name == "upstream-after-rbac" && still_renamed.revision == renamed.revision
    );
    plugin_registry_store::registry_label_update_with_stale_revision_conflicts(storage).await
}

async fn assert_seed(store: &dyn RbacStore) -> Result<RbacSnapshot> {
    let seed = store.rbac_snapshot().await?;
    ensure!(seed.settings.mode == RbacMode::Off && seed.settings.default_role_id.is_none());
    ensure!(seed.settings.etag == 0 && seed.settings.catalog_epoch == 0);
    ensure!(seed.settings.admission_profile_fingerprint.is_none());
    ensure!(seed.roles.is_empty() && seed.actors.is_empty() && seed.bindings.is_empty());
    Ok(seed)
}

async fn settings_and_role_constraints<S: MetaStore + RbacStore>(store: &S) -> Result<()> {
    expect_conflict(
        store,
        update_settings(None, Some(Some(RBAC_BUILTIN_VIEWER_ID)), None, None),
    )
    .await?;
    expect_conflict(
        store,
        role(
            RBAC_BUILTIN_VIEWER_ID,
            "custom-viewer",
            RbacRoleKind::Custom,
            &[],
        ),
    )
    .await?;
    expect_conflict(
        store,
        role("custom-admin", "admin", RbacRoleKind::Custom, &[]),
    )
    .await?;
    expect_conflict(
        store,
        role(RBAC_BUILTIN_ADMIN_ID, "viewer", RbacRoleKind::Builtin, &[]),
    )
    .await?;
    expect_conflict(
        store,
        custom(
            "duplicate-permissions",
            "duplicate-permissions",
            &["usage:read", "usage:read"],
        ),
    )
    .await?;

    let initial = write(
        store,
        vec![
            role(
                RBAC_BUILTIN_VIEWER_ID,
                "viewer",
                RbacRoleKind::Builtin,
                &[OLD_GRANTS[1], OLD_GRANTS[0]],
            ),
            role(RBAC_BUILTIN_ADMIN_ID, "admin", RbacRoleKind::Builtin, &[]),
            custom("custom-settings", "custom-settings", &[]),
            update_settings(
                None,
                Some(Some(RBAC_BUILTIN_VIEWER_ID)),
                Some(1),
                Some("profile-one"),
            ),
        ],
    )
    .await?;
    ensure!(initial.settings.etag == 1 && initial.settings.catalog_epoch == 1);
    ensure!(initial.settings.default_role_id.as_deref() == Some(RBAC_BUILTIN_VIEWER_ID));
    ensure!(
        initial
            .roles
            .iter()
            .all(|role| role.etag == 0 && role.created_at_unix_secs == NOW)
    );
    expect_conflict(
        store,
        update_settings(None, Some(Some("missing-role")), None, None),
    )
    .await?;
    expect_conflict(store, stage("custom-settings", &[])).await?;
    ensure!(
        store.rbac_snapshot().await? == initial,
        "failed constraints changed policy"
    );

    let custom_default = write(
        store,
        vec![update_settings(
            None,
            Some(Some("custom-settings")),
            None,
            None,
        )],
    )
    .await?;
    ensure!(custom_default.settings.default_role_id.as_deref() == Some("custom-settings"));
    let admin_default = write(
        store,
        vec![update_settings(
            None,
            Some(Some(RBAC_BUILTIN_ADMIN_ID)),
            None,
            None,
        )],
    )
    .await?;
    ensure!(admin_default.settings.default_role_id.as_deref() == Some(RBAC_BUILTIN_ADMIN_ID));

    let changed = write(
        store,
        vec![update_settings(None, None, None, Some("profile-two"))],
    )
    .await?;
    ensure!(
        changed.settings.mode == admin_default.settings.mode
            && changed.settings.default_role_id == admin_default.settings.default_role_id
    );
    ensure!(
        changed.settings.catalog_epoch == admin_default.settings.catalog_epoch
            && changed.settings.etag == admin_default.settings.etag + 1
    );
    ensure!(changed.settings.admission_profile_fingerprint.as_deref() == Some("profile-two"));
    let cleared = write(store, vec![update_settings(None, Some(None), None, None)]).await?;
    ensure!(cleared.settings.default_role_id.is_none());
    ensure!(
        cleared.settings.admission_profile_fingerprint
            == changed.settings.admission_profile_fingerprint
    );
    ensure!(cleared.settings.etag == changed.settings.etag + 1);
    store.initialize().await?;
    ensure!(
        store.rbac_snapshot().await? == cleared,
        "migration rerun overwrote existing policy"
    );
    Ok(())
}

async fn unique_live_keys_and_pairs(store: &dyn RbacStore) -> Result<()> {
    let before = write(
        store,
        vec![
            custom("first-duplicate", "reusable", &[]),
            actor("rebind-person"),
            bind("first-binding", "rebind-person", "first-duplicate"),
        ],
    )
    .await?;
    ensure!(actor_etag(&before, "rebind-person")? == 1);
    expect_conflict(store, custom("second-duplicate", "reusable", &[])).await?;
    expect_conflict(
        store,
        bind("second-binding", "rebind-person", "first-duplicate"),
    )
    .await?;
    ensure!(store.rbac_snapshot().await? == before);

    let unbound = write(store, vec![unbind("first-binding")]).await?;
    ensure!(actor_etag(&unbound, "rebind-person")? == 2);
    expect_conflict(
        store,
        bind("first-binding", "rebind-person", "first-duplicate"),
    )
    .await?;
    let rebound = write(
        store,
        vec![bind("second-binding", "rebind-person", "first-duplicate")],
    )
    .await?;
    ensure!(actor_etag(&rebound, "rebind-person")? == 3);
    let live_ids: Vec<_> = rebound
        .bindings
        .iter()
        .filter(|b| b.actor_id == "rebind-person")
        .map(|b| b.id.as_str())
        .collect();
    ensure!(live_ids == ["second-binding"]);

    let recreated = write(
        store,
        vec![
            delete_role_op("first-duplicate"),
            custom("second-duplicate", "reusable", &[]),
            delete_role_op("second-duplicate"),
            custom("third-duplicate", "reusable", &[]),
        ],
    )
    .await?;
    for deleted in ["first-duplicate", "second-duplicate"] {
        expect_conflict(store, custom(deleted, "newly-unused-key", &[])).await?;
    }
    let live_ids: Vec<_> = recreated
        .roles
        .iter()
        .filter(|r| r.key == "reusable")
        .map(|r| r.id.as_str())
        .collect();
    ensure!(live_ids == ["third-duplicate"]);
    Ok(())
}

async fn delete_role<B: ConformanceBackend>(backend: &B, store: &B::Storage) -> Result<()> {
    let before = write(
        store,
        vec![
            custom("removed-role", "removed-role", &["upstreams:delete"]),
            actor("deleted-alice"),
            actor("deleted-bob"),
            bind("removed-binding-a", "deleted-alice", "removed-role"),
            bind("removed-binding-b", "deleted-bob", "removed-role"),
        ],
    )
    .await?;
    for subject in ["deleted-alice", "deleted-bob"] {
        ensure!(
            store
                .rbac_request_view(AUTHORITY, subject)
                .await?
                .permissions
                == ["upstreams:delete"]
        );
    }
    expect_conflict(store, delete_role_op(RBAC_BUILTIN_ADMIN_ID)).await?;
    ensure!(store.rbac_snapshot().await? == before);

    let after = write(store, vec![delete_role_op("removed-role")]).await?;
    ensure!(!after.roles.iter().any(|r| r.id == "removed-role"));
    ensure!(!after.bindings.iter().any(|b| b.role_id == "removed-role"));
    for subject in ["deleted-alice", "deleted-bob"] {
        ensure!(actor_etag(&after, subject)? == actor_etag(&before, subject)? + 1);
        ensure!(
            store
                .rbac_request_view(AUTHORITY, subject)
                .await?
                .permissions
                .is_empty()
        );
    }
    ensure!(
        backend
            .execute_raw_sql(store, "DELETE FROM rbac_roles WHERE id = 'removed-role'")
            .await
            .is_err(),
        "hard delete succeeded despite retained references"
    );
    ensure!(
        backend
            .execute_raw_sql(
                store,
                "UPDATE rbac_role_bindings SET deleted_at = NULL \
        WHERE id = 'removed-binding-a' AND deleted_at = 1900000000"
            )
            .await?
            == 1,
        "soft deletion must retain the original binding and its deletion timestamp"
    );
    ensure!(
        store
            .rbac_request_view(AUTHORITY, "deleted-alice")
            .await?
            .permissions
            .is_empty(),
        "even a live binding must not grant access through a deleted role"
    );
    Ok(())
}

async fn read_and_apply(store: &dyn RbacStore) -> Result<()> {
    let no_pending = write(
        store,
        vec![
            actor("apply-alice"),
            bind("viewer-alice", "apply-alice", RBAC_BUILTIN_VIEWER_ID),
            custom("duplicate-path", "duplicate-path", &["config:read"]),
            bind("alias-path", "apply-alice", "duplicate-path"),
            actor("disabled-person"),
            bind(
                "disabled-person-binding",
                "disabled-person",
                RBAC_BUILTIN_VIEWER_ID,
            ),
        ],
    )
    .await?;
    let empty_stage = write(store, vec![stage(RBAC_BUILTIN_VIEWER_ID, &[])]).await?;
    let empty_pending = viewer(&empty_stage)?
        .pending
        .as_ref()
        .context("empty proposal lost")?;
    ensure!(
        empty_pending.release == "test-release"
            && empty_pending.epoch == 2
            && empty_pending.permissions.is_empty()
    );
    ensure!(viewer(&empty_stage)?.etag == viewer(&no_pending)?.etag + 1);

    let before = write(
        store,
        vec![
            stage(RBAC_BUILTIN_VIEWER_ID, &NEW_GRANTS),
            actor("apply-bob"),
            bind("viewer-bob", "apply-bob", RBAC_BUILTIN_VIEWER_ID),
            set_disabled("disabled-person", true),
        ],
    )
    .await?;
    ensure!(viewer(&before)?.permissions == OLD_GRANTS);
    ensure!(
        viewer(&before)?
            .pending
            .as_ref()
            .context("proposal lost")?
            .permissions
            == NEW_GRANTS
    );
    for subject in ["apply-alice", "apply-bob"] {
        ensure!(
            store
                .rbac_request_view(AUTHORITY, subject)
                .await?
                .permissions
                == OLD_GRANTS
        );
    }
    let unknown = store.rbac_request_view(AUTHORITY, "unknown-person").await?;
    ensure!(
        unknown.actor.is_none()
            && unknown.permissions.is_empty()
            && unknown.settings == before.settings
    );
    let disabled = store
        .rbac_request_view(AUTHORITY, "disabled-person")
        .await?;
    ensure!(disabled.settings.mode == RbacMode::Off && disabled.permissions.is_empty());
    let disabled_actor = disabled.actor.context("disabled tombstone was omitted")?;
    ensure!(disabled_actor.disabled_at_unix_secs == Some(NOW) && disabled_actor.etag == 2);
    expect_conflict(
        store,
        RbacWriteOp::InsertActor {
            id: "duplicate-disabled-person".into(),
            authority: AUTHORITY.into(),
            subject: "disabled-person".into(),
            kind: RbacActorKind::Service,
            email: Some("other@example.test".into()),
            display_name: None,
        },
    )
    .await?;

    let (applied, during) = tokio::join!(
        write(
            store,
            vec![
                replace(RBAC_BUILTIN_VIEWER_ID, &NEW_GRANTS),
                RbacWriteOp::SetPending {
                    role_id: RBAC_BUILTIN_VIEWER_ID.into(),
                    proposal: None
                },
                update_settings(Some(RbacMode::Shadow), None, Some(2), None),
            ]
        ),
        store.rbac_request_view(AUTHORITY, "apply-alice"),
    );
    let (applied, during) = (applied?, during?);
    ensure!(
        (during.settings == before.settings && during.permissions == OLD_GRANTS)
            || (during.settings == applied.settings && during.permissions == NEW_GRANTS),
        "the request must observe one committed policy, not mixed settings and grants"
    );
    ensure!(
        viewer(&applied)?.pending.is_none() && viewer(&applied)?.etag == viewer(&before)?.etag + 2
    );
    ensure!(applied.settings.etag == before.settings.etag + 1);
    ensure!(
        applied.settings.admission_profile_fingerprint
            == before.settings.admission_profile_fingerprint
    );
    for subject in ["apply-alice", "apply-bob"] {
        let observed = store.rbac_request_view(AUTHORITY, subject).await?;
        ensure!(observed.permissions == NEW_GRANTS && observed.settings == applied.settings);
        ensure!(
            observed.actor.context("live actor was omitted")?.etag == actor_etag(&before, subject)?
        );
    }
    let reenabled = write(
        store,
        vec![
            unbind("disabled-person-binding"),
            set_disabled("disabled-person", false),
        ],
    )
    .await?;
    ensure!(actor_etag(&reenabled, "disabled-person")? == disabled_actor.etag + 2);
    let view = store
        .rbac_request_view(AUTHORITY, "disabled-person")
        .await?;
    ensure!(
        view.permissions.is_empty()
            && view
                .actor
                .context("actor missing after re-enable")?
                .disabled_at_unix_secs
                .is_none()
    );

    // Even a stray stored actor with the reserved authority must not affect break-glass reads.
    let before_break_glass = write(
        store,
        vec![
            RbacWriteOp::InsertActor {
                id: "stray-static-row".into(),
                authority: RBAC_BREAK_GLASS_AUTHORITY.into(),
                subject: "static-provider".into(),
                kind: RbacActorKind::Service,
                email: None,
                display_name: None,
            },
            bind(
                "stray-static-binding",
                "stray-static-row",
                RBAC_BUILTIN_VIEWER_ID,
            ),
        ],
    )
    .await?;
    let break_glass = store
        .rbac_request_view(RBAC_BREAK_GLASS_AUTHORITY, "static-provider")
        .await?;
    ensure!(
        break_glass.settings == before_break_glass.settings
            && break_glass.actor.is_none()
            && break_glass.permissions.is_empty()
    );
    Ok(())
}

async fn audit_is_atomic<B: ConformanceBackend>(backend: &B, store: &B::Storage) -> Result<()> {
    let before = write(
        store,
        vec![
            custom("audited-role", "audited-role", &["usage:read"]),
            actor("audit-person"),
        ],
    )
    .await?;
    backend
        .execute_raw_sql(
            store,
            "CREATE UNIQUE INDEX rbac_test_audit_request_unique ON audit_log_v1 (request_id) \
        WHERE admin_action = 'rbac_test_save'",
        )
        .await?;
    let entry = AuditEntry {
        ts: NOW,
        request_id: "rbac-audit".into(),
        route: "/admin/v1/rbac/roles/audited-role".into(),
        status: 200,
        admin_action: Some("rbac_test_save".into()),
        actor_authority: Some(AUTHORITY.into()),
        actor_subject: Some("audit-person".into()),
        payload: Some(json!({"before": ["usage:read"], "after": ["quotas:read"]})),
        ..Default::default()
    };
    let plan = |audit| RbacWritePlan {
        ops: vec![
            replace("audited-role", &["quotas:read"]),
            bind("audited-binding", "audit-person", "audited-role"),
        ],
        audit,
    };
    let result = store
        .rbac_write(&|_| Ok(plan(vec![entry.clone(), entry.clone()])), NOW)
        .await;
    ensure!(
        matches!(result, Err(StorageError::Conflict { .. })),
        "second audit insert must fail: {result:?}"
    );
    ensure!(
        store.rbac_snapshot().await? == before,
        "audit failure did not roll back policy ops"
    );
    ensure!(
        store
            .query_audit_by_actor(AUTHORITY, "audit-person", NOW, NOW, 4)
            .await?
            .is_empty(),
        "first audit row survived failed second insert"
    );

    let committed = store
        .rbac_write(&|_| Ok(plan(vec![entry.clone()])), NOW)
        .await?
        .map_err(|rejection| anyhow!("unexpected rejection: {rejection:?}"))?;
    ensure!(
        store.rbac_snapshot().await? == committed,
        "returned snapshot was not committed"
    );
    ensure!(
        store
            .rbac_request_view(AUTHORITY, "audit-person")
            .await?
            .permissions
            == ["quotas:read"]
    );
    let rows = store
        .query_recent_audit(
            AuditQueryScope::AdminActionRoute {
                action: "rbac_test_save",
                route: &entry.route,
            },
            NOW,
            NOW,
            4,
            true,
        )
        .await?;
    ensure!(rows.len() == 1 && rows[0].payload == entry.payload);
    Ok(())
}

async fn serialize_planners(store: &dyn RbacStore) -> Result<()> {
    let before = write(
        store,
        vec![
            actor("race-person"),
            custom("race-role-a", "race-role-a", &[]),
            custom("race-role-b", "race-role-b", &[]),
        ],
    )
    .await?;
    let start = &Barrier::new(2);
    let compete = |binding, role| async move {
        start.wait().await;
        store
            .rbac_write(
                &|snapshot| {
                    if let Some(existing) = snapshot
                        .bindings
                        .iter()
                        .find(|row| row.actor_id == "race-person")
                    {
                        return Err(RbacRejection {
                            code: "already_bound".into(),
                            message: "Actor already has a live binding".into(),
                            details: json!({"role_id": existing.role_id}),
                        });
                    }
                    Ok(RbacWritePlan {
                        ops: vec![bind(binding, "race-person", role)],
                        audit: vec![],
                    })
                },
                NOW,
            )
            .await
    };
    let (first, second) = tokio::join!(
        compete("race-a", "race-role-a"),
        compete("race-b", "race-role-b")
    );
    // Different role IDs mean uniqueness alone would allow both writes.
    let (committed, rejected) = match (first?, second?) {
        (Ok(committed), Err(rejected)) | (Err(rejected), Ok(committed)) => (committed, rejected),
        result => anyhow::bail!("expected one commit and one planner rejection, got {result:?}"),
    };
    let winning = committed
        .bindings
        .iter()
        .find(|r| r.actor_id == "race-person")
        .context("winner missing")?;
    ensure!(
        rejected.code == "already_bound" && rejected.details == json!({"role_id": winning.role_id})
    );
    ensure!(actor_etag(&committed, "race-person")? == actor_etag(&before, "race-person")? + 1);
    ensure!(
        store.rbac_snapshot().await? == committed,
        "rejected planner changed policy"
    );
    Ok(())
}

async fn write(store: &dyn RbacStore, ops: Vec<RbacWriteOp>) -> Result<RbacSnapshot> {
    store
        .rbac_write(
            &|_| {
                Ok(RbacWritePlan {
                    ops: ops.clone(),
                    audit: vec![],
                })
            },
            NOW,
        )
        .await?
        .map_err(|rejection| anyhow!("unexpected rejection: {rejection:?}"))
}

async fn expect_conflict(store: &dyn RbacStore, op: RbacWriteOp) -> Result<()> {
    let result: WriteResult = store
        .rbac_write(
            &|_| {
                Ok(RbacWritePlan {
                    ops: vec![op.clone()],
                    audit: vec![],
                })
            },
            NOW,
        )
        .await;
    ensure!(
        matches!(result, Err(StorageError::Conflict { .. })),
        "expected storage conflict for {op:?}, got {result:?}"
    );
    Ok(())
}

fn viewer(snapshot: &RbacSnapshot) -> Result<&cc_lb_storage_api::RbacRoleRow> {
    snapshot
        .roles
        .iter()
        .find(|role| role.id == RBAC_BUILTIN_VIEWER_ID)
        .context("Viewer role missing")
}

fn actor_etag(snapshot: &RbacSnapshot, id: &str) -> Result<u64> {
    snapshot
        .actors
        .iter()
        .find(|row| row.id == id)
        .map(|row| row.etag)
        .with_context(|| format!("actor {id} missing"))
}

fn role(id: &str, key: &str, kind: RbacRoleKind, permissions: &[&str]) -> RbacWriteOp {
    RbacWriteOp::InsertRole {
        id: id.into(),
        key: key.into(),
        name: key.into(),
        kind,
        permissions: strings(permissions),
    }
}

fn custom(id: &str, key: &str, permissions: &[&str]) -> RbacWriteOp {
    role(id, key, RbacRoleKind::Custom, permissions)
}

fn actor(id: &str) -> RbacWriteOp {
    RbacWriteOp::InsertActor {
        id: id.into(),
        authority: AUTHORITY.into(),
        subject: id.into(),
        kind: RbacActorKind::Human,
        email: None,
        display_name: Some(id.into()),
    }
}

fn set_disabled(actor_id: &str, disabled: bool) -> RbacWriteOp {
    RbacWriteOp::UpdateActor {
        actor_id: actor_id.into(),
        disabled: Some(disabled),
    }
}

fn bind(id: &str, actor_id: &str, role_id: &str) -> RbacWriteOp {
    RbacWriteOp::InsertBinding {
        id: id.into(),
        actor_id: actor_id.into(),
        role_id: role_id.into(),
    }
}

fn unbind(id: &str) -> RbacWriteOp {
    RbacWriteOp::SoftDeleteBinding {
        binding_id: id.into(),
    }
}

fn delete_role_op(id: &str) -> RbacWriteOp {
    RbacWriteOp::SoftDeleteRole { role_id: id.into() }
}

fn stage(id: &str, permissions: &[&str]) -> RbacWriteOp {
    RbacWriteOp::SetPending {
        role_id: id.into(),
        proposal: Some(RbacPendingProposal {
            release: "test-release".into(),
            epoch: 2,
            permissions: strings(permissions),
        }),
    }
}

fn replace(id: &str, permissions: &[&str]) -> RbacWriteOp {
    RbacWriteOp::ReplaceRole {
        role_id: id.into(),
        name: None,
        permissions: Some(strings(permissions)),
    }
}

fn update_settings(
    mode: Option<RbacMode>,
    default: Option<Option<&str>>,
    epoch: Option<u64>,
    fingerprint: Option<&str>,
) -> RbacWriteOp {
    RbacWriteOp::UpdateSettings {
        mode,
        default_role_id: default.map(|role| role.map(str::to_owned)),
        catalog_epoch: epoch,
        admission_profile_fingerprint: fingerprint.map(str::to_owned),
    }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|&item| item.to_owned()).collect()
}
