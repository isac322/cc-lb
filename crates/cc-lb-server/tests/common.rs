#![allow(dead_code)]

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Read;
use std::net::{SocketAddr, TcpListener as StdTcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle as ThreadJoinHandle;

use cc_lb_aead::AeadService;
use cc_lb_clock::{ClockHandle, SystemClock};
use cc_lb_config::Config;
use cc_lb_storage_api::{
    ManagedKeyStore, MetaStore, PrincipalCreate, PrincipalKind, PrincipalStore, Storage,
    StorageError, StorageResult, UpstreamCreate, UpstreamStore, UpstreamUpdate, principal::Limit,
};

use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
use cc_lb_storage_api::upstream::UpstreamKind;
use cc_lb_storage_sqlite::{SqliteStorage, open_sqlite, open_sqlite_existing};
use fake_anthropic::{AppConfig, app as fake_anthropic_app};
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use url::Url;
use uuid::Uuid;

#[cfg(feature = "postgres")]
pub async fn create_postgres_database(
    admin_pool: &sqlx::PgPool,
    database: &str,
    template_env: &str,
) -> Result<(), sqlx::Error> {
    let selected = std::env::var(template_env)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(|base| (template_env, base))
        .or_else(|| {
            if template_env == "CC_LB_PG_FULL_TEMPLATE" {
                std::env::var("CC_LB_PG_APP_TEMPLATE")
                    .ok()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .map(|base| ("CC_LB_PG_APP_TEMPLATE", base))
            } else {
                None
            }
        });
    if let Some((effective_env, template_base)) = selected {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash as _, Hasher as _};

        let pool_size = std::env::var(format!("{effective_env}_POOL_SIZE"))
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(1)
            .max(1);
        let slot = {
            let mut hasher = DefaultHasher::new();
            database.hash(&mut hasher);
            (hasher.finish() as usize) % pool_size
        };
        let template_name = if pool_size > 1 {
            format!("{template_base}_{slot}")
        } else {
            template_base.clone()
        };
        let lock_base = if template_base.contains("sched") {
            0x4343_4C42_5343_0000_i64
        } else if template_base.contains("full") {
            0x4343_4C42_4655_0000_i64
        } else {
            0x4343_4C42_0000_0000_i64
        };
        let lock_key = lock_base + i64::try_from(slot).unwrap_or(0);
        let mut conn = admin_pool.acquire().await?;
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(lock_key)
            .execute(&mut *conn)
            .await?;
        let wal_sql = format!(
            r#"CREATE DATABASE "{database}" TEMPLATE "{template_name}" STRATEGY = WAL_LOG"#
        );
        let res = match sqlx::query(sqlx::AssertSqlSafe(wal_sql))
            .execute(&mut *conn)
            .await
        {
            Ok(_) => Ok(()),
            Err(_) => {
                let fallback_sql =
                    format!(r#"CREATE DATABASE "{database}" TEMPLATE "{template_name}""#);
                sqlx::query(sqlx::AssertSqlSafe(fallback_sql))
                    .execute(&mut *conn)
                    .await
                    .map(|_| ())
            }
        };
        let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(lock_key)
            .execute(&mut *conn)
            .await;
        res?;
        return Ok(());
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"CREATE DATABASE "{database}""#
    )))
    .execute(admin_pool)
    .await?;
    Ok(())
}

#[cfg(feature = "postgres")]
pub async fn postgres_test_lock(database_url: &str) -> Result<sqlx::PgConnection, sqlx::Error> {
    use sqlx::Connection as _;

    const LOCK_KEY: i64 = 0x4343_4C42_5445_5354;
    let mut connection = sqlx::PgConnection::connect(database_url).await?;
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(LOCK_KEY)
        .execute(&mut connection)
        .await?;
    Ok(connection)
}

#[cfg(feature = "postgres")]
pub struct IsolatedPostgresDb {
    admin_url: String,
    database: String,
    pub url: String,
}

#[cfg(feature = "postgres")]
impl IsolatedPostgresDb {
    pub async fn create(
        admin_url: &str,
        prefix: &str,
        template_env: &str,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let database = format!("{prefix}_{}", Uuid::new_v4().simple());
        let admin_pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect(admin_url)
            .await?;
        if let Err(error) = create_postgres_database(&admin_pool, &database, template_env).await {
            admin_pool.close().await;
            return Err(error.into());
        }
        admin_pool.close().await;
        let mut parsed = Url::parse(admin_url)?;
        parsed.set_path(&format!("/{database}"));
        Ok(Self {
            admin_url: admin_url.to_owned(),
            database,
            url: parsed.to_string(),
        })
    }

    pub async fn drop(self) -> Result<(), sqlx::Error> {
        let admin_pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect(&self.admin_url)
            .await?;
        let res = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"DROP DATABASE IF EXISTS "{}" WITH (FORCE)"#,
            self.database
        )))
        .execute(&admin_pool)
        .await;
        admin_pool.close().await;
        res.map(|_| ())
    }
}

/// Runtime environment variable that Cargo-invoked tests inherit without
/// mutating the integration binary's process-global environment.
pub const TEST_NONEMPTY_ENV: &str = "CARGO_PKG_NAME";

pub fn install_prometheus() -> &'static PrometheusHandle {
    static PROMETHEUS: OnceLock<PrometheusHandle> = OnceLock::new();
    PROMETHEUS.get_or_init(|| {
        PrometheusBuilder::new()
            .install_recorder()
            .expect("prometheus recorder")
    })
}
pub struct TestProcess {
    child: Child,
    stderr: Arc<Mutex<Vec<u8>>>,
    stderr_thread: Option<ThreadJoinHandle<()>>,
    stdout: Arc<Mutex<Vec<u8>>>,
    stdout_thread: Option<ThreadJoinHandle<()>>,
}

impl Drop for TestProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(stderr_thread) = self.stderr_thread.take() {
            let _ = stderr_thread.join();
        }
        if let Some(stdout_thread) = self.stdout_thread.take() {
            let _ = stdout_thread.join();
        }
    }
}

