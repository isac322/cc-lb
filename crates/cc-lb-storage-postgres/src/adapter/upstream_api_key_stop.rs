//! Replicated billing and invalid API-key stops.
//!
//! Every deadline uses Postgres `clock_timestamp()` so replicas never compare wall clocks.
//! The migration installs two triggers: secret replacement clears a stop, and every change to a
//! stop's existence, reason, or generation emits `API_KEY_STOP_NOTIFY_PAYLOAD` on
//! `ChangeChannel::UpstreamHealth` inside the writing transaction.

use cc_lb_storage_api::upstream::WIF_RECONFIGURATION_REQUIRED;
use cc_lb_storage_api::{
    API_KEY_STOP_FIRST_PROBE_DELAY_SECS, API_KEY_STOP_PROBE_LEASE_SECS, ApiKeyProbeOutcome,
    ApiKeyStop, ApiKeyStopReason, StorageError, StorageResult,
};
use sqlx::Row;
use uuid::Uuid;

use crate::{PostgresStorage, error_map::map_sqlx_error};

/// Probe delays are clamped so a hostile `Retry-After` cannot overflow time arithmetic.
const MAX_PROBE_DELAY_SECS: u64 = u32::MAX as u64;

/// Fence shared by every write that must still target the same live spec revision.
/// The caller closes the parenthesis, optionally after more `spec` predicates.
macro_rules! live_spec_at_revision {
    ($revision:literal) => {
        concat!(
            "EXISTS (
                SELECT 1 FROM upstream_spec_v1 spec
                 WHERE spec.id = upstream_api_key_stop_v1.upstream_id
                   AND spec.spec_revision = ",
            $revision,
            " AND spec.deleted_at IS NULL"
        )
    };
}

/// Fence for a probe outcome: same leased generation of a billing stop on an enabled,
/// live upstream at the probed revision, which the caller locks first.
macro_rules! probe_fence {
    () => {
        concat!(
            "upstream_id = $1 AND generation = $2 AND reason = 'billing'
             AND probe_token = $3 AND probe_lease_until > clock_timestamp()"
        )
    };
}

fn delay_secs(secs: u64) -> i64 {
    i64::try_from(secs.min(MAX_PROBE_DELAY_SECS)).unwrap_or(i64::MAX)
}

fn revision_to_i64(revision: u64) -> StorageResult<i64> {
    super::u64_to_i64(revision, "upstream spec revision")
}

fn stop_from_row(row: &sqlx::postgres::PgRow) -> StorageResult<ApiKeyStop> {
    let revision: i64 = row.try_get("spec_revision").map_err(map_sqlx_error)?;
    let reason_raw: String = row.try_get("reason").map_err(map_sqlx_error)?;
    let failures: i32 = row.try_get("failures").map_err(map_sqlx_error)?;
    Ok(ApiKeyStop {
        upstream_id: row.try_get("upstream_id").map_err(map_sqlx_error)?,
        revision: u64::try_from(revision).map_err(|_| StorageError::Fatal {
            message: "negative spec revision in api key stop".to_owned(),
        })?,
        reason: ApiKeyStopReason::parse(&reason_raw).ok_or_else(|| StorageError::Fatal {
            message: format!("invalid api key stop reason `{reason_raw}`"),
        })?,
        model: row.try_get("model").map_err(map_sqlx_error)?,
        generation: row.try_get("generation").map_err(map_sqlx_error)?,
        failures: u32::try_from(failures.max(0)).unwrap_or(0),
    })
}

pub(crate) async fn list(storage: &PostgresStorage) -> StorageResult<Vec<ApiKeyStop>> {
    let rows = sqlx::query(
        "SELECT stop.upstream_id, spec.spec_revision, stop.reason, stop.model, stop.generation,
                stop.failures
           FROM upstream_api_key_stop_v1 stop
           JOIN upstream_spec_v1 spec ON spec.id = stop.upstream_id
          WHERE spec.enabled AND spec.deleted_at IS NULL
          ORDER BY stop.upstream_id ASC",
    )
    .fetch_all(&storage.pool)
    .await
    .map_err(map_sqlx_error)?;
    rows.iter().map(stop_from_row).collect()
}

