use std::{future::Future, sync::Arc};

use anyhow::{Result, ensure};
use async_trait::async_trait;
use cc_lb_aead::{AeadService, EncryptedOAuthTokens, OAuthTokenBundle};
use cc_lb_storage_api::upstream::{
    OAuthTokensCreate, UpstreamCreate, UpstreamKind, UpstreamRecord, UpstreamStatusUpdate,
    UpstreamUpdate, VertexApiVersion, VertexTarget, VertexUpstreamConfig,
};
use cc_lb_storage_api::{StorageError, UpstreamStore};
use url::Url;
use uuid::Uuid;

#[async_trait]
pub trait UpstreamStoreBackend: Send + Sync + 'static {
    type Store: UpstreamStore;
    type Fixture: Send + Sync;

    async fn create_fixture(&self) -> Result<Self::Fixture>;
    async fn open(&self, fixture: &Self::Fixture) -> Result<Self::Store>;
    async fn teardown(&self, fixture: Self::Fixture) -> Result<()>;
}

struct Fixture<B: UpstreamStoreBackend> {
    backend: Arc<B>,
    fixture: Option<B::Fixture>,
    store: Arc<B::Store>,
}

impl<B: UpstreamStoreBackend> Fixture<B> {
    async fn new(backend: Arc<B>) -> Result<Self> {
        let fixture = backend.create_fixture().await?;
        let store = Arc::new(backend.open(&fixture).await?);
        Ok(Self {
            backend,
            fixture: Some(fixture),
            store,
        })
    }

    async fn teardown(&mut self) -> Result<()> {
        if let Some(fixture) = self.fixture.take() {
            self.backend.teardown(fixture).await?;
        }
        Ok(())
    }
}

pub async fn run_all<B>(backend: Arc<B>) -> Result<()>
where
    B: UpstreamStoreBackend,
{
    create_upstream(Arc::clone(&backend)).await?;
    qa_sto_4_vertex_config_roundtrip(Arc::clone(&backend)).await?;
    qa_sto_3_vertex_constraints_reject_invalid_combinations(Arc::clone(&backend)).await?;
    qa_sto_5_vertex_owner_epoch_matrix(Arc::clone(&backend)).await?;
    create_with_api_key_secret(Arc::clone(&backend)).await?;
    create_with_oauth_tokens(Arc::clone(&backend)).await?;
    create_upstream_duplicate_id_conflicts(Arc::clone(&backend)).await?;
    get_by_id(Arc::clone(&backend)).await?;
    get_by_name(Arc::clone(&backend)).await?;
    get_by_name_missing(Arc::clone(&backend)).await?;
    list_pagination(Arc::clone(&backend)).await?;
    update_revision_ok(Arc::clone(&backend)).await?;
    update_stale_revision_conflict(Arc::clone(&backend)).await?;
    update_renames_name_index(Arc::clone(&backend)).await?;
    set_enabled_toggle(Arc::clone(&backend)).await?;
    store_oauth_tokens_roundtrip(Arc::clone(&backend)).await?;
    complete_refresh_stores_tokens(Arc::clone(&backend)).await?;
    reconnect_rejects_stale_generation_status(Arc::clone(&backend)).await?;
    terminal_refresh_failure_dominates_late_status(Arc::clone(&backend)).await?;
    qa_sto_6_terminal_status_latch_and_replacement(Arc::clone(&backend)).await?;
    qa_sto_7_status_rebuild_preserves_terminal_marker(Arc::clone(&backend)).await?;
    qa_sto_8_peer_terminal_status_changes_material_without_revision_bump(Arc::clone(&backend))
        .await?;
    provider_generic_stale_status_cannot_poison_replacement(Arc::clone(&backend)).await?;
    api_key_credential_replacement_can_clear_apply_error(Arc::clone(&backend)).await?;
    set_last_apply_error_roundtrip(Arc::clone(&backend)).await?;
    status_update_does_not_bump_spec_revision(Arc::clone(&backend)).await?;
    secret_update_bumps_spec_revision_token_update_does_not(Arc::clone(&backend)).await?;
    concurrent_oauth_import_rejects_stale_spec_revision(Arc::clone(&backend)).await?;
    soft_delete_sets_deleted_at(Arc::clone(&backend)).await?;
    update_spec_on_soft_deleted_returns_not_found(Arc::clone(&backend)).await?;
    set_status_on_soft_deleted_returns_not_found(Arc::clone(&backend)).await?;
    secret_update_on_soft_deleted_returns_not_found(Arc::clone(&backend)).await?;
    double_soft_delete_returns_not_found(Arc::clone(&backend)).await?;
    recreate_same_name_after_soft_delete_creates_new_upstream(Arc::clone(&backend)).await?;
    hard_delete_removes_row(Arc::clone(&backend)).await?;
    wif_create_and_get_roundtrip(Arc::clone(&backend)).await?;
    wif_set_credential_migrates_stored_secret_atomically(Arc::clone(&backend)).await?;
    wif_credential_failure_is_non_terminal_and_not_sticky(Arc::clone(&backend)).await?;
    validate_identifier_rejects_bad_name(backend).await
}

macro_rules! scenario {
    ($name:ident, $body:expr) => {
        pub async fn $name<B>(backend: Arc<B>) -> Result<()>
        where
            B: UpstreamStoreBackend,
        {
            with_fixture(backend, $body).await
        }
    };
}

scenario!(qa_sto_4_vertex_config_roundtrip, |store| async move {
    let created = store
        .create(UpstreamCreate {
            id: Uuid::new_v4(),
            name: "qa-sto-4-vertex-roundtrip".to_owned(),
            kind: UpstreamKind::VertexCredential,
            base_url: Some(url("https://vertex.example.test/ignored/path?discarded=1")?),
            api_key_ciphertext: Some(vec![1, 2, 3]),
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: Some("workspace-qa".to_owned()),
            vertex: Some(VertexUpstreamConfig {
                target: VertexTarget::Regional {
                    project_id: "project-12345".into(),
                    location: "us-central1".into(),
                },
                api_version: VertexApiVersion::V1,
                fallback_locations: Vec::new(),
            }),
            vertex_credential_type: Some(cc_lb_domain::VertexCredentialType::AuthorizedUser),
            vertex_quota_project_id: Some("quota-project-123".to_owned()),
            api_key_access: None,
        })
        .await?;
    let loaded = store
        .get_by_id(created.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("created record"))?;
    ensure!(
        loaded == created,
        "Vertex record must round-trip byte-equivalently"
    );
    ensure!(loaded.workspace_id.as_deref() == Some("workspace-qa"));
    Ok(())
});

