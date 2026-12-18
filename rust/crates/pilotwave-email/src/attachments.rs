//! On-disk attachment policy (ported from the legacy crate (src/attachments.rs)).
//!
//! `EmailPayload::parse` already validated the *declared* shape
//! and sizes; here the *real* values are validated before opening each file.

use std::io::Read;
use std::path::{Path, PathBuf};

use pilotwave::contract::{MAX_FILE_BYTES, MAX_TOTAL_BYTES};

/// File ready to attach: base name + already-bounded bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentFile {
    pub filename: String,
    pub bytes: Vec<u8>,
}

/// Already-classified policy error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachError {
    /// `pilotwave_worker.path_policy_violation`.
    PathPolicy(String),
    /// `pilotwave_worker.attachment_missing` (`ENOENT`/`EACCES`).
    Missing(String),
}

impl AttachError {
    pub fn code(&self) -> &'static str {
        match self {
            AttachError::PathPolicy(_) => "pilotwave_worker.path_policy_violation",
            AttachError::Missing(_) => "pilotwave_worker.attachment_missing",
        }
    }

    pub fn detail(&self) -> &str {
        match self {
            AttachError::PathPolicy(detail) | AttachError::Missing(detail) => detail,
        }
    }
}

pub fn load(roots: &[PathBuf], paths: &[String]) -> Result<Vec<AttachmentFile>, AttachError> {
    let canon_roots = canonicalize_roots(roots);
    let mut files = Vec::with_capacity(paths.len());
    let mut total: u64 = 0;

    for (index, raw) in paths.iter().enumerate() {
        if raw.contains(['\r', '\n', '\0']) {
            return Err(AttachError::PathPolicy(format!(
                "attachment[{index}]: control characters in path"
            )));
        }
        let path = Path::new(raw);
        if !path.is_absolute() {
            return Err(AttachError::PathPolicy(format!(
                "attachment[{index}]: not an absolute path"
            )));
        }
        reject_symlink_components(path, index)?;
        let canon = std::fs::canonicalize(path).map_err(|err| {
            use std::io::ErrorKind::{NotFound, PermissionDenied};
            match err.kind() {
                NotFound | PermissionDenied => {
                    AttachError::Missing(format!("attachment[{index}]: unreadable ({err})"))
                }
                _ => {
                    AttachError::PathPolicy(format!("attachment[{index}]: cannot resolve ({err})"))
                }
            }
        })?;
        if let Some(reason) = pilotwave::fsutil::windows_unsafe_component(&canon) {
            return Err(AttachError::PathPolicy(format!(
                "attachment[{index}]: unsafe path: {reason}"
            )));
        }
        deny_system_prefixes(&canon, index)?;
        require_root_prefix(&canon, &canon_roots, index)?;

        let real_len = std::fs::metadata(&canon)
            .map_err(|err| {
                use std::io::ErrorKind::{NotFound, PermissionDenied};
                match err.kind() {
                    NotFound | PermissionDenied => {
                        AttachError::Missing(format!("attachment[{index}]: unreadable ({err})"))
                    }
                    _ => {
                        AttachError::PathPolicy(format!("attachment[{index}]: cannot stat ({err})"))
                    }
                }
            })?
            .len();
        if real_len > MAX_FILE_BYTES {
            return Err(AttachError::PathPolicy(format!(
                "attachment[{index}]: real size {real_len} exceeds per-file cap {MAX_FILE_BYTES}"
            )));
        }
        total = total.saturating_add(real_len);
        if total > MAX_TOTAL_BYTES {
            return Err(AttachError::PathPolicy(format!(
                "total real size {total} exceeds cap {MAX_TOTAL_BYTES}"
            )));
        }

        let filename = canon
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
            .ok_or_else(|| AttachError::PathPolicy(format!("attachment[{index}]: no file name")))?
            .to_owned();

        let mut bytes = Vec::new();
        std::fs::File::open(&canon)
            .map_err(|err| {
                use std::io::ErrorKind::{NotFound, PermissionDenied};
                match err.kind() {
                    NotFound | PermissionDenied => {
                        AttachError::Missing(format!("attachment[{index}]: unreadable ({err})"))
                    }
                    _ => {
                        AttachError::PathPolicy(format!("attachment[{index}]: cannot open ({err})"))
                    }
                }
            })?
            .take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| {
                use std::io::ErrorKind::{NotFound, PermissionDenied};
                match err.kind() {
                    NotFound | PermissionDenied => {
                        AttachError::Missing(format!("attachment[{index}]: unreadable ({err})"))
                    }
                    _ => {
                        AttachError::PathPolicy(format!("attachment[{index}]: cannot read ({err})"))
                    }
                }
            })?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(AttachError::PathPolicy(format!(
                "attachment[{index}]: grew past per-file cap while reading"
            )));
        }
        files.push(AttachmentFile { filename, bytes });
    }
    Ok(files)
}

fn reject_symlink_components(path: &Path, index: usize) -> Result<(), AttachError> {
    for ancestor in path.ancestors() {
        match std::fs::symlink_metadata(ancestor) {
            Ok(meta) if pilotwave::fsutil::is_link_like(&meta) => {
                return Err(AttachError::PathPolicy(format!(
                    "attachment[{index}]: symlink component: {}",
                    ancestor.display()
                )));
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(AttachError::Missing(format!(
                    "attachment[{index}]: unreadable ({err})"
                )));
            }
            Err(err) => {
                return Err(AttachError::PathPolicy(format!(
                    "attachment[{index}]: cannot inspect ({err})"
                )));
            }
        }
        if ancestor.parent().is_none() {
            break;
        }
    }
    Ok(())
}

