#!/usr/bin/env bash
# Memory benchmark: Rust workers vs minimal Python baselines (multi-wave).
# Waves: email, image, html. Default runs all three.
#
# Usage: ./benchmark/run_benchmark.sh   (or: just benchmark)
# Knobs: WAVES=email,image,html IDLE_SECS=60 MAX_DRAIN_SECS=1800
#        EMAIL_TASKS_CSV=... IMAGE_TASKS_CSV=... HTML_TASKS_CSV=...
#        TASKS_CSV=... (legacy email smoke override)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

RESULTS="$ROOT/benchmark/results"
IDLE_SECS="${IDLE_SECS:-60}"
MAX_DRAIN_SECS="${MAX_DRAIN_SECS:-1800}"
WAVES="${WAVES:-email,image,html}"

EMAIL_TASKS_CSV="${EMAIL_TASKS_CSV:-benchmark/tasks_1000.csv}"
IMAGE_TASKS_CSV="${IMAGE_TASKS_CSV:-benchmark/tasks_image.csv}"
HTML_TASKS_CSV="${HTML_TASKS_CSV:-benchmark/tasks_html.csv}"
if [ -n "${TASKS_CSV:-}" ]; then
    EMAIL_TASKS_CSV="$TASKS_CSV"
fi

# ── Benchmark wiring (dev-local) ─────────────────────────────────────────
export DATABASE_URL="${BENCH_DATABASE_URL:-postgres://pilotwave:pilotwave@localhost:5432/pilotwave}"
export PILOTWAVE_DATABASE_URL="$DATABASE_URL"
export PILOTWAVE_BACKEND_NAME=default
export PILOTWAVE_ID=pilotwave-bench
export PILOTWAVE_POLL_MIN_MS=100
export PILOTWAVE_POLL_MAX_MS=200

# email-specific (harmless for other waves)
export PILOTWAVE_QUEUE_NAME="${PILOTWAVE_QUEUE_NAME:-pilotwave.email}"
export EMAIL_HOST="${EMAIL_HOST:-localhost}"
export EMAIL_PORT="${EMAIL_PORT:-1026}"
export EMAIL_USE_TLS="${EMAIL_USE_TLS:-false}"
export PILOTWAVE_ALLOW_PLAINTEXT_SMTP="${PILOTWAVE_ALLOW_PLAINTEXT_SMTP:-true}"
export EMAIL_HOST_USER="${EMAIL_HOST_USER:-benchmark}"
export EMAIL_HOST_PASSWORD="${EMAIL_HOST_PASSWORD:-benchmark}"
export DEFAULT_FROM_EMAIL="${DEFAULT_FROM_EMAIL:-Pilotwave Benchmark <benchmark@example.com>}"

mkdir -p "$RESULTS"

echo '== [1] docker compose: db =='
docker compose -f compose.yaml up -d db
until docker compose -f compose.yaml exec -T db pg_isready -U pilotwave >/dev/null 2>&1; do sleep 1; done

# email wave needs fake SMTP
if [[ ",$WAVES," == *,email,* ]]; then
    echo '== [1b] fake SMTP (accept-all AUTH on 1026) =='
    mkdir -p "$RESULTS/mail"
    pkill -f 'benchmark/fake_smtp.py' 2>/dev/null || true
    sleep 0.5
    .venv/bin/python benchmark/fake_smtp.py --port 1026 --mailbox "$RESULTS/mail" > "$RESULTS/fake-smtp.log" 2>&1 &
    FAKE_SMTP_PID=$!
    cleanup() { kill "$FAKE_SMTP_PID" 2>/dev/null || true; }
    trap cleanup EXIT
    for _ in $(seq 1 50); do
        if .venv/bin/python -c "import socket; socket.create_connection(('127.0.0.1', 1026), 2).close()" 2>/dev/null; then
            break
        fi
        sleep 0.2
    done
    docker compose -f compose.yaml up -d mail 2>/dev/null || true
fi

echo '== [2] schema (benchmark-only DDL) =='
docker compose -f compose.yaml exec -T db psql -U pilotwave -d pilotwave -v ON_ERROR_STOP=1 < "$ROOT/benchmark/schema.sql"

echo '== [3] build release binaries =='
cargo build --release --manifest-path rust/Cargo.toml -p pilotwave-email -p pilotwave-image -p pilotwave-html

# preflights
if [[ ",$WAVES," == *,html,* ]]; then
    OBSCURA_BIN="${OBSCURA_BIN:-${PILOTWAVE_OBSCURA_BIN:-obscura}}"
    if ! command -v "$OBSCURA_BIN" >/dev/null 2>&1; then
        echo "ERROR: obscura binary not found: $OBSCURA_BIN" >&2
        exit 1
    fi
    export PILOTWAVE_OBSCURA_BIN="$OBSCURA_BIN"
fi
if [[ ",$WAVES," == *,image,* ]]; then
    if [ ! -f "$ROOT/benchmark/fixtures/images/source.png" ]; then
        echo "ERROR: image fixtures missing; run benchmark/make_image_fixtures.py" >&2
        exit 1
    fi
fi

TIME_BIN=""
if command -v /usr/bin/time >/dev/null 2>&1; then TIME_BIN="/usr/bin/time"; fi

