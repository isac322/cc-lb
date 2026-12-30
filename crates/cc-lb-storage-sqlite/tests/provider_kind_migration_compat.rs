use std::{error::Error, sync::Arc};

use cc_lb_storage_api::{
    MetaStore, StorageError, UpstreamAffinityKind, UpstreamCreate, UpstreamStore,
    upstream::UpstreamKind,
};
use cc_lb_storage_sqlite::SqliteStorage;
use sha2::{Digest, Sha256};
use sqlx::{
    AssertSqlSafe, SqlSafeStr,
    migrate::{MigrateError, Migration, MigrationType, Migrator},
};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const HISTORICAL_0003: &str = include_str!("fixtures/99b32/0003_principals_upstreams.sql");
const HISTORICAL_LAST_VERSION: i64 = 98;

// Provenance: 99b32d4caa0dc243d9526f3f4984a9c03a45160a contains 94 SQLite
// migrations through 0098. Comparing every file with 0bdf277c556f58b9807acc01657b2eeace76de33
// finds exactly one changed historical file: 0003. The other 93 are byte-identical.
// The fixture is that commit's exact 0003 (Git blob
// 0f8fcb6af0d0588a868b80e7b3e394a713bc2282); no SQL is synthesized or tracker
// checksum overwritten. This fingerprint pins each version and SQLx-computed
// SHA-384 checksum, in version order, so later edits cannot silently change the
// historical database used by this test. SQLx itself creates all migration rows.
fn historical_migrator() -> Migrator {
    let current = sqlx::migrate!("./migrations");
    let migrations: Vec<_> = current
        .iter()
        .filter(|migration| migration.version <= HISTORICAL_LAST_VERSION)
        .map(|migration| {
            if migration.version == 3 {
                Migration::new(
                    migration.version,
                    migration.description.clone(),
                    migration.migration_type,
                    HISTORICAL_0003.into_sql_str(),
                    migration.no_tx,
                )
            } else {
                migration.clone()
            }
        })
        .collect();
    assert_eq!(migrations.len(), 94, "historical migration catalog changed");
    let mut fingerprint = Sha256::new();
    for migration in &migrations {
        fingerprint.update(migration.version.to_be_bytes());
        fingerprint.update(migration.checksum.as_ref());
    }
    assert_eq!(
        fingerprint.finalize().as_slice(),
        &[
            0x00, 0x80, 0x01, 0x16, 0x06, 0x99, 0x22, 0x64, 0x5f, 0x24, 0xc8, 0xd2, 0x49, 0xf9,
            0xb3, 0xdc, 0xc6, 0x2a, 0x4c, 0xfd, 0xcb, 0x73, 0xa6, 0x27, 0x61, 0xc0, 0x08, 0x10,
            0x58, 0xc4, 0x64, 0xb6,
        ],
        "historical fixture no longer matches the actual 99b32 migration bytes"
    );
    Migrator::with_migrations(migrations)
}

async fn open(database_url: &str) -> TestResult<SqliteStorage> {
    Ok(cc_lb_storage_sqlite::open_sqlite(database_url, Arc::new(cc_lb_clock::SystemClock)).await?)
}

async fn seed_historical_upstreams(storage: &SqliteStorage) -> TestResult {
    for (id, name, kind, base_url, workspace_id, deleted_at) in [
        (
            Uuid::from_u128(1),
            "historical-api",
            "anthropic_api_key",
            Some("https://migration.example.test"),
            Some("historical-workspace"),
            None,
        ),
        (
            Uuid::from_u128(2),
            "historical-oauth",
            "anthropic_oauth",
            None,
            None,
            Some(1_030_i64),
        ),
    ] {
        sqlx::query(
            "INSERT INTO upstream_spec_v1 (
                id, name, kind, base_url, enabled, warmup_enabled,
                warmup_dialect_plugin, spec_revision, created_at, updated_at,
                deleted_at, workspace_id
             ) VALUES (?, ?, ?, ?, 0, 1, NULL, 7, 1000, 1020, ?, ?)",
        )
        .bind(id.to_string())
        .bind(name)
        .bind(kind)
        .bind(base_url)
        .bind(deleted_at)
        .bind(workspace_id)
        .execute(storage.pool())
        .await?;
        sqlx::query(
            "INSERT INTO upstream_status_v1 (
                upstream_id, last_apply_error, last_apply_at,
                last_warmup_at, updated_at
             ) VALUES (?, 'historical-status', 1010, 1005, 1020)",
        )
        .bind(id.to_string())
        .execute(storage.pool())
        .await?;
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
struct DurableRows {
    specs: Vec<String>,
    statuses: Vec<String>,
}

