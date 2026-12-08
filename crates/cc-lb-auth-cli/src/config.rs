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
        let raw_text = read_opened_input(open_config_input(&path)?, &path, MAX_CONFIG_BYTES, true)?;
        let canonical_path = config_identity_path(&path);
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

/// Path that identifies a config for token-cache and OIDC-session scoping. The parent
/// directory is canonicalized but the final component is kept, so a symlinked config
/// (Kubernetes ConfigMap `config.toml -> ..data/config.toml`) keeps one identity when the
/// kubelet swaps `..data` to a new timestamped directory. For a regular file this equals
/// `canonicalize(path)`.
fn config_identity_path(path: &Path) -> PathBuf {
    let Some(name) = path.file_name() else {
        return path.to_path_buf();
    };
    std::fs::canonicalize(parent_dir(path))
        .map(|dir| dir.join(name))
        .unwrap_or_else(|_| path.to_path_buf())
}

fn parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

/// Bounds symlink expansion while resolving `assertion_file` (same limit as Linux).
#[cfg(unix)]
const MAX_ASSERTION_SYMLINK_HOPS: usize = 40;
/// A kubelet `..data` swap can delete a generation directory while it is being walked;
/// the lookup restarts from the configured parent this many times.
#[cfg(unix)]
const MAX_ASSERTION_LOOKUP_ATTEMPTS: usize = 3;

/// Flags for directory descriptors used only as `openat` anchors. They need search
/// (execute) permission, not read permission, matching what a plain path lookup needs.
#[cfg(any(target_os = "linux", target_os = "android"))]
const SEARCH_DIR_FLAGS: libc::c_int = libc::O_PATH | libc::O_DIRECTORY;
#[cfg(target_vendor = "apple")]
const SEARCH_DIR_FLAGS: libc::c_int = libc::O_SEARCH;
#[cfg(all(
    unix,
    not(any(target_os = "linux", target_os = "android", target_vendor = "apple"))
))]
const SEARCH_DIR_FLAGS: libc::c_int = libc::O_RDONLY | libc::O_DIRECTORY;

/// Opens `assertion_file`, following only symlinks that stay inside the directory that
/// contains the configured entry. Kubernetes projected and Secret volumes satisfy this
/// (`token -> ..data/token`, `..data -> ..<timestamp>/`). The assertion is sent to the
/// token endpoint, so whoever can replace an entry inside that directory must not be able
/// to redirect the CLI to another readable file.
///
/// On Unix every step is an `openat(O_NOFOLLOW)` relative to an already opened directory,
/// and symlinks are expanded here instead of by the kernel: there is no window between
/// checking a path and opening it. Absolute link targets and `..` above the directory are
/// refused.
#[cfg(unix)]
fn open_confined_assertion(path: &Path) -> Result<File> {
    use std::os::fd::AsRawFd;

    let name = path.file_name().ok_or_else(|| {
        AuthCliError::Config(format!(
            "assertion_file {} must name a file",
            path.display()
        ))
    })?;
    let mut attempt = 1;
    loop {
        // Reopen the parent on every attempt: it may itself be a symlink into a
        // generation that a rotation just removed.
        let opened = openat_raw(
            libc::AT_FDCWD,
            parent_dir(path).as_os_str(),
            SEARCH_DIR_FLAGS | libc::O_CLOEXEC,
        )
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                BeneathError::Vanished(err)
            } else {
                BeneathError::Failed(AuthCliError::Io(format!(
                    "open {}: {err}",
                    parent_dir(path).display()
                )))
            }
        })
        .and_then(|root| open_beneath(root.as_raw_fd(), name, path));
        match opened {
            Err(BeneathError::Vanished(_)) if attempt < MAX_ASSERTION_LOOKUP_ATTEMPTS => {
                attempt += 1;
            }
            Err(BeneathError::Vanished(err)) => {
                return Err(AuthCliError::Io(format!("open {}: {err}", path.display())));
            }
            Err(BeneathError::Failed(err)) => return Err(err),
            Ok(file) => return Ok(file),
        }
    }
}

#[cfg(unix)]
enum BeneathError {
    /// A component is missing; a rotation may have removed it mid-lookup.
    Vanished(std::io::Error),
    Failed(AuthCliError),
}

