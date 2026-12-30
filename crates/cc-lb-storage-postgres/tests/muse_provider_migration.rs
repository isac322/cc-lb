use anyhow::Result;
use cc_lb_storage_api::UpstreamAffinityKind;
use sqlx::{AssertSqlSafe, PgConnection};

const PRE_MUSE_VERSION: i64 = 205;
const PRE_GEMINI_RESOURCE_VERSION: i64 = 209;
const PRE_GEMINI_INTERACTION_VERSION: i64 = 213;

/// Every upstream kind that existed before the Muse migration, with nondefault
/// revisions, a federated record, and rows in each table whose checks change.
const PRE_MUSE_ROWS: &str = r#"
INSERT INTO upstream_spec_v1 (
    id, name, kind, credential_mode, base_url, spec_revision, created_at, updated_at, deleted_at,
    workspace_id, owner_epoch, vertex_project_id, vertex_location, vertex_api_version,
    vertex_express, vertex_credential_type, vertex_quota_project_id, billing_identity_revision,
    wif_auth_revision
) VALUES
    ('00000000-0000-0000-0000-000000000001', 'a-key', 'anthropic_api_key', 'stored_secret', 'https://a.test/', 7, NOW(), NOW(), NULL, 'ws', 3, NULL, NULL, NULL, NULL, NULL, NULL, 5, 6),
    ('00000000-0000-0000-0000-000000000002', 'a-wif', 'anthropic_api_key', 'wif', NULL, 8, NOW(), NOW(), NULL, 'ws2', 4, NULL, NULL, NULL, NULL, NULL, NULL, 6, 7),
    ('00000000-0000-0000-0000-000000000003', 'a-oauth', 'anthropic_oauth', 'oauth', NULL, 9, NOW(), NOW(), NULL, NULL, 5, NULL, NULL, NULL, NULL, NULL, NULL, 7, 8),
    ('00000000-0000-0000-0000-000000000004', 'o-key', 'openai_api_key', 'stored_secret', NULL, 2, NOW(), NOW(), NULL, NULL, 0, NULL, NULL, NULL, NULL, NULL, NULL, 2, 2),
    ('00000000-0000-0000-0000-000000000005', 'o-oauth', 'openai_oauth', 'oauth', NULL, 3, NOW(), NOW(), NULL, NULL, 0, NULL, NULL, NULL, NULL, NULL, NULL, 2, 3),
    ('00000000-0000-0000-0000-000000000006', 'g-key', 'gemini_api_key', 'stored_secret', NULL, 4, NOW(), NOW(), NULL, NULL, 0, NULL, NULL, NULL, NULL, NULL, NULL, 3, 2),
    ('00000000-0000-0000-0000-000000000007', 'g-oauth', 'gemini_oauth', 'oauth', NULL, 5, NOW(), NOW(), NULL, NULL, 0, NULL, NULL, NULL, NULL, NULL, NULL, 4, 1),
    ('00000000-0000-0000-0000-000000000008', 'v-key', 'vertex_api_key', 'stored_secret', NULL, 6, NOW(), NOW(), NULL, NULL, 0, 'test-project', 'global', 'v1', FALSE, NULL, NULL, 5, 1),
    ('00000000-0000-0000-0000-000000000009', 'v-cred', 'vertex_credential', 'stored_secret', NULL, 7, NOW(), NOW(), NULL, NULL, 0, 'test-project', 'us-central1', 'v1beta1', FALSE, 'service_account', 'quota-project', 6, 1),
    ('00000000-0000-0000-0000-00000000000a', 'x-key', 'xai_api_key', 'stored_secret', NULL, 8, NOW(), NOW(), NULL, NULL, 0, NULL, NULL, NULL, NULL, NULL, NULL, 7, 1),
    ('00000000-0000-0000-0000-00000000000b', 'x-oauth', 'xai_oauth', 'oauth', NULL, 9, NOW(), NOW(), NULL, NULL, 0, NULL, NULL, NULL, NULL, NULL, NULL, 8, 1),
    ('00000000-0000-0000-0000-00000000000c', 'x-key', 'xai_api_key', 'stored_secret', NULL, 9, NOW(), NOW(), NOW(), NULL, 0, NULL, NULL, NULL, NULL, NULL, NULL, 8, 1);
