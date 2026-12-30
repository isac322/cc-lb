use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    time::Instant,
};

use async_trait::async_trait;
use cc_lb_storage_api::{
    StorageError, StorageResult, UpstreamAffinityBinding, UpstreamAffinityKey,
    UpstreamAffinityKind, UpstreamAffinityStore,
};
use sqlx::{Postgres, QueryBuilder, Row};

use crate::{
    adapter::{PostgresStorage, i64_to_u64, u64_to_i64},
    error_map::map_sqlx_error,
};

// Bound each transaction statement's row and array-encoding work.
const BINDINGS_PER_QUERY: usize = 128;
const RESOLVE_KEYS_PER_QUERY: usize = 1_000;

const BIND_UPSTREAM_AFFINITIES_SQL: &str = "\
    INSERT INTO upstream_affinity_v1 \
      (principal_id, provider, kind, value_sha256, upstream_id, owner_epoch, observed_at_unix_secs, expires_at_unix_secs) \
    SELECT input.principal_id, input.provider, input.kind, input.value_sha256, input.upstream_id, input.owner_epoch, input.observed_at_unix_secs, input.expires_at_unix_secs \
    FROM UNNEST( \
      $1::text[], $2::text[], $3::text[], $4::bytea[], $5::uuid[], $6::bigint[], $7::bigint[], $8::bigint[] \
    ) AS input(principal_id, provider, kind, value_sha256, upstream_id, owner_epoch, observed_at_unix_secs, expires_at_unix_secs) \
    JOIN upstream_spec_v1 spec ON spec.id = input.upstream_id \
      AND ((input.kind NOT IN ('gemini_cached_content','gemini_file_id','gemini_voice','gemini_interaction_id') AND input.provider <> 'muse') OR (spec.kind IN ('gemini_api_key','vertex_api_key','vertex_credential','muse_api_key','muse_oauth') AND spec.deleted_at IS NULL AND spec.owner_epoch = input.owner_epoch)) \
    ON CONFLICT(principal_id, provider, kind, value_sha256) DO UPDATE SET \
      upstream_id = CASE WHEN \
        (upstream_affinity_v1.expires_at_unix_secs IS NOT NULL AND upstream_affinity_v1.expires_at_unix_secs <= $9) \
        OR (upstream_affinity_v1.expires_at_unix_secs IS NULL AND upstream_affinity_v1.observed_at_unix_secs <= $10::bigint) \
        THEN EXCLUDED.upstream_id ELSE upstream_affinity_v1.upstream_id END, \
      owner_epoch = EXCLUDED.owner_epoch, \
      observed_at_unix_secs = CASE WHEN \
        (upstream_affinity_v1.expires_at_unix_secs IS NOT NULL AND upstream_affinity_v1.expires_at_unix_secs <= $9) \
        OR (upstream_affinity_v1.expires_at_unix_secs IS NULL AND upstream_affinity_v1.observed_at_unix_secs <= $10::bigint) \
        THEN EXCLUDED.observed_at_unix_secs \
        ELSE GREATEST(upstream_affinity_v1.observed_at_unix_secs, EXCLUDED.observed_at_unix_secs) END, \
      expires_at_unix_secs = CASE WHEN \
        (upstream_affinity_v1.expires_at_unix_secs IS NOT NULL AND upstream_affinity_v1.expires_at_unix_secs <= $9) \
        OR (upstream_affinity_v1.expires_at_unix_secs IS NULL AND upstream_affinity_v1.observed_at_unix_secs <= $10::bigint) \
        THEN EXCLUDED.expires_at_unix_secs \
        ELSE GREATEST(upstream_affinity_v1.expires_at_unix_secs, EXCLUDED.expires_at_unix_secs) END \
    WHERE upstream_affinity_v1.upstream_id = EXCLUDED.upstream_id \
       OR (upstream_affinity_v1.expires_at_unix_secs IS NOT NULL AND upstream_affinity_v1.expires_at_unix_secs <= $9) \
       OR (upstream_affinity_v1.expires_at_unix_secs IS NULL AND upstream_affinity_v1.observed_at_unix_secs <= $10::bigint)";

