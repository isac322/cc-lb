use std::collections::{BTreeMap, HashMap, HashSet};

use async_trait::async_trait;
use cc_lb_plugin_wire::metadata::HookMetadata;
use cc_lb_storage_api::{
    BUILTIN_SUBSCRIPTION_PREFERENCE_ID, DefaultPrincipalPluginChainEntry,
    DefaultPrincipalPluginChainEntryInput, DefaultPrincipalPluginChainPositionInput,
    MAX_ROUTER_CHAIN_DEPTH, MAX_WASM_BLOB_BYTES, PluginChainConflictReason, PluginChainEntry,
    PluginChainEntryInput, PluginRegistryStore, PluginSlotKind, ReplaceDefaultPrincipalShapeInput,
    StorageError, StorageResult, WasmBlob, WasmBlobRecord, WasmRegistryCascadeDelete,
    WasmRegistryEntry, WasmRegistryEntryInput, WasmRegistryReference,
    WasmRegistryReferenceFingerprint, WasmRegistryReferences,
    sparse_order::{self, ChainInsertPosition},
    validate_identifier,
};
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::Row;
use uuid::Uuid;

use crate::{
    adapter::{
        PostgresStorage, conflict, datetime_to_unix_secs, i64_to_u64, retry, u64_to_i64,
        unix_secs_to_datetime,
    },
    error_map::map_sqlx_error,
};

#[async_trait]
impl PluginRegistryStore for PostgresStorage {
    async fn persist_wasm_upload(
        &self,
        blob: WasmBlob,
        input: WasmRegistryEntryInput,
    ) -> StorageResult<(WasmRegistryEntry, bool)> {
        validate_identifier("plugin.name", &input.name)?;
        if blob.size_bytes > MAX_WASM_BLOB_BYTES || blob.bytes.len() as u64 > MAX_WASM_BLOB_BYTES {
            return Err(StorageError::InvalidInput {
                field: "wasm_blob.bytes".to_owned(),
                reason: format!("blob exceeds 32 MiB: {} bytes", blob.size_bytes),
            });
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let id = Uuid::new_v4();
        let uploaded_at =
            unix_secs_to_datetime(input.uploaded_at_unix_secs, "wasm_registry.uploaded_at")?;
        let blob_was_inserted = insert_blob_in_tx(&mut tx, &blob).await?;
        let inserted_registry =
            insert_registry_in_tx(&mut tx, id, blob.sha256, &input, uploaded_at).await?;
        let (entry, existed) = match (inserted_registry, blob_was_inserted) {
            // Fresh registry row. The blob may be new, or it may be an orphan blob
            // row that is now gaining its registry owner; both are new uploads.
            (Some(entry), true) | (Some(entry), false) => (entry, false),
            // Registry row already existed while the blob row was missing. The blob
            // INSERT healed the zombie state, and the existing registry row is safe
            // to return because the FK now has its target row again.
            (None, true) => {
                let entry = self
                    .registry_by_sha_in_tx(&mut tx, blob.sha256)
                    .await?
                    .ok_or_else(|| StorageError::Fatal {
                        message: "wasm registry row missing after upload".to_owned(),
                    })?;
                if !same_wasm_entry_metadata(&entry, &input) {
                    return Err(StorageError::Conflict {
                        message: "sha256 already registered for a different wasm entry".to_owned(),
                    });
                }
                (entry, true)
            }
            // Registry and blob both already existed. Under READ COMMITTED, this
            // SELECT sees the row that ON CONFLICT waited on before DO NOTHING.
            (None, false) => {
                let entry = self
                    .registry_by_sha_in_tx(&mut tx, blob.sha256)
                    .await?
                    .ok_or_else(|| StorageError::Fatal {
                        message: "wasm registry row missing after upload".to_owned(),
                    })?;
                if !same_wasm_entry_metadata(&entry, &input) {
                    return Err(StorageError::Conflict {
                        message: "sha256 already registered for a different wasm entry".to_owned(),
                    });
                }
                (entry, true)
            }
        };
        if !existed {
            sqlx::query("SELECT pg_notify('cclb_plugin_changed', $1)")
                .bind(entry.id.to_string())
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
        }
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok((entry, existed))
    }

    async fn get_blob_bytes(&self, sha256: [u8; 32]) -> StorageResult<Option<Vec<u8>>> {
        sqlx::query_scalar::<_, Vec<u8>>("SELECT bytes FROM wasm_blobs_v2 WHERE sha256 = $1")
            .bind(sha256.as_slice())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)
    }

