pub mod cache;
pub mod cli;
pub mod config;
pub mod http;
pub mod keyring_store;
pub mod oidc;

use std::fmt;
use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use secrecy::ExposeSecret;

use crate::cli::{Command, OutputFormat};
use crate::config::{AssertionSource, LoadedConfig, ProfileConfig};
use crate::http::{build_agent, exchange_proxy_token};
use crate::keyring_store::OidcSecretStore;
use crate::oidc::{
    build_token_cache_record, generate_session_generation, login_device_code, login_pkce,
    refresh_oidc_assertion_with_loaded,
};

#[derive(Debug)]
pub enum AuthCliError {
    Usage(String),
    Config(String),
    Security(String),
    Http(String),
    Protocol(String),
    Keyring(String),
    Io(String),
}

impl fmt::Display for AuthCliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage(msg) => write!(f, "usage error: {msg}"),
            Self::Config(msg) => write!(f, "config error: {msg}"),
            Self::Security(msg) => write!(f, "security policy error: {msg}"),
            Self::Http(msg) => write!(f, "http error: {msg}"),
            Self::Protocol(msg) => write!(f, "protocol error: {msg}"),
            Self::Keyring(msg) => write!(f, "keyring error: {msg}"),
            Self::Io(msg) => write!(f, "io error: {msg}"),
        }
    }
}

impl std::error::Error for AuthCliError {}

pub type Result<T> = std::result::Result<T, AuthCliError>;

pub fn unix_now_secs() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| AuthCliError::Io("system clock is before UNIX epoch".to_owned()))
}