async fn durable_rows(storage: &SqliteStorage) -> TestResult<DurableRows> {
    Ok(DurableRows {
        specs: sqlx::query_scalar(
            "SELECT json_array(id, name, kind, base_url, enabled, warmup_enabled,
                warmup_dialect_plugin, spec_revision, created_at, updated_at,
                deleted_at, workspace_id)
             FROM upstream_spec_v1 ORDER BY id",
        )
        .fetch_all(storage.pool())
        .await?,
        statuses: sqlx::query_scalar(
            "SELECT json_array(upstream_id, last_apply_error, last_apply_at,
                last_warmup_at, updated_at)
             FROM upstream_status_v1 ORDER BY upstream_id",
        )
        .fetch_all(storage.pool())
        .await?,
    })
}

async fn assert_foreign_keys(storage: &SqliteStorage) -> TestResult {
    let enabled: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
        .fetch_one(storage.pool())
        .await?;
    assert_eq!(enabled, 1, "startup must leave foreign keys enabled");
    let violations = sqlx::query("PRAGMA foreign_key_check")
        .fetch_all(storage.pool())
        .await?;
    assert!(
        violations.is_empty(),
        "foreign-key violations: {violations:?}"
    );
    Ok(())
}

async fn assert_provider_writes(storage: &SqliteStorage) -> TestResult {
    for kind in [
        UpstreamKind::AnthropicApiKey,
        UpstreamKind::AnthropicOauth,
        UpstreamKind::OpenaiApiKey,
        UpstreamKind::OpenaiOauth,
        UpstreamKind::GeminiApiKey,
        UpstreamKind::GeminiOauth,
        UpstreamKind::XaiApiKey,
        UpstreamKind::XaiOauth,
        UpstreamKind::MuseApiKey,
        UpstreamKind::MuseOauth,
    ] {
        let id = Uuid::new_v4();
        let record = UpstreamStore::create(
            storage,
            UpstreamCreate {
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                id,
                name: format!("provider-{}", kind.as_str()),
                kind,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                api_key_access: None,
            },
        )
        .await?;
        assert_eq!(record.kind, kind);
        let stored = UpstreamStore::get_by_id(storage, id).await?;
        assert_eq!(stored.map(|record| record.kind), Some(kind));
    }
    Ok(())
}

async fn assert_reinitialize_is_noop(database_url: &str, storage: SqliteStorage) -> TestResult {
    let before = durable_rows(&storage).await?;
    let schema: Vec<String> = sqlx::query_scalar(
        "SELECT type || ':' || name || ':' || COALESCE(sql, '')
         FROM sqlite_master ORDER BY type, name",
    )
    .fetch_all(storage.pool())
    .await?;
    let applied: Vec<(i64, Vec<u8>)> = sqlx::query_as(
        "SELECT version, checksum FROM _sqlx_migrations WHERE success = 1 ORDER BY version",
    )
    .fetch_all(storage.pool())
    .await?;
    storage.pool().close().await;
    let reopened = open(database_url).await?;
    reopened.initialize().await?;
    assert_eq!(durable_rows(&reopened).await?, before);
    let after_schema: Vec<String> = sqlx::query_scalar(
        "SELECT type || ':' || name || ':' || COALESCE(sql, '')
         FROM sqlite_master ORDER BY type, name",
    )
    .fetch_all(reopened.pool())
    .await?;
    assert_eq!(after_schema, schema);
    let after_applied: Vec<(i64, Vec<u8>)> = sqlx::query_as(
        "SELECT version, checksum FROM _sqlx_migrations WHERE success = 1 ORDER BY version",
    )
    .fetch_all(reopened.pool())
    .await?;
    assert_eq!(after_applied, applied);
    assert_foreign_keys(&reopened).await?;
    reopened.pool().close().await;
    Ok(())
}