impl TestProcess {
    fn spawn(config_path: &Path, envs: &[(String, String)]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_cc-lb"))
            .arg("serve")
            .arg("--config")
            .arg(config_path)
            .env(
                "CC_LB_MASTER_KEY",
                "0000000000000000000000000000000000000000000000000000000000000000",
            )
            .env("CC_LB_ADMIN_TOKEN", "admin-token")
            .envs(envs.iter().map(|(key, value)| (key, value)))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn cc-lb binary");
        // Both pipes are drained continuously (a full pipe would block the server) and kept so
        // tests can inspect the output while the server is still running: stdout carries tracing
        // and the request diagnostics lines.
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let stderr_thread = drain_pipe(
            child.stderr.take().expect("child stderr pipe"),
            Arc::clone(&stderr),
        );
        let stdout = Arc::new(Mutex::new(Vec::new()));
        let stdout_thread = drain_pipe(
            child.stdout.take().expect("child stdout pipe"),
            Arc::clone(&stdout),
        );

        Self {
            child,
            stderr,
            stderr_thread: Some(stderr_thread),
            stdout,
            stdout_thread: Some(stdout_thread),
        }
    }

    /// Bytes the server has written to stdout so far.
    pub fn stdout_snapshot(&self) -> Vec<u8> {
        self.stdout
            .lock()
            .map(|bytes| bytes.clone())
            .unwrap_or_default()
    }

    /// Sends SIGTERM and waits for the graceful shutdown to finish. Idempotent: when the child
    /// already exited, no signal is sent and the reaped status is observed again.
    fn terminate_and_wait(&mut self) {
        if self.child.try_wait().expect("poll cc-lb child").is_none() {
            let status = Command::new("kill")
                .arg("-TERM")
                .arg(self.child.id().to_string())
                .status()
                .expect("send SIGTERM to cc-lb child");
            assert!(status.success(), "kill -TERM failed: {status}");
        }
        let deadline =
            std::time::Instant::now() + ready_timeout(std::time::Duration::from_secs(60));
        loop {
            if let Some(exit_status) = self.child.try_wait().expect("poll cc-lb child") {
                // A normal exit (any code) means the shutdown path ran; death by signal does not.
                assert!(
                    exit_status.code().is_some(),
                    "cc-lb died by signal after SIGTERM: {exit_status}\nstderr:\n{}",
                    self.finish_stderr()
                );
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "cc-lb did not exit after SIGTERM"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Sends SIGTERM, waits for the graceful shutdown to finish, and returns everything the
    /// server wrote to stdout. Graceful shutdown drains queued output (including the request
    /// diagnostics sink), so the result is the server's complete stdout.
    pub fn terminate_and_collect_stdout(&mut self) -> Vec<u8> {
        self.terminate_and_wait();
        if let Some(stdout_thread) = self.stdout_thread.take() {
            let _ = stdout_thread.join();
        }
        self.stdout_snapshot()
    }

    fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    fn finish_stderr(&mut self) -> String {
        if let Some(stderr_thread) = self.stderr_thread.take() {
            let _ = stderr_thread.join();
        }
        self.stderr
            .lock()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default()
    }
}

/// Appends everything read from `pipe` to `sink` as it arrives, until EOF.
fn drain_pipe(
    mut pipe: impl Read + Send + 'static,
    sink: Arc<Mutex<Vec<u8>>>,
) -> ThreadJoinHandle<()> {
    std::thread::spawn(move || {
        let mut chunk = [0_u8; 8192];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    if let Ok(mut captured) = sink.lock() {
                        captured.extend_from_slice(&chunk[..read]);
                    }
                }
            }
        }
    })
}

pub struct TestServer {
    pub proxy_addr: SocketAddr,
    pub admin_addr: SocketAddr,
    pub metrics_addr: SocketAddr,
    pub sqlite_path: PathBuf,
    pub managed_key: ManagedTestKey,
    pub _fake: JoinHandle<Result<(), std::io::Error>>,
    pub _config_dir: TempDir,
    pub _process: TestProcess,
    pub _port_leases: [PortLease; 3],
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self._fake.abort();
    }
}

impl TestServer {
    /// Path of the TOML config the server was started with.
    pub fn config_path(&self) -> PathBuf {
        self._config_dir.path().join("cc-lb.toml")
    }
}

#[derive(Clone, Debug)]
pub struct ManagedTestKey {
    pub key_id: String,
    pub plaintext: String,
}

pub async fn spawn_test_server() -> TestServer {
    spawn_test_server_with_extra_config("").await
}

pub async fn spawn_test_server_with_extra_config(extra_toml: &str) -> TestServer {
    spawn_test_server_with_options(
        extra_toml,
        AppConfig::default(),
        Vec::new(),
        TestTopology::Single,
        &[],
        None,
    )
    .await
}

/// Test server whose request budget fits realistic OpenAI request and
/// response bodies (the default single-topology budget is 256 bytes).
pub async fn spawn_test_server_with_openai_budget(extra_toml: &str) -> TestServer {
    spawn_test_server_with_messages_cap(extra_toml, 1 << 20).await
}

pub async fn spawn_test_server_with_messages_cap(
    extra_toml: &str,
    messages_cap_bytes: u64,
) -> TestServer {
    spawn_test_server_with_options(
        extra_toml,
        AppConfig::default(),
        Vec::new(),
        TestTopology::Single,
        &[],
        Some(messages_cap_bytes),
    )
    .await
}

/// Like [`spawn_test_server_with_extra_config`], with extra environment variables for the child.
pub async fn spawn_test_server_with_env(extra_toml: &str, envs: &[(String, String)]) -> TestServer {
    spawn_test_server_with_options(
        extra_toml,
        AppConfig::default(),
        Vec::new(),
        TestTopology::Single,
        envs,
        None,
    )
    .await
}

pub async fn spawn_test_server_with_fake_config(
    extra_toml: &str,
    fake_config: AppConfig,
) -> TestServer {
    spawn_test_server_with_options(
        extra_toml,
        fake_config,
        Vec::new(),
        TestTopology::Single,
        &[],
        None,
    )
    .await
}

pub async fn spawn_test_server_with_two_upstreams(
    extra_toml: &str,
    fake_config: AppConfig,
) -> TestServer {
    spawn_test_server_with_options(
        extra_toml,
        fake_config,
        Vec::new(),
        TestTopology::SubscriptionPreferencePair,
        &[],
        None,
    )
    .await
}

pub async fn spawn_test_server_with_principal_limits(
    extra_toml: &str,
    principal_limits: Vec<Limit>,
    fake_config: AppConfig,
) -> TestServer {
    spawn_test_server_with_options(
        extra_toml,
        fake_config,
        principal_limits,
        TestTopology::Single,
        &[],
        None,
    )
    .await
}

