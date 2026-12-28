use std::{
    collections::{BTreeMap, HashMap},
    time::Duration,
};

use async_trait::async_trait;
use cc_lb_storage_api::{
    OverviewExcludedErrorBucket, PricingCompletenessInput, PrincipalUsageScope,
    PrincipalUsageTotal, RequestEvent, RequestEventStore, StorageError, StorageResult, UsageRollup,
    UsageRollupGrouping, UsageRollupResolution, UsageRollupRun, UsageRollupStore,
    normalize_usage_rollup_dimension,
};
use sqlx::{Postgres, Row, Transaction, postgres::PgRow};
use uuid::Uuid;

use crate::{
    adapter::{PostgresStorage, i64_to_u64, u64_to_i64},
    error_map::map_sqlx_error,
};

const CHECKPOINT_ID: &str = "high_water";
const COST_BACKFILL_UPPER_ID: &str = "cost_components_backfill_upper";
const COST_BACKFILL_CURSOR_ID: &str = "cost_components_backfill_cursor";
const MAINTENANCE_GENERATION_ID: &str = "maintenance_generation";
const GEMINI_RECONCILIATION_ID: &str = "canonicalize_gemini_model_identity";
pub(super) const ROLLUP_BATCH_LIMIT: i64 = 10_000;
const MINUTE_SECS: u64 = 60;
const HOUR_SECS: u64 = 60 * 60;
const USAGE_ROLLUP_LOCK_KEY: i64 = 0x_CC1B_0001_0010_0001_u64 as i64;

