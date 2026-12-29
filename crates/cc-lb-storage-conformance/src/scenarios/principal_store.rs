use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Result, ensure};
use cc_lb_plugin_wire::metadata::HookMetadata;
use cc_lb_storage_api::{
    AuditStore, PluginChainEntryInput, PluginRegistryStore, PluginSlotKind, PrincipalStore,
    StorageError, WasmBlob, WasmRegistryEntryInput, default_wire_version,
    principal::{
        Limit, LimitKind, PrincipalCreate, PrincipalKind, PrincipalRecord, PrincipalUpdate,
    },
    validate_identifier,
};
use serde_json::json;
use uuid::Uuid;

use crate::harness::{ConformanceBackend, ConformanceFixture};

const BASE_TS: u64 = 1_900_000_000;

pub async fn run_all<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: AuditStore + PrincipalStore + PluginRegistryStore,
{
    create_persists_defaults(Arc::clone(&backend)).await?;
    get_by_id_returns_created(Arc::clone(&backend)).await?;
    get_by_name_returns_created(Arc::clone(&backend)).await?;
    list_paginates_by_name(Arc::clone(&backend)).await?;
    count_tracks_live_and_deleted_principals(Arc::clone(&backend)).await?;
    update_with_current_revision_succeeds(Arc::clone(&backend)).await?;
    stale_revision_conflict(Arc::clone(&backend)).await?;
    set_enabled_toggles(Arc::clone(&backend)).await?;
    allowed_models_persist_raw(Arc::clone(&backend)).await?;
    principal_allowed_upstreams_roundtrip(Arc::clone(&backend)).await?;
    default_limits_roundtrip(Arc::clone(&backend)).await?;
    router_terminal_strategy_roundtrip(Arc::clone(&backend)).await?;
    subscription_preference_is_seeded_as_router_entry(Arc::clone(&backend)).await?;
    soft_delete_excludes_default_list(Arc::clone(&backend)).await?;
    recreate_same_name_after_soft_delete_creates_new_principal(Arc::clone(&backend)).await?;
    soft_delete_cascades_plugin_chains(Arc::clone(&backend)).await?;
    validate_identifier_rejects_invalid_name(Arc::clone(&backend)).await?;
    validate_limits_rejects_invalid_input(backend).await?;
    Ok(())
}

async fn create_persists_defaults<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: AuditStore + PrincipalStore,
{
    with_fixture(backend, |storage| async move {
        let record = PrincipalStore::create(&*storage, principal_create(1), BASE_TS).await?;
        ensure!(record.name == "principal-0001");
        ensure!(record.kind == PrincipalKind::Machine);
        ensure!(record.enabled);
        ensure!(record.revision == 0);
        ensure!(record.created_at_unix_secs == BASE_TS);
        Ok(())
    })
    .await
}

async fn get_by_id_returns_created<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: AuditStore + PrincipalStore,
{
    with_fixture(backend, |storage| async move {
        let record = PrincipalStore::create(&*storage, principal_create(2), BASE_TS).await?;
        let fetched = PrincipalStore::get_by_id(&*storage, record.id).await?;
        ensure!(fetched == Some(record));
        Ok(())
    })
    .await
}

async fn get_by_name_returns_created<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: AuditStore + PrincipalStore,
{
    with_fixture(backend, |storage| async move {
        let record = PrincipalStore::create(&*storage, principal_create(3), BASE_TS).await?;
        let fetched = PrincipalStore::get_by_name(&*storage, &record.name).await?;
        ensure!(fetched == Some(record));
        Ok(())
    })
    .await
}

async fn list_paginates_by_name<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: AuditStore + PrincipalStore,
{
    with_fixture(backend, |storage| async move {
        for index in [3, 1, 2] {
            PrincipalStore::create(&*storage, principal_create(index), BASE_TS + index as u64)
                .await?;
        }
        let page = PrincipalStore::list(&*storage, 1, 1, false).await?;
        ensure!(names(&page) == ["principal-0002"]);
        Ok(())
    })
    .await
}