scenario!(
    qa_sto_3_vertex_constraints_reject_invalid_combinations,
    |store| async move {
        let invalid = [
            (
                "vertex-credential-express",
                UpstreamKind::VertexCredential,
                Some(VertexUpstreamConfig {
                    target: VertexTarget::Express,
                    api_version: VertexApiVersion::V1Beta1,
                    fallback_locations: Vec::new(),
                }),
                Some(cc_lb_domain::VertexCredentialType::ServiceAccount),
            ),
            (
                "vertex-credential-missing-target",
                UpstreamKind::VertexCredential,
                None,
                Some(cc_lb_domain::VertexCredentialType::ServiceAccount),
            ),
            (
                "vertex-api-key-bad-project",
                UpstreamKind::VertexApiKey,
                Some(VertexUpstreamConfig {
                    target: VertexTarget::Regional {
                        project_id: "Bad.Project".into(),
                        location: "us-central1".into(),
                    },
                    api_version: VertexApiVersion::V1Beta1,
                    fallback_locations: Vec::new(),
                }),
                None,
            ),
            (
                "vertex-api-key-bad-location",
                UpstreamKind::VertexApiKey,
                Some(VertexUpstreamConfig {
                    target: VertexTarget::Regional {
                        project_id: "project-12345".into(),
                        location: "US-central1".into(),
                    },
                    api_version: VertexApiVersion::V1Beta1,
                    fallback_locations: Vec::new(),
                }),
                None,
            ),
            (
                "legacy-with-vertex-fields",
                UpstreamKind::GeminiApiKey,
                Some(VertexUpstreamConfig {
                    target: VertexTarget::Regional {
                        project_id: "project-12345".into(),
                        location: "us-central1".into(),
                    },
                    api_version: VertexApiVersion::V1Beta1,
                    fallback_locations: Vec::new(),
                }),
                None,
            ),
        ];
        for (name, kind, vertex, credential_type) in invalid {
            let result = store
                .create(UpstreamCreate {
                    id: Uuid::new_v4(),
                    name: name.to_owned(),
                    kind,
                    base_url: None,
                    api_key_ciphertext: Some(vec![1]),
                    oauth_tokens: None,
                    warmup_enabled: false,
                    warmup_dialect_plugin: None,
                    workspace_id: None,
                    vertex,
                    vertex_credential_type: credential_type,
                    vertex_quota_project_id: None,
                    api_key_access: None,
                })
                .await;
            ensure!(result.is_err(), "{name} must be rejected");
        }
        for (index, location) in ["global", "us", "eu", "us-central1"]
            .into_iter()
            .enumerate()
        {
            let created = store
                .create(UpstreamCreate {
                    id: Uuid::new_v4(),
                    name: format!("vertex-valid-location-{index}"),
                    kind: UpstreamKind::VertexApiKey,
                    base_url: None,
                    api_key_ciphertext: Some(vec![index as u8]),
                    oauth_tokens: None,
                    warmup_enabled: false,
                    warmup_dialect_plugin: None,
                    workspace_id: None,
                    vertex: Some(VertexUpstreamConfig {
                        target: VertexTarget::Regional {
                            project_id: "project-12345".into(),
                            location: location.into(),
                        },
                        api_version: VertexApiVersion::V1Beta1,
                        fallback_locations: Vec::new(),
                    }),
                    vertex_credential_type: None,
                    vertex_quota_project_id: None,
                    api_key_access: None,
                })
                .await?;
            ensure!(created.vertex.is_some());
        }
        Ok(())
    }
);
scenario!(qa_sto_5_vertex_owner_epoch_matrix, |store| async move {
    let created = store
        .create(UpstreamCreate {
            id: Uuid::new_v4(),
            name: "qa-sto-5-vertex-epochs".to_owned(),
            kind: UpstreamKind::VertexCredential,
            base_url: Some(url("https://vertex.example.test")?),
            api_key_ciphertext: Some(vec![1]),
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: Some(VertexUpstreamConfig {
                target: VertexTarget::Regional {
                    project_id: "project-12345".into(),
                    location: "us-central1".into(),
                },
                api_version: VertexApiVersion::V1Beta1,
                fallback_locations: Vec::new(),
            }),
            vertex_credential_type: Some(cc_lb_domain::VertexCredentialType::ServiceAccount),
            vertex_quota_project_id: None,
            api_key_access: None,
        })
        .await?;
    ensure!(created.owner_epoch == 0);

    let version_only = store
        .update(
            created.id,
            created.revision,
            UpstreamUpdate {
                vertex: Some(Some(VertexUpstreamConfig {
                    target: VertexTarget::Regional {
                        project_id: "project-12345".into(),
                        location: "us-central1".into(),
                    },
                    api_version: VertexApiVersion::V1,
                    fallback_locations: Vec::new(),
                })),
                ..UpstreamUpdate::default()
            },
        )
        .await?;
    ensure!(
        version_only.owner_epoch == 0,
        "API-version-only must not bump epoch"
    );
    let credential_type_only = store
        .update(
            version_only.id,
            version_only.revision,
            UpstreamUpdate {
                vertex_credential_type: Some(Some(
                    cc_lb_domain::VertexCredentialType::AuthorizedUser,
                )),
                ..UpstreamUpdate::default()
            },
        )
        .await?;
    ensure!(credential_type_only.owner_epoch == 0);

    let version_only = credential_type_only;

    let project_changed = store
        .update(
            version_only.id,
            version_only.revision,
            UpstreamUpdate {
                vertex: Some(Some(VertexUpstreamConfig {
                    target: VertexTarget::Regional {
                        project_id: "project-67890".into(),
                        location: "us-central1".into(),
                    },
                    api_version: VertexApiVersion::V1,
                    fallback_locations: Vec::new(),
                })),
                ..UpstreamUpdate::default()
            },
        )
        .await?;
    ensure!(project_changed.owner_epoch == 1);

    let location_changed = store
        .update(
            project_changed.id,
            project_changed.revision,
            UpstreamUpdate {
                vertex: Some(Some(VertexUpstreamConfig {
                    target: VertexTarget::Regional {
                        project_id: "project-67890".into(),
                        location: "europe-west4".into(),
                    },
                    api_version: VertexApiVersion::V1,
                    fallback_locations: Vec::new(),
                })),
                ..UpstreamUpdate::default()
            },
        )
        .await?;
    ensure!(location_changed.owner_epoch == 2);

    let base_url_changed = store
        .update(
            location_changed.id,
            location_changed.revision,
            UpstreamUpdate {
                base_url: Some(Some(url("https://vertex.example.test/v2")?)),
                ..UpstreamUpdate::default()
            },
        )
        .await?;
    ensure!(base_url_changed.owner_epoch == 3);

    let key_changed = store
        .update(
            base_url_changed.id,
            base_url_changed.revision,
            UpstreamUpdate {
                api_key_ciphertext: Some(vec![2]),
                ..UpstreamUpdate::default()
            },
        )
        .await?;
    ensure!(key_changed.owner_epoch == 4);
    Ok(())
});

scenario!(create_upstream, |store| async move {
    let record = create_named(store.as_ref(), "upstream-create").await?;
    ensure!(record.name == "upstream-create", "name mismatch");
    ensure!(record.kind == UpstreamKind::AnthropicOauth, "kind mismatch");
    ensure!(record.enabled, "new upstream should be enabled");
    ensure!(record.revision == 1, "new upstream revision should be 1");
    Ok(())
});

scenario!(create_with_api_key_secret, |store| async move {
    let id = Uuid::new_v4();
    let ciphertext = vec![7, 8, 9];
    let created = store
        .create(UpstreamCreate {
            id,
            name: "upstream-create-api-key".to_owned(),
            kind: UpstreamKind::AnthropicApiKey,
            base_url: None,
            api_key_ciphertext: Some(ciphertext.clone()),
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            api_key_access: None,
        })
        .await?;
    ensure!(created.id == id, "create must honor the caller-assigned id");
    ensure!(
        created.api_key_ciphertext.as_ref() == Some(&ciphertext),
        "create must return the committed API-key credential"
    );
    let stored = store
        .get_by_id(id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("created upstream must be readable by id"))?;
    ensure!(stored.revision == 1, "new upstream revision should be 1");
    ensure!(
        stored.api_key_ciphertext == Some(ciphertext),
        "API-key credential must commit with the spec"
    );
    ensure!(
        stored == created,
        "create result must match the stored record"
    );
    ensure!(
        store
            .list(None, 100)
            .await?
            .iter()
            .any(|record| record.id == id && record.api_key_ciphertext.is_some()),
        "list must show the upstream with its credential"
    );
    Ok(())
});

scenario!(create_with_oauth_tokens, |store| async move {
    let id = Uuid::new_v4();
    let aead = AeadService::from_master_key([46; 32]);
    let bundle = token_bundle("access-create", "refresh-create");
    let encrypted = EncryptedOAuthTokens::encrypt(&aead, &bundle, id.as_bytes())?;
    let created = store
        .create(UpstreamCreate {
            id,
            name: "upstream-create-oauth".to_owned(),
            kind: UpstreamKind::AnthropicOauth,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: Some(OAuthTokensCreate {
                tokens: encrypted,
                never_refresh: true,
            }),
            warmup_enabled: true,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            api_key_access: None,
        })
        .await?;
    ensure!(created.id == id, "create must honor the caller-assigned id");
    let stored = store
        .get_by_id(id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("created upstream must be readable by id"))?;
    ensure!(
        stored == created,
        "create result must match the stored record"
    );
    ensure!(stored.revision == 1, "new upstream revision should be 1");
    ensure!(
        stored.oauth_token_generation == 1,
        "initial OAuth credential must start at generation 1, got {}",
        stored.oauth_token_generation
    );
    ensure!(
        stored.oauth_never_refresh,
        "never_refresh must commit with the credential"
    );
    ensure!(
        stored.last_apply_error.is_none(),
        "new OAuth upstream must have no apply error"
    );
    let tokens = stored
        .oauth_credentials
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("OAuth credential must commit with the spec"))?;
    ensure!(
        tokens.decrypt(&aead, id.as_bytes())? == bundle,
        "stored tokens must decrypt with AAD = id"
    );
    ensure!(
        store.read_oauth_token_generation(id).await? == Some(1),
        "generation reader must observe generation 1"
    );
    Ok(())
});

scenario!(create_upstream_duplicate_id_conflicts, |store| async move {
    let id = Uuid::new_v4();
    let original = store
        .create(UpstreamCreate {
            id,
            name: "upstream-duplicate-id-original".to_owned(),
            kind: UpstreamKind::AnthropicApiKey,
            base_url: None,
            api_key_ciphertext: Some(vec![1, 1, 1]),
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            api_key_access: None,
        })
        .await?;
    let aead = AeadService::from_master_key([47; 32]);
    let encrypted = EncryptedOAuthTokens::encrypt(
        &aead,
        &token_bundle("access-collide", "refresh-collide"),
        id.as_bytes(),
    )?;
    let error = store
        .create(UpstreamCreate {
            id,
            name: "upstream-duplicate-id-collider".to_owned(),
            kind: UpstreamKind::AnthropicOauth,
            base_url: None,
            api_key_ciphertext: Some(vec![2, 2, 2]),
            oauth_tokens: Some(OAuthTokensCreate {
                tokens: encrypted,
                never_refresh: true,
            }),
            warmup_enabled: true,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            api_key_access: None,
        })
        .await
        .err()
        .ok_or_else(|| anyhow::anyhow!("creating a duplicate upstream id must fail"))?;
    ensure!(
        matches!(error, StorageError::Conflict { .. }),
        "expected duplicate id conflict, got {error:?}"
    );
    ensure!(
        store.get_by_id(id).await? == Some(original),
        "colliding create must leave the original row and credential untouched"
    );
    ensure!(
        store
            .get_by_name("upstream-duplicate-id-collider")
            .await?
            .is_none(),
        "colliding create must not insert a row"
    );
    ensure!(
        store.read_oauth_token_generation(id).await? == Some(0),
        "colliding create must not insert an OAuth token row"
    );
    Ok(())
});

scenario!(get_by_id, |store| async move {
    let record = create_named(store.as_ref(), "upstream-get-id").await?;
    ensure!(
        store.get_by_id(record.id).await? == Some(record),
        "get_by_id mismatch"
    );
    Ok(())
});

scenario!(get_by_name, |store| async move {
    let record = create_named(store.as_ref(), "upstream-get-name").await?;
    ensure!(
        store.get_by_name("upstream-get-name").await? == Some(record),
        "get_by_name mismatch"
    );
    Ok(())
});

