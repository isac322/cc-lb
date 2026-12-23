//! Builds the index behind the request log's error filters while cc-lb runs.
//!
//! The filters return the same rows without it, only slower. So the build stays
//! out of startup migrations, whose lock and time budget a large table would
//! exceed.

use cc_lb_storage_api::{StorageError, StorageResult};
use sqlx::{AssertSqlSafe, Connection, PgConnection, postgres::PgConnectOptions};

use crate::error_map::map_sqlx_error;

const NAME: &str = "request_events_v1_error_order_idx";
/// As `pg_get_indexdef` prints it. The predicate must match the errors filter.
const DEFINITION: &str = "(list_ts_ms DESC, list_event_key DESC) \
                          WHERE ((list_status >= 400) OR (error_code IS NOT NULL))";

/// Creates the index concurrently, so event inserts continue. Returns whether it
/// is ready; `false` means another session is building it.
///
/// Uses its own connection because a build can outlast the pool's timeouts.
/// `options` must reach PostgreSQL without transaction pooling.
pub async fn build(options: &PgConnectOptions) -> StorageResult<bool> {
    let mut conn = PgConnection::connect_with(options)
        .await
        .map_err(map_sqlx_error)?;
    let ready = build_on(&mut conn).await?;
    // Closing the session releases its advisory lock.
    conn.close().await.map_err(map_sqlx_error)?;
    Ok(ready)
}

async fn build_on(conn: &mut PgConnection) -> StorageResult<bool> {
    if state(conn).await? == Some(true) {
        return Ok(true);
    }
    // An operator's own build holds no lock of ours, but its unfinished index
    // must not be dropped.
    let claimed: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_lock(hashtextextended(current_schema() || '.' || $1, 0)) \
         AND NOT EXISTS (SELECT FROM pg_stat_progress_create_index \
                         WHERE relid = 'request_events_v1'::regclass)",
    )
    .bind(NAME)
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;
    if !claimed {
        return Ok(false);
    }
    // The previous holder may have finished before this session got the lock.
    let state_before = state(conn).await?;
    if state_before == Some(true) {
        return Ok(true);
    }
    // One worker is slower but leaves more of the database to live traffic.
    for setting in [
        "SET statement_timeout = 0",
        "SET max_parallel_maintenance_workers = 0",
    ] {
        sqlx::query(setting)
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx_error)?;
    }
    if state_before == Some(false) {
        // An interrupted concurrent build leaves its name occupied.
        sqlx::query(AssertSqlSafe(format!("DROP INDEX CONCURRENTLY {NAME}")))
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx_error)?;
    }
    tracing::info!(index = NAME, "building request-log error index");
    sqlx::query(AssertSqlSafe(format!(
        "CREATE INDEX CONCURRENTLY {NAME} ON request_events_v1 {DEFINITION}"
    )))
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;
    tracing::info!(index = NAME, "request-log error index is ready");
    Ok(state(conn).await? == Some(true))
}

/// `None` when the index is missing, otherwise whether it is usable.
async fn state(conn: &mut PgConnection) -> StorageResult<Option<bool>> {
    let state: Option<(bool, bool)> = sqlx::query_as(
        "SELECT pg_get_indexdef(i.indexrelid) = format( \
             'CREATE INDEX %I ON %I.request_events_v1 USING btree %s', \
             $1, current_schema(), $2), \
             i.indisvalid AND i.indisready AND i.indislive \
         FROM pg_index i \
         WHERE i.indexrelid = to_regclass(format('%I.%I', current_schema(), $1))",
    )
    .bind(NAME)
    .bind(DEFINITION)
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx_error)?;
    match state {
        None => Ok(None),
        Some((true, usable)) => Ok(Some(usable)),
        Some((false, _)) => Err(StorageError::Conflict {
            message: format!("{NAME} exists with a different definition"),
        }),
    }
}
