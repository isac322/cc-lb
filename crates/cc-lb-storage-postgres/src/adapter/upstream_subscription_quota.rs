use std::collections::BTreeSet;

use async_trait::async_trait;
use cc_lb_domain::SubscriptionQuotaCredits;
use cc_lb_storage_api::{
    ChangeChannel, StorageError, StorageResult, SubscriptionQuotaCheckpointRangeQuery,
    SubscriptionQuotaCheckpointRecord, SubscriptionQuotaPollFence, SubscriptionQuotaProviderLot,
    SubscriptionQuotaProviderLotQuery, SubscriptionQuotaSample, SubscriptionQuotaSampleKind,
    SubscriptionQuotaSlimCheckpoint, SubscriptionQuotaSource, SubscriptionQuotaStatus,
    SubscriptionQuotaWindow, UpstreamSubscriptionQuotaAggregateStore,
    UpstreamSubscriptionQuotaStore,
};
use sqlx::{PgConnection, Row, postgres::PgRow};
use uuid::Uuid;

use crate::{
    adapter::{PostgresStorage, i64_to_u64, meta::lock_meta_value, u64_to_i64},
    error_map::map_sqlx_error,
};

mod aggregate;

#[async_trait]
impl UpstreamSubscriptionQuotaStore for PostgresStorage {
    async fn prune_subscription_quota_checkpoints_before(
        &self,
        cutoff_unix_millis: u64,
        batch_size: usize,
    ) -> StorageResult<u64> {
        if batch_size == 0 {
            return Ok(0);
        }
        let result = sqlx::query(
            r#"DELETE FROM upstream_subscription_quota_checkpoints_v1
               WHERE ctid IN (
                   SELECT old.ctid FROM upstream_subscription_quota_checkpoints_v1 old
                   WHERE old.changed_at_unix_millis < $1
                     AND EXISTS (
                         SELECT 1 FROM upstream_subscription_quota_checkpoints_v1 newer
                         WHERE newer.upstream_id = old.upstream_id
                           AND newer."window" = old."window" AND newer.source = old.source
                           AND newer.changed_at_unix_millis <= $1
                           AND (newer.changed_at_unix_millis, newer.sample_id)
                               > (old.changed_at_unix_millis, old.sample_id)
                     )
                   ORDER BY old.changed_at_unix_millis, old.sample_id LIMIT $2
               )"#,
        )
        .bind(u64_to_i64(
            cutoff_unix_millis,
            "quota checkpoint prune cutoff",
        )?)
        .bind(u64_to_i64(
            batch_size as u64,
            "quota checkpoint prune batch size",
        )?)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(result.rows_affected())
    }

    async fn record_subscription_quota_samples(
        &self,
        records: &[SubscriptionQuotaSample],
    ) -> StorageResult<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        record_samples_in_tx(&mut tx, records, false).await?;
        tx.commit().await.map_err(map_sqlx_error)?;

        // The batch is committed; a failed NOTIFY only delays peer hydration,
        // so log instead of reporting the write as failed.
        let upstream_ids: BTreeSet<Uuid> =
            records.iter().map(|record| record.upstream_id).collect();
        for upstream_id in upstream_ids {
            notify_quota_change(self, upstream_id).await;
        }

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
                field: "subscription_quota_records".to_owned(),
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
        if upstream_ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            "SELECT * FROM upstream_subscription_quota_latest_v1 \
             WHERE upstream_id = ANY($1::uuid[]) \
             ORDER BY upstream_id ASC, \"window\" ASC, source ASC",
        )
        .bind(upstream_ids)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter().map(row_to_record).collect()
    }
}

