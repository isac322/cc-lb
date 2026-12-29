use std::sync::Arc;

use async_trait::async_trait;
use cc_lb_aead::{AeadService, EncryptedOAuthTokens, OAuthTokenBundle};
use cc_lb_clock::{ClockHandle, TestClock, unix_secs};
use cc_lb_storage_api::upstream::{
    CredentialMode, UpstreamCreate, UpstreamKind, UpstreamRecord, UpstreamStatusUpdate,
    UpstreamStore, UpstreamUpdate, UpstreamWifCreate, WIF_RECONFIGURATION_REQUIRED, WifConfig,
    canonical_wif_config_hash, credential_failure_is_terminal_for_mode,
    has_sticky_credential_failure_for_mode,
};
use cc_lb_storage_api::{StorageError, StorageResult, validate_identifier};
use tokio::sync::Mutex;
use url::Url;
use uuid::Uuid;

struct MemoryUpstreamStore {
    records: Mutex<Vec<UpstreamRecord>>,
    clock: ClockHandle,
}

#[async_trait]
impl UpstreamStore for MemoryUpstreamStore {
    async fn create(&self, create: UpstreamCreate) -> StorageResult<UpstreamRecord> {
        validate_identifier("upstream.name", &create.name)?;
        let mut records = self.records.lock().await;
        if records.iter().any(|record| record.id == create.id) {
            return Err(conflict("upstream id already exists"));
        }
        if records
            .iter()
            .any(|record| record.name == create.name && record.deleted_at_unix_secs.is_none())
        {
            return Err(conflict("upstream name already exists"));
        }
        let now = unix_secs(self.clock.now());
        let (oauth_credentials, oauth_never_refresh, oauth_token_generation) =
            match create.oauth_tokens {
                Some(oauth) => (Some(oauth.tokens), oauth.never_refresh, 1),
                None => (None, false, 0),
            };
        let record = UpstreamRecord {
            owner_epoch: 0,
            billing_identity_revision: 1,
            wif_auth_revision: 0,
            vertex: create.vertex,
            vertex_credential_type: create.vertex_credential_type,
            vertex_quota_project_id: create.vertex_quota_project_id,
            credential_mode: create.kind.default_credential_mode(),
            wif_config: None,
            wif_config_hash: None,
            id: create.id,
            name: create.name,
            kind: create.kind,
            base_url: create.base_url,
            enabled: true,
            oauth_credentials,
            oauth_never_refresh,
            api_key_ciphertext: create.api_key_ciphertext,
            last_apply_error: None,
            last_apply_at_unix_secs: None,
            deleted_at_unix_secs: None,
            revision: 1,
            oauth_token_generation,
            created_at_unix_secs: now,
            updated_at_unix_secs: now,
            warmup_enabled: create.warmup_enabled,
            warmup_dialect_plugin: create.warmup_dialect_plugin,
            last_warmup_at_unix_secs: None,
            workspace_id: create.workspace_id,
        };
        records.push(record.clone());
        Ok(record)
    }

    async fn create_wif(&self, create: UpstreamWifCreate) -> StorageResult<UpstreamRecord> {
        validate_identifier("upstream.name", &create.name)?;
        create
            .wif_config
            .validate_for_kind(create.kind)
            .map_err(|err| StorageError::InvalidInput {
                field: err.field,
                reason: err.message,
            })?;
        let wif_config_hash = canonical_wif_config_hash(&create.wif_config)?;
        let mut records = self.records.lock().await;
        if records.iter().any(|record| record.id == create.id) {
            return Err(conflict("upstream id already exists"));
        }
        if records
            .iter()
            .any(|record| record.name == create.name && record.deleted_at_unix_secs.is_none())
        {
            return Err(conflict("upstream name already exists"));
        }
        let now = unix_secs(self.clock.now());
        let record = UpstreamRecord {
            id: create.id,
            name: create.name,
            kind: create.kind,
            base_url: create.base_url,
            enabled: true,
            revision: 1,
            created_at_unix_secs: now,
            updated_at_unix_secs: now,
            warmup_enabled: create.warmup_enabled,
            warmup_dialect_plugin: create.warmup_dialect_plugin,
            workspace_id: create.workspace_id,
            vertex: create.vertex,
            vertex_quota_project_id: create.vertex_quota_project_id,
            credential_mode: CredentialMode::Wif,
            wif_config: Some(create.wif_config),
            wif_config_hash: Some(wif_config_hash),
            ..UpstreamRecord::default()
        };
        records.push(record.clone());
        Ok(record)
    }