    async fn get_blob(&self, sha256: [u8; 32]) -> StorageResult<Option<WasmBlobRecord>> {
        let row =
            sqlx::query_scalar::<_, Vec<u8>>("SELECT sha256 FROM wasm_blobs_v2 WHERE sha256 = $1")
                .bind(sha256.as_slice())
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx_error)?;
        row.map(|bytes| {
            Ok(WasmBlobRecord {
                sha256: sha_to_array(&bytes)?,
            })
        })
        .transpose()
    }

    async fn list_orphan_blobs(&self) -> StorageResult<Vec<[u8; 32]>> {
        let rows = sqlx::query_scalar::<_, Vec<u8>>(
            "SELECT sha256 FROM wasm_blobs_v2 WHERE sha256 NOT IN (SELECT sha256 FROM wasm_registry_v2) ORDER BY sha256 ASC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter().map(|row| sha_to_array(&row)).collect()
    }

    async fn list_registry(
        &self,
        after: Option<Uuid>,
        limit: usize,
    ) -> StorageResult<Vec<WasmRegistryEntry>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let rows = sqlx::query("SELECT r.*, (SELECT COUNT(*) FROM plugin_chains_v2 c WHERE c.wasm_registry_id = r.id) + (SELECT COUNT(*) FROM upstream_spec_v1 u WHERE u.deleted_at IS NULL AND (u.warmup_dialect_plugin->>'wasm_registry_id')::uuid = r.id) + (SELECT COUNT(*) FROM default_principal_plugin_chains_v1 d WHERE d.wasm_registry_id = r.id) AS refcount FROM wasm_registry_v2 r WHERE ($1::uuid IS NULL OR r.id > $1) ORDER BY r.id ASC LIMIT $2")
            .bind(after).bind(u64_to_i64(limit as u64, "plugin_registry.limit")?).fetch_all(&self.pool).await.map_err(map_sqlx_error)?;
        rows.into_iter().map(registry_from_row).collect()
    }

    async fn get_registry_entry_by_sha(
        &self,
        sha256: [u8; 32],
    ) -> StorageResult<Option<WasmRegistryEntry>> {
        let row = sqlx::query("SELECT r.*, (SELECT COUNT(*) FROM plugin_chains_v2 c WHERE c.wasm_registry_id = r.id) + (SELECT COUNT(*) FROM upstream_spec_v1 u WHERE u.deleted_at IS NULL AND (u.warmup_dialect_plugin->>'wasm_registry_id')::uuid = r.id) + (SELECT COUNT(*) FROM default_principal_plugin_chains_v1 d WHERE d.wasm_registry_id = r.id) AS refcount FROM wasm_registry_v2 r WHERE r.sha256 = $1")
            .bind(sha256.as_slice()).fetch_optional(&self.pool).await.map_err(map_sqlx_error)?;
        row.map(registry_from_row).transpose()
    }

    async fn get_registry_entry_by_name(
        &self,
        name: &str,
    ) -> StorageResult<Option<WasmRegistryEntry>> {
        let row = sqlx::query("SELECT r.*, (SELECT COUNT(*) FROM plugin_chains_v2 c WHERE c.wasm_registry_id = r.id) + (SELECT COUNT(*) FROM upstream_spec_v1 u WHERE u.deleted_at IS NULL AND (u.warmup_dialect_plugin->>'wasm_registry_id')::uuid = r.id) + (SELECT COUNT(*) FROM default_principal_plugin_chains_v1 d WHERE d.wasm_registry_id = r.id) AS refcount FROM wasm_registry_v2 r WHERE r.name = $1")
            .bind(name)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        row.map(registry_from_row).transpose()
    }

    async fn get_registry_entry_by_id(&self, id: Uuid) -> StorageResult<Option<WasmRegistryEntry>> {
        let row = sqlx::query("SELECT r.*, (SELECT COUNT(*) FROM plugin_chains_v2 c WHERE c.wasm_registry_id = r.id) + (SELECT COUNT(*) FROM upstream_spec_v1 u WHERE u.deleted_at IS NULL AND (u.warmup_dialect_plugin->>'wasm_registry_id')::uuid = r.id) + (SELECT COUNT(*) FROM default_principal_plugin_chains_v1 d WHERE d.wasm_registry_id = r.id) AS refcount FROM wasm_registry_v2 r WHERE r.id = $1")
            .bind(id).fetch_optional(&self.pool).await.map_err(map_sqlx_error)?;
        row.map(registry_from_row).transpose()
    }

    async fn replace_wasm_entry(
        &self,
        blob: WasmBlob,
        input: WasmRegistryEntryInput,
        expected_revision: u64,
    ) -> StorageResult<WasmRegistryEntry> {
        validate_identifier("plugin.name", &input.name)?;
        if blob.size_bytes > MAX_WASM_BLOB_BYTES || blob.bytes.len() as u64 > MAX_WASM_BLOB_BYTES {
            return Err(StorageError::InvalidInput {
                field: "wasm_blob.bytes".to_owned(),
                reason: format!("blob exceeds 32 MiB: {} bytes", blob.size_bytes),
            });
        }

        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let current = registry_by_name_in_tx(&mut tx, &input.name)
            .await?
            .ok_or_else(|| conflict("unknown plugin registry entry"))?;
        if current.revision != expected_revision {
            return Err(StorageError::StalePluginRegistryRevision {
                current: current.revision,
            });
        }

        insert_blob_in_tx(&mut tx, &blob).await?;
        let supported_slots: Vec<String> = input
            .supported_slots
            .iter()
            .map(|slot| slot.as_str().to_owned())
            .collect();
        let uploaded_at =
            unix_secs_to_datetime(input.uploaded_at_unix_secs, "wasm_registry.uploaded_at")?;
        let result = sqlx::query("UPDATE wasm_registry_v2 SET sha256 = $1, plugin_version = $2, original_filename = $3, uploaded_at = $4, uploaded_by_admin_id = $5, revision = revision + 1, description = $6, usage = $7, hook_metadata = $8, supported_slots = $9 WHERE id = $10 AND revision = $11")
            .bind(blob.sha256.as_slice())
            .bind(&input.version)
            .bind(&input.original_filename)
            .bind(uploaded_at)
            .bind(input.uploaded_by_admin_id)
            .bind(&input.description)
            .bind(&input.usage)
            .bind(hook_metadata_to_json(&input.hook_metadata)?)
            .bind(&supported_slots)
            .bind(current.id)
            .bind(u64_to_i64(expected_revision, "wasm_registry.revision")?)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        if result.rows_affected() == 0 {
            return Err(StorageError::StalePluginRegistryRevision {
                current: current.revision,
            });
        }

        let attached_slots: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT slot FROM plugin_chains_v2 WHERE wasm_registry_id = $1",
        )
        .bind(current.id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        // Only a slot this replacement takes away: an entry that already lacked
        // it is blocked at runtime and must stay replaceable.
        if let Some(slot) = current.supported_slots.iter().find(|slot| {
            !input.supported_slots.contains(slot)
                && attached_slots
                    .iter()
                    .any(|attached| attached == slot.as_str())
        }) {
            return Err(StorageError::Conflict {
                message: format!(
                    "cannot remove slot `{}`: principals still use this plugin there; upload a build that keeps it, or detach the plugin first",
                    slot.as_str()
                ),
            });
        }

        let default_slots: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT slot FROM default_principal_plugin_chains_v1 WHERE wasm_registry_id = $1",
        )
        .bind(current.id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        for referenced_slot in default_slots {
            let Some(parsed_slot) = PluginSlotKind::parse(&referenced_slot) else {
                continue;
            };
            if !input.supported_slots.contains(&parsed_slot) {
                return Err(StorageError::Conflict {
                    message: format!(
                        "cannot remove slot `{}`: the default plugin chain still uses this plugin there; upload a build that keeps it, or detach the plugin first",
                        parsed_slot.as_str()
                    ),
                });
            }
        }

        sqlx::query("DELETE FROM wasm_blobs_v2 b WHERE b.sha256 = $1 AND NOT EXISTS (SELECT 1 FROM wasm_registry_v2 r WHERE r.sha256 = b.sha256)")
            .bind(current.sha256.as_slice())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        let entry = registry_by_id_in_tx(&mut tx, current.id)
            .await?
            .ok_or_else(|| conflict("updated plugin registry row disappeared"))?;
        sqlx::query("SELECT pg_notify('cclb_plugin_changed', $1)")
            .bind(entry.id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(entry)
    }

    async fn list_registry_references(&self, id: Uuid) -> StorageResult<WasmRegistryReferences> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let references = registry_references_in_tx(&mut tx, id).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(references)
    }

    async fn cascade_delete_registry_entry(
        &self,
        id: Uuid,
        expected_revision: u64,
        expected_references: WasmRegistryReferenceFingerprint,
    ) -> StorageResult<Option<WasmRegistryCascadeDelete>> {
        let mut tx = begin_repeatable_read(&self.pool).await?;
        let Some(entry) = registry_by_id_in_tx(&mut tx, id).await? else {
            tx.commit().await.map_err(map_sqlx_error)?;
            return Ok(None);
        };
        if entry.revision != expected_revision {
            return Err(StorageError::StalePluginRegistryRevision {
                current: entry.revision,
            });
        }
        let references = registry_references_in_tx(&mut tx, id).await?;
        if references.fingerprint != expected_references {
            return Err(StorageError::StalePluginRegistryReferences);
        }

        sqlx::query("DELETE FROM plugin_chains_v2 WHERE wasm_registry_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        sqlx::query("DELETE FROM default_principal_plugin_chains_v1 WHERE wasm_registry_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        sqlx::query("UPDATE upstream_spec_v1 SET warmup_dialect_plugin = NULL, spec_revision = spec_revision + 1, updated_at = NOW() WHERE deleted_at IS NULL AND (warmup_dialect_plugin->>'wasm_registry_id')::uuid = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        let result = sqlx::query("DELETE FROM wasm_registry_v2 WHERE id = $1 AND revision = $2")
            .bind(id)
            .bind(u64_to_i64(expected_revision, "wasm_registry.revision")?)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        if result.rows_affected() == 0 {
            return Err(StorageError::StalePluginRegistryRevision {
                current: entry.revision,
            });
        }
        sqlx::query("DELETE FROM wasm_blobs_v2 b WHERE b.sha256 = $1 AND NOT EXISTS (SELECT 1 FROM wasm_registry_v2 r WHERE r.sha256 = b.sha256)")
            .bind(entry.sha256.as_slice())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        notify_cascade_reference_changes(&mut tx, &references.references).await?;
        sqlx::query("SELECT pg_notify('cclb_plugin_changed', $1)")
            .bind(id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(Some(WasmRegistryCascadeDelete {
            entry,
            references: references.references,
        }))
    }

    async fn update_registry_label(
        &self,
        id: Uuid,
        expected_revision: u64,
        label: Option<String>,
    ) -> StorageResult<WasmRegistryEntry> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let current_revision: Option<i64> =
            sqlx::query_scalar("SELECT revision FROM wasm_registry_v2 WHERE id = $1 FOR UPDATE")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
        let current_revision =
            current_revision.ok_or_else(|| conflict("unknown plugin registry entry"))?;
        let current = i64_to_u64(current_revision, "wasm_registry.revision")?;
        if current != expected_revision {
            return Err(StorageError::StalePluginRegistryRevision { current });
        }
        let row = sqlx::query("UPDATE wasm_registry_v2 SET label=$1, revision=revision+1 WHERE id=$2 AND revision=$3 RETURNING *")
            .bind(label).bind(id).bind(u64_to_i64(expected_revision, "wasm_registry.revision")?)
            .fetch_optional(&mut *tx).await.map_err(map_sqlx_error)?;
        if row.is_none() {
            return Err(conflict("updated plugin registry row disappeared"));
        }
        let entry = registry_by_id_in_tx(&mut tx, id)
            .await?
            .ok_or_else(|| conflict("updated plugin registry row disappeared"))?;
        sqlx::query("SELECT pg_notify('cclb_plugin_changed', $1)")
            .bind(id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(entry)
    }

    async fn delete_registry_entry(
        &self,
        id: Uuid,
        expected_revision: u64,
    ) -> StorageResult<Option<WasmRegistryEntry>> {
        retry::with_retry_serialization(&retry::RetryPolicy::default(), || {
            delete_registry_entry_once(&self.pool, id, expected_revision)
        })
        .await
    }

    async fn decrement_blob_refcount_or_delete(&self, sha256: [u8; 32]) -> StorageResult<bool> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let referenced: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT sha256 FROM wasm_registry_v2 WHERE sha256 = $1 LIMIT 1")
                .bind(sha256.as_slice())
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
        let removed = if referenced.is_some() {
            false
        } else {
            let result = sqlx::query("DELETE FROM wasm_blobs_v2 WHERE sha256 = $1")
                .bind(sha256.as_slice())
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
            result.rows_affected() > 0
        };
        if removed {
            use std::fmt::Write as _;
            let mut sha_hex = String::with_capacity(64);
            for byte in sha256 {
                let _ = write!(sha_hex, "{byte:02x}");
            }
            sqlx::query("SELECT pg_notify('cclb_plugin_changed', $1)")
                .bind(sha_hex)
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
        }
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(removed)
    }

    async fn insert_chain_entry(
        &self,
        input: PluginChainEntryInput,
    ) -> StorageResult<PluginChainEntry> {
        cc_lb_storage_api::validate_plugin_chain_config(&input.config)?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let sha: Vec<u8> =
            sqlx::query_scalar("SELECT sha256 FROM wasm_registry_v2 WHERE id = $1 FOR UPDATE")
                .bind(input.wasm_registry_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx_error)?
                .ok_or_else(|| StorageError::PluginRegistryConflict {
                    message: "unknown plugin registry entry".to_owned(),
                })?;
        let blob_present: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT sha256 FROM wasm_blobs_v2 WHERE sha256 = $1")
                .bind(&sha)
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
        if blob_present.is_none() {
            return Err(StorageError::PluginRegistryConflict {
                message: "missing wasm blob".to_owned(),
            });
        }
        let principal_exists: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM principals_v1 WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
        )
        .bind(input.principal_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        if principal_exists.is_none() {
            return Err(StorageError::PrincipalNotFound {
                id: input.principal_id.to_string(),
            });
        }
        if is_singleton_slot(input.slot)
            && let Some(existing_entry_id) = sqlx::query_scalar::<_, Uuid>(
                "SELECT id FROM plugin_chains_v2 WHERE principal_id = $1 AND slot = $2 ORDER BY id ASC LIMIT 1",
            )
            .bind(input.principal_id)
            .bind(input.slot.as_str())
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
        {
            return Err(StorageError::PluginChainConflict {
                reason: PluginChainConflictReason::SlotIsSingleton { existing_entry_id },
            });
        }
        let id = Uuid::new_v4();
        let row = sqlx::query("INSERT INTO plugin_chains_v2 (id, principal_id, slot, order_value, wasm_registry_id, config, revision) VALUES ($1,$2,$3,$4,$5,$6,0) RETURNING *")
            .bind(id).bind(input.principal_id).bind(input.slot.as_str()).bind(input.order).bind(input.wasm_registry_id).bind(input.config)
            .fetch_one(&mut *tx).await.map_err(map_sqlx_error)?;
        sqlx::query("SELECT pg_notify('cclb_plugin_chain_changed', $1)")
            .bind(input.principal_id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        chain_from_row(row)
    }

    async fn list_chain_for_principal(
        &self,
        principal_id: Uuid,
        slot: PluginSlotKind,
    ) -> StorageResult<Vec<PluginChainEntry>> {
        let rows = sqlx::query("SELECT * FROM plugin_chains_v2 WHERE principal_id = $1 AND slot = $2 ORDER BY order_value ASC, id ASC")
            .bind(principal_id).bind(slot.as_str()).fetch_all(&self.pool).await.map_err(map_sqlx_error)?;
        rows.into_iter().map(chain_from_row).collect()
    }

    async fn list_chains_for_principals(
        &self,
        principal_ids: &[Uuid],
        slots: &[PluginSlotKind],
    ) -> StorageResult<Vec<PluginChainEntry>> {
        if principal_ids.is_empty() || slots.is_empty() {
            return Ok(Vec::new());
        }

        let slot_names = slots
            .iter()
            .map(|slot| slot.as_str().to_owned())
            .collect::<Vec<_>>();
        let rows = sqlx::query(
            "SELECT * FROM plugin_chains_v2 WHERE principal_id = ANY($1) AND slot = ANY($2) ORDER BY principal_id ASC, slot ASC, order_value ASC, id ASC",
        )
        .bind(principal_ids.to_vec())
        .bind(slot_names)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter().map(chain_from_row).collect()
    }

    async fn reorder_chain(
        &self,
        principal_id: Uuid,
        slot: PluginSlotKind,
        new_orders: Vec<(Uuid, i64, u64)>,
    ) -> StorageResult<Vec<PluginChainEntry>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let mut staged_orders = HashMap::with_capacity(new_orders.len());
        let mut staged_ids = Vec::with_capacity(new_orders.len());
        let mut staged_order_values = Vec::with_capacity(new_orders.len());
        let mut staged_revisions = Vec::with_capacity(new_orders.len());
        let mut seen_ids = HashSet::with_capacity(new_orders.len());
        for (id, order, expected_revision) in &new_orders {
            if !seen_ids.insert(*id) {
                return Err(StorageError::Conflict {
                    message: "duplicate_plugin_chain_entry".to_owned(),
                });
            }
            let row = sqlx::query("SELECT * FROM plugin_chains_v2 WHERE id = $1 FOR UPDATE")
                .bind(*id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
            let Some(row) = row else {
                return Err(StorageError::Conflict {
                    message: "unknown plugin chain entry".to_owned(),
                });
            };
            let entry = chain_from_row(row)?;
            if entry.principal_id != principal_id || entry.slot != slot {
                return Err(StorageError::Conflict {
                    message: "plugin chain entry is not in requested chain".to_owned(),
                });
            }
            if entry.revision != *expected_revision {
                return Err(StorageError::StalePluginChainRevision {
                    current: entry.revision,
                });
            }
            staged_orders.insert(*id, *order);
            staged_ids.push(*id);
            staged_order_values.push(*order);
            staged_revisions.push(u64_to_i64(*expected_revision, "plugin_chain.revision")?);
        }
        let rows = sqlx::query("SELECT * FROM plugin_chains_v2 WHERE principal_id = $1 AND slot = $2 ORDER BY order_value ASC, id ASC FOR UPDATE")
            .bind(principal_id)
            .bind(slot.as_str())
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        let mut entries = rows
            .into_iter()
            .map(chain_from_row)
            .collect::<StorageResult<Vec<_>>>()?;
        for entry in &mut entries {
            if let Some(order) = staged_orders.get(&entry.id) {
                entry.order = *order;
            }
        }
        entries.sort_by_key(|entry| (entry.order, entry.id));
        if entries
            .windows(2)
            .any(|pair| pair[1].order.checked_sub(pair[0].order).unwrap_or(i64::MAX) < 2)
        {
            return Err(StorageError::PluginChainConflict {
                reason: PluginChainConflictReason::InvalidOrderGap,
            });
        }
        if !staged_ids.is_empty() {
            let result = sqlx::query("UPDATE plugin_chains_v2 AS existing SET order_value = staged.order_value, revision = existing.revision + 1 FROM (SELECT * FROM UNNEST($1::uuid[], $2::bigint[], $3::bigint[]) AS staged(id, order_value, revision)) AS staged WHERE existing.id = staged.id AND existing.principal_id = $4 AND existing.slot = $5 AND existing.revision = staged.revision")
                .bind(&staged_ids)
                .bind(&staged_order_values)
                .bind(&staged_revisions)
                .bind(principal_id)
                .bind(slot.as_str())
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
            if result.rows_affected() != staged_ids.len() as u64 {
                return Err(StorageError::Conflict {
                    message: "stale or missing plugin chain revision".to_owned(),
                });
            }
            sqlx::query("SELECT pg_notify('cclb_plugin_chain_changed', $1)")
                .bind(principal_id.to_string())
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
        }
        let rows = sqlx::query("SELECT * FROM plugin_chains_v2 WHERE principal_id = $1 AND slot = $2 ORDER BY order_value ASC, id ASC")
            .bind(principal_id)
            .bind(slot.as_str())
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        rows.into_iter().map(chain_from_row).collect()
    }

    async fn delete_chain_entry(
        &self,
        id: Uuid,
        expected_revision: u64,
    ) -> StorageResult<Option<PluginChainEntry>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let Some(entry) = self.get_chain_in_tx(&mut tx, id).await? else {
            tx.commit().await.map_err(map_sqlx_error)?;
            return Ok(None);
        };
        if entry.revision != expected_revision {
            return Err(StorageError::StalePluginChainRevision {
                current: entry.revision,
            });
        }
        let result = sqlx::query("DELETE FROM plugin_chains_v2 WHERE id = $1 AND revision = $2")
            .bind(id)
            .bind(u64_to_i64(expected_revision, "plugin_chain.revision")?)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        if result.rows_affected() == 0 {
            return Err(StorageError::StalePluginChainRevision {
                current: entry.revision,
            });
        }
        sqlx::query("SELECT pg_notify('cclb_plugin_chain_changed', $1)")
            .bind(entry.principal_id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(Some(entry))
    }

    async fn insert_default_principal_chain_entry(
        &self,
        input: DefaultPrincipalPluginChainEntryInput,
    ) -> StorageResult<DefaultPrincipalPluginChainEntry> {
        insert_default_principal_chain_entry_impl(
            self,
            input.slot,
            input.wasm_registry_id,
            input.config,
            DefaultOrderSpec::Fixed(input.order),
        )
        .await
    }

    async fn insert_default_principal_chain_entry_at(
        &self,
        input: DefaultPrincipalPluginChainPositionInput,
    ) -> StorageResult<DefaultPrincipalPluginChainEntry> {
        insert_default_principal_chain_entry_impl(
            self,
            input.slot,
            input.wasm_registry_id,
            input.config,
            DefaultOrderSpec::Position(input.position),
        )
        .await
    }

    async fn replace_default_principal_shape(
        &self,
        input: ReplaceDefaultPrincipalShapeInput,
    ) -> StorageResult<Option<DefaultPrincipalPluginChainEntry>> {
        cc_lb_storage_api::validate_plugin_chain_config(&input.config)?;
        let expected = input.validated_expected()?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        // Acquire registry FOR UPDATE before the slot lock to match cascade_delete_registry_entry.
        if let Some(wasm_registry_id) = input.wasm_registry_id {
            verify_registry_and_blob_in_tx(&mut tx, wasm_registry_id, Some(PluginSlotKind::Shape))
                .await?;
        }
        lock_default_chain_slot(&mut tx, PluginSlotKind::Shape).await?;
        let existing_rows = sqlx::query(
            "SELECT * FROM default_principal_plugin_chains_v1 WHERE slot = $1 ORDER BY id ASC FOR UPDATE",
        )
        .bind(PluginSlotKind::Shape.as_str())
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let existing = existing_rows
            .into_iter()
            .map(default_chain_from_row)
            .collect::<StorageResult<Vec<_>>>()?;
        match expected {
            None => {
                if let Some(first) = existing.first() {
                    return Err(StorageError::PluginChainConflict {
                        reason: PluginChainConflictReason::SlotIsSingleton {
                            existing_entry_id: first.id,
                        },
                    });
                }
            }
            Some((exp_id, exp_rev)) => {
                let Some(first) = existing.first() else {
                    return Err(StorageError::Conflict {
                        message: "unknown default plugin chain entry".to_owned(),
                    });
                };
                let Some(matched) = existing.iter().find(|entry| entry.id == exp_id) else {
                    return Err(StorageError::PluginChainConflict {
                        reason: PluginChainConflictReason::SlotIsSingleton {
                            existing_entry_id: first.id,
                        },
                    });
                };
                if matched.revision != exp_rev {
                    return Err(StorageError::StalePluginChainRevision {
                        current: matched.revision,
                    });
                }
            }
        }
        sqlx::query("DELETE FROM default_principal_plugin_chains_v1 WHERE slot = $1")
            .bind(PluginSlotKind::Shape.as_str())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        let created = if let Some(wasm_registry_id) = input.wasm_registry_id {
            let id = Uuid::new_v4();
            let row = sqlx::query(
                "INSERT INTO default_principal_plugin_chains_v1 (id, slot, order_value, wasm_registry_id, config, revision) VALUES ($1,$2,$3,$4,$5,0) RETURNING *",
            )
            .bind(id)
            .bind(PluginSlotKind::Shape.as_str())
            .bind(sparse_order::STEP)
            .bind(wasm_registry_id)
            .bind(input.config)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
            Some(default_chain_from_row(row)?)
        } else {
            None
        };
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(created)
    }

    async fn list_default_principal_chain(
        &self,
        slot: PluginSlotKind,
    ) -> StorageResult<Vec<DefaultPrincipalPluginChainEntry>> {
        let rows = sqlx::query(
            "SELECT * FROM default_principal_plugin_chains_v1 WHERE slot = $1 ORDER BY order_value ASC, id ASC",
        )
        .bind(slot.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter().map(default_chain_from_row).collect()
    }

    async fn get_default_principal_chain_entry(
        &self,
        id: Uuid,
    ) -> StorageResult<Option<DefaultPrincipalPluginChainEntry>> {
        let row = sqlx::query("SELECT * FROM default_principal_plugin_chains_v1 WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        row.map(default_chain_from_row).transpose()
    }

    async fn reorder_default_principal_chain(
        &self,
        slot: PluginSlotKind,
        new_orders: Vec<(Uuid, i64, u64)>,
    ) -> StorageResult<Vec<DefaultPrincipalPluginChainEntry>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        lock_default_chain_slot(&mut tx, slot).await?;
        let rows = sqlx::query(
            "SELECT * FROM default_principal_plugin_chains_v1 WHERE slot = $1 ORDER BY id ASC FOR UPDATE",
        )
        .bind(slot.as_str())
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let mut entries = rows
            .into_iter()
            .map(default_chain_from_row)
            .collect::<StorageResult<Vec<_>>>()?;
        let locked_by_id: HashMap<Uuid, &DefaultPrincipalPluginChainEntry> =
            entries.iter().map(|entry| (entry.id, entry)).collect();
        let mut staged_orders = HashMap::with_capacity(new_orders.len());
        let mut staged_ids = Vec::with_capacity(new_orders.len());
        let mut staged_order_values = Vec::with_capacity(new_orders.len());
        let mut staged_revisions = Vec::with_capacity(new_orders.len());
        let mut seen_ids = HashSet::with_capacity(new_orders.len());
        for (id, order, expected_revision) in &new_orders {
            if !seen_ids.insert(*id) {
                return Err(StorageError::Conflict {
                    message: "duplicate_plugin_chain_entry".to_owned(),
                });
            }
            let Some(entry) = locked_by_id.get(id) else {
                let exists_other_slot: Option<String> = sqlx::query_scalar(
                    "SELECT slot FROM default_principal_plugin_chains_v1 WHERE id = $1",
                )
                .bind(*id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
                return Err(StorageError::Conflict {
                    message: if exists_other_slot.is_some() {
                        "default plugin chain entry is not in requested slot".to_owned()
                    } else {
                        "unknown default plugin chain entry".to_owned()
                    },
                });
            };
            if entry.revision != *expected_revision {
                return Err(StorageError::StalePluginChainRevision {
                    current: entry.revision,
                });
            }
            staged_orders.insert(*id, *order);
            staged_ids.push(*id);
            staged_order_values.push(*order);
            staged_revisions.push(u64_to_i64(
                *expected_revision,
                "default_principal_plugin_chain.revision",
            )?);
        }
        for entry in &mut entries {
            if let Some(order) = staged_orders.get(&entry.id) {
                entry.order = *order;
            }
        }
        entries.sort_by_key(|entry| (entry.order, entry.id));
        if entries
            .windows(2)
            .any(|pair| i128::from(pair[1].order) - i128::from(pair[0].order) < 2)
        {
            return Err(StorageError::PluginChainConflict {
                reason: PluginChainConflictReason::InvalidOrderGap,
            });
        }
        if !staged_ids.is_empty() {
            let result = sqlx::query(
                "UPDATE default_principal_plugin_chains_v1 AS existing SET order_value = staged.order_value, revision = existing.revision + 1, updated_at = NOW() FROM (SELECT * FROM UNNEST($1::uuid[], $2::bigint[], $3::bigint[]) AS staged(id, order_value, revision)) AS staged WHERE existing.id = staged.id AND existing.slot = $4 AND existing.revision = staged.revision",
            )
            .bind(&staged_ids)
            .bind(&staged_order_values)
            .bind(&staged_revisions)
            .bind(slot.as_str())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
            if result.rows_affected() != staged_ids.len() as u64 {
                return Err(StorageError::Conflict {
                    message: "stale or missing default plugin chain revision".to_owned(),
                });
            }
        }
        let rows = sqlx::query(
            "SELECT * FROM default_principal_plugin_chains_v1 WHERE slot = $1 ORDER BY order_value ASC, id ASC",
        )
        .bind(slot.as_str())
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        rows.into_iter().map(default_chain_from_row).collect()
    }

    async fn delete_default_principal_chain_entry(
        &self,
        id: Uuid,
        expected_revision: u64,
    ) -> StorageResult<Option<DefaultPrincipalPluginChainEntry>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let Some(row) = sqlx::query(
            "SELECT * FROM default_principal_plugin_chains_v1 WHERE id = $1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        else {
            tx.commit().await.map_err(map_sqlx_error)?;
            return Ok(None);
        };
        let entry = default_chain_from_row(row)?;
        if entry.revision != expected_revision {
            return Err(StorageError::StalePluginChainRevision {
                current: entry.revision,
            });
        }
        let result = sqlx::query(
            "DELETE FROM default_principal_plugin_chains_v1 WHERE id = $1 AND revision = $2",
        )
        .bind(id)
        .bind(u64_to_i64(
            expected_revision,
            "default_principal_plugin_chain.revision",
        )?)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        if result.rows_affected() == 0 {
            return Err(StorageError::StalePluginChainRevision {
                current: entry.revision,
            });
        }
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(Some(entry))
    }
}

impl PostgresStorage {
    async fn registry_by_sha_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        sha256: [u8; 32],
    ) -> StorageResult<Option<WasmRegistryEntry>> {
        let row = sqlx::query("SELECT r.*, (SELECT COUNT(*) FROM plugin_chains_v2 c WHERE c.wasm_registry_id = r.id) + (SELECT COUNT(*) FROM upstream_spec_v1 u WHERE u.deleted_at IS NULL AND (u.warmup_dialect_plugin->>'wasm_registry_id')::uuid = r.id) + (SELECT COUNT(*) FROM default_principal_plugin_chains_v1 d WHERE d.wasm_registry_id = r.id) AS refcount FROM wasm_registry_v2 r WHERE r.sha256 = $1 FOR UPDATE")
            .bind(sha256.as_slice())
            .fetch_optional(&mut **tx)
            .await
            .map_err(map_sqlx_error)?;
        row.map(registry_from_row).transpose()
    }

    async fn get_chain_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        id: Uuid,
    ) -> StorageResult<Option<PluginChainEntry>> {
        let row = sqlx::query("SELECT * FROM plugin_chains_v2 WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(map_sqlx_error)?;
        row.map(chain_from_row).transpose()
    }
}

async fn registry_by_name_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    name: &str,
) -> StorageResult<Option<WasmRegistryEntry>> {
    let row = sqlx::query("SELECT r.*, (SELECT COUNT(*) FROM plugin_chains_v2 c WHERE c.wasm_registry_id = r.id) + (SELECT COUNT(*) FROM upstream_spec_v1 u WHERE u.deleted_at IS NULL AND (u.warmup_dialect_plugin->>'wasm_registry_id')::uuid = r.id) + (SELECT COUNT(*) FROM default_principal_plugin_chains_v1 d WHERE d.wasm_registry_id = r.id) AS refcount FROM wasm_registry_v2 r WHERE r.name = $1 FOR UPDATE")
        .bind(name)
        .fetch_optional(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
    row.map(registry_from_row).transpose()
}

async fn registry_by_id_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
) -> StorageResult<Option<WasmRegistryEntry>> {
    let row = sqlx::query("SELECT r.*, (SELECT COUNT(*) FROM plugin_chains_v2 c WHERE c.wasm_registry_id = r.id) + (SELECT COUNT(*) FROM upstream_spec_v1 u WHERE u.deleted_at IS NULL AND (u.warmup_dialect_plugin->>'wasm_registry_id')::uuid = r.id) + (SELECT COUNT(*) FROM default_principal_plugin_chains_v1 d WHERE d.wasm_registry_id = r.id) AS refcount FROM wasm_registry_v2 r WHERE r.id = $1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
    row.map(registry_from_row).transpose()
}

async fn registry_references_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    registry_id: Uuid,
) -> StorageResult<WasmRegistryReferences> {
    let chain_rows = sqlx::query("SELECT c.id AS chain_entry_id, c.principal_id, p.name AS principal_name, c.slot, c.revision FROM plugin_chains_v2 c JOIN principals_v1 p ON p.id = c.principal_id WHERE c.wasm_registry_id = $1 ORDER BY c.id ASC FOR UPDATE OF c")
        .bind(registry_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
    let mut references = Vec::with_capacity(chain_rows.len());
    for row in chain_rows {
        let slot = row.try_get::<String, _>("slot").map_err(map_sqlx_error)?;
        references.push(WasmRegistryReference::PluginChain {
            chain_entry_id: row.try_get("chain_entry_id").map_err(map_sqlx_error)?,
            principal_id: row.try_get("principal_id").map_err(map_sqlx_error)?,
            principal_name: row.try_get("principal_name").map_err(map_sqlx_error)?,
            slot: PluginSlotKind::parse(&slot).ok_or_else(|| StorageError::Corrupted {
                message: "invalid plugin slot".to_owned(),
            })?,
            revision: i64_to_u64(
                row.try_get("revision").map_err(map_sqlx_error)?,
                "plugin_chain.revision",
            )?,
        });
    }

    let upstream_rows = sqlx::query("SELECT id, name, spec_revision AS revision FROM upstream_spec_v1 WHERE deleted_at IS NULL AND (warmup_dialect_plugin->>'wasm_registry_id')::uuid = $1 ORDER BY id ASC FOR UPDATE")
        .bind(registry_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
    references.reserve(upstream_rows.len());
    for row in upstream_rows {
        references.push(WasmRegistryReference::UpstreamWarmupDialect {
            upstream_id: row.try_get("id").map_err(map_sqlx_error)?,
            upstream_name: row.try_get("name").map_err(map_sqlx_error)?,
            revision: i64_to_u64(
                row.try_get("revision").map_err(map_sqlx_error)?,
                "upstream.spec_revision",
            )?,
        });
    }

    let default_rows = sqlx::query("SELECT id AS chain_entry_id, slot, revision FROM default_principal_plugin_chains_v1 WHERE wasm_registry_id = $1 ORDER BY id ASC FOR UPDATE")
        .bind(registry_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
    references.reserve(default_rows.len());
    for row in default_rows {
        let slot = row.try_get::<String, _>("slot").map_err(map_sqlx_error)?;
        references.push(WasmRegistryReference::DefaultPrincipalPluginChain {
            chain_entry_id: row.try_get("chain_entry_id").map_err(map_sqlx_error)?,
            slot: PluginSlotKind::parse(&slot).ok_or_else(|| StorageError::Corrupted {
                message: "invalid plugin slot".to_owned(),
            })?,
            revision: i64_to_u64(
                row.try_get("revision").map_err(map_sqlx_error)?,
                "default_principal_plugin_chain.revision",
            )?,
        });
    }
    Ok(WasmRegistryReferences::from_references(references))
}

async fn notify_cascade_reference_changes(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    references: &[WasmRegistryReference],
) -> StorageResult<()> {
    let mut principals = HashSet::new();
    for reference in references {
        match reference {
            WasmRegistryReference::PluginChain { principal_id, .. } => {
                principals.insert(*principal_id);
            }
            WasmRegistryReference::UpstreamWarmupDialect { upstream_id, .. } => {
                sqlx::query("SELECT pg_notify('cclb_upstream_changed', $1)")
                    .bind(upstream_id.to_string())
                    .execute(&mut **tx)
                    .await
                    .map_err(map_sqlx_error)?;
            }
            WasmRegistryReference::DefaultPrincipalPluginChain { .. } => {}
        }
    }
    for principal_id in principals {
        sqlx::query("SELECT pg_notify('cclb_plugin_chain_changed', $1)")
            .bind(principal_id.to_string())
            .execute(&mut **tx)
            .await
            .map_err(map_sqlx_error)?;
    }
    Ok(())
}

async fn insert_blob_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    blob: &WasmBlob,
) -> StorageResult<bool> {
    let inserted = sqlx::query_scalar::<_, Vec<u8>>("INSERT INTO wasm_blobs_v2 (sha256, bytes, size_bytes, created_at) VALUES ($1, $2, $3, NOW()) ON CONFLICT (sha256) DO NOTHING RETURNING sha256")
        .bind(blob.sha256.as_slice())
        .bind(blob.bytes.as_slice())
        .bind(u64_to_i64(blob.size_bytes, "wasm_blob.size_bytes")?)
        .fetch_optional(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
    Ok(inserted.is_some())
}

async fn insert_registry_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    sha256: [u8; 32],
    input: &WasmRegistryEntryInput,
    uploaded_at: DateTime<Utc>,
) -> StorageResult<Option<WasmRegistryEntry>> {
    let supported_slots: Vec<String> = input
        .supported_slots
        .iter()
        .map(|slot| slot.as_str().to_owned())
        .collect();
    let row = sqlx::query("INSERT INTO wasm_registry_v2 (id, sha256, name, plugin_version, original_filename, label, uploaded_at, uploaded_by_admin_id, revision, description, usage, hook_metadata, supported_slots) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 0, $9, $10, $11, $12) ON CONFLICT (sha256) DO NOTHING RETURNING id, sha256, name, plugin_version, original_filename, label, uploaded_at, uploaded_by_admin_id, 0::BIGINT AS refcount, revision, description, usage, hook_metadata, supported_slots")
        .bind(id)
        .bind(sha256.as_slice())
        .bind(&input.name)
        .bind(&input.version)
        .bind(&input.original_filename)
        .bind(&input.label)
        .bind(uploaded_at)
        .bind(input.uploaded_by_admin_id)
        .bind(&input.description)
        .bind(&input.usage)
        .bind(hook_metadata_to_json(&input.hook_metadata)?)
        .bind(&supported_slots)
        .fetch_optional(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
    row.map(registry_from_row).transpose()
}

async fn delete_registry_entry_once(
    pool: &sqlx::PgPool,
    id: Uuid,
    expected_revision: u64,
) -> StorageResult<Option<WasmRegistryEntry>> {
    let mut tx = begin_repeatable_read(pool).await?;
    let row = sqlx::query("SELECT r.*, (SELECT COUNT(*) FROM plugin_chains_v2 c WHERE c.wasm_registry_id = r.id) + (SELECT COUNT(*) FROM upstream_spec_v1 u WHERE u.deleted_at IS NULL AND (u.warmup_dialect_plugin->>'wasm_registry_id')::uuid = r.id) + (SELECT COUNT(*) FROM default_principal_plugin_chains_v1 d WHERE d.wasm_registry_id = r.id) AS refcount FROM wasm_registry_v2 r WHERE r.id = $1 FOR UPDATE")
        .bind(id).fetch_optional(&mut *tx).await.map_err(map_sqlx_error)?;
    let Some(row) = row else {
        tx.commit().await.map_err(map_sqlx_error)?;
        return Ok(None);
    };
    let entry = registry_from_row(row)?;
    if entry.revision != expected_revision {
        return Err(StorageError::StalePluginRegistryRevision {
            current: entry.revision,
        });
    }
    if let Some(chain_id) = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM plugin_chains_v2 WHERE wasm_registry_id = $1 LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx_error)?
    {
        return Err(StorageError::PluginRegistryReferenced {
            id: chain_id.to_string(),
        });
    }
    if let Some(upstream_id) = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM upstream_spec_v1 WHERE deleted_at IS NULL AND (warmup_dialect_plugin->>'wasm_registry_id')::uuid = $1 LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx_error)?
    {
        return Err(StorageError::PluginRegistryReferenced {
            id: upstream_id.to_string(),
        });
    }
    if let Some(default_chain_id) = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM default_principal_plugin_chains_v1 WHERE wasm_registry_id = $1 LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx_error)?
    {
        return Err(StorageError::PluginRegistryReferenced {
            id: default_chain_id.to_string(),
        });
    }
    let result = sqlx::query("DELETE FROM wasm_registry_v2 WHERE id = $1 AND revision = $2")
        .bind(id)
        .bind(u64_to_i64(expected_revision, "wasm_registry.revision")?)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
    if result.rows_affected() == 0 {
        return Err(StorageError::StalePluginRegistryRevision {
            current: entry.revision,
        });
    }
    sqlx::query("DELETE FROM wasm_blobs_v2 b WHERE b.sha256 = $1 AND NOT EXISTS (SELECT 1 FROM wasm_registry_v2 r WHERE r.sha256 = b.sha256)")
        .bind(entry.sha256.as_slice())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
    sqlx::query("SELECT pg_notify('cclb_plugin_changed', $1)")
        .bind(id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
    tx.commit().await.map_err(map_sqlx_error)?;
    Ok(Some(entry))
}

async fn begin_repeatable_read(
    pool: &sqlx::PgPool,
) -> StorageResult<sqlx::Transaction<'_, sqlx::Postgres>> {
    let mut tx = pool.begin().await.map_err(map_sqlx_error)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
    Ok(tx)
}

fn registry_from_row(row: sqlx::postgres::PgRow) -> StorageResult<WasmRegistryEntry> {
    let id = row.try_get("id").map_err(map_sqlx_error)?;
    let refcount = row.try_get("refcount").map_err(map_sqlx_error)?;
    if id == BUILTIN_SUBSCRIPTION_PREFERENCE_ID {
        return Ok(WasmRegistryEntry::builtin_subscription_preference(refcount));
    }

    let uploaded_at: DateTime<Utc> = row.try_get("uploaded_at").map_err(map_sqlx_error)?;
    Ok(WasmRegistryEntry {
        id,
        sha256: sha_to_array(
            &row.try_get::<Vec<u8>, _>("sha256")
                .map_err(map_sqlx_error)?,
        )?,
        name: row.try_get("name").map_err(map_sqlx_error)?,
        version: row.try_get("plugin_version").map_err(map_sqlx_error)?,
        original_filename: row.try_get("original_filename").map_err(map_sqlx_error)?,
        label: row.try_get("label").map_err(map_sqlx_error)?,
        uploaded_at_unix_secs: datetime_to_unix_secs(uploaded_at, "wasm_registry.uploaded_at")?,
        uploaded_by_admin_id: row
            .try_get("uploaded_by_admin_id")
            .map_err(map_sqlx_error)?,
        refcount,
        revision: i64_to_u64(
            row.try_get("revision").map_err(map_sqlx_error)?,
            "wasm_registry.revision",
        )?,
        kind: "filter".to_owned(),
        description: row.try_get("description").map_err(map_sqlx_error)?,
        usage: row.try_get("usage").map_err(map_sqlx_error)?,
        hook_metadata: hook_metadata_from_json(
            &row.try_get::<String, _>("hook_metadata")
                .map_err(map_sqlx_error)?,
        )?,
        is_builtin: false,
        metadata: None,
        supported_slots: row
            .try_get::<Vec<String>, _>("supported_slots")
            .map_err(map_sqlx_error)?
            .into_iter()
            .filter_map(|s| PluginSlotKind::parse(&s))
            .collect(),
    })
}

fn same_wasm_entry_metadata(existing: &WasmRegistryEntry, input: &WasmRegistryEntryInput) -> bool {
    existing.name == input.name
        && existing.version == input.version
        && existing.original_filename == input.original_filename
        && existing.label == input.label
        && existing.description == input.description
        && existing.usage == input.usage
        && existing.hook_metadata == input.hook_metadata
        && existing.supported_slots == input.supported_slots
}

fn is_singleton_slot(slot: PluginSlotKind) -> bool {
    matches!(slot, PluginSlotKind::Shape)
}

fn default_chain_from_row(
    row: sqlx::postgres::PgRow,
) -> StorageResult<DefaultPrincipalPluginChainEntry> {
    Ok(DefaultPrincipalPluginChainEntry {
        id: row.try_get("id").map_err(map_sqlx_error)?,
        slot: PluginSlotKind::parse(
            row.try_get::<String, _>("slot")
                .map_err(map_sqlx_error)?
                .as_str(),
        )
        .ok_or_else(|| StorageError::Corrupted {
            message: "invalid plugin slot".to_owned(),
        })?,
        order: row.try_get("order_value").map_err(map_sqlx_error)?,
        wasm_registry_id: row.try_get("wasm_registry_id").map_err(map_sqlx_error)?,
        config: row.try_get::<Value, _>("config").map_err(map_sqlx_error)?,
        revision: i64_to_u64(
            row.try_get("revision").map_err(map_sqlx_error)?,
            "default_principal_plugin_chain.revision",
        )?,
    })
}

enum DefaultOrderSpec {
    Fixed(i64),
    Position(Option<ChainInsertPosition>),
}

async fn lock_default_chain_slot(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    slot: PluginSlotKind,
) -> StorageResult<()> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtext('default_principal_plugin_chains_v1:' || $1))",
    )
    .bind(slot.as_str())
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    Ok(())
}

