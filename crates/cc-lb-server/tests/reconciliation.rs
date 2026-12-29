use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::dynamic_view_rebind::{assert_catalog_urls, catalog_configs, create_catalog_upstreams};
use async_trait::async_trait;
use cc_lb_aead::AeadService;
use cc_lb_control::DynamicViewHolder;
use cc_lb_runtime_wasmtime::WasmtimeRuntime;
use cc_lb_server::dynamic_view_builder::{Stores, build_dynamic_view};
use cc_lb_server::reconcile::Reconciler;
use cc_lb_storage_api::{
    AnthropicCompatibilityKvStore, CompatibilityKvRecord, MetaStore,
    MetadataTierMappingOverrideRecord, OrganizationMetadataRecord, OrganizationMetadataStore,
    PlanTierRatioRecord, PlanTierStore, PluginChainEntry, PluginChainEntryInput,
    PluginRegistryStore, PluginSlotKind, PrincipalCreate, PrincipalKind, PrincipalRecord,
    PrincipalStore, PrincipalUpdate, PromptCacheObservationStore, StorageResult,
    SubscriptionQuotaSample, UpstreamCreate, UpstreamPlanTierRecord,
    UpstreamRateLimitObservationRecord, UpstreamRateLimitStateStore, UpstreamRecord, UpstreamStore,
    UpstreamSubscriptionMetadataRecord, UpstreamSubscriptionMetadataStore,
    UpstreamSubscriptionPlanInputs, UpstreamSubscriptionQuotaStore, UpstreamUpdate, WasmBlob,
    WasmRegistryEntry, WasmRegistryEntryInput,
};

use cc_lb_storage_api::upstream::{UpstreamKind, UpstreamStatusUpdate};
use cc_lb_storage_sqlite::SqliteStorage as Storage;
use metrics_exporter_prometheus::PrometheusHandle;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn install_prometheus() -> PrometheusHandle {
    crate::common::install_prometheus().clone()
}

fn labeled_counter_value(handle: &PrometheusHandle, name: &str, label: &str, value: &str) -> f64 {
    let metric_prefix = format!("{name}{{");
    let label_fragment = format!(r#"{label}="{value}""#);
    handle
        .render()
        .lines()
        .find(|line| line.starts_with(&metric_prefix) && line.contains(&label_fragment))
        .and_then(|line| line.split_whitespace().last())
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or(0.0)
}

async fn storage_fixture() -> (tempfile::TempDir, Arc<Storage>) {
    let dir = tempfile::tempdir().expect("tempdir");
    let database_url = format!("sqlite://{}", dir.path().join("test.sqlite").display());
    let storage = Arc::new(
        cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(cc_lb_clock::SystemClock))
            .await
            .expect("storage"),
    );
    storage.initialize().await.unwrap();
    (dir, storage)
}

#[tokio::test]
async fn model_support_crosses_replicas_but_not_credential_replacement() {
    use cc_lb_control::model_support::{ModelSupport, Support, persist, restore};
    let (_dir, db) = storage_fixture().await;
    let mut record = UpstreamRecord {
        id: Uuid::new_v4(),
        enabled: true,
        kind: UpstreamKind::GeminiApiKey,
        revision: 1,
        ..Default::default()
    };
    let scheduler = ModelSupport::default();
    let proxy = ModelSupport::default();
    let path = "/v1beta/models/example:generateContent";
    let assess = |record: &UpstreamRecord| proxy.assess(record, "example", path, None, 100);
    for (time, method, expected) in [
        (80, "embedContent", Support::Unsupported),
        (90, "generateContent", Support::Supported),
    ] {
        scheduler.observe_catalog(&record, &serde_json::json!({"models":[{"name":"models/example","supportedGenerationMethods":[method]}]}), time);
        persist(db.as_ref(), &record, &scheduler).await.unwrap();
        restore(db.as_ref(), std::slice::from_ref(&record), &proxy).await;
        assert_eq!(assess(&record), Some(expected));
    }
    record.owner_epoch += 1;
    restore(db.as_ref(), std::slice::from_ref(&record), &proxy).await;
    assert_eq!(assess(&record), None);
}

fn stores(storage: Arc<Storage>) -> Arc<Stores> {
    Arc::new(Stores {
        upstreams: storage.clone(),
        vertex_state: Arc::new(cc_lb_server::dynamic_view_builder::VertexState::new(
            storage.clone(),
        )),
        principals: storage.clone(),
        plugin_registry: storage.clone(),
        upstream_rate_limits: storage.clone(),
        upstream_subscription_quotas: storage.clone(),
        upstream_subscription_metadata: storage.clone(),
        organization_metadata: storage.clone(),
        plan_tiers: storage.clone(),
        prompt_cache_observations: storage.clone(),
        meta: storage.clone(),
        anthropic_compatibility_kv: storage,
        audit: None,
        federation: None,
    })
}

