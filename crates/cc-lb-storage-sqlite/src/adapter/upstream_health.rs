use async_trait::async_trait;
use cc_lb_clock::unix_millis;
use cc_lb_storage_api::{
    ApiKeyProbeOutcome, ApiKeyStop, ProbeLeaseResult, StorageError, StorageResult,
    UpstreamHealthSnapshot, UpstreamHealthStateStore, UpstreamHealthUpsert, WifBillingBackfill,
    WifBillingState,
};
use sqlx::Row;
use uuid::Uuid;

use crate::{SqliteStorage, map_sqlx_error};

fn u64_to_i64(value: u64, field: &str) -> StorageResult<i64> {
    i64::try_from(value).map_err(|_| StorageError::InvalidInput {
        field: field.to_owned(),
        reason: "value exceeds i64::MAX".to_owned(),
    })
}

fn snapshot_from_sqlite_row(
    row: &sqlx::sqlite::SqliteRow,
    now_ms: i64,
) -> StorageResult<UpstreamHealthSnapshot> {
    let upstream_raw: String = row.try_get("upstream_id").map_err(map_sqlx_error)?;
    let upstream_id = Uuid::parse_str(&upstream_raw).map_err(|err| StorageError::Fatal {
        message: format!("invalid upstream_id in upstream_health_state_v1: {err}"),
    })?;
    let version: i64 = row.try_get("version").map_err(map_sqlx_error)?;
    let lane_a_state: i64 = row.try_get("lane_a_state").map_err(map_sqlx_error)?;
    let demoted_until_ms: Option<i64> = row.try_get("demoted_until_ms").map_err(map_sqlx_error)?;
    let rl_until_ms: Option<i64> = row
        .try_get("rate_limited_until_ms")
        .map_err(map_sqlx_error)?;
    let failure_streak: i64 = row.try_get("failure_streak").map_err(map_sqlx_error)?;
    let last_reason: i64 = row.try_get("last_reason").map_err(map_sqlx_error)?;
    let probe_lease_owner: Option<String> =
        row.try_get("probe_lease_owner").map_err(map_sqlx_error)?;
    let probe_lease_until_ms: Option<i64> = row
        .try_get("probe_lease_until_ms")
        .map_err(map_sqlx_error)?;

    Ok(UpstreamHealthSnapshot {
        upstream_id,
        version: u64::try_from(version.max(0)).unwrap_or(0),
        lane_a_state: u8::try_from(lane_a_state.clamp(0, 2)).unwrap_or(0),
        demoted_remaining_ms: demoted_until_ms
            .map(|until| u64::try_from((until - now_ms).max(0)).unwrap_or(0))
            .unwrap_or(0),
        rate_limited_remaining_ms: rl_until_ms
            .map(|until| u64::try_from((until - now_ms).max(0)).unwrap_or(0))
            .unwrap_or(0),
        failure_streak: u32::try_from(failure_streak.max(0)).unwrap_or(0),
        last_reason: u8::try_from(last_reason.clamp(0, 255)).unwrap_or(0),
        probe_lease_owner,
        probe_lease_remaining_ms: probe_lease_until_ms
            .map(|until| u64::try_from((until - now_ms).max(0)).unwrap_or(0))
            .unwrap_or(0),
    })
}