INSERT INTO upstream_wif_config_v1 (upstream_id, config_json, config_hash)
    VALUES ('00000000-0000-0000-0000-000000000002', '{"k":1}', 'hash');
INSERT INTO upstream_oauth_token_v1 (upstream_id, oauth_credentials_ciphertext, created_at, updated_at, oauth_token_generation)
    VALUES ('00000000-0000-0000-0000-00000000000b', '\x0304', NOW(), NOW(), 11);
INSERT INTO upstream_api_key_stop_v1 (upstream_id, reason, model, generation, failures, billing_kind)
    VALUES ('00000000-0000-0000-0000-00000000000a', 'billing', 'grok', '00000000-0000-0000-0000-000000000001', 2, 'xai_zero_rpm');
INSERT INTO upstream_affinity_v1 (principal_id, provider, kind, value_sha256, upstream_id, owner_epoch, observed_at_unix_secs, expires_at_unix_secs)
    VALUES ('p', 'xai', 'xai_video_request', sha256('v'), '00000000-0000-0000-0000-00000000000a', 3, 1, 9);
INSERT INTO upstream_subscription_quota_latest_v1 (upstream_id, "window", source, observed_at_unix_millis, sample_id, utilization, ingested_at_unix_millis, credits_json)
    VALUES ('00000000-0000-0000-0000-00000000000b', 'xai_monthly', 'api', 1, '00000000-0000-0000-0000-000000000001', 0.2, 1, '{"balance":"17"}');
INSERT INTO upstream_subscription_quota_checkpoints_v1 (upstream_id, "window", source, changed_at_unix_millis, sample_id, semantic_fingerprint, utilization, ingested_at_unix_millis)
    VALUES ('00000000-0000-0000-0000-00000000000b', 'xai_monthly', 'api', 1, '00000000-0000-0000-0000-000000000001', sha256('f'), 0.2, 1);
INSERT INTO pool_subscription_quota_history_v2 (provider, snapshot_at_unix_secs, quota_window, utilization, weighted_utilization_sum, capacity_ratio_sum, eligible_upstreams, contributing_upstreams, stale_upstreams, missing_observation_upstreams, missing_metadata_upstreams, header_contributing_upstreams, api_contributing_upstreams, computed_at_unix_millis, policy_version)
    VALUES ('xai', 1, 'xai_weekly', 0.2, 0.2, 1, 1, 1, 0, 0, 0, 0, 1, 1, 3);
"#;

const MUSE_ROWS: &str = r#"
INSERT INTO upstream_spec_v1 (id, name, kind, credential_mode, spec_revision, created_at, updated_at)
    VALUES ('00000000-0000-0000-0000-0000000000a1', 'm-key', 'muse_api_key', 'stored_secret', 1, NOW(), NOW()),
           ('00000000-0000-0000-0000-0000000000a2', 'm-oauth', 'muse_oauth', 'oauth', 1, NOW(), NOW());
INSERT INTO upstream_api_key_stop_v1 (upstream_id, reason, model, generation, billing_kind)
    VALUES ('00000000-0000-0000-0000-0000000000a1', 'billing', 'muse', '00000000-0000-0000-0000-000000000001', 'muse_billing_error');
INSERT INTO upstream_affinity_v1 (principal_id, provider, kind, value_sha256, upstream_id, observed_at_unix_secs)
    SELECT 'p', 'muse', kind, sha256('v'), '00000000-0000-0000-0000-0000000000a1', 1
    FROM unnest(ARRAY['muse_file_id', 'muse_container_id', 'muse_video_id', 'muse_3d_job_id']) AS kind;
INSERT INTO upstream_subscription_quota_latest_v1 (upstream_id, "window", source, observed_at_unix_millis, sample_id, ingested_at_unix_millis)
    SELECT '00000000-0000-0000-0000-0000000000a2', w, 'api', 1, '00000000-0000-0000-0000-000000000001', 1
    FROM unnest(ARRAY['muse_5h', 'muse_7d']) AS w;
