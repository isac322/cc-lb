//! Replicated billing and invalid API-key stops.
//!
//! Every deadline uses Postgres `clock_timestamp()` so replicas never compare wall clocks.
//! The migration installs two triggers: secret replacement clears a stop, and every change to a
//! stop's existence, reason, or generation emits `API_KEY_STOP_NOTIFY_PAYLOAD` on
//! `ChangeChannel::UpstreamHealth` inside the writing transaction.

use cc_lb_storage_api::upstream::{UpstreamStatusUpdate, WIF_RECONFIGURATION_REQUIRED};
use cc_lb_storage_api::{
    API_KEY_STOP_FIRST_PROBE_DELAY_SECS, API_KEY_STOP_PROBE_LEASE_SECS, ApiKeyProbeOutcome,
    ApiKeyStop, ApiKeyStopReason, StorageError, StorageResult, WifBillingBackfill, WifBillingState,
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
        billing_identity_revision: super::i64_to_u64(
            row.try_get("billing_identity_revision")
                .map_err(map_sqlx_error)?,
            "billing identity revision",
        )?,
        reason: ApiKeyStopReason::parse(&reason_raw).ok_or_else(|| StorageError::Fatal {
            message: format!("invalid api key stop reason `{reason_raw}`"),
        })?,
        billing_kind: row.try_get("billing_kind").map_err(map_sqlx_error)?,
        model: row.try_get("model").map_err(map_sqlx_error)?,
        generation: row.try_get("generation").map_err(map_sqlx_error)?,
        failures: u32::try_from(failures.max(0)).unwrap_or(0),
    })
}

pub(crate) async fn list(storage: &PostgresStorage) -> StorageResult<Vec<ApiKeyStop>> {
    let rows = sqlx::query(
        "SELECT stop.upstream_id, spec.spec_revision, spec.billing_identity_revision,
                stop.reason, stop.model, stop.generation, stop.failures, stop.billing_kind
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
              WHERE spec.id = $1 AND spec.deleted_at IS NULL
                AND ((spec.credential_mode = 'stored_secret' AND secret.api_key_ciphertext IS NOT NULL)
                     OR (spec.credential_mode = 'wif' AND $3 = 'billing'))
                AND (($3 = 'billing' AND $2 BETWEEN spec.billing_identity_revision AND spec.spec_revision)
                     OR ($3 = 'invalid' AND spec.enabled AND spec.spec_revision = $2))
              FOR SHARE OF spec
         )
         INSERT INTO upstream_api_key_stop_v1 (
             upstream_id, reason, model, generation, failures, next_probe_at,
             probe_token, probe_lease_until, created_at, updated_at, billing_kind
         )
         SELECT live.id, $3, $4, $5, $6,
                CASE WHEN $3 = 'billing'
                     THEN clock_timestamp() + $7::BIGINT * INTERVAL '1 second'
                END,
                NULL, NULL, clock_timestamp(), clock_timestamp(), $8
           FROM live
         ON CONFLICT (upstream_id) DO UPDATE SET
             reason = EXCLUDED.reason,
             model = EXCLUDED.model,
             generation = EXCLUDED.generation,
             failures = EXCLUDED.failures,
             billing_kind = NULL,
             last_probe_at = NULL,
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
    .bind(stop.billing_kind.as_deref().filter(|_| stop.reason == ApiKeyStopReason::Billing))
    .fetch_optional(&storage.pool)
    .await
    .map_err(map_sqlx_error)?;
    Ok(row.is_some())
}

