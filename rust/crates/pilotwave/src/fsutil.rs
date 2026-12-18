//! Cross-platform filesystem helpers shared by the wave binaries.
//!
//! The Unix model (POSIX modes, `rename(2)` replacing the destination,
//! case-sensitive paths, symlinks only) does not carry over verbatim to
//! Windows: there are no modes (the parent directory ACL applies), `rename`
//! refuses to replace an existing destination, paths are case-insensitive,
//! and junctions are reparse points that `FileType::is_symlink` does not
//! report. Everything that differs is centralized here so the workers keep
//! one policy on both platforms.

use std::path::Path;

/// Atomically replace `dest` with `src` (both on the same volume).
///
/// Unix: `rename(2)` already replaces the destination atomically.
/// Windows: `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)`
/// because `std::fs::rename` fails when `dest` exists.
pub fn rename_replace(src: &Path, dest: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::rename(src, dest)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        };

        fn wide(path: &Path) -> Vec<u16> {
            path.as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        }
        let from = wide(src);
        let to = wide(dest);
        // SAFETY: both buffers are NUL-terminated and outlive the call.
        let ok = unsafe {
            MoveFileExW(
                from.as_ptr(),
                to.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok != 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
}

/// `true` when `candidate` is `root` or lives under it.
///
/// Unix: component-wise `Path::starts_with` (case-sensitive).
/// Windows: case-insensitive component comparison, because the filesystem
/// is case-insensitive and `Path::starts_with` compares the components
/// after the prefix byte-for-byte.
pub fn path_within(candidate: &Path, root: &Path) -> bool {
    #[cfg(unix)]
    {
        candidate.starts_with(root)
    }
    #[cfg(windows)]
    {
        fn normalized(path: &Path) -> Vec<String> {
            path.components()
                .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
                .collect()
        }
        let candidate = normalized(candidate);
        let root = normalized(root);
        !root.is_empty() && candidate.len() >= root.len() && candidate[..root.len()] == root[..]
    }
}

/// `true` when two paths name the same location.
///
/// Case-insensitive on Windows (and trailing separators are ignored by the
/// component comparison), exact on Unix.
pub fn paths_eq(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        a == b
    }
    #[cfg(windows)]
    {
        let normalized = |path: &Path| {
            path.components()
                .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
                .collect::<Vec<_>>()
        };
        normalized(a) == normalized(b)
    }
}

/// `true` for a symlink (Unix) or any reparse point (Windows: symlink or
/// junction). Junctions are directory reparse points that
/// `FileType::is_symlink` does not report, so the attribute is checked.
pub fn is_link_like(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        meta.file_type().is_symlink()
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
}

/// `true` for a Windows reserved device name (`CON`, `NUL`, `COM1`, ...).
///
/// Device names are reserved in every directory and with any extension
/// (`CON`, `con.txt`, `NUL.tar.gz`), so the stem before the first dot is
/// compared case-insensitively. Always `false` off Windows (plain files).
pub fn is_reserved_name(name: &str) -> bool {
    #[cfg(not(windows))]
    {
        let _ = name;
        false
    }
    #[cfg(windows)]
    {
        const RESERVED: [&str; 22] = [
            "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
            "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
        ];
        let stem = name
            .split('.')
            .next()
            .unwrap_or(name)
            .trim_end_matches([' ', '.'])
            .to_ascii_uppercase();
        RESERVED.contains(&stem.as_str()) || stem == "CONIN$" || stem == "CONOUT$"
    }
}

/// First Windows-unsafe component of `path`, with a human reason.
///
/// Rejects reserved device names, components with a trailing dot/space
/// (Win32 silently strips them, so two different paths would alias) and
/// `:` inside a name (alternate data streams). `None` off Windows or when
/// every component is safe.
pub fn windows_unsafe_component(path: &Path) -> Option<String> {
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
    #[cfg(windows)]
    {
        use std::path::Component;
        for component in path.components() {
            let Component::Normal(raw) = component else {
                continue;
            };
            let name = raw.to_string_lossy();
            if is_reserved_name(&name) {
                return Some(format!("reserved device name: {name}"));
            }
            if name.ends_with('.') || name.ends_with(' ') {
                return Some(format!("component with trailing dot/space: {name:?}"));
            }
            if name.contains(':') {
                return Some(format!(
                    "alternate data stream separator in component: {name:?}"
                ));
            }
        }
        None
    }
}

