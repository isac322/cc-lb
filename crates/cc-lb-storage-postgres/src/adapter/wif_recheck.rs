use async_trait::async_trait;
use cc_lb_storage_api::upstream::{
    WIF_RECONFIGURATION_REQUIRED, WifRecheckLease, WifRecheckOutcome, WifRecheckState,
    WifRecheckStatus, WifRecheckStore,
};
use cc_lb_storage_api::{StorageResult, UpstreamStatusUpdate};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::audit::insert_audit_entry;
use super::upstreams::{clear_wif_credential_failure_in_tx, set_split_status_in_tx};
use super::{PostgresStorage, conflict, i64_to_u64, u64_to_i64};
use crate::error_map::map_sqlx_error;

// Use the database clock across replicas and sample it after acquiring any spec lock.
async fn now(tx: &mut Transaction<'_, Postgres>) -> StorageResult<i64> {
    sqlx::query_scalar("SELECT floor(extract(epoch FROM clock_timestamp()))::bigint")
        .fetch_one(&mut **tx)
        .await
        .map_err(map_sqlx_error)
}

async fn lock_spec(
    tx: &mut Transaction<'_, Postgres>,
    upstream_id: Uuid,
    revision: i64,
) -> StorageResult<Option<(bool, bool)>> {
    sqlx::query_as(
        "SELECT enabled, kind = 'anthropic_api_key' FROM upstream_spec_v1
           WHERE id = $1 AND spec_revision = $2
           AND deleted_at IS NULL AND credential_mode = 'wif' FOR UPDATE",
    )
    .bind(upstream_id)
    .bind(revision)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_sqlx_error)
}

