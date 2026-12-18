//! Obscura subprocess boundary (ADR-005 §3.4).

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use pilotwave::tokio::io::AsyncReadExt;

/// Pixel viewport for one render.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
}

/// Subprocess renderer handle.
#[derive(Debug, Clone)]
pub struct ObscuraRenderer {
    binary: PathBuf,
}

impl ObscuraRenderer {
    /// Build a renderer around a resolved binary path.
    pub fn new(binary: PathBuf) -> Self {
        Self { binary }
    }

    /// Path to the external binary.
    pub fn binary(&self) -> &Path {
        &self.binary
    }

    /// Render `html` to PNG bytes (default settle 1s).
    pub async fn render_png(
        &self,
        html: &str,
        viewport: Viewport,
        temp_dir: &Path,
        timeout: Duration,
    ) -> Result<Vec<u8>, ObscuraError> {
        self.render_png_with_wait(html, viewport, temp_dir, timeout, 1000)
            .await
    }

    /// Render `html` to PNG bytes with explicit wait_ms.
    pub async fn render_png_with_wait(
        &self,
        html: &str,
        viewport: Viewport,
        temp_dir: &Path,
        timeout: Duration,
        wait_ms: u64,
    ) -> Result<Vec<u8>, ObscuraError> {
        // Validate binary.
        if !pilotwave::fsutil::executable_exists(&self.binary) {
            return Err(ObscuraError::MissingBinary(self.binary.clone()));
        }

        let _ = std::fs::create_dir_all(temp_dir);
        // best-effort restrictive perms
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(temp_dir, std::fs::Permissions::from_mode(0o700));
        }

        let input_html = temp_dir.join("input.html");
        std::fs::write(&input_html, html).map_err(|e| ObscuraError::Failed {
            code: "",
            detail: format!("write temp html: {e}"),
        })?;
        let screenshot = temp_dir.join("screenshot.png");
        let _ = std::fs::remove_file(&screenshot);

        let url = file_url(&input_html);
        let wait_secs = wait_ms.div_ceil(1000).to_string();
        let timeout_secs = timeout.as_secs().to_string();

        let mut cmd = pilotwave::tokio::process::Command::new(&self.binary);
        cmd.arg("fetch")
            .arg(&url)
            .arg("--screenshot")
            .arg(&screenshot)
            .arg("--wait")
            .arg(&wait_secs)
            .arg("--timeout")
            .arg(&timeout_secs)
            .arg("--quiet")
            .current_dir(temp_dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());

        // Scrubbed environment.
        cmd.env_clear();
        if let Ok(path) = std::env::var("PATH") {
            cmd.env("PATH", path);
        }
        // Windows needs a few non-secret variables even after scrubbing:
        // `SystemRoot` for the loader and `TEMP`/`TMP` for scratch files.
        #[cfg(windows)]
        for key in ["SystemRoot", "TEMP", "TMP"] {
            if let Ok(value) = std::env::var(key) {
                cmd.env(key, value);
            }
        }
        cmd.env("OBSCURA_SHOT_W", viewport.width.to_string());
        cmd.env("OBSCURA_SHOT_H", viewport.height.to_string());

