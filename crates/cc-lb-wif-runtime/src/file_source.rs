use std::path::{Component, Path, PathBuf};

use async_trait::async_trait;
use cc_lb_wif::{
    MAX_WIF_TOKEN_BYTES, SubjectToken, SubjectTokenKind, SubjectTokenProvider, WifError,
};
use zeroize::Zeroizing;

/// Stage 1 provider reading a projected token or OIDC JWT from a jailed filesystem root.
///
/// Enforces:
/// - Path must lie inside one of the configured `allowed_roots`.
/// - No `..` parent traversal segments.
/// - Every path component beneath the root directory is opened with `O_NOFOLLOW | O_CLOEXEC`
///   on Unix (or checked against symlinks component-by-component on non-Unix).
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

    read_beneath_root_no_symlinks(matched.0, matched.1)
}

/// Reads an existing platform credential/CA file (outside `allowed_file_roots`, such as
/// in-cluster `/var/run/secrets/kubernetes.io/serviceaccount/token` or `ca.crt`) with
/// bounded size and zero symlink traversal on the final filename.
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
    read_bytes_beneath_root(parent, Path::new(file_name), false)
}

fn read_jailed_file_utf8(bytes: Zeroizing<Vec<u8>>) -> Result<Zeroizing<String>, WifError> {
    let s = String::from_utf8(bytes.to_vec())
        .map_err(|_| WifError::Stage1("subject token file is not valid UTF-8".to_owned()))?;
    Ok(Zeroizing::new(s))
}

fn read_beneath_root_no_symlinks(
    root: &Path,
    relative: &Path,
) -> Result<Zeroizing<String>, WifError> {
    let bytes = read_bytes_beneath_root(root, relative, true)?;
    read_jailed_file_utf8(bytes)
}

#[cfg(unix)]
fn read_bytes_beneath_root(
    root: &Path,
    relative: &Path,
    enforce_root_nofollow: bool,
) -> Result<Zeroizing<Vec<u8>>, WifError> {
    use rustix::fs::{Mode, OFlags, openat};
    use std::io::Read as _;
    use std::os::fd::OwnedFd;

    let root_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let mut dir_fd: OwnedFd =
        openat(rustix::fs::CWD, root, root_flags, Mode::empty()).map_err(|e| {
            WifError::Stage1(format!(
                "failed opening directory `{}`: {e}",
                root.display()
            ))
        })?;

    let components: Vec<Component<'_>> = relative.components().collect();
    if components.is_empty() {
        return Err(WifError::Stage1(
            "relative file path must name a file".to_owned(),
        ));
    }
    let last_idx = components.len().saturating_sub(1);
    for (idx, comp) in components.into_iter().enumerate() {
        let Component::Normal(segment) = comp else {
            return Err(WifError::Stage1(
                "relative path contains disallowed non-normal component".to_owned(),
            ));
        };
        let is_last = idx == last_idx;
        let mut flags = OFlags::RDONLY | OFlags::CLOEXEC;
        if enforce_root_nofollow || is_last {
            flags |= OFlags::NOFOLLOW;
        }
        if !is_last {
            flags |= OFlags::DIRECTORY;
        }
        let next_fd = openat(&dir_fd, segment, flags, Mode::empty()).map_err(|e| {
            WifError::Stage1(format!(
                "failed opening path component `{}` cleanly (symlinks rejected): {e}",
                segment.to_string_lossy()
            ))
        })?;
        dir_fd = next_fd;
    }

    let mut file = std::fs::File::from(dir_fd);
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
fn read_bytes_beneath_root(
    root: &Path,
    relative: &Path,
    enforce_component_nofollow: bool,
) -> Result<Zeroizing<Vec<u8>>, WifError> {
    use std::io::Read as _;

    let mut current = root.to_path_buf();
    if !std::fs::metadata(&current)
        .map_err(|e| {
            WifError::Stage1(format!("failed checking root `{}`: {e}", current.display()))
        })?
        .is_dir()
    {
        return Err(WifError::Stage1(
            "allowed root must be a directory".to_owned(),
        ));
    }
    let components: Vec<Component<'_>> = relative.components().collect();
    if components.is_empty() {
        return Err(WifError::Stage1(
            "relative file path must name a file".to_owned(),
        ));
    }
    let last_idx = components.len().saturating_sub(1);
    for (idx, comp) in components.into_iter().enumerate() {
        let Component::Normal(segment) = comp else {
            return Err(WifError::Stage1(
                "relative path contains disallowed non-normal component".to_owned(),
            ));
        };
        current.push(segment);
        let meta = std::fs::symlink_metadata(&current).map_err(|e| {
            WifError::Stage1(format!("failed inspecting `{}`: {e}", current.display()))
        })?;
        if (enforce_component_nofollow || idx == last_idx) && meta.file_type().is_symlink() {
            return Err(WifError::Stage1(format!(
                "refusing symlink at `{}`",
                current.display()
            )));
        }
        if idx < last_idx && !meta.is_dir() {
            return Err(WifError::Stage1(
                "intermediate path is not a directory".to_owned(),
            ));
        }
    }
    let mut file = std::fs::File::open(&current)
        .map_err(|e| WifError::Stage1(format!("failed opening `{}`: {e}", current.display())))?;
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