scenario!(get_by_name_missing, |store| async move {
    ensure!(
        store.get_by_name("missing-upstream").await?.is_none(),
        "missing name should be None"
    );
    Ok(())
});

scenario!(list_pagination, |store| async move {
    for name in ["upstream-list-a", "upstream-list-b", "upstream-list-c"] {
        create_named(store.as_ref(), name).await?;
    }
    let first = store.list(None, 2).await?;
    ensure!(first.len() == 2, "first page should contain two rows");
    let second = store.list(Some(first[1].id), 2).await?;
    ensure!(second.len() == 1, "second page should contain one row");
    ensure!(
        first[0].id < first[1].id && first[1].id < second[0].id,
        "pagination order mismatch"
    );
    Ok(())
});

scenario!(update_revision_ok, |store| async move {
    let record = create_named(store.as_ref(), "upstream-update-ok").await?;
    let updated = store
        .update(
            record.id,
            record.revision,
            UpstreamUpdate {
                base_url: Some(Some(url("https://example.com/v1")?)),
                api_key_ciphertext: Some(vec![1, 2, 3]),
                ..UpstreamUpdate::default()
            },
        )
        .await?;
    ensure!(updated.revision == 2, "update should increment revision");
    ensure!(
        updated.base_url == Some(url("https://example.com/v1")?),
        "base_url mismatch"
    );
    ensure!(
        updated.api_key_ciphertext == Some(vec![1, 2, 3]),
        "ciphertext mismatch"
    );
    Ok(())
});

scenario!(update_stale_revision_conflict, |store| async move {
    let record = create_named(store.as_ref(), "upstream-update-stale").await?;
    let error = store
        .update(record.id, record.revision + 10, UpstreamUpdate::default())
        .await
        .expect_err("stale update should fail");
    ensure!(
        matches!(error, StorageError::Conflict { .. }),
        "expected conflict"
    );
    Ok(())
});

scenario!(update_renames_name_index, |store| async move {
    let record = create_named(store.as_ref(), "upstream-old-name").await?;
    store
        .update(
            record.id,
            record.revision,
            UpstreamUpdate {
                name: Some("upstream-new-name".to_owned()),
                ..UpstreamUpdate::default()
            },
        )
        .await?;
    ensure!(
        store.get_by_name("upstream-old-name").await?.is_none(),
        "old name index remains"
    );
    ensure!(
        store.get_by_name("upstream-new-name").await?.is_some(),
        "new name index missing"
    );
    Ok(())
});

scenario!(set_enabled_toggle, |store| async move {
    let record = create_named(store.as_ref(), "upstream-enabled").await?;
    let disabled = store
        .update(
            record.id,
            record.revision,
            UpstreamUpdate {
                enabled: Some(false),
                ..UpstreamUpdate::default()
            },
        )
        .await?;
    ensure!(
        !disabled.enabled && disabled.revision == 2,
        "disable mismatch"
    );
    let enabled = store
        .update(
            record.id,
            disabled.revision,
            UpstreamUpdate {
                enabled: Some(true),
                ..UpstreamUpdate::default()
            },
        )
        .await?;
    ensure!(enabled.enabled && enabled.revision == 3, "enable mismatch");
    Ok(())
});

scenario!(store_oauth_tokens_roundtrip, |store| async move {
    let record = create_named(store.as_ref(), "upstream-oauth-store").await?;
    let aead = AeadService::from_master_key([42; 32]);
    let bundle = token_bundle("access-a", "refresh-a");
    let encrypted = EncryptedOAuthTokens::encrypt(&aead, &bundle, record.id.as_bytes())?;
    let updated = store
        .store_oauth_tokens(record.id, record.revision, encrypted, true)
        .await?;
    ensure!(
        updated.oauth_never_refresh,
        "long-lived mode should round-trip"
    );
    ensure!(
        updated
            .oauth_credentials
            .expect("tokens")
            .decrypt(&aead, record.id.as_bytes())?
            == bundle,
        "stored tokens should decrypt"
    );
    let bundle = token_bundle("access-b", "refresh-b");
    let encrypted = EncryptedOAuthTokens::encrypt(&aead, &bundle, record.id.as_bytes())?;
    let updated = store
        .store_oauth_tokens(record.id, updated.revision, encrypted, false)
        .await?;
    ensure!(
        !updated.oauth_never_refresh,
        "refreshing mode should round-trip"
    );
    Ok(())
});

scenario!(complete_refresh_stores_tokens, |store| async move {
    let record = create_named(store.as_ref(), "upstream-refresh-complete").await?;
    let holder = Uuid::new_v4();
    let aead = AeadService::from_master_key([44; 32]);
    let bundle = token_bundle("access-b", "refresh-b");
    let encrypted = EncryptedOAuthTokens::encrypt(&aead, &bundle, record.id.as_bytes())?;
    let refreshed = store.complete_refresh(record.id, holder, encrypted).await?;
    ensure!(
        refreshed
            .oauth_credentials
            .expect("tokens")
            .decrypt(&aead, record.id.as_bytes())?
            == bundle,
        "tokens mismatch"
    );
    Ok(())
});

scenario!(
    reconnect_rejects_stale_generation_status,
    |store| async move {
        let record = create_named(store.as_ref(), "upstream-reconnect-generation").await?;
        let aead = AeadService::from_master_key([46; 32]);
        store
            .set_status(
                record.id,
                UpstreamStatusUpdate {
                    last_apply_error: Some(Some("refresh_token_expired".to_owned())),
                    last_apply_at_unix_secs: Some(Some(1_800_000_000)),
                    last_warmup_at_unix_secs: Some(Some(1_800_000_001)),
                    expected_oauth_token_generation: Some(0),
                    expected_spec_revision: None,
                },
            )
            .await?;
        let initial_tokens = EncryptedOAuthTokens::encrypt(
            &aead,
            &token_bundle("initial-access", "initial-refresh"),
            record.id.as_bytes(),
        )?;
        let connected = store
            .store_oauth_tokens(record.id, record.revision, initial_tokens, false)
            .await?;
        ensure!(
            connected.oauth_token_generation == 1 && connected.last_apply_error.is_none(),
            "initial credential write must start generation 1 and clear apply error"
        );
        ensure!(
            connected.revision == record.revision
                && connected.last_apply_at_unix_secs == Some(1_800_000_000)
                && connected.last_warmup_at_unix_secs == Some(1_800_000_001),
            "credential write must preserve spec revision and unrelated status fields"
        );
        for generation in [2, 3] {
            store
                .set_status(
                    record.id,
                    UpstreamStatusUpdate {
                        last_apply_error: Some(Some("status_401".to_owned())),
                        expected_oauth_token_generation: Some(generation - 1),
                        expected_spec_revision: None,
                        ..UpstreamStatusUpdate::default()
                    },
                )
                .await?;
            let failed = store.get_by_id(record.id).await?.expect("record");
            ensure!(
                failed.last_apply_error.as_deref() == Some("status_401"),
                "current-generation refresh failure must persist"
            );
            let replacement = token_bundle("replacement-access", "replacement-refresh");
            let encrypted =
                EncryptedOAuthTokens::encrypt(&aead, &replacement, record.id.as_bytes())?;
            let reconnected = store
                .store_oauth_tokens(record.id, record.revision, encrypted, false)
                .await?;
            ensure!(
                reconnected.oauth_token_generation == generation
                    && reconnected.last_apply_error.is_none(),
                "reconnect must advance generation and clear terminal refresh failure"
            );
            ensure!(
                reconnected
                    .oauth_credentials
                    .as_ref()
                    .expect("tokens")
                    .decrypt(&aead, record.id.as_bytes())?
                    == replacement,
                "reconnect must store replacement credentials"
            );
            ensure!(
                reconnected.revision == record.revision
                    && reconnected.last_apply_at_unix_secs == Some(1_800_000_000)
                    && reconnected.last_warmup_at_unix_secs == Some(1_800_000_001),
                "reconnect must preserve unrelated status fields"
            );
            let error = store
                .set_status(
                    record.id,
                    UpstreamStatusUpdate {
                        last_apply_error: Some(Some("status_400".to_owned())),
                        last_apply_at_unix_secs: Some(None),
                        last_warmup_at_unix_secs: Some(None),
                        expected_oauth_token_generation: Some(generation - 1),
                        expected_spec_revision: None,
                    },
                )
                .await
                .expect_err("stale failure must conflict");
            ensure!(
                matches!(error, StorageError::Conflict { .. }),
                "stale generation must be a storage conflict"
            );
            ensure!(
                store.get_by_id(record.id).await?.expect("record") == reconnected,
                "stale failure must leave reconnected credentials and all status fields untouched"
            );
        }
        store
            .set_status(
                record.id,
                UpstreamStatusUpdate {
                    last_apply_error: Some(Some("status_400".to_owned())),
                    expected_oauth_token_generation: Some(3),
                    expected_spec_revision: None,
                    ..UpstreamStatusUpdate::default()
                },
            )
            .await?;
        ensure!(
            store
                .get_by_id(record.id)
                .await?
                .expect("record")
                .last_apply_error
                .as_deref()
                == Some("status_400"),
            "matching reconnect generation must allow subsequent refresh failures"
        );
        Ok(())
    }
);

