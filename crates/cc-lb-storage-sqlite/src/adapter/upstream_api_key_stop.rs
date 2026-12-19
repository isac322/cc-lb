//! Replicated billing and invalid API-key stops.
//!
//! Times use the storage clock in milliseconds, like `upstream_health_state_v1`.
//! Secret replacement clears a stop through the API-key secret table's triggers.

use cc_lb_clock::unix_millis;
use cc_lb_storage_api::upstream::WIF_RECONFIGURATION_REQUIRED;
use cc_lb_storage_api::{
    API_KEY_STOP_FIRST_PROBE_DELAY_SECS, API_KEY_STOP_NOTIFY_PAYLOAD,
    API_KEY_STOP_PROBE_LEASE_SECS, ApiKeyProbeOutcome, ApiKeyStop, ApiKeyStopReason, ChangeChannel,
    StorageError, StorageResult,
};
use sqlx::Row;
use uuid::Uuid;

use super::notifier::publish_change;
use crate::{SqliteStorage, begin_immediate, map_sqlx_error};

/// Probe delays are clamped so a hostile `Retry-After` cannot overflow time arithmetic.
const MAX_PROBE_DELAY_SECS: u64 = u32::MAX as u64;

/// Fence shared by every write that must still target the same live spec revision.
/// The caller closes the parenthesis, optionally after more `spec` predicates.
macro_rules! live_spec_at_revision {
    () => {
        "EXISTS (
            SELECT 1 FROM upstream_spec_v1 spec
             WHERE spec.id = upstream_api_key_stop_v1.upstream_id
               AND spec.spec_revision = ?
               AND spec.deleted_at IS NULL"
    };
}

/// Fence for a probe outcome: same leased generation of a billing stop on an enabled,
/// live upstream at the probed revision.
macro_rules! probe_fence {
    ($mode_filter:literal) => {
        concat!(
            "upstream_id = ? AND generation = ? AND reason = 'billing'
             AND probe_token = ? AND probe_lease_until_ms > ?
             AND ",
            live_spec_at_revision!(),
            " AND spec.enabled = 1",
            $mode_filter,
            " AND NOT (spec.credential_mode = 'wif' AND EXISTS (
                SELECT 1 FROM upstream_status_v1 status
                 WHERE status.upstream_id = spec.id AND status.last_apply_error = ?
            )))"
        )
    };
}

fn now_ms(storage: &SqliteStorage) -> i64 {
    i64::try_from(unix_millis(storage.clock().now())).unwrap_or(i64::MAX)
}

fn secs_to_ms(secs: u64) -> i64 {
    i64::try_from(secs.min(MAX_PROBE_DELAY_SECS) * 1_000).unwrap_or(i64::MAX)
}

fn revision_to_i64(revision: u64) -> StorageResult<i64> {
    super::upstreams::u64_to_i64(revision, "upstream spec revision")
}

fn fatal(message: String) -> StorageError {
    StorageError::Fatal { message }
}

fn stop_from_row(row: &sqlx::sqlite::SqliteRow, revision: i64) -> StorageResult<ApiKeyStop> {
    let upstream_raw: String = row.try_get("upstream_id").map_err(map_sqlx_error)?;
    let reason_raw: String = row.try_get("reason").map_err(map_sqlx_error)?;
    let generation_raw: String = row.try_get("generation").map_err(map_sqlx_error)?;
    let failures: i64 = row.try_get("failures").map_err(map_sqlx_error)?;
    Ok(ApiKeyStop {
        upstream_id: Uuid::parse_str(&upstream_raw)
            .map_err(|err| fatal(format!("invalid upstream_id in api key stop: {err}")))?,
        revision: u64::try_from(revision)
            .map_err(|_| fatal("negative spec revision in api key stop".to_owned()))?,
        reason: ApiKeyStopReason::parse(&reason_raw)
            .ok_or_else(|| fatal(format!("invalid api key stop reason `{reason_raw}`")))?,
        model: row.try_get("model").map_err(map_sqlx_error)?,
        generation: Uuid::parse_str(&generation_raw)
            .map_err(|err| fatal(format!("invalid generation in api key stop: {err}")))?,
        failures: u32::try_from(failures.max(0)).unwrap_or(u32::MAX),
    })
}

pub(super) fn announce(changed: bool) -> bool {
    if changed {
        publish_change(ChangeChannel::UpstreamHealth, API_KEY_STOP_NOTIFY_PAYLOAD);
    }
    changed
}

