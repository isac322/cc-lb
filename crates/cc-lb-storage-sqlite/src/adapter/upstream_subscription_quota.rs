use std::{
    collections::{BTreeMap, BTreeSet},
    time::Instant,
};

use async_trait::async_trait;
use cc_lb_domain::SubscriptionQuotaCredits;
use cc_lb_storage_api::{
    StorageError, StorageResult, SubscriptionQuotaCheckpointRangeQuery,
    SubscriptionQuotaCheckpointRecord, SubscriptionQuotaPollFence, SubscriptionQuotaProviderLot,
    SubscriptionQuotaProviderLotQuery, SubscriptionQuotaSample, SubscriptionQuotaSampleKind,
    SubscriptionQuotaSlimCheckpoint, SubscriptionQuotaSource, SubscriptionQuotaSourceMerge,
    SubscriptionQuotaStatus, SubscriptionQuotaWindow, UpstreamSubscriptionQuotaAggregateStore,
    UpstreamSubscriptionQuotaStore,
};
use sqlx::{AssertSqlSafe, Row, sqlite::SqliteRow};
use uuid::Uuid;

use crate::{SqliteStorage, map_sqlx_error};

#[async_trait]
impl UpstreamSubscriptionQuotaStore for SqliteStorage {
    async fn prune_subscription_quota_checkpoints_before(
        &self,
        cutoff_unix_millis: u64,
        batch_size: usize,
    ) -> StorageResult<u64> {
        if batch_size == 0 {
            return Ok(0);
        }
        let result = sqlx::query(
            "DELETE FROM upstream_subscription_quota_checkpoints_v1 WHERE rowid IN ( \
             SELECT candidate.rowid FROM upstream_subscription_quota_checkpoints_v1 candidate \
             WHERE candidate.changed_at_unix_millis < ?1 \
               AND candidate.rowid <> ( \
                 SELECT anchor.rowid FROM upstream_subscription_quota_checkpoints_v1 anchor \
                 WHERE anchor.upstream_id = candidate.upstream_id \
                   AND anchor.window = candidate.window AND anchor.source = candidate.source \
                   AND anchor.changed_at_unix_millis <= ?1 \
                 ORDER BY anchor.changed_at_unix_millis DESC, anchor.sample_id DESC LIMIT 1 \
               ) \
             ORDER BY candidate.changed_at_unix_millis, candidate.sample_id, candidate.rowid \
             LIMIT ?2)",
        )
        .bind(u64_to_i64(
            cutoff_unix_millis,
            "quota checkpoint prune cutoff",
        )?)
        .bind(super::request_events::usize_to_i64(
            batch_size,
            "quota checkpoint prune batch size",
        )?)
        .execute(self.pool())
        .await
        .map_err(map_sqlx_error)?;
        Ok(result.rows_affected())
    }

    async fn record_subscription_quota_samples(
        &self,
        records: &[SubscriptionQuotaSample],
    ) -> StorageResult<()> {
        let mut tx = self.begin_immediate().await?;
        record_samples_in_tx(&mut tx, records, false).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn record_subscription_quota_poll(
        &self,
        records: &[SubscriptionQuotaSample],
        fence: &SubscriptionQuotaPollFence,
    ) -> StorageResult<bool> {
        record_subscription_quota_with_fence(self, records, fence, SubscriptionQuotaSource::Api)
            .await
    }

    async fn record_subscription_quota_fenced_headers(
        &self,
        records: &[SubscriptionQuotaSample],
        fence: &SubscriptionQuotaPollFence,
    ) -> StorageResult<bool> {
        record_subscription_quota_with_fence(self, records, fence, SubscriptionQuotaSource::Header)
            .await
    }

    async fn record_oauth_subscription_quota(
        &self,
        upstream_id: Uuid,
        oauth_token_generation: u64,
        records: &[SubscriptionQuotaSample],
    ) -> StorageResult<bool> {
        if records
            .iter()
            .any(|record| record.upstream_id != upstream_id)
        {
            return Err(StorageError::InvalidInput {
                field: "subscription quota records".to_owned(),
                reason: "records must belong to the fenced upstream".to_owned(),
            });
        }
        record_samples_under_generation(self, upstream_id, oauth_token_generation, None, records)
            .await
    }

    async fn list_latest_subscription_quota_for_upstreams(
        &self,
        upstream_ids: &[Uuid],
    ) -> StorageResult<Vec<SubscriptionQuotaSample>> {
        list_latest_records_for_upstreams(self, upstream_ids).await
    }
}

#[async_trait]
impl UpstreamSubscriptionQuotaAggregateStore for SqliteStorage {
    async fn list_subscription_quota_slim_checkpoints(
        &self,
        query: SubscriptionQuotaCheckpointRangeQuery,
    ) -> StorageResult<Vec<SubscriptionQuotaSlimCheckpoint>> {
        list_slim_checkpoints_for_query(self, &query).await
    }