scenario!(
    terminal_refresh_failure_dominates_late_status,
    |store| async move {
        let record = create_named(store.as_ref(), "upstream-terminal-dominance").await?;
        let aead = AeadService::from_master_key([47; 32]);
        let encrypted = EncryptedOAuthTokens::encrypt(
            &aead,
            &token_bundle("initial-access", "initial-refresh"),
            record.id.as_bytes(),
        )?;
        let connected = store
            .store_oauth_tokens(record.id, record.revision, encrypted, false)
            .await?;
        store
            .set_status(
                record.id,
                UpstreamStatusUpdate {
                    last_apply_error: Some(Some("status_401".to_owned())),
                    expected_oauth_token_generation: Some(connected.oauth_token_generation),
                    expected_spec_revision: None,
                    ..UpstreamStatusUpdate::default()
                },
            )
            .await?;
        store
            .set_status(
                record.id,
                UpstreamStatusUpdate {
                    last_apply_error: Some(Some("status_503".to_owned())),
                    last_apply_at_unix_secs: Some(Some(1_800_000_010)),
                    last_warmup_at_unix_secs: Some(Some(1_800_000_011)),
                    expected_oauth_token_generation: Some(connected.oauth_token_generation),
                    expected_spec_revision: None,
                },
            )
            .await?;
        let after_late_failure = store.get_by_id(record.id).await?.expect("record");
        ensure!(
            after_late_failure.last_apply_error.as_deref() == Some("status_401"),
            "late same-generation transient failure must not overwrite terminal refresh failure"
        );
        ensure!(
            after_late_failure.oauth_credentials == connected.oauth_credentials
                && after_late_failure.oauth_token_generation == connected.oauth_token_generation
                && after_late_failure.last_apply_at_unix_secs == Some(1_800_000_010)
                && after_late_failure.last_warmup_at_unix_secs == Some(1_800_000_011),
            "terminal dominance must preserve credentials and permit unrelated status patches"
        );
        store.set_last_apply_error(record.id, None).await?;
        ensure!(
            store
                .get_by_id(record.id)
                .await?
                .expect("record")
                .last_apply_error
                .as_deref()
                == Some("status_401"),
            "unconditional status clear must not reset terminal refresh failure"
        );
        let encrypted = EncryptedOAuthTokens::encrypt(
            &aead,
            &token_bundle("refreshed-access", "refreshed-refresh"),
            record.id.as_bytes(),
        )?;
        let refreshed = store
            .complete_refresh(record.id, Uuid::new_v4(), encrypted)
            .await?;
        ensure!(
            refreshed.oauth_token_generation == connected.oauth_token_generation + 1
                && refreshed.last_apply_error.is_none()
                && refreshed.last_warmup_at_unix_secs == Some(1_800_000_011),
            "actual credential write must clear terminal failure without losing warmup status"
        );
        store
            .set_status(
                record.id,
                UpstreamStatusUpdate {
                    last_apply_error: Some(Some("status_503".to_owned())),
                    expected_oauth_token_generation: Some(refreshed.oauth_token_generation),
                    expected_spec_revision: None,
                    ..UpstreamStatusUpdate::default()
                },
            )
            .await?;
        ensure!(
            store
                .get_by_id(record.id)
                .await?
                .expect("record")
                .last_apply_error
                .as_deref()
                == Some("status_503"),
            "fresh credential generation must accept nonterminal failures again"
        );
        Ok(())
    }
);
scenario!(
    qa_sto_6_terminal_status_latch_and_replacement,
    |store| async move {
        let terminal = create_named_kind(
            store.as_ref(),
            "qa-sto-6-vertex-terminal",
            UpstreamKind::VertexCredential,
        )
        .await?;
        store
            .set_status(
                terminal.id,
                UpstreamStatusUpdate {
                    last_apply_error: Some(Some(
                        cc_lb_domain::VERTEX_CREDENTIAL_INVALID_GRANT.to_owned(),
                    )),
                    expected_spec_revision: Some(terminal.revision),
                    ..UpstreamStatusUpdate::default()
                },
            )
            .await?;
        store
            .set_status(
                terminal.id,
                UpstreamStatusUpdate {
                    last_apply_error: Some(Some("token_endpoint_unavailable".to_owned())),
                    expected_spec_revision: Some(terminal.revision),
                    ..UpstreamStatusUpdate::default()
                },
            )
            .await?;
        ensure!(
            store
                .get_by_id(terminal.id)
                .await?
                .unwrap()
                .last_apply_error
                .as_deref()
                == Some(cc_lb_domain::VERTEX_CREDENTIAL_INVALID_GRANT),
            "Vertex terminal credential failure must survive transient status"
        );
        ensure!(
            store
                .set_status(
                    terminal.id,
                    UpstreamStatusUpdate {
                        last_apply_error: Some(Some("stale".to_owned())),
                        expected_spec_revision: Some(terminal.revision - 1),
                        ..UpstreamStatusUpdate::default()
                    },
                )
                .await
                .is_err(),
            "stale Vertex status revision must conflict"
        );
        let replaced = store
            .update(
                terminal.id,
                terminal.revision,
                UpstreamUpdate {
                    api_key_ciphertext: Some(vec![9, 8, 7]),
                    ..UpstreamUpdate::default()
                },
            )
            .await?;
        ensure!(
            replaced.last_apply_error.is_none(),
            "credential replacement must clear terminal status"
        );
        let nonterminal = create_named_kind(
            store.as_ref(),
            "qa-sto-6-vertex-nonterminal",
            UpstreamKind::VertexCredential,
        )
        .await?;
        store
            .set_status(
                nonterminal.id,
                UpstreamStatusUpdate {
                    last_apply_error: Some(Some("status_400".to_owned())),
                    expected_spec_revision: Some(nonterminal.revision),
                    ..UpstreamStatusUpdate::default()
                },
            )
            .await?;
        store
            .set_status(
                nonterminal.id,
                UpstreamStatusUpdate {
                    last_apply_error: Some(Some("network".to_owned())),
                    expected_spec_revision: Some(nonterminal.revision),
                    ..UpstreamStatusUpdate::default()
                },
            )
            .await?;
        ensure!(
            store
                .get_by_id(nonterminal.id)
                .await?
                .unwrap()
                .last_apply_error
                .as_deref()
                == Some("network"),
            "non-terminal Vertex status must be replaceable"
        );
        Ok(())
    }
);
scenario!(
    qa_sto_7_status_rebuild_preserves_terminal_marker,
    |store| async move {
        let record = create_named_kind(
            store.as_ref(),
            "qa-sto-7-terminal-rebuild",
            UpstreamKind::VertexCredential,
        )
        .await?;
        store
            .set_status(
                record.id,
                UpstreamStatusUpdate {
                    last_apply_error: Some(Some(
                        cc_lb_domain::VERTEX_CREDENTIAL_INVALID_CLIENT.to_owned(),
                    )),
                    expected_spec_revision: Some(record.revision),
                    ..UpstreamStatusUpdate::default()
                },
            )
            .await?;
        let rebuilt = store
            .list(None, 100)
            .await?
            .into_iter()
            .find(|candidate| candidate.id == record.id)
            .ok_or_else(|| anyhow::anyhow!("rebuilt view lost terminal upstream"))?;
        ensure!(
            rebuilt.last_apply_error.as_deref()
                == Some(cc_lb_domain::VERTEX_CREDENTIAL_INVALID_CLIENT),
            "view rebuild must preserve terminal marker"
        );
        store
            .set_status(
                record.id,
                UpstreamStatusUpdate {
                    last_apply_error: Some(Some("transient".to_owned())),
                    expected_spec_revision: Some(rebuilt.revision),
                    ..UpstreamStatusUpdate::default()
                },
            )
            .await?;
        let after_late_status = store
            .get_by_id(record.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("terminal upstream disappeared"))?;
        ensure!(
            after_late_status.last_apply_error.as_deref()
                == Some(cc_lb_domain::VERTEX_CREDENTIAL_INVALID_CLIENT),
            "rebuild status application must not overwrite terminal marker"
        );
        Ok(())
    }
);

scenario!(
    qa_sto_8_peer_terminal_status_changes_material_without_revision_bump,
    |store| async move {
        let record = create_named_kind(
            store.as_ref(),
            "qa-sto-8-peer-terminal",
            UpstreamKind::VertexCredential,
        )
        .await?;
        let before = store
            .get_by_id(record.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("record"))?;
        let before_material = serde_json::to_vec(&before)?;
        store
            .set_status(
                record.id,
                UpstreamStatusUpdate {
                    last_apply_error: Some(Some(
                        cc_lb_domain::VERTEX_CREDENTIAL_INVALID_GRANT.to_owned(),
                    )),
                    expected_spec_revision: Some(before.revision),
                    ..UpstreamStatusUpdate::default()
                },
            )
            .await?;
        let after = store
            .get_by_id(record.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("record after peer write"))?;
        let after_material = serde_json::to_vec(&after)?;
        ensure!(before.revision == after.revision);
        ensure!(
            before_material != after_material,
            "peer terminal status must change reconciliation material"
        );
        Ok(())
    }
);