#[tokio::test]
async fn historical_database_initializes_and_preserves_upstreams() -> TestResult {
    let temp_dir = tempfile::tempdir()?;
    let database_url = format!(
        "sqlite://{}",
        temp_dir.path().join("historical.sqlite").display()
    );
    let historical = open(&database_url).await?;
    historical_migrator().run(historical.pool()).await?;
    let version: i64 = sqlx::query_scalar("SELECT MAX(version) FROM _sqlx_migrations")
        .fetch_one(historical.pool())
        .await?;
    assert_eq!(version, HISTORICAL_LAST_VERSION);
    seed_historical_upstreams(&historical).await?;
    let before = durable_rows(&historical).await?;
    historical.pool().close().await;

    let storage = open(&database_url).await?;
    let initialized = storage.initialize().await;
    // Check persisted data even when startup fails, before propagating its error.
    assert_eq!(durable_rows(&storage).await?, before);
    assert_foreign_keys(&storage).await?;
    initialized?;
    let applied: Vec<i64> = sqlx::query_scalar(
        "SELECT version FROM _sqlx_migrations WHERE version IN (99, 100) AND success = 1 ORDER BY version",
    )
    .fetch_all(storage.pool())
    .await?;
    assert_eq!(applied, vec![99, 100]);
    for id in [Uuid::from_u128(1), Uuid::from_u128(2)] {
        let record = storage.get_by_id(id).await?.expect("legacy record");
        assert!(
            record.vertex.is_none(),
            "legacy records must keep vertex=None"
        );
    }
    assert_provider_writes(&storage).await?;
    assert_reinitialize_is_noop(&database_url, storage).await
}

#[tokio::test]
async fn xai_kind_upgrade_preserves_owner_epoch_and_vertex_target() -> TestResult {
    let storage = open("sqlite::memory:").await?;
    let migration_catalog = sqlx::migrate!("./migrations");
    let pre_xai = migration_catalog
        .iter()
        .filter(|migration| migration.version < 138)
        .cloned()
        .collect();
    Migrator::with_migrations(pre_xai)
        .run(storage.pool())
        .await?;
    let id = Uuid::from_u128(0x138).to_string();
    sqlx::query(
        "INSERT INTO upstream_spec_v1 (
            id, name, kind, created_at, updated_at, workspace_id, owner_epoch,
            vertex_project_id, vertex_location, vertex_api_version, vertex_express
         ) VALUES (?, 'vertex-before-xai', 'vertex_api_key', 1000, 1000,
                   'workspace-before-xai', 42, 'test-project', 'global', 'v1', 0)",
    )
    .bind(&id)
    .execute(storage.pool())
    .await?;

    storage.initialize().await?;
    let preserved: (i64, String, String, String, String, i64) = sqlx::query_as(
        "SELECT owner_epoch, workspace_id, vertex_project_id, vertex_location,
                vertex_api_version, vertex_express FROM upstream_spec_v1 WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(storage.pool())
    .await?;
    assert_eq!(
        preserved,
        (
            42,
            "workspace-before-xai".into(),
            "test-project".into(),
            "global".into(),
            "v1".into(),
            0
        ),
    );
    assert!(
        sqlx::query("UPDATE upstream_spec_v1 SET owner_epoch = -1 WHERE id = ?")
            .bind(&id)
            .execute(storage.pool())
            .await
            .is_err()
    );
    assert_provider_writes(&storage).await?;
    assert_foreign_keys(&storage).await
}

#[tokio::test]
async fn fresh_database_initializes_and_stores_all_provider_kinds() -> TestResult {
    let temp_dir = tempfile::tempdir()?;
    let database_url = format!(
        "sqlite://{}",
        temp_dir.path().join("fresh.sqlite").display()
    );
    let storage = open(&database_url).await?;
    storage.initialize().await?;
    assert_provider_writes(&storage).await?;
    assert_foreign_keys(&storage).await?;
    assert_reinitialize_is_noop(&database_url, storage).await
}

#[tokio::test]
async fn startup_rejects_genuinely_modified_migration() -> TestResult {
    let temp_dir = tempfile::tempdir()?;
    let database_url = format!(
        "sqlite://{}",
        temp_dir.path().join("modified.sqlite").display()
    );
    let storage = open(&database_url).await?;
    let current = sqlx::migrate!("./migrations");
    let migrations = current
        .iter()
        .map(|migration| {
            if migration.version == 3 {
                Migration::new(
                    migration.version,
                    migration.description.clone(),
                    migration.migration_type,
                    AssertSqlSafe(format!(
                        "{}\n-- distinct historical migration\n",
                        migration.sql.as_str()
                    ))
                    .into_sql_str(),
                    migration.no_tx,
                )
            } else {
                migration.clone()
            }
        })
        .collect();
    Migrator::with_migrations(migrations)
        .run(storage.pool())
        .await?;
    let result = storage.initialize().await;
    assert!(
        matches!(&result, Err(StorageError::Fatal { message })
            if message == &MigrateError::VersionMismatch(3).to_string()),
        "modified migration must be rejected: {result:?}"
    );
    Ok(())
}

