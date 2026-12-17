use cc_lb_storage_api::{
    PoolQuotaChartPointRecord, PoolQuotaSnapshotSummaryRecord, Provider, StorageError,
    StorageResult, SubscriptionQuotaWindow,
};
use sqlx::Row;

use crate::{adapter::PostgresStorage, error_map::map_sqlx_error};

use super::pool_quota_history::{history_read, provider_key};

// The left anchor carries the last observation into an otherwise idle range.
macro_rules! range_points {
    ($table:literal) => {
        concat!(
            r#"WITH anchors AS (
    SELECT h.*
    FROM UNNEST($1::text[]) AS w("quota_window")
    CROSS JOIN LATERAL (
        SELECT *
        FROM "#,
            $table,
            r#" h
        WHERE h.provider = $4 AND h."quota_window" = w."quota_window"
          AND h.snapshot_at_unix_secs < $2
        ORDER BY h.snapshot_at_unix_secs DESC
        LIMIT 1
    ) h
    WHERE NOT EXISTS (
        SELECT 1 FROM "#,
            $table,
            r#" boundary
        WHERE boundary.provider = $4 AND boundary."quota_window" = h."quota_window"
          AND boundary.snapshot_at_unix_secs = $2
    )
), points AS (
    SELECT snapshot_at_unix_secs, "quota_window", utilization, weighted_utilization_sum, capacity_ratio_sum, eligible_upstreams, contributing_upstreams, stale_upstreams, missing_observation_upstreams, missing_metadata_upstreams, header_contributing_upstreams, api_contributing_upstreams, max_observed_at_unix_millis, computed_at_unix_millis, policy_version
    FROM "#,
            $table,
            r#"
    WHERE provider = $4 AND "quota_window" = ANY($1) AND snapshot_at_unix_secs BETWEEN $2 AND $3
    UNION ALL
    SELECT $2 AS snapshot_at_unix_secs, "quota_window", utilization, weighted_utilization_sum, capacity_ratio_sum, eligible_upstreams, contributing_upstreams, stale_upstreams, missing_observation_upstreams, missing_metadata_upstreams, header_contributing_upstreams, api_contributing_upstreams, max_observed_at_unix_millis, computed_at_unix_millis, policy_version
    FROM anchors
) "#,
        )
    };
}

pub(super) async fn list_latest(
    storage: &PostgresStorage,
    provider: Provider,
    windows: &[SubscriptionQuotaWindow],
) -> StorageResult<Vec<PoolQuotaSnapshotSummaryRecord>> {
    if windows.is_empty() {
        return Ok(Vec::new());
    }
    let windows = windows
        .iter()
        .map(|window| (*window).as_str())
        .collect::<Vec<_>>();
    macro_rules! query {
        ($table:literal) => {
            concat!(
                r#"SELECT h.snapshot_at_unix_secs, h."quota_window", h.utilization, h.weighted_utilization_sum,
                          h.capacity_ratio_sum, h.eligible_upstreams, h.contributing_upstreams,
                          h.stale_upstreams, h.missing_observation_upstreams, h.missing_metadata_upstreams,
                          h.header_contributing_upstreams, h.api_contributing_upstreams,
                          h.max_observed_at_unix_millis, h.computed_at_unix_millis, h.policy_version
                   FROM UNNEST($1::text[]) AS w("quota_window")
                   CROSS JOIN LATERAL (
                       SELECT * FROM "#,
                $table,
                r#"
                       WHERE provider = $2 AND "quota_window" = w."quota_window"
                       ORDER BY snapshot_at_unix_secs DESC LIMIT 1
                   ) h
                   ORDER BY h."quota_window""#,
            )
        };
    }
    let rows = sqlx::query(history_read!(provider, query))
        .bind(&windows)
        .bind(provider_key(provider))
        .fetch_all(storage.pool())
        .await
        .map_err(map_sqlx_error)?;
    rows.into_iter()
        .map(|row| row_to_summary(row, provider))
        .collect()
}