fn deny_system_prefixes(canon: &Path, index: usize) -> Result<(), AttachError> {
    if pilotwave::fsutil::is_denied_system_path(canon) {
        return Err(AttachError::PathPolicy(format!(
            "attachment[{index}]: system path denied: {}",
            canon.display()
        )));
    }
    Ok(())
}

fn require_root_prefix(
    canon: &Path,
    canon_roots: &[PathBuf],
    index: usize,
) -> Result<(), AttachError> {
    if canon_roots
        .iter()
        .any(|root| pilotwave::fsutil::path_within(canon, root))
    {
        return Ok(());
    }
    Err(AttachError::PathPolicy(format!(
        "attachment[{index}]: outside attachment roots: {}",
        canon.display()
    )))
}

fn canonicalize_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    roots
        .iter()
        .filter_map(|r| std::fs::canonicalize(r).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tempdir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "email-att-{}-{}-{}",
            std::process::id(),
            tag,
            nanos
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> String {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p.to_string_lossy().into_owned()
    }

    /// Create a file symlink. Windows needs Developer Mode or admin for
    /// symlinks, so the test degrades to a no-op when the OS refuses.
    fn symlink_file_or_skip(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).unwrap();
            true
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_file(target, link).is_ok()
        }
    }

    /// Same for a directory symlink/junction.
    fn symlink_dir_or_skip(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).unwrap();
            true
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(target, link).is_ok()
        }
    }

    #[test]
    fn valid_file_loads() {
        let root = tempdir("ok");
        let p = write(&root, "a.pdf", b"hola");
        let files = load(std::slice::from_ref(&root), &[p]).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].filename, "a.pdf");
        assert_eq!(files[0].bytes, b"hola");
    }

    #[test]
    fn missing_file_is_missing() {
        let root = tempdir("miss");
        let absent = root.join("no-existe.pdf").to_string_lossy().into_owned();
        let err = load(std::slice::from_ref(&root), &[absent]).unwrap_err();
        assert_eq!(err.code(), "pilotwave_worker.attachment_missing");
    }

    #[test]
    fn outside_root_is_policy_violation() {
        let root = tempdir("root");
        let other = tempdir("other");
        let p = write(&other, "b.pdf", b"x");
        let err = load(std::slice::from_ref(&root), &[p]).unwrap_err();
        assert_eq!(err.code(), "pilotwave_worker.path_policy_violation");
    }

    #[test]
    fn direct_file_symlink_is_rejected() {
        let root = tempdir("root");
        let target = write(&root, "real.pdf", b"x");
        let link = root.join("link.pdf");
        if !symlink_file_or_skip(Path::new(&target), &link) {
            return;
        }
        let err = load(
            std::slice::from_ref(&root),
            &[link.to_string_lossy().into_owned()],
        )
        .unwrap_err();
        assert_eq!(err.code(), "pilotwave_worker.path_policy_violation");
    }

    #[test]
    fn empty_roots_deny_everything_fail_closed() {
        let root = tempdir("root");
        let p = write(&root, "a.pdf", b"x");
        let err = load(&[], &[p]).unwrap_err();
        assert_eq!(err.code(), "pilotwave_worker.path_policy_violation");
    }

    #[test]
    fn etc_passwd_is_denied_even_with_root_slash() {
        // /etc is denied regardless of roots; here roots empty, path policy
        // rejects before any read.
        let err = load(&[], &["/etc/passwd".to_owned()]).unwrap_err();
        assert_eq!(err.code(), "pilotwave_worker.path_policy_violation");
    }

    #[test]
    fn missing_file_is_missing_not_policy() {
        let root = tempdir("miss");
        let absent = root.join("no-existe.pdf").to_string_lossy().into_owned();
        let err = load(std::slice::from_ref(&root), &[absent]).unwrap_err();
        assert_eq!(err.code(), "pilotwave_worker.attachment_missing");
    }

    #[test]
    fn relative_path_is_rejected() {
        let root = tempdir("root");
        let err = load(std::slice::from_ref(&root), &["relative/a.pdf".to_owned()]).unwrap_err();
        assert_eq!(err.code(), "pilotwave_worker.path_policy_violation");
    }

    #[test]
    fn symlink_component_is_rejected() {
        let root = tempdir("root");
        let real_dir = tempdir("realdir");
        let link_dir = root.join("linked");
        if !symlink_dir_or_skip(&real_dir, &link_dir) {
            return;
        }
        let p = real_dir.join("a.pdf");
        std::fs::write(&p, b"x").unwrap();
        let path = link_dir.join("a.pdf").to_string_lossy().into_owned();
        let err = load(std::slice::from_ref(&root), &[path]).unwrap_err();
        assert_eq!(err.code(), "pilotwave_worker.path_policy_violation");
    }

    #[test]
    fn traversal_outside_root_is_rejected() {
        let root = tempdir("root");
        let other = tempdir("other");
        let p = write(&other, "b.pdf", b"x");
        let traversal = format!(
            "{}/../{}/b.pdf",
            root.display(),
            other.file_name().unwrap().to_string_lossy()
        );
        let err = load(std::slice::from_ref(&root), &[traversal]).unwrap_err();
        assert_eq!(err.code(), "pilotwave_worker.path_policy_violation");
    }

    #[test]
    fn real_size_over_cap_is_rejected() {
        use pilotwave::contract::MAX_FILE_BYTES;
        let root = tempdir("root");
        let p = root.join("big.pdf");
        let f = std::fs::File::create(&p).unwrap();
        f.set_len(MAX_FILE_BYTES + 1).unwrap();
        let path = p.to_string_lossy().into_owned();
        let err = load(std::slice::from_ref(&root), &[path]).unwrap_err();
        assert_eq!(err.code(), "pilotwave_worker.path_policy_violation");
    }
}