/// Like [`spawn_test_server_with_principal_limits`], with an explicit message budget.
pub async fn spawn_test_server_with_principal_limits_and_messages_cap(
    extra_toml: &str,
    principal_limits: Vec<Limit>,
    fake_config: AppConfig,
    messages_cap_bytes: u64,
) -> TestServer {
    spawn_test_server_with_options(
        extra_toml,
        fake_config,
        principal_limits,
        TestTopology::Single,
        &[],
        Some(messages_cap_bytes),
    )
    .await
}

pub fn global_catalog_lock() -> &'static tokio::sync::RwLock<()> {
    static LOCK: OnceLock<tokio::sync::RwLock<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::RwLock::new(()))
}

/// Exclusive write guard around `cc_lb_pricing::global_catalog()` for tests
/// that load a synthetic price catalog. Restores the prior snapshot on drop.
pub struct CustomCatalogGuard {
    prev: cc_lb_pricing::CatalogSnapshot,
    _guard: tokio::sync::RwLockWriteGuard<'static, ()>,
}

impl Drop for CustomCatalogGuard {
    fn drop(&mut self) {
        cc_lb_pricing::global_catalog().install_snapshot(self.prev.clone());
    }
}

pub async fn lock_custom_catalog() -> CustomCatalogGuard {
    let _guard = global_catalog_lock().write().await;
    let prev = (*cc_lb_pricing::global_catalog().current()).clone();
    CustomCatalogGuard { prev, _guard }
}

pub enum FixtureCredential<'a> {
    ApiKey(&'a str),
    OAuth(serde_json::Value),
}

pub async fn create_upstream_with_credential(
    client: &reqwest::Client,
    admin_addr: SocketAddr,
    admin_token: &str,
    mut spec: serde_json::Value,
    credential: FixtureCredential<'_>,
) -> String {
    use reqwest::{StatusCode, header};
    use serde_json::{Value, json};

    let url = format!("http://{admin_addr}/admin/v1/upstreams");
    let base_url = spec
        .as_object_mut()
        .expect("upstream spec")
        .remove("base_url");
    let created = client
        .post(&url)
        .bearer_auth(admin_token)
        .json(&spec)
        .send()
        .await
        .expect("create test upstream");
    assert_eq!(
        created.status(),
        StatusCode::CREATED,
        "create test upstream: {}",
        created.text().await.expect("read error response")
    );
    let mut etag = created
        .headers()
        .get(header::ETAG)
        .expect("create ETag")
        .clone();
    let created: Value = created.json().await.expect("created upstream JSON");
    let id = created["id"].as_str().expect("created upstream ID");
    let (route, mut body) = match credential {
        FixtureCredential::ApiKey(key) => (
            "api-key",
            json!({"api_key_value": key, "skip_preflight": true}),
        ),
        FixtureCredential::OAuth(tokens) => ("oauth-credential", json!({"oauth_tokens": tokens})),
    };
    if let Some(base_url) = base_url.filter(|value| !value.is_null()) {
        if route == "api-key" {
            body["base_url"] = base_url;
        } else {
            // These proxy fixtures use synthetic OAuth tokens and may not
            // serve a model catalog. Set the destination on the empty shell.
            let destination = client
                .put(format!("{url}/{id}/destination"))
                .bearer_auth(admin_token)
                .header(header::IF_MATCH, etag)
                .json(&json!({"base_url": base_url}))
                .send()
                .await
                .expect("set test upstream destination");
            assert_eq!(destination.status(), StatusCode::OK);
            etag = destination.headers()[header::ETAG].clone();
        }
    }
    let installed = client
        .put(format!("{url}/{id}/{route}"))
        .bearer_auth(admin_token)
        .header(header::IF_MATCH, etag)
        .json(&body)
        .send()
        .await
        .expect("install test upstream credential");
    assert_eq!(
        installed.status(),
        StatusCode::OK,
        "install test upstream credential: {}",
        installed.text().await.expect("read error response")
    );
    id.to_owned()
}

pub struct InProcessServer {
    pub proxy_addr: SocketAddr,
    pub admin_addr: SocketAddr,
    pub sqlite_path: PathBuf,
    pub admin_token: &'static str,
    pub managed_key: ManagedTestKey,
    pub storage: Arc<SqliteStorage>,
    pub clock: ClockHandle,
    pub _config_dir: TempDir,
    app: Option<cc_lb_server::App>,
    _proxy_task: JoinHandle<Result<(), std::io::Error>>,
    _admin_task: JoinHandle<Result<(), std::io::Error>>,
    _fake: JoinHandle<Result<(), std::io::Error>>,
    // Dropped after `app` and server tasks stop so custom-catalog mutations are already idle.
    _catalog_read: Option<tokio::sync::RwLockReadGuard<'static, ()>>,
}

impl Drop for InProcessServer {
    fn drop(&mut self) {
        if let Some(app) = self.app.take() {
            app.signal_handle().start_shutdown();
        }
        self._proxy_task.abort();
        self._admin_task.abort();
        self._fake.abort();
    }
}

pub async fn spawn_inprocess_server() -> InProcessServer {
    spawn_inprocess_server_with_options(
        "",
        AppConfig::default(),
        Vec::new(),
        TestTopology::Single,
        None,
        Arc::new(SystemClock),
        true,
    )
    .await
}

pub async fn spawn_inprocess_server_with_fake_config(
    extra_toml: &str,
    fake_config: AppConfig,
) -> InProcessServer {
    spawn_inprocess_server_with_options(
        extra_toml,
        fake_config,
        Vec::new(),
        TestTopology::Single,
        None,
        Arc::new(SystemClock),
        true,
    )
    .await
}

pub async fn spawn_inprocess_server_with_principal_limits(
    extra_toml: &str,
    principal_limits: Vec<Limit>,
    fake_config: AppConfig,
) -> InProcessServer {
    spawn_inprocess_server_with_options(
        extra_toml,
        fake_config,
        principal_limits,
        TestTopology::Single,
        None,
        Arc::new(SystemClock),
        true,
    )
    .await
}

pub async fn spawn_inprocess_server_with_principal_limits_and_messages_cap(
    extra_toml: &str,
    principal_limits: Vec<Limit>,
    fake_config: AppConfig,
    messages_cap_bytes: u64,
) -> InProcessServer {
    spawn_inprocess_server_with_options(
        extra_toml,
        fake_config,
        principal_limits,
        TestTopology::Single,
        Some(messages_cap_bytes),
        Arc::new(SystemClock),
        true,
    )
    .await
}