    async fn set_wif_credential(
        &self,
        id: Uuid,
        expected_revision: u64,
        wif_config: WifConfig,
    ) -> StorageResult<UpstreamRecord> {
        self.set_wif_credential_with_destination(id, expected_revision, wif_config, None)
            .await
    }

    async fn set_wif_credential_with_destination(
        &self,
        id: Uuid,
        expected_revision: u64,
        wif_config: WifConfig,
        base_url_update: Option<Option<Url>>,
    ) -> StorageResult<UpstreamRecord> {
        let now = unix_secs(self.clock.now());
        let mut records = self.records.lock().await;
        let record = records
            .iter_mut()
            .find(|record| record.id == id && record.deleted_at_unix_secs.is_none())
            .ok_or_else(|| conflict("upstream not found"))?;
        if record.revision != expected_revision {
            return Err(conflict("stale upstream revision"));
        }
        wif_config
            .validate_for_kind(record.kind)
            .map_err(|err| StorageError::InvalidInput {
                field: err.field,
                reason: err.message,
            })?;
        let wif_config_hash = canonical_wif_config_hash(&wif_config)?;
        let identity_changed = record.credential_mode != CredentialMode::Wif
            || record.wif_config_hash.as_deref() != Some(wif_config_hash.as_str())
            || base_url_update
                .as_ref()
                .is_some_and(|url| url != &record.base_url);
        record.credential_mode = CredentialMode::Wif;
        if record.kind == UpstreamKind::VertexCredential {
            record.vertex_credential_type = None;
            match &wif_config.exchange {
                cc_lb_domain::WifExchangeConfig::GoogleSts {
                    quota_project_id, ..
                }
                | cc_lb_domain::WifExchangeConfig::GoogleDirectMetadata {
                    quota_project_id, ..
                } => {
                    record.vertex_quota_project_id = quota_project_id.clone();
                }
                _ => {}
            }
        }
        if let Some(next_base_url) = base_url_update {
            record.base_url = next_base_url;
        }
        record.api_key_ciphertext = None;
        record.oauth_credentials = None;
        record.wif_config = Some(wif_config);
        record.wif_config_hash = Some(wif_config_hash);
        if identity_changed {
            record.last_apply_error = None;
        }
        record.revision += 1;
        record.owner_epoch += 1;
        record.updated_at_unix_secs = now;
        Ok(record.clone())
    }

    async fn get_by_name(&self, name: &str) -> StorageResult<Option<UpstreamRecord>> {
        Ok(self
            .records
            .lock()
            .await
            .iter()
            .find(|record| record.name == name && record.deleted_at_unix_secs.is_none())
            .cloned())
    }

    async fn get_by_id(&self, id: Uuid) -> StorageResult<Option<UpstreamRecord>> {
        Ok(self
            .records
            .lock()
            .await
            .iter()
            .find(|record| record.id == id)
            .cloned())
    }

    async fn list(&self, after: Option<Uuid>, limit: usize) -> StorageResult<Vec<UpstreamRecord>> {
        let mut records: Vec<_> = self
            .records
            .lock()
            .await
            .iter()
            .filter(|record| record.deleted_at_unix_secs.is_none())
            .cloned()
            .collect();
        records.sort_by_key(|record| record.id);
        let start = after
            .and_then(|id| {
                records
                    .iter()
                    .position(|record| record.id == id)
                    .map(|index| index + 1)
            })
            .unwrap_or(0);
        Ok(records.into_iter().skip(start).take(limit).collect())
    }

