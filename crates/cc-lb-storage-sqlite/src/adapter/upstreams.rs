use async_trait::async_trait;
use cc_lb_aead::EncryptedOAuthTokens;
use cc_lb_clock::{Clock, unix_secs};
use cc_lb_storage_api::upstream::{
    CredentialKind, CredentialMode, OAuthRefreshFence, UpstreamKind, UpstreamLinkRecord,
    UpstreamLinkRelation, UpstreamStatusUpdate, UpstreamWarmupDialectPlugin, UpstreamWifCreate,
    WIF_RECONFIGURATION_REQUIRED, WifConfig, canonical_wif_config_hash, canonical_wif_config_json,
    credential_failure_is_terminal_for_mode, has_sticky_credential_failure_for_mode,
};
use cc_lb_storage_api::upstream_subscription_quota::XAI_QUOTA_HISTORY_BOUNDARY_ID;
use cc_lb_storage_api::{
    ChangeChannel, OAuthTokensCreate, StorageError, StorageResult, UpstreamCreate, UpstreamRecord,
    UpstreamStore, UpstreamUpdate, validate_identifier,
};
use sqlx::{Column, Row, Sqlite, SqlitePool, Transaction, sqlite::SqliteRow};
use uuid::Uuid;

use super::notifier::publish_change;
use super::upstream_api_key::{
    reset_api_key_poll_state_in_tx, set_openai_reporting_scope_in_tx, write_api_key_access_in_tx,
};
use super::upstream_subscription_quota::reset_current_oauth_quota_in_tx;
use crate::{SqliteStorage, map_sqlx_error};

macro_rules! split_upstream_columns {
    () => {
        "spec.id, spec.name, spec.kind, spec.credential_mode, spec.base_url, spec.enabled, token.oauth_credentials_ciphertext AS oauth_credentials, secret.api_key_ciphertext, status.last_apply_error, status.last_apply_at, spec.deleted_at, spec.spec_revision AS revision, spec.billing_identity_revision, spec.wif_auth_revision, spec.owner_epoch, COALESCE(token.oauth_token_generation, 0) AS oauth_token_generation, COALESCE(token.never_refresh, 0) AS oauth_never_refresh, spec.created_at, spec.updated_at, spec.warmup_enabled, status.last_warmup_at, spec.warmup_dialect_plugin, spec.workspace_id, spec.vertex_project_id, spec.vertex_location, spec.vertex_api_version, spec.vertex_express, spec.vertex_credential_type, spec.vertex_quota_project_id, spec.vertex_fallback_locations, wif.config_json AS wif_config_json, wif.config_hash AS wif_config_hash"
    };
}

macro_rules! split_upstream_joins {
    () => {
        " FROM upstream_spec_v1 spec LEFT JOIN upstream_api_key_secret_v1 secret ON secret.upstream_id = spec.id LEFT JOIN upstream_oauth_token_v1 token ON token.upstream_id = spec.id LEFT JOIN upstream_status_v1 status ON status.upstream_id = spec.id LEFT JOIN upstream_wif_config_v1 wif ON wif.upstream_id = spec.id "
    };
}

pub(crate) use split_upstream_columns;
pub(crate) use split_upstream_joins;

#[async_trait]
impl UpstreamStore for SqliteStorage {
    async fn create(&self, create: UpstreamCreate) -> StorageResult<UpstreamRecord> {
        validate_identifier("upstream.name", &create.name)?;
        create_split(self, create).await
    }

    async fn create_wif(&self, create: UpstreamWifCreate) -> StorageResult<UpstreamRecord> {
        validate_identifier("upstream.name", &create.name)?;
        create_split_wif(self, create).await
    }

    async fn set_wif_credential(
        &self,
        id: Uuid,
        expected_revision: u64,
        wif_config: WifConfig,
    ) -> StorageResult<UpstreamRecord> {
        set_split_wif_credential(
            self,
            id,
            expected_revision,
            wif_config,
            cc_lb_storage_api::WifCredentialWriteOptions::default(),
        )
        .await
    }

    async fn set_wif_credential_with_options(
        &self,
        id: Uuid,
        expected_revision: u64,
        wif_config: WifConfig,
        options: cc_lb_storage_api::WifCredentialWriteOptions,
    ) -> StorageResult<UpstreamRecord> {
        set_split_wif_credential(self, id, expected_revision, wif_config, options).await
    }

    async fn get_by_name(&self, name: &str) -> StorageResult<Option<UpstreamRecord>> {
        get_split_by_name(self.pool(), name).await
    }

    async fn get_by_id(&self, id: Uuid) -> StorageResult<Option<UpstreamRecord>> {
        get_split_by_id(self.pool(), id).await
    }

    async fn list(&self, after: Option<Uuid>, limit: usize) -> StorageResult<Vec<UpstreamRecord>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        list_split(self.pool(), after, limit).await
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
        update_split(self, id, expected_revision, update).await
    }

    async fn set_status(&self, id: Uuid, status: UpstreamStatusUpdate) -> StorageResult<()> {
        let mut tx = self.begin_immediate().await?;
        ensure_split_spec_active_in_tx(&mut tx, id).await?;
        let wif_terminal_entered = set_split_status_in_tx(&mut tx, id, status).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        if wif_terminal_entered {
            publish_change(ChangeChannel::Upstream, &id.to_string());
        }
        Ok(())
    }

    async fn clear_wif_credential_failure(
        &self,
        id: Uuid,
        expected_revision: u64,
    ) -> StorageResult<bool> {
        let mut tx = self.begin_immediate().await?;
        let changed =
            clear_wif_credential_failure_in_tx(self, &mut tx, id, expected_revision).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        if changed {
            publish_change(ChangeChannel::Upstream, &id.to_string());
        }
        Ok(changed)
    }

    async fn store_oauth_tokens(
        &self,
        id: Uuid,
        expected_revision: u64,
        tokens: EncryptedOAuthTokens,
        never_refresh: bool,
    ) -> StorageResult<UpstreamRecord> {
        update_split_oauth_token(self, id, tokens, never_refresh, expected_revision, false).await
    }

    async fn store_oauth_tokens_and_reset_quota(
        &self,
        id: Uuid,
        expected_revision: u64,
        tokens: EncryptedOAuthTokens,
        never_refresh: bool,
    ) -> StorageResult<UpstreamRecord> {
        update_split_oauth_token(self, id, tokens, never_refresh, expected_revision, true).await
    }

    async fn complete_refresh(
        &self,
        id: Uuid,
        holder: Uuid,
        tokens: EncryptedOAuthTokens,
    ) -> StorageResult<UpstreamRecord> {
        complete_split_refresh(self, id, holder, tokens).await
    }

    async fn complete_refresh_fenced(
        &self,
        id: Uuid,
        holder: Uuid,
        tokens: EncryptedOAuthTokens,
        fence: &OAuthRefreshFence,
    ) -> StorageResult<UpstreamRecord> {
        complete_split_refresh_fenced(self, id, holder, tokens, fence).await
    }

    async fn read_oauth_token_generation(&self, id: Uuid) -> StorageResult<Option<u64>> {
        read_split_oauth_token_generation(self.pool(), id).await
    }

    async fn set_last_apply_error(&self, id: Uuid, error: Option<String>) -> StorageResult<()> {
        self.set_status(
            id,
            UpstreamStatusUpdate {
                last_apply_error: Some(error),
                last_apply_at_unix_secs: Some(Some(now_unix_secs_u64(self.clock())?)),
                ..UpstreamStatusUpdate::default()
            },
        )
        .await
    }

    async fn soft_delete(&self, id: Uuid, expected_revision: u64) -> StorageResult<()> {
        let mut tx = self.begin_immediate().await?;
        let row = sqlx::query(
            "UPDATE upstream_spec_v1 SET deleted_at = unixepoch(), billing_identity_revision = spec_revision + 1, spec_revision = spec_revision + 1, updated_at = unixepoch() WHERE id = ? AND spec_revision = ? AND deleted_at IS NULL RETURNING id",
        )
        .bind(id.to_string())
        .bind(u64_to_i64(expected_revision, "upstream spec revision")?)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlite_error)?;
        if row.is_none() {
            return Err(conflict("stale upstream revision"));
        }
        sqlx::query(
            "DELETE FROM upstream_links_v1 WHERE source_upstream_id = ? OR target_upstream_id = ?",
        )
        .bind(id.to_string())
        .bind(id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlite_error)?;
        sqlx::query("DELETE FROM upstream_health_state_v1 WHERE upstream_id = ?")
            .bind(id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlite_error)?;
        tx.commit().await.map_err(map_sqlx_error)
    }

    async fn hard_delete(&self, id: Uuid) -> StorageResult<()> {
        let mut tx = self.begin_immediate().await?;
        sqlx::query("DELETE FROM upstream_spec_v1 WHERE id = ?")
            .bind(id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)
    }

    async fn clear_warmup_dialect_plugin(
        &self,
        id: Uuid,
        expected_revision: u64,
    ) -> StorageResult<Option<UpstreamRecord>> {
        let mut tx = self.begin_immediate().await?;
        let row = sqlx::query(
            "UPDATE upstream_spec_v1 SET warmup_dialect_plugin = NULL, spec_revision = spec_revision + 1, updated_at = unixepoch() WHERE id = ? AND spec_revision = ? AND deleted_at IS NULL RETURNING id",
        )
        .bind(id.to_string())
        .bind(u64_to_i64(expected_revision, "upstream spec revision")?)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlite_error)?;
        if row.is_none() {
            tx.commit().await.map_err(map_sqlx_error)?;
            return Ok(None);
        }
        let record = get_split_by_id_in_tx(&mut tx, id).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(record)
    }

    async fn list_links_for_upstreams(
        &self,
        ids: &[Uuid],
    ) -> StorageResult<Vec<UpstreamLinkRecord>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut qb = sqlx::QueryBuilder::<Sqlite>::new(
            "SELECT l.source_upstream_id, l.target_upstream_id, l.relation, l.note, l.created_at_unix_secs \
             FROM upstream_links_v1 l \
             JOIN upstream_spec_v1 src ON src.id = l.source_upstream_id \
             JOIN upstream_spec_v1 dst ON dst.id = l.target_upstream_id \
             WHERE src.deleted_at IS NULL AND dst.deleted_at IS NULL AND (l.source_upstream_id IN (",
        );
        let mut sep = qb.separated(", ");
        for id in ids {
            sep.push_bind(id.to_string());
        }
        sep.push_unseparated(") OR l.target_upstream_id IN (");
        let mut sep = qb.separated(", ");
        for id in ids {
            sep.push_bind(id.to_string());
        }
        sep.push_unseparated(
            ")) ORDER BY l.created_at_unix_secs ASC, l.source_upstream_id ASC, l.target_upstream_id ASC",
        );
        let rows = qb
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlite_error)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let source_raw: String = row.try_get("source_upstream_id").map_err(map_sqlx_error)?;
            let target_raw: String = row.try_get("target_upstream_id").map_err(map_sqlx_error)?;
            let relation_raw: String = row.try_get("relation").map_err(map_sqlx_error)?;
            let note: Option<String> = row.try_get("note").map_err(map_sqlx_error)?;
            let created_raw: i64 = row
                .try_get("created_at_unix_secs")
                .map_err(map_sqlx_error)?;
            out.push(UpstreamLinkRecord {
                source_upstream_id: Uuid::parse_str(&source_raw).map_err(|e| {
                    StorageError::Corrupted {
                        message: format!("invalid source_upstream_id `{source_raw}`: {e}"),
                    }
                })?,
                target_upstream_id: Uuid::parse_str(&target_raw).map_err(|e| {
                    StorageError::Corrupted {
                        message: format!("invalid target_upstream_id `{target_raw}`: {e}"),
                    }
                })?,
                relation: relation_raw
                    .parse::<UpstreamLinkRelation>()
                    .map_err(|message| StorageError::Corrupted { message })?,
                note,
                created_at_unix_secs: i64_to_u64(created_raw, "upstream link created_at")?,
            });
        }
        Ok(out)
    }

    async fn upsert_link(
        &self,
        source_upstream_id: Uuid,
        target_upstream_id: Uuid,
        relation: UpstreamLinkRelation,
        note: Option<String>,
        created_at_unix_secs: u64,
    ) -> StorageResult<UpstreamLinkRecord> {
        if source_upstream_id == target_upstream_id {
            return Err(StorageError::InvalidInput {
                field: "target_upstream_id".to_owned(),
                reason: "cannot link an upstream to itself".to_owned(),
            });
        }
        let mut tx = self.begin_immediate().await?;
        let created_i64 = u64_to_i64(created_at_unix_secs, "upstream link created_at")?;
        let row = sqlx::query(
            "INSERT INTO upstream_links_v1 \
                 (source_upstream_id, target_upstream_id, relation, note, created_at_unix_secs) \
             VALUES (?, ?, ?, ?, ?) \
             ON CONFLICT (source_upstream_id, target_upstream_id, relation) \
             DO UPDATE SET note = excluded.note \
             RETURNING note, created_at_unix_secs",
        )
        .bind(source_upstream_id.to_string())
        .bind(target_upstream_id.to_string())
        .bind(relation.as_str())
        .bind(note)
        .bind(created_i64)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlite_error)?;
        let stored_note: Option<String> = row.try_get("note").map_err(map_sqlx_error)?;
        let stored_created: i64 = row
            .try_get("created_at_unix_secs")
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(UpstreamLinkRecord {
            source_upstream_id,
            target_upstream_id,
            relation,
            note: stored_note,
            created_at_unix_secs: i64_to_u64(stored_created, "upstream link created_at")?,
        })
    }

    async fn delete_link(
        &self,
        source_upstream_id: Uuid,
        target_upstream_id: Uuid,
        relation: UpstreamLinkRelation,
    ) -> StorageResult<bool> {
        let mut tx = self.begin_immediate().await?;
        let result = sqlx::query(
            "DELETE FROM upstream_links_v1 \
             WHERE source_upstream_id = ? AND target_upstream_id = ? AND relation = ?",
        )
        .bind(source_upstream_id.to_string())
        .bind(target_upstream_id.to_string())
        .bind(relation.as_str())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlite_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(result.rows_affected() > 0)
    }
}

