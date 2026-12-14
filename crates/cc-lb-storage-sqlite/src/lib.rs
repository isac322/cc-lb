use std::{
    collections::HashMap,
    str::FromStr,
    sync::{Arc, Mutex},
    time::Duration,
};

use cc_lb_clock::{Clock, ClockHandle};
use cc_lb_storage_api::{StorageError, StorageResult, StoredOAuthPkceFlow};
use sqlx::{
    Sqlite, SqlitePool, Transaction,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};

pub mod adapter;

#[derive(Clone)]
pub struct SqliteStorage {
    pool: SqlitePool,
    clock: ClockHandle,
    pkce_flows: Arc<Mutex<HashMap<String, StoredOAuthPkceFlow>>>,
}

impl SqliteStorage {
    pub fn new(pool: SqlitePool, clock: ClockHandle) -> Self {
        Self {
            pool,
            clock,
            pkce_flows: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    pub async fn begin_immediate(&self) -> StorageResult<Transaction<'static, Sqlite>> {
        begin_immediate(&self.pool).await
    }

    pub(crate) fn record_pool_metrics(&self) {
        let size = self.pool.size();
        let idle = self.pool.num_idle() as u32;
        metrics::gauge!("cc_lb_sqlx_pool_size", "store" => "sqlite").set(f64::from(size));
        metrics::gauge!("cc_lb_sqlx_pool_idle", "store" => "sqlite").set(f64::from(idle));
        metrics::gauge!("cc_lb_sqlx_pool_in_use", "store" => "sqlite")
            .set(f64::from(size.saturating_sub(idle)));
    }

    pub(crate) fn clock(&self) -> &dyn Clock {
        &*self.clock
    }

    pub(crate) fn pkce_flows(&self) -> &Mutex<HashMap<String, StoredOAuthPkceFlow>> {
        &self.pkce_flows
    }
}

pub async fn begin_immediate(pool: &SqlitePool) -> StorageResult<Transaction<'static, Sqlite>> {
    pool.begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(map_sqlx_error)
}

pub async fn open_sqlite(database_url: &str, clock: ClockHandle) -> StorageResult<SqliteStorage> {
    open_sqlite_with(database_url, clock, true).await
}

/// Opens an existing SQLite database without ever creating the file, so an
/// operator command pointed at a wrong path fails instead of producing an
/// empty database. Applies the same connection options as [`open_sqlite`]
/// and runs no migrations.
pub async fn open_sqlite_existing(
    database_url: &str,
    clock: ClockHandle,
) -> StorageResult<SqliteStorage> {
    open_sqlite_with(database_url, clock, false).await
}

/// Open an existing database for an operator command without changing its
/// journal mode or running migrations. Diagnostics can open it read-only.
pub async fn open_sqlite_for_operator(
    database_url: &str,
    clock: ClockHandle,
    read_only: bool,
) -> StorageResult<SqliteStorage> {
    let options = SqliteConnectOptions::from_str(database_url)
        .map_err(map_sqlx_error)?
        .create_if_missing(false)
        .read_only(read_only)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(5));
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .map_err(map_sqlx_error)?;
    Ok(SqliteStorage::new(pool, clock))
}

async fn open_sqlite_with(
    database_url: &str,
    clock: ClockHandle,
    create_if_missing: bool,
) -> StorageResult<SqliteStorage> {
    let options = SqliteConnectOptions::from_str(database_url)
        .map_err(map_sqlx_error)?
        .create_if_missing(create_if_missing)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(5))
        // Perf pragmas apply per connection (so ×max_connections): negative
        // cache_size is KiB, mmap_size is bytes, temp_store=MEMORY keeps
        // sorts/temp b-trees off disk.
        .pragma("cache_size", "-16384")
        .pragma("mmap_size", "268435456")
        .pragma("temp_store", "MEMORY");

    // >1 connection lets request-path reads run concurrently with background
    // writes via WAL instead of serializing on one shared connection. Safe only
    // because every write txn uses BEGIN IMMEDIATE (`begin_immediate`): no
    // deferred->write upgrades to deadlock; writers serialize via the write lock
    // + busy_timeout.
    let pool = SqlitePoolOptions::new()
        .max_connections(8)
        .min_connections(1)
        .connect_with(options)
        .await
        .map_err(map_sqlx_error)?;

    Ok(SqliteStorage::new(pool, clock))
}

fn map_sqlx_error(error: sqlx::Error) -> StorageError {
    StorageError::Unavailable {
        message: error.to_string(),
    }
}