/// `true` for a system location that must never be a root or an output.
///
/// Unix: `/proc`, `/sys`, `/dev` and `/etc` (devices, kernel state, config).
/// Windows: the device namespace and `%SystemRoot%` (system binaries and the
/// SAM hive), the equivalent of the Unix denials. `path` should already be
/// canonical.
pub fn is_denied_system_path(path: &Path) -> bool {
    #[cfg(unix)]
    {
        ["/proc", "/sys", "/dev", "/etc"]
            .iter()
            .any(|prefix| path.starts_with(*prefix))
    }
    #[cfg(windows)]
    {
        use std::path::Component;
        // Only real filesystem prefixes are file paths; `\\?\GLOBALROOT` or
        // `\\.\NUL` are device namespace.
        let disk_like = matches!(
            path.components().next(),
            Some(Component::Prefix(prefix))
                if matches!(
                    prefix.kind(),
                    std::path::Prefix::Disk(_)
                        | std::path::Prefix::UNC(_, _)
                        | std::path::Prefix::VerbatimDisk(_)
                        | std::path::Prefix::VerbatimUNC(_, _)
                )
        );
        if !disk_like {
            return true;
        }
        match std::env::var_os("SystemRoot").map(std::path::PathBuf::from) {
            Some(root) => match std::fs::canonicalize(&root) {
                Ok(root) => path_within(path, &root),
                Err(_) => false,
            },
            None => false,
        }
    }
}

