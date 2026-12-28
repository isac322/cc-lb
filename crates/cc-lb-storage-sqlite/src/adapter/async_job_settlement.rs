use async_trait::async_trait;
use cc_lb_storage_api::{
    AsyncJobKey, AsyncJobRecord, AsyncJobSettlement, AsyncJobSettlementStore, StorageResult,
};

use super::upstreams::usize_to_i64;
use crate::{SqliteStorage, map_sqlx_error};

#[async_trait]
impl AsyncJobSettlementStore for SqliteStorage {
    async fn record_created(&self, record: AsyncJobRecord) -> StorageResult<()> {
        sqlx::query(
            "INSERT INTO async_job_settlements_v1 \
             (provider, upstream_id, job_kind, job_id, principal_id, model, create_request_id, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(provider, upstream_id, job_kind, job_id) DO NOTHING",
        )
        .bind(record.key.provider.as_str())
        .bind(record.key.upstream_id.to_string())
        .bind(record.key.kind.as_str())
        .bind(&record.key.job_id)
        .bind(&record.principal_id)
        .bind(record.model.as_deref())
        .bind(&record.create_request_id)
        .bind(record.created_at_unix_secs)
        .execute(self.pool())
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn prune_async_jobs_created_before(
        &self,
        cutoff_unix_secs: i64,
        batch_size: usize,
    ) -> StorageResult<u64> {
        let removed = sqlx::query(
            "DELETE FROM async_job_settlements_v1 \
             WHERE rowid IN ( \
                 SELECT rowid FROM async_job_settlements_v1 \
                 WHERE created_at < ? \
                 ORDER BY created_at \
                 LIMIT ? \
             )",
        )
        .bind(cutoff_unix_secs)
        .bind(usize_to_i64(batch_size, "async job prune batch size")?)
        .execute(self.pool())
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();
        Ok(removed)
    }

    async fn try_settle(
        &self,
        key: &AsyncJobKey,
        settled_at_unix_secs: i64,
    ) -> StorageResult<AsyncJobSettlement> {
        // Commit explicitly: the caller bills on `Claimed`, so the claim must be
        // durable before it is returned.
        let mut tx = self.begin_immediate().await?;
        let claimed: Option<(String, Option<String>, String, i64)> = sqlx::query_as(
            "UPDATE async_job_settlements_v1 SET settled_at = ? \
             WHERE provider = ? AND upstream_id = ? AND job_kind = ? AND job_id = ? \
               AND settled_at IS NULL \
             RETURNING principal_id, model, create_request_id, created_at",
        )
        .bind(settled_at_unix_secs)
        .bind(key.provider.as_str())
        .bind(key.upstream_id.to_string())
        .bind(key.kind.as_str())
        .bind(&key.job_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let Some((principal_id, model, create_request_id, created_at_unix_secs)) = claimed else {
            let recorded: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM async_job_settlements_v1 \
                 WHERE provider = ? AND upstream_id = ? AND job_kind = ? AND job_id = ?",
            )
            .bind(key.provider.as_str())
            .bind(key.upstream_id.to_string())
            .bind(key.kind.as_str())
            .bind(&key.job_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
            return Ok(if recorded.is_some() {
                AsyncJobSettlement::AlreadySettled
            } else {
                AsyncJobSettlement::NotRecorded
            });
        };
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(AsyncJobSettlement::Claimed(AsyncJobRecord {
            key: key.clone(),
            principal_id,
            model,
            create_request_id,
            created_at_unix_secs,
        }))
    }
}
