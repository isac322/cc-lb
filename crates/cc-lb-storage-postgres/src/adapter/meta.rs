use std::fmt::Write as _;

use async_trait::async_trait;
use cc_lb_storage_api::{
    BackendKind, MetaStore, StorageError, StorageResult, verify_applied_migrations,
};

use crate::{adapter::PostgresStorage, error_map::map_sqlx_error};

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");
static FAST_INIT_DDL_SQL: &str =
    include_str!(concat!(env!("OUT_DIR"), "/postgres_fast_init_ddl.sql"));
static FAST_INIT_FULL_SQL: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn get_fast_init_full_sql() -> &'static str {
    FAST_INIT_FULL_SQL
        .get_or_init(|| {
            let mut sql = String::from(
                "CREATE TABLE IF NOT EXISTS _sqlx_migrations (
    version BIGINT PRIMARY KEY,
    description TEXT NOT NULL,
    installed_on TIMESTAMPTZ NOT NULL DEFAULT now(),
    success BOOLEAN NOT NULL,
    checksum BYTEA NOT NULL,
    execution_time BIGINT NOT NULL
);
",
            );
            sql.push_str(FAST_INIT_DDL_SQL);
            sql.push_str("\n;\n");
            for migration in MIGRATOR
                .iter()
                .filter(|migration| !migration.migration_type.is_down_migration())
            {
                let escaped_description = migration.description.replace('\'', "''");
                let checksum = migration
                    .checksum
                    .as_ref()
                    .iter()
                    .fold(String::new(), |mut checksum, byte| {
                        write!(checksum, "{byte:02x}").expect("writing to String cannot fail");
                        checksum
                    });
                writeln!(
                    sql,
                    "INSERT INTO _sqlx_migrations (version, description, installed_on, success, checksum, execution_time) VALUES ({}, '{}', now(), TRUE, decode('{}', 'hex'), 1);",
                    migration.version,
                    escaped_description,
                    checksum,
                )
                .expect("writing to String cannot fail");
            }
            sql.push_str(
                "INSERT INTO meta (key, value) VALUES ('backend_kind', 'postgres') ON CONFLICT (key) DO NOTHING;
",
            );
            sql
        })
        .as_str()
}

fn sqlx_migration_lock_id(database_name: &str) -> i64 {
    let mut crc: u32 = 0xffff_ffff;
    for &byte in database_name.as_bytes() {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    0x3d32_ad9e_i64 * i64::from(!crc)
}

// A row lock cannot protect an absent meta key. All meta writers and guarded
// readers use this per-key transaction lock, including first-insert CAS.
pub(super) async fn lock_meta_value(conn: &mut sqlx::PgConnection, key: &str) -> StorageResult<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(1667460194, hashtext($1))")
        .bind(key)
        .execute(conn)
        .await
        .map_err(map_sqlx_error)?;
    Ok(())
}

/// An index that upgrades build outside a transaction, so event inserts continue.
struct OnlineIndex {
    /// Migration that creates the same index in a new schema.
    version: i64,
    name: &'static str,
    /// Everything after `USING btree`, as `pg_get_indexdef` prints it.
    definition: &'static str,
}

/// Ordered by version.
const ONLINE_INDEXES: [OnlineIndex; 2] = [
    OnlineIndex {
        version: 198,
        name: "request_events_v1_unrouted_kind_order_idx",
        definition: "(event_kind, list_ts_ms DESC, list_event_key DESC) \
                     WHERE (upstream_id IS NULL)",
    },
    OnlineIndex {
        version: 206,
        name: "request_events_v1_error_order_idx",
        definition: "(list_ts_ms DESC, list_event_key DESC) \
                     WHERE ((list_status >= 400) OR (error_code IS NOT NULL))",
    },
];

