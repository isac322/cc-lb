//! P1-2 gate for migration 0137 and the kept `source_kind` index.
//!
//! `request_events_v1_lower_model_list_order_idx` (0105) and
//! `request_events_v1_source_kind_list_order_idx` (0100) are dropped only if
//! the planner never chooses them for a selective request-log filter. This
//! test decides that on synthetic, deployment-independent data: it seeds a
//! model/source mix, recreates each index with its original definition,
//! `EXPLAIN`s the production list and histogram SQL (built by the adapter's
//! own query builders, filters via `model_filter_like_patterns`) and records
//! whether any plan node references the index.
//!
//! Outcome A (planner never uses the index): the drop migration ships, the
//! constant below is `true`, and the test also proves the remaining plans
//! still avoid a sequential scan once the index is gone. This is the result
//! for `lower_model` (0137).
//! Outcome B (planner uses it for a selective case): no drop migration, the
//! constant is `false`, and the test keeps guarding that the index is present
//! and chosen. This is the result for `source_kind`: the planner chooses it
//! for list and histogram `source_kind` filters, so it stays on both backends.

use std::{collections::BTreeSet, fmt::Write as _, sync::Arc};

use anyhow::{Context, Result, ensure};
use cc_lb_storage_api::{
    MetaStore, RequestEventHistogramQuery, RequestEventKind, RequestEventListQuery,
    RequestEventStore, RequestEventStreamFilters, StatusClass,
};
use cc_lb_storage_postgres::{
    PostgresStorage,
    adapter::{
        background_index::{BACKGROUND_INDEXES, build},
        request_events::{explain_request_event_histogram, explain_request_event_list},
    },
};
use serde_json::Value;
use sqlx::{AssertSqlSafe, PgPool};

/// Outcome of the gate for 0137: `true` = Outcome A (index dropped).
const LOWER_MODEL_INDEX_DROPPED: bool = true;
/// Outcome of the gate for the `source_kind` index: `false` = Outcome B
/// (index kept on Postgres and SQLite).
const SOURCE_KIND_INDEX_DROPPED: bool = false;

const LOWER_MODEL_INDEX: &str = "request_events_v1_lower_model_list_order_idx";
const SOURCE_KIND_INDEX: &str = "request_events_v1_source_kind_list_order_idx";
/// Original definitions from 0105 and 0100.
const LOWER_MODEL_INDEX_DDL: &str = "CREATE INDEX IF NOT EXISTS \
     request_events_v1_lower_model_list_order_idx ON request_events_v1 \
     (lower(model) text_pattern_ops, list_ts_ms DESC, list_event_key DESC)";
const SOURCE_KIND_INDEX_DDL: &str = "CREATE INDEX IF NOT EXISTS \
     request_events_v1_source_kind_list_order_idx ON request_events_v1 \
     (source_kind, list_ts_ms DESC, list_event_key DESC)";

const ROWS: i64 = 200_000;
const SEED_BATCH_ROWS: i64 = 10_000;
const DAY_MS: u64 = 86_400_000;
const SPAN_DAYS: u64 = 90;
const BASE_MS: u64 = 1_790_000_000_000;

