use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path};

use thiserror::Error;

mod wasmtime;

use crate::types::MAX_UPSTREAM_KEEPALIVE_SECS;
use crate::{AdminAuthProviderConfig, Config, ConfigError, DEFAULT_SQLITE_PATH, StorageConfig};

#[derive(Clone, Debug, Error, Eq, PartialEq)]
#[error("{field}: {message}")]
pub struct ValidationError {
    pub field: String,
    pub message: String,
}

impl ValidationError {
    fn new(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            message: message.into(),
        }
    }
}

/// PostgreSQL keeps `statement_timeout` as milliseconds in a signed 32-bit
/// integer and refuses the `SET` cc-lb sends on each new connection above that.
const POSTGRES_MAX_STATEMENT_TIMEOUT_SECS: u64 = 2_147_483;

pub fn validate_config(config: &Config) -> Result<(), ConfigError> {
    validate_admin_auth(config)?;
    validate_listener(config)?;
    validate_body(config)?;
    validate_timeouts(config)?;
    validate_tls_filesystem(config)?;
    validate_storage(config)?;
    validate_storage_filesystem(config)?;
    validate_scheduler_pool(config)?;
    validate_aead(config)?;
    validate_otlp_endpoint(config)?;
    validate_oauth(config)?;
    validate_federation(config)?;
    validate_upstream_affinity(config)?;
    validate_upstream_wif(config)?;
    validate_api_key_usage_poll(config)?;
    validate_warmup(config)?;
    validate_scheduler_keepalive_dispatch_timeout(config)?;
    wasmtime::validate_wasmtime_runtime(config)?;
    Ok(())
}

pub fn validate_config_without_filesystem(config: &Config) -> Result<(), ConfigError> {
    validate_admin_auth(config)?;
    validate_listener(config)?;
    validate_body(config)?;
    validate_timeouts(config)?;
    validate_tls(config)?;
    validate_storage(config)?;
    validate_scheduler_pool(config)?;
    validate_aead(config)?;
    validate_otlp_endpoint(config)?;
    validate_oauth(config)?;
    validate_federation(config)?;
    validate_upstream_affinity(config)?;
    validate_upstream_wif(config)?;
    validate_api_key_usage_poll(config)?;
    validate_warmup(config)?;
    validate_scheduler_keepalive_dispatch_timeout(config)?;
    wasmtime::validate_wasmtime_runtime(config)?;
    Ok(())
}

fn validate_admin_auth(config: &Config) -> Result<(), ValidationError> {
    let mut provider_ids = HashSet::new();

    for (index, provider) in config.admin.auth.providers.iter().enumerate() {
        let prefix = format!("admin.auth.providers[{index}]");
        let id = match provider {
            AdminAuthProviderConfig::StaticToken { id, token_env } => {
                if token_env.trim().is_empty() {
                    return Err(ValidationError::new(
                        format!("{prefix}.token_env"),
                        "static token environment variable must not be empty",
                    ));
                }
                id
            }
            AdminAuthProviderConfig::CloudflareAccess {
                id,
                team_domain,
                audiences,
                header,
            } => {
                validate_cloudflare_team_domain(&prefix, team_domain)?;
                if audiences.is_empty() {
                    return Err(ValidationError::new(
                        format!("{prefix}.audiences"),
                        "at least one Cloudflare Access audience is required",
                    ));
                }
                if http::HeaderName::from_bytes(header.as_bytes()).is_err() {
                    return Err(ValidationError::new(
                        format!("{prefix}.header"),
                        "Cloudflare Access header must be a valid HTTP header name",
                    ));
                }
                id
            }
        };

        if id.trim().is_empty() {
            return Err(ValidationError::new(
                format!("{prefix}.id"),
                "admin authentication provider id must not be empty",
            ));
        }
        if !provider_ids.insert(id.as_str()) {
            return Err(ValidationError::new(
                format!("{prefix}.id"),
                "admin authentication provider id must be unique",
            ));
        }
    }

    Ok(())
}

fn validate_listener(config: &Config) -> Result<(), ValidationError> {
    let Some(raw) = config.listener.public_proxy_url.as_deref() else {
        return Ok(());
    };
    let field = "listener.public_proxy_url";
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ValidationError::new(
            field,
            "public proxy URL must not be empty when set",
        ));
    }
    if trimmed
        .bytes()
        .any(|b| b < 0x20 || b == 0x7f || b.is_ascii_whitespace())
    {
        return Err(ValidationError::new(
            field,
            "public proxy URL must not contain whitespace or control characters",
        ));
    }
    let parsed = url::Url::parse(trimmed)
        .map_err(|_| ValidationError::new(field, "public proxy URL must be a valid URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(ValidationError::new(
            field,
            "public proxy URL must use http:// or https:// with a valid host",
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ValidationError::new(
            field,
            "public proxy URL must not contain embedded URL credentials",
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(ValidationError::new(
            field,
            "public proxy URL must not include a query string or fragment",
        ));
    }
    let raw_path = trimmed
        .split_once("://")
        .and_then(|(_, rest)| rest.find('/').map(|idx| &rest[idx..]))
        .unwrap_or("");
    if raw_path.contains(['[', ']', '{', '}']) || parsed.path().contains(['[', ']', '{', '}']) {
        return Err(ValidationError::new(
            field,
            "public proxy URL path must not contain brackets",
        ));
    }
    Ok(())
}

fn validate_cloudflare_team_domain(prefix: &str, team_domain: &str) -> Result<(), ValidationError> {
    let field = format!("{prefix}.team_domain");
    let parsed = url::Url::parse(team_domain).map_err(|_| {
        ValidationError::new(
            field.clone(),
            "Cloudflare Access team domain must be a valid HTTPS URL",
        )
    })?;

    if parsed.scheme() != "https"
        || parsed.host_str().is_none()
        || parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(ValidationError::new(
            field,
            "Cloudflare Access team domain must be an HTTPS origin without a path or query",
        ));
    }

    Ok(())
}
fn validate_upstream_affinity(config: &Config) -> Result<(), ValidationError> {
    if config.upstream_affinity.ttl_days == 0 {
        return Err(ValidationError::new(
            "upstream_affinity.ttl_days",
            "upstream affinity TTL must be greater than zero",
        ));
    }
    Ok(())
}

