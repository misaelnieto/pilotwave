//! PID file with an exclusive lock for the `--bg` daemon.
//!
//! Protocol (leaves the design ready for `stop` and `status`):
//! - The detached child opens the file, takes a non-blocking exclusive
//!   lock (`flock` on Unix, `LockFileEx` on Windows), writes its PID and
//!   **keeps the handle open for its whole life**.
//!   Any death (exit, kill, OOM) releases the lock on its own: locks are
//!   never stale.
//! - The PID text may go stale; the lock is authoritative: `status` reports
//!   "alive" only when the lock is held by a process with our identity
//!   (`argv[0]` from `/proc/<pid>/cmdline` must name a wave binary on Unix;
//!   on Windows the process image name is compared with our own executable).
//! - `stop`: graceful termination, wait, then forced termination
//!   (SIGTERM/SIGKILL on Unix, `TerminateProcess` on Windows); releasing
//!   the lock confirms the death.
//!
//! `--bg` itself is Unix-only for now: `spawn_detached` is deferred on
//! Windows (issue #17). `status`, `is-alive`, `stop` and `run --fg`
//! (plus the internal `--bg-child` lock mode) work on both platforms.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

use crate::config::DbConfig;

/// Resolve the `status` daemon section without touching the DB.
///
/// Without `PILOTWAVE_PID_FILE` => `NotConfigured` (no log required, unlike
/// `paths()`); with a pidfile, probe the lock + identity and resolve
/// uptime/rss best-effort (`None` = unreadable `/proc` => `n/a`).
pub fn describe(config: &DbConfig) -> crate::cli::DaemonInfo {
    describe_pid_file(config.pid_file.as_ref())
}

/// Same as [`describe`] but for callers without a full [`Config`]
/// (`is-alive` runs on the reader DSN only and never builds one).
pub fn describe_pid_file(pid_file: Option<&PathBuf>) -> crate::cli::DaemonInfo {
    match pid_file {
        None => crate::cli::DaemonInfo::NotConfigured,
        // Note: `pid_file` directly, NOT `paths()`
        // (that one also requires the log; here only the pidfile matters).
        Some(pid_path) => match check(pid_path) {
            LockState::Free => crate::cli::DaemonInfo::NotRunning,
            LockState::Running(pid) => crate::cli::DaemonInfo::Running {
                pid,
                uptime: crate::proc::uptime_secs(pid),
                rss_kb: crate::proc::read_vmrss_kb(pid),
            },
        },
    }
}

/// `stop`: SIGTERM + wait + SIGKILL the daemon, without touching the DB.
///
/// - Without `PILOTWAVE_PID_FILE` => explicit error (exit 1): without a
///   pidfile there is no daemon to stop (uses `config.pid_file` directly,
///   NOT `paths()`, which would additionally require the log).
/// - Pidfile with no live holder => `daemon: not running`, exit 0
///   (idempotent).
/// - The wait derives from `task_timeout` + 5 s with a 35 s floor and the
///   SIGKILL phase waits 5 s more (see `STOP_*`).
pub fn run_stop(config: &DbConfig) -> Result<StopOutcome, Box<dyn std::error::Error>> {
    let Some(pid_path) = config.pid_file.as_ref() else {
        let msg = "PILOTWAVE_PID_FILE not configured: without a pidfile there is no daemon to stop";
        return Err(
            Box::new(std::io::Error::new(std::io::ErrorKind::InvalidInput, msg))
                as Box<dyn std::error::Error>,
        );
    };
    let term_timeout = config
        .task_timeout
        .checked_add(Duration::from_secs(5))
        .unwrap_or(Duration::MAX)
        .max(STOP_TERM_TIMEOUT);
    match stop_daemon(pid_path, term_timeout, STOP_KILL_TIMEOUT) {
        Ok(outcome) => Ok(outcome),
        Err(msg) => Err(Box::new(std::io::Error::other(msg)) as Box<dyn std::error::Error>),
    }
}

/// Outcome of the `--bg` parent: idempotent when already alive, or a newly
/// launched PID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BgOutcome {
    /// A prior probe saw the owner alive: nothing was touched.
    AlreadyRunning(u32),
    /// Newly launched detached child.
    Started(u32),
}

