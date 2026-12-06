//! Worker logic: claim, processing and loops.
//!
//! `main.rs` stays a thin bootstrap (parse, config, dispatch without DB)
//! and delegates here for oneshots (`status`/`is-alive`/`inspect`/`list`/single `run`)
//! and loops (`run --fg` / `run --bg-child`). Messages, exit codes and
//! stdout/stderr stay unchanged.

use std::time::Duration;

use std::process::ExitCode;

use crate::cli::{self, DaemonInfo};
use crate::config::DbConfig;

use crate::QueueScope;
use crate::daemon;
use crate::db::models::{ClaimedTask, ListQuery};
use crate::db::{self, PostgresTaskStore, TaskStore};
use crate::heartbeat;
use crate::logging;
use crate::retry;
use crate::task::{TaskContext, TaskError, TaskHandler, TaskOutcome};

/// Unified worker result (errors already printed by the caller).
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Boxed `InvalidInput` error (inspect/claim with invalid id, unconfigured
/// daemon paths). Centralizes the `io::Error(InvalidInput)` sites.
pub fn invalid_input(msg: String) -> Box<dyn std::error::Error> {
    Box::new(std::io::Error::new(std::io::ErrorKind::InvalidInput, msg))
        as Box<dyn std::error::Error>
}

/// Maximum daemon age before self-recycling: 7 days.
/// Combined with `PILOTWAVE_RECYCLE_N` (by tasks); whichever hits first wins.
const RECYCLE_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Bounded wait for the `is-alive` heartbeat `SELECT`: postgres may accept
/// the connection and then stall the query/response, and `db::connect` only
/// bounds acquisition. Without this the cron probe hangs without its
/// promised one-line result.
const IS_ALIVE_HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(5);

/// How the persistent loop ended: clean shutdown (exit 0) or
/// self-recycle (exit 75, the keep-alive restarts without alerting).
pub enum LoopEnd {
    Shutdown,
    Recycle,
}

/// What one cycle contributes to the heartbeat: id of the touched task,
/// its failure code (`None` on success or clean requeue -- in practice a
/// transient also leaves a code, see `handle_claimed`) and the observed
/// depth (for `queue_depth_seen`).
pub struct CycleBeat {
    pub task_id: String,
    pub error_code: Option<String>,
    pub queue_depth_seen: i64,
    pub orphan_depth_seen: i64,
}

/// Self-recycling by task count. Pure function, testable.
pub(crate) fn should_recycle_tasks(processed: u64, recycle_n: u64) -> bool {
    processed >= recycle_n
}

/// Self-recycling by age (7 days). Pure function, testable.
pub(crate) fn should_recycle_age(uptime: Duration, max_age: Duration) -> bool {
    uptime >= max_age
}

/// Idle delay between polls: `poll_min` until 20 consecutive empty polls,
/// then `poll_max`. Pure function for timer-free testing.
pub(crate) fn idle_delay(empty_streak: u32, poll_min: Duration, poll_max: Duration) -> Duration {
    if empty_streak >= 20 {
        poll_max
    } else {
        poll_min
    }
}

/// DB reconnect backoff (`run --fg` only).
///
/// `failures` counts consecutive failures (1 = first failure).
/// Sequence: 1s -> 2s -> 4s -> 8s -> 16s -> 30s (cap). Pure function for
/// timer- and DB-free testing.
pub(crate) fn db_reconnect_delay(failures: u32) -> Duration {
    let shift = failures.saturating_sub(1).min(5);
    Duration::from_secs((1u64 << shift).min(30))
}

/// Wait for SIGTERM or SIGINT. On Unix listen to both;
/// off Unix, Ctrl-C only.
pub(crate) async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term =
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(sig) => sig,
                Err(_) => {
                    let _ = tokio::signal::ctrl_c().await;
                    return;
                }
            };
        tokio::select! {
            _ = term.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Single connection attempt, with infinite retry + backoff.
///
/// Only for the persistent loop (`run --fg`): one-shots (`status`,
/// `is-alive`, `list`, `inspect`, `run` without `--fg`) use `db::connect` directly and
/// fail loud. Returns `None` when SIGTERM/SIGINT arrives while waiting:
/// the caller exits with `Ok(())` (exit 0).
pub(crate) async fn connect_with_backoff(database_url: &str) -> Option<sqlx::postgres::PgPool> {
    let mut failures: u32 = 0;
    loop {
        match db::connect(database_url).await {
            Ok(pool) => return Some(pool),
            Err(err) => {
                failures = failures.saturating_add(1);
                let delay = db_reconnect_delay(failures);
                logging::warn(&format!(
                    "postgres unavailable (attempt {failures}): {err}; retrying in {}s",
                    delay.as_secs()
                ));
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = shutdown_signal() => {
                        logging::info("shutdown during DB reconnect, exiting");
                        return None;
                    }
                }
            }
        }
    }
}

