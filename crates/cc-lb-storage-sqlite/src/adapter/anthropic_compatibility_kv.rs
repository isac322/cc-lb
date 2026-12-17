use async_trait::async_trait;
use cc_lb_storage_api::{
    AnthropicCompatibilityKvStore, CODEX_MODEL_CATALOG_META_PREFIX, CodexCatalogChange,
    CodexCatalogWrite, CompatibilityKvRecord, StorageError, StorageResult,
    codex_catalog_value_revision, codex_model_catalog_meta_key,
};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use uuid::Uuid;

use crate::{SqliteStorage, map_sqlx_error};

#[async_trait]
impl AnthropicCompatibilityKvStore for SqliteStorage {
    async fn put_compatibility_kv_value(
        &self,
        key: &str,
        value: &str,
        observed_at_unix_secs: u64,
        source_url: Option<&str>,
    ) -> StorageResult<()> {
        u64_to_i64(
            observed_at_unix_secs,
            "anthropic compatibility kv observed_at_unix_secs",
        )?;
        let record = CompatibilityKvRecord {
            key: key.to_owned(),
            value: value.to_owned(),
            last_updated_at_unix_secs: observed_at_unix_secs,
            last_attempt_at_unix_secs: observed_at_unix_secs,
            last_error: None,
            source_url: source_url.map(str::to_owned),
        };
        put_record(self, &record).await
    }

    async fn put_codex_catalog(&self, write: &CodexCatalogWrite<'_>) -> StorageResult<bool> {
        let upstream = write.upstream;
        let Some(credentials) = upstream.oauth_credentials.as_ref() else {
            return Ok(false);
        };
        let mut tx = self.begin_immediate().await?;
        let generation = u64_to_i64(upstream.oauth_token_generation, "oauth token generation")?;
        let active: Option<i32> = sqlx::query_scalar(
            "SELECT 1 FROM upstream_spec_v1 spec \
             JOIN upstream_oauth_token_v1 token ON token.upstream_id = spec.id \
             WHERE spec.id = ? AND spec.deleted_at IS NULL AND spec.kind = 'openai_oauth' \
               AND spec.base_url IS ? AND token.oauth_token_generation = ? \
               AND token.oauth_credentials_ciphertext = ?",
        )
        .bind(upstream.id.to_string())
        .bind(upstream.base_url.as_ref().map(url::Url::as_str))
        .bind(generation)
        .bind(credentials.ciphertext())
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let epoch: Option<String> = sqlx::query_scalar("SELECT value FROM meta_v1 WHERE key = ?")
            .bind(write.reset_epoch_key)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        if active.is_none()
            || epoch.as_deref().map(Uuid::parse_str).transpose().ok() != Some(write.reset_epoch)
        {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Ok(false);
        }

        let key = codex_model_catalog_meta_key(upstream.id);
        let observed_at_unix_secs = write.observed_at_unix_millis / 1000;
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT value FROM anthropic_compatibility_kv_v1 WHERE key = ? \
             AND CASE WHEN json_valid(value) \
                 THEN json_extract(value, '$.last_updated_at_unix_secs') >= ? END",
        )
        .bind(&key)
        .bind(u64_to_i64(
            observed_at_unix_secs,
            "codex catalog observed_at_unix_secs",
        )?)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        fn clean_account(account: Option<&str>) -> Option<&str> {
            account.map(str::trim).filter(|account| !account.is_empty())
        }
        #[derive(Deserialize)]
        struct SnapshotFence {
            account_id: Option<String>,
            base_url: String,
            observed_at_unix_millis: Option<u64>,
        }
        if let Some(existing) = existing
            && let Ok(record) = serde_json::from_str::<CompatibilityKvPayload>(&existing)
            && let Ok(snapshot) = serde_json::from_str::<SnapshotFence>(&record.value)
            && clean_account(snapshot.account_id.as_deref()) == clean_account(write.account_id)
            && snapshot.base_url.trim().trim_end_matches('/')
                == write.source_url.trim().trim_end_matches('/')
            && (record.last_updated_at_unix_secs > observed_at_unix_secs
                || record.value == write.value
                || snapshot
                    .observed_at_unix_millis
                    .unwrap_or(record.last_updated_at_unix_secs.saturating_mul(1000))
                    > write.observed_at_unix_millis)
        {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Ok(false);
        }