INSERT INTO upstream_subscription_quota_checkpoints_v1 (upstream_id, "window", source, changed_at_unix_millis, sample_id, semantic_fingerprint, ingested_at_unix_millis)
    SELECT '00000000-0000-0000-0000-0000000000a2', w, 'api', 1, '00000000-0000-0000-0000-000000000001', sha256('f'), 1
    FROM unnest(ARRAY['muse_5h', 'muse_7d']) AS w;
INSERT INTO pool_subscription_quota_history_v2 (provider, snapshot_at_unix_secs, quota_window, weighted_utilization_sum, capacity_ratio_sum, eligible_upstreams, contributing_upstreams, stale_upstreams, missing_observation_upstreams, missing_metadata_upstreams, header_contributing_upstreams, api_contributing_upstreams, computed_at_unix_millis)
    SELECT 'muse', 1, w, 0, 1, 1, 1, 0, 0, 0, 0, 1, 1
    FROM unnest(ARRAY['muse_5h', 'muse_7d']) AS w;
"#;

const TABLES: [&str; 8] = [
    "upstream_spec_v1",
    "upstream_wif_config_v1",
    "upstream_oauth_token_v1",
    "upstream_api_key_stop_v1",
    "upstream_affinity_v1",
    "upstream_subscription_quota_latest_v1",
    "upstream_subscription_quota_checkpoints_v1",
    "pool_subscription_quota_history_v2",
];

/// Every column except the one that a later migration adds.
async fn dump(conn: &mut PgConnection, table: &str) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT (to_jsonb(t) - 'vertex_fallback_locations')::text FROM {table} t ORDER BY 1"
    )))
    .fetch_all(conn)
    .await?)
}

/// The Vertex location and Live handle migrations follow the Muse one.
#[tokio::test]
async fn upgrade_from_the_muse_schema_keeps_every_row() -> Result<()> {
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
        migrator
            .run_direct(Some(PRE_MUSE_VERSION + 1), &mut *conn, false)
            .await?;
        for rows in [PRE_MUSE_ROWS, MUSE_ROWS] {
            sqlx::raw_sql(rows).execute(&mut *conn).await?;
        }
        let mut before = Vec::new();
        for table in TABLES {
            before.push((table, dump(&mut conn, table).await?));
        }

        migrator.run_direct(None, &mut *conn, false).await?;

        for (table, rows) in before {
            assert_eq!(dump(&mut conn, table).await?, rows, "{table}");
        }
        let with_fallbacks: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM upstream_spec_v1 WHERE cardinality(vertex_fallback_locations) > 0",
        )
        .fetch_one(&mut *conn)
        .await?;
        assert_eq!(with_fallbacks, 0);
        sqlx::raw_sql(
            "UPDATE upstream_spec_v1 SET vertex_fallback_locations = ARRAY['eu'] WHERE name = 'v-cred';
             UPDATE upstream_affinity_v1 SET observed_at_unix_secs = 2;
             INSERT INTO upstream_affinity_v1 (principal_id, provider, kind, value_sha256, upstream_id, observed_at_unix_secs)
             SELECT 'p', 'gemini', 'gemini_live_handle', sha256('v'), id, 1 FROM upstream_spec_v1 WHERE name = 'v-cred';",
        )
        .execute(&mut *conn)
        .await?;
        Ok(())
    }
    .await;
    isolated.drop().await?;
    result
}