#[tokio::test]
async fn startup_rejects_genuinely_unknown_migration() -> TestResult {
    let temp_dir = tempfile::tempdir()?;
    let database_url = format!(
        "sqlite://{}",
        temp_dir.path().join("unknown.sqlite").display()
    );
    let storage = open(&database_url).await?;
    let current = sqlx::migrate!("./migrations");
    let unknown_version = current
        .iter()
        .map(|migration| migration.version)
        .max()
        .ok_or("empty migration catalog")?
        + 1;
    let mut migrations: Vec<_> = current.iter().cloned().collect();
    migrations.push(Migration::new(
        unknown_version,
        "unknown schema change".into(),
        MigrationType::Simple,
        "CREATE TABLE unknown_schema_change (id INTEGER PRIMARY KEY);".into_sql_str(),
        false,
    ));
    Migrator::with_migrations(migrations)
        .run(storage.pool())
        .await?;
    let result = storage.initialize().await;
    assert!(
        matches!(&result, Err(StorageError::Fatal { message })
            if message == &MigrateError::VersionMissing(unknown_version).to_string()),
        "unknown migration must be rejected: {result:?}"
    );
    Ok(())
}

const PRE_MUSE_VERSION: i64 = 158;
const PRE_GEMINI_RESOURCE_VERSION: i64 = 162;
const PRE_GEMINI_INTERACTION_VERSION: i64 = 165;

/// Every upstream kind that existed before the Muse migration, plus a deleted
/// record and a federated one, with nondefault revisions and one row in every
/// table that references an upstream or lists provider values.
const PRE_MUSE_ROWS: &str = r#"
INSERT INTO upstream_spec_v1 (
    id, name, kind, credential_mode, base_url, enabled, warmup_enabled, warmup_dialect_plugin,
    spec_revision, created_at, updated_at, deleted_at, workspace_id, owner_epoch,
    vertex_project_id, vertex_location, vertex_api_version, vertex_express,
    vertex_credential_type, vertex_quota_project_id, billing_identity_revision, wif_auth_revision
) VALUES
    ('a-key', 'a-key', 'anthropic_api_key', 'stored_secret', 'https://a.test/', 0, 1, '{"wasm_registry_id":"w"}', 7, 10, 20, NULL, 'ws', 3, NULL, NULL, NULL, NULL, NULL, NULL, 5, 6),
    ('a-wif', 'a-wif', 'anthropic_api_key', 'wif', NULL, 1, 0, NULL, 8, 11, 21, NULL, 'ws2', 4, NULL, NULL, NULL, NULL, NULL, NULL, 6, 7),
    ('a-oauth', 'a-oauth', 'anthropic_oauth', 'oauth', NULL, 1, 1, NULL, 9, 12, 22, NULL, NULL, 5, NULL, NULL, NULL, NULL, NULL, NULL, 7, 8),
    ('o-key', 'o-key', 'openai_api_key', 'stored_secret', NULL, 1, 0, NULL, 2, 13, 23, NULL, NULL, 0, NULL, NULL, NULL, NULL, NULL, NULL, 2, 2),
    ('o-oauth', 'o-oauth', 'openai_oauth', 'oauth', NULL, 1, 0, NULL, 3, 14, 24, NULL, NULL, 0, NULL, NULL, NULL, NULL, NULL, NULL, 2, 3),
    ('g-key', 'g-key', 'gemini_api_key', 'stored_secret', NULL, 1, 0, NULL, 4, 15, 25, NULL, NULL, 0, NULL, NULL, NULL, NULL, NULL, NULL, 3, 2),
    ('g-oauth', 'g-oauth', 'gemini_oauth', 'oauth', NULL, 1, 0, NULL, 5, 16, 26, NULL, NULL, 0, NULL, NULL, NULL, NULL, NULL, NULL, 4, 1),
    ('v-key', 'v-key', 'vertex_api_key', 'stored_secret', NULL, 1, 0, NULL, 6, 17, 27, NULL, NULL, 0, 'test-project', 'global', 'v1', 0, NULL, NULL, 5, 1),
    ('v-cred', 'v-cred', 'vertex_credential', 'stored_secret', NULL, 1, 0, NULL, 7, 18, 28, NULL, NULL, 0, 'test-project', 'us-central1', 'v1beta1', 0, 'service_account', 'quota-project', 6, 1),
    ('x-key', 'x-key', 'xai_api_key', 'stored_secret', NULL, 1, 0, NULL, 8, 19, 29, NULL, NULL, 0, NULL, NULL, NULL, NULL, NULL, NULL, 7, 1),
    ('x-oauth', 'x-oauth', 'xai_oauth', 'oauth', NULL, 1, 0, NULL, 9, 20, 30, NULL, NULL, 0, NULL, NULL, NULL, NULL, NULL, NULL, 8, 1),
    ('x-gone', 'x-key', 'xai_api_key', 'stored_secret', NULL, 0, 0, NULL, 9, 20, 30, 31, NULL, 0, NULL, NULL, NULL, NULL, NULL, NULL, 8, 1);
