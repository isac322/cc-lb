use async_trait::async_trait;
use cc_lb_storage_api::{
    CacheKeepaliveDecisionRow, CacheKeepaliveEvidenceRow, CacheKeepaliveProjectionStore,
    CacheKeepaliveTurnRow, RequestEvent, RequestEventHistogramBucket, RequestEventHistogramQuery,
    RequestEventKeyLastUsed, RequestEventKeyLastUsedQuery, RequestEventListItem,
    RequestEventListQuery, RequestEventProjections, RequestEventStore, RequestEventStreamFilters,
    StorageError, StorageResult, model_filter_like_patterns,
};
use chrono::{DateTime, Utc};
use sqlx::{Postgres, QueryBuilder, Row};
use std::{
    sync::{PoisonError, atomic::Ordering},
    time::Duration,
};

use super::request_event_list_sql::{
    self, parse_audio_activity, parse_event_kind, parse_ingress_provider, parse_protocol,
    push_event_kind_filter, push_harness_filters, push_provider_event_filter, status_class_range,
};
use crate::{
    adapter::{
        PostgresStorage, i64_to_u64, u64_to_i64, unix_secs_to_datetime, unix_secs_to_datetime_opt,
    },
    error_map::map_sqlx_error,
};

#[path = "request_event_row.rs"]
pub(super) mod row;

const KEY_SEQUENCE_SCALE: u64 = 1_000_000;

/// Poll interval while older transactions finish, for the stable ceiling and the
/// first live cursor.
const STABLE_SEQ_CEILING_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Longest wait for a first live cursor. Startup needs one, and serving requests
/// matters more than a complete live log.
const LIVE_CURSOR_START_WAIT: Duration = Duration::from_secs(5);

/// Lowest transaction that may still commit a request event. Bind
/// [`foreign_xids`] as `$1`.
///
/// Without foreign transactions this is `pg_snapshot_xmin`. When the oldest
/// running transaction belongs to another database, it is the oldest running
/// one that does not. It never decreases: an xid stays in one database for
/// life, and every unidentified xid still blocks. A standby lists no running
/// xids separately, so it keeps `pg_snapshot_xmin`.
///
/// Never use it inside a transaction that writes request events: a snapshot
/// omits its own xid from the running list.
macro_rules! event_horizon {
    () => {
        include_str!("event_horizon.sql")
    };
}
pub(super) use event_horizon;

/// Running transactions that PostgreSQL shows belong to another database.
///
/// Read this before the snapshot that applies [`event_horizon`]. A transaction
/// that ends in between no longer runs, and one that starts in between is not
/// listed and blocks.
pub(super) async fn foreign_xids(storage: &PostgresStorage) -> StorageResult<Vec<String>> {
    if storage.foreign_xids_denied.load(Ordering::Relaxed) {
        return Ok(Vec::new());
    }
    match sqlx::query_scalar(include_str!("foreign_xids.sql"))
        .fetch_one(&storage.pool)
        .await
    {
        // Without access nothing is provably foreign, so every xid blocks.
        Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("42501") => {
            storage.foreign_xids_denied.store(true, Ordering::Relaxed);
            Ok(Vec::new())
        }
        other => other.map_err(map_sqlx_error),
    }
}

#[async_trait]
impl CacheKeepaliveProjectionStore for PostgresStorage {
    async fn append_cache_keepalive_decision(
        &self,
        decision: &CacheKeepaliveDecisionRow,
    ) -> StorageResult<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        insert_keepalive_decision_in_tx(&mut tx, decision).await?;
        tx.commit().await.map_err(map_sqlx_error)
    }
}

#[async_trait]
impl RequestEventStore for PostgresStorage {
    async fn append_request_event(&self, event: &RequestEvent) -> StorageResult<u64> {
        let event_id = required_event_id(event)?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let inserted_seq = insert_request_event_in_tx(&mut tx, event, event_id).await?;
        let seq = match inserted_seq {
            Some(seq) => seq,
            None => select_existing_event_id_in_tx(&mut tx, event_id).await?,
        };
        tx.commit().await.map_err(map_sqlx_error)?;
        i64_to_u64(seq, "request event cursor")
    }

    async fn append_request_event_with_projections(
        &self,
        event: &RequestEvent,
        projections: &RequestEventProjections,
    ) -> StorageResult<u64> {
        let event_id = required_event_id(event)?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let inserted_seq = insert_request_event_in_tx(&mut tx, event, event_id).await?;
        let seq = match inserted_seq {
            Some(seq) => seq,
            None => select_existing_event_id_in_tx(&mut tx, event_id).await?,
        };
        if let Some(turn) = projections.turn.as_ref() {
            insert_keepalive_turn_in_tx(&mut tx, turn).await?;
        }
        insert_keepalive_decision_in_tx(&mut tx, &projections.decision).await?;
        for evidence in &projections.evidence {
            insert_keepalive_evidence_in_tx(&mut tx, evidence).await?;
        }
        tx.commit().await.map_err(map_sqlx_error)?;
        i64_to_u64(seq, "request event cursor")
    }
    async fn append_request_event_with_evidence(
        &self,
        event: &RequestEvent,
        evidence: &[CacheKeepaliveEvidenceRow],
    ) -> StorageResult<u64> {
        let event_id = required_event_id(event)?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let inserted_seq = insert_request_event_in_tx(&mut tx, event, event_id).await?;
        let seq = match inserted_seq {
            Some(seq) => seq,
            None => select_existing_event_id_in_tx(&mut tx, event_id).await?,
        };
        insert_filtered_keepalive_evidence_in_tx(&mut tx, evidence).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        i64_to_u64(seq, "request event cursor")
    }

    async fn prune_request_events_before(
        &self,
        cutoff_ms_x_1m: u64,
        batch_size: usize,
    ) -> StorageResult<u64> {
        if batch_size == 0 {
            return Ok(0);
        }

        let cutoff_ms = cutoff_ms_x_1m / KEY_SEQUENCE_SCALE;
        let result = sqlx::query(
            "DELETE FROM request_events_v1              WHERE seq = ANY(ARRAY(                 SELECT seq FROM request_events_v1                 WHERE ts < $1                 ORDER BY seq ASC                 LIMIT $2             ))",
        )
        .bind(unix_millis_to_datetime(
            cutoff_ms,
            "request event prune before cutoff",
        )?)
        .bind(u64_to_i64(
            batch_size as u64,
            "request event prune before batch size",
        )?)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(result.rows_affected())
    }

    /// Returns a `seq` that no event can still commit below, so a reader may
    /// bookmark it. See [`super::live_cursor`] for the proof.
    ///
    /// The value never decreases within a process. The first call waits up to
    /// [`LIVE_CURSOR_START_WAIT`] for writers that were already open. If one
    /// outlasts it and commits later, a live log opened before that commit
    /// misses its events until it is reloaded.
    async fn current_request_event_cursor(&self) -> StorageResult<u64> {
        let deadline = tokio::time::Instant::now() + LIVE_CURSOR_START_WAIT;
        loop {
            // Copied before the read; `observe` relies on that order.
            let (known, checked) = {
                let cursor = self
                    .live_cursor
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                (cursor.settled().unwrap_or(0), cursor.pending())
            };
            let (newest, writers) =
                sqlx::query_as::<_, (i64, Option<Vec<String>>)>(include_str!("live_cursor.sql"))
                    .bind(u64_to_i64(known, "request event cursor")?)
                    .fetch_one(&self.pool)
                    .await
                    .map_err(map_sqlx_error)?;
            let newest = i64_to_u64(newest, "request event cursor")?;
            {
                let mut cursor = self
                    .live_cursor
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                cursor.observe(checked, newest, writers);
                if let Some(settled) = cursor.settled() {
                    return Ok(settled);
                }
                if tokio::time::Instant::now() >= deadline
                    && let Some(settled) = cursor.give_up()
                {
                    tracing::warn!(
                        cursor = settled,
                        "live log starts before older request-event writers finished; \
                         their events may be missing from it"
                    );
                    return Ok(settled);
                }
            }
            tokio::time::sleep(STABLE_SEQ_CEILING_POLL_INTERVAL).await;
        }
    }

