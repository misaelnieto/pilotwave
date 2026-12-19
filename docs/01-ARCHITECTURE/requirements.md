---
title: Pilotwave High-Level Requirements
type: requirements
status: draft
date: 2026-12-04
---

# High-Level Requirements (Draft)

This document captures the high-level requirements for Pilotwave as
implemented through the 0.5.0 multi-wave architecture (ADR-005). It is a
draft: items are grouped by area and cross-reference the decisions, plans
and contract that govern them.

## 1. Product scope

- **R-SCOPE-1** Pilotwave is an opinionated producer + Rust-only executor
  pair: a Django app enqueues tasks, and specialized Rust binaries drain
  them. It is not a generic task framework.
- **R-SCOPE-2** Three waves ship in v1: email (`pilotwave.email`),
  image (`pilotwave.image`), and HTML-to-PNG (`pilotwave.html`).
- **R-SCOPE-3** No Python worker may execute a `pilotwave.*` task. Task
  bodies raise `RuntimeError` unconditionally (P-5).
- **R-SCOPE-4** Producers must be able to enqueue from inside a transaction
  via `transaction.on_commit`.

## 2. Functional requirements

### 2.1 Producer API

- **R-API-1** Expose a flat, typed, keyword-only task API under
  `pilotwave.tasks`: `email`, `html`, and six `image_*` functions.
- **R-API-2** Validate payloads structurally before the `INSERT`
  (`pilotwave.validation`), reusing one validation module on both sides.
- **R-API-3** Use a dedicated backend alias `pilotwave` (subclass of
  `DatabaseBackend`) so `pilotwave.*` queues are never listed under
  `default`.
- **R-API-4** Reject `pilotwave.*` queues under any alias other than
  `pilotwave` via Django system checks.

### 2.2 Queue and claim

- **R-QUEUE-1** Share `django_tasks_database_dbtaskresult` with
  `django-tasks-db`; isolation is logical (backend name, queue name,
  task-path allowlist).
- **R-QUEUE-2** Claim rows atomically with `FOR UPDATE SKIP LOCKED`,
  ordered by priority, `run_after`, enqueue time; append worker id to
  `worker_ids`.
- **R-QUEUE-3** Treat `run_after = 9999-01-01` as "not deferred" sentinel.
- **R-QUEUE-4** Crash-recovery reaper recycles `RUNNING` rows older than
  5 minutes that were last claimed by this worker family.

### 2.3 Execution semantics

- **R-EXEC-1** Success → `SUCCESSFUL`; transient → `READY` with backoff
  (max 5 attempts); permanent → `FAILED` with a sanitized code.
- **R-EXEC-2** At-least-once delivery; no worker-side dedupe in v1.
- **R-EXEC-3** Email: validate headers, bodies and attachment path policy;
  attachments bounded (10 files, 6 MiB each, 10 MiB total).
- **R-EXEC-4** Image: path roots, symlink rejection, content-detected input
  format, atomic output write, metadata stripping, limits (25 MiB input,
  16 M pixels, 8192 px/side).
- **R-EXEC-5** HTML: Obscura external process, scrubbed child env,
  process-group termination on timeout, PNG validation before publication.

### 2.4 Heartbeat and observability

- **R-OBS-1** One heartbeat row per wave keyed by the queue name
  (`pilotwave.email`, `pilotwave.image`, `pilotwave.html`). There is no
  legacy `pilotwave_worker` key.
- **R-OBS-2** Heartbeat `last_seen` set by the database; metadata carries
  counters/identity only, never PII.
- **R-OBS-3** Expose orphan depth in `status`, heartbeat metadata, and
  `list orphans`.
- **R-OBS-4** Each binary provides `run`, `status`, `list`, `inspect`,
  `is-alive`, `stop`, `log`; image/html provide `doctor`.

### 2.5 CLI liveness

- **R-LIVE-1** `is-alive` is read-only, never writes or starts processes,
  and returns exit codes 0/1/2 for fresh/stale-or-down/error.

## 3. Non-functional requirements

### 3.1 Security

- **R-SEC-1** Treat every queue row as hostile; enforce validation in the
  worker even for producer-written rows.
- **R-SEC-2** Use least-privilege DB roles; never read host Django tables.
- **R-SEC-3** Redact secrets in logs/heartbeats; never put secrets in task
  args.
- **R-SEC-4** HTML subprocess must not inherit DSNs, SMTP credentials, or
  unrelated config.
- **R-SEC-5** Root guards: configured roots and task-supplied paths are
  canonicalized; symlink components (including symlinked roots) are rejected;
  outputs use unique temporary siblings with restrictive permissions and are
  cleaned up on failure.

### 3.2 Performance

- **R-PERF-1** Single-digit-second email latency target.
- **R-PERF-2** Image work must not starve claim/heartbeat loop (bounded
  pool / `spawn_blocking`).

### 3.3 Reliability

- **R-REL-1** Transient failures requeued with backoff; permanent failures
  terminal with sanitized code.
- **R-REL-2** Zombie reaper recovers crashed workers' rows.
- **R-REL-3** Heartbeat renewal during execution.

### 3.4 Operability

- **R-OPS-1** Each wave runs as an independent process with pid/log/env
  files; no supervisor in v1.
- **R-OPS-2** Wheels target x86_64: Linux musl, Linux gnu and Windows MSVC
  (ADR-006; matrix tracked in #21).
- **R-OPS-3** Read-only commands must not require wave runtime config
  (SMTP, Obscura).

### 3.5 Platform and packaging

- **R-PKG-1** All three binaries ship in one Python wheel via the
  `pilotwave-bins` aggregator.
- **R-PKG-2** Python package and Rust workers must be upgraded in lockstep.

## 4. Constraints and non-goals

- No runtime plugin system or dynamic worker registry.
- HTML wave: no URL rendering, no MJML rendering in Rust.
- Image wave: no animated images, video, or multi-step pipelines in v1.
- No cross-worker orchestration; producers enqueue follow-ups explicitly.
- No object-storage bridge in v1 (local paths only).
- No supervisor process; aggregation command optional.

## 5. References

- `docs/02-DECISIONS/005-multi-job-architecture.md` (ADR-005)
- `docs/03-PLANS/002-thumbnails-ux-multiqueue.md`
- `contracts/CONTRACT.md`
- `docs/01-ARCHITECTURE/system-architecture.md`
- `docs/01-ARCHITECTURE/roadmap.md`