#[cfg(unix)]
fn open_beneath(
    root: std::os::fd::RawFd,
    name: &std::ffi::OsStr,
    path: &Path,
) -> std::result::Result<File, BeneathError> {
    use std::collections::VecDeque;
    use std::ffi::OsString;
    use std::os::fd::{AsRawFd, OwnedFd};

    let escape = |reason: &str| {
        BeneathError::Failed(AuthCliError::Security(format!(
            "refusing assertion_file {}: {reason} outside {}",
            path.display(),
            parent_dir(path).display()
        )))
    };
    let mut dirs: Vec<OwnedFd> = Vec::new();
    let mut pending: VecDeque<OsString> = VecDeque::from([name.to_owned()]);
    let mut hops = 0usize;
    while let Some(component) = pending.pop_front() {
        if component.is_empty() || component == "." {
            continue;
        }
        if component == ".." {
            if dirs.pop().is_none() {
                return Err(escape("symlink chain resolves"));
            }
            continue;
        }
        let dir_fd = dirs.last().map_or(root, AsRawFd::as_raw_fd);
        let is_last = pending.iter().all(|c| c.is_empty() || c == ".");
        let flags = libc::O_CLOEXEC
            | libc::O_NOFOLLOW
            | if is_last {
                libc::O_RDONLY | libc::O_NONBLOCK
            } else {
                SEARCH_DIR_FLAGS
            };
        match openat_raw(dir_fd, &component, flags) {
            Ok(fd) => {
                if is_last {
                    return Ok(File::from(fd));
                }
                dirs.push(fd);
            }
            Err(open_err) => {
                let target = match readlinkat_raw(dir_fd, &component) {
                    Ok(target) => target,
                    // Missing at open, or removed between open and readlink: a
                    // rotation may be in flight, so let the caller retry.
                    Err(link_err)
                        if open_err.kind() == std::io::ErrorKind::NotFound
                            || link_err.kind() == std::io::ErrorKind::NotFound =>
                    {
                        let missing = if link_err.kind() == std::io::ErrorKind::NotFound {
                            link_err
                        } else {
                            open_err
                        };
                        return Err(BeneathError::Vanished(missing));
                    }
                    Err(_) => {
                        return Err(BeneathError::Failed(AuthCliError::Io(format!(
                            "open {}: {open_err}",
                            path.display()
                        ))));
                    }
                };
                hops += 1;
                if hops > MAX_ASSERTION_SYMLINK_HOPS {
                    return Err(BeneathError::Failed(AuthCliError::Security(format!(
                        "refusing assertion_file {}: too many symlinks",
                        path.display()
                    ))));
                }
                let target = Path::new(&target);
                if target.is_absolute() {
                    return Err(escape("absolute symlink target points"));
                }
                for (i, part) in target.iter().enumerate() {
                    pending.insert(i, part.to_owned());
                }
            }
        }
    }
    // The chain ended on `.`/`..`, i.e. on a directory.
    Err(BeneathError::Failed(AuthCliError::Security(format!(
        "refusing non-regular file {}",
        path.display()
    ))))
}

#[cfg(unix)]
fn openat_raw(
    dir_fd: std::os::fd::RawFd,
    name: &std::ffi::OsStr,
    flags: libc::c_int,
) -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;
    let c_name = std::ffi::CString::new(name.as_bytes())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    // SAFETY: `dir_fd` is an open directory descriptor borrowed for this call, `c_name` is
    // a valid NUL-terminated string, and no `O_CREAT` mode argument is needed.
    #[allow(unsafe_code)]
    let fd = unsafe { libc::openat(dir_fd, c_name.as_ptr(), flags) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `openat` returned a new descriptor that nothing else owns.
    #[allow(unsafe_code)]
    Ok(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) })
}

