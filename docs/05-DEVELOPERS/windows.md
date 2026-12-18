# Windows Development

The Rust core builds and runs on Windows (`x86_64-pc-windows-msvc`). This page
collects what differs from the Unix workflow; setup basics are shared with
[Getting Started](getting-started.md).

## Status at a glance

| Area | Windows status |
| --- | --- |
| Rust build and `cargo test --workspace` | Passes on `x86_64-pc-windows-msvc` |
| `run --fg`, `status`, `is-alive`, `stop` | Supported |
| Pidfile/lock, path policy, atomic writes, process metrics | Supported |
| `run --bg` (detached daemon) | Not supported yet (issue #17); fails with a clear message |
| Python test suite (`pytest`) | Passes; the 2 symlink tests skip without Developer Mode, see [Tests](#tests) |
| `just build`, `just build-install`, `just build-release-windows` | Supported; CI runs `build-install` (which depends on `build`) and `build-release-windows` on `windows-latest` |
| Benchmark (`just benchmark`) | Pending (issue #28); the script is POSIX shell |

## Toolchain

Use the native MSVC toolchain:

- Rust via `rustup` with the default host target
  `x86_64-pc-windows-msvc`; linking needs the Visual Studio C++ build tools.
- The `x86_64-unknown-linux-musl` target is **not** needed for development.
  Musl is only used for the Linux release wheels, selected explicitly with
  `--target x86_64-unknown-linux-musl` by `just build-release-musl` (and the
  release workflow).

`rust/.cargo/config.toml` no longer forces a target, so plain `cargo`
commands build for the host.

## Shell

On Windows the justfile runs recipes in PowerShell:

```just
[windows]
set shell := ["powershell.exe", "-NoLogo", "-Command"]
```

The same `just` recipes work, but write paths the Windows way
(`.venv\Scripts`, `C:\...`). OS-specific helper recipes have
`[unix]`/`[windows]` variants, so recipes such as `just build-install` work
on both hosts. The only remaining Unix-only recipe is `just benchmark`
(POSIX shell, issue #28).

## Setup

- Docker Desktop provides Postgres and Mailcrab through `compose.yaml`:
  `just dev-up` starts Postgres and `just demo-up` starts every service.
- `uv sync` creates `.venv`; on Windows the installed console scripts and
  wave binaries live in `.venv\Scripts\` (for example
  `.venv\Scripts\pilotwave-email.exe`), not `.venv/bin/`.
- In PowerShell, copy the env file with `Copy-Item .env.example .env`.
- A Windows build of Obscura exists but may not be installed; see
  [Obscura](#obscura).

## Build

`just build` builds the wheel for the host platform. The release recipes
choose the target explicitly:

| Recipe | Host | Target |
| --- | --- | --- |
| `just build` | any | host-native |
| `just build-release-musl` | Linux | `x86_64-unknown-linux-musl` (`musllinux_1_2`) |
| `just build-release-gnu` | Linux | `x86_64-unknown-linux-gnu` (`manylinux_2_28`, pending #5) |
| `just build-release-windows` | Windows | `x86_64-pc-windows-msvc` |

## Tests

`just test` runs both suites, and CI runs the same recipe on
`windows-latest`:

- Rust: `cargo test --workspace` passes on Windows.
- Python: `pytest` passes on Windows. Two symlink tests skip when the host
  cannot create symlinks.

Troubleshooting: the symlink tests need Developer Mode (Settings > System >
For developers) or the `SeCreateSymbolicLinkPrivilege`. Without it they are
skipped with `WinError 1314` ("A required privilege is not held by the
client") as the reason, not reported as failures.

## Running the worker

`run --fg`, `status`, `is-alive`, `stop`, pidfile/lock handling, path policy,
atomic writes and process metrics work on Windows.

`run --bg` is not supported on Windows yet (issue #17) and exits with
`run --bg is not supported on Windows yet: use run --fg (see issue #17)`.
Run the foreground loop under a supervisor instead, for example a Task
Scheduler task with restart-on-failure, or a service wrapper.

## Filesystem behavior

- **Permissions are a documented no-op.** There are no POSIX modes: files
  inherit the parent directory ACL, and the directories the worker creates
  live under the user profile or configured roots, which are already
  owner-only.
- **Path policy is case-insensitive** (as is the filesystem) and rejects
  junctions/reparse points, reserved device names (`CON`, `NUL`, `COM1`,
  ...), components with a trailing dot or space, and alternate data stream
  separators (`:`).
- **Atomic replace** uses `MoveFileExW` with `MOVEFILE_REPLACE_EXISTING |
  MOVEFILE_WRITE_THROUGH`, because `std::fs::rename` refuses to replace an
  existing destination on Windows.
- **Denied system paths** are the device namespace and `%SystemRoot%`,
  the Windows equivalent of the Unix `/proc`, `/sys`, `/dev`, `/etc` denials.

## Obscura

Obscura has a Windows build, but it may not be installed. `pilotwave-html
doctor` reports a missing Obscura binary cleanly; install it or set
`PILOTWAVE_OBSCURA_BIN` to its full path.

## Pending decisions and issues

- #5: glibc floor for the gnu wheel (`manylinux_2_28` is provisional).
- #6/#24: release workflow redesign (multi-target wheels plus sdist).
- #17: `run --bg` on Windows.
- #28: benchmark on Windows (the benchmark script is POSIX shell).