async fn verify_registry_and_blob_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    wasm_registry_id: Uuid,
    required_slot: Option<PluginSlotKind>,
) -> StorageResult<()> {
    let row = sqlx::query(
        "SELECT sha256, supported_slots FROM wasm_registry_v2 WHERE id = $1 FOR UPDATE",
    )
    .bind(wasm_registry_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_sqlx_error)?
    .ok_or_else(|| StorageError::PluginRegistryNotFound {
        id: wasm_registry_id,
    })?;
    let sha: Vec<u8> = row.try_get("sha256").map_err(map_sqlx_error)?;
    let supported_slots: Vec<String> = row.try_get("supported_slots").map_err(map_sqlx_error)?;
    if let Some(slot) = required_slot
        && !supported_slots.iter().any(|s| s == slot.as_str())
    {
        return Err(StorageError::PluginChainConflict {
            reason: PluginChainConflictReason::UnsupportedSlot,
        });
    }
    let blob_present: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT sha256 FROM wasm_blobs_v2 WHERE sha256 = $1")
            .bind(&sha)
            .fetch_optional(&mut **tx)
            .await
            .map_err(map_sqlx_error)?;
    if blob_present.is_none() {
        return Err(StorageError::PluginRegistryConflict {
            message: "missing wasm blob".to_owned(),
        });
    }
    Ok(())
}