/// `--bg` parent: idempotent probe + detached spawn, without touching the DB.
/// Already alive => no-op exit 0. Owned dirs are created (0700); any failure
/// carries path and cause.
///
/// Concurrency: concurrent starters serialize on a `<pid>.lock` startup
/// lock held across the probe, spawn and wait for the child to publish.
/// The parent never writes the PID file itself (only the child writes it
/// while holding the PID lock via [`acquire`]): an earlier parent write
/// used to truncate the file after the winning child had published, so
/// later probes and `stop` no longer identified the running daemon.
pub fn run_bg_parent(
    config: &DbConfig,
    verbose: bool,
    env_path: Option<&std::path::Path>,
) -> Result<BgOutcome, Box<dyn std::error::Error>> {
    let (pid_path, log_path) =
        paths(config).map_err(|msg| std::io::Error::new(std::io::ErrorKind::InvalidInput, msg))?;
    // Preflight BEFORE spawning: owned dirs, writable pidfile, 0600.
    // Without this the child started orphaned and the parent died with
    // `os error 2`. This also creates the pidfile (empty) when missing,
    // so the absence of a child write below still leaves a `Free` file
    // behind instead of a missing path.
    ensure_parent_dir(&pid_path).map_err(|err| std::io::Error::other(err.to_string()))?;
    ensure_parent_dir(&log_path).map_err(|err| std::io::Error::other(err.to_string()))?;
    ensure_pid_file_writable(&pid_path).map_err(std::io::Error::other)?;
    // Serialize concurrent starters: two overlapping cron ticks must not
    // both probe `Free` and spawn. The lock is never stale (`flock`
    // releases on death) and is held until the child publishes.
    let lock_path = startup_lock_path(&pid_path);
    let lock_file = private_rw_options()
        .open(&lock_path)
        .map_err(|err| std::io::Error::other(open_failed(&lock_path, "startup lock file", &err)))?;
    match try_lock(&lock_file) {
        Err(LockFailure::Busy) => {
            // Another `run --bg` is spawning right now: wait for its daemon
            // instead of spawning a duplicate. A timeout means the other
            // starter died without publishing; the next cron tick retries.
            eprintln!(
                "waiting for daemon to publish pid (up to {}s)...",
                STARTUP_WAIT.as_secs()
            );
            if let Some(pid) = wait_for_running(&pid_path, STARTUP_WAIT) {
                return Ok(BgOutcome::AlreadyRunning(pid));
            }
            return Err(Box::new(std::io::Error::other(format!(
                "another run --bg startup in progress (startup lock {}): \
                 no daemon appeared; retry on the next tick",
                lock_path.display()
            ))) as Box<dyn std::error::Error>);
        }
        Err(LockFailure::Other(detail)) => {
            return Err(Box::new(std::io::Error::other(format!(
                "flock {}: {detail}",
                lock_path.display()
            ))) as Box<dyn std::error::Error>);
        }
        Ok(()) => {}
    }
    // Held until return: probe + spawn + wait are atomic w.r.t. other
    // `run --bg` parents.
    let _startup_guard = lock_file;
    // Idempotent probe first: when already alive, touch nothing (cron-friendly).
    if let LockState::Running(pid) = check(&pid_path) {
        return Ok(BgOutcome::AlreadyRunning(pid));
    }
    let spawned = spawn_detached(&log_path, verbose, env_path)?;
    // The child publishes its own PID when it takes the PID lock (see
    // `acquire`); the parent must not touch the file afterwards. Wait
    // briefly so a concurrent starter serialized behind us observes
    // `Running` instead of spawning a duplicate. On timeout preserve the
    // old fire-and-forget semantics: report the spawn and let the next
    // probe retry (the file stays `Free`: stale text + unlocked).
    eprintln!(
        "waiting for daemon to publish pid (up to {}s)...",
        STARTUP_WAIT.as_secs()
    );
    if let Some(pid) = wait_for_running(&pid_path, STARTUP_WAIT) {
        if pid == spawned {
            return Ok(BgOutcome::Started(pid));
        }
        // Another daemon won the PID lock (e.g. a manual `--bg-child`):
        // idempotent, report the owner instead of the dead duplicate.
        return Ok(BgOutcome::AlreadyRunning(pid));
    }
    Ok(BgOutcome::Started(spawned))
}

/// Wait after SIGTERM before escalating to SIGKILL (graceful-shutdown
/// margin; callers usually derive it from `task_timeout` + 5 s, with a 35 s
/// floor). The default covers a 30 s `TASK_TIMEOUT_SECS`.
pub const STOP_TERM_TIMEOUT: Duration = Duration::from_secs(35);
/// Additional wait after SIGKILL before giving up with an error.
pub const STOP_KILL_TIMEOUT: Duration = Duration::from_secs(5);
/// Poll interval while waiting for the daemon to die.
pub const STOP_POLL: Duration = Duration::from_millis(500);
/// How long a `run --bg` parent waits for the freshly spawned child to
/// take the PID lock before reporting the spawn fire-and-forget. Long
/// enough for fork+exec on a loaded host, short enough to stay
/// cron-friendly (the 5-minute tick retries anyway).
pub const STARTUP_WAIT: Duration = Duration::from_secs(10);
/// Poll interval while waiting for the child to publish its PID.
pub const STARTUP_POLL: Duration = Duration::from_millis(50);

/// Startup serialization lock: `<pidfile>.lock` next to the PID file.
/// Held by a `run --bg` parent across its probe, spawn and wait so two
/// overlapping starters cannot both observe `Free` and spawn. Never stale:
/// `flock` releases it when the holder dies.
pub fn startup_lock_path(pid_path: &Path) -> PathBuf {
    let mut raw = pid_path.as_os_str().to_owned();
    raw.push(".lock");
    PathBuf::from(raw)
}

/// Poll [`check`] until the daemon shows `Running` or `timeout` elapses.
/// `Some(pid)` when the child published in time; `None` on timeout.
/// With a zero `timeout` probe once, without sleeping (handy in tests).
pub fn wait_for_running(path: &Path, timeout: Duration) -> Option<u32> {
    let start = Instant::now();
    loop {
        if let LockState::Running(pid) = check(path) {
            return Some(pid);
        }
        if start.elapsed() >= timeout {
            return None;
        }
        std::thread::sleep(STARTUP_POLL.min(timeout.saturating_sub(start.elapsed())));
    }
}