    /// Query committed request events in cursor order. `until` must come from
    /// `current_request_event_cursor` or `request_event_stable_seq_ceiling`:
    /// below them no event can still commit.
    async fn query_request_events_between_cursors(
        &self,
        after: u64,
        until: u64,
        limit: usize,
        filters: &RequestEventStreamFilters,
    ) -> StorageResult<Vec<(u64, RequestEvent)>> {
        if limit == 0 || until <= after {
            return Ok(Vec::new());
        }
        let mut builder = QueryBuilder::<Postgres>::new(row::CURSOR_SQL_PREFIX);
        builder.push_bind(u64_to_i64(after, "request event cursor after")?);
        builder.push(" AND seq <= ");
        builder.push_bind(u64_to_i64(until, "request event cursor until")?);

        if let Some(principal_id) = filters.principal_id.as_deref() {
            builder.push(" AND principal_id = ");
            builder.push_bind(principal_id);
        }
        if let Some(thread_id) = filters.thread_id.as_deref() {
            builder.push(" AND thread_id = ");
            builder.push_bind(thread_id);
        }
        push_harness_filters(&mut builder, filters, "");
        if let Some([prefix_pattern, contains_pattern]) = filters
            .model
            .as_deref()
            .and_then(model_filter_like_patterns)
        {
            builder.push(" AND (lower(model COLLATE \"C\") LIKE ");
            builder.push_bind(prefix_pattern);
            builder.push(" ESCAPE '\\' OR lower(model COLLATE \"C\") LIKE ");
            builder.push_bind(contains_pattern);
            builder.push(" ESCAPE '\\')");
        }
        if let Some(upstream_id) = filters.upstream_id {
            builder.push(" AND upstream_id = ");
            builder.push_bind(upstream_id);
        }
        if !push_provider_event_filter(&mut builder, filters, "") {
            return Ok(Vec::new());
        }
        if let Some(status_class) = filters.status_class {
            let (status_min, status_max) = status_class_range(status_class);
            builder.push(" AND list_status BETWEEN ");
            builder.push_bind(status_min);
            builder.push(" AND ");
            builder.push_bind(status_max);
        }
        if filters.errors_only {
            builder.push(" AND (list_status >= 400 OR error_code IS NOT NULL)");
        }
        if let Some(source_kind) = filters.source_kind.as_deref() {
            builder.push(" AND source_kind = ");
            builder.push_bind(source_kind);
        }
        if filters.exclude_renewal {
            builder.push(" AND (source_kind IS NULL OR source_kind <> 'renewal')");
        }
        if let Some(event_kinds) = filters.event_kinds.as_ref() {
            if event_kinds.is_empty() {
                return Ok(Vec::new());
            }
            push_event_kind_filter(&mut builder, event_kinds, "");
        }
        builder.push(" ORDER BY seq ASC LIMIT ");
        builder.push_bind(u64_to_i64(
            limit.min(500) as u64,
            "request event cursor limit",
        )?);
        let rows = builder
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        rows.into_iter()
            .map(|row| {
                let cursor = i64_to_u64(
                    row.try_get("seq").map_err(map_sqlx_error)?,
                    "request event cursor",
                )?;
                Ok((cursor, row::from_row(&row)?))
            })
            .collect()
    }

    async fn list_request_events(
        &self,
        query: &RequestEventListQuery,
    ) -> StorageResult<Vec<RequestEventListItem>> {
        request_event_list_sql::list_request_events(self, query).await
    }

    async fn request_event_key_last_used(
        &self,
        query: &RequestEventKeyLastUsedQuery,
    ) -> StorageResult<Vec<RequestEventKeyLastUsed>> {
        request_event_key_last_used(self, query).await
    }