async fn cleanup_gemini_reconciliation_markers(
    tx: &mut Transaction<'_, Postgres>,
) -> StorageResult<()> {
    sqlx::query("DELETE FROM usage_rollup_reconciliation_markers_v1")
        .execute(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct RollupKey {
    resolution: UsageRollupResolution,
    bucket_start: u64,
    principal: String,
    upstream_id: Uuid,
    model: String,
}

#[derive(Debug, Default, Clone)]
struct RollupDelta {
    upstream_name: String,
    request_count: u64,
    input_tokens: u64,
    output_tokens: u64,
    cache_creation_input_tokens: u64,
    cache_read_input_tokens: u64,
    cache_write_input_tokens: Option<u64>,
    cache_write_input_tokens_30m: Option<u64>,
    cache_write_input_tokens_12h: Option<u64>,
    effective_cache_write_input_tokens: u64,
    error_count: u64,
    latency_count: u64,
    latency_ms_sum: u64,
    latency_ms_min: Option<u64>,
    latency_ms_max: Option<u64>,
    proxy_setup_ms_count: u64,
    proxy_setup_ms_sum: u64,
    shape_ms_count: u64,
    shape_ms_sum: u64,
    sign_ms_count: u64,
    sign_ms_sum: u64,
    upstream_ttfb_ms_count: u64,
    upstream_ttfb_ms_sum: u64,
    upstream_body_ms_count: u64,
    upstream_body_ms_sum: u64,
    virtual_cost_micros: u64,
    cost_input_micros: u64,
    cost_output_micros: u64,
    cost_cache_creation_5m_micros: u64,
    cost_cache_creation_1h_micros: u64,
    cost_cache_read_micros: u64,
    cost_cache_write_30m_micros: u64,
    cost_cache_write_12h_micros: u64,
    cost_components_event_count: u64,
    priced_event_count: u64,
    unpriced_event_count: u64,
    unmetered_event_count: u64,
}

impl RollupDelta {
    fn add_event(&mut self, event: &RequestEvent) {
        self.request_count = self.request_count.saturating_add(1);
        self.input_tokens = self
            .input_tokens
            .saturating_add(event.input_tokens.unwrap_or_default())
            .saturating_add(event.tool_use_prompt_tokens.unwrap_or_default());
        self.output_tokens = self
            .output_tokens
            .saturating_add(event.output_tokens.unwrap_or(0));
        self.cache_creation_input_tokens = self
            .cache_creation_input_tokens
            .saturating_add(event.cache_creation_input_tokens.unwrap_or(0));
        self.cache_read_input_tokens = self
            .cache_read_input_tokens
            .saturating_add(event.cache_read_input_tokens.unwrap_or(0));
        add_optional(
            &mut self.cache_write_input_tokens,
            event.cache_write_input_tokens,
        );
        add_optional(
            &mut self.cache_write_input_tokens_30m,
            event.cache_write_input_tokens_30m,
        );
        add_optional(
            &mut self.cache_write_input_tokens_12h,
            event.cache_write_input_tokens_12h,
        );
        let event_ttl_writes = event
            .cache_write_input_tokens_30m
            .unwrap_or(0)
            .saturating_add(event.cache_write_input_tokens_12h.unwrap_or(0));
        let event_effective_writes = event
            .cache_write_input_tokens
            .unwrap_or(0)
            .max(event_ttl_writes);
        self.effective_cache_write_input_tokens = self
            .effective_cache_write_input_tokens
            .saturating_add(event_effective_writes);
        if event.is_error() {
            self.error_count = self.error_count.saturating_add(1);
        }
        self.latency_count = self.latency_count.saturating_add(1);
        self.latency_ms_sum = self.latency_ms_sum.saturating_add(event.duration_ms);
        self.latency_ms_min = min_option(self.latency_ms_min, Some(event.duration_ms));
        self.latency_ms_max = max_option(self.latency_ms_max, Some(event.duration_ms));
        if let Some(value) = event.proxy_setup_ms {
            self.proxy_setup_ms_count = self.proxy_setup_ms_count.saturating_add(1);
            self.proxy_setup_ms_sum = self.proxy_setup_ms_sum.saturating_add(value);
        }
        if let Some(value) = event.shape_ms {
            self.shape_ms_count = self.shape_ms_count.saturating_add(1);
            self.shape_ms_sum = self.shape_ms_sum.saturating_add(value);
        }
        if let Some(value) = event.sign_ms {
            self.sign_ms_count = self.sign_ms_count.saturating_add(1);
            self.sign_ms_sum = self.sign_ms_sum.saturating_add(value);
        }
        // Without a body interval the headers never arrived, and the value is
        // the time spent waiting for them rather than a TTFB.
        if let (Some(value), Some(_)) = (event.upstream_ttfb_ms, event.upstream_body_ms) {
            self.upstream_ttfb_ms_count = self.upstream_ttfb_ms_count.saturating_add(1);
            self.upstream_ttfb_ms_sum = self.upstream_ttfb_ms_sum.saturating_add(value);
        }
        if let Some(value) = event.upstream_body_ms {
            self.upstream_body_ms_count = self.upstream_body_ms_count.saturating_add(1);
            self.upstream_body_ms_sum = self.upstream_body_ms_sum.saturating_add(value);
        }
        self.virtual_cost_micros = self
            .virtual_cost_micros
            .saturating_add(event.cost_usd_micros.unwrap_or(0).max(0) as u64);
        self.add_cost_components(event);
        self.add_pricing_classification(event);
    }

    fn add_pricing_classification(&mut self, event: &RequestEvent) {
        if event.cost_usd_micros.is_some() {
            self.priced_event_count += 1;
        } else if event_has_positive_tokens(event) {
            self.unpriced_event_count += 1;
        } else {
            self.unmetered_event_count += 1;
        }
    }

    fn add_cost_components(&mut self, event: &RequestEvent) {
        if event.cost_input_micros.is_some()
            || event.cost_output_micros.is_some()
            || event.cost_cache_creation_5m_micros.is_some()
            || event.cost_cache_creation_1h_micros.is_some()
            || event.cost_cache_read_micros.is_some()
            || event.cost_cache_write_30m_micros.is_some()
            || event.cost_cache_write_12h_micros.is_some()
        {
            self.cost_components_event_count = self.cost_components_event_count.saturating_add(1);
            self.cost_input_micros = self
                .cost_input_micros
                .saturating_add(event.cost_input_micros.unwrap_or(0).max(0) as u64);
            self.cost_output_micros = self
                .cost_output_micros
                .saturating_add(event.cost_output_micros.unwrap_or(0).max(0) as u64);
            self.cost_cache_creation_5m_micros = self
                .cost_cache_creation_5m_micros
                .saturating_add(event.cost_cache_creation_5m_micros.unwrap_or(0).max(0) as u64);
            self.cost_cache_creation_1h_micros = self
                .cost_cache_creation_1h_micros
                .saturating_add(event.cost_cache_creation_1h_micros.unwrap_or(0).max(0) as u64);
            self.cost_cache_read_micros = self
                .cost_cache_read_micros
                .saturating_add(event.cost_cache_read_micros.unwrap_or(0).max(0) as u64);
            self.cost_cache_write_30m_micros = self
                .cost_cache_write_30m_micros
                .saturating_add(event.cost_cache_write_30m_micros.unwrap_or(0).max(0) as u64);
            self.cost_cache_write_12h_micros = self
                .cost_cache_write_12h_micros
                .saturating_add(event.cost_cache_write_12h_micros.unwrap_or(0).max(0) as u64);
        }
    }
}

#[derive(Debug, Clone)]
struct UpstreamIdentity {
    id: Uuid,
    name: String,
}

#[async_trait]
impl UsageRollupStore for PostgresStorage {
    async fn prune_usage_rollups_before(
        &self,
        minute_cutoff_unix_secs: u64,
        hour_cutoff_unix_secs: u64,
        batch_size: usize,
    ) -> StorageResult<u64> {
        if batch_size == 0 {
            return Ok(0);
        }
        let minute_cutoff = u64_to_i64(minute_cutoff_unix_secs, "usage rollup minute cutoff")?;
        let hour_cutoff = u64_to_i64(hour_cutoff_unix_secs, "usage rollup hour cutoff")?;
        let limit = u64_to_i64(batch_size as u64, "usage rollup prune batch size")?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let mut removed = 0u64;
        for sql in [
            "DELETE FROM usage_rollups_v2 WHERE ctid IN (SELECT ctid FROM usage_rollups_v2 WHERE (resolution = 'minute' AND bucket_start_unix_secs < $1) OR (resolution = 'hour' AND bucket_start_unix_secs < $2) ORDER BY bucket_start_unix_secs LIMIT $3)",
            "DELETE FROM overview_excluded_error_rollups_v1 WHERE ctid IN (SELECT ctid FROM overview_excluded_error_rollups_v1 WHERE (resolution = 'minute' AND bucket_start_unix_secs < $1) OR (resolution = 'hour' AND bucket_start_unix_secs < $2) ORDER BY bucket_start_unix_secs LIMIT $3)",
        ] {
            if removed == limit as u64 {
                break;
            }
            removed += sqlx::query(sql)
                .bind(minute_cutoff)
                .bind(hour_cutoff)
                .bind(limit - removed as i64)
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?
                .rows_affected();
        }
        if removed != 0 {
            advance_maintenance_generation(&mut tx).await?;
        }
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(removed)
    }

    async fn rollup_usage_once(&self) -> StorageResult<UsageRollupRun> {
        rollup_usage_once_inner(self).await
    }

    async fn query_usage_rollups_in_range(
        &self,
        resolution: UsageRollupResolution,
        window_start_unix_secs: u64,
        window_end_unix_secs: u64,
    ) -> StorageResult<Vec<UsageRollup>> {
        self.query_usage_rollups_filtered(
            resolution,
            window_start_unix_secs,
            window_end_unix_secs,
            None,
            None,
        )
        .await
    }

    async fn query_usage_rollups_filtered(
        &self,
        resolution: UsageRollupResolution,
        window_start_unix_secs: u64,
        window_end_unix_secs: u64,
        upstream_ids: Option<&[Uuid]>,
        principal_id: Option<&str>,
    ) -> StorageResult<Vec<UsageRollup>> {
        if window_end_unix_secs < window_start_unix_secs
            || upstream_ids.is_some_and(<[_]>::is_empty)
        {
            return Ok(Vec::new());
        }

        let mut query = sqlx::QueryBuilder::<Postgres>::new(
            "SELECT resolution, bucket_start_unix_secs, principal_id, upstream_id, upstream_name, model, \
              request_count, input_tokens, output_tokens, cache_creation_input_tokens, \
              cache_read_input_tokens, cache_write_input_tokens, cache_write_input_tokens_30m, \
              cache_write_input_tokens_12h, error_count, latency_count, latency_ms_sum, \
              latency_ms_min, latency_ms_max, proxy_setup_ms_count, proxy_setup_ms_sum, \
              shape_ms_count, shape_ms_sum, sign_ms_count, sign_ms_sum, \
              upstream_ttfb_ms_count, upstream_ttfb_ms_sum, upstream_body_ms_count, \
              upstream_body_ms_sum, virtual_cost_micros, \
              cost_input_micros, cost_output_micros, cost_cache_creation_5m_micros, \
              cost_cache_creation_1h_micros, cost_cache_read_micros, \
              cost_cache_write_30m_micros, cost_cache_write_12h_micros, \
              cost_components_event_count, priced_event_count, unpriced_event_count, unmetered_event_count, \
              rollup.effective_cache_write_input_tokens \
              FROM usage_rollups_v2 AS rollup \
              WHERE rollup.resolution = ",
        );
        query.push_bind(resolution.as_str());
        query
            .push(" AND rollup.bucket_start_unix_secs >= ")
            .push_bind(u64_to_i64(
                window_start_unix_secs,
                "usage rollup range start",
            )?);
        query
            .push(" AND rollup.bucket_start_unix_secs < ")
            .push_bind(u64_to_i64(window_end_unix_secs, "usage rollup range end")?);
        match upstream_ids {
            Some([id]) => {
                query.push(" AND rollup.upstream_id = ").push_bind(*id);
            }
            Some(ids) => {
                query
                    .push(" AND rollup.upstream_id = ANY(")
                    .push_bind(ids)
                    .push(")");
            }
            None => {}
        }
        if let Some(id) = principal_id {
            query.push(" AND rollup.principal_id = ").push_bind(id);
        }
        query.push(" ORDER BY rollup.bucket_start_unix_secs ASC");
        let rows = query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

        rows.into_iter()
            .map(|row| {
                row_to_usage_rollup(row).map_err(|error| StorageError::Corrupted {
                    message: format!("decoding usage rollup: {error}"),
                })
            })
            .collect()
    }

    async fn query_collapsed_usage_rollups(
        &self,
        resolution: UsageRollupResolution,
        (start, end): (u64, u64),
        upstream_ids: Option<&[Uuid]>,
        principal_id: Option<&str>,
        grouping: UsageRollupGrouping,
    ) -> StorageResult<Option<Vec<UsageRollup>>> {
        if end < start || upstream_ids.is_some_and(<[_]>::is_empty) {
            return Ok(Some(Vec::new()));
        }

        let mut query = sqlx::QueryBuilder::<Postgres>::new(match grouping {
            UsageRollupGrouping::Bucket => {
                "SELECT rollup.bucket_start_unix_secs AS bucket_start, \
                 NULL::uuid AS upstream_id, NULL::text AS upstream_name, "
            }
            UsageRollupGrouping::Upstream => {
                "SELECT MIN(rollup.bucket_start_unix_secs) AS bucket_start, rollup.upstream_id, \
                 (ARRAY_AGG(rollup.upstream_name ORDER BY rollup.bucket_start_unix_secs))[1] \
                 AS upstream_name, "
            }
        });
        query
            .push("'' AS principal_id, NULL::smallint AS partition, ")
            .push(PRINCIPAL_TOTALS_AGGREGATES)
            .push(" FROM usage_rollups_v2 AS rollup WHERE rollup.resolution = ")
            .push_bind(resolution.as_str())
            .push(" AND rollup.bucket_start_unix_secs >= ")
            .push_bind(u64_to_i64(start, "usage rollup range start")?)
            .push(" AND rollup.bucket_start_unix_secs < ")
            .push_bind(u64_to_i64(end, "usage rollup range end")?);
        match upstream_ids {
            Some([id]) => {
                query.push(" AND rollup.upstream_id = ").push_bind(*id);
            }
            Some(ids) => {
                query
                    .push(" AND rollup.upstream_id = ANY(")
                    .push_bind(ids)
                    .push(")");
            }
            None => {}
        }
        if let Some(id) = principal_id {
            query.push(" AND rollup.principal_id = ").push_bind(id);
        }
        query.push(match grouping {
            UsageRollupGrouping::Bucket => " GROUP BY rollup.bucket_start_unix_secs",
            UsageRollupGrouping::Upstream => " GROUP BY rollup.upstream_id",
        });

        let rows = query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        let mut rollups = Vec::with_capacity(rows.len());
        for row in rows {
            let Some(total) = row_to_principal_usage_total(&row)? else {
                return Ok(None);
            };
            rollups.push(UsageRollup {
                resolution,
                bucket_start: i64_to_u64(
                    row.try_get("bucket_start").map_err(map_sqlx_error)?,
                    "usage rollup bucket start",
                )?,
                principal: total.principal_id,
                upstream_id: row
                    .try_get::<Option<Uuid>, _>("upstream_id")
                    .map_err(map_sqlx_error)?
                    .unwrap_or_default(),
                upstream_name: row
                    .try_get::<Option<String>, _>("upstream_name")
                    .map_err(map_sqlx_error)?
                    .unwrap_or_default(),
                model: String::new(),
                request_count: total.pricing.request_count,
                input_tokens: total.input_tokens,
                output_tokens: total.output_tokens,
                cache_creation_input_tokens: total.cache_creation_input_tokens,
                cache_read_input_tokens: total.cache_read_input_tokens,
                cache_write_input_tokens: total.cache_write_input_tokens,
                cache_write_input_tokens_30m: total.cache_write_input_tokens_30m,
                cache_write_input_tokens_12h: total.cache_write_input_tokens_12h,
                effective_cache_write_input_tokens: None,
                error_count: total.error_count,
                latency_count: total.latency_count,
                latency_ms_sum: total.latency_ms_sum,
                latency_ms_min: total.latency_ms_min,
                latency_ms_max: total.latency_ms_max,
                proxy_setup_ms_count: total.proxy_setup_ms_count,
                proxy_setup_ms_sum: total.proxy_setup_ms_sum,
                shape_ms_count: total.shape_ms_count,
                shape_ms_sum: total.shape_ms_sum,
                sign_ms_count: total.sign_ms_count,
                sign_ms_sum: total.sign_ms_sum,
                upstream_ttfb_ms_count: total.upstream_ttfb_ms_count,
                upstream_ttfb_ms_sum: total.upstream_ttfb_ms_sum,
                upstream_body_ms_count: total.upstream_body_ms_count,
                upstream_body_ms_sum: total.upstream_body_ms_sum,
                virtual_cost_micros: total.pricing.virtual_cost_micros,
                cost_input_micros: 0,
                cost_output_micros: 0,
                cost_cache_creation_5m_micros: 0,
                cost_cache_creation_1h_micros: 0,
                cost_cache_read_micros: 0,
                cost_cache_write_30m_micros: 0,
                cost_cache_write_12h_micros: 0,
                cost_components_event_count: 0,
                priced_event_count: total.pricing.priced_event_count,
                unpriced_event_count: total.pricing.unpriced_event_count,
                unmetered_event_count: total.pricing.unmetered_event_count,
            });
        }
        Ok(Some(rollups))
    }

    async fn query_principal_usage_totals(
        &self,
        resolution: UsageRollupResolution,
        window: (u64, u64),
        scope: PrincipalUsageScope<'_>,
        principal_id: Option<&str>,
    ) -> StorageResult<Option<Vec<PrincipalUsageTotal>>> {
        let (start, end) = window;
        if end < start
            || matches!(
                scope,
                PrincipalUsageScope::Upstreams([]) | PrincipalUsageScope::Partitioned([])
            )
        {
            return Ok(Some(Vec::new()));
        }

        let mut query = sqlx::QueryBuilder::<Postgres>::new("SELECT rollup.principal_id, ");
        if matches!(scope, PrincipalUsageScope::Partitioned(_)) {
            query.push("scope.partition, ");
        } else {
            query.push("NULL::smallint AS partition, ");
        }
        query.push(PRINCIPAL_TOTALS_AGGREGATES);
        query.push(" FROM usage_rollups_v2 AS rollup ");
        if let PrincipalUsageScope::Partitioned(upstreams) = scope {
            let (ids, partitions): (Vec<Uuid>, Vec<i16>) = upstreams.iter().copied().unzip();
            query
                .push("JOIN unnest(")
                .push_bind(ids)
                .push("::uuid[], ")
                .push_bind(partitions)
                .push(
                    "::smallint[]) AS scope(upstream_id, partition) \
                        ON scope.upstream_id = rollup.upstream_id ",
                );
        }
        query
            .push("WHERE rollup.resolution = ")
            .push_bind(resolution.as_str())
            .push(" AND rollup.bucket_start_unix_secs >= ")
            .push_bind(u64_to_i64(start, "usage rollup range start")?)
            .push(" AND rollup.bucket_start_unix_secs < ")
            .push_bind(u64_to_i64(end, "usage rollup range end")?);
        match scope {
            PrincipalUsageScope::Upstreams([id]) => {
                query.push(" AND rollup.upstream_id = ").push_bind(*id);
            }
            PrincipalUsageScope::Upstreams(ids) => {
                query
                    .push(" AND rollup.upstream_id = ANY(")
                    .push_bind(ids)
                    .push(")");
            }
            _ => {}
        }
        if let Some(id) = principal_id {
            query.push(" AND rollup.principal_id = ").push_bind(id);
        }
        query.push(" GROUP BY rollup.principal_id");
        if matches!(scope, PrincipalUsageScope::Partitioned(_)) {
            query.push(", scope.partition");
        }

        let rows = query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        let mut totals = Vec::with_capacity(rows.len());
        for row in rows {
            let Some(total) = row_to_principal_usage_total(&row)? else {
                return Ok(None);
            };
            totals.push(total);
        }
        Ok(Some(totals))
    }

    async fn query_overview_excluded_error_buckets_in_range(
        &self,
        resolution: UsageRollupResolution,
        window_start_unix_secs: u64,
        window_end_unix_secs: u64,
    ) -> StorageResult<Vec<OverviewExcludedErrorBucket>> {
        if window_end_unix_secs < window_start_unix_secs {
            return Ok(Vec::new());
        }
        let rows = sqlx::query_as::<_, (i64, String, i64)>(
            "SELECT bucket_start_unix_secs, upstream_id, error_count \
             FROM overview_excluded_error_rollups_v1 \
             WHERE resolution = $1 AND bucket_start_unix_secs >= $2 AND bucket_start_unix_secs < $3 \
             ORDER BY bucket_start_unix_secs ASC",
        )
        .bind(resolution.as_str())
        .bind(u64_to_i64(
            window_start_unix_secs,
            "overview excluded error range start",
        )?)
        .bind(u64_to_i64(
            window_end_unix_secs,
            "overview excluded error range end",
        )?)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter()
            .map(|(bucket_start, upstream_id, error_count)| {
                Ok(OverviewExcludedErrorBucket {
                    bucket_start: i64_to_u64(bucket_start, "overview excluded error bucket")?,
                    upstream_id: if upstream_id.is_empty() {
                        None
                    } else {
                        Some(Uuid::parse_str(&upstream_id).map_err(|error| {
                            StorageError::Corrupted {
                                message: format!("invalid overview excluded upstream_id: {error}"),
                            }
                        })?)
                    },
                    error_count: i64_to_u64(error_count, "overview excluded error count")?,
                })
            })
            .collect()
    }

    async fn usage_rollup_revision(&self) -> StorageResult<Option<String>> {
        let rows = sqlx::query_as::<_, (String, String)>(
            "SELECT id, value_xid::text || '/' || value::text FROM usage_rollup_checkpoints_v1 \
             WHERE id IN ($1, $2, $3) ORDER BY id ASC",
        )
        .bind(CHECKPOINT_ID)
        .bind(COST_BACKFILL_CURSOR_ID)
        .bind(MAINTENANCE_GENERATION_ID)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        if rows.is_empty() {
            return Ok(None);
        }
        Ok(Some(
            rows.into_iter()
                .map(|(id, value)| format!("{id}={value}"))
                .collect::<Vec<_>>()
                .join(":"),
        ))
    }
}

// Retention and Gemini reconciliation can change rollups without advancing their event cursors.
async fn advance_maintenance_generation(tx: &mut Transaction<'_, Postgres>) -> StorageResult<()> {
    sqlx::query(
        "INSERT INTO usage_rollup_checkpoints_v1 (id, value) VALUES ($1, 1) \
         ON CONFLICT (id) DO UPDATE SET value = usage_rollup_checkpoints_v1.value + 1",
    )
    .bind(MAINTENANCE_GENERATION_ID)
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    Ok(())
}

async fn merge_stale_gemini_rollups(
    tx: &mut Transaction<'_, Postgres>,
    nested: bool,
    rollup_upper_bound: i64,
) -> StorageResult<()> {
    let source_rows = sqlx::query(
        "SELECT rollup.resolution, rollup.bucket_start_unix_secs, rollup.principal_id, \
         rollup.upstream_id, rollup.model \
         FROM usage_rollups_v2 AS rollup \
         JOIN upstream_spec_v1 AS upstream ON upstream.id = rollup.upstream_id \
         WHERE upstream.kind IN ('gemini_api_key', 'gemini_oauth') \
           AND FLOOR(EXTRACT(EPOCH FROM rollup.updated_at) * 1000)::BIGINT <= $3 \
           AND length(rollup.model) > 7 \
           AND ( \
             ($2 = FALSE \
              AND rollup.model LIKE 'models\\_%' ESCAPE '\\' \
              AND rollup.model NOT LIKE 'models\\_models\\_%' ESCAPE '\\' \
              AND rollup.model NOT LIKE 'models\\_tunedModels\\_%' ESCAPE '\\') \
             OR \
             ($2 = TRUE \
              AND rollup.model LIKE 'models\\_models\\_%' ESCAPE '\\' \
              AND rollup.model NOT LIKE 'models\\_models\\_tunedModels\\_%' ESCAPE '\\') \
           ) \
           AND NOT EXISTS ( \
             SELECT 1 FROM usage_rollup_reconciliation_markers_v1 AS marker \
             WHERE marker.resolution = rollup.resolution \
               AND marker.bucket_start_unix_secs = rollup.bucket_start_unix_secs \
               AND marker.principal_id = rollup.principal_id \
               AND marker.upstream_id = rollup.upstream_id \
               AND marker.marker_model = rollup.model \
           ) \
           AND ( \
             $2 = FALSE \
             OR NOT EXISTS ( \
               SELECT 1 FROM usage_rollups_v2 AS pending \
               WHERE pending.resolution = rollup.resolution \
                 AND pending.bucket_start_unix_secs = rollup.bucket_start_unix_secs \
                 AND pending.principal_id = rollup.principal_id \
                 AND pending.upstream_id = rollup.upstream_id \
                 AND pending.model = substring(rollup.model FROM 8) \
                 AND NOT EXISTS ( \
                   SELECT 1 FROM usage_rollup_reconciliation_markers_v1 AS marker \
                   WHERE marker.resolution = pending.resolution \
                     AND marker.bucket_start_unix_secs = pending.bucket_start_unix_secs \
                     AND marker.principal_id = pending.principal_id \
                     AND marker.upstream_id = pending.upstream_id \
                     AND marker.marker_model = pending.model \
                 ) \
             ) \
           ) \
         ORDER BY rollup.resolution, rollup.bucket_start_unix_secs, rollup.principal_id, \
                  rollup.upstream_id, rollup.model \
         LIMIT $1",
    )
    .bind(ROLLUP_BATCH_LIMIT)
    .bind(nested)
    .bind(rollup_upper_bound)
    .fetch_all(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;

    let mut changed = false;
    for source in source_rows {
        let resolution: String = source.try_get("resolution").map_err(map_sqlx_error)?;
        let bucket_start: i64 = source
            .try_get("bucket_start_unix_secs")
            .map_err(map_sqlx_error)?;
        let principal: String = source.try_get("principal_id").map_err(map_sqlx_error)?;
        let upstream_id: Uuid = source.try_get("upstream_id").map_err(map_sqlx_error)?;
        let model: String = source.try_get("model").map_err(map_sqlx_error)?;

        let upserted = sqlx::query(
            "INSERT INTO usage_rollups_v2 \
             (resolution, bucket_start_unix_secs, principal_id, upstream_id, upstream_name, model, \
              request_count, input_tokens, output_tokens, cache_creation_input_tokens, \
              cache_read_input_tokens, cache_write_input_tokens, cache_write_input_tokens_30m, \
              cache_write_input_tokens_12h, error_count, latency_count, latency_ms_sum, \
              latency_ms_min, latency_ms_max, proxy_setup_ms_count, proxy_setup_ms_sum, \
              shape_ms_count, shape_ms_sum, sign_ms_count, sign_ms_sum, \
              upstream_ttfb_ms_count, upstream_ttfb_ms_sum, upstream_body_ms_count, \
              upstream_body_ms_sum, virtual_cost_micros, cost_input_micros, cost_output_micros, \
              cost_cache_creation_5m_micros, cost_cache_creation_1h_micros, \
              cost_cache_read_micros, cost_cache_write_30m_micros, cost_cache_write_12h_micros, \
              cost_components_event_count, priced_event_count, unpriced_event_count, unmetered_event_count, effective_cache_write_input_tokens, updated_at) \
             SELECT resolution, bucket_start_unix_secs, principal_id, upstream_id, upstream_name, \
                    substring(model FROM 8), request_count, input_tokens, output_tokens, \
                    cache_creation_input_tokens, cache_read_input_tokens, cache_write_input_tokens, \
                    cache_write_input_tokens_30m, cache_write_input_tokens_12h, error_count, \
                    latency_count, latency_ms_sum, latency_ms_min, latency_ms_max, \
                    proxy_setup_ms_count, proxy_setup_ms_sum, shape_ms_count, shape_ms_sum, \
                    sign_ms_count, sign_ms_sum, upstream_ttfb_ms_count, upstream_ttfb_ms_sum, \
                    upstream_body_ms_count, upstream_body_ms_sum, virtual_cost_micros, \
                    cost_input_micros, cost_output_micros, cost_cache_creation_5m_micros, \
                    cost_cache_creation_1h_micros, cost_cache_read_micros, \
                    cost_cache_write_30m_micros, cost_cache_write_12h_micros, \
                    cost_components_event_count, priced_event_count, unpriced_event_count, unmetered_event_count, effective_cache_write_input_tokens, updated_at \
             FROM usage_rollups_v2 \
             WHERE resolution = $1 AND bucket_start_unix_secs = $2 AND principal_id = $3 \
               AND upstream_id = $4 AND model = $5 \
             ON CONFLICT (resolution, bucket_start_unix_secs, principal_id, upstream_id, model) \
             DO UPDATE SET \
                 upstream_name = EXCLUDED.upstream_name, \
                 request_count = usage_rollups_v2.request_count + EXCLUDED.request_count, \
                 input_tokens = usage_rollups_v2.input_tokens + EXCLUDED.input_tokens, \
                 output_tokens = usage_rollups_v2.output_tokens + EXCLUDED.output_tokens, \
                 cache_creation_input_tokens = usage_rollups_v2.cache_creation_input_tokens + EXCLUDED.cache_creation_input_tokens, \
                 cache_read_input_tokens = usage_rollups_v2.cache_read_input_tokens + EXCLUDED.cache_read_input_tokens, \
                 cache_write_input_tokens = CASE \
                     WHEN usage_rollups_v2.cache_write_input_tokens IS NULL THEN EXCLUDED.cache_write_input_tokens \
                     WHEN EXCLUDED.cache_write_input_tokens IS NULL THEN usage_rollups_v2.cache_write_input_tokens \
                     ELSE usage_rollups_v2.cache_write_input_tokens + EXCLUDED.cache_write_input_tokens END, \
                 cache_write_input_tokens_30m = CASE \
                     WHEN usage_rollups_v2.cache_write_input_tokens_30m IS NULL THEN EXCLUDED.cache_write_input_tokens_30m \
                     WHEN EXCLUDED.cache_write_input_tokens_30m IS NULL THEN usage_rollups_v2.cache_write_input_tokens_30m \
                     ELSE usage_rollups_v2.cache_write_input_tokens_30m + EXCLUDED.cache_write_input_tokens_30m END, \
                 cache_write_input_tokens_12h = CASE \
                     WHEN usage_rollups_v2.cache_write_input_tokens_12h IS NULL THEN EXCLUDED.cache_write_input_tokens_12h \
                     WHEN EXCLUDED.cache_write_input_tokens_12h IS NULL THEN usage_rollups_v2.cache_write_input_tokens_12h \
                     ELSE usage_rollups_v2.cache_write_input_tokens_12h + EXCLUDED.cache_write_input_tokens_12h END, \
                 effective_cache_write_input_tokens = CASE \
                     WHEN usage_rollups_v2.effective_cache_write_input_tokens IS NULL AND EXCLUDED.effective_cache_write_input_tokens IS NULL THEN NULL \
                     ELSE GREATEST(COALESCE(usage_rollups_v2.effective_cache_write_input_tokens, 0), GREATEST(COALESCE(usage_rollups_v2.cache_write_input_tokens, 0), COALESCE(usage_rollups_v2.cache_write_input_tokens_30m, 0) + COALESCE(usage_rollups_v2.cache_write_input_tokens_12h, 0))) \
                        + GREATEST(COALESCE(EXCLUDED.effective_cache_write_input_tokens, 0), GREATEST(COALESCE(EXCLUDED.cache_write_input_tokens, 0), COALESCE(EXCLUDED.cache_write_input_tokens_30m, 0) + COALESCE(EXCLUDED.cache_write_input_tokens_12h, 0))) END, \
                 error_count = usage_rollups_v2.error_count + EXCLUDED.error_count, \
                 latency_count = usage_rollups_v2.latency_count + EXCLUDED.latency_count, \
                 latency_ms_sum = usage_rollups_v2.latency_ms_sum + EXCLUDED.latency_ms_sum, \
                 latency_ms_min = CASE \
                     WHEN usage_rollups_v2.latency_ms_min IS NULL THEN EXCLUDED.latency_ms_min \
                     WHEN EXCLUDED.latency_ms_min IS NULL THEN usage_rollups_v2.latency_ms_min \
                     ELSE LEAST(usage_rollups_v2.latency_ms_min, EXCLUDED.latency_ms_min) END, \
                 latency_ms_max = CASE \
                     WHEN usage_rollups_v2.latency_ms_max IS NULL THEN EXCLUDED.latency_ms_max \
                     WHEN EXCLUDED.latency_ms_max IS NULL THEN usage_rollups_v2.latency_ms_max \
                     ELSE GREATEST(usage_rollups_v2.latency_ms_max, EXCLUDED.latency_ms_max) END, \
                 proxy_setup_ms_count = usage_rollups_v2.proxy_setup_ms_count + EXCLUDED.proxy_setup_ms_count, \
                 proxy_setup_ms_sum = usage_rollups_v2.proxy_setup_ms_sum + EXCLUDED.proxy_setup_ms_sum, \
                 shape_ms_count = usage_rollups_v2.shape_ms_count + EXCLUDED.shape_ms_count, \
                 shape_ms_sum = usage_rollups_v2.shape_ms_sum + EXCLUDED.shape_ms_sum, \
                 sign_ms_count = usage_rollups_v2.sign_ms_count + EXCLUDED.sign_ms_count, \
                 sign_ms_sum = usage_rollups_v2.sign_ms_sum + EXCLUDED.sign_ms_sum, \
                 upstream_ttfb_ms_count = usage_rollups_v2.upstream_ttfb_ms_count + EXCLUDED.upstream_ttfb_ms_count, \
                 upstream_ttfb_ms_sum = usage_rollups_v2.upstream_ttfb_ms_sum + EXCLUDED.upstream_ttfb_ms_sum, \
                 upstream_body_ms_count = usage_rollups_v2.upstream_body_ms_count + EXCLUDED.upstream_body_ms_count, \
                 upstream_body_ms_sum = usage_rollups_v2.upstream_body_ms_sum + EXCLUDED.upstream_body_ms_sum, \
                 virtual_cost_micros = usage_rollups_v2.virtual_cost_micros + EXCLUDED.virtual_cost_micros, \
                 cost_input_micros = usage_rollups_v2.cost_input_micros + EXCLUDED.cost_input_micros, \
                 cost_output_micros = usage_rollups_v2.cost_output_micros + EXCLUDED.cost_output_micros, \
                 cost_cache_creation_5m_micros = usage_rollups_v2.cost_cache_creation_5m_micros + EXCLUDED.cost_cache_creation_5m_micros, \
                 cost_cache_creation_1h_micros = usage_rollups_v2.cost_cache_creation_1h_micros + EXCLUDED.cost_cache_creation_1h_micros, \
                 cost_cache_read_micros = usage_rollups_v2.cost_cache_read_micros + EXCLUDED.cost_cache_read_micros, \
                 cost_cache_write_30m_micros = usage_rollups_v2.cost_cache_write_30m_micros + EXCLUDED.cost_cache_write_30m_micros, \
                 cost_cache_write_12h_micros = usage_rollups_v2.cost_cache_write_12h_micros + EXCLUDED.cost_cache_write_12h_micros, \
                 cost_components_event_count = usage_rollups_v2.cost_components_event_count + EXCLUDED.cost_components_event_count, \
                 priced_event_count = usage_rollups_v2.priced_event_count + EXCLUDED.priced_event_count, \
                 unpriced_event_count = usage_rollups_v2.unpriced_event_count + EXCLUDED.unpriced_event_count, \
                 unmetered_event_count = usage_rollups_v2.unmetered_event_count + EXCLUDED.unmetered_event_count, \
                 updated_at = GREATEST(usage_rollups_v2.updated_at, EXCLUDED.updated_at)",
        )
        .bind(&resolution)
        .bind(bucket_start)
        .bind(&principal)
        .bind(upstream_id)
        .bind(&model)
        .execute(&mut **tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();

        sqlx::query(
            "INSERT INTO usage_rollup_reconciliation_markers_v1 \
             (resolution, bucket_start_unix_secs, principal_id, upstream_id, marker_model) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT DO NOTHING",
        )
        .bind(&resolution)
        .bind(bucket_start)
        .bind(&principal)
        .bind(upstream_id)
        .bind(&model)
        .execute(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;

        let deleted = sqlx::query(
            "DELETE FROM usage_rollups_v2 \
             WHERE resolution = $1 AND bucket_start_unix_secs = $2 AND principal_id = $3 \
               AND upstream_id = $4 AND model = $5",
        )
        .bind(&resolution)
        .bind(bucket_start)
        .bind(&principal)
        .bind(upstream_id)
        .bind(&model)
        .execute(&mut **tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected();
        changed |= upserted != 0 || deleted != 0;
    }
    if changed {
        advance_maintenance_generation(tx).await?;
    }
    Ok(())
}

async fn reconcile_gemini_model_identity(
    storage: &PostgresStorage,
) -> StorageResult<Option<UsageRollupRun>> {
    let status = sqlx::query_scalar::<_, String>(
        "SELECT status FROM usage_rollup_reconciliations_v1 WHERE id = $1",
    )
    .bind(GEMINI_RECONCILIATION_ID)
    .fetch_optional(&storage.pool)
    .await
    .map_err(map_sqlx_error)?;
    let Some(status) = status else {
        return Ok(None);
    };
    if status == "complete" {
        return Ok(None);
    }
    let stable_event_upper_bound = if status == "pending" {
        u64_to_i64(
            storage
                .request_event_stable_seq_ceiling(Duration::from_secs(30))
                .await?,
            "Gemini reconciliation event upper bound",
        )?
    } else {
        0
    };

    let mut tx = storage.pool.begin().await.map_err(map_sqlx_error)?;
    let locked = sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock($1)")
        .bind(USAGE_ROLLUP_LOCK_KEY)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
    if !locked {
        tx.rollback().await.map_err(map_sqlx_error)?;
        return Ok(Some(UsageRollupRun {
            processed_events: 0,
            updated_rollups: 0,
            checkpoint: None,
        }));
    }
    let (status, event_cursor, event_upper_bound, rollup_upper_bound) =
        sqlx::query_as::<_, (String, i64, i64, i64)>(
            "SELECT status, cursor, event_upper_bound, rollup_upper_bound \
             FROM usage_rollup_reconciliations_v1 WHERE id = $1",
        )
        .bind(GEMINI_RECONCILIATION_ID)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
    if status == "complete" {
        tx.rollback().await.map_err(map_sqlx_error)?;
        return Ok(None);
    }

    if status == "pending" {
        let has_event_work = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM request_events_v1 AS events \
             JOIN upstream_spec_v1 AS upstream ON upstream.id = events.upstream_id \
             WHERE upstream.kind IN ('gemini_api_key', 'gemini_oauth') \
               AND events.model LIKE 'models/%' \
               AND events.model NOT LIKE 'models/models/%' \
               AND events.model NOT LIKE 'models/tunedModels/%')",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let has_rollup_work = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM usage_rollups_v2 AS rollup \
             JOIN upstream_spec_v1 AS upstream ON upstream.id = rollup.upstream_id \
             WHERE upstream.kind IN ('gemini_api_key', 'gemini_oauth') \
               AND length(rollup.model) > 7 \
               AND rollup.model LIKE 'models\\_%' ESCAPE '\\' \
               AND rollup.model NOT LIKE 'models\\_models\\_%' ESCAPE '\\' \
               AND rollup.model NOT LIKE 'models\\_tunedModels\\_%' ESCAPE '\\' \
               AND NOT EXISTS ( \
                 SELECT 1 FROM usage_rollup_reconciliation_markers_v1 AS marker \
                 WHERE marker.resolution = rollup.resolution \
                   AND marker.bucket_start_unix_secs = rollup.bucket_start_unix_secs \
                   AND marker.principal_id = rollup.principal_id \
                   AND marker.upstream_id = rollup.upstream_id \
                   AND marker.marker_model = rollup.model \
               ))",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        let event_upper_bound = stable_event_upper_bound;
        let rollup_upper_bound = sqlx::query_scalar::<_, i64>(
            "SELECT COALESCE(FLOOR(EXTRACT(EPOCH FROM MAX(updated_at)) * 1000)::BIGINT, 0) \
             FROM usage_rollups_v2",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let has_nested_work = if !has_event_work && !has_rollup_work {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM request_events_v1 AS events \
                 JOIN upstream_spec_v1 AS upstream ON upstream.id = events.upstream_id \
                 WHERE upstream.kind IN ('gemini_api_key', 'gemini_oauth') \
                   AND events.seq <= $1 \
                   AND events.model LIKE 'models/models/%' \
                   AND events.model NOT LIKE 'models/models/tunedModels/%') \
                 OR EXISTS(SELECT 1 FROM usage_rollups_v2 AS rollup \
                 JOIN upstream_spec_v1 AS upstream ON upstream.id = rollup.upstream_id \
                 WHERE upstream.kind IN ('gemini_api_key', 'gemini_oauth') \
                   AND FLOOR(EXTRACT(EPOCH FROM rollup.updated_at) * 1000)::BIGINT <= $2 \
                   AND rollup.model LIKE 'models\\_models\\_%' ESCAPE '\\' \
                   AND rollup.model NOT LIKE 'models\\_models\\_tunedModels\\_%' ESCAPE '\\' \
                   AND NOT EXISTS ( \
                     SELECT 1 FROM usage_rollup_reconciliation_markers_v1 AS marker \
                     WHERE marker.resolution = rollup.resolution \
                       AND marker.bucket_start_unix_secs = rollup.bucket_start_unix_secs \
                       AND marker.principal_id = rollup.principal_id \
                       AND marker.upstream_id = rollup.upstream_id \
                       AND marker.marker_model = rollup.model \
                   ))",
            )
            .bind(event_upper_bound)
            .bind(rollup_upper_bound)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
        } else {
            false
        };
        let no_reconciliation_work = !has_event_work && !has_rollup_work && !has_nested_work;
        sqlx::query(
            "UPDATE usage_rollup_reconciliations_v1 \
             SET cursor = 0, event_upper_bound = $1, rollup_upper_bound = $2, \
                 status = CASE WHEN $3 THEN 'rewriting' \
                               WHEN $4 THEN 'rewriting' \
                               WHEN $5 THEN 'rewriting_nested' \
                               ELSE 'complete' END \
             WHERE id = $6",
        )
        .bind(event_upper_bound)
        .bind(rollup_upper_bound)
        .bind(has_event_work)
        .bind(has_rollup_work)
        .bind(has_nested_work)
        .bind(GEMINI_RECONCILIATION_ID)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        if !has_event_work && has_rollup_work {
            merge_stale_gemini_rollups(&mut tx, false, rollup_upper_bound).await?;
            let has_rollup_work = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM usage_rollups_v2 AS rollup \
                 JOIN upstream_spec_v1 AS upstream ON upstream.id = rollup.upstream_id \
                 WHERE upstream.kind IN ('gemini_api_key', 'gemini_oauth') \
                   AND FLOOR(EXTRACT(EPOCH FROM rollup.updated_at) * 1000)::BIGINT <= $1 \
                   AND length(rollup.model) > 7 \
                   AND rollup.model LIKE 'models\\_%' ESCAPE '\\' \
                   AND rollup.model NOT LIKE 'models\\_tunedModels\\_%' ESCAPE '\\' \
                   AND NOT EXISTS ( \
                     SELECT 1 FROM usage_rollup_reconciliation_markers_v1 AS marker \
                     WHERE marker.resolution = rollup.resolution \
                       AND marker.bucket_start_unix_secs = rollup.bucket_start_unix_secs \
                       AND marker.principal_id = rollup.principal_id \
                       AND marker.upstream_id = rollup.upstream_id \
                       AND marker.marker_model = rollup.model \
                   ))",
            )
            .bind(rollup_upper_bound)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
            if !has_rollup_work {
                sqlx::query(
                    "UPDATE usage_rollup_reconciliations_v1 SET status = 'rewriting_nested' \
                     WHERE id = $1",
                )
                .bind(GEMINI_RECONCILIATION_ID)
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
            }
        }
        if no_reconciliation_work {
            cleanup_gemini_reconciliation_markers(&mut tx).await?;
        }
        tx.commit().await.map_err(map_sqlx_error)?;
        if no_reconciliation_work {
            return Ok(None);
        }
        return Ok(Some(UsageRollupRun {
            processed_events: 0,
            updated_rollups: 0,
            checkpoint: None,
        }));
    }

    if status == "rewriting_nested" {
        let seqs = sqlx::query_scalar::<_, i64>(
            "SELECT events.seq \
             FROM request_events_v1 AS events \
             JOIN upstream_spec_v1 AS upstream ON upstream.id = events.upstream_id \
             WHERE upstream.kind IN ('gemini_api_key', 'gemini_oauth') \
               AND events.seq > $2 \
               AND events.seq <= $3 \
               AND events.model LIKE 'models/models/%' \
               AND events.model NOT LIKE 'models/models/tunedModels/%' \
             ORDER BY events.seq ASC LIMIT $1 \
             FOR UPDATE OF events",
        )
        .bind(ROLLUP_BATCH_LIMIT)
        .bind(event_cursor)
        .bind(event_upper_bound)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let nested_event_cursor = seqs.last().copied().unwrap_or(event_cursor);
        if !seqs.is_empty() {
            sqlx::query(
                "UPDATE request_events_v1 AS events \
                 SET model = substring(events.model FROM 8) \
                 WHERE events.seq = ANY($1) \
                   AND events.seq <= $2 \
                   AND events.model LIKE 'models/models/%' \
                   AND events.model NOT LIKE 'models/models/tunedModels/%'",
            )
            .bind(&seqs)
            .bind(event_upper_bound)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
            sqlx::query(
                "UPDATE usage_rollup_reconciliations_v1 SET cursor = $1 \
                 WHERE id = $2",
            )
            .bind(nested_event_cursor)
            .bind(GEMINI_RECONCILIATION_ID)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        }
        merge_stale_gemini_rollups(&mut tx, true, rollup_upper_bound).await?;
        let has_nested_work = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM request_events_v1 AS events \
             JOIN upstream_spec_v1 AS upstream ON upstream.id = events.upstream_id \
             WHERE upstream.kind IN ('gemini_api_key', 'gemini_oauth') \
               AND events.seq > $1 \
               AND events.seq <= $2 \
               AND events.model LIKE 'models/models/%' \
               AND events.model NOT LIKE 'models/models/tunedModels/%') \
             OR EXISTS(SELECT 1 FROM usage_rollups_v2 AS rollup \
             JOIN upstream_spec_v1 AS upstream ON upstream.id = rollup.upstream_id \
             WHERE upstream.kind IN ('gemini_api_key', 'gemini_oauth') \
               AND FLOOR(EXTRACT(EPOCH FROM rollup.updated_at) * 1000)::BIGINT <= $3 \
               AND rollup.model LIKE 'models\\_models\\_%' ESCAPE '\\' \
               AND rollup.model NOT LIKE 'models\\_models\\_tunedModels\\_%' ESCAPE '\\' \
               AND NOT EXISTS ( \
                 SELECT 1 FROM usage_rollup_reconciliation_markers_v1 AS marker \
                 WHERE marker.resolution = rollup.resolution \
                   AND marker.bucket_start_unix_secs = rollup.bucket_start_unix_secs \
                   AND marker.principal_id = rollup.principal_id \
                   AND marker.upstream_id = rollup.upstream_id \
                   AND marker.marker_model = rollup.model \
               ))",
        )
        .bind(nested_event_cursor)
        .bind(event_upper_bound)
        .bind(rollup_upper_bound)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        if !has_nested_work {
            cleanup_gemini_reconciliation_markers(&mut tx).await?;
            sqlx::query(
                "UPDATE usage_rollup_reconciliations_v1 SET status = 'complete' \
                 WHERE id = $1",
            )
            .bind(GEMINI_RECONCILIATION_ID)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        }
        tx.commit().await.map_err(map_sqlx_error)?;
        return Ok(Some(UsageRollupRun {
            processed_events: 0,
            updated_rollups: 0,
            checkpoint: None,
        }));
    }

    let seqs = sqlx::query_scalar::<_, i64>(
        "SELECT events.seq \
         FROM request_events_v1 AS events \
         JOIN upstream_spec_v1 AS upstream ON upstream.id = events.upstream_id \
         WHERE upstream.kind IN ('gemini_api_key', 'gemini_oauth') \
           AND events.seq <= $2 \
           AND events.model LIKE 'models/%' \
           AND events.model NOT LIKE 'models/models/%' \
           AND events.model NOT LIKE 'models/tunedModels/%' \
         ORDER BY events.seq ASC LIMIT $1 \
         FOR UPDATE OF events",
    )
    .bind(ROLLUP_BATCH_LIMIT)
    .bind(event_upper_bound)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;
    if seqs.is_empty() {
        merge_stale_gemini_rollups(&mut tx, false, rollup_upper_bound).await?;
    } else {
        sqlx::query(
            "UPDATE request_events_v1 AS events \
             SET model = substring(events.model FROM 8) \
             WHERE events.seq = ANY($1) \
               AND events.seq <= $2 \
               AND events.model LIKE 'models/%' \
               AND events.model NOT LIKE 'models/models/%' \
               AND events.model NOT LIKE 'models/tunedModels/%' \
               AND EXISTS ( \
                 SELECT 1 FROM upstream_spec_v1 AS upstream \
                 WHERE upstream.id = events.upstream_id \
                   AND upstream.kind IN ('gemini_api_key', 'gemini_oauth') \
               )",
        )
        .bind(&seqs)
        .bind(event_upper_bound)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        merge_stale_gemini_rollups(&mut tx, false, rollup_upper_bound).await?;
    }
    let has_event_work = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM request_events_v1 AS events \
         JOIN upstream_spec_v1 AS upstream ON upstream.id = events.upstream_id \
         WHERE upstream.kind IN ('gemini_api_key', 'gemini_oauth') \
           AND events.seq <= $1 \
           AND events.model LIKE 'models/%' \
           AND events.model NOT LIKE 'models/models/%' \
           AND events.model NOT LIKE 'models/tunedModels/%')",
    )
    .bind(event_upper_bound)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;
    let has_rollup_work = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM usage_rollups_v2 AS rollup \
         JOIN upstream_spec_v1 AS upstream ON upstream.id = rollup.upstream_id \
         WHERE upstream.kind IN ('gemini_api_key', 'gemini_oauth') \
           AND FLOOR(EXTRACT(EPOCH FROM rollup.updated_at) * 1000)::BIGINT <= $1 \
           AND length(rollup.model) > 7 \
           AND rollup.model LIKE 'models\\_%' ESCAPE '\\' \
           AND rollup.model NOT LIKE 'models\\_models\\_%' ESCAPE '\\' \
           AND rollup.model NOT LIKE 'models\\_tunedModels\\_%' ESCAPE '\\' \
           AND NOT EXISTS ( \
             SELECT 1 FROM usage_rollup_reconciliation_markers_v1 AS marker \
             WHERE marker.resolution = rollup.resolution \
               AND marker.bucket_start_unix_secs = rollup.bucket_start_unix_secs \
               AND marker.principal_id = rollup.principal_id \
               AND marker.upstream_id = rollup.upstream_id \
               AND marker.marker_model = rollup.model \
           ))",
    )
    .bind(rollup_upper_bound)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;
    if !has_event_work && !has_rollup_work {
        sqlx::query(
            "UPDATE usage_rollup_reconciliations_v1 SET status = 'rewriting_nested' \
             WHERE id = $1",
        )
        .bind(GEMINI_RECONCILIATION_ID)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
    }
    tx.commit().await.map_err(map_sqlx_error)?;
    Ok(Some(UsageRollupRun {
        processed_events: 0,
        updated_rollups: 0,
        checkpoint: None,
    }))
}

