use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::Arc,
};

use chrono::{DateTime, Utc};

use anyhow::{Context, Result, ensure};

use cc_lb_storage_api::{
    AudioActivity, MetaStore, Provider, RequestEvent, RequestEventHistogramQuery,
    RequestEventKeyLastUsedQuery, RequestEventKind, RequestEventListQuery, RequestEventStore,
    RequestEventStreamFilters, StorageError, UsageRollupStore as _,
};
use cc_lb_storage_postgres::PostgresStorage;
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

const BASE_TS_SECS: u64 = 1_800_000_000;
const TIED_TS_SECS: u64 = BASE_TS_SECS + 1;
const TIED_TS_MS: u64 = TIED_TS_SECS * 1_000 + 777;
const LIVE_CURSOR_SQL: &str = include_str!("../src/adapter/live_cursor.sql");
const PAGE_LIMIT: usize = 2;

fn postgres_url() -> Option<String> {
    std::env::var("CI_POSTGRES_URL")
        .ok()
        .or_else(|| std::env::var("PG_URL").ok())
}

#[tokio::test]
async fn request_event_harness_migration_preserves_legacy_rows() -> Result<()> {
    let Some(url) = postgres_url() else {
        eprintln!(
            "skip: CI_POSTGRES_URL or PG_URL not set; requires isolated local/test postgres DSN"
        );
        return Ok(());
    };
    let isolated = crate::pg_test_support::IsolatedPg::create_empty(&url).await?;
    let result: Result<()> = async {
        let pool = isolated.pool(1).await?;
        let migrator = sqlx::migrate!("./migrations");
        let mut connection = pool.acquire().await?;
        migrator.run_direct(Some(193), &mut *connection, false).await?;
        sqlx::query(
            "INSERT INTO request_events_v1 \
             (request_id, event_id, ts, list_ts_ms, list_status, duration_ms, thread_id, request_kind) \
             VALUES ('legacy-request', 'legacy-event', to_timestamp(1), 1000, 200, 1, \
                     'legacy-thread', 'legacy-kind')",
        )
        .execute(&mut *connection)
        .await?;
        migrator.run_direct(Some(194), &mut *connection, false).await?;
        // The reader selects every current column, so finish the upgrade first.
        migrator.run_direct(None, &mut *connection, false).await?;
        drop(connection);

        let storage = PostgresStorage::new(pool, Arc::new(cc_lb_clock::SystemClock));
        let detail = storage
            .get_request_event("legacy-event")
            .await?
            .context("legacy request event was lost during migration")?;
        assert_eq!(detail.harness_identity, None);
        assert_eq!(detail.thread_id.as_deref(), Some("legacy-thread"));
        assert_eq!(detail.request_kind.as_deref(), Some("legacy-kind"));
        assert_eq!(detail.audio_activity, None);
        assert_eq!(detail.input_audio_tokens, None);
        Ok(())
    }
    .await;
    isolated.drop().await?;
    result
}