/// Smallest `api_key_usage_poll` interval: each tick sends up to two org
/// usage-report requests per upstream.
const API_KEY_USAGE_POLL_MIN_INTERVAL_SECS: u64 = 60;
/// Largest `api_key_usage_poll` interval (7 days): the hourly usage window
/// spans the last 7 days, so a longer interval leaves gaps. The bound also
/// keeps the scheduler's first tick (`interval + jitter`, jitter below the
/// interval) far inside the `DateTime` range.
const API_KEY_USAGE_POLL_MAX_INTERVAL_SECS: u64 = 7 * 24 * 60 * 60;

fn validate_api_key_usage_poll(config: &Config) -> Result<(), ValidationError> {
    let Some(job) = config.scheduler.recurring_jobs.get("api_key_usage_poll") else {
        return Ok(());
    };
    if !(API_KEY_USAGE_POLL_MIN_INTERVAL_SECS..=API_KEY_USAGE_POLL_MAX_INTERVAL_SECS)
        .contains(&job.interval_secs)
    {
        return Err(ValidationError::new(
            "scheduler.recurring_jobs.api_key_usage_poll.interval_secs",
            format!(
                "API-key usage poll interval must be between {API_KEY_USAGE_POLL_MIN_INTERVAL_SECS} and {API_KEY_USAGE_POLL_MAX_INTERVAL_SECS} seconds"
            ),
        ));
    }
    if job.jitter_secs >= job.interval_secs {
        return Err(ValidationError::new(
            "scheduler.recurring_jobs.api_key_usage_poll.jitter_secs",
            "API-key usage poll jitter must be less than its interval",
        ));
    }
    Ok(())
}

/// Model-name prefixes billed to the Antigravity Claude/GPT-OSS quota group
/// (the same rule routing uses to pick the third-party quota family).
const GEMINI_THIRD_PARTY_MODEL_PREFIXES: [&str; 2] = ["claude-", "gpt-oss-"];

fn validate_warmup(config: &Config) -> Result<(), ValidationError> {
    let model = config.warmup.gemini_third_party_model.as_str();
    if !GEMINI_THIRD_PARTY_MODEL_PREFIXES
        .iter()
        .any(|prefix| model.starts_with(prefix))
    {
        return Err(ValidationError::new(
            "warmup.gemini_third_party_model",
            "Gemini third-party warm-up model must start with `claude-` or `gpt-oss-`",
        ));
    }
    Ok(())
}

/// The scheduler worker applies this timeout to every job handler.
const SCHEDULER_JOB_TIMEOUT_SECS: u64 = 60;

fn validate_scheduler_keepalive_dispatch_timeout(config: &Config) -> Result<(), ValidationError> {
    if config.scheduler.keepalive_dispatch_timeout_secs == 0
        || config.scheduler.keepalive_dispatch_timeout_secs >= SCHEDULER_JOB_TIMEOUT_SECS
    {
        return Err(ValidationError::new(
            "scheduler.keepalive_dispatch_timeout_secs",
            format!(
                "keep-alive dispatch timeout must be greater than zero and less than the scheduler job timeout of {SCHEDULER_JOB_TIMEOUT_SECS} seconds"
            ),
        ));
    }
    Ok(())
}

fn validate_body(config: &Config) -> Result<(), ValidationError> {
    if config.body.max_buffered_response_bytes == 0 {
        return Err(ValidationError::new(
            "body.max_buffered_response_bytes",
            "max buffered response bytes must be greater than zero",
        ));
    }
    Ok(())
}