    async fn update(
        &self,
        id: Uuid,
        expected_revision: u64,
        update: UpstreamUpdate,
    ) -> StorageResult<UpstreamRecord> {
        if let Some(name) = update.name.as_deref() {
            validate_identifier("upstream.name", name)?;
        }
        let api_key_changed = update.api_key_ciphertext.is_some();
        self.mutate(id, Some(expected_revision), |record| {
            let previous_target = record.vertex.as_ref().map(|vertex| vertex.target.clone());
            if let Some(name) = update.name {
                record.name = name;
            }
            if let Some(base_url) = update.base_url {
                if record.credential_mode == CredentialMode::Wif && record.base_url != base_url {
                    record.last_apply_error = None;
                }
                record.base_url = base_url;
            }
            if let Some(enabled) = update.enabled {
                record.enabled = enabled;
            }
            if let Some(api_key_ciphertext) = update.api_key_ciphertext {
                record.api_key_ciphertext = Some(api_key_ciphertext);
                record.wif_config = None;
                record.wif_config_hash = None;
                if record.credential_mode == CredentialMode::Wif {
                    record.credential_mode = CredentialMode::StoredSecret;
                }
            }
            if let Some(oauth_token_generation) = update.oauth_token_generation {
                record.oauth_token_generation = oauth_token_generation;
            }
            if let Some(warmup_enabled) = update.warmup_enabled {
                record.warmup_enabled = warmup_enabled;
            }
            if let Some(warmup_dialect_plugin) = update.warmup_dialect_plugin {
                record.warmup_dialect_plugin = Some(warmup_dialect_plugin);
            }
            if let Some(workspace_id) = update.workspace_id {
                record.workspace_id = workspace_id;
            }
            if let Some(vertex) = update.vertex {
                record.vertex = vertex;
            }
            if let Some(credential_type) = update.vertex_credential_type {
                record.vertex_credential_type = credential_type;
            }
            if let Some(quota_project_id) = update.vertex_quota_project_id {
                record.vertex_quota_project_id = quota_project_id;
            }
            if api_key_changed {
                record.last_apply_error = None;
            }
            if (api_key_changed
                || previous_target.as_ref() != record.vertex.as_ref().map(|vertex| &vertex.target))
                && matches!(
                    record.kind,
                    UpstreamKind::GeminiApiKey
                        | UpstreamKind::VertexApiKey
                        | UpstreamKind::VertexCredential
                )
            {
                record.owner_epoch += 1;
            }
            Ok(())
        })
        .await
    }

    async fn set_status(&self, id: Uuid, status: UpstreamStatusUpdate) -> StorageResult<()> {
        let expected_revision = status.expected_spec_revision;
        let last_apply_error = status.last_apply_error;
        let last_apply_at_unix_secs = status.last_apply_at_unix_secs;
        let last_warmup_at_unix_secs = status.last_warmup_at_unix_secs;
        self.mutate_without_revision(id, |record| {
            if expected_revision.is_some_and(|expected| record.revision != expected) {
                return Err(conflict("stale upstream spec revision"));
            }
            let reports_wif_terminal = record.credential_mode == CredentialMode::Wif
                && last_apply_error.as_ref().and_then(Option::as_deref)
                    == Some(WIF_RECONFIGURATION_REQUIRED);
            if reports_wif_terminal {
                if expected_revision.is_none()
                    || !record.enabled
                    || record.deleted_at_unix_secs.is_some()
                {
                    return Err(conflict(
                        "terminal WIF status requires an enabled upstream at the observed revision",
                    ));
                }
                if record.last_apply_error.as_deref() != Some(WIF_RECONFIGURATION_REQUIRED) {
                    record.revision += 1;
                    record.updated_at_unix_secs = unix_secs(self.clock.now());
                }
            }
            if let Some(value) = last_apply_error
                && (!has_sticky_credential_failure_for_mode(
                    record.kind,
                    record.credential_mode,
                    record.last_apply_error.as_deref(),
                ) || credential_failure_is_terminal_for_mode(
                    record.kind,
                    record.credential_mode,
                    value.as_deref(),
                ))
            {
                record.last_apply_error = value;
            }
            if let Some(value) = last_apply_at_unix_secs {
                record.last_apply_at_unix_secs = value;
            }
            if let Some(value) = last_warmup_at_unix_secs {
                record.last_warmup_at_unix_secs = value;
            }
            Ok(())
        })
        .await?;
        Ok(())
    }

    async fn clear_wif_credential_failure(
        &self,
        id: Uuid,
        expected_revision: u64,
    ) -> StorageResult<bool> {
        let mut records = self.records.lock().await;
        let Some(record) = records.iter_mut().find(|record| {
            record.id == id
                && record.revision == expected_revision
                && record.enabled
                && record.deleted_at_unix_secs.is_none()
                && record.credential_mode == CredentialMode::Wif
                && record.last_apply_error.as_deref() == Some(WIF_RECONFIGURATION_REQUIRED)
        }) else {
            return Ok(false);
        };
        record.last_apply_error = None;
        record.revision += 1;
        record.updated_at_unix_secs = unix_secs(self.clock.now());
        Ok(true)
    }

