#![allow(dead_code, unused)]
//! `pilotwave-html` — worker binary for the `pilotwave.html` queue.

mod config;
mod doctor;
mod handler;
mod obscura;
mod payload;

use std::process::ExitCode;

use pilotwave::clap::Parser;
use pilotwave::cli;
use pilotwave::config::Config;
use pilotwave::db;
use pilotwave::worker;

fn main() -> ExitCode {
    let rt = pilotwave::tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    match rt.block_on(run()) {
        Ok(code) => code,
        Err(err) => {
            pilotwave::logging::error(&format!("fatal: {err}"));
            ExitCode::from(1)
        }
    }
}

async fn run() -> worker::Result<ExitCode> {
    let cli = cli::Cli::parse();
    pilotwave::logging::set_verbose(cli.verbose);
    pilotwave::logging::set_quiet(cli.quiet);
    let one_shot = !matches!(&cli.command, cli::Command::Run(args) if args.fg || args.bg_child);
    pilotwave::logging::set_one_shot(one_shot);
    let is_loop_cmd = matches!(&cli.command, cli::Command::Run(args) if args.fg || args.bg_child);
    let mute_warnings = !cli.verbose;
    let is_alive_cmd = matches!(cli.command, cli::Command::IsAlive(_));
    if is_alive_cmd {
        pilotwave::logging::set_mute_warnings(true);
    } else {
        pilotwave::logging::set_mute_warnings(mute_warnings);
    }

    // Apply html-specific defaults only when the (possibly --env) file does
    // not provide them, so an explicit env file keeps precedence.
    // Load env first.
    let is_alive = matches!(cli.command, cli::Command::IsAlive(_));
    if let cli::Command::IsAlive(args) = &cli.command
        && let Err(reason) = cli::parse_max_age_secs(&args.max_age_secs)
    {
        eprintln!("error: invalid --max-age-secs: {:?}", args.max_age_secs);
        println!("{}", cli::render_is_alive_error(&reason));
        return Ok(ExitCode::from(2));
    }
    let bad_config = |msg: String| -> worker::Result<ExitCode> {
        if is_alive {
            eprintln!("error: {msg}");
            println!("{}", cli::render_is_alive_error("bad_config"));
            return Ok(ExitCode::from(2));
        }
        Err(msg.into())
    };

    // doctor: no DB/config required beyond env.
    if matches!(cli.command, cli::Command::Doctor) {
        let env = match match &cli.env {
            Some(p) => pilotwave::config::Env::load_from(p),
            None => pilotwave::config::Env::load(),
        } {
            Ok(e) => e,
            Err(msg) => {
                eprintln!("error: {msg}");
                return Ok(ExitCode::from(1));
            }
        };
        // defaults
        if env.get("PILOTWAVE_QUEUE_NAME").is_none() {
            unsafe {
                std::env::set_var("PILOTWAVE_QUEUE_NAME", "pilotwave.html");
            }
        }
        if env.get("PILOTWAVE_TASK_PATHS").is_none() {
            unsafe {
                std::env::set_var("PILOTWAVE_TASK_PATHS", "pilotwave.tasks.html");
            }
        }
        if env.get("EMAIL_HOST").is_none() {
            unsafe {
                std::env::set_var("EMAIL_HOST", "localhost");
            }
        }
        if env.get("EMAIL_USE_TLS").is_none() {
            unsafe {
                std::env::set_var("EMAIL_USE_TLS", "false");
            }
        }
        if env.get("PILOTWAVE_ALLOW_PLAINTEXT_SMTP").is_none() {
            unsafe {
                std::env::set_var("PILOTWAVE_ALLOW_PLAINTEXT_SMTP", "true");
            }
        }
        if env.get("PILOTWAVE_ALLOW_ANONYMOUS_SMTP").is_none() {
            unsafe {
                std::env::set_var("PILOTWAVE_ALLOW_ANONYMOUS_SMTP", "true");
            }
        }
        if env.get("DEFAULT_FROM_EMAIL").is_none() {
            unsafe {
                std::env::set_var("DEFAULT_FROM_EMAIL", "Pilotwave <noreply@example.com>");
            }
        }
        match doctor::run(&env) {
            Ok(()) => return Ok(ExitCode::SUCCESS),
            Err(err) => {
                return Ok(ExitCode::from(1));
            }
        }
    }

    let env = match match &cli.env {
        Some(p) => pilotwave::config::Env::load_from(p),
        None => pilotwave::config::Env::load(),
    } {
        Ok(env) => env,
        Err(msg) => return bad_config(msg),
    };

    // defaults based on loaded env (so --env file keeps precedence).
    if env.get("PILOTWAVE_QUEUE_NAME").is_none() {
        unsafe {
            std::env::set_var("PILOTWAVE_QUEUE_NAME", "pilotwave.html");
        }
    }
    if env.get("PILOTWAVE_TASK_PATHS").is_none() {
        unsafe {
            std::env::set_var("PILOTWAVE_TASK_PATHS", "pilotwave.tasks.html");
        }
    }
    if env.get("EMAIL_HOST").is_none() {
        unsafe {
            std::env::set_var("EMAIL_HOST", "localhost");
        }
    }
    if env.get("EMAIL_USE_TLS").is_none() {
        unsafe {
            std::env::set_var("EMAIL_USE_TLS", "false");
        }
    }
    if env.get("PILOTWAVE_ALLOW_PLAINTEXT_SMTP").is_none() {
        unsafe {
            std::env::set_var("PILOTWAVE_ALLOW_PLAINTEXT_SMTP", "true");
        }
    }
    if env.get("PILOTWAVE_ALLOW_ANONYMOUS_SMTP").is_none() {
        unsafe {
            std::env::set_var("PILOTWAVE_ALLOW_ANONYMOUS_SMTP", "true");
        }
    }
    if env.get("DEFAULT_FROM_EMAIL").is_none() {
        unsafe {
            std::env::set_var("DEFAULT_FROM_EMAIL", "Pilotwave <noreply@example.com>");
        }
    }

    if let cli::Command::IsAlive(args) = &cli.command {
        return run_is_alive_probe(&env, args).await;
    }

    let config = match Config::from_env(&env) {
        Ok(c) => c,
        Err(msg) => return bad_config(msg),
    };

    let html_config = match config::HtmlConfig::from_env(&env) {
        Ok(c) => c,
        Err(msg) => return bad_config(msg),
    };
    let handler = handler::HtmlHandler::new(html_config);

    if let cli::Command::Log(args) = &cli.command {
        if mute_warnings && !cli.quiet {
            let n = pilotwave::logging::warning_count();
            if n > 0 {
                pilotwave::logging::print_warning_summary(n);
            }
        }
        if let Err(err) = pilotwave::log::run_log(&config, args).await {
            return Ok(ExitCode::from(1));
        }
        return Ok(ExitCode::SUCCESS);
    }

    if !is_alive {
        pilotwave::logging::debug(&format!("config: {config:?}"));
        pilotwave::logging::info(&format!(
            "starting worker_id={} queue={} backend={} tasks={}",
            config.worker_id,
            config.queue_name,
            config.backend_name,
            config.task_paths.join(",")
        ));
    }

    // --bg parent
    if matches!(&cli.command, cli::Command::Run(args) if args.bg && !args.bg_child) {
        if mute_warnings && !cli.quiet {
            let n = pilotwave::logging::warning_count();
            if n > 0 {
                pilotwave::logging::print_warning_summary(n);
            }
        }
        eprintln!("starting daemon...");
        return match pilotwave::daemon::run_bg_parent(&config, cli.verbose, cli.env.as_deref()) {
            Ok(pilotwave::daemon::BgOutcome::AlreadyRunning(pid)) => {
                pilotwave::logging::info(&format!("already running pid={pid}"));
                Ok(ExitCode::SUCCESS)
            }
            Ok(pilotwave::daemon::BgOutcome::Started(pid)) => {
                println!("started pid={pid}");
                Ok(ExitCode::SUCCESS)
            }
            Err(err) => {
                eprintln!("error: {err}");
                Err(err)
            }
        };
    }

    if matches!(cli.command, cli::Command::Stop) {
        if mute_warnings && !cli.quiet {
            let n = pilotwave::logging::warning_count();
            if n > 0 {
                pilotwave::logging::print_warning_summary(n);
            }
        }
        if let Some(pid_path) = config.pid_file.as_ref()
            && let pilotwave::daemon::LockState::Running(pid) = pilotwave::daemon::check(pid_path)
        {
            eprintln!("stopping daemon pid={pid} (SIGTERM, up to 35s)...");
        }
        return match pilotwave::daemon::run_stop(&config) {
            Ok(pilotwave::daemon::StopOutcome::AlreadyStopped) => {
                println!("{}", cli::render_stop_not_running());
                Ok(ExitCode::SUCCESS)
            }
            Ok(pilotwave::daemon::StopOutcome::Stopped { pid, forced }) => {
                println!("{}", cli::render_stop_done(pid, forced));
                Ok(ExitCode::SUCCESS)
            }
            Err(err) => {
                eprintln!("error: {err}");
                Err(err)
            }
        };
    }

    let is_loop = matches!(&cli.command, cli::Command::Run(args) if args.fg || args.bg_child);
    if is_loop {
        if mute_warnings && !cli.quiet {
            let n = pilotwave::logging::warning_count();
            if n > 0 {
                pilotwave::logging::print_warning_summary(n);
            }
        }
        let is_bg_child = matches!(&cli.command, cli::Command::Run(args) if args.bg_child);
        return match worker::Worker::run_loop(config, handler, is_bg_child).await? {
            worker::LoopEnd::Shutdown => Ok(ExitCode::SUCCESS),
            worker::LoopEnd::Recycle => Ok(ExitCode::from(75)),
        };
    }

    let daemon_info = if matches!(cli.command, cli::Command::Status) {
        Some(pilotwave::daemon::describe(&config))
    } else {
        None
    };

    let read_only = matches!(
        &cli.command,
        cli::Command::Status | cli::Command::Inspect(_) | cli::Command::List(_)
    );
    let dsn = if read_only {
        config.read_database_url()
    } else {
        &config.database_url
    };
    if !pilotwave::config::dsn_requires_ssl(dsn) && !pilotwave::config::dsn_host_is_loopback(dsn) {
        let msg = "DSN must include sslmode=require outside localhost".to_owned();
        return Err(worker::invalid_input(msg));
    }
    let pool = match db::connect(dsn).await {
        Ok(pool) => pool,
        Err(err) => {
            if let Some(info) = &daemon_info {
                println!("{}", cli::render_daemon_status(info));
                eprintln!("error: database unavailable: {err}");
                return Err(worker::invalid_input("database unavailable".to_owned()));
            }
            return Err(Box::new(err) as Box<dyn std::error::Error>);
        }
    };
    pilotwave::logging::info("postgres connected (max_connections=1)");
    if mute_warnings && !cli.quiet {
        let n = pilotwave::logging::warning_count();
        if n > 0 {
            pilotwave::logging::print_warning_summary(n);
        }
    }
    if matches!(&cli.command, cli::Command::Run(_))
        && let Err(err) = db::verify_least_privilege(&pool, config.skip_grant_check).await
    {
        return Err(worker::invalid_input(err));
    }
    let worker_id = config.worker_id.clone();
    let scope = db::QueueScope::from(&config);
    let w = worker::Worker::new(
        config,
        db::PostgresTaskStore::new(pool, scope, worker_id, "pilotwave.html".to_owned()),
        handler,
    );

    match cli.command {
        cli::Command::Status => {
            w.run_status(daemon_info.as_ref()).await?;
        }
        cli::Command::IsAlive(_) => {
            unreachable!()
        }
        cli::Command::Inspect(args) => {
            w.run_inspect(&args.id, args.show_pii).await?;
        }
        cli::Command::List(args) => match args.command {
            cli::ListCommand::Orphans(pagination) => {
                pagination.validate().map_err(worker::invalid_input)?;
                w.run_list_orphans(&pagination).await?;
            }
            other => {
                let query = other.to_list_query().map_err(worker::invalid_input)?;
                w.run_list(&query).await?;
            }
        },
        cli::Command::Stop => unreachable!(),
        cli::Command::Log(_) => unreachable!(),
        cli::Command::Doctor => unreachable!(),
        cli::Command::Run(args) => {
            w.run_once(args.id.as_deref()).await?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

async fn run_is_alive_probe(
    env: &pilotwave::config::Env,
    args: &cli::IsAliveArgs,
) -> worker::Result<ExitCode> {
    let probe = match pilotwave::config::IsAliveConfig::from_env(env) {
        Ok(p) => p,
        Err(msg) => {
            eprintln!("error: {msg}");
            println!("{}", cli::render_is_alive_error("bad_config"));
            return Ok(ExitCode::from(2));
        }
    };
    let daemon_info = pilotwave::daemon::describe_pid_file(probe.pid_file.as_ref());
    let dsn = probe.database_url.as_str();
    if !pilotwave::config::dsn_requires_ssl(dsn) && !pilotwave::config::dsn_host_is_loopback(dsn) {
        eprintln!("error: DSN must include sslmode=require outside localhost");
        println!("{}", cli::render_is_alive_error("bad_config"));
        return Ok(ExitCode::from(2));
    }
    let pool = match db::connect(dsn).await {
        Ok(pool) => pool,
        Err(err) => {
            eprintln!("error: database unavailable: {err}");
            println!("{}", cli::render_is_alive_error("db_unavailable"));
            return Ok(ExitCode::from(2));
        }
    };
    let scope = db::QueueScope::new(String::new(), String::new(), Vec::new());
    let store = db::PostgresTaskStore::new(
        pool,
        scope,
        "is-alive".to_owned(),
        "pilotwave.html".to_owned(),
    );
    worker::Worker::<handler::HtmlHandler>::probe_is_alive(
        &store,
        Some(&daemon_info),
        &args.max_age_secs,
    )
    .await
}
