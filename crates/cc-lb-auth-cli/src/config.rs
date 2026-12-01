use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use secrecy::SecretString;
use serde::Deserialize;
use url::Url;

use crate::keyring_store::KeyringBackend;
use crate::{AuthCliError, Result};

pub const MAX_ASSERTION_BYTES: usize = 16 * 1024;
pub const MAX_CONFIG_BYTES: usize = 256 * 1024;
const DEFAULT_REFRESH_LEEWAY_SECS: u64 = 60;

#[derive(Debug, Clone)]
pub struct LoadedConfig {
    pub config_path: PathBuf,
    pub profile_name: String,
    pub profile: ProfileConfig,
}

#[derive(Debug, Clone)]
pub struct ProfileConfig {
    pub proxy_url: String,
    pub token_endpoint: String,
    pub federation_rule_id: Option<String>,
    pub organization_id: Option<String>,
    pub service_account_id: Option<String>,
    pub workspace_id: Option<String>,
    pub refresh_leeway_secs: u64,
    pub allow_insecure_http: bool,
    pub keyring_backend: KeyringBackend,
    pub assertion_source: AssertionSource,
}

#[derive(Debug, Clone)]
pub enum AssertionSource {
    Command(Vec<String>),
    File(PathBuf),
    Oidc(OidcProfileConfig),
}

impl AssertionSource {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Command(_) => "command",
            Self::File(_) => "file",
            Self::Oidc(_) => "oidc",
        }
    }
}

#[derive(Debug, Clone)]
pub struct OidcProfileConfig {
    pub issuer_url: String,
    pub client_id: String,
    pub scopes: Vec<String>,
    pub audience: Option<String>,
    pub redirect_port: u16,
    pub authorization_endpoint: Option<String>,
    pub token_endpoint: Option<String>,
    pub device_authorization_endpoint: Option<String>,
    pub use_access_token_assertion: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfigFile {
    default_profile: Option<String>,
    #[serde(default)]
    profiles: BTreeMap<String, RawProfileConfig>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProfileConfig {
    proxy_url: String,
    token_endpoint: Option<String>,
    federation_rule_id: Option<String>,
    organization_id: Option<String>,
    service_account_id: Option<String>,
    workspace_id: Option<String>,
    refresh_leeway_secs: Option<u64>,
    #[serde(default)]
    allow_insecure_http: bool,
    keyring_backend: Option<String>,
    assertion_command: Option<Vec<String>>,
    assertion_file: Option<String>,
    oidc: Option<RawOidcConfig>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOidcConfig {
    issuer_url: String,
    client_id: String,
    scopes: Option<Vec<String>>,
    audience: Option<String>,
    redirect_port: Option<u16>,
    authorization_endpoint: Option<String>,
    token_endpoint: Option<String>,
    device_authorization_endpoint: Option<String>,
    #[serde(default)]
    use_access_token_assertion: bool,
}

impl LoadedConfig {
    pub fn load(config_override: Option<&Path>, profile_override: Option<&str>) -> Result<Self> {
        let path = resolve_config_path(config_override)?;
        let raw_text = read_regular_file_checked(&path, MAX_CONFIG_BYTES, true)?;
        let canonical_path = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let parsed: RawConfigFile = toml::from_str(&raw_text).map_err(|e| {
            AuthCliError::Config(format!("invalid TOML in {}: {e}", path.display()))
        })?;

        if parsed.profiles.is_empty() {
            return Err(AuthCliError::Config(format!(
                "no [profiles.*] sections found in {}",
                path.display()
            )));
        }

        let env_profile = std::env::var("CC_LB_AUTH_PROFILE")
            .ok()
            .filter(|s| !s.is_empty());
        let chosen_name = if let Some(name) = profile_override {
            name.to_owned()
        } else if let Some(name) = env_profile {
            name
        } else if let Some(default) = parsed.default_profile {
            default
        } else if parsed.profiles.len() == 1 {
            parsed.profiles.keys().next().expect("non-empty").clone()
        } else {
            return Err(AuthCliError::Config(
                "multiple profiles defined; set default_profile or pass --profile".to_owned(),
            ));
        };

        let raw_profile = parsed.profiles.get(&chosen_name).ok_or_else(|| {
            AuthCliError::Config(format!("profile '{chosen_name}' not found in config"))
        })?;

        let profile = validate_profile(&chosen_name, raw_profile)?;
        Ok(Self {
            config_path: canonical_path,
            profile_name: chosen_name,
            profile,
        })
    }
}

pub fn resolve_config_path(override_path: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = override_path {
        return Ok(p.to_path_buf());
    }
    if let Ok(env_path) = std::env::var("CC_LB_AUTH_CONFIG")
        && !env_path.is_empty()
    {
        return Ok(PathBuf::from(env_path));
    }
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return Ok(PathBuf::from(xdg).join("cc-lb-auth").join("config.toml"));
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        return Ok(PathBuf::from(home)
            .join(".config")
            .join("cc-lb-auth")
            .join("config.toml"));
    }
    Err(AuthCliError::Config(
        "could not resolve config path; pass --config or set CC_LB_AUTH_CONFIG".to_owned(),
    ))
}

pub fn read_regular_file_checked(
    path: &Path,
    max_bytes: usize,
    enforce_private_permissions: bool,
) -> Result<String> {
    let file = open_no_follow(path)?;
    let meta = file
        .metadata()
        .map_err(|e| AuthCliError::Io(format!("stat {}: {e}", path.display())))?;
    if !meta.is_file() {
        return Err(AuthCliError::Security(format!(
            "refusing non-regular file {}",
            path.display()
        )));
    }
    if enforce_private_permissions {
        verify_owner_and_mode(&meta, path, 0o022)?;
    }

    let mut buf = Vec::new();
    let read_limit = (max_bytes as u64).saturating_add(1);
    file.take(read_limit)
        .read_to_end(&mut buf)
        .map_err(|e| AuthCliError::Io(format!("read {}: {e}", path.display())))?;
    if buf.len() > max_bytes {
        return Err(AuthCliError::Security(format!(
            "file {} exceeds {max_bytes} byte limit",
            path.display()
        )));
    }
    String::from_utf8(buf)
        .map_err(|_| AuthCliError::Config(format!("file {} is not valid UTF-8", path.display())))
}

pub fn open_no_follow(path: &Path) -> Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path).map_err(|err| {
        #[cfg(unix)]
        if err.raw_os_error() == Some(libc::ELOOP) {
            return AuthCliError::Security(format!("refusing symlink at path {}", path.display()));
        }
        AuthCliError::Io(format!("open {}: {err}", path.display()))
    })
}