/// Daemon paths. Both must be configured (absolute) for `--bg` /
/// `--bg-child`; every other subcommand ignores them.
pub fn paths(config: &DbConfig) -> Result<(PathBuf, PathBuf), String> {
    let pid = config.pid_file.clone().ok_or_else(|| {
        "PILOTWAVE_PID_FILE must be set to an absolute path to use --bg".to_owned()
    })?;
    let log = config.log_file.clone().ok_or_else(|| {
        "PILOTWAVE_LOG_FILE must be set to an absolute path to use --bg".to_owned()
    })?;
    Ok((pid, log))
}

/// PID-file state without modifying it (a lock taken here is released on
/// exit: the `File` drops right away).
pub enum LockState {
    /// No live holder (file missing, stale text, or no lock).
    Free,
    /// A live process holds the lock and its binary name matches.
    Running(u32),
}

/// Pre-spawn probe: creates and writes nothing.
pub fn check(path: &Path) -> LockState {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(_) => return LockState::Free,
    };
    if try_lock(&file).is_err()
        && let Some(pid) = read_pid(path).filter(|pid| is_alive_with_identity(*pid))
    {
        return LockState::Running(pid);
    }
    LockState::Free
}

/// [`acquire`] error.
#[derive(Debug, PartialEq, Eq)]
pub enum AcquireError {
    /// Another live daemon holds the lock.
    AlreadyRunning(u32),
    /// The file is locked by a foreign process, or an I/O failure.
    Io(String),
}

impl std::fmt::Display for AcquireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AcquireError::AlreadyRunning(pid) => {
                write!(f, "already running pid={pid}")
            }
            AcquireError::Io(msg) => write!(f, "pid file error: {msg}"),
        }
    }
}

/// Take the PID file's exclusive lock and write our own PID.
/// Return the open `File`: **the caller must keep it alive** (dropping it
/// releases the lock).
pub fn acquire(path: &Path) -> Result<File, AcquireError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        ensure_dir_0700(parent)?;
    }
    let mut file = private_rw_options()
        .open(path)
        .map_err(|err| AcquireError::Io(format!("open {}: {err}", path.display())))?;
    match try_lock(&file) {
        Ok(()) => {}
        Err(LockFailure::Busy) => {
            if let Some(pid) = read_pid(path).filter(|pid| is_alive_with_identity(*pid)) {
                return Err(AcquireError::AlreadyRunning(pid));
            }
            return Err(AcquireError::Io(format!(
                "{} is locked by a foreign process",
                path.display()
            )));
        }
        Err(LockFailure::Other(detail)) => {
            return Err(AcquireError::Io(format!(
                "flock {}: {detail}",
                path.display()
            )));
        }
    }
    file.set_len(0)
        .map_err(|err| AcquireError::Io(format!("truncate {}: {err}", path.display())))?;
    writeln!(file, "{}", std::process::id())
        .map_err(|err| AcquireError::Io(format!("write {}: {err}", path.display())))?;
    file.flush()
        .map_err(|err| AcquireError::Io(format!("flush {}: {err}", path.display())))?;
    Ok(file)
}

/// Read the written PID (text; may be stale). `None` when missing or garbage.
pub fn read_pid(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// `true` when the process exists and its binary name identifies it as a
/// Pilotwave wave binary (see [`identity_matches`] on Unix and
/// [`image_matches_current_exe`] on Windows).
pub fn is_alive_with_identity(pid: u32) -> bool {
    // Permission failures (foreign process) count as not-ours: the daemon
    // always runs as our user.
    pid_alive(pid) && cmdline_matches(pid)
}

/// `true` when `pid` exists and has not exited.
#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    // SAFETY: `kill(pid, 0)` performs only the existence/permission check.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

/// `true` when `pid` exists and has not exited.
#[cfg(windows)]
fn pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::STILL_ACTIVE;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let Some(handle) = crate::win::WinHandle::new(unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)
    }) else {
        return false;
    };
    let mut code = 0u32;
    // SAFETY: the handle is valid and `code` is a live out-parameter.
    let ok = unsafe { GetExitCodeProcess(handle.raw(), &mut code) };
    ok != 0 && code == STILL_ACTIVE as u32
}

#[cfg(unix)]
fn cmdline_matches(pid: u32) -> bool {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    identity_matches(&raw)
}

#[cfg(windows)]
fn cmdline_matches(pid: u32) -> bool {
    process_image_name(pid)
        .map(|image| image_matches_current_exe(&image))
        .unwrap_or(false)
}

/// Identity on Windows: the pidfile daemon runs the same wave binary as
/// this process, so compare the image file names (case-insensitively).
///
/// The Unix check reads `/proc/<pid>/cmdline` and compares its `argv[0]`
/// file name; reading another process's command line on Windows needs PEB
/// access, and the image name is the equivalent stable identity.
/// Kept Windows-only so the Unix semantics do not change.
#[cfg(windows)]
fn image_matches_current_exe(image: &str) -> bool {
    let current = std::env::current_exe().ok();
    let Some(current_name) = current
        .as_deref()
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned())
    else {
        return false;
    };
    Path::new(image)
        .file_name()
        .map(|name| name.to_string_lossy().eq_ignore_ascii_case(&current_name))
        .unwrap_or(false)
}