pub fn run_from_args<I, S>(args: I, stdout: &mut dyn Write, stderr: &mut dyn Write) -> Result<()>
where
    I: IntoIterator<Item = S>,
    S: Into<std::ffi::OsString>,
{
    let parsed = cli::parse_args(args)?;
    match parsed {
        Command::Help => {
            writeln!(stdout, "{}", cli::HELP_TEXT)
                .map_err(|e| AuthCliError::Io(format!("write help: {e}")))?;
            Ok(())
        }
        Command::Version => {
            writeln!(stdout, "cc-lb-auth {}", env!("CARGO_PKG_VERSION"))
                .map_err(|e| AuthCliError::Io(format!("write version: {e}")))?;
            Ok(())
        }
        Command::Token(opts) => {
            let loaded = LoadedConfig::load(opts.config.as_deref(), opts.profile.as_deref())?;
            let cache_dir = cache::resolve_cache_dir(opts.cache_dir.as_deref())?;
            let token_record = acquire_proxy_token(
                &loaded.config_path,
                &loaded.profile_name,
                &loaded.profile,
                &cache_dir,
                opts.force_refresh,
            )?;
            match opts.format {
                OutputFormat::Raw => {
                    write!(stdout, "{}", token_record.access_token.expose_secret())
                        .map_err(|e| AuthCliError::Io(format!("write token: {e}")))?;
                }
                OutputFormat::Json => {
                    let payload = serde_json::json!({
                        "access_token": token_record.access_token.expose_secret(),
                        "token_type": "Bearer",
                        "expires_at_unix_secs": token_record.expires_at_unix_secs,
                        "profile": loaded.profile_name,
                    });
                    writeln!(stdout, "{payload}")
                        .map_err(|e| AuthCliError::Io(format!("write token json: {e}")))?;
                }
            }
            stdout
                .flush()
                .map_err(|e| AuthCliError::Io(format!("flush stdout: {e}")))?;
            Ok(())
        }
        Command::Login(opts) => {
            let loaded = LoadedConfig::load(opts.config.as_deref(), opts.profile.as_deref())?;
            let cache_dir = cache::resolve_cache_dir(opts.cache_dir.as_deref())?;
            let oidc = match &loaded.profile.assertion_source {
                AssertionSource::Oidc(oidc) => oidc,
                AssertionSource::Command(_) | AssertionSource::File(_) => {
                    return Err(AuthCliError::Usage(
                        "login is only needed for oidc profiles; command/file profiles acquire assertions directly"
                            .to_owned(),
                    ));
                }
            };
            let agent = build_agent();
            let oidc_scope =
                cache::oidc_session_scope(&loaded.config_path, &loaded.profile_name, oidc);
            let lock_key =
                cache::session_lock_key(&loaded.config_path, &loaded.profile_name, &loaded.profile);
            let cache_key = cache::profile_cache_key(
                &loaded.config_path,
                &loaded.profile_name,
                &loaded.profile,
            );
            let mut secrets = if opts.device_code {
                login_device_code(&agent, oidc, loaded.profile.allow_insecure_http, stderr)?
            } else {
                login_pkce(
                    &agent,
                    oidc,
                    loaded.profile.allow_insecure_http,
                    opts.no_browser,
                    stderr,
                )?
            };
            secrets.session_generation = Some(generate_session_generation()?);
            cache::with_session_lock(&cache_dir, &loaded.profile, &lock_key, || {
                let store =
                    OidcSecretStore::new(&oidc_scope, loaded.profile.keyring_backend, &cache_dir);
                store.save_oidc_secrets(&secrets)?;
                let _ = cache::clear_cached_token(&cache_dir, &cache_key)?;
                Ok(())
            })?;
            writeln!(
                stderr,
                "Authenticated profile '{}' against {}",
                loaded.profile_name, oidc.issuer_url
            )
            .map_err(|e| AuthCliError::Io(format!("write login status: {e}")))?;
            Ok(())
        }
        Command::Status(opts) => {
            let loaded = LoadedConfig::load(opts.config.as_deref(), opts.profile.as_deref())?;
            let cache_dir = cache::resolve_cache_dir(opts.cache_dir.as_deref())?;
            let key = cache::profile_cache_key(
                &loaded.config_path,
                &loaded.profile_name,
                &loaded.profile,
            );
            let cached = cache::read_cached_token_unlocked(&cache_dir, &key)?;
            let now = unix_now_secs()?;

            let (has_refresh_token, current_session_gen, is_oidc) = match &loaded
                .profile
                .assertion_source
            {
                AssertionSource::Oidc(oidc) => {
                    let scope =
                        cache::oidc_session_scope(&loaded.config_path, &loaded.profile_name, oidc);
                    let store =
                        OidcSecretStore::new(&scope, loaded.profile.keyring_backend, &cache_dir);
                    let secrets = store.load_oidc_secrets()?;
                    let present = secrets.is_some();
                    let session_gen = secrets.and_then(|s| s.session_generation);
                    (present, session_gen, true)
                }
                AssertionSource::Command(_) | AssertionSource::File(_) => (false, None, false),
            };

            let valid_remaining_secs = cached
                .as_ref()
                .map(|c| c.expires_at_unix_secs.saturating_sub(now))
                .unwrap_or(0);
            let is_cached_valid = cached.as_ref().is_some_and(|c| {
                let session_matches = !is_oidc
                    || (current_session_gen.is_some()
                        && c.oidc_session_generation == current_session_gen);
                session_matches
                    && now.saturating_add(loaded.profile.refresh_leeway_secs)
                        < c.expires_at_unix_secs
            });

            if opts.json {
                let status = serde_json::json!({
                    "profile": loaded.profile_name,
                    "proxy_url": loaded.profile.proxy_url,
                    "source": loaded.profile.assertion_source.kind_name(),
                    "cached_token_present": cached.is_some(),
                    "cached_token_valid": is_cached_valid,
                    "expires_at_unix_secs": cached.as_ref().map(|c| c.expires_at_unix_secs),
                    "remaining_secs": valid_remaining_secs,
                    "oidc_session_present": has_refresh_token,
                });
                writeln!(stdout, "{status}")
                    .map_err(|e| AuthCliError::Io(format!("write status json: {e}")))?;
            } else {
                writeln!(stdout, "Profile: {}", loaded.profile_name)
                    .map_err(|e| AuthCliError::Io(format!("write status: {e}")))?;
                writeln!(stdout, "Proxy: {}", loaded.profile.proxy_url)
                    .map_err(|e| AuthCliError::Io(format!("write status: {e}")))?;
                writeln!(
                    stdout,
                    "Source: {}",
                    loaded.profile.assertion_source.kind_name()
                )
                .map_err(|e| AuthCliError::Io(format!("write status: {e}")))?;
                writeln!(
                    stdout,
                    "Cached token: {}",
                    if is_cached_valid {
                        format!("valid ({valid_remaining_secs}s remaining)")
                    } else if cached.is_some() {
                        "expired / invalidated".to_owned()
                    } else {
                        "none".to_owned()
                    }
                )
                .map_err(|e| AuthCliError::Io(format!("write status: {e}")))?;
                if matches!(loaded.profile.assertion_source, AssertionSource::Oidc(_)) {
                    writeln!(
                        stdout,
                        "OIDC keyring session: {}",
                        if has_refresh_token {
                            "present"
                        } else {
                            "not logged in"
                        }
                    )
                    .map_err(|e| AuthCliError::Io(format!("write status: {e}")))?;
                }
            }
            Ok(())
        }
        Command::Logout(opts) => {
            let loaded = LoadedConfig::load(opts.config.as_deref(), opts.profile.as_deref())?;
            let cache_dir = cache::resolve_cache_dir(opts.cache_dir.as_deref())?;
            let key = cache::profile_cache_key(
                &loaded.config_path,
                &loaded.profile_name,
                &loaded.profile,
            );
            let lock_key =
                cache::session_lock_key(&loaded.config_path, &loaded.profile_name, &loaded.profile);
            let removed_cache =
                cache::with_session_lock(&cache_dir, &loaded.profile, &lock_key, || {
                    let removed = cache::clear_cached_token(&cache_dir, &key)?;
                    if let AssertionSource::Oidc(oidc) = &loaded.profile.assertion_source {
                        let scope = cache::oidc_session_scope(
                            &loaded.config_path,
                            &loaded.profile_name,
                            oidc,
                        );
                        let store = OidcSecretStore::new(
                            &scope,
                            loaded.profile.keyring_backend,
                            &cache_dir,
                        );
                        store.clear_oidc_secrets()?;
                    }
                    Ok(removed)
                })?;
            writeln!(
                stderr,
                "Logged out profile '{}' (cache cleared: {removed_cache})",
                loaded.profile_name
            )
            .map_err(|e| AuthCliError::Io(format!("write logout: {e}")))?;
            Ok(())
        }
    }
}