scenario!(
    provider_generic_terminal_latch_dominates_late_status,
    |store| async move {
        for (kind, kind_name) in [
            (UpstreamKind::AnthropicOauth, "anthropic"),
            (UpstreamKind::OpenaiOauth, "openai"),
            (UpstreamKind::GeminiOauth, "gemini"),
            (UpstreamKind::MuseOauth, "muse"),
        ] {
            for (index, terminal_reason) in [
                (0, "status_400"),
                (1, "status_401"),
                (2, "refresh_token_expired"),
            ] {
                let record = create_named_kind(
                    store.as_ref(),
                    &format!("upstream-{kind_name}-terminal-{index}"),
                    kind,
                )
                .await?;
                let aead = AeadService::from_master_key([48; 32]);
                let encrypted = EncryptedOAuthTokens::encrypt(
                    &aead,
                    &token_bundle("initial-access", "initial-refresh"),
                    record.id.as_bytes(),
                )?;
                let connected = store
                    .store_oauth_tokens(record.id, record.revision, encrypted, false)
                    .await?;
                store
                    .set_status(
                        record.id,
                        UpstreamStatusUpdate {
                            last_apply_error: Some(Some(terminal_reason.to_owned())),
                            expected_oauth_token_generation: Some(connected.oauth_token_generation),
                            expected_spec_revision: None,
                            ..UpstreamStatusUpdate::default()
                        },
                    )
                    .await?;
                store
                    .set_status(
                        record.id,
                        UpstreamStatusUpdate {
                            last_apply_error: Some(Some("network".to_owned())),
                            last_apply_at_unix_secs: Some(Some(1234)),
                            last_warmup_at_unix_secs: Some(Some(5678)),
                            expected_oauth_token_generation: Some(connected.oauth_token_generation),
                            expected_spec_revision: None,
                        },
                    )
                    .await?;
                let after_late_failure = store.get_by_id(record.id).await?.expect("record");
                ensure!(
                    after_late_failure.last_apply_error.as_deref() == Some(terminal_reason),
                    "{kind_name} {terminal_reason}: late transient failure must not overwrite terminal latch"
                );
                ensure!(
                    after_late_failure.last_apply_at_unix_secs == Some(1234)
                        && after_late_failure.last_warmup_at_unix_secs == Some(5678),
                    "{kind_name} {terminal_reason}: unrelated status patches must still apply"
                );

                store.set_last_apply_error(record.id, None).await?;
                ensure!(
                    store
                        .get_by_id(record.id)
                        .await?
                        .expect("record")
                        .last_apply_error
                        .as_deref()
                        == Some(terminal_reason),
                    "{kind_name} {terminal_reason}: status clear must not reset terminal latch"
                );
            }
        }
        Ok(())
    }
);

scenario!(
    provider_generic_stale_status_cannot_poison_replacement,
    |store| async move {
        for (kind, kind_name) in [
            (UpstreamKind::AnthropicOauth, "anthropic"),
            (UpstreamKind::OpenaiOauth, "openai"),
            (UpstreamKind::GeminiOauth, "gemini"),
            (UpstreamKind::MuseOauth, "muse"),
        ] {
            let record =
                create_named_kind(store.as_ref(), &format!("upstream-{kind_name}-stale"), kind)
                    .await?;
            let aead = AeadService::from_master_key([49; 32]);
            let initial = EncryptedOAuthTokens::encrypt(
                &aead,
                &token_bundle("initial-access", "initial-refresh"),
                record.id.as_bytes(),
            )?;
            let connected = store
                .store_oauth_tokens(record.id, record.revision, initial, false)
                .await?;
            store
                .set_status(
                    record.id,
                    UpstreamStatusUpdate {
                        last_apply_error: Some(Some("status_401".to_owned())),
                        last_apply_at_unix_secs: Some(Some(1111)),
                        last_warmup_at_unix_secs: Some(Some(2222)),
                        expected_oauth_token_generation: Some(connected.oauth_token_generation),
                        expected_spec_revision: None,
                    },
                )
                .await?;
            let replacement = EncryptedOAuthTokens::encrypt(
                &aead,
                &token_bundle("replacement-access", "replacement-refresh"),
                record.id.as_bytes(),
            )?;
            let reconnected = store
                .store_oauth_tokens(record.id, record.revision, replacement, false)
                .await?;
            ensure!(
                reconnected.oauth_token_generation == connected.oauth_token_generation + 1
                    && reconnected.last_apply_error.is_none(),
                "{kind_name}: credential replacement must clear the latch"
            );

            for stale_error in ["status_401", "status_500"] {
                let stale = store
                    .set_status(
                        record.id,
                        UpstreamStatusUpdate {
                            last_apply_error: Some(Some(stale_error.to_owned())),
                            last_apply_at_unix_secs: Some(Some(3333)),
                            last_warmup_at_unix_secs: Some(Some(4444)),
                            expected_oauth_token_generation: Some(connected.oauth_token_generation),
                            expected_spec_revision: None,
                        },
                    )
                    .await
                    .expect_err("stale status must conflict");
                ensure!(
                    matches!(stale, StorageError::Conflict { .. }),
                    "{kind_name}: stale {stale_error} status must return a conflict"
                );
            }
            ensure!(
                store.get_by_id(record.id).await?.expect("record") == reconnected,
                "{kind_name}: stale status must not poison replacement"
            );
        }
        Ok(())
    }
);

scenario!(
    api_key_credential_replacement_can_clear_apply_error,
    |store| async move {
        let record = store
            .create(UpstreamCreate {
                id: Uuid::new_v4(),
                name: "api-key-terminal-looking-error".to_owned(),
                kind: UpstreamKind::AnthropicApiKey,
                base_url: None,
                api_key_ciphertext: Some(vec![1, 2, 3]),
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                api_key_access: None,
            })
            .await?;
        store
            .set_last_apply_error(record.id, Some("status_401".to_owned()))
            .await?;
        let replaced = store
            .update(
                record.id,
                record.revision,
                UpstreamUpdate {
                    api_key_ciphertext: Some(vec![4, 5, 6]),
                    ..UpstreamUpdate::default()
                },
            )
            .await?;
        ensure!(
            replaced.api_key_ciphertext == Some(vec![4, 5, 6]),
            "API key credential replacement must remain available"
        );
        store.set_last_apply_error(record.id, None).await?;
        ensure!(
            store
                .get_by_id(record.id)
                .await?
                .expect("record")
                .last_apply_error
                .is_none(),
            "OAuth terminal dominance must not prevent API key apply-error clearing"
        );
        Ok(())
    }
);

scenario!(set_last_apply_error_roundtrip, |store| async move {
    let record = create_named(store.as_ref(), "upstream-apply-error").await?;
    store
        .set_last_apply_error(record.id, Some("bad config".to_owned()))
        .await?;
    let errored = store.get_by_id(record.id).await?.expect("record");
    ensure!(
        errored.last_apply_error == Some("bad config".to_owned()),
        "error mismatch"
    );
    ensure!(
        errored.last_apply_at_unix_secs.is_some(),
        "apply timestamp missing"
    );
    store.set_last_apply_error(record.id, None).await?;
    ensure!(
        store
            .get_by_id(record.id)
            .await?
            .expect("record")
            .last_apply_error
            .is_none(),
        "error should clear"
    );
    Ok(())
});

scenario!(
    status_update_does_not_bump_spec_revision,
    |store| async move {
        let record = create_named(store.as_ref(), "upstream-status-stable").await?;
        store
            .set_status(
                record.id,
                UpstreamStatusUpdate {
                    last_apply_error: Some(Some("background".to_owned())),
                    last_apply_at_unix_secs: Some(Some(1_800_000_000)),
                    ..UpstreamStatusUpdate::default()
                },
            )
            .await?;
        let status_updated = store.get_by_id(record.id).await?.expect("record");
        ensure!(
            status_updated.revision == record.revision,
            "status update should not bump spec revision"
        );
        let spec_updated = store
            .update(
                record.id,
                record.revision,
                UpstreamUpdate {
                    base_url: Some(Some(url("https://status-stable.example.com")?)),
                    ..UpstreamUpdate::default()
                },
            )
            .await?;
        ensure!(
            spec_updated.revision == record.revision + 1,
            "spec update should still use original revision after status update"
        );
        Ok(())
    }
);

scenario!(
    concurrent_oauth_import_rejects_stale_spec_revision,
    |store| async move {
        let shell = create_named_kind(
            store.as_ref(),
            "oauth-import-cas",
            UpstreamKind::OpenaiOauth,
        )
        .await?;
        let aead = AeadService::from_master_key([45; 32]);
        let left_bundle = token_bundle("access-left", "refresh-left");
        let right_bundle = token_bundle("access-right", "refresh-right");
        let update = |bundle| -> Result<UpstreamUpdate> {
            Ok(UpstreamUpdate {
                oauth_tokens: Some(OAuthTokensCreate {
                    tokens: EncryptedOAuthTokens::encrypt(&aead, bundle, shell.id.as_bytes())?,
                    never_refresh: false,
                }),
                ..UpstreamUpdate::default()
            })
        };
        let left = update(&left_bundle)?;
        let right = update(&right_bundle)?;
        let (left, right) = tokio::join!(
            store.update(shell.id, shell.revision, left),
            store.update(shell.id, shell.revision, right),
        );
        let (winner, bundle) = match (left, right) {
            (Ok(winner), Err(StorageError::Conflict { .. })) => (winner, left_bundle),
            (Err(StorageError::Conflict { .. }), Ok(winner)) => (winner, right_bundle),
            _ => anyhow::bail!("exactly one OAuth import may use the same spec revision"),
        };
        ensure!(
            winner.revision == shell.revision + 1,
            "import bumps the spec revision"
        );
        ensure!(
            winner.oauth_token_generation == shell.oauth_token_generation + 1,
            "import bumps the token generation once"
        );
        let stored = store
            .get_by_id(shell.id)
            .await?
            .expect("the imported upstream must still exist");
        ensure!(
            stored == winner,
            "the stale write must leave the winner intact"
        );
        let encrypted = stored
            .oauth_credentials
            .expect("the winner must install a bundle");
        ensure!(
            encrypted.decrypt(&aead, shell.id.as_bytes())? == bundle,
            "the stored tokens must belong to the winning writer"
        );
        Ok(())
    }
);