pub(super) async fn list_range(
    storage: &PostgresStorage,
    provider: Provider,
    windows: &[SubscriptionQuotaWindow],
    since_unix_secs: i64,
    until_unix_secs: i64,
) -> StorageResult<Vec<PoolQuotaSnapshotSummaryRecord>> {
    if windows.is_empty() || since_unix_secs > until_unix_secs {
        return Ok(Vec::new());
    }
    let windows = windows
        .iter()
        .map(|window| (*window).as_str())
        .collect::<Vec<_>>();
    macro_rules! query {
        ($table:literal) => {
            concat!(
                range_points!($table),
                "SELECT * FROM points ORDER BY \"quota_window\" DESC, snapshot_at_unix_secs ASC",
            )
        };
    }
    let rows = sqlx::query(history_read!(provider, query))
        .bind(&windows)
        .bind(since_unix_secs)
        .bind(until_unix_secs)
        .bind(provider_key(provider))
        .fetch_all(storage.pool())
        .await
        .map_err(map_sqlx_error)?;
    rows.into_iter()
        .map(|row| row_to_summary(row, provider))
        .collect()
}

pub(super) async fn list_exact_range(
    storage: &PostgresStorage,
    provider: Provider,
    windows: &[SubscriptionQuotaWindow],
    since_unix_secs: i64,
    until_unix_secs: i64,
) -> StorageResult<Vec<PoolQuotaChartPointRecord>> {
    if windows.is_empty() || since_unix_secs > until_unix_secs {
        return Ok(Vec::new());
    }
    let windows = windows
        .iter()
        .map(|window| window.as_str())
        .collect::<Vec<_>>();
    macro_rules! query {
        ($table:literal) => {
            concat!(
                r#"SELECT snapshot_at_unix_secs, quota_window, utilization
                   FROM "#,
                $table,
                r#"
                   WHERE provider = $4 AND quota_window = ANY($1)
                     AND snapshot_at_unix_secs BETWEEN $2 AND $3
                   UNION ALL
                   SELECT anchor.snapshot_at_unix_secs, w.quota_window, anchor.utilization
                   FROM UNNEST($1::text[]) AS w(quota_window)
                   CROSS JOIN LATERAL (
                       SELECT snapshot_at_unix_secs, utilization
                       FROM "#,
                $table,
                r#"
                       WHERE provider = $4 AND quota_window = w.quota_window
                         AND snapshot_at_unix_secs <= $2
                       ORDER BY snapshot_at_unix_secs DESC
                       LIMIT 1
                   ) anchor
                   WHERE anchor.snapshot_at_unix_secs < $2
                   ORDER BY snapshot_at_unix_secs ASC"#,
            )
        };
    }
    sqlx::query(history_read!(provider, query))
        .bind(&windows)
        .bind(since_unix_secs)
        .bind(until_unix_secs)
        .bind(provider_key(provider))
        .fetch_all(storage.pool())
        .await
        .map_err(map_sqlx_error)?
        .into_iter()
        .map(|row| row_to_chart_point(row, provider))
        .collect()
}

pub(super) async fn list_chart_range(
    storage: &PostgresStorage,
    provider: Provider,
    windows: &[SubscriptionQuotaWindow],
    since_unix_secs: i64,
    until_unix_secs: i64,
    bucket_secs: Option<i64>,
) -> StorageResult<Vec<PoolQuotaChartPointRecord>> {
    if windows.is_empty() || since_unix_secs > until_unix_secs {
        return Ok(Vec::new());
    }
    if bucket_secs.is_some_and(|value| value <= 0) {
        return Err(StorageError::Fatal {
            message: "pool quota chart bucket_secs must be positive".to_owned(),
        });
    }
    let windows = windows
        .iter()
        .map(|window| (*window).as_str())
        .collect::<Vec<_>>();
    macro_rules! query {
        ($table:literal, bucketed) => {
            concat!(range_points!($table),
                r#"
                SELECT snapshot_at_unix_secs - MOD(MOD(snapshot_at_unix_secs, $5) + $5, $5) AS snapshot_at_unix_secs,
                       "quota_window", CASE WHEN $4 <> 'anthropic' AND COUNT(*) <> COUNT(utilization)
                           THEN NULL ELSE MAX(utilization) END AS utilization
                FROM points
                GROUP BY "quota_window", 1
                ORDER BY "quota_window" DESC, snapshot_at_unix_secs ASC"#,
            )
        };
        ($table:literal, raw) => {
            concat!(
                range_points!($table),
                r#"SELECT snapshot_at_unix_secs, "quota_window", utilization
                   FROM points ORDER BY "quota_window" DESC, snapshot_at_unix_secs ASC"#,
            )
        };
    }
    let rows = match bucket_secs {
        Some(bucket_secs) => sqlx::query(history_read!(provider, query, bucketed))
            .bind(&windows)
            .bind(since_unix_secs)
            .bind(until_unix_secs)
            .bind(provider_key(provider))
            .bind(bucket_secs)
            .fetch_all(storage.pool())
            .await
            .map_err(map_sqlx_error)?,
        None => sqlx::query(history_read!(provider, query, raw))
            .bind(&windows)
            .bind(since_unix_secs)
            .bind(until_unix_secs)
            .bind(provider_key(provider))
            .fetch_all(storage.pool())
            .await
            .map_err(map_sqlx_error)?,
    };
    rows.into_iter()
        .map(|row| row_to_chart_point(row, provider))
        .collect()
}

