use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};

use crate::cache::{ensure_secure_dir, write_atomic_private_file};
use crate::config::{open_no_follow, verify_owner_and_mode};
use crate::{AuthCliError, Result};

const SERVICE_NAME: &str = "cc-lb-auth";
const MAX_SECRET_FILE_BYTES: usize = 32 * 1024;

static KEYRING_INIT_COUNT: AtomicUsize = AtomicUsize::new(0);

pub fn keyring_init_count() -> usize {
    KEYRING_INIT_COUNT.load(Ordering::Acquire)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyringBackend {
    #[default]
    Auto,
    Native,
    SecurityCli,
    File0600,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredOidcSecrets {
    pub refresh_token: Option<String>,
    pub id_token: Option<String>,
    #[serde(default)]
    pub session_generation: Option<String>,
}

pub struct OidcSecretStore {
    scope: String,
    backend: KeyringBackend,
    cache_dir: PathBuf,
}

impl OidcSecretStore {
    pub fn new(scope: &str, backend: KeyringBackend, cache_dir: &Path) -> Self {
        Self {
            scope: scope.to_owned(),
            backend,
            cache_dir: cache_dir.to_path_buf(),
        }
    }

    fn account_name(&self) -> String {
        format!("oidc:{}", self.scope)
    }

    fn file_backup_path(&self) -> PathBuf {
        self.cache_dir
            .join(format!("oidc-{}.secret.json", self.scope))
    }

    pub fn save_oidc_secrets(&self, secrets: &StoredOidcSecrets) -> Result<()> {
        let json = serde_json::to_string(secrets)
            .map_err(|e| AuthCliError::Keyring(format!("serialize oidc secrets: {e}")))?;
        let wrapped = SecretString::from(json);
        match self.backend {
            KeyringBackend::File0600 => self.write_file_secret(wrapped.expose_secret()),
            KeyringBackend::SecurityCli => self.security_cli_set(wrapped.expose_secret()),
            KeyringBackend::Native | KeyringBackend::Auto => {
                KEYRING_INIT_COUNT.fetch_add(1, Ordering::AcqRel);
                self.native_set(wrapped.expose_secret())
            }
        }
    }

    pub fn load_oidc_secrets(&self) -> Result<Option<StoredOidcSecrets>> {
        let raw_opt = match self.backend {
            KeyringBackend::File0600 => self.read_file_secret()?,
            KeyringBackend::SecurityCli => self.security_cli_get()?,
            KeyringBackend::Native | KeyringBackend::Auto => {
                KEYRING_INIT_COUNT.fetch_add(1, Ordering::AcqRel);
                self.native_get()?
            }
        };

        let Some(raw) = raw_opt else {
            return Ok(None);
        };
        let parsed: StoredOidcSecrets = serde_json::from_str(raw.expose_secret())
            .map_err(|e| AuthCliError::Keyring(format!("corrupt stored OIDC secret JSON: {e}")))?;
        Ok(Some(parsed))
    }

    pub fn has_stored_secrets(&self) -> Result<bool> {
        Ok(self.load_oidc_secrets()?.is_some())
    }

    pub fn clear_oidc_secrets(&self) -> Result<()> {
        match self.backend {
            KeyringBackend::File0600 => self.delete_file_secret(),
            KeyringBackend::SecurityCli => self.security_cli_delete(),
            KeyringBackend::Native | KeyringBackend::Auto => {
                KEYRING_INIT_COUNT.fetch_add(1, Ordering::AcqRel);
                self.native_delete()
            }
        }
    }

    fn write_file_secret(&self, secret_json: &str) -> Result<()> {
        ensure_secure_dir(&self.cache_dir)?;
        let path = self.file_backup_path();
        write_atomic_private_file(&self.cache_dir, &path, secret_json.as_bytes())
    }

    fn read_file_secret(&self) -> Result<Option<SecretString>> {
        let path = self.file_backup_path();
        let file = match open_no_follow(&path) {
            Ok(f) => f,
            Err(AuthCliError::Io(_)) if !path.exists() => return Ok(None),
            Err(err) => return Err(err),
        };
        let meta = file
            .metadata()
            .map_err(|e| AuthCliError::Io(format!("stat secret file {}: {e}", path.display())))?;
        if !meta.is_file() {
            return Err(AuthCliError::Security(format!(
                "refusing non-regular secret file {}",
                path.display()
            )));
        }
        verify_owner_and_mode(&meta, &path, 0o077)?;
        let mut buf = Vec::new();
        file.take((MAX_SECRET_FILE_BYTES as u64).saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|e| AuthCliError::Io(format!("read secret file {}: {e}", path.display())))?;
        if buf.len() > MAX_SECRET_FILE_BYTES {
            return Err(AuthCliError::Security(
                "stored OIDC secret file exceeds size limit".to_owned(),
            ));
        }
        let s = String::from_utf8(buf)
            .map_err(|_| AuthCliError::Keyring("secret file is not UTF-8".to_owned()))?;
        Ok(Some(SecretString::from(s)))
    }

    fn delete_file_secret(&self) -> Result<()> {
        let path = self.file_backup_path();
        match std::fs::symlink_metadata(&path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(AuthCliError::Security(format!(
                        "refusing symlink at secret file {}",
                        path.display()
                    )));
                }
                std::fs::remove_file(&path)
                    .map_err(|e| AuthCliError::Io(format!("delete secret file: {e}")))?;
                Ok(())
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(AuthCliError::Io(format!("stat secret file: {err}"))),
        }
    }

    #[cfg(target_os = "macos")]
    fn security_cli_set(&self, secret: &str) -> Result<()> {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let account = self.account_name();
        if secret.contains('\n')
            || secret.contains('\r')
            || secret.contains('\0')
            || account.contains('\n')
            || account.contains('\r')
            || account.contains('\0')
        {
            return Err(AuthCliError::Keyring(
                "secret or profile name contains invalid control characters for security CLI"
                    .to_owned(),
            ));
        }
        let escaped_account = account.replace('\\', "\\\\").replace('"', "\\\"");
        let escaped_secret = secret.replace('\\', "\\\\").replace('"', "\\\"");
        let cmd_line = format!(
            "add-generic-password -U -s \"{SERVICE_NAME}\" -a \"{escaped_account}\" -w \"{escaped_secret}\"\n"
        );
        let mut child = Command::new("/usr/bin/security")
            .arg("-i")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| AuthCliError::Keyring(format!("spawn /usr/bin/security: {e}")))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(cmd_line.as_bytes()).map_err(|e| {
                AuthCliError::Keyring(format!("write /usr/bin/security stdin: {e}"))
            })?;
        }
        let output = child
            .wait_with_output()
            .map_err(|e| AuthCliError::Keyring(format!("wait /usr/bin/security: {e}")))?;
        if !output.status.success() {
            return Err(AuthCliError::Keyring(
                "/usr/bin/security add-generic-password failed".to_owned(),
            ));
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn security_cli_get(&self) -> Result<Option<SecretString>> {
        use std::process::Command;
        let output = Command::new("/usr/bin/security")
            .args([
                "find-generic-password",
                "-s",
                SERVICE_NAME,
                "-a",
                &self.account_name(),
                "-w",
            ])
            .output()
            .map_err(|e| AuthCliError::Keyring(format!("exec /usr/bin/security: {e}")))?;
        if !output.status.success() {
            // Exit status 44 = errSecItemNotFound in macOS Security CLI.
            if output.status.code() == Some(44) {
                return Ok(None);
            }
            return Err(AuthCliError::Keyring(
                "/usr/bin/security find-generic-password failed".to_owned(),
            ));
        }
        let raw = String::from_utf8(output.stdout)
            .map_err(|_| AuthCliError::Keyring("keychain item is not UTF-8".to_owned()))?;
        let trimmed = raw.trim_end_matches(&['\r', '\n'][..]).to_owned();
        if trimmed.is_empty() {
            return Ok(None);
        }
        Ok(Some(SecretString::from(trimmed)))
    }

    #[cfg(target_os = "macos")]
    fn security_cli_delete(&self) -> Result<()> {
        use std::process::Command;
        let output = Command::new("/usr/bin/security")
            .args([
                "delete-generic-password",
                "-s",
                SERVICE_NAME,
                "-a",
                &self.account_name(),
            ])
            .output()
            .map_err(|e| AuthCliError::Keyring(format!("exec /usr/bin/security: {e}")))?;
        if !output.status.success() && output.status.code() != Some(44) {
            return Err(AuthCliError::Keyring(
                "/usr/bin/security delete-generic-password failed".to_owned(),
            ));
        }
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    fn security_cli_set(&self, _secret: &str) -> Result<()> {
        Err(AuthCliError::Config(
            "keyring_backend = \"security-cli\" is only supported on macOS".to_owned(),
        ))
    }

    #[cfg(not(target_os = "macos"))]
    fn security_cli_get(&self) -> Result<Option<SecretString>> {
        Err(AuthCliError::Config(
            "keyring_backend = \"security-cli\" is only supported on macOS".to_owned(),
        ))
    }

    #[cfg(not(target_os = "macos"))]
    fn security_cli_delete(&self) -> Result<()> {
        Err(AuthCliError::Config(
            "keyring_backend = \"security-cli\" is only supported on macOS".to_owned(),
        ))
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn native_set(&self, secret: &str) -> Result<()> {
        let store = build_native_store()?;
        let entry = keyring_core::Entry::new_in_store(&store, SERVICE_NAME, &self.account_name())
            .map_err(|e| AuthCliError::Keyring(format!("open keyring entry: {e}")))?;
        entry
            .set_password(secret)
            .map_err(|e| AuthCliError::Keyring(format!("store keyring secret: {e}")))
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn native_get(&self) -> Result<Option<SecretString>> {
        let store = build_native_store()?;
        let entry = keyring_core::Entry::new_in_store(&store, SERVICE_NAME, &self.account_name())
            .map_err(|e| AuthCliError::Keyring(format!("open keyring entry: {e}")))?;
        match entry.get_password() {
            Ok(pw) => Ok(Some(SecretString::from(pw))),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(err) => Err(AuthCliError::Keyring(format!("read keyring secret: {err}"))),
        }
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn native_delete(&self) -> Result<()> {
        let store = build_native_store()?;
        let entry = keyring_core::Entry::new_in_store(&store, SERVICE_NAME, &self.account_name())
            .map_err(|e| AuthCliError::Keyring(format!("open keyring entry: {e}")))?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(err) => Err(AuthCliError::Keyring(format!(
                "delete keyring secret: {err}"
            ))),
        }
    }

    #[cfg(target_os = "linux")]
    fn linux_key_description(&self) -> String {
        format!("{SERVICE_NAME}:{}", self.account_name())
    }

    #[cfg(target_os = "linux")]
    fn native_set(&self, secret: &str) -> Result<()> {
        let ring = canonical_linux_keyring()?;
        ring.add_key(&self.linux_key_description(), secret.as_bytes())
            .map(|_| ())
            .map_err(|e| AuthCliError::Keyring(format!("store Linux keyring secret: {e}")))
    }

    #[cfg(target_os = "linux")]
    fn native_get(&self) -> Result<Option<SecretString>> {
        use linux_keyutils::KeyError;
        use zeroize::Zeroize;

        let ring = canonical_linux_keyring()?;
        let key = match ring.search(&self.linux_key_description()) {
            Ok(key) => key,
            Err(KeyError::KeyDoesNotExist | KeyError::KeyExpired | KeyError::KeyRevoked) => {
                return Ok(None);
            }
            Err(err) => {
                return Err(AuthCliError::Keyring(format!(
                    "search Linux keyring secret: {err}"
                )));
            }
        };
        let raw = key
            .read_to_vec()
            .map_err(|e| AuthCliError::Keyring(format!("read Linux keyring secret: {e}")))?;
        match String::from_utf8(raw) {
            Ok(s) => Ok(Some(SecretString::from(s))),
            Err(err) => {
                let mut bytes = err.into_bytes();
                bytes.zeroize();
                Err(AuthCliError::Keyring(
                    "Linux keyring item is not UTF-8".to_owned(),
                ))
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn native_delete(&self) -> Result<()> {
        use linux_keyutils::KeyError;

        let ring = canonical_linux_keyring()?;
        match ring.search(&self.linux_key_description()) {
            Ok(key) => {
                let inv = key.invalidate();
                let unlink = ring.unlink_key(key);
                match (inv, unlink) {
                    (Ok(()), _) | (_, Ok(())) => Ok(()),
                    (
                        Err(
                            KeyError::KeyDoesNotExist | KeyError::KeyRevoked | KeyError::KeyExpired,
                        ),
                        _,
                    ) => Ok(()),
                    (Err(err), _) => Err(AuthCliError::Keyring(format!(
                        "delete Linux keyring secret: {err}"
                    ))),
                }
            }
            Err(KeyError::KeyDoesNotExist | KeyError::KeyExpired | KeyError::KeyRevoked) => Ok(()),
            Err(err) => Err(AuthCliError::Keyring(format!(
                "search Linux keyring secret: {err}"
            ))),
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    fn native_set(&self, _secret: &str) -> Result<()> {
        Err(AuthCliError::Keyring(
            "no native OS keyring backend on this platform; set keyring_backend = \"file-0600\""
                .to_owned(),
        ))
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    fn native_get(&self) -> Result<Option<SecretString>> {
        Err(AuthCliError::Keyring(
            "no native OS keyring backend on this platform; set keyring_backend = \"file-0600\""
                .to_owned(),
        ))
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    fn native_delete(&self) -> Result<()> {
        Err(AuthCliError::Keyring(
            "no native OS keyring backend on this platform; set keyring_backend = \"file-0600\""
                .to_owned(),
        ))
    }
}

#[cfg(target_os = "linux")]
fn canonical_linux_keyring() -> Result<linux_keyutils::KeyRing> {
    use linux_keyutils::{KeyRing, KeyRingIdentifier};

    // Always resolve the UID's shared persistent keyring linked into the active session so
    // logins and logouts across terminal sessions share one canonical credential with read possession.
    KeyRing::get_persistent(KeyRingIdentifier::Session).map_err(|e| {
        AuthCliError::Keyring(format!(
            "Linux persistent kernel keyring unavailable ({e}); set keyring_backend = \"file-0600\" to store OIDC secrets in a 0600 file"
        ))
    })
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn build_native_store() -> Result<std::sync::Arc<keyring_core::CredentialStore>> {
    #[cfg(target_os = "macos")]
    {
        apple_native_keyring_store::keychain::Store::new()
            .map(|s| s as std::sync::Arc<keyring_core::CredentialStore>)
            .map_err(|e| AuthCliError::Keyring(format!("init macOS Keychain store: {e}")))
    }
    #[cfg(target_os = "windows")]
    {
        windows_native_keyring_store::Store::new()
            .map(|s| s as std::sync::Arc<keyring_core::CredentialStore>)
            .map_err(|e| AuthCliError::Keyring(format!("init Windows credential store: {e}")))
    }
}
