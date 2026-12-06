set dotenv-load
# The single developer/CI entry point. Nobody should need to remember uv,
# cargo, maturin or docker compose commands directly.

[private]
default:
    @just --list

# ── Environment ──────────────────────────────────────────────────────────

# Report required host tools and a usable .env.
[group("Development")]
pre-install-check:
    #!/usr/bin/env bash
    set -u
    missing=0
    report() {
        if command -v "$1" >/dev/null 2>&1; then
            echo "OK      $1 $("$1" --version 2>/dev/null | head -n1)"
        else
            echo "MISSING $1"
            missing=1
        fi
    }
    report just
    report uv
    report cargo
    report rustc
    report docker
    if docker compose version >/dev/null 2>&1; then
        echo "OK      docker compose $(docker compose version --short 2>/dev/null)"
    else
        echo "MISSING docker compose (plugin)"
        missing=1
    fi
    if rustup target list --installed 2>/dev/null | grep -qx x86_64-unknown-linux-musl; then
        echo "OK      rust target x86_64-unknown-linux-musl"
    else
        echo "MISSING rust target: run 'rustup target add x86_64-unknown-linux-musl'"
        missing=1
    fi
    if [[ ! -f .env ]]; then
        echo "MISSING .env — copy .env.example to .env and adjust it"
    else
        echo "OK      .env present"
    fi
    exit "$missing"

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
    until docker compose -f compose.yaml exec -T db pg_isready -U {{ env('LOCAL_DB_USER', 'pilotwave') }} >/dev/null 2>&1; do sleep 1; done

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

# Audit dependencies (see docs/06-AUDITS/001-owasp-top10-2026-11-23.md):
# Rust (cargo-audit/cargo-deny), Python (pip-audit via uv) and the
# postgres:18 image (trivy). Missing scanners are reported as SKIP;
# present scanners fail on high-severity findings
# (trivy: advisory, exit 0 by default).
[group("Quality")]
audit:
    echo "== cargo-audit =="
    cd rust && cargo-audit audit
    echo "== uv audit (best-effort) =="
    uv audit

# ── Benchmark ────────────────────────────────────────────────────────────

# Memory benchmark: release Rust worker vs minimal Python baseline (idle +
# drain of 100 tasks; writes benchmark/results/). Uses .venv/bin/python
# directly for the baseline (no `uv run` overhead) and the release binary
# (never `cargo run` debug).
[group("Benchmark")]
benchmark:
    ./benchmark/run_benchmark.sh

# ── Build ────────────────────────────────────────────────────────────────

# Build the wheel with the musl Rust binary included.
[group("Build")]
build:
    uv run maturin build --release --manifest-path rust/crates/pilotwave-bins/Cargo.toml --target x86_64-unknown-linux-musl --compatibility musllinux_1_2 --auditwheel check --out dist

# Install the built wheel into the current environment (smoke check).
# `--help` is intentionally DB-free: it only proves the musl binary installs
# and runs. (`status`/`run` need PILOTWAVE_DATABASE_URL + a live Postgres.)
[group("Build")]
build-install:
    just build
    rm -f .venv/bin/pilotwave-*
    uv pip install --force-reinstall --no-deps dist/*.whl
    .venv/bin/pilotwave-email --help
    .venv/bin/pilotwave-html --help
    .venv/bin/pilotwave-image --help
