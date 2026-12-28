use async_trait::async_trait;
use cc_lb_storage_api::{
    StorageResult, UpstreamSubscriptionMetadataRecord, UpstreamSubscriptionMetadataStore,
    UpstreamSubscriptionPlanInputs,
};
use sqlx::{Row, postgres::PgRow};
use uuid::Uuid;

use crate::{adapter::PostgresStorage, error_map::map_sqlx_error};

#[async_trait]
impl UpstreamSubscriptionMetadataStore for PostgresStorage {
    async fn put_upstream_subscription_metadata(
        &self,
        record: &UpstreamSubscriptionMetadataRecord,
    ) -> StorageResult<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        sqlx::query(
            "INSERT INTO upstream_subscription_metadata_v1 \
             (upstream_id, organization_uuid, organization_role, workspace_role, observed_at_unix_millis, \
              last_error, raw_roles, account_email, raw_bootstrap) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) \
             ON CONFLICT (upstream_id) DO UPDATE SET \
              organization_uuid = EXCLUDED.organization_uuid, \
              organization_role = EXCLUDED.organization_role, \
              workspace_role = EXCLUDED.workspace_role, \
              observed_at_unix_millis = EXCLUDED.observed_at_unix_millis, \
              last_error = EXCLUDED.last_error, \
              raw_roles = EXCLUDED.raw_roles, \
              account_email = EXCLUDED.account_email, \
              raw_bootstrap = EXCLUDED.raw_bootstrap",
        )
        .bind(record.upstream_id)
        .bind(&record.organization_uuid)
        .bind(&record.organization_role)
        .bind(&record.workspace_role)
        .bind(record.observed_at_unix_millis)
        .bind(&record.last_error)
        .bind(&record.raw_roles)
        .bind(&record.account_email)
        .bind(&record.raw_bootstrap)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        sqlx::query("SELECT pg_notify('cclb_upstream_changed', $1)")
            .bind(format!("subscription_metadata:{}", record.upstream_id))
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn compare_and_put_upstream_subscription_metadata(
        &self,
        record: &UpstreamSubscriptionMetadataRecord,
        expected_oauth_token_generation: u64,
        expected_metadata: Option<&UpstreamSubscriptionMetadataRecord>,
    ) -> StorageResult<bool> {
        let Ok(expected_generation) = i64::try_from(expected_oauth_token_generation) else {
            return Ok(false);
        };
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        // Follow credential replacement's lock order: spec, token, metadata.
        // Locks begin only after provider I/O and remain in this transaction.
        let active: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM upstream_spec_v1 WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
        )
        .bind(record.upstream_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        if active.is_none() {
            return Ok(false);
        }
        let generation: Option<i64> = sqlx::query_scalar(
            "SELECT oauth_token_generation FROM upstream_oauth_token_v1 \
             WHERE upstream_id = $1 AND oauth_credentials_ciphertext IS NOT NULL FOR UPDATE",
        )
        .bind(record.upstream_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        if generation != Some(expected_generation) {
            return Ok(false);
        }
        let current = sqlx::query(
            "SELECT upstream_id, organization_uuid, organization_role, workspace_role, observed_at_unix_millis, \
             last_error, raw_roles, account_email, raw_bootstrap \
             FROM upstream_subscription_metadata_v1 WHERE upstream_id = $1 FOR UPDATE",
        )
        .bind(record.upstream_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .map(row_to_record)
        .transpose()?;
        if current.as_ref() != expected_metadata {
            return Ok(false);
        }
        let query = if expected_metadata.is_some() {
            "INSERT INTO upstream_subscription_metadata_v1 \
             (upstream_id, organization_uuid, organization_role, workspace_role, observed_at_unix_millis, \
              last_error, raw_roles, account_email, raw_bootstrap) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) \
             ON CONFLICT (upstream_id) DO UPDATE SET \
              organization_uuid = EXCLUDED.organization_uuid, \
              organization_role = EXCLUDED.organization_role, \
              workspace_role = EXCLUDED.workspace_role, \
              observed_at_unix_millis = EXCLUDED.observed_at_unix_millis, \
              last_error = EXCLUDED.last_error, \
              raw_roles = EXCLUDED.raw_roles, \
              account_email = EXCLUDED.account_email, \
              raw_bootstrap = EXCLUDED.raw_bootstrap"
        } else {
            // FOR UPDATE cannot lock a missing row. A publisher may insert
            // after the read; never overwrite that publication on conflict.
            "INSERT INTO upstream_subscription_metadata_v1 \
             (upstream_id, organization_uuid, organization_role, workspace_role, observed_at_unix_millis, \
              last_error, raw_roles, account_email, raw_bootstrap) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) \
             ON CONFLICT (upstream_id) DO NOTHING"
        };
        let written = sqlx::query(query)
            .bind(record.upstream_id)
            .bind(&record.organization_uuid)
            .bind(&record.organization_role)
            .bind(&record.workspace_role)
            .bind(record.observed_at_unix_millis)
            .bind(&record.last_error)
            .bind(&record.raw_roles)
            .bind(&record.account_email)
            .bind(&record.raw_bootstrap)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        let wrote = written.rows_affected() != 0;
        if wrote {
            sqlx::query("SELECT pg_notify('cclb_upstream_changed', $1)")
                .bind(format!("subscription_metadata:{}", record.upstream_id))
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
        }
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(wrote)
    }

    async fn get_upstream_subscription_metadata(
        &self,
        upstream_id: Uuid,
    ) -> StorageResult<Option<UpstreamSubscriptionMetadataRecord>> {
        let row = sqlx::query(
            "SELECT upstream_id, organization_uuid, organization_role, workspace_role, observed_at_unix_millis, \
             last_error, raw_roles, account_email, raw_bootstrap \
             FROM upstream_subscription_metadata_v1 WHERE upstream_id = $1",
        )
        .bind(upstream_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(row_to_record).transpose()
    }

    async fn list_upstream_subscription_metadata(
        &self,
    ) -> StorageResult<Vec<UpstreamSubscriptionMetadataRecord>> {
        let rows = sqlx::query(
            "SELECT upstream_id, organization_uuid, organization_role, workspace_role, observed_at_unix_millis, \
             last_error, raw_roles, account_email, raw_bootstrap \
             FROM upstream_subscription_metadata_v1 ORDER BY upstream_id ASC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter().map(row_to_record).collect()
    }

    async fn list_upstream_subscription_plan_inputs(
        &self,
        anthropic_ids: &[Uuid],
        identity_ids: &[Uuid],
    ) -> StorageResult<Vec<UpstreamSubscriptionPlanInputs>> {
        if anthropic_ids.is_empty() && identity_ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            "WITH selected(upstream_id, is_anthropic) AS ( \
                 SELECT unnest($1::uuid[]), true \
                 UNION ALL \
                 SELECT unnest($2::uuid[]), false \
             ) \
             SELECT s.upstream_id, o.organization_type, o.rate_limit_tier, \
                    CASE WHEN m.account_email IS NOT NULL THEN NULLIF(m.account_email, '') \
                         WHEN NOT EXISTS ( \
                             SELECT 1 FROM upstream_subscription_metadata_v1 peer \
                             JOIN upstream_spec_v1 spec \
                                 ON spec.id = peer.upstream_id AND spec.deleted_at IS NULL \
                             WHERE peer.organization_uuid = m.organization_uuid \
                               AND peer.upstream_id <> m.upstream_id \
                         ) THEN o.account_email END AS account_email, \
                    CASE WHEN NOT s.is_anthropic THEN m.raw_bootstrap END AS raw_bootstrap \
             FROM selected s \
             JOIN upstream_subscription_metadata_v1 m ON m.upstream_id = s.upstream_id \
             LEFT JOIN organization_metadata_v1 o \
               ON s.is_anthropic AND o.organization_uuid = m.organization_uuid",
        )
        .bind(anthropic_ids)
        .bind(identity_ids)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter()
            .map(|row| {
                Ok(UpstreamSubscriptionPlanInputs {
                    upstream_id: row.try_get("upstream_id").map_err(map_sqlx_error)?,
                    organization_type: row.try_get("organization_type").map_err(map_sqlx_error)?,
                    rate_limit_tier: row.try_get("rate_limit_tier").map_err(map_sqlx_error)?,
                    account_email: row.try_get("account_email").map_err(map_sqlx_error)?,
                    raw_bootstrap: row.try_get("raw_bootstrap").map_err(map_sqlx_error)?,
                })
            })
            .collect()
    }
}

fn row_to_record(row: PgRow) -> StorageResult<UpstreamSubscriptionMetadataRecord> {
    Ok(UpstreamSubscriptionMetadataRecord {
        upstream_id: row.try_get("upstream_id").map_err(map_sqlx_error)?,
        organization_uuid: row.try_get("organization_uuid").map_err(map_sqlx_error)?,
        organization_role: row.try_get("organization_role").map_err(map_sqlx_error)?,
        workspace_role: row.try_get("workspace_role").map_err(map_sqlx_error)?,
        observed_at_unix_millis: row
            .try_get("observed_at_unix_millis")
            .map_err(map_sqlx_error)?,
        last_error: row.try_get("last_error").map_err(map_sqlx_error)?,
        raw_roles: row.try_get("raw_roles").map_err(map_sqlx_error)?,
        account_email: row.try_get("account_email").map_err(map_sqlx_error)?,
        raw_bootstrap: row.try_get("raw_bootstrap").map_err(map_sqlx_error)?,
    })
}
