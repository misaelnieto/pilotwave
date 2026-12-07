# CI and Build

`just test` and `just build` are the same commands locally and in CI.

## Build

`just build` runs:

```bash
uv run maturin build --release --manifest-path rust/crates/pilotwave-bins/Cargo.toml \
  --target x86_64-unknown-linux-musl --out dist
```

maturin uses `bindings = "bin"`, so the wheel contains the wave binaries
(`pilotwave-email`, `pilotwave-image`, `pilotwave-html`) installed into the
virtualenv's `bin/`. `uv add pilotwave` therefore installs both the Django
app and the executables.

> The `--target` flag is explicit because maturin invokes cargo from the repo
> root, where `rust/.cargo/config.toml` is not auto-discovered. Without
> it, the wheel would silently contain a glibc-linked binary.

`just build-install` runs the same build, reinstalls the wheel into the
current `.venv`, and runs `--help` for all three binaries as a smoke check.

## Target

The Rust target is hardcoded in `rust/.cargo/config.toml`:

```toml
[build]
target = "x86_64-unknown-linux-musl"
```

Only Linux x86_64 wheels are produced. Musl gives maximum compatibility with
the glibc variants found on shared hosts.

## Paths

- Rust workspace: `rust/Cargo.toml` (workspace root), crates under
  `rust/crates/` (`pilotwave`, `pilotwave-email`, `pilotwave-image`,
  `pilotwave-html`, `pilotwave-bins`).
- Python package: `python/pilotwave/`.
- Tests: `tests/` (Python) and the Rust tests under each crate.
- Rust target config: `rust/.cargo/config.toml`.

## CI

`.github/workflows/ci.yml` installs the same tools, then runs the same
recipes in the same order as local development:

```bash
just pre-install-check
just lint
just sync
just test
```

No service containers are needed: the tests are DB-free (SQLite for Python,
`include_str!` fixtures + unit tests for Rust).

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