/// Full image path of `pid` (`QueryFullProcessImageNameW`).
#[cfg(windows)]
fn process_image_name(pid: u32) -> Option<String> {
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    let handle = crate::win::WinHandle::new(unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)
    })?;
    let mut buf = [0u16; 32_768];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` is valid for `len` wide chars and the call writes at most
    // that many.
    let ok = unsafe { QueryFullProcessImageNameW(handle.raw(), 0, buf.as_mut_ptr(), &mut len) };
    if ok == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

/// Shipped wave binaries that may own a Pilotwave pidfile.
#[cfg(any(unix, test))]
const WAVE_BINARY_NAMES: &[&str] = &["pilotwave-email", "pilotwave-image", "pilotwave-html"];

/// Identity on Unix: the file name of `argv[0]` (the first NUL-separated
/// field of `/proc/<pid>/cmdline`) must be a wave binary or the executable
/// running this check.
///
/// Only `argv[0]` is inspected and only its file name is compared, so
/// `python /opt/pilotwave-email` or `db_worker` do not count. Pure function
/// for `/proc`-free testing.
#[cfg(any(unix, test))]
fn identity_matches(cmdline: &[u8]) -> bool {
    let argv0 = cmdline.split(|byte| *byte == 0).next().unwrap_or_default();
    let argv0 = String::from_utf8_lossy(argv0);
    let argv0: &str = &argv0;
    let Some(name) = Path::new(argv0).file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let current = std::env::current_exe().ok().and_then(|exe| {
        exe.file_name()
            .map(|name| name.to_string_lossy().into_owned())
    });
    WAVE_BINARY_NAMES.contains(&name) || current.as_deref().is_some_and(|current| current == name)
}

/// Why a non-blocking exclusive lock could not be taken.
#[derive(Debug, PartialEq, Eq)]
enum LockFailure {
    /// The file is held by another open handle.
    Busy,
    /// Any other OS failure, already rendered.
    Other(String),
}

/// Non-blocking exclusive lock on `file`: `flock` on Unix,
/// `LockFileEx` on Windows. `Ok` when taken.
#[cfg(unix)]
fn try_lock(file: &File) -> Result<(), LockFailure> {
    use std::os::fd::AsRawFd;
    // SAFETY: `flock` on a valid owned fd is async-signal-safe and touches
    // no foreign memory; the only effect is the file lock.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        return Ok(());
    }
    let errno = std::io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or(libc::EIO);
    // `if` instead of a pattern: EWOULDBLOCK == EAGAIN on Linux, and the
    // duplicate match arm would be an unreachable-pattern warning.
    if errno == libc::EWOULDBLOCK || errno == libc::EAGAIN {
        Err(LockFailure::Busy)
    } else {
        // Keep the raw errno: callers render `flock <path>: <errno>`.
        Err(LockFailure::Other(errno.to_string()))
    }
}

/// Byte offset of the Windows lock range.
///
/// Windows byte-range locks are mandatory: locking the whole file would
/// block `read_pid` (a separate handle) while the daemon holds it. A range
/// far past EOF is still a valid lock region and never overlaps the PID
/// text, so reads and writes through other handles keep working.
#[cfg(windows)]
const WINDOWS_LOCK_OFFSET: u64 = 1 << 62;

/// Non-blocking exclusive lock on `file` (`LockFileEx`).
#[cfg(windows)]
fn try_lock(file: &File) -> Result<(), LockFailure> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
    use windows_sys::Win32::Storage::FileSystem::{
        LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    let mut overlapped = OVERLAPPED::default();
    overlapped.Anonymous.Anonymous.Offset = WINDOWS_LOCK_OFFSET as u32;
    overlapped.Anonymous.Anonymous.OffsetHigh = (WINDOWS_LOCK_OFFSET >> 32) as u32;
    // SAFETY: the handle is valid and `overlapped` outlives the call.
    let ok = unsafe {
        LockFileEx(
            file.as_raw_handle(),
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut overlapped,
        )
    };
    if ok != 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
        Err(LockFailure::Busy)
    } else {
        Err(LockFailure::Other(err.to_string()))
    }
}

/// Ensure the parent directory of `path` (create with 0700 when missing).
/// Never touch permissions of existing dirs (e.g. `/tmp`).
/// Errors already carry the path (`mkdir …`, `chmod …`).
pub fn ensure_parent_dir(path: &Path) -> Result<(), AcquireError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        ensure_dir_0700(parent)?;
    }
    Ok(())
}

/// Human-readable cause for an open/create failure on `path`: which file,
/// which operation and an actionable hint (a bare `os error N` says neither).
fn open_failed(path: &Path, what: &str, err: &std::io::Error) -> String {
    use std::io::ErrorKind as Kind;
    let hint = match err.kind() {
        Kind::NotFound => "missing path or broken symlink",
        Kind::PermissionDenied => "permission denied: check file and directory owner and mode",
        Kind::IsADirectory => "is a directory, not a file",
        Kind::AlreadyExists => "already exists with another type",
        _ => "I/O failure",
    };
    format!("{what} {}: {hint}: {err}", path.display())
}

/// `OpenOptions` for a private read+write file (0600 at creation on Unix).
///
/// Windows has no POSIX mode: the ACL inherited from the parent directory
/// applies, and the directories this code creates live under the user
/// profile / configured roots, which are already owner-only. That is the
/// documented no-op for permissions on Windows.
fn private_rw_options() -> OpenOptions {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    opts.mode(0o600);
    opts
}

/// `OpenOptions` for a private append-only log file (0600 on Unix).
#[cfg(unix)]
fn private_append_options() -> OpenOptions {
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    opts.mode(0o600);
    opts
}

/// `--bg` parent preflight: the PID file must be creatable/openable
/// read+write, be a regular file and end up 0600 (Unix; on Windows the
/// inherited ACL applies instead).
/// Every failure includes path and actionable cause.
pub fn ensure_pid_file_writable(path: &Path) -> Result<(), String> {
    let file = private_rw_options()
        .open(path)
        .map_err(|err| open_failed(path, "pid file", &err))?;
    let meta = file
        .metadata()
        .map_err(|err| open_failed(path, "pid file (metadata)", &err))?;
    if !meta.file_type().is_file() {
        return Err(format!(
            "pid file {}: is not a regular file",
            path.display()
        ));
    }
    // The mode only applies at creation: when pre-existing and more open,
    // harden it.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o7777 & 0o077 != 0 {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(
                |err| {
                    format!(
                        "pid file {}: could not harden to 0600: {err}",
                        path.display()
                    )
                },
            )?;
        }
    }
    Ok(())
}

/// Create the directory with 0700 (Unix). Only apply chmod when the
/// directory did not exist: never touch permissions of system dirs (e.g.
/// `/tmp` in tests). On Windows the directory inherits the parent ACL.
fn ensure_dir_0700(dir: &Path) -> Result<(), AcquireError> {
    if dir.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(dir)
        .map_err(|err| AcquireError::Io(format!("mkdir {}: {err}", dir.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|err| AcquireError::Io(format!("chmod 0700 {}: {err}", dir.display())))?;
    }
    Ok(())
}

/// [`stop_daemon`] outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopOutcome {
    /// No daemon was alive (pidfile missing/stale/unlocked, or the PID
    /// died between `check` and the signal). Idempotent: the caller exits 0.
    AlreadyStopped,
    /// The daemon died after the signal. `forced` = SIGKILL was needed.
    Stopped { pid: u32, forced: bool },
}

/// `true` when the `pid` daemon no longer runs: free lock OR lost identity.
///
/// Releasing the lock confirms the death even when the PID is reused
/// (bare `kill -0` would not suffice: another process could inherit it).
pub fn is_stopped(path: &Path, pid: u32) -> bool {
    matches!(check(path), LockState::Free) || !is_alive_with_identity(pid)
}

/// Kind of termination request for [`stop_daemon`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TermSignal {
    /// Graceful first attempt: SIGTERM on Unix; Windows has no equivalent
    /// signal for a detached process, so `TerminateProcess` is used.
    Graceful,
    /// Escalation: SIGKILL on Unix, `TerminateProcess` on Windows.
    Force,
}

/// Why a termination request could not be delivered.
#[derive(Debug, PartialEq, Eq)]
enum SignalError {
    /// The process does not exist (race with its exit).
    Gone,
    /// The process belongs to another user.
    Denied,
    /// Any other OS failure, already rendered.
    Other(String),
}

/// Label used in operator messages (Unix keeps the signal names).
fn signal_label(sig: TermSignal) -> &'static str {
    #[cfg(unix)]
    {
        match sig {
            TermSignal::Graceful => "SIGTERM",
            TermSignal::Force => "SIGKILL",
        }
    }
    #[cfg(windows)]
    {
        let _ = sig;
        "TerminateProcess"
    }
}

/// Error name shown after "permission denied".
fn denied_code() -> &'static str {
    #[cfg(unix)]
    {
        "EPERM"
    }
    #[cfg(windows)]
    {
        "ERROR_ACCESS_DENIED"
    }
}

/// Send `sig` to `pid`. `Ok` when delivered.
///
/// Call only after checking `is_alive_with_identity(pid)`: between that
/// check and the termination the process may die without it being an
/// error.
#[cfg(unix)]
fn send_signal(pid: u32, sig: TermSignal) -> Result<(), SignalError> {
    let raw = match sig {
        TermSignal::Graceful => libc::SIGTERM,
        TermSignal::Force => libc::SIGKILL,
    };
    // SAFETY: `kill` with a valid signal is async-signal-safe and touches no
    // memory; the PID already passed the caller's identity check.
    let rc = unsafe { libc::kill(pid as libc::pid_t, raw) };
    if rc == 0 {
        return Ok(());
    }
    match std::io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or(libc::EIO)
    {
        libc::ESRCH => Err(SignalError::Gone),
        libc::EPERM => Err(SignalError::Denied),
        errno => Err(SignalError::Other(format!("kill returned errno {errno}"))),
    }
}

/// Terminate `pid` with `TerminateProcess` (Windows has no SIGTERM for a
/// non-console process; both phases terminate).
#[cfg(windows)]
fn send_signal(pid: u32, _sig: TermSignal) -> Result<(), SignalError> {
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, TerminateProcess,
    };

    let map = |err: std::io::Error| match err.raw_os_error() {
        Some(code) if code == ERROR_ACCESS_DENIED as i32 => SignalError::Denied,
        Some(code) if code == ERROR_INVALID_PARAMETER as i32 => SignalError::Gone,
        _ => SignalError::Other(err.to_string()),
    };
    let handle = crate::win::WinHandle::new(unsafe {
        OpenProcess(
            PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        )
    })
    .ok_or_else(|| map(std::io::Error::last_os_error()))?;
    // SAFETY: the handle has PROCESS_TERMINATE access and is closed after.
    let ok = unsafe { TerminateProcess(handle.raw(), 1) };
    if ok != 0 {
        Ok(())
    } else {
        Err(map(std::io::Error::last_os_error()))
    }
}

/// Stop the `pid_path` daemon: graceful termination, wait `term_timeout`
/// polling [`is_stopped`], and when still alive forced termination +
/// `kill_timeout` wait (SIGTERM/SIGKILL on Unix, `TerminateProcess` twice on
/// Windows).
///
/// - No live holder => `AlreadyStopped` (idempotent, no signaling).
/// - Process gone while signaling => the process died in a race =>
///   `AlreadyStopped`.
/// - Permission denied => `Err` with pidfile, PID and hint (usually
///   another user).
/// - Still alive after both phases => `Err` with pidfile and PID.
///   Never touches the DB; the caller (`main.rs`) only resolves the pidfile
///   and prints.
pub fn stop_daemon(
    path: &Path,
    term_timeout: Duration,
    kill_timeout: Duration,
) -> Result<StopOutcome, String> {
    let pid = match check(path) {
        LockState::Free => return Ok(StopOutcome::AlreadyStopped),
        LockState::Running(pid) => pid,
    };
    // Re-verify right before signaling: it may have died between `check`
    // and here.
    if !is_alive_with_identity(pid) {
        return Ok(StopOutcome::AlreadyStopped);
    }
    eprintln!(
        "stopping daemon pid={pid}: {} (waiting up to {}s)",
        signal_label(TermSignal::Graceful),
        term_timeout.as_secs()
    );
    match send_signal(pid, TermSignal::Graceful) {
        Ok(()) => {}
        Err(SignalError::Gone) => {
            return Ok(StopOutcome::AlreadyStopped);
        }
        Err(SignalError::Denied) => {
            return Err(format!(
                "could not stop pid={pid} (pid file {}): permission denied ({}): check that the daemon runs as your user",
                path.display(),
                denied_code()
            ));
        }
        Err(SignalError::Other(detail)) => {
            return Err(format!(
                "could not send {} to pid={pid} (pid file {}): {detail}",
                signal_label(TermSignal::Graceful),
                path.display()
            ));
        }
    }
    if wait_for_stop(path, pid, term_timeout) {
        return Ok(StopOutcome::Stopped { pid, forced: false });
    }
    eprintln!(
        "daemon pid={pid} still alive after {}s, sending {}",
        term_timeout.as_secs(),
        signal_label(TermSignal::Force)
    );
    // Still alive after the grace period: force it and do a short final wait.
    match send_signal(pid, TermSignal::Force) {
        Ok(()) => {}
        Err(SignalError::Gone) => {
            // Died racing the forced termination: confirm via lock/identity.
            if is_stopped(path, pid) {
                return Ok(StopOutcome::Stopped { pid, forced: false });
            }
        }
        Err(SignalError::Denied) => {
            return Err(format!(
                "could not force pid={pid} (pid file {}): permission denied ({}): check that the daemon runs as your user",
                path.display(),
                denied_code()
            ));
        }
        Err(SignalError::Other(detail)) => {
            return Err(format!(
                "could not send {} to pid={pid} (pid file {}): {detail}",
                signal_label(TermSignal::Force),
                path.display()
            ));
        }
    }
    if wait_for_stop(path, pid, kill_timeout) {
        return Ok(StopOutcome::Stopped { pid, forced: true });
    }
    #[cfg(unix)]
    let phases = "SIGTERM+SIGKILL";
    #[cfg(windows)]
    let phases = "TerminateProcess (graceful+forced)";
    Err(format!(
        "daemon pid={pid} still alive after {phases} (pid file {}): not responding; check it manually",
        path.display()
    ))
}

/// Wait up to `timeout` for the daemon to die (see [`is_stopped`]).
/// `true` when stopped, `false` when still alive at timeout.
///
/// With a zero `timeout` only probe once, without sleeping (handy in tests).
pub fn wait_for_stop(path: &Path, pid: u32, timeout: Duration) -> bool {
    let start = Instant::now();
    loop {
        if is_stopped(path, pid) {
            return true;
        }
        if start.elapsed() >= timeout {
            return false;
        }
        std::thread::sleep(STOP_POLL.min(timeout.saturating_sub(start.elapsed())));
    }
}

/// Launch the detached child: the same binary with `run --bg-child`, in a
/// new session (Unix: `setsid`, survives shell exit), stdin null and
/// stdout+stderr appended to the log (created 0600 on Unix). Return the
/// child PID. Never touches the DB: call before connecting.
///
/// Windows: deferred (issue #17); returns a clear error instead of
/// pretending to start a daemon. `run --fg` is the supported mode.
pub fn spawn_detached(
    log_path: &Path,
    verbose: bool,
    env_path: Option<&Path>,
) -> Result<u32, String> {
    #[cfg(unix)]
    {
        spawn_detached_unix(log_path, verbose, env_path)
    }
    #[cfg(windows)]
    {
        let _ = (log_path, verbose, env_path);
        Err("run --bg is not supported on Windows yet: use run --fg (see issue #17)".to_owned())
    }
}

/// Unix [`spawn_detached`]: `setsid` + `umask 0077` + `/dev/null` stdin.
#[cfg(unix)]
fn spawn_detached_unix(
    log_path: &Path,
    verbose: bool,
    env_path: Option<&Path>,
) -> Result<u32, String> {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    if let Some(parent) = log_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        ensure_dir_0700(parent).map_err(|err| err.to_string())?;
    }
    // With `umask 0077` the log is born 0600. The parent exits right after
    // the spawn, so changing the mask here affects nothing else.
    // SAFETY: single-threaded at this point (current_thread runtime with no
    // live tasks, no pool created); the change is process-local.
    unsafe { libc::umask(0o077) };
    let log = private_append_options()
        .open(log_path)
        .map_err(|err| open_failed(log_path, "log file", &err))?;
    let stdout = log
        .try_clone()
        .map_err(|err| format!("dup {}: {err}", log_path.display()))?;
    let null = File::open("/dev/null").map_err(|err| format!("open /dev/null: {err}"))?;
    let exe = std::env::current_exe().map_err(|err| format!("current_exe: {err}"))?;
    let mut child = std::process::Command::new(exe);
    child.arg("run").arg("--bg-child");
    if verbose {
        child.arg("--verbose");
    }
    if let Some(path) = env_path {
        child.arg("--env").arg(path);
    }
    // SAFETY: the closure runs after `fork`, before `exec`, in an
    // async-signal-safe context; it only calls `setsid(2)`, touching no Rust
    // memory.
    unsafe {
        child.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let child = child
        .stdin(Stdio::from(null))
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(log))
        .spawn()
        .map_err(|err| format!("spawn detached child: {err}"))?;
    Ok(child.id())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Unique temp file per test (no `tempfile`: std only).
    fn tmp_pid(name: &str) -> PathBuf {
        let unique = format!(
            "pilotwave-worker-test-{}-{}-{name}.pid",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        );
        std::env::temp_dir().join(unique)
    }

    #[test]
    fn identity_matches_por_nombre_del_binario_wave() {
        // The three shipped waves, bare and as a full argv[0] path.
        for wave in ["pilotwave-email", "pilotwave-image", "pilotwave-html"] {
            assert!(
                identity_matches(format!("{wave}\0run\0--bg-child\0").as_bytes()),
                "nombre pelado de {wave}"
            );
            assert!(
                identity_matches(format!("/opt/app/bin/{wave}\0run\0--fg\0").as_bytes()),
                "ruta absoluta de {wave}"
            );
        }
        // Unrelated processes do not own a Pilotwave pidfile.
        assert!(!identity_matches(b"python\0db_worker\0"));
        assert!(!identity_matches(b"db_worker\0"));
        // The wave name must be argv[0], not an argument of another process.
        assert!(!identity_matches(b"python\0/opt/app/bin/pilotwave-email\0"));
        assert!(!identity_matches(b""));
        // A similar prefix does not count.
        assert!(!identity_matches(b"pilotwave-worke\0"));
        assert!(!identity_matches(b"pilotwave-email-helper\0"));
        // Our own executable is accepted (locally built or renamed binary).
        let exe = std::env::current_exe().unwrap();
        assert!(identity_matches(exe.to_string_lossy().as_bytes()));
    }

    #[test]
    fn read_pid_acepta_numero_y_rechaza_basura() {
        let path = tmp_pid("read");
        assert_eq!(read_pid(&path), None);
        std::fs::write(&path, "12345\n").unwrap();
        assert_eq!(read_pid(&path), Some(12345));
        std::fs::write(&path, "basura\n").unwrap();
        assert_eq!(read_pid(&path), None);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn pid_inexistente_no_esta_vivo() {
        assert!(!is_alive_with_identity(u32::MAX));
    }

    /// Windows identity: our own image name matches (case-insensitively),
    /// a foreign one does not.
    #[cfg(windows)]
    #[test]
    fn image_identity_es_el_propio_ejecutable() {
        let exe = std::env::current_exe().unwrap();
        assert!(image_matches_current_exe(&exe.to_string_lossy()));
        assert!(image_matches_current_exe(
            &exe.file_name().unwrap().to_string_lossy().to_uppercase()
        ));
        assert!(!image_matches_current_exe("otro-proceso.exe"));
    }

    #[test]
    fn acquire_escribe_pid_y_segundo_intento_ve_dueno() {
        let path = tmp_pid("acquire");
        let guard = acquire(&path).expect("primer acquire");
        assert_eq!(read_pid(&path), Some(std::process::id()));
        // Same process, second fd: the lock is held. When the test cmdline
        // contains the name (typical in this checkout) we see the owner;
        // si no, cae al error de lock ajeno. Ambas ramas son deterministas
        // dado el entorno.
        if is_alive_with_identity(std::process::id()) {
            match acquire(&path) {
                Err(AcquireError::AlreadyRunning(pid)) => {
                    assert_eq!(pid, std::process::id())
                }
                other => panic!("se esperaba AlreadyRunning, got {other:?}"),
            }
        } else {
            assert!(matches!(acquire(&path), Err(AcquireError::Io(_))));
        }
        drop(guard);
        // Sin holder el lock se libera: texto stale, pero adquirible.
        std::fs::write(&path, "999999999\n").unwrap();
        assert!(acquire(&path).is_ok());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn pid_writable_crea_endurece_y_rechaza_dirs() {
        let path = tmp_pid("writable");
        ensure_pid_file_writable(&path).expect("crea el archivo");
        // 0600 only applies on Unix; Windows uses the inherited ACL.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            // Pre-existing and more open => harden to 0600 instead of failing.
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            ensure_pid_file_writable(&path).expect("endurece");
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        #[cfg(windows)]
        ensure_pid_file_writable(&path).expect("reabre el existente");
        // A directory as pidfile => explicit error carrying the path.
        let dir = tmp_pid("writable-dir");
        std::fs::create_dir(&dir).unwrap();
        match ensure_pid_file_writable(&dir) {
            Err(msg) => {
                assert!(msg.contains(&dir.display().to_string()));
                assert!(msg.contains("pid file"));
            }
            Ok(()) => panic!("un directorio no es pidfile válido"),
        }
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn ensure_parent_dir_crea_la_cadena_y_no_toca_existentes() {
        let base = std::env::temp_dir().join(format!(
            "pilotwave-worker-test-{}-{}-parent",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        ));
        let target = base.join("sub").join("x.pid");
        ensure_parent_dir(&target).expect("crea la cadena");
        assert!(base.join("sub").is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(base.join("sub"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
            // Existing: untouched even when more open.
            std::fs::set_permissions(base.join("sub"), std::fs::Permissions::from_mode(0o755))
                .unwrap();
            ensure_parent_dir(&target).expect("no falla en existente");
            assert_eq!(
                std::fs::metadata(base.join("sub"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o755
            );
        }
        #[cfg(windows)]
        ensure_parent_dir(&target).expect("no falla en existente");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn stop_daemon_idempotente_sin_pidfile_o_stale() {
        // No pidfile: nothing to stop.
        let path = tmp_pid("stop-missing");
        assert!(!path.exists());
        assert_eq!(
            stop_daemon(&path, Duration::ZERO, Duration::ZERO),
            Ok(StopOutcome::AlreadyStopped)
        );
        // Valid text but no process or lock: Free => signal nothing.
        let path = tmp_pid("stop-stale");
        std::fs::write(&path, "999999999\n").unwrap();
        assert!(matches!(check(&path), LockState::Free));
        assert_eq!(
            stop_daemon(&path, Duration::ZERO, Duration::ZERO),
            Ok(StopOutcome::AlreadyStopped)
        );
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn is_stopped_y_wait_son_true_para_pid_inexistente() {
        let path = tmp_pid("stop-falso");
        assert!(!path.exists());
        // Numerically valid but impossible PID (see previous test):
        // dead without sleeping.
        assert!(is_stopped(&path, 999_999_999));
        assert!(wait_for_stop(&path, 999_999_999, Duration::ZERO));
        assert!(wait_for_stop(&path, 999_999_999, Duration::from_secs(5)));
    }

    #[test]
    fn send_signal_a_pid_inexistente_no_entrega() {
        // An impossible PID delivers nothing: only maps the OS error.
        // Note: `u32::MAX` as `pid_t` would be `-1` (broadcast to all our
        // own processes), so use a numerically valid PID above `pid_max`
        // (always ESRCH on Unix, invalid parameter on Windows).
        assert_eq!(
            send_signal(999_999_999, TermSignal::Graceful),
            Err(SignalError::Gone)
        );
    }

    #[test]
    fn check_no_crea_ni_modifica() {
        let path = tmp_pid("check");
        assert!(matches!(check(&path), LockState::Free));
        assert!(!path.exists(), "check no debe crear el archivo");
        std::fs::write(&path, "texto-stale\n").unwrap();
        assert!(matches!(check(&path), LockState::Free));
        let _guard = acquire(&path).expect("acquire");
        // Con el lock tomado por nosotros: Running si el identity check nos
        // reconoce (ver test anterior), Free si no. El archivo conserva el
        // PID escrito por acquire en ambos casos.
        match check(&path) {
            LockState::Running(pid) => assert_eq!(pid, std::process::id()),
            LockState::Free => assert!(!is_alive_with_identity(std::process::id())),
        }
        assert_eq!(read_pid(&path), Some(std::process::id()));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn startup_lock_path_anade_suffix_lock() {
        let pid = PathBuf::from("/run/pilotwave/worker.pid");
        assert_eq!(
            startup_lock_path(&pid),
            PathBuf::from("/run/pilotwave/worker.pid.lock")
        );
        // Sin extensión también: sufijo simple, mismo directorio.
        let pid = PathBuf::from("/tmp/worker-pid");
        assert_eq!(
            startup_lock_path(&pid),
            PathBuf::from("/tmp/worker-pid.lock")
        );
    }

    #[test]
    fn wait_for_running_ve_guard_y_expira_en_stale() {
        // Sin holder: expira sin dormir cuando el timeout es cero, y con
        // timeout corto sobre texto stale.
        let path = tmp_pid("wait-free");
        assert_eq!(wait_for_running(&path, Duration::ZERO), None);
        std::fs::write(&path, "999999999\n").unwrap();
        assert_eq!(wait_for_running(&path, Duration::from_millis(10)), None);
        // Con el lock tomado por nosotros: Running solo cuando el identity
        // check reconoce al proceso de test; si no, sigue siendo Free.
        let _guard = acquire(&path).expect("acquire");
        match wait_for_running(&path, Duration::from_millis(10)) {
            Some(pid) => assert_eq!(pid, std::process::id()),
            None => assert!(!is_alive_with_identity(std::process::id())),
        }
        std::fs::remove_file(&path).unwrap();
        let _ = std::fs::remove_file(startup_lock_path(&path));
    }
}