pub async fn spawn_inprocess_server_with_custom_catalog(
    extra_toml: &str,
    principal_limits: Vec<Limit>,
    fake_config: AppConfig,
    messages_cap_bytes: u64,
    _catalog_guard: &CustomCatalogGuard,
) -> InProcessServer {
    spawn_inprocess_server_with_options(
        extra_toml,
        fake_config,
        principal_limits,
        TestTopology::Single,
        Some(messages_cap_bytes),
        Arc::new(SystemClock),
        false,
    )
    .await
}

pub async fn spawn_inprocess_server_with_two_upstreams_and_clock(
    extra_toml: &str,
    fake_config: AppConfig,
    clock: ClockHandle,
) -> InProcessServer {
    spawn_inprocess_server_with_options(
        extra_toml,
        fake_config,
        Vec::new(),
        TestTopology::SubscriptionPreferencePair,
        None,
        clock,
        true,
    )
    .await
}

async fn spawn_inprocess_server_with_options(
    extra_toml: &str,
    fake_config: AppConfig,
    principal_limits: Vec<Limit>,
    topology: TestTopology,
    messages_cap_bytes: Option<u64>,
    clock: ClockHandle,
    acquire_catalog_read: bool,
) -> InProcessServer {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let catalog_read = if acquire_catalog_read {
        Some(global_catalog_lock().read().await)
    } else {
        None
    };

    let fake_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake listener");
    let fake_addr = fake_listener.local_addr().expect("fake local addr");
    let fake =
        tokio::spawn(
            async move { axum::serve(fake_listener, fake_anthropic_app(fake_config)).await },
        );

    let config_dir = tempfile::tempdir().expect("temp in-process config dir");
    let config_path = config_dir.path().join("cc-lb.toml");
    let sqlite_path = config_path.with_file_name("cc-lb.sqlite");
    let dummy_addr: SocketAddr = "127.0.0.1:0".parse().expect("dummy loopback addr");
    write_config_with_extra_and_token_env(
        &config_path,
        dummy_addr,
        dummy_addr,
        dummy_addr,
        extra_toml,
        messages_cap_bytes.unwrap_or_else(|| topology.messages_cap_bytes()),
        TEST_NONEMPTY_ENV,
    );

    let mut config = Config::load(&config_path).expect("load in-process test config");
    if !extra_toml.contains("[price_catalog]") {
        config.price_catalog.url = "http://127.0.0.1:9/price-catalog.json".to_owned();
        config.price_catalog.cache_path = config_dir.path().join("price-catalog.json");
    }

    let storage = Arc::new(
        templated_sqlite_storage(&sqlite_path, clock.clone())
            .await
            .expect("in-process templated sqlite storage"),
    );
    let managed_key = seed_storage_on(&storage, fake_addr, principal_limits, topology).await;
    let managed_store: Arc<dyn ManagedKeyStore> = storage.clone();
    let storage_dyn: Arc<dyn Storage> = storage.clone();
    let aead = Arc::new(AeadService::from_master_key([0; 32]));
    let app = cc_lb_server::app::build_app_with_storage(
        config,
        Some(&config_path),
        managed_store,
        storage_dyn,
        aead,
        clock.clone(),
    )
    .await
    .expect("build in-process app");

    let proxy_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind in-process proxy listener");
    let proxy_addr = proxy_listener.local_addr().expect("in-process proxy addr");
    let proxy_task = tokio::spawn({
        let router = app.router.clone();
        async move { axum::serve(proxy_listener, router).await }
    });

    let admin_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind in-process admin listener");
    let admin_addr = admin_listener.local_addr().expect("in-process admin addr");
    let admin_task = tokio::spawn({
        let router = app.admin_router.clone();
        async move { axum::serve(admin_listener, router).await }
    });

    InProcessServer {
        proxy_addr,
        admin_addr,
        sqlite_path,
        admin_token: env!("CARGO_PKG_NAME"),
        managed_key,
        storage,
        clock,
        _config_dir: config_dir,
        app: Some(app),
        _proxy_task: proxy_task,
        _admin_task: admin_task,
        _fake: fake,
        _catalog_read: catalog_read,
    }
}

#[derive(Clone, Copy)]
enum TestTopology {
    Single,
    SubscriptionPreferencePair,
}

impl TestTopology {
    fn upstream_names(self) -> &'static [&'static str] {
        match self {
            Self::Single => &["fake_anthropic"],
            Self::SubscriptionPreferencePair => &["fake_anthropic", "fake_anthropic_secondary"],
        }
    }

    fn messages_cap_bytes(self) -> u64 {
        match self {
            Self::Single => 256,
            Self::SubscriptionPreferencePair => 131_072,
        }
    }
}

struct SpawnedTestServer {
    proxy_addr: SocketAddr,
    admin_addr: SocketAddr,
    metrics_addr: SocketAddr,
    sqlite_path: PathBuf,
    managed_key: ManagedTestKey,
    config_dir: TempDir,
    process: TestProcess,
    port_leases: [PortLease; 3],
}

struct StartupFailure {
    message: String,
    address_in_use: bool,
}

const SERVER_START_ATTEMPTS: usize = 4;

async fn spawn_test_server_with_options(
    extra_toml: &str,
    fake_config: AppConfig,
    principal_limits: Vec<Limit>,
    topology: TestTopology,
    envs: &[(String, String)],
    messages_cap_bytes: Option<u64>,
) -> TestServer {
    let fake_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake listener");
    let fake_addr = fake_listener.local_addr().expect("fake local addr");
    let fake =
        tokio::spawn(
            async move { axum::serve(fake_listener, fake_anthropic_app(fake_config)).await },
        );

    for attempt in 1..=SERVER_START_ATTEMPTS {
        match spawn_test_server_attempt(
            extra_toml,
            fake_addr,
            principal_limits.clone(),
            topology,
            envs,
            messages_cap_bytes.unwrap_or_else(|| topology.messages_cap_bytes()),
        )
        .await
        {
            Ok(spawned) => {
                return TestServer {
                    proxy_addr: spawned.proxy_addr,
                    admin_addr: spawned.admin_addr,
                    metrics_addr: spawned.metrics_addr,
                    sqlite_path: spawned.sqlite_path,
                    managed_key: spawned.managed_key,
                    _fake: fake,
                    _config_dir: spawned.config_dir,
                    _process: spawned.process,
                    _port_leases: spawned.port_leases,
                };
            }
            Err(error) if error.address_in_use && attempt < SERVER_START_ATTEMPTS => {
                eprintln!(
                    "cc-lb test server hit address-in-use during reserved-port handoff; retrying with fresh ports ({attempt}/{SERVER_START_ATTEMPTS})\n{}",
                    error.message
                );
            }
            Err(error) => panic!("{}", error.message),
        }
    }

    unreachable!("server start attempts loop always returns or panics")
}