scenario!(
    secret_update_bumps_spec_revision_token_update_does_not,
    |store| async move {
        let record = create_named(store.as_ref(), "upstream-secret-token-stable").await?;
        // A credential replace is a spec update: the new key must reach
        // replicas and invalidate expected-revision guards in flight.
        let secret_updated = store
            .update(
                record.id,
                record.revision,
                UpstreamUpdate {
                    api_key_ciphertext: Some(vec![9, 8, 7]),
                    ..UpstreamUpdate::default()
                },
            )
            .await?;
        ensure!(
            secret_updated.revision == record.revision + 1,
            "secret update should bump spec revision"
        );
        let aead = AeadService::from_master_key([45; 32]);
        let encrypted = EncryptedOAuthTokens::encrypt(
            &aead,
            &token_bundle("access-stable", "refresh-stable"),
            record.id.as_bytes(),
        )?;
        let token_updated = store
            .store_oauth_tokens(record.id, secret_updated.revision, encrypted, false)
            .await?;
        ensure!(
            token_updated.revision == secret_updated.revision,
            "token update should not bump spec revision"
        );
        let spec_updated = store
            .update(
                record.id,
                secret_updated.revision,
                UpstreamUpdate {
                    base_url: Some(Some(url("https://secret-token-stable.example.com")?)),
                    ..UpstreamUpdate::default()
                },
            )
            .await?;
        ensure!(
            spec_updated.revision == secret_updated.revision + 1,
            "spec update should use the post-secret-write revision"
        );
        ensure!(
            spec_updated.api_key_ciphertext == Some(vec![9, 8, 7]),
            "spec update should preserve the api key secret"
        );
        // Omitting base_url preserves the override.
        let preserved = store
            .update(
                record.id,
                spec_updated.revision,
                UpstreamUpdate {
                    enabled: Some(true),
                    ..UpstreamUpdate::default()
                },
            )
            .await?;
        ensure!(
            preserved.base_url == Some(url("https://secret-token-stable.example.com")?),
            "omitted base_url should preserve the existing override"
        );
        ensure!(
            preserved.revision == spec_updated.revision + 1,
            "preserve update should bump spec revision"
        );
        ensure!(
            preserved.api_key_ciphertext == Some(vec![9, 8, 7]),
            "preserve update should keep the api key secret"
        );
        // An explicit null clears the override.
        let cleared = store
            .update(
                record.id,
                preserved.revision,
                UpstreamUpdate {
                    base_url: Some(None),
                    ..UpstreamUpdate::default()
                },
            )
            .await?;
        ensure!(
            cleared.base_url.is_none(),
            "explicit null should clear base_url"
        );
        ensure!(
            cleared.revision == preserved.revision + 1,
            "clear update should bump spec revision"
        );
        ensure!(
            cleared.api_key_ciphertext == Some(vec![9, 8, 7]),
            "clear update should keep the api key secret"
        );
        // A new URL replaces the cleared override.
        let replaced = store
            .update(
                record.id,
                cleared.revision,
                UpstreamUpdate {
                    base_url: Some(Some(url("https://secret-token-reset.example.com")?)),
                    ..UpstreamUpdate::default()
                },
            )
            .await?;
        ensure!(
            replaced.base_url == Some(url("https://secret-token-reset.example.com")?),
            "set update should install the new base_url"
        );
        ensure!(
            replaced.revision == cleared.revision + 1,
            "set update should bump spec revision"
        );
        // A stale clear must fail and leave the current URL untouched.
        let error = store
            .update(
                record.id,
                cleared.revision,
                UpstreamUpdate {
                    base_url: Some(None),
                    ..UpstreamUpdate::default()
                },
            )
            .await
            .expect_err("stale clear should fail");
        ensure!(
            matches!(error, StorageError::Conflict { .. }),
            "expected conflict, got {error:?}"
        );
        let current = store.get_by_id(record.id).await?.expect("record");
        ensure!(
            current.base_url == Some(url("https://secret-token-reset.example.com")?),
            "stale clear should preserve the current base_url"
        );
        ensure!(
            current.revision == replaced.revision,
            "stale clear should not bump spec revision"
        );
        Ok(())
    }
);

scenario!(soft_delete_sets_deleted_at, |store| async move {
    let record = create_named(store.as_ref(), "upstream-soft-delete").await?;
    store.soft_delete(record.id, record.revision).await?;
    let deleted = store.get_by_id(record.id).await?.expect("record remains");
    ensure!(
        deleted.deleted_at_unix_secs.is_some(),
        "soft delete timestamp missing"
    );
    ensure!(
        deleted.revision == record.revision + 1,
        "soft delete should increment revision"
    );
    Ok(())
});

scenario!(
    update_spec_on_soft_deleted_returns_not_found,
    |store| async move {
        let record = create_named(store.as_ref(), "upstream-spec-after-delete").await?;
        store.soft_delete(record.id, record.revision).await?;
        let deleted = store.get_by_id(record.id).await?.expect("record remains");
        let error = store
            .update(
                record.id,
                deleted.revision,
                UpstreamUpdate {
                    base_url: Some(Some(url("https://example.com/after-delete")?)),
                    ..UpstreamUpdate::default()
                },
            )
            .await
            .expect_err("spec update on soft-deleted upstream should fail");
        ensure!(
            matches!(error, StorageError::Conflict { .. }),
            "expected conflict/not-found error, got {error:?}"
        );
        let still_deleted = store.get_by_id(record.id).await?.expect("record remains");
        ensure!(
            still_deleted.revision == deleted.revision,
            "spec_revision should not advance on soft-deleted upstream"
        );
        Ok(())
    }
);

scenario!(
    set_status_on_soft_deleted_returns_not_found,
    |store| async move {
        let record = create_named(store.as_ref(), "upstream-status-after-delete").await?;
        store.soft_delete(record.id, record.revision).await?;
        let error = store
            .set_status(
                record.id,
                UpstreamStatusUpdate {
                    last_apply_error: Some(Some("bg-after-delete".to_owned())),
                    ..UpstreamStatusUpdate::default()
                },
            )
            .await
            .expect_err("status update on soft-deleted upstream should fail");
        ensure!(
            matches!(error, StorageError::Conflict { .. }),
            "expected conflict/not-found error, got {error:?}"
        );
        let after = store.get_by_id(record.id).await?.expect("record remains");
        ensure!(
            after.last_apply_error.is_none(),
            "background status write must not land on soft-deleted upstream"
        );
        Ok(())
    }
);

scenario!(
    secret_update_on_soft_deleted_returns_not_found,
    |store| async move {
        let record = create_named(store.as_ref(), "upstream-secret-after-delete").await?;
        store.soft_delete(record.id, record.revision).await?;
        let error = store
            .update(
                record.id,
                record.revision + 1,
                UpstreamUpdate {
                    api_key_ciphertext: Some(vec![9, 9, 9]),
                    ..UpstreamUpdate::default()
                },
            )
            .await
            .expect_err("secret update on soft-deleted upstream should fail");
        ensure!(
            matches!(error, StorageError::Conflict { .. }),
            "expected conflict/not-found error, got {error:?}"
        );
        Ok(())
    }
);

scenario!(double_soft_delete_returns_not_found, |store| async move {
    let record = create_named(store.as_ref(), "upstream-double-soft-delete").await?;
    store.soft_delete(record.id, record.revision).await?;
    let deleted = store.get_by_id(record.id).await?.expect("record remains");
    let error = store
        .soft_delete(record.id, deleted.revision)
        .await
        .expect_err("second soft delete on soft-deleted upstream should fail");
    ensure!(
        matches!(error, StorageError::Conflict { .. }),
        "expected conflict/not-found error, got {error:?}"
    );
    let still_deleted = store.get_by_id(record.id).await?.expect("record remains");
    ensure!(
        still_deleted.revision == deleted.revision,
        "spec_revision must not advance on second soft delete"
    );
    ensure!(
        still_deleted.deleted_at_unix_secs == deleted.deleted_at_unix_secs,
        "deleted_at must not be re-stamped on second soft delete"
    );
    Ok(())
});

scenario!(
    recreate_same_name_after_soft_delete_creates_new_upstream,
    |store| async move {
        const NAME: &str = "upstream-name-reuse";

        let first = create_named(store.as_ref(), NAME).await?;
        store.soft_delete(first.id, first.revision).await?;

        ensure!(
            store.get_by_name(NAME).await?.is_none(),
            "soft-deleted upstream must be hidden from get_by_name"
        );

        let second = create_named(store.as_ref(), NAME).await?;
        ensure!(
            second.id != first.id,
            "recreating a soft-deleted upstream name must allocate a new id"
        );
        ensure!(
            second.deleted_at_unix_secs.is_none(),
            "recreated upstream must be live"
        );
        let live = store
            .get_by_name(NAME)
            .await?
            .expect("recreated upstream must be found by name");
        ensure!(
            live.id == second.id,
            "get_by_name must return the recreated live upstream"
        );
        let first_tombstone = store
            .get_by_id(first.id)
            .await?
            .expect("first soft-deleted upstream must remain addressable by id");
        ensure!(
            first_tombstone.deleted_at_unix_secs.is_some(),
            "first upstream must remain soft deleted"
        );

        let error = store
            .create(UpstreamCreate {
                id: Uuid::new_v4(),
                name: NAME.to_owned(),
                kind: UpstreamKind::AnthropicOauth,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                api_key_access: None,
            })
            .await
            .expect_err("creating a duplicate of a live upstream name must fail");
        ensure!(
            matches!(error, StorageError::Conflict { .. }),
            "expected live duplicate name conflict, got {error:?}"
        );

        store.soft_delete(second.id, second.revision).await?;
        let third = create_named(store.as_ref(), NAME).await?;
        ensure!(
            third.id != first.id && third.id != second.id,
            "each recreation must allocate a new upstream id"
        );
        ensure!(
            third.deleted_at_unix_secs.is_none(),
            "third upstream must be live"
        );
        let second_tombstone = store
            .get_by_id(second.id)
            .await?
            .expect("second soft-deleted upstream must remain addressable by id");
        ensure!(
            second_tombstone.deleted_at_unix_secs.is_some(),
            "second upstream must remain soft deleted"
        );
        ensure!(
            store
                .get_by_id(first.id)
                .await?
                .is_some_and(|record| record.deleted_at_unix_secs.is_some()),
            "first tombstone must remain after a second recreation"
        );
        ensure!(
            store
                .get_by_name(NAME)
                .await?
                .is_some_and(|record| record.id == third.id),
            "get_by_name must return the third live upstream"
        );
        Ok(())
    }
);

