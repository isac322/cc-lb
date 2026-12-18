use sqlx::{Connection, SqliteConnection};

#[tokio::test]
async fn anthropic_wif_usage_migration_preserves_rows_and_index()
-> Result<(), Box<dyn std::error::Error>> {
    let mut conn = SqliteConnection::connect("sqlite::memory:").await?;
    let migrator = sqlx::migrate!("./migrations");
    migrator.run_direct(Some(152), &mut conn, false).await?;
    sqlx::query("INSERT INTO upstream_spec_v1 (id, name, kind, created_at, updated_at) VALUES ('u', 'old', 'anthropic_api_key', 1, 1)")
        .execute(&mut conn).await?;
    let insert = "INSERT INTO upstream_api_usage_v1 (upstream_id, attribution, subject_id, bucket_width_secs, bucket_start_unix_secs, model, output_tokens, observed_at_unix_secs) VALUES ('u', ?, 'subject', 3600, 0, 'claude-test', 7, 42)";
    for attribution in ["api_key", "workspace"] {
        sqlx::query(insert)
            .bind(attribution)
            .execute(&mut conn)
            .await?;
    }
    migrator.run_direct(Some(153), &mut conn, false).await?;
    sqlx::query(insert)
        .bind("service_account")
        .execute(&mut conn)
        .await?;
    let rows: Vec<(String, i64, i64)> = sqlx::query_as("SELECT attribution, output_tokens, observed_at_unix_secs FROM upstream_api_usage_v1 ORDER BY attribution").fetch_all(&mut conn).await?;
    assert_eq!(
        rows,
        ["api_key", "service_account", "workspace"].map(|attribution| (
            attribution.to_owned(),
            7,
            42
        ))
    );
    let index_count: i64 = sqlx::query_scalar("SELECT count(*) FROM pragma_index_list('upstream_api_usage_v1') WHERE name = 'upstream_api_usage_v1_bucket_start_idx'").fetch_one(&mut conn).await?;
    assert_eq!(index_count, 1);
    Ok(())
}