/// State for orphan-check warnings (transition + 10-minute reminder).
#[derive(Debug, Default)]
pub struct OrphanState {
    pub last_count: i64,
    pub last_warn: Option<std::time::Instant>,
    pub initialized: bool,
}

/// Worker oneshot/loop: `config` for scope, `store` for the DB, `handler` for
/// domain execution.
pub struct Worker<H> {
    config: DbConfig,
    scope: QueueScope,
    store: PostgresTaskStore,
    handler: H,
    orphan_depth_seen: std::sync::atomic::AtomicI64,
    orphan_state: std::sync::Mutex<OrphanState>,
}

impl<H: TaskHandler + Send + Sync + 'static> Worker<H> {
    /// Build the worker on an already-connected pool (the caller picks the
    /// connection policy: fail loud in oneshots, backoff in loops).
    pub fn new(config: DbConfig, store: PostgresTaskStore, handler: H) -> Self {
        let scope = QueueScope::new(
            H::QUEUE.to_owned(),
            config.backend_name.clone(),
            H::TASK_PATHS.iter().map(|p| (*p).to_owned()).collect(),
        );
        Self {
            config,
            scope,
            store,
            handler,
            orphan_depth_seen: std::sync::atomic::AtomicI64::new(0),
            orphan_state: std::sync::Mutex::new(OrphanState::default()),
        }
    }

    // The sqlx pool closes by drop on exit (no explicit close: no exit
    // path can silently skip it).
    /// `status`: counts table + already-resolved daemon section.
    ///
    /// The heartbeat row is the canonical liveness source: read from the
    /// DB and shown after the daemon. No row => `never_run` (the sidecar
    /// has not written yet); the local probe stays visible above.
    pub async fn run_status(&self, daemon: Option<&DaemonInfo>) -> Result<()> {
        self.run_status_plain(daemon, false).await
    }

    /// `status` with optional plain (legacy) rendering for the queue table.
    pub async fn run_status_plain(&self, daemon: Option<&DaemonInfo>, plain: bool) -> Result<()> {
        let status = self.store.queue_status().await?;
        if plain {
            println!("{}", cli::render_status_table(&status));
        } else {
            cli::print_status_table(&status);
        }
        if let Some(info) = daemon {
            if plain {
                println!("{}", cli::render_daemon_status(info));
            } else {
                cli::print_daemon_status(info);
            }
        }
        let orphans = self.store.count_orphans().await.unwrap_or(0);
        println!("orphans={orphans}");
        match self.store.read_heartbeat().await? {
            Some(hb) => {
                if plain {
                    println!(
                        "{}",
                        cli::render_heartbeat_status(hb.age_secs, &hb.last_seen, &hb.metadata)
                    );
                } else {
                    cli::print_heartbeat_status_rich(hb.age_secs, &hb.last_seen, &hb.metadata);
                }
            }
            None => {
                if plain {
                    println!("heartbeat: never_run (the sidecar has not written yet)");
                } else {
                    cli::print_heartbeat_never_run_rich();
                }
            }
        }
        Ok(())
    }

    /// `is-alive`: one machine-readable liveness line on stdout (ADR-004).
    ///
    /// Read-only probe over an already-connected store (no `Config` needed):
    /// a single heartbeat `SELECT` through the reader DSN (the caller picks
    /// the pool). Never writes, never signals, never starts anything.
    /// Always returns `Ok` with the explicit code: 0 fresh,
    /// 1 stale/down (restartable), 2 error (alert, never blind-restart) --
    /// `main()` maps `Err` to 1, so no `?` may escape from here.
    ///
    /// Local liveness requires the local daemon: a fresh shared heartbeat
    /// (possibly from another host, or left by a recently stopped local
    /// daemon) must not report the local daemon as alive. `daemon` is the
    /// already-resolved local probe (`main.rs` resolves it before touching
    /// the DB): `NotRunning` => `down` (exit 1, cron restarts),
    /// `NotConfigured` => `error` (exit 2, needs human), only `Running`
    /// proceeds to the heartbeat age check. `None` keeps the legacy
    /// heartbeat-only check (callers without a local probe).
    pub async fn probe_is_alive(
        store: &PostgresTaskStore,
        daemon: Option<&DaemonInfo>,
        max_age_secs: &str,
    ) -> Result<ExitCode> {
        let Ok(max_age) = cli::parse_max_age_secs(max_age_secs) else {
            println!("{}", cli::render_is_alive_error("invalid_max_age_secs"));
            return Ok(ExitCode::from(2));
        };
        match daemon {
            Some(DaemonInfo::Running { .. }) | None => {}
            Some(DaemonInfo::NotRunning) => {
                println!("{}", cli::render_is_alive_down("daemon_not_running"));
                return Ok(ExitCode::from(1));
            }
            Some(DaemonInfo::NotConfigured) => {
                println!("{}", cli::render_is_alive_error("daemon_not_configured"));
                return Ok(ExitCode::from(2));
            }
        }
        let heartbeat =
            match tokio::time::timeout(IS_ALIVE_HEARTBEAT_TIMEOUT, store.read_heartbeat()).await {
                Err(_) => {
                    // stderr, never stdout: the probe line stays machine-readable.
                    eprintln!(
                        "WARN pilotwave-worker: is-alive: heartbeat timed out after {}s",
                        IS_ALIVE_HEARTBEAT_TIMEOUT.as_secs()
                    );
                    println!("{}", cli::render_is_alive_error("heartbeat_read_timeout"));
                    return Ok(ExitCode::from(2));
                }
                Ok(Err(err)) => {
                    // stderr, never stdout: the probe line stays machine-readable.
                    eprintln!("WARN pilotwave-worker: is-alive: heartbeat unreadable: {err}");
                    println!("{}", cli::render_is_alive_error("heartbeat_read_failed"));
                    return Ok(ExitCode::from(2));
                }
                Ok(Ok(heartbeat)) => heartbeat,
            };
        let Some(hb) = heartbeat else {
            println!("{}", cli::render_is_alive_down("no_heartbeat"));
            return Ok(ExitCode::from(1));
        };
        let pid = cli::is_alive_pid(&hb.metadata);
        if hb.age_secs < 0 || (hb.age_secs as u64) <= max_age {
            println!("{}", cli::render_is_alive_fresh(hb.age_secs, &pid));
            Ok(ExitCode::SUCCESS)
        } else {
            println!("{}", cli::render_is_alive_stale(hb.age_secs, &pid));
            Ok(ExitCode::from(1))
        }
    }

    /// `inspect <UUID>`: every field of one row by id (unfiltered).
    /// By default PII is trimmed; with `show_pii` (`--show-pii`, operators
    /// only) print recipient, bodies and full `traceback`.
    pub async fn run_inspect(&self, id: &str, show_pii: bool) -> Result<()> {
        match self.store.inspect(id).await {
            Err(err) => {
                // A non-UUID id blows up the `$1::uuid` cast in Postgres:
                // clean message instead of the raw DB error.
                let msg = cli::format_inspect_error(id, &err.to_string());
                Err(invalid_input(msg))
            }
            Ok(None) => {
                println!("no task exists with id {id}");
                Ok(())
            }
            Ok(Some(task)) => {
                cli::print_inspected_task(&task, show_pii);
                Ok(())
            }
        }
    }

    /// `list <state>`: task table with `--limit`/`--offset`.
    pub async fn run_list(&self, query: &ListQuery) -> Result<()> {
        self.run_list_plain(query, false).await
    }

    /// `list` with optional plain (legacy) rendering for the task table.
    pub async fn run_list_plain(&self, query: &ListQuery, plain: bool) -> Result<()> {
        let tasks = self.store.list_tasks(query).await?;
        if plain {
            cli::print_task_list(&tasks);
        } else {
            cli::print_task_list_rich(&tasks);
        }
        Ok(())
    }

    /// `list orphans`: global unscoped listing of orphaned tasks.
    pub async fn run_list_orphans(&self, pagination: &cli::Pagination) -> Result<()> {
        self.run_list_orphans_plain(pagination, false).await
    }

    pub async fn run_list_orphans_plain(
        &self,
        pagination: &cli::Pagination,
        plain: bool,
    ) -> Result<()> {
        pagination.validate().map_err(invalid_input)?;
        let tasks = self
            .store
            .list_orphans(pagination.limit, pagination.offset)
            .await?;
        if plain {
            cli::print_task_list(&tasks);
        } else {
            cli::print_task_list_rich(&tasks);
        }
        Ok(())
    }

    /// Single `run`: targeted (`--id`) or generic claim, no loop.
    pub async fn run_once(&self, id: Option<&str>) -> Result<()> {
        // Scope metadata only: no secrets or bodies.
        logging::debug(&format!(
            "claim scope queue={} backend={} tasks={} worker_id={}",
            self.scope.queue_name,
            self.config.backend_name,
            self.scope.task_paths.join(","),
            self.config.worker_id
        ));
        let mut processed = 0usize;
        let Some(id) = id else {
            if self.drain_once().await?.is_some() {
                processed = 1;
            }
            println!(
                "processed {} task{}",
                processed,
                if processed == 1 { "" } else { "s" }
            );
            return Ok(());
        };
        // Targeted claim: only when runnable (READY + due + in scope).
        // Same pipeline as the generic one, without the loop.
        match self.store.claim_by_id(id).await {
            Err(err) => {
                let msg = cli::format_inspect_error(id, &err.to_string());
                Err(invalid_input(msg))
            }
            Ok(Some(task)) => {
                self.handle_claimed(&task).await?;
                processed = 1;
                println!(
                    "processed {} task{}",
                    processed,
                    if processed == 1 { "" } else { "s" }
                );
                Ok(())
            }
            Ok(None) => match self.store.inspect(id).await {
                Err(err) => {
                    let msg = cli::format_inspect_error(id, &err.to_string());
                    Err(invalid_input(msg))
                }
                Ok(None) => {
                    logging::info(&format!("no task exists with id {id}"));
                    println!("processed 0 tasks");
                    Ok(())
                }
                Ok(Some(row)) => {
                    logging::info(&format!(
                        "task {id} not runnable: status={} queue={} backend={} task_path={}",
                        row.status, row.queue_name, row.backend_name, row.task_path
                    ));
                    println!("processed 0 tasks");
                    Ok(())
                }
            },
        }
    }

    /// Process an already-claimed task: parse -> disk policy -> SMTP -> finalize.
    /// Return `Ok(Some(code))` when the task finalized `FAILED`,
    /// `Ok(None)` on success or transient requeue; `Err` is DB-only.
    /// The code feeds the heartbeat's `last_error_code`.
    /// Process an already-claimed task. Dispatch on `task_path` via the
    /// configured handler. Return `Ok(Some(code))` when the task finalized
    /// `FAILED`, `Ok(None)` on success or transient requeue; `Err` is
    /// DB-only. The code feeds the heartbeat's `last_error_code`.
    pub async fn handle_claimed(&self, task: &ClaimedTask) -> Result<Option<String>> {
        logging::info(&format!(
            "claimed id={} task_path={} args_bytes={} attempts={}",
            task.id,
            task.task_path,
            task.args_kwargs.len(),
            task.attempts
        ));
        if !self.scope.task_paths.iter().any(|p| p == &task.task_path) {
            let code = "pilotwave_worker.schema_error";
            let detail = format!("unknown task_path: {}", task.task_path);
            self.store
                .finalize_failed(&task.id, code, &db::sanitize_detail(&detail))
                .await?;
            logging::info(&format!("finalized id={} FAILED {code}", task.id));
            return Ok(Some(code.to_owned()));
        }
        let ctx = TaskContext {
            scope: &self.scope,
            attempt: task.attempts as u32,
        };
        let mut fut = Box::pin(self.handler.handle(task, &ctx));
        let handle_outcome = std::future::poll_fn(|cx| {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fut.as_mut().poll(cx))) {
                Ok(std::task::Poll::Ready(result)) => std::task::Poll::Ready(Ok(result)),
                Ok(std::task::Poll::Pending) => std::task::Poll::Pending,
                Err(panic) => std::task::Poll::Ready(Err(panic)),
            }
        })
        .await;

        match handle_outcome {
            Ok(Ok(TaskOutcome::Success)) => {
                self.store.finalize_success(&task.id).await?;
                logging::info(&format!("finalized id={} SUCCESSFUL", task.id));
                Ok(None)
            }
            Ok(Err(TaskError::Permanent { code, detail })) => {
                let detail = db::sanitize_detail(&detail);
                self.store.finalize_failed(&task.id, code, &detail).await?;
                logging::info(&format!("finalized id={} FAILED {code}", task.id));
                Ok(Some(code.to_owned()))
            }
            Ok(Err(TaskError::Transient {
                code: _,
                exhausted_code,
                detail,
            })) => {
                let detail = db::sanitize_detail(&detail);
                self.settle_transient(task, "pilotwave_worker.transient", exhausted_code, detail)
                    .await
            }
            Err(panic) => {
                let msg = if let Some(s) = panic.downcast_ref::<&str>() {
                    (*s).to_owned()
                } else if let Some(s) = panic.downcast_ref::<String>() {
                    s.clone()
                } else {
                    "unknown panic".to_owned()
                };
                let code = "pilotwave_worker.handler_panic";
                let detail = db::sanitize_detail(&format!("handler panicked: {msg}"));
                self.store.finalize_failed(&task.id, code, &detail).await?;
                logging::error(&format!("finalized id={} FAILED {code}: {msg}", task.id));
                Ok(Some(code.to_owned()))
            }
        }
    }

    /// Shared transient disposition: requeue with backoff up to
    /// `max_attempts`, then FAILED with `exhausted_code`. `transient_code`
    /// is returned as the cycle's error code (never persisted).
    async fn settle_transient(
        &self,
        task: &ClaimedTask,
        transient_code: &str,
        exhausted_code: &str,
        detail: String,
    ) -> Result<Option<String>> {
        let store = &self.store;
        if (task.attempts as usize) >= self.config.max_attempts {
            store
                .finalize_failed(&task.id, exhausted_code, &detail)
                .await?;
            logging::info(&format!(
                "finalized id={} FAILED {exhausted_code} attempts={}",
                task.id, task.attempts
            ));
            Ok(Some(exhausted_code.to_owned()))
        } else {
            let delay = retry::backoff_for_attempt(task.attempts)
                .unwrap_or_else(|| std::time::Duration::from_secs(1_800));
            let secs = delay.as_secs() as i64;
            store.requeue_transient(&task.id, secs).await?;
            logging::info(&format!(
                "requeued id={} attempts={} run_after_in={secs}s",
                task.id, task.attempts
            ));
            Ok(Some(transient_code.to_owned()))
        }
    }

    /// One iteration: reap zombies + one generic claim.
    /// Return the heartbeat contribution when there was work (`None` when
    /// the queue was empty). DB errors stay `Err`.
    /// Claim one task without handling it (used by the foreground loop so it
    /// can drive the per-task status/ticker around `handle_claimed`).
    /// Returns the observed due count alongside the claimed task.
    pub async fn claim_one(&self) -> Result<Option<(i64, ClaimedTask)>> {
        let due = self.store.count_due().await?;
        let reaped = self.store.reap_zombies().await?;
        if reaped > 0 {
            logging::info(&format!("reaped {reaped} zombie tasks"));
        }
        logging::debug(&format!("claimable tasks: {due}"));
        match self.store.claim().await? {
            Some(task) => Ok(Some((due, task))),
            None => {
                logging::debug("no claimable tasks");
                Ok(None)
            }
        }
    }

    pub async fn drain_once(&self) -> Result<Option<CycleBeat>> {
        // Global orphan check per cycle (unscoped, all known pairs).
        let orphans = self.store.count_orphans().await.unwrap_or_else(|err| {
            logging::warn(&format!("orphan check failed: {err}"));
            self.orphan_depth_seen
                .load(std::sync::atomic::Ordering::Relaxed)
        });
        self.orphan_depth_seen
            .store(orphans, std::sync::atomic::Ordering::Relaxed);
        self.warn_orphan_transition(orphans);
        match self.claim_one().await? {
            Some((due, task)) => {
                let id = task.id.clone();
                let error_code = self.handle_claimed(&task).await?;
                Ok(Some(CycleBeat {
                    task_id: id,
                    error_code,
                    queue_depth_seen: due,
                    orphan_depth_seen: orphans,
                }))
            }
            None => Ok(None),
        }
    }

    fn warn_orphan_transition(&self, new: i64) {
        let mut state = self.orphan_state.lock().unwrap();
        let now = std::time::Instant::now();
        let mut should_warn = false;
        if !state.initialized {
            state.initialized = true;
            if new > 0 {
                should_warn = true;
            }
        } else if new != state.last_count {
            should_warn = true;
        }
        if !should_warn
            && new > 0
            && state
                .last_warn
                .map(|t| t.elapsed() >= std::time::Duration::from_secs(600))
                .unwrap_or(true)
        {
            should_warn = true;
        }
        if should_warn {
            logging::warn(&format!(
                "orphan depth: {new} (previous {})",
                state.last_count
            ));
            state.last_warn = Some(now);
        }
        state.last_count = new;
    }

    /// Write the heartbeat best-effort: a failure here never aborts
    /// the loop (the reader decides freshness with the 90 s threshold).
    async fn beat(
        &self,
        due_seen: i64,
        processed: u64,
        last_task_id: &Option<String>,
        last_error_code: &Option<String>,
        last_task_attempt: &Option<u32>,
    ) {
        let pid = std::process::id();
        let orphan_depth_seen = self
            .orphan_depth_seen
            .load(std::sync::atomic::Ordering::Relaxed);
        let meta = heartbeat::render_metadata(&heartbeat::BeatCounters {
            queue_name: self.scope.queue_name.clone(),
            queue_depth_seen: due_seen,
            orphan_depth_seen,
            tasks_processed: processed,
            last_task_id: last_task_id.clone(),
            last_error_code: last_error_code.clone(),
            last_task_attempt: *last_task_attempt,
            pid,
            uptime_secs: crate::proc::uptime_secs(pid),
            rss_kb: crate::proc::read_vmrss_kb(pid),
        });
        if let Err(err) = self.store.write_heartbeat(&meta).await {
            logging::warn(&format!("heartbeat write failed: {err}"));
        }
    }

    /// Persistent loop + graceful shutdown + reconnection:
    /// - The daemon child takes the lock BEFORE touching the DB (fail loud
    ///   -> exit 1); the guard lives until the end and releases the lock on
    ///   death.
    /// - Initial connection with infinite backoff (when the DB is down at
    ///   startup, don't exit 1: wait for it to come back).
    /// - An iteration failing on the DB never aborts: log WARN, 1s->30s
    ///   backoff, and carry on. The sqlx pool reconnects on its own at the
    ///   next `acquire`; we only avoid hot-looping a dead DB.
    /// - Sleeping (idle or backoff) always races `shutdown_signal`:
    ///   SIGTERM/SIGINT exits 0 even while waiting on the DB.
    /// - Self-recycling: after `PILOTWAVE_RECYCLE_N` tasks or 7 days,
    ///   return `LoopEnd::Recycle` -> exit 75 so the keep-alive restarts
    ///   and the allocator recovers fragmented memory.
    /// - Heartbeat: beat before the drain (pre-send) and after (updated
    ///   counters), plus a final one before recycling.
    pub async fn run_loop(config: DbConfig, handler: H, is_bg_child: bool) -> Result<LoopEnd> {
        let _pid_guard = if is_bg_child {
            let (pid_path, _) = daemon::paths(&config).map_err(invalid_input)?;
            Some(daemon::acquire(&pid_path).map_err(|err| {
                let kind = match err {
                    daemon::AcquireError::AlreadyRunning(_) => std::io::ErrorKind::AlreadyExists,
                    daemon::AcquireError::Io(_) => std::io::ErrorKind::Other,
                };
                std::io::Error::new(kind, err.to_string())
            })?)
        } else {
            None
        };
        let Some(pool) = connect_with_backoff(&config.database_url).await else {
            // Shutdown during reconnect: clean exit, exit 0.
            return Ok(LoopEnd::Shutdown);
        };
        logging::info("postgres connected (max_connections=1)");
        // Least-privilege check (roadmap R-6): fail loud when the role
        // lacks the minimum GRANTs. Config error, not network: no backoff,
        // exit 1.
        if let Err(err) = db::verify_least_privilege(&pool, config.skip_grant_check).await {
            logging::error(&err);
            return Err(invalid_input(err));
        }
        let reaper_timeout = config.reaper_timeout.as_secs() as i64;
        let worker_id = config.worker_id.clone();
        let scope = db::QueueScope::new(
            H::QUEUE.to_owned(),
            config.backend_name.clone(),
            H::TASK_PATHS.iter().map(|p| (*p).to_owned()).collect(),
        );
        let worker = Self::new(
            config,
            PostgresTaskStore::new(pool, scope, worker_id, H::HEARTBEAT_NAMESPACE.to_owned())
                .with_reaper_timeout(reaper_timeout),
            handler,
        );
        logging::debug(&format!(
            "claim scope queue={} backend={} tasks={} worker_id={}",
            H::QUEUE,
            worker.config.backend_name,
            H::TASK_PATHS.join(","),
            worker.config.worker_id
        ));
        logging::info(&format!(
            "loop {} poll_min={}ms poll_max={}ms",
            if is_bg_child { "bg-child" } else { "fg" },
            worker.config.poll_min.as_millis(),
            worker.config.poll_max.as_millis()
        ));
        let mut empty: u32 = 0;
        let mut db_failures: u32 = 0;
        let mut processed: u64 = 0;
        let mut last_task_id: Option<String> = None;
        let mut last_error_code: Option<String> = None;
        let mut last_task_attempt: Option<u32> = None;
        // `due_seen` feeds `queue_depth_seen`: the beat before the first
        // drain uses 0 (the queue has not been seen yet).
        let mut due_seen: i64 = 0;
        let started = std::time::Instant::now();
        loop {
            // Recycle before claiming the next task (never mid-send). The
            // final beat leaves the row fresh so the keep-alive can tell a
            // recycle apart from a death.
            if should_recycle_tasks(processed, worker.config.recycle_n)
                || should_recycle_age(started.elapsed(), RECYCLE_MAX_AGE)
            {
                logging::info(&format!(
                    "self-recycle: processed={processed} uptime_secs={}",
                    started.elapsed().as_secs()
                ));
                worker
                    .beat(
                        due_seen,
                        processed,
                        &last_task_id,
                        &last_error_code,
                        &last_task_attempt,
                    )
                    .await;
                return Ok(LoopEnd::Recycle);
            }
            // Pre-drain beat (before each send; with a 30 s send this is
            // the one keeping the row fresh).
            worker
                .beat(
                    due_seen,
                    processed,
                    &last_task_id,
                    &last_error_code,
                    &last_task_attempt,
                )
                .await;
            cli::print_fg_status("Fetching next task…");
            match worker.claim_one().await {
                Ok(maybe) => {
                    db_failures = 0;
                    let did_work = maybe.is_some();
                    if let Some((due, task)) = maybe {
                        let task_start = std::time::Instant::now();
                        let timeout_secs = worker.config.task_timeout.as_secs();
                        cli::print_fg_status(&format!(
                            "Working on {} [0s / {}s]",
                            task.id, timeout_secs
                        ));

                        // Ticker: refresh the working line with elapsed time.
                        let ticker_id = task.id.clone();
                        let ticker_handle = tokio::spawn(async move {
                            let mut elapsed: u64 = 0;
                            let mut warned = false;
                            loop {
                                tokio::time::sleep(Duration::from_secs(1)).await;
                                elapsed = elapsed.saturating_add(1);
                                eprint!(
                                    "\r\x1b[2KWorking on {} [{}s / {}s]",
                                    ticker_id, elapsed, timeout_secs
                                );
                                use std::io::Write;
                                let _ = std::io::stderr().flush();
                                if !warned && timeout_secs > 0 && elapsed >= timeout_secs {
                                    warned = true;
                                    eprintln!(
                                        "\nwarning: task {} has been running for {}s (timeout {}s)",
                                        ticker_id, elapsed, timeout_secs
                                    );
                                }
                            }
                        });

                        let handle_result = worker.handle_claimed(&task).await;
                        let elapsed = task_start.elapsed();
                        logging::info(&format!(
                            "task {} finished in {}s",
                            task.id,
                            elapsed.as_secs()
                        ));

                        ticker_handle.abort();
                        let _ = ticker_handle.await;

                        match handle_result {
                            Ok(error_code) => {
                                processed = processed.saturating_add(1);
                                let success = error_code.is_none();
                                let requeued = matches!(
                                    error_code.as_deref(),
                                    Some("pilotwave_worker.transient")
                                );
                                cli::print_fg_task_result(
                                    &cli::format_fg_timestamp(),
                                    &task.id,
                                    success,
                                    requeued,
                                    error_code.as_deref(),
                                );
                                last_task_id = Some(task.id.clone());
                                last_error_code = error_code;
                                last_task_attempt = Some(task.attempts as u32);
                                due_seen = due;
                            }
                            Err(err) => {
                                db_failures = db_failures.saturating_add(1);
                                let delay = db_reconnect_delay(db_failures);
                                logging::warn(&format!(
                                    "db error (consecutive failure {db_failures}): {err}; retrying in {}s",
                                    delay.as_secs()
                                ));
                                cli::print_fg_status("Idle — waiting for tasks");
                                tokio::select! {
                                    _ = tokio::time::sleep(delay) => {}
                                    _ = shutdown_signal() => {
                                        logging::info("shutdown requested, exiting");
                                        break;
                                    }
                                }
                                continue;
                            }
                        }
                    }
                    // Post-drain beat (after each send, with counters
                    // already updated).
                    worker
                        .beat(
                            due_seen,
                            processed,
                            &last_task_id,
                            &last_error_code,
                            &last_task_attempt,
                        )
                        .await;
                    empty = if did_work { 0 } else { empty.saturating_add(1) };
                    let delay = idle_delay(empty, worker.config.poll_min, worker.config.poll_max);
                    cli::print_fg_status("Idle — waiting for tasks");
                    tokio::select! {
                        _ = tokio::time::sleep(delay) => {}
                        _ = shutdown_signal() => {
                            logging::info("shutdown requested, exiting");
                            break;
                        }
                    }
                }
                Err(err) => {
                    db_failures = db_failures.saturating_add(1);
                    let delay = db_reconnect_delay(db_failures);
                    logging::warn(&format!(
                        "db error (consecutive failure {db_failures}): {err}; retrying in {}s",
                        delay.as_secs()
                    ));
                    // Leave `empty` alone: it counts empty polls, not failures.
                    cli::print_fg_status("Idle — waiting for tasks");
                    tokio::select! {
                        _ = tokio::time::sleep(delay) => {}
                        _ = shutdown_signal() => {
                            logging::info("shutdown requested, exiting");
                            break;
                        }
                    }
                }
            }
        }
        // The pool drops here (no silent close path).
        Ok(LoopEnd::Shutdown)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_delay_usa_min_hasta_20_vacios_y_luego_max() {
        let min = Duration::from_millis(1_500);
        let max = Duration::from_millis(5_000);
        assert_eq!(idle_delay(0, min, max), min);
        assert_eq!(idle_delay(19, min, max), min);
        assert_eq!(idle_delay(20, min, max), max);
        assert_eq!(idle_delay(1_000, min, max), max);
        assert_eq!(idle_delay(u32::MAX, min, max), max);
    }

    #[test]
    fn db_reconnect_backoff_dobla_hasta_30s() {
        assert_eq!(db_reconnect_delay(1), Duration::from_secs(1));
        assert_eq!(db_reconnect_delay(2), Duration::from_secs(2));
        assert_eq!(db_reconnect_delay(3), Duration::from_secs(4));
        assert_eq!(db_reconnect_delay(4), Duration::from_secs(8));
        assert_eq!(db_reconnect_delay(5), Duration::from_secs(16));
        assert_eq!(db_reconnect_delay(6), Duration::from_secs(30));
        assert_eq!(db_reconnect_delay(7), Duration::from_secs(30));
        assert_eq!(db_reconnect_delay(u32::MAX), Duration::from_secs(30));
    }

    #[test]
    fn recycle_dispara_por_tareas_y_por_edad() {
        assert!(!should_recycle_tasks(0, 5_000));
        assert!(!should_recycle_tasks(4_999, 5_000));
        assert!(should_recycle_tasks(5_000, 5_000));
        assert!(should_recycle_tasks(5_001, 5_000));
        // Invalid config (recycle_n=0) never reaches here (config rejects
        // it), but the helper must not ask for more than the counter holds.
        assert!(should_recycle_tasks(0, 0));
        // Age: 7 days.
        assert_eq!(RECYCLE_MAX_AGE, Duration::from_secs(7 * 24 * 60 * 60));
        assert!(!should_recycle_age(
            RECYCLE_MAX_AGE - Duration::from_secs(1),
            RECYCLE_MAX_AGE
        ));
        assert!(should_recycle_age(RECYCLE_MAX_AGE, RECYCLE_MAX_AGE));
        assert!(should_recycle_age(
            RECYCLE_MAX_AGE + Duration::from_secs(1),
            RECYCLE_MAX_AGE
        ));
    }
}
