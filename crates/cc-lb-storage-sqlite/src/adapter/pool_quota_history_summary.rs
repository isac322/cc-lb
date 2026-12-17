use cc_lb_storage_api::{
    PoolQuotaChartPointRecord, PoolQuotaSnapshotSummaryRecord, Provider, StorageError,
    StorageResult, SubscriptionQuotaWindow,
};
use sqlx::Row;

use crate::{SqliteStorage, map_sqlx_error};

use super::pool_quota_history::provider_key;

const CHART_POINTS_CTE: &str = "\
WITH points AS ( \
    SELECT snapshot_at_unix_secs, quota_window, utilization \
    FROM pool_subscription_quota_history_v1 \
    WHERE provider = ?5 AND quota_window = ?1 AND snapshot_at_unix_secs BETWEEN ?2 AND ?3 \
    UNION ALL \
    SELECT ?2 AS snapshot_at_unix_secs, quota_window, utilization \
    FROM pool_subscription_quota_history_v1 \
    WHERE provider = ?5 AND quota_window = ?1 \
      AND snapshot_at_unix_secs = ( \
          SELECT MAX(snapshot_at_unix_secs) FROM pool_subscription_quota_history_v1 \
          WHERE provider = ?5 AND quota_window = ?1 AND snapshot_at_unix_secs < ?2 \
      ) \
      AND NOT EXISTS ( \
          SELECT 1 FROM pool_subscription_quota_history_v1 \
          WHERE provider = ?5 AND quota_window = ?1 AND snapshot_at_unix_secs = ?2 \
      ) \
) ";

pub(super) async fn list_latest(
    storage: &SqliteStorage,
    provider: Provider,
    windows: &[SubscriptionQuotaWindow],
) -> StorageResult<Vec<PoolQuotaSnapshotSummaryRecord>> {
    if windows.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(windows.len());
    for window in windows {
        let row = sqlx::query(
            r#"SELECT snapshot_at_unix_secs, quota_window, utilization, weighted_utilization_sum,
                      capacity_ratio_sum, eligible_upstreams, contributing_upstreams,
                      stale_upstreams, missing_observation_upstreams, missing_metadata_upstreams,
                      header_contributing_upstreams, api_contributing_upstreams,
                      max_observed_at_unix_millis, computed_at_unix_millis, policy_version
               FROM pool_subscription_quota_history_v1
              WHERE provider = ? AND quota_window = ?
           ORDER BY snapshot_at_unix_secs DESC
              LIMIT 1"#,
        )
        .bind(provider_key(provider))
        .bind(window.as_str())
        .fetch_optional(storage.pool())
        .await
        .map_err(map_sqlx_error)?;
        if let Some(row) = row {
            out.push(row_to_summary(row, provider)?);
        }
    }
    Ok(out)
}

