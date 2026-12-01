use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom as _, SystemRandom};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};

use crate::config::{
    AssertionSource, OidcProfileConfig, ProfileConfig, open_no_follow, verify_owner_and_mode,
};
use crate::{AuthCliError, Result};

const MAX_CACHE_FILE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct CachedTokenRecord {
    pub access_token: SecretString,
    pub expires_at_unix_secs: u64,
    pub issued_at_unix_secs: u64,
    pub token_endpoint: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredCachePayload {
    access_token: String,
    expires_at_unix_secs: u64,
    issued_at_unix_secs: u64,
    token_endpoint: String,
}

pub fn resolve_cache_dir(override_dir: Option<&Path>) -> Result<PathBuf> {
    let dir = if let Some(explicit) = override_dir {
        explicit.to_path_buf()
    } else if let Ok(env_dir) = std::env::var("CC_LB_AUTH_CACHE_DIR")
        && !env_dir.is_empty()
    {
        PathBuf::from(env_dir)
    } else if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR")
        && !runtime_dir.is_empty()
    {
        PathBuf::from(runtime_dir).join("cc-lb-auth")
    } else if let Ok(cache_home) = std::env::var("XDG_CACHE_HOME")
        && !cache_home.is_empty()
    {
        PathBuf::from(cache_home).join("cc-lb-auth")
    } else if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        PathBuf::from(home).join(".cache").join("cc-lb-auth")
    } else {
        return Err(AuthCliError::Config(
            "could not resolve cache directory; pass --cache-dir or set CC_LB_AUTH_CACHE_DIR"
                .to_owned(),
        ));
    };

    ensure_secure_dir(&dir)?;
    Ok(dir)
}

pub fn ensure_secure_dir(dir: &Path) -> Result<()> {
    if !dir.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true).mode(0o700);
            builder.create(dir).map_err(|e| {
                AuthCliError::Io(format!("create cache dir {}: {e}", dir.display()))
            })?;
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir_all(dir).map_err(|e| {
                AuthCliError::Io(format!("create cache dir {}: {e}", dir.display()))
            })?;
        }
    }

    let meta = std::fs::symlink_metadata(dir)
        .map_err(|e| AuthCliError::Io(format!("stat cache dir {}: {e}", dir.display())))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(AuthCliError::Security(format!(
            "refusing non-directory or symlink at cache dir {}",
            dir.display()
        )));
    }
    verify_owner_and_mode(&meta, dir, 0o077)?;
    Ok(())
}

pub fn oidc_session_scope(
    config_path: &Path,
    profile_name: &str,
    oidc: &OidcProfileConfig,
) -> String {
    let material = format!(
        "oidc-v2\u{0}{}\u{0}{}\u{0}{}\u{0}{}",
        config_path.to_string_lossy(),
        profile_name,
        oidc.issuer_url,
        oidc.client_id,
    );
    sha256_hex_16(material.as_bytes())
}

pub fn profile_cache_key(
    config_path: &Path,
    profile_name: &str,
    profile: &ProfileConfig,
) -> String {
    let source_tag = match &profile.assertion_source {
        AssertionSource::Command(cmd) => format!("cmd:{}", cmd.join("\u{0}")),
        AssertionSource::File(p) => format!("file:{}", p.display()),
        AssertionSource::Oidc(o) => format!("oidc:{}:{}", o.issuer_url, o.client_id),
    };
    let material = format!(
        "{}\u{0}{}\u{0}{}\u{0}{}\u{0}{}",
        config_path.to_string_lossy(),
        profile_name,
        profile.token_endpoint,
        profile.federation_rule_id.as_deref().unwrap_or(""),
        source_tag
    );
    sha256_hex_16(material.as_bytes())
}

pub fn session_lock_key(config_path: &Path, profile_name: &str, profile: &ProfileConfig) -> String {
    match &profile.assertion_source {
        AssertionSource::Oidc(oidc) => oidc_session_scope(config_path, profile_name, oidc),
        AssertionSource::Command(_) | AssertionSource::File(_) => {
            profile_cache_key(config_path, profile_name, profile)
        }
    }
}

fn sha256_hex_16(bytes: &[u8]) -> String {
    let sum = digest(&SHA256, bytes);
    let mut hex = String::with_capacity(32);
    for byte in &sum.as_ref()[..16] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

pub fn with_profile_lock<T, F>(cache_dir: &Path, key: &str, f: F) -> Result<T>
where
    F: FnOnce() -> Result<T>,
{
    ensure_secure_dir(cache_dir)?;
    let lock_path = cache_dir.join(format!("{key}.lock"));
    let lock_file = open_lock_file(&lock_path)?;
    lock_file
        .lock()
        .map_err(|e| AuthCliError::Io(format!("lock {}: {e}", lock_path.display())))?;
    let res = f();
    let _ = lock_file.unlock();
    res
}

fn open_lock_file(path: &Path) -> Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts.open(path).map_err(|err| {
        #[cfg(unix)]
        if err.raw_os_error() == Some(libc::ELOOP) {
            return AuthCliError::Security(format!(
                "refusing symlink at lock file {}",
                path.display()
            ));
        }
        AuthCliError::Io(format!("open lock file {}: {err}", path.display()))
    })?;
    let meta = file
        .metadata()
        .map_err(|e| AuthCliError::Io(format!("stat lock file {}: {e}", path.display())))?;
    verify_owner_and_mode(&meta, path, 0o077)?;
    Ok(file)
}

