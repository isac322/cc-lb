use std::{
    collections::{BTreeSet, HashSet},
    str::FromStr,
    sync::Arc,
};

use cc_lb_storage_api::{
    AudioActivity, MetaStore, Provider, RequestEvent, RequestEventHistogramQuery,
    RequestEventKeyLastUsedQuery, RequestEventKind, RequestEventListQuery, RequestEventStore,
    RequestEventStreamFilters, RequestProtocol, StatusClass,
};
use sqlx::{Connection, Row, SqliteConnection, sqlite::SqliteConnectOptions};
use uuid::Uuid;

#[tokio::test]
async fn request_event_harness_migration_preserves_legacy_rows()
-> Result<(), Box<dyn std::error::Error>> {
    let temp_dir = tempfile::tempdir()?;
    let database_url = format!(
        "sqlite://{}",
        temp_dir
            .path()
            .join("request-event-harness.sqlite")
            .display()
    );
    let options = SqliteConnectOptions::from_str(&database_url)?.create_if_missing(true);
    let mut connection = SqliteConnection::connect_with(&options).await?;
    let migrator = sqlx::migrate!("./migrations");
    migrator
        .run_direct(Some(148), &mut connection, false)
        .await?;
    sqlx::query(
        "INSERT INTO request_events_v1 \
         (request_id, event_id, ts, list_ts_ms, list_status, list_duration_ms, thread_id, request_kind) \
         VALUES ('legacy-request', 'legacy-event', 1, 1000, 200, 1, 'legacy-thread', 'legacy-kind')",
    )
    .execute(&mut connection)
    .await?;
    migrator
        .run_direct(Some(149), &mut connection, false)
        .await?;
    // The reader selects every current column, so finish the upgrade first.
    migrator.run_direct(None, &mut connection, false).await?;
    connection.close().await?;

    let storage =
        cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(cc_lb_clock::SystemClock))
            .await?;
    let detail = storage
        .get_request_event("legacy-event")
        .await?
        .ok_or_else(|| std::io::Error::other("legacy request event was lost during migration"))?;
    assert_eq!(detail.harness_identity, None);
    assert_eq!(detail.thread_id.as_deref(), Some("legacy-thread"));
    assert_eq!(detail.request_kind.as_deref(), Some("legacy-kind"));
    assert_eq!(detail.audio_activity, None);
    assert_eq!(detail.input_audio_tokens, None);
    Ok(())
}