fn validate_timeouts(config: &Config) -> Result<(), ValidationError> {
    if config.timeouts.upstream_connect_secs == 0 {
        return Err(ValidationError::new(
            "timeouts.upstream_connect_secs",
            "upstream connect timeout must be greater than zero",
        ));
    }
    let effective_total_secs = config.timeouts.upstream_total_secs.max(1);
    if config.timeouts.upstream_connect_secs > effective_total_secs {
        return Err(ValidationError::new(
            "timeouts.upstream_connect_secs",
            format!(
                "upstream connect timeout {}s cannot exceed effective upstream total timeout {}s",
                config.timeouts.upstream_connect_secs, effective_total_secs
            ),
        ));
    }
    if config.timeouts.upstream_keepalive_interval_secs > MAX_UPSTREAM_KEEPALIVE_SECS {
        return Err(ValidationError::new(
            "timeouts.upstream_keepalive_interval_secs",
            format!(
                "upstream keep-alive interval must be at most {MAX_UPSTREAM_KEEPALIVE_SECS} seconds; 0 turns it off"
            ),
        ));
    }
    if !(1..=MAX_UPSTREAM_KEEPALIVE_SECS).contains(&config.timeouts.upstream_keepalive_timeout_secs)
    {
        return Err(ValidationError::new(
            "timeouts.upstream_keepalive_timeout_secs",
            format!(
                "upstream keep-alive timeout must be between 1 and {MAX_UPSTREAM_KEEPALIVE_SECS} seconds"
            ),
        ));
    }
    Ok(())
}

fn validate_tls(config: &Config) -> Result<(), ValidationError> {
    validate_tls_paths(config, |_, _| Ok(()))
}

fn validate_tls_filesystem(config: &Config) -> Result<(), ValidationError> {
    validate_tls_paths(config, ensure_existing_file)
}

fn validate_tls_paths(
    config: &Config,
    mut validate_path: impl FnMut(&str, &Path) -> Result<(), ValidationError>,
) -> Result<(), ValidationError> {
    if let Some(tls) = &config.listener.tls {
        if tls.handshake_timeout_secs == 0 {
            return Err(ValidationError::new(
                "listener.tls.handshake_timeout_secs",
                "TLS handshake timeout must be greater than zero",
            ));
        }
        let cert_path = tls.cert_path.as_deref().ok_or_else(|| {
            ValidationError::new("listener.tls.cert_path", "missing TLS certificate path")
        })?;
        validate_path("listener.tls.cert_path", cert_path)?;

        let key_path = tls
            .key_path
            .as_deref()
            .ok_or_else(|| ValidationError::new("listener.tls.key_path", "missing TLS key path"))?;
        validate_path("listener.tls.key_path", key_path)?;
    }
    Ok(())
}

fn validate_storage(config: &Config) -> Result<(), ConfigError> {
    match &config.storage {
        StorageConfig::Postgres { url, pool } => {
            validate_postgres_url(url)?;
            if let Some(listener_url) = pool.listener_url.as_deref() {
                validate_postgres_url(listener_url)?;
            }
            if pool.pgbouncer_transaction_pooling && pool.listener_url.is_none() {
                return Err(ValidationError::new(
                    "storage.pool.listener_url",
                    "listener_url must be configured to a direct PostgreSQL URL when pgbouncer_transaction_pooling is enabled",
                )
                .into());
            }
            if pool.pgbouncer_transaction_pooling && pool.statement_cache_capacity == Some(0) {
                return Err(ValidationError::new(
                    "storage.pool.statement_cache_capacity",
                    "statement_cache_capacity must be greater than 0 when pgbouncer_transaction_pooling is enabled (SQLx 0.9 requires PgBouncer >= 1.21 prepared-statement tracking with a bounded cache)",
                )
                .into());
            }
            if pool.statement_timeout_secs >= config.timeouts.upstream_total_secs {
                return Err(ConfigError::StatementTimeoutExceedsRequestTimeout {
                    statement: pool.statement_timeout_secs,
                    request: config.timeouts.upstream_total_secs,
                });
            }
            validate_max_connections("storage.pool", pool.max_connections)?;
            validate_acquire_timeout("storage.pool", pool.acquire_timeout_secs)?;
            validate_statement_timeout("storage.pool", pool.statement_timeout_secs)?;
            validate_ssl_mode("storage.pool", pool.sslmode.as_deref())?;
        }
        StorageConfig::Sqlite { path } => {
            // SQLite takes an empty path for a new temporary database in every
            // connection, so the schema of one is missing in the next.
            if path.as_os_str().is_empty() {
                return Err(ValidationError::new(
                    "storage.path",
                    "database path must not be empty",
                )
                .into());
            }
        }
    }

    Ok(())
}

fn validate_scheduler_pool(config: &Config) -> Result<(), ValidationError> {
    const POOL: &str = "scheduler.separate_pool";
    let scheduler = &config.scheduler.separate_pool;
    validate_acquire_timeout(POOL, scheduler.acquire_timeout_secs)?;
    // SQLite always uses one connection and ignores the other settings.
    if let StorageConfig::Postgres { pool, .. } = &config.storage {
        validate_max_connections(POOL, scheduler.max_connections)?;
        validate_ssl_mode(POOL, scheduler.sslmode.as_deref())?;
        // Behind a transaction pooler no `SET` is sent.
        if !pool.pgbouncer_transaction_pooling {
            validate_statement_timeout(POOL, scheduler.statement_timeout_secs)?;
        }
    }
    Ok(())
}

fn validate_max_connections(pool: &str, max_connections: u32) -> Result<(), ValidationError> {
    if max_connections == 0 {
        return Err(ValidationError::new(
            format!("{pool}.max_connections"),
            "maximum connections must be greater than zero",
        ));
    }
    Ok(())
}

fn validate_acquire_timeout(pool: &str, secs: u64) -> Result<(), ValidationError> {
    if secs == 0 {
        return Err(ValidationError::new(
            format!("{pool}.acquire_timeout_secs"),
            "connection wait must be greater than zero",
        ));
    }
    Ok(())
}