/// 0207 is the newest migration released before the audio columns.
#[tokio::test]
async fn audio_columns_upgrade_a_populated_0207_database() -> Result<()> {
    let Some(url) = postgres_url() else {
        eprintln!(
            "skip: CI_POSTGRES_URL or PG_URL not set; requires isolated local/test postgres DSN"
        );
        return Ok(());
    };
    let isolated = crate::pg_test_support::IsolatedPg::create_empty(&url).await?;
    let result: Result<()> = async {
        let pool = isolated.pool(2).await?;
        let migrator = sqlx::migrate!("./migrations");
        let mut connection = pool.acquire().await?;
        migrator
            .run_direct(Some(207), &mut *connection, false)
            .await?;
        sqlx::query(
            "INSERT INTO request_events_v1 \
             (request_id, event_id, ts, list_ts_ms, list_event_key, list_status, duration_ms, \
              event_kind, ingress_provider, media_usage_json, input_tokens, list_cost_usd_micros) \
             VALUES ('muse-request', 'muse-event', to_timestamp(1800000000), 1800000000000, \
                     'muse-event', 200, 1, 'images', 'muse', '{\"images\":2}', 7, 120)",
        )
        .execute(&mut *connection)
        .await?;
        drop(connection);

        let storage = PostgresStorage::new(pool, Arc::new(cc_lb_clock::SystemClock));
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
    .await;
    isolated.drop().await?;
    result
}

#[tokio::test]
async fn single_key_last_used_respects_exact_bounds_and_principal() -> Result<()> {
    let Some(url) = postgres_url() else {
        eprintln!(
            "skip: CI_POSTGRES_URL or PG_URL not set; requires isolated local/test postgres DSN"
        );
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let result = async {
        let storage =
            PostgresStorage::new(fixture.pool.clone(), Arc::new(cc_lb_clock::SystemClock));
        storage.initialize().await?;
        let since = BASE_TS_SECS;
        let until = since + 2;
        for (i, (principal, key, ts)) in [
            ("target", "used", since - 1),
            ("target", "used", since),
            ("target", "used", until),
            ("target", "used", until + 1),
            ("target", "other-key", until),
            ("other-principal", "unused", until),
        ]
        .into_iter()
        .enumerate()
        {
            storage
                .append_request_event(&RequestEvent {
                    ts,
                    ts_ms: Some(ts * 1_000),
                    request_id: format!("key-last-used-request-{i}"),
                    event_id: Some(format!("key-last-used-event-{i}")),
                    principal_id: Some(principal.to_owned()),
                    key_id: Some(key.to_owned()),
                    status: 200,
                    ..Default::default()
                })
                .await?;
        }
        let mut query = RequestEventKeyLastUsedQuery {
            principal_id: "target".to_owned(),
            since_unix_secs: since,
            until_unix_secs: until,
        };
        assert_eq!(
            storage
                .request_event_last_used_for_key(&query, "used")
                .await?,
            Some(until)
        );
        assert_eq!(
            storage
                .request_event_last_used_for_key(&query, "unused")
                .await?,
            None
        );

        let grouped = storage.request_event_key_last_used(&query).await?;
        assert_eq!(grouped.len(), 2);
        assert!(grouped.iter().any(|row| row.key_id == "other-key"));

        query.until_unix_secs = since;
        assert_eq!(
            storage
                .request_event_last_used_for_key(&query, "used")
                .await?,
            Some(since)
        );
        query.until_unix_secs = since - 1;
        assert_eq!(
            storage
                .request_event_last_used_for_key(&query, "used")
                .await?,
            None
        );
        query.until_unix_secs = u64::MAX;
        assert_eq!(
            storage
                .request_event_last_used_for_key(&query, "used")
                .await?,
            Some(until + 1)
        );
        Ok(())
    }
    .await;
    fixture.drop_schema().await?;
    result
}

#[test]
fn request_event_history_uses_materialized_cursor_columns_and_index() {
    let Some(url) = postgres_url() else {
        eprintln!(
            "skip: CI_POSTGRES_URL or PG_URL not set; requires isolated local/test postgres DSN"
        );
        return;
    };

    tokio::runtime::Runtime::new()
        .expect("tokio runtime")
        .block_on(async move {
            let fixture = Fixture::create(&url).await?;
            let result = run_regression(&fixture.pool).await;
            fixture
                .drop_schema()
                .await
                .context("drop isolated request-event cursor schema")?;
            result
        })
        .expect("postgres request-event materialized cursor regression");
}

#[test]
fn request_event_event_kind_filters_match_effective_kind() {
    let Some(url) = postgres_url() else {
        eprintln!(
            "skip: CI_POSTGRES_URL or PG_URL not set; requires isolated local/test postgres DSN"
        );
        return;
    };

    tokio::runtime::Runtime::new()
        .expect("tokio runtime")
        .block_on(async move {
            let fixture = Fixture::create(&url).await?;
            let result = assert_event_kind_filters(&fixture.pool).await;
            fixture
                .drop_schema()
                .await
                .context("drop isolated event-kind schema")?;
            result
        })
        .expect("postgres request-event event_kind regression");
}

#[test]
fn request_event_prune_preserves_cutoff_order_and_batch_boundaries() -> Result<()> {
    let Some(url) = postgres_url() else {
        eprintln!(
            "skip: CI_POSTGRES_URL or PG_URL not set; requires isolated local/test postgres DSN"
        );
        return Ok(());
    };

    tokio::runtime::Runtime::new()?.block_on(async move {
        let fixture = Fixture::create(&url).await?;
        let result = assert_request_event_prune_boundaries(&fixture.pool).await;
        fixture
            .drop_schema()
            .await
            .context("drop isolated request-event prune schema")?;
        result
    })
}

#[test]
fn request_event_prune_deletes_selected_seq_after_concurrent_update() -> Result<()> {
    let Some(url) = postgres_url() else {
        eprintln!(
            "skip: CI_POSTGRES_URL or PG_URL not set; requires isolated local/test postgres DSN"
        );
        return Ok(());
    };

    tokio::runtime::Runtime::new()?.block_on(async move {
        let fixture = Fixture::create(&url).await?;
        let result = assert_request_event_prune_after_update(&fixture.pool).await;
        fixture
            .drop_schema()
            .await
            .context("drop isolated concurrent request-event prune schema")?;
        result
    })
}

async fn assert_request_event_prune_boundaries(pool: &PgPool) -> Result<()> {
    let storage = PostgresStorage::new(pool.clone(), Arc::new(cc_lb_clock::SystemClock));
    storage.initialize().await?;
    let cutoff_ms = BASE_TS_SECS * 1_000;
    let cutoff_ms_x_1m = cutoff_ms * 1_000_000 + 999_999;
    for (ts_ms, event_id) in [
        (cutoff_ms + 1_000, "prune-future"),
        (cutoff_ms - 1_000, "prune-first-seq"),
        (cutoff_ms - 2_000, "prune-second-seq"),
        (cutoff_ms, "prune-at-cutoff"),
        (cutoff_ms - 3_000, "prune-third-seq"),
    ] {
        storage
            .append_request_event(&RequestEvent {
                ts: ts_ms / 1_000,
                ts_ms: Some(ts_ms),
                request_id: event_id.to_owned(),
                event_id: Some(event_id.to_owned()),
                status: 200,
                ..Default::default()
            })
            .await?;
    }

    ensure!(
        storage.prune_request_events_before(u64::MAX, 0).await? == 0,
        "zero batch must remove no rows even with the maximal cutoff"
    );
    ensure!(
        storage.prune_request_events_before(0, 10).await? == 0,
        "a cutoff before every event must remove no rows"
    );
    ensure!(
        storage
            .prune_request_events_before(cutoff_ms_x_1m, 1)
            .await?
            == 1,
        "the first batch must report exactly one deleted row"
    );
    let remaining =
        sqlx::query_scalar::<_, String>("SELECT event_id FROM request_events_v1 ORDER BY seq ASC")
            .fetch_all(pool)
            .await?;
    ensure!(
        remaining
            == [
                "prune-future",
                "prune-second-seq",
                "prune-at-cutoff",
                "prune-third-seq",
            ],
        "pruning must select the lowest eligible seq, not the oldest timestamp: {remaining:?}"
    );
    ensure!(
        storage
            .prune_request_events_before(cutoff_ms_x_1m, 10)
            .await?
            == 2,
        "the final partial batch must report only its two eligible rows"
    );
    ensure!(
        storage
            .prune_request_events_before(cutoff_ms_x_1m, 10)
            .await?
            == 0,
        "a fully pruned cutoff must remove no further rows"
    );
    let remaining =
        sqlx::query_scalar::<_, String>("SELECT event_id FROM request_events_v1 ORDER BY seq ASC")
            .fetch_all(pool)
            .await?;
    ensure!(
        remaining == ["prune-future", "prune-at-cutoff"],
        "the scaled millisecond cutoff must preserve equal and newer timestamps: {remaining:?}"
    );
    Ok(())
}

async fn assert_request_event_prune_after_update(pool: &PgPool) -> Result<()> {
    let storage = PostgresStorage::new(pool.clone(), Arc::new(cc_lb_clock::SystemClock));
    storage.initialize().await?;
    for event_id in ["prune-update-selected", "prune-update-retained"] {
        storage
            .append_request_event(&RequestEvent {
                ts: BASE_TS_SECS,
                ts_ms: Some(BASE_TS_SECS * 1_000),
                request_id: event_id.to_owned(),
                event_id: Some(event_id.to_owned()),
                status: 200,
                ..Default::default()
            })
            .await?;
    }

    let mut updater = pool.begin().await?;
    let updater_pid = sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()")
        .fetch_one(&mut *updater)
        .await?;
    sqlx::query("UPDATE request_events_v1 SET request_id = 'prune-updated' WHERE event_id = $1")
        .bind("prune-update-selected")
        .execute(&mut *updater)
        .await?;
    let mut updater = Some(updater);
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::try_join!(
            async {
                Ok::<_, anyhow::Error>(
                    storage
                        .prune_request_events_before((BASE_TS_SECS * 1_000 + 1) * 1_000_000, 1)
                        .await?,
                )
            },
            async {
                loop {
                    let blocked = sqlx::query_scalar::<_, bool>(
                        "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
                         WHERE $1 = ANY(pg_blocking_pids(pid)))",
                    )
                    .bind(updater_pid)
                    .fetch_one(pool)
                    .await?;
                    if blocked {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
                updater
                    .take()
                    .context("concurrent updater transaction missing")?
                    .commit()
                    .await?;
                Ok::<(), anyhow::Error>(())
            }
        )
    })
    .await;
    if let Some(updater) = updater {
        updater
            .rollback()
            .await
            .context("release concurrent updater after failed prune observation")?;
    }
    let (removed, ()) =
        outcome.context("observe and release the blocked request-event prune")??;
    ensure!(
        removed == 1,
        "the selected stable seq must still be deleted after its row is updated"
    );
    let remaining =
        sqlx::query_scalar::<_, String>("SELECT event_id FROM request_events_v1 ORDER BY seq ASC")
            .fetch_all(pool)
            .await?;
    ensure!(
        remaining == ["prune-update-retained"],
        "the concurrent update must not replace or expand the selected batch: {remaining:?}"
    );
    Ok(())
}

async fn run_regression(pool: &PgPool) -> Result<()> {
    let storage = PostgresStorage::new(pool.clone(), Arc::new(cc_lb_clock::SystemClock));
    storage.initialize().await?;

    assert_materialized_schema(pool).await?;
    let expected_keys = append_events_and_assert_columns(&storage).await?;
    assert_cursor_pages(&storage, &expected_keys).await?;
    assert_relational_list_semantics(&storage).await?;
    assert_order_index_is_usable(pool).await?;
    assert_histogram_matches_list(&storage).await?;
    assert_idempotent_append_keeps_cursor_columns(&storage).await?;
    assert_list_time_limit_stays_on_its_query(&storage).await?;

    Ok(())
}

async fn assert_list_time_limit_stays_on_its_query(storage: &PostgresStorage) -> Result<()> {
    let query = RequestEventListQuery {
        until_unix_secs: u64::MAX,
        limit: 1,
        source_kind: Some("all".to_owned()),
        time_limit: Some(std::time::Duration::from_millis(200)),
        ..Default::default()
    };
    let mut lock = storage.pool().begin().await?;
    sqlx::query("LOCK TABLE request_events_v1 IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await?;
    let blocked = storage.list_request_events(&query).await;
    ensure!(
        matches!(blocked, Err(StorageError::TimedOut)),
        "blocked list returned {blocked:?}"
    );
    lock.rollback().await?;

    ensure!(storage.list_request_events(&query).await?.len() == 1);
    let mut connections = Vec::new();
    while let Some(mut connection) = storage.pool().try_acquire() {
        let timeout: String = sqlx::query_scalar("SHOW statement_timeout")
            .fetch_one(&mut *connection)
            .await?;
        ensure!(timeout != "200ms", "a pooled connection kept the limit");
        connections.push(connection);
    }
    ensure!(!connections.is_empty(), "no idle connection to check");
    Ok(())
}

async fn assert_idempotent_append_keeps_cursor_columns(storage: &PostgresStorage) -> Result<()> {
    let event_id = "cursor-event-00";
    let event = storage
        .get_request_event(event_id)
        .await?
        .context("missing cursor event")?;
    let before = sqlx::query_as::<_, (i64, String)>(
        "SELECT seq, tx_id::text FROM request_events_v1 WHERE event_id = $1",
    )
    .bind(event_id)
    .fetch_one(storage.pool())
    .await?;
    let cursor = storage.append_request_event(&event).await?;
    let after = sqlx::query_as::<_, (i64, String)>(
        "SELECT seq, tx_id::text FROM request_events_v1 WHERE event_id = $1",
    )
    .bind(event_id)
    .fetch_one(storage.pool())
    .await?;
    ensure!(before == after, "idempotent append moved cursor columns");
    ensure!(cursor == u64::try_from(before.0)?);
    Ok(())
}

async fn assert_materialized_schema(pool: &PgPool) -> Result<()> {
    let columns = sqlx::query_as::<_, (String, String, String, Option<String>)>(
        "SELECT column_name, data_type, is_nullable, column_default \
         FROM information_schema.columns \
         WHERE table_schema = current_schema() AND table_name = 'request_events_v1'",
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|(name, data_type, nullable, default)| (name, (data_type, nullable, default)))
    .collect::<BTreeMap<_, _>>();

    ensure!(
        !columns.contains_key("payload"),
        "request-event JSON column must be absent"
    );
    let expected_columns = [
        ("request_id", "text", "NO", true),
        ("duration_ms", "bigint", "NO", true),
        ("principal_kind", "text", "YES", false),
        ("upstream_stream_warning_message", "text", "YES", false),
        ("list_ts_ms", "bigint", "NO", true),
        ("list_event_key", "text", "NO", true),
        ("list_status", "integer", "YES", false),
        ("event_kind", "text", "YES", false),
        ("ingress_provider", "text", "YES", false),
    ];
    for (name, expected_type, expected_nullable, expects_default) in expected_columns {
        let Some((data_type, nullable, default)) = columns.get(name) else {
            anyhow::bail!("missing materialized request-event column {name}");
        };
        ensure!(
            data_type == expected_type,
            "column {name} has type {data_type}, expected {expected_type}"
        );
        ensure!(
            nullable == expected_nullable,
            "column {name} nullable={nullable}, expected {expected_nullable}"
        );
        ensure!(
            default.is_some() == expects_default,
            "column {name} default {default:?} did not match expectation"
        );
    }

    let indexes = sqlx::query_scalar::<_, String>(
        "SELECT indexname FROM pg_indexes \
         WHERE schemaname = current_schema() AND tablename = 'request_events_v1'",
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect::<BTreeSet<_>>();
    for index in [
        "request_events_v1_list_order_idx",
        "request_events_v1_principal_list_order_idx",
        "request_events_v1_upstream_list_order_idx",
        "request_events_v1_unrouted_kind_order_idx",
        "request_events_v1_thread_list_order_idx",
        "request_events_v1_upstream_id_idx",
        // Kept by the P1-2 gate (Outcome B): the planner chooses it for
        // source_kind filters (tests/request_event_filter_index_plans.rs).
        "request_events_v1_source_kind_list_order_idx",
    ] {
        ensure!(
            indexes.contains(index),
            "missing request-event index {index}"
        );
    }
    // 0134 (redundant with thread_list_order_idx) and the P1-2 gated 0137
    // drop (tests/request_event_filter_index_plans.rs).
    for index in [
        "request_events_v1_thread_ts",
        "request_events_v1_lower_model_list_order_idx",
    ] {
        ensure!(
            !indexes.contains(index),
            "request-event index {index} must be dropped by its migration"
        );
    }
    Ok(())
}

async fn append_events_and_assert_columns(storage: &PostgresStorage) -> Result<Vec<String>> {
    let upstream_id = Uuid::from_u128(7);
    let mut tied_keys = Vec::new();
    for index in 0..5u16 {
        let event_id = format!("cursor-event-{index:02}");
        storage
            .append_request_event(&RequestEvent {
                ts: TIED_TS_SECS,
                ts_ms: Some(TIED_TS_MS),
                request_id: format!("cursor-request-{index:02}"),
                event_id: Some(event_id.clone()),
                principal_id: Some("cursor-principal".to_owned()),
                upstream_id: Some(upstream_id),
                model: Some("cursor-model".to_owned()),
                status: 200 + index,
                duration_ms: u64::from(index),
                ..Default::default()
            })
            .await?;
        tied_keys.push(event_id);
    }

    let tied_row = sqlx::query_as::<_, (i64, String, Option<i32>)>(
        "SELECT list_ts_ms, list_event_key, list_status \
         FROM request_events_v1 WHERE event_id = $1",
    )
    .bind(&tied_keys[0])
    .fetch_one(storage.pool())
    .await?;
    ensure!(
        tied_row.0 == TIED_TS_MS as i64,
        "new write did not store event.ts_ms"
    );
    ensure!(
        tied_row.1 == tied_keys[0],
        "new write did not store its event key"
    );
    ensure!(
        tied_row.2 == Some(200),
        "new write did not store integer status"
    );

    tied_keys.sort_by(|left, right| right.cmp(left));
    Ok(tied_keys)
}

async fn assert_relational_list_semantics(storage: &PostgresStorage) -> Result<()> {
    let event_id = "relational-list-event";
    let principal_id = "relational-list-principal";
    storage
        .append_request_event(&RequestEvent {
            ts: TIED_TS_SECS + 10,
            ts_ms: Some((TIED_TS_SECS + 10) * 1_000 + 123),
            request_id: "relational-list-request".to_owned(),
            event_id: Some(event_id.to_owned()),
            source_kind: Some("proxy".to_owned()),
            principal_id: Some(principal_id.to_owned()),
            status: 206,
            duration_ms: 41,
            auth_ms: Some(42),
            connection_reused: Some(true),
            cost_usd_micros: Some(43),
            request_body_first_chunk_ms: Some(0.125),
            request_body_receive_ms: None,
            request_body_wait_ms: Some(0.0),
            request_body_process_ms: Some(0.25),
            request_body_chunk_count: Some(0),
            response_body_wait_ms: Some(0.5),
            response_body_process_ms: Some(0.0),
            response_body_downstream_poll_gap_ms: Some(0.75),
            retry_overhead_ms: Some(1.25),
            ..Default::default()
        })
        .await?;

    sqlx::query("UPDATE request_events_v1 SET request_id = '' WHERE event_id = $1")
        .bind(event_id)
        .execute(storage.pool())
        .await?;

    let query = || RequestEventListQuery {
        since_unix_secs: TIED_TS_SECS,
        until_unix_secs: TIED_TS_SECS + 20,
        until_ts_ms: None,
        until_event_id: None,
        limit: 10,
        filters: RequestEventStreamFilters {
            principal_id: Some(principal_id.to_owned()),
            ..Default::default()
        },
        source_kind: Some("all".to_owned()),
        ..Default::default()
    };

    let page = storage.list_request_events(&query()).await?;
    ensure!(page.len() == 1, "missing-request-id page was {page:?}");
    let item = &page[0];
    ensure!(
        item.request_id.is_empty()
            && item.duration_ms == 41
            && item.auth_ms == Some(42)
            && item.connection_reused == Some(true)
            && item.cost_usd_micros == Some(43)
            && item.request_body_first_chunk_ms == Some(0.125)
            && item.request_body_receive_ms.is_none()
            && item.request_body_wait_ms == Some(0.0)
            && item.request_body_process_ms == Some(0.25)
            && item.request_body_chunk_count == Some(0)
            && item.response_body_wait_ms == Some(0.5)
            && item.response_body_process_ms == Some(0.0)
            && item.response_body_downstream_poll_gap_ms == Some(0.75)
            && item.retry_overhead_ms == Some(1.25),
        "relational list projection changed unexpectedly: {item:?}"
    );
    let detail = storage
        .get_request_event(event_id)
        .await?
        .context("missing-request-id detail")?;
    ensure!(
        detail.request_id.is_empty()
            && detail.duration_ms == item.duration_ms
            && detail.auth_ms == item.auth_ms
            && detail.connection_reused == item.connection_reused
            && detail.cost_usd_micros == item.cost_usd_micros
            && detail.request_body_first_chunk_ms == item.request_body_first_chunk_ms
            && detail.request_body_receive_ms == item.request_body_receive_ms
            && detail.request_body_wait_ms == item.request_body_wait_ms
            && detail.request_body_process_ms == item.request_body_process_ms
            && detail.request_body_chunk_count == item.request_body_chunk_count
            && detail.response_body_wait_ms == item.response_body_wait_ms
            && detail.response_body_process_ms == item.response_body_process_ms
            && detail.response_body_downstream_poll_gap_ms
                == item.response_body_downstream_poll_gap_ms
            && detail.retry_overhead_ms == item.retry_overhead_ms,
        "list/detail relational projection diverged: item={item:?} detail={detail:?}"
    );
    sqlx::query("UPDATE request_events_v1 SET request_body_chunk_count = NULL WHERE event_id = $1")
        .bind(event_id)
        .execute(storage.pool())
        .await?;
    let page = storage.list_request_events(&query()).await?;
    ensure!(
        page.len() == 1
            && page[0].request_body_chunk_count.is_none()
            && page[0].request_body_wait_ms == Some(0.0),
        "NULL count or zero timing lost: {page:?}"
    );
    sqlx::query("UPDATE request_events_v1 SET request_body_chunk_count = -1 WHERE event_id = $1")
        .bind(event_id)
        .execute(storage.pool())
        .await?;
    ensure!(
        storage.list_request_events(&query()).await.is_err(),
        "negative chunk count decoded"
    );
    ensure!(
        storage.get_request_event(event_id).await.is_err(),
        "negative detail chunk count decoded"
    );
    sqlx::query("UPDATE request_events_v1 SET request_body_chunk_count = NULL, duration_ms = 0 WHERE event_id = $1")
        .bind(event_id).execute(storage.pool()).await?;
    let page = storage.list_request_events(&query()).await?;
    ensure!(
        page.len() == 1 && page[0].duration_ms == 0,
        "zero duration was lost: {page:?}"
    );
    sqlx::query("UPDATE request_events_v1 SET duration_ms = -1 WHERE event_id = $1")
        .bind(event_id)
        .execute(storage.pool())
        .await?;
    ensure!(
        storage.list_request_events(&query()).await.is_err(),
        "negative duration decoded"
    );
    ensure!(
        storage.get_request_event(event_id).await.is_err(),
        "negative detail duration decoded"
    );
    sqlx::query(
        "UPDATE request_events_v1 SET duration_ms = 41, list_status = NULL WHERE event_id = $1",
    )
    .bind(event_id)
    .execute(storage.pool())
    .await?;
    ensure!(
        matches!(
            storage.list_request_events(&query()).await,
            Err(cc_lb_storage_api::StorageError::Corrupted { .. })
        ),
        "missing status must be corrupted"
    );
    Ok(())
}

async fn assert_cursor_pages(storage: &PostgresStorage, expected_keys: &[String]) -> Result<()> {
    let mut cursor_ts_ms = None;
    let mut cursor_event_key = None;
    let mut actual_keys = Vec::new();
    let mut seen = HashSet::new();
    let mut previous: Option<(u64, String)> = None;

    loop {
        let page = storage
            .list_request_events(&RequestEventListQuery {
                since_unix_secs: BASE_TS_SECS,
                until_unix_secs: TIED_TS_SECS + 1,
                until_ts_ms: cursor_ts_ms,
                until_event_id: cursor_event_key.clone(),
                limit: PAGE_LIMIT,
                filters: RequestEventStreamFilters::default(),
                source_kind: Some("all".to_owned()),
                ..Default::default()
            })
            .await?;
        if page.is_empty() {
            break;
        }
        ensure!(page.len() <= PAGE_LIMIT, "page exceeded requested limit");

        for event in &page {
            let ts_ms = event
                .ts_ms
                .unwrap_or_else(|| event.ts.saturating_mul(1_000));
            let event_key = event
                .event_id
                .clone()
                .unwrap_or_else(|| event.request_id.clone());
            ensure!(
                seen.insert(event_key.clone()),
                "duplicate event key {event_key}"
            );
            if let Some((previous_ts_ms, previous_key)) = previous.as_ref() {
                ensure!(
                    (*previous_ts_ms, previous_key.as_str()) > (ts_ms, event_key.as_str()),
                    "page order was not strictly descending: previous=({previous_ts_ms}, {previous_key}) current=({ts_ms}, {event_key})"
                );
            }
            previous = Some((ts_ms, event_key.clone()));
            actual_keys.push(event_key);
        }

        let last = page.last().context("non-empty page has no last row")?;
        cursor_ts_ms = Some(last.ts_ms.unwrap_or_else(|| last.ts.saturating_mul(1_000)));
        cursor_event_key = Some(
            last.event_id
                .clone()
                .unwrap_or_else(|| last.request_id.clone()),
        );
    }

    ensure!(
        actual_keys == expected_keys,
        "cursor pages had gaps, duplicates, or wrong order: actual={actual_keys:?} expected={expected_keys:?}"
    );
    Ok(())
}

async fn assert_order_index_is_usable(pool: &PgPool) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(&mut *tx)
        .await?;
    let since = DateTime::<Utc>::from_timestamp(BASE_TS_SECS as i64, 0)
        .context("invalid timestamp seconds")?;
    let plan = sqlx::query_scalar::<_, String>(
        "EXPLAIN (COSTS OFF) \
         SELECT list_ts_ms, list_event_key \
         FROM request_events_v1 \
         WHERE ts >= $1 \
           AND (source_kind IS NULL OR source_kind <> 'renewal') \
         ORDER BY list_ts_ms DESC, list_event_key DESC \
         LIMIT $2",
    )
    .bind(since)
    .bind(PAGE_LIMIT as i64)
    .fetch_all(&mut *tx)
    .await?;
    let principal_plan = sqlx::query_scalar::<_, String>(
        "EXPLAIN (COSTS OFF) \
         SELECT list_ts_ms, list_event_key \
         FROM request_events_v1 \
         WHERE ts >= $1 \
           AND principal_id = $2 \
           AND (source_kind IS NULL OR source_kind <> 'renewal') \
           AND (list_ts_ms < $3 \
                OR (list_ts_ms = $3 AND list_event_key < $4)) \
         ORDER BY list_ts_ms DESC, list_event_key DESC \
         LIMIT $5",
    )
    .bind(since)
    .bind("cursor-principal")
    .bind(TIED_TS_MS as i64)
    .bind("cursor-event-03")
    .bind(PAGE_LIMIT as i64)
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query("SET LOCAL enable_seqscan = on")
        .execute(&mut *tx)
        .await?;
    let cursor_plan = sqlx::query_scalar::<_, String>(AssertSqlSafe(format!(
        "EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF) {LIVE_CURSOR_SQL}"
    )))
    .bind(i64::MAX)
    .fetch_all(&mut *tx)
    .await?;
    tx.rollback().await?;

    ensure!(
        plan.iter()
            .any(|line| line.contains("request_events_v1_list_order_idx")),
        "materialized request-event order index was not structurally usable: {plan:?}"
    );
    ensure!(
        principal_plan
            .iter()
            .any(|line| line.contains("request_events_v1_principal_list_order_idx")),
        "principal request-event list index was not structurally usable: {principal_plan:?}"
    );
    ensure!(
        cursor_plan
            .iter()
            .any(|line| { line.contains("Scan Backward using request_events_v1_pkey") }),
        "current request-event cursor must stop at the first visible row in descending seq order: {cursor_plan:?}"
    );
    ensure!(
        cursor_plan.iter().all(|line| !line.contains("Aggregate")),
        "current request-event cursor must not aggregate the full table: {cursor_plan:?}"
    );
    ensure!(
        cursor_plan
            .iter()
            .any(|line| line.contains("pg_lock_status") && line.contains("never executed")),
        "an idle live log must not read the lock table: {cursor_plan:?}"
    );
    Ok(())
}

/// Mirrors the SQLite histogram regression: the aggregate must count exactly
/// the rows the list returns for the same window, keep 4xx out of the error
/// lane, and zero-fill a continuous axis.
async fn assert_histogram_matches_list(storage: &PostgresStorage) -> Result<()> {
    let base = BASE_TS_SECS + 10_000;
    let rows: [(u64, u16, Option<&str>, Option<&str>); 6] = [
        (base, 200, None, None),
        (base + 10, 429, None, None),
        (base + 20, 503, Some("upstream_5xx"), None),
        (base + 30, 200, Some("upstream_stream_error"), None),
        (base + 40, 200, None, Some("renewal")),
        (base + 180, 200, None, None),
    ];
    for (index, (ts, status, error_code, source_kind)) in rows.iter().enumerate() {
        storage
            .append_request_event(&RequestEvent {
                ts: *ts,
                ts_ms: Some(ts * 1_000 + 500),
                request_id: format!("req-pg-histogram-{index}"),
                event_id: Some(format!("0193a7b8-1234-7e2f-9012-pghist{index:06}")),
                principal_id: Some("principal-pg-histogram".to_owned()),
                model: Some("claude-sonnet-4-5".to_owned()),
                status: *status,
                error_code: error_code.map(str::to_owned),
                source_kind: source_kind.map(str::to_owned),
                duration_ms: 10,
                ..Default::default()
            })
            .await?;
    }

    let window_end = base + 180;
    let filters = RequestEventStreamFilters {
        principal_id: Some("principal-pg-histogram".to_owned()),
        ..Default::default()
    };
    let buckets = storage
        .request_event_histogram(&RequestEventHistogramQuery {
            since_unix_secs: base,
            until_unix_secs: window_end,
            bucket_ms: 60_000,
            bucket_count: 4,
            filters: filters.clone(),
            source_kind: None,
        })
        .await?;
    ensure!(buckets.len() == 4, "zero-filled buckets are never omitted");
    for (index, bucket) in buckets.iter().enumerate() {
        ensure!(
            bucket.bucket_start_unix_secs == base + (index as u64) * 60,
            "bucket axis is continuous: {bucket:?}"
        );
    }
    ensure!(
        buckets[0].error_count == 2,
        "error_count is 5xx plus 2xx semantic failures, never 4xx: {:?}",
        buckets[0]
    );
    ensure!(
        buckets[1].total_count == 0 && buckets[2].total_count == 0,
        "empty buckets are reported as zero"
    );
    ensure!(
        buckets[3].total_count == 1,
        "an event in the final second of the window is kept"
    );

    let listed = storage
        .list_request_events(&RequestEventListQuery {
            since_unix_secs: base,
            until_unix_secs: window_end,
            limit: 100,
            filters,
            ..Default::default()
        })
        .await?;
    let histogram_total: u64 = buckets.iter().map(|bucket| bucket.total_count).sum();
    ensure!(
        histogram_total == listed.len() as u64,
        "histogram total {histogram_total} must equal the list count {}",
        listed.len()
    );

    // The `ts` predicate alone cannot seek, so the aggregate carries a widened
    // `list_ts_ms` bound. Confirm the planner can actually use it as a range.
    let mut tx = storage.pool().begin().await?;
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(&mut *tx)
        .await?;
    let plan = sqlx::query_scalar::<_, String>(
        "EXPLAIN (COSTS OFF) \
         SELECT LEAST(GREATEST((list_ts_ms - $1) / $2, 0), $3)::bigint AS bucket_index, \
                COUNT(*) \
         FROM request_events_v1 \
         WHERE ts >= $4 AND ts <= $5 AND list_ts_ms >= $6 AND list_ts_ms < $7 \
         GROUP BY bucket_index",
    )
    .bind((base * 1_000) as i64)
    .bind(60_000_i64)
    .bind(3_i64)
    .bind(DateTime::<Utc>::from_timestamp(base as i64, 0).context("invalid since")?)
    .bind(DateTime::<Utc>::from_timestamp(window_end as i64, 0).context("invalid until")?)
    .bind((base * 1_000 - 60_000) as i64)
    .bind(((window_end + 1) * 1_000 + 60_000) as i64)
    .fetch_all(&mut *tx)
    .await?;
    tx.rollback().await?;
    ensure!(
        plan.iter().any(|line| line.contains("Index")),
        "histogram aggregate must be able to use a list_ts_ms index: {plan:?}"
    );
    Ok(())
}

/// Mirrors the SQLite event-kind regression: `source_kind = 'renewal'` wins
/// over the materialized `event_kind`, historical NULL rows classify as
/// `unclassified`, an explicit `event_kind` filter bypasses only the implicit
/// renewal exclusion, and an explicit `source_kind` stays conjunctive. New
/// writes materialize `event_kind`; rows written without one stay NULL and
/// are never backfilled.
async fn assert_event_kind_filters(pool: &PgPool) -> Result<()> {
    let storage = PostgresStorage::new(pool.clone(), Arc::new(cc_lb_clock::SystemClock));
    storage.initialize().await?;

    let base = BASE_TS_SECS + 20_000;
    let principal = "principal-pg-event-kind";
    let rows: [(&str, Option<RequestEventKind>, Option<&str>); 5] = [
        ("ek-messages", Some(RequestEventKind::Messages), None),
        ("ek-count-tokens", Some(RequestEventKind::CountTokens), None),
        ("ek-historical", None, None),
        ("ek-renewal", None, Some("renewal")),
        (
            "ek-renewal-typed",
            Some(RequestEventKind::Files),
            Some("renewal"),
        ),
    ];
    for (index, (request_id, event_kind, source_kind)) in rows.iter().enumerate() {
        storage
            .append_request_event(&RequestEvent {
                ts: base + index as u64,
                ts_ms: Some((base + index as u64) * 1_000 + 500),
                request_id: (*request_id).to_owned(),
                event_id: Some(format!("0193a7b8-1234-7e2f-9012-pgek{index:07}")),
                principal_id: Some(principal.to_owned()),
                model: Some("claude-sonnet-4-5".to_owned()),
                status: 200,
                duration_ms: 10,
                event_kind: *event_kind,
                source_kind: source_kind.map(str::to_owned),
                ..Default::default()
            })
            .await?;
    }

    let materialized = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT event_id, event_kind FROM request_events_v1 \
         WHERE principal_id = $1",
    )
    .bind(principal)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect::<BTreeMap<_, _>>();

    // Borrow so the `async move` closures below capture a Copy reference and
    // stay callable for every assertion.
    let storage = &storage;
    ensure!(
        materialized.len() == 5,
        "expected five materialized event rows: {materialized:?}"
    );
    for (index, (request_id, event_kind, _)) in rows.iter().enumerate() {
        let event_id = format!("0193a7b8-1234-7e2f-9012-pgek{index:07}");
        ensure!(
            materialized.get(&event_id).map(Option::as_deref)
                == Some(event_kind.map(RequestEventKind::as_str)),
            "row {request_id} materialized event_kind {:?}, expected {event_kind:?}",
            materialized.get(&event_id)
        );
    }

    let list_ids = |event_kind: Option<RequestEventKind>, source_kind: Option<&str>| {
        // Own the filter before the async block so the returned future does
        // not borrow the per-call `&str` argument.
        let source_kind = source_kind.map(str::to_owned);
        async move {
            let page = storage
                .list_request_events(&RequestEventListQuery {
                    since_unix_secs: base,
                    until_unix_secs: base + 4,
                    limit: 100,
                    filters: RequestEventStreamFilters {
                        principal_id: Some(principal.to_owned()),
                        event_kinds: event_kind.map(|kind| vec![kind]),
                        ..Default::default()
                    },
                    source_kind,
                    ..Default::default()
                })
                .await?;
            let mut ids = page
                .into_iter()
                .map(|item| item.request_id)
                .collect::<Vec<_>>();
            ids.sort();
            Ok::<_, anyhow::Error>(ids)
        }
    };

    // No event_kind param: the pre-existing default exclusion still applies.
    ensure!(
        list_ids(None, None).await? == ["ek-count-tokens", "ek-historical", "ek-messages"],
        "default list must keep excluding renewals"
    );
    ensure!(
        list_ids(None, Some("all")).await?
            == [
                "ek-count-tokens",
                "ek-historical",
                "ek-messages",
                "ek-renewal",
                "ek-renewal-typed"
            ],
        "source_kind=all must keep returning every row"
    );
    ensure!(
        list_ids(None, Some("renewal")).await? == ["ek-renewal", "ek-renewal-typed"],
        "explicit source_kind=renewal must keep working"
    );

    // Explicit event_kind bypasses only the implicit exclusion and matches the
    // effective kind: renewal source wins over a stored kind, NULL reads as
    // unclassified.
    ensure!(
        list_ids(Some(RequestEventKind::Messages), None).await? == ["ek-messages"],
        "event_kind=messages must match only the messages row"
    );
    ensure!(
        list_ids(Some(RequestEventKind::Unclassified), None).await? == ["ek-historical"],
        "event_kind=unclassified must match the historical NULL row"
    );
    ensure!(
        list_ids(Some(RequestEventKind::Renewal), None).await?
            == ["ek-renewal", "ek-renewal-typed"],
        "event_kind=renewal must match renewal sources even with a stored kind"
    );
    ensure!(
        list_ids(Some(RequestEventKind::Files), None)
            .await?
            .is_empty(),
        "a stored files kind under a renewal source must not match files"
    );
    ensure!(
        list_ids(Some(RequestEventKind::Messages), Some("all")).await? == ["ek-messages"],
        "source_kind=all must stay conjunctive with event_kind"
    );
    ensure!(
        list_ids(Some(RequestEventKind::Messages), Some("renewal"))
            .await?
            .is_empty(),
        "explicit source_kind must stay conjunctive with event_kind"
    );

    // The histogram applies the same effective-kind predicate.
    let histogram_total = |event_kind: Option<RequestEventKind>, source_kind: Option<&str>| {
        let source_kind = source_kind.map(str::to_owned);
        async move {
            let buckets = storage
                .request_event_histogram(&RequestEventHistogramQuery {
                    since_unix_secs: base,
                    until_unix_secs: base + 4,
                    bucket_ms: 60_000,
                    bucket_count: 1,
                    filters: RequestEventStreamFilters {
                        principal_id: Some(principal.to_owned()),
                        event_kinds: event_kind.map(|kind| vec![kind]),
                        ..Default::default()
                    },
                    source_kind,
                })
                .await?;
            Ok::<_, anyhow::Error>(buckets.iter().map(|bucket| bucket.total_count).sum::<u64>())
        }
    };
    ensure!(
        histogram_total(None, None).await? == 3,
        "default histogram must keep excluding renewals"
    );
    ensure!(
        histogram_total(Some(RequestEventKind::Renewal), None).await? == 2,
        "histogram event_kind=renewal must match both renewal sources"
    );
    ensure!(
        histogram_total(Some(RequestEventKind::Unclassified), None).await? == 1,
        "histogram event_kind=unclassified must match the historical row"
    );

    // The delta/cursor path applies the same effective-kind filter.
    let until_cursor = storage.current_request_event_cursor().await?;
    let delta_ids = |event_kind: Option<RequestEventKind>| async move {
        let events = storage
            .query_request_events_between_cursors(
                0,
                until_cursor,
                500,
                &RequestEventStreamFilters {
                    event_kinds: event_kind.map(|kind| vec![kind]),
                    ..Default::default()
                },
            )
            .await?;
        let mut ids = events
            .into_iter()
            .map(|(_, event)| event.request_id)
            .collect::<Vec<_>>();
        ids.sort();
        Ok::<_, anyhow::Error>(ids)
    };
    ensure!(
        delta_ids(Some(RequestEventKind::Messages)).await? == ["ek-messages"],
        "delta event_kind=messages must match only the messages row"
    );
    ensure!(
        delta_ids(Some(RequestEventKind::Renewal)).await? == ["ek-renewal", "ek-renewal-typed"],
        "delta event_kind=renewal must match both renewal sources"
    );
    ensure!(
        delta_ids(Some(RequestEventKind::Unclassified)).await? == ["ek-historical"],
        "delta event_kind=unclassified must match the historical row"
    );

    // Payload reads surface the raw kind: stored on new writes, absent on
    // historical rows, never synthesized.
    let events = storage
        .query_request_events_between_cursors(
            0,
            until_cursor,
            500,
            &RequestEventStreamFilters::default(),
        )
        .await?;
    let kinds = events
        .into_iter()
        .map(|(_, event)| (event.request_id.clone(), event.event_kind))
        .collect::<BTreeMap<_, _>>();
    ensure!(
        kinds.get("ek-messages") == Some(&Some(RequestEventKind::Messages)),
        "relational read lost the stored event_kind: {kinds:?}"
    );
    ensure!(
        kinds.get("ek-historical") == Some(&None),
        "historical row gained a synthesized event_kind: {kinds:?}"
    );
    ensure!(
        kinds.get("ek-renewal-typed") == Some(&Some(RequestEventKind::Files)),
        "renewal source must not rewrite the stored event_kind: {kinds:?}"
    );
    Ok(())
}

struct Fixture {
    isolated: crate::pg_test_support::IsolatedPg,
    pool: PgPool,
}

impl Fixture {
    async fn create(url: &str) -> Result<Self> {
        let isolated = crate::pg_test_support::IsolatedPg::create_templated(url).await?;
        match isolated.pool(4).await {
            Ok(pool) => Ok(Self { isolated, pool }),
            Err(error) => {
                let _ = isolated.drop().await;
                Err(error)
            }
        }
    }

    async fn drop_schema(self) -> Result<()> {
        self.pool.close().await;
        self.isolated.drop().await
    }
}

/// Drops the pools before their databases.
async fn drop_databases(
    databases: [(crate::pg_test_support::IsolatedPg, PgPool); 2],
) -> Result<()> {
    for (database, pool) in databases {
        pool.close().await;
        database.drop().await?;
    }
    Ok(())
}

async fn migrated_and_foreign() -> Result<
    Option<(
        PostgresStorage,
        [(crate::pg_test_support::IsolatedPg, PgPool); 2],
    )>,
> {
    let Some(url) = postgres_url() else {
        return Ok(None);
    };
    let mine = crate::pg_test_support::IsolatedPg::create_empty(&url).await?;
    let other = crate::pg_test_support::IsolatedPg::create_empty(&url).await?;
    let (pool, foreign) = (mine.pool(20).await?, other.pool(4).await?);
    let storage = PostgresStorage::new(pool.clone(), Arc::new(cc_lb_clock::SystemClock));
    storage.initialize().await?;
    // Finish the initial reconciliation so only new events matter below.
    for _ in 0..4 {
        storage.rollup_usage_once().await?;
    }
    Ok(Some((storage, [(mine, pool), (other, foreign)])))
}

fn horizon_event(id: &str) -> RequestEvent {
    RequestEvent {
        ts: BASE_TS_SECS,
        ts_ms: Some(BASE_TS_SECS * 1_000),
        request_id: id.to_owned(),
        event_id: Some(id.to_owned()),
        status: 200,
        model: Some("claude-sonnet-4-5".to_owned()),
        ..Default::default()
    }
}

/// Starts and ends transactions in the other database until stopped.
fn churn_foreign_xids(
    pool: &PgPool,
    stop: &Arc<std::sync::atomic::AtomicBool>,
) -> Vec<tokio::task::JoinHandle<Result<()>>> {
    (0..3)
        .map(|_| {
            let (pool, stop) = (pool.clone(), stop.clone());
            tokio::spawn(async move {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let mut tx = pool.begin().await?;
                    sqlx::query("SELECT pg_current_xact_id()")
                        .execute(&mut *tx)
                        .await?;
                    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                    tx.commit().await?;
                }
                Ok(())
            })
        })
        .collect()
}

