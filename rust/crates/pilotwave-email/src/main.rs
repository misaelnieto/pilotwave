#![allow(dead_code, unused)]
//! `pilotwave-email` — worker binary for the `pilotwave.email` queue.

mod attachments;
mod config;
mod doctor;
mod handler;
mod mailer;

use std::process::ExitCode;

use clap::Parser;
use config::EmailConfig;
use handler::EmailHandler;
use pilotwave::cli::Cli;
use pilotwave::config::{DbConfig, Env, IsAliveConfig};
use pilotwave::daemon;
use pilotwave::db;
use pilotwave::logging;
use pilotwave::task::WorkerSpec;
use pilotwave::worker::{self, Worker};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run().await {
        Ok(code) => code,
        Err(err) => {
            logging::error(&format!("fatal: {err}"));
            ExitCode::from(1)
        }
    }
}

async fn run() -> worker::Result<ExitCode> {
    let cli = Cli::parse_for("pilotwave-email", "Drain the django-tasks-db email queue");
    logging::set_verbose(cli.verbose);
    logging::set_quiet(cli.quiet);
    let one_shot =
        !matches!(&cli.command, pilotwave::cli::Command::Run(args) if args.fg || args.bg_child);
    logging::set_one_shot(one_shot);
    let is_loop_cmd =
        matches!(&cli.command, pilotwave::cli::Command::Run(args) if args.fg || args.bg_child);
    let mute_warnings = !cli.verbose;
    let is_alive_cmd = matches!(cli.command, pilotwave::cli::Command::IsAlive(_));
    if is_alive_cmd {
        logging::set_mute_warnings(true);
    } else {
        logging::set_mute_warnings(mute_warnings);
    }

    // `log` never touches the DB.
    if let pilotwave::cli::Command::Log(args) = &cli.command {
        let env = match &cli.env {
            Some(p) => Env::load_from(p),
            None => Env::load(),
        }
        .map_err(|e| {
            Box::<dyn std::error::Error>::from(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                e,
            ))
        })?;
        let config = DbConfig::from_env_read_only(&env).map_err(|e| {
            Box::<dyn std::error::Error>::from(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                e,
            ))
        })?;
        if mute_warnings && !cli.quiet {
            let n = logging::warning_count();
            if n > 0 {
                logging::print_warning_summary(n);
            }
        }
        if let Err(err) = pilotwave::log::run_log(&config, args).await {
            return Ok(ExitCode::from(1));
        }
        return Ok(ExitCode::SUCCESS);
    }

    // doctor: wave-specific preflight, no DB required.
    if matches!(cli.command, pilotwave::cli::Command::Doctor) {
        let env = match &cli.env {
            Some(p) => Env::load_from(p),
            None => Env::load(),
        };
        match env {
            Ok(env) => match crate::doctor::run(&env) {
                Ok(()) => return Ok(ExitCode::SUCCESS),
                Err(err) => {
                    return Ok(ExitCode::from(1));
                }
            },
            Err(err) => {
                eprintln!("error: {err}");
                return Err(Box::<dyn std::error::Error>::from(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    err,
                )));
            }
        }
    }

    // is-alive: read-only probe, no SMTP/worker config required.
    if let pilotwave::cli::Command::IsAlive(args) = &cli.command {
        let is_alive = true;
        let bad_config = |msg: String| -> worker::Result<ExitCode> {
            if is_alive {
                eprintln!("error: {msg}");
                println!("{}", pilotwave::cli::render_is_alive_error("bad_config"));
                return Ok(ExitCode::from(2));
            }
            Err(msg.into())
        };
        let env = match &cli.env {
            Some(p) => Env::load_from(p),
            None => Env::load(),
        };
        let env = match env {
            Ok(e) => e,
            Err(msg) => return bad_config(msg),
        };
        let iso = match IsAliveConfig::from_env(&env) {
            Ok(i) => i,
            Err(msg) => return bad_config(msg),
        };
        let daemon_info = Some(daemon::describe_pid_file(iso.pid_file.as_ref()));
        let pool = db::connect(&iso.database_url).await.map_err(|e| {
            eprintln!("error: database unavailable: {e}");
            // best-effort bad_config not applicable; return fatal
            Box::<dyn std::error::Error>::from(std::io::Error::other(e.to_string()))
        })?;
        let scope = db::QueueScope::new(
            pilotwave::contract::QUEUE_EMAIL.to_owned(),
            pilotwave::contract::BACKEND_DEFAULT.to_owned(),
            vec![pilotwave::contract::TASK_EMAIL.to_owned()],
        );
        let store = db::PostgresTaskStore::new(
            pool,
            scope,
            "pilotwave-email".to_owned(),
            "pilotwave.email".to_owned(),
        );
        let code = Worker::<EmailHandler>::probe_is_alive(
            &store,
            daemon_info.as_ref(),
            &args.max_age_secs,
        )
        .await?;
        return Ok(code);
    }

    let env = match &cli.env {
        Some(p) => Env::load_from(p),
        None => Env::load(),
    }
    .map_err(|e| {
        Box::<dyn std::error::Error>::from(std::io::Error::new(std::io::ErrorKind::InvalidInput, e))
    })?;
    let is_read_only = matches!(
        cli.command,
        pilotwave::cli::Command::Status
            | pilotwave::cli::Command::Inspect(_)
            | pilotwave::cli::Command::List(_)
    );
    let config = if is_read_only {
        DbConfig::from_env_read_only(&env)
    } else {
        DbConfig::from_env(&env)
    }
    .map_err(|e| {
        Box::<dyn std::error::Error>::from(std::io::Error::new(std::io::ErrorKind::InvalidInput, e))
    })?;

    let email_config = if is_read_only {
        None
    } else {
        Some(EmailConfig::from_env(&env).map_err(|e| {
            Box::<dyn std::error::Error>::from(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                e,
            ))
        })?)
    };

    logging::debug(&format!("config: {config:?}"));
    logging::info(&format!(
        "starting worker_id={} queue={} backend={} tasks={}",
        config.worker_id,
        handler::EmailHandler::QUEUE,
        config.backend_name,
        handler::EmailHandler::TASK_PATHS.join(",")
    ));

    // --bg parent.
    if matches!(&cli.command, pilotwave::cli::Command::Run(args) if args.bg && !args.bg_child) {
        if mute_warnings && !cli.quiet {
            let n = logging::warning_count();
            if n > 0 {
                logging::print_warning_summary(n);
            }
        }
        eprintln!("starting daemon...");
        return match daemon::run_bg_parent(&config, cli.verbose, cli.env.as_deref()) {
            Ok(daemon::BgOutcome::AlreadyRunning(pid)) => {
                logging::info(&format!("already running pid={pid}"));
                Ok(ExitCode::SUCCESS)
            }
            Ok(daemon::BgOutcome::Started(pid)) => {
                println!("started pid={pid}");
                logging::info(&format!("daemon started pid={pid}"));
                Ok(ExitCode::SUCCESS)
            }
            Err(err) => {
                eprintln!("error: {err}");
                Err(err)
            }
        };
    }

    // stop.
    if matches!(cli.command, pilotwave::cli::Command::Stop) {
        if mute_warnings && !cli.quiet {
            let n = logging::warning_count();
            if n > 0 {
                logging::print_warning_summary(n);
            }
        }
        if let Some(pid_path) = config.pid_file.as_ref()
            && let daemon::LockState::Running(pid) = daemon::check(pid_path)
        {
            eprintln!("stopping daemon pid={pid} (SIGTERM, up to 35s)...");
        }
        return match daemon::run_stop(&config) {
            Ok(daemon::StopOutcome::AlreadyStopped) => {
                println!("{}", pilotwave::cli::render_stop_not_running());
                Ok(ExitCode::SUCCESS)
            }
            Ok(daemon::StopOutcome::Stopped { pid, forced }) => {
                println!("{}", pilotwave::cli::render_stop_done(pid, forced));
                Ok(ExitCode::SUCCESS)
            }
            Err(err) => {
                eprintln!("error: {err}");
                Err(err)
            }
        };
    }

    let is_loop =
        matches!(&cli.command, pilotwave::cli::Command::Run(args) if args.fg || args.bg_child);
    if is_loop {
        if mute_warnings && !cli.quiet {
            let n = logging::warning_count();
            if n > 0 {
                logging::print_warning_summary(n);
            }
        }
        let is_bg_child =
            matches!(&cli.command, pilotwave::cli::Command::Run(args) if args.bg_child);
        let ec = email_config.clone().unwrap_or_else(|| EmailConfig {
            smtp_host: String::new(),
            smtp_port: 587,
            smtp_use_tls: true,
            smtp_username: None,
            smtp_password: None,
            from_email: String::new(),
            attachment_roots: Vec::new(),
        });
        let handler = EmailHandler::new(config.clone(), ec);
        return match Worker::run_loop(config, handler, is_bg_child).await? {
            worker::LoopEnd::Shutdown => Ok(ExitCode::SUCCESS),
            worker::LoopEnd::Recycle => Ok(ExitCode::from(75)),
        };
    }

    let daemon_info = if matches!(cli.command, pilotwave::cli::Command::Status) {
        Some(daemon::describe(&config))
    } else {
        None
    };

    let pool = db::connect(&config.database_url)
        .await
        .map_err(|e| Box::<dyn std::error::Error>::from(std::io::Error::other(e.to_string())))?;
    // least privilege check
    if let Err(err) = db::verify_least_privilege(&pool, config.skip_grant_check).await {
        return Err(Box::<dyn std::error::Error>::from(std::io::Error::other(
            err,
        )));
    }
    logging::info("postgres connected (max_connections=1)");
    if mute_warnings && !cli.quiet {
        let n = logging::warning_count();
        if n > 0 {
            logging::print_warning_summary(n);
        }
    }
    let worker_id = config.worker_id.clone();
    let scope = db::QueueScope::new(
        handler::EmailHandler::QUEUE.to_owned(),
        config.backend_name.clone(),
        handler::EmailHandler::TASK_PATHS
            .iter()
            .map(|p| (*p).to_owned())
            .collect(),
    );
    let ec = email_config.clone().unwrap_or_else(|| EmailConfig {
        smtp_host: String::new(),
        smtp_port: 587,
        smtp_use_tls: true,
        smtp_username: None,
        smtp_password: None,
        from_email: String::new(),
        attachment_roots: Vec::new(),
    });
    let handler = EmailHandler::new(config.clone(), ec);
    let reaper_timeout = config.reaper_timeout.as_secs() as i64;
    let worker = Worker::new(
        config,
        db::PostgresTaskStore::new(pool, scope, worker_id, "pilotwave.email".to_owned())
            .with_reaper_timeout(reaper_timeout),
        handler,
    );

    match cli.command {
        pilotwave::cli::Command::Status => {
            worker.run_status(daemon_info.as_ref()).await?;
        }
        pilotwave::cli::Command::Inspect(args) => {
            worker.run_inspect(&args.id, args.show_pii).await?;
        }
        pilotwave::cli::Command::List(args) => match args.command {
            pilotwave::cli::ListCommand::Orphans(pagination) => {
                pagination.validate().map_err(worker::invalid_input)?;
                worker.run_list_orphans(&pagination).await?;
            }
            other => {
                let query = other.to_list_query().map_err(worker::invalid_input)?;
                worker.run_list(&query).await?;
            }
        },
        pilotwave::cli::Command::Run(args) => {
            worker.run_once(args.id.as_deref()).await?;
        }
        pilotwave::cli::Command::IsAlive(_)
        | pilotwave::cli::Command::Stop
        | pilotwave::cli::Command::Log(_)
        | pilotwave::cli::Command::Doctor => {
            unreachable!()
        }
    }
    Ok(ExitCode::SUCCESS)
}