    async fn request_event_last_used_for_key(
        &self,
        query: &RequestEventKeyLastUsedQuery,
        key_id: &str,
    ) -> StorageResult<Option<u64>> {
        if key_id.is_empty() || query.until_unix_secs < query.since_unix_secs {
            return Ok(None);
        }
        let Some(since) = unix_secs_to_datetime_opt(query.since_unix_secs) else {
            return Ok(None);
        };
        let until = unix_secs_to_datetime_opt(query.until_unix_secs);

        sqlx::query_scalar::<_, i64>(
            "SELECT EXTRACT(EPOCH FROM ts)::bigint \
             FROM request_events_v1 \
             WHERE principal_id = $1 AND key_id = $4 \
               AND ts BETWEEN $2 AND COALESCE($3, 'infinity'::timestamptz) \
             ORDER BY ts DESC LIMIT 1",
        )
        .bind(query.principal_id.as_str())
        .bind(since)
        .bind(until)
        .bind(key_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?
        .map(|value| i64_to_u64(value, "request event key last-used timestamp"))
        .transpose()
    }

    async fn request_event_histogram(
        &self,
        query: &RequestEventHistogramQuery,
    ) -> StorageResult<Vec<RequestEventHistogramBucket>> {
        request_event_histogram(self, query).await
    }

    async fn oldest_request_event_ts_ms(&self) -> StorageResult<Option<u64>> {
        sqlx::query_scalar::<_, i64>(
            "SELECT list_ts_ms FROM request_events_v1 WHERE list_ts_ms > 0 \
             ORDER BY list_ts_ms LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?
        .map(|value| i64_to_u64(value, "oldest request event timestamp"))
        .transpose()
    }

    async fn get_request_event(&self, event_id: &str) -> StorageResult<Option<RequestEvent>> {
        request_event_list_sql::get_request_event(self, event_id).await
    }

    /// In one transaction: read `MAX(seq)` under snapshot `S`, then assign
    /// this transaction's own xid `N`, then commit. `N` is assigned after
    /// `S`, so every transaction in flight at `S` has an xid `< N`. (Note
    /// that `pg_snapshot_xmax` is `latestCompletedXid + 1`, not "first
    /// unassigned xid", so it cannot bound running writers.) The call then
    /// waits until the event horizon passes `N`: once `N` has committed, any xid
    /// `< N` still running lies below xmax and in xip, keeping xmin at or
    /// below it; with none running, xmin moves past `N`. Appends assign their
    /// xid before `nextval()` (`insert_request_event_in_tx`), so a row with
    /// `seq <= MAX(seq)` not visible in `S` belonged to a transaction in
    /// flight at `S`. When the wait ends, every row at or below the returned
    /// ceiling is final: paging
    /// `seq > after` up to this ceiling never steps past a lower seq that
    /// commits later.
    async fn request_event_stable_seq_ceiling(&self, max_wait: Duration) -> StorageResult<u64> {
        let deadline = tokio::time::Instant::now()
            .checked_add(max_wait)
            .ok_or_else(|| StorageError::Fatal {
                message: format!(
                    "request event stable seq ceiling max_wait {max_wait:?} is out of range"
                ),
            })?;
        // The whole operation (pool acquisition, the marker transaction and
        // every poll) is bounded by `max_wait`; dropping the future on
        // timeout rolls back an unfinished marker transaction.
        let stabilize = async {
            let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
            let ceiling =
                sqlx::query_scalar::<_, i64>("SELECT COALESCE(MAX(seq), 0) FROM request_events_v1")
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(map_sqlx_error)?;
            let marker_xid = sqlx::query_scalar::<_, String>("SELECT pg_current_xact_id()::text")
                .fetch_one(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
            tx.commit().await.map_err(map_sqlx_error)?;
            let ceiling = i64_to_u64(ceiling, "request event stable seq ceiling")?;
            loop {
                let settled = sqlx::query_scalar::<_, bool>(concat!(
                    "SELECT ",
                    event_horizon!(),
                    " > $2::text::xid8"
                ))
                .bind(foreign_xids(self).await?)
                .bind(&marker_xid)
                .fetch_one(&self.pool)
                .await
                .map_err(map_sqlx_error)?;
                if settled {
                    return Ok::<u64, StorageError>(ceiling);
                }
                tokio::time::sleep(STABLE_SEQ_CEILING_POLL_INTERVAL).await;
            }
        };
        tokio::time::timeout_at(deadline, stabilize)
            .await
            .unwrap_or_else(|_| {
                Err(StorageError::Unavailable {
                    message: format!(
                        "request event seq ceiling did not stabilize within {max_wait:?}: \
                         an older transaction is still open or the database is unreachable"
                    ),
                })
            })
    }
}

async fn request_event_key_last_used(
    storage: &PostgresStorage,
    query: &RequestEventKeyLastUsedQuery,
) -> StorageResult<Vec<RequestEventKeyLastUsed>> {
    if query.until_unix_secs < query.since_unix_secs {
        return Ok(Vec::new());
    }
    let Some(since) = unix_secs_to_datetime_opt(query.since_unix_secs) else {
        return Ok(Vec::new());
    };
    let until = unix_secs_to_datetime_opt(query.until_unix_secs);

    let rows = sqlx::query_as::<_, (String, i64)>(
        "SELECT key_id, EXTRACT(EPOCH FROM MAX(ts))::bigint AS last_used_at_unix_secs \
         FROM request_events_v1 \
         WHERE principal_id = $1 \
           AND key_id IS NOT NULL \
           AND key_id <> '' \
           AND ts >= $2 \
           AND ($3::timestamptz IS NULL OR ts <= $3) \
         GROUP BY key_id",
    )
    .bind(query.principal_id.as_str())
    .bind(since)
    .bind(until)
    .fetch_all(&storage.pool)
    .await
    .map_err(map_sqlx_error)?;

    rows.into_iter()
        .map(|(key_id, last_used_at_unix_secs)| {
            Ok(RequestEventKeyLastUsed {
                key_id,
                last_used_at_unix_secs: i64_to_u64(
                    last_used_at_unix_secs,
                    "request event key last-used timestamp",
                )?,
            })
        })
        .collect()
}

/// See the SQLite adapter: the `list_ts_ms` bound in the histogram query is a
/// widened index hint, never a membership filter.
pub(super) const HISTOGRAM_INDEX_HINT_SLACK_MS: u64 = 60_000;

async fn request_event_histogram(
    storage: &PostgresStorage,
    query: &RequestEventHistogramQuery,
) -> StorageResult<Vec<RequestEventHistogramBucket>> {
    if query.bucket_count == 0
        || query.bucket_ms == 0
        || query.until_unix_secs < query.since_unix_secs
    {
        return Ok(Vec::new());
    }

    let Some(mut builder) = request_event_histogram_query("", query)? else {
        return Ok(Vec::new());
    };

    let bucket_count = usize::try_from(query.bucket_count).map_err(|_| StorageError::Fatal {
        message: "request event histogram bucket_count cannot be represented as usize".to_owned(),
    })?;
    let range_start_ms = query.since_unix_secs.saturating_mul(1_000);
    let mut buckets = vec![RequestEventHistogramBucket::default(); bucket_count];
    for (index, bucket) in buckets.iter_mut().enumerate() {
        let bucket_start_ms =
            range_start_ms.saturating_add((index as u64).saturating_mul(query.bucket_ms));
        bucket.bucket_start_unix_secs = bucket_start_ms / 1_000;
    }

    let rows = builder
        .build_query_as::<(i64, i64, i64, i64, i64, i64)>()
        .fetch_all(&storage.pool)
        .await
        .map_err(map_sqlx_error)?;

    for (bucket_index, total_count, error_count, client_errors, server_errors, failed) in rows {
        let bucket_index = usize::try_from(bucket_index).map_err(|_| StorageError::Corrupted {
            message: "request event histogram bucket index is negative".to_owned(),
        })?;
        let Some(bucket) = buckets.get_mut(bucket_index) else {
            return Err(StorageError::Corrupted {
                message: "request event histogram bucket index is out of range".to_owned(),
            });
        };
        bucket.total_count = i64_to_u64(total_count, "request event histogram total count")?;
        bucket.error_count = i64_to_u64(error_count, "request event histogram error count")?;
        bucket.client_error_count = i64_to_u64(client_errors, "request event histogram 4xx count")?;
        bucket.server_error_count = i64_to_u64(server_errors, "request event histogram 5xx count")?;
        bucket.failed_count = i64_to_u64(failed, "request event histogram failed count")?;
    }

    Ok(buckets)
}

/// Builds the histogram statement behind `prefix` (empty for execution,
/// `EXPLAIN …` for plan inspection), so plan tests see the exact production
/// SQL. `None` means the window cannot match any row.
fn request_event_histogram_query(
    prefix: &str,
    query: &RequestEventHistogramQuery,
) -> StorageResult<Option<QueryBuilder<Postgres>>> {
    let range_start_ms = query.since_unix_secs.saturating_mul(1_000);
    let Some(since) = unix_secs_to_datetime_opt(query.since_unix_secs) else {
        return Ok(None);
    };
    let until = unix_secs_to_datetime_opt(query.until_unix_secs);

    let mut builder =
        QueryBuilder::<Postgres>::new(format!("{prefix}SELECT LEAST(GREATEST((r.list_ts_ms - "));
    builder.push_bind(u64_to_i64(
        range_start_ms,
        "request event histogram range start",
    )?);
    builder.push(") / ");
    builder.push_bind(u64_to_i64(
        query.bucket_ms,
        "request event histogram bucket size",
    )?);
    builder.push(", 0), ");
    builder.push_bind(u64_to_i64(
        query.bucket_count.saturating_sub(1),
        "request event histogram last bucket",
    )?);
    builder.push(
        ")::bigint AS bucket_index, \
         COUNT(*) AS total_count, \
         COUNT(CASE WHEN r.list_status >= 500 \
             OR (r.list_status BETWEEN 200 AND 299 \
                 AND r.error_code = 'upstream_stream_error') \
             OR (r.list_status = 101 \
                 AND r.error_code IS NOT NULL \
                 AND r.error_code <> 'client_closed_request') \
             THEN 1 END) AS error_count, \
         COUNT(CASE WHEN r.list_status BETWEEN 400 AND 499 THEN 1 END) AS client_error_count, \
         COUNT(CASE WHEN r.list_status BETWEEN 500 AND 599 THEN 1 END) AS server_error_count, \
         COUNT(CASE WHEN r.list_status >= 400 OR r.error_code IS NOT NULL THEN 1 END) AS failed_count \
         FROM request_events_v1 r \
         WHERE r.ts >= ",
    );
    builder.push_bind(since);

    if let Some(until) = until {
        builder.push(" AND r.ts <= ");
        builder.push_bind(until);
    }
    // Widened `list_ts_ms` bound so the planner can range-scan a
    // `list_ts_ms`-leading index; `r.ts` above stays the authoritative window.
    // Deliberately a superset — do not tighten it to the exact range.
    builder.push(" AND r.list_ts_ms >= ");
    builder.push_bind(u64_to_i64(
        range_start_ms.saturating_sub(HISTOGRAM_INDEX_HINT_SLACK_MS),
        "request event histogram index hint lower bound",
    )?);
    builder.push(" AND r.list_ts_ms < ");
    builder.push_bind(u64_to_i64(
        query
            .until_unix_secs
            .saturating_add(1)
            .saturating_mul(1_000)
            .saturating_add(HISTOGRAM_INDEX_HINT_SLACK_MS)
            .min(i64::MAX as u64),
        "request event histogram index hint upper bound",
    )?);
    if let Some(principal_id) = query.filters.principal_id.as_deref() {
        builder.push(" AND r.principal_id = ");
        builder.push_bind(principal_id);
    }
    // Model filter: identical disjunction to the SQLite histogram — see
    // `model_filter_like_patterns`. It is evaluated on rows reached through
    // the time-window indexes; no `lower(model)` index exists (0137).
    if let Some([prefix_pattern, contains_pattern]) = query
        .filters
        .model
        .as_deref()
        .and_then(model_filter_like_patterns)
    {
        builder.push(" AND (lower(r.model) LIKE ");
        builder.push_bind(prefix_pattern);
        builder.push(" ESCAPE '\\' OR lower(r.model) LIKE ");
        builder.push_bind(contains_pattern);
        builder.push(" ESCAPE '\\')");
    }
    if let Some(upstream_id) = query.filters.upstream_id {
        builder.push(" AND r.upstream_id = ");
        builder.push_bind(upstream_id);
    }
    if !push_provider_event_filter(&mut builder, &query.filters, "r.") {
        return Ok(None);
    }
    if let Some(thread_id) = query.filters.thread_id.as_deref() {
        builder.push(" AND r.thread_id = ");
        builder.push_bind(thread_id);
    }
    push_harness_filters(&mut builder, &query.filters, "r.");
    if let Some(status_class) = query.filters.status_class {
        let (status_min, status_max) = status_class_range(status_class);
        // Literals, not binds: a generic plan could not otherwise prove that the
        // partial error index covers these statuses.
        builder.push(format_args!(
            " AND r.list_status BETWEEN {status_min} AND {status_max}"
        ));
    }
    if query.filters.errors_only {
        builder.push(" AND (r.list_status >= 400 OR r.error_code IS NOT NULL)");
    }

    match query.source_kind.as_deref() {
        Some("all") => {}
        Some(source_kind) => {
            builder.push(" AND r.source_kind = ");
            builder.push_bind(source_kind);
        }
        // An explicit event_kind filter bypasses only this implicit default
        // renewal exclusion; an explicit source_kind stays conjunctive.
        None if query.filters.event_kinds.is_none() => {
            builder.push(" AND (r.source_kind IS NULL OR r.source_kind <> 'renewal')");
        }
        None => {}
    }

    if let Some(event_kinds) = query.filters.event_kinds.as_ref() {
        if event_kinds.is_empty() {
            builder.push(" AND FALSE");
        } else {
            push_event_kind_filter(&mut builder, event_kinds, "r.");
        }
    }

    builder.push(" GROUP BY bucket_index");
    Ok(Some(builder))
}

/// Plan inspection for index regression tests: `EXPLAIN (FORMAT JSON)` of
/// the exact statement `request_event_histogram` executes, or `None` when the
/// query would not run.
#[doc(hidden)]
pub async fn explain_request_event_histogram(
    storage: &PostgresStorage,
    query: &RequestEventHistogramQuery,
) -> StorageResult<Option<serde_json::Value>> {
    if query.bucket_count == 0
        || query.bucket_ms == 0
        || query.until_unix_secs < query.since_unix_secs
    {
        return Ok(None);
    }
    let Some(mut builder) = request_event_histogram_query("EXPLAIN (FORMAT JSON) ", query)? else {
        return Ok(None);
    };
    builder
        .build_query_scalar::<serde_json::Value>()
        .fetch_one(&storage.pool)
        .await
        .map(Some)
        .map_err(map_sqlx_error)
}

/// Plan inspection for index regression tests: `EXPLAIN (FORMAT JSON)` of
/// the exact statement `list_request_events` executes, or `None` when the
/// query would not run.
#[doc(hidden)]
pub async fn explain_request_event_list(
    storage: &PostgresStorage,
    query: &RequestEventListQuery,
) -> StorageResult<Option<serde_json::Value>> {
    let Some(mut builder) =
        request_event_list_sql::list_request_events_query("EXPLAIN (FORMAT JSON) ", query)?
    else {
        return Ok(None);
    };
    builder
        .build_query_scalar::<serde_json::Value>()
        .fetch_one(&storage.pool)
        .await
        .map(Some)
        .map_err(map_sqlx_error)
}

async fn insert_request_event_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    event: &RequestEvent,
    event_id: &str,
) -> StorageResult<Option<i64>> {
    let ts_ms = event.ts_ms.ok_or_else(|| StorageError::InvalidInput {
        field: "request_event.ts_ms".to_owned(),
        reason: "must be present".to_owned(),
    })?;
    let server_side_tool_usage_json = event
        .server_side_tool_usage
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|error| StorageError::Corrupted {
            message: format!("failed to serialize request event server_side_tool_usage: {error}"),
        })?;
    let media_usage_json = event
        .media_usage
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|error| StorageError::Corrupted {
            message: format!("failed to serialize request event media_usage: {error}"),
        })?;
    let identity = event.harness_identity.as_ref();
    // Assign this transaction's xid BEFORE `INSERT`'s targetlist allocates `seq`
    // via `nextval()` in one round-trip. Evaluating `pg_current_xact_id()` in a
    // materialized CTE guarantees its `CteScan` runs before outer projection.
    sqlx::query_scalar::<_, i64>(
        "WITH _xid AS MATERIALIZED (SELECT pg_current_xact_id() AS tx_id) \
         INSERT INTO request_events_v1 (tx_id, ts, request_id, source_kind, source_ref_id, event_kind, list_ts_ms, principal_id, key_id, principal_kind, upstream_id, upstream_name, model, list_status, input_tokens, output_tokens, cache_creation_input_tokens, cache_creation_input_tokens_5m, cache_creation_input_tokens_1h, cache_read_input_tokens, thread_id, observed_session_id, request_kind, claude_agent_id, claude_parent_agent_id, parent_session_id, client_app, session_id_source, thinking_budget_tokens, reasoning_effort, token_estimate_source, list_cost_usd_micros, list_cost_input_micros, list_cost_output_micros, list_cost_cache_creation_5m_micros, list_cost_cache_creation_1h_micros, list_cost_cache_read_micros, auth_ms, route_ms, limit_reserve_ms, json_parse_ms, cache_structure_ms, cache_token_key_ms, cache_count_lookup_ms, cache_tokenizer_queue_ms, cache_serialize_ms, cache_tokenize_ms, prepare_signer_ms, bulkhead_wait_ms, dns_ms, connect_ms, connection_reused, request_body_read_ms, request_body_first_chunk_ms, request_body_receive_ms, request_body_wait_ms, request_body_process_ms, request_body_chunk_count, request_body_bytes, duration_ms, proxy_setup_ms, shape_ms, sign_ms, upstream_ttfb_ms, upstream_body_ms, response_body_wait_ms, response_body_process_ms, response_body_downstream_poll_gap_ms, retry_overhead_ms, finalize_ms, body_chunk_count, body_bytes, stream_message_start_ms, stream_content_block_start_ms, stream_first_content_delta_ms, stream_last_content_delta_ms, stream_message_stop_ms, stream_last_chunk_ms, stream_total_ms, sse_event_count, content_delta_count, ping_count, inter_token_avg_ms, error_code, event_id, thinking_tokens, service_tier, upstream_error_type, upstream_error_message, upstream_http_version, upstream_request_id, upstream_content_encoding, upstream_content_length, upstream_body_bytes, upstream_body_end, upstream_body_error_cause, upstream_body_error_io_kind, upstream_body_error_h2_reason, upstream_stream_warning_type, upstream_stream_warning_message, list_event_key, tool_use_prompt_tokens, stream_first_output_ms, stream_inter_output_avg_ms, provider_session_id, provider_connection_id, created_at, cache_write_input_tokens, cache_write_input_tokens_30m, cache_write_input_tokens_12h, list_cost_cache_write_micros, list_cost_cache_write_30m_micros, list_cost_cache_write_12h_micros, thinking_level, upstream_error_code, funding, protocol, cost_source, server_side_tool_usage_json, \
             harness_detection, harness, harness_version, harness_source, harness_session_id, \
             harness_thread_id, harness_parent_thread_id, harness_api_session_id, \
             harness_session_role, harness_kind, harness_kind_source, media_usage_json, \
             ingress_provider, \
             audio_activity, input_audio_tokens, cache_read_audio_tokens, \
             tool_use_prompt_audio_tokens, output_audio_tokens, first_meaningful_output_ms) \
         SELECT _xid.tx_id, $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28, $29, $30, $31, $32, $33, $34, $35, $36, $37, $38, $39, $40, $41, $42, $43, $44, $45, $46, $47, $48, $49, $50, $51, $52, $53, $54, $55, $56, $57, $58, $59, $60, $61, $62, $63, $64, $65, $66, $67, $68, $69, $70, $71, $72, $73, $74, $75, $76, $77, $78, $79, $80, $81, $82, $83, $84, $85, $86, $87, $88, $89, $90, $91, $92, $93, $94, $95, $96, $97, $98, $99, $100, $101, $102, $103, $104, $105, NOW(), $106, $107, $108, $109, $110, $111, $112, $113, $114, $115, $116, $117, \
             $118, $119, $120, $121, $122, $123, $124, $125, $126, $127, $128, $129, $130, $131, $132, $133, $134, $135, $136 \
         FROM _xid \
         ON CONFLICT(event_id) WHERE event_id IS NOT NULL DO NOTHING RETURNING seq",
    )
    .bind(unix_secs_to_datetime(event.ts, "request event ts")?)
    .bind(event.request_id.as_str())
    .bind(event.source_kind.as_deref())
    .bind(event.source_ref_id.as_deref())
    .bind(event.event_kind.map(|kind| kind.as_str()))
    .bind(u64_to_i64(ts_ms, "request event ts_ms")?)
    .bind(event.principal_id.as_deref())
    .bind(event.key_id.as_deref())
    .bind(event.principal_kind.as_deref())
    .bind(event.upstream_id)
    .bind(event.upstream_name.as_deref())
    .bind(event.model.as_deref())
    .bind(i32::from(event.status))
    .bind(event.input_tokens.map(|value| u64_to_i64(value, "request event input_tokens")).transpose()?)
    .bind(event.output_tokens.map(|value| u64_to_i64(value, "request event output_tokens")).transpose()?)
    .bind(event.cache_creation_input_tokens.map(|value| u64_to_i64(value, "request event cache_creation_input_tokens")).transpose()?)
    .bind(event.cache_creation_input_tokens_5m.map(|value| u64_to_i64(value, "request event cache_creation_input_tokens_5m")).transpose()?)
    .bind(event.cache_creation_input_tokens_1h.map(|value| u64_to_i64(value, "request event cache_creation_input_tokens_1h")).transpose()?)
    .bind(event.cache_read_input_tokens.map(|value| u64_to_i64(value, "request event cache_read_input_tokens")).transpose()?)
    .bind(event.thread_id.as_deref())
    .bind(event.observed_session_id.as_deref())
    .bind(event.request_kind.as_deref())
    .bind(event.claude_agent_id.as_deref())
    .bind(event.claude_parent_agent_id.as_deref())
    .bind(event.parent_session_id.as_deref())
    .bind(event.client_app.as_deref())
    .bind(event.session_id_source.as_deref())
    .bind(event.thinking_budget_tokens.map(|value| u64_to_i64(value, "request event thinking_budget_tokens")).transpose()?)
    .bind(event.reasoning_effort.as_deref())
    .bind(event.token_estimate_source.as_deref())
    .bind(event.cost_usd_micros)
    .bind(event.cost_input_micros)
    .bind(event.cost_output_micros)
    .bind(event.cost_cache_creation_5m_micros)
    .bind(event.cost_cache_creation_1h_micros)
    .bind(event.cost_cache_read_micros)
    .bind(event.auth_ms.map(|value| u64_to_i64(value, "request event auth_ms")).transpose()?)
    .bind(event.route_ms.map(|value| u64_to_i64(value, "request event route_ms")).transpose()?)
    .bind(event.limit_reserve_ms.map(|value| u64_to_i64(value, "request event limit_reserve_ms")).transpose()?)
    .bind(event.json_parse_ms)
    .bind(event.cache_structure_ms)
    .bind(event.cache_token_key_ms)
    .bind(event.cache_count_lookup_ms)
    .bind(event.cache_tokenizer_queue_ms)
    .bind(event.cache_serialize_ms)
    .bind(event.cache_tokenize_ms)
    .bind(event.prepare_signer_ms)
    .bind(event.bulkhead_wait_ms.map(|value| u64_to_i64(value, "request event bulkhead_wait_ms")).transpose()?)
    .bind(event.dns_ms.map(|value| u64_to_i64(value, "request event dns_ms")).transpose()?)
    .bind(event.connect_ms.map(|value| u64_to_i64(value, "request event connect_ms")).transpose()?)
    .bind(event.connection_reused)
    .bind(event.request_body_read_ms.map(|value| u64_to_i64(value, "request event request_body_read_ms")).transpose()?)
    .bind(event.request_body_first_chunk_ms)
    .bind(event.request_body_receive_ms)
    .bind(event.request_body_wait_ms)
    .bind(event.request_body_process_ms)
    .bind(event.request_body_chunk_count.map(|value| u64_to_i64(value, "request event request_body_chunk_count")).transpose()?)
    .bind(event.request_body_bytes.map(|value| u64_to_i64(value, "request event request_body_bytes")).transpose()?)
    .bind(u64_to_i64(event.duration_ms, "request event duration_ms")?)
    .bind(event.proxy_setup_ms.map(|value| u64_to_i64(value, "request event proxy_setup_ms")).transpose()?)
    .bind(event.shape_ms.map(|value| u64_to_i64(value, "request event shape_ms")).transpose()?)
    .bind(event.sign_ms.map(|value| u64_to_i64(value, "request event sign_ms")).transpose()?)
    .bind(event.upstream_ttfb_ms.map(|value| u64_to_i64(value, "request event upstream_ttfb_ms")).transpose()?)
    .bind(event.upstream_body_ms.map(|value| u64_to_i64(value, "request event upstream_body_ms")).transpose()?)
    .bind(event.response_body_wait_ms)
    .bind(event.response_body_process_ms)
    .bind(event.response_body_downstream_poll_gap_ms)
    .bind(event.retry_overhead_ms)
    .bind(event.finalize_ms.map(|value| u64_to_i64(value, "request event finalize_ms")).transpose()?)
    .bind(event.body_chunk_count.map(|value| u64_to_i64(value, "request event body_chunk_count")).transpose()?)
    .bind(event.body_bytes.map(|value| u64_to_i64(value, "request event body_bytes")).transpose()?)
    .bind(event.stream_message_start_ms.map(|value| u64_to_i64(value, "request event stream_message_start_ms")).transpose()?)
    .bind(event.stream_content_block_start_ms.map(|value| u64_to_i64(value, "request event stream_content_block_start_ms")).transpose()?)
    .bind(event.stream_first_content_delta_ms.map(|value| u64_to_i64(value, "request event stream_first_content_delta_ms")).transpose()?)
    .bind(event.stream_last_content_delta_ms.map(|value| u64_to_i64(value, "request event stream_last_content_delta_ms")).transpose()?)
    .bind(event.stream_message_stop_ms.map(|value| u64_to_i64(value, "request event stream_message_stop_ms")).transpose()?)
    .bind(event.stream_last_chunk_ms.map(|value| u64_to_i64(value, "request event stream_last_chunk_ms")).transpose()?)
    .bind(event.stream_total_ms.map(|value| u64_to_i64(value, "request event stream_total_ms")).transpose()?)
    .bind(event.sse_event_count.map(|value| u64_to_i64(value, "request event sse_event_count")).transpose()?)
    .bind(event.content_delta_count.map(|value| u64_to_i64(value, "request event content_delta_count")).transpose()?)
    .bind(event.ping_count.map(|value| u64_to_i64(value, "request event ping_count")).transpose()?)
    .bind(event.inter_token_avg_ms.map(|value| u64_to_i64(value, "request event inter_token_avg_ms")).transpose()?)
    .bind(event.error_code.as_deref())
    .bind(event_id)
    .bind(event.thinking_tokens.map(|value| u64_to_i64(value, "request event thinking_tokens")).transpose()?)
    .bind(event.service_tier.as_deref())
    .bind(event.upstream_error_type.as_deref())
    .bind(event.upstream_error_message.as_deref())
    .bind(event.upstream_http_version.as_deref())
    .bind(event.upstream_request_id.as_deref())
    .bind(event.upstream_content_encoding.as_deref())
    .bind(event.upstream_content_length.map(|value| u64_to_i64(value, "request event upstream_content_length")).transpose()?)
    .bind(event.upstream_body_bytes.map(|value| u64_to_i64(value, "request event upstream_body_bytes")).transpose()?)
    .bind(event.upstream_body_end.as_deref())
    .bind(event.upstream_body_error_cause.as_deref())
    .bind(event.upstream_body_error_io_kind.as_deref())
    .bind(event.upstream_body_error_h2_reason.as_deref())
    .bind(event.upstream_stream_warning_type.as_deref())
    .bind(event.upstream_stream_warning_message.as_deref())
    .bind(event_id)
    .bind(event.tool_use_prompt_tokens.map(|value| u64_to_i64(value, "request event tool_use_prompt_tokens")).transpose()?)
    .bind(event.stream_first_output_ms.map(|value| u64_to_i64(value, "request event stream_first_output_ms")).transpose()?)
    .bind(event.stream_inter_output_avg_ms.map(|value| u64_to_i64(value, "request event stream_inter_output_avg_ms")).transpose()?)
    .bind(event.provider_session_id.as_deref())
    .bind(event.provider_connection_id.as_deref())
    .bind(event.cache_write_input_tokens.map(|value| u64_to_i64(value, "request event cache_write_input_tokens")).transpose()?)
    .bind(event.cache_write_input_tokens_30m.map(|value| u64_to_i64(value, "request event cache_write_input_tokens_30m")).transpose()?)
    .bind(event.cache_write_input_tokens_12h.map(|value| u64_to_i64(value, "request event cache_write_input_tokens_12h")).transpose()?)
    .bind(event.cost_cache_write_micros)
    .bind(event.cost_cache_write_30m_micros)
    .bind(event.cost_cache_write_12h_micros)
    .bind(event.thinking_level.as_deref())
    .bind(event.upstream_error_code.as_deref())
    .bind(event.funding.map(|value| value.as_str()))
    .bind(event.protocol.map(|value| value.as_str()))
    .bind(event.cost_source.as_deref())
    .bind(server_side_tool_usage_json)
    .bind(identity.map(|value| value.detection.as_str()))
    .bind(identity.and_then(|value| value.harness.as_deref()))
    .bind(identity.and_then(|value| value.version.as_deref()))
    .bind(identity.and_then(|value| value.source.as_deref()))
    .bind(identity.and_then(|value| value.session_id.as_deref()))
    .bind(identity.and_then(|value| value.thread_id.as_deref()))
    .bind(identity.and_then(|value| value.parent_thread_id.as_deref()))
    .bind(identity.and_then(|value| value.api_session_id.as_deref()))
    .bind(identity.and_then(|value| value.session_role.as_deref()))
    .bind(identity.and_then(|value| value.kind.as_deref()))
    .bind(identity.and_then(|value| value.kind_source.as_deref()))
    .bind(media_usage_json)
    .bind(event.ingress_provider.map(|provider| provider.as_str()))
    .bind(event.audio_activity.map(|value| value.as_str()))
    .bind(event.input_audio_tokens.map(|value| u64_to_i64(value, "request event input_audio_tokens")).transpose()?)
    .bind(event.cache_read_audio_tokens.map(|value| u64_to_i64(value, "request event cache_read_audio_tokens")).transpose()?)
    .bind(event.tool_use_prompt_audio_tokens.map(|value| u64_to_i64(value, "request event tool_use_prompt_audio_tokens")).transpose()?)
    .bind(event.output_audio_tokens.map(|value| u64_to_i64(value, "request event output_audio_tokens")).transpose()?)
    .bind(event.first_meaningful_output_ms.map(|value| u64_to_i64(value, "request event first_meaningful_output_ms")).transpose()?)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_sqlx_error)
}