    async fn store_oauth_tokens(
        &self,
        id: Uuid,
        expected_revision: u64,
        tokens: EncryptedOAuthTokens,
        never_refresh: bool,
    ) -> StorageResult<UpstreamRecord> {
        self.ensure_revision(id, expected_revision).await?;
        self.mutate_without_revision(id, |record| {
            record.oauth_credentials = Some(tokens);
            record.oauth_never_refresh = never_refresh;
            Ok(())
        })
        .await
    }

    async fn complete_refresh(
        &self,
        id: Uuid,
        _holder: Uuid,
        tokens: EncryptedOAuthTokens,
    ) -> StorageResult<UpstreamRecord> {
        self.mutate_without_revision(id, |record| {
            record.oauth_credentials = Some(tokens);
            Ok(())
        })
        .await?;
        self.set_status(
            id,
            UpstreamStatusUpdate {
                last_apply_error: Some(None),
                ..UpstreamStatusUpdate::default()
            },
        )
        .await?;
        self.get_by_id(id)
            .await?
            .ok_or_else(|| conflict("upstream not found"))
    }

    async fn set_last_apply_error(&self, id: Uuid, error: Option<String>) -> StorageResult<()> {
        self.set_status(
            id,
            UpstreamStatusUpdate {
                last_apply_error: Some(error),
                last_apply_at_unix_secs: Some(Some(unix_secs(self.clock.now()))),
                ..UpstreamStatusUpdate::default()
            },
        )
        .await
    }

    async fn soft_delete(&self, id: Uuid, expected_revision: u64) -> StorageResult<()> {
        self.mutate(id, Some(expected_revision), |record| {
            record.deleted_at_unix_secs = Some(unix_secs(self.clock.now()));
            Ok(())
        })
        .await?;
        Ok(())
    }

    async fn hard_delete(&self, id: Uuid) -> StorageResult<()> {
        self.records.lock().await.retain(|record| record.id != id);
        Ok(())
    }

    async fn clear_warmup_dialect_plugin(
        &self,
        id: Uuid,
        expected_revision: u64,
    ) -> StorageResult<Option<UpstreamRecord>> {
        let mut records = self.records.lock().await;
        let Some(record) = records.iter_mut().find(|record| record.id == id) else {
            return Ok(None);
        };
        if record.deleted_at_unix_secs.is_some() || record.revision != expected_revision {
            return Ok(None);
        }
        record.warmup_dialect_plugin = None;
        record.revision += 1;
        record.updated_at_unix_secs = unix_secs(self.clock.now());
        Ok(Some(record.clone()))
    }
}

impl MemoryUpstreamStore {
    async fn mutate<F>(
        &self,
        id: Uuid,
        expected_revision: Option<u64>,
        mutate: F,
    ) -> StorageResult<UpstreamRecord>
    where
        F: FnOnce(&mut UpstreamRecord) -> StorageResult<()>,
    {
        let mut records = self.records.lock().await;
        let duplicate_names: Vec<String> = records
            .iter()
            .filter(|record| record.id != id && record.deleted_at_unix_secs.is_none())
            .map(|record| record.name.clone())
            .collect();
        let record = records
            .iter_mut()
            .find(|record| record.id == id)
            .ok_or_else(|| conflict("upstream not found"))?;
        if expected_revision.is_some_and(|expected| record.revision != expected) {
            return Err(conflict("stale upstream revision"));
        }
        mutate(record)?;
        if duplicate_names.iter().any(|name| name == &record.name) {
            return Err(conflict("upstream name already exists"));
        }
        record.revision += 1;
        record.updated_at_unix_secs = unix_secs(self.clock.now());
        Ok(record.clone())
    }

    async fn mutate_without_revision<F>(&self, id: Uuid, mutate: F) -> StorageResult<UpstreamRecord>
    where
        F: FnOnce(&mut UpstreamRecord) -> StorageResult<()>,
    {
        let mut records = self.records.lock().await;
        let record = records
            .iter_mut()
            .find(|record| record.id == id)
            .ok_or_else(|| conflict("upstream not found"))?;
        mutate(record)?;
        Ok(record.clone())
    }

    async fn ensure_revision(&self, id: Uuid, expected_revision: u64) -> StorageResult<()> {
        let records = self.records.lock().await;
        let record = records
            .iter()
            .find(|record| record.id == id)
            .ok_or_else(|| conflict("upstream not found"))?;
        if record.revision != expected_revision {
            return Err(conflict("stale upstream revision"));
        }
        Ok(())
    }
}