/// 0160 is the newest migration released before the audio columns.
#[tokio::test]
async fn audio_columns_upgrade_a_populated_0160_database() -> Result<(), Box<dyn std::error::Error>>
{
    let temp_dir = tempfile::tempdir()?;
    let database_url = format!(
        "sqlite://{}",
        temp_dir.path().join("audio-upgrade.sqlite").display()
    );
    let options = SqliteConnectOptions::from_str(&database_url)?.create_if_missing(true);
    let mut connection = SqliteConnection::connect_with(&options).await?;
    sqlx::migrate!("./migrations")
        .run_direct(Some(160), &mut connection, false)
        .await?;
    sqlx::query(
        "INSERT INTO request_events_v1 \
         (request_id, event_id, ts, list_ts_ms, list_event_key, list_status, list_duration_ms, \
          event_kind, ingress_provider, media_usage_json, input_tokens, list_cost_usd_micros) \
         VALUES ('muse-request', 'muse-event', 1800000000, 1800000000000, \
                 'muse-event', 200, 1, 'images', 'muse', '{\"images\":2}', 7, 120)",
    )
    .execute(&mut connection)
    .await?;
    connection.close().await?;

    let storage =
        cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(cc_lb_clock::SystemClock))
            .await?;
    storage.initialize().await?;
    let kept = storage
        .get_request_event("muse-event")
        .await?
        .ok_or_else(|| std::io::Error::other("request event was lost in the upgrade"))?;
    assert_eq!(kept.ingress_provider, Some(Provider::Muse));
    assert_eq!(
        kept.media_usage.as_ref().and_then(|usage| usage.images),
        Some(2)
    );
    assert_eq!(kept.input_tokens, Some(7));
    assert_eq!(kept.cost_usd_micros, Some(120));
    // Rows from before the columns existed say "not reported", never zero.
    assert_eq!(kept.audio_activity, None);
    assert_eq!(kept.input_audio_tokens, None);
    assert_eq!(kept.output_audio_tokens, None);
    assert_eq!(kept.first_meaningful_output_ms, None);

    let audio = RequestEvent {
        ts: 1_800_000_001,
        ts_ms: Some(1_800_000_001_000),
        request_id: "audio-request".to_owned(),
        event_id: Some("audio-event".to_owned()),
        status: 200,
        event_kind: Some(RequestEventKind::GeminiGenerateContent),
        ingress_provider: Some(Provider::Gemini),
        audio_activity: Some(AudioActivity::Live),
        input_tokens: Some(110),
        input_audio_tokens: Some(107),
        ..Default::default()
    };
    storage.append_request_event(&audio).await?;
    let page = storage
        .list_request_events(&RequestEventListQuery {
            until_unix_secs: u64::MAX,
            limit: 10,
            ..Default::default()
        })
        .await?;
    let rows: Vec<_> = page
        .iter()
        .map(|row| {
            (
                row.event_id.as_deref(),
                row.ingress_provider,
                row.media_usage.as_ref().and_then(|usage| usage.images),
                row.input_audio_tokens,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (Some("audio-event"), Some(Provider::Gemini), None, Some(107)),
            (Some("muse-event"), Some(Provider::Muse), Some(2), None),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn request_event_list_uses_materialized_sort_columns() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let database_url = format!(
        "sqlite://{}",
        temp_dir
            .path()
            .join("request-events-list-plan.sqlite")
            .display()
    );
    let storage =
        cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(cc_lb_clock::SystemClock))
            .await
            .expect("open sqlite");
    storage.initialize().await.expect("initialize sqlite");

    let columns = sqlx::query("PRAGMA table_info(request_events_v1)")
        .fetch_all(storage.pool())
        .await
        .expect("request_events table info")
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect::<HashSet<_>>();
    for column in [
        "list_ts_ms",
        "list_event_key",
        "list_status",
        "list_duration_ms",
        "list_cost_usd_micros",
    ] {
        assert!(
            columns.contains(column),
            "missing materialized column {column}"
        );
    }

    let plan = sqlx::query(
        "EXPLAIN QUERY PLAN \
         SELECT ts, list_ts_ms, request_id, event_id, principal_id, list_status \
         FROM request_events_v1 \
         WHERE ts >= ?1 AND ts <= ?2 \
         ORDER BY list_ts_ms DESC, list_event_key DESC, id DESC \
         LIMIT ?3",
    )
    .bind(0_i64)
    .bind(i64::MAX)
    .bind(100_i64)
    .fetch_all(storage.pool())
    .await
    .expect("explain materialized request-event list");
    let details = plan
        .into_iter()
        .map(|row| row.get::<String, _>("detail"))
        .collect::<Vec<_>>();
    assert!(
        details
            .iter()
            .any(|detail| detail.contains("request_events_v1_list_order_idx")),
        "request-event list must use the materialized list-order index: {details:?}"
    );
    assert!(
        details
            .iter()
            .all(|detail| !detail.contains("USE TEMP B-TREE FOR ORDER BY")),
        "request-event list must not build a temporary sort b-tree: {details:?}"
    );
}

#[tokio::test]
async fn request_event_key_aggregates_use_normalized_columns() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let database_url = format!(
        "sqlite://{}",
        temp_dir
            .path()
            .join("request-events-key-aggregates.sqlite")
            .display()
    );
    let storage =
        cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(cc_lb_clock::SystemClock))
            .await
            .expect("open sqlite");
    storage.initialize().await.expect("initialize sqlite");

    for event in [
        RequestEvent {
            ts: 1_800_000_000,
            ts_ms: Some(1_800_000_000_000),
            request_id: "req-key-aggregate-a".to_owned(),
            event_id: Some("0193a7b8-1234-7e2f-9012-keyagg000001".to_owned()),
            principal_id: Some("principal-aggregate".to_owned()),
            key_id: Some("key-aggregate".to_owned()),
            input_tokens: Some(10),
            cache_creation_input_tokens: Some(20),
            cache_read_input_tokens: Some(30),
            output_tokens: Some(40),
            cost_usd_micros: Some(50),
            status: 200,
            duration_ms: 10,
            ..Default::default()
        },
        RequestEvent {
            ts: 1_800_000_001,
            ts_ms: Some(1_800_000_001_000),
            request_id: "req-key-aggregate-b".to_owned(),
            event_id: Some("0193a7b8-1234-7e2f-9012-keyagg000002".to_owned()),
            principal_id: Some("principal-aggregate".to_owned()),
            key_id: Some("key-aggregate".to_owned()),
            input_tokens: Some(1),
            cache_creation_input_tokens: Some(2),
            cache_read_input_tokens: Some(3),
            output_tokens: Some(4),
            cost_usd_micros: Some(5),
            status: 200,
            duration_ms: 11,
            ..Default::default()
        },
        RequestEvent {
            ts: 1_800_000_002,
            ts_ms: Some(1_800_000_002_000),
            request_id: "req-key-aggregate-other".to_owned(),
            event_id: Some("0193a7b8-1234-7e2f-9012-keyagg000003".to_owned()),
            principal_id: Some("principal-aggregate".to_owned()),
            key_id: Some("other-key".to_owned()),
            input_tokens: Some(100),
            output_tokens: Some(100),
            cost_usd_micros: Some(100),
            status: 200,
            duration_ms: 12,
            ..Default::default()
        },
    ] {
        storage
            .append_request_event(&event)
            .await
            .expect("append aggregate event");
    }

    let last_used = storage
        .request_event_key_last_used(&RequestEventKeyLastUsedQuery {
            principal_id: "principal-aggregate".to_owned(),
            since_unix_secs: 1_800_000_000,
            until_unix_secs: 1_800_000_010,
        })
        .await
        .expect("key last-used aggregation");
    assert_eq!(last_used.len(), 2);
    assert!(last_used.iter().any(|row| {
        row.key_id == "key-aggregate" && row.last_used_at_unix_secs == 1_800_000_001
    }));

    let last_used_plan = sqlx::query(
        "EXPLAIN QUERY PLAN SELECT key_id, MAX(ts) FROM request_events_v1 WHERE principal_id = ? AND key_id IS NOT NULL AND key_id <> '' AND ts >= ? AND ts <= ? GROUP BY key_id",
    )
    .bind("principal-aggregate")
    .bind(1_800_000_000_i64)
    .bind(1_800_000_010_i64)
    .fetch_all(storage.pool())
    .await
    .expect("explain key last-used aggregate")
    .into_iter()
    .map(|row| row.get::<String, _>("detail"))
    .collect::<Vec<_>>();
    assert!(
        last_used_plan
            .iter()
            .any(|detail| detail.contains("request_events_v1_principal_key")),
        "key last-used aggregate must use a principal/key covering index: {last_used_plan:?}"
    );
}