scenario!(hard_delete_removes_row, |store| async move {
    let record = create_named(store.as_ref(), "upstream-hard-delete").await?;
    store.hard_delete(record.id).await?;
    ensure!(
        store.get_by_id(record.id).await?.is_none(),
        "id row should be removed"
    );
    ensure!(
        store.get_by_name("upstream-hard-delete").await?.is_none(),
        "name row should be removed"
    );
    Ok(())
});

scenario!(validate_identifier_rejects_bad_name, |store| async move {
    let error = store
        .create(UpstreamCreate {
            id: Uuid::new_v4(),
            name: "system.bad".to_owned(),
            kind: UpstreamKind::AnthropicOauth,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            api_key_access: None,
        })
        .await
        .expect_err("reserved prefix should fail");
    ensure!(
        matches!(error, StorageError::InvalidInput { .. }),
        "expected InvalidInput"
    );
    Ok(())
});

async fn with_fixture<B, F, Fut>(backend: Arc<B>, scenario: F) -> Result<()>
where
    B: UpstreamStoreBackend,
    F: FnOnce(Arc<B::Store>) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    let mut fixture = Fixture::new(backend).await?;
    let result = scenario(Arc::clone(&fixture.store)).await;
    let teardown = fixture.teardown().await;
    result?;
    teardown
}

pub(crate) async fn create_named(store: &dyn UpstreamStore, name: &str) -> Result<UpstreamRecord> {
    create_named_kind(store, name, UpstreamKind::AnthropicOauth).await
}

async fn create_named_kind(
    store: &dyn UpstreamStore,
    name: &str,
    kind: UpstreamKind,
) -> Result<UpstreamRecord> {
    Ok(store
        .create(UpstreamCreate {
            id: Uuid::new_v4(),
            name: name.to_owned(),
            kind,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: (kind == UpstreamKind::VertexCredential).then_some(VertexUpstreamConfig {
                target: VertexTarget::Regional {
                    project_id: "project-12345".into(),
                    location: "us-central1".into(),
                },
                api_version: VertexApiVersion::V1Beta1,
                fallback_locations: Vec::new(),
            }),
            vertex_credential_type: (kind == UpstreamKind::VertexCredential)
                .then_some(cc_lb_domain::VertexCredentialType::ServiceAccount),
            vertex_quota_project_id: None,
            api_key_access: None,
        })
        .await?)
}

scenario!(wif_create_and_get_roundtrip, |store| async move {
    let wif = cc_lb_domain::WifConfig::inline(
        cc_lb_domain::WifSubjectSource::File {
            path: "/var/run/secrets/tokens/anthropic".to_owned(),
        },
        cc_lb_domain::WifExchangeConfig::AnthropicRfc7523 {
            federation_rule_id: "fdrl_conformance".to_owned(),
            organization_id: "org_conformance".to_owned(),
            service_account_id: "svac_conformance".to_owned(),
            workspace_id: None,
            expected_audience: "https://api.anthropic.com".to_owned(),
        },
    );
    let created = store
        .create_wif(cc_lb_storage_api::UpstreamWifCreate {
            id: Uuid::new_v4(),
            name: format!("wif-ant-{}", Uuid::new_v4().simple()),
            kind: UpstreamKind::AnthropicApiKey,
            base_url: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: None,
            vertex_quota_project_id: None,
            wif_config: wif.clone(),
        })
        .await?;
    ensure!(created.credential_mode == cc_lb_domain::CredentialMode::Wif);
    ensure!(created.wif_config.as_ref() == Some(&wif));
    ensure!(created.wif_config_hash.is_some());
    ensure!(created.api_key_ciphertext.is_none());
    ensure!(created.oauth_credentials.is_none());

    let loaded = store.get_by_id(created.id).await?.expect("wif upstream");
    ensure!(loaded == created);

    let vertex_wif = cc_lb_domain::WifConfig::inline(
        cc_lb_domain::WifSubjectSource::K8sTokenRequest {
            namespace: "prod".to_owned(),
            service_account: "proxy".to_owned(),
            audience: "//iam.googleapis.com/projects/123456/locations/global/workloadIdentityPools/p/providers/k8s".to_owned(),
            expiration_seconds: Some(3600),
        },
        cc_lb_domain::WifExchangeConfig::GoogleSts {
            workload_identity_provider: "//iam.googleapis.com/projects/123456/locations/global/workloadIdentityPools/p/providers/k8s".to_owned(),
            expected_audience: None,
            service_account_email: Some("runner@demo.iam.gserviceaccount.com".to_owned()),
            quota_project_id: Some("demo-project".to_owned()),
            scopes: vec![],
        },
    );
    let vertex = store
        .create_wif(cc_lb_storage_api::UpstreamWifCreate {
            id: Uuid::new_v4(),
            name: format!("wif-vtx-{}", Uuid::new_v4().simple()),
            kind: UpstreamKind::VertexCredential,
            base_url: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: Some(VertexUpstreamConfig {
                target: VertexTarget::Regional {
                    project_id: "project-12345".into(),
                    location: "us-central1".into(),
                },
                api_version: VertexApiVersion::V1Beta1,
                fallback_locations: Vec::new(),
            }),
            vertex_quota_project_id: Some("demo-project".to_owned()),
            wif_config: vertex_wif.clone(),
        })
        .await?;
    ensure!(vertex.credential_mode == cc_lb_domain::CredentialMode::Wif);
    ensure!(vertex.vertex_credential_type.is_none());
    ensure!(vertex.wif_config.as_ref() == Some(&vertex_wif));
    Ok(())
});

scenario!(
    wif_set_credential_migrates_stored_secret_atomically,
    |store| async move {
        let initial = store
            .create(UpstreamCreate {
                id: Uuid::new_v4(),
                name: format!("migrate-vtx-{}", Uuid::new_v4().simple()),
                kind: UpstreamKind::VertexCredential,
                base_url: None,
                api_key_ciphertext: Some(vec![9, 8, 7]),
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                vertex: Some(VertexUpstreamConfig {
                    target: VertexTarget::Regional {
                        project_id: "project-12345".into(),
                        location: "us-central1".into(),
                    },
                    api_version: VertexApiVersion::V1Beta1,
                    fallback_locations: Vec::new(),
                }),
                vertex_credential_type: Some(cc_lb_domain::VertexCredentialType::ServiceAccount),
                vertex_quota_project_id: None,
                api_key_access: None,
            })
            .await?;
        let stale = store
            .set_wif_credential(
                initial.id,
                initial.revision + 99,
                cc_lb_domain::WifConfig::inline(
                    cc_lb_domain::WifSubjectSource::GcpMetadata {
                        service_account: None,
                        audience: String::new(),
                    },
                    cc_lb_domain::WifExchangeConfig::GoogleDirectMetadata {
                        service_account: None,
                        quota_project_id: None,
                        scopes: vec![],
                    },
                ),
            )
            .await;
        ensure!(matches!(stale, Err(StorageError::Conflict { .. })));

        let migrated = store
            .set_wif_credential(
                initial.id,
                initial.revision,
                cc_lb_domain::WifConfig::inline(
                    cc_lb_domain::WifSubjectSource::GcpMetadata {
                        service_account: None,
                        audience: String::new(),
                    },
                    cc_lb_domain::WifExchangeConfig::GoogleDirectMetadata {
                        service_account: Some("default".to_owned()),
                        quota_project_id: Some("billing-1".to_owned()),
                        scopes: vec![],
                    },
                ),
            )
            .await?;
        ensure!(migrated.id == initial.id);
        ensure!(migrated.credential_mode == cc_lb_domain::CredentialMode::Wif);
        ensure!(migrated.api_key_ciphertext.is_none());
        ensure!(migrated.vertex_credential_type.is_none());
        ensure!(migrated.vertex == initial.vertex);
        ensure!(migrated.vertex_quota_project_id.as_deref() == Some("billing-1"));
        ensure!(migrated.revision == initial.revision + 1);
        ensure!(migrated.owner_epoch == initial.owner_epoch + 1);
        ensure!(migrated.wif_config.is_some());

        let cleared_quota = store
            .set_wif_credential_with_destination(
                migrated.id,
                migrated.revision,
                cc_lb_domain::WifConfig::inline(
                    cc_lb_domain::WifSubjectSource::GcpMetadata {
                        service_account: None,
                        audience: String::new(),
                    },
                    cc_lb_domain::WifExchangeConfig::GoogleDirectMetadata {
                        service_account: Some("default".to_owned()),
                        quota_project_id: None,
                        scopes: vec![],
                    },
                ),
                Some(Some(url::Url::parse("https://aiplatform.googleapis.com")?)),
            )
            .await?;
        ensure!(cleared_quota.vertex == initial.vertex);
        ensure!(cleared_quota.vertex_quota_project_id.is_none());
        ensure!(
            cleared_quota.base_url.as_ref().map(|u| u.as_str())
                == Some("https://aiplatform.googleapis.com/")
        );

        let reverted = store
            .update(
                cleared_quota.id,
                cleared_quota.revision,
                UpstreamUpdate {
                    api_key_ciphertext: Some(vec![1, 2, 3]),
                    vertex_credential_type: Some(Some(
                        cc_lb_domain::VertexCredentialType::ServiceAccount,
                    )),
                    vertex_quota_project_id: Some(None),
                    ..Default::default()
                },
            )
            .await?;
        ensure!(reverted.credential_mode == cc_lb_domain::CredentialMode::StoredSecret);
        ensure!(reverted.wif_config.is_none());
        ensure!(reverted.api_key_ciphertext.as_deref() == Some(&[1, 2, 3][..]));
        ensure!(
            reverted.vertex_credential_type
                == Some(cc_lb_domain::VertexCredentialType::ServiceAccount)
        );
        ensure!(reverted.vertex_quota_project_id.is_none());
        ensure!(reverted.revision == cleared_quota.revision + 1);
        ensure!(reverted.owner_epoch == cleared_quota.owner_epoch + 1);

        let gemini = store
            .create_wif(cc_lb_storage_api::UpstreamWifCreate {
                id: Uuid::new_v4(),
                name: format!("gemini-wif-{}", Uuid::new_v4().simple()),
                kind: UpstreamKind::GeminiApiKey,
                base_url: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                vertex: None,
                vertex_quota_project_id: Some("should-stay-null".to_owned()),
                wif_config: cc_lb_domain::WifConfig::inline(
                    cc_lb_domain::WifSubjectSource::GcpMetadata {
                        service_account: None,
                        audience: String::new(),
                    },
                    cc_lb_domain::WifExchangeConfig::GoogleDirectMetadata {
                        service_account: None,
                        quota_project_id: Some("gcp-quota-proj".to_owned()),
                        scopes: vec![],
                    },
                ),
            })
            .await?;
        ensure!(gemini.credential_mode == cc_lb_domain::CredentialMode::Wif);
        ensure!(gemini.vertex_quota_project_id.is_none());
        Ok(())
    }
);

