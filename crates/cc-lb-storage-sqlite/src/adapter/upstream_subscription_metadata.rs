use async_trait::async_trait;
use cc_lb_storage_api::{
    StorageError, StorageResult, UpstreamSubscriptionMetadataRecord,
    UpstreamSubscriptionMetadataStore, UpstreamSubscriptionPlanInputs,
};
use sqlx::Row;
use uuid::Uuid;

use crate::{SqliteStorage, map_sqlx_error};

#[async_trait]
impl UpstreamSubscriptionMetadataStore for SqliteStorage {
    async fn put_upstream_subscription_metadata(
        &self,
        record: &UpstreamSubscriptionMetadataRecord,
    ) -> StorageResult<()> {
        let payload = serde_json::to_string(record)?;
        sqlx::query(
            "INSERT INTO upstream_subscription_metadata_v1 (upstream_id, payload, updated_at) \
             VALUES (?, ?, ?) \
             ON CONFLICT(upstream_id) DO UPDATE SET \
             payload = excluded.payload, updated_at = excluded.updated_at",
        )
        .bind(record.upstream_id.to_string())
        .bind(payload)
        .bind(record.observed_at_unix_millis)
        .execute(self.pool())
        .await
        .map_err(map_sqlx_error)?;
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
        let payload = serde_json::to_string(record)?;
        let id = record.upstream_id.to_string();
        // BEGIN IMMEDIATE protects both the absent-row case and semantic
        // record comparison from every concurrent metadata/token writer.
        let mut tx = self.begin_immediate().await?;
        let generation: Option<i64> = sqlx::query_scalar(
            "SELECT token.oauth_token_generation FROM upstream_spec_v1 spec \
             JOIN upstream_oauth_token_v1 token ON token.upstream_id = spec.id \
             WHERE spec.id = ? AND spec.deleted_at IS NULL \
               AND token.oauth_credentials_ciphertext IS NOT NULL",
        )
        .bind(&id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        if generation != Some(expected_generation) {
            return Ok(false);
        }
        let current = sqlx::query(
            "SELECT payload FROM upstream_subscription_metadata_v1 WHERE upstream_id = ?",
        )
        .bind(&id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        .map(row_to_record)
        .transpose()?;
        if current.as_ref() != expected_metadata {
            return Ok(false);
        }
        let written = sqlx::query(
            "INSERT INTO upstream_subscription_metadata_v1 (upstream_id, payload, updated_at) \
             VALUES (?, ?, ?) \
             ON CONFLICT(upstream_id) DO UPDATE SET \
             payload = excluded.payload, updated_at = excluded.updated_at",
        )
        .bind(&id)
        .bind(payload)
        .bind(record.observed_at_unix_millis)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(written.rows_affected() != 0)
    }

    async fn get_upstream_subscription_metadata(
        &self,
        upstream_id: Uuid,
    ) -> StorageResult<Option<UpstreamSubscriptionMetadataRecord>> {
        let row = sqlx::query(
            "SELECT payload FROM upstream_subscription_metadata_v1 WHERE upstream_id = ?",
        )
        .bind(upstream_id.to_string())
        .fetch_optional(self.pool())
        .await
        .map_err(map_sqlx_error)?;

        row.map(row_to_record).transpose()
    }

    async fn list_upstream_subscription_metadata(
        &self,
    ) -> StorageResult<Vec<UpstreamSubscriptionMetadataRecord>> {
        let rows = sqlx::query(
            "SELECT payload FROM upstream_subscription_metadata_v1 ORDER BY upstream_id ASC",
        )
        .fetch_all(self.pool())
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
                 SELECT value, 1 FROM json_each(?) \
                 UNION ALL \
                 SELECT value, 0 FROM json_each(?) \
             ), metadata AS ( \
                 SELECT s.upstream_id, s.is_anthropic, \
                        CASE WHEN json_valid(m.payload) THEN m.payload END AS payload \
                 FROM selected s \
                 JOIN upstream_subscription_metadata_v1 m ON m.upstream_id = s.upstream_id \
             ), joined AS ( \
                 SELECT m.*, CASE WHEN json_valid(o.value) THEN o.value END AS organization \
                 FROM metadata m LEFT JOIN organization_metadata_v1 o \
                   ON m.is_anthropic AND o.key = \
                      CASE WHEN json_type(m.payload, '$.organization_uuid') = 'text' \
                           THEN m.payload ->> '$.organization_uuid' END \
             ) \
             SELECT upstream_id, \
                    CASE WHEN json_type(organization, '$.organization_type') = 'text' \
                         THEN organization ->> '$.organization_type' END AS organization_type, \
                    CASE WHEN json_type(organization, '$.rate_limit_tier') = 'text' \
                         THEN organization ->> '$.rate_limit_tier' END AS rate_limit_tier, \
                    CASE WHEN json_type(payload, '$.account_email') = 'text' \
                         THEN NULLIF(payload ->> '$.account_email', '') \
                         WHEN json_type(organization, '$.account_email') = 'text' AND NOT EXISTS ( \
                             SELECT 1 FROM upstream_subscription_metadata_v1 peer \
                             JOIN upstream_spec_v1 spec \
                                 ON spec.id = peer.upstream_id AND spec.deleted_at IS NULL \
                             WHERE CASE WHEN json_valid(peer.payload) \
                                        THEN peer.payload ->> '$.organization_uuid' END \
                                   = joined.payload ->> '$.organization_uuid' \
                               AND peer.upstream_id <> joined.upstream_id \
                         ) THEN organization ->> '$.account_email' END AS account_email, \
                    CASE WHEN NOT is_anthropic AND json_type(payload, '$.raw_bootstrap') = 'text' \
                         THEN payload ->> '$.raw_bootstrap' END AS raw_bootstrap \
             FROM joined",
        )
        .bind(serde_json::to_string(anthropic_ids)?)
        .bind(serde_json::to_string(identity_ids)?)
        .fetch_all(self.pool())
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter()
            .map(|row| {
                let id: String = row.try_get("upstream_id").map_err(map_sqlx_error)?;
                Ok(UpstreamSubscriptionPlanInputs {
                    upstream_id: Uuid::parse_str(&id).map_err(|error| StorageError::Corrupted {
                        message: error.to_string(),
                    })?,
                    organization_type: row.try_get("organization_type").map_err(map_sqlx_error)?,
                    rate_limit_tier: row.try_get("rate_limit_tier").map_err(map_sqlx_error)?,
                    account_email: row.try_get("account_email").map_err(map_sqlx_error)?,
                    raw_bootstrap: row.try_get("raw_bootstrap").map_err(map_sqlx_error)?,
                })
            })
            .collect()
    }
}

fn row_to_record(
    row: sqlx::sqlite::SqliteRow,
) -> StorageResult<UpstreamSubscriptionMetadataRecord> {
    let payload: String = row.try_get("payload").map_err(map_sqlx_error)?;
    serde_json::from_str(&payload).map_err(Into::into)
}
