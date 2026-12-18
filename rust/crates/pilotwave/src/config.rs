//! Runtime configuration.
//!
//! The sidecar parses `repo/.env` itself, but **only**
//! copies the variables it needs. We deliberately avoid `dotenvy::dotenv()`,
//! which would load the whole file (SECRET_KEY, IMAP_*, TURNSTILE_*, ...) into
//! the process environment and therefore into `/proc/<pid>/environ`.
//!
//! Precedence: real environment variable > `.env` value > default.

use std::path::PathBuf;
use std::time::Duration;

/// The `.env` file, parsed into memory but never exported to the environment.
pub struct Env {
    pub values: Vec<(String, String)>,
    /// Read the real process environment before `.env` values.
    /// Production: `true` (real env > `.env` > default).
    /// Tests: `false` (hermetic: `cargo test` runs threads in parallel and
    /// `just test` exports `.env` via `dotenv-load`; otherwise the real
    /// `.env` would win over in-memory values and tests would stop being
    /// deterministic).
    pub read_process_env: bool,
}

impl Env {
    /// Parse the nearest `.env` (walking up from the current directory).
    /// A missing file is fine: production may inject real env vars instead.
    pub fn load() -> Result<Self, String> {
        let values = match dotenvy::dotenv_iter() {
            Ok(iter) => iter
                .map(|item| item.map_err(|err| format!("invalid .env entry: {err}")))
                .collect::<Result<Vec<_>, _>>()?,
            Err(_) => Vec::new(),
        };
        Ok(Self {
            values,
            read_process_env: true,
        })
    }

    /// Parse a single env file at `path` (and only that file: no walk-up,
    /// no default `.env`). A missing or unreadable file is an error.
    /// Precedence of real process env vars is preserved (`read_process_env`).
    pub fn load_from<P: AsRef<std::path::Path>>(path: P) -> Result<Self, String> {
        let path = path.as_ref();
        let iter = dotenvy::from_path_iter(path)
            .map_err(|err| format!("cannot load env file {}: {err}", path.display()))?;
        let values = iter
            .map(|item| item.map_err(|err| format!("invalid .env entry: {err}")))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            values,
            read_process_env: true,
        })
    }

    pub fn get(&self, name: &str) -> Option<String> {
        if self.read_process_env
            && let Ok(value) = std::env::var(name)
        {
            return Some(value);
        }
        // Last declaration wins, like dotenv's own semantics.
        self.values
            .iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    }

    pub fn required(&self, name: &str) -> Result<String, String> {
        self.get(name)
            .ok_or_else(|| format!("missing required env var {name}"))
    }

    pub fn optional(&self, name: &str, default: &str) -> String {
        self.get(name).unwrap_or_else(|| default.to_owned())
    }

    pub fn u64(&self, name: &str, default: u64) -> Result<u64, String> {
        match self.get(name) {
            Some(raw) => raw
                .parse::<u64>()
                .map_err(|_| format!("{name} must be a non-negative integer, got {raw:?}")),
            None => Ok(default),
        }
    }

    /// `django-environ`-style boolean: case-insensitive.
    pub fn boolean(&self, name: &str, default: bool) -> Result<bool, String> {
        match self.get(name) {
            Some(raw) => match raw.to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "y" | "on" => Ok(true),
                "false" | "0" | "no" | "n" | "off" => Ok(false),
                _ => Err(format!("{name} must be a boolean, got {raw:?}")),
            },
            None => Ok(default),
        }
    }
}