async fn rollup_usage_once_inner(storage: &PostgresStorage) -> StorageResult<UsageRollupRun> {
    if let Some(run) = reconcile_gemini_model_identity(storage).await? {
        return Ok(run);
    }
    let foreign = super::request_events::foreign_xids(storage).await?;
    let mut tx = storage.pool.begin().await.map_err(map_sqlx_error)?;

    let locked = sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock($1)")
        .bind(USAGE_ROLLUP_LOCK_KEY)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

    if !locked {
        let checkpoint = sqlx::query_scalar::<_, i64>(
            "SELECT value FROM usage_rollup_checkpoints_v1 WHERE id = $1",
        )
        .bind(CHECKPOINT_ID)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .unwrap_or(0);
        tx.rollback().await.map_err(map_sqlx_error)?;
        return Ok(UsageRollupRun {
            processed_events: 0,
            updated_rollups: 0,
            checkpoint: Some(i64_to_u64(checkpoint, "usage rollup checkpoint")?),
        });
    }

    let (previous_seq, previous_xid) = sqlx::query_as::<_, (i64, String)>(
        "SELECT value, value_xid::text FROM usage_rollup_checkpoints_v1 WHERE id = $1",
    )
    .bind(CHECKPOINT_ID)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx_error)?
    .unwrap_or_else(|| (0, "0".to_owned()));
    let upper_checkpoint = sqlx::query_as::<_, (i64, String)>(
        "SELECT value, value_xid::text FROM usage_rollup_checkpoints_v1 WHERE id = $1",
    )
    .bind(COST_BACKFILL_UPPER_ID)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;
    let cursor_checkpoint = sqlx::query_as::<_, (i64, String)>(
        "SELECT value, value_xid::text FROM usage_rollup_checkpoints_v1 WHERE id = $1",
    )
    .bind(COST_BACKFILL_CURSOR_ID)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;
    let (upper_seq, upper_xid, backfill_seq, backfill_xid) =
        if let Some((upper_seq, upper_xid)) = upper_checkpoint {
            let (backfill_seq, backfill_xid) = cursor_checkpoint.unwrap_or((0, "0".to_owned()));
            (upper_seq, upper_xid, backfill_seq, backfill_xid)
        } else {
            sqlx::query(
                "INSERT INTO usage_rollup_checkpoints_v1 (id, value, value_xid) \
                 VALUES ($1, $2, $3::xid8), ($4, $5, $6::xid8) \
                 ON CONFLICT (id) DO NOTHING",
            )
            .bind(COST_BACKFILL_UPPER_ID)
            .bind(previous_seq)
            .bind(&previous_xid)
            .bind(COST_BACKFILL_CURSOR_ID)
            .bind(0_i64)
            .bind("0")
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
            (previous_seq, previous_xid.clone(), 0, "0".to_owned())
        };
    let backfill_has_work = (upper_seq > 0 || upper_xid != "0")
        && (backfill_xid.as_str(), backfill_seq) != (upper_xid.as_str(), upper_seq);
    // Page by the composite (tx_id, seq) cursor below the event horizon,
    // never by seq alone: a lower seq can COMMIT after a higher seq (BIGSERIAL is
    // assigned at INSERT, visible at COMMIT), so a seq high-water-mark would skip
    // it forever. The horizon never advances past an in-flight txn, so tx_id order does not.
    let rows = sqlx::query(concat!(
        "SELECT seq, tx_id::text AS tx_id_text, EXTRACT(EPOCH FROM ts)::bigint AS ts_secs, \
          source_kind, event_kind, list_ts_ms, principal_id, upstream_id, upstream_name, model, \
          list_status, input_tokens, tool_use_prompt_tokens, output_tokens, cache_creation_input_tokens, \
          cache_read_input_tokens, cache_write_input_tokens, cache_write_input_tokens_30m, \
          cache_write_input_tokens_12h, list_cost_usd_micros, list_cost_input_micros, \
          list_cost_output_micros, list_cost_cache_creation_5m_micros, list_cost_cache_creation_1h_micros, \
          list_cost_cache_read_micros, list_cost_cache_write_30m_micros, list_cost_cache_write_12h_micros, \
          duration_ms, proxy_setup_ms, shape_ms, sign_ms, upstream_ttfb_ms, upstream_body_ms, error_code \
          FROM request_events_v1 \
          WHERE (tx_id, seq) > ($2::xid8, $3) \
            AND tx_id < ",
        super::request_events::event_horizon!(),
        " ORDER BY tx_id ASC, seq ASC LIMIT $4",
    ))
    .bind(foreign)
    .bind(&previous_xid)
    .bind(previous_seq)
    .bind(ROLLUP_BATCH_LIMIT)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;

    let upstreams = if rows.is_empty() && !backfill_has_work {
        HashMap::new()
    } else {
        load_upstream_identities(&mut tx).await?
    };
    // Rows arrive in (tx_id, seq) order, so the final row is the new cursor.
    let mut cursor_seq = previous_seq;
    let mut cursor_xid = previous_xid;
    let mut deltas: BTreeMap<RollupKey, RollupDelta> = BTreeMap::new();
    let mut overview_excluded_error_deltas: BTreeMap<(UsageRollupResolution, u64, Uuid), u64> =
        BTreeMap::new();
    for row in &rows {
        let seq = row.try_get::<i64, _>("seq").map_err(map_sqlx_error)?;
        let tx_id_text: String = row.try_get("tx_id_text").map_err(map_sqlx_error)?;
        let event = RequestEvent {
            ts: i64_to_u64(
                row.try_get("ts_secs").map_err(map_sqlx_error)?,
                "request event ts",
            )?,
            source_kind: row.try_get("source_kind").map_err(map_sqlx_error)?,
            event_kind: row
                .try_get::<Option<String>, _>("event_kind")
                .map_err(map_sqlx_error)?
                .as_deref()
                .map(super::request_event_list_sql::parse_event_kind)
                .transpose()?,
            ts_ms: row
                .try_get::<Option<i64>, _>("list_ts_ms")
                .map_err(map_sqlx_error)?
                .map(|value| i64_to_u64(value, "request event ts_ms"))
                .transpose()?,
            principal_id: row.try_get("principal_id").map_err(map_sqlx_error)?,
            upstream_id: row.try_get("upstream_id").map_err(map_sqlx_error)?,
            upstream_name: row.try_get("upstream_name").map_err(map_sqlx_error)?,
            model: row.try_get("model").map_err(map_sqlx_error)?,
            status: u16::try_from(
                row.try_get::<Option<i32>, _>("list_status")
                    .map_err(map_sqlx_error)?
                    .ok_or_else(|| StorageError::Corrupted {
                        message: "request event status missing".to_owned(),
                    })?,
            )
            .map_err(|_| StorageError::Corrupted {
                message: "request event status out of range".to_owned(),
            })?,
            input_tokens: row
                .try_get::<Option<i64>, _>("input_tokens")
                .map_err(map_sqlx_error)?
                .map(|value| i64_to_u64(value, "request event input_tokens"))
                .transpose()?,
            tool_use_prompt_tokens: row
                .try_get::<Option<i64>, _>("tool_use_prompt_tokens")
                .map_err(map_sqlx_error)?
                .map(|value| i64_to_u64(value, "request event tool_use_prompt_tokens"))
                .transpose()?,
            output_tokens: row
                .try_get::<Option<i64>, _>("output_tokens")
                .map_err(map_sqlx_error)?
                .map(|value| i64_to_u64(value, "request event output_tokens"))
                .transpose()?,
            cache_creation_input_tokens: row
                .try_get::<Option<i64>, _>("cache_creation_input_tokens")
                .map_err(map_sqlx_error)?
                .map(|value| i64_to_u64(value, "request event cache_creation_input_tokens"))
                .transpose()?,
            cache_read_input_tokens: row
                .try_get::<Option<i64>, _>("cache_read_input_tokens")
                .map_err(map_sqlx_error)?
                .map(|value| i64_to_u64(value, "request event cache_read_input_tokens"))
                .transpose()?,
            cache_write_input_tokens: row
                .try_get::<Option<i64>, _>("cache_write_input_tokens")
                .map_err(map_sqlx_error)?
                .map(|value| i64_to_u64(value, "request event cache_write_input_tokens"))
                .transpose()?,
            cache_write_input_tokens_30m: row
                .try_get::<Option<i64>, _>("cache_write_input_tokens_30m")
                .map_err(map_sqlx_error)?
                .map(|value| i64_to_u64(value, "request event cache_write_input_tokens_30m"))
                .transpose()?,
            cache_write_input_tokens_12h: row
                .try_get::<Option<i64>, _>("cache_write_input_tokens_12h")
                .map_err(map_sqlx_error)?
                .map(|value| i64_to_u64(value, "request event cache_write_input_tokens_12h"))
                .transpose()?,
            cost_usd_micros: row
                .try_get("list_cost_usd_micros")
                .map_err(map_sqlx_error)?,
            cost_input_micros: row
                .try_get("list_cost_input_micros")
                .map_err(map_sqlx_error)?,
            cost_output_micros: row
                .try_get("list_cost_output_micros")
                .map_err(map_sqlx_error)?,
            cost_cache_creation_5m_micros: row
                .try_get("list_cost_cache_creation_5m_micros")
                .map_err(map_sqlx_error)?,
            cost_cache_creation_1h_micros: row
                .try_get("list_cost_cache_creation_1h_micros")
                .map_err(map_sqlx_error)?,
            cost_cache_read_micros: row
                .try_get("list_cost_cache_read_micros")
                .map_err(map_sqlx_error)?,
            cost_cache_write_30m_micros: row
                .try_get("list_cost_cache_write_30m_micros")
                .map_err(map_sqlx_error)?,
            cost_cache_write_12h_micros: row
                .try_get("list_cost_cache_write_12h_micros")
                .map_err(map_sqlx_error)?,
            duration_ms: i64_to_u64(
                row.try_get("duration_ms").map_err(map_sqlx_error)?,
                "request event duration_ms",
            )?,
            proxy_setup_ms: row
                .try_get::<Option<i64>, _>("proxy_setup_ms")
                .map_err(map_sqlx_error)?
                .map(|value| i64_to_u64(value, "request event proxy_setup_ms"))
                .transpose()?,
            shape_ms: row
                .try_get::<Option<i64>, _>("shape_ms")
                .map_err(map_sqlx_error)?
                .map(|value| i64_to_u64(value, "request event shape_ms"))
                .transpose()?,
            sign_ms: row
                .try_get::<Option<i64>, _>("sign_ms")
                .map_err(map_sqlx_error)?
                .map(|value| i64_to_u64(value, "request event sign_ms"))
                .transpose()?,
            upstream_ttfb_ms: row
                .try_get::<Option<i64>, _>("upstream_ttfb_ms")
                .map_err(map_sqlx_error)?
                .map(|value| i64_to_u64(value, "request event upstream_ttfb_ms"))
                .transpose()?,
            upstream_body_ms: row
                .try_get::<Option<i64>, _>("upstream_body_ms")
                .map_err(map_sqlx_error)?
                .map(|value| i64_to_u64(value, "request event upstream_body_ms"))
                .transpose()?,
            error_code: row.try_get("error_code").map_err(map_sqlx_error)?,
            ..RequestEvent::default()
        };
        let upstream = resolve_upstream_identity(&event, event.upstream_id, &upstreams);

        cursor_seq = seq;
        cursor_xid = tx_id_text;
        for resolution in [UsageRollupResolution::Minute, UsageRollupResolution::Hour] {
            let key = RollupKey {
                resolution,
                bucket_start: bucket_start(resolution, event_ts_secs(&event)),
                principal: normalize_usage_rollup_dimension(event.principal_id.as_deref()),
                upstream_id: upstream.id,
                model: normalize_usage_rollup_dimension(event.model.as_deref()),
            };
            let upstream_name = normalize_usage_rollup_dimension(Some(&upstream.name));
            if is_overview_excluded_status(event.status) {
                let count = overview_excluded_error_deltas
                    .entry((resolution, key.bucket_start, key.upstream_id))
                    .or_default();
                *count = count.saturating_add(1);
            }
            let entry = deltas.entry(key).or_default();
            entry.upstream_name = upstream_name;
            entry.add_event(&event);
        }
    }

    let mut backfill_deltas: BTreeMap<RollupKey, RollupDelta> = BTreeMap::new();
    let mut backfill_cursor_seq = backfill_seq;
    let mut backfill_cursor_xid = backfill_xid.clone();
    let backfill_rows = if backfill_has_work {
        sqlx::query(
            "SELECT seq, tx_id::text AS tx_id_text, EXTRACT(EPOCH FROM ts)::bigint AS ts_secs, \
             list_ts_ms, principal_id, upstream_id, upstream_name, model, \
             list_cost_input_micros, list_cost_output_micros, \
             list_cost_cache_creation_5m_micros, list_cost_cache_creation_1h_micros, \
             list_cost_cache_read_micros, list_cost_cache_write_30m_micros, \
             list_cost_cache_write_12h_micros \
             FROM request_events_v1 \
             WHERE (tx_id, seq) > ($1::xid8, $2) \
               AND (tx_id, seq) <= ($3::xid8, $4) \
             ORDER BY tx_id ASC, seq ASC LIMIT $5",
        )
        .bind(&backfill_xid)
        .bind(backfill_seq)
        .bind(&upper_xid)
        .bind(upper_seq)
        .bind(ROLLUP_BATCH_LIMIT)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
    } else {
        Vec::new()
    };
    for row in &backfill_rows {
        let event = RequestEvent {
            ts: i64_to_u64(
                row.try_get("ts_secs").map_err(map_sqlx_error)?,
                "request event ts",
            )?,
            ts_ms: row
                .try_get::<Option<i64>, _>("list_ts_ms")
                .map_err(map_sqlx_error)?
                .map(|value| i64_to_u64(value, "request event ts_ms"))
                .transpose()?,
            principal_id: row.try_get("principal_id").map_err(map_sqlx_error)?,
            upstream_id: row.try_get("upstream_id").map_err(map_sqlx_error)?,
            upstream_name: row.try_get("upstream_name").map_err(map_sqlx_error)?,
            model: row.try_get("model").map_err(map_sqlx_error)?,
            cost_input_micros: row
                .try_get("list_cost_input_micros")
                .map_err(map_sqlx_error)?,
            cost_output_micros: row
                .try_get("list_cost_output_micros")
                .map_err(map_sqlx_error)?,
            cost_cache_creation_5m_micros: row
                .try_get("list_cost_cache_creation_5m_micros")
                .map_err(map_sqlx_error)?,
            cost_cache_creation_1h_micros: row
                .try_get("list_cost_cache_creation_1h_micros")
                .map_err(map_sqlx_error)?,
            cost_cache_read_micros: row
                .try_get("list_cost_cache_read_micros")
                .map_err(map_sqlx_error)?,
            cost_cache_write_30m_micros: row
                .try_get("list_cost_cache_write_30m_micros")
                .map_err(map_sqlx_error)?,
            cost_cache_write_12h_micros: row
                .try_get("list_cost_cache_write_12h_micros")
                .map_err(map_sqlx_error)?,
            ..RequestEvent::default()
        };
        let upstream = resolve_upstream_identity(&event, event.upstream_id, &upstreams);
        for resolution in [UsageRollupResolution::Minute, UsageRollupResolution::Hour] {
            let key = RollupKey {
                resolution,
                bucket_start: bucket_start(resolution, event_ts_secs(&event)),
                principal: normalize_usage_rollup_dimension(event.principal_id.as_deref()),
                upstream_id: upstream.id,
                model: normalize_usage_rollup_dimension(event.model.as_deref()),
            };
            backfill_deltas
                .entry(key)
                .or_default()
                .add_cost_components(&event);
        }
        backfill_cursor_seq = row.try_get("seq").map_err(map_sqlx_error)?;
        backfill_cursor_xid = row.try_get("tx_id_text").map_err(map_sqlx_error)?;
    }
    if backfill_has_work && backfill_rows.len() < ROLLUP_BATCH_LIMIT as usize {
        backfill_cursor_seq = upper_seq;
        backfill_cursor_xid = upper_xid.clone();
    }

    let updated_rollups =
        u64::try_from(deltas.len() + backfill_deltas.len()).map_err(|_| StorageError::Fatal {
            message: "usage rollup aggregate count cannot be represented as u64".to_owned(),
        })?;

    let backfill_entries: Vec<(RollupKey, RollupDelta)> = backfill_deltas
        .into_iter()
        .filter(|(_, delta)| delta.cost_components_event_count > 0)
        .collect();
    if !backfill_entries.is_empty() {
        let mut resolutions = Vec::with_capacity(backfill_entries.len());
        let mut bucket_starts = Vec::with_capacity(backfill_entries.len());
        let mut principals = Vec::with_capacity(backfill_entries.len());
        let mut upstream_ids = Vec::with_capacity(backfill_entries.len());
        let mut models = Vec::with_capacity(backfill_entries.len());
        let mut cost_inputs = Vec::with_capacity(backfill_entries.len());
        let mut cost_outputs = Vec::with_capacity(backfill_entries.len());
        let mut cost_c5m = Vec::with_capacity(backfill_entries.len());
        let mut cost_c1h = Vec::with_capacity(backfill_entries.len());
        let mut cost_cr = Vec::with_capacity(backfill_entries.len());
        let mut cost_cw30m = Vec::with_capacity(backfill_entries.len());
        let mut cost_cw12h = Vec::with_capacity(backfill_entries.len());
        let mut cost_counts = Vec::with_capacity(backfill_entries.len());

        for (key, delta) in backfill_entries {
            resolutions.push(key.resolution.as_str().to_owned());
            bucket_starts.push(u64_to_i64(
                key.bucket_start,
                "backfill rollup bucket_start",
            )?);
            principals.push(key.principal);
            upstream_ids.push(key.upstream_id);
            models.push(key.model);
            cost_inputs.push(u64_to_i64(
                delta.cost_input_micros,
                "backfill cost_input_micros",
            )?);
            cost_outputs.push(u64_to_i64(
                delta.cost_output_micros,
                "backfill cost_output_micros",
            )?);
            cost_c5m.push(u64_to_i64(
                delta.cost_cache_creation_5m_micros,
                "backfill cost_cache_creation_5m_micros",
            )?);
            cost_c1h.push(u64_to_i64(
                delta.cost_cache_creation_1h_micros,
                "backfill cost_cache_creation_1h_micros",
            )?);
            cost_cr.push(u64_to_i64(
                delta.cost_cache_read_micros,
                "backfill cost_cache_read_micros",
            )?);
            cost_cw30m.push(u64_to_i64(
                delta.cost_cache_write_30m_micros,
                "backfill cost_cache_write_30m_micros",
            )?);
            cost_cw12h.push(u64_to_i64(
                delta.cost_cache_write_12h_micros,
                "backfill cost_cache_write_12h_micros",
            )?);
            cost_counts.push(u64_to_i64(
                delta.cost_components_event_count,
                "backfill cost_components_event_count",
            )?);
        }

        sqlx::query(
            "UPDATE usage_rollups_v2 AS u \
             SET cost_input_micros = u.cost_input_micros + v.cost_input_micros, \
                 cost_output_micros = u.cost_output_micros + v.cost_output_micros, \
                 cost_cache_creation_5m_micros = u.cost_cache_creation_5m_micros + v.cost_cache_creation_5m_micros, \
                 cost_cache_creation_1h_micros = u.cost_cache_creation_1h_micros + v.cost_cache_creation_1h_micros, \
                 cost_cache_read_micros = u.cost_cache_read_micros + v.cost_cache_read_micros, \
                 cost_cache_write_30m_micros = u.cost_cache_write_30m_micros + v.cost_cache_write_30m_micros, \
                 cost_cache_write_12h_micros = u.cost_cache_write_12h_micros + v.cost_cache_write_12h_micros, \
                 cost_components_event_count = u.cost_components_event_count + v.cost_components_event_count, \
                 updated_at = NOW() \
             FROM UNNEST($1::bigint[], $2::bigint[], $3::bigint[], $4::bigint[], $5::bigint[], $6::bigint[], $7::bigint[], $8::bigint[], $9::text[], $10::bigint[], $11::text[], $12::uuid[], $13::text[]) \
               AS v(cost_input_micros, cost_output_micros, cost_cache_creation_5m_micros, cost_cache_creation_1h_micros, cost_cache_read_micros, cost_cache_write_30m_micros, cost_cache_write_12h_micros, cost_components_event_count, resolution, bucket_start_unix_secs, principal_id, upstream_id, model) \
             WHERE u.resolution = v.resolution AND u.bucket_start_unix_secs = v.bucket_start_unix_secs AND u.principal_id = v.principal_id \
               AND u.upstream_id = v.upstream_id AND u.model = v.model",
        )
        .bind(&cost_inputs)
        .bind(&cost_outputs)
        .bind(&cost_c5m)
        .bind(&cost_c1h)
        .bind(&cost_cr)
        .bind(&cost_cw30m)
        .bind(&cost_cw12h)
        .bind(&cost_counts)
        .bind(&resolutions)
        .bind(&bucket_starts)
        .bind(&principals)
        .bind(&upstream_ids)
        .bind(&models)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
    }

    if !deltas.is_empty() {
        let count = deltas.len();
        let mut resolutions = Vec::with_capacity(count);
        let mut bucket_starts = Vec::with_capacity(count);
        let mut principals = Vec::with_capacity(count);
        let mut upstream_ids = Vec::with_capacity(count);
        let mut upstream_names = Vec::with_capacity(count);
        let mut models = Vec::with_capacity(count);
        let mut request_counts = Vec::with_capacity(count);
        let mut input_tokens = Vec::with_capacity(count);
        let mut output_tokens = Vec::with_capacity(count);
        let mut cache_creation_input_tokens = Vec::with_capacity(count);
        let mut cache_read_input_tokens = Vec::with_capacity(count);
        let mut error_counts = Vec::with_capacity(count);
        let mut latency_counts = Vec::with_capacity(count);
        let mut latency_ms_sums = Vec::with_capacity(count);
        let mut latency_ms_mins = Vec::with_capacity(count);
        let mut latency_ms_maxs = Vec::with_capacity(count);
        let mut proxy_setup_ms_counts = Vec::with_capacity(count);
        let mut proxy_setup_ms_sums = Vec::with_capacity(count);
        let mut shape_ms_counts = Vec::with_capacity(count);
        let mut shape_ms_sums = Vec::with_capacity(count);
        let mut sign_ms_counts = Vec::with_capacity(count);
        let mut sign_ms_sums = Vec::with_capacity(count);
        let mut upstream_ttfb_ms_counts = Vec::with_capacity(count);
        let mut upstream_ttfb_ms_sums = Vec::with_capacity(count);
        let mut upstream_body_ms_counts = Vec::with_capacity(count);
        let mut upstream_body_ms_sums = Vec::with_capacity(count);
        let mut virtual_cost_micros = Vec::with_capacity(count);
        let mut cost_input_micros = Vec::with_capacity(count);
        let mut cost_output_micros = Vec::with_capacity(count);
        let mut cost_c5m = Vec::with_capacity(count);
        let mut cost_c1h = Vec::with_capacity(count);
        let mut cost_cr = Vec::with_capacity(count);
        let mut cost_cw30m = Vec::with_capacity(count);
        let mut cost_cw12h = Vec::with_capacity(count);
        let mut cost_components_event_counts = Vec::with_capacity(count);
        let mut cache_write_input_tokens = Vec::with_capacity(count);
        let mut cache_write_input_tokens_30m = Vec::with_capacity(count);
        let mut cache_write_input_tokens_12h = Vec::with_capacity(count);
        let mut priced_event_counts = Vec::with_capacity(count);
        let mut unpriced_event_counts = Vec::with_capacity(count);
        let mut unmetered_event_counts = Vec::with_capacity(count);
        let mut effective_cw_tokens = Vec::with_capacity(count);

        for (key, delta) in deltas {
            resolutions.push(key.resolution.as_str().to_owned());
            bucket_starts.push(u64_to_i64(key.bucket_start, "usage rollup bucket_start")?);
            principals.push(key.principal);
            upstream_ids.push(key.upstream_id);
            upstream_names.push(delta.upstream_name);
            models.push(key.model);
            request_counts.push(u64_to_i64(delta.request_count, "rollup request_count")?);
            input_tokens.push(u64_to_i64(delta.input_tokens, "rollup input_tokens")?);
            output_tokens.push(u64_to_i64(delta.output_tokens, "rollup output_tokens")?);
            cache_creation_input_tokens.push(u64_to_i64(
                delta.cache_creation_input_tokens,
                "rollup cache_creation_input_tokens",
            )?);
            cache_read_input_tokens.push(u64_to_i64(
                delta.cache_read_input_tokens,
                "rollup cache_read_input_tokens",
            )?);
            error_counts.push(u64_to_i64(delta.error_count, "rollup error_count")?);
            latency_counts.push(u64_to_i64(delta.latency_count, "rollup latency_count")?);
            latency_ms_sums.push(u64_to_i64(delta.latency_ms_sum, "rollup latency_ms_sum")?);
            latency_ms_mins.push(option_u64_to_i64(
                delta.latency_ms_min,
                "rollup latency_ms_min",
            )?);
            latency_ms_maxs.push(option_u64_to_i64(
                delta.latency_ms_max,
                "rollup latency_ms_max",
            )?);
            proxy_setup_ms_counts.push(u64_to_i64(
                delta.proxy_setup_ms_count,
                "rollup proxy_setup_ms_count",
            )?);
            proxy_setup_ms_sums.push(u64_to_i64(
                delta.proxy_setup_ms_sum,
                "rollup proxy_setup_ms_sum",
            )?);
            shape_ms_counts.push(u64_to_i64(delta.shape_ms_count, "rollup shape_ms_count")?);
            shape_ms_sums.push(u64_to_i64(delta.shape_ms_sum, "rollup shape_ms_sum")?);
            sign_ms_counts.push(u64_to_i64(delta.sign_ms_count, "rollup sign_ms_count")?);
            sign_ms_sums.push(u64_to_i64(delta.sign_ms_sum, "rollup sign_ms_sum")?);
            upstream_ttfb_ms_counts.push(u64_to_i64(
                delta.upstream_ttfb_ms_count,
                "rollup upstream_ttfb_ms_count",
            )?);
            upstream_ttfb_ms_sums.push(u64_to_i64(
                delta.upstream_ttfb_ms_sum,
                "rollup upstream_ttfb_ms_sum",
            )?);
            upstream_body_ms_counts.push(u64_to_i64(
                delta.upstream_body_ms_count,
                "rollup upstream_body_ms_count",
            )?);
            upstream_body_ms_sums.push(u64_to_i64(
                delta.upstream_body_ms_sum,
                "rollup upstream_body_ms_sum",
            )?);
            virtual_cost_micros.push(u64_to_i64(
                delta.virtual_cost_micros,
                "rollup virtual_cost_micros",
            )?);
            cost_input_micros.push(u64_to_i64(
                delta.cost_input_micros,
                "rollup cost_input_micros",
            )?);
            cost_output_micros.push(u64_to_i64(
                delta.cost_output_micros,
                "rollup cost_output_micros",
            )?);
            cost_c5m.push(u64_to_i64(
                delta.cost_cache_creation_5m_micros,
                "rollup cost_cache_creation_5m_micros",
            )?);
            cost_c1h.push(u64_to_i64(
                delta.cost_cache_creation_1h_micros,
                "rollup cost_cache_creation_1h_micros",
            )?);
            cost_cr.push(u64_to_i64(
                delta.cost_cache_read_micros,
                "rollup cost_cache_read_micros",
            )?);
            cost_cw30m.push(u64_to_i64(
                delta.cost_cache_write_30m_micros,
                "rollup cost_cache_write_30m_micros",
            )?);
            cost_cw12h.push(u64_to_i64(
                delta.cost_cache_write_12h_micros,
                "rollup cost_cache_write_12h_micros",
            )?);
            cost_components_event_counts.push(u64_to_i64(
                delta.cost_components_event_count,
                "rollup cost_components_event_count",
            )?);
            cache_write_input_tokens.push(option_u64_to_i64(
                delta.cache_write_input_tokens,
                "rollup cache_write_input_tokens",
            )?);
            cache_write_input_tokens_30m.push(option_u64_to_i64(
                delta.cache_write_input_tokens_30m,
                "rollup cache_write_input_tokens_30m",
            )?);
            cache_write_input_tokens_12h.push(option_u64_to_i64(
                delta.cache_write_input_tokens_12h,
                "rollup cache_write_input_tokens_12h",
            )?);
            priced_event_counts.push(u64_to_i64(
                delta.priced_event_count,
                "rollup priced_event_count",
            )?);
            unpriced_event_counts.push(u64_to_i64(
                delta.unpriced_event_count,
                "rollup unpriced_event_count",
            )?);
            unmetered_event_counts.push(u64_to_i64(
                delta.unmetered_event_count,
                "rollup unmetered_event_count",
            )?);
            effective_cw_tokens.push(u64_to_i64(
                delta.effective_cache_write_input_tokens,
                "rollup effective_cache_write_input_tokens",
            )?);
        }

        sqlx::query(
            "INSERT INTO usage_rollups_v2 \
              (resolution, bucket_start_unix_secs, principal_id, upstream_id, upstream_name, model, \
               request_count, input_tokens, output_tokens, cache_creation_input_tokens, \
               cache_read_input_tokens, error_count, latency_count, latency_ms_sum, \
               latency_ms_min, latency_ms_max, proxy_setup_ms_count, proxy_setup_ms_sum, \
               shape_ms_count, shape_ms_sum, sign_ms_count, sign_ms_sum, \
               upstream_ttfb_ms_count, upstream_ttfb_ms_sum, upstream_body_ms_count, \
               upstream_body_ms_sum, virtual_cost_micros, cost_input_micros, cost_output_micros, \
               cost_cache_creation_5m_micros, cost_cache_creation_1h_micros, cost_cache_read_micros, \
               cost_cache_write_30m_micros, cost_cache_write_12h_micros, \
               cost_components_event_count, cache_write_input_tokens, cache_write_input_tokens_30m, \
               cache_write_input_tokens_12h, priced_event_count, unpriced_event_count, unmetered_event_count, effective_cache_write_input_tokens, updated_at) \
              SELECT v.*, NOW() \
              FROM UNNEST($1::text[], $2::bigint[], $3::text[], $4::uuid[], $5::text[], $6::text[], \
                          $7::bigint[], $8::bigint[], $9::bigint[], $10::bigint[], $11::bigint[], $12::bigint[], \
                          $13::bigint[], $14::bigint[], $15::bigint[], $16::bigint[], $17::bigint[], $18::bigint[], \
                          $19::bigint[], $20::bigint[], $21::bigint[], $22::bigint[], $23::bigint[], $24::bigint[], \
                          $25::bigint[], $26::bigint[], $27::bigint[], $28::bigint[], $29::bigint[], $30::bigint[], \
                          $31::bigint[], $32::bigint[], $33::bigint[], $34::bigint[], $35::bigint[], $36::bigint[], \
                          $37::bigint[], $38::bigint[], $39::bigint[], $40::bigint[], $41::bigint[], $42::bigint[]) \
                AS v(resolution, bucket_start_unix_secs, principal_id, upstream_id, upstream_name, model, \
                     request_count, input_tokens, output_tokens, cache_creation_input_tokens, \
                     cache_read_input_tokens, error_count, latency_count, latency_ms_sum, \
                     latency_ms_min, latency_ms_max, proxy_setup_ms_count, proxy_setup_ms_sum, \
                     shape_ms_count, shape_ms_sum, sign_ms_count, sign_ms_sum, \
                     upstream_ttfb_ms_count, upstream_ttfb_ms_sum, upstream_body_ms_count, \
                     upstream_body_ms_sum, virtual_cost_micros, cost_input_micros, cost_output_micros, \
                     cost_cache_creation_5m_micros, cost_cache_creation_1h_micros, cost_cache_read_micros, \
                     cost_cache_write_30m_micros, cost_cache_write_12h_micros, \
                     cost_components_event_count, cache_write_input_tokens, cache_write_input_tokens_30m, \
                     cache_write_input_tokens_12h, priced_event_count, unpriced_event_count, unmetered_event_count, effective_cache_write_input_tokens) \
              ON CONFLICT (resolution, bucket_start_unix_secs, principal_id, upstream_id, model) DO UPDATE \
              SET upstream_name = EXCLUDED.upstream_name, \
                  request_count = usage_rollups_v2.request_count + EXCLUDED.request_count, \
                  input_tokens = usage_rollups_v2.input_tokens + EXCLUDED.input_tokens, \
                  output_tokens = usage_rollups_v2.output_tokens + EXCLUDED.output_tokens, \
                  cache_creation_input_tokens = usage_rollups_v2.cache_creation_input_tokens + EXCLUDED.cache_creation_input_tokens, \
                  cache_read_input_tokens = usage_rollups_v2.cache_read_input_tokens + EXCLUDED.cache_read_input_tokens, \
                  cache_write_input_tokens = CASE WHEN usage_rollups_v2.cache_write_input_tokens IS NULL THEN EXCLUDED.cache_write_input_tokens WHEN EXCLUDED.cache_write_input_tokens IS NULL THEN usage_rollups_v2.cache_write_input_tokens ELSE usage_rollups_v2.cache_write_input_tokens + EXCLUDED.cache_write_input_tokens END, \
                  cache_write_input_tokens_30m = CASE WHEN usage_rollups_v2.cache_write_input_tokens_30m IS NULL THEN EXCLUDED.cache_write_input_tokens_30m WHEN EXCLUDED.cache_write_input_tokens_30m IS NULL THEN usage_rollups_v2.cache_write_input_tokens_30m ELSE usage_rollups_v2.cache_write_input_tokens_30m + EXCLUDED.cache_write_input_tokens_30m END, \
                  cache_write_input_tokens_12h = CASE WHEN usage_rollups_v2.cache_write_input_tokens_12h IS NULL THEN EXCLUDED.cache_write_input_tokens_12h WHEN EXCLUDED.cache_write_input_tokens_12h IS NULL THEN usage_rollups_v2.cache_write_input_tokens_12h ELSE usage_rollups_v2.cache_write_input_tokens_12h + EXCLUDED.cache_write_input_tokens_12h END, \
                  effective_cache_write_input_tokens = GREATEST(COALESCE(usage_rollups_v2.effective_cache_write_input_tokens, 0), GREATEST(COALESCE(usage_rollups_v2.cache_write_input_tokens, 0), COALESCE(usage_rollups_v2.cache_write_input_tokens_30m, 0) + COALESCE(usage_rollups_v2.cache_write_input_tokens_12h, 0))) + EXCLUDED.effective_cache_write_input_tokens, \
                  error_count = usage_rollups_v2.error_count + EXCLUDED.error_count, \
                  latency_count = usage_rollups_v2.latency_count + EXCLUDED.latency_count, \
                  latency_ms_sum = usage_rollups_v2.latency_ms_sum + EXCLUDED.latency_ms_sum, \
                  latency_ms_min = CASE \
                      WHEN usage_rollups_v2.latency_ms_min IS NULL THEN EXCLUDED.latency_ms_min \
                      WHEN EXCLUDED.latency_ms_min IS NULL THEN usage_rollups_v2.latency_ms_min \
                      ELSE LEAST(usage_rollups_v2.latency_ms_min, EXCLUDED.latency_ms_min) \
                  END, \
                  latency_ms_max = CASE \
                      WHEN usage_rollups_v2.latency_ms_max IS NULL THEN EXCLUDED.latency_ms_max \
                      WHEN EXCLUDED.latency_ms_max IS NULL THEN usage_rollups_v2.latency_ms_max \
                      ELSE GREATEST(usage_rollups_v2.latency_ms_max, EXCLUDED.latency_ms_max) \
                  END, \
                  proxy_setup_ms_count = usage_rollups_v2.proxy_setup_ms_count + EXCLUDED.proxy_setup_ms_count, \
                  proxy_setup_ms_sum = usage_rollups_v2.proxy_setup_ms_sum + EXCLUDED.proxy_setup_ms_sum, \
                  shape_ms_count = usage_rollups_v2.shape_ms_count + EXCLUDED.shape_ms_count, \
                  shape_ms_sum = usage_rollups_v2.shape_ms_sum + EXCLUDED.shape_ms_sum, \
                  sign_ms_count = usage_rollups_v2.sign_ms_count + EXCLUDED.sign_ms_count, \
                  sign_ms_sum = usage_rollups_v2.sign_ms_sum + EXCLUDED.sign_ms_sum, \
                  upstream_ttfb_ms_count = usage_rollups_v2.upstream_ttfb_ms_count + EXCLUDED.upstream_ttfb_ms_count, \
                  upstream_ttfb_ms_sum = usage_rollups_v2.upstream_ttfb_ms_sum + EXCLUDED.upstream_ttfb_ms_sum, \
                  upstream_body_ms_count = usage_rollups_v2.upstream_body_ms_count + EXCLUDED.upstream_body_ms_count, \
                  upstream_body_ms_sum = usage_rollups_v2.upstream_body_ms_sum + EXCLUDED.upstream_body_ms_sum, \
                  virtual_cost_micros = usage_rollups_v2.virtual_cost_micros + EXCLUDED.virtual_cost_micros, \
                  cost_input_micros = usage_rollups_v2.cost_input_micros + EXCLUDED.cost_input_micros, \
                  cost_output_micros = usage_rollups_v2.cost_output_micros + EXCLUDED.cost_output_micros, \
                  cost_cache_creation_5m_micros = usage_rollups_v2.cost_cache_creation_5m_micros + EXCLUDED.cost_cache_creation_5m_micros, \
                  cost_cache_creation_1h_micros = usage_rollups_v2.cost_cache_creation_1h_micros + EXCLUDED.cost_cache_creation_1h_micros, \
                  cost_cache_read_micros = usage_rollups_v2.cost_cache_read_micros + EXCLUDED.cost_cache_read_micros, \
                  cost_cache_write_30m_micros = usage_rollups_v2.cost_cache_write_30m_micros + EXCLUDED.cost_cache_write_30m_micros, \
                  cost_cache_write_12h_micros = usage_rollups_v2.cost_cache_write_12h_micros + EXCLUDED.cost_cache_write_12h_micros, \
                  cost_components_event_count = usage_rollups_v2.cost_components_event_count + EXCLUDED.cost_components_event_count, \
                  priced_event_count = usage_rollups_v2.priced_event_count + EXCLUDED.priced_event_count, \
                  unpriced_event_count = usage_rollups_v2.unpriced_event_count + EXCLUDED.unpriced_event_count, \
                  unmetered_event_count = usage_rollups_v2.unmetered_event_count + EXCLUDED.unmetered_event_count, \
                  updated_at = NOW()",
        )
        .bind(&resolutions)
        .bind(&bucket_starts)
        .bind(&principals)
        .bind(&upstream_ids)
        .bind(&upstream_names)
        .bind(&models)
        .bind(&request_counts)
        .bind(&input_tokens)
        .bind(&output_tokens)
        .bind(&cache_creation_input_tokens)
        .bind(&cache_read_input_tokens)
        .bind(&error_counts)
        .bind(&latency_counts)
        .bind(&latency_ms_sums)
        .bind(&latency_ms_mins)
        .bind(&latency_ms_maxs)
        .bind(&proxy_setup_ms_counts)
        .bind(&proxy_setup_ms_sums)
        .bind(&shape_ms_counts)
        .bind(&shape_ms_sums)
        .bind(&sign_ms_counts)
        .bind(&sign_ms_sums)
        .bind(&upstream_ttfb_ms_counts)
        .bind(&upstream_ttfb_ms_sums)
        .bind(&upstream_body_ms_counts)
        .bind(&upstream_body_ms_sums)
        .bind(&virtual_cost_micros)
        .bind(&cost_input_micros)
        .bind(&cost_output_micros)
        .bind(&cost_c5m)
        .bind(&cost_c1h)
        .bind(&cost_cr)
        .bind(&cost_cw30m)
        .bind(&cost_cw12h)
        .bind(&cost_components_event_counts)
        .bind(&cache_write_input_tokens)
        .bind(&cache_write_input_tokens_30m)
        .bind(&cache_write_input_tokens_12h)
        .bind(&priced_event_counts)
        .bind(&unpriced_event_counts)
        .bind(&unmetered_event_counts)
        .bind(&effective_cw_tokens)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
    }

    if !overview_excluded_error_deltas.is_empty() {
        let count = overview_excluded_error_deltas.len();
        let mut resolutions = Vec::with_capacity(count);
        let mut bucket_starts = Vec::with_capacity(count);
        let mut upstream_ids = Vec::with_capacity(count);
        let mut error_counts = Vec::with_capacity(count);
        for ((resolution, bucket_start, upstream_id), error_count) in overview_excluded_error_deltas
        {
            resolutions.push(resolution.as_str().to_owned());
            bucket_starts.push(u64_to_i64(bucket_start, "overview excluded error bucket")?);
            upstream_ids.push(upstream_id.to_string());
            error_counts.push(u64_to_i64(error_count, "overview excluded error count")?);
        }
        sqlx::query(
            "INSERT INTO overview_excluded_error_rollups_v1 \
             (resolution, bucket_start_unix_secs, upstream_id, error_count, updated_at) \
             SELECT v.resolution, v.bucket_start_unix_secs, v.upstream_id, v.error_count, NOW() \
             FROM UNNEST($1::text[], $2::bigint[], $3::text[], $4::bigint[]) \
               AS v(resolution, bucket_start_unix_secs, upstream_id, error_count) \
             ON CONFLICT (resolution, bucket_start_unix_secs, upstream_id) DO UPDATE SET \
                 error_count = overview_excluded_error_rollups_v1.error_count + EXCLUDED.error_count, \
                 updated_at = NOW()",
        )
        .bind(&resolutions)
        .bind(&bucket_starts)
        .bind(&upstream_ids)
        .bind(&error_counts)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
    }

    if !rows.is_empty() {
        sqlx::query(
            "INSERT INTO usage_rollup_checkpoints_v1 (id, value, value_xid) VALUES ($1, $2, $3::xid8) \
              ON CONFLICT (id) DO UPDATE SET value = $2, value_xid = $3::xid8 \
              WHERE (usage_rollup_checkpoints_v1.value_xid, usage_rollup_checkpoints_v1.value) < ($3::xid8, $2)",
        )
        .bind(CHECKPOINT_ID)
        .bind(cursor_seq)
        .bind(&cursor_xid)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
    }
    if backfill_has_work {
        sqlx::query(
            "INSERT INTO usage_rollup_checkpoints_v1 (id, value, value_xid) VALUES ($1, $2, $3::xid8) \
              ON CONFLICT (id) DO UPDATE SET value = $2, value_xid = $3::xid8",
        )
        .bind(COST_BACKFILL_CURSOR_ID)
        .bind(backfill_cursor_seq)
        .bind(&backfill_cursor_xid)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
    }

    tx.commit().await.map_err(map_sqlx_error)?;
    Ok(UsageRollupRun {
        processed_events: rows.len() as u64,
        updated_rollups,
        checkpoint: Some(i64_to_u64(cursor_seq, "usage rollup checkpoint")?),
    })
}