#[async_trait]
impl UpstreamHealthStateStore for SqliteStorage {
    async fn upsert_upstream_health(
        &self,
        upsert: &UpstreamHealthUpsert,
    ) -> StorageResult<UpstreamHealthSnapshot> {
        let now_ms_u128 = unix_millis(self.clock().now());
        let now_ms = i64::try_from(now_ms_u128).unwrap_or(i64::MAX);
        let demoted_until_ms =
            (upsert.update_lane_a && upsert.demoted_remaining_ms > 0 && upsert.lane_a_state != 0)
                .then(|| {
                    now_ms.saturating_add(
                        u64_to_i64(upsert.demoted_remaining_ms, "demoted_remaining_ms")
                            .unwrap_or(i64::MAX / 2),
                    )
                });
        let rl_until_ms =
            (upsert.update_rate_limit && upsert.rate_limited_remaining_ms > 0).then(|| {
                now_ms.saturating_add(
                    u64_to_i64(
                        upsert.rate_limited_remaining_ms,
                        "rate_limited_remaining_ms",
                    )
                    .unwrap_or(i64::MAX / 2),
                )
            });

        let row = sqlx::query(
            "INSERT INTO upstream_health_state_v1 (
                 upstream_id,
                 version,
                 lane_a_state,
                 demoted_until_ms,
                 rate_limited_until_ms,
                 failure_streak,
                 last_reason,
                 probe_lease_owner,
                 probe_lease_until_ms,
                 updated_at_ms
             ) VALUES (
                 ?1,
                 1,
                 CASE WHEN ?9 THEN ?2 ELSE 0 END,
                 CASE WHEN ?9 THEN ?3 ELSE NULL END,
                 CASE WHEN ?10 THEN ?4 ELSE NULL END,
                 CASE WHEN ?9 THEN ?5 ELSE 0 END,
                 ?6,
                 NULL,
                 NULL,
                 ?8
             )
             ON CONFLICT(upstream_id) DO UPDATE SET
                 version = upstream_health_state_v1.version + 1,
                 lane_a_state = CASE
                     WHEN ?9 THEN excluded.lane_a_state
                     ELSE upstream_health_state_v1.lane_a_state
                 END,
                 demoted_until_ms = CASE
                     WHEN NOT ?9 THEN upstream_health_state_v1.demoted_until_ms
                     WHEN excluded.lane_a_state = 0 THEN NULL
                     WHEN excluded.demoted_until_ms IS NULL THEN NULL
                     WHEN upstream_health_state_v1.demoted_until_ms IS NULL THEN excluded.demoted_until_ms
                     ELSE MAX(upstream_health_state_v1.demoted_until_ms, excluded.demoted_until_ms)
                 END,
                 rate_limited_until_ms = CASE
                     WHEN NOT ?10 THEN upstream_health_state_v1.rate_limited_until_ms
                     WHEN excluded.rate_limited_until_ms IS NULL THEN NULL
                     WHEN upstream_health_state_v1.rate_limited_until_ms IS NULL THEN excluded.rate_limited_until_ms
                     ELSE MAX(upstream_health_state_v1.rate_limited_until_ms, excluded.rate_limited_until_ms)
                 END,
                 failure_streak = CASE
                     WHEN NOT ?9 THEN upstream_health_state_v1.failure_streak
                     WHEN excluded.lane_a_state = 1 AND upstream_health_state_v1.lane_a_state = 1
                         THEN MAX(upstream_health_state_v1.failure_streak, excluded.failure_streak)
                     ELSE excluded.failure_streak
                 END,
                 last_reason = CASE
                     WHEN ?9 THEN excluded.last_reason
                     WHEN upstream_health_state_v1.last_reason = 0 THEN excluded.last_reason
                     ELSE upstream_health_state_v1.last_reason
                 END,
                 probe_lease_owner = CASE WHEN ?7 THEN NULL ELSE upstream_health_state_v1.probe_lease_owner END,
                 probe_lease_until_ms = CASE WHEN ?7 THEN NULL ELSE upstream_health_state_v1.probe_lease_until_ms END,
                 updated_at_ms = excluded.updated_at_ms
             RETURNING
                 upstream_id,
                 version,
                 lane_a_state,
                 demoted_until_ms,
                 rate_limited_until_ms,
                 failure_streak,
                 last_reason,
                 probe_lease_owner,
                 probe_lease_until_ms",
        )
        .bind(upsert.upstream_id.to_string())
        .bind(i64::from(upsert.lane_a_state.min(2)))
        .bind(demoted_until_ms)
        .bind(rl_until_ms)
        .bind(i64::from(upsert.failure_streak))
        .bind(i64::from(upsert.last_reason))
        .bind(i64::from(upsert.clear_probe_lease))
        .bind(now_ms)
        .bind(i64::from(upsert.update_lane_a))
        .bind(i64::from(upsert.update_rate_limit))
        .fetch_one(self.pool())
        .await
        .map_err(map_sqlx_error)?;