#[async_trait]
impl UpstreamAffinityStore for PostgresStorage {
    async fn read_upstream_owner_epoch(
        &self,
        upstream_id: cc_lb_storage_api::UpstreamRecordId,
        expected_spec_revision: u64,
    ) -> StorageResult<Option<u64>> {
        let epoch: Option<i64> = sqlx::query_scalar(
            "SELECT owner_epoch FROM upstream_spec_v1 \
             WHERE id = $1 AND spec_revision = $2 AND deleted_at IS NULL",
        )
        .bind(upstream_id)
        .bind(u64_to_i64(
            expected_spec_revision,
            "upstream spec revision",
        )?)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        epoch
            .map(|value| i64_to_u64(value, "upstream owner epoch"))
            .transpose()
    }

    async fn resolve_upstream_affinities(
        &self,
        keys: &[UpstreamAffinityKey],
        now_unix_secs: u64,
        ttl_secs: u64,
    ) -> StorageResult<Vec<UpstreamAffinityBinding>> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }

        let start = Instant::now();
        let result = async {
            record_affinity_batch_keys("upstream_affinity_resolve", keys.len());

            let now = u64_to_i64(now_unix_secs, "upstream affinity resolve time")?;
            let cutoff = retention_cutoff(now_unix_secs, ttl_secs)
                .map(|value| u64_to_i64(value, "upstream affinity retention cutoff"))
                .transpose()?;
            let mut bindings = Vec::new();
            for chunk in keys.chunks(RESOLVE_KEYS_PER_QUERY) {
                let mut query = QueryBuilder::<Postgres>::new(
                    "SELECT affinity.principal_id, affinity.provider, affinity.kind, affinity.value_sha256, affinity.upstream_id, affinity.owner_epoch, affinity.observed_at_unix_secs, affinity.expires_at_unix_secs \
                     FROM upstream_affinity_v1 affinity \
                     JOIN upstream_spec_v1 spec ON spec.id = affinity.upstream_id \
                     WHERE ((affinity.kind NOT IN ('gemini_cached_content','gemini_file_id','gemini_voice','gemini_interaction_id') AND affinity.provider <> 'muse') \
                        OR (spec.deleted_at IS NULL AND affinity.owner_epoch = spec.owner_epoch)) \
                       AND CASE WHEN affinity.expires_at_unix_secs IS NULL THEN (",
                );
                query
                    .push_bind(cutoff)
                    .push("::bigint IS NULL OR affinity.observed_at_unix_secs > ")
                    .push_bind(cutoff)
                    .push(") ELSE affinity.expires_at_unix_secs > ")
                    .push_bind(now)
                    .push(" END AND (");
                for (index, key) in chunk.iter().enumerate() {
                    if index > 0 {
                        query.push(" OR ");
                    }
                    query
                        .push("(affinity.principal_id = ")
                        .push_bind(&key.principal_id)
                        .push(" AND affinity.provider = ")
                        .push_bind(&key.provider)
                        .push(" AND affinity.kind = ")
                        .push_bind(key.kind.as_str())
                        .push(" AND affinity.value_sha256 = ")
                        .push_bind(key.value_sha256.as_slice())
                        .push(")");
                }
                query.push(") ORDER BY affinity.principal_id, affinity.provider, affinity.kind, affinity.value_sha256");

                let rows = query
                    .build()
                    .fetch_all(&self.pool)
                    .await
                    .map_err(map_sqlx_error)?;
                bindings.reserve(rows.len());
                for row in rows {
                    bindings.push(row_to_binding(row)?);
                }
            }
            Ok(bindings)
        }
        .await;
        record_storage_operation("upstream_affinity_resolve", start, &result);
        result
    }

    async fn bind_upstream_affinities(
        &self,
        bindings: &[UpstreamAffinityBinding],
        now_unix_secs: u64,
        ttl_secs: u64,
    ) -> StorageResult<()> {
        if bindings.is_empty() {
            return Ok(());
        }

        let start = Instant::now();
        let result = async {
            record_affinity_batch_keys("upstream_affinity_bind", bindings.len());

            let bindings = prepare_bindings(bindings)?;
            let now = u64_to_i64(now_unix_secs, "upstream affinity bind time")?;
            let cutoff = retention_cutoff(now_unix_secs, ttl_secs)
                .map(|value| u64_to_i64(value, "upstream affinity retention cutoff"))
                .transpose()?;
            let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
            let mut fenced_upstreams = HashSet::new();
            let chunk_capacity = bindings.len().min(BINDINGS_PER_QUERY);
            let mut principal_ids = Vec::<&str>::with_capacity(chunk_capacity);
            let mut providers = Vec::<&str>::with_capacity(chunk_capacity);
            let mut kinds = Vec::<&str>::with_capacity(chunk_capacity);
            let mut value_sha256s = Vec::<&[u8]>::with_capacity(chunk_capacity);
            let mut upstream_ids = Vec::with_capacity(chunk_capacity);
            let mut owner_epochs = Vec::with_capacity(chunk_capacity);
            let mut observed_at_unix_secs = Vec::with_capacity(chunk_capacity);
            let mut expires_at_unix_secs = Vec::with_capacity(chunk_capacity);

            for chunk in bindings.chunks(BINDINGS_PER_QUERY) {
                principal_ids.clear();
                providers.clear();
                kinds.clear();
                value_sha256s.clear();
                upstream_ids.clear();
                owner_epochs.clear();
                observed_at_unix_secs.clear();
                expires_at_unix_secs.clear();

                for binding in chunk {
                    if binding.key.is_owner_epoch_fenced()
                        && fenced_upstreams.insert((binding.upstream_id, binding.owner_epoch))
                    {
                        let current_epoch: Option<i64> = sqlx::query_scalar(
                            "SELECT owner_epoch FROM upstream_spec_v1 \
                             WHERE id = $1 AND kind IN ('gemini_api_key','vertex_api_key','vertex_credential','muse_api_key','muse_oauth') AND deleted_at IS NULL FOR SHARE",
                        )
                        .bind(binding.upstream_id)
                        .fetch_optional(&mut *tx)
                        .await
                        .map_err(map_sqlx_error)?;
                        if current_epoch != Some(binding.owner_epoch) {
                            tx.rollback().await.map_err(map_sqlx_error)?;
                            return Err(StorageError::Conflict {
                                message: "upstream affinity owner epoch is stale".to_owned(),
                            });
                        }
                    }
                    principal_ids.push(binding.key.principal_id.as_str());
                    providers.push(binding.key.provider.as_str());
                    kinds.push(binding.key.kind.as_str());
                    value_sha256s.push(binding.key.value_sha256.as_slice());
                    upstream_ids.push(binding.upstream_id);
                    owner_epochs.push(binding.owner_epoch);
                    observed_at_unix_secs.push(binding.observed_at_unix_secs);
                    expires_at_unix_secs.push(binding.expires_at_unix_secs);
                }

                let result = sqlx::query(BIND_UPSTREAM_AFFINITIES_SQL)
                    .bind(&principal_ids)
                    .bind(&providers)
                    .bind(&kinds)
                    .bind(&value_sha256s)
                    .bind(&upstream_ids)
                    .bind(&owner_epochs)
                    .bind(&observed_at_unix_secs)
                    .bind(&expires_at_unix_secs)
                    .bind(now)
                    .bind(cutoff)
                    .execute(&mut *tx)
                    .await
                    .map_err(map_sqlx_error)?;
                if result.rows_affected() != chunk.len() as u64 {
                    tx.rollback().await.map_err(map_sqlx_error)?;
                    return Err(StorageError::Conflict {
                        message: "upstream affinity is already bound to a different upstream"
                            .to_owned(),
                    });
                }
            }
            tx.commit().await.map_err(map_sqlx_error)
        }
        .await;
        record_storage_operation("upstream_affinity_bind", start, &result);
        result
    }

    async fn unbind_upstream_affinities(&self, keys: &[UpstreamAffinityKey]) -> StorageResult<()> {
        if keys.is_empty() {
            return Ok(());
        }
        let start = Instant::now();
        let result = async {
            record_affinity_batch_keys("upstream_affinity_unbind", keys.len());
            let principal_ids: Vec<&str> =
                keys.iter().map(|key| key.principal_id.as_str()).collect();
            let providers: Vec<&str> = keys.iter().map(|key| key.provider.as_str()).collect();
            let kinds: Vec<&str> = keys.iter().map(|key| key.kind.as_str()).collect();
            let value_sha256s: Vec<&[u8]> =
                keys.iter().map(|key| key.value_sha256.as_slice()).collect();
            sqlx::query(
                "DELETE FROM upstream_affinity_v1 AS target \
                 USING UNNEST($1::text[], $2::text[], $3::text[], $4::bytea[]) \
                     AS input(principal_id, provider, kind, value_sha256) \
                 WHERE target.principal_id = input.principal_id \
                   AND target.provider = input.provider \
                   AND target.kind = input.kind \
                   AND target.value_sha256 = input.value_sha256",
            )
            .bind(&principal_ids)
            .bind(&providers)
            .bind(&kinds)
            .bind(&value_sha256s)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            Ok(())
        }
        .await;
        record_storage_operation("upstream_affinity_unbind", start, &result);
        result
    }

    async fn purge_expired_upstream_affinities(
        &self,
        now_unix_secs: u64,
        ttl_secs: u64,
        batch_size: usize,
    ) -> StorageResult<u64> {
        if batch_size == 0 {
            return Ok(0);
        }

        let start = Instant::now();
        let result = async {
            let now = u64_to_i64(now_unix_secs, "upstream affinity purge time")?;
            let limit = i64::try_from(batch_size).unwrap_or(i64::MAX);
            let cutoff = retention_cutoff(now_unix_secs, ttl_secs)
                .map(|value| u64_to_i64(value, "upstream affinity retention cutoff"))
                .transpose()?;
            let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;

            let mut deleted = sqlx::query(
                "WITH candidates AS ( \
                   SELECT ctid \
                   FROM upstream_affinity_v1 \
                   WHERE expires_at_unix_secs IS NOT NULL AND expires_at_unix_secs <= $1 \
                   ORDER BY expires_at_unix_secs \
                   LIMIT $2 FOR UPDATE SKIP LOCKED \
                 ) \
                 DELETE FROM upstream_affinity_v1 AS target \
                 WHERE target.ctid = ANY(ARRAY(SELECT ctid FROM candidates)) \
                   AND target.expires_at_unix_secs IS NOT NULL \
                   AND target.expires_at_unix_secs <= $1",
            )
            .bind(now)
            .bind(limit)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
            .rows_affected();

            if let Some(cutoff) = cutoff {
                let remaining = batch_size.saturating_sub(deleted as usize);
                if remaining > 0 {
                    deleted += sqlx::query(
                        "WITH candidates AS ( \
                           SELECT ctid \
                           FROM upstream_affinity_v1 \
                           WHERE expires_at_unix_secs IS NULL AND observed_at_unix_secs <= $1 \
                           ORDER BY observed_at_unix_secs \
                           LIMIT $2 FOR UPDATE SKIP LOCKED \
                         ) \
                         DELETE FROM upstream_affinity_v1 AS target \
                         WHERE target.ctid = ANY(ARRAY(SELECT ctid FROM candidates)) \
                           AND target.expires_at_unix_secs IS NULL AND target.observed_at_unix_secs <= $1",
                    )
                    .bind(cutoff)
                    .bind(i64::try_from(remaining).unwrap_or(i64::MAX))
                    .execute(&mut *tx)
                    .await
                    .map_err(map_sqlx_error)?
                    .rows_affected();
                }
            }

            tx.commit().await.map_err(map_sqlx_error)?;
            Ok(deleted)
        }
        .await;
        record_storage_operation("upstream_affinity_purge", start, &result);
        result
    }
}