async fn create_split(
    storage: &SqliteStorage,
    create: UpstreamCreate,
) -> StorageResult<UpstreamRecord> {
    // The spec row and its initial credential commit together so no reader
    // ever observes the upstream without its credential.
    let mut tx = storage.begin_immediate().await?;
    let id = create.id;
    let has_wif: bool = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'upstream_wif_config_v1'",
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(map_sqlx_error)?
        > 0;
    let base_url_str = create.base_url.as_ref().map(ToString::to_string);
    let warmup_plugin = json_string(create.warmup_dialect_plugin.as_ref())?;
    let vertex_project = create.vertex.as_ref().and_then(|v| match &v.target {
        cc_lb_domain::VertexTarget::Regional { project_id, .. } => Some(project_id.as_ref()),
        cc_lb_domain::VertexTarget::Express => None,
    });
    let vertex_location = create.vertex.as_ref().and_then(|v| match &v.target {
        cc_lb_domain::VertexTarget::Regional { location, .. } => Some(location.as_ref()),
        cc_lb_domain::VertexTarget::Express => None,
    });
    let vertex_api_version = create.vertex.as_ref().map(|v| v.api_version.as_str());
    let vertex_express = create
        .vertex
        .as_ref()
        .map(|v| matches!(v.target, cc_lb_domain::VertexTarget::Express));
    let vertex_fallback_locations = fallback_locations_json(create.vertex.as_ref())?;
    if has_wif {
        sqlx::query(
            "INSERT INTO upstream_spec_v1 (vertex_fallback_locations, id, name, kind, credential_mode, base_url, enabled, warmup_enabled, warmup_dialect_plugin, workspace_id, vertex_project_id, vertex_location, vertex_api_version, vertex_express, vertex_credential_type, vertex_quota_project_id, spec_revision, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, 1, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, unixepoch(), unixepoch())",
        )
        .bind(vertex_fallback_locations)
        .bind(id.to_string())
        .bind(&create.name)
        .bind(create.kind.as_str())
        .bind(create.kind.default_credential_mode().as_str())
        .bind(base_url_str)
        .bind(create.warmup_enabled)
        .bind(warmup_plugin)
        .bind(create.workspace_id.as_deref())
        .bind(vertex_project)
        .bind(vertex_location)
        .bind(vertex_api_version)
        .bind(vertex_express)
        .bind(create.vertex_credential_type.map(|v| v.as_str()))
        .bind(
        (create.kind == UpstreamKind::VertexCredential)
            .then_some(create.vertex_quota_project_id.as_deref())
            .flatten(),
    )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlite_error)?;
    } else {
        sqlx::query(
            "INSERT INTO upstream_spec_v1 (id, name, kind, base_url, enabled, warmup_enabled, warmup_dialect_plugin, workspace_id, vertex_project_id, vertex_location, vertex_api_version, vertex_express, vertex_credential_type, vertex_quota_project_id, spec_revision, created_at, updated_at) VALUES (?, ?, ?, ?, 1, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, unixepoch(), unixepoch())",
        )
        .bind(id.to_string())
        .bind(&create.name)
        .bind(create.kind.as_str())
        .bind(base_url_str)
        .bind(create.warmup_enabled)
        .bind(warmup_plugin)
        .bind(create.workspace_id.as_deref())
        .bind(vertex_project)
        .bind(vertex_location)
        .bind(vertex_api_version)
        .bind(vertex_express)
        .bind(create.vertex_credential_type.map(|v| v.as_str()))
        .bind(
        (create.kind == UpstreamKind::VertexCredential)
            .then_some(create.vertex_quota_project_id.as_deref())
            .flatten(),
    )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlite_error)?;
    }

    if let Some(api_key_ciphertext) = create.api_key_ciphertext {
        sqlx::query(
            "INSERT INTO upstream_api_key_secret_v1 (upstream_id, api_key_ciphertext, created_at, updated_at) VALUES (?, ?, unixepoch(), unixepoch())",
        )
        .bind(id.to_string())
        .bind(api_key_ciphertext)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
    }

    if let Some(oauth) = create.oauth_tokens {
        sqlx::query(
            "INSERT INTO upstream_oauth_token_v1 (upstream_id, oauth_credentials_ciphertext, never_refresh, oauth_token_generation, created_at, updated_at) VALUES (?, ?, ?, 1, unixepoch(), unixepoch())",
        )
        .bind(id.to_string())
        .bind(oauth.tokens.ciphertext())
        .bind(i64::from(oauth.never_refresh))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        clear_split_apply_error_in_tx(&mut tx, id).await?;
    }

    if let Some(access) = create.api_key_access.as_ref() {
        let now = now_unix_secs_u64(storage.clock())?;
        write_api_key_access_in_tx(&mut tx, id, access, now).await?;
    }

    let record = if has_wif {
        require_split_in_tx(&mut tx, id).await?
    } else {
        require_legacy_split_in_tx(&mut tx, id).await?
    };
    tx.commit().await.map_err(map_sqlx_error)?;
    Ok(record)
}

async fn require_legacy_split_in_tx(
    tx: &mut Transaction<'static, Sqlite>,
    id: Uuid,
) -> StorageResult<UpstreamRecord> {
    let row = sqlx::query(
        "SELECT spec.id, spec.name, spec.kind, spec.base_url, spec.enabled, token.oauth_credentials_ciphertext AS oauth_credentials, secret.api_key_ciphertext, status.last_apply_error, status.last_apply_at, spec.deleted_at, spec.spec_revision AS revision, spec.owner_epoch, COALESCE(token.oauth_token_generation, 0) AS oauth_token_generation, COALESCE(token.never_refresh, 0) AS oauth_never_refresh, spec.created_at, spec.updated_at, spec.warmup_enabled, status.last_warmup_at, spec.warmup_dialect_plugin, spec.workspace_id, spec.vertex_project_id, spec.vertex_location, spec.vertex_api_version, spec.vertex_express, spec.vertex_credential_type, spec.vertex_quota_project_id, '[]' AS vertex_fallback_locations
           FROM upstream_spec_v1 spec
           LEFT JOIN upstream_api_key_secret_v1 secret ON secret.upstream_id = spec.id
           LEFT JOIN upstream_oauth_token_v1 token ON token.upstream_id = spec.id
           LEFT JOIN upstream_status_v1 status ON status.upstream_id = spec.id
          WHERE spec.id = ?",
    )
    .bind(id.to_string())
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_sqlx_error)?
    .ok_or_else(|| StorageError::Corrupted {
        message: "upstream spec disappeared inside create transaction".to_owned(),
    })?;
    split_row_to_record(row)
}