// Keep the published migration checksums, but build these indexes outside a
// transaction on upgrades. SQLx's session lock is reentrant, so the same
// connection can run every migration range without another replica entering
// between them.
async fn migrate(conn: &mut sqlx::PgConnection) -> StorageResult<()> {
    let fatal = |error: sqlx::migrate::MigrateError| StorageError::Fatal {
        message: error.to_string(),
    };
    for index in &ONLINE_INDEXES {
        MIGRATOR
            .run_direct(Some(index.version - 1), conn, false)
            .await
            .map_err(fatal)?;
        let applied: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM _sqlx_migrations WHERE version = $1 AND success)",
        )
        .bind(index.version)
        .fetch_one(&mut *conn)
        .await
        .map_err(map_sqlx_error)?;
        if applied {
            // Older releases used IF NOT EXISTS, which can accept an invalid
            // index left by an interrupted manual build.
            MIGRATOR
                .run_direct(Some(index.version), conn, false)
                .await
                .map_err(fatal)?;
        }
        index.ensure(conn).await?;
        tracing::info!(
            index = index.name,
            "migration {:04}: verified valid index",
            index.version
        );
        if !applied {
            // The preceding run validated and applied everything before this
            // version. Replaying even CREATE INDEX IF NOT EXISTS would request
            // ShareLock.
            MIGRATOR
                .run_direct(Some(index.version), conn, true)
                .await
                .map_err(fatal)?;
        }
    }
    MIGRATOR.run_direct(None, conn, false).await.map_err(fatal)
}

impl OnlineIndex {
    async fn valid(&self, conn: &mut sqlx::PgConnection) -> StorageResult<Option<bool>> {
        let state: Option<(bool, bool)> = sqlx::query_as(
            "SELECT pg_get_indexdef(i.indexrelid) = format(
                 'CREATE INDEX %I ON %I.request_events_v1 USING btree %s',
                 $1, current_schema(), $2),
                 i.indisvalid AND i.indisready AND i.indislive
             FROM pg_index i
             WHERE i.indexrelid = to_regclass(format('%I.%I', current_schema(), $1))",
        )
        .bind(self.name)
        .bind(self.definition)
        .fetch_optional(conn)
        .await
        .map_err(map_sqlx_error)?;
        match state {
            None => Ok(None),
            Some((true, valid)) => Ok(Some(valid)),
            Some((false, _)) => Err(StorageError::Fatal {
                message: format!(
                    "migration {:04}: unexpected definition for {}",
                    self.version, self.name
                ),
            }),
        }
    }

    async fn ensure(&self, conn: &mut sqlx::PgConnection) -> StorageResult<()> {
        let state = self.valid(conn).await?;
        if state == Some(true) {
            return Ok(());
        }
        // Only the online build on this disposable session needs more than
        // the pool's request timeout.
        sqlx::query("SET statement_timeout = 0")
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx_error)?;
        if state == Some(false) {
            // An interrupted concurrent build leaves its name occupied.
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DROP INDEX CONCURRENTLY {}",
                self.name
            )))
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx_error)?;
        }
        tracing::info!(
            index = self.name,
            "migration {:04}: building index concurrently",
            self.version
        );
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE INDEX CONCURRENTLY {} ON request_events_v1 {}",
            self.name, self.definition
        )))
        .execute(&mut *conn)
        .await
        .map_err(map_sqlx_error)?;
        if self.valid(conn).await? != Some(true) {
            return Err(StorageError::Fatal {
                message: format!(
                    "migration {:04}: {} did not become valid",
                    self.version, self.name
                ),
            });
        }
        Ok(())
    }
}