pub(super) async fn list_range(
    storage: &SqliteStorage,
    provider: Provider,
    windows: &[SubscriptionQuotaWindow],
    since_unix_secs: i64,
    until_unix_secs: i64,
) -> StorageResult<Vec<PoolQuotaSnapshotSummaryRecord>> {
    if windows.is_empty() || since_unix_secs > until_unix_secs {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for window in windows {
        let rows = sqlx::query(
            r#"SELECT CASE WHEN snapshot_at_unix_secs < ?2 THEN ?2
                           ELSE snapshot_at_unix_secs END AS snapshot_at_unix_secs,
                      quota_window, utilization, weighted_utilization_sum,
                      capacity_ratio_sum, eligible_upstreams, contributing_upstreams,
                      stale_upstreams, missing_observation_upstreams, missing_metadata_upstreams,
                      header_contributing_upstreams, api_contributing_upstreams,
                      max_observed_at_unix_millis, computed_at_unix_millis, policy_version
               FROM pool_subscription_quota_history_v1
              WHERE provider = ?4 AND quota_window = ?1
                AND (
                    snapshot_at_unix_secs BETWEEN ?2 AND ?3
                    OR (
                        snapshot_at_unix_secs = (
                            SELECT MAX(snapshot_at_unix_secs)
                            FROM pool_subscription_quota_history_v1
                            WHERE provider = ?4 AND quota_window = ?1 AND snapshot_at_unix_secs < ?2
                        )
                        AND NOT EXISTS (
                            SELECT 1 FROM pool_subscription_quota_history_v1
                            WHERE provider = ?4 AND quota_window = ?1 AND snapshot_at_unix_secs = ?2
                        )
                    )
                )
           ORDER BY snapshot_at_unix_secs ASC"#,
        )
        .bind(window.as_str())
        .bind(since_unix_secs)
        .bind(until_unix_secs)
        .bind(provider_key(provider))
        .fetch_all(storage.pool())
        .await
        .map_err(map_sqlx_error)?;
        for row in rows {
            out.push(row_to_summary(row, provider)?);
        }
    }
    Ok(out)
}

pub(super) async fn list_exact_range(
    storage: &SqliteStorage,
    provider: Provider,
    windows: &[SubscriptionQuotaWindow],
    since_unix_secs: i64,
    until_unix_secs: i64,
) -> StorageResult<Vec<PoolQuotaChartPointRecord>> {
    if since_unix_secs > until_unix_secs {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for window in windows {
        let rows = sqlx::query(
            r#"SELECT snapshot_at_unix_secs, quota_window, utilization
               FROM pool_subscription_quota_history_v1
               WHERE provider = ?4 AND quota_window = ?1
                 AND snapshot_at_unix_secs BETWEEN COALESCE((
                     SELECT MAX(snapshot_at_unix_secs) FROM pool_subscription_quota_history_v1
                     WHERE provider = ?4 AND quota_window = ?1 AND snapshot_at_unix_secs <= ?2
                 ), ?2) AND ?3
               ORDER BY snapshot_at_unix_secs ASC"#,
        )
        .bind(window.as_str())
        .bind(since_unix_secs)
        .bind(until_unix_secs)
        .bind(provider_key(provider))
        .fetch_all(storage.pool())
        .await
        .map_err(map_sqlx_error)?;
        for row in rows {
            out.push(row_to_chart_point(row, provider)?);
        }
    }
    Ok(out)
}

pub(super) async fn list_chart_range(
    storage: &SqliteStorage,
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
    static SQL: std::sync::LazyLock<(String, String)> = std::sync::LazyLock::new(|| {
        (
            format!(
                "{CHART_POINTS_CTE} \
                 SELECT snapshot_at_unix_secs \
                     - ((snapshot_at_unix_secs % ?4 + ?4) % ?4) AS snapshot_at_unix_secs, \
                     quota_window, CASE WHEN ?5 <> 'anthropic' AND COUNT(*) <> COUNT(utilization) \
                         THEN NULL ELSE MAX(utilization) END AS utilization \
                 FROM points \
                 GROUP BY quota_window, snapshot_at_unix_secs \
                     - ((snapshot_at_unix_secs % ?4 + ?4) % ?4) \
                 ORDER BY snapshot_at_unix_secs ASC"
            ),
            format!(
                "{CHART_POINTS_CTE} \
                 SELECT snapshot_at_unix_secs, quota_window, utilization \
                 FROM points ORDER BY snapshot_at_unix_secs ASC"
            ),
        )
    });
    let mut out = Vec::new();
    for window in windows {
        let rows = match bucket_secs {
            Some(bucket_secs) => sqlx::query(SQL.0.as_str())
                .bind(window.as_str())
                .bind(since_unix_secs)
                .bind(until_unix_secs)
                .bind(bucket_secs)
                .bind(provider_key(provider))
                .fetch_all(storage.pool())
                .await
                .map_err(map_sqlx_error)?,
            None => sqlx::query(SQL.1.as_str())
                .bind(window.as_str())
                .bind(since_unix_secs)
                .bind(until_unix_secs)
                .bind(Option::<i64>::None)
                .bind(provider_key(provider))
                .fetch_all(storage.pool())
                .await
                .map_err(map_sqlx_error)?,
        };
        for row in rows {
            out.push(row_to_chart_point(row, provider)?);
        }
    }
    Ok(out)
}

fn row_to_chart_point(
    row: sqlx::sqlite::SqliteRow,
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
    row: sqlx::sqlite::SqliteRow,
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

#[cfg(test)]
mod tests {
    use cc_lb_storage_api::{PoolQuotaHistoryStore, Provider, SubscriptionQuotaWindow};
    use sqlx::sqlite::SqlitePoolOptions;
    use tokio::runtime::Builder;

    use crate::SqliteStorage;

    #[test]
    fn summary_queries_do_not_require_contributors_json_column() {
        Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime builds")
            .block_on(async {
                let pool = SqlitePoolOptions::new()
                    .max_connections(1)
                    .connect("sqlite::memory:")
                    .await
                    .expect("sqlite memory database opens");
                create_minimal_pool_history_table(&pool).await;
                insert_pool_history_summary_row(&pool).await;

                let storage =
                    SqliteStorage::new(pool, std::sync::Arc::new(cc_lb_clock::SystemClock));

                let latest = PoolQuotaHistoryStore::list_latest_pool_quota_snapshot_summaries(
                    &storage,
                    Provider::Anthropic,
                    &[SubscriptionQuotaWindow::FiveHour],
                )
                .await
                .expect("latest summary query succeeds without contributors_json");
                let range = PoolQuotaHistoryStore::list_pool_quota_snapshot_summaries_in_range(
                    &storage,
                    Provider::Anthropic,
                    &[SubscriptionQuotaWindow::FiveHour],
                    0,
                    20,
                )
                .await
                .expect("range summary query succeeds without contributors_json");

                assert_eq!(latest.len(), 1);
                assert_eq!(range.len(), 1);
                assert_eq!(latest[0].contributing_upstreams, 2);
                assert_eq!(range[0].max_observed_at_unix_millis, Some(9_000));
            });
    }

    async fn create_minimal_pool_history_table(pool: &sqlx::SqlitePool) {
        sqlx::query(
            r#"CREATE TABLE pool_subscription_quota_history_v1 (
                provider TEXT NOT NULL DEFAULT 'anthropic',
                snapshot_at_unix_secs INTEGER NOT NULL,
                quota_window TEXT NOT NULL,
                utilization REAL,
                weighted_utilization_sum REAL NOT NULL,
                capacity_ratio_sum REAL NOT NULL,
                eligible_upstreams INTEGER NOT NULL,
                contributing_upstreams INTEGER NOT NULL,
                stale_upstreams INTEGER NOT NULL,
                missing_observation_upstreams INTEGER NOT NULL,
                missing_metadata_upstreams INTEGER NOT NULL,
                header_contributing_upstreams INTEGER NOT NULL,
                api_contributing_upstreams INTEGER NOT NULL,
                max_observed_at_unix_millis INTEGER,
                computed_at_unix_millis INTEGER NOT NULL,
                policy_version INTEGER NOT NULL,
                PRIMARY KEY(provider, snapshot_at_unix_secs, quota_window)
            )"#,
        )
        .execute(pool)
        .await
        .expect("minimal pool history table exists");
    }

    async fn insert_pool_history_summary_row(pool: &sqlx::SqlitePool) {
        sqlx::query(
            r#"INSERT INTO pool_subscription_quota_history_v1 (
                snapshot_at_unix_secs, quota_window, utilization, weighted_utilization_sum,
                capacity_ratio_sum, eligible_upstreams, contributing_upstreams,
                stale_upstreams, missing_observation_upstreams, missing_metadata_upstreams,
                header_contributing_upstreams, api_contributing_upstreams,
                max_observed_at_unix_millis, computed_at_unix_millis, policy_version
            ) VALUES (10, '5h', 0.25, 0.25, 1.0, 3, 2, 1, 0, 0, 1, 1, 9_000, 10_000, 1)"#,
        )
        .execute(pool)
        .await
        .expect("pool history summary row inserts");
    }
}