async fn select_existing_event_id_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    event_id: &str,
) -> StorageResult<i64> {
    sqlx::query_scalar::<_, i64>("SELECT seq FROM request_events_v1 WHERE event_id = $1")
        .bind(event_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(map_sqlx_error)
}

async fn insert_keepalive_turn_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    row: &CacheKeepaliveTurnRow,
) -> StorageResult<()> {
    sqlx::query(
        "INSERT INTO cache_keepalive_turns \
         (source_ref_id, session_key_hash, principal_id, accounting_key_id, upstream_id, cycle_id, model, input_tokens, output_tokens, cache_creation_input_tokens, cache_creation_input_tokens_5m, cache_creation_input_tokens_1h, cache_read_input_tokens, cost_micros, cost_known, hit_miss, ts, display_reason) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, COALESCE((SELECT s.display_reason FROM cache_keepalive_sessions s WHERE s.principal_id = $3 AND s.session_key_hash = $2), '')) \
         ON CONFLICT(source_ref_id) DO NOTHING",
    )
    .bind(&row.source_ref_id)
    .bind(&row.session_key_hash)
    .bind(&row.principal_id)
    .bind(row.accounting_key_id.as_deref())
    .bind(row.upstream_id)
    .bind(row.cycle_id)
    .bind(&row.model)
    .bind(u64_to_i64(row.input_tokens, "cache keepalive input_tokens")?)
    .bind(u64_to_i64(row.output_tokens, "cache keepalive output_tokens")?)
    .bind(u64_to_i64(row.cache_creation_input_tokens, "cache keepalive cache_creation_input_tokens")?)
    .bind(u64_to_i64(row.cache_creation_input_tokens_5m, "cache keepalive cache_creation_input_tokens_5m")?)
    .bind(u64_to_i64(row.cache_creation_input_tokens_1h, "cache keepalive cache_creation_input_tokens_1h")?)
    .bind(u64_to_i64(row.cache_read_input_tokens, "cache keepalive cache_read_input_tokens")?)
    .bind(row.cost_micros.unwrap_or(0))
    .bind(row.cost_micros.is_some())
    .bind(&row.hit_miss)
    .bind(u64_to_i64(row.ts, "cache keepalive ts")?)
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    Ok(())
}