/// Everything the worker needs to run.
///
/// `smtp_password` is redacted in `Debug`: neither logs nor panics expose it.
#[derive(Clone)]
pub struct DbConfig {
    /// Least-privilege DSN (`aiph_worker` role), never the app's `DATABASE_URL`.
    pub database_url: String,
    /// Read-only DSN for the CLI (`status`/`list`/`inspect`/`is-alive`, see roadmap R-7).
    /// `PILOTWAVE_DATABASE_URL_RO`; absent/empty falls back to `database_url`.
    pub database_url_ro: Option<String>,
    /// Value appended to `worker_ids` on every claim; `[A-Za-z0-9_-]{1,64}`.
    pub worker_id: String,
    pub backend_name: String,
    pub poll_min: Duration,
    pub poll_max: Duration,
    /// Per-send SMTP ceiling (`TASK_TIMEOUT_SECS`).
    pub task_timeout: Duration,
    /// Reaper window: rows RUNNING older than this are requeued (`PILOTWAVE_REAPER_TIMEOUT_SECS`, default 300).
    pub reaper_timeout: Duration,
    /// `len(worker_ids)` cap: past this point a transient becomes `FAILED`.
    pub max_attempts: usize,
    /// Self-recycling: exit 75 after processing N tasks.
    /// `PILOTWAVE_RECYCLE_N`, default 5000.
    pub recycle_n: u64,
    /// Skip the least-privilege check at startup
    /// (`PILOTWAVE_SKIP_GRANT_CHECK`, default `false`). Only for ad-hoc
    /// probes; keep the check enabled in production (see roadmap R-6).
    pub skip_grant_check: bool,
    /// PID file of the `--bg` daemon. Only `--bg`/`--bg-child` require it;
    /// other subcommands ignore it. Must be an absolute path.
    pub pid_file: Option<PathBuf>,
    /// Log file of the `--bg` daemon (child stdout+stderr, append). Same as above.
    pub log_file: Option<PathBuf>,
}

impl std::fmt::Debug for DbConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbConfig")
            .field("database_url", &"<redacted>")
            .field(
                "database_url_ro",
                &self.database_url_ro.as_ref().map(|_| "<redacted>"),
            )
            .field("worker_id", &self.worker_id)
            .field("backend_name", &self.backend_name)
            .field("poll_min", &self.poll_min)
            .field("poll_max", &self.poll_max)
            .field("task_timeout", &self.task_timeout)
            .field("reaper_timeout", &self.reaper_timeout)
            .field("max_attempts", &self.max_attempts)
            .field("recycle_n", &self.recycle_n)
            .field("skip_grant_check", &self.skip_grant_check)
            .field("pid_file", &self.pid_file)
            .field("log_file", &self.log_file)
            .finish()
    }
}

impl DbConfig {
    /// DSN for the read-only subcommands (`status`/`list`/`inspect`/`is-alive`,
    /// roadmap R-7): the reader role when configured, else the worker DSN.
    pub fn read_database_url(&self) -> &str {
        self.database_url_ro
            .as_deref()
            .unwrap_or(&self.database_url)
    }
    pub fn from_env(env: &Env) -> Result<Self, String> {
        Self::from_env_with(env)
    }

    /// Load config for read-only commands (status/list/inspect/log): does
    /// not require SMTP/`DEFAULT_FROM_EMAIL` and skips SMTP validation.
    pub fn from_env_read_only(env: &Env) -> Result<Self, String> {
        Self::from_env_with(env)
    }

    pub fn from_env_with(env: &Env) -> Result<Self, String> {
        let database_url = env.required("PILOTWAVE_DATABASE_URL")?;
        // Optional: empty or absent => `None` (the CLI reuses `database_url`).
        let database_url_ro = env
            .get("PILOTWAVE_DATABASE_URL_RO")
            .filter(|v| !v.trim().is_empty());
        // Security: require `sslmode=require` outside loopback. Loopback
        // (localhost/dev) is allowed with an explicit WARNING; anything
        // else fails loud so credentials never travel in cleartext.
        // The reader DSN gets the same rule: read-only probes carry
        // credentials too.
        ensure_dsn_tls(&database_url, "PILOTWAVE_DATABASE_URL")?;
        if let Some(ro) = database_url_ro.as_deref() {
            ensure_dsn_tls(ro, "PILOTWAVE_DATABASE_URL_RO")?;
        }
        let backend_name = env.optional("PILOTWAVE_BACKEND_NAME", crate::contract::BACKEND_DEFAULT);

        // A stable, safe id: it is written into jsonb and into logs, so no
        // quotes, spaces or slashes are allowed.
        let worker_id = env
            .get("PILOTWAVE_ID")
            .unwrap_or_else(|| format!("pilotwave-{}", std::process::id()));
        if worker_id.is_empty()
            || worker_id.len() > 64
            || !worker_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err("PILOTWAVE_ID must match [A-Za-z0-9_-]{1,64}".into());
        }