pub fn verify_owner_and_mode(
    meta: &std::fs::Metadata,
    path: &Path,
    forbidden_mode_mask: u32,
) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let current_uid = unsafe_free_geteuid();
        if meta.uid() != current_uid {
            return Err(AuthCliError::Security(format!(
                "file {} is owned by uid {} instead of current uid {}",
                path.display(),
                meta.uid(),
                current_uid
            )));
        }
        let mode = meta.mode() & 0o777;
        if mode & forbidden_mode_mask != 0 {
            return Err(AuthCliError::Security(format!(
                "refusing overly permissive file {} (mode {:03o}); chmod 600 required",
                path.display(),
                mode
            )));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (meta, path, forbidden_mode_mask);
    }
    Ok(())
}

#[cfg(unix)]
pub fn unsafe_free_geteuid() -> u32 {
    // SAFETY: `geteuid()` takes no pointers, cannot fail, and has no side effects.
    #[allow(unsafe_code)]
    unsafe {
        libc::geteuid()
    }
}

pub fn validate_endpoint_url(raw: &str, field: &str, allow_insecure_http: bool) -> Result<String> {
    let parsed = Url::parse(raw.trim())
        .map_err(|e| AuthCliError::Config(format!("invalid URL for {field}: {e}")))?;
    match parsed.scheme() {
        "https" => {}
        "http" if allow_insecure_http => {
            let host = parsed.host_str().unwrap_or_default();
            if !is_loopback_host(host) {
                return Err(AuthCliError::Security(format!(
                    "{field}: allow_insecure_http permits only loopback hosts, got '{host}'"
                )));
            }
        }
        "http" => {
            return Err(AuthCliError::Security(format!(
                "{field} must use https:// (set allow_insecure_http = true for loopback testing)"
            )));
        }
        other => {
            return Err(AuthCliError::Config(format!(
                "{field}: unsupported URL scheme '{other}'"
            )));
        }
    }
    if parsed.host_str().is_none() {
        return Err(AuthCliError::Config(format!("{field}: URL missing host")));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(AuthCliError::Config(format!(
            "{field}: embedded URL credentials are not allowed"
        )));
    }
    Ok(parsed.to_string().trim_end_matches('/').to_owned())
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]")
}