async fn spawn_test_server_attempt(
    extra_toml: &str,
    fake_addr: SocketAddr,
    principal_limits: Vec<Limit>,
    topology: TestTopology,
    envs: &[(String, String)],
    messages_cap_bytes: u64,
) -> Result<SpawnedTestServer, StartupFailure> {
    let (proxy_listener, proxy_lease) = reserve_test_port();
    let (admin_listener, admin_lease) = reserve_test_port();
    let (metrics_listener, metrics_lease) = reserve_test_port();
    let port_leases = [proxy_lease, admin_lease, metrics_lease];
    let proxy_addr = proxy_listener.local_addr().expect("proxy local addr");
    let admin_addr = admin_listener.local_addr().expect("admin local addr");
    let metrics_addr = metrics_listener.local_addr().expect("metrics local addr");
    let config_dir = tempfile::tempdir().expect("temp config dir");
    let config_path = config_dir.path().join("cc-lb.toml");
    let sqlite_path = config_path.with_file_name("cc-lb.sqlite");
    write_config_with_extra(
        &config_path,
        proxy_addr,
        admin_addr,
        metrics_addr,
        extra_toml,
        messages_cap_bytes,
    );
    let managed_key = seed_storage(&sqlite_path, fake_addr, principal_limits, topology).await;

    drop((proxy_listener, admin_listener, metrics_listener));

    let mut process = TestProcess::spawn(&config_path, envs);

    wait_for_proxy_ready_or_exit(&mut process, proxy_addr, &managed_key).await?;
    wait_for_status_or_exit(&mut process, admin_addr, "/admin/health", 200).await?;

    Ok(SpawnedTestServer {
        proxy_addr,
        admin_addr,
        metrics_addr,
        sqlite_path,
        managed_key,
        config_dir,
        process,
        port_leases,
    })
}

const RESERVED_PORT_RANGE_START: u16 = 15_000;
const RESERVED_PORT_RANGE_LEN: u16 = 15_000;
static NEXT_PORT_OFFSET: AtomicUsize = AtomicUsize::new(0);

/// Cross-process advisory lock keeping a test server port out of sibling test handoffs
/// until after the child process holding it has been killed and reaped.
pub struct PortLease {
    _lock_file: File,
}

fn port_lock_path(port: u16) -> PathBuf {
    std::env::temp_dir()
        .join("cc-lb-test-ports")
        .join(format!("port-{port}.lock"))
}

fn open_port_lock_file(lock_path: &Path) -> File {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)
        .expect("open test port lock file")
}

/// Reserves a loopback port from the non-ephemeral `15_000..=29_999` range (disjoint
/// from Linux `32768..=60999` and macOS/BSD `49152..=65535` `bind(0)` pools) backed by an
/// advisory OS file lock so sibling test processes cannot contend on the `drop -> bind`
/// handoff window or collide with `bind("127.0.0.1:0")` sockets.
pub fn reserve_test_port() -> (StdTcpListener, PortLease) {
    let lock_dir = std::env::temp_dir().join("cc-lb-test-ports");
    std::fs::create_dir_all(&lock_dir).expect("create test port lock dir");
    let seq = NEXT_PORT_OFFSET.fetch_add(1, Ordering::Relaxed);
    let pid_mix = (std::process::id() as usize).wrapping_mul(2_654_435_761);
    let range_len = usize::from(RESERVED_PORT_RANGE_LEN);
    let start = pid_mix.wrapping_add(seq) % range_len;

    for step in 0..range_len {
        let offset = u16::try_from((start + step) % range_len).expect("port offset fits u16");
        let port = RESERVED_PORT_RANGE_START + offset;
        let lock_path = port_lock_path(port);
        let lock_file = open_port_lock_file(&lock_path);
        match lock_file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => continue,
            Err(error) => panic!("acquire test port lock {}: {error}", lock_path.display()),
        }
        if let Ok(listener) = StdTcpListener::bind(("127.0.0.1", port)) {
            return (
                listener,
                PortLease {
                    _lock_file: lock_file,
                },
            );
        }
    }

    panic!(
        "exhausted non-ephemeral test port range {}..={}",
        RESERVED_PORT_RANGE_START,
        RESERVED_PORT_RANGE_START + RESERVED_PORT_RANGE_LEN - 1
    );
}

fn write_config_with_extra(
    path: &Path,
    proxy_addr: SocketAddr,
    admin_addr: SocketAddr,
    metrics_addr: SocketAddr,
    extra_toml: &str,
    messages_cap_bytes: u64,
) {
    write_config_with_extra_and_token_env(
        path,
        proxy_addr,
        admin_addr,
        metrics_addr,
        extra_toml,
        messages_cap_bytes,
        "CC_LB_ADMIN_TOKEN",
    );
}