INSERT INTO upstream_api_key_secret_v1 (upstream_id, api_key_ciphertext, created_at, updated_at)
    VALUES ('a-key', x'0102', 1, 2);
UPDATE upstream_spec_v1 SET billing_identity_revision = 5 WHERE id = 'a-key';
INSERT INTO upstream_oauth_token_v1 (upstream_id, oauth_credentials_ciphertext, created_at, updated_at, oauth_token_generation, never_refresh)
    VALUES ('x-oauth', x'0304', 1, 2, 11, 1);
INSERT INTO upstream_status_v1 (upstream_id, last_apply_error, last_apply_at, last_warmup_at, updated_at)
    VALUES ('a-oauth', 'network', 1, 2, 3);
INSERT INTO upstream_api_key_details_v1 (upstream_id, verified, key_class, key_hint, needs_workspace, capabilities_json, access_revision, created_at_unix_secs, updated_at_unix_secs)
    VALUES ('a-key', 1, 'org_scoped', 'hint', 0, '{}', 4, 1, 2);
INSERT INTO warmup_attempts_v1 (id, upstream_id, attempted_at_unix_secs, scheduled_for_unix_secs, trigger, outcome, reason, upstream_spec_revision)
    VALUES ('attempt', 'a-oauth', 1, 1, 'manual', 'success', 'cycle_advanced', 9);
INSERT INTO upstream_wif_config_v1 (upstream_id, config_json, config_hash, created_at, updated_at)
    VALUES ('a-wif', '{"k":1}', 'hash', 1, 2);
INSERT INTO upstream_wif_billing_history_v1 (upstream_id, backfill_identity_revision, ignore_through_unix_secs)
    VALUES ('a-wif', 6, 9);
INSERT INTO upstream_wif_recheck_v1 (id, upstream_id, spec_revision, requested_by, requested_at, expires_at)
    VALUES ('recheck', 'a-wif', 8, 'admin', 1, 2);
INSERT INTO upstream_api_key_stop_v1 (upstream_id, reason, model, generation, failures, next_probe_at_ms, created_at_ms, updated_at_ms, billing_kind, last_probe_at_ms)
    VALUES ('x-key', 'billing', 'grok', 'gen', 2, 5, 1, 2, 'xai_zero_rpm', 4);
INSERT INTO upstream_api_usage_v1 (upstream_id, attribution, subject_id, bucket_width_secs, bucket_start_unix_secs, model, output_tokens, observed_at_unix_secs)
    VALUES ('a-wif', 'service_account', 'subject', 3600, 0, 'claude-test', 7, 42);
INSERT INTO upstream_links_v1 (source_upstream_id, target_upstream_id, relation, note, created_at_unix_secs)
    VALUES ('a-oauth', 'a-key', 'subscription_credits', 'note', 1);
INSERT INTO upstream_credit_grants_v1 (upstream_id, total_amount_usd_micros, baseline_spent_usd_micros, tracking_start_unix_secs, updated_at_unix_secs)
    VALUES ('a-key', 100, 5, 1, 2);
INSERT INTO upstream_affinity_v1 (principal_id, provider, kind, value_sha256, upstream_id, owner_epoch, observed_at_unix_secs, expires_at_unix_secs)
    VALUES ('p', 'xai', 'xai_video_request', zeroblob(32), 'x-key', 3, 1, 9);
INSERT INTO upstream_subscription_quota_latest_v1 (upstream_id, window, source, observed_at_unix_millis, sample_id, utilization, ingested_at_unix_millis, credits_json)
    VALUES ('x-oauth', 'xai_monthly', 'api', 1, 's', 0.2, 1, '{"balance":"17"}');
INSERT INTO upstream_subscription_quota_checkpoints_v1 (upstream_id, window, source, changed_at_unix_millis, sample_id, semantic_fingerprint, utilization, ingested_at_unix_millis, credits_json)
    VALUES ('x-oauth', 'xai_monthly', 'api', 1, 's', zeroblob(32), 0.2, 1, '{"balance":"17"}');
INSERT INTO pool_subscription_quota_history_v1 (provider, snapshot_at_unix_secs, quota_window, utilization, weighted_utilization_sum, capacity_ratio_sum, eligible_upstreams, contributing_upstreams, stale_upstreams, missing_observation_upstreams, missing_metadata_upstreams, header_contributing_upstreams, api_contributing_upstreams, computed_at_unix_millis, policy_version)
    VALUES ('xai', 1, 'xai_weekly', 0.2, 0.2, 1, 1, 1, 0, 0, 0, 0, 1, 1, 3);