#[async_trait]
impl UpstreamSubscriptionQuotaAggregateStore for PostgresStorage {
    async fn list_subscription_quota_slim_checkpoints(
        &self,
        query: SubscriptionQuotaCheckpointRangeQuery,
    ) -> StorageResult<Vec<SubscriptionQuotaSlimCheckpoint>> {
        aggregate::list_slim_checkpoints(self, &query).await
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
            "SELECT checkpoint.* \
             FROM unnest($1::uuid[]) AS upstream(id) \
             CROSS JOIN unnest($2::text[]) AS windows(name) \
             CROSS JOIN (VALUES ('header'), ('api')) AS sources(name) \
             CROSS JOIN LATERAL ( \
                 SELECT upstream_id, \"window\", source, changed_at_unix_millis, sample_id, \
                        utilization, status, resets_at_unix_secs, sample_kind, credits_json \
                 FROM upstream_subscription_quota_checkpoints_v1 \
                 WHERE upstream_id = upstream.id AND \"window\" = windows.name AND source = sources.name \
                   AND changed_at_unix_millis <= $3 \
                 ORDER BY changed_at_unix_millis DESC, sample_id DESC LIMIT 1 \
             ) checkpoint",
        )
        .bind(upstream_ids)
        .bind(&windows)
        .bind(u64_to_i64(at_unix_millis, "quota checkpoint cutoff")?)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter()
            .map(aggregate::row_to_slim_checkpoint)
            .collect()
    }

    async fn list_subscription_quota_provider_lots(
        &self,
        query: SubscriptionQuotaProviderLotQuery,
    ) -> StorageResult<Vec<SubscriptionQuotaProviderLot>> {
        aggregate::list_provider_lots(self, &query).await
    }
}