fn write_config_with_extra_and_token_env(
    path: &Path,
    proxy_addr: SocketAddr,
    admin_addr: SocketAddr,
    metrics_addr: SocketAddr,
    extra_toml: &str,
    messages_cap_bytes: u64,
    admin_token_env: &str,
) {
    let storage_path = path.with_file_name("cc-lb.sqlite");
    let data_dir = path.parent().expect("config path has parent");
    let storage_path = storage_path.display();
    let data_dir = data_dir.display();
    // Keep root-level extras before the fixture's tables, but merge observability
    // options into its existing table rather than declaring the table twice.
    let mut extra_prefix = String::new();
    let mut observability_extra = String::new();
    let mut in_observability = false;
    for line in extra_toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_observability = trimmed == "[observability]";
            if in_observability {
                continue;
            }
        }
        let target = if in_observability {
            &mut observability_extra
        } else {
            &mut extra_prefix
        };
        target.push_str(line);
        target.push('\n');
    }
    let mut observability = String::new();
    for (key, value) in [
        ("tracing_level", "\"info\""),
        ("log_redaction", "true"),
        ("user_prompt_redaction", "false"),
    ] {
        if !observability_extra.lines().any(|line| {
            line.split_once('=')
                .is_some_and(|(name, _)| name.trim() == key)
        }) {
            observability.push_str(&format!("{key} = {value}\n"));
        }
    }
    observability.push_str(&observability_extra);
    let config = format!(
        r#"{extra_prefix}
[listener]
proxy_addr = "{proxy_addr}"
admin_addr = "{admin_addr}"
metrics_addr = "{metrics_addr}"

[body]
messages_cap_bytes = {messages_cap_bytes}
files_cap_bytes = 1048576

[timeouts]
upstream_total_secs = 30
drain_secs = 5

[runtime]
data_dir = "{data_dir}"

[storage]
kind = "sqlite"
path = "{storage_path}"

[aead]
key_env = "CC_LB_MASTER_KEY"

[observability]
{observability}

[[admin.auth.providers]]
kind = "static_token"
id = "test"
token_env = "{admin_token_env}"

[circuit_breaker]
failures_to_open = 3
window_secs = 10
half_open_after_secs = 30


[bulkhead]
max_conns_per_upstream = 50
semaphore_per_upstream = 100
"#
    );
    std::fs::write(path, config).expect("write config");
}

#[test]
fn extra_observability_options_merge_with_fixture_defaults() {
    let dir = tempfile::tempdir().expect("config fixture directory");
    let path = dir.path().join("cc-lb.toml");
    let addr = "127.0.0.1:0".parse().expect("fixture address");
    write_config_with_extra(
        &path,
        addr,
        addr,
        addr,
        "request_event_retention_days = 30\n\
         [observability]\n\
         request_diagnostics_log = true\n\
         tracing_level = \"debug\"\n\
         [upstream_affinity]\n\
         ttl_days = 2\n",
        256,
    );
    let config = cc_lb_config::Config::load(&path).expect("merged fixture config parses");
    assert!(config.observability.request_diagnostics_log);
    assert_eq!(config.observability.tracing_level, "debug");
    assert!(config.observability.log_redaction);
    assert!(!config.observability.user_prompt_redaction);
    assert_eq!(config.request_event_retention_days, 30);
    assert_eq!(config.upstream_affinity.ttl_days, 2);
}

/// Clones an initialized blank SQLite database template to `path` and opens it
/// without re-running the full schema migration sequence per test.
pub async fn templated_sqlite_storage(
    path: &Path,
    clock: ClockHandle,
) -> StorageResult<SqliteStorage> {
    static TEMPLATE_BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    let bytes = TEMPLATE_BYTES.get_or_init(|| {
        if let Some(shared) = std::env::var_os("CC_LB_SQLITE_TEMPLATE_PATH")
            && !shared.is_empty()
            && let Ok(cached) = std::fs::read(&shared)
        {
            return cached;
        }
        let generated = std::thread::spawn(|| {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("build template sqlite runtime");
            rt.block_on(async {
                let dir = tempfile::tempdir().expect("template sqlite dir");
                let template_path = dir.path().join("template.sqlite");
                let url = format!("sqlite://{}", template_path.display());
                let storage = open_sqlite(&url, Arc::new(SystemClock))
                    .await
                    .expect("open template sqlite");
                MetaStore::initialize(&storage)
                    .await
                    .expect("initialize template sqlite");
                storage.pool().close().await;
                use sqlx::Connection as _;
                let mut conn = sqlx::SqliteConnection::connect(&url)
                    .await
                    .expect("connect template sqlite for checkpoint");
                sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
                    .execute(&mut conn)
                    .await
                    .expect("checkpoint template sqlite");
                sqlx::query("PRAGMA journal_mode = DELETE")
                    .execute(&mut conn)
                    .await
                    .expect("switch template sqlite journal mode");
                conn.close().await.expect("close template sqlite");
                std::fs::read(&template_path).expect("read template sqlite bytes")
            })
        })
        .join()
        .expect("template sqlite thread");
        if let Some(shared) = std::env::var_os("CC_LB_SQLITE_TEMPLATE_PATH")
            && !shared.is_empty()
        {
            let shared_path = PathBuf::from(shared);
            if let Some(parent) = shared_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let tmp_path =
                shared_path.with_file_name(format!("template.sqlite.tmp.{}", std::process::id()));
            if std::fs::write(&tmp_path, &generated).is_ok() {
                let _ = std::fs::rename(&tmp_path, &shared_path);
                let _ = std::fs::remove_file(&tmp_path);
            }
        }
        generated
    });
    std::fs::write(path, bytes).map_err(|error| StorageError::Fatal {
        message: format!("write templated sqlite {}: {error}", path.display()),
    })?;
    let url = format!("sqlite://{}", path.display());
    open_sqlite_existing(&url, clock).await
}

async fn seed_storage(
    storage_path: &Path,
    upstream_addr: SocketAddr,
    principal_limits: Vec<Limit>,
    topology: TestTopology,
) -> ManagedTestKey {
    let storage = Arc::new(
        templated_sqlite_storage(storage_path, Arc::new(SystemClock))
            .await
            .expect("test storage opens"),
    );
    let key = seed_storage_on(&storage, upstream_addr, principal_limits, topology).await;
    storage.pool().close().await;
    key
}