pub fn acquire_proxy_token(
    config_path: &std::path::Path,
    profile_name: &str,
    profile: &ProfileConfig,
    cache_dir: &std::path::Path,
    force_refresh: bool,
) -> Result<cache::CachedTokenRecord> {
    let key = cache::profile_cache_key(config_path, profile_name, profile);
    let lock_key = cache::session_lock_key(config_path, profile_name, profile);
    cache::with_session_lock(cache_dir, profile, &lock_key, || {
        let now = unix_now_secs()?;
        let cached_opt = if force_refresh {
            None
        } else {
            cache::read_cached_token_unlocked(cache_dir, &key)?
        };

        let agent = build_agent();
        let (assertion, oidc_session_generation) = match &profile.assertion_source {
            AssertionSource::Command(argv) => {
                if let Some(cached) = cached_opt
                    && now.saturating_add(profile.refresh_leeway_secs) < cached.expires_at_unix_secs
                {
                    return Ok(cached);
                }
                // Deliberately never touch keyring for external assertion commands.
                (config::run_assertion_command(argv)?, None)
            }
            AssertionSource::File(path) => {
                if let Some(cached) = cached_opt
                    && now.saturating_add(profile.refresh_leeway_secs) < cached.expires_at_unix_secs
                {
                    return Ok(cached);
                }
                // Deliberately never touch keyring for assertion files.
                (config::read_assertion_file(path)?, None)
            }
            AssertionSource::Oidc(oidc) => {
                let scope = cache::oidc_session_scope(config_path, profile_name, oidc);
                let store = OidcSecretStore::new(&scope, profile.keyring_backend, cache_dir);
                let secrets = store.load_oidc_secrets()?;
                let current_gen = secrets.as_ref().and_then(|s| s.session_generation.clone());
                if let Some(cached) = cached_opt {
                    if current_gen.is_some()
                        && cached.oidc_session_generation == current_gen
                        && now.saturating_add(profile.refresh_leeway_secs)
                            < cached.expires_at_unix_secs
                    {
                        return Ok(cached);
                    }
                    let _ = cache::clear_cached_token(cache_dir, &key);
                }
                refresh_oidc_assertion_with_loaded(
                    &agent,
                    oidc,
                    profile.allow_insecure_http,
                    profile.refresh_leeway_secs,
                    &store,
                    secrets,
                )?
            }
        };

        let exchange = exchange_proxy_token(&agent, &assertion, profile)?;
        let fresh =
            build_token_cache_record(exchange, unix_now_secs()?, profile, oidc_session_generation);
        cache::write_cached_token_unlocked(cache_dir, &key, &fresh)?;
        Ok(fresh)
    })
}