"#;

const MUSE_ROWS: &str = r#"
INSERT INTO upstream_spec_v1 (id, name, kind, credential_mode, created_at, updated_at)
    VALUES ('m-key', 'm-key', 'muse_api_key', 'stored_secret', 1, 1),
           ('m-oauth', 'm-oauth', 'muse_oauth', 'oauth', 1, 1);
INSERT INTO upstream_api_key_stop_v1 (upstream_id, reason, model, generation, created_at_ms, updated_at_ms, billing_kind)
    VALUES ('m-key', 'billing', 'muse', 'gen', 1, 1, 'muse_billing_error');
INSERT INTO upstream_affinity_v1 (principal_id, provider, kind, value_sha256, upstream_id, observed_at_unix_secs)
    VALUES ('p', 'muse', 'muse_file_id', zeroblob(32), 'm-key', 1),
           ('p', 'muse', 'muse_container_id', zeroblob(32), 'm-key', 1),
           ('p', 'muse', 'muse_video_id', zeroblob(32), 'm-key', 1),
           ('p', 'muse', 'muse_3d_job_id', zeroblob(32), 'm-key', 1);
INSERT INTO upstream_subscription_quota_latest_v1 (upstream_id, window, source, observed_at_unix_millis, sample_id, ingested_at_unix_millis)
    VALUES ('m-oauth', 'muse_5h', 'api', 1, 's', 1), ('m-oauth', 'muse_7d', 'api', 1, 's', 1);
INSERT INTO upstream_subscription_quota_checkpoints_v1 (upstream_id, window, source, changed_at_unix_millis, sample_id, semantic_fingerprint, ingested_at_unix_millis)
    VALUES ('m-oauth', 'muse_5h', 'api', 1, 's', zeroblob(32), 1), ('m-oauth', 'muse_7d', 'api', 1, 's', zeroblob(32), 1);
INSERT INTO pool_subscription_quota_history_v1 (provider, snapshot_at_unix_secs, quota_window, weighted_utilization_sum, capacity_ratio_sum, eligible_upstreams, contributing_upstreams, stale_upstreams, missing_observation_upstreams, missing_metadata_upstreams, header_contributing_upstreams, api_contributing_upstreams, computed_at_unix_millis)
    VALUES ('muse', 1, 'muse_5h', 0, 1, 1, 1, 0, 0, 0, 0, 1, 1), ('muse', 1, 'muse_7d', 0, 1, 1, 1, 0, 0, 0, 0, 1, 1);
"#;

/// Tables the migration rebuilds, and every other table that references an upstream.
const MUSE_MIGRATION_TABLES: [&str; 16] = [
    "upstream_spec_v1",
    "upstream_api_key_secret_v1",
    "upstream_oauth_token_v1",
    "upstream_status_v1",
    "upstream_api_key_details_v1",
    "warmup_attempts_v1",
    "upstream_wif_config_v1",
    "upstream_wif_billing_history_v1",
    "upstream_wif_recheck_v1",
    "upstream_api_key_stop_v1",
    "upstream_api_usage_v1",
    "upstream_links_v1",
    "upstream_credit_grants_v1",
    "upstream_affinity_v1",
    "upstream_subscription_quota_latest_v1",
    "upstream_subscription_quota_checkpoints_v1",
];

/// Every column except the one that a later migration adds.
async fn dump_table(storage: &SqliteStorage, table: &str) -> TestResult<Vec<String>> {
    let columns: String = sqlx::query_scalar(
        "SELECT group_concat('quote(\"' || name || '\")', ' || ''|'' || ') FROM pragma_table_info(?)
         WHERE name <> 'vertex_fallback_locations'",
    )
    .bind(table)
    .fetch_one(storage.pool())
    .await?;
    Ok(sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT {columns} FROM {table} ORDER BY 1"
    )))
    .fetch_all(storage.pool())
    .await?)
}

/// Leaves out the one index that a later migration adds to an older table.
async fn indexes_and_triggers(storage: &SqliteStorage) -> TestResult<Vec<(String, String)>> {
    Ok(sqlx::query_as(
        "SELECT name, sql FROM sqlite_master
         WHERE type IN ('index', 'trigger') AND sql IS NOT NULL
           AND name <> 'upstream_subscription_metadata_v1_organization_idx' ORDER BY name",
    )
    .fetch_all(storage.pool())
    .await?)
}

