use std::{sync::Arc, time::Duration};

use anyhow::{Result, ensure};
use cc_lb_storage_api::MetaStore;
use cc_lb_storage_postgres::PostgresStorage;
use sqlx::{AssertSqlSafe, PgPool, postgres::PgPoolOptions};

use crate::pg_test_support::IsolatedPg;

struct Case {
    version: i64,
    name: &'static str,
    /// Column list and predicate that the migration creates.
    definition: &'static str,
}

const CASES: [Case; 2] = [
    Case {
        version: 198,
        name: "request_events_v1_unrouted_kind_order_idx",
        definition: "(event_kind,list_ts_ms DESC,list_event_key DESC) WHERE upstream_id IS NULL",
    },
    Case {
        version: 206,
        name: "request_events_v1_error_order_idx",
        definition: "(list_ts_ms DESC,list_event_key DESC) WHERE list_status >= 400 OR error_code IS NOT NULL",
    },
];

async fn upgrade_fixture(case: &Case) -> Result<(IsolatedPg, PostgresStorage)> {
    let db = IsolatedPg::create_templated_or_empty_db(&std::env::var("CI_POSTGRES_URL")?).await?;
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect_with(db.connect_options())
        .await?;
    sqlx::migrate!("./migrations")
        .run_to(case.version - 1, &pool)
        .await?;
    // CI templates already contain the latest migration.
    sqlx::raw_sql(AssertSqlSafe(format!(
        "DROP INDEX IF EXISTS {}; DELETE FROM _sqlx_migrations WHERE version={};",
        case.name, case.version
    )))
    .execute(&pool)
    .await?;
    Ok((
        db,
        PostgresStorage::new(pool, Arc::new(cc_lb_clock::SystemClock)),
    ))
}

async fn pending(pool: &PgPool, case: &Case) -> Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT NOT EXISTS (SELECT FROM _sqlx_migrations WHERE version=$1)")
            .bind(case.version)
            .fetch_one(pool)
            .await?,
    )
}

#[tokio::test]
async fn cancelled_online_build_keeps_writes_live_and_two_starters_recover() -> Result<()> {
    for case in &CASES {
        check_cancelled_build(case).await?;
    }
    Ok(())
}

async fn check_cancelled_build(case: &Case) -> Result<()> {
    let name = case.name;
    let (db, storage) = upgrade_fixture(case).await?;
    let result: Result<()> = async {
        let pool = storage.pool();
        let mut blocker = pool.begin().await?;
        sqlx::query("LOCK TABLE request_events_v1 IN ROW EXCLUSIVE MODE").execute(&mut *blocker).await?;
        let observer = async {
            let pid = tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if let Some((pid, mode, granted)) = sqlx::query_as::<_, (i32,String,bool)>(
                        "SELECT pid, mode, granted FROM pg_locks WHERE relation='request_events_v1'::regclass AND locktype='relation' AND mode IN ('ShareLock','ShareUpdateExclusiveLock') AND database=(SELECT oid FROM pg_database WHERE datname=current_database())"
                    ).fetch_optional(pool).await? {
                        ensure!(granted && mode == "ShareUpdateExclusiveLock", "writer-blocking build: {mode}");
                        if sqlx::query_scalar::<_,bool>(AssertSqlSafe(format!("SELECT EXISTS (SELECT FROM pg_index WHERE indexrelid=to_regclass('{name}') AND NOT indisvalid)"))).fetch_one(pool).await? {
                            break Ok::<_,anyhow::Error>(pid);
                        }
                    }
                    tokio::task::yield_now().await;
                }
            }).await??;
            sqlx::query("INSERT INTO request_events_v1 (ts,event_id,list_ts_ms,list_event_key) VALUES(now(),'concurrent',1,'concurrent')").execute(pool).await?;
            ensure!(sqlx::query_scalar::<_,bool>("SELECT pg_cancel_backend($1)").bind(pid).fetch_one(pool).await?);
            Ok::<_,anyhow::Error>(())
        };
        let cancelled = async {
            ensure!(storage.initialize().await.is_err());
            Ok::<_,anyhow::Error>(())
        };
        tokio::time::timeout(Duration::from_secs(15), async {
            tokio::try_join!(observer, cancelled)
        }).await??;
        ensure!(pending(pool, case).await?);
        blocker.commit().await?;
        tokio::time::timeout(Duration::from_secs(15), async {
            tokio::try_join!(storage.initialize(), storage.initialize())
        }).await??;
        ensure!(!pending(pool, case).await?);
        ensure!(sqlx::query_scalar::<_,bool>(AssertSqlSafe(format!("SELECT indisvalid AND indisready FROM pg_index WHERE indexrelid='{name}'::regclass"))).fetch_one(pool).await?);
        ensure!(sqlx::query_scalar::<_,bool>("SELECT EXISTS (SELECT FROM request_events_v1 WHERE event_id='concurrent')").fetch_one(pool).await?);
        // The unmodified migration runner must still accept the applied checksum.
        sqlx::migrate!("./migrations").run(pool).await?;
        Ok(())
    }.await;
    storage.pool().close().await;
    db.drop().await?;
    result
}

#[tokio::test]
async fn wrong_definition_is_not_replaced_or_marked_complete() -> Result<()> {
    for case in &CASES {
        check_wrong_definition(case).await?;
    }
    Ok(())
}

async fn check_wrong_definition(case: &Case) -> Result<()> {
    let Case {
        name, definition, ..
    } = case;
    let (db, storage) = upgrade_fixture(case).await?;
    let result: Result<()> = async {
        let pool = storage.pool();
        sqlx::query(AssertSqlSafe(format!(
            "CREATE INDEX {name} ON request_events_v1(event_kind)"
        )))
        .execute(pool)
        .await?;
        ensure!(storage.initialize().await.is_err());
        ensure!(pending(pool, case).await?);
        ensure!(
            sqlx::query_scalar::<_, bool>(AssertSqlSafe(format!(
                "SELECT indnatts=1 FROM pg_index WHERE indexrelid='{name}'::regclass"
            )))
            .fetch_one(pool)
            .await?
        );
        sqlx::query(AssertSqlSafe(format!("DROP INDEX {name}")))
            .execute(pool)
            .await?;
        sqlx::query(AssertSqlSafe(format!(
            "CREATE INDEX CONCURRENTLY {name} ON request_events_v1 {definition}"
        )))
        .execute(pool)
        .await?;
        let oid = sqlx::query_scalar::<_, i64>(AssertSqlSafe(format!(
            "SELECT '{name}'::regclass::oid::bigint"
        )));
        let original = oid.fetch_one(pool).await?;
        storage.initialize().await?;
        storage.initialize().await?;
        ensure!(
            original
                == sqlx::query_scalar::<_, i64>(AssertSqlSafe(format!(
                    "SELECT '{name}'::regclass::oid::bigint"
                )))
                .fetch_one(pool)
                .await?
        );
        sqlx::query(AssertSqlSafe(format!("DROP INDEX {name}")))
            .execute(pool)
            .await?;
        storage.initialize().await?;
        ensure!(
            sqlx::query_scalar::<_, bool>(AssertSqlSafe(format!(
                "SELECT indisvalid FROM pg_index WHERE indexrelid='{name}'::regclass"
            )))
            .fetch_one(pool)
            .await?
        );
        Ok(())
    }
    .await;
    storage.pool().close().await;
    db.drop().await?;
    result
}