/// 200k rows, 211 distinct models over a uniform 90-day `list_ts_ms` span:
/// - 40% `claude-*` across eight families (`opus` cores ≈ 2%),
/// - 60% non-claude: `gpt-4o-*`, `llama-3-*`, `mistral-*`, `model-xxxx`,
///   `gemini-*` (≈ 1%) and exactly one `gpt-4o-mini-2024-07-18` (≈ 0.1%),
/// - `source_kind`: proxy ≈ 98%, renewal ≈ 1%, warmup ≈ 1%.
const SEED_SQL: &str = "\
INSERT INTO request_events_v1 \
    (ts, event_id, list_ts_ms, list_event_key, list_status, model, source_kind, event_kind, principal_id) \
SELECT to_timestamp(t.ts_ms / 1000.0), 'gate-' || g, t.ts_ms, 'gate-' || lpad(g::text, 7, '0'), \
       200, m.model, s.kind, CASE WHEN s.kind = 'renewal' THEN 'renewal' ELSE 'messages' END, \
       'gate-principal-' || (g % 50) \
FROM generate_series($4::bigint, $5::bigint) AS g \
CROSS JOIN LATERAL (SELECT $2::bigint + (g * $3::bigint / $1::bigint) AS ts_ms) AS t \
CROSS JOIN LATERAL (SELECT CASE \
    WHEN g % 1000 = 7 THEN 'gpt-4o-mini-2024-07-18' \
    WHEN g % 1000 < 20 THEN (ARRAY['claude-opus-4-1', 'claude-opus-4', 'claude-3-opus'])\
        [(1 + (g / 1000) % 3)::int] || '-2025' || lpad(((g / 3000) % 10)::text, 4, '0') \
    WHEN g % 1000 < 400 THEN (ARRAY['claude-sonnet-4-5', 'claude-3-5-haiku', 'claude-3-7-sonnet', \
        'claude-sonnet-4', 'claude-3-5-sonnet'])\
        [(1 + (g / 1000) % 5)::int] || '-2025' || lpad(((g / 5000) % 10)::text, 4, '0') \
    WHEN g % 1000 < 410 THEN 'gemini-' || ((g / 1000) % 10) || '-flash' \
    WHEN g % 1000 < 560 THEN 'gpt-4o-' || lpad(((g / 1000) % 30)::text, 2, '0') \
    WHEN g % 1000 < 710 THEN 'llama-3-' || ((g / 1000) % 30) || 'b' \
    WHEN g % 1000 < 850 THEN 'mistral-' || ((g / 1000) % 30) \
    ELSE 'model-' || lpad(((g / 1000) % 30)::text, 4, '0') \
    END AS model) AS m \
CROSS JOIN LATERAL (SELECT CASE (g * 7919) % 100 \
    WHEN 0 THEN 'renewal' WHEN 1 THEN 'warmup' ELSE 'proxy' END AS kind) AS s";

fn postgres_url() -> Option<String> {
    std::env::var("CI_POSTGRES_URL")
        .ok()
        .or_else(|| std::env::var("PG_URL").ok())
}

#[test]
fn request_event_filter_indexes_match_p1_2_gate_outcome() {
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
            let result = run_gate(&fixture.pool).await;
            fixture
                .drop_schema()
                .await
                .context("drop isolated filter-index plan schema")?;
            result
        })
        .expect("postgres request-event filter index P1-2 gate");
}