#[tokio::test]
async fn transactions_in_other_databases_do_not_hold_back_events() -> Result<()> {
    use std::time::Duration;
    let Some((storage, databases)) = migrated_and_foreign().await? else {
        return Ok(());
    };
    let (pool, foreign) = (&databases[0].1, &databases[1].1);
    let mut held = foreign.begin().await?;
    sqlx::query("SELECT pg_current_xact_id()")
        .execute(&mut *held)
        .await?;

    let first = storage
        .append_request_event(&horizon_event("first"))
        .await?;
    ensure!(
        storage
            .request_event_stable_seq_ceiling(Duration::from_secs(10))
            .await?
            == first
    );
    ensure!(storage.current_request_event_cursor().await? == first);
    let page = storage
        .query_request_events_between_cursors(0, first, 10, &Default::default())
        .await?;
    ensure!(page.len() == 1);
    ensure!(storage.rollup_usage_once().await?.processed_events == 1);

    // A writer in this database still blocks while the foreign one is older. It
    // takes its xid before inserting, as v2.2.1 does.
    let mut late = pool.begin().await?;
    sqlx::query("SELECT pg_current_xact_id()")
        .execute(&mut *late)
        .await?;
    let second = storage
        .append_request_event(&horizon_event("second"))
        .await?;
    ensure!(
        storage
            .request_event_stable_seq_ceiling(Duration::from_millis(300))
            .await
            .is_err()
    );
    ensure!(storage.rollup_usage_once().await?.processed_events == 0);
    sqlx::query(
        "INSERT INTO request_events_v1 (request_id, event_id, ts, list_ts_ms, list_status, duration_ms) \
         VALUES ('late', 'late', to_timestamp(1), 1000, 200, 1)",
    )
    .execute(&mut *late)
    .await?;
    late.commit().await?;
    let ceiling = storage
        .request_event_stable_seq_ceiling(Duration::from_secs(10))
        .await?;
    ensure!(ceiling > second);
    let page = storage
        .query_request_events_between_cursors(first, ceiling, 10, &Default::default())
        .await?;
    ensure!(page.len() == 2);
    ensure!(storage.rollup_usage_once().await?.processed_events == 2);
    held.rollback().await?;
    drop_databases(databases).await
}