async fn seed_storage_on(
    storage: &Arc<SqliteStorage>,
    upstream_addr: SocketAddr,
    principal_limits: Vec<Limit>,
    topology: TestTopology,
) -> ManagedTestKey {
    // The spawned/in-process server uses [0; 32] as its AEAD master key, so the
    // same zero key encrypts seeded credentials.
    let aead = AeadService::from_master_key([0; 32]);
    for name in topology.upstream_names() {
        let upstream = UpstreamStore::create(
            storage.as_ref(),
            UpstreamCreate {
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                id: Uuid::new_v4(),
                name: (*name).to_owned(),
                kind: UpstreamKind::AnthropicApiKey,
                base_url: Some(
                    Url::parse(&format!("http://{upstream_addr}"))
                        .expect("fake upstream URL parses"),
                ),
                api_key_ciphertext: None,
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                api_key_access: None,
            },
        )
        .await
        .expect("seed upstream");
        let ciphertext = aead
            .encrypt(b"sk-ant-fixture-secret", upstream.id.as_bytes())
            .expect("seed api-key ciphertext");
        UpstreamStore::update(
            storage.as_ref(),
            upstream.id,
            upstream.revision,
            UpstreamUpdate {
                api_key_ciphertext: Some(ciphertext),
                ..UpstreamUpdate::default()
            },
        )
        .await
        .expect("seed upstream api-key secret");
    }
    PrincipalStore::create(
        storage.as_ref(),
        PrincipalCreate {
            name: "api-key".to_owned(),
            kind: PrincipalKind::Machine,
            allowed_models: Vec::new(),
            allowed_upstreams: Vec::new(),
            default_limits: principal_limits,
            cache_keepalive: None,
            openai_oauth_compat: None,
        },
        1,
    )
    .await
    .expect("seed principal");
    let managed_store: Arc<dyn ManagedKeyStore> = storage.clone();
    let key_store = KeyStore::new(managed_store);
    let (_record, plaintext) = key_store
        .create(
            "api-key",
            CreateParams {
                label: "live-qa".to_owned(),
                description: None,
                expires_at_unix_secs: None,
                limit_overrides: Vec::new(),
            },
        )
        .await
        .expect("seed managed key");
    let (key_id, _) =
        cc_lb_control::api_keys::secret::parse(plaintext.expose()).expect("generated key parses");
    ManagedTestKey {
        key_id,
        plaintext: plaintext.expose().to_owned(),
    }
}

fn ready_timeout(default: std::time::Duration) -> std::time::Duration {
    std::env::var("CC_LB_TEST_READY_TIMEOUT_SECS")
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .map(std::time::Duration::from_secs)
        .unwrap_or(default)
}

