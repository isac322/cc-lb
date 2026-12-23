use async_trait::async_trait;
use cc_lb_storage_api::{
    ApiKeyProbeOutcome, ApiKeyStop, ChangeChannel, ModelCooldownNotice, ProbeLeaseResult,
    StorageError, StorageResult, UpstreamHealthSnapshot, UpstreamHealthStateStore,
    UpstreamHealthUpsert, WifBillingBackfill, WifBillingState,
    encode_upstream_health_notify_payload,
};
use sqlx::Row;
use uuid::Uuid;

use crate::{PostgresStorage, error_map::map_sqlx_error};

pub(super) const MODEL_COOLDOWN_CHANNEL: &str = "cc_lb_gemini_cooldowns_v1";
/// Sixteen notices stay far below PostgreSQL's 8000-byte payload limit.
const MAX_MODEL_COOLDOWN_BATCH: usize = 16;

fn valid_model_cooldowns(notices: &[ModelCooldownNotice]) -> bool {
    (1..=MAX_MODEL_COOLDOWN_BATCH).contains(&notices.len())
        && notices.iter().all(|notice| {
            !notice.origin.is_nil() && !notice.key.is_nil() && notice.remaining_ms > 0
        })
}

pub(super) fn decode_model_cooldowns(payload: &str) -> Option<Vec<ModelCooldownNotice>> {
    let notices = serde_json::from_str::<Vec<ModelCooldownNotice>>(payload).ok()?;
    valid_model_cooldowns(&notices).then_some(notices)
}

fn i64_nonneg(value: u64, field: &str) -> StorageResult<i64> {
    i64::try_from(value).map_err(|_| StorageError::InvalidInput {
        field: field.to_owned(),
        reason: "value exceeds i64::MAX".to_owned(),
    })
}

fn i32_nonneg(value: u32, field: &str) -> StorageResult<i32> {
    i32::try_from(value).map_err(|_| StorageError::InvalidInput {
        field: field.to_owned(),
        reason: "value exceeds i32::MAX".to_owned(),
    })
}

fn snapshot_from_pg_row(row: &sqlx::postgres::PgRow) -> StorageResult<UpstreamHealthSnapshot> {
    let version: i64 = row.try_get("version").map_err(map_sqlx_error)?;
    let lane_a_state: i16 = row.try_get("lane_a_state").map_err(map_sqlx_error)?;
    let demoted_remaining_ms: i64 = row
        .try_get("demoted_remaining_ms")
        .map_err(map_sqlx_error)?;
    let rate_limited_remaining_ms: i64 = row
        .try_get("rate_limited_remaining_ms")
        .map_err(map_sqlx_error)?;
    let failure_streak: i32 = row.try_get("failure_streak").map_err(map_sqlx_error)?;
    let last_reason: i16 = row.try_get("last_reason").map_err(map_sqlx_error)?;
    let probe_lease_owner: Option<String> =
        row.try_get("probe_lease_owner").map_err(map_sqlx_error)?;
    let probe_lease_remaining_ms: i64 = row
        .try_get("probe_lease_remaining_ms")
        .map_err(map_sqlx_error)?;

    Ok(UpstreamHealthSnapshot {
        upstream_id: row.try_get("upstream_id").map_err(map_sqlx_error)?,
        version: u64::try_from(version.max(0)).unwrap_or(0),
        lane_a_state: u8::try_from(lane_a_state.clamp(0, 2)).unwrap_or(0),
        demoted_remaining_ms: u64::try_from(demoted_remaining_ms.max(0)).unwrap_or(0),
        rate_limited_remaining_ms: u64::try_from(rate_limited_remaining_ms.max(0)).unwrap_or(0),
        failure_streak: u32::try_from(failure_streak.max(0)).unwrap_or(0),
        last_reason: u8::try_from(last_reason.clamp(0, 255)).unwrap_or(0),
        probe_lease_owner,
        probe_lease_remaining_ms: u64::try_from(probe_lease_remaining_ms.max(0)).unwrap_or(0),
    })
}

async fn notify_health_snapshot(
    storage: &PostgresStorage,
    snapshot: &UpstreamHealthSnapshot,
) -> StorageResult<()> {
    let payload = encode_upstream_health_notify_payload(snapshot);
    sqlx::query("SELECT pg_notify($1, $2)")
        .bind(ChangeChannel::UpstreamHealth.postgres_channel())
        .bind(payload)
        .execute(&storage.pool)
        .await
        .map_err(map_sqlx_error)?;
    Ok(())
}

#[async_trait]
impl UpstreamHealthStateStore for PostgresStorage {
    fn subscribe_model_cooldowns(
        &self,
    ) -> Option<tokio::sync::broadcast::Receiver<ModelCooldownNotice>> {
        Some(self.model_cooldown_tx.subscribe())
    }

