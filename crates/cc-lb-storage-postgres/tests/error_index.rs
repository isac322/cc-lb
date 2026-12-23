use std::{sync::Arc, time::Duration};

use anyhow::{Result, ensure};
use cc_lb_storage_api::MetaStore;
use cc_lb_storage_postgres::{PostgresStorage, adapter::error_index};
use sqlx::{PgPool, postgres::PgPoolOptions};

use crate::pg_test_support::IsolatedPg;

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
    let build = async { Ok::<_, anyhow::Error>(error_index::build(&options).await) };
    let observe = async {
        let builder: i32 = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(pid) = sqlx::query_scalar::<_, i32>(
                    "SELECT pid FROM pg_stat_progress_create_index \
                     WHERE relid = 'request_events_v1'::regclass",
                )
                .fetch_optional(pool)
                .await?
                {
                    return Ok::<_, anyhow::Error>(pid);
                }
                tokio::task::yield_now().await;
            }
        })
        .await??;
        sqlx::query(
            "INSERT INTO request_events_v1 (ts, event_id, list_ts_ms, list_event_key) \
             VALUES (now(), 'concurrent', 1, 'concurrent')",
        )
        .execute(pool)
        .await?;
        ensure!(!error_index::build(&options).await?, "two builds ran");
        sqlx::query("SELECT pg_cancel_backend($1)")
            .bind(builder)
            .execute(pool)
            .await?;
        Ok(())
    };
    let (cancelled, ()) = tokio::try_join!(build, observe)?;
    ensure!(cancelled.is_err());
    let invalid = index_oid(pool).await?;
    ensure!(
        invalid.is_some(),
        "the cancelled build must leave its index"
    );
    writer.commit().await?;

    ensure!(error_index::build(&options).await?);
    let ready = index_oid(pool).await?;
    ensure!(ready.is_some() && ready != invalid);
    ensure!(error_index::build(&options).await?);
    ensure!(index_oid(pool).await? == ready, "a ready index was rebuilt");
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
        ensure!(error_index::build(&pool.connect_options()).await.is_err());
        ensure!(index_oid(&pool).await? == before);
        Ok(())
    }
    .await;
    pool.close().await;
    db.drop().await?;
    result
}