fn validate_statement_timeout(pool: &str, secs: u64) -> Result<(), ValidationError> {
    if secs > POSTGRES_MAX_STATEMENT_TIMEOUT_SECS {
        return Err(ValidationError::new(
            format!("{pool}.statement_timeout_secs"),
            format!(
                "statement timeout must be at most {POSTGRES_MAX_STATEMENT_TIMEOUT_SECS} seconds"
            ),
        ));
    }
    Ok(())
}

/// The names both connection factories accept.
fn validate_ssl_mode(pool: &str, sslmode: Option<&str>) -> Result<(), ValidationError> {
    let Some(sslmode) = sslmode else {
        return Ok(());
    };
    if matches!(
        sslmode.to_ascii_lowercase().as_str(),
        "disable"
            | "allow"
            | "prefer"
            | "require"
            | "verify-ca"
            | "verify_ca"
            | "verify-full"
            | "verify_full"
    ) {
        return Ok(());
    }
    Err(ValidationError::new(
        format!("{pool}.sslmode"),
        "SSL mode must be one of disable, allow, prefer, require, verify-ca, verify-full",
    ))
}

fn validate_aead(config: &Config) -> Result<(), ValidationError> {
    // No environment variable can have such a name.
    if config.aead.key_env.is_empty() || config.aead.key_env.contains('\0') {
        return Err(ValidationError::new(
            "aead.key_env",
            "name of the master key environment variable must not be empty",
        ));
    }
    Ok(())
}

/// Follows the OTLP exporter, which is built without TLS: startup stops at an
/// endpoint it cannot parse or that needs TLS. An empty one means the default.
fn validate_otlp_endpoint(config: &Config) -> Result<(), ValidationError> {
    const FIELD: &str = "observability.otlp_endpoint";
    let Some(endpoint) = config
        .observability
        .otlp_endpoint
        .as_deref()
        .filter(|endpoint| !endpoint.is_empty())
    else {
        return Ok(());
    };
    let has_scheme = endpoint
        .split_once("://")
        .is_some_and(|(scheme, _)| !scheme.contains(['/', '?', '#']));
    if has_scheme && endpoint.starts_with("unix:") {
        return Ok(());
    }
    let uri = if has_scheme {
        endpoint.parse::<http::Uri>()
    } else {
        format!("http://{endpoint}").parse()
    }
    .map_err(|error| ValidationError::new(FIELD, format!("invalid OTLP endpoint: {error}")))?;
    if uri.scheme() == Some(&http::uri::Scheme::HTTPS) || (!has_scheme && !otlp_is_insecure()) {
        return Err(ValidationError::new(
            FIELD,
            "OTLP endpoint must start with http://; TLS is not supported",
        ));
    }
    Ok(())
}

/// Whether the exporter reads an endpoint without a scheme as `http://`.
fn otlp_is_insecure() -> bool {
    std::env::var("OTEL_EXPORTER_OTLP_TRACES_INSECURE")
        .or_else(|_| std::env::var("OTEL_EXPORTER_OTLP_INSECURE"))
        .is_ok_and(|value| value.eq_ignore_ascii_case("true"))
}

fn validate_storage_filesystem(config: &Config) -> Result<(), ConfigError> {
    if let StorageConfig::Sqlite { path } = &config.storage {
        if path == Path::new(DEFAULT_SQLITE_PATH) && !path.exists() {
            return Ok(());
        }
        validate_sqlite_path(path)?;
    }
    Ok(())
}

fn validate_sqlite_path(path: &Path) -> Result<(), ValidationError> {
    if path.exists() {
        let metadata = fs::metadata(path).map_err(|error| {
            ValidationError::new("storage.path", format!("cannot inspect path: {error}"))
        })?;
        if !metadata.is_file() {
            return Err(ValidationError::new(
                "storage.path",
                format!("not a file: {}", path.display()),
            ));
        }
        if metadata.permissions().readonly() {
            return Err(ValidationError::new(
                "storage.path",
                format!("file is not writable: {}", path.display()),
            ));
        }
    }

    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent_metadata = fs::metadata(parent).map_err(|_| {
        ValidationError::new(
            "storage.path",
            format!("parent directory does not exist: {}", parent.display()),
        )
    })?;
    if !parent_metadata.is_dir() {
        return Err(ValidationError::new(
            "storage.path",
            format!("parent path is not a directory: {}", parent.display()),
        ));
    }
    if parent_metadata.permissions().readonly() {
        return Err(ValidationError::new(
            "storage.path",
            format!("parent directory is not writable: {}", parent.display()),
        ));
    }

    Ok(())
}

fn validate_oauth(config: &Config) -> Result<(), ValidationError> {
    if let Some(anthropic) = &config.oauth.anthropic
        && anthropic.client_id.trim().is_empty()
    {
        return Err(ValidationError::new(
            "oauth.anthropic.client_id",
            "client_id cannot be empty",
        ));
    }
    Ok(())
}