    async fn publish_model_cooldowns(&self, notices: &[ModelCooldownNotice]) -> StorageResult<()> {
        if !valid_model_cooldowns(notices) {
            return Err(StorageError::InvalidInput {
                field: "notices".to_owned(),
                reason: "expected 1-16 valid model cooldowns".to_owned(),
            });
        }
        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(MODEL_COOLDOWN_CHANNEL)
            .bind(serde_json::to_string(notices)?)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn upsert_upstream_health(
        &self,
        upsert: &UpstreamHealthUpsert,
    ) -> StorageResult<UpstreamHealthSnapshot> {
        let demoted_ms = i64_nonneg(upsert.demoted_remaining_ms, "demoted_remaining_ms")?;
        let rl_ms = i64_nonneg(
            upsert.rate_limited_remaining_ms,
            "rate_limited_remaining_ms",
        )?;
        let streak = i32_nonneg(upsert.failure_streak, "failure_streak")?;

        let row = sqlx::query(
            "INSERT INTO upstream_health_state_v1 (
                 upstream_id,
                 version,
                 lane_a_state,
                 demoted_until,
                 rate_limited_until,
                 failure_streak,
                 last_reason,
                 probe_lease_owner,
                 probe_lease_until,
                 updated_at
             ) VALUES (
                 $1,
                 1,
                 CASE WHEN $8 THEN $2 ELSE 0 END,
                 CASE WHEN $8 AND $3 > 0 AND $2 <> 0 THEN clock_timestamp() + ($3::DOUBLE PRECISION / 1000.0) * INTERVAL '1 second' ELSE NULL END,
                 CASE WHEN $9 AND $4 > 0 THEN clock_timestamp() + ($4::DOUBLE PRECISION / 1000.0) * INTERVAL '1 second' ELSE NULL END,
                 CASE WHEN $8 THEN $5 ELSE 0 END,
                 $6,
                 NULL,
                 NULL,
                 clock_timestamp()
             )
             ON CONFLICT (upstream_id) DO UPDATE SET
                 version = upstream_health_state_v1.version + 1,
                 lane_a_state = CASE
                     WHEN $8 THEN EXCLUDED.lane_a_state
                     ELSE upstream_health_state_v1.lane_a_state
                 END,
                 demoted_until = CASE
                     WHEN NOT $8 THEN upstream_health_state_v1.demoted_until
                     WHEN EXCLUDED.lane_a_state = 0 THEN NULL
                     WHEN EXCLUDED.demoted_until IS NULL THEN NULL
                     WHEN upstream_health_state_v1.demoted_until IS NULL THEN EXCLUDED.demoted_until
                     ELSE GREATEST(upstream_health_state_v1.demoted_until, EXCLUDED.demoted_until)
                 END,
                 rate_limited_until = CASE
                     WHEN NOT $9 THEN upstream_health_state_v1.rate_limited_until
                     WHEN $4 > 0 THEN CASE
                         WHEN upstream_health_state_v1.rate_limited_until IS NULL THEN EXCLUDED.rate_limited_until
                         ELSE GREATEST(upstream_health_state_v1.rate_limited_until, EXCLUDED.rate_limited_until)
                     END
                     ELSE NULL
                 END,
                 failure_streak = CASE
                     WHEN NOT $8 THEN upstream_health_state_v1.failure_streak
                     WHEN EXCLUDED.lane_a_state = 1 AND upstream_health_state_v1.lane_a_state = 1
                         THEN GREATEST(upstream_health_state_v1.failure_streak, EXCLUDED.failure_streak)
                     ELSE EXCLUDED.failure_streak
                 END,
                 last_reason = CASE
                     WHEN $8 THEN EXCLUDED.last_reason
                     WHEN upstream_health_state_v1.last_reason = 0 THEN EXCLUDED.last_reason
                     ELSE upstream_health_state_v1.last_reason
                 END,
                 probe_lease_owner = CASE WHEN $7 THEN NULL ELSE upstream_health_state_v1.probe_lease_owner END,
                 probe_lease_until = CASE WHEN $7 THEN NULL ELSE upstream_health_state_v1.probe_lease_until END,
                 updated_at = clock_timestamp()
             RETURNING
                 upstream_id,
                 version,
                 lane_a_state,
                 COALESCE(GREATEST(0, FLOOR(EXTRACT(EPOCH FROM (demoted_until - clock_timestamp())) * 1000))::BIGINT, 0) AS demoted_remaining_ms,
                 COALESCE(GREATEST(0, FLOOR(EXTRACT(EPOCH FROM (rate_limited_until - clock_timestamp())) * 1000))::BIGINT, 0) AS rate_limited_remaining_ms,
                 failure_streak,
                 last_reason,
                 probe_lease_owner,
                 COALESCE(GREATEST(0, FLOOR(EXTRACT(EPOCH FROM (probe_lease_until - clock_timestamp())) * 1000))::BIGINT, 0) AS probe_lease_remaining_ms",
        )
        .bind(upsert.upstream_id)
        .bind(i16::from(upsert.lane_a_state.min(2)))
        .bind(demoted_ms)
        .bind(rl_ms)
        .bind(streak)
        .bind(i16::from(upsert.last_reason))
        .bind(upsert.clear_probe_lease)
        .bind(upsert.update_lane_a)
        .bind(upsert.update_rate_limit)
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        let snapshot = snapshot_from_pg_row(&row)?;
        notify_health_snapshot(self, &snapshot).await?;
        Ok(snapshot)
    }

