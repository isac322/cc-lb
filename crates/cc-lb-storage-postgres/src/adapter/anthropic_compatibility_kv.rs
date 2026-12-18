use async_trait::async_trait;
use cc_lb_storage_api::{
    AnthropicCompatibilityKvStore, CODEX_MODEL_CATALOG_META_PREFIX, ChangeChannel,
    CodexCatalogChange, CodexCatalogWrite, CompatibilityKvRecord, StorageResult,
    codex_model_catalog_meta_key,
};
use sqlx::{Postgres, Row, postgres::PgRow, query::Query};
use uuid::Uuid;

use crate::{
    adapter::{PostgresStorage, i64_to_u64, meta::lock_meta_value, u64_to_i64},
    error_map::map_sqlx_error,
};

macro_rules! upsert_kv_sql {
    () => {
        "INSERT INTO anthropic_compatibility_kv_v1 AS kv \
         (key, value, last_updated_at_unix_secs, last_attempt_at_unix_secs, last_error, source_url) \
         VALUES ($1, $2, $3, $3, NULL, $4) \
         ON CONFLICT (key) DO UPDATE SET \
         value = EXCLUDED.value, \
         last_updated_at_unix_secs = EXCLUDED.last_updated_at_unix_secs, \
         last_attempt_at_unix_secs = EXCLUDED.last_attempt_at_unix_secs, \
         last_error = NULL, \
         source_url = EXCLUDED.source_url"
    };
}

// Match Rust str::trim (Unicode White_Space), including on legacy rows.
const CATALOG_FENCE_WHITESPACE: &str = concat!(
    "\t\n\x0b\x0c\r \u{0085}\u{00a0}\u{1680}",
    "\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}",
    "\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}"
);

// A newer account/destination fence may replace old data despite clock
// skew. The normal newer-second write does not parse the previous document.
const UPSERT_FENCED_CATALOG: &str = concat!(
    upsert_kv_sql!(),
    " WHERE CASE \
       WHEN kv.last_updated_at_unix_secs < EXCLUDED.last_updated_at_unix_secs THEN TRUE \
       WHEN NOT pg_input_is_valid(kv.value, 'jsonb') THEN TRUE \
       WHEN NULLIF(btrim(kv.value::jsonb ->> 'account_id', $8), '') IS DISTINCT FROM $5 \
         OR rtrim(btrim(kv.value::jsonb ->> 'base_url', $8), '/') IS DISTINCT FROM $6 THEN TRUE \
       WHEN kv.last_updated_at_unix_secs > EXCLUDED.last_updated_at_unix_secs THEN FALSE \
       ELSE kv.value IS DISTINCT FROM EXCLUDED.value AND COALESCE( \
         CASE WHEN jsonb_typeof(kv.value::jsonb -> 'observed_at_unix_millis') = 'number' \
           THEN (kv.value::jsonb ->> 'observed_at_unix_millis')::numeric END, \
         kv.last_updated_at_unix_secs::numeric * 1000 \
       ) <= $7::bigint \
     END"
);

fn bind_value<'a>(
    query: Query<'a, Postgres, sqlx::postgres::PgArguments>,
    key: &'a str,
    value: &'a str,
    observed_at: u64,
    source_url: Option<&'a str>,
) -> StorageResult<Query<'a, Postgres, sqlx::postgres::PgArguments>> {
    Ok(query
        .bind(key)
        .bind(value)
        .bind(u64_to_i64(
            observed_at,
            "anthropic compatibility kv observed_at_unix_secs",
        )?)
        .bind(source_url))
}

async fn notify_catalog(conn: &mut sqlx::PgConnection, upstream_id: Uuid) -> StorageResult<()> {
    sqlx::query("SELECT pg_notify($1, $2)")
        .bind(ChangeChannel::CodexModelCatalog.postgres_channel())
        .bind(upstream_id.to_string())
        .execute(conn)
        .await
        .map_err(map_sqlx_error)?;
    Ok(())
}