async fn insert_keepalive_decision_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    row: &CacheKeepaliveDecisionRow,
) -> StorageResult<()> {
    let config_snapshot = row
        .config_snapshot
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    sqlx::query(
        "INSERT INTO cache_keepalive_decisions \
         (source_ref_id, principal_id, session_key_hash, upstream_id, decision, reason, error, generation, ttl, config_snapshot, last_message_at_ms, ts) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
         ON CONFLICT(source_ref_id) DO NOTHING",
    )
    .bind(&row.source_ref_id)
    .bind(&row.principal_id)
    .bind(row.session_key_hash.as_deref())
    .bind(row.upstream_id)
    .bind(&row.decision)
    .bind(&row.reason)
    .bind(row.error.as_deref())
    .bind(u64_to_i64(row.generation, "cache keepalive generation")?)
    .bind(cache_keepalive_ttl_to_db(row.ttl))
    .bind(config_snapshot)
    .bind(u64_to_i64(
        row.last_message_at_ms,
        "cache keepalive decision last_message_at_ms",
    )?)
    .bind(u64_to_i64(row.ts, "cache keepalive decision ts")?)
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    Ok(())
}

async fn insert_filtered_keepalive_evidence_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    evidence: &[CacheKeepaliveEvidenceRow],
) -> StorageResult<()> {
    for row in evidence
        .iter()
        .filter(|row| row.evidence_kind != "follow_up")
    {
        insert_keepalive_evidence_in_tx(tx, row).await?;
    }
    let mut candidates = evidence
        .iter()
        .filter(|row| {
            row.evidence_kind == "follow_up"
                && row.cache_read_input_tokens.is_some_and(|tokens| tokens > 0)
                && (row.prefix_hash.is_some() || row.session_key_hash.is_some())
        })
        .collect::<Vec<_>>();
    candidates.sort_unstable_by(|a, b| {
        a.request_start_ms
            .cmp(&b.request_start_ms)
            .then_with(|| a.evidence_id.cmp(&b.evidence_id))
    });
    if candidates.is_empty() {
        return Ok(());
    }
    let principals = candidates
        .iter()
        .map(|row| row.principal_id.clone())
        .collect::<std::collections::BTreeSet<_>>();
    let upstreams = candidates
        .iter()
        .map(|row| row.upstream_id)
        .collect::<std::collections::BTreeSet<_>>();
    let min_request_start_ms = candidates
        .iter()
        .map(|row| row.request_start_ms)
        .min()
        .unwrap_or(0);
    let min_renewal_start_ms = min_request_start_ms.saturating_sub(43_200_000);
    let max_request_start_ms = candidates
        .iter()
        .map(|row| row.request_start_ms)
        .max()
        .unwrap_or(0);
    let candidate_pairs = candidates
        .iter()
        .map(|row| (row.principal_id.clone(), row.upstream_id))
        .collect::<std::collections::BTreeSet<_>>();
    for (principal_id, upstream_id) in &candidate_pairs {
        let lock_key = format!("{principal_id}:{upstream_id}");
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(lock_key)
            .execute(&mut **tx)
            .await
            .map_err(map_sqlx_error)?;
    }
    let principal_values = principals.iter().cloned().collect::<Vec<_>>();
    let upstream_values = upstreams.iter().copied().collect::<Vec<_>>();
    let running_pairs = sqlx::query(
        "SELECT DISTINCT principal_id, upstream_id
         FROM cache_keepalive_sessions
         WHERE status = 'active' AND enqueue_state = 'running'
           AND principal_id = ANY($1) AND upstream_id = ANY($2)",
    )
    .bind(principal_values.clone())
    .bind(upstream_values.clone())
    .fetch_all(&mut **tx)
    .await
    .map_err(map_sqlx_error)?
    .into_iter()
    .map(|row| {
        Ok((
            row.try_get::<String, _>("principal_id")
                .map_err(map_sqlx_error)?,
            row.try_get::<uuid::Uuid, _>("upstream_id")
                .map_err(map_sqlx_error)?,
        ))
    })
    .collect::<StorageResult<std::collections::HashSet<_>>>()?;
    let recent_renewals = sqlx::query(
        "SELECT DISTINCT cycle_id
         FROM cache_keepalive_evidence
         WHERE evidence_kind = 'renewal'
           AND cycle_id IS NOT NULL
           AND prefix_policy_version IS NOT NULL
           AND prefix_schema_version IS NOT NULL
           AND principal_id = ANY($1)
           AND upstream_id = ANY($2)
           AND request_start_ms >= $3
           AND request_start_ms <= $4",
    )
    .bind(principal_values.clone())
    .bind(upstream_values.clone())
    .bind(u64_to_i64(
        min_renewal_start_ms,
        "cache keepalive evidence request_start_ms",
    )?)
    .bind(u64_to_i64(
        max_request_start_ms,
        "cache keepalive evidence request_start_ms",
    )?)
    .fetch_all(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    let cycle_ids = recent_renewals
        .into_iter()
        .map(|row| {
            row.try_get::<uuid::Uuid, _>("cycle_id")
                .map_err(map_sqlx_error)
        })
        .collect::<StorageResult<Vec<_>>>()?;
    if running_pairs.is_empty() && cycle_ids.is_empty() {
        metrics::counter!(
            "cc_lb_cache_keepalive_follow_up_rejected_total",
            "reason" => "no_matching_renewal_prefix"
        )
        .increment(
            candidates
                .iter()
                .filter(|row| row.prefix_hash.is_some())
                .count() as u64,
        );
        return Ok(());
    }
    let mut existing = Vec::new();
    if !cycle_ids.is_empty() {
        let renewal_rows = sqlx::query(
            "SELECT evidence_id, cycle_id, evidence_kind, request_start_ms, prefix_hash,
                    prefix_policy_version, prefix_schema_version, principal_id, upstream_id,
                    model, ttl, cache_read_input_tokens, session_key_hash, cycle_anchor_ms
             FROM cache_keepalive_evidence
             WHERE evidence_kind = 'renewal'
               AND cycle_id = ANY($1)
               AND request_start_ms <= $2",
        )
        .bind(cycle_ids)
        .bind(u64_to_i64(
            max_request_start_ms,
            "cache keepalive evidence request_start_ms",
        )?)
        .fetch_all(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
        let min_cycle_renewal_start_ms = renewal_rows
            .iter()
            .filter_map(|row| row.try_get::<i64, _>("request_start_ms").ok())
            .min()
            .unwrap_or(0);
        existing.extend(renewal_rows);
        let follow_up_rows = sqlx::query(
            "SELECT evidence_id, cycle_id, evidence_kind, request_start_ms, prefix_hash,
                    prefix_policy_version, prefix_schema_version, principal_id, upstream_id,
                    model, ttl, cache_read_input_tokens, session_key_hash, cycle_anchor_ms
             FROM cache_keepalive_evidence
             WHERE evidence_kind = 'follow_up'
               AND principal_id = ANY($1)
               AND upstream_id = ANY($2)
               AND request_start_ms >= $3
               AND request_start_ms <= $4",
        )
        .bind(principal_values)
        .bind(upstream_values)
        .bind(min_cycle_renewal_start_ms)
        .bind(u64_to_i64(
            max_request_start_ms,
            "cache keepalive evidence request_start_ms",
        )?)
        .fetch_all(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
        existing.extend(follow_up_rows);
    }

    let mut accepted_cycles = std::collections::HashSet::new();
    for candidate in candidates {
        let candidate_start = u64_to_i64(
            candidate.request_start_ms,
            "cache keepalive evidence request_start_ms",
        )?;
        let running =
            running_pairs.contains(&(candidate.principal_id.clone(), candidate.upstream_id));
        let mut qualifying_cycles = std::collections::HashSet::new();
        let mut matching_identity = false;
        if !running {
            for renewal in &existing {
                if renewal
                    .try_get::<String, _>("evidence_kind")
                    .map_err(map_sqlx_error)?
                    != "renewal"
                {
                    continue;
                }
                let Some(cycle_id) = renewal
                    .try_get::<Option<uuid::Uuid>, _>("cycle_id")
                    .map_err(map_sqlx_error)?
                else {
                    continue;
                };
                if renewal
                    .try_get::<Option<String>, _>("prefix_policy_version")
                    .map_err(map_sqlx_error)?
                    .is_none()
                    || renewal
                        .try_get::<Option<String>, _>("prefix_schema_version")
                        .map_err(map_sqlx_error)?
                        .is_none()
                    || renewal
                        .try_get::<String, _>("principal_id")
                        .map_err(map_sqlx_error)?
                        != candidate.principal_id
                    || renewal
                        .try_get::<uuid::Uuid, _>("upstream_id")
                        .map_err(map_sqlx_error)?
                        != candidate.upstream_id
                    || renewal
                        .try_get::<String, _>("model")
                        .map_err(map_sqlx_error)?
                        != candidate.model
                {
                    continue;
                }
                let renewal_prefix = renewal
                    .try_get::<Option<String>, _>("prefix_hash")
                    .map_err(map_sqlx_error)?;
                let renewal_session = renewal
                    .try_get::<Option<String>, _>("session_key_hash")
                    .map_err(map_sqlx_error)?;
                let renewal_cache_read = renewal
                    .try_get::<Option<i64>, _>("cache_read_input_tokens")
                    .map_err(map_sqlx_error)?
                    .unwrap_or(0);
                let prefix_matches = renewal_prefix.is_some()
                    && renewal_prefix.as_deref() == candidate.prefix_hash.as_deref();
                let session_matches = renewal_session.is_some()
                    && renewal_session.as_deref() == candidate.session_key_hash.as_deref()
                    && renewal_cache_read > 0
                    && candidate.cache_read_input_tokens.unwrap_or(0) >= renewal_cache_read as u64;
                if !prefix_matches && !session_matches {
                    continue;
                }
                matching_identity = true;
                let renewal_start = renewal
                    .try_get::<i64, _>("request_start_ms")
                    .map_err(map_sqlx_error)?;
                let ttl_ms = keepalive_evidence_ttl_millis(
                    &renewal
                        .try_get::<String, _>("ttl")
                        .map_err(map_sqlx_error)?,
                );
                if candidate_start <= renewal_start
                    || candidate_start > renewal_start.saturating_add(ttl_ms)
                {
                    continue;
                }
                qualifying_cycles.insert(cycle_id);
            }
        }

        let mut accepted = running;
        if !running {
            for cycle_id in qualifying_cycles.iter().copied() {
                if accepted_cycles.contains(&cycle_id) {
                    continue;
                }
                // A persisted follow-up blocks this candidate if it qualifies
                // against any renewal in the same cycle, not only the renewal
                // that first matched the candidate.
                let earlier_follow_up = existing.iter().any(|follow_up| {
                    let Ok(kind) = follow_up.try_get::<String, _>("evidence_kind") else {
                        return false;
                    };
                    if kind != "follow_up"
                        || !follow_up
                            .try_get::<Option<i64>, _>("cache_read_input_tokens")
                            .ok()
                            .flatten()
                            .is_some_and(|tokens| tokens > 0)
                        || (follow_up
                            .try_get::<Option<String>, _>("prefix_hash")
                            .ok()
                            .flatten()
                            .is_none()
                            && follow_up
                                .try_get::<Option<String>, _>("session_key_hash")
                                .ok()
                                .flatten()
                                .is_none())
                    {
                        return false;
                    }
                    let Ok(follow_up_start) = follow_up.try_get::<i64, _>("request_start_ms")
                    else {
                        return false;
                    };
                    let Ok(follow_up_id) = follow_up.try_get::<String, _>("evidence_id") else {
                        return false;
                    };
                    if !(follow_up_start < candidate_start
                        || (follow_up_start == candidate_start
                            && follow_up_id.as_str() < candidate.evidence_id.as_str()))
                    {
                        return false;
                    }
                    existing.iter().any(|renewal| {
                        let Ok(kind) = renewal.try_get::<String, _>("evidence_kind") else {
                            return false;
                        };
                        if kind != "renewal"
                            || renewal
                                .try_get::<Option<uuid::Uuid>, _>("cycle_id")
                                .ok()
                                .flatten()
                                != Some(cycle_id)
                            || renewal
                                .try_get::<Option<String>, _>("prefix_policy_version")
                                .ok()
                                .flatten()
                                .is_none()
                            || renewal
                                .try_get::<Option<String>, _>("prefix_schema_version")
                                .ok()
                                .flatten()
                                .is_none()
                        {
                            return false;
                        }
                        let Ok(renewal_start) = renewal.try_get::<i64, _>("request_start_ms")
                        else {
                            return false;
                        };
                        let Ok(ttl) = renewal.try_get::<String, _>("ttl") else {
                            return false;
                        };
                        let ttl_ms = keepalive_evidence_ttl_millis(&ttl);
                        let renewal_prefix = renewal
                            .try_get::<Option<String>, _>("prefix_hash")
                            .ok()
                            .flatten();
                        let follow_up_prefix = follow_up
                            .try_get::<Option<String>, _>("prefix_hash")
                            .ok()
                            .flatten();
                        let renewal_session = renewal
                            .try_get::<Option<String>, _>("session_key_hash")
                            .ok()
                            .flatten();
                        let follow_up_session = follow_up
                            .try_get::<Option<String>, _>("session_key_hash")
                            .ok()
                            .flatten();
                        let renewal_cache_read = renewal
                            .try_get::<Option<i64>, _>("cache_read_input_tokens")
                            .ok()
                            .flatten()
                            .unwrap_or(0);
                        let follow_up_cache_read = follow_up
                            .try_get::<Option<i64>, _>("cache_read_input_tokens")
                            .ok()
                            .flatten()
                            .unwrap_or(0);
                        let prefix_matches =
                            renewal_prefix.is_some() && renewal_prefix == follow_up_prefix;
                        let session_matches = renewal_session.is_some()
                            && renewal_session == follow_up_session
                            && renewal_cache_read > 0
                            && follow_up_cache_read >= renewal_cache_read;
                        follow_up_start > renewal_start
                            && follow_up_start <= renewal_start.saturating_add(ttl_ms)
                            && follow_up.try_get::<String, _>("principal_id").ok()
                                == renewal.try_get::<String, _>("principal_id").ok()
                            && follow_up.try_get::<uuid::Uuid, _>("upstream_id").ok()
                                == renewal.try_get::<uuid::Uuid, _>("upstream_id").ok()
                            && follow_up.try_get::<String, _>("model").ok()
                                == renewal.try_get::<String, _>("model").ok()
                            && (prefix_matches || session_matches)
                    })
                });
                if !earlier_follow_up {
                    accepted = true;
                    break;
                }
            }
        }
        if accepted {
            insert_keepalive_evidence_in_tx(tx, candidate).await?;
            if !running {
                accepted_cycles.extend(qualifying_cycles);
            }
        } else if candidate.prefix_hash.is_some() {
            let reason = if !qualifying_cycles.is_empty() {
                "not_first_in_cycle"
            } else if matching_identity {
                "outside_ttl"
            } else {
                "no_matching_renewal_prefix"
            };
            metrics::counter!(
                "cc_lb_cache_keepalive_follow_up_rejected_total",
                "reason" => reason
            )
            .increment(1);
        }
    }
    Ok(())
}

async fn insert_keepalive_evidence_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    row: &CacheKeepaliveEvidenceRow,
) -> StorageResult<()> {
    sqlx::query(
        "INSERT INTO cache_keepalive_evidence \
         (evidence_id, cycle_id, evidence_kind, request_start_ms, prefix_fingerprint, prefix_hash, prefix_policy_version, prefix_schema_version,
          principal_id, upstream_id, model, ttl, hit_miss, cache_read_input_tokens, gross_prompt_tokens, cost_micros, request_ref, event_ref, created_at_ms, session_key_hash, cycle_anchor_ms)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21)
         ON CONFLICT(evidence_id) DO NOTHING",
    )
    .bind(&row.evidence_id)
    .bind(row.cycle_id)
    .bind(&row.evidence_kind)
    .bind(u64_to_i64(
        row.request_start_ms,
        "cache keepalive evidence request_start_ms",
    )?)
    .bind(row.prefix_fingerprint.as_deref())
    .bind(row.prefix_hash.as_deref())
    .bind(row.prefix_policy_version.as_deref())
    .bind(row.prefix_schema_version.as_deref())
    .bind(&row.principal_id)
    .bind(row.upstream_id)
    .bind(&row.model)
    .bind(cache_keepalive_ttl_to_db(row.ttl))
    .bind(row.hit_miss.as_deref())
    .bind(
        row.cache_read_input_tokens
            .map(|value| u64_to_i64(value, "cache keepalive evidence cache_read_input_tokens"))
            .transpose()?,
    )
    .bind(
        row.gross_prompt_tokens
            .map(|value| u64_to_i64(value, "cache keepalive evidence gross_prompt_tokens"))
            .transpose()?,
    )
    .bind(row.cost_micros)
    .bind(row.request_ref.as_deref())
    .bind(row.event_ref.as_deref())
    .bind(u64_to_i64(
        row.request_start_ms,
        "cache keepalive evidence created_at_ms",
    )?)
    .bind(row.session_key_hash.as_deref())
    .bind(
        row.cycle_anchor_ms
            .map(|value| u64_to_i64(value, "cache keepalive evidence cycle_anchor_ms"))
            .transpose()?,
    )
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    Ok(())
}

