use async_trait::async_trait;
use cc_lb_storage_api::{
    PriceCatalogCache, PriceCatalogSnapshotFetch, PriceCatalogSnapshotMetadata,
    PriceCatalogSnapshotRecord, StorageError, StorageResult, validate_identifier,
};
use sha2::{Digest, Sha256};
use sqlx::Row;

use crate::{
    adapter::{PostgresStorage, i64_to_u64, u64_to_i64},
    error_map::map_sqlx_error,
};

#[async_trait]
impl PriceCatalogCache for PostgresStorage {
    async fn put_price_snapshot(&self, json_bytes: &[u8], fetched_at_ms: u64) -> StorageResult<()> {
        let (payload, payload_hash, fetched_at_ms) =
            validate_price_payload(json_bytes, fetched_at_ms)?;

        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        sqlx::query(
            "INSERT INTO price_catalog_snapshots_v1 (payload, payload_hash, fetched_at_ms) \
             VALUES ($1, $2, $3) \
             ON CONFLICT (payload_hash) DO UPDATE SET fetched_at_ms = excluded.fetched_at_ms",
        )
        .bind(payload)
        .bind(&payload_hash)
        .bind(fetched_at_ms)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        sqlx::query(
            "DELETE FROM price_catalog_snapshots_v1
             WHERE id NOT IN (
                 SELECT id FROM price_catalog_snapshots_v1
                 ORDER BY fetched_at_ms DESC, id DESC LIMIT 3
             )",
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_price_snapshot_if_changed(
        &self,
        current_hash: &str,
    ) -> StorageResult<PriceCatalogSnapshotFetch> {
        let row = sqlx::query(
            r#"SELECT CASE
                       WHEN payload_hash IS NOT NULL AND payload_hash <> '' AND payload_hash = $1
                       THEN NULL ELSE payload END AS payload,
                      payload_hash, fetched_at_ms
               FROM price_catalog_snapshots_v1
               ORDER BY fetched_at_ms DESC, id DESC
               LIMIT 1"#,
        )
        .bind(current_hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        let Some(row) = row else {
            return Ok(PriceCatalogSnapshotFetch::Missing);
        };
        let payload = row
            .try_get::<Option<String>, _>("payload")
            .map_err(map_sqlx_error)?;
        let payload_hash = row
            .try_get::<Option<String>, _>("payload_hash")
            .map_err(map_sqlx_error)?;
        let fetched_at_ms = row
            .try_get::<i64, _>("fetched_at_ms")
            .map_err(map_sqlx_error)?;

        snapshot_fetch_from_parts(
            payload,
            payload_hash,
            i64_to_u64(fetched_at_ms, "price catalog fetched_at_ms")?,
        )
    }

    async fn put_price_overlay(
        &self,
        source: &str,
        json_bytes: &[u8],
        fetched_at_ms: u64,
    ) -> StorageResult<()> {
        validate_identifier("source", source)?;
        let (payload, payload_hash, fetched_at_ms) =
            validate_price_payload(json_bytes, fetched_at_ms)?;

        sqlx::query(
            "INSERT INTO price_catalog_overlays_v1 (source, payload, payload_hash, fetched_at_ms) \
             VALUES ($1, $2, $3, $4) \
             ON CONFLICT (source) DO UPDATE SET \
                 payload = EXCLUDED.payload, \
                 payload_hash = EXCLUDED.payload_hash, \
                 fetched_at_ms = EXCLUDED.fetched_at_ms, \
                 updated_at = NOW()",
        )
        .bind(source)
        .bind(payload)
        .bind(&payload_hash)
        .bind(fetched_at_ms)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(())
    }

    async fn get_price_overlay_if_changed(
        &self,
        source: &str,
        current_hash: &str,
    ) -> StorageResult<PriceCatalogSnapshotFetch> {
        validate_identifier("source", source)?;
        let row = sqlx::query(
            r#"SELECT CASE
                       WHEN payload_hash IS NOT NULL AND payload_hash <> '' AND payload_hash = $2
                       THEN NULL ELSE payload END AS payload,
                      payload_hash, fetched_at_ms
               FROM price_catalog_overlays_v1
               WHERE source = $1"#,
        )
        .bind(source)
        .bind(current_hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        let Some(row) = row else {
            return Ok(PriceCatalogSnapshotFetch::Missing);
        };
        let payload = row
            .try_get::<Option<String>, _>("payload")
            .map_err(map_sqlx_error)?;
        let payload_hash = row
            .try_get::<Option<String>, _>("payload_hash")
            .map_err(map_sqlx_error)?;
        let fetched_at_ms = row
            .try_get::<i64, _>("fetched_at_ms")
            .map_err(map_sqlx_error)?;

        snapshot_fetch_from_parts(
            payload,
            payload_hash,
            i64_to_u64(fetched_at_ms, "price catalog overlay fetched_at_ms")?,
        )
    }
}

fn validate_price_payload(
    json_bytes: &[u8],
    fetched_at_ms: u64,
) -> StorageResult<(&str, String, i64)> {
    let _ = serde_json::from_slice::<serde_json::Value>(json_bytes)?;
    let payload = std::str::from_utf8(json_bytes).map_err(|error| StorageError::InvalidInput {
        field: "json_bytes".to_owned(),
        reason: error.to_string(),
    })?;
    let payload_hash = sha256_hex(json_bytes);
    let fetched_at_ms = u64_to_i64(fetched_at_ms, "price catalog fetched_at_ms")?;
    Ok((payload, payload_hash, fetched_at_ms))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn snapshot_fetch_from_parts(
    payload: Option<String>,
    payload_hash: Option<String>,
    fetched_at_ms: u64,
) -> StorageResult<PriceCatalogSnapshotFetch> {
    let Some(payload) = payload else {
        let payload_hash = payload_hash
            .filter(|hash| !hash.is_empty())
            .ok_or_else(|| StorageError::Corrupted {
                message: "price catalog metadata-only row has no payload hash".to_owned(),
            })?;
        return Ok(PriceCatalogSnapshotFetch::Unchanged(
            PriceCatalogSnapshotMetadata {
                payload_hash,
                fetched_at_ms,
            },
        ));
    };

    let json_bytes = payload.into_bytes();
    let actual_hash = sha256_hex(&json_bytes);
    let expected_hash = payload_hash
        .as_deref()
        .filter(|hash| !hash.is_empty())
        .unwrap_or(&actual_hash);
    if actual_hash != expected_hash {
        return Err(StorageError::Corrupted {
            message: format!(
                "price catalog payload hash mismatch: expected {expected_hash}, got {actual_hash}"
            ),
        });
    }

    Ok(PriceCatalogSnapshotFetch::Changed(
        PriceCatalogSnapshotRecord {
            json_bytes,
            fetched_at_ms,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_snapshot_rejects_mismatched_payload_hash() {
        let error = snapshot_fetch_from_parts(
            Some(r#"{"models":[]}"#.to_owned()),
            Some("not-the-payload-hash".to_owned()),
            123,
        )
        .expect_err("mismatched payload hash must be rejected");

        assert!(matches!(error, StorageError::Corrupted { .. }));
    }

    #[test]
    fn changed_snapshot_accepts_legacy_missing_or_empty_hash() {
        let payload = r#"{"models":[]}"#;

        for payload_hash in [None, Some(String::new())] {
            let result = snapshot_fetch_from_parts(Some(payload.to_owned()), payload_hash, 123)
                .expect("legacy hash must be treated as changed");

            assert_eq!(
                result,
                PriceCatalogSnapshotFetch::Changed(PriceCatalogSnapshotRecord {
                    json_bytes: payload.as_bytes().to_vec(),
                    fetched_at_ms: 123,
                })
            );
        }
    }
}
