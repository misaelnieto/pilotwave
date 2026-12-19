---
title: Pilotwave System Architecture
type: architecture
status: accepted
date: 2026-11-19
---

# System Architecture

## Goal

Pilotwave delivers pre-rendered transactional email, processes existing image
files, and renders producer-supplied HTML to PNG, with single-digit-second
latency and without keeping a Python worker resident. Django owns rendering
and business rules; a set of small, specialized Rust workers owns execution.

## Overview

```text
 Host Django project                pilotwave-email / pilotwave-image / pilotwave-html (Rust)
 ┌──────────────────┐               ┌────────────────────────┐
 │ producer app     │               │ claim (SKIP LOCKED)    │
 │ django.tasks ────┼── Postgres ───┤ validate payload       │
 │ pre-render work  │   queue table │ wave-specific work     │
 └──────────────────┘               │ heartbeat write        │
                                    └────────────────────────┘
```

The queue table is the trust boundary: rows are unsigned, untrusted input.
All validation is enforced in the worker, even for rows the producer wrote.

## Components

### Python application (`python/`)

An installable Django app exposing a flat, typed task API under
`pilotwave.tasks`:

- `email(...)`: enqueued on `pilotwave.email`.
- `html(...)`: renders producer-supplied HTML to PNG on `pilotwave.html`.
- `image_thumbnail`, `image_resize`, `image_rotate`, `image_crop`,
  `image_convert`, `image_optimize`: process existing image files on
  `pilotwave.image`.

It also provides:

- `PilotwaveBackend`, a subclass of `django_tasks_db.DatabaseBackend` bound to
  the dedicated `pilotwave` backend alias and the `pilotwave.*` queues.
- `PilotwaveHeartbeat`: the one model Pilotwave owns.
- Structural validation (`pilotwave.validation`) that fails fast at enqueue time.
- Django system checks rejecting `pilotwave.*` queues under other aliases.

No Python executor ships in v1 (P-5 decided): every `pilotwave.*` queue is
drained only by its wave binary.

### Rust workspace (`rust/`)

The workspace provides one core library plus one binary per wave:

- `pilotwave` (library): shared execution infrastructure — environment
  loading, configuration types, queue scope, claim, finalization, retries and
  backoff, heartbeat, daemon and CLI, filesystem policy and atomic writes,
  generic task context/outcomes/errors, `WorkerSpec`/`TaskHandler` traits,
  orphan check.
- `pilotwave-email`: drains `pilotwave.email` (`pilotwave.tasks.email`).
- `pilotwave-image`: drains `pilotwave.image` (six `image_*` task paths).
- `pilotwave-html`: drains `pilotwave.html` (`pilotwave.tasks.html`),
  invoking the external Obscura binary.

Each binary claims rows from `django_tasks_database_dbtaskresult`, validates
the payload against `contracts/CONTRACT.md`, and finalizes the row. Obscura
(`PILOTWAVE_OBSCURA_BIN`) is an external process used only by
`pilotwave-html`. The binaries are x86_64: Linux musl and gnu, and Windows
MSVC. They ship inside the Python wheel via the `pilotwave-bins` aggregator
crate.

### Contract (`contracts/`)

The SQL mirror, payload examples and rules. Both test suites include the
contract fixtures: Python via an ORM round-trip, Rust via `include_str!`.

## Data flow

1. Producer renders bodies / prepares inputs and calls a typed task's
   `enqueue(...)` with plain JSON kwargs (inside `transaction.on_commit`
   when already in a transaction — `enqueue` INSERTs immediately).
2. `django-tasks-db` inserts a `READY` row with `run_after = 9999-01-01`
   sentinel and `args_kwargs = {"args": [], "kwargs": {...}}`.
3. The wave binary selects due rows with `FOR UPDATE SKIP LOCKED`, ordered by
   priority, `run_after` and enqueue time; appends its id to `worker_ids`.
4. The worker validates the payload (headers, bodies, attachment and path
   policy, image dimensions, HTML/output policy).
5. Success → `SUCCESSFUL`; transient → `READY` with backoff (max 5 attempts);
   permanent → `FAILED` with a sanitized failure code.
6. Heartbeat is upserted with a database-generated `last_seen`.

## Orphan check

Every `drain_once` first runs a crash-recovery reaper, then a global orphan
count over all known Pilotwave queue/task pairs (email, image, html). The
count of claimable `READY` rows is:

- printed as `orphans=N` by `status`;
- carried in heartbeat metadata as `orphan_depth_seen`;
- warned on transition or change, with a 10-minute reminder;
- queryable read-only via `list orphans` (unscoped, reader DSN).

`list orphans` lists orphaned tasks across all Pilotwave queues regardless of
which wave binary runs it.

## Trust boundary

The queue table is untrusted: no HMAC, no constraint on `task_path`, a plain
`INSERT`. Therefore each worker treats every row as hostile, uses a
least-privilege DB role, restricts its task-path allowlist, and never reads
host Django model tables. Isolation between waves is logical (backend alias,
queue and task-path scoping), not physical.

## Platform

The target matrix is x86_64 only: Linux musl, Linux gnu and Windows MSVC
(see ADR-006 for the support policy and glibc floor). Release wheels are
tagged `musllinux_1_2_x86_64`, `manylinux_2_34_x86_64` and `win_amd64`; the
gnu wheel is built in the official `manylinux_2_34` container against glibc
2.34, so it installs on glibc >= 2.34 hosts (RHEL 9+, Ubuntu 22.04+, Debian
12+), while the static musl wheel covers Alpine and serves older hosts
out-of-band. Musl is selected explicitly by the build/release commands
(`--target x86_64-unknown-linux-musl`); `rust/.cargo/config.toml` no longer
forces it, so local builds use the host target. The Rust core builds on
Windows (`x86_64-pc-windows-msvc`), where `run --fg`, `status`, `is-alive`,
`stop`, pidfile/lock handling, path policy, atomic writes and process
metrics work. `run --bg` is not supported on Windows yet (issue #17) and
fails with a clear message. Permissions there are a documented no-op
(inherited ACLs); the path policy is case-insensitive and rejects
junctions/reparse points, reserved device names and alternate data streams.
See [Windows Development](../05-DEVELOPERS/windows.md) for details. Each wave
is a separate process with its own pid/log/env files; there is no supervisor
process in v1.
