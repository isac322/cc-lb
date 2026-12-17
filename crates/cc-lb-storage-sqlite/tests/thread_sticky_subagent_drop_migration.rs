use sqlx::{Connection, SqliteConnection};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn fresh_schema_omits_sticky_subagent_storage() -> TestResult {
    let mut conn = SqliteConnection::connect("sqlite::memory:").await?;
    sqlx::migrate!("./migrations")
        .run_direct(None, &mut conn, false)
        .await?;
    assert_sticky_storage_removed(&mut conn).await
}

#[tokio::test]
async fn upgrade_drops_populated_sticky_subagent_storage() -> TestResult {
    let mut conn = SqliteConnection::connect("sqlite::memory:").await?;
    let migrator = sqlx::migrate!("./migrations");
    migrator.run_direct(Some(149), &mut conn, false).await?;
    sqlx::query(
        "INSERT INTO thread_sticky_subagent_v1
         (principal_id, observed_session_id, observed_at_unix_secs, expires_at_unix_secs)
         VALUES ('legacy-principal', 'legacy-session', 100, 200)",
    )
    .execute(&mut conn)
    .await?;

    migrator.run_direct(Some(150), &mut conn, false).await?;
    assert_sticky_storage_removed(&mut conn).await
}

async fn assert_sticky_storage_removed(conn: &mut SqliteConnection) -> TestResult {
    let sticky_objects = sqlx::query_scalar::<_, String>(
        "SELECT name FROM sqlite_schema WHERE tbl_name = 'thread_sticky_subagent_v1'",
    )
    .fetch_all(&mut *conn)
    .await?;
    assert!(
        sticky_objects.is_empty(),
        "unexpected sticky storage: {sticky_objects:?}"
    );

    let affinity_index_exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE tbl_name = 'upstream_affinity_v1'
         AND name = 'upstream_affinity_v1_expires_at_idx' AND type = 'index')",
    )
    .fetch_one(conn)
    .await?;
    assert!(
        affinity_index_exists,
        "the upstream affinity expiry index must survive"
    );
    Ok(())
}