#[cfg(test)]
#[test]
fn rollup_counts_tool_prompt_tokens_as_billable_input() {
    let mut delta = RollupDelta::default();
    delta.add_event(&RequestEvent {
        input_tokens: Some(11),
        output_tokens: Some(3),
        tool_use_prompt_tokens: Some(7),
        ..RequestEvent::default()
    });
    delta.add_event(&RequestEvent {
        tool_use_prompt_tokens: Some(5),
        ..RequestEvent::default()
    });
    delta.add_event(&RequestEvent::default());
    assert_eq!(delta.input_tokens, 23);
    assert_eq!(delta.output_tokens, 3);
    assert_eq!(delta.unpriced_event_count, 2);
    assert_eq!(delta.unmetered_event_count, 1);
}

fn event_has_positive_tokens(event: &RequestEvent) -> bool {
    event.input_tokens.unwrap_or(0) > 0
        || event.tool_use_prompt_tokens.unwrap_or_default() > 0
        || event.output_tokens.unwrap_or(0) > 0
        || event.cache_creation_input_tokens.unwrap_or(0) > 0
        || event.cache_read_input_tokens.unwrap_or(0) > 0
        || event.cache_write_input_tokens.unwrap_or(0) > 0
        || event.cache_write_input_tokens_30m.unwrap_or(0) > 0
        || event.cache_write_input_tokens_12h.unwrap_or(0) > 0
}