#[tokio::test]
async fn prepared_transactions_in_other_databases_do_not_hold_back_rollups() -> Result<()> {
    let Some((storage, databases)) = migrated_and_foreign().await? else {
        return Ok(());
    };
    let foreign = &databases[1].1;
    let slots: i32 = sqlx::query_scalar("SELECT current_setting('max_prepared_transactions')::int")
        .fetch_one(foreign)
        .await?;
    if slots == 0 {
        eprintln!("skipped: the server sets max_prepared_transactions = 0");
        return drop_databases(databases).await;
    }
    let mut held = foreign.acquire().await?;
    sqlx::query("BEGIN").execute(&mut *held).await?;
    sqlx::query("SELECT pg_current_xact_id()")
        .execute(&mut *held)
        .await?;
    let gid = Uuid::new_v4();
    sqlx::query(AssertSqlSafe(format!("PREPARE TRANSACTION '{gid}'")))
        .execute(&mut *held)
        .await?;
    storage
        .append_request_event(&horizon_event("prepared"))
        .await?;
    let ceiling = storage
        .request_event_stable_seq_ceiling(std::time::Duration::from_secs(10))
        .await;
    let rolled = storage.rollup_usage_once().await;
    sqlx::query(AssertSqlSafe(format!("ROLLBACK PREPARED '{gid}'")))
        .execute(&mut *held)
        .await?;
    drop(held);
    ceiling?;
    ensure!(rolled?.processed_events == 1);
    drop_databases(databases).await
}