#[tokio::test]
async fn request_event_cursor_api_returns_stable_duplicate_cursor_and_filters_backfill() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let database_url = format!(
        "sqlite://{}",
        temp_dir
            .path()
            .join("request-events-cursor.sqlite")
            .display()
    );
    let storage =
        cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(cc_lb_clock::SystemClock))
            .await
            .expect("open sqlite");
    storage.initialize().await.expect("initialize sqlite");

    let upstream_id = Uuid::from_u128(7);
    let event = RequestEvent {
        ts: 1_800_000_000,
        ts_ms: Some(1_800_000_000_000),
        request_id: "req-cursor-1".to_owned(),
        event_id: Some("0193a7b8-1234-7e2f-9012-cursor000001".to_owned()),
        principal_id: Some("principal-a".to_owned()),
        thread_id: Some("thread-a".to_owned()),
        upstream_id: Some(upstream_id),
        model: Some("claude-sonnet-4-5".to_owned()),
        token_estimate_source: Some("local_tiktoken_v1".to_owned()),
        status: 200,
        duration_ms: 10,
        ..Default::default()
    };

    let first_cursor = storage
        .append_request_event(&event)
        .await
        .expect("append first event");
    let duplicate_cursor = storage
        .append_request_event(&event)
        .await
        .expect("append duplicate event");
    let current_cursor = storage
        .current_request_event_cursor()
        .await
        .expect("current cursor");

    assert_eq!(duplicate_cursor, first_cursor);
    assert_eq!(current_cursor, first_cursor);

    let matching = storage
        .query_request_events_between_cursors(
            0,
            current_cursor,
            500,
            &RequestEventStreamFilters {
                principal_id: Some("principal-a".to_owned()),
                thread_id: Some("thread-a".to_owned()),
                model: Some("claude-sonnet-4-5".to_owned()),
                upstream_id: Some(upstream_id),
                provider_upstream_ids: None,
                provider_unrouted_event_kinds: None,
                status_class: Some(StatusClass::TwoXx),
                ..Default::default()
            },
        )
        .await
        .expect("cursor backfill");
    assert_eq!(matching.len(), 1);
    assert_eq!(matching[0].0, first_cursor);
    assert_eq!(matching[0].1.request_id, "req-cursor-1");

    let row = sqlx::query("SELECT token_estimate_source FROM request_events_v1 WHERE event_id = ?")
        .bind(event.event_id.as_deref())
        .fetch_one(storage.pool())
        .await
        .expect("request-event columns stored");
    assert_eq!(
        row.get::<String, _>("token_estimate_source"),
        "local_tiktoken_v1"
    );

    let filtered = storage
        .query_request_events_between_cursors(
            0,
            current_cursor,
            500,
            &RequestEventStreamFilters {
                status_class: Some(StatusClass::FiveXx),
                ..Default::default()
            },
        )
        .await
        .expect("filtered cursor backfill");
    assert!(filtered.is_empty());
}

#[tokio::test]
async fn request_event_list_uses_inclusive_ts_window_and_legacy_list_ts_order() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let database_url = format!(
        "sqlite://{}",
        temp_dir
            .path()
            .join("request-events-list-range.sqlite")
            .display()
    );
    let storage =
        cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(cc_lb_clock::SystemClock))
            .await
            .expect("open sqlite");
    storage.initialize().await.expect("initialize sqlite");

    for (request_id, ts, list_ts_ms) in [
        ("outside-low", 99_i64, 9_000_000_i64),
        ("inside-low-boundary", 100, 2_000_000),
        ("inside-high-boundary", 102, 1),
        ("outside-high", 103, 0),
    ] {
        sqlx::query(
            "INSERT INTO request_events_v1 \
             (request_id, ts, event_id, principal_id, key_id, model, \
              list_ts_ms, list_event_key, list_status, list_duration_ms) \
             VALUES (?, ?, ?, ?, 'range-key', 'claude-sonnet-4-5', ?, ?, 200, 1)",
        )
        .bind(request_id)
        .bind(ts)
        .bind(format!("0193a7b8-1234-7e2f-9012-range-{request_id}"))
        .bind("range-principal")
        .bind(list_ts_ms)
        .bind(request_id)
        .execute(storage.pool())
        .await
        .expect("insert list range control");
    }

    let bounded = storage
        .list_request_events(&RequestEventListQuery {
            since_unix_secs: 100,
            until_unix_secs: 102,
            limit: 10,
            ..Default::default()
        })
        .await
        .expect("list inclusive range");
    assert_eq!(
        bounded
            .iter()
            .map(|event| event.request_id.as_str())
            .collect::<Vec<_>>(),
        ["inside-low-boundary", "inside-high-boundary"]
    );

    let future = storage
        .list_request_events(&RequestEventListQuery {
            since_unix_secs: 104,
            until_unix_secs: 105,
            limit: 10,
            ..Default::default()
        })
        .await
        .expect("list future range");
    assert!(future.is_empty());
}