async fn insert_default_principal_chain_entry_impl(
    storage: &PostgresStorage,
    slot: PluginSlotKind,
    wasm_registry_id: Uuid,
    config: Value,
    order_spec: DefaultOrderSpec,
) -> StorageResult<DefaultPrincipalPluginChainEntry> {
    cc_lb_storage_api::validate_plugin_chain_config(&config)?;
    let mut tx = storage.pool.begin().await.map_err(map_sqlx_error)?;
    // Lock wasm_registry_v2 BEFORE acquiring the slot advisory lock to preserve global lock order.
    verify_registry_and_blob_in_tx(&mut tx, wasm_registry_id, Some(slot)).await?;
    lock_default_chain_slot(&mut tx, slot).await?;
    if is_singleton_slot(slot)
        && let Some(existing_entry_id) = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM default_principal_plugin_chains_v1 WHERE slot = $1 ORDER BY id ASC LIMIT 1",
        )
        .bind(slot.as_str())
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
    {
        return Err(StorageError::PluginChainConflict {
            reason: PluginChainConflictReason::SlotIsSingleton { existing_entry_id },
        });
    }
    let locked_rows = sqlx::query(
        "SELECT id, order_value, wasm_registry_id FROM default_principal_plugin_chains_v1 WHERE slot = $1 ORDER BY id ASC FOR UPDATE",
    )
    .bind(slot.as_str())
    .fetch_all(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;
    if slot == PluginSlotKind::Router {
        if wasm_registry_id == BUILTIN_SUBSCRIPTION_PREFERENCE_ID {
            for row in &locked_rows {
                let row_reg_id: Uuid = row.try_get("wasm_registry_id").map_err(map_sqlx_error)?;
                if row_reg_id == BUILTIN_SUBSCRIPTION_PREFERENCE_ID {
                    let existing_entry_id: Uuid = row.try_get("id").map_err(map_sqlx_error)?;
                    return Err(StorageError::PluginChainConflict {
                        reason: PluginChainConflictReason::DuplicateBuiltinEntry {
                            existing_entry_id,
                        },
                    });
                }
            }
        } else {
            let mut depth = 0usize;
            for row in &locked_rows {
                let row_reg_id: Uuid = row.try_get("wasm_registry_id").map_err(map_sqlx_error)?;
                if row_reg_id != BUILTIN_SUBSCRIPTION_PREFERENCE_ID {
                    depth += 1;
                }
            }
            if depth >= MAX_ROUTER_CHAIN_DEPTH {
                return Err(StorageError::PluginChainConflict {
                    reason: PluginChainConflictReason::RouterDepthExceeded {
                        max_depth: MAX_ROUTER_CHAIN_DEPTH,
                    },
                });
            }
        }
    }
    let order = match order_spec {
        DefaultOrderSpec::Fixed(order) => order,
        DefaultOrderSpec::Position(position) => {
            let mut pairs = Vec::with_capacity(locked_rows.len());
            for row in locked_rows {
                pairs.push((
                    row.try_get::<Uuid, _>("id").map_err(map_sqlx_error)?,
                    row.try_get::<i64, _>("order_value")
                        .map_err(map_sqlx_error)?,
                ));
            }
            pairs.sort_by_key(|(id, order)| (*order, *id));
            sparse_order::compute_insert_order(&pairs, position.as_ref())?
        }
    };
    let id = Uuid::new_v4();
    let row = sqlx::query(
        "INSERT INTO default_principal_plugin_chains_v1 (id, slot, order_value, wasm_registry_id, config, revision) VALUES ($1,$2,$3,$4,$5,0) RETURNING *",
    )
    .bind(id)
    .bind(slot.as_str())
    .bind(order)
    .bind(wasm_registry_id)
    .bind(config)
    .fetch_one(&mut *tx)
    .await;
    let row = match row {
        Ok(row) => row,
        Err(err)
            if is_singleton_slot(slot)
                && err.as_database_error().and_then(|db| db.code()).as_deref() == Some("23505") =>
        {
            drop(tx);
            if let Ok(Some(existing_entry_id)) = sqlx::query_scalar::<_, Uuid>(
                "SELECT id FROM default_principal_plugin_chains_v1 WHERE slot = $1 ORDER BY id ASC LIMIT 1",
            )
            .bind(slot.as_str())
            .fetch_optional(&storage.pool)
            .await
            {
                return Err(StorageError::PluginChainConflict {
                    reason: PluginChainConflictReason::SlotIsSingleton { existing_entry_id },
                });
            }
            return Err(map_sqlx_error(err));
        }
        Err(err) => return Err(map_sqlx_error(err)),
    };
    tx.commit().await.map_err(map_sqlx_error)?;
    default_chain_from_row(row)
}