/// A foreign transaction stays oldest for the whole run, so the horizon is the
/// oldest running writer here rather than the snapshot xmin.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rollups_and_live_log_include_every_event_from_concurrent_writers() -> Result<()> {
    use std::time::Duration;
    const WRITERS: u64 = 12;
    const EVENTS: u64 = 60;
    let Some((storage, databases)) = migrated_and_foreign().await? else {
        return Ok(());
    };
    let (pool, foreign) = (&databases[0].1, &databases[1].1);
    let mut held = foreign.begin().await?;
    sqlx::query("SELECT pg_current_xact_id()")
        .execute(&mut *held)
        .await?;
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let churn = churn_foreign_xids(foreign, &stop);
    let writers: Vec<tokio::task::JoinHandle<Result<()>>> = (0..WRITERS)
        .map(|writer| {
            let pool = pool.clone();
            tokio::spawn(async move {
                for event in 0..EVENTS {
                    let mut tx = pool.begin().await?;
                    // Half take the xid first, as v2.2.1 does.
                    if (writer + event) % 2 == 0 {
                        sqlx::query("SELECT pg_current_xact_id()")
                            .execute(&mut *tx)
                            .await?;
                        tokio::time::sleep(Duration::from_millis((writer * 7 + event * 13) % 19))
                            .await;
                    }
                    sqlx::query(
                        "INSERT INTO request_events_v1 \
                         (request_id, event_id, ts, list_ts_ms, list_status, duration_ms, model) \
                         VALUES ($1, $1, to_timestamp(1800000000), 1800000000000, 200, 1, 'm')",
                    )
                    .bind(format!("w{writer}-{event}"))
                    .execute(&mut *tx)
                    .await?;
                    tokio::time::sleep(Duration::from_millis((writer * 11 + event * 5) % 23)).await;
                    tx.commit().await?;
                }
                Ok(())
            })
        })
        .collect();
    let mut rolled = 0;
    let start = storage.current_request_event_cursor().await?;
    let (mut bookmark, mut live) = (start, Vec::new());
    while writers.iter().any(|task| !task.is_finished()) {
        rolled += storage.rollup_usage_once().await?.processed_events;
        let cursor = storage.current_request_event_cursor().await?;
        live.extend(seqs_between(&storage, bookmark, cursor).await?);
        bookmark = cursor;
        tokio::time::sleep(Duration::from_millis(3)).await;
    }
    for task in writers {
        task.await??;
    }
    ensure!(rolled > 0, "no rollup ran alongside the writers");
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for task in churn {
        task.await??;
    }
    storage
        .request_event_stable_seq_ceiling(Duration::from_secs(10))
        .await?;
    for _ in 0..5 {
        rolled += storage.rollup_usage_once().await?.processed_events;
    }
    let cursor = storage.current_request_event_cursor().await?;
    ensure!(
        !live.is_empty(),
        "the live log read nothing alongside the writers"
    );
    live.extend(seqs_between(&storage, bookmark, cursor).await?);
    let stored: Vec<i64> =
        sqlx::query_scalar("SELECT seq FROM request_events_v1 WHERE seq > $1 ORDER BY seq")
            .bind(i64::try_from(start)?)
            .fetch_all(pool)
            .await?;
    ensure!(
        live.iter()
            .copied()
            .eq(stored.into_iter().map(i64::unsigned_abs)),
        "the live log returned {} events",
        live.len()
    );
    held.rollback().await?;
    ensure!(rolled == WRITERS * EVENTS, "rolled up {rolled} events");
    drop_databases(databases).await
}