#[tokio::test]
async fn cursor_pages_cover_two_hundred_rows_without_gaps_or_duplicates() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let database_url = format!(
        "sqlite://{}",
        temp_dir
            .path()
            .join("request-events-pagination.sqlite")
            .display()
    );
    let storage =
        cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(cc_lb_clock::SystemClock))
            .await
            .expect("open sqlite");
    storage.initialize().await.expect("initialize sqlite");

    let mut expected = BTreeSet::new();
    for index in 0..200u64 {
        let cursor = storage
            .append_request_event(&RequestEvent {
                ts: 1_800_000_000 + index,
                ts_ms: Some((1_800_000_000 + index) * 1_000),
                request_id: format!("req-page-{index}"),
                event_id: Some(format!("0193a7b8-1234-7e2f-9012-page{index:06}")),
                status: 200,
                duration_ms: index,
                ..Default::default()
            })
            .await
            .expect("append paginated event");
        expected.insert(cursor);
    }

    let current_cursor = storage
        .current_request_event_cursor()
        .await
        .expect("current cursor");
    let mut after = 0;
    let mut seen = BTreeSet::new();
    loop {
        let page = storage
            .query_request_events_between_cursors(
                after,
                current_cursor,
                50,
                &RequestEventStreamFilters::default(),
            )
            .await
            .expect("cursor page");
        if page.is_empty() {
            break;
        }
        assert!(page.len() <= 50);
        for (cursor, event) in page {
            assert!(seen.insert(cursor), "duplicate cursor {cursor}");
            assert_eq!(
                event.event_id.as_deref(),
                Some(format!("0193a7b8-1234-7e2f-9012-page{:06}", cursor - 1).as_str())
            );
            after = cursor;
        }
    }

    assert_eq!(seen, expected);
}