        let payload = serde_json::to_string(&CompatibilityKvPayload {
            value: write.value,
            last_updated_at_unix_secs: observed_at_unix_secs,
            last_attempt_at_unix_secs: observed_at_unix_secs,
            last_error: None,
            source_url: Some(write.source_url),
        })?;
        sqlx::query(UPSERT_KV)
            .bind(&key)
            .bind(payload)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(true)
    }

    async fn read_codex_catalog_changes(
        &self,
        known: &[(Uuid, Option<String>)],
    ) -> StorageResult<Vec<CodexCatalogChange>> {
        if known.is_empty() {
            return Ok(Vec::new());
        }
        // SQLite is in-process and has no durable tuple identity for UPDATE.
        // Fingerprint the existing encoding before decoding changed documents.
        let ids = serde_json::to_string(&known.iter().map(|(id, _)| id).collect::<Vec<_>>())?;
        let rows: Vec<(Option<String>,)> = sqlx::query_as(
            "SELECT kv.value FROM json_each(?) wanted \
             LEFT JOIN anthropic_compatibility_kv_v1 kv ON kv.key = ? || wanted.value \
             ORDER BY wanted.key",
        )
        .bind(ids)
        .bind(CODEX_MODEL_CATALOG_META_PREFIX)
        .fetch_all(self.pool())
        .await
        .map_err(map_sqlx_error)?;

        Ok(known
            .iter()
            .zip(rows)
            .filter_map(|((upstream_id, previous), (payload,))| {
                let revision = payload.as_deref().map(codex_catalog_value_revision);
                if &revision == previous {
                    return None;
                }
                let value = payload.and_then(|payload| {
                    serde_json::from_str::<CompatibilityKvPayload>(&payload)
                        .ok()
                        .map(|kv| kv.value)
                });
                Some(CodexCatalogChange {
                    upstream_id: *upstream_id,
                    revision,
                    value,
                })
            })
            .collect())
    }

    async fn put_compatibility_kv_failure(
        &self,
        key: &str,
        attempted_at_unix_secs: u64,
        error: &str,
    ) -> StorageResult<()> {
        u64_to_i64(
            attempted_at_unix_secs,
            "anthropic compatibility kv attempted_at_unix_secs",
        )?;
        let Some(mut record) = self.get_compatibility_kv(key).await? else {
            return Ok(());
        };
        record.last_attempt_at_unix_secs = attempted_at_unix_secs;
        record.last_error = Some(error.to_owned());
        put_record(self, &record).await
    }

    async fn get_compatibility_kv(
        &self,
        key: &str,
    ) -> StorageResult<Option<CompatibilityKvRecord>> {
        let row = sqlx::query("SELECT key, value FROM anthropic_compatibility_kv_v1 WHERE key = ?")
            .bind(key)
            .fetch_optional(self.pool())
            .await
            .map_err(map_sqlx_error)?;

        row.map(row_to_record).transpose()
    }
}

const UPSERT_KV: &str = "INSERT INTO anthropic_compatibility_kv_v1 (key, value) VALUES (?, ?) \
                         ON CONFLICT(key) DO UPDATE SET value = excluded.value";

async fn put_record(storage: &SqliteStorage, record: &CompatibilityKvRecord) -> StorageResult<()> {
    let payload = serde_json::to_string(&CompatibilityKvPayload::from(record))?;
    sqlx::query(UPSERT_KV)
        .bind(&record.key)
        .bind(payload)
        .execute(storage.pool())
        .await
        .map_err(map_sqlx_error)?;
    Ok(())
}

fn row_to_record(row: sqlx::sqlite::SqliteRow) -> StorageResult<CompatibilityKvRecord> {
    let key: String = row.try_get("key").map_err(map_sqlx_error)?;
    let payload: String = row.try_get("value").map_err(map_sqlx_error)?;
    let payload: CompatibilityKvPayload = serde_json::from_str(&payload)?;
    Ok(CompatibilityKvRecord {
        key,
        value: payload.value,
        last_updated_at_unix_secs: payload.last_updated_at_unix_secs,
        last_attempt_at_unix_secs: payload.last_attempt_at_unix_secs,
        last_error: payload.last_error,
        source_url: payload.source_url,
    })
}

#[derive(Debug, Serialize, Deserialize)]
struct CompatibilityKvPayload<T = String> {
    value: T,
    last_updated_at_unix_secs: u64,
    last_attempt_at_unix_secs: u64,
    last_error: Option<T>,
    source_url: Option<T>,
}

impl<'a> From<&'a CompatibilityKvRecord> for CompatibilityKvPayload<&'a str> {
    fn from(record: &'a CompatibilityKvRecord) -> Self {
        Self {
            value: &record.value,
            last_updated_at_unix_secs: record.last_updated_at_unix_secs,
            last_attempt_at_unix_secs: record.last_attempt_at_unix_secs,
            last_error: record.last_error.as_deref(),
            source_url: record.source_url.as_deref(),
        }
    }
}

fn u64_to_i64(value: u64, field: &str) -> StorageResult<i64> {
    i64::try_from(value).map_err(|_| StorageError::InvalidInput {
        field: field.to_owned(),
        reason: "value exceeds i64::MAX".to_owned(),
    })
}