pub(crate) async fn seed_default_principal_chains_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    principal_id: Uuid,
) -> StorageResult<()> {
    const MAX_TEMPLATE_SNAPSHOT_ATTEMPTS: usize = 16;
    sqlx::query("SAVEPOINT cclb_seed_default_chain")
        .execute(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
    let mut parsed_rows = Vec::new();
    let mut resolved = false;
    for _ in 0..MAX_TEMPLATE_SNAPSHOT_ATTEMPTS {
        let mut registry_ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT wasm_registry_id FROM default_principal_plugin_chains_v1 ORDER BY wasm_registry_id ASC",
        )
        .fetch_all(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
        if registry_ids.is_empty() {
            sqlx::query("RELEASE SAVEPOINT cclb_seed_default_chain")
                .execute(&mut **tx)
                .await
                .map_err(map_sqlx_error)?;
            return Ok(());
        }
        registry_ids.sort_unstable();
        registry_ids.dedup();

        // Lock candidate wasm_registry_v2 rows in ascending UUID order so concurrent
        // cascade deletions serialize behind this attempt and cannot vanish before INSERT.
        let locked_registry_ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM wasm_registry_v2 WHERE id = ANY($1) ORDER BY id ASC FOR SHARE",
        )
        .bind(&registry_ids)
        .fetch_all(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
        if locked_registry_ids.len() != registry_ids.len() {
            sqlx::query("ROLLBACK TO SAVEPOINT cclb_seed_default_chain")
                .execute(&mut **tx)
                .await
                .map_err(map_sqlx_error)?;
            continue;
        }

        // Ordinary non-locking MVCC SELECT: guaranteed to read one atomic committed snapshot
        // without EPQ partial re-evaluation or locking default_principal_plugin_chains_v1.
        let verified_rows = sqlx::query(
            "SELECT id, slot, order_value, wasm_registry_id, config FROM default_principal_plugin_chains_v1 ORDER BY slot ASC, order_value ASC, id ASC",
        )
        .fetch_all(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
        let mut all_covered = true;
        let mut candidate_rows = Vec::with_capacity(verified_rows.len());
        for row in verified_rows {
            let id: Uuid = row.try_get("id").map_err(map_sqlx_error)?;
            let slot: String = row.try_get("slot").map_err(map_sqlx_error)?;
            let order_value: i64 = row.try_get("order_value").map_err(map_sqlx_error)?;
            let wasm_registry_id: Uuid = row.try_get("wasm_registry_id").map_err(map_sqlx_error)?;
            let config: Value = row.try_get("config").map_err(map_sqlx_error)?;
            if registry_ids.binary_search(&wasm_registry_id).is_err() {
                all_covered = false;
                break;
            }
            candidate_rows.push((id, slot, order_value, wasm_registry_id, config));
        }
        if !all_covered {
            sqlx::query("ROLLBACK TO SAVEPOINT cclb_seed_default_chain")
                .execute(&mut **tx)
                .await
                .map_err(map_sqlx_error)?;
            continue;
        }
        sqlx::query("RELEASE SAVEPOINT cclb_seed_default_chain")
            .execute(&mut **tx)
            .await
            .map_err(map_sqlx_error)?;
        if candidate_rows.is_empty() {
            return Ok(());
        }
        parsed_rows = candidate_rows;
        resolved = true;
        break;
    }
    if !resolved {
        sqlx::query("RELEASE SAVEPOINT cclb_seed_default_chain")
            .execute(&mut **tx)
            .await
            .map_err(map_sqlx_error)?;
        return Err(conflict(
            "default principal plugin chain template changed concurrently during provisioning",
        ));
    }
    parsed_rows.sort_by(|a, b| (a.1.as_str(), a.2, a.0).cmp(&(b.1.as_str(), b.2, b.0)));
    let mut idx = 0;
    while idx < parsed_rows.len() {
        let slot_name = &parsed_rows[idx].1;
        let mut end = idx + 1;
        while end < parsed_rows.len() && &parsed_rows[end].1 == slot_name {
            end += 1;
        }
        let slot_orders: Vec<i64> = parsed_rows[idx..end].iter().map(|r| r.2).collect();
        let normalized_orders = sparse_order::normalize_copied_chain_orders(&slot_orders);
        for ((_, slot, _, wasm_registry_id, config), effective_order) in
            parsed_rows[idx..end].iter().zip(normalized_orders)
        {
            sqlx::query(
                "INSERT INTO plugin_chains_v2 (id, principal_id, slot, order_value, wasm_registry_id, config, revision) VALUES ($1, $2, $3, $4, $5, $6, 0)",
            )
            .bind(Uuid::new_v4())
            .bind(principal_id)
            .bind(slot)
            .bind(effective_order)
            .bind(wasm_registry_id)
            .bind(config)
            .execute(&mut **tx)
            .await
            .map_err(map_sqlx_error)?;
        }
        idx = end;
    }
    sqlx::query("SELECT pg_notify('cclb_plugin_chain_changed', $1)")
        .bind(principal_id.to_string())
        .execute(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
    Ok(())
}

fn chain_from_row(row: sqlx::postgres::PgRow) -> StorageResult<PluginChainEntry> {
    Ok(PluginChainEntry {
        id: row.try_get("id").map_err(map_sqlx_error)?,
        principal_id: row.try_get("principal_id").map_err(map_sqlx_error)?,
        slot: PluginSlotKind::parse(
            row.try_get::<String, _>("slot")
                .map_err(map_sqlx_error)?
                .as_str(),
        )
        .ok_or_else(|| StorageError::Corrupted {
            message: "invalid plugin slot".to_owned(),
        })?,
        order: row.try_get("order_value").map_err(map_sqlx_error)?,
        wasm_registry_id: row.try_get("wasm_registry_id").map_err(map_sqlx_error)?,
        config: row.try_get::<Value, _>("config").map_err(map_sqlx_error)?,
        revision: i64_to_u64(
            row.try_get("revision").map_err(map_sqlx_error)?,
            "plugin_chain.revision",
        )?,
    })
}

fn hook_metadata_to_json(metadata: &BTreeMap<String, HookMetadata>) -> StorageResult<String> {
    serde_json::to_string(metadata).map_err(StorageError::from)
}

fn hook_metadata_from_json(value: &str) -> StorageResult<BTreeMap<String, HookMetadata>> {
    serde_json::from_str(value).map_err(StorageError::from)
}

fn sha_to_array(bytes: &[u8]) -> StorageResult<[u8; 32]> {
    <[u8; 32]>::try_from(bytes).map_err(|_| StorageError::Corrupted {
        message: "sha256 must be 32 bytes".to_owned(),
    })
}
