# CI and Build

CI runs the same recipes as local development (`pre-install-check`, `lint`,
`sync`, `test`) on Ubuntu and Windows, plus the release-wheel builds and
binary smoke checks for each target (the gnu wheel in a manylinux container
job), see [windows.md](windows.md) and
[ADR-006](../02-DECISIONS/006-build-target-matrix.md).

## Build

`just build` builds for the host platform:

```bash
uv run maturin build --manifest-path rust/crates/pilotwave-bins/Cargo.toml
```

The release wheels select their target explicitly, each on its own host:

| Recipe | Host | Target | Compatibility |
| --- | --- | --- | --- |
| `just build-release-musl` | Linux | `x86_64-unknown-linux-musl` | `musllinux_1_2` |
| `just build-release-gnu` | Linux, `manylinux_2_34` container | `x86_64-unknown-linux-gnu` | `manylinux_2_34` |
| `just build-release-windows` | Windows | `x86_64-pc-windows-msvc` | native |

`just build-release-gnu` refuses to run on a host with glibc newer than
2.34: the wheel must be linked against the glibc the tag promises
([ADR-006](../02-DECISIONS/006-build-target-matrix.md)). Build it inside
`quay.io/pypa/manylinux_2_34_x86_64` (or any host with glibc <= 2.34).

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

The target matrix is x86_64 only: Linux musl, Linux gnu and Windows MSVC
([ADR-006](../02-DECISIONS/006-build-target-matrix.md)). The gnu wheel is
tagged `manylinux_2_34` and serves glibc >= 2.34 hosts (RHEL 9+, Ubuntu
22.04+, Debian 12+); it is built inside the `manylinux_2_34` container, never
on a newer host. Musl covers Alpine, and the static musl binary is the
out-of-band fallback for older glibc hosts (pip does not select it there).
The Windows wheel uses the native MSVC toolchain.

The multi-target release process is defined in
[ADR-007](../02-DECISIONS/007-manual-release-process.md) and implemented by
the tag-push `build-release.yaml` workflow. Windows development notes are in
[windows.md](windows.md).

## Paths

- Rust workspace: `rust/Cargo.toml` (workspace root), crates under
  `rust/crates/` (`pilotwave`, `pilotwave-email`, `pilotwave-image`,
  `pilotwave-html`, `pilotwave-bins`).
- Python package: `python/pilotwave/`.
- Tests: `tests/` (Python) and the Rust tests under each crate.
- Rust target config: `rust/.cargo/config.toml`.

## CI

`.github/workflows/ci.yml` runs one `check` job on a matrix of
`ubuntu-latest` and `windows-latest`, plus a `wheel-gnu` job. Both matrix
legs install `just` and `uv`, then run the same recipes in the same order as
local development:

```bash
just pre-install-check
just release-check
just lint
just sync
just test
```

`just release-check` runs before lint/sync with non-healing uv flags
(`--locked --no-sync`), and CI fails if it leaves the working tree dirty.

OS-specific setup is conditional:

- **Linux** installs `musl-tools` and the `x86_64-unknown-linux-musl` Rust
  target, and creates `.env` with `cp`. It also builds the musl release
  wheel (`just build-release-musl`) and smoke-tests the three binaries from
  the installed wheel.
- **Windows** uses the host MSVC toolchain, creates `.env` with PowerShell
  (`Copy-Item .env.example .env`), and additionally runs
  `just build-install` (host wheel plus a `--help` smoke run of the three
  executables) and `just build-release-windows`.

The `wheel-gnu` job builds the gnu release wheel inside
`quay.io/pypa/manylinux_2_34_x86_64` (glibc 2.34, the tag's floor), asserts
the container glibc, runs `maturin build --compatibility manylinux_2_34
--auditwheel check`, and smoke-tests the binaries. It calls maturin
directly instead of `just build-release-gnu` because the recipe's `uv run`
would sync the whole Django project inside the container; the flags are the
same. See [ADR-006](../02-DECISIONS/006-build-target-matrix.md).

No service containers are needed: the tests are DB-free (SQLite for Python,
`include_str!` fixtures + unit tests for Rust). There are no Postgres
integration tests yet; when they exist, their Windows runner setup will need
its own decision.

## Release

Releases follow
[ADR-007](../02-DECISIONS/007-manual-release-process.md): a human bump
PR, a human annotated tag, and a workflow triggered by the tag push.

1. `just set-version X.Y.Z`, update `CHANGELOG.md`, open and merge the
   bump PR.
2. `git tag -a vX.Y.Z -m "Release X.Y.Z"` on the merge commit, then
   `git push origin vX.Y.Z`.

Pushing the tag is the approval; there is no `workflow_dispatch`,
`bump_level`, `dry_run` or environment review click. The workflow builds
the three ADR-006 wheels plus the sdist once, drafts the GitHub Release
with the four files plus `SHA256SUMS`, uploads the same files to PyPI
through the `pypi` environment's trusted publishing, and only then
publishes the GitHub Release. If PyPI already has any file for the
version, the workflow never rebuilds; a rerun only completes missing
uploads or verifies a finished release.

`rust/Cargo.toml` `[workspace.package].version` is the version SSOT;
`pyproject.toml` declares `dynamic = ["version"]` and maturin derives
the wheel version from Cargo. `just set-version X.Y.Z` updates the
Cargo workspace version and refreshes the lockfiles.
`just release-check [TAG]` verifies version, lockfiles, annotated tag,
`CHANGELOG.md` and monotonicity; CI runs it on every push and pull
request before linting or syncing, and fails if the check leaves the tree
dirty. `python-semantic-release` has been removed.

## Adding functionality

Keep the contract tests as the gate: any change to queue columns, status
literals, payload keys or failure codes must fail both test suites until
both sides are updated.