#[async_trait]
impl AnthropicCompatibilityKvStore for PostgresStorage {
    async fn put_compatibility_kv_value(
        &self,
        key: &str,
        value: &str,
        observed_at_unix_secs: u64,
        source_url: Option<&str>,
    ) -> StorageResult<()> {
        let query = bind_value(
            sqlx::query(upsert_kv_sql!()),
            key,
            value,
            observed_at_unix_secs,
            source_url,
        )?;
        if let Some(upstream_id) = key
            .strip_prefix(CODEX_MODEL_CATALOG_META_PREFIX)
            .and_then(|id| Uuid::parse_str(id).ok())
        {
            let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
            query.execute(&mut *tx).await.map_err(map_sqlx_error)?;
            notify_catalog(&mut tx, upstream_id).await?;
            tx.commit().await.map_err(map_sqlx_error)?;
        } else {
            query.execute(&self.pool).await.map_err(map_sqlx_error)?;
        }
        Ok(())
    }

    async fn put_codex_catalog(&self, write: &CodexCatalogWrite<'_>) -> StorageResult<bool> {
        let upstream = write.upstream;
        let Some(credentials) = upstream.oauth_credentials.as_ref() else {
            return Ok(false);
        };
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        // Read the current state after waiting for the epoch and spec locks.
        sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        // Use the same lock order as fenced quota writes. A reset, token
        // rotation, destination edit or deletion cannot cross this commit.
        lock_meta_value(&mut tx, write.reset_epoch_key).await?;
        let active: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM upstream_spec_v1 \
             WHERE id = $1 AND deleted_at IS NULL AND kind = 'openai_oauth' \
               AND base_url IS NOT DISTINCT FROM $2 FOR UPDATE",
        )
        .bind(upstream.id)
        .bind(upstream.base_url.as_ref().map(url::Url::as_str))
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        if active.is_none() {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Ok(false);
        }
        let generation = u64_to_i64(upstream.oauth_token_generation, "oauth token generation")?;
        let (credential_matches, epoch): (bool, Option<String>) = sqlx::query_as(
            "SELECT EXISTS(SELECT 1 FROM upstream_oauth_token_v1 \
             WHERE upstream_id = $1 AND oauth_token_generation = $2 \
               AND oauth_credentials_ciphertext = $3 FOR UPDATE), \
             (SELECT value FROM meta WHERE key = $4)",
        )
        .bind(upstream.id)
        .bind(generation)
        .bind(credentials.ciphertext())
        .bind(write.reset_epoch_key)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        if !credential_matches
            || epoch.as_deref().map(Uuid::parse_str).transpose().ok() != Some(write.reset_epoch)
        {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Ok(false);
        }