async fn count_tracks_live_and_deleted_principals<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: AuditStore + PrincipalStore,
{
    with_fixture(backend, |storage| async move {
        ensure!(PrincipalStore::count(&*storage, false).await? == 0);
        ensure!(PrincipalStore::count(&*storage, true).await? == 0);

        let first = PrincipalStore::create(&*storage, principal_create(201), BASE_TS).await?;
        let second = PrincipalStore::create(&*storage, principal_create(202), BASE_TS + 1).await?;
        let _third = PrincipalStore::create(&*storage, principal_create(203), BASE_TS + 2).await?;

        ensure!(PrincipalStore::count(&*storage, false).await? == 3);
        ensure!(PrincipalStore::count(&*storage, true).await? == 3);

        PrincipalStore::soft_delete(&*storage, second.id, second.revision, BASE_TS + 3).await?;
        ensure!(PrincipalStore::count(&*storage, false).await? == 2);
        ensure!(PrincipalStore::count(&*storage, true).await? == 3);

        PrincipalStore::soft_delete(&*storage, first.id, first.revision, BASE_TS + 4).await?;
        ensure!(PrincipalStore::count(&*storage, false).await? == 1);
        ensure!(PrincipalStore::count(&*storage, true).await? == 3);
        Ok(())
    })
    .await
}

async fn update_with_current_revision_succeeds<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: AuditStore + PrincipalStore,
{
    with_fixture(backend, |storage| async move {
        let record = PrincipalStore::create(&*storage, principal_create(4), BASE_TS).await?;
        let updated = PrincipalStore::update(
            &*storage,
            record.id,
            record.revision,
            PrincipalUpdate {
                name: Some("renamed-principal".to_owned()),
                allowed_models: None,
                allowed_upstreams: None,
                default_limits: None,
                router_terminal_strategy: None,
                cache_keepalive: None,
                openai_oauth_compat: None,
            },
            BASE_TS + 1,
        )
        .await?
        .expect("record should exist");
        ensure!(updated.name == "renamed-principal");
        ensure!(updated.revision == 1);
        ensure!(updated.updated_at_unix_secs == BASE_TS + 1);
        ensure!(
            PrincipalStore::get_by_name(&*storage, "principal-0004")
                .await?
                .is_none()
        );
        ensure!(
            PrincipalStore::get_by_name(&*storage, "renamed-principal")
                .await?
                .is_some()
        );
        Ok(())
    })
    .await
}

pub async fn stale_revision_conflict<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: AuditStore + PrincipalStore,
{
    with_fixture(backend, |storage| async move {
        let record = PrincipalStore::create(&*storage, principal_create(5), BASE_TS).await?;
        let error = PrincipalStore::set_enabled(
            &*storage,
            record.id,
            record.revision + 1,
            false,
            BASE_TS + 1,
        )
        .await
        .expect_err("stale revision must conflict");
        ensure!(matches!(error, StorageError::Conflict { .. }));
        Ok(())
    })
    .await
}

async fn set_enabled_toggles<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: AuditStore + PrincipalStore,
{
    with_fixture(backend, |storage| async move {
        let record = PrincipalStore::create(&*storage, principal_create(6), BASE_TS).await?;
        let disabled = PrincipalStore::set_enabled(&*storage, record.id, 0, false, BASE_TS + 1)
            .await?
            .expect("record should exist");
        ensure!(!disabled.enabled);
        ensure!(disabled.revision == 1);
        Ok(())
    })
    .await
}

async fn allowed_models_persist_raw<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: AuditStore + PrincipalStore,
{
    with_fixture(backend, |storage| async move {
        let mut input = principal_create(7);
        input.allowed_models = vec!["claude-*".to_owned(), "custom/model".to_owned()];
        let record = PrincipalStore::create(&*storage, input, BASE_TS).await?;
        let fetched = PrincipalStore::get_by_id(&*storage, record.id)
            .await?
            .unwrap();
        ensure!(fetched.allowed_models == ["claude-*", "custom/model"]);
        Ok(())
    })
    .await
}