fn row_to_chart_point(
    row: sqlx::postgres::PgRow,
    provider: Provider,
) -> StorageResult<PoolQuotaChartPointRecord> {
    let window_text = row
        .try_get::<String, _>("quota_window")
        .map_err(map_sqlx_error)?;
    let window =
        SubscriptionQuotaWindow::from_str(&window_text).ok_or_else(|| StorageError::Corrupted {
            message: format!("unknown quota_window in pool quota history: {window_text}"),
        })?;
    Ok(PoolQuotaChartPointRecord {
        provider,
        snapshot_at_unix_secs: row
            .try_get("snapshot_at_unix_secs")
            .map_err(map_sqlx_error)?,
        window,
        utilization: row.try_get("utilization").map_err(map_sqlx_error)?,
    })
}

fn row_to_summary(
    row: sqlx::postgres::PgRow,
    provider: Provider,
) -> StorageResult<PoolQuotaSnapshotSummaryRecord> {
    let window_text = row
        .try_get::<String, _>("quota_window")
        .map_err(map_sqlx_error)?;
    let window =
        SubscriptionQuotaWindow::from_str(&window_text).ok_or_else(|| StorageError::Corrupted {
            message: format!("unknown quota_window in pool quota history: {window_text}"),
        })?;
    Ok(PoolQuotaSnapshotSummaryRecord {
        provider,
        snapshot_at_unix_secs: row
            .try_get("snapshot_at_unix_secs")
            .map_err(map_sqlx_error)?,
        window,
        utilization: row.try_get("utilization").map_err(map_sqlx_error)?,
        weighted_utilization_sum: row
            .try_get("weighted_utilization_sum")
            .map_err(map_sqlx_error)?,
        capacity_ratio_sum: row.try_get("capacity_ratio_sum").map_err(map_sqlx_error)?,
        eligible_upstreams: row.try_get("eligible_upstreams").map_err(map_sqlx_error)?,
        contributing_upstreams: row
            .try_get("contributing_upstreams")
            .map_err(map_sqlx_error)?,
        stale_upstreams: row.try_get("stale_upstreams").map_err(map_sqlx_error)?,
        missing_observation_upstreams: row
            .try_get("missing_observation_upstreams")
            .map_err(map_sqlx_error)?,
        missing_metadata_upstreams: row
            .try_get("missing_metadata_upstreams")
            .map_err(map_sqlx_error)?,
        header_contributing_upstreams: row
            .try_get("header_contributing_upstreams")
            .map_err(map_sqlx_error)?,
        api_contributing_upstreams: row
            .try_get("api_contributing_upstreams")
            .map_err(map_sqlx_error)?,
        max_observed_at_unix_millis: row
            .try_get("max_observed_at_unix_millis")
            .map_err(map_sqlx_error)?,
        computed_at_unix_millis: row
            .try_get("computed_at_unix_millis")
            .map_err(map_sqlx_error)?,
        policy_version: row.try_get("policy_version").map_err(map_sqlx_error)?,
    })
}
