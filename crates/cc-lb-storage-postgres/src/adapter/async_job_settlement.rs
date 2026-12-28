use async_trait::async_trait;
use cc_lb_storage_api::{
    AsyncJobKey, AsyncJobRecord, AsyncJobSettlement, AsyncJobSettlementStore, StorageResult,
};

use crate::{
    adapter::{PostgresStorage, u64_to_i64},
    error_map::map_sqlx_error,
};

#[async_trait]
impl AsyncJobSettlementStore for PostgresStorage {
    async fn record_created(&self, record: AsyncJobRecord) -> StorageResult<()> {
        sqlx::query(
            "INSERT INTO async_job_settlements_v1 \
             (provider, upstream_id, job_kind, job_id, principal_id, model, create_request_id, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
             ON CONFLICT (provider, upstream_id, job_kind, job_id) DO NOTHING",
        )
        .bind(record.key.provider.as_str())
        .bind(record.key.upstream_id)
        .bind(record.key.kind.as_str())
        .bind(&record.key.job_id)
        .bind(&record.principal_id)
        .bind(record.model.as_deref())
        .bind(&record.create_request_id)
        .bind(record.created_at_unix_secs)
        .execute(&self.pool)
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
             WHERE ctid IN ( \
                 SELECT ctid FROM async_job_settlements_v1 \
                 WHERE created_at < $1 \
                 ORDER BY created_at \
                 LIMIT $2 \
                 FOR UPDATE SKIP LOCKED \
             )",
        )
        .bind(cutoff_unix_secs)
        .bind(u64_to_i64(batch_size as u64, "async job prune batch size")?)
        .execute(&self.pool)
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
        let claimed: Option<(String, Option<String>, String, i64)> = sqlx::query_as(
            "UPDATE async_job_settlements_v1 SET settled_at = $1 \
             WHERE provider = $2 AND upstream_id = $3 AND job_kind = $4 AND job_id = $5 \
               AND settled_at IS NULL \
             RETURNING principal_id, model, create_request_id, created_at",
        )
        .bind(settled_at_unix_secs)
        .bind(key.provider.as_str())
        .bind(key.upstream_id)
        .bind(key.kind.as_str())
        .bind(&key.job_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        let Some((principal_id, model, create_request_id, created_at_unix_secs)) = claimed else {
            // A creation can commit between the two statements. Its row is
            // unsettled, so the caller must try again.
            let settled: Option<bool> = sqlx::query_scalar(
                "SELECT settled_at IS NOT NULL FROM async_job_settlements_v1 \
                 WHERE provider = $1 AND upstream_id = $2 AND job_kind = $3 AND job_id = $4",
            )
            .bind(key.provider.as_str())
            .bind(key.upstream_id)
            .bind(key.kind.as_str())
            .bind(&key.job_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            return Ok(if settled == Some(true) {
                AsyncJobSettlement::AlreadySettled
            } else {
                AsyncJobSettlement::NotRecorded
            });
        };
        Ok(AsyncJobSettlement::Claimed(AsyncJobRecord {
            key: key.clone(),
            principal_id,
            model,
            create_request_id,
            created_at_unix_secs,
        }))
    }
}
