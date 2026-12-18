use std::sync::Arc;

use cc_lb_storage_api::{MetaStore, PriceCatalogCache, PriceCatalogSnapshotFetch};

#[tokio::test]
async fn price_catalog_keeps_only_latest_snapshots() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let database_url = format!(
        "sqlite://{}",
        temp_dir
            .path()
            .join("price-catalog-retention.sqlite")
            .display()
    );
    let storage =
        cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(cc_lb_clock::SystemClock))
            .await
            .expect("open sqlite");
    storage.initialize().await.expect("initialize sqlite");

    for index in 0..5_u64 {
        let payload = format!(r#"{{"models":[{{"id":"model-{index}"}}]}}"#);
        storage
            .put_price_snapshot(payload.as_bytes(), 1_000 + index)
            .await
            .expect("put price snapshot");
    }

    let count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM price_catalog_snapshots_v1")
        .fetch_one(storage.pool())
        .await
        .expect("count price snapshots");
    assert_eq!(count, 3);

    let oldest_retained =
        sqlx::query_scalar::<_, i64>("SELECT MIN(fetched_at_ms) FROM price_catalog_snapshots_v1")
            .fetch_one(storage.pool())
            .await
            .expect("oldest retained snapshot");
    assert_eq!(oldest_retained, 1_002);
}

#[tokio::test]
async fn price_catalog_overlays_are_isolated_from_base_snapshot_retention() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let database_url = format!(
        "sqlite://{}",
        temp_dir
            .path()
            .join("price-catalog-overlays.sqlite")
            .display()
    );
    let storage =
        cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(cc_lb_clock::SystemClock))
            .await
            .expect("open sqlite");
    storage.initialize().await.expect("initialize sqlite");

    assert_eq!(
        storage
            .get_price_overlay_if_changed("xai_language_models", "")
            .await
            .expect("missing overlay"),
        PriceCatalogSnapshotFetch::Missing
    );

    let overlay_v1 = br#"{"language_models":{"models":[{"id":"grok-4","prompt_text_token_price":30000,"completion_text_token_price":150000}]}}"#;
    storage
        .put_price_overlay("xai_language_models", overlay_v1, 2_000)
        .await
        .expect("put overlay v1");

    // Base snapshot puts & retention cleanup must not evict or overwrite the overlay.
    for index in 0..5_u64 {
        let payload = format!(
            r#"{{"claude-model-{index}":{{"input_cost_per_token":0.000003,"output_cost_per_token":0.000015}}}}"#
        );
        storage
            .put_price_snapshot(payload.as_bytes(), 3_000 + index)
            .await
            .expect("put base snapshot");
    }

    let fetched = storage
        .get_price_overlay_if_changed("xai_language_models", "")
        .await
        .expect("fetch overlay v1");
    assert!(matches!(
        fetched,
        PriceCatalogSnapshotFetch::Changed(ref record)
            if record.json_bytes == overlay_v1 && record.fetched_at_ms == 2_000
    ));

    // Unchanged overlay hash omits payload bytes.
    let overlay_v1_hash: String = sqlx::query_scalar(
        "SELECT payload_hash FROM price_catalog_overlays_v1 WHERE source = 'xai_language_models'",
    )
    .fetch_one(storage.pool())
    .await
    .expect("read overlay hash");
    assert!(matches!(
        storage
            .get_price_overlay_if_changed("xai_language_models", &overlay_v1_hash)
            .await
            .expect("unchanged overlay"),
        PriceCatalogSnapshotFetch::Unchanged(ref meta)
            if meta.payload_hash == overlay_v1_hash && meta.fetched_at_ms == 2_000
    ));

    // Overlay updates do not touch price_catalog_snapshots_v1.
    let overlay_v2 = br#"{"language_models":{"models":[{"id":"grok-4.1","prompt_text_token_price":20000,"completion_text_token_price":100000}]}}"#;
    storage
        .put_price_overlay("xai_language_models", overlay_v2, 4_000)
        .await
        .expect("put overlay v2");

    let snap_count =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM price_catalog_snapshots_v1")
            .fetch_one(storage.pool())
            .await
            .expect("count base snapshots");
    assert_eq!(snap_count, 3);

    let base_latest = storage
        .get_price_snapshot_if_changed("")
        .await
        .expect("read latest base");
    assert!(matches!(
        base_latest,
        PriceCatalogSnapshotFetch::Changed(ref record) if record.fetched_at_ms == 3_004
    ));
}