fn validate_federation(config: &Config) -> Result<(), ValidationError> {
    let fed = &config.federation;
    if fed.token_issuer.trim().is_empty() || fed.token_issuer.contains('\0') {
        return Err(ValidationError::new(
            "federation.token_issuer",
            "token_issuer must not be empty",
        ));
    }

    let mut issuer_ids = HashSet::new();
    let mut issuer_names = HashSet::new();
    let mut issuer_urls = HashSet::new();

    for (idx, issuer) in fed.issuers.iter().enumerate() {
        let prefix = format!("federation.issuers[{idx}]");
        if let Some(id) = issuer.id.as_deref() {
            validate_federation_record_id(&format!("{prefix}.id"), id)?;
            if !issuer_ids.insert(id.to_owned()) {
                return Err(ValidationError::new(
                    format!("{prefix}.id"),
                    format!("duplicate issuer id '{id}'"),
                ));
            }
        }
        if issuer.name.trim().is_empty() || issuer.name.contains('\0') {
            return Err(ValidationError::new(
                format!("{prefix}.name"),
                "issuer name must not be empty",
            ));
        }
        if !issuer_names.insert(issuer.name.clone()) {
            return Err(ValidationError::new(
                format!("{prefix}.name"),
                format!("duplicate issuer name '{}'", issuer.name),
            ));
        }
        validate_federation_url(
            &format!("{prefix}.issuer_url"),
            &issuer.issuer_url,
            fed.allow_loopback_jwks_http,
        )?;
        if !issuer_urls.insert(issuer.issuer_url.clone()) {
            return Err(ValidationError::new(
                format!("{prefix}.issuer_url"),
                format!("duplicate issuer_url '{}'", issuer.issuer_url),
            ));
        }
        if let Some(jwks_uri) = issuer.jwks_uri.as_deref() {
            validate_federation_url(
                &format!("{prefix}.jwks_uri"),
                jwks_uri,
                fed.allow_loopback_jwks_http,
            )?;
        }
        cc_lb_domain::normalize_and_validate_proxy_header(issuer.proxy_header.as_deref())
            .map_err(|reason| ValidationError::new(format!("{prefix}.proxy_header"), reason))?;
        cc_lb_domain::normalize_and_validate_fallback_subject_claim(
            issuer.fallback_subject_claim.as_deref(),
        )
        .map_err(|reason| {
            ValidationError::new(format!("{prefix}.fallback_subject_claim"), reason)
        })?;
        if issuer.audiences.is_empty()
            || issuer
                .audiences
                .iter()
                .any(|aud| aud.trim().is_empty() || aud.contains('\0'))
        {
            return Err(ValidationError::new(
                format!("{prefix}.audiences"),
                "audiences must contain at least one non-empty value",
            ));
        }
    }

    for (idx, issuer) in fed.issuers.iter().enumerate() {
        if issuer_ids.contains(&issuer.name) && issuer.id.as_deref() != Some(issuer.name.as_str()) {
            return Err(ValidationError::new(
                format!("federation.issuers[{idx}].name"),
                format!(
                    "issuer name '{}' collides with another issuer's id",
                    issuer.name
                ),
            ));
        }
    }

    for (idx, rule) in fed.rules.iter().enumerate() {
        let prefix = format!("federation.rules[{idx}]");
        if let Some(id) = rule.id.as_deref() {
            validate_federation_record_id(&format!("{prefix}.id"), id)?;
        }
        if rule.issuer_id.trim().is_empty() {
            return Err(ValidationError::new(
                format!("{prefix}.issuer_id"),
                "issuer_id must not be empty",
            ));
        }
        if !fed.issuers.is_empty()
            && !issuer_ids.contains(&rule.issuer_id)
            && !issuer_names.contains(&rule.issuer_id)
        {
            return Err(ValidationError::new(
                format!("{prefix}.issuer_id"),
                format!(
                    "issuer_id '{}' does not match any federation.issuers entry",
                    rule.issuer_id
                ),
            ));
        }
        let issuer = fed.issuers.iter().find(|issuer| {
            issuer.id.as_deref() == Some(rule.issuer_id.as_str()) || issuer.name == rule.issuer_id
        });
        for audience in &rule.match_claims.audiences_any {
            let audience = audience.trim();
            if audience.is_empty() || audience.contains('\0') {
                return Err(ValidationError::new(
                    format!("{prefix}.match_claims.audiences_any"),
                    "audiences_any entries must not be empty or contain NUL",
                ));
            }
            // Bootstrap validates rules against storage if no issuers are configured.
            if issuer.is_some_and(|issuer| !issuer.audiences.iter().any(|value| value == audience))
            {
                return Err(ValidationError::new(
                    format!("{prefix}.match_claims.audiences_any"),
                    format!("audience {audience:?} is not configured on the issuer"),
                ));
            }
        }
        if rule.name.trim().is_empty() || rule.name.contains('\0') {
            return Err(ValidationError::new(
                format!("{prefix}.name"),
                "rule name must not be empty",
            ));
        }
        if !(1..=3600).contains(&rule.token_ttl_secs) {
            return Err(ValidationError::new(
                format!("{prefix}.token_ttl_secs"),
                "token_ttl_secs must be between 1 and 3600",
            ));
        }
        if rule.match_claims.allow_fallback_subject {
            if !matches!(
                rule.mapping_mode,
                crate::types::FederationMappingModeConfig::ExplicitPrincipal
            ) {
                return Err(ValidationError::new(
                    format!("{prefix}.match_claims.allow_fallback_subject"),
                    "allow_fallback_subject requires mapping_mode = explicit_principal",
                ));
            }
            if rule
                .match_claims
                .sub_exact
                .as_deref()
                .is_none_or(|sub| sub.trim().is_empty())
            {
                return Err(ValidationError::new(
                    format!("{prefix}.match_claims.allow_fallback_subject"),
                    "allow_fallback_subject requires non-empty sub_exact",
                ));
            }
        }
        match rule.mapping_mode {
            crate::types::FederationMappingModeConfig::ExplicitPrincipal => {
                if rule.target_principal_id.is_none() && rule.target_principal_name.is_none() {
                    return Err(ValidationError::new(
                        format!("{prefix}.target_principal_id"),
                        "explicit_principal rule requires target_principal_id or target_principal_name",
                    ));
                }
                if let Some(pid) = rule.target_principal_id.as_deref()
                    && !looks_like_uuid(pid)
                {
                    return Err(ValidationError::new(
                        format!("{prefix}.target_principal_id"),
                        "target_principal_id must be a valid UUID",
                    ));
                }
            }
            crate::types::FederationMappingModeConfig::JitHuman => {
                let Some(tmpl) = rule.jit_template.as_ref() else {
                    return Err(ValidationError::new(
                        format!("{prefix}.jit_template"),
                        "jit_human rule requires jit_template",
                    ));
                };
                for (u_idx, uid) in tmpl.allowed_upstreams.iter().enumerate() {
                    if !looks_like_uuid(uid) {
                        return Err(ValidationError::new(
                            format!("{prefix}.jit_template.allowed_upstreams[{u_idx}]"),
                            "allowed upstream entry must be a valid UUID",
                        ));
                    }
                }
                for (l_idx, limit) in tmpl.default_limits.iter().enumerate() {
                    if !matches!(
                        limit.kind.as_str(),
                        "requests"
                            | "input_tokens"
                            | "output_tokens"
                            | "total_tokens"
                            | "cost_usd"
                            | "concurrent"
                    ) {
                        return Err(ValidationError::new(
                            format!("{prefix}.jit_template.default_limits[{l_idx}].kind"),
                            "limit kind must be one of requests, input_tokens, output_tokens, total_tokens, cost_usd, concurrent",
                        ));
                    }
                    if limit.cap_micros < 0 {
                        return Err(ValidationError::new(
                            format!("{prefix}.jit_template.default_limits[{l_idx}].cap_micros"),
                            "cap_micros must be non-negative",
                        ));
                    }
                    if limit.kind != "concurrent" && !(1..=604_800).contains(&limit.window_secs) {
                        return Err(ValidationError::new(
                            format!("{prefix}.jit_template.default_limits[{l_idx}].window_secs"),
                            "window_secs must be between 1 and 604800",
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

fn validate_federation_record_id(field: &str, id: &str) -> Result<(), ValidationError> {
    if id.is_empty()
        || id.len() > 128
        || id == "."
        || id == ".."
        || id.starts_with("system.")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(ValidationError::new(
            field.to_owned(),
            "federation id must be 1..=128 ASCII [A-Za-z0-9._-] characters and not '.', '..', or 'system.*'",
        ));
    }
    Ok(())
}

fn validate_federation_url(
    field: &str,
    raw: &str,
    allow_loopback_http: bool,
) -> Result<(), ValidationError> {
    let parsed = url::Url::parse(raw)
        .map_err(|_| ValidationError::new(field.to_owned(), "invalid URL syntax"))?;
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    match parsed.scheme() {
        "https" if !host.is_empty() => Ok(()),
        "http"
            if allow_loopback_http
                && matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]" | "::1") =>
        {
            Ok(())
        }
        _ => Err(ValidationError::new(
            field.to_owned(),
            "federation URL must use https:// (or http:// loopback when allow_loopback_jwks_http = true)",
        )),
    }
}

fn looks_like_uuid(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(idx, &b)| {
        if matches!(idx, 8 | 13 | 18 | 23) {
            b == b'-'
        } else {
            b.is_ascii_hexdigit()
        }
    })
}

pub fn validate_postgres_url(url: &str) -> Result<(), ConfigError> {
    let parsed = url::Url::parse(url).map_err(|_| ConfigError::InvalidPostgresUrl {
        message: "invalid URL syntax".to_owned(),
    })?;

    if !matches!(parsed.scheme(), "postgres" | "postgresql") {
        return Err(ConfigError::InvalidPostgresUrl {
            message: format!(
                "expected postgres:// or postgresql:// scheme, got '{}'",
                parsed.scheme()
            ),
        });
    }

    if parsed.host_str().map(str::is_empty).unwrap_or(true) {
        return Err(ConfigError::InvalidPostgresUrl {
            message: "missing host".to_owned(),
        });
    }

    Ok(())
}

fn validate_upstream_wif(config: &Config) -> Result<(), ValidationError> {
    let wif = &config.upstream_wif;
    for (idx, root) in wif.allowed_file_roots.iter().enumerate() {
        let field = format!("upstream_wif.allowed_file_roots[{idx}]");
        validate_clean_absolute_path(&field, root)?;
    }
    for (idx, host) in wif.allowed_upstream_hosts.iter().enumerate() {
        let field = format!("upstream_wif.allowed_upstream_hosts[{idx}]");
        let is_ipv6 = host.parse::<std::net::Ipv6Addr>().is_ok();
        if host.is_empty()
            || host != &host.to_ascii_lowercase()
            || host.contains('*')
            || host.contains('/')
            || host
                .bytes()
                .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
            || (!is_ipv6 && (host.contains(':') || host.split('.').any(str::is_empty)))
        {
            return Err(ValidationError::new(
                field,
                "allowed_upstream_hosts entries must be lowercase hostnames or IP literals without scheme, port, brackets, path, or wildcards",
            ));
        }
    }
    if let Some(socket) = wif.spiffe_socket_path.as_deref() {
        validate_clean_absolute_path("upstream_wif.spiffe_socket_path", socket)?;
    }

    let mut seen_ids = HashSet::new();
    for (idx, identity) in wif.identities.iter().enumerate() {
        let prefix = format!("upstream_wif.identities[{idx}]");
        validate_wif_identity(&prefix, identity, &mut seen_ids)?;
    }
    Ok(())
}

fn validate_wif_identity(
    prefix: &str,
    identity: &crate::UpstreamWifIdentityConfig,
    seen_ids: &mut HashSet<String>,
) -> Result<(), ValidationError> {
    use crate::UpstreamWifIdentityKind as Kind;

    validate_wif_identity_id(&format!("{prefix}.id"), &identity.id)?;
    if !seen_ids.insert(identity.id.clone()) {
        return Err(ValidationError::new(
            format!("{prefix}.id"),
            format!("duplicate upstream_wif identity id `{}`", identity.id),
        ));
    }

    if let Some(label) = identity.label.as_deref()
        && (label.trim().is_empty() || label.bytes().any(|b| b == 0 || b.is_ascii_control()))
    {
        return Err(ValidationError::new(
            format!("{prefix}.label"),
            "must not be empty or contain control characters",
        ));
    }

    let mut seen_providers = HashSet::new();
    for (p_idx, provider) in identity.allowed_providers.iter().enumerate() {
        let field = format!("{prefix}.allowed_providers[{p_idx}]");
        if !seen_providers.insert(*provider) {
            return Err(ValidationError::new(field, "duplicate provider entry"));
        }
        if !identity.kind.supports_target_provider(*provider) {
            return Err(ValidationError::new(
                field,
                format!(
                    "identity kind `{}` does not support target provider `{}` (aws_sts emits Google SigV4 GetCallerIdentity and only supports gemini/vertex)",
                    identity.kind.as_str(),
                    provider.as_str()
                ),
            ));
        }
    }

    if let Some(aud) = identity.fixed_audience.as_deref() {
        let trimmed = aud.trim();
        if trimmed.is_empty()
            || aud.len() > 512
            || aud.contains('*')
            || aud
                .bytes()
                .any(|b| b == 0 || b.is_ascii_control() || b.is_ascii_whitespace())
        {
            return Err(ValidationError::new(
                format!("{prefix}.fixed_audience"),
                "must be a non-empty non-wildcard string without whitespace (max 512 chars)",
            ));
        }
    }

    if let Some(issuer) = identity.issuer_url.as_deref() {
        let parsed = url::Url::parse(issuer).map_err(|err| {
            ValidationError::new(
                format!("{prefix}.issuer_url"),
                format!("invalid URL: {err}"),
            )
        })?;
        if parsed.scheme() != "https"
            || parsed.host_str().map(str::is_empty).unwrap_or(true)
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            return Err(ValidationError::new(
                format!("{prefix}.issuer_url"),
                "must be an https:// URL with host and without userinfo",
            ));
        }
    }

    let reject_unused = |cond: bool, field: &str| -> Result<(), ValidationError> {
        if cond {
            Err(ValidationError::new(
                format!("{prefix}.{field}"),
                format!(
                    "field `{field}` is not valid for identity kind `{}`",
                    identity.kind.as_str()
                ),
            ))
        } else {
            Ok(())
        }
    };

    reject_unused(
        identity.kind != Kind::File && identity.path.is_some(),
        "path",
    )?;
    reject_unused(
        identity.kind != Kind::K8sTokenRequest && identity.namespace.is_some(),
        "namespace",
    )?;
    reject_unused(
        !matches!(identity.kind, Kind::K8sTokenRequest | Kind::GcpMetadata)
            && identity.service_account.is_some(),
        "service_account",
    )?;
    reject_unused(
        identity.kind != Kind::K8sTokenRequest && identity.expiration_seconds.is_some(),
        "expiration_seconds",
    )?;
    reject_unused(
        identity.kind != Kind::AwsSts && identity.region.is_some(),
        "region",
    )?;
    reject_unused(
        identity.kind != Kind::AzureImds && identity.client_id.is_some(),
        "client_id",
    )?;
    reject_unused(
        identity.kind != Kind::AzureImds && identity.object_id.is_some(),
        "object_id",
    )?;
    reject_unused(
        identity.kind != Kind::AzureImds && identity.msi_res_id.is_some(),
        "msi_res_id",
    )?;
    reject_unused(
        identity.kind != Kind::SpiffeSocket && identity.spiffe_id.is_some(),
        "spiffe_id",
    )?;
    reject_unused(
        identity.kind != Kind::SpiffeSocket && identity.socket_path.is_some(),
        "socket_path",
    )?;

    match identity.kind {
        Kind::File => {
            let path = identity.path.as_deref().ok_or_else(|| {
                ValidationError::new(format!("{prefix}.path"), "required for file identity")
            })?;
            validate_clean_absolute_path(&format!("{prefix}.path"), path)?;
        }
        Kind::K8sTokenRequest => {
            let ns = identity.namespace.as_deref().ok_or_else(|| {
                ValidationError::new(
                    format!("{prefix}.namespace"),
                    "required for k8s_token_request identity",
                )
            })?;
            validate_safe_url_segment(&format!("{prefix}.namespace"), ns)?;
            let sa = identity.service_account.as_deref().ok_or_else(|| {
                ValidationError::new(
                    format!("{prefix}.service_account"),
                    "required for k8s_token_request identity",
                )
            })?;
            validate_safe_url_segment(&format!("{prefix}.service_account"), sa)?;
            if let Some(exp) = identity.expiration_seconds
                && exp < 600
            {
                return Err(ValidationError::new(
                    format!("{prefix}.expiration_seconds"),
                    "must be at least 600 seconds",
                ));
            }
        }
        Kind::GcpMetadata => {
            if let Some(sa) = identity.service_account.as_deref() {
                validate_safe_url_segment(&format!("{prefix}.service_account"), sa)?;
            }
        }
        Kind::AwsSts => {
            if let Some(region) = identity.region.as_deref()
                && (region.is_empty()
                    || !region
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
            {
                return Err(ValidationError::new(
                    format!("{prefix}.region"),
                    "must be a lowercase AWS region identifier (e.g. us-east-1)",
                ));
            }
        }
        Kind::AzureImds => {
            let selectors = [
                identity.client_id.is_some(),
                identity.object_id.is_some(),
                identity.msi_res_id.is_some(),
            ]
            .into_iter()
            .filter(|b| *b)
            .count();
            if selectors > 1 {
                return Err(ValidationError::new(
                    prefix,
                    "specify at most one of client_id, object_id, or msi_res_id",
                ));
            }
            if let Some(v) = identity.client_id.as_deref() {
                validate_non_empty_no_ws(&format!("{prefix}.client_id"), v)?;
            }
            if let Some(v) = identity.object_id.as_deref() {
                validate_non_empty_no_ws(&format!("{prefix}.object_id"), v)?;
            }
            if let Some(v) = identity.msi_res_id.as_deref()
                && (v.trim().is_empty() || v.bytes().any(|b| b == 0 || b.is_ascii_control()))
            {
                return Err(ValidationError::new(
                    format!("{prefix}.msi_res_id"),
                    "must not be empty or contain control characters",
                ));
            }
        }
        Kind::SpiffeSocket => {
            if let Some(spiffe_id) = identity.spiffe_id.as_deref() {
                validate_non_empty_no_ws(&format!("{prefix}.spiffe_id"), spiffe_id)?;
                if !spiffe_id.starts_with("spiffe://") {
                    return Err(ValidationError::new(
                        format!("{prefix}.spiffe_id"),
                        "must start with `spiffe://`",
                    ));
                }
            }
            if let Some(socket) = identity.socket_path.as_deref() {
                validate_clean_absolute_path(&format!("{prefix}.socket_path"), socket)?;
            }
        }
    }
    Ok(())
}

fn validate_wif_identity_id(field: &str, id: &str) -> Result<(), ValidationError> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
    {
        return Err(ValidationError::new(
            field,
            "identity id must be 1..=64 characters of `[a-zA-Z0-9._-]`",
        ));
    }
    Ok(())
}

fn validate_non_empty_no_ws(field: &str, value: &str) -> Result<(), ValidationError> {
    if value.trim().is_empty()
        || value
            .bytes()
            .any(|b| b == 0 || b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(ValidationError::new(
            field,
            "must be non-empty and must not contain whitespace or control characters",
        ));
    }
    Ok(())
}

fn validate_safe_url_segment(field: &str, value: &str) -> Result<(), ValidationError> {
    validate_non_empty_no_ws(field, value)?;
    if value == "."
        || value == ".."
        || value.contains('/')
        || value.contains('\\')
        || value.contains('?')
        || value.contains('#')
        || value.contains('%')
    {
        return Err(ValidationError::new(
            field,
            "must be a safe URL path segment without `/`, `\\`, `?`, `#`, `%`, `.`, or `..`",
        ));
    }
    Ok(())
}

fn validate_clean_absolute_path(field: &str, path: &Path) -> Result<(), ValidationError> {
    if !path.is_absolute() {
        return Err(ValidationError::new(field, "must be an absolute path"));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(ValidationError::new(
            field,
            "must not contain parent directory (`..`) segments",
        ));
    }
    Ok(())
}

fn ensure_existing_file(field: &str, path: &Path) -> Result<(), ValidationError> {
    let metadata = fs::metadata(path)
        .map_err(|_| ValidationError::new(field, format!("file not found: {}", path.display())))?;

    if metadata.is_file() {
        Ok(())
    } else {
        Err(ValidationError::new(
            field,
            format!("not a file: {}", path.display()),
        ))
    }
}