fn validate_profile(name: &str, raw: &RawProfileConfig) -> Result<ProfileConfig> {
    let proxy_url = validate_endpoint_url(&raw.proxy_url, "proxy_url", raw.allow_insecure_http)?;
    let token_endpoint = match raw.token_endpoint.as_deref() {
        Some(ep) => validate_endpoint_url(ep, "token_endpoint", raw.allow_insecure_http)?,
        None => format!("{proxy_url}/v1/oauth/token"),
    };

    let mut source_count = 0usize;
    if raw.assertion_command.is_some() {
        source_count += 1;
    }
    if raw.assertion_file.is_some() {
        source_count += 1;
    }
    if raw.oidc.is_some() {
        source_count += 1;
    }
    if source_count != 1 {
        return Err(AuthCliError::Config(format!(
            "profile '{name}' must configure exactly one of assertion_command, assertion_file, or oidc"
        )));
    }

    let assertion_source = if let Some(cmd) = &raw.assertion_command {
        if cmd.is_empty() || cmd[0].trim().is_empty() {
            return Err(AuthCliError::Config(format!(
                "profile '{name}': assertion_command must contain at least the executable name"
            )));
        }
        AssertionSource::Command(cmd.clone())
    } else if let Some(file) = &raw.assertion_file {
        let trimmed = file.trim();
        if trimmed.is_empty() {
            return Err(AuthCliError::Config(format!(
                "profile '{name}': assertion_file must not be empty"
            )));
        }
        AssertionSource::File(PathBuf::from(trimmed))
    } else if let Some(oidc) = &raw.oidc {
        let issuer_url =
            validate_endpoint_url(&oidc.issuer_url, "oidc.issuer_url", raw.allow_insecure_http)?;
        if oidc.client_id.trim().is_empty() {
            return Err(AuthCliError::Config(format!(
                "profile '{name}': oidc.client_id must not be empty"
            )));
        }
        let authorization_endpoint = oidc
            .authorization_endpoint
            .as_deref()
            .map(|u| {
                validate_endpoint_url(u, "oidc.authorization_endpoint", raw.allow_insecure_http)
            })
            .transpose()?;
        let oidc_token_endpoint = oidc
            .token_endpoint
            .as_deref()
            .map(|u| validate_endpoint_url(u, "oidc.token_endpoint", raw.allow_insecure_http))
            .transpose()?;
        let device_authorization_endpoint = oidc
            .device_authorization_endpoint
            .as_deref()
            .map(|u| {
                validate_endpoint_url(
                    u,
                    "oidc.device_authorization_endpoint",
                    raw.allow_insecure_http,
                )
            })
            .transpose()?;
        AssertionSource::Oidc(OidcProfileConfig {
            issuer_url,
            client_id: oidc.client_id.trim().to_owned(),
            scopes: oidc.scopes.clone().unwrap_or_else(|| {
                vec![
                    "openid".to_owned(),
                    "profile".to_owned(),
                    "email".to_owned(),
                ]
            }),
            audience: oidc.audience.clone(),
            redirect_port: oidc.redirect_port.unwrap_or(0),
            authorization_endpoint,
            token_endpoint: oidc_token_endpoint,
            device_authorization_endpoint,
            use_access_token_assertion: oidc.use_access_token_assertion,
        })
    } else {
        unreachable!("source_count == 1 verified");
    };

    let keyring_backend = match raw.keyring_backend.as_deref() {
        None | Some("auto") => KeyringBackend::Auto,
        Some("native") => KeyringBackend::Native,
        Some("security-cli") => KeyringBackend::SecurityCli,
        Some("file-0600") => KeyringBackend::File0600,
        Some(other) => {
            return Err(AuthCliError::Config(format!(
                "profile '{name}': unsupported keyring_backend '{other}'"
            )));
        }
    };

    Ok(ProfileConfig {
        proxy_url,
        token_endpoint,
        federation_rule_id: raw.federation_rule_id.clone(),
        organization_id: raw.organization_id.clone(),
        service_account_id: raw.service_account_id.clone(),
        workspace_id: raw.workspace_id.clone(),
        refresh_leeway_secs: raw
            .refresh_leeway_secs
            .unwrap_or(DEFAULT_REFRESH_LEEWAY_SECS),
        allow_insecure_http: raw.allow_insecure_http,
        keyring_backend,
        assertion_source,
    })
}

pub fn run_assertion_command(argv: &[String]) -> Result<SecretString> {
    if argv.is_empty() {
        return Err(AuthCliError::Config(
            "assertion_command is empty".to_owned(),
        ));
    }
    // Direct argv execution (execve) without invoking any shell.
    let output = Command::new(&argv[0])
        .args(&argv[1..])
        .output()
        .map_err(|e| {
            AuthCliError::Io(format!(
                "failed to execute assertion_command '{}': {e}",
                argv[0]
            ))
        })?;
    if !output.status.success() {
        return Err(AuthCliError::Http(format!(
            "assertion_command '{}' exited with status {}",
            argv[0],
            output
                .status
                .code()
                .map_or_else(|| "signal".to_owned(), |c| c.to_string())
        )));
    }
    if output.stdout.len() > MAX_ASSERTION_BYTES {
        return Err(AuthCliError::Protocol(format!(
            "assertion_command output exceeds {MAX_ASSERTION_BYTES} byte limit"
        )));
    }
    let raw = String::from_utf8(output.stdout).map_err(|_| {
        AuthCliError::Protocol("assertion_command output is not valid UTF-8".to_owned())
    })?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AuthCliError::Protocol(
            "assertion_command returned empty token".to_owned(),
        ));
    }
    Ok(SecretString::from(trimmed.to_owned()))
}

pub fn read_assertion_file(path: &Path) -> Result<SecretString> {
    let raw = read_regular_file_checked(path, MAX_ASSERTION_BYTES, false)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AuthCliError::Protocol(format!(
            "assertion_file {} is empty",
            path.display()
        )));
    }
    Ok(SecretString::from(trimmed.to_owned()))
}