async fn open_at(version: i64) -> TestResult<SqliteStorage> {
    let storage = open("sqlite::memory:").await?;
    let migrations = sqlx::migrate!("./migrations")
        .iter()
        .filter(|migration| migration.version <= version)
        .cloned()
        .collect();
    Migrator::with_migrations(migrations)
        .run(storage.pool())
        .await?;
    Ok(storage)
}

async fn open_with_pre_muse_rows() -> TestResult<SqliteStorage> {
    let storage = open_at(PRE_MUSE_VERSION).await?;
    sqlx::raw_sql(PRE_MUSE_ROWS).execute(storage.pool()).await?;
    Ok(storage)
}

/// The Vertex location and Live handle migrations follow the Muse rebuild.
#[tokio::test]
async fn upgrade_from_the_muse_schema_keeps_every_row() -> TestResult {
    let storage = open_at(PRE_MUSE_VERSION + 1).await?;
    for rows in [PRE_MUSE_ROWS, MUSE_ROWS] {
        sqlx::raw_sql(rows).execute(storage.pool()).await?;
    }
    let mut before = Vec::new();
    for table in MUSE_MIGRATION_TABLES {
        before.push((table, dump_table(&storage, table).await?));
    }
    let objects = indexes_and_triggers(&storage).await?;

    storage.initialize().await?;

    for (table, rows) in before {
        assert_eq!(dump_table(&storage, table).await?, rows, "{table}");
    }
    assert_eq!(indexes_and_triggers(&storage).await?, objects);
    assert_foreign_keys(&storage).await?;
    let with_fallbacks: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM upstream_spec_v1 WHERE vertex_fallback_locations <> '[]'",
    )
    .fetch_one(storage.pool())
    .await?;
    assert_eq!(with_fallbacks, 0);
    sqlx::raw_sql(
        "UPDATE upstream_spec_v1 SET vertex_fallback_locations = '[\"eu\"]' WHERE id = 'v-cred';
         INSERT INTO upstream_affinity_v1 (principal_id, provider, kind, value_sha256, upstream_id, observed_at_unix_secs)
         VALUES ('p', 'gemini', 'gemini_live_handle', zeroblob(32), 'v-cred', 1);",
    )
    .execute(storage.pool())
    .await?;
    Ok(())
}

#[tokio::test]
async fn muse_upgrade_preserves_every_kind_revision_and_child_row() -> TestResult {
    let storage = open_with_pre_muse_rows().await?;
    let tables = MUSE_MIGRATION_TABLES
        .into_iter()
        .chain(["pool_subscription_quota_history_v1"]);

    let referencing: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT m.name FROM sqlite_master m, pragma_foreign_key_list(m.name) fk
         WHERE m.type = 'table' AND fk.\"table\" = 'upstream_spec_v1'",
    )
    .fetch_all(storage.pool())
    .await?;
    for table in &referencing {
        assert!(
            MUSE_MIGRATION_TABLES.contains(&table.as_str()),
            "{table} references an upstream but the fixture does not cover it"
        );
    }

    let mut before = Vec::new();
    for table in tables {
        let rows = dump_table(&storage, table).await?;
        assert!(!rows.is_empty(), "{table} fixture is empty");
        before.push((table, rows));
    }
    let objects = indexes_and_triggers(&storage).await?;

    storage.initialize().await?;

    for (table, rows) in before {
        assert_eq!(dump_table(&storage, table).await?, rows, "{table}");
    }
    let mut after = indexes_and_triggers(&storage).await?;
    // The upgrade adds this table; every object that existed before must survive.
    after.retain(|(name, _)| !name.starts_with("async_job_settlements_v1"));
    assert_eq!(after, objects);
    assert_foreign_keys(&storage).await?;

    // The trigger on the rebuilt table still fences WIF billing history.
    sqlx::query("UPDATE upstream_spec_v1 SET billing_identity_revision = 9 WHERE id = 'a-wif'")
        .execute(storage.pool())
        .await?;
    let history: (Option<i64>, i64) = sqlx::query_as(
        "SELECT backfill_identity_revision, ignore_through_unix_secs
         FROM upstream_wif_billing_history_v1 WHERE upstream_id = 'a-wif'",
    )
    .fetch_one(storage.pool())
    .await?;
    assert_eq!(history, (None, 21));

    // Children still cascade from the rebuilt parent.
    sqlx::query("DELETE FROM upstream_spec_v1 WHERE id = 'x-key'")
        .execute(storage.pool())
        .await?;
    let orphans: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM upstream_affinity_v1 WHERE upstream_id = 'x-key')
              + (SELECT COUNT(*) FROM upstream_api_key_stop_v1 WHERE upstream_id = 'x-key')",
    )
    .fetch_one(storage.pool())
    .await?;
    assert_eq!(orphans, 0);
    Ok(())
}

