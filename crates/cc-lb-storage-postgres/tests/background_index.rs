use std::{sync::Arc, time::Duration};

use anyhow::{Result, ensure};
use cc_lb_storage_api::MetaStore;
use cc_lb_storage_api::{CacheKeepaliveEvidenceRow, CacheTtl, RequestEvent, RequestEventStore};
use cc_lb_storage_postgres::{
    PostgresStorage,
    adapter::background_index::{BACKGROUND_INDEXES, BackgroundIndex, build},
};
use sqlx::{
    AssertSqlSafe, PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};

use crate::pg_test_support::IsolatedPg;

fn index(table: &str) -> &'static BackgroundIndex {
    BACKGROUND_INDEXES
        .iter()
        .find(|index| index.table == table)
        .expect("table has a background index")
}

async fn fixture() -> Result<(IsolatedPg, PgPool)> {
    let db = IsolatedPg::create_templated_or_empty_db(&std::env::var("CI_POSTGRES_URL")?).await?;
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect_with(db.connect_options())
        .await?;
    PostgresStorage::new(pool.clone(), Arc::new(cc_lb_clock::SystemClock))
        .initialize()
        .await?;
    Ok((db, pool))
}

/// Waits for this database's build on `request_events_v1`.
async fn builder_pid(pool: &PgPool) -> Result<i32> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(pid) = sqlx::query_scalar(
                "SELECT pid FROM pg_stat_progress_create_index \
                 WHERE datname = current_database() AND relid = 'request_events_v1'::regclass",
            )
            .fetch_optional(pool)
            .await?
            {
                return Ok(pid);
            }
            tokio::task::yield_now().await;
        }
    })
    .await?
}

async fn index_oid(pool: &PgPool) -> Result<Option<i64>> {
    Ok(
        sqlx::query_scalar("SELECT to_regclass('request_events_v1_error_order_idx')::oid::bigint")
            .fetch_one(pool)
            .await?,
    )
}

#[tokio::test]
async fn cancelled_build_keeps_writes_live_and_the_next_one_replaces_it() -> Result<()> {
    let (db, pool) = fixture().await?;
    let result = check_cancelled_build(&pool).await;
    pool.close().await;
    db.drop().await?;
    result
}

async fn check_cancelled_build(pool: &PgPool) -> Result<()> {
    let options = pool.connect_options();
    // An open writer keeps the concurrent build waiting.
    let mut writer = pool.begin().await?;
    sqlx::query("LOCK TABLE request_events_v1 IN ROW EXCLUSIVE MODE")
        .execute(&mut *writer)
        .await?;
    let index = index("request_events_v1");
    let first_build = async { Ok::<_, anyhow::Error>(build(&options, index).await) };
    let observe = async {
        let builder = builder_pid(pool).await?;
        sqlx::query(
            "INSERT INTO request_events_v1 (ts, event_id, list_ts_ms, list_event_key) \
             VALUES (now(), 'concurrent', 1, 'concurrent')",
        )
        .execute(pool)
        .await?;
        ensure!(!build(&options, index).await?, "two builds ran");
        sqlx::query("SELECT pg_cancel_backend($1)")
            .bind(builder)
            .execute(pool)
            .await?;
        Ok(())
    };
    let (cancelled, ()) = tokio::try_join!(first_build, observe)?;
    ensure!(cancelled.is_err());
    let invalid = index_oid(pool).await?;
    ensure!(
        invalid.is_some(),
        "the cancelled build must leave its index"
    );
    writer.commit().await?;

    ensure!(build(&options, index).await?);
    let ready = index_oid(pool).await?;
    ensure!(ready.is_some() && ready != invalid);
    ensure!(build(&options, index).await?);
    ensure!(index_oid(pool).await? == ready, "a ready index was rebuilt");
    Ok(())
}

/// A cloned database has the same table OIDs, and PostgreSQL reports index
/// builds of the whole server.
#[tokio::test]
async fn a_build_in_a_cloned_database_does_not_count() -> Result<()> {
    let (db, pool) = fixture().await?;
    let name = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await;
    // PostgreSQL clones only a database without connections.
    pool.close().await;
    let result = async { check_beside_clone(&db.connect_options(), name?).await }.await;
    db.drop().await?;
    result
}

async fn check_beside_clone(options: &PgConnectOptions, name: String) -> Result<()> {
    let clone = format!("{name}_clone");
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(options.clone().database("postgres"))
        .await?;
    sqlx::query(AssertSqlSafe(format!(
        "CREATE DATABASE {clone} TEMPLATE {name}"
    )))
    .execute(&admin)
    .await?;
    let result = check_build_beside_clone(options, &options.clone().database(&clone)).await;
    sqlx::query(AssertSqlSafe(format!("DROP DATABASE {clone} WITH (FORCE)")))
        .execute(&admin)
        .await?;
    result
}

