# Getting Started

## Requirements

- Python 3.14 (managed by `uv`)
- Django 6.x (installed from `pyproject.toml`)
- Rust toolchain for the host platform (the `x86_64-unknown-linux-musl`
  target is only needed for Linux release builds, not for development)
- Docker with the Compose plugin (development Postgres only)
- `just`, `uv`, `cargo`
- An `obscura` binary on `PATH` (only for the `html` wave)

On Windows, use the MSVC toolchain, PowerShell and Docker Desktop: the
specifics live in [windows.md](windows.md).

## Setup

```bash
cp .env.example .env     # PowerShell: Copy-Item .env.example .env
just pre-install-check   # verifies host tools and .env
just sync                # uv sync + cargo fetch
```

`just sync` installs the Python dev dependencies (including `maturin`) and
fetches the Rust workspace dependencies.

## Everyday commands

```bash
just dev-up              # start local Postgres only
just migrate             # apply Pilotwave migrations
just demo-up             # start all compose services and run the example app
just pilotwave-email     # email wave binary (cargo run, example/.env.email)
just pilotwave-image     # image wave binary (cargo run, example/.env.image)
just pilotwave-html      # html wave binary (cargo run, example/.env.html)
just test                # Python + Rust tests
just lint                # ruff + cargo fmt/clippy (read-only)
just format              # autofix/format both languages
just build               # wheel for the host platform
just build-install       # build, reinstall, smoke-run --help
just dev-down            # stop local Postgres
```

Release wheels are built with `just build-release-musl`,
`just build-release-gnu` or `just build-release-windows`, each on its own
host (the gnu wheel inside the `manylinux_2_34` container; see
[CI and Build](ci-and-build.md)).

No command needs a direct `uv`, `cargo`, `maturin` or `docker compose`
invocation. `just sync`, `just test` and `just lint` run
identically in CI (same recipes, same order). Run `just --list` for the
full list, including `audit` and `benchmark`.

## Environment files

- `.env` (repo root): loaded automatically by `just` (`set dotenv-load`);
  used by `just migrate` and the development Django settings.
- `example/.env.email`, `example/.env.image`, `example/.env.html`: used by
  the matching `just pilotwave-*` recipe. They point at the development
  Postgres and, for email, the Mailcrab SMTP container.

The wave binaries can also be run directly once installed
(`.venv/bin/pilotwave-email`, `.venv/bin/pilotwave-image`,
`.venv/bin/pilotwave-html`; on Windows `.venv\Scripts\pilotwave-*.exe`)
or via `cargo run` with
`--manifest-path rust/crates/pilotwave-<wave>/Cargo.toml`.

## Local operation

```bash
just dev-up                 # 1. Postgres up (dev only, never a deploy mechanism)
just migrate                # 2. apply Pilotwave migrations
just pilotwave-email run    # 3. drain one READY email task through the real binary
just pilotwave-email status # 4. queue counts; also shows daemon + heartbeat
just pilotwave-email log    # 5. tail the daemon log (PILOTWAVE_LOG_FILE)
just pilotwave-email stop   # 6. stop the --bg daemon (idempotent, no DB writes)
```

Replace `pilotwave-email` with `pilotwave-image` or `pilotwave-html` (and
the matching env file) to operate the other waves. The subcommands and
flags are the real binary's; `just` passes them through:

```bash
just pilotwave-email run --id <UUID>   # drain one specific task
just pilotwave-email run --fg          # persistent foreground loop (Ctrl-C stops)
just pilotwave-email run --bg          # detached daemon (Unix only for now)
just pilotwave-email list ready        # ready | running | done | failed | orphans
just pilotwave-email list failed --limit 10 --offset 0
just pilotwave-email inspect <UUID>    # every column of one queue row
just pilotwave-email log -n 50 -f      # last 50 lines, then follow appends
just pilotwave-email is-alive --max-age-secs 360
just pilotwave-email doctor            # wave preflight checks
just pilotwave-email stop             # stop the --bg daemon
```

`run --bg` is not supported on Windows yet (issue #17): use `run --fg`
under a supervisor there. `status`, `run`, `list`, `inspect` and `is-alive` need
`PILOTWAVE_DATABASE_URL` plus a live Postgres; the read-only ones reuse
`PILOTWAVE_DATABASE_URL_RO` when it is set. `log` and `stop` never touch
the database (`stop` only signals the daemon via `PILOTWAVE_PID_FILE`,
after checking that the pidfile holder's `argv[0]` names a wave binary).
`inspect --show-pii` prints full PII (recipients, bodies, traceback)
and is operators-only. Run any binary with `--help`
(`just pilotwave-email --help`) for the full flag reference.

## Operator topics (SSOT in the user guide)

`is-alive` + cron, attachment roots and the Mailcrab env block are
documented for operators in
[03-DEPLOYMENT.md](../07-USER-GUIDE/03-DEPLOYMENT.md)
([ADR-004](../02-DECISIONS/004-is-alive-subcommand.md)) and
[02-CONFIGURATION.md](../07-USER-GUIDE/02-CONFIGURATION.md)
([ADR-003](../02-DECISIONS/003-anonymous-smtp-opt-in.md)). Fixed cron
one-liner (only exit 1 restarts, never exit 2; lock path arbitrary):

```cron
*/5 * * * * set -a && . /etc/pilotwave/worker.env && set +a && flock -n /run/pilotwave/keepalive.lock sh -c 'pilotwave-email is-alive --max-age-secs 360; [ $? -eq 1 ] && pilotwave-email run --bg'
```

Dev-only notes: Mailcrab (`:1025` SMTP, `:1080` UI) is started by
`just demo-up` (or `docker compose up -d`); `just dev-up` starts only
Postgres. `just pilotwave-email is-alive` and
`just pilotwave-email run --bg` wrap the same probe and daemon.