/// The histogram exists to say the same thing the list says. These cases lock
/// the invariants that make that true: the same `ts` window, a zero-filled
/// continuous axis, the UI's danger set for `error_count`, and an index range
/// scan instead of a table scan.
#[tokio::test]
async fn request_event_histogram_matches_list_and_uses_index() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let database_url = format!(
        "sqlite://{}",
        temp_dir
            .path()
            .join("request-events-histogram.sqlite")
            .display()
    );
    let storage =
        cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(cc_lb_clock::SystemClock))
            .await
            .expect("open sqlite");
    storage.initialize().await.expect("initialize sqlite");

    let base = 1_800_000_000_u64;
    let events = [
        (base, 200_u16, None, None),
        // 4xx is warn in the UI, so it must stay out of the error lane.
        (base + 10, 429, None, None),
        (base + 20, 503, Some("upstream_5xx"), None),
        // A 2xx carrying a semantic stream failure is an error.
        (base + 30, 200, Some("upstream_stream_error"), None),
        // Renewal traffic is excluded unless asked for.
        (base + 40, 200, None, Some("renewal")),
        // Bucket 1 and 2 stay empty so zero-fill has something to prove.
        (base + 180, 200, None, None),
    ];
    for (index, (ts, status, error_code, source_kind)) in events.iter().enumerate() {
        storage
            .append_request_event(&RequestEvent {
                ts: *ts,
                // Offset into the second on purpose: the window is filtered on
                // `ts`, so a sub-second remainder must not drop the row.
                ts_ms: Some(ts * 1_000 + 500),
                request_id: format!("req-histogram-{index}"),
                event_id: Some(format!("0193a7b8-1234-7e2f-9012-hist{index:08}")),
                principal_id: Some("principal-histogram".to_owned()),
                model: Some("claude-sonnet-4-5".to_owned()),
                status: *status,
                error_code: error_code.map(str::to_owned),
                source_kind: source_kind.map(str::to_owned),
                duration_ms: 10,
                ..Default::default()
            })
            .await
            .expect("append histogram event");
    }

    // Today's writer derives `ts` from `ts_ms` (request_events.rs:800), so the
    // two cannot drift apart through the public API. This row is written
    // directly to simulate a future writer that timestamps them separately:
    // `ts` puts it inside the window, `list_ts_ms` sits 30s before the window
    // start. It survives only while the `list_ts_ms` bound stays a widened seek
    // hint; turning that bound into a real filter drops the row and fails here.
    sqlx::query(
        "INSERT INTO request_events_v1 \
            (request_id, ts, event_id, principal_id, model, \
             list_ts_ms, list_event_key, list_status, list_duration_ms) \
         VALUES (?, ?, ?, ?, ?, ?, ?, 200, 10)",
    )
    .bind("req-histogram-skewed")
    .bind(base as i64)
    .bind("0193a7b8-1234-7e2f-9012-histskewed0")
    .bind("principal-histogram")
    .bind("claude-sonnet-4-5")
    .bind((base * 1_000 - 30_000) as i64)
    .bind("0193a7b8-1234-7e2f-9012-histskewed0")
    .execute(storage.pool())
    .await
    .expect("insert skewed histogram row");

    let window_end = base + 180;
    let query = |source_kind: Option<&str>, filters: RequestEventStreamFilters| {
        RequestEventHistogramQuery {
            since_unix_secs: base,
            until_unix_secs: window_end,
            bucket_ms: 60_000,
            bucket_count: 4,
            filters,
            source_kind: source_kind.map(str::to_owned),
        }
    };

    let buckets = storage
        .request_event_histogram(&query(None, RequestEventStreamFilters::default()))
        .await
        .expect("histogram");
    assert_eq!(buckets.len(), 4, "zero-filled buckets are never omitted");
    for (index, bucket) in buckets.iter().enumerate() {
        assert_eq!(
            bucket.bucket_start_unix_secs,
            base + (index as u64) * 60,
            "bucket axis is continuous"
        );
    }
    assert_eq!(
        buckets[0].total_count, 5,
        "renewal stays out by default, and a row whose ts_ms precedes the \
         window start is still counted because `ts` decides membership"
    );
    assert_eq!(
        buckets[0].error_count, 2,
        "error_count is 5xx plus 2xx semantic failures, never 4xx"
    );
    assert_eq!(buckets[1].total_count, 0);
    assert_eq!(buckets[2].total_count, 0);
    assert_eq!(
        buckets[3].total_count, 1,
        "an event in the final second of the window is kept"
    );

    let listed = storage
        .list_request_events(&RequestEventListQuery {
            since_unix_secs: base,
            until_unix_secs: window_end,
            limit: 100,
            ..Default::default()
        })
        .await
        .expect("list request events");
    let histogram_total: u64 = buckets.iter().map(|bucket| bucket.total_count).sum();
    assert_eq!(
        histogram_total,
        listed.len() as u64,
        "histogram total must equal the list count for the same window"
    );

    let with_renewal = storage
        .request_event_histogram(&query(Some("all"), RequestEventStreamFilters::default()))
        .await
        .expect("histogram including renewal");
    assert_eq!(
        with_renewal
            .iter()
            .map(|bucket| bucket.total_count)
            .sum::<u64>(),
        histogram_total + 1,
        "source_kind=all includes renewal rows"
    );

    let other_model = storage
        .request_event_histogram(&query(
            None,
            RequestEventStreamFilters {
                model: Some("claude-haiku".to_owned()),
                ..Default::default()
            },
        ))
        .await
        .expect("histogram with model filter");
    assert_eq!(
        other_model
            .iter()
            .map(|bucket| bucket.total_count)
            .sum::<u64>(),
        0,
        "filters reach the histogram, not just the list"
    );

    // The `ts` predicate cannot use an index on its own, so the query carries a
    // deliberately wider `list_ts_ms` bound purely as a seek hint.
    let plan = sqlx::query(
        "EXPLAIN QUERY PLAN SELECT MIN(MAX((list_ts_ms - ?) / ?, 0), ?) AS bucket_index, \
                COUNT(*) \
         FROM request_events_v1 \
         WHERE ts >= ? AND ts <= ? AND list_ts_ms >= ? AND list_ts_ms < ? \
         GROUP BY bucket_index",
    )
    .bind(1_800_000_000_000_i64)
    .bind(60_000_i64)
    .bind(3_i64)
    .bind(base as i64)
    .bind(window_end as i64)
    .bind(1_799_999_940_000_i64)
    .bind(1_800_000_241_000_i64)
    .fetch_all(storage.pool())
    .await
    .expect("explain histogram")
    .into_iter()
    .map(|row| row.get::<String, _>("detail"))
    .collect::<Vec<_>>();
    assert!(
        plan.iter().any(|detail| detail.contains("USING INDEX")),
        "histogram must range-scan an index rather than scan the table: {plan:?}"
    );
    assert!(
        !plan
            .iter()
            .any(|detail| detail.starts_with("SCAN request_events_v1")),
        "histogram must not fall back to a full table scan: {plan:?}"
    );
}