pub(crate) async fn wif_billing_state(
    storage: &PostgresStorage,
    id: Uuid,
    expected_revision: u64,
) -> StorageResult<Option<WifBillingState>> {
    use super::i64_to_u64;

    let row = sqlx::query(
        "SELECT stop.billing_kind, FLOOR(EXTRACT(EPOCH FROM stop.created_at))::BIGINT AS observed,
                FLOOR(EXTRACT(EPOCH FROM stop.last_probe_at))::BIGINT AS last_probe,
                CASE WHEN spec.enabled AND status.last_apply_error IS DISTINCT FROM $3
                     THEN FLOOR(EXTRACT(EPOCH FROM GREATEST(stop.next_probe_at,
                                                           stop.probe_lease_until)))::BIGINT
                END AS next_probe
           FROM upstream_api_key_stop_v1 stop
           JOIN upstream_spec_v1 spec ON spec.id = stop.upstream_id
           LEFT JOIN upstream_status_v1 status ON status.upstream_id = spec.id
          WHERE spec.id = $1 AND $2 BETWEEN spec.billing_identity_revision AND spec.spec_revision
            AND spec.deleted_at IS NULL AND spec.credential_mode = 'wif' AND stop.reason = 'billing'",
    )
    .bind(id)
    .bind(revision_to_i64(expected_revision)?)
    .bind(WIF_RECONFIGURATION_REQUIRED)
    .fetch_optional(&storage.pool)
    .await
    .map_err(map_sqlx_error)?;
    row.map(|row| {
        let time = |column| -> StorageResult<Option<u64>> {
            row.try_get::<Option<i64>, _>(column)
                .map_err(map_sqlx_error)?
                .map(|secs| i64_to_u64(secs, column))
                .transpose()
        };
        Ok(WifBillingState {
            kind: row.try_get("billing_kind").map_err(map_sqlx_error)?,
            observed_at_unix_secs: i64_to_u64(
                row.try_get("observed").map_err(map_sqlx_error)?,
                "WIF billing stop observation",
            )?,
            last_probe_at_unix_secs: time("last_probe")?,
            next_probe_at_unix_secs: time("next_probe")?,
        })
    })
    .transpose()
}

pub(crate) async fn pending_wif_billing_backfills(
    storage: &PostgresStorage,
) -> StorageResult<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT spec.id FROM upstream_wif_billing_history_v1 history
           JOIN upstream_spec_v1 spec ON spec.id = history.upstream_id
          WHERE spec.deleted_at IS NULL AND spec.credential_mode = 'wif'
            AND history.backfill_identity_revision = spec.billing_identity_revision
          ORDER BY spec.id",
    )
    .fetch_all(&storage.pool)
    .await
    .map_err(map_sqlx_error)
}

pub(crate) async fn finish_wif_billing_backfill(
    storage: &PostgresStorage,
    id: Uuid,
    expected_revision: u64,
    candidate: Option<WifBillingBackfill<'_>>,
) -> StorageResult<()> {
    let stop = candidate.map(|candidate| candidate.stop);
    if stop.is_some_and(|stop| {
        stop.upstream_id != id
            || stop.revision != expected_revision
            || stop.reason != ApiKeyStopReason::Billing
    }) {
        return Err(StorageError::InvalidInput {
            field: "stop".into(),
            reason: "backfill requires a billing stop for the specified upstream revision".into(),
        });
    }
    let observed_ms = super::u64_to_i64(
        candidate.map_or(0, |candidate| candidate.observed_at_unix_ms),
        "WIF billing observation",
    )?;
    let mut tx = storage.pool.begin().await.map_err(map_sqlx_error)?;
    let identity: Option<i64> = sqlx::query_scalar(
        "SELECT billing_identity_revision FROM upstream_spec_v1
          WHERE id = $1 AND $2 BETWEEN billing_identity_revision AND spec_revision
            AND deleted_at IS NULL AND credential_mode = 'wif'
          FOR NO KEY UPDATE",
    )
    .bind(id)
    .bind(revision_to_i64(expected_revision)?)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;
    let Some(identity) = identity else {
        return Ok(());
    };
    // Take a fresh statement snapshot after any wait on the upstream lock so we also
    // see request outcomes committed during that wait.
    sqlx::query(
        "WITH finished AS (
             UPDATE upstream_wif_billing_history_v1 history
                SET backfill_identity_revision = NULL
              WHERE history.upstream_id = $1 AND history.backfill_identity_revision = $2
              RETURNING history.upstream_id, history.ignore_through_unix_secs
         )
         INSERT INTO upstream_api_key_stop_v1 (
             upstream_id, reason, model, generation, failures, next_probe_at, created_at, billing_kind
         )
         SELECT upstream_id, 'billing', $3, $4, 0,
                clock_timestamp() + $5::BIGINT * INTERVAL '1 second',
                to_timestamp($6::BIGINT::DOUBLE PRECISION / 1000), $7
           FROM finished
          WHERE $4::UUID IS NOT NULL AND $6::BIGINT / 1000 > ignore_through_unix_secs
            AND NOT EXISTS (
                SELECT 1 FROM request_events_v1
                 WHERE upstream_id = $1
                   AND ((list_status BETWEEN 200 AND 299 AND input_tokens > 0 AND list_ts_ms > $6)
                        OR (list_status >= 400 AND (list_ts_ms + duration_ms, list_event_key) > ($6, $8)))
            )
         ON CONFLICT(upstream_id) DO NOTHING",
    )
    .bind(id)
    .bind(identity)
    .bind(stop.map(|stop| stop.model.as_str()))
    .bind(stop.map(|stop| stop.generation))
    .bind(delay_secs(API_KEY_STOP_FIRST_PROBE_DELAY_SECS))
    .bind(observed_ms)
    .bind(stop.and_then(|stop| stop.billing_kind.as_deref()))
    .bind(candidate.map(|candidate| candidate.list_event_key))
    .execute(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;
    tx.commit().await.map_err(map_sqlx_error)?;
    Ok(())
}