scenario!(
    wif_credential_failure_is_non_terminal_and_not_sticky,
    |store| async move {
        let vertex = store
            .create_wif(cc_lb_storage_api::UpstreamWifCreate {
                id: Uuid::new_v4(),
                name: format!("wif-nonterm-{}", Uuid::new_v4().simple()),
                kind: UpstreamKind::VertexCredential,
                base_url: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                vertex: Some(VertexUpstreamConfig {
                    target: VertexTarget::Regional {
                        project_id: "project-12345".into(),
                        location: "us-central1".into(),
                    },
                    api_version: VertexApiVersion::V1Beta1,
                    fallback_locations: Vec::new(),
                }),
                vertex_quota_project_id: None,
                wif_config: cc_lb_domain::WifConfig::inline(
                    cc_lb_domain::WifSubjectSource::GcpMetadata {
                        service_account: None,
                        audience: String::new(),
                    },
                    cc_lb_domain::WifExchangeConfig::GoogleDirectMetadata {
                        service_account: None,
                        quota_project_id: None,
                        scopes: vec![],
                    },
                ),
            })
            .await?;
        store
            .set_last_apply_error(
                vertex.id,
                Some(cc_lb_domain::VERTEX_CREDENTIAL_INVALID_GRANT.to_owned()),
            )
            .await?;
        store
            .set_last_apply_error(vertex.id, Some("transient_retry".to_owned()))
            .await?;
        let after = store.get_by_id(vertex.id).await?.expect("present");
        ensure!(
            after.last_apply_error.as_deref() == Some("transient_retry"),
            "an ambiguous WIF invalid_grant must not latch"
        );
        Ok(())
    }
);

fn token_bundle(access_token: &str, refresh_token: &str) -> OAuthTokenBundle {
    OAuthTokenBundle {
        oauth_profile: Default::default(),
        account_id: None,
        project_id: None,
        access_token: access_token.to_owned(),
        refresh_token: refresh_token.to_owned(),
        expires_at_unix_secs: 1_900_000_000,
        issued_at_unix_secs: None,
        refresh_token_expires_at_unix_secs: None,
        scopes: vec!["org:profile".to_owned()],
        never_refresh: false,
        muse: None,
    }
}

fn url(value: &str) -> Result<Url> {
    Ok(value.parse()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    use cc_lb_clock::SystemClock;
    use cc_lb_storage_api::MetaStore;
    use cc_lb_storage_sqlite::{SqliteStorage, open_sqlite};

    struct SqliteBackend;
    struct SqliteFixture {
        _dir: tempfile::TempDir,
        database_url: String,
    }

    #[async_trait]
    impl UpstreamStoreBackend for SqliteBackend {
        type Store = SqliteStorage;
        type Fixture = SqliteFixture;

        async fn create_fixture(&self) -> Result<Self::Fixture> {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("upstream_store.sqlite");
            let database_url = format!("sqlite://{}", path.display());
            Ok(SqliteFixture {
                _dir: dir,
                database_url,
            })
        }

        async fn open(&self, fixture: &Self::Fixture) -> Result<Self::Store> {
            let storage = open_sqlite(&fixture.database_url, Arc::new(SystemClock)).await?;
            MetaStore::initialize(&storage).await?;
            Ok(storage)
        }

        async fn teardown(&self, _fixture: Self::Fixture) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn upstream_store_sqlite() -> Result<()> {
        run_all(Arc::new(SqliteBackend)).await
    }

    #[cfg(feature = "postgres")]
    mod postgres_backend {
        use std::str::FromStr;

        use cc_lb_storage_api::MetaStore;
        use cc_lb_storage_postgres::PostgresStorage;
        use sqlx::{
            AssertSqlSafe, PgPool,
            postgres::{PgConnectOptions, PgPoolOptions},
        };

        use super::*;

        struct PostgresBackend {
            reused: tokio::sync::Mutex<Option<PostgresFixture>>,
        }
        #[derive(Clone)]
        struct PostgresFixture {
            url: String,
            schema: String,
            pool: PgPool,
        }

        impl PostgresBackend {
            async fn cleanup(&self) -> Result<()> {
                let Some(fixture) = self.reused.lock().await.take() else {
                    return Ok(());
                };
                fixture.pool.close().await;
                let admin_pool = PgPoolOptions::new()
                    .max_connections(1)
                    .connect(&fixture.url)
                    .await?;
                sqlx::query(AssertSqlSafe(format!(
                    "DROP SCHEMA IF EXISTS {} CASCADE",
                    fixture.schema
                )))
                .execute(&admin_pool)
                .await?;
                admin_pool.close().await;
                Ok(())
            }
        }

        #[async_trait]
        impl UpstreamStoreBackend for PostgresBackend {
            type Store = PostgresStorage;
            type Fixture = PostgresFixture;

            async fn create_fixture(&self) -> Result<Self::Fixture> {
                let mut reused = self.reused.lock().await;
                if let Some(existing) = reused.as_ref() {
                    sqlx::query("TRUNCATE TABLE upstream_spec_v1 RESTART IDENTITY CASCADE")
                        .execute(&existing.pool)
                        .await?;
                    return Ok(existing.clone());
                }
                let Some(url) = std::env::var("CI_POSTGRES_URL")
                    .ok()
                    .or_else(|| std::env::var("DATABASE_URL").ok())
                else {
                    anyhow::bail!("skip: CI_POSTGRES_URL or DATABASE_URL not set");
                };
                let schema = format!("upstream_store_{}", Uuid::new_v4().simple());
                let admin_pool = PgPoolOptions::new()
                    .max_connections(1)
                    .connect(&url)
                    .await?;
                sqlx::query(AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
                    .execute(&admin_pool)
                    .await?;
                admin_pool.close().await;
                let pool = PgPoolOptions::new()
                    .max_connections(4)
                    .connect_with(
                        PgConnectOptions::from_str(&url)?
                            .options([("search_path", schema.as_str())]),
                    )
                    .await?;
                let storage = PostgresStorage::new(
                    pool.clone(),
                    std::sync::Arc::new(cc_lb_clock::SystemClock),
                );
                MetaStore::initialize(&storage).await?;
                let fixture = PostgresFixture { url, schema, pool };
                *reused = Some(fixture.clone());
                Ok(fixture)
            }

            async fn open(&self, fixture: &Self::Fixture) -> Result<Self::Store> {
                Ok(PostgresStorage::new(
                    fixture.pool.clone(),
                    std::sync::Arc::new(cc_lb_clock::SystemClock),
                ))
            }

            async fn teardown(&self, _fixture: Self::Fixture) -> Result<()> {
                Ok(())
            }
        }

        #[tokio::test]
        async fn upstream_store_postgres() -> Result<()> {
            let backend = Arc::new(PostgresBackend {
                reused: tokio::sync::Mutex::new(None),
            });
            let result = run_all(Arc::clone(&backend)).await;
            let cleanup = backend.cleanup().await;
            match result {
                Err(error) if error.to_string().contains("skip:") => {
                    eprintln!("{error}");
                    Ok(())
                }
                result => {
                    result?;
                    cleanup
                }
            }
        }
    }
}