async fn create_principal(storage: &Storage, name: &str) -> PrincipalRecord {
    PrincipalStore::create(
        storage,
        PrincipalCreate {
            name: name.to_owned(),
            kind: PrincipalKind::Machine,
            allowed_models: Vec::new(),
            allowed_upstreams: Vec::new(),
            default_limits: Vec::new(),
            cache_keepalive: None,
            openai_oauth_compat: None,
        },
        1,
    )
    .await
    .expect("principal created")
}

async fn create_upstream(storage: &Storage, name: &str) -> UpstreamRecord {
    let created = UpstreamStore::create(
        storage,
        UpstreamCreate {
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            id: Uuid::new_v4(),
            name: name.to_owned(),
            kind: UpstreamKind::AnthropicApiKey,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            api_key_access: None,
        },
    )
    .await
    .expect("upstream created");
    let ciphertext = AeadService::from_master_key([25; 32])
        .encrypt(b"sk-ant-fixture-secret", created.id.as_bytes())
        .expect("api-key ciphertext");
    UpstreamStore::update(
        storage,
        created.id,
        created.revision,
        UpstreamUpdate {
            api_key_ciphertext: Some(ciphertext),
            ..UpstreamUpdate::default()
        },
    )
    .await
    .expect("upstream api-key secret")
}

async fn seed_registry(storage: &Storage, seed: u8, name: &str) -> WasmRegistryEntry {
    let (entry, _) = storage
        .persist_wasm_upload(
            WasmBlob {
                sha256: [seed; 32],
                bytes: vec![seed; seed as usize],
                size_bytes: seed as u64,
            },
            WasmRegistryEntryInput {
                name: name.to_owned(),
                version: None,
                original_filename: format!("{name}.wasm"),
                label: None,
                uploaded_at_unix_secs: 1_800_000_000,
                uploaded_by_admin_id: Uuid::new_v4(),
                description: format!("{name} description"),
                usage: "test fixture".to_owned(),
                hook_metadata: Default::default(),
                supported_slots: vec![cc_lb_storage_api::PluginSlotKind::Router],
            },
        )
        .await
        .expect("registry entry created");
    entry
}

async fn initial_holder(
    stores: &Stores,
    runtime: &Arc<WasmtimeRuntime>,
    data_dir: &std::path::Path,
) -> Arc<DynamicViewHolder> {
    let (gemini_config, antigravity_config) = catalog_configs();
    let view = build_dynamic_view(
        stores,
        Some(&gemini_config),
        Some(&antigravity_config),
        Arc::new(AeadService::from_master_key([25; 32])),
        None,
        0,
        runtime,
        data_dir,
        Arc::new(cc_lb_server::SubscriptionQuotaCache::new()),
        30,
        Arc::new(cc_lb_control::NoopPromptCacheObservationSink),
        1800,
        Arc::new(cc_lb_clock::SystemClock),
    )
    .await
    .expect("initial dynamic view");
    Arc::new(DynamicViewHolder::new(view))
}

fn reconciler(
    stores: Arc<Stores>,
    holder: Arc<DynamicViewHolder>,
    runtime: Arc<WasmtimeRuntime>,
    cancel: CancellationToken,
    data_dir: &std::path::Path,
) -> Arc<Reconciler> {
    let (gemini_config, antigravity_config) = catalog_configs();
    Arc::new(Reconciler::new(
        stores,
        holder,
        runtime,
        Arc::new(AeadService::from_master_key([25; 32])),
        None,
        cancel,
        data_dir.to_path_buf(),
        Arc::new(cc_lb_server::SubscriptionQuotaCache::new()),
        30,
        Arc::new(cc_lb_control::NoopPromptCacheObservationSink),
        1800,
        Arc::new(cc_lb_clock::SystemClock),
        Some(gemini_config),
        Some(antigravity_config),
    ))
}