fn store() -> Arc<MemoryUpstreamStore> {
    Arc::new(MemoryUpstreamStore {
        records: Mutex::new(Vec::new()),
        clock: Arc::new(TestClock::new_at_secs(1_800_000_000)),
    })
}

async fn create_default(store: &MemoryUpstreamStore, name: &str) -> UpstreamRecord {
    store
        .create(UpstreamCreate {
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            id: Uuid::new_v4(),
            name: name.to_owned(),
            kind: UpstreamKind::AnthropicOauth,
            base_url: Some(Url::parse("https://api.anthropic.com").unwrap()),
            api_key_ciphertext: None,
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            api_key_access: None,
        })
        .await
        .unwrap()
}

fn tokens(label: &str) -> EncryptedOAuthTokens {
    let aead = AeadService::from_master_key([7; 32]);
    EncryptedOAuthTokens::encrypt(
        &aead,
        &OAuthTokenBundle {
            oauth_profile: Default::default(),
            access_token: format!("access-{label}"),
            account_id: None,
            project_id: None,
            refresh_token: format!("refresh-{label}"),
            expires_at_unix_secs: 1234,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            scopes: vec!["org:profile".to_owned()],
            never_refresh: false,
            muse: None,
        },
        b"upstream-id",
    )
    .unwrap()
}

macro_rules! scenario {
    ($name:ident, $body:expr) => {
        #[tokio::test]
        async fn $name() {
            $body.await;
        }
    };
}