#[tokio::test]
async fn request_setup_timings_roundtrip_through_sqlite_columns() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let database_url = format!(
        "sqlite://{}",
        temp_dir
            .path()
            .join("request-setup-timings.sqlite")
            .display()
    );
    let storage =
        cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(cc_lb_clock::SystemClock))
            .await
            .expect("open sqlite");
    storage.initialize().await.expect("initialize sqlite");
    let columns = sqlx::query("PRAGMA table_info(request_events_v1)")
        .fetch_all(storage.pool())
        .await
        .expect("request events schema")
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect::<HashSet<_>>();
    for column in [
        "list_json_parse_ms",
        "list_cache_structure_ms",
        "list_cache_token_key_ms",
        "list_cache_count_lookup_ms",
        "list_cache_tokenizer_queue_ms",
        "list_cache_serialize_ms",
        "list_cache_tokenize_ms",
        "list_prepare_signer_ms",
    ] {
        assert!(
            columns.contains(column),
            "missing materialized column {column}"
        );
    }
    let event = RequestEvent {
        ts: 1_800_000_000,
        ts_ms: Some(1_800_000_000_000),
        request_id: "req-setup-timings".to_owned(),
        event_id: Some("event-setup-timings".to_owned()),
        status: 502,
        duration_ms: 10,
        json_parse_ms: Some(0.125),
        cache_structure_ms: Some(0.0),
        cache_token_key_ms: Some(0.25),
        cache_count_lookup_ms: Some(0.5),
        cache_tokenizer_queue_ms: Some(0.75),
        cache_serialize_ms: Some(1.0),
        cache_tokenize_ms: None,
        prepare_signer_ms: Some(2.0),
        ..RequestEvent::default()
    };

    storage
        .append_request_event(&event)
        .await
        .expect("append request setup timings");
    let restored = storage
        .get_request_event(event.event_id.as_deref().expect("event id"))
        .await
        .expect("read stored request event")
        .expect("stored timing event");

    assert_eq!(restored.json_parse_ms, Some(0.125));
    assert_eq!(restored.cache_structure_ms, Some(0.0));
    assert_eq!(restored.cache_token_key_ms, Some(0.25));
    assert_eq!(restored.cache_count_lookup_ms, Some(0.5));
    assert_eq!(restored.cache_tokenizer_queue_ms, Some(0.75));
    assert_eq!(restored.cache_serialize_ms, Some(1.0));
    assert_eq!(restored.cache_tokenize_ms, None);
    assert_eq!(restored.prepare_signer_ms, Some(2.0));

    let page = storage
        .list_request_events(&RequestEventListQuery {
            since_unix_secs: 0,
            until_unix_secs: u64::MAX,
            limit: 1,
            ..RequestEventListQuery::default()
        })
        .await
        .expect("list request setup timings");
    let listed = page.first().expect("listed timing row");
    assert_eq!(listed.json_parse_ms, Some(0.125));
    assert_eq!(listed.cache_structure_ms, Some(0.0));
    assert_eq!(listed.cache_token_key_ms, Some(0.25));
    assert_eq!(listed.cache_count_lookup_ms, Some(0.5));
    assert_eq!(listed.cache_tokenizer_queue_ms, Some(0.75));
    assert_eq!(listed.cache_serialize_ms, Some(1.0));
    assert_eq!(listed.cache_tokenize_ms, None);
    assert_eq!(listed.prepare_signer_ms, Some(2.0));
}