pub(crate) async fn wif_billing_history_since(
    storage: &PostgresStorage,
    id: Uuid,
) -> StorageResult<u64> {
    let cutoff: Option<i64> = sqlx::query_scalar(
        "SELECT ignore_through_unix_secs FROM upstream_wif_billing_history_v1 WHERE upstream_id = $1",
    )
    .bind(id)
    .fetch_optional(&storage.pool)
    .await
    .map_err(map_sqlx_error)?;
    super::i64_to_u64(cutoff.unwrap_or(0), "WIF billing history cutoff")
}

pub(crate) async fn recorded_at(
    storage: &PostgresStorage,
    stop: &ApiKeyStop,
) -> StorageResult<Option<u64>> {
    let recorded: Option<i64> = sqlx::query_scalar(
        "SELECT FLOOR(EXTRACT(EPOCH FROM created_at))::BIGINT FROM upstream_api_key_stop_v1
         WHERE upstream_id = $1 AND generation = $2",
    )
    .bind(stop.upstream_id)
    .bind(stop.generation)
    .fetch_optional(&storage.pool)
    .await
    .map_err(map_sqlx_error)?;
    recorded
        .map(|secs| super::i64_to_u64(secs, "API key stop time"))
        .transpose()
}

pub(crate) async fn claim(
    storage: &PostgresStorage,
    token: Uuid,
) -> StorageResult<Option<ApiKeyStop>> {
    let row = sqlx::query(
        "WITH due AS (
             SELECT stop.upstream_id, spec.spec_revision, spec.billing_identity_revision, stop.generation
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
              FOR NO KEY UPDATE OF spec SKIP LOCKED
         )
         UPDATE upstream_api_key_stop_v1 stop
            SET probe_token = $1,
                probe_lease_until = clock_timestamp() + $2::BIGINT * INTERVAL '1 second',
                updated_at = clock_timestamp()
           FROM due
          WHERE stop.upstream_id = due.upstream_id AND stop.generation = due.generation
            AND stop.reason = 'billing' AND stop.next_probe_at <= clock_timestamp()
            AND (stop.probe_lease_until IS NULL OR stop.probe_lease_until <= clock_timestamp())
         RETURNING stop.upstream_id, due.spec_revision, due.billing_identity_revision,
                   stop.reason, stop.model, stop.generation, stop.failures, stop.billing_kind",
    )
    .bind(token)
    .bind(delay_secs(API_KEY_STOP_PROBE_LEASE_SECS))
    .bind(WIF_RECONFIGURATION_REQUIRED)
    .fetch_optional(&storage.pool)
    .await
    .map_err(map_sqlx_error)?;
    row.as_ref().map(stop_from_row).transpose()
}

async fn release_probe(
    conn: &mut sqlx::PgConnection,
    stop: &ApiKeyStop,
    token: Uuid,
) -> StorageResult<bool> {
    let changed = sqlx::query(
        "UPDATE upstream_api_key_stop_v1
            SET probe_token = NULL, probe_lease_until = NULL
          WHERE upstream_id = $1 AND generation = $2 AND reason = 'billing' AND probe_token = $3",
    )
    .bind(stop.upstream_id)
    .bind(stop.generation)
    .bind(token)
    .execute(conn)
    .await
    .map_err(map_sqlx_error)?
    .rows_affected()
        != 0;
    Ok(changed)
}