fn keepalive_evidence_ttl_millis(ttl: &str) -> i64 {
    match ttl {
        "5m" => 300_000,
        "1h" => 3_600_000,
        "30m" => 1_800_000,
        "12h" => 43_200_000,
        _ => 300_000,
    }
}

fn cache_keepalive_ttl_to_db(ttl: cc_lb_storage_api::CacheTtl) -> &'static str {
    match ttl {
        cc_lb_storage_api::CacheTtl::Ttl5m => "5m",
        cc_lb_storage_api::CacheTtl::Ttl1h => "1h",
        cc_lb_storage_api::CacheTtl::Ttl30m => "30m",
        cc_lb_storage_api::CacheTtl::Ttl12h => "12h",
    }
}

fn required_event_id(event: &RequestEvent) -> StorageResult<&str> {
    event
        .event_id
        .as_deref()
        .ok_or_else(|| StorageError::InvalidInput {
            field: "request_event.event_id".to_owned(),
            reason: "must be present".to_owned(),
        })
}

fn unix_millis_to_datetime(value: u64, field: &str) -> StorageResult<DateTime<Utc>> {
    let millis = i64::try_from(value).map_err(|_| cc_lb_storage_api::StorageError::Fatal {
        message: format!("{field} cannot be represented as postgres timestamptz"),
    })?;
    DateTime::<Utc>::from_timestamp_millis(millis).ok_or_else(|| {
        cc_lb_storage_api::StorageError::Fatal {
            message: format!("{field} cannot be represented as postgres timestamptz"),
        }
    })
}