pub fn cache_file_path(cache_dir: &Path, key: &str) -> PathBuf {
    cache_dir.join(format!("{key}.token.json"))
}

pub fn read_cached_token_unlocked(
    cache_dir: &Path,
    key: &str,
) -> Result<Option<CachedTokenRecord>> {
    let path = cache_file_path(cache_dir, key);
    let file = match open_no_follow(&path) {
        Ok(f) => f,
        Err(AuthCliError::Io(_)) if !path.exists() => return Ok(None),
        Err(err) => return Err(err),
    };
    let meta = file
        .metadata()
        .map_err(|e| AuthCliError::Io(format!("stat cache {}: {e}", path.display())))?;
    if !meta.is_file() {
        return Err(AuthCliError::Security(format!(
            "refusing non-regular cache file {}",
            path.display()
        )));
    }
    verify_owner_and_mode(&meta, &path, 0o077)?;

    let mut buf = Vec::new();
    file.take((MAX_CACHE_FILE_BYTES as u64).saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| AuthCliError::Io(format!("read cache {}: {e}", path.display())))?;
    if buf.len() > MAX_CACHE_FILE_BYTES {
        // Oversized cache file cannot come from normal operation; treat as corrupt & recover.
        return Ok(None);
    }
    let parsed: StoredCachePayload = match serde_json::from_slice(&buf) {
        Ok(p) => p,
        Err(_) => {
            // Corrupt cache JSON (verified regular 0600 file owned by current user):
            // ignore safely so the next exchange heals it.
            return Ok(None);
        }
    };
    if parsed.access_token.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(CachedTokenRecord {
        access_token: SecretString::from(parsed.access_token),
        expires_at_unix_secs: parsed.expires_at_unix_secs,
        issued_at_unix_secs: parsed.issued_at_unix_secs,
        token_endpoint: parsed.token_endpoint,
    }))
}

pub fn write_cached_token_unlocked(
    cache_dir: &Path,
    key: &str,
    record: &CachedTokenRecord,
) -> Result<()> {
    ensure_secure_dir(cache_dir)?;
    let target = cache_file_path(cache_dir, key);
    if let Ok(meta) = std::fs::symlink_metadata(&target)
        && meta.file_type().is_symlink()
    {
        return Err(AuthCliError::Security(format!(
            "refusing symlink at cache target {}",
            target.display()
        )));
    }

    let payload = StoredCachePayload {
        access_token: record.access_token.expose_secret().to_owned(),
        expires_at_unix_secs: record.expires_at_unix_secs,
        issued_at_unix_secs: record.issued_at_unix_secs,
        token_endpoint: record.token_endpoint.clone(),
    };
    let encoded = serde_json::to_vec(&payload)
        .map_err(|e| AuthCliError::Io(format!("serialize cache payload: {e}")))?;

    write_atomic_private_file(cache_dir, &target, &encoded)
}

pub fn write_atomic_private_file(dir: &Path, target: &Path, data: &[u8]) -> Result<()> {
    let mut nonce = [0u8; 8];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| AuthCliError::Io("CSPRNG failure creating cache temp file".to_owned()))?;
    let mut suffix = String::with_capacity(16);
    for b in nonce {
        use std::fmt::Write as _;
        let _ = write!(suffix, "{b:02x}");
    }
    let tmp_path = dir.join(format!(".tmp.{}.{}", std::process::id(), suffix));

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = opts
        .open(&tmp_path)
        .map_err(|e| AuthCliError::Io(format!("create temp {}: {e}", tmp_path.display())))?;
    let write_res = (|| -> std::io::Result<()> {
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(AuthCliError::Io(format!(
            "write temp {}: {err}",
            tmp_path.display()
        )));
    }
    drop(file);

    std::fs::rename(&tmp_path, target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        AuthCliError::Io(format!("rename cache file {}: {e}", target.display()))
    })?;
    Ok(())
}

pub fn clear_cached_token(cache_dir: &Path, key: &str) -> Result<bool> {
    let target = cache_file_path(cache_dir, key);
    match std::fs::symlink_metadata(&target) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(AuthCliError::Security(format!(
                    "refusing symlink at cache target {}",
                    target.display()
                )));
            }
            std::fs::remove_file(&target)
                .map_err(|e| AuthCliError::Io(format!("remove cache {}: {e}", target.display())))?;
            Ok(true)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(AuthCliError::Io(format!(
            "stat cache {}: {err}",
            target.display()
        ))),
    }
}

pub fn extract_jwt_exp_unix_secs(jwt: &str) -> Option<u64> {
    let mut parts = jwt.split('.');
    let _header = parts.next()?;
    let payload_b64 = parts.next()?;
    let _sig = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let payload_trimmed = payload_b64.trim_end_matches('=');
    let raw = URL_SAFE_NO_PAD.decode(payload_trimmed).ok()?;
    #[derive(Deserialize)]
    struct Claims {
        exp: Option<u64>,
    }
    let claims: Claims = serde_json::from_slice(&raw).ok()?;
    claims.exp
}