pub(crate) async fn list(storage: &SqliteStorage) -> StorageResult<Vec<ApiKeyStop>> {
    let rows = sqlx::query(
        "SELECT stop.upstream_id, spec.spec_revision, stop.reason, stop.model, stop.generation,
                stop.failures
           FROM upstream_api_key_stop_v1 stop
           JOIN upstream_spec_v1 spec ON spec.id = stop.upstream_id
          WHERE spec.enabled = 1 AND spec.deleted_at IS NULL
          ORDER BY stop.upstream_id ASC",
    )
    .fetch_all(storage.pool())
    .await
    .map_err(map_sqlx_error)?;
    rows.iter()
        .map(|row| {
            let revision: i64 = row.try_get("spec_revision").map_err(map_sqlx_error)?;
            stop_from_row(row, revision)
        })
        .collect()
}

pub(crate) async fn record(storage: &SqliteStorage, stop: &ApiKeyStop) -> StorageResult<bool> {
    let now = now_ms(storage);
    let first_probe = (stop.reason == ApiKeyStopReason::Billing)
        .then(|| now.saturating_add(secs_to_ms(API_KEY_STOP_FIRST_PROBE_DELAY_SECS)));
    let row = sqlx::query(
        "INSERT INTO upstream_api_key_stop_v1 (
             upstream_id, reason, model, generation, failures, next_probe_at_ms,
             probe_token, probe_lease_until_ms, created_at_ms, updated_at_ms
         )
         SELECT spec.id, ?1, ?2, ?3, ?4, ?5, NULL, NULL, ?6, ?7
           FROM upstream_spec_v1 spec
           LEFT JOIN upstream_api_key_secret_v1 secret ON secret.upstream_id = spec.id
          WHERE spec.id = ?8
            AND spec.spec_revision = ?9
            AND spec.deleted_at IS NULL
            AND spec.enabled = 1
            AND ((spec.credential_mode = 'stored_secret' AND secret.api_key_ciphertext IS NOT NULL)
                 OR (spec.credential_mode = 'wif' AND ?1 = 'billing'))
         ON CONFLICT(upstream_id) DO UPDATE SET
             reason = excluded.reason,
             model = excluded.model,
             generation = excluded.generation,
             failures = excluded.failures,
             next_probe_at_ms = NULL,
             probe_token = NULL,
             probe_lease_until_ms = NULL,
             updated_at_ms = excluded.updated_at_ms
          WHERE excluded.reason = 'invalid' AND upstream_api_key_stop_v1.reason = 'billing'
         RETURNING upstream_id",
    )
    .bind(stop.reason.as_str())
    .bind(&stop.model)
    .bind(stop.generation.to_string())
    .bind(i64::from(stop.failures))
    .bind(first_probe)
    .bind(now)
    .bind(now)
    .bind(stop.upstream_id.to_string())
    .bind(revision_to_i64(stop.revision)?)
    .fetch_optional(storage.pool())
    .await
    .map_err(map_sqlx_error)?;
    Ok(announce(row.is_some()))
}

pub(crate) async fn wif_billing_stop_since(
    storage: &SqliteStorage,
    id: Uuid,
    expected_revision: u64,
) -> StorageResult<Option<u64>> {
    let observed: Option<i64> = sqlx::query_scalar(
        "SELECT stop.created_at_ms / 1000
           FROM upstream_api_key_stop_v1 stop
           JOIN upstream_spec_v1 spec ON spec.id = stop.upstream_id
          WHERE spec.id = ? AND spec.spec_revision = ? AND spec.enabled = 1
            AND spec.deleted_at IS NULL AND spec.credential_mode = 'wif' AND stop.reason = 'billing'",
    )
    .bind(id.to_string())
    .bind(revision_to_i64(expected_revision)?)
    .fetch_optional(storage.pool())
    .await
    .map_err(map_sqlx_error)?;
    observed
        .map(|secs| super::upstreams::i64_to_u64(secs, "WIF billing stop observation"))
        .transpose()
}