pub async fn principal_allowed_upstreams_roundtrip<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: AuditStore + PrincipalStore,
{
    with_fixture(backend, |storage| async move {
        let upstream_a = Uuid::from_u128(0x0000000000000000000000000000000a);
        let upstream_b = Uuid::from_u128(0x0000000000000000000000000000000b);
        let upstream_c = Uuid::from_u128(0x0000000000000000000000000000000c);

        let mut input = principal_create(14);
        input.allowed_upstreams = vec![upstream_a, upstream_b];
        let record = PrincipalStore::create(&*storage, input, BASE_TS).await?;
        ensure!(record.allowed_upstreams == [upstream_a, upstream_b]);

        let fetched = PrincipalStore::get_by_id(&*storage, record.id)
            .await?
            .expect("record should exist");
        ensure!(fetched.allowed_upstreams == [upstream_a, upstream_b]);

        let updated = PrincipalStore::update(
            &*storage,
            record.id,
            record.revision,
            PrincipalUpdate {
                allowed_upstreams: Some(vec![upstream_c]),
                ..PrincipalUpdate::default()
            },
            BASE_TS + 1,
        )
        .await?
        .expect("record should exist");
        ensure!(updated.allowed_upstreams == [upstream_c]);

        let fetched = PrincipalStore::get_by_id(&*storage, record.id)
            .await?
            .expect("record should exist");
        ensure!(fetched.allowed_upstreams == [upstream_c]);
        Ok(())
    })
    .await
}

async fn default_limits_roundtrip<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: AuditStore + PrincipalStore,
{
    with_fixture(backend, |storage| async move {
        let record = PrincipalStore::create(&*storage, principal_create(8), BASE_TS).await?;
        let fetched = PrincipalStore::get_by_id(&*storage, record.id)
            .await?
            .unwrap();
        ensure!(fetched.default_limits == limits());
        Ok(())
    })
    .await
}

pub async fn router_terminal_strategy_roundtrip<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: AuditStore + PrincipalStore,
{
    with_fixture(backend, |storage| async move {
        let record = PrincipalStore::create(&*storage, principal_create(15), BASE_TS).await?;
        ensure!(
            serde_json::to_value(&record.router_terminal_strategy)? == json!("first-pick"),
            "default terminal strategy is first-pick"
        );

        let random_strategy = serde_json::from_value(json!("random"))?;
        let updated = PrincipalStore::update(
            &*storage,
            record.id,
            record.revision,
            PrincipalUpdate {
                router_terminal_strategy: Some(random_strategy),
                ..PrincipalUpdate::default()
            },
            BASE_TS + 1,
        )
        .await?
        .expect("record should exist");
        ensure!(
            serde_json::to_value(&updated.router_terminal_strategy)? == json!("random"),
            "updated terminal strategy is random"
        );

        let fetched = PrincipalStore::get_by_id(&*storage, record.id)
            .await?
            .expect("record should exist");
        ensure!(
            serde_json::to_value(&fetched.router_terminal_strategy)? == json!("random"),
            "terminal strategy persists"
        );
        Ok(())
    })
    .await
}

pub async fn subscription_preference_is_seeded_as_router_entry<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: AuditStore + PrincipalStore + PluginRegistryStore,
{
    with_fixture(backend, |storage| async move {
        let record = PrincipalStore::create(&*storage, principal_create(16), BASE_TS).await?;
        let entries = PluginRegistryStore::list_chain_for_principal(
            &*storage,
            record.id,
            PluginSlotKind::Router,
        )
        .await?;
        ensure!(
            entries.len() == 1,
            "new principals must receive exactly one subscription-preference router entry"
        );
        ensure!(
            entries[0].wasm_registry_id == cc_lb_storage_api::BUILTIN_SUBSCRIPTION_PREFERENCE_ID,
            "the seeded router entry must be subscription-preference"
        );
        ensure!(
            entries[0].order == 0,
            "the seeded router entry uses the reserved zero order"
        );
        Ok(())
    })
    .await
}