async fn record_subscription_quota_with_fence(
    storage: &PostgresStorage,
    records: &[SubscriptionQuotaSample],
    fence: &SubscriptionQuotaPollFence,
    expected_source: SubscriptionQuotaSource,
) -> StorageResult<bool> {
    if fence.epoch_key.is_empty()
        || records.iter().any(|record| {
            record.upstream_id != fence.upstream_id || record.source != expected_source
        })
    {
        return Err(StorageError::InvalidInput {
            field: "subscription_quota_poll".to_owned(),
            reason: format!(
                "fenced quota write requires an epoch key and {} samples for its fenced upstream",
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
    storage: &PostgresStorage,
    upstream_id: Uuid,
    oauth_token_generation: u64,
    epoch: Option<(&str, Option<&str>)>,
    records: &[SubscriptionQuotaSample],
) -> StorageResult<bool> {
    let mut tx = storage.pool.begin().await.map_err(map_sqlx_error)?;
    if let Some((epoch_key, _)) = epoch {
        lock_meta_value(&mut tx, epoch_key).await?;
    }
    // OAuth rotation and deletion lock the spec row before changing tokens.
    // Keep that lock until quota publication commits, including generation 0
    // when an OAuth token row has not been created yet.
    let active: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM upstream_spec_v1 \
         WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(upstream_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;
    if active.is_none() {
        tx.rollback().await.map_err(map_sqlx_error)?;
        return Ok(false);
    }
    let generation: Option<i64> = sqlx::query_scalar(
        "SELECT oauth_token_generation FROM upstream_oauth_token_v1 \
         WHERE upstream_id = $1 FOR UPDATE",
    )
    .bind(upstream_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;
    let epoch_matches = match epoch {
        Some((epoch_key, expected)) => {
            let current: Option<String> =
                sqlx::query_scalar("SELECT value FROM meta WHERE key = $1")
                    .bind(epoch_key)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(map_sqlx_error)?;
            current.as_deref() == expected
        }
        None => true,
    };
    if i64_to_u64(generation.unwrap_or_default(), "oauth token generation")?
        != oauth_token_generation
        || !epoch_matches
    {
        tx.rollback().await.map_err(map_sqlx_error)?;
        return Ok(false);
    }
    record_samples_in_tx(&mut tx, records, true).await?;
    tx.commit().await.map_err(map_sqlx_error)?;
    if !records.is_empty() {
        notify_quota_change(storage, upstream_id).await;
    }
    Ok(true)
}

/// Deletes the current quota readings of an OpenAI or Gemini OAuth upstream
/// inside the caller's credential-replacement transaction, which already
/// holds the spec row lock. Checkpoint history is kept, and xAI keeps its own
/// boundary handling. The credit lock orders the delete with concurrent
/// credit read-merge-writes for the same upstream.
pub(crate) async fn reset_current_oauth_quota_in_tx(
    conn: &mut PgConnection,
    upstream_id: Uuid,
) -> StorageResult<()> {
    lock_credit_upstreams(conn, std::iter::once(upstream_id)).await?;
    sqlx::query(
        "DELETE FROM upstream_subscription_quota_latest_v1
         WHERE upstream_id = $1
           AND EXISTS (SELECT 1 FROM upstream_spec_v1
                       WHERE id = $1 AND kind IN ('openai_oauth','gemini_oauth','muse_oauth'))",
    )
    .bind(upstream_id)
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;
    Ok(())
}

async fn record_samples_in_tx(
    conn: &mut PgConnection,
    records: &[SubscriptionQuotaSample],
    generation_fenced: bool,
) -> StorageResult<()> {
    lock_credit_upstreams(conn, records.iter().map(|record| record.upstream_id)).await?;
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
                 WHERE upstream_id = $1 AND \"window\" = $2 AND source = $3",
            )
            .bind(incoming.upstream_id)
            .bind(incoming.window.as_str())
            .bind(incoming.source.as_str())
            .fetch_optional(&mut *conn)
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
        if is_xai && !upsert_latest(conn, &record, resumes_account).await? {
            continue;
        }
        if record.sample_kind != SubscriptionQuotaSampleKind::Absent {
            insert_checkpoint_if_changed(conn, &SubscriptionQuotaCheckpointRecord::from(&*record))
                .await?;
        }
        if !is_xai {
            upsert_latest(conn, &record, false).await?;
        }
    }
    Ok(())
}

async fn notify_quota_change(storage: &PostgresStorage, upstream_id: Uuid) {
    if let Err(error) = sqlx::query("SELECT pg_notify($1, $2)")
        .bind(ChangeChannel::SubscriptionQuota.postgres_channel())
        .bind(upstream_id.to_string())
        .execute(&storage.pool)
        .await
    {
        tracing::warn!(%error, "subscription quota change notify failed");
    }
}

async fn lock_credit_upstreams(
    conn: &mut PgConnection,
    upstream_ids: impl Iterator<Item = Uuid>,
) -> StorageResult<()> {
    for id in upstream_ids.collect::<BTreeSet<_>>() {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("credit:{id}"))
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx_error)?;
    }
    Ok(())
}

async fn insert_checkpoint_if_changed(
    conn: &mut PgConnection,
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
            r#"WITH keys("window", source) AS (
                VALUES ('unified','header'),('unified','api'),('overage','header'),('overage','api')
            ), anchors AS (
                SELECT anchor.* FROM keys CROSS JOIN LATERAL (
                    SELECT * FROM upstream_subscription_quota_checkpoints_v1
                    WHERE upstream_id=$1 AND "window"=keys."window" AND source=keys.source
                    ORDER BY changed_at_unix_millis DESC, sample_id DESC LIMIT 1
                ) anchor
                WHERE EXISTS (SELECT 1 FROM upstream_subscription_quota_latest_v1 l
                    WHERE l.upstream_id=$1 AND l."window"=keys."window" AND l.source=keys.source)
            ) SELECT upstream_id,"window",source,changed_at_unix_millis,sample_id,
                utilization,status,resets_at_unix_secs,sample_kind,credits_json
              FROM anchors
              UNION ALL SELECT upstream_id,"window",source,observed_at_unix_millis,sample_id,
                utilization,status,resets_at_unix_secs,sample_kind,credits_json
              FROM upstream_subscription_quota_latest_v1
              WHERE upstream_id=$1 AND "window" IN ('unified','overage')"#,
        )
        .bind(record.upstream_id)
        .fetch_all(&mut *conn)
        .await
        .map_err(map_sqlx_error)?;
        let current_rows = current_rows
            .into_iter()
            .map(aggregate::row_to_slim_checkpoint)
            .collect::<StorageResult<Vec<_>>>()?;
        prepared = record.clone();
        let mut change =
            prepared.prepare_credit_checkpoint(current_rows.clone(), current_rows.clone());
        if change == cc_lb_storage_api::CreditCheckpointChange::Older {
            let asof_rows = sqlx::query(
                r#"WITH keys("window", source) AS (
                    VALUES ('unified','header'),('unified','api'),('overage','header'),('overage','api')
                ), anchors AS (
                    SELECT anchor.* FROM keys CROSS JOIN LATERAL (
                        SELECT * FROM upstream_subscription_quota_checkpoints_v1
                        WHERE upstream_id=$1 AND "window"=keys."window" AND source=keys.source
                          AND changed_at_unix_millis <= $2
                        ORDER BY changed_at_unix_millis DESC, sample_id DESC LIMIT 1
                    ) anchor
                    WHERE EXISTS (SELECT 1 FROM upstream_subscription_quota_latest_v1 l
                        WHERE l.upstream_id=$1 AND l."window"=keys."window" AND l.source=keys.source)
                ) SELECT upstream_id,"window",source,changed_at_unix_millis,sample_id,
                    utilization,status,resets_at_unix_secs,sample_kind,credits_json
                  FROM anchors"#,
            ).bind(record.upstream_id)
                .bind(u64_to_i64(record.changed_at_unix_millis, "credit as-of timestamp")?)
                .fetch_all(&mut *conn).await.map_err(map_sqlx_error)?;
            let asof_rows = asof_rows
                .into_iter()
                .map(aggregate::row_to_slim_checkpoint)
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
    let latest = sqlx::query_as::<_, (Vec<u8>, bool, Option<i64>)>(
        r#"SELECT semantic_fingerprint,
                  status IS NOT DISTINCT FROM $4::text
                  AND resets_at_unix_secs IS NOT DISTINCT FROM $5::bigint
                  AND surpassed_threshold IS NOT DISTINCT FROM $6::double precision
                  AND fallback_percentage IS NOT DISTINCT FROM $7::double precision
                  AND fallback_available IS NOT DISTINCT FROM $8::boolean
                  AND overage_in_use IS NOT DISTINCT FROM $9::boolean
                  AND overage_period_monthly_utilization IS NOT DISTINCT FROM $10::double precision
                  AND upgrade_paths IS NOT DISTINCT FROM $11::text
                  AND disabled_reason IS NOT DISTINCT FROM $12::text
                  AND extra_usage_enabled IS NOT DISTINCT FROM $13::boolean
                  AND extra_usage_monthly_limit IS NOT DISTINCT FROM $14::double precision
                  AND extra_usage_used_credits IS NOT DISTINCT FROM $15::double precision
                  AND ($18::boolean OR (credits_json::jsonb - 'observations') IS NOT DISTINCT FROM ($16::jsonb - 'observations'))
                  AND (utilization IS NOT DISTINCT FROM $17::double precision
                       OR (utilization IS NOT NULL AND $17::double precision IS NOT NULL
                           AND ABS(utilization - $17) < 0.001)) AS within_deadband,
                  CASE WHEN $19::boolean THEN changed_at_unix_millis END
           FROM upstream_subscription_quota_checkpoints_v1
           WHERE upstream_id = $1 AND "window" = $2 AND source = $3
             AND EXISTS (SELECT 1 FROM upstream_subscription_quota_latest_v1 l
                 WHERE l.upstream_id = $1 AND l."window" = $2 AND l.source = $3)
           ORDER BY changed_at_unix_millis DESC, sample_id DESC LIMIT 1"#,
    )
    .bind(record.upstream_id)
    .bind(record.window.as_str())
    .bind(record.source.as_str())
    .bind(record.status.map(SubscriptionQuotaStatus::as_str))
    .bind(
        record
            .resets_at_unix_secs
            .map(|value| u64_to_i64(value, "quota reset timestamp"))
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
    .bind(credit_state)
    .bind(record.window.is_xai())
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;
    if !credit_change
        && (latest
            .as_ref()
            .is_some_and(|(fingerprint, within_deadband, _)| {
                fingerprint.as_slice() == &record.semantic_fingerprint.as_bytes()[..]
                    || *within_deadband
            })
            || (credit_state && latest.is_none() && !record.has_quota_state()))
    {
        return Ok(false);
    }
    // The account boundary is itself a checkpoint, so the tail also bounds it.
    let next_xai_at = latest
        .and_then(|(_, _, at)| at)
        .map(|at| i64_to_u64(at, "previous xAI quota checkpoint timestamp"))
        .transpose()?
        .map_or(0, |at| at + 1);
    let result = sqlx::query(
        "INSERT INTO upstream_subscription_quota_checkpoints_v1 \
         (upstream_id, \"window\", source, changed_at_unix_millis, sample_id, semantic_fingerprint, \
          sample_kind, representative_claim, utilization, status, resets_at_unix_secs, \
          surpassed_threshold, fallback_percentage, fallback_available, overage_in_use, \
          overage_period_monthly_utilization, upgrade_paths, disabled_reason, extra_usage_enabled, \
          extra_usage_monthly_limit, extra_usage_used_credits, credits_json, ingested_at_unix_millis) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23) \
         ON CONFLICT DO NOTHING",
    )
    .bind(record.upstream_id)
    .bind(record.window.as_str())
    .bind(record.source.as_str())
    .bind(u64_to_i64(
        record.changed_at_unix_millis.max(next_xai_at),
        "subscription quota checkpoint changed_at_unix_millis",
    )?)
    .bind(record.sample_id)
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
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;
    Ok(result.rows_affected() == 1)
}

async fn upsert_latest(
    conn: &mut PgConnection,
    record: &SubscriptionQuotaSample,
    resumes_account: bool,
) -> StorageResult<bool> {
    let upgrade_paths_json = encode_upgrade_paths(record.upgrade_paths.as_ref())?;
    let credits_json = encode_credits(record.credits.as_ref())?;
    let result = sqlx::query(
        "INSERT INTO upstream_subscription_quota_latest_v1 \
         (upstream_id, \"window\", source, sample_kind, observed_at_unix_millis, sample_id, \
           utilization, status, resets_at_unix_secs, surpassed_threshold, representative_claim, \
           fallback_percentage, fallback_available, overage_in_use, overage_period_monthly_utilization, upgrade_paths, \
           disabled_reason, \
           extra_usage_enabled, extra_usage_monthly_limit, extra_usage_used_credits, credits_json, ingested_at_unix_millis) \
          VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22) \
         ON CONFLICT (upstream_id, \"window\", source) DO UPDATE SET \
         sample_kind = EXCLUDED.sample_kind, observed_at_unix_millis = EXCLUDED.observed_at_unix_millis, \
         sample_id = EXCLUDED.sample_id, utilization = EXCLUDED.utilization, status = EXCLUDED.status, \
         resets_at_unix_secs = EXCLUDED.resets_at_unix_secs, surpassed_threshold = EXCLUDED.surpassed_threshold, \
          representative_claim = EXCLUDED.representative_claim, fallback_percentage = EXCLUDED.fallback_percentage, \
          fallback_available = EXCLUDED.fallback_available, overage_in_use = EXCLUDED.overage_in_use, \
          overage_period_monthly_utilization = EXCLUDED.overage_period_monthly_utilization, \
          upgrade_paths = EXCLUDED.upgrade_paths, \
          disabled_reason = EXCLUDED.disabled_reason, \
         extra_usage_enabled = EXCLUDED.extra_usage_enabled, extra_usage_monthly_limit = EXCLUDED.extra_usage_monthly_limit, \
         extra_usage_used_credits = EXCLUDED.extra_usage_used_credits, credits_json = EXCLUDED.credits_json, \
         ingested_at_unix_millis = EXCLUDED.ingested_at_unix_millis \
         WHERE CASE WHEN upstream_subscription_quota_latest_v1.sample_id = $23 THEN $24 \
                    ELSE EXCLUDED.observed_at_unix_millis >= upstream_subscription_quota_latest_v1.observed_at_unix_millis END",
    )
    .bind(record.upstream_id)
    .bind(record.window.as_str())
    .bind(record.source.as_str())
    .bind(record.sample_kind.as_str())
    .bind(u64_to_i64(record.observed_at_unix_millis, "subscription quota observed_at_unix_millis")?)
    .bind(record.sample_id)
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
    .bind(record.window.is_xai().then_some(
        cc_lb_storage_api::upstream_subscription_quota::XAI_QUOTA_HISTORY_BOUNDARY_ID,
    ))
    .bind(resumes_account)
    .execute(conn)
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

fn row_to_record(row: PgRow) -> StorageResult<SubscriptionQuotaSample> {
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
    Ok(SubscriptionQuotaSample {
        upstream_id: row.try_get("upstream_id").map_err(map_sqlx_error)?,
        window,
        source,
        sample_kind,
        observed_at_unix_millis: i64_to_u64(
            row.try_get("observed_at_unix_millis")
                .map_err(map_sqlx_error)?,
            "subscription quota observed_at_unix_millis",
        )?,
        sample_id: row.try_get("sample_id").map_err(map_sqlx_error)?,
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