pub(crate) async fn claim(
    storage: &SqliteStorage,
    token: Uuid,
) -> StorageResult<Option<ApiKeyStop>> {
    let now = now_ms(storage);
    let lease_until = now.saturating_add(secs_to_ms(API_KEY_STOP_PROBE_LEASE_SECS));
    let mut tx = begin_immediate(storage.pool()).await?;
    let claimed = sqlx::query(
        "UPDATE upstream_api_key_stop_v1
            SET probe_token = ?, probe_lease_until_ms = ?, updated_at_ms = ?
          WHERE upstream_id = (
              SELECT stop.upstream_id
                FROM upstream_api_key_stop_v1 stop
                JOIN upstream_spec_v1 spec ON spec.id = stop.upstream_id
               WHERE stop.reason = 'billing'
                 AND stop.next_probe_at_ms <= ?
                 AND (stop.probe_lease_until_ms IS NULL OR stop.probe_lease_until_ms <= ?)
                 AND spec.enabled = 1
                 AND spec.deleted_at IS NULL
                 AND NOT (spec.credential_mode = 'wif' AND EXISTS (
                     SELECT 1 FROM upstream_status_v1 status
                      WHERE status.upstream_id = spec.id AND status.last_apply_error = ?
                 ))
               ORDER BY stop.next_probe_at_ms ASC, stop.upstream_id ASC
               LIMIT 1
          )
         RETURNING upstream_id, reason, model, generation, failures",
    )
    .bind(token.to_string())
    .bind(lease_until)
    .bind(now)
    .bind(now)
    .bind(now)
    .bind(WIF_RECONFIGURATION_REQUIRED)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;
    let Some(row) = claimed else {
        tx.commit().await.map_err(map_sqlx_error)?;
        return Ok(None);
    };
    let upstream_raw: String = row.try_get("upstream_id").map_err(map_sqlx_error)?;
    let revision: i64 =
        sqlx::query_scalar("SELECT spec_revision FROM upstream_spec_v1 WHERE id = ?")
            .bind(upstream_raw.as_str())
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
    let stop = stop_from_row(&row, revision)?;
    tx.commit().await.map_err(map_sqlx_error)?;
    Ok(Some(stop))
}

pub(crate) async fn finish(
    storage: &SqliteStorage,
    stop: &ApiKeyStop,
    token: Uuid,
    outcome: ApiKeyProbeOutcome,
) -> StorageResult<bool> {
    let now = now_ms(storage);
    let query = match outcome {
        ApiKeyProbeOutcome::Recovered => sqlx::query(concat!(
            "DELETE FROM upstream_api_key_stop_v1 WHERE ",
            probe_fence!("")
        )),
        ApiKeyProbeOutcome::Invalid => sqlx::query(concat!(
            "UPDATE upstream_api_key_stop_v1
                SET reason = 'invalid', next_probe_at_ms = NULL, probe_token = NULL,
                    probe_lease_until_ms = NULL, updated_at_ms = ?
              WHERE ",
            probe_fence!(" AND spec.credential_mode = 'stored_secret'")
        ))
        .bind(now),
        ApiKeyProbeOutcome::RetryAfter(secs) => sqlx::query(concat!(
            "UPDATE upstream_api_key_stop_v1
                SET failures = MIN(failures + 1, 4294967295), next_probe_at_ms = ?,
                    probe_token = NULL, probe_lease_until_ms = NULL, updated_at_ms = ?
              WHERE ",
            probe_fence!("")
        ))
        .bind(now.saturating_add(secs_to_ms(secs)))
        .bind(now),
    };
    let changed = query
        .bind(stop.upstream_id.to_string())
        .bind(stop.generation.to_string())
        .bind(token.to_string())
        .bind(now)
        .bind(revision_to_i64(stop.revision)?)
        .bind(WIF_RECONFIGURATION_REQUIRED)
        .execute(storage.pool())
        .await
        .map_err(map_sqlx_error)?
        .rows_affected()
        > 0;
    let set_changed = matches!(
        outcome,
        ApiKeyProbeOutcome::Recovered | ApiKeyProbeOutcome::Invalid
    );
    if set_changed {
        announce(changed);
    }
    Ok(changed)
}

pub(crate) async fn expedite(
    storage: &SqliteStorage,
    upstream_id: Uuid,
    revision: u64,
) -> StorageResult<bool> {
    let now = now_ms(storage);
    let changed = sqlx::query(concat!(
        "UPDATE upstream_api_key_stop_v1
            SET next_probe_at_ms = MIN(next_probe_at_ms, ?), updated_at_ms = ?
          WHERE upstream_id = ? AND reason = 'billing' AND ",
        live_spec_at_revision!(),
        ")"
    ))
    .bind(now)
    .bind(now)
    .bind(upstream_id.to_string())
    .bind(revision_to_i64(revision)?)
    .execute(storage.pool())
    .await
    .map_err(map_sqlx_error)?
    .rows_affected()
        > 0;
    Ok(changed)
}

pub(crate) async fn clear_invalid(
    storage: &SqliteStorage,
    upstream_id: Uuid,
    revision: u64,
    generation: Uuid,
) -> StorageResult<bool> {
    let changed = sqlx::query(concat!(
        "DELETE FROM upstream_api_key_stop_v1
          WHERE upstream_id = ? AND reason = 'invalid' AND generation = ? AND ",
        live_spec_at_revision!(),
        ")"
    ))
    .bind(upstream_id.to_string())
    .bind(generation.to_string())
    .bind(revision_to_i64(revision)?)
    .execute(storage.pool())
    .await
    .map_err(map_sqlx_error)?
    .rows_affected()
        > 0;
    Ok(announce(changed))
}