async fn soft_delete_excludes_default_list<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: AuditStore + PrincipalStore,
{
    with_fixture(backend, |storage| async move {
        let record = PrincipalStore::create(&*storage, principal_create(9), BASE_TS).await?;
        let deleted = PrincipalStore::soft_delete(&*storage, record.id, 0, BASE_TS + 2)
            .await?
            .unwrap();
        ensure!(deleted.deleted_at_unix_secs == Some(BASE_TS + 2));
        ensure!(
            PrincipalStore::list(&*storage, 0, 10, false)
                .await?
                .is_empty()
        );
        ensure!(PrincipalStore::list(&*storage, 0, 10, true).await?.len() == 1);
        Ok(())
    })
    .await
}

async fn recreate_same_name_after_soft_delete_creates_new_principal<B>(
    backend: Arc<B>,
) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: AuditStore + PrincipalStore,
{
    with_fixture(backend, |storage| async move {
        const NAME: &str = "principal-name-reuse";
        let input = || {
            let mut input = principal_create(18);
            input.name = NAME.to_owned();
            input
        };

        let first = PrincipalStore::create(&*storage, input(), BASE_TS).await?;
        PrincipalStore::soft_delete(&*storage, first.id, first.revision, BASE_TS + 1)
            .await?
            .expect("first principal should soft delete");

        ensure!(
            PrincipalStore::get_by_name(&*storage, NAME)
                .await?
                .is_none(),
            "soft-deleted principal must be hidden from get_by_name"
        );

        let second = PrincipalStore::create(&*storage, input(), BASE_TS + 2).await?;
        ensure!(
            second.id != first.id,
            "recreating a soft-deleted principal name must allocate a new id"
        );
        ensure!(
            second.deleted_at_unix_secs.is_none(),
            "recreated principal must be live"
        );
        ensure!(
            PrincipalStore::get_by_name(&*storage, NAME)
                .await?
                .is_some_and(|record| record.id == second.id),
            "get_by_name must return the recreated live principal"
        );
        ensure!(
            PrincipalStore::get_by_id(&*storage, first.id)
                .await?
                .is_some_and(|record| record.deleted_at_unix_secs.is_some()),
            "first soft-deleted principal must remain addressable by id"
        );

        let error = PrincipalStore::create(&*storage, input(), BASE_TS + 3)
            .await
            .expect_err("creating a duplicate of a live principal name must fail");
        ensure!(
            matches!(error, StorageError::Conflict { .. }),
            "expected live duplicate name conflict, got {error:?}"
        );

        PrincipalStore::soft_delete(&*storage, second.id, second.revision, BASE_TS + 4)
            .await?
            .expect("second principal should soft delete");
        let third = PrincipalStore::create(&*storage, input(), BASE_TS + 5).await?;
        ensure!(
            third.id != first.id && third.id != second.id,
            "each recreation must allocate a new principal id"
        );
        ensure!(
            third.deleted_at_unix_secs.is_none(),
            "third principal must be live"
        );
        ensure!(
            PrincipalStore::get_by_id(&*storage, second.id)
                .await?
                .is_some_and(|record| record.deleted_at_unix_secs.is_some()),
            "second soft-deleted principal must remain addressable by id"
        );
        ensure!(
            PrincipalStore::get_by_id(&*storage, first.id)
                .await?
                .is_some_and(|record| record.deleted_at_unix_secs.is_some()),
            "first tombstone must remain after a second recreation"
        );
        ensure!(
            PrincipalStore::get_by_name(&*storage, NAME)
                .await?
                .is_some_and(|record| record.id == third.id),
            "get_by_name must return the third live principal"
        );
        ensure!(
            PrincipalStore::list(&*storage, 0, 10, false)
                .await?
                .iter()
                .filter(|record| record.name == NAME)
                .count()
                == 1,
            "only the third principal may be live"
        );
        ensure!(
            PrincipalStore::list(&*storage, 0, 10, true)
                .await?
                .iter()
                .filter(|record| record.name == NAME)
                .count()
                == 3,
            "two tombstones and one live principal must coexist"
        );
        Ok(())
    })
    .await
}

async fn soft_delete_cascades_plugin_chains<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: AuditStore + PrincipalStore + PluginRegistryStore,
{
    with_fixture(backend, |storage| async move {
        let (principal, plugin_id) = principal_with_plugin(storage.as_ref(), 16).await?;
        insert_all_slots(storage.as_ref(), principal.id, plugin_id).await?;

        PrincipalStore::soft_delete(
            storage.as_ref(),
            principal.id,
            principal.revision,
            BASE_TS + 20,
        )
        .await?
        .expect("record should soft delete");

        ensure_all_slots_empty(storage.as_ref(), principal.id).await?;
        Ok(())
    })
    .await
}