pub(crate) async fn record(storage: &PostgresStorage, stop: &ApiKeyStop) -> StorageResult<bool> {
    let failures = i32::try_from(stop.failures).unwrap_or(i32::MAX);
    // Lock the spec to serialize with credential replacement, disable, and deletion.
    // Its revision changes in the same transaction as any credential replacement.
    let row = sqlx::query(
        "WITH live AS (
             SELECT spec.id
               FROM upstream_spec_v1 spec
               LEFT JOIN upstream_api_key_secret_v1 secret ON secret.upstream_id = spec.id
              WHERE spec.id = $1
                AND spec.spec_revision = $2
                AND spec.deleted_at IS NULL
                AND spec.enabled
                AND ((spec.credential_mode = 'stored_secret' AND secret.api_key_ciphertext IS NOT NULL)
                     OR (spec.credential_mode = 'wif' AND $3 = 'billing'))
              FOR SHARE OF spec
         )
         INSERT INTO upstream_api_key_stop_v1 (
             upstream_id, reason, model, generation, failures, next_probe_at,
             probe_token, probe_lease_until, created_at, updated_at
         )
         SELECT live.id, $3, $4, $5, $6,
                CASE WHEN $3 = 'billing'
                     THEN clock_timestamp() + $7::BIGINT * INTERVAL '1 second'
                END,
                NULL, NULL, clock_timestamp(), clock_timestamp()
           FROM live
         ON CONFLICT (upstream_id) DO UPDATE SET
             reason = EXCLUDED.reason,
             model = EXCLUDED.model,
             generation = EXCLUDED.generation,
             failures = EXCLUDED.failures,
             next_probe_at = NULL,
             probe_token = NULL,
             probe_lease_until = NULL,
             updated_at = EXCLUDED.updated_at
          WHERE EXCLUDED.reason = 'invalid' AND upstream_api_key_stop_v1.reason = 'billing'
         RETURNING upstream_id",
    )
    .bind(stop.upstream_id)
    .bind(revision_to_i64(stop.revision)?)
    .bind(stop.reason.as_str())
    .bind(&stop.model)
    .bind(stop.generation)
    .bind(failures)
    .bind(delay_secs(API_KEY_STOP_FIRST_PROBE_DELAY_SECS))
    .fetch_optional(&storage.pool)
    .await
    .map_err(map_sqlx_error)?;
    Ok(row.is_some())
}

pub(crate) async fn wif_billing_stop_since(
    storage: &PostgresStorage,
    id: Uuid,
    expected_revision: u64,
) -> StorageResult<Option<u64>> {
    let observed: Option<i64> = sqlx::query_scalar(
        "SELECT FLOOR(EXTRACT(EPOCH FROM stop.created_at))::BIGINT
           FROM upstream_api_key_stop_v1 stop
           JOIN upstream_spec_v1 spec ON spec.id = stop.upstream_id
          WHERE spec.id = $1 AND spec.spec_revision = $2 AND spec.enabled
            AND spec.deleted_at IS NULL AND spec.credential_mode = 'wif' AND stop.reason = 'billing'",
    )
    .bind(id)
    .bind(revision_to_i64(expected_revision)?)
    .fetch_optional(&storage.pool)
    .await
    .map_err(map_sqlx_error)?;
    observed
        .map(|secs| super::i64_to_u64(secs, "WIF billing stop observation"))
        .transpose()
}

pub(crate) async fn claim(
    storage: &PostgresStorage,
    token: Uuid,
) -> StorageResult<Option<ApiKeyStop>> {
    let row = sqlx::query(
        "WITH due AS (
             SELECT stop.upstream_id, spec.spec_revision
               FROM upstream_api_key_stop_v1 stop
               JOIN upstream_spec_v1 spec ON spec.id = stop.upstream_id
              WHERE stop.reason = 'billing'
                AND stop.next_probe_at <= clock_timestamp()
                AND (stop.probe_lease_until IS NULL OR stop.probe_lease_until <= clock_timestamp())
                AND spec.enabled
                AND spec.deleted_at IS NULL
                AND spec.spec_revision = (
                    SELECT visible.spec_revision FROM upstream_spec_v1 visible WHERE visible.id = spec.id
                )
                AND NOT (spec.credential_mode = 'wif' AND EXISTS (
                    SELECT 1 FROM upstream_status_v1 status
                     WHERE status.upstream_id = spec.id AND status.last_apply_error = $3
                ))
              ORDER BY stop.next_probe_at ASC, stop.upstream_id ASC
              LIMIT 1
              FOR SHARE OF spec SKIP LOCKED
              FOR UPDATE OF stop SKIP LOCKED
         )
         UPDATE upstream_api_key_stop_v1 stop
            SET probe_token = $1,
                probe_lease_until = clock_timestamp() + $2::BIGINT * INTERVAL '1 second',
                updated_at = clock_timestamp()
           FROM due
          WHERE stop.upstream_id = due.upstream_id
         RETURNING stop.upstream_id, due.spec_revision, stop.reason, stop.model,
                   stop.generation, stop.failures",
    )
    .bind(token)
    .bind(delay_secs(API_KEY_STOP_PROBE_LEASE_SECS))
    .bind(WIF_RECONFIGURATION_REQUIRED)
    .fetch_optional(&storage.pool)
    .await
    .map_err(map_sqlx_error)?;
    row.as_ref().map(stop_from_row).transpose()
}

