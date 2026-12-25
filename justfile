set minimum-version := '1.55.0'
set unstable
set lists
set dotenv-load

bin_dir := if os_family() == "windows" { ".venv/Scripts" } else { ".venv/bin" }
exe_suffix := if os_family() == "windows" { ".exe" } else { "" }
host_wheel_dir := "dist/host"

check_exists(path) := (if which(path) { style("green", "✓  Available: ") } else { style("error", "✗  Missing  : ") }) + style("command", path)

[private]
default:
    @just --list

[windows]
set shell := ["powershell.exe", "-NoLogo", "-Command"]


# ── Environment ──────────────────────────────────────────────────────────
# Report required host tools and a usable .env.
[group("Development")]
@pre-install-check:
    echo '{{check_exists("git")}}'
    echo '{{check_exists("uv")}}'
    echo '{{check_exists("uvx")}}'
    echo '{{check_exists("prek")}}'
    echo '{{check_exists("cargo")}}'
    echo '{{check_exists("ssh")}}'
    echo '{{check_exists("rustc")}}'
    echo '{{check_exists("docker")}}'
    echo 'Hint: make sure the docker compose plugin is installed: docker compose version'
    echo '{{check_exists("obscura")}}'
    echo 'Hint: copy .env.example to .env for local database settings.'

# Install Python + Rust dependencies (CI uses the same recipe).
[group("Development")]
sync:
    uv sync --all-groups
    cargo fetch --manifest-path rust/Cargo.toml

# ── Local development ────────────────────────────────────────────────────

# Start the development Postgres (dev only; not a deployment mechanism).
[group("Development")]
dev-up:
    docker compose -f compose.yaml up -d db
    docker compose -f compose.yaml up -d --wait db

# Run the example demo against the dev Postgres: bring up the DB, migrate
# the example project, then serve it on http://127.0.0.1:8000/.
[group("Development")]
demo-up:
    docker compose -f compose.yaml up -d
    uv --directory example run python manage.py migrate
    uv --directory example run python manage.py runserver

# Stop the development Postgres.
[group("Development")]
dev-down:
    docker compose -f compose.yaml down

# Apply Pilotwave's Django migrations.
[group("Development")]
migrate:
    uv run python -m django migrate --settings=pilotwave.devsettings

[group("Development")]
pilotwave-email *args:
    cargo run --manifest-path rust/crates/pilotwave-email/Cargo.toml -- --env example/.env.email {{ args }}

# Process images with the wave binary.
[group("Development")]
pilotwave-image *args:
    cargo run --manifest-path rust/crates/pilotwave-image/Cargo.toml -- --env example/.env.image {{ args }}

# Process images with the wave binary.
[group("Development")]
pilotwave-html *args:
    cargo run --manifest-path rust/crates/pilotwave-html/Cargo.toml -- --env example/.env.html {{ args }}

# Lint and format both languages.
[group("Quality")]
lint:
    uv run ruff check python tests
    uv run ruff format --check python tests
    cargo fmt --manifest-path rust/Cargo.toml -- --check
    cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings

# Autofix Python; format Rust.
[group("Quality")]
format:
    uv run ruff check --fix python tests
    uv run ruff format python tests
    cargo fmt --manifest-path rust/Cargo.toml

# Run Python and Rust tests (identical locally and in CI).
[group("Quality")]
test:
    uv run pytest
    cargo test --manifest-path rust/Cargo.toml --workspace

# Audit rust
[group("Quality")]
[working-directory: 'rust']
audit_cargo:
    echo "== cargo-audit =="
    cargo audit

#Audit Python
[group("Quality")]
audit_uv:
    echo "== uv audit (best-effort) =="
    uv audit

# Run all audits
[group("Quality")]
audit: audit_cargo audit_uv


# ── Release ──────────────────────────────────────────────────────────────

# Set the version SSOT (rust/Cargo.toml) and refresh Cargo.lock + uv.lock.
# Does not edit pyproject.toml and does not commit, tag or push.
[group("Release")]
set-version version:
    uv run --locked --no-sync python scripts/release_version.py set {{version}}

# Check version consistency and optional tag/changelog/PyPI guards
# (ADR-007). Examples: `just release-check`, `just release-check v1.2.3`,
# `just release-check v1.2.3 --require-main --check-pypi`.
[group("Release")]
release-check *args:
    uv run --locked --no-sync python scripts/release_version.py check {{args}}

# ── Benchmark ────────────────────────────────────────────────────────────

# Memory benchmark: release Rust worker vs minimal Python baseline (idle +
# drain of 100 tasks; writes benchmark/results/). Uses .venv/bin/python
# directly for the baseline (no `uv run` overhead) and the release binary
# (never `cargo run` debug).
[group("Benchmark")]
benchmark:
    ./benchmark/run_benchmark.sh