async fn validate_identifier_rejects_invalid_name<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: AuditStore + PrincipalStore,
{
    with_fixture(backend, |storage| async move {
        let mut input = principal_create(12);
        input.name = "system.invalid".to_owned();
        let error = PrincipalStore::create(&*storage, input, BASE_TS)
            .await
            .expect_err("reserved principal name must be rejected");
        ensure!(matches!(error, StorageError::InvalidInput { .. }));
        ensure!(validate_identifier("principal.name", "valid-principal").is_ok());
        Ok(())
    })
    .await
}

async fn with_fixture<B, F, Fut>(backend: Arc<B>, run: F) -> Result<()>
where
    B: ConformanceBackend,
    F: FnOnce(Arc<B::Storage>) -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    let mut fixture = ConformanceFixture::new(backend).await?;
    let result = run(fixture.storage()).await;
    let teardown = fixture.teardown().await;
    result?;
    teardown
}

pub(crate) fn principal_create(index: usize) -> PrincipalCreate {
    PrincipalCreate {
        name: format!("principal-{index:04}"),
        kind: PrincipalKind::Machine,
        allowed_models: vec!["claude-sonnet-*".to_owned()],
        allowed_upstreams: vec![],
        default_limits: limits(),
        cache_keepalive: None,
        openai_oauth_compat: None,
    }
}

fn limits() -> Vec<Limit> {
    vec![Limit {
        kind: LimitKind::Requests,
        window_secs: 60,
        cap_micros: 100,
    }]
}

fn names(records: &[PrincipalRecord]) -> Vec<&str> {
    records.iter().map(|record| record.name.as_str()).collect()
}

async fn principal_with_plugin<S>(storage: &S, seed: u8) -> Result<(PrincipalRecord, Uuid)>
where
    S: PrincipalStore + PluginRegistryStore,
{
    let principal =
        PrincipalStore::create(storage, principal_create(seed as usize), BASE_TS).await?;
    let (plugin, _) = storage
        .persist_wasm_upload(
            WasmBlob {
                sha256: [seed; 32],
                bytes: vec![seed],
                size_bytes: 1,
            },
            WasmRegistryEntryInput {
                name: format!("principal-cascade-plugin-{seed}"),
                version: None,
                original_filename: format!("principal-cascade-plugin-{seed}.wasm"),
                label: None,
                uploaded_at_unix_secs: BASE_TS,
                uploaded_by_admin_id: principal.id,
                description: format!("principal cascade plugin {seed}"),
                usage: "test fixture".to_owned(),
                hook_metadata: filter_hook_metadata(),
                supported_slots: vec![PluginSlotKind::Router, PluginSlotKind::Shape],
            },
        )
        .await?;
    Ok((principal, plugin.id))
}

async fn insert_all_slots<S>(storage: &S, principal_id: Uuid, plugin_id: Uuid) -> Result<()>
where
    S: PluginRegistryStore,
{
    for (slot, order) in [(PluginSlotKind::Router, 100), (PluginSlotKind::Shape, 300)] {
        storage
            .insert_chain_entry(PluginChainEntryInput {
                principal_id,
                slot,
                order,
                wasm_registry_id: plugin_id,
                config: json!({}),
            })
            .await?;
    }
    Ok(())
}

fn filter_hook_metadata() -> BTreeMap<String, HookMetadata> {
    BTreeMap::from([(
        "filter".to_owned(),
        HookMetadata {
            wire_version: default_wire_version(),
            description: "filter hook".to_owned(),
            usage: "called by router".to_owned(),
            mode: cc_lb_plugin_wire::metadata::HookMode::Active,
        },
    )])
}

