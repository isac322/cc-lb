use async_trait::async_trait;
use cc_lb_clock::unix_secs;
use cc_lb_storage_api::upstream::{
    WIF_RECONFIGURATION_REQUIRED, WifRecheckLease, WifRecheckOutcome, WifRecheckState,
    WifRecheckStatus, WifRecheckStore,
};
use cc_lb_storage_api::{ChangeChannel, StorageError, StorageResult, UpstreamStatusUpdate};
use uuid::Uuid;

use super::audit::insert_audit_entry;
use super::notifier::publish_change;
use super::upstreams::{clear_wif_credential_failure_in_tx, set_split_status_in_tx};
use crate::{SqliteStorage, map_sqlx_error};

fn integer(value: u64) -> StorageResult<i64> {
    i64::try_from(value).map_err(|_| StorageError::Fatal {
        message: "WIF recheck timestamp or revision is out of range".into(),
    })
}

fn parse_id(value: &str) -> StorageResult<Uuid> {
    value.parse().map_err(|_| StorageError::Corrupted {
        message: "invalid WIF recheck UUID".into(),
    })
}

#[async_trait]
impl WifRecheckStore for SqliteStorage {
    async fn enqueue_wif_recheck(
        &self,
        upstream_id: Uuid,
        revision: u64,
        requested_by: &str,
    ) -> StorageResult<Uuid> {
        let mut tx = self.begin_immediate().await?;
        let upstream_id = upstream_id.to_string();
        let revision = integer(revision)?;
        let live: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM upstream_spec_v1 WHERE id = ? AND spec_revision = ?
                             AND deleted_at IS NULL AND credential_mode = 'wif')",
        )
        .bind(&upstream_id)
        .bind(revision)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        if !live {
            return Err(StorageError::Conflict {
                message: "stale WIF credential".into(),
            });
        }
        let now = integer(unix_secs(self.clock().now()))?;
        sqlx::query(
            "UPDATE upstream_wif_recheck_v1
             SET status = CASE WHEN spec_revision <> ?1 THEN 'superseded' ELSE 'unreachable' END,
                 finished_at = ?2, lease_token = NULL, lease_until = NULL
             WHERE upstream_id = ?3 AND status = 'pending'
               AND (spec_revision <> ?1 OR expires_at <= ?2)",
        )
        .bind(revision)
        .bind(now)
        .bind(&upstream_id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT id FROM upstream_wif_recheck_v1 WHERE upstream_id = ? AND status = 'pending'",
        )
        .bind(&upstream_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let id = match existing {
            Some(id) => parse_id(&id)?,
            None => {
                let id = Uuid::new_v4();
                sqlx::query(
                    "INSERT INTO upstream_wif_recheck_v1
                     (id, upstream_id, spec_revision, requested_by, requested_at, expires_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?5 + 300)",
                )
                .bind(id.to_string())
                .bind(&upstream_id)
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
        let row: Option<(String, String)> = sqlx::query_as(
            "SELECT job.id, CASE
                WHEN job.status <> 'pending' THEN job.status
                WHEN spec.spec_revision <> job.spec_revision THEN 'superseded'
                WHEN job.expires_at <= ?1 THEN 'unreachable'
                ELSE 'pending' END
             FROM upstream_wif_recheck_v1 job
             JOIN upstream_spec_v1 spec ON spec.id = job.upstream_id
             WHERE job.upstream_id = ?2 AND spec.deleted_at IS NULL
               AND (?3 IS NULL OR job.id = ?3)
             ORDER BY job.sequence DESC LIMIT 1",
        )
        .bind(integer(unix_secs(self.clock().now()))?)
        .bind(upstream_id.to_string())
        .bind(recheck_id.map(|id| id.to_string()))
        .fetch_optional(self.pool())
        .await
        .map_err(map_sqlx_error)?;
        row.map(|(id, status)| {
            Ok(WifRecheckStatus {
                recheck_id: parse_id(&id)?,
                status: WifRecheckState::from_storage(&status)?,
            })
        })
        .transpose()
    }

    async fn claim_wif_recheck(&self, token: Uuid) -> StorageResult<Option<WifRecheckLease>> {
        let now = integer(unix_secs(self.clock().now()))?;
        let row: Option<(String, String, i64)> = sqlx::query_as(
            "UPDATE upstream_wif_recheck_v1 SET lease_token = ?1, lease_until = ?2 + 60
             WHERE sequence = (
               SELECT sequence FROM upstream_wif_recheck_v1
               WHERE status = 'pending' AND expires_at > ?2
                 AND (lease_until IS NULL OR lease_until <= ?2)
               ORDER BY sequence LIMIT 1
             ) RETURNING id, upstream_id, spec_revision",
        )
        .bind(token.to_string())
        .bind(now)
        .fetch_optional(self.pool())
        .await
        .map_err(map_sqlx_error)?;
        row.map(|(id, upstream_id, revision)| {
            Ok(WifRecheckLease {
                recheck_id: parse_id(&id)?,
                upstream_id: parse_id(&upstream_id)?,
                revision: u64::try_from(revision).map_err(|_| StorageError::Corrupted {
                    message: "invalid WIF recheck revision".into(),
                })?,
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
        let mut tx = self.begin_immediate().await?;
        let upstream_id = lease.upstream_id.to_string();
        let revision = integer(lease.revision)?;
        let spec: Option<(bool, bool)> = sqlx::query_as(
            "SELECT enabled, kind = 'anthropic_api_key' FROM upstream_spec_v1
               WHERE id = ? AND spec_revision = ?
               AND deleted_at IS NULL AND credential_mode = 'wif'",
        )
        .bind(&upstream_id)
        .bind(revision)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let outcome = if spec.is_some() {
            outcome
        } else {
            WifRecheckOutcome::Superseded
        };
        let settled_at = unix_secs(self.clock().now());
        let now = integer(settled_at)?;
        let settled = sqlx::query(
            "UPDATE upstream_wif_recheck_v1
             SET status = ?1, finished_at = ?2, lease_token = NULL, lease_until = NULL
             WHERE id = ?3 AND upstream_id = ?4 AND spec_revision = ?5
               AND status = 'pending' AND lease_token = ?6 AND lease_until > ?2 AND expires_at > ?2",
        )
        .bind(outcome.as_str())
        .bind(now)
        .bind(lease.recheck_id.to_string())
        .bind(&upstream_id)
        .bind(revision)
        .bind(lease.token.to_string())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected() != 0;
        if !settled {
            return Ok(false);
        }
        let changed = match outcome {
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
                           updated_at_unix_secs = ?
                         WHERE upstream_id = ?",
                    )
                    .bind(now)
                    .bind(&upstream_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(map_sqlx_error)?;
                }
                clear_wif_credential_failure_in_tx(self, &mut tx, lease.upstream_id, lease.revision)
                    .await?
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
                .await?
            }
            _ => false,
        };
        insert_audit_entry(
            &mut *tx,
            &outcome.completion_audit(lease, settled_at),
            map_sqlx_error,
        )
        .await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        if changed {
            publish_change(ChangeChannel::Upstream, &upstream_id);
        }
        Ok(true)
    }
}