#[tokio::test]
async fn muse_upgrade_accepts_muse_rows_and_rejects_invalid_values() -> TestResult {
    let storage = open_with_pre_muse_rows().await?;
    assert!(
        sqlx::raw_sql(MUSE_ROWS)
            .execute(storage.pool())
            .await
            .is_err(),
        "the previous schema must not know Muse"
    );
    storage.initialize().await?;
    sqlx::raw_sql(MUSE_ROWS).execute(storage.pool()).await?;
    assert_provider_writes(&storage).await?;

    for (kind, mode) in [
        ("muse", "stored_secret"),
        ("muse_wif", "stored_secret"),
        ("muse_api_key", "wif"),
        ("muse_oauth", "wif"),
        ("muse_api_key", "oauth"),
        ("muse_api_key", "unknown"),
    ] {
        let result = sqlx::query(
            "INSERT INTO upstream_spec_v1 (id, name, kind, credential_mode, created_at, updated_at)
             VALUES ('bad', 'bad', ?, ?, 1, 1)",
        )
        .bind(kind)
        .bind(mode)
        .execute(storage.pool())
        .await;
        assert!(result.is_err(), "{kind}/{mode} must be rejected");
    }
    for invalid in [
        "UPDATE upstream_affinity_v1 SET kind = 'muse_unknown_id'",
        "UPDATE upstream_subscription_quota_latest_v1 SET window = 'muse_30d'",
        "UPDATE pool_subscription_quota_history_v1 SET provider = 'meta'",
        "UPDATE upstream_api_key_stop_v1 SET billing_kind = 'muse_unknown'",
    ] {
        assert!(
            sqlx::query(invalid).execute(storage.pool()).await.is_err(),
            "{invalid}"
        );
    }
    assert_foreign_keys(&storage).await
}

/// Bindings of every kind the previous schema knew survive the upgrade.
#[tokio::test]
async fn gemini_resource_upgrade_keeps_every_affinity_kind() -> TestResult {
    affinity_kind_upgrade_keeps_every_binding(
        PRE_GEMINI_RESOURCE_VERSION,
        &["gemini_file_id", "gemini_voice", "gemini_interaction_id"],
    )
    .await
}

#[tokio::test]
async fn gemini_interaction_upgrade_keeps_every_affinity_kind() -> TestResult {
    affinity_kind_upgrade_keeps_every_binding(
        PRE_GEMINI_INTERACTION_VERSION,
        &["gemini_interaction_id"],
    )
    .await
}

async fn affinity_kind_upgrade_keeps_every_binding(
    previous_version: i64,
    new_kinds: &[&str],
) -> TestResult {
    let storage = open_at(previous_version).await?;
    sqlx::raw_sql(PRE_MUSE_ROWS).execute(storage.pool()).await?;
    let insert = "INSERT INTO upstream_affinity_v1 (principal_id, provider, kind, value_sha256, upstream_id, owner_epoch, observed_at_unix_secs, expires_at_unix_secs) \
                  VALUES ('upgrade', 'any', ?, zeroblob(32), 'v-cred', 4, 5, ?)";
    for (index, kind) in UpstreamAffinityKind::ALL.into_iter().enumerate() {
        let result = sqlx::query(insert)
            .bind(kind.as_str())
            .bind((index % 2 == 0).then_some(900_i64))
            .execute(storage.pool())
            .await;
        assert_eq!(
            result.is_err(),
            new_kinds.contains(&kind.as_str()),
            "{kind:?}"
        );
    }
    let before = dump_table(&storage, "upstream_affinity_v1").await?;
    assert_eq!(
        before.len(),
        UpstreamAffinityKind::ALL.len() - new_kinds.len() + 1
    );
    let objects = indexes_and_triggers(&storage).await?;

    storage.initialize().await?;

    assert_eq!(dump_table(&storage, "upstream_affinity_v1").await?, before);
    assert_eq!(indexes_and_triggers(&storage).await?, objects);
    assert_foreign_keys(&storage).await?;
    for kind in new_kinds {
        sqlx::query(insert)
            .bind(*kind)
            .bind(None::<i64>)
            .execute(storage.pool())
            .await?;
    }
    let unknown = sqlx::query(insert)
        .bind("gemini_unknown")
        .bind(None::<i64>)
        .execute(storage.pool())
        .await;
    assert!(unknown.is_err());
    Ok(())
}