#[cfg(unix)]
fn readlinkat_raw(
    dir_fd: std::os::fd::RawFd,
    name: &std::ffi::OsStr,
) -> std::io::Result<std::ffi::OsString> {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let c_name = std::ffi::CString::new(name.as_bytes())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let mut buf = vec![0u8; 4096];
    // SAFETY: `buf` is writable for `buf.len()` bytes, `c_name` is NUL-terminated, and
    // `dir_fd` is an open directory descriptor borrowed for this call.
    #[allow(unsafe_code)]
    let len = unsafe {
        libc::readlinkat(
            dir_fd,
            c_name.as_ptr(),
            buf.as_mut_ptr().cast::<libc::c_char>(),
            buf.len(),
        )
    };
    let len = usize::try_from(len).map_err(|_| std::io::Error::last_os_error())?;
    if len >= buf.len() {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidData));
    }
    buf.truncate(len);
    Ok(std::ffi::OsString::from_vec(buf))
}

/// Non-Unix fallback: canonicalize and require the target to stay inside the directory
/// that contains the configured entry.
#[cfg(not(unix))]
fn open_confined_assertion(path: &Path) -> Result<File> {
    let root = std::fs::canonicalize(parent_dir(path))
        .map_err(|e| AuthCliError::Io(format!("open {}: {e}", parent_dir(path).display())))?;
    let target = std::fs::canonicalize(path)
        .map_err(|e| AuthCliError::Io(format!("open {}: {e}", path.display())))?;
    if !target.starts_with(&root) {
        return Err(AuthCliError::Security(format!(
            "refusing assertion_file {}: symlink chain resolves outside {}",
            path.display(),
            parent_dir(path).display()
        )));
    }
    File::open(&target).map_err(|e| AuthCliError::Io(format!("open {}: {e}", path.display())))
}

/// Reads an input file after it has been opened. The opened target must be a regular file
/// within `max_bytes`. With `require_trusted_owner`, it must be owned by the current user
/// or root and must not be group- or world-writable.
fn read_opened_input(
    file: File,
    path: &Path,
    max_bytes: usize,
    require_trusted_owner: bool,
) -> Result<String> {
    let meta = file
        .metadata()
        .map_err(|e| AuthCliError::Io(format!("stat {}: {e}", path.display())))?;
    if !meta.is_file() {
        return Err(AuthCliError::Security(format!(
            "refusing non-regular file {}",
            path.display()
        )));
    }
    if require_trusted_owner {
        verify_read_only_input_owner_and_mode(&meta, path)?;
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

/// Opens `config.toml`, following symlinks so Kubernetes ConfigMap and Secret mounts
/// (`config.toml -> ..data/config.toml`) work. Its contents are never sent anywhere, and
/// [`read_opened_input`] checks the target's owner and mode. `O_NONBLOCK` keeps a FIFO
/// from blocking the open so the regular-file check can reject it.
fn open_config_input(path: &Path) -> Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK);
    }
    opts.open(path)
        .map_err(|err| AuthCliError::Io(format!("open {}: {err}", path.display())))
}

fn verify_read_only_input_owner_and_mode(meta: &std::fs::Metadata, path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        check_read_only_input_owner_and_mode(meta.uid(), meta.mode(), unsafe_free_geteuid())
            .map_err(|reason| {
                AuthCliError::Security(format!("file {}: {reason}", path.display()))
            })?;
    }
    #[cfg(not(unix))]
    {
        let _ = (meta, path);
    }
    Ok(())
}