    async fn list_latest_subscription_quota_checkpoints(
        &self,
        upstream_ids: &[Uuid],
        windows: &[SubscriptionQuotaWindow],
        at_unix_millis: u64,
    ) -> StorageResult<Vec<SubscriptionQuotaSlimCheckpoint>> {
        if upstream_ids.is_empty() || windows.is_empty() {
            return Ok(Vec::new());
        }
        let windows = windows
            .iter()
            .map(|window| window.as_str())
            .collect::<Vec<_>>();
        let rows = sqlx::query(
            "WITH sources(name) AS (VALUES ('header'), ('api')) \
             SELECT checkpoint.upstream_id, checkpoint.window, checkpoint.source, \
                    checkpoint.changed_at_unix_millis, checkpoint.sample_id, checkpoint.utilization, \
                    checkpoint.status, checkpoint.resets_at_unix_secs, checkpoint.sample_kind, checkpoint.credits_json \
             FROM json_each(?1) AS upstream \
             CROSS JOIN json_each(?2) AS windows \
             CROSS JOIN sources \
             JOIN upstream_subscription_quota_checkpoints_v1 checkpoint ON checkpoint.rowid = ( \
                 SELECT rowid FROM upstream_subscription_quota_checkpoints_v1 \
                 WHERE upstream_id = upstream.value AND window = windows.value AND source = sources.name \
                   AND changed_at_unix_millis <= ?3 \
                 ORDER BY changed_at_unix_millis DESC, sample_id DESC LIMIT 1 \
             )",
        )
        .bind(sqlx::types::Json(upstream_ids))
        .bind(sqlx::types::Json(windows))
        .bind(u64_to_i64(at_unix_millis, "quota checkpoint cutoff")?)
        .fetch_all(self.pool())
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter().map(row_to_slim_checkpoint).collect()
    }
    async fn list_subscription_quota_provider_lots(
        &self,
        query: SubscriptionQuotaProviderLotQuery,
    ) -> StorageResult<Vec<SubscriptionQuotaProviderLot>> {
        let sources = query
            .sources
            .iter()
            .copied()
            .filter(|source| source_matches_merge(*source, query.source_merge))
            .collect::<Vec<_>>();
        let checkpoints = list_slim_checkpoints_for_query(
            self,
            &SubscriptionQuotaCheckpointRangeQuery {
                upstream_ids: query.upstream_ids.clone(),
                windows: query.windows.clone(),
                sources,
                since_unix_millis: query.since_unix_millis,
                until_unix_millis: query.until_unix_millis,
            },
        )
        .await?;
        Ok(provider_lots_from_slim_checkpoints(checkpoints, &query))
    }
}

async fn record_subscription_quota_with_fence(
    storage: &SqliteStorage,
    records: &[SubscriptionQuotaSample],
    fence: &SubscriptionQuotaPollFence,
    expected_source: SubscriptionQuotaSource,
) -> StorageResult<bool> {
    if records
        .iter()
        .any(|record| record.upstream_id != fence.upstream_id || record.source != expected_source)
    {
        return Err(StorageError::InvalidInput {
            field: "subscription quota poll records".to_owned(),
            reason: format!(
                "records must belong to the fenced upstream and use the {} source",
                expected_source.as_str()
            ),
        });
    }
    record_samples_under_generation(
        storage,
        fence.upstream_id,
        fence.oauth_token_generation,
        Some((fence.epoch_key.as_str(), fence.epoch_value.as_deref())),
        records,
    )
    .await
}

/// Writes `records` only while `upstream_id` is live with the expected OAuth
/// generation and, when given, the expected reset epoch.
async fn record_samples_under_generation(
    storage: &SqliteStorage,
    upstream_id: Uuid,
    oauth_token_generation: u64,
    epoch: Option<(&str, Option<&str>)>,
    records: &[SubscriptionQuotaSample],
) -> StorageResult<bool> {
    let Ok(expected_generation) = i64::try_from(oauth_token_generation) else {
        return Ok(false);
    };
    // The write lock serializes both absent/present epoch CAS and credential
    // changes with the fence checks and all latest/checkpoint writes.
    let mut tx = storage.begin_immediate().await?;
    let generation: Option<i64> = sqlx::query_scalar(
        "SELECT token.oauth_token_generation FROM upstream_spec_v1 spec \
         JOIN upstream_oauth_token_v1 token ON token.upstream_id = spec.id \
         WHERE spec.id = ? AND spec.deleted_at IS NULL \
           AND token.oauth_credentials_ciphertext IS NOT NULL",
    )
    .bind(upstream_id.to_string())
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;
    if generation != Some(expected_generation) {
        return Ok(false);
    }
    if let Some((epoch_key, expected_epoch)) = epoch {
        let current: Option<String> = sqlx::query_scalar("SELECT value FROM meta_v1 WHERE key = ?")
            .bind(epoch_key)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        if current.as_deref() != expected_epoch {
            return Ok(false);
        }
    }
    record_samples_in_tx(&mut tx, records, true).await?;
    tx.commit().await.map_err(map_sqlx_error)?;
    Ok(true)
}

/// Deletes the current quota readings of an OpenAI, Gemini or Muse OAuth upstream
/// inside the caller's credential-replacement transaction. Checkpoint history
/// is kept, and xAI keeps its own boundary handling.
pub(crate) async fn reset_current_oauth_quota_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    upstream_id: Uuid,
) -> StorageResult<()> {
    let upstream_id = upstream_id.to_string();
    sqlx::query(
        "DELETE FROM upstream_subscription_quota_latest_v1
         WHERE upstream_id = ?1
           AND EXISTS (SELECT 1 FROM upstream_spec_v1
                       WHERE id = ?1 AND kind IN ('openai_oauth','gemini_oauth','muse_oauth'))",
    )
    .bind(upstream_id)
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    Ok(())
}

async fn record_samples_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    records: &[SubscriptionQuotaSample],
    generation_fenced: bool,
) -> StorageResult<()> {
    for incoming in records {
        let mut record = std::borrow::Cow::Borrowed(incoming);
        if incoming.sample_kind == SubscriptionQuotaSampleKind::Sample
            && (incoming.credits.is_some()
                || matches!(
                    incoming.window,
                    SubscriptionQuotaWindow::Unified | SubscriptionQuotaWindow::Overage
                ))
        {
            let previous = sqlx::query(
                "SELECT credits_json, observed_at_unix_millis FROM upstream_subscription_quota_latest_v1 \
                 WHERE upstream_id = ? AND window = ? AND source = ?",
            )
            .bind(record.upstream_id.to_string())
            .bind(record.window.as_str())
            .bind(record.source.as_str())
            .fetch_optional(&mut **tx)
            .await
            .map_err(map_sqlx_error)?;
            let record = record.to_mut();
            let source = match record.source {
                SubscriptionQuotaSource::Header => cc_lb_domain::CreditSource::Header,
                SubscriptionQuotaSource::Api => cc_lb_domain::CreditSource::Api,
            };
            if let Some(credits) = record.credits.as_mut() {
                credits.stamp_observations(record.observed_at_unix_millis, source);
            }
            if let Some(previous) = previous {
                let previous_at = i64_to_u64(
                    previous
                        .try_get("observed_at_unix_millis")
                        .map_err(map_sqlx_error)?,
                    "credit previous observation",
                )?;
                if previous_at <= record.observed_at_unix_millis
                    && let Some(mut credits) =
                        decode_credits(previous.try_get("credits_json").map_err(map_sqlx_error)?)?
                {
                    credits.stamp_observations(previous_at, source);
                    if let Some(incoming) = record.credits.as_ref() {
                        credits.merge_observations(incoming);
                    }
                    record.credits = Some(credits);
                }
            }
        }
        let is_xai = record.window.is_xai();
        let resumes_account = generation_fenced
            && is_xai
            && record.sample_kind == SubscriptionQuotaSampleKind::Sample
            && record.utilization.is_some();
        // Promote only accepted xAI observations into the monotonic history.
        if is_xai && !upsert_latest(tx, &record, resumes_account).await? {
            continue;
        }
        if record.sample_kind != SubscriptionQuotaSampleKind::Absent {
            insert_checkpoint_if_changed(tx, &SubscriptionQuotaCheckpointRecord::from(&*record))
                .await?;
        }
        if !is_xai {
            upsert_latest(tx, &record, false).await?;
        }
    }
    Ok(())
}