        snapshot_from_sqlite_row(&row, now_ms)
    }

    async fn list_active_upstream_health(&self) -> StorageResult<Vec<UpstreamHealthSnapshot>> {
        let now_ms = i64::try_from(unix_millis(self.clock().now())).unwrap_or(i64::MAX);
        let rows = sqlx::query(
            "SELECT
                 upstream_id,
                 version,
                 lane_a_state,
                 demoted_until_ms,
                 rate_limited_until_ms,
                 failure_streak,
                 last_reason,
                 probe_lease_owner,
                 probe_lease_until_ms
             FROM upstream_health_state_v1
             WHERE lane_a_state <> 0
                OR (rate_limited_until_ms IS NOT NULL AND rate_limited_until_ms > ?)
                OR failure_streak > 0
                OR (probe_lease_until_ms IS NOT NULL AND probe_lease_until_ms > ?)
             ORDER BY upstream_id ASC",
        )
        .bind(now_ms)
        .bind(now_ms)
        .fetch_all(self.pool())
        .await
        .map_err(map_sqlx_error)?;

        rows.iter()
            .map(|row| snapshot_from_sqlite_row(row, now_ms))
            .collect()
    }

    async fn try_acquire_upstream_probe_lease(
        &self,
        upstream_id: Uuid,
        replica_id: &str,
        lease_ttl_ms: u64,
    ) -> StorageResult<ProbeLeaseResult> {
        let now_ms = i64::try_from(unix_millis(self.clock().now())).unwrap_or(i64::MAX);
        let ttl_ms = u64_to_i64(lease_ttl_ms.max(1), "lease_ttl_ms")?;
        let lease_until_ms = now_ms.saturating_add(ttl_ms);

        let acquired_row = sqlx::query(
            "UPDATE upstream_health_state_v1
             SET version = version + 1,
                 probe_lease_owner = ?,
                 probe_lease_until_ms = ?,
                 updated_at_ms = ?
             WHERE upstream_id = ?
               AND lane_a_state IN (1, 2)
               AND (demoted_until_ms IS NULL OR demoted_until_ms <= ?)
               AND (rate_limited_until_ms IS NULL OR rate_limited_until_ms <= ?)
               AND (probe_lease_until_ms IS NULL OR probe_lease_until_ms <= ?)
             RETURNING
                 upstream_id,
                 version,
                 lane_a_state,
                 demoted_until_ms,
                 rate_limited_until_ms,
                 failure_streak,
                 last_reason,
                 probe_lease_owner,
                 probe_lease_until_ms",
        )
        .bind(replica_id)
        .bind(lease_until_ms)
        .bind(now_ms)
        .bind(upstream_id.to_string())
        .bind(now_ms)
        .bind(now_ms)
        .bind(now_ms)
        .fetch_optional(self.pool())
        .await
        .map_err(map_sqlx_error)?;

        if let Some(row) = acquired_row {
            let snapshot = snapshot_from_sqlite_row(&row, now_ms)?;
            return Ok(ProbeLeaseResult::Acquired {
                version: snapshot.version,
                lease_remaining_ms: snapshot.probe_lease_remaining_ms,
            });
        }

        let current_row = sqlx::query(
            "SELECT
                 upstream_id,
                 version,
                 lane_a_state,
                 demoted_until_ms,
                 rate_limited_until_ms,
                 failure_streak,
                 last_reason,
                 probe_lease_owner,
                 probe_lease_until_ms
             FROM upstream_health_state_v1
             WHERE upstream_id = ?",
        )
        .bind(upstream_id.to_string())
        .fetch_optional(self.pool())
        .await
        .map_err(map_sqlx_error)?;

        let Some(row) = current_row else {
            return Ok(ProbeLeaseResult::NotDue {
                version: 0,
                demoted_remaining_ms: 0,
            });
        };
        let snapshot = snapshot_from_sqlite_row(&row, now_ms)?;
        if snapshot.probe_lease_remaining_ms > 0 {
            Ok(ProbeLeaseResult::AlreadyHeld {
                version: snapshot.version,
                holder: snapshot.probe_lease_owner,
                lease_remaining_ms: snapshot.probe_lease_remaining_ms,
            })
        } else {
            Ok(ProbeLeaseResult::NotDue {
                version: snapshot.version,
                demoted_remaining_ms: snapshot
                    .demoted_remaining_ms
                    .max(snapshot.rate_limited_remaining_ms),
            })
        }
    }

    async fn list_api_key_stops(&self) -> StorageResult<Vec<ApiKeyStop>> {
        super::upstream_api_key_stop::list(self).await
    }

    async fn record_api_key_stop(&self, stop: &ApiKeyStop) -> StorageResult<bool> {
        super::upstream_api_key_stop::record(self, stop).await
    }

    async fn wif_billing_state(
        &self,
        id: Uuid,
        expected_revision: u64,
    ) -> StorageResult<Option<WifBillingState>> {
        super::upstream_api_key_stop::wif_billing_state(self, id, expected_revision).await
    }

    async fn pending_wif_billing_backfills(&self) -> StorageResult<Vec<Uuid>> {
        super::upstream_api_key_stop::pending_wif_billing_backfills(self).await
    }

    async fn finish_wif_billing_backfill(
        &self,
        id: Uuid,
        expected_revision: u64,
        candidate: Option<WifBillingBackfill<'_>>,
    ) -> StorageResult<()> {
        super::upstream_api_key_stop::finish_wif_billing_backfill(
            self,
            id,
            expected_revision,
            candidate,
        )
        .await
    }

    async fn wif_billing_history_since(&self, id: Uuid) -> StorageResult<u64> {
        super::upstream_api_key_stop::wif_billing_history_since(self, id).await
    }

    async fn api_key_stop_recorded_at(&self, stop: &ApiKeyStop) -> StorageResult<Option<u64>> {
        super::upstream_api_key_stop::recorded_at(self, stop).await
    }

    async fn claim_api_key_probe(&self, token: Uuid) -> StorageResult<Option<ApiKeyStop>> {
        super::upstream_api_key_stop::claim(self, token).await
    }

    async fn finish_api_key_probe(
        &self,
        stop: &ApiKeyStop,
        token: Uuid,
        outcome: ApiKeyProbeOutcome,
    ) -> StorageResult<bool> {
        super::upstream_api_key_stop::finish(self, stop, token, outcome).await
    }

    async fn expedite_api_key_probe(
        &self,
        upstream_id: Uuid,
        revision: u64,
    ) -> StorageResult<bool> {
        super::upstream_api_key_stop::expedite(self, upstream_id, revision).await
    }

    async fn clear_invalid_api_key_stop(
        &self,
        upstream_id: Uuid,
        revision: u64,
        generation: Uuid,
    ) -> StorageResult<bool> {
        super::upstream_api_key_stop::clear_invalid(self, upstream_id, revision, generation).await
    }

    async fn delete_upstream_health(&self, upstream_id: Uuid) -> StorageResult<()> {
        sqlx::query("DELETE FROM upstream_health_state_v1 WHERE upstream_id = ?")
            .bind(upstream_id.to_string())
            .execute(self.pool())
            .await
            .map_err(map_sqlx_error)?;
        Ok(())
    }
}