#[tokio::test]
async fn muse_upgrade_preserves_rows_and_widens_checks() -> Result<()> {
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
        migrator
            .run_direct(Some(PRE_MUSE_VERSION), &mut *conn, false)
            .await?;
        sqlx::raw_sql(PRE_MUSE_ROWS).execute(&mut *conn).await?;
        assert!(
            sqlx::raw_sql(MUSE_ROWS).execute(&mut *conn).await.is_err(),
            "the previous schema must not know Muse"
        );
        let mut before = Vec::new();
        for table in TABLES {
            let rows = dump(&mut conn, table).await?;
            assert!(!rows.is_empty(), "{table} fixture is empty");
            before.push((table, rows));
        }

        migrator.run_direct(None, &mut *conn, false).await?;

        for (table, rows) in before {
            assert_eq!(dump(&mut conn, table).await?, rows, "{table}");
        }
        sqlx::raw_sql(MUSE_ROWS).execute(&mut *conn).await?;

        for (kind, mode) in [
            ("muse", "stored_secret"),
            ("muse_wif", "stored_secret"),
            ("muse_api_key", "wif"),
            ("muse_oauth", "wif"),
            ("muse_api_key", "oauth"),
            ("muse_api_key", "unknown"),
        ] {
            let result = sqlx::query(
                "INSERT INTO upstream_spec_v1 (id, name, kind, credential_mode, spec_revision, created_at, updated_at)
                 VALUES (gen_random_uuid(), 'bad', $1, $2, 1, NOW(), NOW())",
            )
            .bind(kind)
            .bind(mode)
            .execute(&mut *conn)
            .await;
            assert!(result.is_err(), "{kind}/{mode} must be rejected");
        }
        for invalid in [
            "UPDATE upstream_affinity_v1 SET kind = 'muse_unknown_id'",
            "UPDATE upstream_subscription_quota_latest_v1 SET \"window\" = 'muse_30d'",
            "UPDATE pool_subscription_quota_history_v2 SET provider = 'meta'",
            "UPDATE upstream_api_key_stop_v1 SET billing_kind = 'muse_unknown'",
        ] {
            assert!(
                sqlx::query(invalid).execute(&mut *conn).await.is_err(),
                "{invalid}"
            );
        }
        Ok(())
    }
    .await;
    isolated.drop().await?;
    result
}

/// Bindings of every kind the previous schema knew survive the upgrade.
#[tokio::test]
async fn gemini_resource_upgrade_keeps_every_affinity_kind() -> Result<()> {
    affinity_kind_upgrade_keeps_every_binding(
        PRE_GEMINI_RESOURCE_VERSION,
        &["gemini_file_id", "gemini_voice", "gemini_interaction_id"],
    )
    .await
}

#[tokio::test]
async fn gemini_interaction_upgrade_keeps_every_affinity_kind() -> Result<()> {
    affinity_kind_upgrade_keeps_every_binding(
        PRE_GEMINI_INTERACTION_VERSION,
        &["gemini_interaction_id"],
    )
    .await
}

async fn affinity_kind_upgrade_keeps_every_binding(
    previous_version: i64,
    new_kinds: &[&str],
) -> Result<()> {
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
        migrator
            .run_direct(Some(previous_version), &mut *conn, false)
            .await?;
        sqlx::raw_sql(PRE_MUSE_ROWS).execute(&mut *conn).await?;
        let insert = "INSERT INTO upstream_affinity_v1 (principal_id, provider, kind, value_sha256, upstream_id, owner_epoch, observed_at_unix_secs, expires_at_unix_secs) \
                      SELECT 'upgrade', 'any', $1, sha256('v'), id, 4, 5, $2 FROM upstream_spec_v1 WHERE name = 'v-cred'";
        for (index, kind) in UpstreamAffinityKind::ALL.into_iter().enumerate() {
            let result = sqlx::query(insert)
                .bind(kind.as_str())
                .bind((index % 2 == 0).then_some(900_i64))
                .execute(&mut *conn)
                .await;
            assert_eq!(
                result.is_err(),
                new_kinds.contains(&kind.as_str()),
                "{kind:?}"
            );
        }
        let before = dump(&mut conn, "upstream_affinity_v1").await?;
        assert_eq!(
            before.len(),
            UpstreamAffinityKind::ALL.len() - new_kinds.len() + 1
        );

        migrator.run_direct(None, &mut *conn, false).await?;

        assert_eq!(dump(&mut conn, "upstream_affinity_v1").await?, before);
        for kind in new_kinds {
            sqlx::query(insert)
                .bind(*kind)
                .bind(None::<i64>)
                .execute(&mut *conn)
                .await?;
        }
        // Rows from before the upgrade stay writable.
        sqlx::query("UPDATE upstream_affinity_v1 SET observed_at_unix_secs = 6")
            .execute(&mut *conn)
            .await?;
        let unknown = sqlx::query(insert)
            .bind("gemini_unknown")
            .bind(None::<i64>)
            .execute(&mut *conn)
            .await;
        assert!(unknown.is_err());
        Ok(())
    }
    .await;
    isolated.drop().await?;
    result
}