async fn list_latest_records_for_upstreams(
    storage: &SqliteStorage,
    upstream_ids: &[Uuid],
) -> StorageResult<Vec<SubscriptionQuotaSample>> {
    if upstream_ids.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = std::iter::repeat_n("?", upstream_ids.len())
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "SELECT * FROM upstream_subscription_quota_latest_v1 \
         WHERE upstream_id IN ({placeholders}) \
         ORDER BY upstream_id ASC, window ASC, source ASC"
    );
    let mut query = sqlx::query(AssertSqlSafe(sql));
    for upstream_id in upstream_ids {
        query = query.bind(upstream_id.to_string());
    }
    let rows = query
        .fetch_all(storage.pool())
        .await
        .map_err(map_sqlx_error)?;

    rows.into_iter().map(row_to_record).collect()
}

async fn insert_checkpoint_if_changed(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    record: &SubscriptionQuotaCheckpointRecord,
) -> StorageResult<bool> {
    let credit_state = record.has_effective_credit_state();
    let mut prepared;
    // Every checkpointed key also has a latest row, except after an OAuth
    // quota reset deleted it. Checkpoints of a key without a latest row then
    // describe the previous quota subject, so neither credit lookback nor
    // semantic dedup may use them; the history itself stays intact.
    let (record, credit_change) = if credit_state {
        let current_rows = sqlx::query(
            "WITH keys(window,source) AS ( \
              VALUES ('unified','header'),('unified','api'),('overage','header'),('overage','api') \
            ), anchors AS ( \
              SELECT cp.* FROM keys JOIN upstream_subscription_quota_checkpoints_v1 cp \
                ON cp.rowid = (SELECT rowid FROM upstream_subscription_quota_checkpoints_v1 \
                  WHERE upstream_id=?1 AND window=keys.window AND source=keys.source \
                  ORDER BY changed_at_unix_millis DESC, sample_id DESC LIMIT 1) \
              WHERE EXISTS (SELECT 1 FROM upstream_subscription_quota_latest_v1 l \
                WHERE l.upstream_id=?1 AND l.window=keys.window AND l.source=keys.source) \
            ) SELECT upstream_id,window,source,changed_at_unix_millis,sample_id, \
                utilization,status,resets_at_unix_secs,sample_kind,credits_json \
              FROM anchors \
              UNION ALL SELECT upstream_id,window,source,observed_at_unix_millis, \
                sample_id,utilization,status,resets_at_unix_secs,sample_kind,credits_json \
              FROM upstream_subscription_quota_latest_v1 \
              WHERE upstream_id=?1 AND window IN ('unified','overage')",
        )
        .bind(record.upstream_id.to_string())
        .fetch_all(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
        let current_rows = current_rows
            .into_iter()
            .map(row_to_slim_checkpoint)
            .collect::<StorageResult<Vec<_>>>()?;
        prepared = record.clone();
        let mut change =
            prepared.prepare_credit_checkpoint(current_rows.clone(), current_rows.clone());
        if change == cc_lb_storage_api::CreditCheckpointChange::Older {
            let asof_rows = sqlx::query(
                "WITH keys(window,source) AS ( \
                  VALUES ('unified','header'),('unified','api'),('overage','header'),('overage','api') \
                ), anchors AS ( \
                  SELECT cp.* FROM keys JOIN upstream_subscription_quota_checkpoints_v1 cp \
                    ON cp.rowid = (SELECT rowid FROM upstream_subscription_quota_checkpoints_v1 \
                      WHERE upstream_id=?1 AND window=keys.window AND source=keys.source \
                        AND changed_at_unix_millis <= ?2 \
                      ORDER BY changed_at_unix_millis DESC, sample_id DESC LIMIT 1) \
                  WHERE EXISTS (SELECT 1 FROM upstream_subscription_quota_latest_v1 l \
                    WHERE l.upstream_id=?1 AND l.window=keys.window AND l.source=keys.source) \
                ) SELECT upstream_id,window,source,changed_at_unix_millis,sample_id, \
                    utilization,status,resets_at_unix_secs,sample_kind,credits_json \
                  FROM anchors",
            ).bind(record.upstream_id.to_string())
                .bind(u64_to_i64(record.changed_at_unix_millis, "credit as-of timestamp")?)
                .fetch_all(&mut **tx).await.map_err(map_sqlx_error)?;
            let asof_rows = asof_rows
                .into_iter()
                .map(row_to_slim_checkpoint)
                .collect::<StorageResult<Vec<_>>>()?;
            prepared = record.clone();
            change = prepared.prepare_credit_checkpoint(asof_rows, current_rows);
        }
        (
            &prepared,
            change == cc_lb_storage_api::CreditCheckpointChange::Changed,
        )
    } else {
        (record, false)
    };
    let upgrade_paths_json = encode_upgrade_paths(record.upgrade_paths.as_ref())?;
    let credits_json = encode_credits(record.credits.as_ref())?;
    let latest = sqlx::query_as::<_, (bool, Option<i64>)>(
        "SELECT semantic_fingerprint = ?1 OR ( \
             status IS ?2 AND resets_at_unix_secs IS ?3 \
             AND surpassed_threshold IS ?4 AND fallback_percentage IS ?5 \
             AND fallback_available IS ?6 AND overage_in_use IS ?7 \
             AND overage_period_monthly_utilization IS ?8 AND upgrade_paths IS ?9 \
             AND disabled_reason IS ?10 AND extra_usage_enabled IS ?11 \
             AND extra_usage_monthly_limit IS ?12 AND extra_usage_used_credits IS ?13 \
             AND (?19 OR json_remove(credits_json, '$.observations') IS json_remove(?14, '$.observations')) \
             AND (utilization IS ?15 OR (utilization IS NOT NULL AND ?15 IS NOT NULL AND ABS(utilization - ?15) < 0.001)) \
         ), CASE WHEN ?20 THEN changed_at_unix_millis END \
         FROM upstream_subscription_quota_checkpoints_v1 \
         WHERE upstream_id = ?16 AND window = ?17 AND source = ?18 \
           AND EXISTS (SELECT 1 FROM upstream_subscription_quota_latest_v1 l \
             WHERE l.upstream_id = ?16 AND l.window = ?17 AND l.source = ?18) \
         ORDER BY changed_at_unix_millis DESC, sample_id DESC LIMIT 1",
    )
    .bind(&record.semantic_fingerprint.as_bytes()[..])
    .bind(record.status.map(SubscriptionQuotaStatus::as_str))
    .bind(
        record
            .resets_at_unix_secs
            .map(|value| u64_to_i64(value, "subscription quota resets_at_unix_secs"))
            .transpose()?,
    )
    .bind(record.surpassed_threshold)
    .bind(record.fallback_percentage)
    .bind(record.fallback_available)
    .bind(record.overage_in_use)
    .bind(record.overage_period_monthly_utilization)
    .bind(upgrade_paths_json.as_deref())
    .bind(record.disabled_reason.as_deref())
    .bind(record.extra_usage_enabled)
    .bind(record.extra_usage_monthly_limit)
    .bind(record.extra_usage_used_credits)
    .bind(credits_json.as_deref())
    .bind(record.utilization)
    .bind(record.upstream_id.to_string())
    .bind(record.window.as_str())
    .bind(record.source.as_str())
    .bind(credit_state)
    .bind(record.window.is_xai())
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    let (unchanged, previous_xai_at) = latest.unwrap_or_default();

    if !credit_change
        && (unchanged || (credit_state && latest.is_none() && !record.has_quota_state()))
    {
        return Ok(false);
    }
    // The account boundary is itself a checkpoint, so the tail also bounds it.
    let next_xai_at = previous_xai_at
        .map(|at| i64_to_u64(at, "previous xAI quota checkpoint timestamp"))
        .transpose()?
        .map_or(0, |at| at + 1);
    let result = sqlx::query(
        "INSERT INTO upstream_subscription_quota_checkpoints_v1 \
         (upstream_id, window, source, changed_at_unix_millis, sample_id, semantic_fingerprint, \
          sample_kind, representative_claim, utilization, status, resets_at_unix_secs, \
          surpassed_threshold, fallback_percentage, fallback_available, overage_in_use, \
          overage_period_monthly_utilization, upgrade_paths, disabled_reason, extra_usage_enabled, \
          extra_usage_monthly_limit, extra_usage_used_credits, credits_json, ingested_at_unix_millis) \
         VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) \
         ON CONFLICT DO NOTHING",
    )
    .bind(record.upstream_id.to_string())
    .bind(record.window.as_str())
    .bind(record.source.as_str())
    .bind(u64_to_i64(
        record.changed_at_unix_millis.max(next_xai_at),
        "subscription quota checkpoint changed_at_unix_millis",
    )?)
    .bind(record.sample_id.to_string())
    .bind(&record.semantic_fingerprint.as_bytes()[..])
    .bind(record.sample_kind.as_str())
    .bind(&record.representative_claim)
    .bind(record.utilization)
    .bind(record.status.map(SubscriptionQuotaStatus::as_str))
    .bind(
        record
            .resets_at_unix_secs
            .map(|value| u64_to_i64(value, "subscription quota resets_at_unix_secs"))
            .transpose()?,
    )
    .bind(record.surpassed_threshold)
    .bind(record.fallback_percentage)
    .bind(record.fallback_available)
    .bind(record.overage_in_use)
    .bind(record.overage_period_monthly_utilization)
    .bind(upgrade_paths_json)
    .bind(&record.disabled_reason)
    .bind(record.extra_usage_enabled)
    .bind(record.extra_usage_monthly_limit)
    .bind(record.extra_usage_used_credits)
    .bind(credits_json)
    .bind(u64_to_i64(
        record.ingested_at_unix_millis,
        "subscription quota ingested_at_unix_millis",
    )?)
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    Ok(result.rows_affected() == 1)
}

async fn list_slim_checkpoints_for_query(
    storage: &SqliteStorage,
    query: &SubscriptionQuotaCheckpointRangeQuery,
) -> StorageResult<Vec<SubscriptionQuotaSlimCheckpoint>> {
    if query.upstream_ids.is_empty() || query.windows.is_empty() || query.sources.is_empty() {
        return Ok(Vec::new());
    }
    let windows = query.windows.iter().copied().collect::<BTreeSet<_>>();
    let sources = query.sources.iter().copied().collect::<BTreeSet<_>>();
    let upstream_placeholders = placeholders(query.upstream_ids.len());
    let window_placeholders = placeholders(windows.len());
    let source_placeholders = placeholders(sources.len());
    let projection = "checkpoint.upstream_id, checkpoint.window, checkpoint.source, \
                      checkpoint.changed_at_unix_millis, checkpoint.sample_id, \
                      checkpoint.utilization, checkpoint.status, checkpoint.resets_at_unix_secs, \
                      checkpoint.sample_kind, checkpoint.credits_json";
    let sql = format!(
        "WITH anchor_ts AS ( \
             SELECT upstream_id, window, source, MAX(changed_at_unix_millis) AS changed_at_unix_millis \
             FROM upstream_subscription_quota_checkpoints_v1 \
             WHERE upstream_id IN ({upstream_placeholders}) \
             AND window IN ({window_placeholders}) \
             AND source IN ({source_placeholders}) \
             AND changed_at_unix_millis < ? \
             GROUP BY upstream_id, window, source \
         ), \
         anchor_ids AS ( \
             SELECT checkpoint.upstream_id, checkpoint.window, checkpoint.source, \
                    checkpoint.changed_at_unix_millis, MAX(checkpoint.sample_id) AS sample_id \
             FROM upstream_subscription_quota_checkpoints_v1 checkpoint \
             INNER JOIN anchor_ts anchor \
               ON anchor.upstream_id = checkpoint.upstream_id \
              AND anchor.window = checkpoint.window \
              AND anchor.source = checkpoint.source \
              AND anchor.changed_at_unix_millis = checkpoint.changed_at_unix_millis \
             GROUP BY checkpoint.upstream_id, checkpoint.window, checkpoint.source, \
                      checkpoint.changed_at_unix_millis \
         ) \
         SELECT {projection} FROM upstream_subscription_quota_checkpoints_v1 checkpoint \
         INNER JOIN anchor_ids anchor \
           ON anchor.upstream_id = checkpoint.upstream_id \
          AND anchor.window = checkpoint.window \
          AND anchor.source = checkpoint.source \
          AND anchor.changed_at_unix_millis = checkpoint.changed_at_unix_millis \
          AND anchor.sample_id = checkpoint.sample_id \
         UNION ALL \
         SELECT {projection} FROM upstream_subscription_quota_checkpoints_v1 checkpoint \
         WHERE checkpoint.upstream_id IN ({upstream_placeholders}) \
         AND checkpoint.window IN ({window_placeholders}) \
         AND checkpoint.source IN ({source_placeholders}) \
         AND checkpoint.changed_at_unix_millis >= ? \
         AND checkpoint.changed_at_unix_millis <= ? \
         ORDER BY upstream_id ASC, window ASC, source ASC, \
                  changed_at_unix_millis ASC, sample_id ASC"
    );
    let since = u64_to_i64(
        query.since_unix_millis,
        "subscription quota checkpoint since_unix_millis",
    )?;
    let until = u64_to_i64(
        query.until_unix_millis,
        "subscription quota checkpoint until_unix_millis",
    )?;
    let mut q = sqlx::query(AssertSqlSafe(sql));
    q = bind_checkpoint_filters(q, query, &windows, &sources).bind(since);
    q = bind_checkpoint_filters(q, query, &windows, &sources)
        .bind(since)
        .bind(until);

    let start = Instant::now();
    let mut tx = storage.pool().begin().await.map_err(map_sqlx_error)?;
    let rows_result = q.fetch_all(&mut *tx).await.map_err(map_sqlx_error);
    record_storage_operation("quota_slim_checkpoint_range", start, &rows_result);
    storage.record_pool_metrics();
    let rows = rows_result?;
    tx.commit().await.map_err(map_sqlx_error)?;
    rows.into_iter().map(row_to_slim_checkpoint).collect()
}

fn record_storage_operation<T>(operation: &'static str, start: Instant, result: &StorageResult<T>) {
    let status = if result.is_ok() { "ok" } else { "error" };
    metrics::histogram!(
        "cc_lb_storage_operation_duration_seconds",
        "store" => "sqlite",
        "operation" => operation,
        "status" => status
    )
    .record(start.elapsed().as_secs_f64());
    if result.is_err() {
        metrics::counter!(
            "cc_lb_storage_operation_errors_total",
            "store" => "sqlite",
            "operation" => operation
        )
        .increment(1);
    }
}

fn placeholders(count: usize) -> String {
    std::iter::repeat_n("?", count)
        .collect::<Vec<_>>()
        .join(", ")
}

fn bind_checkpoint_filters<'q>(
    mut q: sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments>,
    query: &SubscriptionQuotaCheckpointRangeQuery,
    windows: &BTreeSet<SubscriptionQuotaWindow>,
    sources: &BTreeSet<SubscriptionQuotaSource>,
) -> sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments> {
    for upstream_id in &query.upstream_ids {
        q = q.bind(upstream_id.to_string());
    }
    for window in windows {
        q = q.bind(window.as_str().to_owned());
    }
    for source in sources {
        q = q.bind(source.as_str().to_owned());
    }
    q
}