async fn wait_for_proxy_ready_or_exit(
    process: &mut TestProcess,
    addr: SocketAddr,
    _managed_key: &ManagedTestKey,
) -> Result<(), StartupFailure> {
    wait_for_status_with_request_or_exit(
        process,
        addr,
        "/readyz",
        200,
        &format!("GET /readyz HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
    )
    .await
}

async fn wait_for_status_or_exit(
    process: &mut TestProcess,
    addr: SocketAddr,
    path: &str,
    status: u16,
) -> Result<(), StartupFailure> {
    wait_for_status_with_request_or_exit(
        process,
        addr,
        path,
        status,
        &format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
    )
    .await
}

async fn wait_for_status_with_request_or_exit(
    process: &mut TestProcess,
    addr: SocketAddr,
    path: &str,
    status: u16,
    request: &str,
) -> Result<(), StartupFailure> {
    let deadline = std::time::Instant::now() + ready_timeout(std::time::Duration::from_secs(60));
    loop {
        if let Some(exit_status) = process.try_wait().expect("poll cc-lb child") {
            let stderr = process.finish_stderr();
            return Err(startup_failure_for_exit(exit_status, stderr));
        }

        let last = match raw_http(addr, request).await {
            Ok(response) => {
                let last = format!("status={} body={}", response.status, response.body);
                if response.status == status {
                    return Ok(());
                }
                last
            }
            Err(error) => format!("error={error}"),
        };
        if std::time::Instant::now() >= deadline {
            return Err(StartupFailure {
                message: format!(
                    "server did not become ready at http://{addr}{path}; expected status {status}; last {last}"
                ),
                address_in_use: false,
            });
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

fn startup_failure_for_exit(exit_status: ExitStatus, stderr: String) -> StartupFailure {
    let address_in_use =
        stderr.contains("Address already in use") || stderr.contains("os error 98");
    StartupFailure {
        message: format!(
            "cc-lb child exited before becoming ready: {exit_status}\nstderr:\n{stderr}"
        ),
        address_in_use,
    }
}

pub struct RawResponse {
    pub status: u16,
    pub headers: String,
    pub body: String,
}

pub async fn http_get(addr: SocketAddr, path: &str) -> std::io::Result<RawResponse> {
    raw_http(
        addr,
        &format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
    )
    .await
}

pub async fn admin_get(addr: SocketAddr, path: &str, token: &str) -> std::io::Result<RawResponse> {
    raw_http(
        addr,
        &format!(
            "GET {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await
}

pub async fn proxy_get(
    addr: SocketAddr,
    path: &str,
    api_key: &str,
) -> std::io::Result<RawResponse> {
    raw_http(
        addr,
        &format!(
            "GET {path} HTTP/1.1\r\nHost: {addr}\r\nx-api-key: {api_key}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await
}

pub async fn http_delete(
    addr: SocketAddr,
    path: &str,
    api_key: &str,
) -> std::io::Result<RawResponse> {
    raw_http(
        addr,
        &format!(
            "DELETE {path} HTTP/1.1\r\nHost: {addr}\r\nx-api-key: {api_key}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await
}

pub async fn http_post(
    addr: SocketAddr,
    path: &str,
    api_key: &str,
    body: &str,
    extra_headers: &[(&str, &str)],
) -> std::io::Result<RawResponse> {
    let mut request = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nx-api-key: {api_key}\r\nanthropic-version: 2023-06-01\r\ncontent-type: application/json\r\ncontent-length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in extra_headers {
        request.push_str(name);
        request.push_str(": ");
        request.push_str(value);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    request.push_str(body);
    raw_http(addr, &request).await
}

async fn raw_http(addr: SocketAddr, request: &str) -> std::io::Result<RawResponse> {
    let mut stream = TcpStream::connect(addr).await?;
    stream.write_all(request.as_bytes()).await?;

    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).await?;
    let text = String::from_utf8_lossy(&bytes).to_string();
    let status = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    let (headers, body) = split_response(&text);
    Ok(RawResponse {
        status,
        headers,
        body,
    })
}

fn split_response(text: &str) -> (String, String) {
    match text.split_once("\r\n\r\n") {
        Some((headers, body)) => (headers.to_owned(), body.to_owned()),
        _ => (text.to_owned(), String::new()),
    }
}

#[test]
fn reserve_test_port_uses_non_ephemeral_range_and_exclusive_leases() {
    let (listener, lease) = reserve_test_port();
    let port = listener.local_addr().expect("reserved local addr").port();
    assert!(
        (RESERVED_PORT_RANGE_START..RESERVED_PORT_RANGE_START + RESERVED_PORT_RANGE_LEN)
            .contains(&port),
        "reserved port {port} fell outside non-ephemeral range"
    );

    let lock_path = port_lock_path(port);
    let contender = open_port_lock_file(&lock_path);
    assert!(
        matches!(contender.try_lock(), Err(TryLockError::WouldBlock)),
        "active PortLease must block concurrent lock acquisition for port {port}"
    );
    drop(contender);
    drop(listener);
    drop(lease);

    let reacquired = open_port_lock_file(&lock_path);
    reacquired
        .try_lock()
        .expect("dropping PortLease must release the advisory port lock");
}

pub async fn build_app_for_testing(
    mut config: Config,
    clock: ClockHandle,
) -> Result<cc_lb_server::app::App, Box<dyn std::error::Error + Send + Sync>> {
    let dir = tempfile::TempDir::new()?;
    let path = dir.path().join("storage.sqlite");
    let aead = Arc::new(AeadService::from_master_key([0u8; 32]));
    let database_url = format!("sqlite://{}", path.display());
    let storage_arc = Arc::new(open_sqlite(&database_url, clock.clone()).await?);
    storage_arc.initialize().await?;
    let managed_store: Arc<dyn ManagedKeyStore> = storage_arc.clone();
    let storage: Arc<dyn Storage> = storage_arc;
    config.storage = cc_lb_config::StorageConfig::Sqlite { path };
    config.aead.key_env = "__CC_LB_TEST_KEY__".to_owned();
    std::mem::forget(dir);
    Ok(
        cc_lb_server::app::build_app_with_storage(
            config,
            None,
            managed_store,
            storage,
            aead,
            clock,
        )
        .await?,
    )
}

#[cfg(feature = "postgres")]
pub(crate) const POSTGRES_TEST_SCHEMA: &str = "cc_lb_app_test";

#[cfg(feature = "postgres")]
pub(crate) async fn reset_app_testing_postgres_schema(
    database_url: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use sqlx::postgres::PgPoolOptions;

    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(database_url)
        .await?;
    sqlx::query("DROP SCHEMA IF EXISTS cc_lb_app_test CASCADE")
        .execute(&pool)
        .await?;
    sqlx::query("CREATE SCHEMA cc_lb_app_test")
        .execute(&pool)
        .await?;
    pool.close().await;
    Ok(())
}

#[cfg(feature = "postgres")]
pub async fn build_app_for_testing_postgres(
    database_url: &str,
    clock: ClockHandle,
) -> Result<cc_lb_server::app::App, Box<dyn std::error::Error + Send + Sync>> {
    use cc_lb_storage_api::Storage as StorageTrait;
    use sqlx::postgres::PgPoolOptions;

    reset_app_testing_postgres_schema(database_url).await?;
    let search_path = format!("{POSTGRES_TEST_SCHEMA}, public");
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .after_connect(move |connection, _metadata| {
            let search_path = search_path.clone();
            Box::pin(async move {
                sqlx::query("SELECT set_config('search_path', $1, false)")
                    .bind(&search_path)
                    .execute(&mut *connection)
                    .await?;
                Ok(())
            })
        })
        .connect(database_url)
        .await?;

    let init_storage: Arc<dyn StorageTrait> = Arc::new(
        cc_lb_storage_postgres::PostgresStorage::new(pool.clone(), clock.clone()),
    );
    init_storage.initialize().await?;
    seed_app_testing_storage(init_storage.as_ref(), None, &*clock).await?;

    sqlx::query("TRUNCATE managed_api_key_index_v1, managed_api_keys_v1")
        .execute(&pool)
        .await?;

    let managed_store: Arc<dyn ManagedKeyStore> =
        Arc::new(cc_lb_storage_postgres::PostgresManagedKeyStore::new(
            pool,
            Arc::new(cc_lb_storage_postgres::adapter::retry::RetryPolicy::default()),
            clock.clone(),
        ));
    let aead = Arc::new(AeadService::from_master_key([0u8; 32]));
    let config = build_app_for_testing_postgres_config(database_url);
    Ok(cc_lb_server::app::build_app_with_storage(
        config,
        None,
        managed_store,
        init_storage,
        aead,
        clock,
    )
    .await?)
}

#[cfg(feature = "postgres")]
pub async fn seed_app_testing_storage(
    storage: &dyn Storage,
    upstream_base_url: Option<Url>,
    clock: &dyn cc_lb_clock::Clock,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use cc_lb_clock::unix_secs;
    use cc_lb_storage_api::principal::LimitKind;

    let now = unix_secs(clock.now());
    match PrincipalStore::create(
        storage,
        PrincipalCreate {
            name: "test-principal".to_owned(),
            kind: PrincipalKind::Machine,
            default_limits: vec![Limit {
                kind: LimitKind::Requests,
                window_secs: 60,
                cap_micros: 1_000_000,
            }],
            allowed_models: vec!["*".to_owned()],
            allowed_upstreams: vec![],
            cache_keepalive: None,
            openai_oauth_compat: None,
        },
        now,
    )
    .await
    {
        Ok(_) | Err(StorageError::Conflict { .. }) => {}
        Err(error) => return Err(Box::new(error)),
    }

    if UpstreamStore::get_by_name(storage, "test-upstream")
        .await?
        .is_none()
    {
        match UpstreamStore::create(
            storage,
            UpstreamCreate {
                id: Uuid::new_v4(),
                name: "test-upstream".to_owned(),
                kind: UpstreamKind::AnthropicApiKey,
                base_url: upstream_base_url,
                api_key_ciphertext: None,
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                api_key_access: None,
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
            },
        )
        .await
        {
            Ok(record) => {
                let ciphertext = AeadService::from_master_key([0u8; 32])
                    .encrypt(b"sk-ant-fixture-secret", record.id.as_bytes())
                    .map_err(|error| format!("test upstream api-key encryption failed: {error}"))?;
                UpstreamStore::update(
                    storage,
                    record.id,
                    record.revision,
                    UpstreamUpdate {
                        api_key_ciphertext: Some(ciphertext),
                        ..UpstreamUpdate::default()
                    },
                )
                .await?;
            }
            Err(StorageError::Conflict { .. }) => {}
            Err(error) => return Err(Box::new(error)),
        }
    }
    Ok(())
}

#[cfg(feature = "postgres")]
fn build_app_for_testing_postgres_config(database_url: &str) -> Config {
    let mut config = Config {
        storage: cc_lb_config::StorageConfig::Postgres {
            url: database_url.to_owned(),
            pool: cc_lb_config::PostgresPoolConfig::default(),
        },
        ..Config::default()
    };
    config.aead.key_env = "__CC_LB_TEST_KEY__".to_owned();
    config
}
