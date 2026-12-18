# CI and Build

CI runs the same recipes as local development (`pre-install-check`, `lint`,
`sync`, `test`) on Ubuntu and Windows, plus the Windows build and binary
smoke checks, see [windows.md](windows.md).

## Build

`just build` builds for the host platform:

```bash
uv run maturin build --manifest-path rust/crates/pilotwave-bins/Cargo.toml
```

The release wheels select their target explicitly, each on its own host:

| Recipe | Host | Target | Compatibility |
| --- | --- | --- | --- |
| `just build-release-musl` | Linux | `x86_64-unknown-linux-musl` | `musllinux_1_2` |
| `just build-release-gnu` | Linux | `x86_64-unknown-linux-gnu` | `manylinux_2_28` (pending #5) |
| `just build-release-windows` | Windows | `x86_64-pc-windows-msvc` | native |

maturin uses `bindings = "bin"`, so the wheel contains the wave binaries
(`pilotwave-email`, `pilotwave-image`, `pilotwave-html`) installed into the
virtualenv's `bin/` (`Scripts/` on Windows). `uv add pilotwave` therefore
installs both the Django app and the executables.

> The `--target` flag is explicit in the release recipes because musl is a
> deliberate release choice, not a development default: `just build` must
> work with the host toolchain on Linux and Windows.

`just build-install` runs the same build, reinstalls the wheel into the
current `.venv`, and runs `--help` for all three binaries as a smoke check.
Its OS-specific helper recipes have `[unix]`/`[windows]` variants, so
`just build-install` works on both hosts.

## Target

There is no global target override: plain `cargo` commands build for the
host (issue #8). `rust/.cargo/config.toml` only carries per-target settings
(for example the musl target section); the build commands pass `--target`
when they want musl or gnu.

The target matrix is x86_64 only: Linux musl, Linux gnu and Windows MSVC.
Musl gives maximum compatibility with the glibc variants found on shared
hosts; the gnu wheel targets hosts with a recent-enough glibc (the floor is
pending decision #5); the Windows wheel uses the native MSVC toolchain.

The multi-target release workflow is still being designed (issues #6 and
#24), so the current release flow below may change. Windows development
notes are in [windows.md](windows.md).

## Paths

- Rust workspace: `rust/Cargo.toml` (workspace root), crates under
  `rust/crates/` (`pilotwave`, `pilotwave-email`, `pilotwave-image`,
  `pilotwave-html`, `pilotwave-bins`).
- Python package: `python/pilotwave/`.
- Tests: `tests/` (Python) and the Rust tests under each crate.
- Rust target config: `rust/.cargo/config.toml`.

## CI

`.github/workflows/ci.yml` runs one `check` job on a matrix of
`ubuntu-latest` and `windows-latest`. Both install `just` and `uv`, then run
the same recipes in the same order as local development:

```bash
just pre-install-check
just lint
just sync
just test
```

OS-specific setup is conditional:

- **Linux** installs `musl-tools` and the `x86_64-unknown-linux-musl` Rust
  target, and creates `.env` with `cp`.
- **Windows** uses the host MSVC toolchain, creates `.env` with PowerShell
  (`Copy-Item .env.example .env`), and additionally runs
  `just build-install` (host wheel plus a `--help` smoke run of the three
  executables) and `just build-release-windows`.

No service containers are needed: the tests are DB-free (SQLite for Python,
`include_str!` fixtures + unit tests for Rust). There are no Postgres
integration tests yet; when they exist, their Windows runner setup will need
its own decision.

Release builds are manual via `.github/workflows/build-release.yaml`: semantic
release, then a wheel plus an sdist, published to GitHub Releases and PyPI.

`bump_level` supports `auto`, `major`, `minor`, `patch` and `current`:
- `auto`/`major`/`minor`/`patch` let semantic-release compute (or force) the
  next version from conventional commits and the last git tag.
- `current` publishes the version already written in `pyproject.toml` and
  `rust/Cargo.toml` without bumping: it creates/pushes the `vX.Y.Z` tag if it
  is missing (unless a GitHub Release already exists for it) and then builds
  and publishes that version. Use this when the release version has already been
  committed manually.

## Adding functionality

Keep the contract tests as the gate: any change to queue columns, status
literals, payload keys or failure codes must fail both test suites until
both sides are updated.