/// Opens a transaction that inserts an event and stays open. With `xid_first`
/// it takes its xid in a separate round trip, as v2.2.1 does.
async fn open_writer(
    pool: &PgPool,
    id: &str,
    xid_first: bool,
) -> Result<(sqlx::Transaction<'static, sqlx::Postgres>, u64)> {
    let mut tx = pool.begin().await?;
    if xid_first {
        sqlx::query("SELECT pg_current_xact_id()")
            .execute(&mut *tx)
            .await?;
    }
    let seq = insert_raw_event(&mut tx, id).await?;
    Ok((tx, seq))
}

async fn insert_raw_event(tx: &mut sqlx::PgConnection, id: &str) -> Result<u64> {
    let seq: i64 = sqlx::query_scalar(
        "INSERT INTO request_events_v1 (request_id, event_id, ts, list_ts_ms, list_status, duration_ms) \
         VALUES ($1, $1, to_timestamp(1800000000), 1800000000000, 200, 1) RETURNING seq",
    )
    .bind(id)
    .fetch_one(tx)
    .await?;
    Ok(u64::try_from(seq)?)
}

async fn seqs_between(storage: &PostgresStorage, after: u64, until: u64) -> Result<Vec<u64>> {
    Ok(storage
        .query_request_events_between_cursors(after, until, 500, &Default::default())
        .await?
        .into_iter()
        .map(|(seq, _)| seq)
        .collect())
}