fn record_storage_operation<T>(operation: &'static str, start: Instant, result: &StorageResult<T>) {
    let status = if result.is_ok() { "ok" } else { "error" };
    metrics::histogram!(
        "cc_lb_storage_operation_duration_seconds",
        "store" => "postgres",
        "operation" => operation,
        "status" => status
    )
    .record(start.elapsed().as_secs_f64());
    if result.is_err() {
        metrics::counter!(
            "cc_lb_storage_operation_errors_total",
            "store" => "postgres",
            "operation" => operation
        )
        .increment(1);
    }
}

fn record_affinity_batch_keys(operation: &'static str, count: usize) {
    metrics::histogram!(
        "cc_lb_upstream_affinity_batch_keys",
        "store" => "postgres",
        "operation" => operation
    )
    .record(count as f64);
}

fn retention_cutoff(now_unix_secs: u64, ttl_secs: u64) -> Option<u64> {
    now_unix_secs.checked_sub(ttl_secs)
}

struct PreparedAffinityBinding<'a> {
    key: &'a UpstreamAffinityKey,
    upstream_id: uuid::Uuid,
    owner_epoch: i64,
    observed_at_unix_secs: i64,
    expires_at_unix_secs: Option<i64>,
}

fn prepare_bindings(
    bindings: &[UpstreamAffinityBinding],
) -> StorageResult<Vec<PreparedAffinityBinding<'_>>> {
    let mut prepared = Vec::<PreparedAffinityBinding<'_>>::with_capacity(bindings.len());
    let mut indexes = HashMap::<&UpstreamAffinityKey, usize>::with_capacity(bindings.len());

    for binding in bindings {
        let owner_epoch = u64_to_i64(binding.owner_epoch, "upstream affinity owner epoch")?;
        let observed_at_unix_secs = u64_to_i64(
            binding.observed_at_unix_secs,
            "upstream affinity observed_at_unix_secs",
        )?;
        let expires_at_unix_secs = binding
            .expires_at_unix_secs
            .map(|value| u64_to_i64(value, "upstream affinity expires_at_unix_secs"))
            .transpose()?;

        match indexes.entry(&binding.key) {
            Entry::Vacant(entry) => {
                entry.insert(prepared.len());
                prepared.push(PreparedAffinityBinding {
                    key: &binding.key,
                    upstream_id: binding.upstream_id,
                    owner_epoch,
                    observed_at_unix_secs,
                    expires_at_unix_secs,
                });
            }
            Entry::Occupied(entry) => {
                let existing = &mut prepared[*entry.get()];
                if existing.upstream_id != binding.upstream_id
                    || existing.owner_epoch != owner_epoch
                {
                    return Err(StorageError::Conflict {
                        message: "upstream affinity owner epoch or target conflict".to_owned(),
                    });
                }
                existing.observed_at_unix_secs =
                    existing.observed_at_unix_secs.max(observed_at_unix_secs);
                existing.expires_at_unix_secs =
                    existing.expires_at_unix_secs.max(expires_at_unix_secs);
            }
        }
    }

    prepared.sort_unstable_by(|left, right| {
        left.key
            .principal_id
            .cmp(&right.key.principal_id)
            .then_with(|| left.key.provider.cmp(&right.key.provider))
            .then_with(|| left.key.kind.as_str().cmp(right.key.kind.as_str()))
            .then_with(|| left.key.value_sha256.cmp(&right.key.value_sha256))
    });

    Ok(prepared)
}

