use async_trait::async_trait;
use cc_lb_storage_api::{OrganizationMetadataRecord, OrganizationMetadataStore, StorageResult};
use sqlx::Row;

use crate::{SqliteStorage, map_sqlx_error};

#[async_trait]
impl OrganizationMetadataStore for SqliteStorage {
    async fn put_organization_metadata(
        &self,
        record: &OrganizationMetadataRecord,
    ) -> StorageResult<()> {
        let payload = serde_json::to_string(record)?;
        // What a read without the profile still sets; json_patch drops nulls.
        let patch = record
            .raw_profile
            .is_none()
            .then(|| {
                serde_json::to_string(&serde_json::json!({
                    "overage_credit_amount_minor_units": record.overage_credit_amount_minor_units,
                    "overage_credit_currency": record.overage_credit_currency,
                    "overage_credit_granted": record.overage_credit_granted,
                    "overage_credit_eligible": record.overage_credit_eligible,
                    "observed_at_unix_millis": record.observed_at_unix_millis,
                    "last_error": record.last_error,
                    "raw_overage_grant": record.raw_overage_grant,
                }))
            })
            .transpose()?;
        sqlx::query(
            "INSERT INTO organization_metadata_v1 (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = \
                 CASE WHEN ?3 IS NOT NULL AND json_valid(organization_metadata_v1.value) \
                      THEN json_patch(organization_metadata_v1.value, ?3) \
                      ELSE excluded.value END \
             WHERE CASE WHEN json_valid(organization_metadata_v1.value) \
                        THEN organization_metadata_v1.value ->> '$.observed_at_unix_millis' <= ?4 \
                        ELSE 1 END",
        )
        .bind(&record.organization_uuid)
        .bind(payload)
        .bind(patch)
        .bind(record.observed_at_unix_millis)
        .execute(self.pool())
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_organization_metadata(
        &self,
        organization_uuid: &str,
    ) -> StorageResult<Option<OrganizationMetadataRecord>> {
        let row = sqlx::query("SELECT value FROM organization_metadata_v1 WHERE key = ?")
            .bind(organization_uuid)
            .fetch_optional(self.pool())
            .await
            .map_err(map_sqlx_error)?;

        row.map(row_to_record).transpose()
    }

    async fn list_organization_metadata(&self) -> StorageResult<Vec<OrganizationMetadataRecord>> {
        let rows = sqlx::query("SELECT value FROM organization_metadata_v1 ORDER BY key ASC")
            .fetch_all(self.pool())
            .await
            .map_err(map_sqlx_error)?;

        rows.into_iter().map(row_to_record).collect()
    }
}

fn row_to_record(row: sqlx::sqlite::SqliteRow) -> StorageResult<OrganizationMetadataRecord> {
    let payload: String = row.try_get("value").map_err(map_sqlx_error)?;
    serde_json::from_str(&payload).map_err(Into::into)
}
