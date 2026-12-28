//! Builds indexes on large tables while cc-lb runs.
//!
//! Queries return the same rows without these indexes, only slower. So the
//! builds stay out of startup migrations, whose lock and time budget a large
//! table would exceed.

use cc_lb_storage_api::{StorageError, StorageResult};
use sqlx::{AssertSqlSafe, Connection, PgConnection, postgres::PgConnectOptions};

use crate::error_map::map_sqlx_error;

/// An index that [`build`] creates concurrently.
#[derive(Debug)]
pub struct BackgroundIndex {
    pub name: &'static str,
    pub table: &'static str,
    /// Columns and predicate as `pg_get_indexdef` prints them.
    definition: &'static str,
    /// The index is only fast while recent pages are marked all-visible, so
    /// the table is vacuumed after this share of new rows. The default, 20%,
    /// leaves the newest weeks of a long history unmarked.
    insert_vacuum_scale: Option<&'static str>,
}

/// Every index to build, smallest table first.
pub const BACKGROUND_INDEXES: [BackgroundIndex; 3] = [
    // Matches a request to recent renewals and follow-ups of its upstream.
    BackgroundIndex {
        name: "cache_keepalive_evidence_scope_start_idx",
        table: "cache_keepalive_evidence",
        definition: "(principal_id, evidence_kind, upstream_id, request_start_ms)",
        insert_vacuum_scale: None,
    },
    // The predicate must match the request log's errors filter.
    BackgroundIndex {
        name: "request_events_v1_error_order_idx",
        table: "request_events_v1",
        definition: "(list_ts_ms DESC, list_event_key DESC) \
                     WHERE ((list_status >= 400) OR (error_code IS NOT NULL))",
        insert_vacuum_scale: None,
    },
    // Counts requests over time without reading the wide table rows. Holds
    // every column the histogram reads with the request log's default event
    // kinds, and with a principal or upstream filter: a busy one owns much of
    // the table.
    BackgroundIndex {
        name: "request_events_v1_histogram_idx",
        table: "request_events_v1",
        definition: "(list_ts_ms) INCLUDE (ts, list_status, error_code, source_kind, \
                     event_kind, audio_activity, principal_id, upstream_id)",
        insert_vacuum_scale: Some("0.01"),
    },
];

/// Creates the index concurrently, so inserts continue. Returns whether it is
/// ready; `false` means another session is building it.
///
/// Uses its own connection because a build can outlast the pool's timeouts.
/// `options` must reach PostgreSQL without transaction pooling.
pub async fn build(options: &PgConnectOptions, index: &BackgroundIndex) -> StorageResult<bool> {
    let mut conn = PgConnection::connect_with(options)
        .await
        .map_err(map_sqlx_error)?;
    let ready = build_on(&mut conn, index).await?;
    // Closing the session releases its advisory lock.
    conn.close().await.map_err(map_sqlx_error)?;
    Ok(ready)
}

async fn build_on(conn: &mut PgConnection, index: &BackgroundIndex) -> StorageResult<bool> {
    let BackgroundIndex {
        name,
        table,
        definition,
        insert_vacuum_scale,
    } = index;
    if state(conn, index).await? == Some(true) {
        return Ok(true);
    }
    // An operator's own build holds no lock of ours, but its unfinished index
    // must not be dropped. The view covers every database on the server, and a
    // cloned one has the same table OID.
    let claimed: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_lock(hashtextextended(current_schema() || '.' || $1, 0)) \
         AND NOT EXISTS (SELECT FROM pg_stat_progress_create_index \
                         WHERE datname = current_database() AND relid = to_regclass($2))",
    )
    .bind(name)
    .bind(table)
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;
    if !claimed {
        return Ok(false);
    }
    // The previous holder may have finished before this session got the lock.
    let state_before = state(conn, index).await?;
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
    if let Some(scale) = insert_vacuum_scale {
        set_insert_vacuum_scale(conn, table, scale).await?;
    }
    if state_before == Some(false) {
        // An interrupted concurrent build leaves its name occupied.
        sqlx::query(AssertSqlSafe(format!("DROP INDEX CONCURRENTLY {name}")))
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx_error)?;
    }
    tracing::info!(index = name, "building index in the background");
    sqlx::query(AssertSqlSafe(format!(
        "CREATE INDEX CONCURRENTLY {name} ON {table} {definition}"
    )))
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;
    tracing::info!(index = name, "background index is ready");
    Ok(state(conn, index).await? == Some(true))
}

/// Keeps a value the operator has set on the table.
///
/// Autovacuum settings take the same `SHARE UPDATE EXCLUSIVE` lock as the
/// concurrent build, so reads and inserts continue.
async fn set_insert_vacuum_scale(
    conn: &mut PgConnection,
    table: &str,
    scale: &str,
) -> StorageResult<()> {
    let is_set: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM pg_class c, pg_options_to_table(c.reloptions) o \
                        WHERE c.oid = to_regclass($1) \
                          AND o.option_name = 'autovacuum_vacuum_insert_scale_factor')",
    )
    .bind(table)
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;
    if !is_set {
        sqlx::query(AssertSqlSafe(format!(
            "ALTER TABLE {table} SET (autovacuum_vacuum_insert_scale_factor = {scale})"
        )))
        .execute(conn)
        .await
        .map_err(map_sqlx_error)?;
    }
    Ok(())
}

/// `None` when the index is missing, otherwise whether it is usable.
async fn state(conn: &mut PgConnection, index: &BackgroundIndex) -> StorageResult<Option<bool>> {
    let state: Option<(bool, bool)> = sqlx::query_as(
        "SELECT pg_get_indexdef(i.indexrelid) = format( \
                  'CREATE INDEX %I ON %I.%I USING btree %s', \
                  $1, current_schema(), $2, $3), \
                i.indisvalid AND i.indisready AND i.indislive \
         FROM pg_index i \
         WHERE i.indexrelid = to_regclass(format('%I.%I', current_schema(), $1))",
    )
    .bind(index.name)
    .bind(index.table)
    .bind(index.definition)
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx_error)?;
    match state {
        None => Ok(None),
        Some((true, usable)) => Ok(Some(usable)),
        Some((false, _)) => Err(StorageError::Conflict {
            message: format!("{} exists with a different definition", index.name),
        }),
    }
}