fn row_to_binding(row: sqlx::postgres::PgRow) -> StorageResult<UpstreamAffinityBinding> {
    let digest: Vec<u8> = row.try_get("value_sha256").map_err(map_sqlx_error)?;
    Ok(UpstreamAffinityBinding {
        key: UpstreamAffinityKey {
            principal_id: row.try_get("principal_id").map_err(map_sqlx_error)?,
            provider: row.try_get("provider").map_err(map_sqlx_error)?,
            kind: affinity_kind_from_db(
                &row.try_get::<String, _>("kind").map_err(map_sqlx_error)?,
            )?,
            value_sha256: digest
                .try_into()
                .map_err(|value: Vec<u8>| StorageError::Corrupted {
                    message: format!(
                        "upstream affinity value_sha256 has {} bytes instead of 32",
                        value.len()
                    ),
                })?,
        },
        upstream_id: row.try_get("upstream_id").map_err(map_sqlx_error)?,
        owner_epoch: i64_to_u64(
            row.try_get("owner_epoch").map_err(map_sqlx_error)?,
            "upstream affinity owner epoch",
        )?,
        observed_at_unix_secs: i64_to_u64(
            row.try_get("observed_at_unix_secs")
                .map_err(map_sqlx_error)?,
            "upstream affinity observed_at_unix_secs",
        )?,
        expires_at_unix_secs: row
            .try_get::<Option<i64>, _>("expires_at_unix_secs")
            .map_err(map_sqlx_error)?
            .map(|value| i64_to_u64(value, "upstream affinity expires_at_unix_secs"))
            .transpose()?,
    })
}

fn affinity_kind_from_db(value: &str) -> StorageResult<UpstreamAffinityKind> {
    UpstreamAffinityKind::from_storage_str(value).ok_or_else(|| StorageError::Corrupted {
        message: format!("invalid upstream affinity kind {value}"),
    })
}