# ── Build ────────────────────────────────────────────────────────────────

# Build the host wheel into dist/host (release wheels go to dist/).
[group("Build")]
build: _clean_host_wheels
    uv run maturin build --manifest-path rust/crates/pilotwave-bins/Cargo.toml --out {{host_wheel_dir}}

# Build the wheel with the musl Rust binary included.
[group("Build")]
[unix]
build-release-musl: _check_musl_toolchain
    uv run maturin build --release --manifest-path rust/crates/pilotwave-bins/Cargo.toml --target x86_64-unknown-linux-musl --compatibility musllinux_1_2 --auditwheel check --out dist

# Build the release wheel for the glibc (gnu) target. Run on Linux inside
# the manylinux_2_34 container (quay.io/pypa/manylinux_2_34_x86_64) or on a
# host with glibc <= 2.34: the manylinux tag is only honest when the binary
# is linked against that glibc (ADR-006).
[group("Build")]
[unix]
build-release-gnu: _check_glibc_2_34
    uv run maturin build --release --manifest-path rust/crates/pilotwave-bins/Cargo.toml --target x86_64-unknown-linux-gnu --compatibility manylinux_2_34 --auditwheel check --out dist

# Build the release wheel for Windows. Run on Windows.
[group("Build")]
build-release-windows:
    uv run maturin build --release --manifest-path rust/crates/pilotwave-bins/Cargo.toml --target x86_64-pc-windows-msvc --out dist


# Remove previously built host wheels so dist/host holds exactly one wheel.
[private]
[unix]
_clean_host_wheels:
    rm -rf {{host_wheel_dir}}

[private]
[windows]
_clean_host_wheels:
    if (Test-Path {{host_wheel_dir}}) { Remove-Item -Recurse -Force {{host_wheel_dir}} }

# Fail early when the musl toolchain is missing: the wheel must link against
# musl, not the host libc (musllinux_1_2; ADR-006).
[private]
[unix]
_check_musl_toolchain:
    #!/usr/bin/env bash
    if ! command -v musl-gcc >/dev/null 2>&1; then
        echo "musl-gcc not found: install musl-tools or build inside the musllinux_1_2 image (ADR-006)" >&2
        exit 1
    fi
    if [[ ! -d "$(rustc --print sysroot)/lib/rustlib/x86_64-unknown-linux-musl" ]]; then
        echo "Rust target x86_64-unknown-linux-musl not installed: rustup target add x86_64-unknown-linux-musl" >&2
        exit 1
    fi

# Fail when the host glibc is newer than the manylinux_2_34 floor: a wheel
# linked there would carry a dishonest tag. Build inside the official
# container instead: quay.io/pypa/manylinux_2_34_x86_64 (ADR-006).
[private]
[unix]
_check_glibc_2_34:
    #!/usr/bin/env bash
    glibc=$(ldd --version 2>/dev/null | head -n1 | grep -oE '[0-9]+\.[0-9]+$' | head -n1 || true)
    if [[ -z "$glibc" ]]; then
        echo "cannot determine host glibc: build the gnu wheel inside quay.io/pypa/manylinux_2_34_x86_64 (ADR-006)" >&2
        exit 1
    fi
    newest=$(printf '%s\n2.34\n' "$glibc" | sort -V | tail -n1)
    if [[ "$newest" != "2.34" ]]; then
        echo "host glibc $glibc is newer than 2.34: the manylinux_2_34 tag would be dishonest" >&2
        echo "build inside quay.io/pypa/manylinux_2_34_x86_64 (ADR-006)" >&2
        exit 1
    fi

# Remove installed wave executables from the active virtualenv.
[private]
[unix]
_cleanup:
    rm -f .venv/bin/pilotwave-*

[private]
[windows]
_cleanup:
    if (Test-Path .venv/Scripts/pilotwave-*) { Remove-Item -Force .venv/Scripts/pilotwave-* }

# Install the single host wheel.
[private]
[unix]
_install_host:
    uv pip install --force-reinstall --no-deps {{host_wheel_dir}}/*.whl

[private]
[windows]
_install_host:
    Get-ChildItem {{host_wheel_dir}}/*.whl | ForEach-Object { uv pip install --force-reinstall --no-deps $_.FullName }

# Install the built wheel into the current environment (smoke check).
# `--help` is intentionally DB-free: it only proves the binary installs
# and runs. (`status`/`run` need PILOTWAVE_DATABASE_URL + a live Postgres.)
[group("Build")]
build-install: build _cleanup _install_host
    {{bin_dir}}/pilotwave-email{{exe_suffix}} --help
    {{bin_dir}}/pilotwave-html{{exe_suffix}} --help
    {{bin_dir}}/pilotwave-image{{exe_suffix}} --help