pub(crate) async fn finish(
    storage: &PostgresStorage,
    stop: &ApiKeyStop,
    token: Uuid,
    outcome: ApiKeyProbeOutcome,
) -> StorageResult<bool> {
    let mut tx = storage.pool.begin().await.map_err(map_sqlx_error)?;
    let mode: Option<String> = sqlx::query_scalar(
        "SELECT spec.credential_mode FROM upstream_spec_v1 spec
          WHERE spec.id = $1 AND spec.spec_revision = $2 AND spec.enabled AND spec.deleted_at IS NULL
            AND NOT (spec.credential_mode = 'wif' AND EXISTS (
                SELECT 1 FROM upstream_status_v1 status
                 WHERE status.upstream_id = spec.id AND status.last_apply_error = $3
            ))
          FOR SHARE",
    )
    .bind(stop.upstream_id)
    .bind(revision_to_i64(stop.revision)?)
    .bind(WIF_RECONFIGURATION_REQUIRED)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;
    let Some(mode) = mode else {
        tx.rollback().await.map_err(map_sqlx_error)?;
        return Ok(false);
    };
    if outcome == ApiKeyProbeOutcome::Invalid && mode != "stored_secret" {
        tx.rollback().await.map_err(map_sqlx_error)?;
        return Ok(false);
    }
    let query = match outcome {
        ApiKeyProbeOutcome::Recovered => sqlx::query(concat!(
            "DELETE FROM upstream_api_key_stop_v1 WHERE ",
            probe_fence!()
        )),
        ApiKeyProbeOutcome::Invalid => sqlx::query(concat!(
            "UPDATE upstream_api_key_stop_v1
                SET reason = 'invalid', next_probe_at = NULL, probe_token = NULL,
                    probe_lease_until = NULL, updated_at = clock_timestamp()
              WHERE ",
            probe_fence!()
        )),
        ApiKeyProbeOutcome::RetryAfter(_) => sqlx::query(concat!(
            "UPDATE upstream_api_key_stop_v1
                SET failures = LEAST(failures::BIGINT + 1, 2147483647)::INTEGER,
                    next_probe_at = clock_timestamp() + $4::BIGINT * INTERVAL '1 second',
                    probe_token = NULL, probe_lease_until = NULL,
                    updated_at = clock_timestamp()
              WHERE ",
            probe_fence!()
        )),
    };
    let query = query
        .bind(stop.upstream_id)
        .bind(stop.generation)
        .bind(token);
    let query = match outcome {
        ApiKeyProbeOutcome::RetryAfter(secs) => query.bind(delay_secs(secs)),
        ApiKeyProbeOutcome::Recovered | ApiKeyProbeOutcome::Invalid => query,
    };
    let changed = query
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected()
        > 0;
    tx.commit().await.map_err(map_sqlx_error)?;
    Ok(changed)
}

pub(crate) async fn expedite(
    storage: &PostgresStorage,
    upstream_id: Uuid,
    revision: u64,
) -> StorageResult<bool> {
    let changed = sqlx::query(concat!(
        "UPDATE upstream_api_key_stop_v1
            SET next_probe_at = LEAST(next_probe_at, clock_timestamp()),
                updated_at = clock_timestamp()
          WHERE upstream_id = $1 AND reason = 'billing' AND ",
        live_spec_at_revision!("$2"),
        ")"
    ))
    .bind(upstream_id)
    .bind(revision_to_i64(revision)?)
    .execute(&storage.pool)
    .await
    .map_err(map_sqlx_error)?
    .rows_affected()
        > 0;
    Ok(changed)
}

pub(crate) async fn clear_invalid(
    storage: &PostgresStorage,
    upstream_id: Uuid,
    revision: u64,
    generation: Uuid,
) -> StorageResult<bool> {
    let changed = sqlx::query(concat!(
        "DELETE FROM upstream_api_key_stop_v1
          WHERE upstream_id = $1 AND reason = 'invalid' AND generation = $3 AND ",
        live_spec_at_revision!("$2"),
        ")"
    ))
    .bind(upstream_id)
    .bind(revision_to_i64(revision)?)
    .bind(generation)
    .execute(&storage.pool)
    .await
    .map_err(map_sqlx_error)?
    .rows_affected()
        > 0;
    Ok(changed)
}
