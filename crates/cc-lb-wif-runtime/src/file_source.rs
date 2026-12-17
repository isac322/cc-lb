use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use async_trait::async_trait;
use cc_lb_wif::{
    MAX_WIF_TOKEN_BYTES, SubjectToken, SubjectTokenKind, SubjectTokenProvider, WifError,
};
use zeroize::Zeroizing;

const MAX_CONFINED_SYMLINK_HOPS: usize = 8;
const MAX_WALK_COMPONENTS: usize = 64;

/// Stage 1 provider reading a projected token or OIDC JWT from a jailed filesystem root.
///
/// Enforces:
/// - Path must lie inside one of the configured `allowed_roots`.
/// - No `..` parent traversal segments in the input path.
/// - Every path component beneath the root directory is opened with `O_NOFOLLOW | O_CLOEXEC`
///   on Unix (or checked component-by-component on non-Unix); symlinks are followed only when
///   they resolve strictly inside the matched jail root (supporting Kubernetes projected
///   `..data` / `..YYYY_...` atomic symlinks) up to 8 hops.
/// - Regular file check + bounded 64 KiB read.
#[derive(Clone, Debug)]
pub struct FileSubjectTokenProvider {
    path: PathBuf,
    allowed_roots: Vec<PathBuf>,
}

impl FileSubjectTokenProvider {
    /// Creates a new root-jailed file subject token provider.
    pub fn new(path: impl Into<PathBuf>, allowed_roots: Vec<PathBuf>) -> Result<Self, WifError> {
        let path = path.into();
        if !path.is_absolute() {
            return Err(WifError::Stage1(
                "file subject_source path must be absolute".to_owned(),
            ));
        }
        if path.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(WifError::Stage1(
                "file subject_source path must not contain `..`".to_owned(),
            ));
        }
        if allowed_roots.is_empty() {
            return Err(WifError::Stage1(
                "upstream_wif.allowed_file_roots is empty".to_owned(),
            ));
        }
        Ok(Self {
            path,
            allowed_roots,
        })
    }
}

#[async_trait]
impl SubjectTokenProvider for FileSubjectTokenProvider {
    async fn fetch_subject_token(&self) -> Result<SubjectToken, WifError> {
        let path = self.path.clone();
        let allowed_roots = self.allowed_roots.clone();
        let raw = tokio::task::spawn_blocking(move || read_jailed_file(&path, &allowed_roots))
            .await
            .map_err(|e| WifError::Stage1(format!("file reader join failure: {e}")))??;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(WifError::Stage1("subject token file is empty".to_owned()));
        }
        Ok(SubjectToken {
            token: Zeroizing::new(trimmed.to_owned()),
            kind: SubjectTokenKind::Jwt,
            expires_at_unix_secs: None,
        })
    }
}

/// Reads an arbitrary bounded secret/token file under an explicit list of allowed root directories
/// without traversing symlinks below any matched root.
pub fn read_jailed_file(
    path: &Path,
    allowed_roots: &[PathBuf],
) -> Result<Zeroizing<String>, WifError> {
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(WifError::Stage1(
            "file path must be normalized and absolute".to_owned(),
        ));
    }

    let matched = allowed_roots
        .iter()
        .filter(|root| {
            root.is_absolute() && !root.components().any(|c| matches!(c, Component::ParentDir))
        })
        .find_map(|root| {
            path.strip_prefix(root)
                .ok()
                .filter(|rel| !rel.as_os_str().is_empty())
                .map(|rel| (root.as_path(), rel))
        })
        .ok_or_else(|| {
            WifError::Stage1(format!(
                "file path `{}` is outside upstream_wif.allowed_file_roots",
                path.display()
            ))
        })?;

    read_beneath_root_confined(matched.0, matched.1)
}

/// Reads an existing platform credential/CA file (outside `allowed_file_roots`, such as
/// in-cluster `/var/run/secrets/kubernetes.io/serviceaccount/token` or `ca.crt`) with
/// confined symlink resolution inside its parent mount directory and 64 KiB read cap.
pub(crate) fn read_bounded_platform_file(path: &Path) -> Result<Zeroizing<Vec<u8>>, WifError> {
    let parent = path.parent().ok_or_else(|| {
        WifError::Stage1(format!("platform path `{}` has no parent", path.display()))
    })?;
    let file_name = path.file_name().ok_or_else(|| {
        WifError::Stage1(format!(
            "platform path `{}` has no filename",
            path.display()
        ))
    })?;
    read_bytes_beneath_root_confined(parent, Path::new(file_name))
}