#[tokio::test]
async fn request_io_timing_list_fields_preserve_legacy_nulls_and_fractional_values() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let database_url = format!(
        "sqlite://{}",
        temp_dir
            .path()
            .join("request-io-timing-list-fields.sqlite")
            .display()
    );
    let options = SqliteConnectOptions::from_str(&database_url)
        .expect("sqlite connect options")
        .create_if_missing(true)
        .foreign_keys(true);
    let mut connection = SqliteConnection::connect_with(&options)
        .await
        .expect("connect sqlite database");
    let migrator = sqlx::migrate!("./migrations");
    migrator
        .run_direct(Some(81), &mut connection, false)
        .await
        .expect("apply migrations through version 81");

    sqlx::query(
        "INSERT INTO request_events_v1 \
            (request_id, ts, event_type, payload, event_id, cache_breakpoints, \
             list_ts_ms, list_event_key, list_status, list_duration_ms) \
         VALUES (?, ?, 'request_completed', ?, ?, '[]', ?, ?, 200, 10)",
    )
    .bind("legacy-request")
    .bind(1_i64)
    .bind(r#"{"ts":1,"request_id":"legacy-request","status":200,"duration_ms":10}"#)
    .bind("legacy-event")
    .bind(1_000_i64)
    .bind("legacy-event")
    .execute(&mut connection)
    .await
    .expect("insert pre-migration request event");

    migrator
        .run_direct(Some(82), &mut connection, false)
        .await
        .expect("apply request IO timing list migration");

    let legacy = sqlx::query(
        "SELECT list_request_body_first_chunk_ms, list_request_body_receive_ms, \
                list_request_body_wait_ms, list_request_body_process_ms, \
                list_request_body_chunk_count, list_response_body_wait_ms, \
                list_response_body_process_ms, \
                list_response_body_downstream_poll_gap_ms, list_retry_overhead_ms \
         FROM request_events_v1 WHERE event_id = ?",
    )
    .bind("legacy-event")
    .fetch_one(&mut connection)
    .await
    .expect("read migrated legacy timing columns");
    assert_eq!(
        legacy.get::<Option<f64>, _>("list_request_body_first_chunk_ms"),
        None
    );
    assert_eq!(
        legacy.get::<Option<f64>, _>("list_request_body_receive_ms"),
        None
    );
    assert_eq!(
        legacy.get::<Option<f64>, _>("list_request_body_wait_ms"),
        None
    );
    assert_eq!(
        legacy.get::<Option<f64>, _>("list_request_body_process_ms"),
        None
    );
    assert_eq!(
        legacy.get::<Option<i64>, _>("list_request_body_chunk_count"),
        None
    );
    assert_eq!(
        legacy.get::<Option<f64>, _>("list_response_body_wait_ms"),
        None
    );
    assert_eq!(
        legacy.get::<Option<f64>, _>("list_response_body_process_ms"),
        None
    );
    assert_eq!(
        legacy.get::<Option<f64>, _>("list_response_body_downstream_poll_gap_ms"),
        None
    );
    assert_eq!(legacy.get::<Option<f64>, _>("list_retry_overhead_ms"), None);
    drop(connection);

    let storage =
        cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(cc_lb_clock::SystemClock))
            .await
            .expect("open migrated sqlite");
    storage
        .initialize()
        .await
        .expect("initialize migrated sqlite");
    storage
        .append_request_event(&RequestEvent {
            ts: 2,
            ts_ms: Some(2_000),
            request_id: "current-request".to_owned(),
            event_id: Some("current-event".to_owned()),
            status: 200,
            duration_ms: 10,
            request_body_first_chunk_ms: Some(0.125),
            request_body_receive_ms: Some(1.375),
            request_body_wait_ms: Some(2.625),
            request_body_process_ms: Some(0.875),
            request_body_chunk_count: Some(3),
            response_body_wait_ms: Some(3.125),
            response_body_process_ms: Some(0.625),
            response_body_downstream_poll_gap_ms: Some(4.875),
            retry_overhead_ms: Some(5.5),
            ..RequestEvent::default()
        })
        .await
        .expect("append current request IO timings");

    let page = storage
        .list_request_events(&RequestEventListQuery {
            since_unix_secs: 0,
            until_unix_secs: u64::MAX,
            limit: 2,
            ..RequestEventListQuery::default()
        })
        .await
        .expect("list current and legacy request IO timings");
    assert_eq!(page.len(), 2);
    let current = &page[0];
    assert_eq!(current.event_id.as_deref(), Some("current-event"));
    assert_eq!(current.request_body_first_chunk_ms, Some(0.125));
    assert_eq!(current.request_body_receive_ms, Some(1.375));
    assert_eq!(current.request_body_wait_ms, Some(2.625));
    assert_eq!(current.request_body_process_ms, Some(0.875));
    assert_eq!(current.request_body_chunk_count, Some(3));
    assert_eq!(current.response_body_wait_ms, Some(3.125));
    assert_eq!(current.response_body_process_ms, Some(0.625));
    assert_eq!(current.response_body_downstream_poll_gap_ms, Some(4.875));
    assert_eq!(current.retry_overhead_ms, Some(5.5));

    let legacy = &page[1];
    assert_eq!(legacy.event_id.as_deref(), Some("legacy-event"));
    assert_eq!(legacy.request_body_first_chunk_ms, None);
    assert_eq!(legacy.request_body_receive_ms, None);
    assert_eq!(legacy.request_body_wait_ms, None);
    assert_eq!(legacy.request_body_process_ms, None);
    assert_eq!(legacy.request_body_chunk_count, None);
    assert_eq!(legacy.response_body_wait_ms, None);
    assert_eq!(legacy.response_body_process_ms, None);
    assert_eq!(legacy.response_body_downstream_poll_gap_ms, None);
    assert_eq!(legacy.retry_overhead_ms, None);
}

#[tokio::test]
async fn redundant_indexes_are_dropped_and_thread_filter_keeps_its_index() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let database_url = format!(
        "sqlite://{}",
        temp_dir.path().join("redundant-indexes.sqlite").display()
    );
    let storage =
        cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(cc_lb_clock::SystemClock))
            .await
            .expect("open sqlite");
    storage.initialize().await.expect("initialize sqlite");

    let indexes = sqlx::query_scalar::<_, String>(
        "SELECT name FROM sqlite_master WHERE type = 'index' AND name NOT LIKE 'sqlite_%'",
    )
    .fetch_all(storage.pool())
    .await
    .expect("list indexes")
    .into_iter()
    .collect::<BTreeSet<_>>();
    // 0097 and 0098.
    for dropped in [
        "request_events_v1_thread_ts",
        "upstream_subscription_quota_checkpoints_range_idx",
        "upstream_subscription_quota_checkpoints_anchor_idx",
    ] {
        assert!(
            !indexes.contains(dropped),
            "{dropped} must be dropped by its migration: {indexes:?}"
        );
    }
    for kept in [
        "request_events_v1_list_order_idx",
        "request_events_v1_thread_list_order_idx",
        "request_events_v1_event_kind_list_order_idx",
        "request_events_v1_source_kind_list_order_idx",
    ] {
        assert!(indexes.contains(kept), "{kept} must remain: {indexes:?}");
    }

    let thread_plan = sqlx::query(
        "EXPLAIN QUERY PLAN \
         SELECT id, list_ts_ms, event_id FROM request_events_v1 \
         WHERE thread_id = ?1 AND ts >= ?2 AND ts <= ?3 \
         ORDER BY list_ts_ms DESC, list_event_key DESC, id DESC LIMIT ?4",
    )
    .bind("thread-a")
    .bind(0_i64)
    .bind(i64::MAX)
    .bind(50_i64)
    .fetch_all(storage.pool())
    .await
    .expect("explain thread-filtered list")
    .into_iter()
    .map(|row| row.get::<String, _>("detail"))
    .collect::<Vec<_>>();
    assert!(
        thread_plan
            .iter()
            .any(|detail| detail.contains("request_events_v1_thread_list_order_idx")),
        "thread filter must use thread_list_order_idx after thread_ts is gone: {thread_plan:?}"
    );
}