    async fn list_active_upstream_health(&self) -> StorageResult<Vec<UpstreamHealthSnapshot>> {
        let rows = sqlx::query(
            "SELECT
                 upstream_id,
                 version,
                 lane_a_state,
                 COALESCE(GREATEST(0, FLOOR(EXTRACT(EPOCH FROM (demoted_until - clock_timestamp())) * 1000))::BIGINT, 0) AS demoted_remaining_ms,
                 COALESCE(GREATEST(0, FLOOR(EXTRACT(EPOCH FROM (rate_limited_until - clock_timestamp())) * 1000))::BIGINT, 0) AS rate_limited_remaining_ms,
                 failure_streak,
                 last_reason,
                 probe_lease_owner,
                 COALESCE(GREATEST(0, FLOOR(EXTRACT(EPOCH FROM (probe_lease_until - clock_timestamp())) * 1000))::BIGINT, 0) AS probe_lease_remaining_ms
             FROM upstream_health_state_v1
             WHERE lane_a_state <> 0
                OR (rate_limited_until IS NOT NULL AND rate_limited_until > clock_timestamp())
                OR failure_streak > 0
                OR (probe_lease_until IS NOT NULL AND probe_lease_until > clock_timestamp())
             ORDER BY upstream_id ASC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.iter().map(snapshot_from_pg_row).collect()
    }

    async fn try_acquire_upstream_probe_lease(
        &self,
        upstream_id: Uuid,
        replica_id: &str,
        lease_ttl_ms: u64,
    ) -> StorageResult<ProbeLeaseResult> {
        let ttl_ms = i64_nonneg(lease_ttl_ms.max(1), "lease_ttl_ms")?;
        let acquired_row = sqlx::query(
            "UPDATE upstream_health_state_v1
             SET version = version + 1,
                 probe_lease_owner = $2,
                 probe_lease_until = clock_timestamp() + ($3::DOUBLE PRECISION / 1000.0) * INTERVAL '1 second',
                 updated_at = clock_timestamp()
             WHERE upstream_id = $1
               AND lane_a_state IN (1, 2)
               AND (demoted_until IS NULL OR demoted_until <= clock_timestamp())
               AND (rate_limited_until IS NULL OR rate_limited_until <= clock_timestamp())
               AND (probe_lease_until IS NULL OR probe_lease_until <= clock_timestamp())
             RETURNING
                 upstream_id,
                 version,
                 lane_a_state,
                 COALESCE(GREATEST(0, FLOOR(EXTRACT(EPOCH FROM (demoted_until - clock_timestamp())) * 1000))::BIGINT, 0) AS demoted_remaining_ms,
                 COALESCE(GREATEST(0, FLOOR(EXTRACT(EPOCH FROM (rate_limited_until - clock_timestamp())) * 1000))::BIGINT, 0) AS rate_limited_remaining_ms,
                 failure_streak,
                 last_reason,
                 probe_lease_owner,
                 COALESCE(GREATEST(0, FLOOR(EXTRACT(EPOCH FROM (probe_lease_until - clock_timestamp())) * 1000))::BIGINT, 0) AS probe_lease_remaining_ms",
        )
        .bind(upstream_id)
        .bind(replica_id)
        .bind(ttl_ms)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        if let Some(row) = acquired_row {
            let snapshot = snapshot_from_pg_row(&row)?;
            notify_health_snapshot(self, &snapshot).await?;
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
                 COALESCE(GREATEST(0, FLOOR(EXTRACT(EPOCH FROM (demoted_until - clock_timestamp())) * 1000))::BIGINT, 0) AS demoted_remaining_ms,
                 COALESCE(GREATEST(0, FLOOR(EXTRACT(EPOCH FROM (rate_limited_until - clock_timestamp())) * 1000))::BIGINT, 0) AS rate_limited_remaining_ms,
                 failure_streak,
                 last_reason,
                 probe_lease_owner,
                 COALESCE(GREATEST(0, FLOOR(EXTRACT(EPOCH FROM (probe_lease_until - clock_timestamp())) * 1000))::BIGINT, 0) AS probe_lease_remaining_ms
             FROM upstream_health_state_v1
             WHERE upstream_id = $1",
        )
        .bind(upstream_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        let Some(row) = current_row else {
            return Ok(ProbeLeaseResult::NotDue {
                version: 0,
                demoted_remaining_ms: 0,
            });
        };
        let snapshot = snapshot_from_pg_row(&row)?;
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

    async fn delete_upstream_health(&self, upstream_id: Uuid) -> StorageResult<()> {
        sqlx::query("DELETE FROM upstream_health_state_v1 WHERE upstream_id = $1")
            .bind(upstream_id)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        Ok(())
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
}