async fn upsert_latest(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    record: &SubscriptionQuotaSample,
    resumes_account: bool,
) -> StorageResult<bool> {
    let upgrade_paths_json = encode_upgrade_paths(record.upgrade_paths.as_ref())?;
    let credits_json = encode_credits(record.credits.as_ref())?;
    let result = sqlx::query(
        "INSERT INTO upstream_subscription_quota_latest_v1 \
         (upstream_id, window, source, sample_kind, observed_at_unix_millis, sample_id, \
           utilization, status, resets_at_unix_secs, surpassed_threshold, representative_claim, \
           fallback_percentage, fallback_available, overage_in_use, overage_period_monthly_utilization, upgrade_paths, \
           disabled_reason, \
           extra_usage_enabled, extra_usage_monthly_limit, extra_usage_used_credits, credits_json, ingested_at_unix_millis) \
          VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) \
         ON CONFLICT(upstream_id, window, source) DO UPDATE SET \
         sample_kind = excluded.sample_kind, observed_at_unix_millis = excluded.observed_at_unix_millis, \
         sample_id = excluded.sample_id, utilization = excluded.utilization, status = excluded.status, \
         resets_at_unix_secs = excluded.resets_at_unix_secs, surpassed_threshold = excluded.surpassed_threshold, \
          representative_claim = excluded.representative_claim, fallback_percentage = excluded.fallback_percentage, \
          fallback_available = excluded.fallback_available, overage_in_use = excluded.overage_in_use, \
          overage_period_monthly_utilization = excluded.overage_period_monthly_utilization, \
          upgrade_paths = excluded.upgrade_paths, \
          disabled_reason = excluded.disabled_reason, \
         extra_usage_enabled = excluded.extra_usage_enabled, extra_usage_monthly_limit = excluded.extra_usage_monthly_limit, \
         extra_usage_used_credits = excluded.extra_usage_used_credits, credits_json = excluded.credits_json, \
         ingested_at_unix_millis = excluded.ingested_at_unix_millis \
         WHERE CASE WHEN upstream_subscription_quota_latest_v1.sample_id = ?23 THEN ?24 \
                    ELSE excluded.observed_at_unix_millis >= upstream_subscription_quota_latest_v1.observed_at_unix_millis END",
    )
    .bind(record.upstream_id.to_string())
    .bind(record.window.as_str())
    .bind(record.source.as_str())
    .bind(record.sample_kind.as_str())
    .bind(u64_to_i64(record.observed_at_unix_millis, "subscription quota observed_at_unix_millis")?)
    .bind(record.sample_id.to_string())
    .bind(record.utilization)
    .bind(record.status.map(SubscriptionQuotaStatus::as_str))
    .bind(record.resets_at_unix_secs.map(|value| u64_to_i64(value, "subscription quota resets_at_unix_secs")).transpose()?)
    .bind(record.surpassed_threshold)
    .bind(&record.representative_claim)
    .bind(record.fallback_percentage)
    .bind(record.fallback_available)
    .bind(record.overage_in_use)
    .bind(record.overage_period_monthly_utilization)
    .bind(upgrade_paths_json)
    .bind(&record.disabled_reason)
    .bind(record.extra_usage_enabled)
    .bind(record.extra_usage_monthly_limit)
    .bind(record.extra_usage_used_credits)
    .bind(credits_json)
    .bind(u64_to_i64(record.ingested_at_unix_millis, "subscription quota ingested_at_unix_millis")?)
    .bind(record.window.is_xai().then(|| {
        cc_lb_storage_api::upstream_subscription_quota::XAI_QUOTA_HISTORY_BOUNDARY_ID.to_string()
    }))
    .bind(resumes_account)
    .execute(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    Ok(result.rows_affected() == 1)
}

fn encode_upgrade_paths(value: Option<&Vec<String>>) -> StorageResult<Option<String>> {
    match value {
        Some(paths) => {
            serde_json::to_string(paths)
                .map(Some)
                .map_err(|error| StorageError::Corrupted {
                    message: format!(
                        "failed to serialize subscription quota upgrade_paths: {error}"
                    ),
                })
        }
        None => Ok(None),
    }
}

fn decode_upgrade_paths(raw: Option<String>) -> StorageResult<Option<Vec<String>>> {
    match raw {
        Some(text) => {
            serde_json::from_str(&text)
                .map(Some)
                .map_err(|error| StorageError::Corrupted {
                    message: format!("invalid subscription quota upgrade_paths {text}: {error}"),
                })
        }
        None => Ok(None),
    }
}

fn encode_credits(value: Option<&SubscriptionQuotaCredits>) -> StorageResult<Option<String>> {
    value
        .map(serde_json::to_string)
        .transpose()
        .map_err(|error| StorageError::Corrupted {
            message: format!("failed to serialize subscription quota credits: {error}"),
        })
}

fn decode_credits(raw: Option<String>) -> StorageResult<Option<SubscriptionQuotaCredits>> {
    raw.map(|text| {
        serde_json::from_str(&text).map_err(|error| StorageError::Corrupted {
            message: format!("invalid subscription quota credits {text}: {error}"),
        })
    })
    .transpose()
}

pub(super) fn row_to_record(row: SqliteRow) -> StorageResult<SubscriptionQuotaSample> {
    let window = parse_window(&row.try_get::<String, _>("window").map_err(map_sqlx_error)?)?;
    let source = parse_source(&row.try_get::<String, _>("source").map_err(map_sqlx_error)?)?;
    let sample_kind = parse_sample_kind(
        &row.try_get::<String, _>("sample_kind")
            .map_err(map_sqlx_error)?,
    )?;
    let status = row
        .try_get::<Option<String>, _>("status")
        .map_err(map_sqlx_error)?
        .as_deref()
        .map(parse_status)
        .transpose()?;
    let upstream_id = row
        .try_get::<String, _>("upstream_id")
        .map_err(map_sqlx_error)?;
    let sample_id = row
        .try_get::<String, _>("sample_id")
        .map_err(map_sqlx_error)?;

    Ok(SubscriptionQuotaSample {
        upstream_id: parse_uuid(&upstream_id, "subscription quota upstream_id")?,
        window,
        source,
        sample_kind,
        observed_at_unix_millis: i64_to_u64(
            row.try_get("observed_at_unix_millis")
                .map_err(map_sqlx_error)?,
            "subscription quota observed_at_unix_millis",
        )?,
        sample_id: parse_uuid(&sample_id, "subscription quota sample_id")?,
        utilization: row.try_get("utilization").map_err(map_sqlx_error)?,
        status,
        resets_at_unix_secs: row
            .try_get::<Option<i64>, _>("resets_at_unix_secs")
            .map_err(map_sqlx_error)?
            .map(|value| i64_to_u64(value, "subscription quota resets_at_unix_secs"))
            .transpose()?,
        surpassed_threshold: row.try_get("surpassed_threshold").map_err(map_sqlx_error)?,
        representative_claim: row
            .try_get("representative_claim")
            .map_err(map_sqlx_error)?,
        fallback_percentage: row.try_get("fallback_percentage").map_err(map_sqlx_error)?,
        fallback_available: row.try_get("fallback_available").map_err(map_sqlx_error)?,
        overage_in_use: row.try_get("overage_in_use").map_err(map_sqlx_error)?,
        overage_period_monthly_utilization: row
            .try_get("overage_period_monthly_utilization")
            .map_err(map_sqlx_error)?,
        upgrade_paths: decode_upgrade_paths(row.try_get("upgrade_paths").map_err(map_sqlx_error)?)?,
        disabled_reason: row.try_get("disabled_reason").map_err(map_sqlx_error)?,
        extra_usage_enabled: row.try_get("extra_usage_enabled").map_err(map_sqlx_error)?,
        extra_usage_monthly_limit: row
            .try_get("extra_usage_monthly_limit")
            .map_err(map_sqlx_error)?,
        extra_usage_used_credits: row
            .try_get("extra_usage_used_credits")
            .map_err(map_sqlx_error)?,
        credits: decode_credits(row.try_get("credits_json").map_err(map_sqlx_error)?)?,
        ingested_at_unix_millis: i64_to_u64(
            row.try_get("ingested_at_unix_millis")
                .map_err(map_sqlx_error)?,
            "subscription quota ingested_at_unix_millis",
        )?,
    })
}

fn row_to_slim_checkpoint(row: SqliteRow) -> StorageResult<SubscriptionQuotaSlimCheckpoint> {
    let upstream_id = row
        .try_get::<String, _>("upstream_id")
        .map_err(map_sqlx_error)?;
    let sample_id = row
        .try_get::<String, _>("sample_id")
        .map_err(map_sqlx_error)?;
    let status = row
        .try_get::<Option<String>, _>("status")
        .map_err(map_sqlx_error)?
        .as_deref()
        .map(parse_status)
        .transpose()?;

    Ok(SubscriptionQuotaSlimCheckpoint {
        upstream_id: parse_uuid(&upstream_id, "subscription quota checkpoint upstream_id")?,
        window: parse_window(&row.try_get::<String, _>("window").map_err(map_sqlx_error)?)?,
        source: parse_source(&row.try_get::<String, _>("source").map_err(map_sqlx_error)?)?,
        changed_at_unix_millis: i64_to_u64(
            row.try_get("changed_at_unix_millis")
                .map_err(map_sqlx_error)?,
            "subscription quota checkpoint changed_at_unix_millis",
        )?,
        sample_id: parse_uuid(&sample_id, "subscription quota checkpoint sample_id")?,
        utilization: row.try_get("utilization").map_err(map_sqlx_error)?,
        status,
        resets_at_unix_secs: row
            .try_get::<Option<i64>, _>("resets_at_unix_secs")
            .map_err(map_sqlx_error)?
            .map(|value| i64_to_u64(value, "subscription quota resets_at_unix_secs"))
            .transpose()?,
        sample_kind: parse_sample_kind(
            &row.try_get::<String, _>("sample_kind")
                .map_err(map_sqlx_error)?,
        )?,
        credits: decode_credits(row.try_get("credits_json").map_err(map_sqlx_error)?)?,
    })
}

const PROVIDER_LOT_BUCKET_SECS: u64 = 60;
const PROVIDER_LOT_RESET_DROP_THRESHOLD: f64 = 0.5;

struct SlimCheckpointStream {
    checkpoints: Vec<SubscriptionQuotaSlimCheckpoint>,
    next_index: usize,
    current_index: Option<usize>,
}

impl SlimCheckpointStream {
    fn new(mut checkpoints: Vec<SubscriptionQuotaSlimCheckpoint>, start_bucket: u64) -> Self {
        checkpoints
            .sort_by_key(|checkpoint| (checkpoint.changed_at_unix_millis, checkpoint.sample_id));
        let mut next_index = 0;
        while next_index < checkpoints.len()
            && bucket_start_unix_secs(
                checkpoints[next_index].changed_at_unix_millis,
                PROVIDER_LOT_BUCKET_SECS,
            ) < start_bucket
        {
            next_index += 1;
        }
        Self {
            checkpoints,
            current_index: next_index.checked_sub(1),
            next_index,
        }
    }

    fn advance_to_bucket(&mut self, bucket_start: u64) -> bool {
        let mut boundary = false;
        while self.next_index < self.checkpoints.len()
            && bucket_start_unix_secs(
                self.checkpoints[self.next_index].changed_at_unix_millis,
                PROVIDER_LOT_BUCKET_SECS,
            ) == bucket_start
        {
            boundary |= self.checkpoints[self.next_index].is_xai_account_boundary();
            self.current_index = Some(self.next_index);
            self.next_index += 1;
        }
        boundary
    }

    fn current(&self) -> Option<&SubscriptionQuotaSlimCheckpoint> {
        self.current_index.map(|index| &self.checkpoints[index])
    }
}

#[derive(Clone, Copy)]
struct ProviderLotObservation {
    bucket_start_unix_secs: u64,
    observed_at_unix_millis: u64,
    utilization: f64,
    resets_at_unix_secs: Option<u64>,
}

struct ProviderLotCycle {
    first_observed_at_unix_millis: u64,
    last: ProviderLotObservation,
}

fn provider_lots_from_slim_checkpoints(
    checkpoints: Vec<SubscriptionQuotaSlimCheckpoint>,
    query: &SubscriptionQuotaProviderLotQuery,
) -> Vec<SubscriptionQuotaProviderLot> {
    let mut groups = BTreeMap::<
        (Uuid, SubscriptionQuotaWindow),
        BTreeMap<SubscriptionQuotaSource, Vec<SubscriptionQuotaSlimCheckpoint>>,
    >::new();
    for checkpoint in checkpoints {
        if query.current_sources.as_ref().is_some_and(|sources| {
            !sources.contains(&(checkpoint.upstream_id, checkpoint.window, checkpoint.source))
        }) {
            continue;
        }
        groups
            .entry((checkpoint.upstream_id, checkpoint.window))
            .or_default()
            .entry(checkpoint.source)
            .or_default()
            .push(checkpoint);
    }

    let mut lots = Vec::new();
    for ((upstream_id, window), source_checkpoints) in groups {
        let Some(window_secs) = provider_lot_window_secs(window) else {
            continue;
        };
        let mut bucket_start =
            bucket_start_unix_secs(query.since_unix_millis, PROVIDER_LOT_BUCKET_SECS);
        let mut streams = source_checkpoints
            .into_values()
            .map(|checkpoints| SlimCheckpointStream::new(checkpoints, bucket_start))
            .collect::<Vec<_>>();
        if streams.is_empty() {
            continue;
        }
        let end_bucket = bucket_start_unix_secs(query.until_unix_millis, PROVIDER_LOT_BUCKET_SECS);
        let seeded = streams
            .iter()
            .filter_map(SlimCheckpointStream::current)
            .max_by(|left, right| {
                (
                    left.changed_at_unix_millis,
                    left.source.as_str(),
                    left.sample_id,
                )
                    .cmp(&(
                        right.changed_at_unix_millis,
                        right.source.as_str(),
                        right.sample_id,
                    ))
            })
            .and_then(|checkpoint| {
                checkpoint
                    .utilization
                    .map(|utilization| ProviderLotObservation {
                        bucket_start_unix_secs: bucket_start
                            .saturating_sub(PROVIDER_LOT_BUCKET_SECS),
                        observed_at_unix_millis: checkpoint.changed_at_unix_millis,
                        utilization,
                        resets_at_unix_secs: checkpoint.resets_at_unix_secs,
                    })
            });
        let mut cycle = seeded.map(|observation| ProviderLotCycle {
            first_observed_at_unix_millis: observation.observed_at_unix_millis,
            last: observation,
        });
        let mut previous = seeded;
        while bucket_start <= end_bucket {
            let mut account_boundary = false;
            for stream in &mut streams {
                account_boundary |= stream.advance_to_bucket(bucket_start);
            }
            if account_boundary {
                if let Some(completed) = cycle.take() {
                    let end_bucket = completed.last.bucket_start_unix_secs;
                    lots.push(provider_lot_from_cycle(
                        upstream_id,
                        window,
                        query.source_merge,
                        window_secs,
                        completed,
                        end_bucket,
                    ));
                }
                previous = None;
            }
            let latest = streams
                .iter()
                .filter_map(SlimCheckpointStream::current)
                .max_by(|left, right| {
                    (
                        left.changed_at_unix_millis,
                        left.source.as_str(),
                        left.sample_id,
                    )
                        .cmp(&(
                            right.changed_at_unix_millis,
                            right.source.as_str(),
                            right.sample_id,
                        ))
                });
            if let Some(checkpoint) = latest
                && let Some(utilization) = checkpoint.utilization
            {
                let observation = ProviderLotObservation {
                    bucket_start_unix_secs: bucket_start,
                    observed_at_unix_millis: checkpoint.changed_at_unix_millis,
                    utilization,
                    resets_at_unix_secs: checkpoint.resets_at_unix_secs,
                };
                if previous
                    .is_some_and(|previous| provider_lot_starts_new_cycle(previous, observation))
                    && let Some(completed) = cycle.take()
                {
                    lots.push(provider_lot_from_cycle(
                        upstream_id,
                        window,
                        query.source_merge,
                        window_secs,
                        completed,
                        previous.map_or(bucket_start, |value| value.bucket_start_unix_secs),
                    ));
                }
                match &mut cycle {
                    Some(cycle) => cycle.last = observation,
                    None => {
                        cycle = Some(ProviderLotCycle {
                            first_observed_at_unix_millis: observation.observed_at_unix_millis,
                            last: observation,
                        });
                    }
                }
                previous = Some(observation);
            }
            let Some(next_bucket) = bucket_start.checked_add(PROVIDER_LOT_BUCKET_SECS) else {
                break;
            };
            bucket_start = next_bucket;
        }
        if let Some(completed) = cycle {
            lots.push(provider_lot_from_cycle(
                upstream_id,
                window,
                query.source_merge,
                window_secs,
                completed,
                query.evaluation_unix_secs,
            ));
        }
    }
    lots
}

fn provider_lot_starts_new_cycle(
    previous: ProviderLotObservation,
    current: ProviderLotObservation,
) -> bool {
    let reset_changed = match (previous.resets_at_unix_secs, current.resets_at_unix_secs) {
        (Some(left), Some(right)) => left.abs_diff(right) > PROVIDER_LOT_BUCKET_SECS,
        (Some(_), None) | (None, Some(_)) => true,
        (None, None) => false,
    };
    reset_changed || previous.utilization - current.utilization >= PROVIDER_LOT_RESET_DROP_THRESHOLD
}

fn provider_lot_from_cycle(
    upstream_id: Uuid,
    window: SubscriptionQuotaWindow,
    source: SubscriptionQuotaSourceMerge,
    window_secs: u64,
    cycle: ProviderLotCycle,
    evaluation_unix_secs: u64,
) -> SubscriptionQuotaProviderLot {
    SubscriptionQuotaProviderLot {
        upstream_id,
        window,
        source,
        provider_start_unix_secs: cycle
            .last
            .resets_at_unix_secs
            .map(|reset| reset.saturating_sub(window_secs))
            .or(Some(cycle.first_observed_at_unix_millis / 1_000)),
        provider_reset_unix_secs: cycle.last.resets_at_unix_secs,
        observed_at_unix_millis: cycle.last.observed_at_unix_millis,
        evaluation_unix_secs,
        utilization: cycle.last.utilization,
    }
}

const fn provider_lot_window_secs(window: SubscriptionQuotaWindow) -> Option<u64> {
    match window {
        SubscriptionQuotaWindow::FiveHour => Some(5 * 3_600),
        SubscriptionQuotaWindow::SevenDay
        | SubscriptionQuotaWindow::SevenDaySonnet
        | SubscriptionQuotaWindow::SevenDayOpus
        | SubscriptionQuotaWindow::SevenDayFable => Some(7 * 24 * 3_600),
        SubscriptionQuotaWindow::GeminiFiveHour
        | SubscriptionQuotaWindow::ThirdPartyFiveHour
        | SubscriptionQuotaWindow::MuseFiveHour => Some(5 * 3_600),
        SubscriptionQuotaWindow::GeminiSevenDay
        | SubscriptionQuotaWindow::ThirdPartySevenDay
        | SubscriptionQuotaWindow::XaiWeekly
        | SubscriptionQuotaWindow::MuseWeekly => Some(7 * 24 * 3_600),
        SubscriptionQuotaWindow::Overage
        | SubscriptionQuotaWindow::Unified
        | SubscriptionQuotaWindow::XaiMonthly => None,
    }
}

fn bucket_start_unix_secs(timestamp_unix_millis: u64, bucket_secs: u64) -> u64 {
    let timestamp_unix_secs = timestamp_unix_millis / 1_000;
    timestamp_unix_secs / bucket_secs * bucket_secs
}

fn source_matches_merge(
    source: SubscriptionQuotaSource,
    source_merge: SubscriptionQuotaSourceMerge,
) -> bool {
    match source_merge {
        SubscriptionQuotaSourceMerge::Merged => true,
        SubscriptionQuotaSourceMerge::Header => source == SubscriptionQuotaSource::Header,
        SubscriptionQuotaSourceMerge::Api => source == SubscriptionQuotaSource::Api,
    }
}

fn parse_window(value: &str) -> StorageResult<SubscriptionQuotaWindow> {
    SubscriptionQuotaWindow::from_str(value).ok_or_else(|| StorageError::Corrupted {
        message: format!("invalid subscription quota window {value}"),
    })
}

fn parse_source(value: &str) -> StorageResult<SubscriptionQuotaSource> {
    SubscriptionQuotaSource::from_str(value).ok_or_else(|| StorageError::Corrupted {
        message: format!("invalid subscription quota source {value}"),
    })
}

fn parse_status(value: &str) -> StorageResult<SubscriptionQuotaStatus> {
    SubscriptionQuotaStatus::from_str(value).ok_or_else(|| StorageError::Corrupted {
        message: format!("invalid subscription quota status {value}"),
    })
}

fn parse_sample_kind(value: &str) -> StorageResult<SubscriptionQuotaSampleKind> {
    SubscriptionQuotaSampleKind::from_str(value).ok_or_else(|| StorageError::Corrupted {
        message: format!("invalid subscription quota sample kind {value}"),
    })
}

fn parse_uuid(value: &str, field: &str) -> StorageResult<Uuid> {
    Uuid::parse_str(value).map_err(|error| StorageError::Corrupted {
        message: format!("invalid {field} {value}: {error}"),
    })
}

fn u64_to_i64(value: u64, field: &str) -> StorageResult<i64> {
    i64::try_from(value).map_err(|_| StorageError::InvalidInput {
        field: field.to_owned(),
        reason: "value exceeds i64::MAX".to_owned(),
    })
}

fn i64_to_u64(value: i64, field: &str) -> StorageResult<u64> {
    u64::try_from(value).map_err(|_| StorageError::Corrupted {
        message: format!("{field} is negative in sqlite storage"),
    })
}