async fn advance_until(mut done: impl FnMut() -> bool) {
    tokio::task::yield_now().await;
    for _ in 0..200 {
        if done() {
            return;
        }
        tokio::time::advance(Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn unchanged_tick_emits_unchanged_metric_and_does_not_rebuild() {
    let metrics = install_prometheus();
    let (dir, storage) = storage_fixture().await;
    create_principal(&storage, "principal-a").await;
    create_upstream(&storage, "upstream-a").await;
    let stores = stores(storage);
    let runtime = Arc::new(WasmtimeRuntime::with_defaults().expect("engine build"));
    let holder = initial_holder(&stores, &runtime, dir.path()).await;
    let generation = holder.load().generation;
    let before = labeled_counter_value(&metrics, "cclb_reconcile_total", "outcome", "unchanged");
    let cancel = CancellationToken::new();
    let reconciler = reconciler(stores, holder.clone(), runtime, cancel, dir.path());
    reconciler.reconcile_once().await.expect("reconcile tick");

    assert_eq!(holder.load().generation, generation);
    let after = labeled_counter_value(&metrics, "cclb_reconcile_total", "outcome", "unchanged");
    assert!(after > before);
}

#[tokio::test]
async fn notify_dropped_then_reconcile_catches_up_within_one_tick() {
    let metrics = install_prometheus();
    let (dir, storage) = storage_fixture().await;
    create_principal(&storage, "principal-a").await;
    create_upstream(&storage, "upstream-a").await;
    let stores = stores(storage.clone());
    let runtime = Arc::new(WasmtimeRuntime::with_defaults().expect("engine build"));
    let holder = initial_holder(&stores, &runtime, dir.path()).await;
    let generation = holder.load().generation;
    let before = labeled_counter_value(&metrics, "cclb_reconcile_total", "outcome", "changed");
    create_upstream(&storage, "upstream-b").await;
    let cancel = CancellationToken::new();
    let reconciler = reconciler(stores, holder.clone(), runtime, cancel, dir.path());
    reconciler.reconcile_once().await.expect("reconcile tick");

    assert!(holder.load().generation > generation);
    let after = labeled_counter_value(&metrics, "cclb_reconcile_total", "outcome", "changed");
    assert!(after > before);
}

#[tokio::test]
async fn reconcile_changed_revision_preserves_configured_catalog_metadata_endpoints() {
    let (dir, storage) = storage_fixture().await;
    let upstreams =
        create_catalog_upstreams(&storage, &AeadService::from_master_key([25; 32])).await;
    let stores = stores(storage.clone());
    let runtime = Arc::new(WasmtimeRuntime::with_defaults().expect("engine build"));
    let holder = initial_holder(&stores, &runtime, dir.path()).await;
    let initial = holder.load();
    assert_catalog_urls(&initial, &upstreams).await;
    let reconciler = reconciler(
        stores,
        holder.clone(),
        runtime,
        CancellationToken::new(),
        dir.path(),
    );

    create_principal(&storage, "catalog-reconcile-revision").await;
    tokio::time::timeout(Duration::from_secs(2), reconciler.reconcile_once())
        .await
        .expect("reconcile completes within deadline")
        .expect("reconcile changed revision");
    let rebuilt = holder.load();
    assert_eq!(rebuilt.generation, initial.generation + 1);
    assert_ne!(
        rebuilt.upstream_status_snapshot.revision_hash,
        initial.upstream_status_snapshot.revision_hash,
    );
    assert_catalog_urls(&rebuilt, &upstreams).await;

    tokio::time::timeout(Duration::from_secs(2), reconciler.reconcile_once())
        .await
        .expect("unchanged reconcile completes within deadline")
        .expect("unchanged reconcile");
    assert_eq!(holder.generation(), rebuilt.generation);
}

#[tokio::test]
async fn reconciler_rebuilds_after_registry_entry_insert() {
    let (dir, storage) = storage_fixture().await;
    create_principal(&storage, "principal-registry-insert").await;
    create_upstream(&storage, "upstream-registry-insert").await;
    let stores = stores(storage.clone());
    let runtime = Arc::new(WasmtimeRuntime::with_defaults().expect("engine build"));
    let holder = initial_holder(&stores, &runtime, dir.path()).await;
    let generation = holder.load().generation;

    seed_registry(&storage, 31, "plugin-registry-insert").await;
    let cancel = CancellationToken::new();
    let reconciler = reconciler(stores, holder.clone(), runtime, cancel, dir.path());
    reconciler.reconcile_once().await.expect("reconcile tick");

    assert!(holder.load().generation > generation);
}

#[tokio::test]
async fn reconciler_rebuilds_after_registry_entry_delete() {
    let (dir, storage) = storage_fixture().await;
    create_principal(&storage, "principal-registry-delete").await;
    create_upstream(&storage, "upstream-registry-delete").await;
    let entry = seed_registry(&storage, 32, "plugin-registry-delete").await;
    let stores = stores(storage.clone());
    let runtime = Arc::new(WasmtimeRuntime::with_defaults().expect("engine build"));
    let holder = initial_holder(&stores, &runtime, dir.path()).await;
    let generation = holder.load().generation;

    storage
        .delete_registry_entry(entry.id, entry.revision)
        .await
        .expect("registry delete")
        .expect("registry entry deleted");
    let cancel = CancellationToken::new();
    let reconciler = reconciler(stores, holder.clone(), runtime, cancel, dir.path());
    reconciler.reconcile_once().await.expect("reconcile tick");

    assert!(holder.load().generation > generation);
}

#[tokio::test]
async fn reconciler_rebuilds_after_registry_entry_update() {
    let (dir, storage) = storage_fixture().await;
    create_principal(&storage, "principal-registry-update").await;
    create_upstream(&storage, "upstream-registry-update").await;
    let entry = seed_registry(&storage, 33, "plugin-registry-update").await;
    let stores = stores(storage.clone());
    let runtime = Arc::new(WasmtimeRuntime::with_defaults().expect("engine build"));
    let holder = initial_holder(&stores, &runtime, dir.path()).await;
    let generation = holder.load().generation;

    storage
        .update_registry_label(entry.id, entry.revision, Some("Updated".to_owned()))
        .await
        .expect("registry label update");
    let cancel = CancellationToken::new();
    let reconciler = reconciler(stores, holder.clone(), runtime, cancel, dir.path());
    reconciler.reconcile_once().await.expect("reconcile tick");

    assert!(holder.load().generation > generation);
}

#[tokio::test]
async fn warmup_only_reconciler_ignores_principal_plugin_chain_changes() {
    let (dir, storage) = storage_fixture().await;
    let principal = create_principal(&storage, "principal-warmup-only").await;
    create_upstream(&storage, "upstream-warmup-only").await;
    let registry_entry = seed_registry(&storage, 34, "plugin-warmup-only").await;
    let stores = stores(storage.clone());
    let runtime = Arc::new(WasmtimeRuntime::with_defaults().expect("engine build"));
    let (gemini_config, antigravity_config) = catalog_configs();
    let initial_view = cc_lb_server::dynamic_view_builder::build_dynamic_view_with_scope(
        &stores,
        Some(&gemini_config),
        Some(&antigravity_config),
        Arc::new(AeadService::from_master_key([25; 32])),
        None,
        0,
        &runtime,
        dir.path(),
        Arc::new(cc_lb_server::SubscriptionQuotaCache::new()),
        30,
        Arc::new(cc_lb_control::NoopPromptCacheObservationSink),
        1800,
        Arc::new(cc_lb_clock::SystemClock),
        Arc::default(),
        cc_lb_server::dynamic_view_builder::DynamicViewPluginScope::WarmupOnly,
    )
    .await
    .expect("initial warmup-only view");
    let holder = Arc::new(DynamicViewHolder::new(initial_view));
    let generation = holder.load().generation;

    storage
        .insert_chain_entry(cc_lb_storage_api::PluginChainEntryInput {
            principal_id: principal.id,
            slot: cc_lb_storage_api::PluginSlotKind::Router,
            order: 1000,
            wasm_registry_id: registry_entry.id,
            config: serde_json::json!({}),
        })
        .await
        .expect("insert router chain entry");

    let cancel = CancellationToken::new();
    let reconciler = Arc::new(
        Reconciler::new(
            stores,
            holder.clone(),
            runtime,
            Arc::new(AeadService::from_master_key([25; 32])),
            None,
            cancel,
            dir.path().to_path_buf(),
            Arc::new(cc_lb_server::SubscriptionQuotaCache::new()),
            30,
            Arc::new(cc_lb_control::NoopPromptCacheObservationSink),
            1800,
            Arc::new(cc_lb_clock::SystemClock),
            Some(gemini_config),
            Some(antigravity_config),
        )
        .with_plugin_scope(cc_lb_server::dynamic_view_builder::DynamicViewPluginScope::WarmupOnly),
    );
    reconciler.reconcile_once().await.expect("reconcile tick");

    assert_eq!(
        holder.load().generation,
        generation,
        "WarmupOnly reconciler must not rebuild when only principal plugin chains change"
    );
}

#[tokio::test]
async fn revision_hash_changes_when_oauth_becomes_reconnect_required() {
    let (dir, storage) = storage_fixture().await;
    create_principal(&storage, "principal-reconnect").await;
    let oauth = UpstreamStore::create(
        storage.as_ref(),
        UpstreamCreate {
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            id: Uuid::new_v4(),
            name: "oauth-reconnect".to_owned(),
            kind: UpstreamKind::AnthropicOauth,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            api_key_access: None,
        },
    )
    .await
    .expect("oauth upstream created");
    let stores = stores(storage.clone());
    let runtime = Arc::new(WasmtimeRuntime::with_defaults().expect("engine build"));
    let holder = initial_holder(&stores, &runtime, dir.path()).await;
    let reconciler = reconciler(
        stores,
        holder.clone(),
        runtime,
        CancellationToken::new(),
        dir.path(),
    );
    let initial_hash = holder.load().upstream_status_snapshot.revision_hash;
    let initial_generation = holder.load().generation;

    UpstreamStore::set_status(
        storage.as_ref(),
        oauth.id,
        UpstreamStatusUpdate {
            last_apply_error: Some(Some("network".to_owned())),
            ..UpstreamStatusUpdate::default()
        },
    )
    .await
    .expect("non-reconnect status");
    reconciler.reconcile_once().await.expect("reconcile tick");
    assert_eq!(holder.load().generation, initial_generation);
    assert_eq!(
        holder.load().upstream_status_snapshot.revision_hash,
        initial_hash
    );

    UpstreamStore::set_status(
        storage.as_ref(),
        oauth.id,
        UpstreamStatusUpdate {
            last_apply_error: Some(Some("status_400".to_owned())),
            ..UpstreamStatusUpdate::default()
        },
    )
    .await
    .expect("reconnect status");
    reconciler.reconcile_once().await.expect("reconcile tick");
    let reconnect_generation = holder.load().generation;
    let reconnect_hash = holder.load().upstream_status_snapshot.revision_hash;
    assert!(reconnect_generation > initial_generation);
    assert_ne!(reconnect_hash, initial_hash);

    reconciler.reconcile_once().await.expect("reconcile tick");
    assert_eq!(holder.load().generation, reconnect_generation);
    assert_eq!(
        holder.load().upstream_status_snapshot.revision_hash,
        reconnect_hash
    );

    // Changing organization metadata must also advance the revision hash and
    // trigger a DynamicView rebuild (H-05).
    storage
        .put_organization_metadata(&cc_lb_storage_api::OrganizationMetadataRecord {
            organization_uuid: "org-reconcile-h05".to_owned(),
            organization_name: Some("Org H05".to_owned()),
            organization_type: Some("claude_max".to_owned()),
            rate_limit_tier: Some("default_claude_max_5x".to_owned()),
            seat_tier: None,
            has_extra_usage_enabled: None,
            billing_type: None,
            subscription_created_at_unix_secs: None,
            account_email: None,
            account_display_name: None,
            account_uuid: None,
            overage_credit_amount_minor_units: None,
            overage_credit_currency: None,
            overage_credit_granted: None,
            overage_credit_eligible: None,
            observed_at_unix_millis: 1_900_000_123,
            last_error: None,
            raw_profile: Some("{}".to_owned()),
            raw_overage_grant: None,
        })
        .await
        .expect("put organization metadata");
    reconciler
        .reconcile_once()
        .await
        .expect("reconcile after org metadata change");
    assert!(holder.load().generation > reconnect_generation);
    assert_ne!(
        holder.load().upstream_status_snapshot.revision_hash,
        reconnect_hash
    );
}

#[tokio::test]
async fn cancel_during_tick_is_graceful() {
    let (_dir, storage) = storage_fixture().await;
    let blocking_store = Arc::new(BlockingUpstreamStore::default());
    let blocking_stores = Arc::new(Stores {
        upstreams: blocking_store.clone(),
        vertex_state: Arc::new(cc_lb_server::dynamic_view_builder::VertexState::new(
            blocking_store.clone(),
        )),
        principals: Arc::new(EmptyPrincipalStore),
        plugin_registry: Arc::new(EmptyPluginRegistryStore),
        upstream_rate_limits: Arc::new(EmptyRateLimitStore),
        upstream_subscription_quotas: Arc::new(EmptySubscriptionQuotaStore),
        upstream_subscription_metadata: Arc::new(EmptyUpstreamSubscriptionMetadataStore),
        organization_metadata: Arc::new(EmptyOrganizationMetadataStore),
        plan_tiers: Arc::new(EmptyPlanTierStore),
        prompt_cache_observations: Arc::new(EmptyPromptCacheObservationStore),
        meta: storage.clone(),
        anthropic_compatibility_kv: Arc::new(EmptyCompatibilityKvStore),
        audit: None,
        federation: None,
    });
    let runtime = Arc::new(WasmtimeRuntime::with_defaults().expect("engine build"));
    let real_stores = stores(storage);
    let data_dir = tempfile::tempdir().expect("tempdir");
    let holder = initial_holder(&real_stores, &runtime, data_dir.path()).await;
    let cancel = CancellationToken::new();
    let reconciler = reconciler(
        blocking_stores.clone(),
        holder,
        runtime,
        cancel.clone(),
        data_dir.path(),
    );
    let release = blocking_store.release.clone();
    tokio::time::pause();
    let task = tokio::spawn(reconciler.run());

    advance_until(|| blocking_store.entered()).await;
    assert!(blocking_store.entered());
    cancel.cancel();
    release.notify_waiters();
    tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .expect("task exits")
        .expect("task join");
}

#[derive(Default)]
struct BlockingUpstreamStore {
    entered: Arc<Notify>,
    release: Arc<Notify>,
    blocked: AtomicBool,
    entered_flag: AtomicBool,
}

impl BlockingUpstreamStore {
    fn entered(&self) -> bool {
        self.entered_flag.load(Ordering::Acquire)
    }
}

#[async_trait]
impl UpstreamStore for BlockingUpstreamStore {
    async fn create(&self, _create: UpstreamCreate) -> StorageResult<UpstreamRecord> {
        unimplemented!()
    }

    async fn get_by_name(&self, _name: &str) -> StorageResult<Option<UpstreamRecord>> {
        unimplemented!()
    }

    async fn get_by_id(&self, _id: Uuid) -> StorageResult<Option<UpstreamRecord>> {
        unimplemented!()
    }

    async fn list(
        &self,
        _after: Option<Uuid>,
        _limit: usize,
    ) -> StorageResult<Vec<UpstreamRecord>> {
        if !self.blocked.swap(true, Ordering::AcqRel) {
            self.entered_flag.store(true, Ordering::Release);
            self.entered.notify_waiters();
            self.release.notified().await;
        }
        Ok(Vec::new())
    }

    async fn update(
        &self,
        _id: Uuid,
        _expected_revision: u64,
        _update: UpstreamUpdate,
    ) -> StorageResult<UpstreamRecord> {
        unimplemented!()
    }

    async fn set_status(&self, _id: Uuid, _status: UpstreamStatusUpdate) -> StorageResult<()> {
        unimplemented!()
    }

    async fn store_oauth_tokens(
        &self,
        _id: Uuid,
        _expected_revision: u64,
        _tokens: cc_lb_aead::EncryptedOAuthTokens,
        _never_refresh: bool,
    ) -> StorageResult<UpstreamRecord> {
        unimplemented!()
    }

    async fn complete_refresh(
        &self,
        _id: Uuid,
        _holder: Uuid,
        _tokens: cc_lb_aead::EncryptedOAuthTokens,
    ) -> StorageResult<UpstreamRecord> {
        unimplemented!()
    }

    async fn set_last_apply_error(&self, _id: Uuid, _error: Option<String>) -> StorageResult<()> {
        unimplemented!()
    }

    async fn soft_delete(&self, _id: Uuid, _expected_revision: u64) -> StorageResult<()> {
        unimplemented!()
    }

    async fn hard_delete(&self, _id: Uuid) -> StorageResult<()> {
        unimplemented!()
    }

    async fn clear_warmup_dialect_plugin(
        &self,
        _id: Uuid,
        _expected_revision: u64,
    ) -> StorageResult<Option<UpstreamRecord>> {
        unimplemented!()
    }
}

struct EmptyRateLimitStore;

#[async_trait]
impl UpstreamRateLimitStateStore for EmptyRateLimitStore {
    async fn put_observation(
        &self,
        _record: &UpstreamRateLimitObservationRecord,
    ) -> StorageResult<()> {
        Ok(())
    }

    async fn list_for_upstream_ids(
        &self,
        _upstream_ids: &[Uuid],
    ) -> StorageResult<Vec<UpstreamRateLimitObservationRecord>> {
        Ok(Vec::new())
    }
}

struct EmptySubscriptionQuotaStore;

#[async_trait]
impl UpstreamSubscriptionQuotaStore for EmptySubscriptionQuotaStore {
    async fn record_subscription_quota_samples(
        &self,
        _records: &[SubscriptionQuotaSample],
    ) -> StorageResult<()> {
        Ok(())
    }

    async fn record_subscription_quota_poll(
        &self,
        _records: &[SubscriptionQuotaSample],
        _fence: &cc_lb_storage_api::SubscriptionQuotaPollFence,
    ) -> StorageResult<bool> {
        Ok(false)
    }

    async fn record_subscription_quota_fenced_headers(
        &self,
        _records: &[SubscriptionQuotaSample],
        _fence: &cc_lb_storage_api::SubscriptionQuotaPollFence,
    ) -> StorageResult<bool> {
        Ok(false)
    }

    async fn list_latest_subscription_quota_for_upstreams(
        &self,
        _upstream_ids: &[Uuid],
    ) -> StorageResult<Vec<SubscriptionQuotaSample>> {
        Ok(Vec::new())
    }
}

struct EmptyPromptCacheObservationStore;

impl PromptCacheObservationStore for EmptyPromptCacheObservationStore {}

struct EmptyPlanTierStore;

#[async_trait]
impl PlanTierStore for EmptyPlanTierStore {
    async fn list_current_plan_tier_ratios(&self) -> StorageResult<Vec<PlanTierRatioRecord>> {
        Ok(Vec::new())
    }

    async fn list_current_metadata_tier_overrides(
        &self,
    ) -> StorageResult<Vec<MetadataTierMappingOverrideRecord>> {
        Ok(Vec::new())
    }

    async fn append_upstream_plan_tier(
        &self,
        _record: &UpstreamPlanTierRecord,
    ) -> StorageResult<()> {
        Ok(())
    }

    async fn list_current_upstream_plan_tiers(&self) -> StorageResult<Vec<UpstreamPlanTierRecord>> {
        Ok(Vec::new())
    }
}

struct EmptyUpstreamSubscriptionMetadataStore;

#[async_trait]
impl UpstreamSubscriptionMetadataStore for EmptyUpstreamSubscriptionMetadataStore {
    async fn put_upstream_subscription_metadata(
        &self,
        _record: &UpstreamSubscriptionMetadataRecord,
    ) -> StorageResult<()> {
        Ok(())
    }

    async fn compare_and_put_upstream_subscription_metadata(
        &self,
        _record: &UpstreamSubscriptionMetadataRecord,
        _expected_oauth_token_generation: u64,
        _expected_metadata: Option<&UpstreamSubscriptionMetadataRecord>,
    ) -> StorageResult<bool> {
        Ok(false)
    }

    async fn get_upstream_subscription_metadata(
        &self,
        _upstream_id: Uuid,
    ) -> StorageResult<Option<UpstreamSubscriptionMetadataRecord>> {
        Ok(None)
    }

    async fn list_upstream_subscription_metadata(
        &self,
    ) -> StorageResult<Vec<UpstreamSubscriptionMetadataRecord>> {
        Ok(Vec::new())
    }

    async fn list_upstream_subscription_plan_inputs(
        &self,
        _anthropic_ids: &[Uuid],
        _identity_ids: &[Uuid],
    ) -> StorageResult<Vec<UpstreamSubscriptionPlanInputs>> {
        Ok(Vec::new())
    }
}

struct EmptyOrganizationMetadataStore;

#[async_trait]
impl OrganizationMetadataStore for EmptyOrganizationMetadataStore {
    async fn put_organization_metadata(
        &self,
        _record: &OrganizationMetadataRecord,
    ) -> StorageResult<()> {
        Ok(())
    }

    async fn get_organization_metadata(
        &self,
        _organization_uuid: &str,
    ) -> StorageResult<Option<OrganizationMetadataRecord>> {
        Ok(None)
    }

    async fn list_organization_metadata(&self) -> StorageResult<Vec<OrganizationMetadataRecord>> {
        Ok(Vec::new())
    }
}

struct EmptyCompatibilityKvStore;

#[async_trait]
impl AnthropicCompatibilityKvStore for EmptyCompatibilityKvStore {
    async fn put_codex_catalog(
        &self,
        _write: &cc_lb_storage_api::CodexCatalogWrite<'_>,
    ) -> StorageResult<bool> {
        panic!("reconciliation must not write Codex catalogs");
    }

    async fn put_compatibility_kv_value(
        &self,
        _key: &str,
        _value: &str,
        _observed_at_unix_secs: u64,
        _source_url: Option<&str>,
    ) -> StorageResult<()> {
        Ok(())
    }

    async fn put_compatibility_kv_failure(
        &self,
        _key: &str,
        _attempted_at_unix_secs: u64,
        _error: &str,
    ) -> StorageResult<()> {
        Ok(())
    }

    async fn get_compatibility_kv(
        &self,
        _key: &str,
    ) -> StorageResult<Option<CompatibilityKvRecord>> {
        Ok(None)
    }
}

struct EmptyPrincipalStore;

#[async_trait]
impl PrincipalStore for EmptyPrincipalStore {
    async fn create(
        &self,
        _input: PrincipalCreate,
        _now_unix_secs: u64,
    ) -> StorageResult<PrincipalRecord> {
        unimplemented!()
    }
    async fn get_by_id(&self, _id: Uuid) -> StorageResult<Option<PrincipalRecord>> {
        unimplemented!()
    }
    async fn get_by_name(&self, _name: &str) -> StorageResult<Option<PrincipalRecord>> {
        unimplemented!()
    }
    async fn list(
        &self,
        _offset: usize,
        _limit: usize,
        _include_deleted: bool,
    ) -> StorageResult<Vec<PrincipalRecord>> {
        Ok(Vec::new())
    }
    async fn count(&self, _include_deleted: bool) -> StorageResult<usize> {
        Ok(0)
    }
    async fn update(
        &self,
        _id: Uuid,
        _expected_revision: u64,
        _update: PrincipalUpdate,
        _now_unix_secs: u64,
    ) -> StorageResult<Option<PrincipalRecord>> {
        unimplemented!()
    }
    async fn set_enabled(
        &self,
        _id: Uuid,
        _expected_revision: u64,
        _enabled: bool,
        _now_unix_secs: u64,
    ) -> StorageResult<Option<PrincipalRecord>> {
        unimplemented!()
    }
    async fn soft_delete(
        &self,
        _id: Uuid,
        _expected_revision: u64,
        _now_unix_secs: u64,
    ) -> StorageResult<Option<PrincipalRecord>> {
        unimplemented!()
    }
}

struct EmptyPluginRegistryStore;

#[async_trait]
impl PluginRegistryStore for EmptyPluginRegistryStore {
    async fn persist_wasm_upload(
        &self,
        _blob: WasmBlob,
        _entry: WasmRegistryEntryInput,
    ) -> StorageResult<(WasmRegistryEntry, bool)> {
        unimplemented!()
    }
    async fn get_blob_bytes(&self, _sha256: [u8; 32]) -> StorageResult<Option<Vec<u8>>> {
        unimplemented!()
    }
    async fn get_blob(
        &self,
        _sha256: [u8; 32],
    ) -> StorageResult<Option<cc_lb_storage_api::WasmBlobRecord>> {
        unimplemented!()
    }
    async fn list_orphan_blobs(&self) -> StorageResult<Vec<[u8; 32]>> {
        unimplemented!()
    }
    async fn list_registry(
        &self,
        _after: Option<Uuid>,
        _limit: usize,
    ) -> StorageResult<Vec<WasmRegistryEntry>> {
        Ok(Vec::new())
    }
    async fn get_registry_entry_by_sha(
        &self,
        _sha256: [u8; 32],
    ) -> StorageResult<Option<WasmRegistryEntry>> {
        unimplemented!()
    }
    async fn get_registry_entry_by_id(
        &self,
        _id: Uuid,
    ) -> StorageResult<Option<WasmRegistryEntry>> {
        unimplemented!()
    }
    async fn get_registry_entry_by_name(
        &self,
        _name: &str,
    ) -> StorageResult<Option<WasmRegistryEntry>> {
        unimplemented!()
    }
    async fn replace_wasm_entry(
        &self,
        _blob: WasmBlob,
        _entry: WasmRegistryEntryInput,
        _expected_revision: u64,
    ) -> StorageResult<WasmRegistryEntry> {
        unimplemented!()
    }
    async fn list_registry_references(
        &self,
        _id: Uuid,
    ) -> StorageResult<cc_lb_storage_api::WasmRegistryReferences> {
        unimplemented!()
    }
    async fn cascade_delete_registry_entry(
        &self,
        _id: Uuid,
        _expected_revision: u64,
        _expected_references: cc_lb_storage_api::WasmRegistryReferenceFingerprint,
    ) -> StorageResult<Option<cc_lb_storage_api::WasmRegistryCascadeDelete>> {
        unimplemented!()
    }
    async fn update_registry_label(
        &self,
        _id: Uuid,
        _expected_revision: u64,
        _label: Option<String>,
    ) -> StorageResult<WasmRegistryEntry> {
        unimplemented!()
    }
    async fn delete_registry_entry(
        &self,
        _id: Uuid,
        _expected_revision: u64,
    ) -> StorageResult<Option<WasmRegistryEntry>> {
        unimplemented!()
    }
    async fn decrement_blob_refcount_or_delete(&self, _sha256: [u8; 32]) -> StorageResult<bool> {
        unimplemented!()
    }
    async fn insert_chain_entry(
        &self,
        _entry: PluginChainEntryInput,
    ) -> StorageResult<PluginChainEntry> {
        unimplemented!()
    }
    async fn list_chain_for_principal(
        &self,
        _principal_id: Uuid,
        _slot: PluginSlotKind,
    ) -> StorageResult<Vec<PluginChainEntry>> {
        Ok(Vec::new())
    }
    async fn reorder_chain(
        &self,
        _principal_id: Uuid,
        _slot: PluginSlotKind,
        _new_orders: Vec<(Uuid, i64, u64)>,
    ) -> StorageResult<Vec<PluginChainEntry>> {
        unimplemented!()
    }
    async fn delete_chain_entry(
        &self,
        _id: Uuid,
        _expected_revision: u64,
    ) -> StorageResult<Option<PluginChainEntry>> {
        unimplemented!()
    }
    async fn insert_default_principal_chain_entry(
        &self,
        _entry: cc_lb_storage_api::DefaultPrincipalPluginChainEntryInput,
    ) -> StorageResult<cc_lb_storage_api::DefaultPrincipalPluginChainEntry> {
        unimplemented!()
    }
    async fn insert_default_principal_chain_entry_at(
        &self,
        _entry: cc_lb_storage_api::DefaultPrincipalPluginChainPositionInput,
    ) -> StorageResult<cc_lb_storage_api::DefaultPrincipalPluginChainEntry> {
        unimplemented!()
    }
    async fn replace_default_principal_shape(
        &self,
        _input: cc_lb_storage_api::ReplaceDefaultPrincipalShapeInput,
    ) -> StorageResult<Option<cc_lb_storage_api::DefaultPrincipalPluginChainEntry>> {
        unimplemented!()
    }
    async fn list_default_principal_chain(
        &self,
        _slot: PluginSlotKind,
    ) -> StorageResult<Vec<cc_lb_storage_api::DefaultPrincipalPluginChainEntry>> {
        Ok(Vec::new())
    }
    async fn get_default_principal_chain_entry(
        &self,
        _id: Uuid,
    ) -> StorageResult<Option<cc_lb_storage_api::DefaultPrincipalPluginChainEntry>> {
        unimplemented!()
    }
    async fn reorder_default_principal_chain(
        &self,
        _slot: PluginSlotKind,
        _new_orders: Vec<(Uuid, i64, u64)>,
    ) -> StorageResult<Vec<cc_lb_storage_api::DefaultPrincipalPluginChainEntry>> {
        unimplemented!()
    }
    async fn delete_default_principal_chain_entry(
        &self,
        _id: Uuid,
        _expected_revision: u64,
    ) -> StorageResult<Option<cc_lb_storage_api::DefaultPrincipalPluginChainEntry>> {
        unimplemented!()
    }
}