#[tokio::test]
async fn error_filters_use_the_error_order_index() -> Result<()> {
    let Some(url) = postgres_url() else {
        eprintln!("skip: isolated Postgres URL not set");
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let result = check_error_filters(&fixture.pool).await;
    fixture.drop_schema().await?;
    result
}

async fn check_error_filters(pool: &PgPool) -> Result<()> {
    let storage = PostgresStorage::new(pool.clone(), Arc::new(cc_lb_clock::SystemClock));
    storage.initialize().await?;
    for index in &BACKGROUND_INDEXES {
        ensure!(build(&pool.connect_options(), index).await?);
    }
    sqlx::query(
        "INSERT INTO request_events_v1 \
         (ts, event_id, list_ts_ms, list_event_key, list_status, error_code, event_kind) \
         SELECT to_timestamp(1700000000 + g), g::text, (1700000000 + g) * 1000::bigint, g::text, \
                CASE g % 1000 WHEN 0 THEN 503 WHEN 1 THEN 429 ELSE 200 END, \
                CASE WHEN g % 1000 = 2 THEN 'upstream_stream_error' END, 'messages' \
         FROM generate_series(1, 20000) g",
    )
    .execute(pool)
    .await?;
    sqlx::query("ANALYZE request_events_v1")
        .execute(pool)
        .await?;

    for (name, status_class, errors_only, expected) in [
        ("errors", None, true, 60),
        ("4xx", Some(StatusClass::FourXx), false, 20),
        ("5xx", Some(StatusClass::FiveXx), false, 20),
    ] {
        let query = RequestEventListQuery {
            until_unix_secs: u64::MAX,
            limit: 100,
            filters: RequestEventStreamFilters {
                status_class,
                errors_only,
                ..Default::default()
            },
            ..Default::default()
        };
        let plan = explain_request_event_list(&storage, &query)
            .await?
            .with_context(|| format!("{name} produced no plan"))?;
        ensure!(
            summarize(&plan)
                .indexes
                .contains("request_events_v1_error_order_idx"),
            "{name} must read only error rows: {plan}"
        );
        let rows = storage.list_request_events(&query).await?;
        ensure!(
            rows.len() == expected,
            "{name} returned {} rows",
            rows.len()
        );
    }
    Ok(())
}

/// The Logs page counts its whole history by default. That must not read table
/// rows, which are wide.
#[tokio::test]
async fn histogram_counts_from_its_index_alone() -> Result<()> {
    let Some(url) = postgres_url() else {
        eprintln!("skip: isolated Postgres URL not set");
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let result = check_histogram_index(&fixture.pool).await;
    fixture.drop_schema().await?;
    result
}

async fn check_histogram_index(pool: &PgPool) -> Result<()> {
    let storage = PostgresStorage::new(pool.clone(), Arc::new(cc_lb_clock::SystemClock));
    storage.initialize().await?;
    sqlx::query(
        "INSERT INTO request_events_v1 \
         (ts, event_id, list_ts_ms, list_event_key, list_status, event_kind, principal_id, \
          upstream_request_id) \
         SELECT to_timestamp(1700000000 + g), g::text, (1700000000 + g) * 1000::bigint, g::text, \
                200, 'messages', 'principal-' || g % 2, repeat('x', 600) \
         FROM generate_series(1, 20000) g",
    )
    .execute(pool)
    .await?;
    for index in &BACKGROUND_INDEXES {
        ensure!(build(&pool.connect_options(), index).await?);
    }
    let vacuum_scale: Option<String> = sqlx::query_scalar(
        "SELECT o.option_value FROM pg_class c, pg_options_to_table(c.reloptions) o \
         WHERE c.oid = 'request_events_v1'::regclass \
           AND o.option_name = 'autovacuum_vacuum_insert_scale_factor'",
    )
    .fetch_optional(pool)
    .await?;
    ensure!(
        vacuum_scale.as_deref() == Some("0.01"),
        "recent rows would wait for a vacuum: {vacuum_scale:?}"
    );
    sqlx::query("ANALYZE request_events_v1")
        .execute(pool)
        .await?;
    // What a vacuum records. A real one depends on the transactions that other
    // tests hold open on this server.
    sqlx::query(
        "UPDATE pg_class SET relallvisible = relpages WHERE oid = 'request_events_v1'::regclass",
    )
    .execute(pool)
    .await?;
    for principal_id in [None, Some("principal-1".to_owned())] {
        let plan = explain_request_event_histogram(
            &storage,
            &RequestEventHistogramQuery {
                since_unix_secs: 1_700_000_000,
                until_unix_secs: 1_700_020_000,
                bucket_ms: 600_000,
                bucket_count: 34,
                filters: RequestEventStreamFilters {
                    principal_id,
                    // `Audio` also reads `audio_activity`, as the page's
                    // default does.
                    event_kinds: Some(vec![RequestEventKind::Messages, RequestEventKind::Audio]),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .await?
        .context("histogram produced no plan")?;
        let text = plan.to_string();
        ensure!(
            text.contains("Index Only Scan") && text.contains("request_events_v1_histogram_idx"),
            "the histogram must read only its index: {plan}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn request_event_provider_scope_uses_ordered_cursor_probes() -> Result<()> {
    let Some(url) = postgres_url() else {
        eprintln!("skip: isolated Postgres URL not set");
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let result = check_provider_scope(&fixture.pool).await;
    fixture.drop_schema().await?;
    result
}

async fn check_provider_scope(pool: &PgPool) -> Result<()> {
    let storage = PostgresStorage::new(pool.clone(), Arc::new(cc_lb_clock::SystemClock));
    storage.initialize().await?;
    sqlx::query(
        "INSERT INTO request_events_v1 \
         (ts, event_id, list_ts_ms, list_event_key, upstream_id, list_status, source_kind, event_kind) \
         SELECT to_timestamp(1700000000 + g / 4), lpad(g::text, 6, '0'), \
                1700000000000 + (g / 4) * 1000, lpad(g::text, 6, '0'), \
                CASE WHEN g % 55 = 0 THEN NULL \
                     WHEN g % 193 = 0 THEN md5('1')::uuid \
                     WHEN g % 197 = 0 THEN md5('2')::uuid \
                     ELSE md5('3')::uuid END, \
                503, 'proxy', CASE WHEN g % 110 = 0 THEN 'models' ELSE 'messages' END \
         FROM generate_series(1, 20000) g",
    )
    .execute(pool)
    .await?;
    let tie_ms = 1_700_009_000_000_u64;
    sqlx::query(
        "INSERT INTO request_events_v1 \
         (ts, event_id, list_ts_ms, list_event_key, upstream_id, list_status, source_kind, event_kind) \
         SELECT to_timestamp($1::bigint / 1000.0), item.id, $1, item.id, item.upstream_id, 503, 'proxy', item.kind \
         FROM (VALUES ('z-tied', md5('1')::uuid, 'messages'), ('b-tied', NULL, 'models'), \
                      ('a-tied', NULL, 'messages'), ('', md5('2')::uuid, 'messages')) \
              AS item(id, upstream_id, kind)",
    )
    .bind(i64::try_from(tie_ms)?)
    .execute(pool)
    .await?;
    sqlx::query("ANALYZE request_events_v1")
        .execute(pool)
        .await?;
    let first_id = "c4ca4238-a0b9-2382-0dcc-509a6f75849b".parse()?;
    let second_id = "c81e728d-9d4c-2f63-6f06-7f89cc14862c".parse()?;
    let scoped_ids = vec![first_id, second_id, first_id];
    let mut query = RequestEventListQuery {
        since_unix_secs: 1_700_000_000,
        until_unix_secs: 1_700_010_000,
        source_kind: Some("proxy".into()),
        limit: 50,
        filters: RequestEventStreamFilters {
            provider_upstream_ids: Some(scoped_ids.clone()),
            provider_unrouted_event_kinds: Some(vec![
                RequestEventKind::Messages,
                RequestEventKind::Models,
                RequestEventKind::Messages,
            ]),
            event_kinds: Some(vec![RequestEventKind::Messages, RequestEventKind::Models]),
            errors_only: true,
            ..Default::default()
        },
        ..Default::default()
    };

    // Use one independent global sort as the oracle, including ties and NULL.
    let expected = sqlx::query_scalar::<_, String>(
        "SELECT event_id FROM request_events_v1 \
         WHERE (upstream_id = ANY($1) OR upstream_id IS NULL) \
           AND source_kind = 'proxy' AND event_kind IN ('messages', 'models') AND list_status >= 400 \
         ORDER BY list_ts_ms DESC, list_event_key DESC",
    )
    .bind(&scoped_ids)
    .fetch_all(pool)
    .await?;
    let mut actual = Vec::new();
    loop {
        let page = storage.list_request_events(&query).await?;
        actual.extend(page.iter().filter_map(|event| event.event_id.clone()));
        if page.len() < query.limit {
            break;
        }
        let tail = page.last().context("nonempty request page")?;
        query.until_ts_ms = tail.ts_ms;
        query.until_event_id = tail.event_id.clone();
        ensure!(actual.len() <= expected.len(), "cursor repeated rows");
    }
    ensure!(
        actual == expected,
        "cursor walk must match the global order"
    );
    ensure!(expected.starts_with(&[
        "z-tied".into(),
        "b-tied".into(),
        "a-tied".into(),
        String::new()
    ]));

    query.until_ts_ms = Some(tie_ms);
    query.until_event_id = Some("a-tied".into());
    let from_tied = storage.list_request_events(&query).await?;
    ensure!(
        from_tied.first().and_then(|row| row.event_id.as_deref()) == Some(""),
        "a NULL-upstream cursor must resume at the next tied routed event"
    );

    let plan = explain_request_event_list(&storage, &query)
        .await?
        .context("provider cursor plan")?;
    let plan_text = plan.to_string();
    ensure!(
        plan_text.contains("Merge Append")
            && plan_text.contains("request_events_v1_upstream_list_order_idx")
            && plan_text.contains("ROW(list_ts_ms, list_event_key)")
            && plan_text.contains("request_events_v1_unrouted_kind_order_idx"),
        "routed and unrouted cursor probes must constrain the list order index: {plan}"
    );

    query.until_event_id = None;
    let timestamp_only = storage.list_request_events(&query).await?;
    ensure!(timestamp_only.len() == 50);
    ensure!(timestamp_only.iter().all(|row| row.ts_ms < Some(tie_ms)));
    query.until_event_id = Some(String::new());
    ensure!(
        storage.list_request_events(&query).await? == timestamp_only,
        "an empty key sorts below every other key at the same timestamp"
    );

    // Large scopes may use a different plan, but still return exactly the
    // same global page when their additional upstreams have no events.
    if let Some(ids) = query.filters.provider_upstream_ids.as_mut() {
        ids.extend((1..=32_u128).map(uuid::Uuid::from_u128));
    }
    ensure!(storage.list_request_events(&query).await? == timestamp_only);

    query.filters.upstream_id = Some(first_id);
    let single_upstream = storage.list_request_events(&query).await?;
    ensure!(!single_upstream.is_empty());
    ensure!(
        single_upstream
            .iter()
            .all(|row| row.upstream_id == Some(first_id))
    );

    query.filters.upstream_id = None;
    query.filters.provider_upstream_ids = Some(Vec::new());
    let unrouted = storage.list_request_events(&query).await?;
    ensure!(!unrouted.is_empty());
    ensure!(unrouted.iter().all(|row| row.upstream_id.is_none()));
    query.filters.provider_unrouted_event_kinds = None;
    ensure!(storage.list_request_events(&query).await?.is_empty());

    // The provider permits the *stored* kind. A renewal can have a
    // different effective kind, even when the stored kind is not requested.
    sqlx::query(
        "INSERT INTO request_events_v1 \
         (ts, event_id, list_ts_ms, list_event_key, principal_id, source_kind, event_kind, list_status) \
         SELECT to_timestamp(1700000001), id, 1700000001000, id, 'owner', src, kind, 200 \
         FROM (VALUES ('renew', 'renewal', 'messages'), ('deny', 'renewal', 'models'), \
                      ('plain', 'proxy', 'messages'), ('legacy', 'proxy', NULL)) AS t(id, src, kind)",
    )
    .execute(pool)
    .await?;
    query.until_ts_ms = None;
    query.until_event_id = None;
    query.source_kind = None;
    query.filters.errors_only = false;
    query.filters.provider_unrouted_event_kinds = Some(vec![RequestEventKind::Messages]);
    query.filters.event_kinds = Some(vec![RequestEventKind::Renewal]);
    let renewal = storage.list_request_events(&query).await?;
    ensure!(renewal.len() == 1 && renewal[0].event_id.as_deref() == Some("renew"));
    query.source_kind = Some("all".into());
    ensure!(storage.list_request_events(&query).await? == renewal);
    query.source_kind = Some("renewal".into());
    query.filters.event_kinds = Some(vec![RequestEventKind::Messages]);
    ensure!(storage.list_request_events(&query).await?.is_empty());
    query.source_kind = None;
    query.filters.event_kinds = Some(vec![RequestEventKind::Renewal]);
    query.filters.principal_id = Some("owner".into());
    ensure!(storage.list_request_events(&query).await? == renewal);
    query.filters.event_kinds = None;
    let implicit = storage.list_request_events(&query).await?;
    ensure!(implicit.len() == 1 && implicit[0].event_id.as_deref() == Some("plain"));
    query.filters.principal_id = None;
    query.filters.event_kinds = Some(vec![RequestEventKind::Models]);
    ensure!(storage.list_request_events(&query).await?.is_empty());
    query.filters.provider_upstream_ids = Some(vec![second_id]);
    query.filters.event_kinds = Some(vec![RequestEventKind::Models, RequestEventKind::Messages]);
    let mixed = storage.list_request_events(&query).await?;
    ensure!(mixed.iter().any(|row| row.upstream_id.is_some()));
    ensure!(mixed.iter().any(|row| row.upstream_id.is_none()));
    ensure!(mixed.iter().all(|row| {
        row.upstream_id.is_some() || row.event_kind == Some(RequestEventKind::Messages)
    }));
    Ok(())
}

async fn run_renewal_conjunctive_checks(pool: &PgPool, storage: &PostgresStorage) -> Result<()> {
    sqlx::query(
        "INSERT INTO request_events_v1 \
         (ts, event_id, list_ts_ms, list_event_key, list_status, model, source_kind, event_kind, principal_id) \
         VALUES (to_timestamp($1 / 1000.0), 'control-renewal', $1, 'control-renewal', 200, \
                 'claude-control', 'proxy', 'renewal', 'control-principal')",
    )
    .bind(i64::try_from(BASE_MS + SPAN_DAYS * DAY_MS - 1)?)
    .execute(pool)
    .await?;
    sqlx::query("ANALYZE request_events_v1")
        .execute(pool)
        .await?;

    let query = RequestEventListQuery {
        since_unix_secs: BASE_MS / 1_000,
        until_unix_secs: (BASE_MS + SPAN_DAYS * DAY_MS) / 1_000,
        limit: 50,
        filters: RequestEventStreamFilters {
            event_kinds: Some(vec![RequestEventKind::Renewal]),
            ..Default::default()
        },
        source_kind: Some("renewal".to_owned()),
        ..Default::default()
    };
    let plan = explain_request_event_list(storage, &query)
        .await?
        .context("renewal conjunctive list produced no plan")?;
    let summary = summarize(&plan);
    ensure!(
        !summary.has_sort && !summary.has_bitmap_and,
        "renewal+renewal list must use an ordered single-index plan: {plan}"
    );
    ensure!(
        summary
            .indexes
            .contains("request_events_v1_source_kind_list_order_idx"),
        "renewal+renewal list must use source-kind ordering index: {plan}"
    );
    let single_shape_cases = [
        ("messages-kind", Some(RequestEventKind::Messages), None),
        ("renewal-kind", Some(RequestEventKind::Renewal), None),
        ("source-all", None, Some("all")),
        ("source-renewal", None, Some("renewal")),
    ];
    for (name, event_kind, source_kind) in single_shape_cases {
        let plan = explain_request_event_list(
            storage,
            &RequestEventListQuery {
                since_unix_secs: BASE_MS / 1_000,
                until_unix_secs: (BASE_MS + SPAN_DAYS * DAY_MS) / 1_000,
                limit: 50,
                filters: RequestEventStreamFilters {
                    event_kinds: event_kind.map(|kind| vec![kind]),
                    ..Default::default()
                },
                source_kind: source_kind.map(str::to_owned),
                ..Default::default()
            },
        )
        .await?
        .with_context(|| format!("{name} list produced no plan"))?;
        let summary = summarize(&plan);
        ensure!(
            !summary.has_sort && !summary.has_bitmap_and,
            "{name} list must avoid Sort/BitmapAnd: {plan}"
        );
    }

    let contradictory = storage
        .list_request_events(&RequestEventListQuery {
            since_unix_secs: BASE_MS / 1_000,
            until_unix_secs: (BASE_MS + SPAN_DAYS * DAY_MS) / 1_000,
            limit: 50,
            filters: RequestEventStreamFilters {
                event_kinds: Some(vec![RequestEventKind::Messages]),
                ..Default::default()
            },
            source_kind: Some("renewal".to_owned()),
            ..Default::default()
        })
        .await?;
    ensure!(
        contradictory.is_empty(),
        "renewal source + messages kind must be empty"
    );

    let stored_renewal = storage
        .list_request_events(&RequestEventListQuery {
            since_unix_secs: BASE_MS / 1_000,
            until_unix_secs: (BASE_MS + SPAN_DAYS * DAY_MS) / 1_000,
            limit: 50,
            filters: RequestEventStreamFilters {
                event_kinds: Some(vec![RequestEventKind::Renewal]),
                ..Default::default()
            },
            source_kind: Some("all".to_owned()),
            ..Default::default()
        })
        .await?;
    ensure!(
        stored_renewal
            .iter()
            .any(|event| event.event_id.as_deref() == Some("control-renewal")),
        "non-renewal source with stored renewal kind must remain visible"
    );

    Ok(())
}

#[derive(Clone, Copy)]
enum Shape {
    List,
    Histogram { window_days: u64 },
}

struct Case {
    name: String,
    shape: Shape,
    model: Option<&'static str>,
    source_kind: Option<&'static str>,
}

impl Case {
    /// Whether the time window alone is selective enough that a sequential
    /// scan would be a regression (LIMITed list pages and short histograms).
    fn expects_index_access(&self) -> bool {
        match self.shape {
            Shape::List => true,
            Shape::Histogram { window_days } => window_days <= 1,
        }
    }
}

fn gate_cases() -> Vec<Case> {
    let mut cases = Vec::new();
    let shapes = [
        ("list", Shape::List),
        (
            "histogram-90d",
            Shape::Histogram {
                window_days: SPAN_DAYS,
            },
        ),
        ("histogram-1d", Shape::Histogram { window_days: 1 }),
    ];
    for (shape_name, shape) in shapes {
        for needle in ["gpt-4o-mini-2024", "gemini", "opus"] {
            cases.push(Case {
                name: format!("{shape_name} model={needle}"),
                shape,
                model: Some(needle),
                source_kind: None,
            });
        }
        for source_kind in ["renewal", "warmup"] {
            cases.push(Case {
                name: format!("{shape_name} source_kind={source_kind}"),
                shape,
                model: None,
                source_kind: Some(source_kind),
            });
        }
    }
    cases
}

async fn explain_case(storage: &PostgresStorage, case: &Case) -> Result<Value> {
    let filters = RequestEventStreamFilters {
        model: case.model.map(str::to_owned),
        ..Default::default()
    };
    let source_kind = case.source_kind.map(str::to_owned);
    let span_end_secs = (BASE_MS + SPAN_DAYS * DAY_MS) / 1_000;
    let plan = match case.shape {
        Shape::List => {
            explain_request_event_list(
                storage,
                &RequestEventListQuery {
                    since_unix_secs: BASE_MS / 1_000,
                    until_unix_secs: span_end_secs,
                    until_ts_ms: None,
                    until_event_id: None,
                    limit: 50,
                    filters,
                    source_kind,
                    ..Default::default()
                },
            )
            .await?
        }
        Shape::Histogram { window_days } => {
            let since_unix_secs = span_end_secs - window_days * DAY_MS / 1_000;
            explain_request_event_histogram(
                storage,
                &RequestEventHistogramQuery {
                    since_unix_secs,
                    until_unix_secs: span_end_secs,
                    bucket_ms: window_days * DAY_MS / 60,
                    bucket_count: 60,
                    filters,
                    source_kind,
                },
            )
            .await?
        }
    };
    plan.with_context(|| format!("{} produced no statement to explain", case.name))
}

#[derive(Default)]
struct PlanSummary {
    indexes: BTreeSet<String>,
    seq_scan_on_request_events: bool,
    has_sort: bool,
    has_bitmap_and: bool,
}

fn summarize(plan: &Value) -> PlanSummary {
    let mut summary = PlanSummary::default();
    let mut stack = vec![plan];
    while let Some(node) = stack.pop() {
        match node {
            Value::Array(items) => stack.extend(items),
            Value::Object(map) => {
                if let Some(Value::String(index)) = map.get("Index Name") {
                    summary.indexes.insert(index.clone());
                }
                if map.get("Node Type").and_then(Value::as_str) == Some("Sort") {
                    summary.has_sort = true;
                }
                if map.get("Node Type").and_then(Value::as_str) == Some("BitmapAnd") {
                    summary.has_bitmap_and = true;
                }
                if map.get("Node Type").and_then(Value::as_str) == Some("Seq Scan")
                    && map.get("Relation Name").and_then(Value::as_str) == Some("request_events_v1")
                {
                    summary.seq_scan_on_request_events = true;
                }
                stack.extend(map.values());
            }
            _ => {}
        }
    }
    summary
}

async fn request_event_indexes(pool: &PgPool) -> Result<BTreeSet<String>> {
    Ok(sqlx::query_scalar::<_, String>(
        "SELECT indexname FROM pg_indexes \
         WHERE schemaname = current_schema() AND tablename = 'request_events_v1'",
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect())
}

async fn run_gate(pool: &PgPool) -> Result<()> {
    let storage = PostgresStorage::new(pool.clone(), Arc::new(cc_lb_clock::SystemClock));
    storage.initialize().await?;

    let migrated = request_event_indexes(pool).await?;
    for (index, dropped) in [
        (LOWER_MODEL_INDEX, LOWER_MODEL_INDEX_DROPPED),
        (SOURCE_KIND_INDEX, SOURCE_KIND_INDEX_DROPPED),
    ] {
        ensure!(
            migrated.contains(index) != dropped,
            "migrated schema {} {index}, but the gate outcome constant says dropped={dropped}",
            if migrated.contains(index) {
                "has"
            } else {
                "lacks"
            }
        );
    }

    sqlx::query("ALTER TABLE request_events_v1 SET UNLOGGED")
        .execute(pool)
        .await?;

    // Autocommitted batches: one long 200k-row transaction
    // would hold back the live cursor and usage rollup of every
    // test that shares this database.
    for batch_start in (1..=ROWS).step_by(usize::try_from(SEED_BATCH_ROWS)?) {
        let batch_end = (batch_start + SEED_BATCH_ROWS - 1).min(ROWS);
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL synchronous_commit = off")
            .execute(&mut *tx)
            .await?;
        sqlx::query(SEED_SQL)
            .bind(ROWS)
            .bind(i64::try_from(BASE_MS)?)
            .bind(i64::try_from(SPAN_DAYS * DAY_MS)?)
            .bind(batch_start)
            .bind(batch_end)
            .execute(&mut *tx)
            .await
            .with_context(|| {
                format!("seed synthetic request events {batch_start}..={batch_end}")
            })?;
        tx.commit().await?;
    }
    // (Index builds below are each one short transaction on this schema's
    // private table; nothing here touches another schema.)
    let distinct_models =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(DISTINCT model) FROM request_events_v1")
            .fetch_one(pool)
            .await?;
    ensure!(
        distinct_models >= 200,
        "synthetic data needs >= 200 models, got {distinct_models}"
    );

    // Phase 1: both indexes present with their original definitions.
    for ddl in [LOWER_MODEL_INDEX_DDL, SOURCE_KIND_INDEX_DDL] {
        sqlx::query(ddl).execute(pool).await?;
    }
    sqlx::query("ANALYZE request_events_v1")
        .execute(pool)
        .await?;

    let cases = gate_cases();
    let mut report = String::new();
    let mut lower_model_users = Vec::new();
    let mut source_kind_users = Vec::new();
    for case in &cases {
        let summary = summarize(&explain_case(&storage, case).await?);
        writeln!(
            report,
            "{}: indexes={:?} seq_scan={}",
            case.name, summary.indexes, summary.seq_scan_on_request_events
        )?;
        if summary.indexes.contains(LOWER_MODEL_INDEX) {
            lower_model_users.push(case.name.clone());
        }
        if summary.indexes.contains(SOURCE_KIND_INDEX) {
            source_kind_users.push(case.name.clone());
        }
    }
    eprintln!("P1-2 gate plans with both indexes present:\n{report}");

    for (index, dropped, users, drop_files) in [
        (
            LOWER_MODEL_INDEX,
            LOWER_MODEL_INDEX_DROPPED,
            &lower_model_users,
            "postgres 0137",
        ),
        (
            SOURCE_KIND_INDEX,
            SOURCE_KIND_INDEX_DROPPED,
            &source_kind_users,
            "a new highest-numbered postgres + sqlite drop migration",
        ),
    ] {
        if dropped {
            ensure!(
                users.is_empty(),
                "Outcome B for {index}: the planner chose it for {users:?}. Delete {drop_files} \
                 and flip its *_DROPPED constant.\n{report}"
            );
        } else {
            ensure!(
                !users.is_empty(),
                "Outcome A for {index}: the planner never chose it. Add (or restore) {drop_files} \
                 and flip its *_DROPPED constant.\n{report}"
            );
        }
    }

    // Phase 2 (Outcome A only): with the dropped indexes gone again, the
    // time-selective plans still use an index instead of a sequential scan.
    let mut dropped_any = false;
    for (index, dropped) in [
        (LOWER_MODEL_INDEX, LOWER_MODEL_INDEX_DROPPED),
        (SOURCE_KIND_INDEX, SOURCE_KIND_INDEX_DROPPED),
    ] {
        if dropped {
            sqlx::query(AssertSqlSafe(format!("DROP INDEX {index}")))
                .execute(pool)
                .await?;
            dropped_any = true;
        }
    }
    if !dropped_any {
        return Ok(());
    }
    let mut after_report = String::new();
    let mut regressions = Vec::new();
    for case in cases.iter().filter(|case| case.expects_index_access()) {
        let summary = summarize(&explain_case(&storage, case).await?);
        writeln!(
            after_report,
            "{}: indexes={:?} seq_scan={}",
            case.name, summary.indexes, summary.seq_scan_on_request_events
        )?;
        if summary.seq_scan_on_request_events || summary.indexes.is_empty() {
            regressions.push(case.name.clone());
        }
    }
    eprintln!("P1-2 gate plans after the drops:\n{after_report}");
    ensure!(
        regressions.is_empty(),
        "time-selective request-log plans fell back to a sequential scan after the drop: \
         {regressions:?}\n{after_report}"
    );
    run_renewal_conjunctive_checks(pool, &storage).await?;
    Ok(())
}

struct Fixture {
    isolated: crate::pg_test_support::IsolatedPg,
    pool: PgPool,
}

impl Fixture {
    async fn create(url: &str) -> Result<Self> {
        let isolated = crate::pg_test_support::IsolatedPg::create_templated(url).await?;
        match isolated.pool(2).await {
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