/// Root ownership is accepted because Kubernetes ConfigMap and Secret volumes are
/// root-owned (`0444`/`0400`) inside non-root containers; root can rewrite any file of
/// the current user anyway, so it adds no new writer.
#[cfg(unix)]
fn check_read_only_input_owner_and_mode(
    uid: u32,
    mode: u32,
    current_uid: u32,
) -> std::result::Result<(), String> {
    if uid != current_uid && uid != 0 {
        return Err(format!(
            "owned by uid {uid}; expected current uid {current_uid} or root"
        ));
    }
    let mode = mode & 0o777;
    if mode & 0o022 != 0 {
        return Err(format!(
            "refusing group/world-writable file (mode {mode:03o}); run chmod go-w (chmod 600 recommended)"
        ));
    }
    Ok(())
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

/// Validates an OIDC endpoint URL. `https://` is always accepted; `http://` requires the
/// explicit `allow_insecure_http` opt-in and a loopback host. OIDC token endpoints receive
/// refresh tokens, so they never get the Kubernetes Service exception.
pub fn validate_endpoint_url(raw: &str, field: &str, allow_insecure_http: bool) -> Result<String> {
    validate_url(raw, field, allow_insecure_http, false)
}

/// Validates the cc-lb proxy exchange endpoint (`proxy_url`, `token_endpoint`). With
/// `allow_insecure_http`, `http://` is accepted for loopback and for Kubernetes Service
/// DNS names. The name is trusted as cluster DNS resolves it: an `ExternalName` Service
/// can still point off-cluster, which the operator controls and the docs call out.
pub fn validate_proxy_endpoint_url(
    raw: &str,
    field: &str,
    allow_insecure_http: bool,
) -> Result<String> {
    validate_url(raw, field, allow_insecure_http, true)
}

fn validate_url(
    raw: &str,
    field: &str,
    allow_insecure_http: bool,
    allow_cluster_service: bool,
) -> Result<String> {
    let parsed = Url::parse(raw.trim())
        .map_err(|e| AuthCliError::Config(format!("invalid URL for {field}: {e}")))?;
    match parsed.scheme() {
        "https" => {}
        "http" if allow_insecure_http => {
            let host = parsed.host_str().unwrap_or_default();
            let permitted = is_loopback_host(host)
                || (allow_cluster_service && is_kubernetes_service_host(host));
            if !permitted {
                let scope = if allow_cluster_service {
                    "loopback hosts or Kubernetes Service DNS names (<service>.<namespace>.svc or <service>.<namespace>.svc.cluster.local)"
                } else {
                    "loopback hosts"
                };
                return Err(AuthCliError::Security(format!(
                    "{field}: allow_insecure_http permits only {scope}, got '{host}'"
                )));
            }
        }
        "http" if allow_cluster_service => {
            return Err(AuthCliError::Security(format!(
                "{field} must use https:// (set allow_insecure_http = true for loopback or in-cluster Kubernetes Service endpoints)"
            )));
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

/// Matches Kubernetes Service DNS names: `<service>.<namespace>.svc` or
/// `<service>.<namespace>.svc.cluster.local`, optionally with more leading labels
/// (headless Service pod records) and a trailing root dot. Custom cluster domains are
/// reachable through the `.svc` form, which the pod resolver search path completes.
fn is_kubernetes_service_host(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    let Some(prefix) = host
        .strip_suffix(".svc.cluster.local")
        .or_else(|| host.strip_suffix(".svc"))
    else {
        return false;
    };
    prefix.split('.').count() >= 2 && prefix.split('.').all(is_dns_label)
}

fn is_dns_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn validate_profile(name: &str, raw: &RawProfileConfig) -> Result<ProfileConfig> {
    let proxy_url =
        validate_proxy_endpoint_url(&raw.proxy_url, "proxy_url", raw.allow_insecure_http)?;
    let token_endpoint = match raw.token_endpoint.as_deref() {
        Some(ep) => validate_proxy_endpoint_url(ep, "token_endpoint", raw.allow_insecure_http)?,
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
    let raw = read_opened_input(
        open_confined_assertion(path)?,
        path,
        MAX_ASSERTION_BYTES,
        false,
    )?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AuthCliError::Protocol(format!(
            "assertion_file {} is empty",
            path.display()
        )));
    }
    Ok(SecretString::from(trimmed.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_is_accepted_without_opt_in() {
        assert_eq!(
            validate_proxy_endpoint_url("https://proxy.example.com/", "proxy_url", false).unwrap(),
            "https://proxy.example.com"
        );
    }

    #[test]
    fn plain_http_requires_explicit_opt_in() {
        for url in [
            "http://127.0.0.1:8080",
            "http://localhost:8080",
            "http://cc-lb.llm-proxy.svc.cluster.local:8080",
            "http://cc-lb.llm-proxy.svc:8080",
            "http://proxy.example.com",
        ] {
            let err = validate_proxy_endpoint_url(url, "proxy_url", false).unwrap_err();
            assert!(
                matches!(&err, AuthCliError::Security(m) if m.contains("must use https://")),
                "{url}: {err}"
            );
        }
    }

    #[test]
    fn opt_in_http_allows_loopback_and_kubernetes_service_names() {
        for url in [
            "http://127.0.0.1:8080",
            "http://localhost:8080",
            "http://[::1]:8080",
            "http://cc-lb.llm-proxy.svc.cluster.local:8080",
            "http://CC-LB.LLM-PROXY.SVC.CLUSTER.LOCAL:8080",
            "http://cc-lb.llm-proxy.svc.cluster.local.:8080",
            "http://cc-lb.llm-proxy.svc:8080",
            "http://pod-0.cc-lb.llm-proxy.svc.cluster.local:8080",
        ] {
            validate_proxy_endpoint_url(url, "proxy_url", true)
                .unwrap_or_else(|err| panic!("{url} should be accepted: {err}"));
        }
    }

    #[test]
    fn opt_in_http_still_rejects_hosts_outside_the_cluster() {
        for url in [
            "http://proxy.example.com",
            "http://10.0.0.12:8080",
            "http://cc-lb:8080",
            "http://cc-lb.llm-proxy:8080",
            "http://llm-proxy.svc:8080",
            "http://svc.cluster.local:8080",
            "http://cc-lb.llm-proxy.svc.example.com:8080",
            "http://cc-lb.llm-proxy.svc.cluster.local.evil.com:8080",
            "http://cc-lb..svc.cluster.local:8080",
            "http://-cc-lb.llm-proxy.svc:8080",
            "http://cc_lb.llm-proxy.svc:8080",
        ] {
            let err = validate_proxy_endpoint_url(url, "proxy_url", true).unwrap_err();
            assert!(
                matches!(&err, AuthCliError::Security(m) if m.contains("allow_insecure_http permits only")),
                "{url}: {err}"
            );
        }
    }

    #[test]
    fn oidc_endpoints_keep_loopback_only_http() {
        validate_endpoint_url("http://127.0.0.1:8080", "oidc.token_endpoint", true).unwrap();
        for url in [
            "http://idp.auth.svc.cluster.local:8080",
            "http://idp.auth.svc:8080",
        ] {
            let err = validate_endpoint_url(url, "oidc.token_endpoint", true).unwrap_err();
            assert!(
                matches!(&err, AuthCliError::Security(m) if m.contains("permits only loopback hosts, got")),
                "{url}: {err}"
            );
        }
        let err = validate_endpoint_url("http://idp.auth.svc:8080", "oidc.issuer_url", false)
            .unwrap_err();
        assert!(
            matches!(&err, AuthCliError::Security(m) if m.contains("for loopback testing")),
            "{err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn assertion_symlinks_must_stay_inside_their_directory() {
        use std::os::unix::fs::symlink;
        let outside = tempfile::TempDir::new().unwrap();
        let secret = outside.path().join("id_ed25519");
        std::fs::write(&secret, "not-an-assertion").unwrap();

        let mount = tempfile::TempDir::new().unwrap();
        // Direct escape.
        let direct = mount.path().join("token");
        symlink(&secret, &direct).unwrap();
        // Escape through a directory symlink that mimics `..data`.
        let nested = mount.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        symlink(outside.path(), nested.join("..data")).unwrap();
        let via_data = nested.join("token");
        symlink("..data/id_ed25519", &via_data).unwrap();

        for path in [&direct, &via_data] {
            let err = read_assertion_file(path).unwrap_err();
            assert!(
                matches!(&err, AuthCliError::Security(m) if m.contains("outside")),
                "{}: {err}",
                path.display()
            );
        }

        // Config files are not sent anywhere, so their symlinks may leave the directory
        // (for example dotfiles managed from another checkout).
        let cfg_target = outside.path().join("config.toml");
        std::fs::write(
            &cfg_target,
            "[profiles.a]\nproxy_url = \"https://proxy.example.com\"\nassertion_file = \"/t\"\n",
        )
        .unwrap();
        std::fs::set_permissions(
            &cfg_target,
            std::os::unix::fs::PermissionsExt::from_mode(0o600),
        )
        .unwrap();
        let cfg_link = mount.path().join("config.toml");
        symlink(&cfg_target, &cfg_link).unwrap();
        LoadedConfig::load(Some(&cfg_link), None).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn assertion_lookup_rejects_relative_escapes_and_absolute_targets() {
        use std::os::unix::fs::symlink;
        let base = tempfile::TempDir::new().unwrap();
        std::fs::write(base.path().join("secret"), "outside").unwrap();
        let mount = base.path().join("mount");
        std::fs::create_dir(&mount).unwrap();
        std::fs::write(mount.join("inside"), "inside-token").unwrap();

        // `..` above the mount directory, directly and after descending into a subdir.
        symlink("../secret", mount.join("up")).unwrap();
        std::fs::create_dir(mount.join("sub")).unwrap();
        symlink("../../secret", mount.join("sub").join("deep")).unwrap();
        symlink("sub/deep", mount.join("via-sub")).unwrap();
        // Absolute targets are refused even when they point inside the mount.
        symlink(mount.join("inside"), mount.join("abs")).unwrap();
        for name in ["up", "via-sub", "abs"] {
            let err = read_assertion_file(&mount.join(name)).unwrap_err();
            assert!(
                matches!(&err, AuthCliError::Security(m) if m.contains("outside")),
                "{name}: {err}"
            );
        }

        // `..` that stays inside the mount is fine.
        symlink("sub/../inside", mount.join("round-trip")).unwrap();
        let token = read_assertion_file(&mount.join("round-trip")).unwrap();
        assert_eq!(secrecy::ExposeSecret::expose_secret(&token), "inside-token");

        // Symlink loops end with a bounded error.
        symlink("loop-b", mount.join("loop-a")).unwrap();
        symlink("loop-a", mount.join("loop-b")).unwrap();
        let err = read_assertion_file(&mount.join("loop-a")).unwrap_err();
        assert!(
            matches!(&err, AuthCliError::Security(m) if m.contains("too many symlinks")),
            "{err}"
        );
    }

    /// A plain path lookup needs only search permission on directories; so does the
    /// anchored walk, including through a symlinked generation directory.
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    #[test]
    fn assertion_lookup_needs_only_search_permission_on_directories() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::TempDir::new().unwrap();
        let token = atomic_writer_mount(dir.path(), "token", b"search-only", 0o600);
        let generation = dir.path().join("..2026_12_08_00_00_00.000000000");
        let search_only = std::fs::Permissions::from_mode(0o100);
        std::fs::set_permissions(&generation, search_only.clone()).unwrap();
        std::fs::set_permissions(dir.path(), search_only).unwrap();
        let result = read_assertion_file(&token);
        for path in [dir.path(), generation.as_path()] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let read = result.unwrap();
        assert_eq!(secrecy::ExposeSecret::expose_secret(&read), "search-only");
    }

    #[cfg(unix)]
    #[test]
    fn assertion_lookup_survives_generation_cleanup_and_reports_dangling_links() {
        let dir = tempfile::TempDir::new().unwrap();
        let token = atomic_writer_mount(dir.path(), "token", b"gen-1", 0o600);
        rotate_atomic_writer_mount(dir.path(), "token", b"gen-2", 0o600);
        // Kubelet removes the previous generation after the swap.
        std::fs::remove_dir_all(dir.path().join("..2026_12_08_00_00_00.000000000")).unwrap();
        let read = read_assertion_file(&token).unwrap();
        assert_eq!(secrecy::ExposeSecret::expose_secret(&read), "gen-2");

        // A `..data` link whose generation is gone is retried, then reported as I/O.
        let dangling = tempfile::TempDir::new().unwrap();
        std::os::unix::fs::symlink("..gone", dangling.path().join("..data")).unwrap();
        std::os::unix::fs::symlink("..data/token", dangling.path().join("token")).unwrap();
        let err = read_assertion_file(&dangling.path().join("token")).unwrap_err();
        assert!(
            matches!(&err, AuthCliError::Io(m) if m.contains("open")),
            "{err}"
        );
    }

    #[test]
    fn credentials_and_unknown_schemes_are_rejected_even_with_opt_in() {
        assert!(matches!(
            validate_proxy_endpoint_url("http://u:p@cc-lb.ns.svc:8080", "proxy_url", true),
            Err(AuthCliError::Config(_))
        ));
        assert!(matches!(
            validate_proxy_endpoint_url("ftp://cc-lb.ns.svc", "proxy_url", true),
            Err(AuthCliError::Config(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn read_only_input_owner_and_mode_policy() {
        const ME: u32 = 1000;
        // Owned by the current user or root, not group/world-writable: accepted.
        for (uid, mode) in [
            (ME, 0o600),
            (ME, 0o644),
            (ME, 0o400),
            (0, 0o444),
            (0, 0o400),
            (0, 0o644),
        ] {
            assert!(
                check_read_only_input_owner_and_mode(uid, 0o100_000 | mode, ME).is_ok(),
                "uid {uid} mode {mode:o}"
            );
        }
        // Group- or world-writable: rejected regardless of owner.
        for (uid, mode) in [
            (ME, 0o660),
            (ME, 0o620),
            (ME, 0o602),
            (ME, 0o666),
            (0, 0o664),
        ] {
            let err = check_read_only_input_owner_and_mode(uid, mode, ME).unwrap_err();
            assert!(err.contains("group/world-writable"), "{mode:o}: {err}");
        }
        // Another non-root user: rejected.
        let err = check_read_only_input_owner_and_mode(1001, 0o400, ME).unwrap_err();
        assert!(err.contains("owned by uid 1001"), "{err}");
    }

    /// Builds the kubelet `AtomicWriter` layout:
    /// `<dir>/<name> -> ..data/<name>`, `..data -> ..2026_12_08_00_00_00.000000000/`.
    #[cfg(unix)]
    fn atomic_writer_mount(dir: &Path, name: &str, contents: &[u8], mode: u32) -> PathBuf {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let ts = dir.join("..2026_12_08_00_00_00.000000000");
        std::fs::create_dir(&ts).unwrap();
        let target = ts.join(name);
        std::fs::write(&target, contents).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode)).unwrap();
        symlink("..2026_12_08_00_00_00.000000000", dir.join("..data")).unwrap();
        let link = dir.join(name);
        symlink(Path::new("..data").join(name), &link).unwrap();
        link
    }

    #[cfg(unix)]
    #[test]
    fn atomic_writer_symlinks_are_followed_for_read_only_inputs() {
        let dir = tempfile::TempDir::new().unwrap();
        let token = atomic_writer_mount(dir.path(), "token", b"  header.payload.sig\n", 0o600);
        assert!(
            std::fs::symlink_metadata(&token)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let secret = read_assertion_file(&token).unwrap();
        assert_eq!(
            secrecy::ExposeSecret::expose_secret(&secret),
            "header.payload.sig"
        );

        let cfg_dir = tempfile::TempDir::new().unwrap();
        let cfg = atomic_writer_mount(
            cfg_dir.path(),
            "config.toml",
            b"[profiles.k8s]\nproxy_url = \"http://cc-lb.llm-proxy.svc.cluster.local:8080\"\nallow_insecure_http = true\nassertion_file = \"/var/run/secrets/cc-lb/token\"\n",
            0o444,
        );
        let loaded = LoadedConfig::load(Some(&cfg), None).unwrap();
        assert_eq!(loaded.profile_name, "k8s");
        assert_eq!(
            loaded.profile.proxy_url,
            "http://cc-lb.llm-proxy.svc.cluster.local:8080"
        );
    }

    #[cfg(unix)]
    #[test]
    fn writable_config_behind_symlinks_is_still_rejected() {
        let dir = tempfile::TempDir::new().unwrap();
        let cfg = atomic_writer_mount(
            dir.path(),
            "config.toml",
            b"[profiles.k8s]\nproxy_url = \"https://proxy.example.com\"\nassertion_file = \"/t\"\n",
            0o664,
        );
        let err = LoadedConfig::load(Some(&cfg), None).unwrap_err();
        assert!(
            matches!(&err, AuthCliError::Security(m) if m.contains("group/world-writable")),
            "{err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn non_regular_inputs_are_rejected_without_blocking() {
        let dir = tempfile::TempDir::new().unwrap();
        let fifo = dir.path().join("fifo");
        let status = Command::new("mkfifo").arg(&fifo).status().unwrap();
        assert!(status.success());
        let subdir = dir.path().join("dir");
        std::fs::create_dir(&subdir).unwrap();
        let link_to_fifo = dir.path().join("fifo-link");
        std::os::unix::fs::symlink("fifo", &link_to_fifo).unwrap();

        // A blocking open on a FIFO with no writer never returns, so run the reads on a
        // worker thread and fail with a bounded wait if one of them hangs.
        let (tx, rx) = std::sync::mpsc::channel();
        let paths = [fifo, subdir, link_to_fifo];
        std::thread::spawn(move || {
            for path in &paths {
                for result in [
                    open_config_input(path)
                        .and_then(|f| read_opened_input(f, path, MAX_CONFIG_BYTES, true))
                        .map(drop),
                    read_assertion_file(path).map(drop),
                ] {
                    if tx.send((path.clone(), result)).is_err() {
                        return;
                    }
                }
            }
        });
        for _ in 0..6 {
            let (path, result) = rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("reading a non-regular input must not block");
            assert!(
                matches!(&result, Err(AuthCliError::Security(m)) if m.contains("non-regular")),
                "{}: {result:?}",
                path.display()
            );
        }
    }

    #[test]
    fn oversized_inputs_are_rejected_through_symlinks() {
        let dir = tempfile::TempDir::new().unwrap();
        let big_token = dir.path().join("big-token");
        std::fs::write(&big_token, vec![b'a'; MAX_ASSERTION_BYTES + 1]).unwrap();
        let big_cfg = dir.path().join("big.toml");
        std::fs::write(&big_cfg, vec![b'#'; MAX_CONFIG_BYTES + 1]).unwrap();
        #[cfg(unix)]
        let (big_token, big_cfg) = {
            use std::os::unix::fs::{PermissionsExt, symlink};
            std::fs::set_permissions(&big_cfg, std::fs::Permissions::from_mode(0o600)).unwrap();
            let t = dir.path().join("token-link");
            let c = dir.path().join("cfg-link");
            symlink("big-token", &t).unwrap();
            symlink(&big_cfg, &c).unwrap();
            (t, c)
        };
        assert!(matches!(
            read_assertion_file(&big_token),
            Err(AuthCliError::Security(m)) if m.contains("byte limit")
        ));
        assert!(matches!(
            LoadedConfig::load(Some(&big_cfg), None),
            Err(AuthCliError::Security(m)) if m.contains("byte limit")
        ));

        let exact = dir.path().join("exact-token");
        std::fs::write(&exact, vec![b'a'; MAX_ASSERTION_BYTES]).unwrap();
        assert!(read_assertion_file(&exact).is_ok());
    }

    /// Kubelet rotation: write a new timestamped directory and atomically repoint `..data`.
    #[cfg(unix)]
    fn rotate_atomic_writer_mount(dir: &Path, name: &str, contents: &[u8], mode: u32) {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let ts_name = "..2026_12_08_01_00_00.000000000";
        let ts = dir.join(ts_name);
        std::fs::create_dir(&ts).unwrap();
        let target = ts.join(name);
        std::fs::write(&target, contents).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode)).unwrap();
        let tmp = dir.join("..data_tmp");
        symlink(ts_name, &tmp).unwrap();
        std::fs::rename(&tmp, dir.join("..data")).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn rotated_atomic_writer_mount_keeps_config_identity_and_serves_new_contents() {
        let dir = tempfile::TempDir::new().unwrap();
        let cfg = atomic_writer_mount(
            dir.path(),
            "config.toml",
            b"[profiles.a]\nproxy_url = \"https://one.example.com\"\nassertion_file = \"/t\"\n",
            0o444,
        );
        let first = LoadedConfig::load(Some(&cfg), None).unwrap();
        rotate_atomic_writer_mount(
            dir.path(),
            "config.toml",
            b"[profiles.a]\nproxy_url = \"https://two.example.com\"\nassertion_file = \"/t\"\n",
            0o444,
        );
        let second = LoadedConfig::load(Some(&cfg), None).unwrap();
        assert_eq!(first.config_path, second.config_path);
        assert_eq!(
            first.config_path,
            std::fs::canonicalize(dir.path())
                .unwrap()
                .join("config.toml")
        );
        assert_eq!(second.profile.proxy_url, "https://two.example.com");
    }

    #[test]
    fn config_identity_matches_canonicalize_for_regular_files() {
        let dir = tempfile::TempDir::new().unwrap();
        let cfg = dir.path().join("config.toml");
        std::fs::write(&cfg, "").unwrap();
        assert_eq!(
            config_identity_path(&cfg),
            std::fs::canonicalize(&cfg).unwrap()
        );
    }
}
