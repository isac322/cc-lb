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
use crate::keyring_store::KeyringBackend;
use crate::{AuthCliError, Result};

const MAX_CACHE_FILE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct CachedTokenRecord {
    pub access_token: SecretString,
    pub expires_at_unix_secs: u64,
    pub issued_at_unix_secs: u64,
    pub token_endpoint: String,
    pub oidc_session_generation: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredCachePayload {
    access_token: String,
    expires_at_unix_secs: u64,
    issued_at_unix_secs: u64,
    token_endpoint: String,
    #[serde(default)]
    oidc_session_generation: Option<String>,
}

pub fn resolve_default_cache_dir() -> Result<PathBuf> {
    if let Ok(env_dir) = std::env::var("CC_LB_AUTH_CACHE_DIR")
        && !env_dir.is_empty()
    {
        return Ok(PathBuf::from(env_dir));
    }
    if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR")
        && !runtime_dir.is_empty()
    {
        return Ok(PathBuf::from(runtime_dir).join("cc-lb-auth"));
    }
    if let Ok(cache_home) = std::env::var("XDG_CACHE_HOME")
        && !cache_home.is_empty()
    {
        return Ok(PathBuf::from(cache_home).join("cc-lb-auth"));
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        return Ok(PathBuf::from(home).join(".cache").join("cc-lb-auth"));
    }
    Err(AuthCliError::Config(
        "could not resolve cache directory; pass --cache-dir or set CC_LB_AUTH_CACHE_DIR"
            .to_owned(),
    ))
}

pub fn resolve_cache_dir(override_dir: Option<&Path>) -> Result<PathBuf> {
    let dir = match override_dir {
        Some(explicit) => explicit.to_path_buf(),
        None => resolve_default_cache_dir()?,
    };

    ensure_secure_dir(&dir)?;
    Ok(dir)
}

pub fn resolve_native_session_lock_dir() -> Result<PathBuf> {
    #[cfg(unix)]
    {
        if let Ok(home) = std::env::var("HOME")
            && !home.is_empty()
        {
            return Ok(PathBuf::from(home).join(".cache").join("cc-lb-auth-locks"));
        }
        if let Ok(cache_home) = std::env::var("XDG_CACHE_HOME")
            && !cache_home.is_empty()
        {
            return Ok(PathBuf::from(cache_home).join("cc-lb-auth-locks"));
        }
        if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR")
            && !runtime_dir.is_empty()
        {
            return Ok(PathBuf::from(runtime_dir).join("cc-lb-auth-locks"));
        }
    }
    #[cfg(not(unix))]
    {
        if let Ok(local_app) = std::env::var("LOCALAPPDATA")
            && !local_app.is_empty()
        {
            return Ok(PathBuf::from(local_app).join("cc-lb-auth").join("locks"));
        }
        if let Ok(profile_dir) = std::env::var("USERPROFILE")
            && !profile_dir.is_empty()
        {
            return Ok(PathBuf::from(profile_dir)
                .join(".cache")
                .join("cc-lb-auth-locks"));
        }
    }
    Err(AuthCliError::Config(
        "could not resolve invariant user lock directory for native keyring session".to_owned(),
    ))
}

pub fn session_lock_dir(cache_dir: &Path, profile: &ProfileConfig) -> Result<PathBuf> {
    let dir = match (&profile.assertion_source, profile.keyring_backend) {
        (
            AssertionSource::Oidc(_),
            KeyringBackend::Auto | KeyringBackend::Native | KeyringBackend::SecurityCli,
        ) => resolve_native_session_lock_dir()?,
        _ => cache_dir.to_path_buf(),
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

fn append_len_prefixed(buf: &mut Vec<u8>, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(bytes);
}

pub fn oidc_session_scope(
    config_path: &Path,
    profile_name: &str,
    oidc: &OidcProfileConfig,
) -> String {
    let mut material = Vec::with_capacity(128);
    material.extend_from_slice(b"oidc-v2");
    append_len_prefixed(&mut material, config_path.as_os_str().as_encoded_bytes());
    append_len_prefixed(&mut material, profile_name.as_bytes());
    append_len_prefixed(&mut material, oidc.issuer_url.as_bytes());
    append_len_prefixed(&mut material, oidc.client_id.as_bytes());
    append_len_prefixed(
        &mut material,
        if oidc.use_access_token_assertion {
            b"1"
        } else {
            b"0"
        },
    );
    sha256_hex_16(&material)
}

pub fn profile_cache_key(
    config_path: &Path,
    profile_name: &str,
    profile: &ProfileConfig,
) -> String {
    let mut material = Vec::with_capacity(192);
    material.extend_from_slice(b"cache-v2");
    append_len_prefixed(&mut material, config_path.as_os_str().as_encoded_bytes());
    append_len_prefixed(&mut material, profile_name.as_bytes());
    append_len_prefixed(&mut material, profile.token_endpoint.as_bytes());
    append_len_prefixed(
        &mut material,
        profile
            .federation_rule_id
            .as_deref()
            .unwrap_or("")
            .as_bytes(),
    );
    match &profile.assertion_source {
        AssertionSource::Command(cmd) => {
            material.extend_from_slice(b"cmd");
            let count = u64::try_from(cmd.len()).unwrap_or(u64::MAX);
            material.extend_from_slice(&count.to_le_bytes());
            for arg in cmd {
                append_len_prefixed(&mut material, arg.as_bytes());
            }
        }
        AssertionSource::File(p) => {
            material.extend_from_slice(b"file");
            append_len_prefixed(&mut material, p.as_os_str().as_encoded_bytes());
        }
        AssertionSource::Oidc(o) => {
            material.extend_from_slice(b"oidc");
            append_len_prefixed(&mut material, o.issuer_url.as_bytes());
            append_len_prefixed(&mut material, o.client_id.as_bytes());
            append_len_prefixed(
                &mut material,
                if o.use_access_token_assertion {
                    b"1"
                } else {
                    b"0"
                },
            );
        }
    }
    sha256_hex_16(&material)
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
        oidc_session_generation: parsed.oidc_session_generation,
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
        oidc_session_generation: record.oidc_session_generation.clone(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn oidc_session_scope_hashes_non_utf8_paths_losslessly() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let oidc = OidcProfileConfig {
            issuer_url: "https://issuer.example.com".to_owned(),
            client_id: "cid".to_owned(),
            scopes: vec!["openid".to_owned()],
            audience: None,
            authorization_endpoint: None,
            token_endpoint: None,
            device_authorization_endpoint: None,
            redirect_port: 0,
            use_access_token_assertion: false,
        };
        let path_a = PathBuf::from(OsString::from_vec(b"/tmp/\x80/config.toml".to_vec()));
        let path_b = PathBuf::from(OsString::from_vec(b"/tmp/\x81/config.toml".to_vec()));
        assert_ne!(
            oidc_session_scope(&path_a, "dev", &oidc),
            oidc_session_scope(&path_b, "dev", &oidc),
            "distinct non-UTF-8 paths must produce distinct session scopes"
        );
    }

    #[test]
    fn oidc_session_scope_and_cache_key_separate_access_token_assertion_mode() {
        let oidc_id_only = OidcProfileConfig {
            issuer_url: "https://issuer.example.com".to_owned(),
            client_id: "cid".to_owned(),
            scopes: vec!["openid".to_owned()],
            audience: None,
            authorization_endpoint: None,
            token_endpoint: None,
            device_authorization_endpoint: None,
            redirect_port: 0,
            use_access_token_assertion: false,
        };
        let mut oidc_access = oidc_id_only.clone();
        oidc_access.use_access_token_assertion = true;
        let cfg = PathBuf::from("/tmp/config.toml");

        assert_ne!(
            oidc_session_scope(&cfg, "dev", &oidc_id_only),
            oidc_session_scope(&cfg, "dev", &oidc_access),
        );

        let prof_id = ProfileConfig {
            proxy_url: "https://proxy.example.com".to_owned(),
            token_endpoint: "https://proxy.example.com/v1/oauth/token".to_owned(),
            federation_rule_id: None,
            organization_id: None,
            service_account_id: None,
            workspace_id: None,
            refresh_leeway_secs: 30,
            allow_insecure_http: false,
            keyring_backend: KeyringBackend::Auto,
            assertion_source: AssertionSource::Oidc(oidc_id_only),
        };
        let mut prof_access = prof_id.clone();
        prof_access.assertion_source = AssertionSource::Oidc(oidc_access);
        assert_ne!(
            profile_cache_key(&cfg, "dev", &prof_id),
            profile_cache_key(&cfg, "dev", &prof_access),
        );
    }

    #[test]
    fn session_lock_dir_ignores_cache_dir_override_for_native_oidc() {
        let custom_dir_a = tempfile::tempdir().unwrap();
        let custom_dir_b = tempfile::tempdir().unwrap();
        let oidc = OidcProfileConfig {
            issuer_url: "https://issuer.example.com".to_owned(),
            client_id: "cid".to_owned(),
            scopes: vec!["openid".to_owned()],
            audience: None,
            authorization_endpoint: None,
            token_endpoint: None,
            device_authorization_endpoint: None,
            redirect_port: 0,
            use_access_token_assertion: false,
        };
        let native_prof = ProfileConfig {
            proxy_url: "https://proxy.example.com".to_owned(),
            token_endpoint: "https://proxy.example.com/v1/oauth/token".to_owned(),
            federation_rule_id: None,
            organization_id: None,
            service_account_id: None,
            workspace_id: None,
            refresh_leeway_secs: 30,
            allow_insecure_http: false,
            keyring_backend: KeyringBackend::Auto,
            assertion_source: AssertionSource::Oidc(oidc.clone()),
        };
        let lock_a = session_lock_dir(custom_dir_a.path(), &native_prof).unwrap();
        let lock_b = session_lock_dir(custom_dir_b.path(), &native_prof).unwrap();
        assert_eq!(lock_a, lock_b);
        assert_ne!(lock_a, custom_dir_a.path());
        assert_ne!(lock_b, custom_dir_b.path());

        let mut file_prof = native_prof;
        file_prof.keyring_backend = KeyringBackend::File0600;
        let file_cache_dir = custom_dir_a.path().join("file_cache");
        assert_eq!(
            session_lock_dir(&file_cache_dir, &file_prof).unwrap(),
            file_cache_dir
        );
    }
}