#[tokio::test]
async fn cursor_waits_for_a_lower_seq_that_commits_late() -> Result<()> {
    for (xid_first, commit) in [(false, true), (true, true), (false, false)] {
        let Some((storage, databases)) = migrated_and_foreign().await? else {
            return Ok(());
        };
        let pool = &databases[0].1;
        let start = storage.current_request_event_cursor().await?;

        // `early` has the lower xid but inserts last.
        let mut early = pool.begin().await?;
        sqlx::query("SELECT pg_current_xact_id()")
            .execute(&mut *early)
            .await?;
        let (late, low) = open_writer(pool, "low", xid_first).await?;
        let high = insert_raw_event(&mut early, "high").await?;
        early.commit().await?;
        ensure!(low < high);

        for _ in 0..3 {
            let cursor = storage.current_request_event_cursor().await?;
            ensure!(cursor < low, "cursor {cursor} passed open seq {low}");
        }
        let expected = if commit {
            late.commit().await?;
            vec![low, high]
        } else {
            late.rollback().await?;
            vec![high]
        };
        ensure!(storage.current_request_event_cursor().await? == high);
        ensure!(seqs_between(&storage, start, high).await? == expected);
        drop_databases(databases).await?;
    }
    Ok(())
}

#[tokio::test]
async fn overlapping_writers_do_not_starve_the_cursor() -> Result<()> {
    let Some((storage, databases)) = migrated_and_foreign().await? else {
        return Ok(());
    };
    let pool = &databases[0].1;
    storage.current_request_event_cursor().await?;
    let (first, _) = open_writer(pool, "first", false).await?;
    let published = storage.append_request_event(&horizon_event("a")).await?;
    ensure!(storage.current_request_event_cursor().await? < published);

    // `second` opens before `first` ends, so a writer is active at every read.
    let (second, second_seq) = open_writer(pool, "second", false).await?;
    first.commit().await?;
    ensure!(storage.current_request_event_cursor().await? == published);
    let last = storage.append_request_event(&horizon_event("b")).await?;
    ensure!(storage.current_request_event_cursor().await? < second_seq);
    second.commit().await?;
    ensure!(storage.current_request_event_cursor().await? == last);
    drop_databases(databases).await
}