#[async_trait]
impl MetaStore for PostgresStorage {
    async fn initialize(&self) -> StorageResult<()> {
        use sqlx::Connection;
        let mut conn = self.listener_pool.acquire().await.map_err(map_sqlx_error)?;
        // Cancellation must not return a locked session to the pool.
        conn.close_on_drop();
        let (schema_name, database_name): (String, String) =
            sqlx::query_as("SELECT current_schema(), current_database()")
                .fetch_one(&mut *conn)
                .await
                .map_err(map_sqlx_error)?;

        // A blocking SELECT pg_advisory_lock holds a snapshot that the
        // concurrent index builder must wait for. Release it between probes.
        let lock_id = sqlx_migration_lock_id(&database_name);
        let mut probe = tokio::time::interval(std::time::Duration::from_millis(250));
        probe.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            probe.tick().await;
            if sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock($1)")
                .bind(lock_id)
                .fetch_one(&mut *conn)
                .await
                .map_err(map_sqlx_error)?
            {
                break;
            }
        }
        if schema_name != "public" {
            let mut tx = conn.begin().await.map_err(map_sqlx_error)?;
            let (existing_tables,): (i64,) = sqlx::query_as(
                "SELECT count(*) FROM information_schema.tables WHERE table_schema = current_schema()",
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;

            if existing_tables == 0 {
                sqlx::raw_sql(sqlx::AssertSqlSafe(get_fast_init_full_sql()))
                    .execute(&mut *tx)
                    .await
                    .map_err(|error| StorageError::Fatal {
                        message: error.to_string(),
                    })?;
                tx.commit().await.map_err(map_sqlx_error)?;
                drop(conn);
                return finish_overview_error_attribution(self).await;
            }
            tx.rollback().await.map_err(map_sqlx_error)?;
        }

        migrate(&mut conn).await?;
        drop(conn);

        sqlx::query(
            "INSERT INTO meta (key, value) VALUES ('backend_kind', $1)              ON CONFLICT (key) DO NOTHING",
        )
        .bind(BackendKind::Postgres.as_str())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        finish_overview_error_attribution(self).await
    }

    async fn backend_kind(&self) -> StorageResult<BackendKind> {
        let value: Option<String> =
            sqlx::query_scalar("SELECT value FROM meta WHERE key = 'backend_kind'")
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx_error)?;

        parse_backend_kind(value.as_deref().ok_or_else(|| StorageError::Corrupted {
            message: "missing backend_kind meta value".to_owned(),
        })?)
    }

    async fn get_meta_value(&self, key: &str) -> StorageResult<Option<String>> {
        sqlx::query_scalar("SELECT value FROM meta WHERE key = $1")
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)
    }

    async fn put_meta_value(&self, key: &str, value: &str) -> StorageResult<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        lock_meta_value(&mut tx, key).await?;
        sqlx::query(
            "INSERT INTO meta (key, value) VALUES ($1, $2)              ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
        )
        .bind(key)
        .bind(value)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn compare_and_put_meta_value(
        &self,
        key: &str,
        expected: Option<&str>,
        value: &str,
    ) -> StorageResult<bool> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        lock_meta_value(&mut tx, key).await?;
        let result =
            match expected {
                Some(expected) => {
                    sqlx::query("UPDATE meta SET value = $1 WHERE key = $2 AND value = $3")
                        .bind(value)
                        .bind(key)
                        .bind(expected)
                        .execute(&mut *tx)
                        .await
                }
                None => sqlx::query(
                    "INSERT INTO meta (key, value) VALUES ($1, $2) ON CONFLICT (key) DO NOTHING",
                )
                .bind(key)
                .bind(value)
                .execute(&mut *tx)
                .await,
            }
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(result.rows_affected() == 1)
    }

    async fn delete_meta_value(&self, key: &str) -> StorageResult<bool> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        lock_meta_value(&mut tx, key).await?;
        let result = sqlx::query("DELETE FROM meta WHERE key = $1")
            .bind(key)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(result.rows_affected() > 0)
    }

    async fn list_meta_values_by_prefix(
        &self,
        prefix: &str,
        after_key: Option<&str>,
        limit: usize,
    ) -> StorageResult<Vec<(String, String)>> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        match after_key {
            Some(after) => sqlx::query_as(
                "SELECT key, value FROM meta \
                 WHERE starts_with(key, $1) AND key COLLATE \"C\" > $2 \
                 ORDER BY key COLLATE \"C\" ASC LIMIT $3",
            )
            .bind(prefix)
            .bind(after)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error),
            None => sqlx::query_as(
                "SELECT key, value FROM meta \
                 WHERE starts_with(key, $1) \
                 ORDER BY key COLLATE \"C\" ASC LIMIT $2",
            )
            .bind(prefix)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error),
        }
    }

    /// Read-only: never migrates, so an operator CLI pointed at an older or
    /// tampered schema fails instead of rewriting it.
    async fn verify_schema_current(&self) -> StorageResult<()> {
        let applied: Vec<(i64, Vec<u8>)> = sqlx::query_as(
            "SELECT version, checksum FROM _sqlx_migrations WHERE success ORDER BY version",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|error| StorageError::Fatal {
            message: format!("cannot read applied migrations from _sqlx_migrations: {error}"),
        })?;
        verify_applied_migrations(
            MIGRATOR
                .iter()
                .filter(|migration| !migration.migration_type.is_down_migration())
                .map(|migration| (migration.version, migration.checksum.as_ref())),
            &applied,
        )
    }
}