        let poll_min = Duration::from_millis(env.u64("PILOTWAVE_POLL_MIN_MS", 1_500)?);
        let poll_max = Duration::from_millis(env.u64("PILOTWAVE_POLL_MAX_MS", 5_000)?);
        if poll_min > poll_max {
            return Err("PILOTWAVE_POLL_MIN_MS must be <= PILOTWAVE_POLL_MAX_MS".into());
        }
        let task_timeout = Duration::from_secs(env.u64("PILOTWAVE_TASK_TIMEOUT_SECS", 30)?);
        let reaper_timeout = Duration::from_secs(env.u64("PILOTWAVE_REAPER_TIMEOUT_SECS", 300)?);
        let max_attempts = env.u64("PILOTWAVE_MAX_ATTEMPTS", 5)? as usize;
        if max_attempts == 0 {
            return Err("PILOTWAVE_MAX_ATTEMPTS must be >= 1".into());
        }
        let recycle_n = env.u64("PILOTWAVE_RECYCLE_N", 5_000)?;
        if recycle_n == 0 {
            return Err("PILOTWAVE_RECYCLE_N must be >= 1".into());
        }

        // Only `--bg`/`--bg-child` require them (via `daemon::paths`): the
        // rest of the subcommands work without them. Absolute or nothing.
        let pid_file = optional_absolute(env, "PILOTWAVE_PID_FILE")?;
        let log_file = optional_absolute(env, "PILOTWAVE_LOG_FILE")?;
        let skip_grant_check = env.boolean("PILOTWAVE_SKIP_GRANT_CHECK", false)?;

        Ok(Self {
            database_url,
            database_url_ro,
            worker_id,
            backend_name,
            poll_min,
            poll_max,
            task_timeout,
            reaper_timeout,
            max_attempts,
            recycle_n,
            skip_grant_check,
            pid_file,
            log_file,
        })
    }
}

/// Minimal config for the `is-alive` cron probe.
///
/// Only the reader DSN and the daemon pidfile: the probe never sends mail,
/// claims tasks or writes, so worker/SMTP settings (`EMAIL_*`,
/// `DEFAULT_FROM_EMAIL`, queue/scope, …) must not be required. With only
/// `PILOTWAVE_DATABASE_URL_RO` set the probe still runs; without it the
/// worker DSN is the fallback (same preference as
/// [`DbConfig::read_database_url`]).
pub struct IsAliveConfig {
    /// The DSN the probe actually opens (reader preferred, worker fallback).
    pub database_url: String,
    /// Which var `database_url` came from (for TLS diagnostics).
    pub database_url_var: &'static str,
    /// PID file of the `--bg` daemon (local liveness gate, optional).
    pub pid_file: Option<PathBuf>,
}

impl std::fmt::Debug for IsAliveConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IsAliveConfig")
            .field("database_url", &"<redacted>")
            .field("database_url_var", &self.database_url_var)
            .field("pid_file", &self.pid_file)
            .finish()
    }
}

impl IsAliveConfig {
    pub fn from_env(env: &Env) -> Result<Self, String> {
        let reader = env
            .get("PILOTWAVE_DATABASE_URL_RO")
            .filter(|v| !v.trim().is_empty());
        let (database_url, database_url_var) = match reader {
            Some(ro) => (ro, "PILOTWAVE_DATABASE_URL_RO"),
            None => match env
                .get("PILOTWAVE_DATABASE_URL")
                .filter(|v| !v.trim().is_empty())
            {
                Some(rw) => (rw, "PILOTWAVE_DATABASE_URL"),
                None => {
                    return Err("missing required env var PILOTWAVE_DATABASE_URL_RO \
                         (or PILOTWAVE_DATABASE_URL as fallback)"
                        .into());
                }
            },
        };
        ensure_dsn_tls(&database_url, database_url_var)?;
        let pid_file = optional_absolute(env, "PILOTWAVE_PID_FILE")?;
        Ok(Self {
            database_url,
            database_url_var,
            pid_file,
        })
    }
}

/// `true` when the DSN query carries `sslmode=require` (case-insensitive).
/// Public so `main` can re-validate the selected (reader) DSN immediately
/// before `db::connect`.
pub fn dsn_requires_ssl(url: &str) -> bool {
    let query = match url.split_once('?') {
        Some((_, query)) => query,
        None => return false,
    };
    query.split('&').any(|pair| {
        let mut parts = pair.splitn(2, '=');
        matches!(parts.next(), Some(k) if k.eq_ignore_ascii_case("sslmode"))
            && matches!(parts.next(), Some(v) if v.eq_ignore_ascii_case("require"))
    })
}