fn read_jailed_file_utf8(bytes: Zeroizing<Vec<u8>>) -> Result<Zeroizing<String>, WifError> {
    let s = String::from_utf8(bytes.to_vec())
        .map_err(|_| WifError::Stage1("subject token file is not valid UTF-8".to_owned()))?;
    Ok(Zeroizing::new(s))
}

fn read_beneath_root_confined(root: &Path, relative: &Path) -> Result<Zeroizing<String>, WifError> {
    let bytes = read_bytes_beneath_root_confined(root, relative)?;
    read_jailed_file_utf8(bytes)
}

fn resolve_confined_symlink_target(
    root: &Path,
    dir_segments: &[OsString],
    target: &Path,
    remaining: &[OsString],
) -> Result<Vec<OsString>, WifError> {
    let mut resolved: Vec<OsString> = if target.is_absolute() {
        let Ok(stripped) = target.strip_prefix(root) else {
            return Err(WifError::Stage1(format!(
                "refusing symlink resolving outside allowed root `{}`",
                root.display()
            )));
        };
        if stripped.as_os_str().is_empty() {
            return Err(WifError::Stage1(
                "symlink resolved to root directory instead of file".to_owned(),
            ));
        }
        Vec::new()
    } else {
        dir_segments.to_vec()
    };

    let target_rel = if target.is_absolute() {
        target
            .strip_prefix(root)
            .map_err(|_| WifError::Stage1("symlink escaped allowed root".to_owned()))?
    } else {
        target
    };

    for comp in target_rel.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if resolved.pop().is_none() {
                    return Err(WifError::Stage1(
                        "refusing relative symlink escaping allowed root".to_owned(),
                    ));
                }
            }
            Component::Normal(seg) => {
                resolved.push(seg.to_os_string());
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(WifError::Stage1(
                    "disallowed symlink target component".to_owned(),
                ));
            }
        }
    }
    resolved.extend(remaining.iter().cloned());
    if resolved.is_empty() || resolved.len() > MAX_WALK_COMPONENTS {
        return Err(WifError::Stage1(
            "symlink resolution produced empty or excessively deep path".to_owned(),
        ));
    }
    Ok(resolved)
}

#[cfg(unix)]
fn read_bytes_beneath_root_confined(
    root: &Path,
    relative: &Path,
) -> Result<Zeroizing<Vec<u8>>, WifError> {
    use rustix::fs::{Mode, OFlags, openat, readlinkat};
    use std::io::Read as _;
    use std::os::fd::OwnedFd;

    let root_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let jail_fd: OwnedFd =
        openat(rustix::fs::CWD, root, root_flags, Mode::empty()).map_err(|e| {
            WifError::Stage1(format!(
                "failed opening directory `{}`: {e}",
                root.display()
            ))
        })?;

    let mut pending: Vec<OsString> = relative
        .components()
        .map(|comp| match comp {
            Component::Normal(seg) => Ok(seg.to_os_string()),
            _ => Err(WifError::Stage1(
                "relative path contains disallowed non-normal component".to_owned(),
            )),
        })
        .collect::<Result<_, _>>()?;
    if pending.is_empty() {
        return Err(WifError::Stage1(
            "relative file path must name a file".to_owned(),
        ));
    }

    let mut hops = 0usize;
    let opened_file: OwnedFd = 'walk: loop {
        let mut dir_fd: Option<OwnedFd> = None;
        let mut walked_dirs: Vec<OsString> = Vec::with_capacity(pending.len());
        let last_idx = pending.len().saturating_sub(1);
        for idx in 0..pending.len() {
            let segment = &pending[idx];
            let is_last = idx == last_idx;
            let base_fd = dir_fd.as_ref().unwrap_or(&jail_fd);
            let mut flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
            if !is_last {
                flags |= OFlags::DIRECTORY;
            }
            match openat(base_fd, segment.as_os_str(), flags, Mode::empty()) {
                Ok(next_fd) => {
                    if is_last {
                        break 'walk next_fd;
                    }
                    walked_dirs.push(segment.clone());
                    dir_fd = Some(next_fd);
                }
                Err(err) if err == rustix::io::Errno::LOOP || err == rustix::io::Errno::NOTDIR => {
                    let link_target = readlinkat(base_fd, segment.as_os_str(), Vec::new())
                        .map_err(|_| {
                            WifError::Stage1(format!(
                                "failed opening path component `{}` cleanly: {err}",
                                segment.to_string_lossy()
                            ))
                        })?;
                    hops += 1;
                    if hops > MAX_CONFINED_SYMLINK_HOPS {
                        return Err(WifError::Stage1(
                            "too many confined symlink hops beneath root".to_owned(),
                        ));
                    }
                    let target_path = {
                        use std::os::unix::ffi::OsStringExt as _;
                        PathBuf::from(std::ffi::OsString::from_vec(link_target.into_bytes()))
                    };
                    pending = resolve_confined_symlink_target(
                        root,
                        &walked_dirs,
                        &target_path,
                        &pending[idx + 1..],
                    )?;
                    continue 'walk;
                }
                Err(err) => {
                    return Err(WifError::Stage1(format!(
                        "failed opening path component `{}` cleanly: {err}",
                        segment.to_string_lossy()
                    )));
                }
            }
        }
        return Err(WifError::Stage1(
            "relative file path walk terminated unexpectedly".to_owned(),
        ));
    };

    let mut file = std::fs::File::from(opened_file);
    let metadata = file
        .metadata()
        .map_err(|e| WifError::Stage1(format!("failed reading file metadata: {e}")))?;
    if !metadata.is_file() {
        return Err(WifError::Stage1(
            "subject token path must refer to a regular file".to_owned(),
        ));
    }
    let mut buf = Zeroizing::new(Vec::new());
    (&mut file)
        .take((MAX_WIF_TOKEN_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| WifError::Stage1(format!("failed reading subject token file: {e}")))?;
    if buf.len() > MAX_WIF_TOKEN_BYTES {
        return Err(WifError::Stage1(
            "subject token file exceeds 64 KiB cap".to_owned(),
        ));
    }
    Ok(buf)
}