fn parse_backend_kind(value: &str) -> StorageResult<BackendKind> {
    match value {
        "postgres" => Ok(BackendKind::Postgres),
        "sqlite" => Ok(BackendKind::Sqlite),
        value => Err(StorageError::Corrupted {
            message: format!("invalid backend_kind meta value {value}"),
        }),
    }
}

async fn finish_overview_error_attribution(storage: &PostgresStorage) -> StorageResult<()> {
    use super::usage_rollups::ROLLUP_BATCH_LIMIT;
    use std::collections::BTreeMap;

    loop {
        let phase: String = sqlx::query_scalar(
            "SELECT phase FROM overview_excluded_error_attribution_v1 WHERE id=1",
        )
        .fetch_one(&storage.pool)
        .await
        .map_err(map_sqlx_error)?;
        if phase == "complete" {
            return Ok(());
        }
        let mut tx = storage.pool.begin().await.map_err(map_sqlx_error)?;
        let (phase, cursor_xid, cursor_seq, upper_xid, upper_seq): (
            String,
            String,
            i64,
            String,
            i64,
        ) = sqlx::query_as(
            "SELECT phase,cursor_xid::text,cursor_seq,upper_xid::text,upper_seq
                 FROM overview_excluded_error_attribution_v1 WHERE id=1 FOR UPDATE",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        if phase == "complete" {
            return Ok(());
        }
        if phase == "copy" {
            let copied = sqlx::query(
                "WITH batch AS (
                     DELETE FROM overview_excluded_error_legacy_v1 WHERE ctid IN (
                         SELECT ctid FROM overview_excluded_error_legacy_v1
                         ORDER BY resolution,bucket_start_unix_secs LIMIT 1000
                     ) RETURNING resolution,bucket_start_unix_secs,error_count,updated_at
                 )
                 INSERT INTO overview_excluded_error_rollups_v1
                 (resolution,bucket_start_unix_secs,upstream_id,error_count,updated_at)
                 SELECT resolution,bucket_start_unix_secs,'',error_count,updated_at FROM batch",
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
            .rows_affected();
            if copied < 1000 {
                sqlx::query("DROP TABLE overview_excluded_error_legacy_v1")
                    .execute(&mut *tx)
                    .await
                    .map_err(map_sqlx_error)?;
                sqlx::query(
                    "UPDATE overview_excluded_error_attribution_v1 SET phase='events' WHERE id=1",
                )
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
            }
        } else {
            let rows: Vec<(String, i64, i64, String, i32)> = sqlx::query_as(
                "SELECT r.tx_id::text AS tx_id_text,r.seq,r.list_ts_ms,
                        COALESCE(r.upstream_id::text,'00000000-0000-0000-0000-000000000000'),
                        r.list_status::integer
                 FROM request_events_v1 r
                 WHERE (r.tx_id,r.seq)>($1::xid8,$2) AND (r.tx_id,r.seq)<=($3::xid8,$4)
                 ORDER BY r.tx_id,r.seq LIMIT $5",
            )
            .bind(&cursor_xid)
            .bind(cursor_seq)
            .bind(&upper_xid)
            .bind(upper_seq)
            .bind(ROLLUP_BATCH_LIMIT)
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
            let mut deltas = BTreeMap::new();
            for (_, _, ts_ms, upstream, status) in &rows {
                if !matches!(*status, 401 | 403 | 404) {
                    continue;
                }
                for (resolution, width) in [("minute", 60_000), ("hour", 3_600_000)] {
                    *deltas
                        .entry((resolution, ts_ms / width * (width / 1000), upstream))
                        .or_insert(0_i64) += 1;
                }
            }
            for ((resolution, bucket, upstream), count) in deltas {
                let moved = sqlx::query(
                    "WITH moved AS (
                         UPDATE overview_excluded_error_rollups_v1 SET error_count=error_count-$1
                         WHERE resolution=$2 AND bucket_start_unix_secs=$3
                           AND upstream_id='' AND error_count>=$1
                         RETURNING 1
                     )
                     INSERT INTO overview_excluded_error_rollups_v1
                     (resolution,bucket_start_unix_secs,upstream_id,error_count,updated_at)
                     SELECT $2,$3,$4,$1,NOW() FROM moved
                     ON CONFLICT (resolution,bucket_start_unix_secs,upstream_id)
                     DO UPDATE SET error_count=overview_excluded_error_rollups_v1.error_count+EXCLUDED.error_count,
                                   updated_at=NOW()",
                )
                .bind(count)
                .bind(resolution)
                .bind(bucket)
                .bind(upstream)
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?
                .rows_affected();
                if moved == 0 {
                    let bucket_exists: bool = sqlx::query_scalar(
                        "SELECT EXISTS(SELECT 1 FROM overview_excluded_error_rollups_v1
                         WHERE resolution=$1 AND bucket_start_unix_secs=$2)",
                    )
                    .bind(resolution)
                    .bind(bucket)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(map_sqlx_error)?;
                    if bucket_exists {
                        return Err(StorageError::Corrupted {
                            message: format!(
                                "overview excluded error attribution undercount: {resolution} bucket {bucket} cannot attribute {count} retained events"
                            ),
                        });
                    }
                    continue;
                }
                sqlx::query(
                    "DELETE FROM overview_excluded_error_rollups_v1
                     WHERE resolution=$1 AND bucket_start_unix_secs=$2 AND upstream_id='' AND error_count=0",
                ).bind(resolution).bind(bucket).execute(&mut *tx).await.map_err(map_sqlx_error)?;
            }
            let (next_xid, next_seq) = rows.last().map_or((upper_xid.as_str(), upper_seq), |row| {
                (row.0.as_str(), row.1)
            });
            sqlx::query(
                "UPDATE overview_excluded_error_attribution_v1
                 SET cursor_xid=$1::xid8,cursor_seq=$2,phase=$3 WHERE id=1",
            )
            .bind(next_xid)
            .bind(next_seq)
            .bind(if rows.len() < ROLLUP_BATCH_LIMIT as usize {
                "complete"
            } else {
                "events"
            })
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        }
        tx.commit().await.map_err(map_sqlx_error)?;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{MIGRATOR, sqlx_migration_lock_id};

    #[test]
    fn sqlx_migration_lock_id_is_database_scoped() {
        assert_eq!(
            sqlx_migration_lock_id("cclb"),
            sqlx_migration_lock_id("cclb")
        );
        assert_ne!(
            sqlx_migration_lock_id("db_a"),
            sqlx_migration_lock_id("db_b")
        );
    }

    #[test]
    fn postgres_migration_versions_are_unique() {
        let mut seen: HashMap<i64, &str> = HashMap::new();
        let mut prev_version: Option<i64> = None;
        for migration in MIGRATOR
            .iter()
            .filter(|m| !m.migration_type.is_down_migration())
        {
            if let Some(prev) = seen.insert(migration.version, migration.description.as_ref()) {
                panic!(
                    "duplicate postgres migration version {}: `{prev}` vs `{}`",
                    migration.version, migration.description
                );
            }
            if let Some(prev) = prev_version {
                assert!(
                    prev < migration.version,
                    "postgres migration versions must be strictly ascending: {prev} before {}",
                    migration.version
                );
            }
            prev_version = Some(migration.version);
        }
        assert_eq!(seen.get(&187).copied(), Some("upstream health state"));
        assert_eq!(seen.get(&188).copied(), Some("price catalog overlays"));
        assert_eq!(seen.get(&189).copied(), Some("upstream affinity xai video"));
        assert_eq!(
            seen.get(&190).copied(),
            Some("request events xai cost source")
        );
    }
}