/// DSN host (no userinfo, no port) for the loopback bypass.
fn dsn_host(url: &str) -> &str {
    let after_scheme = url.split("://").nth(1).unwrap_or(url);
    let authority = after_scheme.rsplit('@').next().unwrap_or(after_scheme);
    let hostport = authority.split(['/', '?']).next().unwrap_or("");
    if let Some(rest) = hostport.strip_prefix('[') {
        return rest.split(']').next().unwrap_or("");
    }
    match hostport.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => host,
        _ => hostport,
    }
}

/// Loopback only: the single no-TLS case (dev).
/// Public so `main` can re-validate the selected (reader) DSN immediately
/// before `db::connect`.
pub fn dsn_host_is_loopback(url: &str) -> bool {
    let host = dsn_host(url).to_ascii_lowercase();
    host == "localhost" || host == "::1" || host.starts_with("127.")
}

/// Enforce `sslmode=require` outside loopback for the named DSN var.
/// Loopback without TLS passes with an explicit WARNING (dev only);
/// anything else is a loud startup error so reader/worker credentials
/// never travel in cleartext.
fn ensure_dsn_tls(dsn: &str, var_name: &str) -> Result<(), String> {
    if dsn_requires_ssl(dsn) {
        return Ok(());
    }
    if dsn_host_is_loopback(dsn) {
        crate::logging::warn(&format!(
            "pilotwave: {var_name} lacks sslmode=require; \
             allowed only because the host is loopback (dev/localhost). \
             Production DSNs must append ?sslmode=require."
        ));
        return Ok(());
    }
    Err(format!(
        "{var_name} must include sslmode=require outside localhost \
         (A02: credentials would travel in cleartext)"
    ))
}

/// Minimal mailbox validation (core has no `lettre` dependency).
/// Optional absolute-path variable: absent/empty => `None`;
/// present but relative => loud error (fail-closed).
fn optional_absolute(env: &Env, name: &str) -> Result<Option<PathBuf>, String> {
    match env.get(name) {
        None => Ok(None),
        Some(raw) if raw.trim().is_empty() => Ok(None),
        Some(raw) => {
            let path = PathBuf::from(raw.trim());
            if !path.is_absolute() {
                return Err(format!("{name} must be an absolute path"));
            }
            Ok(Some(path))
        }
    }
}