        // Process group for timeout kill.
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }
        cmd.kill_on_drop(true);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                if e.kind() == std::io::ErrorKind::NotFound {
                    return Err(ObscuraError::MissingBinary(self.binary.clone()));
                }
                return Err(ObscuraError::Failed {
                    code: "",
                    detail: format!("spawn obscura: {e}"),
                });
            }
        };

        // Windows: the render runs inside a Job Object so a timeout (or any
        // early return) kills the whole process tree, not only the direct
        // child. `None` when the OS refuses the assignment: `child.kill()`
        // still applies.
        #[cfg(windows)]
        let job = JobHandle::assign(&child);

        // Spawn a task that drains stderr into a bounded buffer (cap 4096)
        // concurrently with waiting for the child, so a child that never
        // closes stderr cannot stall us until the timeout.
        let stderr_task = child.stderr.take().map(|mut stderr| {
            pilotwave::tokio::spawn(async move {
                let mut stderr_buf = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    match stderr.read(&mut buf).await {
                        Ok(0) => break,
                        Ok(n) => {
                            if stderr_buf.len() < 4096 {
                                let take = (4096 - stderr_buf.len()).min(n);
                                stderr_buf.extend_from_slice(&buf[..take]);
                            }
                        }
                        Err(_) => break,
                    }
                }
                stderr_buf
            })
        });

        let stderr_join = async {
            match stderr_task {
                Some(handle) => handle.await.unwrap_or_default(),
                None => Vec::new(),
            }
        };

        let (status, stderr_buf) = match pilotwave::tokio::time::timeout(timeout, async {
            let (wait_res, stderr_buf) = pilotwave::tokio::join!(child.wait(), stderr_join);
            (wait_res, stderr_buf)
        })
        .await
        {
            Ok((Ok(s), stderr_buf)) => (s, stderr_buf),
            Ok((Err(e), _)) => {
                return Err(ObscuraError::Failed {
                    code: "",
                    detail: format!("wait obscura: {e}"),
                });
            }
            Err(_) => {
                // timeout: kill the whole tree (process group on Unix, Job
                // Object on Windows) before reaping the direct child.
                #[cfg(unix)]
                if let Some(pid) = child.id() {
                    unsafe {
                        unsafe extern "C" {
                            fn killpg(pgrp: i32, sig: i32) -> i32;
                        }
                        killpg(pid as i32, 9);
                    }
                }
                #[cfg(windows)]
                if let Some(job) = &job {
                    job.terminate();
                }
                let _ = child.kill().await;
                return Err(ObscuraError::Timeout);
            }
        };

        if !status.success() {
            let stderr = String::from_utf8_lossy(&stderr_buf);
            return Err(ObscuraError::Failed {
                code: "pilotwave_html.render_failed",
                detail: format!(
                    "obscura exited {}: {}",
                    status,
                    stderr.chars().take(2048).collect::<String>()
                ),
            });
        }

        let png = std::fs::read(&screenshot).map_err(|e| ObscuraError::Failed {
            code: "pilotwave_html.render_failed",
            detail: format!("obscura produced no screenshot: {e}"),
        })?;
        if !is_png(&png) {
            return Err(ObscuraError::Failed {
                code: "pilotwave_html.render_failed",
                detail: "obscura output is not a PNG".to_owned(),
            });
        }
        Ok(png)
    }
}

/// `file://` URL for a local path.
///
/// Unix: `file:///abs/path` (the path already starts with `/`).
/// Windows: `file:///C:/dir/input.html` with forward slashes; the naive
/// `file://C:\dir` form is not a valid URL.
fn file_url(path: &Path) -> String {
    #[cfg(unix)]
    {
        format!("file://{}", path.display())
    }
    #[cfg(windows)]
    {
        let mut slashed = path.to_string_lossy().replace('\\', "/");
        if !slashed.starts_with('/') {
            slashed.insert(0, '/');
        }
        format!("file://{slashed}")
    }
}