#[cfg(not(unix))]
fn read_bytes_beneath_root_confined(
    root: &Path,
    relative: &Path,
) -> Result<Zeroizing<Vec<u8>>, WifError> {
    use std::io::Read as _;

    if !std::fs::metadata(root)
        .map_err(|e| WifError::Stage1(format!("failed checking root `{}`: {e}", root.display())))?
        .is_dir()
    {
        return Err(WifError::Stage1(
            "allowed root must be a directory".to_owned(),
        ));
    }
    let mut pending: Vec<OsString> = relative
        .components()
        .map(|comp| match comp {
            Component::Normal(seg) => Ok(seg.to_os_string()),
            _ => Err(WifError::Stage1(
                "relative path contains disallowed non-normal component".to_owned(),
            )),
        })
        .collect::<Result<_, _>>()?;
    if pending.is_empty() {
        return Err(WifError::Stage1(
            "relative file path must name a file".to_owned(),
        ));
    }
    let mut hops = 0usize;
    let final_path = 'walk: loop {
        let mut current = root.to_path_buf();
        let mut walked_dirs: Vec<OsString> = Vec::with_capacity(pending.len());
        let last_idx = pending.len().saturating_sub(1);
        for (idx, segment) in pending.iter().enumerate() {
            current.push(segment);
            let meta = std::fs::symlink_metadata(&current).map_err(|e| {
                WifError::Stage1(format!("failed inspecting `{}`: {e}", current.display()))
            })?;
            if meta.file_type().is_symlink() {
                hops += 1;
                if hops > MAX_CONFINED_SYMLINK_HOPS {
                    return Err(WifError::Stage1(
                        "too many confined symlink hops beneath root".to_owned(),
                    ));
                }
                let target = std::fs::read_link(&current).map_err(|e| {
                    WifError::Stage1(format!(
                        "failed reading symlink `{}`: {e}",
                        current.display()
                    ))
                })?;
                pending = resolve_confined_symlink_target(
                    root,
                    &walked_dirs,
                    &target,
                    &pending[idx + 1..],
                )?;
                continue 'walk;
            }
            if idx < last_idx {
                if !meta.is_dir() {
                    return Err(WifError::Stage1(
                        "intermediate path is not a directory".to_owned(),
                    ));
                }
                walked_dirs.push(segment.clone());
            } else {
                break 'walk current;
            }
        }
        return Err(WifError::Stage1(
            "relative file path walk terminated unexpectedly".to_owned(),
        ));
    };

    let mut file = std::fs::File::open(&final_path)
        .map_err(|e| WifError::Stage1(format!("failed opening `{}`: {e}", final_path.display())))?;
    let meta = file
        .metadata()
        .map_err(|e| WifError::Stage1(format!("failed reading file metadata: {e}")))?;
    if !meta.is_file() {
        return Err(WifError::Stage1(
            "subject token path must refer to a regular file".to_owned(),
        ));
    }
    let mut buf = Zeroizing::new(Vec::new());
    (&mut file)
        .take((MAX_WIF_TOKEN_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| WifError::Stage1(format!("failed reading subject token file: {e}")))?;
    if buf.len() > MAX_WIF_TOKEN_BYTES {
        return Err(WifError::Stage1(
            "subject token file exceeds 64 KiB cap".to_owned(),
        ));
    }
    Ok(buf)
}