#[tokio::test]
async fn unrelated_transactions_do_not_hold_back_the_live_log() -> Result<()> {
    let Some((storage, databases)) = migrated_and_foreign().await? else {
        return Ok(());
    };
    let start = storage.current_request_event_cursor().await?;
    let mut unrelated = databases[0].1.begin().await?;
    sqlx::query("SELECT pg_current_xact_id()")
        .execute(&mut *unrelated)
        .await?;
    let seq = storage
        .append_request_event(&horizon_event("visible"))
        .await?;
    ensure!(storage.current_request_event_cursor().await? == seq);
    ensure!(seqs_between(&storage, start, seq).await? == [seq]);
    unrelated.rollback().await?;
    drop_databases(databases).await
}

/// Databases cloned from one template share relation OIDs.
#[tokio::test]
async fn writers_in_a_cloned_database_do_not_hold_back_the_cursor() -> Result<()> {
    let Some((_, databases)) = migrated_and_foreign().await? else {
        return Ok(());
    };
    let (pool, other) = (&databases[0].1, &databases[1].1);
    let source: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(pool)
        .await?;
    let clone = format!("cc_lb_clone_{}", Uuid::new_v4().simple());
    // A template must have no other sessions.
    pool.close().await;
    sqlx::query(AssertSqlSafe(format!(
        r#"CREATE DATABASE "{clone}" TEMPLATE "{source}""#
    )))
    .execute(other)
    .await?;
    let original = databases[0].0.pool(4).await?;
    let cloned = PgPool::connect_with(databases[0].0.connect_options().database(&clone)).await?;
    let oid = "SELECT 'request_events_v1'::regclass::oid::bigint";
    ensure!(
        sqlx::query_scalar::<_, i64>(oid)
            .fetch_one(&original)
            .await?
            == sqlx::query_scalar::<_, i64>(oid).fetch_one(&cloned).await?
    );
    let storage = PostgresStorage::new(original.clone(), Arc::new(cc_lb_clock::SystemClock));
    // Settled first, so the startup wait cannot hide a blocked cursor.
    storage.current_request_event_cursor().await?;
    let (held, _) = open_writer(&cloned, "clone", false).await?;
    let seq = storage.append_request_event(&horizon_event("mine")).await?;
    ensure!(storage.current_request_event_cursor().await? == seq);
    held.rollback().await?;
    cloned.close().await;
    original.close().await;
    sqlx::query(AssertSqlSafe(format!(r#"DROP DATABASE "{clone}""#)))
        .execute(other)
        .await?;
    drop_databases(databases).await
}

#[tokio::test]
async fn a_client_can_resume_on_a_replica_that_is_behind() -> Result<()> {
    let Some((ahead, databases)) = migrated_and_foreign().await? else {
        return Ok(());
    };
    let pool = &databases[0].1;
    let behind = PostgresStorage::new(pool.clone(), Arc::new(cc_lb_clock::SystemClock));
    let start = behind.current_request_event_cursor().await?;
    let seen = ahead.append_request_event(&horizon_event("seen")).await?;
    ensure!(ahead.current_request_event_cursor().await? == seen);

    let (writer, low) = open_writer(pool, "low", false).await?;
    let high = ahead.append_request_event(&horizon_event("high")).await?;
    ensure!(behind.current_request_event_cursor().await? == start);
    ensure!(seqs_between(&behind, seen, start).await?.is_empty());
    writer.commit().await?;
    ensure!(behind.current_request_event_cursor().await? == high);
    ensure!(seqs_between(&behind, seen, high).await? == [low, high]);
    drop_databases(databases).await
}

#[tokio::test]
async fn the_first_cursor_waits_for_open_writers_but_not_forever() -> Result<()> {
    let Some((storage, databases)) = migrated_and_foreign().await? else {
        return Ok(());
    };
    let pool = &databases[0].1;
    let start = || PostgresStorage::new(pool.clone(), Arc::new(cc_lb_clock::SystemClock));
    let (writer, low) = open_writer(pool, "low", false).await?;
    let high = storage.append_request_event(&horizon_event("high")).await?;

    // The writer never ends: startup must still finish.
    let stuck = start();
    let began = std::time::Instant::now();
    ensure!(stuck.current_request_event_cursor().await? == high);
    ensure!(began.elapsed() >= std::time::Duration::from_secs(4));

    // The writer ends: the first cursor covers its row.
    let waiting = start();
    let mut first = Box::pin(waiting.current_request_event_cursor());
    ensure!(
        tokio::time::timeout(std::time::Duration::from_millis(300), &mut first)
            .await
            .is_err()
    );
    writer.commit().await?;
    ensure!(first.await? == high);
    ensure!(seqs_between(&waiting, low - 1, high).await? == [low, high]);
    drop_databases(databases).await
}