fn is_overview_excluded_status(status: u16) -> bool {
    matches!(status, 401 | 403 | 404)
}

async fn load_upstream_identities(
    tx: &mut Transaction<'_, Postgres>,
) -> StorageResult<HashMap<Uuid, UpstreamIdentity>> {
    let rows = sqlx::query("SELECT id, name FROM upstream_spec_v1 WHERE deleted_at IS NULL")
        .fetch_all(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
    let mut upstreams = HashMap::new();
    for row in rows {
        let identity = UpstreamIdentity {
            id: row.try_get("id").map_err(map_sqlx_error)?,
            name: row.try_get("name").map_err(map_sqlx_error)?,
        };
        upstreams.insert(identity.id, identity);
    }
    Ok(upstreams)
}

fn resolve_upstream_identity(
    event: &RequestEvent,
    table_upstream_id: Option<Uuid>,
    upstreams: &HashMap<Uuid, UpstreamIdentity>,
) -> UpstreamIdentity {
    if let Some(upstream_id) = event.upstream_id.or(table_upstream_id) {
        if let Some(name) = event.upstream_name.clone() {
            return UpstreamIdentity {
                id: upstream_id,
                name,
            };
        }
        if let Some(identity) = upstreams.get(&upstream_id) {
            return identity.clone();
        }
        return UpstreamIdentity {
            id: upstream_id,
            name: event_upstream_name(event),
        };
    }
    UpstreamIdentity {
        id: Uuid::nil(),
        name: event_upstream_name(event),
    }
}

// PostgreSQL promotes SUM(bigint) to numeric. Aggregate results can exceed
// i64::MAX; integer text keeps the full precision without a decimal dependency.
const PRINCIPAL_TOTALS_AGGREGATES: &str = "\
    SUM(request_count)::text AS request_count,
    SUM(input_tokens)::text AS input_tokens,
    SUM(output_tokens)::text AS output_tokens,
    SUM(cache_creation_input_tokens)::text AS cache_creation_input_tokens,
    SUM(cache_read_input_tokens)::text AS cache_read_input_tokens,
    SUM(cache_write_input_tokens)::text AS cache_write_input_tokens,
    SUM(cache_write_input_tokens_30m)::text AS cache_write_input_tokens_30m,
    SUM(cache_write_input_tokens_12h)::text AS cache_write_input_tokens_12h,
    SUM(error_count)::text AS error_count,
    SUM(latency_count)::text AS latency_count,
    SUM(latency_ms_sum)::text AS latency_ms_sum,
    MIN(latency_ms_min) AS latency_ms_min,
    MAX(latency_ms_max) AS latency_ms_max,
    SUM(proxy_setup_ms_count)::text AS proxy_setup_ms_count,
    SUM(proxy_setup_ms_sum)::text AS proxy_setup_ms_sum,
    SUM(shape_ms_count)::text AS shape_ms_count,
    SUM(shape_ms_sum)::text AS shape_ms_sum,
    SUM(sign_ms_count)::text AS sign_ms_count,
    SUM(sign_ms_sum)::text AS sign_ms_sum,
    SUM(upstream_ttfb_ms_count)::text AS upstream_ttfb_ms_count,
    SUM(upstream_ttfb_ms_sum)::text AS upstream_ttfb_ms_sum,
    SUM(upstream_body_ms_count)::text AS upstream_body_ms_count,
    SUM(upstream_body_ms_sum)::text AS upstream_body_ms_sum,
    SUM(virtual_cost_micros)::text AS virtual_cost_micros,
    (SUM(cost_input_micros) FILTER (WHERE cost_components_event_count > 0))::text AS cost_input_micros,
    (SUM(cost_output_micros) FILTER (WHERE cost_components_event_count > 0))::text AS cost_output_micros,
    (SUM(cost_cache_creation_5m_micros) FILTER (WHERE cost_components_event_count > 0))::text AS cost_cache_creation_5m_micros,
    (SUM(cost_cache_creation_1h_micros) FILTER (WHERE cost_components_event_count > 0))::text AS cost_cache_creation_1h_micros,
    (SUM(cost_cache_read_micros) FILTER (WHERE cost_components_event_count > 0))::text AS cost_cache_read_micros,
    (SUM(cost_cache_write_30m_micros) FILTER (WHERE cost_components_event_count > 0))::text AS cost_cache_write_30m_micros,
    (SUM(cost_cache_write_12h_micros) FILTER (WHERE cost_components_event_count > 0))::text AS cost_cache_write_12h_micros,
    SUM(priced_event_count)::text AS priced_event_count,
    SUM(unpriced_event_count)::text AS unpriced_event_count,
    SUM(unmetered_event_count)::text AS unmetered_event_count,
    BOOL_OR(request_count = 0 AND
        (priced_event_count > 0 OR unpriced_event_count > 0 OR unmetered_event_count > 0)) AS legacy_pricing,
    BOOL_OR(LEAST(cache_write_input_tokens, cache_write_input_tokens_30m, cache_write_input_tokens_12h,
        effective_cache_write_input_tokens, cost_input_micros, cost_output_micros,
        cost_cache_creation_5m_micros, cost_cache_creation_1h_micros, cost_cache_read_micros,
        cost_cache_write_30m_micros, cost_cache_write_12h_micros, cost_components_event_count,
        priced_event_count, unpriced_event_count, unmetered_event_count) < 0) AS corrupted";

fn row_to_principal_usage_total(row: &PgRow) -> StorageResult<Option<PrincipalUsageTotal>> {
    if row
        .try_get::<bool, _>("corrupted")
        .map_err(map_sqlx_error)?
    {
        return Err(StorageError::Corrupted {
            message: "negative value in usage rollup".to_owned(),
        });
    }
    // The raw projection starts counting classifications after the first
    // positive request count. The writer cannot produce this anomalous row.
    if row
        .try_get::<bool, _>("legacy_pricing")
        .map_err(map_sqlx_error)?
    {
        return Ok(None);
    }

    let optional_sum = |column: &str| -> StorageResult<Option<u128>> {
        row.try_get::<Option<&str>, _>(column)
            .map_err(map_sqlx_error)?
            .map(|text| {
                text.parse().map_err(|error| StorageError::Corrupted {
                    message: format!("decoding usage rollup total {column}: {error}"),
                })
            })
            .transpose()
    };
    let required_sum = |column: &str| -> StorageResult<u128> {
        optional_sum(column)?.ok_or_else(|| StorageError::Corrupted {
            message: format!("missing usage rollup total {column}"),
        })
    };
    let bound = |value: u128| value.min(u128::from(u64::MAX)) as u64;
    let latency_bound = |column: &str| -> StorageResult<Option<u64>> {
        row.try_get::<Option<i64>, _>(column)
            .map_err(map_sqlx_error)?
            .map(|value| i64_to_u64(value, column))
            .transpose()
    };

    // The raw path saturates only component costs and classification counts.
    // Leave other out-of-range sums to the raw path as well.
    macro_rules! sum {
        ($column:literal) => {
            match u64::try_from(required_sum($column)?) {
                Ok(sum) => sum,
                Err(_) => return Ok(None),
            }
        };
    }
    macro_rules! nullable_sum {
        ($column:literal) => {
            match optional_sum($column)?.map(u64::try_from).transpose() {
                Ok(sum) => sum,
                Err(_) => return Ok(None),
            }
        };
    }
    Ok(Some(PrincipalUsageTotal {
        principal_id: row.try_get("principal_id").map_err(map_sqlx_error)?,
        partition: row.try_get("partition").map_err(map_sqlx_error)?,
        pricing: PricingCompletenessInput {
            request_count: sum!("request_count"),
            virtual_cost_micros: sum!("virtual_cost_micros"),
            priced_event_count: bound(required_sum("priced_event_count")?),
            unpriced_event_count: bound(required_sum("unpriced_event_count")?),
            unmetered_event_count: bound(required_sum("unmetered_event_count")?),
        },
        input_tokens: sum!("input_tokens"),
        output_tokens: sum!("output_tokens"),
        cache_creation_input_tokens: sum!("cache_creation_input_tokens"),
        cache_read_input_tokens: sum!("cache_read_input_tokens"),
        cache_write_input_tokens: nullable_sum!("cache_write_input_tokens"),
        cache_write_input_tokens_30m: nullable_sum!("cache_write_input_tokens_30m"),
        cache_write_input_tokens_12h: nullable_sum!("cache_write_input_tokens_12h"),
        error_count: sum!("error_count"),
        latency_count: sum!("latency_count"),
        latency_ms_sum: sum!("latency_ms_sum"),
        latency_ms_min: latency_bound("latency_ms_min")?,
        latency_ms_max: latency_bound("latency_ms_max")?,
        proxy_setup_ms_count: sum!("proxy_setup_ms_count"),
        proxy_setup_ms_sum: sum!("proxy_setup_ms_sum"),
        shape_ms_count: sum!("shape_ms_count"),
        shape_ms_sum: sum!("shape_ms_sum"),
        sign_ms_count: sum!("sign_ms_count"),
        sign_ms_sum: sum!("sign_ms_sum"),
        upstream_ttfb_ms_count: sum!("upstream_ttfb_ms_count"),
        upstream_ttfb_ms_sum: sum!("upstream_ttfb_ms_sum"),
        upstream_body_ms_count: sum!("upstream_body_ms_count"),
        upstream_body_ms_sum: sum!("upstream_body_ms_sum"),
        cost_input_micros: optional_sum("cost_input_micros")?.map(bound),
        cost_output_micros: optional_sum("cost_output_micros")?.map(bound),
        cost_cache_creation_5m_micros: optional_sum("cost_cache_creation_5m_micros")?.map(bound),
        cost_cache_creation_1h_micros: optional_sum("cost_cache_creation_1h_micros")?.map(bound),
        cost_cache_read_micros: optional_sum("cost_cache_read_micros")?.map(bound),
        cost_cache_write_30m_micros: optional_sum("cost_cache_write_30m_micros")?.map(bound),
        cost_cache_write_12h_micros: optional_sum("cost_cache_write_12h_micros")?.map(bound),
    }))
}

fn row_to_usage_rollup(row: PgRow) -> StorageResult<UsageRollup> {
    let resolution = usage_rollup_resolution_from_str(
        &row.try_get::<String, _>("resolution")
            .map_err(map_sqlx_error)?,
    )?;
    let bucket_start = row
        .try_get::<i64, _>("bucket_start_unix_secs")
        .map_err(map_sqlx_error)?;

    Ok(UsageRollup {
        resolution,
        bucket_start: i64_to_u64(bucket_start, "usage rollup bucket_start")?,
        principal: row.try_get("principal_id").map_err(map_sqlx_error)?,
        upstream_id: row.try_get("upstream_id").map_err(map_sqlx_error)?,
        upstream_name: row.try_get("upstream_name").map_err(map_sqlx_error)?,
        model: row.try_get("model").map_err(map_sqlx_error)?,
        request_count: i64_to_u64(
            row.try_get("request_count").map_err(map_sqlx_error)?,
            "rollup request_count",
        )?,
        input_tokens: i64_to_u64(
            row.try_get("input_tokens").map_err(map_sqlx_error)?,
            "rollup input_tokens",
        )?,
        output_tokens: i64_to_u64(
            row.try_get("output_tokens").map_err(map_sqlx_error)?,
            "rollup output_tokens",
        )?,
        cache_creation_input_tokens: i64_to_u64(
            row.try_get("cache_creation_input_tokens")
                .map_err(map_sqlx_error)?,
            "rollup cache_creation_input_tokens",
        )?,
        cache_read_input_tokens: i64_to_u64(
            row.try_get("cache_read_input_tokens")
                .map_err(map_sqlx_error)?,
            "rollup cache_read_input_tokens",
        )?,
        cache_write_input_tokens: row
            .try_get::<Option<i64>, _>("cache_write_input_tokens")
            .map_err(map_sqlx_error)?
            .map(|value| i64_to_u64(value, "rollup cache_write_input_tokens"))
            .transpose()?,
        cache_write_input_tokens_30m: row
            .try_get::<Option<i64>, _>("cache_write_input_tokens_30m")
            .map_err(map_sqlx_error)?
            .map(|value| i64_to_u64(value, "rollup cache_write_input_tokens_30m"))
            .transpose()?,
        cache_write_input_tokens_12h: row
            .try_get::<Option<i64>, _>("cache_write_input_tokens_12h")
            .map_err(map_sqlx_error)?
            .map(|value| i64_to_u64(value, "rollup cache_write_input_tokens_12h"))
            .transpose()?,
        effective_cache_write_input_tokens: row
            .try_get::<Option<i64>, _>("effective_cache_write_input_tokens")
            .map_err(map_sqlx_error)?
            .map(|value| i64_to_u64(value, "rollup effective_cache_write_input_tokens"))
            .transpose()?,
        error_count: i64_to_u64(
            row.try_get("error_count").map_err(map_sqlx_error)?,
            "rollup error_count",
        )?,
        latency_count: i64_to_u64(
            row.try_get("latency_count").map_err(map_sqlx_error)?,
            "rollup latency_count",
        )?,
        latency_ms_sum: i64_to_u64(
            row.try_get("latency_ms_sum").map_err(map_sqlx_error)?,
            "rollup latency_ms_sum",
        )?,
        latency_ms_min: row
            .try_get::<Option<i64>, _>("latency_ms_min")
            .map_err(map_sqlx_error)?
            .map(|value| i64_to_u64(value, "rollup latency_ms_min"))
            .transpose()?,
        latency_ms_max: row
            .try_get::<Option<i64>, _>("latency_ms_max")
            .map_err(map_sqlx_error)?
            .map(|value| i64_to_u64(value, "rollup latency_ms_max"))
            .transpose()?,
        proxy_setup_ms_count: i64_to_u64(
            row.try_get("proxy_setup_ms_count")
                .map_err(map_sqlx_error)?,
            "rollup proxy_setup_ms_count",
        )?,
        proxy_setup_ms_sum: i64_to_u64(
            row.try_get("proxy_setup_ms_sum").map_err(map_sqlx_error)?,
            "rollup proxy_setup_ms_sum",
        )?,
        shape_ms_count: i64_to_u64(
            row.try_get("shape_ms_count").map_err(map_sqlx_error)?,
            "rollup shape_ms_count",
        )?,
        shape_ms_sum: i64_to_u64(
            row.try_get("shape_ms_sum").map_err(map_sqlx_error)?,
            "rollup shape_ms_sum",
        )?,
        sign_ms_count: i64_to_u64(
            row.try_get("sign_ms_count").map_err(map_sqlx_error)?,
            "rollup sign_ms_count",
        )?,
        sign_ms_sum: i64_to_u64(
            row.try_get("sign_ms_sum").map_err(map_sqlx_error)?,
            "rollup sign_ms_sum",
        )?,
        upstream_ttfb_ms_count: i64_to_u64(
            row.try_get("upstream_ttfb_ms_count")
                .map_err(map_sqlx_error)?,
            "rollup upstream_ttfb_ms_count",
        )?,
        upstream_ttfb_ms_sum: i64_to_u64(
            row.try_get("upstream_ttfb_ms_sum")
                .map_err(map_sqlx_error)?,
            "rollup upstream_ttfb_ms_sum",
        )?,
        upstream_body_ms_count: i64_to_u64(
            row.try_get("upstream_body_ms_count")
                .map_err(map_sqlx_error)?,
            "rollup upstream_body_ms_count",
        )?,
        upstream_body_ms_sum: i64_to_u64(
            row.try_get("upstream_body_ms_sum")
                .map_err(map_sqlx_error)?,
            "rollup upstream_body_ms_sum",
        )?,
        virtual_cost_micros: i64_to_u64(
            row.try_get("virtual_cost_micros").map_err(map_sqlx_error)?,
            "rollup virtual_cost_micros",
        )?,
        cost_input_micros: i64_to_u64(
            row.try_get("cost_input_micros").map_err(map_sqlx_error)?,
            "rollup cost_input_micros",
        )?,
        cost_output_micros: i64_to_u64(
            row.try_get("cost_output_micros").map_err(map_sqlx_error)?,
            "rollup cost_output_micros",
        )?,
        cost_cache_creation_5m_micros: i64_to_u64(
            row.try_get("cost_cache_creation_5m_micros")
                .map_err(map_sqlx_error)?,
            "rollup cost_cache_creation_5m_micros",
        )?,
        cost_cache_creation_1h_micros: i64_to_u64(
            row.try_get("cost_cache_creation_1h_micros")
                .map_err(map_sqlx_error)?,
            "rollup cost_cache_creation_1h_micros",
        )?,
        cost_cache_read_micros: i64_to_u64(
            row.try_get("cost_cache_read_micros")
                .map_err(map_sqlx_error)?,
            "rollup cost_cache_read_micros",
        )?,
        cost_cache_write_30m_micros: i64_to_u64(
            row.try_get("cost_cache_write_30m_micros")
                .map_err(map_sqlx_error)?,
            "rollup cost_cache_write_30m_micros",
        )?,
        cost_cache_write_12h_micros: i64_to_u64(
            row.try_get("cost_cache_write_12h_micros")
                .map_err(map_sqlx_error)?,
            "rollup cost_cache_write_12h_micros",
        )?,
        cost_components_event_count: i64_to_u64(
            row.try_get("cost_components_event_count")
                .map_err(map_sqlx_error)?,
            "rollup cost_components_event_count",
        )?,
        priced_event_count: i64_to_u64(
            row.try_get("priced_event_count").map_err(map_sqlx_error)?,
            "rollup priced_event_count",
        )?,
        unpriced_event_count: i64_to_u64(
            row.try_get("unpriced_event_count")
                .map_err(map_sqlx_error)?,
            "rollup unpriced_event_count",
        )?,
        unmetered_event_count: i64_to_u64(
            row.try_get("unmetered_event_count")
                .map_err(map_sqlx_error)?,
            "rollup unmetered_event_count",
        )?,
    })
}

fn usage_rollup_resolution_from_str(value: &str) -> StorageResult<UsageRollupResolution> {
    match value {
        "minute" => Ok(UsageRollupResolution::Minute),
        "hour" => Ok(UsageRollupResolution::Hour),
        other => Err(StorageError::Corrupted {
            message: format!("unknown usage rollup resolution {other}"),
        }),
    }
}

fn bucket_start(resolution: UsageRollupResolution, ts: u64) -> u64 {
    let width = match resolution {
        UsageRollupResolution::Minute => MINUTE_SECS,
        UsageRollupResolution::Hour => HOUR_SECS,
    };
    ts - (ts % width)
}

fn event_ts_secs(event: &RequestEvent) -> u64 {
    event.ts_ms.map(|ts_ms| ts_ms / 1000).unwrap_or(event.ts)
}

fn event_upstream_name(event: &RequestEvent) -> String {
    event
        .upstream_name
        .clone()
        .unwrap_or_else(|| normalize_usage_rollup_dimension(None))
}

fn option_u64_to_i64(value: Option<u64>, field: &str) -> StorageResult<Option<i64>> {
    value.map(|value| u64_to_i64(value, field)).transpose()
}

fn add_optional(target: &mut Option<u64>, value: Option<u64>) {
    if let Some(value) = value {
        *target = Some(target.unwrap_or_default().saturating_add(value));
    }
}

fn min_option(current: Option<u64>, next: Option<u64>) -> Option<u64> {
    match (current, next) {
        (Some(current), Some(next)) => Some(current.min(next)),
        (Some(current), None) => Some(current),
        (None, Some(next)) => Some(next),
        (None, None) => None,
    }
}

fn max_option(current: Option<u64>, next: Option<u64>) -> Option<u64> {
    match (current, next) {
        (Some(current), Some(next)) => Some(current.max(next)),
        (Some(current), None) => Some(current),
        (None, Some(next)) => Some(next),
        (None, None) => None,
    }
}