queue_left() {
    DATABASE_URL="$DATABASE_URL" .venv/bin/python -c "
import os, psycopg
with psycopg.connect(os.environ['DATABASE_URL']) as c:
    with c.cursor() as cur:
        cur.execute(\"SELECT count(*) FROM django_tasks_database_dbtaskresult WHERE status IN ('READY','RUNNING') AND queue_name=%s AND backend_name='default'\", (os.environ['PILOTWAVE_QUEUE_NAME'],))
        print(cur.fetchone()[0])
"
}

wait_drained() {
    local waited=0
    while [ "$(queue_left)" -gt 0 ]; do
        if [ "$waited" -ge "$MAX_DRAIN_SECS" ]; then
            echo "ERROR: queue did not drain within ${MAX_DRAIN_SECS}s" >&2
            queue_left >&2
            return 1
        fi
        sleep 2
        waited=$((waited + 2))
    done
    echo "queue drained after ~${waited}s; measuring idle ${IDLE_SECS}s..."
    sleep "$IDLE_SECS"
}

stop_pid() {
    local pid="$1" i
    kill -TERM "$pid" 2>/dev/null || true
    for i in $(seq 1 100); do
        kill -0 "$pid" 2>/dev/null || return 0
        sleep 0.1
    done
    kill -KILL "$pid" 2>/dev/null || true
    return 0
}

run_phase() { # $1=label $2=result_dir $3...=worker command
    local label="$1" result_dir="$2"
    shift 2
    mkdir -p "$result_dir"
    echo "== phase $label: starting $* =="
    local worker_pid measure_pid wrapper=""
    if [ -n "$TIME_BIN" ]; then
        "$TIME_BIN" -v -o "$result_dir/$label.time" "$@" &
        wrapper=$!
        for _ in $(seq 1 50); do
            worker_pid="$(pgrep -P "$wrapper" | head -n1 || true)"
            [ -n "$worker_pid" ] && break
            sleep 0.2
        done
        if [ -z "$worker_pid" ]; then
            echo "ERROR: phase $label worker never appeared under time wrapper" >&2
            return 1
        fi
    else
        "$@" &
        worker_pid=$!
        sleep 2
    fi
    if ! kill -0 "$worker_pid" 2>/dev/null; then
        echo "ERROR: phase $label worker failed to start (pid $worker_pid)" >&2
        return 1
    fi
    echo "phase $label pid=$worker_pid"
    .venv/bin/python benchmark/measure.py --pid "$worker_pid" \
        --out "$result_dir/$label.csv" --duration 900 &
    measure_pid=$!
    wait_drained
    stop_pid "$worker_pid"
    if [ -n "$wrapper" ]; then
        wait "$wrapper" 2>/dev/null || true
        grep -E 'Maximum resident|Elapsed' "$result_dir/$label.time" || true
    fi
    kill "$measure_pid" 2>/dev/null || true
    wait "$measure_pid" 2>/dev/null || true
    echo "== phase $label done =="
}

run_wave() {
    local wave="$1"
    echo "========== WAVE: $wave =========="
    case "$wave" in
        email)
            export PILOTWAVE_QUEUE_NAME=pilotwave.email
            export PILOTWAVE_TASK_PATHS=pilotwave.tasks.email
            local csv="$EMAIL_TASKS_CSV"
            local result_dir="$RESULTS/email"
            local rust_bin="$ROOT/rust/target/release/pilotwave-email"
            local ref_cmd=(.venv/bin/python benchmark/reference_worker.py --poll-ms 100)
            local out_dir=""
            local extra_load_args=()
            ;;
        image)
            export PILOTWAVE_QUEUE_NAME=pilotwave.image
            export PILOTWAVE_TASK_PATHS="pilotwave.tasks.image_thumbnail,pilotwave.tasks.image_resize,pilotwave.tasks.image_rotate,pilotwave.tasks.image_crop,pilotwave.tasks.image_convert,pilotwave.tasks.image_optimize"
            export PILOTWAVE_IMAGE_READ_ROOTS="$ROOT/benchmark/fixtures/images"
            export PILOTWAVE_IMAGE_WRITE_ROOTS="$ROOT/benchmark/results/image-out"
            local csv="$IMAGE_TASKS_CSV"
            local result_dir="$RESULTS/image"
            local rust_bin="$ROOT/rust/target/release/pilotwave-image"
            local ref_cmd=(.venv/bin/python benchmark/reference_image_worker.py --poll-ms 100)
            local out_dir="$ROOT/benchmark/results/image-out"
            local extra_load_args=(--read-root "$ROOT/benchmark/fixtures/images" --write-root "$ROOT/benchmark/results/image-out")
            ;;
        html)
            export PILOTWAVE_QUEUE_NAME=pilotwave.html
            export PILOTWAVE_TASK_PATHS=pilotwave.tasks.html
            export PILOTWAVE_OBSCURA_OUTPUT_ROOTS="$ROOT/benchmark/results/html-out"
            local csv="$HTML_TASKS_CSV"
            local result_dir="$RESULTS/html"
            local rust_bin="$ROOT/rust/target/release/pilotwave-html"
            local ref_cmd=(.venv/bin/python benchmark/reference_html_worker.py --poll-ms 100)
            local out_dir="$ROOT/benchmark/results/html-out"
            local extra_load_args=(--write-root "$ROOT/benchmark/results/html-out" --html-template "$ROOT/benchmark/fixtures/page.html")
            ;;
        *)
            echo "ERROR: unknown wave $wave" >&2
            return 1
            ;;
    esac

    mkdir -p "$result_dir"
    if [ -n "${out_dir:-}" ]; then
        rm -rf "$out_dir"
        mkdir -p "$out_dir"
    fi

    echo "== wave $wave: loading queue =="
    DATABASE_URL="$DATABASE_URL" .venv/bin/python benchmark/load_csv.py --csv "$csv" "${extra_load_args[@]}"

    run_phase python "$result_dir" "${ref_cmd[@]}"
    run_phase rust "$result_dir" "$rust_bin" run --fg
}

for wave in ${WAVES//,/ }; do
    run_wave "$wave"
done

echo '== summary =='
.venv/bin/python benchmark/summarize.py "$RESULTS"

echo "results in $RESULTS"