scenario!(upstream_store_01_create_sets_defaults, async {
    let s = store();
    let r = create_default(&s, "primary").await;
    assert_eq!(r.name, "primary");
    assert!(r.enabled);
    assert_eq!(r.revision, 1);
});
scenario!(upstream_store_02_get_by_id_returns_record, async {
    let s = store();
    let r = create_default(&s, "primary").await;
    assert_eq!(s.get_by_id(r.id).await.unwrap().unwrap().name, "primary");
});
scenario!(upstream_store_03_get_by_name_returns_record, async {
    let s = store();
    create_default(&s, "primary").await;
    assert!(s.get_by_name("primary").await.unwrap().is_some());
});
scenario!(upstream_store_04_list_returns_active_records, async {
    let s = store();
    create_default(&s, "a").await;
    create_default(&s, "b").await;
    assert_eq!(s.list(None, 10).await.unwrap().len(), 2);
});
scenario!(upstream_store_05_list_paginates_after_id, async {
    let s = store();
    create_default(&s, "a").await;
    create_default(&s, "b").await;
    let first = s.list(None, 1).await.unwrap();
    let second = s.list(Some(first[0].id), 1).await.unwrap();
    assert_eq!(second.len(), 1);
});
scenario!(
    upstream_store_06_update_with_revision_changes_fields,
    async {
        let s = store();
        let r = create_default(&s, "primary").await;
        let u = s
            .update(
                r.id,
                r.revision,
                UpstreamUpdate {
                    name: Some("renamed".to_owned()),
                    api_key_ciphertext: Some(vec![1, 2, 3]),
                    ..UpstreamUpdate::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(u.name, "renamed");
        assert_eq!(u.api_key_ciphertext, Some(vec![1, 2, 3]));
    }
);
scenario!(upstream_store_07_update_stale_revision_conflicts, async {
    let s = store();
    let r = create_default(&s, "primary").await;
    let e = s
        .update(r.id, 0, UpstreamUpdate::default())
        .await
        .unwrap_err();
    assert!(matches!(e, StorageError::Conflict { .. }));
});
scenario!(upstream_store_08_update_duplicate_name_conflicts, async {
    let s = store();
    let left = create_default(&s, "left").await;
    create_default(&s, "right").await;
    let e = s
        .update(
            left.id,
            left.revision,
            UpstreamUpdate {
                name: Some("right".to_owned()),
                ..UpstreamUpdate::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(e, StorageError::Conflict { .. }));
});
scenario!(upstream_store_09_set_enabled_toggles, async {
    let s = store();
    let r = create_default(&s, "primary").await;
    assert!(
        !s.update(
            r.id,
            r.revision,
            UpstreamUpdate {
                enabled: Some(false),
                ..UpstreamUpdate::default()
            },
        )
        .await
        .unwrap()
        .enabled
    );
});
scenario!(
    upstream_store_10_store_oauth_tokens_persists_ciphertext,
    async {
        let s = store();
        let r = create_default(&s, "primary").await;
        assert!(
            s.store_oauth_tokens(r.id, r.revision, tokens("one"), false)
                .await
                .unwrap()
                .oauth_credentials
                .is_some()
        );
    }
);
scenario!(upstream_store_11_oauth_tokens_decrypt_roundtrip, async {
    let s = store();
    let r = create_default(&s, "primary").await;
    let u = s
        .store_oauth_tokens(r.id, r.revision, tokens("one"), false)
        .await
        .unwrap();
    let aead = AeadService::from_master_key([7; 32]);
    let bundle = u
        .oauth_credentials
        .unwrap()
        .decrypt(&aead, b"upstream-id")
        .unwrap();
    assert_eq!(bundle.refresh_token, "refresh-one");
});
scenario!(upstream_store_12_complete_refresh_stores_tokens, async {
    let s = store();
    let r = create_default(&s, "primary").await;
    let h = Uuid::new_v4();
    assert!(
        s.complete_refresh(r.id, h, tokens("two"))
            .await
            .unwrap()
            .oauth_credentials
            .is_some()
    );
});
scenario!(
    upstream_store_18_set_last_apply_error_sets_and_clears,
    async {
        let s = store();
        let r = create_default(&s, "primary").await;
        s.set_last_apply_error(r.id, Some("bad".to_owned()))
            .await
            .unwrap();
        assert!(
            s.get_by_id(r.id)
                .await
                .unwrap()
                .unwrap()
                .last_apply_error
                .is_some()
        );
        s.set_last_apply_error(r.id, None).await.unwrap();
        assert!(
            s.get_by_id(r.id)
                .await
                .unwrap()
                .unwrap()
                .last_apply_error
                .is_none()
        );
    }
);
scenario!(
    upstream_store_19_soft_delete_sets_deleted_at_and_hides_from_list,
    async {
        let s = store();
        let r = create_default(&s, "primary").await;
        s.soft_delete(r.id, r.revision).await.unwrap();
        assert!(
            s.get_by_id(r.id)
                .await
                .unwrap()
                .unwrap()
                .deleted_at_unix_secs
                .is_some()
        );
        assert!(s.list(None, 10).await.unwrap().is_empty());
    }
);
scenario!(
    upstream_store_20_hard_delete_and_validate_identifier,
    async {
        let s = store();
        let r = create_default(&s, "primary").await;
        s.hard_delete(r.id).await.unwrap();
        assert!(s.get_by_id(r.id).await.unwrap().is_none());
        let e = s
            .create(UpstreamCreate {
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                id: Uuid::new_v4(),
                name: "system.bad".to_owned(),
                kind: UpstreamKind::AnthropicApiKey,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                api_key_access: None,
            })
            .await
            .unwrap_err();
        assert!(matches!(e, StorageError::InvalidInput { .. }));
    }
);
scenario!(
    upstream_store_21_recreate_same_name_after_soft_delete,
    async {
        let s = store();
        let first = create_default(&s, "primary").await;
        s.soft_delete(first.id, first.revision).await.unwrap();

        assert!(
            s.get_by_name("primary").await.unwrap().is_none(),
            "soft-deleted upstream must be hidden from get_by_name"
        );
        assert!(
            s.get_by_id(first.id)
                .await
                .unwrap()
                .is_some_and(|record| record.deleted_at_unix_secs.is_some()),
            "soft-deleted upstream must remain addressable by id"
        );

        let second = create_default(&s, "primary").await;
        assert_ne!(
            second.id, first.id,
            "recreating a soft-deleted name must allocate a new id"
        );
        assert_eq!(
            s.get_by_name("primary").await.unwrap().unwrap().id,
            second.id,
            "get_by_name must return the recreated live upstream"
        );

        let error = s
            .create(UpstreamCreate {
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                id: Uuid::new_v4(),
                name: "primary".to_owned(),
                kind: UpstreamKind::AnthropicOauth,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                api_key_access: None,
            })
            .await
            .expect_err("creating a duplicate of a live upstream name must fail");
        assert!(
            matches!(error, StorageError::Conflict { .. }),
            "expected live duplicate name conflict, got {error:?}"
        );
    }
);

fn conflict(message: impl Into<String>) -> StorageError {
    StorageError::Conflict {
        message: message.into(),
    }
}