async fn get_split_by_name(pool: &SqlitePool, name: &str) -> StorageResult<Option<UpstreamRecord>> {
    let row = sqlx::query(concat!(
        "SELECT ",
        split_upstream_columns!(),
        split_upstream_joins!(),
        "WHERE spec.name = ? AND spec.deleted_at IS NULL"
    ))
    .bind(name)
    .fetch_optional(pool)
    .await
    .map_err(map_sqlx_error)?;
    row.map(split_row_to_record).transpose()
}

const SELECT_SPLIT_BY_ID_SQL: &str = concat!(
    "SELECT ",
    split_upstream_columns!(),
    split_upstream_joins!(),
    "WHERE spec.id = ?"
);

async fn get_split_by_id(pool: &SqlitePool, id: Uuid) -> StorageResult<Option<UpstreamRecord>> {
    let row = sqlx::query(SELECT_SPLIT_BY_ID_SQL)
        .bind(id.to_string())
        .fetch_optional(pool)
        .await
        .map_err(map_sqlx_error)?;
    row.map(split_row_to_record).transpose()
}

/// Reads and decodes the mutated row inside the mutation's transaction so
/// COMMIT stays the final await of every successful mutation.
async fn get_split_by_id_in_tx(
    tx: &mut Transaction<'static, Sqlite>,
    id: Uuid,
) -> StorageResult<Option<UpstreamRecord>> {
    let row = sqlx::query(SELECT_SPLIT_BY_ID_SQL)
        .bind(id.to_string())
        .fetch_optional(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
    row.map(split_row_to_record).transpose()
}

async fn require_split_in_tx(
    tx: &mut Transaction<'static, Sqlite>,
    id: Uuid,
) -> StorageResult<UpstreamRecord> {
    get_split_by_id_in_tx(tx, id)
        .await?
        .ok_or_else(|| conflict("upstream not found"))
}

async fn list_split(
    pool: &SqlitePool,
    after: Option<Uuid>,
    limit: usize,
) -> StorageResult<Vec<UpstreamRecord>> {
    let rows = match after {
        Some(after) => sqlx::query(concat!(
            "SELECT ",
            split_upstream_columns!(),
            split_upstream_joins!(),
            "WHERE spec.deleted_at IS NULL AND spec.id > ? ORDER BY spec.id LIMIT ?"
        ))
        .bind(after.to_string())
        .bind(usize_to_i64(limit, "upstream list limit")?)
        .fetch_all(pool)
        .await
        .map_err(map_sqlx_error)?,
        None => sqlx::query(concat!(
            "SELECT ",
            split_upstream_columns!(),
            split_upstream_joins!(),
            "WHERE spec.deleted_at IS NULL ORDER BY spec.id LIMIT ?"
        ))
        .bind(usize_to_i64(limit, "upstream list limit")?)
        .fetch_all(pool)
        .await
        .map_err(map_sqlx_error)?,
    };
    rows.into_iter().map(split_row_to_record).collect()
}

async fn update_split(
    storage: &SqliteStorage,
    id: Uuid,
    expected_revision: u64,
    mut update: UpstreamUpdate,
) -> StorageResult<UpstreamRecord> {
    // Replacing credentials through update advances the spec revision in the
    // same transaction so another writer with the old revision conflicts.
    // Interactive OAuth completion and refresh use separate write paths.
    let api_key_changed = update.api_key_ciphertext.is_some();
    let oauth_changed = update.oauth_tokens.is_some();
    let has_spec_update = update.name.is_some()
        || update.base_url.is_some()
        || update.enabled.is_some()
        || update.warmup_enabled.is_some()
        || update.warmup_dialect_plugin.is_some()
        || update.workspace_id.is_some()
        || update.vertex.is_some()
        || update.vertex_credential_type.is_some()
        || update.vertex_quota_project_id.is_some()
        || update.openai_reporting_scope.is_some()
        || api_key_changed
        || oauth_changed;
    let same_account = update.same_account;
    let oauth_generation_changed = update.oauth_token_generation.is_some();
    let api_key_ciphertext = update.api_key_ciphertext.take();
    let oauth_tokens = update.oauth_tokens.take();
    let oauth_token_generation = update.oauth_token_generation.take();
    let api_key_access = update.api_key_access.take();
    let openai_reporting_scope = update.openai_reporting_scope.take();
    let reset_api_key_poll_state = std::mem::take(&mut update.reset_api_key_poll_state);
    // Spec, api-key, OAuth credentials, generation, and details updates share
    // one transaction so a partial update can never commit independently.
    let mut tx = storage.begin_immediate().await?;
    let (spec_owner_changed, mut stop_set_changed) = if has_spec_update {
        update_split_spec_in_tx(&mut tx, id, expected_revision, update, api_key_changed).await?
    } else {
        ensure_split_spec_revision_in_tx(&mut tx, id, expected_revision).await?;
        (false, false)
    };
    if let Some(ciphertext) = api_key_ciphertext {
        stop_set_changed |= update_split_api_key_secret_in_tx(&mut tx, id, ciphertext).await?;
    }
    if let Some(oauth_tokens) = oauth_tokens {
        upsert_split_oauth_token_in_tx(&mut tx, id, &oauth_tokens).await?;
        let replaced_at =
            i64::try_from(cc_lb_clock::unix_millis(storage.clock().now())).unwrap_or(i64::MAX);
        let upstream_id = id.to_string();
        let boundary_id = XAI_QUOTA_HISTORY_BOUNDARY_ID.to_string();
        // Use the ordinary checkpoint vocabulary with a reserved ID and no
        // utilization. This ends carry-forward even for a previously observed
        // period omitted by the latest billing payload.
        sqlx::query(
            "INSERT INTO upstream_subscription_quota_checkpoints_v1
                (upstream_id, window, source, changed_at_unix_millis, sample_id,
                 semantic_fingerprint, sample_kind, ingested_at_unix_millis)
             SELECT q.upstream_id, q.window, q.source,
                    MAX(?2, q.observed_at_unix_millis, (
                        SELECT MAX(c.changed_at_unix_millis)
                        FROM upstream_subscription_quota_checkpoints_v1 c
                        WHERE c.upstream_id = q.upstream_id AND c.window = q.window AND c.source = q.source
                    )), ?3, zeroblob(32), 'sample', ?2
             FROM upstream_subscription_quota_latest_v1 q
             WHERE q.upstream_id = ?1 AND q.source = 'api'
               AND q.window IN ('xai_weekly','xai_monthly')
               AND EXISTS (SELECT 1 FROM upstream_spec_v1 WHERE id = ?1 AND kind = 'xai_oauth')
               AND (SELECT c.sample_id FROM upstream_subscription_quota_checkpoints_v1 c
                    WHERE c.upstream_id = q.upstream_id AND c.window = q.window AND c.source = q.source
                    ORDER BY c.changed_at_unix_millis DESC, c.sample_id DESC LIMIT 1) <> ?3
             ON CONFLICT DO NOTHING",
        )
        .bind(&upstream_id)
        .bind(replaced_at)
        .bind(&boundary_id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        sqlx::query(
            "UPDATE upstream_subscription_quota_latest_v1
             SET sample_kind = 'absent', utilization = NULL, status = NULL, resets_at_unix_secs = NULL,
                 observed_at_unix_millis = MAX(observed_at_unix_millis, ?2), sample_id = ?3
             WHERE upstream_id = ?1 AND source = 'api'
               AND window IN ('xai_weekly','xai_monthly')
               AND EXISTS (SELECT 1 FROM upstream_spec_v1 WHERE id = ?1 AND kind = 'xai_oauth')",
        )
        .bind(upstream_id)
        .bind(replaced_at)
        .bind(boundary_id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        if !same_account {
            // An explicit bundle import may change the account, so OpenAI, Gemini
            // and Muse current readings no longer describe this credential.
            reset_current_oauth_quota_in_tx(&mut tx, id).await?;
        }
    }
    if let Some(generation) = oauth_token_generation {
        update_split_oauth_token_generation_in_tx(&mut tx, id, generation).await?;
    }
    let access_identity_changed = write_split_details_in_tx(
        storage,
        &mut tx,
        id,
        api_key_access.as_ref(),
        reset_api_key_poll_state,
    )
    .await?;
    let scope_changed = if let Some(scope) = openai_reporting_scope.as_ref() {
        let now = now_unix_secs_u64(storage.clock())?;
        set_openai_reporting_scope_in_tx(
            &mut tx,
            id,
            scope.openai_org_id.as_ref().map(|v| v.as_deref()),
            scope.project_id.as_ref().map(|v| v.as_deref()),
            now,
        )
        .await?;
        true
    } else {
        false
    };
    let identity_changed = ((api_key_changed || oauth_changed) && !same_account)
        || oauth_generation_changed
        || access_identity_changed
        || scope_changed;
    if spec_owner_changed || identity_changed {
        bump_split_owner_epoch_in_tx(&mut tx, id).await?;
    }
    let record = require_split_in_tx(&mut tx, id).await?;
    tx.commit().await.map_err(map_sqlx_error)?;
    super::upstream_api_key_stop::announce(stop_set_changed);
    Ok(record)
}

async fn create_split_wif(
    storage: &SqliteStorage,
    create: UpstreamWifCreate,
) -> StorageResult<UpstreamRecord> {
    create
        .wif_config
        .validate_for_kind(create.kind)
        .map_err(|err| StorageError::InvalidInput {
            field: err.field,
            reason: err.message,
        })?;
    let config_json = canonical_wif_config_json(&create.wif_config)?;
    let config_hash = canonical_wif_config_hash(&create.wif_config)?;
    let mut tx = storage.begin_immediate().await?;
    let id = create.id;
    sqlx::query(
        "INSERT INTO upstream_spec_v1 (vertex_fallback_locations, id, name, kind, credential_mode, base_url, enabled, warmup_enabled, warmup_dialect_plugin, workspace_id, vertex_project_id, vertex_location, vertex_api_version, vertex_express, vertex_credential_type, vertex_quota_project_id, spec_revision, created_at, updated_at) VALUES (?, ?, ?, ?, 'wif', ?, 1, ?, ?, ?, ?, ?, ?, ?, NULL, ?, 1, unixepoch(), unixepoch())",
    )
    .bind(fallback_locations_json(create.vertex.as_ref())?)
    .bind(id.to_string())
    .bind(&create.name)
    .bind(create.kind.as_str())
    .bind(create.base_url.as_ref().map(ToString::to_string))
    .bind(create.warmup_enabled)
    .bind(json_string(create.warmup_dialect_plugin.as_ref())?)
    .bind(create.workspace_id.as_deref())
    .bind(create.vertex.as_ref().and_then(|v| match &v.target { cc_lb_domain::VertexTarget::Regional { project_id, .. } => Some(project_id.as_ref()), cc_lb_domain::VertexTarget::Express => None }))
    .bind(create.vertex.as_ref().and_then(|v| match &v.target { cc_lb_domain::VertexTarget::Regional { location, .. } => Some(location.as_ref()), cc_lb_domain::VertexTarget::Express => None }))
    .bind(create.vertex.as_ref().map(|v| v.api_version.as_str()))
    .bind(create.vertex.as_ref().map(|v| matches!(v.target, cc_lb_domain::VertexTarget::Express)))
    .bind(
        (create.kind == UpstreamKind::VertexCredential)
            .then_some(create.vertex_quota_project_id.as_deref())
            .flatten(),
    )
    .execute(&mut *tx)
    .await
    .map_err(map_sqlite_error)?;

    sqlx::query(
        "INSERT INTO upstream_wif_config_v1 (upstream_id, config_json, config_hash, created_at, updated_at) VALUES (?, ?, ?, unixepoch(), unixepoch())",
    )
    .bind(id.to_string())
    .bind(config_json)
    .bind(config_hash)
    .execute(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;

    let record = require_split_in_tx(&mut tx, id).await?;
    tx.commit().await.map_err(map_sqlx_error)?;
    Ok(record)
}

async fn set_split_wif_credential(
    storage: &SqliteStorage,
    id: Uuid,
    expected_revision: u64,
    wif_config: WifConfig,
    options: cc_lb_storage_api::WifCredentialWriteOptions,
) -> StorageResult<UpstreamRecord> {
    let mut tx = storage.begin_immediate().await?;
    let previous = sqlx::query(
        "SELECT spec.kind, spec.base_url, wif.config_hash, wif.config_json, spec.vertex_project_id, spec.vertex_quota_project_id,
                spec.vertex_location, spec.vertex_fallback_locations
           FROM upstream_spec_v1 spec
           LEFT JOIN upstream_wif_config_v1 wif ON wif.upstream_id = spec.id AND spec.credential_mode = 'wif'
          WHERE spec.id = ? AND spec.spec_revision = ? AND spec.deleted_at IS NULL",
    )
    .bind(id.to_string())
    .bind(u64_to_i64(expected_revision, "upstream spec revision")?)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;
    let Some(previous) = previous else {
        return Err(conflict("stale upstream revision"));
    };
    let kind = parse_kind(previous.try_get("kind").map_err(map_sqlx_error)?)?;
    let previous_url: Option<String> = previous.try_get("base_url").map_err(map_sqlx_error)?;
    let previous_hash: Option<String> = previous.try_get("config_hash").map_err(map_sqlx_error)?;
    let previous_project: Option<String> = previous
        .try_get("vertex_project_id")
        .map_err(map_sqlx_error)?;
    wif_config
        .validate_for_kind(kind)
        .map_err(|err| StorageError::InvalidInput {
            field: err.field,
            reason: err.message,
        })?;
    let config_json = canonical_wif_config_json(&wif_config)?;
    let config_hash = canonical_wif_config_hash(&wif_config)?;
    let (update_base_url, next_base_url) = match options.base_url_update {
        Some(maybe_url) => (true, maybe_url.map(|u| u.to_string())),
        None => (false, None),
    };
    let (update_vertex_project, next_vertex_project) = if kind == UpstreamKind::VertexCredential {
        match options.vertex_project_id {
            Some(proj) => (true, Some(proj)),
            None => (false, None),
        }
    } else {
        (false, None)
    };
    let (update_vertex_location, next_vertex_location) = if kind == UpstreamKind::VertexCredential {
        match options.vertex_location {
            Some(loc) => (true, Some(loc)),
            None => (false, None),
        }
    } else {
        (false, None)
    };
    let (auth_changed, billing_account_changed) =
        if previous_hash.as_deref() == Some(config_hash.as_str()) {
            (false, false)
        } else {
            let previous_config = previous
                .try_get::<Option<String>, _>("config_json")
                .map_err(map_sqlx_error)?
                .map(|json| serde_json::from_str::<WifConfig>(&json))
                .transpose()?;
            (
                !previous_config
                    .as_ref()
                    .is_some_and(|old| old.same_exchange_auth(&wif_config)),
                !previous_config
                    .as_ref()
                    .is_some_and(|old| old.same_billing_account(&wif_config)),
            )
        };
    let next_quota_project = if kind == UpstreamKind::VertexCredential {
        match &wif_config.exchange {
            cc_lb_domain::WifExchangeConfig::GoogleSts {
                quota_project_id, ..
            }
            | cc_lb_domain::WifExchangeConfig::GoogleDirectMetadata {
                quota_project_id, ..
            } => (true, quota_project_id.clone()),
            _ => (false, None),
        }
    } else {
        (false, None)
    };

    let previous_quota_project: Option<String> = previous
        .try_get("vertex_quota_project_id")
        .map_err(map_sqlx_error)?;
    let billing_target_changed = (update_base_url && next_base_url != previous_url)
        || (update_vertex_project && next_vertex_project != previous_project)
        || (next_quota_project.0 && next_quota_project.1 != previous_quota_project);
    let previous_location: Option<String> = previous
        .try_get("vertex_location")
        .map_err(map_sqlx_error)?;
    let previous_fallbacks: String = previous
        .try_get("vertex_fallback_locations")
        .map_err(map_sqlx_error)?;
    let next_fallbacks = options
        .vertex_fallback_locations
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    // Provider-owned state lives in the primary location, so allowing other
    // locations does not move its owner.
    let only_fallbacks_changed = next_fallbacks
        .as_ref()
        .is_some_and(|next| *next != previous_fallbacks)
        && previous_hash.as_deref() == Some(config_hash.as_str())
        && !billing_target_changed
        && !(update_vertex_location && next_vertex_location != previous_location);
    let updated = sqlx::query(
        "UPDATE upstream_spec_v1
            SET credential_mode = 'wif',
                vertex_credential_type = CASE WHEN kind = 'vertex_credential' THEN NULL ELSE vertex_credential_type END,
                vertex_quota_project_id = CASE WHEN ? THEN ? ELSE vertex_quota_project_id END,
                vertex_project_id = CASE WHEN ? THEN ? ELSE vertex_project_id END,
                vertex_location = CASE WHEN ? THEN ? ELSE vertex_location END,
                vertex_fallback_locations = COALESCE(?, vertex_fallback_locations),
                base_url = CASE WHEN ? THEN ? ELSE base_url END,
                spec_revision = spec_revision + 1,
                wif_auth_revision = CASE WHEN ? THEN spec_revision + 1 ELSE wif_auth_revision END,
                owner_epoch = owner_epoch + ?,
                updated_at = unixepoch()
          WHERE id = ? AND spec_revision = ? AND deleted_at IS NULL
          RETURNING id",
    )
    .bind(next_quota_project.0)
    .bind(next_quota_project.1)
    .bind(update_vertex_project)
    .bind(next_vertex_project)
    .bind(update_vertex_location)
    .bind(next_vertex_location)
    .bind(next_fallbacks)
    .bind(update_base_url)
    .bind(next_base_url)
    .bind(auth_changed || options.verified_exchange)
    .bind(i64::from(!only_fallbacks_changed))
    .bind(id.to_string())
    .bind(u64_to_i64(expected_revision, "upstream spec revision")?)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlite_error)?;
    if updated.is_none() {
        return Err(conflict("stale upstream revision"));
    }

    let stored_secret_removed =
        sqlx::query("DELETE FROM upstream_api_key_secret_v1 WHERE upstream_id = ?")
            .bind(id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
            .rows_affected()
            != 0;
    if auth_changed || billing_target_changed {
        // Preserve explicit OpenAI reporting scope (openai_org_id / project_id)
        // across static-key -> WIF switch and WIF edits while dropping static key
        // metadata and poll state.
        sqlx::query(
        "DELETE FROM upstream_api_key_details_v1
          WHERE upstream_id = ?
            AND NOT (openai_org_id IS NOT NULL OR (provider = 'openai' AND project_id IS NOT NULL))",
    )
    .bind(id.to_string())
    .execute(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;
        sqlx::query(
            "UPDATE upstream_api_key_details_v1
            SET key_hint = '',
                verified = 0,
                key_class = 'unknown',
                api_key_id = NULL,
                wif_principal_json = NULL,
                usage_report_state = NULL,
                provider_report_state = NULL,
                provider_report_status_metadata_json = NULL,
                usage_poll_failures = 0,
                usage_next_poll_after_unix_secs = NULL,
                usage_poll_claim_token = NULL,
                usage_poll_claim_lease_until_unix_secs = NULL,
                updated_at_unix_secs = CAST(strftime('%s', 'now') AS INTEGER)
          WHERE upstream_id = ?",
        )
        .bind(id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        sqlx::query("DELETE FROM upstream_oauth_token_v1 WHERE upstream_id = ?")
            .bind(id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
    }
    sqlx::query(
        "INSERT INTO upstream_wif_config_v1 (upstream_id, config_json, config_hash, created_at, updated_at)
         VALUES (?, ?, ?, unixepoch(), unixepoch())
         ON CONFLICT (upstream_id) DO UPDATE
         SET config_json = excluded.config_json,
             config_hash = excluded.config_hash,
             updated_at = unixepoch()",
    )
    .bind(id.to_string())
    .bind(config_json)
    .bind(config_hash)
    .execute(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;
    if let Some(scope) = options.openai_reporting_scope.as_ref() {
        let now = now_unix_secs_u64(storage.clock())?;
        set_openai_reporting_scope_in_tx(
            &mut tx,
            id,
            scope.openai_org_id.as_ref().map(|v| v.as_deref()),
            scope.project_id.as_ref().map(|v| v.as_deref()),
            now,
        )
        .await?;
    }
    let stop_cleared = apply_split_identity_changes_in_tx(
        &mut tx,
        id,
        auth_changed,
        billing_account_changed || billing_target_changed,
    )
    .await?;
    if options.verified_exchange {
        restore_verified_wif_in_tx(storage, &mut tx, id).await?;
    }

    let record = require_split_in_tx(&mut tx, id).await?;
    tx.commit().await.map_err(map_sqlx_error)?;
    super::upstream_api_key_stop::announce(stop_cleared || stored_secret_removed);
    Ok(record)
}

/// Details-row side of a spec update, inside the caller's transaction (which
/// already validated the spec revision). `None`/`false` leave the row as is.
async fn write_split_details_in_tx(
    storage: &SqliteStorage,
    tx: &mut Transaction<'static, Sqlite>,
    id: Uuid,
    access: Option<&cc_lb_storage_api::ApiKeyAccessWrite>,
    reset_api_key_poll_state: bool,
) -> StorageResult<bool> {
    if access.is_none() && !reset_api_key_poll_state {
        return Ok(false);
    }
    let now = now_unix_secs_u64(storage.clock())?;
    let access_identity_changed = if let Some(access) = access {
        write_api_key_access_in_tx(tx, id, access, now).await?
    } else {
        false
    };
    if reset_api_key_poll_state {
        reset_api_key_poll_state_in_tx(tx, id, now).await?;
    }
    Ok(access_identity_changed)
}

async fn update_split_spec_in_tx(
    tx: &mut Transaction<'static, Sqlite>,
    id: Uuid,
    expected_revision: u64,
    update: UpstreamUpdate,
    api_key_changed: bool,
) -> StorageResult<(bool, bool)> {
    let warmup_dialect_plugin = json_string(update.warmup_dialect_plugin.as_ref())?;
    let base_url_present = update.base_url.is_some();
    let base_url = update
        .base_url
        .as_ref()
        .and_then(Option::as_ref)
        .map(url::Url::as_str);
    let workspace_id_present = update.workspace_id.is_some();
    let workspace_id = update.workspace_id.as_ref().and_then(Option::as_deref);
    let vertex_present = update.vertex.is_some();
    let (vertex_project_id, vertex_location, vertex_api_version, vertex_express) = update
        .vertex
        .as_ref()
        .and_then(Option::as_ref)
        .map_or((None, None, None, None), |config| match &config.target {
            cc_lb_storage_api::VertexTarget::Express => {
                (None, None, Some(config.api_version.as_str()), Some(true))
            }
            cc_lb_storage_api::VertexTarget::Regional {
                project_id,
                location,
            } => (
                Some(project_id.to_string()),
                Some(location.to_string()),
                Some(config.api_version.as_str()),
                Some(false),
            ),
        });
    let vertex_fallback_locations =
        fallback_locations_json(update.vertex.as_ref().and_then(Option::as_ref))?;
    let vertex_credential_type_present = update.vertex_credential_type.is_some();
    let vertex_credential_type = update
        .vertex_credential_type
        .as_ref()
        .and_then(Option::as_ref)
        .map(|value| value.as_str());
    let vertex_quota_project_id_present = update.vertex_quota_project_id.is_some();
    let vertex_quota_project_id = update
        .vertex_quota_project_id
        .as_ref()
        .and_then(Option::as_deref);
    let current = sqlx::query(
        "SELECT credential_mode, base_url, workspace_id, vertex_project_id, vertex_location, vertex_express,
                vertex_api_version, vertex_quota_project_id
           FROM upstream_spec_v1 WHERE id = ? AND deleted_at IS NULL",
    )
    .bind(id.to_string())
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_sqlite_error)?
    .ok_or_else(|| conflict("upstream not found"))?;
    let current_project: Option<String> = current
        .try_get("vertex_project_id")
        .map_err(map_sqlx_error)?;
    let current_location: Option<String> =
        current.try_get("vertex_location").map_err(map_sqlx_error)?;
    let current_express: Option<bool> =
        current.try_get("vertex_express").map_err(map_sqlx_error)?;
    let current_version: Option<String> = current
        .try_get("vertex_api_version")
        .map_err(map_sqlx_error)?;
    let current_mode: String = current.try_get("credential_mode").map_err(map_sqlx_error)?;
    let current_workspace: Option<String> =
        current.try_get("workspace_id").map_err(map_sqlx_error)?;
    let current_quota_project: Option<String> = current
        .try_get("vertex_quota_project_id")
        .map_err(map_sqlx_error)?;
    let current_url: Option<String> = current.try_get("base_url").map_err(map_sqlite_error)?;
    let base_url_changed = base_url_present && current_url.as_deref() != base_url;
    let vertex_billing_target_changed = vertex_present
        && (current_project != vertex_project_id || current_express != vertex_express);
    let vertex_identity_changed =
        vertex_billing_target_changed || (vertex_present && current_location != vertex_location);
    let row = sqlx::query(
        "UPDATE upstream_spec_v1
           SET name = COALESCE(?, name),
               base_url = CASE WHEN ? THEN ? ELSE base_url END,
               enabled = COALESCE(?, enabled),
               warmup_enabled = COALESCE(?, warmup_enabled),
               warmup_dialect_plugin = COALESCE(?, warmup_dialect_plugin),
               workspace_id = CASE WHEN ? THEN ? ELSE workspace_id END,
               vertex_project_id = CASE WHEN ? THEN ? ELSE vertex_project_id END,
               vertex_location = CASE WHEN ? THEN ? ELSE vertex_location END,
               vertex_api_version = CASE WHEN ? THEN ? ELSE vertex_api_version END,
               vertex_express = CASE WHEN ? THEN ? ELSE vertex_express END,
               vertex_fallback_locations = CASE WHEN ? THEN ? ELSE vertex_fallback_locations END,
               vertex_credential_type = CASE WHEN ? THEN ? ELSE vertex_credential_type END,
               vertex_quota_project_id = CASE WHEN ? THEN ? ELSE vertex_quota_project_id END,
               credential_mode = CASE WHEN ? AND credential_mode = 'wif' THEN 'stored_secret' ELSE credential_mode END,
               spec_revision = spec_revision + 1,
               updated_at = unixepoch()
         WHERE id = ? AND spec_revision = ? AND deleted_at IS NULL
         RETURNING id",
    )
    .bind(update.name.as_deref())
    .bind(base_url_present)
    .bind(base_url)
    .bind(update.enabled)
    .bind(update.warmup_enabled)
    .bind(warmup_dialect_plugin)
    .bind(workspace_id_present)
    .bind(workspace_id)
    .bind(vertex_present)
    .bind(vertex_project_id)
    .bind(vertex_present)
    .bind(vertex_location)
    .bind(vertex_present)
    .bind(vertex_api_version)
    .bind(vertex_present)
    .bind(vertex_express)
    .bind(vertex_present)
    .bind(vertex_fallback_locations)
    .bind(vertex_credential_type_present)
    .bind(vertex_credential_type)
    .bind(vertex_quota_project_id_present)
    .bind(vertex_quota_project_id)
    .bind(api_key_changed)
    .bind(id.to_string())
    .bind(u64_to_i64(expected_revision, "upstream spec revision")?)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_sqlite_error)?;
    if row.is_none() {
        return Err(conflict("stale upstream revision"));
    }
    let version_changed = vertex_present && current_version.as_deref() != vertex_api_version;
    if base_url_changed || vertex_identity_changed || version_changed {
        sqlx::query(
            "DELETE FROM upstream_api_key_stop_v1
             WHERE upstream_id = ?1 AND reason = 'invalid'
               AND EXISTS (SELECT 1 FROM upstream_spec_v1 WHERE id = ?1 AND kind = 'vertex_api_key')",
        )
        .bind(id.to_string())
        .execute(&mut **tx)
        .await
        .map_err(map_sqlite_error)?;
    }
    if base_url_changed {
        sqlx::query("DELETE FROM upstream_api_key_details_v1 WHERE upstream_id = ? AND upstream_id IN (SELECT id FROM upstream_spec_v1 WHERE credential_mode = 'wif' AND kind = 'anthropic_api_key')")
            .bind(id.to_string())
            .execute(&mut **tx)
            .await
            .map_err(map_sqlite_error)?;
    }
    let billing_target_changed = base_url_changed
        || vertex_billing_target_changed
        || (workspace_id_present && current_workspace.as_deref() != workspace_id)
        || (vertex_quota_project_id_present
            && current_quota_project.as_deref() != vertex_quota_project_id);
    let stop_cleared = if current_mode == "wif" {
        apply_split_identity_changes_in_tx(
            tx,
            id,
            api_key_changed,
            billing_target_changed || api_key_changed,
        )
        .await?
    } else {
        if current_mode == "stored_secret" && billing_target_changed {
            // Keep the persisted key hold, but reject reports from the old target.
            advance_split_billing_identity_in_tx(tx, id).await?;
        }
        false
    };
    Ok((base_url_changed || vertex_identity_changed, stop_cleared))
}

async fn update_split_api_key_secret_in_tx(
    tx: &mut Transaction<'static, Sqlite>,
    id: Uuid,
    api_key_ciphertext: Vec<u8>,
) -> StorageResult<bool> {
    let secret_changed = sqlx::query(
        "INSERT INTO upstream_api_key_secret_v1 (upstream_id, api_key_ciphertext, created_at, updated_at)
         VALUES (?, ?, unixepoch(), unixepoch())
         ON CONFLICT (upstream_id) DO UPDATE
         SET api_key_ciphertext = excluded.api_key_ciphertext,
             updated_at = unixepoch()
         WHERE upstream_api_key_secret_v1.api_key_ciphertext IS NOT excluded.api_key_ciphertext",
    )
    .bind(id.to_string())
    .bind(api_key_ciphertext)
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?
    .rows_affected() != 0;
    if !secret_changed {
        return Ok(false);
    }
    sqlx::query("DELETE FROM upstream_api_key_details_v1 WHERE upstream_id = ? AND upstream_id IN (SELECT upstream_id FROM upstream_wif_config_v1)")
        .bind(id.to_string())
        .execute(&mut **tx)
        .await
        .map_err(map_sqlite_error)?;
    sqlx::query("DELETE FROM upstream_wif_config_v1 WHERE upstream_id = ?")
        .bind(id.to_string())
        .execute(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
    clear_split_apply_error_in_tx(tx, id).await?;
    Ok(true)
}

async fn update_split_oauth_token(
    storage: &SqliteStorage,
    id: Uuid,
    tokens: EncryptedOAuthTokens,
    never_refresh: bool,
    expected_revision: u64,
    reset_quota: bool,
) -> StorageResult<UpstreamRecord> {
    let mut tx = storage.begin_immediate().await?;
    ensure_split_spec_revision_in_tx(&mut tx, id, expected_revision).await?;
    upsert_split_oauth_token_in_tx(
        &mut tx,
        id,
        &OAuthTokensCreate {
            tokens,
            never_refresh,
        },
    )
    .await?;
    if reset_quota {
        reset_current_oauth_quota_in_tx(&mut tx, id).await?;
    }
    touch_split_spec_in_tx(&mut tx, id).await?;
    let record = require_split_in_tx(&mut tx, id).await?;
    tx.commit().await.map_err(map_sqlx_error)?;
    Ok(record)
}

async fn upsert_split_oauth_token_in_tx(
    tx: &mut Transaction<'static, Sqlite>,
    id: Uuid,
    oauth_tokens: &OAuthTokensCreate,
) -> StorageResult<()> {
    sqlx::query(
        "INSERT INTO upstream_oauth_token_v1 (upstream_id, oauth_credentials_ciphertext, never_refresh, oauth_token_generation, created_at, updated_at)
         VALUES (?, ?, ?, 1, unixepoch(), unixepoch())
         ON CONFLICT (upstream_id) DO UPDATE
         SET oauth_credentials_ciphertext = excluded.oauth_credentials_ciphertext,
             never_refresh = excluded.never_refresh,
             oauth_token_generation = upstream_oauth_token_v1.oauth_token_generation + 1,
             updated_at = unixepoch()",
    )
    .bind(id.to_string())
    .bind(oauth_tokens.tokens.ciphertext())
    .bind(i64::from(oauth_tokens.never_refresh))
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    // This may be another account; empty until a refresh reads it.
    sqlx::query(
        "UPDATE upstream_subscription_metadata_v1
         SET payload = json_set(payload, '$.account_email', '')
         WHERE upstream_id = ?1 AND json_valid(payload)
           AND EXISTS (SELECT 1 FROM upstream_spec_v1 WHERE id = ?1 AND kind = 'anthropic_oauth')",
    )
    .bind(id.to_string())
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    clear_split_apply_error_in_tx(tx, id).await
}

async fn update_split_oauth_token_generation_in_tx(
    tx: &mut Transaction<'static, Sqlite>,
    id: Uuid,
    generation: u64,
) -> StorageResult<()> {
    ensure_split_spec_active_in_tx(tx, id).await?;
    sqlx::query(
        "INSERT INTO upstream_oauth_token_v1 (upstream_id, oauth_credentials_ciphertext, oauth_token_generation, created_at, updated_at)
         VALUES (?, NULL, ?, unixepoch(), unixepoch())
         ON CONFLICT (upstream_id) DO UPDATE
         SET oauth_token_generation = excluded.oauth_token_generation,
             updated_at = unixepoch()",
    )
    .bind(id.to_string())
    .bind(u64_to_i64(generation, "oauth token generation")?)
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    Ok(())
}

async fn complete_split_refresh(
    storage: &SqliteStorage,
    id: Uuid,
    _holder: Uuid,
    tokens: EncryptedOAuthTokens,
) -> StorageResult<UpstreamRecord> {
    let mut tx = storage.begin_immediate().await?;
    ensure_split_spec_active_in_tx(&mut tx, id).await?;
    let record = commit_split_refresh_in_tx(&mut tx, id, &tokens).await?;
    tx.commit().await.map_err(map_sqlx_error)?;
    Ok(record)
}

async fn complete_split_refresh_fenced(
    storage: &SqliteStorage,
    id: Uuid,
    _holder: Uuid,
    tokens: EncryptedOAuthTokens,
    fence: &OAuthRefreshFence,
) -> StorageResult<UpstreamRecord> {
    if fence.expected_lease_prefix.is_empty() {
        return Err(conflict("empty oauth refresh lease fence"));
    }
    let mut tx = storage.begin_immediate().await?;
    ensure_split_spec_active_in_tx(&mut tx, id).await?;
    let current_gen: Option<i64> = sqlx::query_scalar(
        "SELECT oauth_token_generation FROM upstream_oauth_token_v1 WHERE upstream_id = ?",
    )
    .bind(id.to_string())
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;
    let current_gen = i64_to_u64(current_gen.unwrap_or_default(), "oauth token generation")?;
    if current_gen != fence.expected_generation {
        return Err(conflict(format!(
            "stale oauth refresh generation: expected {}, found {current_gen}",
            fence.expected_generation
        )));
    }
    let next_gen = current_gen
        .checked_add(1)
        .ok_or_else(|| conflict("oauth token generation overflow"))?;
    let idle_value = format!("idle:{next_gen}");
    let lease_update = sqlx::query(
        "UPDATE meta_v1 SET value = ?1 WHERE key = ?2 AND substr(value, 1, length(?3)) = ?3",
    )
    .bind(&idle_value)
    .bind(&fence.lease_meta_key)
    .bind(&fence.expected_lease_prefix)
    .execute(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;
    if lease_update.rows_affected() != 1 {
        return Err(conflict("oauth refresh lease ownership lost"));
    }
    let record = commit_split_refresh_in_tx(&mut tx, id, &tokens).await?;
    tx.commit().await.map_err(map_sqlx_error)?;
    Ok(record)
}

async fn commit_split_refresh_in_tx(
    tx: &mut Transaction<'static, Sqlite>,
    id: Uuid,
    tokens: &EncryptedOAuthTokens,
) -> StorageResult<UpstreamRecord> {
    sqlx::query(
        "INSERT INTO upstream_oauth_token_v1 (upstream_id, oauth_credentials_ciphertext, oauth_token_generation, created_at, updated_at)
         VALUES (?, ?, 1, unixepoch(), unixepoch())
         ON CONFLICT (upstream_id) DO UPDATE
         SET oauth_credentials_ciphertext = excluded.oauth_credentials_ciphertext,
             oauth_token_generation = upstream_oauth_token_v1.oauth_token_generation + 1,
             updated_at = unixepoch()",
    )
    .bind(id.to_string())
    .bind(tokens.ciphertext())
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    touch_split_spec_in_tx(tx, id).await?;
    clear_split_apply_error_in_tx(tx, id).await?;
    require_split_in_tx(tx, id).await
}

async fn read_split_oauth_token_generation(
    pool: &SqlitePool,
    id: Uuid,
) -> StorageResult<Option<u64>> {
    let generation: Option<i64> = sqlx::query_scalar(
        "SELECT COALESCE(token.oauth_token_generation, 0)
           FROM upstream_spec_v1 spec
           LEFT JOIN upstream_oauth_token_v1 token ON token.upstream_id = spec.id
          WHERE spec.id = ? AND spec.deleted_at IS NULL",
    )
    .bind(id.to_string())
    .fetch_optional(pool)
    .await
    .map_err(map_sqlx_error)?;
    generation
        .map(|value| i64_to_u64(value, "oauth token generation"))
        .transpose()
}

async fn advance_split_billing_identity_in_tx(
    tx: &mut Transaction<'static, Sqlite>,
    id: Uuid,
) -> StorageResult<()> {
    sqlx::query(
        "UPDATE upstream_spec_v1 SET billing_identity_revision = spec_revision WHERE id = ?",
    )
    .bind(id.to_string())
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    Ok(())
}

async fn apply_split_identity_changes_in_tx(
    tx: &mut Transaction<'static, Sqlite>,
    id: Uuid,
    auth_changed: bool,
    billing_changed: bool,
) -> StorageResult<bool> {
    if auth_changed {
        clear_split_apply_error_in_tx(tx, id).await?;
    }
    if !billing_changed {
        return Ok(false);
    }
    advance_split_billing_identity_in_tx(tx, id).await?;
    let deleted = sqlx::query(
        "DELETE FROM upstream_api_key_stop_v1 WHERE upstream_id = ? AND reason = 'billing'",
    )
    .bind(id.to_string())
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?
    .rows_affected();
    Ok(deleted != 0)
}

pub(super) async fn clear_wif_credential_failure_in_tx(
    storage: &SqliteStorage,
    tx: &mut Transaction<'static, Sqlite>,
    id: Uuid,
    expected_revision: u64,
) -> StorageResult<bool> {
    // Fence terminal evidence already in flight, even if no failure has been saved yet.
    let applied = sqlx::query(
        "UPDATE upstream_spec_v1
            SET spec_revision = spec_revision + 1, wif_auth_revision = spec_revision + 1,
                updated_at = unixepoch()
          WHERE id = ? AND spec_revision = ?
            AND deleted_at IS NULL AND credential_mode = 'wif'",
    )
    .bind(id.to_string())
    .bind(u64_to_i64(expected_revision, "upstream spec revision")?)
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?
    .rows_affected()
        != 0;
    if applied {
        restore_verified_wif_in_tx(storage, tx, id).await?;
    }
    Ok(applied)
}

async fn restore_verified_wif_in_tx(
    storage: &SqliteStorage,
    tx: &mut Transaction<'static, Sqlite>,
    id: Uuid,
) -> StorageResult<()> {
    sqlx::query(
        "UPDATE upstream_status_v1 SET last_apply_error = NULL, updated_at = unixepoch()
          WHERE upstream_id = ? AND last_apply_error = ?",
    )
    .bind(id.to_string())
    .bind(WIF_RECONFIGURATION_REQUIRED)
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    let now = i64::try_from(cc_lb_clock::unix_millis(storage.clock().now())).unwrap_or(i64::MAX);
    sqlx::query(
        "UPDATE upstream_api_key_stop_v1
            SET next_probe_at_ms = MIN(next_probe_at_ms, ?1), updated_at_ms = ?1,
                probe_token = NULL, probe_lease_until_ms = NULL
          WHERE upstream_id = ?2 AND reason = 'billing'",
    )
    .bind(now)
    .bind(id.to_string())
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    Ok(())
}

async fn clear_split_apply_error_in_tx(
    tx: &mut Transaction<'static, Sqlite>,
    id: Uuid,
) -> StorageResult<()> {
    sqlx::query(
        "INSERT INTO upstream_status_v1 (upstream_id, last_apply_error, updated_at)
         VALUES (?, NULL, unixepoch())
         ON CONFLICT (upstream_id) DO UPDATE
         SET last_apply_error = NULL,
             updated_at = unixepoch()",
    )
    .bind(id.to_string())
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    Ok(())
}

/// Reconnect and renewal keep the account, so its bound resources stay valid
/// and only the update time moves.
async fn touch_split_spec_in_tx(
    tx: &mut Transaction<'static, Sqlite>,
    id: Uuid,
) -> StorageResult<()> {
    sqlx::query(
        "UPDATE upstream_spec_v1 SET updated_at = unixepoch() WHERE id = ? AND deleted_at IS NULL",
    )
    .bind(id.to_string())
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    Ok(())
}

async fn bump_split_owner_epoch_in_tx(
    tx: &mut Transaction<'static, Sqlite>,
    id: Uuid,
) -> StorageResult<()> {
    let row = sqlx::query(
        "UPDATE upstream_spec_v1
           SET owner_epoch = owner_epoch + CASE WHEN kind IN ('gemini_api_key','vertex_api_key','vertex_credential','muse_api_key','muse_oauth') THEN 1 ELSE 0 END,
               updated_at = unixepoch()
         WHERE id = ? AND deleted_at IS NULL
         RETURNING id",
    )
    .bind(id.to_string())
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_sqlite_error)?;
    if row.is_none() {
        return Err(conflict("upstream not found"));
    }
    Ok(())
}

async fn ensure_split_spec_revision_in_tx(
    tx: &mut Transaction<'static, Sqlite>,
    id: Uuid,
    expected_revision: u64,
) -> StorageResult<()> {
    let current: Option<i64> = sqlx::query_scalar(
        "SELECT spec_revision FROM upstream_spec_v1 WHERE id = ? AND deleted_at IS NULL",
    )
    .bind(id.to_string())
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    match current {
        Some(current) if i64_to_u64(current, "upstream spec revision")? == expected_revision => {
            Ok(())
        }
        Some(_) => Err(conflict("stale upstream revision")),
        None => Err(conflict("upstream not found")),
    }
}

async fn ensure_split_spec_active_in_tx(
    tx: &mut Transaction<'static, Sqlite>,
    id: Uuid,
) -> StorageResult<()> {
    let row: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM upstream_spec_v1 WHERE id = ? AND deleted_at IS NULL")
            .bind(id.to_string())
            .fetch_optional(&mut **tx)
            .await
            .map_err(map_sqlx_error)?;
    if row.is_none() {
        return Err(conflict("upstream not found"));
    }
    Ok(())
}

pub(super) async fn set_split_status_in_tx(
    tx: &mut Transaction<'static, Sqlite>,
    id: Uuid,
    status: UpstreamStatusUpdate,
) -> StorageResult<bool> {
    if let Some(expected_generation) = status.expected_oauth_token_generation {
        let generation: Option<i64> = sqlx::query_scalar(
            "SELECT oauth_token_generation FROM upstream_oauth_token_v1 WHERE upstream_id = ?",
        )
        .bind(id.to_string())
        .fetch_optional(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
        if i64_to_u64(generation.unwrap_or_default(), "oauth token generation")?
            != expected_generation
        {
            return Err(conflict("stale oauth token generation"));
        }
    }
    if let Some(expected_revision) = status.expected_spec_revision {
        ensure_split_spec_revision_in_tx(tx, id, expected_revision).await?;
    }
    let row = sqlx::query(
        "SELECT spec.kind, spec.credential_mode, spec.enabled, status.last_apply_error, status.last_apply_at, status.last_warmup_at
           FROM upstream_spec_v1 spec
           LEFT JOIN upstream_status_v1 status ON status.upstream_id = spec.id
          WHERE spec.id = ?",
    )
    .bind(id.to_string())
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;

    let kind = row
        .as_ref()
        .map(|row| row.try_get::<String, _>("kind"))
        .transpose()
        .map_err(map_sqlx_error)?;
    let kind = kind.map(parse_kind).transpose()?;
    let mode = row
        .as_ref()
        .zip(kind)
        .map(|(row, kind)| {
            parse_credential_mode_row(
                row.try_get::<String, _>("credential_mode").ok().as_deref(),
                kind,
            )
        })
        .transpose()?;
    let mut current = StatusFields::from_row(row.as_ref())?;
    let reports_wif_terminal = mode == Some(CredentialMode::Wif)
        && status.last_apply_error.as_ref().and_then(Option::as_deref)
            == Some(WIF_RECONFIGURATION_REQUIRED);
    if reports_wif_terminal {
        let enabled: bool = row
            .as_ref()
            .expect("WIF spec exists")
            .try_get("enabled")
            .map_err(map_sqlx_error)?;
        if status.expected_spec_revision.is_none() || !enabled {
            return Err(conflict(
                "terminal WIF status requires an enabled upstream at the observed revision",
            ));
        }
    }
    let wif_terminal_entered = reports_wif_terminal
        && current.last_apply_error.as_deref() != Some(WIF_RECONFIGURATION_REQUIRED);
    if let Some(value) = status.last_apply_error
        && (!kind.zip(mode).is_some_and(|(kind, mode)| {
            has_sticky_credential_failure_for_mode(kind, mode, current.last_apply_error.as_deref())
        }) || kind.zip(mode).is_some_and(|(kind, mode)| {
            credential_failure_is_terminal_for_mode(kind, mode, value.as_deref())
        }))
    {
        current.last_apply_error = value;
    }
    if let Some(value) = status.last_apply_at_unix_secs {
        current.last_apply_at = value
            .map(|unix_secs| u64_to_i64(unix_secs, "last_apply_at"))
            .transpose()?;
    }
    if let Some(value) = status.last_warmup_at_unix_secs {
        current.last_warmup_at = value
            .map(|unix_secs| u64_to_i64(unix_secs, "last_warmup_at"))
            .transpose()?;
    }

    sqlx::query(
        "INSERT INTO upstream_status_v1 (upstream_id, last_apply_error, last_apply_at, last_warmup_at, updated_at)
         VALUES (?, ?, ?, ?, unixepoch())
         ON CONFLICT (upstream_id) DO UPDATE
         SET last_apply_error = excluded.last_apply_error,
             last_apply_at = excluded.last_apply_at,
             last_warmup_at = excluded.last_warmup_at,
             updated_at = unixepoch()",
    )
    .bind(id.to_string())
    .bind(current.last_apply_error)
    .bind(current.last_apply_at)
    .bind(current.last_warmup_at)
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    if wif_terminal_entered {
        sqlx::query("UPDATE upstream_spec_v1 SET spec_revision = spec_revision + 1, wif_auth_revision = spec_revision + 1, updated_at = unixepoch() WHERE id = ?")
            .bind(id.to_string())
            .execute(&mut **tx)
            .await
            .map_err(map_sqlx_error)?;
        sqlx::query("UPDATE upstream_api_key_stop_v1 SET probe_token = NULL, probe_lease_until_ms = NULL WHERE upstream_id = ? AND probe_token IS NOT NULL")
            .bind(id.to_string())
            .execute(&mut **tx)
            .await
            .map_err(map_sqlx_error)?;
    }
    Ok(wif_terminal_entered)
}

pub(crate) fn split_row_to_record(row: SqliteRow) -> StorageResult<UpstreamRecord> {
    let id = row.try_get::<String, _>("id").map_err(map_sqlx_error)?;
    let kind = parse_kind(row.try_get::<String, _>("kind").map_err(map_sqlx_error)?)?;
    let has_wif_columns = row
        .columns()
        .iter()
        .any(|col| col.name() == "credential_mode");
    let (credential_mode, wif_config, wif_config_hash) = if has_wif_columns {
        let mode = parse_credential_mode_row(
            row.try_get::<Option<String>, _>("credential_mode")
                .map_err(map_sqlx_error)?
                .as_deref(),
            kind,
        )?;
        let wif_cfg = row
            .try_get::<Option<String>, _>("wif_config_json")
            .map_err(map_sqlx_error)?
            .map(|value| serde_json::from_str::<WifConfig>(&value))
            .transpose()?;
        let wif_hash = row
            .try_get::<Option<String>, _>("wif_config_hash")
            .map_err(map_sqlx_error)?;
        (mode, wif_cfg, wif_hash)
    } else {
        (kind.default_credential_mode(), None, None)
    };
    let base_url = row
        .try_get::<Option<String>, _>("base_url")
        .map_err(map_sqlx_error)?
        .map(|value| value.parse())
        .transpose()
        .map_err(|error| StorageError::Corrupted {
            message: format!("invalid upstream base_url: {error}"),
        })?;
    let warmup_dialect_plugin = row
        .try_get::<Option<String>, _>("warmup_dialect_plugin")
        .map_err(map_sqlx_error)?
        .map(|value| serde_json::from_str::<UpstreamWarmupDialectPlugin>(&value))
        .transpose()?;
    Ok(UpstreamRecord {
        id: Uuid::parse_str(&id).map_err(|error| StorageError::Corrupted {
            message: format!("invalid upstream id {id}: {error}"),
        })?,
        name: row.try_get("name").map_err(map_sqlx_error)?,
        kind,
        base_url,
        enabled: row.try_get::<i64, _>("enabled").map_err(map_sqlx_error)? != 0,
        oauth_credentials: row
            .try_get::<Option<Vec<u8>>, _>("oauth_credentials")
            .map_err(map_sqlx_error)?
            .map(EncryptedOAuthTokens::from_ciphertext),
        oauth_never_refresh: row
            .try_get::<i64, _>("oauth_never_refresh")
            .map_err(map_sqlx_error)?
            != 0,
        api_key_ciphertext: row.try_get("api_key_ciphertext").map_err(map_sqlx_error)?,
        last_apply_error: row.try_get("last_apply_error").map_err(map_sqlx_error)?,
        last_apply_at_unix_secs: optional_i64_to_u64(
            row.try_get("last_apply_at").map_err(map_sqlx_error)?,
            "last_apply_at",
        )?,
        deleted_at_unix_secs: optional_i64_to_u64(
            row.try_get("deleted_at").map_err(map_sqlx_error)?,
            "deleted_at",
        )?,
        revision: i64_to_u64(
            row.try_get("revision").map_err(map_sqlx_error)?,
            "upstream spec revision",
        )?,
        billing_identity_revision: if has_wif_columns {
            i64_to_u64(
                row.try_get("billing_identity_revision")
                    .map_err(map_sqlx_error)?,
                "billing identity revision",
            )?
        } else {
            0
        },
        wif_auth_revision: if has_wif_columns {
            i64_to_u64(
                row.try_get("wif_auth_revision").map_err(map_sqlx_error)?,
                "WIF auth revision",
            )?
        } else {
            0
        },
        owner_epoch: i64_to_u64(
            row.try_get("owner_epoch").map_err(map_sqlx_error)?,
            "upstream owner epoch",
        )?,
        oauth_token_generation: i64_to_u64(
            row.try_get("oauth_token_generation")
                .map_err(map_sqlx_error)?,
            "oauth token generation",
        )?,
        created_at_unix_secs: i64_to_u64(
            row.try_get("created_at").map_err(map_sqlx_error)?,
            "created_at",
        )?,
        updated_at_unix_secs: i64_to_u64(
            row.try_get("updated_at").map_err(map_sqlx_error)?,
            "updated_at",
        )?,
        warmup_enabled: row
            .try_get::<i64, _>("warmup_enabled")
            .map_err(map_sqlx_error)?
            != 0,
        warmup_dialect_plugin,
        last_warmup_at_unix_secs: optional_i64_to_u64(
            row.try_get("last_warmup_at").map_err(map_sqlx_error)?,
            "last_warmup_at",
        )?,
        workspace_id: row.try_get("workspace_id").map_err(map_sqlx_error)?,
        vertex: vertex_config_from_row(&row, kind)?,
        vertex_credential_type: row
            .try_get::<Option<String>, _>("vertex_credential_type")
            .map_err(map_sqlx_error)?
            .map(|value| {
                cc_lb_domain::VertexCredentialType::parse(&value).ok_or_else(|| {
                    StorageError::Corrupted {
                        message: format!("invalid Vertex credential type: {value}"),
                    }
                })
            })
            .transpose()?,
        vertex_quota_project_id: row
            .try_get("vertex_quota_project_id")
            .map_err(map_sqlx_error)?,
        credential_mode,
        wif_config,
        wif_config_hash,
    })
}

#[derive(Default)]
struct StatusFields {
    last_apply_error: Option<String>,
    last_apply_at: Option<i64>,
    last_warmup_at: Option<i64>,
}

impl StatusFields {
    fn from_row(row: Option<&SqliteRow>) -> StorageResult<Self> {
        let Some(row) = row else {
            return Ok(Self::default());
        };
        Ok(Self {
            last_apply_error: row.try_get("last_apply_error").map_err(map_sqlx_error)?,
            last_apply_at: row.try_get("last_apply_at").map_err(map_sqlx_error)?,
            last_warmup_at: row.try_get("last_warmup_at").map_err(map_sqlx_error)?,
        })
    }
}

fn json_string<T: serde::Serialize>(value: Option<&T>) -> StorageResult<Option<String>> {
    value
        .map(serde_json::to_string)
        .transpose()
        .map_err(Into::into)
}

fn fallback_locations_json(
    vertex: Option<&cc_lb_domain::VertexUpstreamConfig>,
) -> StorageResult<String> {
    let locations = vertex.map_or(&[][..], |config| &config.fallback_locations);
    Ok(serde_json::to_string(locations)?)
}

fn vertex_config_from_row(
    row: &SqliteRow,
    kind: UpstreamKind,
) -> StorageResult<Option<cc_lb_domain::VertexUpstreamConfig>> {
    if !matches!(
        kind,
        UpstreamKind::VertexApiKey | UpstreamKind::VertexCredential
    ) {
        return Ok(None);
    }
    let version = match row
        .try_get::<Option<String>, _>("vertex_api_version")
        .map_err(map_sqlx_error)?
        .as_deref()
    {
        Some("v1") => cc_lb_domain::VertexApiVersion::V1,
        Some("v1beta1") => cc_lb_domain::VertexApiVersion::V1Beta1,
        None => {
            return Err(StorageError::Corrupted {
                message: "Vertex upstream has NULL api version".to_owned(),
            });
        }
        Some(value) => {
            return Err(StorageError::Corrupted {
                message: format!("Vertex upstream has invalid api version: {value}"),
            });
        }
    };
    let express = row
        .try_get::<Option<i64>, _>("vertex_express")
        .map_err(map_sqlx_error)?
        .ok_or_else(|| StorageError::Corrupted {
            message: "Vertex upstream has NULL express flag".to_owned(),
        })?
        != 0;
    if express {
        return Ok(Some(cc_lb_domain::VertexUpstreamConfig {
            target: cc_lb_domain::VertexTarget::Express,
            api_version: version,
            fallback_locations: Vec::new(),
        }));
    }
    let project_id = row
        .try_get::<Option<String>, _>("vertex_project_id")
        .map_err(map_sqlx_error)?;
    let location = row
        .try_get::<Option<String>, _>("vertex_location")
        .map_err(map_sqlx_error)?;
    let fallback_locations = serde_json::from_str(
        row.try_get::<&str, _>("vertex_fallback_locations")
            .map_err(map_sqlx_error)?,
    )?;
    Ok(project_id.zip(location).map(
        |(project_id, location)| cc_lb_domain::VertexUpstreamConfig {
            target: cc_lb_domain::VertexTarget::Regional {
                project_id: project_id.into_boxed_str(),
                location: location.into_boxed_str(),
            },
            api_version: version,
            fallback_locations,
        },
    ))
}

fn parse_credential_mode_row(
    raw: Option<&str>,
    kind: UpstreamKind,
) -> StorageResult<CredentialMode> {
    match raw {
        None => Ok(kind.default_credential_mode()),
        Some("stored_secret") if kind.credential_kind() == CredentialKind::Oauth => {
            Ok(CredentialMode::Oauth)
        }
        Some(other) => other
            .parse::<CredentialMode>()
            .map_err(|_| StorageError::Corrupted {
                message: format!("invalid credential_mode `{other}`"),
            }),
    }
}

fn parse_kind(value: String) -> StorageResult<UpstreamKind> {
    match value.as_str() {
        "anthropic_api_key" => Ok(UpstreamKind::AnthropicApiKey),
        "anthropic_oauth" => Ok(UpstreamKind::AnthropicOauth),
        "openai_api_key" => Ok(UpstreamKind::OpenaiApiKey),
        "openai_oauth" => Ok(UpstreamKind::OpenaiOauth),
        "gemini_api_key" => Ok(UpstreamKind::GeminiApiKey),
        "gemini_oauth" => Ok(UpstreamKind::GeminiOauth),
        "vertex_api_key" => Ok(UpstreamKind::VertexApiKey),
        "vertex_credential" => Ok(UpstreamKind::VertexCredential),
        "xai_api_key" => Ok(UpstreamKind::XaiApiKey),
        "xai_oauth" => Ok(UpstreamKind::XaiOauth),
        "muse_api_key" => Ok(UpstreamKind::MuseApiKey),
        "muse_oauth" => Ok(UpstreamKind::MuseOauth),
        other => Err(StorageError::Corrupted {
            message: format!("invalid upstream kind {other}"),
        }),
    }
}

pub(crate) fn optional_i64_to_u64(value: Option<i64>, field: &str) -> StorageResult<Option<u64>> {
    value.map(|value| i64_to_u64(value, field)).transpose()
}

pub(crate) fn usize_to_i64(value: usize, field: &str) -> StorageResult<i64> {
    i64::try_from(value).map_err(|_| StorageError::Fatal {
        message: format!("{field} cannot be represented as sqlite integer"),
    })
}

pub(crate) fn u64_to_i64(value: u64, field: &str) -> StorageResult<i64> {
    i64::try_from(value).map_err(|_| StorageError::Fatal {
        message: format!("{field} cannot be represented as sqlite integer"),
    })
}

pub(crate) fn i64_to_u64(value: i64, field: &str) -> StorageResult<u64> {
    u64::try_from(value).map_err(|_| StorageError::Corrupted {
        message: format!("{field} is negative"),
    })
}

pub(crate) fn now_unix_secs_u64(clock: &dyn Clock) -> StorageResult<u64> {
    Ok(unix_secs(clock.now()))
}

pub(crate) fn conflict(message: impl Into<String>) -> StorageError {
    StorageError::Conflict {
        message: message.into(),
    }
}

fn map_sqlite_error(error: sqlx::Error) -> StorageError {
    if error
        .as_database_error()
        .is_some_and(|database_error| database_error.is_unique_violation())
    {
        return conflict(error.to_string());
    }
    map_sqlx_error(error)
}