#[async_trait]
impl WifRecheckStore for PostgresStorage {
    async fn enqueue_wif_recheck(
        &self,
        upstream_id: Uuid,
        revision: u64,
        requested_by: &str,
    ) -> StorageResult<Uuid> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let revision = u64_to_i64(revision, "WIF recheck revision")?;
        if lock_spec(&mut tx, upstream_id, revision).await?.is_none() {
            return Err(conflict("stale WIF credential"));
        }
        let now = now(&mut tx).await?;
        sqlx::query(
            "UPDATE upstream_wif_recheck_v1
             SET status = CASE WHEN spec_revision <> $1 THEN 'superseded' ELSE 'unreachable' END,
                 finished_at = $2, lease_token = NULL, lease_until = NULL
             WHERE upstream_id = $3 AND status = 'pending'
               AND (spec_revision <> $1 OR expires_at <= $2)",
        )
        .bind(revision)
        .bind(now)
        .bind(upstream_id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let existing = sqlx::query_scalar(
            "SELECT id FROM upstream_wif_recheck_v1 WHERE upstream_id = $1 AND status = 'pending'",
        )
        .bind(upstream_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let id = match existing {
            Some(id) => id,
            None => {
                let id = Uuid::new_v4();
                sqlx::query(
                    "INSERT INTO upstream_wif_recheck_v1
                     (id, upstream_id, spec_revision, requested_by, requested_at, expires_at)
                     VALUES ($1, $2, $3, $4, $5, $5 + 300)",
                )
                .bind(id)
                .bind(upstream_id)
                .bind(revision)
                .bind(requested_by)
                .bind(now)
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
                id
            }
        };
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(id)
    }

    async fn get_wif_recheck(
        &self,
        upstream_id: Uuid,
        recheck_id: Option<Uuid>,
    ) -> StorageResult<Option<WifRecheckStatus>> {
        let row: Option<(Uuid, String)> = sqlx::query_as(
            "SELECT job.id, CASE
                WHEN job.status <> 'pending' THEN job.status
                WHEN spec.spec_revision <> job.spec_revision THEN 'superseded'
                WHEN job.expires_at <= floor(extract(epoch FROM clock_timestamp()))::bigint THEN 'unreachable'
                ELSE 'pending' END
             FROM upstream_wif_recheck_v1 job
             JOIN upstream_spec_v1 spec ON spec.id = job.upstream_id
             WHERE job.upstream_id = $1 AND spec.deleted_at IS NULL
               AND ($2::uuid IS NULL OR job.id = $2)
             ORDER BY job.sequence DESC LIMIT 1",
        )
        .bind(upstream_id)
        .bind(recheck_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(|(recheck_id, status)| {
            Ok(WifRecheckStatus {
                recheck_id,
                status: WifRecheckState::from_storage(&status)?,
            })
        })
        .transpose()
    }

    async fn claim_wif_recheck(&self, token: Uuid) -> StorageResult<Option<WifRecheckLease>> {
        let row: Option<(Uuid, Uuid, i64)> = sqlx::query_as(
            "WITH cutoff AS (SELECT floor(extract(epoch FROM clock_timestamp()))::bigint AS ts),
             candidate AS (
               SELECT sequence, cutoff.ts FROM upstream_wif_recheck_v1, cutoff
               WHERE status = 'pending' AND expires_at > cutoff.ts
                 AND (lease_until IS NULL OR lease_until <= cutoff.ts)
               ORDER BY sequence LIMIT 1 FOR UPDATE OF upstream_wif_recheck_v1 SKIP LOCKED
             ) UPDATE upstream_wif_recheck_v1 job SET lease_token = $1, lease_until = candidate.ts + 60
               FROM candidate WHERE job.sequence = candidate.sequence
               RETURNING job.id, job.upstream_id, job.spec_revision",
        )
        .bind(token)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(|(recheck_id, upstream_id, revision)| {
            Ok(WifRecheckLease {
                recheck_id,
                upstream_id,
                revision: i64_to_u64(revision, "WIF recheck revision")?,
                token,
            })
        })
        .transpose()
    }

    async fn finish_wif_recheck(
        &self,
        lease: WifRecheckLease,
        outcome: WifRecheckOutcome,
    ) -> StorageResult<bool> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let revision = u64_to_i64(lease.revision, "WIF recheck revision")?;
        let spec = lock_spec(&mut tx, lease.upstream_id, revision).await?;
        let outcome = if spec.is_some() {
            outcome
        } else {
            WifRecheckOutcome::Superseded
        };
        let settled_at: Option<i64> = sqlx::query_scalar(
            "UPDATE upstream_wif_recheck_v1
             SET status = $1, finished_at = floor(extract(epoch FROM clock_timestamp()))::bigint,
                 lease_token = NULL, lease_until = NULL
             WHERE id = $2 AND upstream_id = $3 AND spec_revision = $4 AND status = 'pending'
               AND lease_token = $5 AND lease_until > floor(extract(epoch FROM clock_timestamp()))::bigint
               AND expires_at > floor(extract(epoch FROM clock_timestamp()))::bigint
             RETURNING finished_at",
        )
        .bind(outcome.as_str())
        .bind(lease.recheck_id)
        .bind(lease.upstream_id)
        .bind(revision)
        .bind(lease.token)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let Some(settled_at) = settled_at else {
            return Ok(false);
        };
        match outcome {
            WifRecheckOutcome::Exchanged => {
                if spec.is_some_and(|(_, anthropic)| anthropic) {
                    // The version invalidates cached reporting tokens and the
                    // released claim fences any in-flight reporting result.
                    sqlx::query(
                        "UPDATE upstream_api_key_details_v1 SET
                           access_revision = access_revision + 1,
                           usage_report_state = CASE WHEN usage_report_state IN ('denied', 'error')
                               THEN NULL ELSE usage_report_state END,
                           provider_report_state = CASE WHEN usage_report_state IN ('denied', 'error')
                               THEN NULL ELSE provider_report_state END,
                           provider_report_status_metadata_json = CASE WHEN usage_report_state IN ('denied', 'error')
                               THEN NULL ELSE provider_report_status_metadata_json END,
                           usage_next_poll_after_unix_secs = NULL,
                           usage_poll_failures = 0,
                           usage_poll_claim_token = NULL,
                           usage_poll_claim_lease_until_unix_secs = NULL,
                           updated_at_unix_secs = $1
                         WHERE upstream_id = $2",
                    )
                    .bind(settled_at)
                    .bind(lease.upstream_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(map_sqlx_error)?;
                }
                clear_wif_credential_failure_in_tx(
                    self,
                    &mut tx,
                    lease.upstream_id,
                    lease.revision,
                )
                .await?;
            }
            WifRecheckOutcome::Terminal if spec.is_some_and(|(enabled, _)| enabled) => {
                set_split_status_in_tx(
                    &mut tx,
                    lease.upstream_id,
                    UpstreamStatusUpdate {
                        last_apply_error: Some(Some(WIF_RECONFIGURATION_REQUIRED.to_owned())),
                        expected_spec_revision: Some(lease.revision),
                        ..Default::default()
                    },
                )
                .await?;
            }
            _ => (),
        }
        let audit = outcome.completion_audit(
            lease,
            i64_to_u64(settled_at, "WIF recheck completion time")?,
        );
        insert_audit_entry(&mut *tx, &audit, map_sqlx_error).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(true)
    }
}