pub(crate) async fn finish(
    storage: &PostgresStorage,
    stop: &ApiKeyStop,
    token: Uuid,
    outcome: ApiKeyProbeOutcome,
) -> StorageResult<bool> {
    let mut tx = storage.pool.begin().await.map_err(map_sqlx_error)?;
    if outcome == ApiKeyProbeOutcome::Superseded {
        let released = release_probe(&mut tx, stop, token).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        return Ok(released);
    }
    let mode: Option<String> = sqlx::query_scalar(
        "SELECT spec.credential_mode FROM upstream_spec_v1 spec
          WHERE spec.id = $1 AND spec.spec_revision = $2 AND spec.enabled AND spec.deleted_at IS NULL
            AND NOT (spec.credential_mode = 'wif' AND EXISTS (
                SELECT 1 FROM upstream_status_v1 status
                 WHERE status.upstream_id = spec.id AND status.last_apply_error = $3
            ))
          FOR NO KEY UPDATE",
    )
    .bind(stop.upstream_id)
    .bind(revision_to_i64(stop.revision)?)
    .bind(WIF_RECONFIGURATION_REQUIRED)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;
    let Some(mode) = mode else {
        release_probe(&mut tx, stop, token).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        return Ok(false);
    };
    if (outcome == ApiKeyProbeOutcome::Invalid && mode != "stored_secret")
        || (outcome == ApiKeyProbeOutcome::WifTerminal && mode != "wif")
    {
        tx.rollback().await.map_err(map_sqlx_error)?;
        return Ok(false);
    }
    let query = match outcome {
        ApiKeyProbeOutcome::Superseded => unreachable!("superseded probe already handled"),
        ApiKeyProbeOutcome::Recovered => sqlx::query(concat!(
            "DELETE FROM upstream_api_key_stop_v1 WHERE ",
            probe_fence!()
        )),
        ApiKeyProbeOutcome::Invalid => sqlx::query(concat!(
            "UPDATE upstream_api_key_stop_v1
                SET reason = 'invalid', billing_kind = NULL, next_probe_at = NULL,
                    last_probe_at = NULL, probe_token = NULL,
                    probe_lease_until = NULL, updated_at = clock_timestamp()
              WHERE ",
            probe_fence!()
        )),
        ApiKeyProbeOutcome::WifTerminal => sqlx::query(concat!(
            "UPDATE upstream_api_key_stop_v1
                SET last_probe_at = clock_timestamp(), updated_at = clock_timestamp()
              WHERE ",
            probe_fence!()
        )),
        ApiKeyProbeOutcome::RetryAfter(_) => sqlx::query(concat!(
            "WITH timing AS (SELECT clock_timestamp() AS attempted_at)
             UPDATE upstream_api_key_stop_v1
                SET failures = LEAST(failures::BIGINT + 1, 2147483647)::INTEGER,
                    next_probe_at = timing.attempted_at + $4::BIGINT * INTERVAL '1 second',
                    probe_token = NULL, probe_lease_until = NULL,
                    last_probe_at = timing.attempted_at, updated_at = timing.attempted_at
               FROM timing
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
        ApiKeyProbeOutcome::Recovered
        | ApiKeyProbeOutcome::Invalid
        | ApiKeyProbeOutcome::WifTerminal
        | ApiKeyProbeOutcome::Superseded => query,
    };
    let changed = query
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected()
        > 0;
    if changed && outcome == ApiKeyProbeOutcome::WifTerminal {
        super::upstreams::set_split_status_in_tx(
            &mut tx,
            stop.upstream_id,
            UpstreamStatusUpdate {
                expected_spec_revision: Some(stop.revision),
                last_apply_error: Some(Some(WIF_RECONFIGURATION_REQUIRED.to_owned())),
                ..Default::default()
            },
        )
        .await?;
    }
    if changed && mode == "wif" && outcome == ApiKeyProbeOutcome::Recovered {
        sqlx::query(
            "INSERT INTO upstream_wif_billing_history_v1 (upstream_id, ignore_through_unix_secs)
             VALUES ($1, FLOOR(EXTRACT(EPOCH FROM clock_timestamp()))::BIGINT)
             ON CONFLICT(upstream_id) DO UPDATE SET backfill_identity_revision = NULL,
                ignore_through_unix_secs = GREATEST(upstream_wif_billing_history_v1.ignore_through_unix_secs,
                                                   EXCLUDED.ignore_through_unix_secs)",
        )
        .bind(stop.upstream_id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
    }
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