#[tokio::test]
async fn open_sqlite_existing_never_creates_a_database() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let path = temp_dir.path().join("missing.sqlite");
    let database_url = format!("sqlite://{}", path.display());
    let missing = cc_lb_storage_sqlite::open_sqlite_existing(
        &database_url,
        Arc::new(cc_lb_clock::SystemClock),
    )
    .await;
    assert!(
        missing.is_err(),
        "a missing database file must fail to open"
    );
    assert!(
        !path.exists(),
        "open_sqlite_existing must not create {path:?}"
    );

    let created =
        cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(cc_lb_clock::SystemClock))
            .await
            .expect("create sqlite");
    created.initialize().await.expect("initialize sqlite");
    created.pool().close().await;

    let existing = cc_lb_storage_sqlite::open_sqlite_existing(
        &database_url,
        Arc::new(cc_lb_clock::SystemClock),
    )
    .await
    .expect("open existing sqlite");
    existing
        .verify_schema_current()
        .await
        .expect("a database migrated by this binary is current");
}

#[tokio::test]
async fn request_protocol_roundtrips_and_ws_101_errors_count_in_histogram() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let database_url = format!(
        "sqlite://{}",
        temp_dir.path().join("request-protocol.sqlite").display()
    );
    let storage =
        cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(cc_lb_clock::SystemClock))
            .await
            .expect("open sqlite");
    storage.initialize().await.expect("initialize sqlite");

    let base = 1_800_000_000_u64;
    let upstream_id = Uuid::new_v4();
    let cases = [
        (
            "evt-ws-ok",
            base,
            Some(RequestProtocol::Websocket),
            101_u16,
            None,
        ),
        (
            "evt-ws-disconnect",
            base + 1,
            Some(RequestProtocol::Websocket),
            101_u16,
            Some("client_closed_request"),
        ),
        (
            "evt-ws-err",
            base + 2,
            Some(RequestProtocol::Websocket),
            101_u16,
            Some("upstream_error"),
        ),
        (
            "evt-sse-ok",
            base + 3,
            Some(RequestProtocol::HttpSse),
            200_u16,
            None,
        ),
        (
            "evt-http-ok",
            base + 4,
            Some(RequestProtocol::Http),
            200_u16,
            None,
        ),
    ];
    for (event_id, ts, protocol, status, error_code) in cases {
        storage
            .append_request_event(&RequestEvent {
                ts,
                ts_ms: Some(ts * 1_000),
                event_id: Some(event_id.to_owned()),
                request_id: format!("req-{event_id}"),
                principal_id: Some("p-1".to_owned()),
                upstream_id: Some(upstream_id),
                model: Some("gpt-5.4".to_owned()),
                status,
                error_code: error_code.map(str::to_owned),
                protocol,
                duration_ms: 25,
                ..RequestEvent::default()
            })
            .await
            .expect("append event");
    }

    let listed = storage
        .list_request_events(&RequestEventListQuery {
            limit: 10,
            since_unix_secs: base,
            until_unix_secs: base + 10,
            ..Default::default()
        })
        .await
        .expect("list request events");
    assert_eq!(listed.len(), 5);
    let by_id = listed
        .into_iter()
        .map(|item| (item.event_id.clone().unwrap(), item))
        .collect::<std::collections::HashMap<_, _>>();
    assert_eq!(
        by_id["evt-ws-ok"].protocol,
        Some(RequestProtocol::Websocket)
    );
    assert_eq!(by_id["evt-sse-ok"].protocol, Some(RequestProtocol::HttpSse));
    assert_eq!(by_id["evt-http-ok"].protocol, Some(RequestProtocol::Http));

    let full = storage
        .get_request_event("evt-ws-err")
        .await
        .expect("get detail")
        .expect("detail exists");
    assert_eq!(full.protocol, Some(RequestProtocol::Websocket));

    let histogram = storage
        .request_event_histogram(&RequestEventHistogramQuery {
            bucket_ms: 60_000,
            bucket_count: 1,
            since_unix_secs: base,
            until_unix_secs: base + 10,
            ..Default::default()
        })
        .await
        .expect("histogram");
    let total_count: u64 = histogram.iter().map(|bucket| bucket.total_count).sum();
    let error_count: u64 = histogram.iter().map(|bucket| bucket.error_count).sum();
    assert_eq!(total_count, 5);
    assert_eq!(
        error_count, 1,
        "only status=101 with non-disconnect error_code counts as error"
    );
}
