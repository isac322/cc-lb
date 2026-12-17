use anyhow::{Result, ensure};
use sqlx::{Connection, PgConnection};

use crate::pg_test_support::IsolatedPg;

#[tokio::test]
async fn fresh_schema_omits_sticky_subagent_storage() -> Result<()> {
    check_isolated_schema(false).await
}

#[tokio::test]
async fn upgrade_drops_populated_sticky_subagent_storage() -> Result<()> {
    check_isolated_schema(true).await
}

async fn check_isolated_schema(upgrade: bool) -> Result<()> {
    let Ok(url) = std::env::var("CI_POSTGRES_URL").or_else(|_| std::env::var("PG_URL")) else {
        eprintln!("skip: CI_POSTGRES_URL or PG_URL not set; requires isolated test postgres DSN");
        return Ok(());
    };
    let isolated = IsolatedPg::create_empty(&url).await?;
    let result = async {
        let mut conn = PgConnection::connect_with(&isolated.connect_options()).await?;
        let migrator = sqlx::migrate!("./migrations");
        if upgrade {
            migrator.run_direct(Some(194), &mut conn, false).await?;
            sqlx::query(
                "INSERT INTO thread_sticky_subagent_v1
                 (principal_id, observed_session_id, observed_at_unix_secs, expires_at_unix_secs)
                 VALUES ('legacy-principal', 'legacy-session', 100, 200)",
            )
            .execute(&mut conn)
            .await?;
        }

        migrator
            .run_direct(upgrade.then_some(195), &mut conn, false)
            .await?;
        assert_sticky_storage_removed(&mut conn).await
    }
    .await;
    isolated.drop().await?;
    result
}

async fn assert_sticky_storage_removed(conn: &mut PgConnection) -> Result<()> {
    let sticky_objects = sqlx::query_scalar::<_, String>(
        "SELECT c.relname::text FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = current_schema()
           AND c.relname IN ('thread_sticky_subagent_v1', 'thread_sticky_subagent_v1_pkey',
                             'idx_thread_sticky_subagent_v1_expires')",
    )
    .fetch_all(&mut *conn)
    .await?;
    ensure!(
        sticky_objects.is_empty(),
        "unexpected sticky storage: {sticky_objects:?}"
    );

    let affinity_index_exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM pg_indexes WHERE schemaname = current_schema()
         AND tablename = 'upstream_affinity_v1' AND indexname = 'upstream_affinity_v1_expires_at_idx')",
    )
    .fetch_one(conn)
    .await?;
    ensure!(
        affinity_index_exists,
        "the upstream affinity expiry index must survive"
    );
    Ok(())
}