/// Windows Job Object that owns the render process tree.
///
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`: when the last handle closes
/// (success, error or timeout) every process still assigned to the job
/// dies, so a timeout cannot leave live children behind.
#[cfg(windows)]
struct JobHandle(windows_sys::Win32::Foundation::HANDLE);

// Win32 handles are process-wide values, not thread-affine: the job can be
// terminated or closed from any thread, so the render future stays `Send`.
#[cfg(windows)]
unsafe impl Send for JobHandle {}

#[cfg(windows)]
impl JobHandle {
    /// Create the job and assign `child` to it. `None` when the OS refuses
    /// (e.g. the worker itself already runs inside a non-breakaway job):
    /// the caller still has `child.kill()` as fallback.
    fn assign(child: &pilotwave::tokio::process::Child) -> Option<Self> {
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        }; // SAFETY: no security attributes and no name: a private job object.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return None;
        }
        let handle = JobHandle(job);
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `info` is a live struct and its size is passed exactly.
        let ok = unsafe {
            SetInformationJobObject(
                handle.0,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return None;
        }
        // `raw_handle` is `None` once the child has been reaped: nothing to
        // assign then.
        let raw = child.raw_handle()?;
        // SAFETY: both handles are valid for the duration of the call.
        let ok = unsafe { AssignProcessToJobObject(handle.0, raw) };
        if ok == 0 {
            return None;
        }
        Some(handle)
    }

    /// Kill every process in the job (timeout path).
    fn terminate(&self) {
        // SAFETY: the job handle is valid.
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1);
        }
    }
}

#[cfg(windows)]
impl Drop for JobHandle {
    fn drop(&mut self) {
        // KILL_ON_JOB_CLOSE: closing the last handle kills leftovers.
        // SAFETY: the handle is owned and closed exactly once.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// Obscura boundary failure.
#[derive(Debug)]
pub enum ObscuraError {
    /// Binary could not be found or is not executable.
    MissingBinary(PathBuf),

    /// Child exceeded the configured timeout and was terminated.
    Timeout,

    /// Child failed or produced invalid output.
    Failed { code: &'static str, detail: String },
}

impl fmt::Display for ObscuraError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingBinary(path) => write!(f, "obscura binary not found: {}", path.display()),
            Self::Timeout => write!(f, "obscura render timed out"),
            Self::Failed { code, detail } => write!(f, "{code}: {detail}"),
        }
    }
}

impl std::error::Error for ObscuraError {}

/// PNG magic bytes.
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

pub fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(PNG_MAGIC)
}

/// Is `bytes` a PNG (magic check)? (alias)
/// Validate `output_path` and return the canonical destination.
pub fn resolve_output_path(roots: &[PathBuf], raw: &str) -> Result<PathBuf, ObscuraError> {
    let policy = |detail: String| ObscuraError::Failed {
        code: "pilotwave_html.output_policy_violation",
        detail,
    };
    if raw.contains(['\r', '\n', '\0']) {
        return Err(policy("control characters in output_path".to_owned()));
    }
    let path = Path::new(raw);
    if !path.is_absolute() {
        return Err(policy("output_path not absolute".to_owned()));
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| policy("output_path has no file name".to_owned()))?;
    let parent = path
        .parent()
        .ok_or_else(|| policy("output_path has no parent".to_owned()))?;
    reject_symlink_components(parent).map_err(policy)?;
    let canon_parent = std::fs::canonicalize(parent)
        .map_err(|e| policy(format!("cannot resolve output parent: {e}")))?;
    if pilotwave::fsutil::is_denied_system_path(&canon_parent) {
        return Err(policy(format!(
            "system path denied: {}",
            canon_parent.display()
        )));
    }
    let canon_roots: Vec<PathBuf> = roots
        .iter()
        .filter_map(|r| std::fs::canonicalize(r).ok())
        .collect();
    if canon_roots.is_empty() {
        return Err(policy(
            "no output roots configured (fail closed)".to_owned(),
        ));
    }
    if !canon_roots
        .iter()
        .any(|root| pilotwave::fsutil::path_within(&canon_parent, root))
    {
        return Err(policy(format!("output outside output roots: {raw}")));
    }
    let out = canon_parent.join(file_name);
    if let Some(reason) = pilotwave::fsutil::windows_unsafe_component(&out) {
        return Err(policy(format!("output path unsafe: {reason}")));
    }
    match std::fs::symlink_metadata(&out) {
        Ok(meta) if pilotwave::fsutil::is_link_like(&meta) => {
            return Err(policy(format!("output is a symlink: {raw}")));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(policy(format!("cannot inspect output: {e}"))),
    }
    Ok(out)
}

fn reject_symlink_components(path: &Path) -> Result<(), String> {
    for ancestor in path.ancestors() {
        match std::fs::symlink_metadata(ancestor) {
            Ok(meta) if pilotwave::fsutil::is_link_like(&meta) => {
                return Err(format!("symlink component: {}", ancestor.display()));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(format!("unreadable ancestor: {}", ancestor.display()));
            }
            Err(e) => return Err(format!("cannot inspect {}: {e}", ancestor.display())),
        }
        if ancestor.parent().is_none() {
            break;
        }
    }
    Ok(())
}

/// Write `bytes` to `path` atomically (temp sibling + replace; `MoveFileEx`
/// on Windows because `rename` does not overwrite there).
pub fn write_atomic(path: &Path, bytes: &[u8], task_id: &str) -> Result<(), ObscuraError> {
    let tmp = path.with_extension(format!("pilotwave-tmp-{}-{}", std::process::id(), task_id));
    std::fs::write(&tmp, bytes).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        ObscuraError::Failed {
            code: "",
            detail: format!("write output temp: {e}"),
        }
    })?;
    pilotwave::fsutil::rename_replace(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        ObscuraError::Failed {
            code: "",
            detail: format!("rename output: {e}"),
        }
    })
}

/// Unique temp workspace; created fresh (0700 best-effort on Unix; on
/// Windows it inherits the user temp directory ACL).
pub fn make_temp_workspace(task_id: &str) -> Result<PathBuf, ObscuraError> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let safe_id: String = task_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    let dir = std::env::temp_dir().join(format!(
        "pilotwave-html-{}-{safe_id}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).map_err(|e| ObscuraError::Failed {
        code: "",
        detail: format!("temp dir: {e}"),
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(dir)
}

/// High-level render: HTML -> PNG at output_path.
#[allow(clippy::too_many_arguments)]
pub async fn render_html(
    config: &crate::config::HtmlConfig,
    html: &str,
    width: u32,
    height: u32,
    wait_ms: u64,
    timeout_secs: u64,
    output_path: &str,
    task_id: &str,
) -> Result<PathBuf, ObscuraError> {
    let output = resolve_output_path(&config.output_roots, output_path)?;
    let workspace = make_temp_workspace(task_id)?;
    let result = render_in_workspace(
        config,
        html,
        width,
        height,
        wait_ms,
        timeout_secs,
        &workspace,
        &output,
        task_id,
    )
    .await;
    let _ = std::fs::remove_dir_all(&workspace);
    result
}

#[allow(clippy::too_many_arguments)]
async fn render_in_workspace(
    config: &crate::config::HtmlConfig,
    html: &str,
    width: u32,
    height: u32,
    wait_ms: u64,
    timeout_secs: u64,
    workspace: &Path,
    output: &Path,
    task_id: &str,
) -> Result<PathBuf, ObscuraError> {
    let renderer = ObscuraRenderer::new(config.obscura_bin.clone());
    let png = renderer
        .render_png_with_wait(
            html,
            Viewport { width, height },
            workspace,
            Duration::from_secs(timeout_secs),
            wait_ms,
        )
        .await?;
    write_atomic(output, &png, task_id)?;
    Ok(output.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rt() -> pilotwave::tokio::runtime::Runtime {
        pilotwave::tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    #[test]
    fn png_magic() {
        assert!(is_png(b"\x89PNG\r\n\x1a\nrest"));
        assert!(!is_png(b"not"));
        assert!(!is_png(b""));
    }

    /// Shared Linux/Windows: replacing an existing destination must work
    /// (`rename` alone fails on Windows).
    #[test]
    fn write_atomic_sobrescribe_destino_existente() {
        let dir = tempfile_dir("atomic");
        let out = dir.join("out.bin");
        std::fs::write(&out, b"viejo").unwrap();
        write_atomic(&out, b"nuevo", "t1").unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), b"nuevo");
        // No temp sibling left behind.
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains("pilotwave-tmp"))
            .collect();
        assert!(leftovers.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn output_policy_rejects_relative() {
        let root = tempfile_dir("rel");
        let err = resolve_output_path(std::slice::from_ref(&root), "relative/out.png").unwrap_err();
        assert!(matches!(err, ObscuraError::Failed { .. }));
    }

    #[test]
    fn output_policy_empty_roots() {
        let root = tempfile_dir("deny");
        let out = root.join("x.png").to_string_lossy().into_owned();
        assert!(resolve_output_path(&[], &out).is_err());
    }

    #[test]
    fn output_policy_inside_root_ok() {
        let root = tempfile_dir("ok");
        let out = root.join("thumb.png").to_string_lossy().into_owned();
        let resolved = resolve_output_path(std::slice::from_ref(&root), &out).unwrap();
        // `canonicalize` adds the verbatim prefix on Windows: compare
        // against the canonical root on every platform.
        let canon_root = std::fs::canonicalize(&root).unwrap();
        assert_eq!(resolved, canon_root.join("thumb.png"));
    }

    #[test]
    fn missing_binary_render_png() {
        let dir = tempfile_dir("miss");
        let r = ObscuraRenderer::new(dir.join("no-bin"));
        let res = rt().block_on(r.render_png(
            "<p>x</p>",
            Viewport {
                width: 1,
                height: 1,
            },
            &dir,
            std::time::Duration::from_secs(1),
        ));
        assert!(matches!(res, Err(ObscuraError::MissingBinary(_))));
    }

    /// Windows fixtures: device names, ADS separators and trailing dots are
    /// aliases for something else, so the output policy rejects them.
    #[cfg(windows)]
    #[test]
    fn output_policy_rechaza_nombres_reservados_en_windows() {
        let root = tempfile_dir("reserved");
        for name in ["CON.png", "nul.tar.gz", "x.png:stream", "trailing."] {
            let out = root.join(name).to_string_lossy().into_owned();
            assert!(
                resolve_output_path(std::slice::from_ref(&root), &out).is_err(),
                "{name} debía rechazarse"
            );
        }
    }

    /// Windows: terminating the Job Object must kill the child (and its
    /// tree) so a timeout cannot leave live children. Uses `cmd /C ping` as
    /// a long-lived dummy instead of Obscura (which may not be installed).
    #[cfg(windows)]
    #[test]
    fn job_object_mata_el_hijo_al_terminar() {
        let rt = rt();
        rt.block_on(async {
            let mut cmd = pilotwave::tokio::process::Command::new("cmd");
            cmd.args(["/C", "ping -n 60 127.0.0.1"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            let mut child = cmd.spawn().expect("spawn cmd");
            let Some(job) = JobHandle::assign(&child) else {
                // Inside a non-nested job (some CI sandboxes) the OS
                // refuses the assignment: nothing to assert there.
                let _ = child.kill().await;
                return;
            };
            job.terminate();
            let status =
                pilotwave::tokio::time::timeout(std::time::Duration::from_secs(10), child.wait())
                    .await
                    .expect("the job must kill the child")
                    .expect("wait");
            assert!(!status.success());
        });
    }

    /// End-to-end render with a fake Obscura. The fake is a POSIX shell
    /// script, so this only runs on Unix; Windows coverage for the render
    /// path needs the real Obscura build (issue #16).
    #[cfg(unix)]
    #[test]
    fn render_with_fake_obscura() {
        let root = tempfile_dir("e2e");
        let out_root = root.join("out");
        std::fs::create_dir_all(&out_root).unwrap();
        let bin = root.join("obscura");
        std::fs::write(&bin, "#!/bin/sh\nout=\"\"\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in\n    --screenshot) out=\"$2\"; shift 2;;\n    *) shift;;\n  esac\ndone\nprintf '\\211PNG\\r\\n\\032\\n' > \"$out\"\nprintf 'fakepngbody' >> \"$out\"\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&bin).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&bin, perms).unwrap();
        }
        let cfg = crate::config::HtmlConfig {
            obscura_bin: bin.clone(),
            output_roots: vec![out_root.clone()],
            max_width: 4096,
            max_height: 4096,
            max_wait_ms: 30000,
            max_timeout_secs: 120,
        };
        let output = out_root.join("thumb.png");
        let res = rt().block_on(render_html(
            &cfg,
            "<p>x</p>",
            10,
            10,
            100,
            5,
            &output.to_string_lossy(),
            "t1",
        ));
        assert!(res.is_ok(), "{:?}", res);
        let bytes = std::fs::read(&output).unwrap();
        assert!(is_png(&bytes));
    }

    fn tempfile_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("pw-html-{}-{tag}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