        let key = codex_model_catalog_meta_key(upstream.id);
        let changed = bind_value(
            sqlx::query(UPSERT_FENCED_CATALOG),
            &key,
            write.value,
            write.observed_at_unix_millis / 1000,
            Some(write.source_url),
        )?
        .bind(
            write
                .account_id
                .map(str::trim)
                .filter(|account| !account.is_empty()),
        )
        .bind(write.source_url.trim().trim_end_matches('/'))
        .bind(u64_to_i64(
            write.observed_at_unix_millis,
            "codex catalog observed_at_unix_millis",
        )?)
        .bind(CATALOG_FENCE_WHITESPACE)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .rows_affected()
            != 0;
        if changed {
            notify_catalog(&mut tx, upstream.id).await?;
        }
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(changed)
    }

    async fn read_codex_catalog_changes(
        &self,
        known: &[(Uuid, Option<String>)],
    ) -> StorageResult<Vec<CodexCatalogChange>> {
        if known.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<_> = known.iter().map(|(id, _)| *id).collect();
        let revisions: Vec<_> = known.iter().map(|(_, rev)| rev.as_deref()).collect();
        // Combine the tuple and file identities with the latest full XID
        // that could have produced the 32-bit xmin, even after freezing.
        // An older unrelated writer can pin snapshot xmin; it does not
        // make a committed catalog tuple uncertain. Only check transaction
        // status for a previously unsettled or unknown candidate still
        // inside the snapshot horizon. A snapshot that can see the tuple
        // also pins its slot, so a candidate that has already finished
        // cannot later insert another tuple into that same slot.
        let rows: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
            "WITH horizon AS MATERIALIZED (
               SELECT pg_snapshot_xmin(pg_current_snapshot())::text::bigint AS lo,
                      pg_snapshot_xmax(pg_current_snapshot())::text::bigint - 1 AS hi,
                      pg_relation_filenode('anthropic_compatibility_kv_v1') AS node
             )
             SELECT wanted.id, revision.tag, kv.value
             FROM unnest($1::uuid[], $2::text[]) AS wanted(id, known)
             CROSS JOIN horizon
             LEFT JOIN anthropic_compatibility_kv_v1 kv ON kv.key = $3 || wanted.id::text
             LEFT JOIN LATERAL (
               SELECT kv.xmin::text AS xid,
                      kv.xmin::text || ':' || kv.ctid::text || ':' || horizon.node AS tag
             ) AS version ON TRUE
             LEFT JOIN LATERAL (
               SELECT horizon.hi - mod(horizon.hi - version.xid::bigint + 4294967296, 4294967296) AS xid
             ) AS candidate ON TRUE
             LEFT JOIN LATERAL (
               SELECT version.tag || '@' || candidate.xid AS tag
             ) AS full_version ON TRUE
             LEFT JOIN LATERAL (
               SELECT CASE
                 WHEN full_version.tag IS NULL THEN NULL
                 WHEN wanted.known = full_version.tag || '@settled' OR candidate.xid < horizon.lo
                   THEN full_version.tag || '@settled'
                 WHEN pg_xact_status(candidate.xid::text::xid8) = 'in progress'
                   THEN full_version.tag || '@pending'
                 ELSE full_version.tag || '@settled'
               END AS tag
             ) AS revision ON TRUE
             WHERE revision.tag IS DISTINCT FROM wanted.known",
        )
        .bind(&ids)
        .bind(&revisions)
        .bind(CODEX_MODEL_CATALOG_META_PREFIX)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(rows
            .into_iter()
            .map(|(upstream_id, revision, value)| CodexCatalogChange {
                upstream_id,
                revision,
                value,
            })
            .collect())
    }

    async fn put_compatibility_kv_failure(
        &self,
        key: &str,
        attempted_at_unix_secs: u64,
        error: &str,
    ) -> StorageResult<()> {
        sqlx::query(
            "UPDATE anthropic_compatibility_kv_v1 \
             SET last_attempt_at_unix_secs = $2, last_error = $3 \
             WHERE key = $1",
        )
        .bind(key)
        .bind(u64_to_i64(
            attempted_at_unix_secs,
            "anthropic compatibility kv attempted_at_unix_secs",
        )?)
        .bind(error)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_compatibility_kv(
        &self,
        key: &str,
    ) -> StorageResult<Option<CompatibilityKvRecord>> {
        let row = sqlx::query(
            "SELECT key, value, last_updated_at_unix_secs, last_attempt_at_unix_secs, last_error, source_url \
             FROM anthropic_compatibility_kv_v1 WHERE key = $1",
        )
        .bind(key)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(row_to_record).transpose()
    }
}

fn row_to_record(row: PgRow) -> StorageResult<CompatibilityKvRecord> {
    Ok(CompatibilityKvRecord {
        key: row.try_get("key").map_err(map_sqlx_error)?,
        value: row.try_get("value").map_err(map_sqlx_error)?,
        last_updated_at_unix_secs: i64_to_u64(
            row.try_get("last_updated_at_unix_secs")
                .map_err(map_sqlx_error)?,
            "anthropic compatibility kv last_updated_at_unix_secs",
        )?,
        last_attempt_at_unix_secs: i64_to_u64(
            row.try_get("last_attempt_at_unix_secs")
                .map_err(map_sqlx_error)?,
            "anthropic compatibility kv last_attempt_at_unix_secs",
        )?,
        last_error: row.try_get("last_error").map_err(map_sqlx_error)?,
        source_url: row.try_get("source_url").map_err(map_sqlx_error)?,
    })
}
