---
title: Pilotwave System Architecture
type: architecture
status: accepted
date: 2026-11-19
---

# System Architecture

## Goal

Deliver pre-rendered transactional email with single-digit-second latency
without keeping a Python worker resident. Django owns rendering and business
rules; the Rust worker owns delivery.

## Components

### Python application (`python/`)

An installable Django app exposing:

- `email(...)`: the shipped task enqueued directly via the
  Django Tasks API (`email.enqueue(...)`), on the
  `pilotwave.email` queue. The worker validates every row.
- `html(...)`: renders producer-supplied HTML to PNG on `pilotwave.html`.
- `image_*`: processes existing image files on `pilotwave.image`.
- `PilotwaveHeartbeat`: the one model Pilotwave owns.
- No Python executor ships in v1 (P-5 decided): every `pilotwave.*`
  queue is drained only by its wave binary (`pilotwave-email`,
  `pilotwave-image`, `pilotwave-html`).

### Rust workspace (`rust/`)

The workspace provides one core library plus one binary per wave:
`pilotwave-email`, `pilotwave-image`, `pilotwave-html`. Each binary claims
rows from `django_tasks_database_dbtaskresult`, validates the payload against
`contracts/CONTRACT.md`, and finalizes the row. Obscura is an external binary
(`PILOTWAVE_OBSCURA_BIN`) used only by `pilotwave-html`. The binaries are
compiled for `x86_64-unknown-linux-musl` and shipped inside the Python wheel.

### Contract (`contracts/`)

The SQL mirror, payload examples and rules. Both test suites include the
contract fixtures: Python via an ORM round-trip, Rust via `include_str!`.

## Data flow

1. Producer renders bodies and calls `mail_notification.enqueue(...)`
   with plain JSON kwargs (inside `transaction.on_commit`
   when already in a transaction — `enqueue` INSERTs immediately).
2. `django-tasks-db` inserts a `READY` row with `run_after = 9999-01-01`
   sentinel and `args_kwargs = {"args": [], "kwargs": {...}}`.
3. Worker selects due rows with `FOR UPDATE SKIP LOCKED`, ordered by priority,
   run_after and enqueue time; appends its id to `worker_ids`.
4. Worker validates headers, bodies and attachment path policy.
5. Success → `SUCCESSFUL`; transient → `READY` with backoff (max 5 attempts);
   permanent → `FAILED` with a sanitized failure code.
6. Heartbeat is upserted with a database-generated `last_seen`.

## Trust boundary

The queue table is untrusted: no HMAC, no constraint on `task_path`, a plain
`INSERT`. Therefore the worker treats every row as hostile, uses a
least-privilege DB role, restricts the task-path allowlist, and never reads
host Django model tables.

## Platform

Wheels target Linux x86_64 only. The Rust target is hardcoded to musl in
`rust/.cargo/config.toml` for maximum compatibility.