/// Validate a root path: reject filesystem roots, the user's home
/// directory, symlinked/junction roots and (on Windows) reserved names
/// (fail-closed path policy).
pub fn validate_root(root: &std::path::Path) -> Result<(), String> {
    #[cfg(unix)]
    if root == std::path::Path::new("/") {
        return Err("root must not be '/'".to_owned());
    }
    #[cfg(windows)]
    {
        // `C:\` or `\\server\share`: nothing below the root itself.
        if root.has_root()
            && !root
                .components()
                .any(|c| matches!(c, std::path::Component::Normal(_)))
        {
            return Err(format!(
                "root must not be a drive/share root: {}",
                root.display()
            ));
        }
        if let Some(reason) = crate::fsutil::windows_unsafe_component(root) {
            return Err(format!("root has an unsafe name: {reason}"));
        }
    }
    if let Some(home) = std::env::home_dir()
        && crate::fsutil::paths_eq(root, &home)
    {
        return Err("root must not be the home directory".to_owned());
    }
    if let Ok(meta) = std::fs::symlink_metadata(root)
        && crate::fsutil::is_link_like(&meta)
    {
        let kind = if cfg!(windows) {
            "symlink or junction"
        } else {
            "symlink"
        };
        return Err(format!("root must not be a {kind}: {}", root.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_vars() -> Vec<(&'static str, &'static str)> {
        vec![("PILOTWAVE_DATABASE_URL", "postgres://u:p@127.0.0.1/db")]
    }

    fn test_env(extra: &[(&str, &str)]) -> Env {
        let values = base_vars()
            .into_iter()
            .chain(extra.iter().copied())
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        Env {
            values,
            read_process_env: false,
        }
    }

    #[test]
    fn from_env_basic() {
        let cfg = DbConfig::from_env(&test_env(&[])).unwrap();
        assert_eq!(cfg.task_timeout, Duration::from_secs(30));
        assert_eq!(cfg.reaper_timeout, Duration::from_secs(300));
        assert!(!cfg.skip_grant_check);
    }

    #[test]
    fn poll_min_max() {
        assert!(
            DbConfig::from_env(&test_env(&[
                ("PILOTWAVE_POLL_MIN_MS", "5000"),
                ("PILOTWAVE_POLL_MAX_MS", "1000"),
            ]))
            .is_err()
        );
    }

    #[test]
    fn is_alive_probe() {
        let probe = IsAliveConfig::from_env(&Env {
            values: vec![(
                "PILOTWAVE_DATABASE_URL_RO".to_owned(),
                "postgres://reader:lector@127.0.0.1/db".to_owned(),
            )],
            read_process_env: false,
        })
        .unwrap();
        assert_eq!(probe.database_url, "postgres://reader:lector@127.0.0.1/db");
    }

    #[test]
    fn boolean_parses_django_environ_variants() {
        for (raw, expected) in [
            ("True", true),
            ("true", true),
            ("1", true),
            ("yes", true),
            ("on", true),
            ("False", false),
            ("0", false),
            ("no", false),
            ("off", false),
        ] {
            let env = Env {
                values: vec![("PILOTWAVE_B".to_owned(), raw.to_owned())],
                read_process_env: false,
            };
            assert_eq!(env.boolean("PILOTWAVE_B", false).unwrap(), expected);
        }
        let env = Env {
            values: vec![("PILOTWAVE_B".to_owned(), "quizas".to_owned())],
            read_process_env: false,
        };
        assert!(env.boolean("PILOTWAVE_B", true).is_err());
    }

    #[test]
    fn requeridos_y_rangos_fallan_alto() {
        assert!(
            DbConfig::from_env(&test_env(&[(
                "PILOTWAVE_DATABASE_URL",
                "postgres://u:p@db.example.com/db"
            )]))
            .is_err()
        );
        assert!(
            DbConfig::from_env(&test_env(&[
                ("PILOTWAVE_POLL_MIN_MS", "5000"),
                ("PILOTWAVE_POLL_MAX_MS", "1000")
            ]))
            .is_err()
        );
        assert!(DbConfig::from_env(&test_env(&[("PILOTWAVE_MAX_ATTEMPTS", "0")])).is_err());
        assert!(DbConfig::from_env(&test_env(&[("PILOTWAVE_MAX_ATTEMPTS", "xx")])).is_err());
        assert!(DbConfig::from_env(&test_env(&[("PILOTWAVE_RECYCLE_N", "0")])).is_err());
        assert!(DbConfig::from_env(&test_env(&[("PILOTWAVE_RECYCLE_N", "xx")])).is_err());
    }

    #[test]
    fn intentos_y_reciclaje_defaults_y_rechazan_cero() {
        let cfg = DbConfig::from_env(&test_env(&[])).unwrap();
        assert_eq!(cfg.max_attempts, 5);
        assert_eq!(cfg.recycle_n, 5_000);
        assert_eq!(
            DbConfig::from_env(&test_env(&[("PILOTWAVE_MAX_ATTEMPTS", "3")]))
                .unwrap()
                .max_attempts,
            3
        );
        assert_eq!(
            DbConfig::from_env(&test_env(&[("PILOTWAVE_RECYCLE_N", "25")]))
                .unwrap()
                .recycle_n,
            25
        );
    }

    #[test]
    fn debug_redacts_secrets() {
        let shown = format!("{:?}", DbConfig::from_env(&test_env(&[])).unwrap());
        assert!(!shown.contains("postgres://u:p@"));
        assert!(shown.contains("<redacted>"));
    }

    #[test]
    fn ro_opcional_para_cli_solo_lectura() {
        let cfg = DbConfig::from_env(&test_env(&[])).unwrap();
        assert_eq!(cfg.database_url_ro, None);
        assert_eq!(cfg.read_database_url(), cfg.database_url.as_str());

        let cfg = DbConfig::from_env(&test_env(&[("PILOTWAVE_DATABASE_URL_RO", "  ")])).unwrap();
        assert_eq!(cfg.database_url_ro, None);

        let cfg = DbConfig::from_env(&test_env(&[(
            "PILOTWAVE_DATABASE_URL_RO",
            "postgres://reader:lector@127.0.0.1/db",
        )]))
        .unwrap();
        assert_eq!(
            cfg.database_url_ro.as_deref(),
            Some("postgres://reader:lector@127.0.0.1/db")
        );
        assert_eq!(
            cfg.read_database_url(),
            "postgres://reader:lector@127.0.0.1/db"
        );
        let shown = format!("{cfg:?}");
        assert!(!shown.contains("lector"));
    }

    #[test]
    fn dsn_sin_sslmode_solo_loopback_con_warning() {
        assert!(DbConfig::from_env(&test_env(&[])).is_ok());
        assert!(
            DbConfig::from_env(&test_env(&[(
                "PILOTWAVE_DATABASE_URL",
                "postgres://u:p@db.example.com/db"
            )]))
            .is_err()
        );
        assert!(
            DbConfig::from_env(&test_env(&[(
                "PILOTWAVE_DATABASE_URL",
                "postgres://u:p@db.example.com/db?sslmode=require"
            )]))
            .is_ok()
        );
        assert!(
            DbConfig::from_env(&test_env(&[(
                "PILOTWAVE_DATABASE_URL",
                "postgres://u:p@db.example.com/db?sslmode=disable"
            )]))
            .is_err()
        );
        assert!(
            DbConfig::from_env(&test_env(&[(
                "PILOTWAVE_DATABASE_URL",
                "postgres://u:p@localhost:5432/db"
            )]))
            .is_ok()
        );
        assert!(
            DbConfig::from_env(&test_env(&[(
                "PILOTWAVE_DATABASE_URL",
                "postgres://u:p@[::1]/db"
            )]))
            .is_ok()
        );
    }

    #[test]
    fn pid_y_log_son_opcionales_y_deben_ser_absolutos() {
        let cfg = DbConfig::from_env(&test_env(&[])).unwrap();
        assert_eq!(cfg.pid_file, None);
        assert_eq!(cfg.log_file, None);
        // Platform-absolute: `/run/...` is not absolute on Windows.
        let base = std::env::temp_dir();
        let pid = base.join("pilotwave-worker.pid");
        let log = base.join("pilotwave-worker.log");
        let pid_raw = pid.to_string_lossy().into_owned();
        let log_raw = log.to_string_lossy().into_owned();
        let cfg = DbConfig::from_env(&test_env(&[
            ("PILOTWAVE_PID_FILE", pid_raw.as_str()),
            ("PILOTWAVE_LOG_FILE", log_raw.as_str()),
        ]))
        .unwrap();
        assert_eq!(cfg.pid_file, Some(pid));
        assert_eq!(cfg.log_file, Some(log));
        assert!(DbConfig::from_env(&test_env(&[("PILOTWAVE_PID_FILE", "relativa.pid")])).is_err());
    }

    #[test]
    fn validate_root_rechaza_raices_peligrosas_y_acepta_un_root_normal() {
        // Filesystem root: always rejected.
        #[cfg(unix)]
        assert!(validate_root(std::path::Path::new("/")).is_err());
        #[cfg(windows)]
        assert!(validate_root(std::path::Path::new(r"C:\")).is_err());
        // Home directory: rejected (case-insensitive on Windows).
        if let Some(home) = std::env::home_dir() {
            assert!(validate_root(&home).is_err());
            #[cfg(windows)]
            {
                let shouted = std::path::PathBuf::from(home.to_string_lossy().to_uppercase());
                assert!(validate_root(&shouted).is_err());
            }
        }
        // A plain owned directory is accepted.
        let dir = std::env::temp_dir().join(format!(
            "pw-root-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(validate_root(&dir), Ok(()));
        #[cfg(windows)]
        assert!(validate_root(std::path::Path::new(r"C:\tmp\CON")).is_err());
        // Symlinked (or junctioned) roots are rejected when the link exists.
        let link = dir.with_extension("link");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&dir, &link).unwrap();
            assert!(validate_root(&link).is_err());
            std::fs::remove_file(&link).unwrap();
        }
        #[cfg(windows)]
        if std::os::windows::fs::symlink_dir(&dir, &link).is_ok() {
            assert!(validate_root(&link).is_err());
            std::fs::remove_dir(&link).unwrap();
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn skip_grant_check_default_off_y_acepta_opt_in() {
        assert!(!DbConfig::from_env(&test_env(&[])).unwrap().skip_grant_check);
        assert!(
            DbConfig::from_env(&test_env(&[("PILOTWAVE_SKIP_GRANT_CHECK", "true")]))
                .unwrap()
                .skip_grant_check
        );
        assert!(
            DbConfig::from_env(&test_env(&[("PILOTWAVE_SKIP_GRANT_CHECK", "quizas")])).is_err()
        );
    }

    #[test]
    fn is_alive_solo_con_reader_sin_worker_ni_smtp() {
        // Platform-absolute pid path: `/run/...` is not absolute on Windows.
        let pid = std::env::temp_dir().join("pilotwave-worker.pid");
        let pid_raw = pid.to_string_lossy().into_owned();
        let probe = IsAliveConfig::from_env(&Env {
            values: vec![
                (
                    "PILOTWAVE_DATABASE_URL_RO".to_owned(),
                    "postgres://reader:lector@127.0.0.1/db".to_owned(),
                ),
                ("PILOTWAVE_PID_FILE".to_owned(), pid_raw),
            ],
            read_process_env: false,
        })
        .unwrap();
        assert_eq!(probe.database_url, "postgres://reader:lector@127.0.0.1/db");
        assert_eq!(probe.database_url_var, "PILOTWAVE_DATABASE_URL_RO");
        assert_eq!(probe.pid_file, Some(pid));
    }

    #[test]
    fn is_alive_prefiere_reader_y_acepta_solo_worker() {
        let probe = IsAliveConfig::from_env(&Env {
            values: vec![
                (
                    "PILOTWAVE_DATABASE_URL".to_owned(),
                    "postgres://u:p@127.0.0.1/db".to_owned(),
                ),
                (
                    "PILOTWAVE_DATABASE_URL_RO".to_owned(),
                    "postgres://reader:lector@127.0.0.1/db".to_owned(),
                ),
            ],
            read_process_env: false,
        })
        .unwrap();
        assert_eq!(probe.database_url, "postgres://reader:lector@127.0.0.1/db");
        assert_eq!(probe.database_url_var, "PILOTWAVE_DATABASE_URL_RO");

        let probe = IsAliveConfig::from_env(&Env {
            values: vec![(
                "PILOTWAVE_DATABASE_URL".to_owned(),
                "postgres://u:p@127.0.0.1/db".to_owned(),
            )],
            read_process_env: false,
        })
        .unwrap();
        assert_eq!(probe.database_url, "postgres://u:p@127.0.0.1/db");
        assert_eq!(probe.database_url_var, "PILOTWAVE_DATABASE_URL");
        assert_eq!(probe.pid_file, None);
    }

    #[test]
    fn is_alive_sin_dsn_falla_y_remoto_exige_ssl() {
        let err = IsAliveConfig::from_env(&Env {
            values: vec![],
            read_process_env: false,
        })
        .expect_err("sin DSN");
        assert!(err.contains("PILOTWAVE_DATABASE_URL_RO"));

        let probe = IsAliveConfig::from_env(&Env {
            values: vec![
                ("PILOTWAVE_DATABASE_URL_RO".to_owned(), "   ".to_owned()),
                (
                    "PILOTWAVE_DATABASE_URL".to_owned(),
                    "postgres://u:p@127.0.0.1/db".to_owned(),
                ),
            ],
            read_process_env: false,
        })
        .unwrap();
        assert_eq!(probe.database_url_var, "PILOTWAVE_DATABASE_URL");

        assert!(
            IsAliveConfig::from_env(&Env {
                values: vec![(
                    "PILOTWAVE_DATABASE_URL_RO".to_owned(),
                    "postgres://reader:lector@db.example.com/db".to_owned(),
                )],
                read_process_env: false,
            })
            .is_err()
        );
        assert!(
            IsAliveConfig::from_env(&Env {
                values: vec![(
                    "PILOTWAVE_DATABASE_URL_RO".to_owned(),
                    "postgres://reader:lector@db.example.com/db?sslmode=require".to_owned(),
                )],
                read_process_env: false,
            })
            .is_ok()
        );
        assert!(
            IsAliveConfig::from_env(&Env {
                values: vec![
                    (
                        "PILOTWAVE_DATABASE_URL_RO".to_owned(),
                        "postgres://reader:lector@127.0.0.1/db".to_owned(),
                    ),
                    ("PILOTWAVE_PID_FILE".to_owned(), "relativa.pid".to_owned()),
                ],
                read_process_env: false,
            })
            .is_err()
        );
    }
}