async fn ensure_all_slots_empty<S>(storage: &S, principal_id: Uuid) -> Result<()>
where
    S: PluginRegistryStore,
{
    for slot in [PluginSlotKind::Router, PluginSlotKind::Shape] {
        ensure!(
            storage
                .list_chain_for_principal(principal_id, slot)
                .await?
                .is_empty(),
            "principal-owned {slot:?} chain entries cascade"
        );
    }
    Ok(())
}

async fn validate_limits_rejects_invalid_input<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
{
    with_fixture(backend, |storage| async move {
        let mut bad_zero = principal_create(90);
        bad_zero.default_limits = vec![cc_lb_storage_api::Limit {
            kind: cc_lb_storage_api::LimitKind::Requests,
            window_secs: 0,
            cap_micros: 10,
        }];
        let err = match PrincipalStore::create(&*storage, bad_zero, 1_800_000_000).await {
            Ok(_) => return Err(anyhow::anyhow!("zero window_secs must be rejected")),
            Err(err) => err,
        };
        ensure!(
            matches!(
                err,
                cc_lb_storage_api::StorageError::InvalidInput { ref field, .. }
                if field == "default_limits[0].window_secs"
            ),
            "expected InvalidInput for default_limits[0].window_secs, got {err:?}"
        );

        let mut bad_over_max = principal_create(91);
        bad_over_max.default_limits = vec![cc_lb_storage_api::Limit {
            kind: cc_lb_storage_api::LimitKind::Requests,
            window_secs: cc_lb_storage_api::MAX_LIMIT_WINDOW_SECS + 1,
            cap_micros: 10,
        }];
        let err = match PrincipalStore::create(&*storage, bad_over_max, 1_800_000_000).await {
            Ok(_) => return Err(anyhow::anyhow!("over-max window_secs must be rejected")),
            Err(err) => err,
        };
        ensure!(
            matches!(
                err,
                cc_lb_storage_api::StorageError::InvalidInput { ref field, .. }
                if field == "default_limits[0].window_secs"
            ),
            "expected InvalidInput for default_limits[0].window_secs, got {err:?}"
        );

        let mut bad_cap = principal_create(92);
        bad_cap.default_limits = vec![cc_lb_storage_api::Limit {
            kind: cc_lb_storage_api::LimitKind::CostUsd,
            window_secs: 60,
            cap_micros: -1,
        }];
        let err = match PrincipalStore::create(&*storage, bad_cap, 1_800_000_000).await {
            Ok(_) => return Err(anyhow::anyhow!("negative cap_micros must be rejected")),
            Err(err) => err,
        };
        ensure!(
            matches!(
                err,
                cc_lb_storage_api::StorageError::InvalidInput { ref field, .. }
                if field == "default_limits[0].cap_micros"
            ),
            "expected InvalidInput for default_limits[0].cap_micros, got {err:?}"
        );

        let mut valid_max = principal_create(93);
        valid_max.default_limits = vec![cc_lb_storage_api::Limit {
            kind: cc_lb_storage_api::LimitKind::Requests,
            window_secs: cc_lb_storage_api::MAX_LIMIT_WINDOW_SECS,
            cap_micros: 10,
        }];
        let created = PrincipalStore::create(&*storage, valid_max, 1_800_000_000).await?;

        let err = match PrincipalStore::update(
            &*storage,
            created.id,
            created.revision,
            cc_lb_storage_api::PrincipalUpdate {
                default_limits: Some(vec![cc_lb_storage_api::Limit {
                    kind: cc_lb_storage_api::LimitKind::Requests,
                    window_secs: cc_lb_storage_api::MAX_LIMIT_WINDOW_SECS + 1,
                    cap_micros: 10,
                }]),
                ..cc_lb_storage_api::PrincipalUpdate::default()
            },
            1_800_000_001,
        )
        .await
        {
            Ok(_) => {
                return Err(anyhow::anyhow!(
                    "update with invalid limits must be rejected"
                ));
            }
            Err(err) => err,
        };
        ensure!(
            matches!(
                err,
                cc_lb_storage_api::StorageError::InvalidInput { ref field, .. }
                if field == "default_limits[0].window_secs"
            ),
            "expected InvalidInput for default_limits[0].window_secs on update, got {err:?}"
        );
        Ok(())
    })
    .await
}
