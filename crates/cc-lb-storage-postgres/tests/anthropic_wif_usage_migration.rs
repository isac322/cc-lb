use anyhow::Result;

#[tokio::test]
async fn anthropic_wif_usage_migration_preserves_rows_and_index() -> Result<()> {
    let Some(url) = std::env::var("CI_POSTGRES_URL")
        .ok()
        .or_else(|| std::env::var("PG_URL").ok())
    else {
        eprintln!("skip: CI_POSTGRES_URL or PG_URL not set");
        return Ok(());
    };
    let isolated = crate::pg_test_support::IsolatedPg::create_empty(&url).await?;
    let result: Result<()> = async {
        let pool = isolated.pool(1).await?;
        let mut conn = pool.acquire().await?;
        let migrator = sqlx::migrate!("./migrations");
        migrator.run_direct(Some(198), &mut *conn, false).await?;
        let upstream_id = uuid::Uuid::new_v4();
        sqlx::query("INSERT INTO upstream_spec_v1 (id, name, kind, spec_revision, created_at, updated_at) VALUES ($1, 'old', 'anthropic_api_key', 1, NOW(), NOW())")
            .bind(upstream_id).execute(&mut *conn).await?;
        let insert = "INSERT INTO upstream_api_usage_v1 (upstream_id, attribution, subject_id, bucket_width_secs, bucket_start_unix_secs, model, output_tokens, observed_at_unix_secs) VALUES ($1, $2, 'subject', 3600, 0, 'claude-test', 7, 42)";
        for attribution in ["api_key", "workspace"] {
            sqlx::query(insert).bind(upstream_id).bind(attribution).execute(&mut *conn).await?;
        }
        migrator.run_direct(Some(200), &mut *conn, false).await?;
        sqlx::query(insert).bind(upstream_id).bind("service_account").execute(&mut *conn).await?;
        let rows: Vec<(String, i64, i64)> = sqlx::query_as("SELECT attribution, output_tokens, observed_at_unix_secs FROM upstream_api_usage_v1 ORDER BY attribution").fetch_all(&mut *conn).await?;
        assert_eq!(rows, ["api_key", "service_account", "workspace"].map(|attribution| (attribution.to_owned(), 7, 42)));
        let validated: bool = sqlx::query_scalar("SELECT convalidated FROM pg_constraint WHERE conrelid = 'upstream_api_usage_v1'::regclass AND conname = 'upstream_api_usage_v1_attribution_check'").fetch_one(&mut *conn).await?;
        assert!(validated);
        let index_count: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_indexes WHERE schemaname = current_schema() AND indexname = 'upstream_api_usage_v1_bucket_start_idx'").fetch_one(&mut *conn).await?;
        assert_eq!(index_count, 1);
        Ok(())
    }.await;
    isolated.drop().await?;
    result
}