/// `true` when `path` exists, also trying the `.exe` suffix on Windows when
/// the configured name has no extension (`Command::new` resolves `obscura`
/// through `PATH`/`PATHEXT`, a bare `Path::exists` does not).
///
/// Unix keeps the old check exactly (`Path::exists`): no `PATH` lookup.
pub fn executable_exists(path: &Path) -> bool {
    if path.exists() {
        return true;
    }
    #[cfg(windows)]
    {
        if path.extension().is_none() {
            if path.with_extension("exe").exists() {
                return true;
            }
            // Bare name: mirror CreateProcess's PATH search for `.exe`.
            if !path.is_absolute()
                && path.components().count() == 1
                && let Some(paths) = std::env::var_os("PATH")
            {
                return std::env::split_paths(&paths)
                    .any(|dir| dir.join(path).with_extension("exe").exists());
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tempdir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("pw-fs-{}-{tag}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn rename_replace_sobrescribe_destino_existente() {
        let dir = tempdir("rename");
        let src = dir.join("nuevo.tmp");
        let dest = dir.join("destino.bin");
        std::fs::write(&src, b"nuevo").unwrap();
        std::fs::write(&dest, b"viejo").unwrap();
        rename_replace(&src, &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"nuevo");
        assert!(!src.exists(), "el origen se consume en el rename");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rename_replace_sin_destino_previo() {
        let dir = tempdir("rename-new");
        let src = dir.join("a.tmp");
        let dest = dir.join("b.bin");
        std::fs::write(&src, b"x").unwrap();
        rename_replace(&src, &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"x");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn path_within_respeta_componentes() {
        let root = Path::new("/srv/out");
        assert!(path_within(Path::new("/srv/out"), root));
        assert!(path_within(Path::new("/srv/out/a.png"), root));
        // Un prefijo de texto no cuenta como componente.
        assert!(!path_within(Path::new("/srv/outside/a.png"), root));
        assert!(!path_within(Path::new("/srv"), root));
    }

    #[cfg(windows)]
    #[test]
    fn path_within_ignora_mayusculas_en_windows() {
        let root = Path::new(r"C:\Users\Dev\OUT");
        assert!(path_within(Path::new(r"c:\users\dev\out\a.png"), root));
        assert!(path_within(Path::new(r"C:\USERS\DEV\OUT"), root));
        assert!(!path_within(Path::new(r"C:\Users\Dev\outside"), root));
    }

    #[test]
    fn paths_eq_sigue_la_plataforma() {
        assert!(paths_eq(Path::new("/a/b"), Path::new("/a/b")));
        #[cfg(unix)]
        assert!(!paths_eq(Path::new("/a/b"), Path::new("/a/B")));
        #[cfg(windows)]
        {
            // The filesystem is case-insensitive there.
            assert!(paths_eq(Path::new("/a/b"), Path::new("/A/B")));
            assert!(paths_eq(Path::new(r"C:\A\b"), Path::new(r"c:\a\B")));
        }
    }

    #[test]
    fn is_reserved_name_solo_en_windows() {
        #[cfg(windows)]
        {
            for reserved in ["CON", "con.txt", "NUL", "nul.tar.gz", "COM1", "lpt9.log"] {
                assert!(is_reserved_name(reserved), "{reserved}");
            }
            for plain in ["console.txt", "com0", "file.png", "COM10"] {
                assert!(!is_reserved_name(plain), "{plain}");
            }
        }
        #[cfg(unix)]
        assert!(!is_reserved_name("CON"));
    }

    #[test]
    fn windows_unsafe_component_detecta_aliases() {
        #[cfg(windows)]
        {
            assert!(windows_unsafe_component(Path::new(r"C:\tmp\CON")).is_some());
            assert!(windows_unsafe_component(Path::new(r"C:\tmp\nul.png")).is_some());
            assert!(windows_unsafe_component(Path::new(r"C:\tmp\x.")).is_some());
            assert!(windows_unsafe_component(Path::new(r"C:\tmp\x ")).is_some());
            assert!(windows_unsafe_component(Path::new(r"C:\tmp\a.png:stream")).is_some());
            assert!(windows_unsafe_component(Path::new(r"C:\tmp\ok.png")).is_none());
        }
        #[cfg(unix)]
        assert!(windows_unsafe_component(Path::new("/tmp/CON")).is_none());
    }

    #[test]
    fn is_denied_system_path_por_plataforma() {
        #[cfg(unix)]
        {
            assert!(is_denied_system_path(Path::new("/etc")));
            assert!(is_denied_system_path(Path::new("/etc/passwd")));
            assert!(is_denied_system_path(Path::new("/dev/null")));
            assert!(!is_denied_system_path(Path::new("/etcetera/x")));
            assert!(!is_denied_system_path(Path::new("/srv/out")));
        }
        #[cfg(windows)]
        {
            let root = std::env::var_os("SystemRoot")
                .map(PathBuf::from)
                .expect("SystemRoot");
            let canon = std::fs::canonicalize(&root).unwrap();
            assert!(is_denied_system_path(&canon));
            assert!(is_denied_system_path(&canon.join("System32")));
            assert!(!is_denied_system_path(
                &std::fs::canonicalize(std::env::temp_dir()).unwrap()
            ));
        }
    }

    /// A junction is a directory reparse point: the attribute check in
    /// [`is_link_like`] must flag it (std also reports it as a symlink, but
    /// the raw attribute is the guarantee we rely on).
    #[cfg(windows)]
    #[test]
    fn junction_cuenta_como_link() {
        let target = tempdir("junction-target");
        let parent = tempdir("junction-parent");
        let link = parent.join("link");
        // `mklink /J` needs no privilege (unlike symlinks). Relative names
        // keep cmd's quoting simple.
        let status = std::process::Command::new("cmd")
            .current_dir(&parent)
            .args(["/C", "mklink", "/J", "link"])
            .arg(&target)
            .status();
        if !matches!(status, Ok(status) if status.success()) {
            // No cmd.exe in this environment: nothing to assert.
            return;
        }
        let meta = std::fs::symlink_metadata(&link).unwrap();
        assert!(is_link_like(&meta), "un junction debe contar como link");
        std::fs::remove_dir(&link).unwrap();
        std::fs::remove_dir_all(&target).unwrap();
        std::fs::remove_dir_all(&parent).unwrap();
    }

    #[test]
    fn executable_exists_resuelve_exe_solo_en_windows() {
        let dir = tempdir("exe");
        let exe = dir.join("bin.exe");
        std::fs::write(&exe, b"").unwrap();
        let bare = dir.join("bin");
        #[cfg(windows)]
        assert!(executable_exists(&bare));
        #[cfg(unix)]
        {
            // Sin extensión no hay magia PATHEXT.
            assert!(!executable_exists(&bare));
            std::fs::write(&bare, b"").unwrap();
            assert!(executable_exists(&bare));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