async fn check_build_beside_clone(
    options: &PgConnectOptions,
    clone_options: &PgConnectOptions,
) -> Result<()> {
    let clone = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(clone_options.clone())
        .await?;
    // An open writer keeps the clone's build running.
    let mut writer = clone.begin().await?;
    sqlx::query("LOCK TABLE request_events_v1 IN ROW EXCLUSIVE MODE")
        .execute(&mut *writer)
        .await?;
    let index = index("request_events_v1");
    let clone_build = async { Ok(build(clone_options, index).await?) };
    let own_build = async {
        builder_pid(&clone).await?;
        let built = build(options, index).await;
        writer.commit().await?;
        Ok::<_, anyhow::Error>(built?)
    };
    let (clone_built, built) = tokio::try_join!(clone_build, own_build)?;
    ensure!(clone_built, "the clone's own build did not finish");
    ensure!(built, "a build in another database blocked this one");
    Ok(())
}

#[tokio::test]
async fn an_index_with_another_definition_is_left_alone() -> Result<()> {
    let (db, pool) = fixture().await?;
    let result: Result<()> = async {
        sqlx::query("CREATE INDEX request_events_v1_error_order_idx ON request_events_v1 (ts)")
            .execute(&pool)
            .await?;
        let before = index_oid(&pool).await?;
        ensure!(
            build(&pool.connect_options(), index("request_events_v1"))
                .await
                .is_err()
        );
        ensure!(index_oid(&pool).await? == before);
        Ok(())
    }
    .await;
    pool.close().await;
    db.drop().await?;
    result
}

#[tokio::test]
async fn follow_up_matching_reads_only_its_scope() -> Result<()> {
    let db = IsolatedPg::create_templated_or_empty_db(&std::env::var("CI_POSTGRES_URL")?).await?;
    // One connection, so its scan counts can be flushed before reading them.
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(db.connect_options())
        .await?;
    let result = check_follow_up_scope(&pool).await;
    pool.close().await;
    db.drop().await?;
    result
}

async fn check_follow_up_scope(pool: &PgPool) -> Result<()> {
    let storage = PostgresStorage::new(pool.clone(), Arc::new(cc_lb_clock::SystemClock));
    storage.initialize().await?;
    let index = index("cache_keepalive_evidence");
    ensure!(build(&pool.connect_options(), index).await?);
    // One principal with 50 upstreams, whose events are a second apart.
    sqlx::query(
        "INSERT INTO cache_keepalive_evidence \
         (evidence_id, cycle_id, evidence_kind, request_start_ms, prefix_hash, \
          prefix_policy_version, prefix_schema_version, principal_id, upstream_id, model, ttl, \
          cache_read_input_tokens, created_at_ms) \
         SELECT g::text, md5((g / 2)::text)::uuid, \
                CASE g % 2 WHEN 0 THEN 'renewal' ELSE 'follow_up' END, \
                50000000 + g * 1000::bigint, g::text, 'policy', 'schema', 'principal', \
                ('00000000-0000-0000-0000-' || lpad((g / 2 % 50)::text, 12, '0'))::uuid, \
                'model', '5m', 1, 0 \
         FROM generate_series(1, 20000) g",
    )
    .execute(pool)
    .await?;
    sqlx::query("ANALYZE cache_keepalive_evidence")
        .execute(pool)
        .await?;
    // The renewal with prefix 20000 belongs to upstream 0 and has no follow-up.
    let follow_up = CacheKeepaliveEvidenceRow {
        session_key_hash: None,
        cycle_anchor_ms: None,
        evidence_id: "matched".to_owned(),
        cycle_id: None,
        evidence_kind: "follow_up".to_owned(),
        request_start_ms: 70_001_000,
        prefix_fingerprint: None,
        prefix_hash: Some("20000".to_owned()),
        prefix_policy_version: Some("policy".to_owned()),
        prefix_schema_version: Some("schema".to_owned()),
        principal_id: "principal".to_owned(),
        upstream_id: uuid::Uuid::nil(),
        model: "model".to_owned(),
        ttl: CacheTtl::Ttl5m,
        hit_miss: Some("hit".to_owned()),
        cache_read_input_tokens: Some(1),
        gross_prompt_tokens: None,
        cost_micros: Some(1),
        request_ref: Some("matched".to_owned()),
        event_ref: Some("matched".to_owned()),
    };
    storage
        .append_request_event_with_evidence(
            &RequestEvent {
                ts: 1,
                ts_ms: Some(1_000),
                event_id: Some("matched".to_owned()),
                ..RequestEvent::default()
            },
            &[follow_up],
        )
        .await?;
    let stored: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM cache_keepalive_evidence WHERE evidence_id = 'matched'",
    )
    .fetch_one(pool)
    .await?;
    ensure!(stored == 1, "the follow-up was not matched");

    sqlx::query("SELECT pg_stat_force_next_flush()")
        .execute(pool)
        .await?;
    let scans: i64 = sqlx::query_scalar(
        "SELECT idx_scan FROM pg_stat_user_indexes WHERE indexrelid = to_regclass($1)",
    )
    .bind(index.name)
    .fetch_one(pool)
    .await?;
    ensure!(scans == 2, "expected both scope queries to use it: {scans}");
    Ok(())
}
