---
title: 0.5.0 multi-wave architecture (email, image, html)
type: plan
status: in progress
date: 2026-12-01
---

# PLAN 002: 0.5.0 multi-wave architecture (email, image, html)

## Objective

Implement [ADR-005](../02-DECISIONS/005-multi-job-architecture.md): Pilotwave stops
being a single generic worker and becomes an opinionated producer plus a set of
small, specialized Rust binaries that share one core library:

| Binary | Wave | Queue | Task paths |
| --- | --- | --- | --- |
| `pilotwave-email` | email | `pilotwave.email` | `pilotwave.tasks.email` |
| `pilotwave-image` | image | `pilotwave.image` | `pilotwave.tasks.image_*` |
| `pilotwave-html` | html | `pilotwave.html` | `pilotwave.tasks.html` |

Rust code moves from the legacy single crate `rust/` into the Cargo
workspace `rust/` (`pilotwave` library + one binary per wave). Python keeps the
flat, typed task API, the dedicated `PilotwaveBackend`, structural validation,
and Django system checks. The legacy single-binary worker is removed in
favour of the wave binaries.

This plan supersedes the previous single-binary, multi-queue thumbnails plan.
Breaking changes are acceptable in 0.5.0 (ADR-005).

## Completed

- Legacy single-binary worker stub removed; the Cargo workspace now ships
  `pilotwave-email`, `pilotwave-image`, and `pilotwave-html` binaries.
- Core library (`pilotwave`) implements claim/finalize/retry, heartbeat,
  daemon, CLI, and DB access; payload types are generated from
  `contracts/tasks/*.json`.
- Wave handlers, configs, doctors, and packaging (`pilotwave-bins`) are in
  place; `just build` produces the musl wheel.

## Remaining

- Drift fixes pending between Rust and Python validation (recipient
  delivery, `from_email`/`fail_silently` handling, root guards and temp-file
  hardening).
- Contract/docs alignment (email fields, heartbeat keys, removal of legacy
  `pilotwave_worker` key and MJML references).
- Final verification (`just lint`, `just test`, `just build`).

## Baseline (what already exists)

Already implemented and green:

- Python: `pilotwave.tasks` (email/html/image_*), `pilotwave.backends.PilotwaveBackend`,
  `pilotwave.validation`, `pilotwave.checks`, `pilotwave.apps` (69 tests).
- Rust legacy: `rust/` drains email and renders HTML/MJML to PNG via Obscura
  (121 tests). Workspace `rust/` is a skeleton only.
- Contract/docs alignment is in progress (see step 1).

## Steps

- [x] 1. Align contract and docs with ADR-005 names.
  - Rewrite `contracts/CONTRACT.md`: queues `pilotwave.email` / `pilotwave.image` /
    `pilotwave.html`; task paths from §2.3; backend alias `pilotwave`; heartbeat
    keys per wave; image and html payload rules; remove MJML; rename thumbnail
    route to html wave (HTML only).
  - Task payload examples live under `contracts/tasks/` (HTML and image).
  - Update `python/pilotwave/validation.py` docstrings/comments only if needed;
    keep Rust/Python rule parity (R2).
  - Update `docs/07-USER-GUIDE/` and `docs/01-ARCHITECTURE/` to the new binary
    names and queues.
  - Verification: contract tests read the new fixtures; stale references are
    removed from contracts and docs.

- [x] 2. Rust workspace foundation (core library).
  - Move reusable infrastructure from `rust/src/` into
    `rust/crates/pilotwave/src/`: env loading base, common config types, queue
    scope/claim/finalize/retries/backoff, heartbeat, daemon, shared filesystem
    policy and atomic-write helpers, generic `TaskContext`/`TaskOutcome`/
    `TaskError`, common CLI surface and exit codes, `WorkerSpec`/`TaskHandler`
    traits with dispatch by `task_path` (fail closed on unknown).
  - Keep `lettre`, `image`, `mrml` and any Obscura client out of the core.
  - Define `heartbeat_key(queue)` (email keeps legacy key? No: use namespaced
    keys `pilotwave.email`, `pilotwave.image`, `pilotwave.html` for all waves in
    0.5.0; breaking is allowed) and add `queue_name` + `orphan_depth_seen` to
    heartbeat metadata (additive, `version` stays 1).
  - Add global orphan check SQL (`ORPHAN_COUNT_SQL`) covering the known
    queue/task pairs; pin SQL↔contract in tests.
  - `status`: render `orphans=N`; heartbeat line renders `orphans=N`;
    add `list orphans` (read-only, unscoped, reader DSN).
  - `drain_once()`: orphan check per cycle + `WARN` on transition/change +
    10-minute reminder; `beat()` carries the latest value.
  - Verification: `cargo check -p pilotwave`; `cargo test -p pilotwave`.

- [x] 3. Email wave binary (port).
  - Implement `rust/crates/pilotwave-email`: depends on `pilotwave` + `lettre`.
  - Port `config.rs` (SMTP required only here), `mailer.rs`, `worker.rs` loop,
    `daemon.rs`, CLI from the legacy crate; adapt to `WorkerSpec`/`TaskHandler`.
  - `WorkerSpec`: `QUEUE = pilotwave.email`, `TASK_PATHS = [pilotwave.tasks.email]`,
    `HEARTBEAT_NAMESPACE = pilotwave.email`.
  - Lazy SMTP: html/image workers must start without SMTP env; email worker
    requires it (fail fast with a clear error).
  - Read-only commands (`status`, `list`, `inspect`, `is-alive`, `log`, `stop`)
    must not require SMTP credentials.
  - Verification: `cargo test -p pilotwave-email`; smoke `pilotwave-email --help`
    and `status` against a live DB.

- [x] 4. Html wave binary (port + harden, HTML only).
  - Implement `rust/crates/pilotwave-html`: depends on `pilotwave` only; Obscura
    is an external process.
  - Port the thumbnail/html rendering logic; remove `mrml`, `RenderSource::Mjml`,
    `MJML_to_html`, `FAILURE_THUMBNAIL_MJML`; a present `MJML` field becomes
    `html_schema_error` ("send compiled html") for one release of compat,
    then drop.
  - Rename constants/tasks to html wave: `QUEUE_HTML`, `TASK_HTML`,
    `FAILURE_HTML_*` (prefer `html_*` codes; no deprecated aliases).
  - Implement Obscura isolation policy (R8): resolve/validate binary, scrubbed
    child env (no DSNs/SMTP/unrelated config), `OBSCURA_ALLOW_PRIVATE_NETWORK`/
    `OBSCURA_PROXY` off by default, no task-controlled flags, process-group
    termination on timeout, bounded/redirected stdio, unique private temp dirs
    with restrictive perms + RAII cleanup + startup sweep, PNG validation before
    atomic publication.
  - Config: `PILOTWAVE_OBSCURA_BIN`, `PILOTWAVE_OBSCURA_OUTPUT_ROOTS`,
    viewport/wait/timeout maxima; no SMTP.
  - Verification: fake-Obscura and missing-binary tests; `pilotwave-html doctor`.

- [x] 5. Image wave binary (new).
  - Implement `rust/crates/pilotwave-image`: depends on `pilotwave` + `image`.
  - Implement all six tasks (`image_thumbnail`, `image_resize`, `image_rotate`,
    `image_crop`, `image_convert`, `image_optimize`) with the validation rules
    in ADR-005 §3.3 (resize needs width or height; positive dims within limits;
    crop inside source; quality JPEG/WebP only; alpha→JPEG rejected; format
    derived from output suffix and must agree; optimize preserves input format
    when omitted).
  - Path policy: input under `PILOTWAVE_IMAGE_READ_ROOTS`, output under
    `PILOTWAVE_IMAGE_WRITE_ROOTS`, fail-closed on empty roots, reject symlink
    components, detect input format from content, output parent must exist,
    reject existing output symlinks, unique temp sibling + atomic rename,
    `overwrite=true`.
  - Limits: 25 MiB input, 16M pixels, 8192 px/side (configurable); reject
    animated/unsupported formats before decode; check dimensions first; run on
    `spawn_blocking` with a bounded pool so claim/heartbeat stay responsive (R7).
  - Strip metadata on output; fully re-encode.
  - `WorkerSpec`: `QUEUE = pilotwave.image`, all six task paths,
    `HEARTBEAT_NAMESPACE = pilotwave.image`.
  - Verification: unit tests with fixture images (png/jpeg/webp), alpha→JPEG
    rejection, format mismatch, path policy, atomic write.

- [x] 6. CLI ergonomics and operational config.
  - Global `--env PATH`: `Env::load_from(path)` (that file only); `main.rs`
    uses it for `Config`/`IsAliveConfig`; `daemon::spawn_detached` propagates
    `--env` (+ `--verbose`) to `--bg-child`.
  - Each binary gains a wave-specific `doctor` command (Obscura binary + roots
    for html; roots + encoder availability for image; SMTP config for email).
  - Read-only commands remain DB-only (no wave runtime config).
  - Verification: clap tests for `--env` before/after, child inheritance,
    missing file → clean error (`bad_config` in `is-alive`).

- [x] 7. Packaging and developer tooling.
  - Update `pyproject.toml` maturin config to build/ship the three wave
    binaries (research maturin workspace/multi-binary support; if unsupported,
    add a build step that compiles each crate and stages binaries into the
    wheel). Update `module-name`/`manifest-path` accordingly.
  - Update `justfile` recipes: `sync` fetches the workspace; `run-email`,
    `run-image`, `run-html` (or keep generic `run-worker` pointed at a chosen
    crate) plus `status`/`is-alive` per binary; `build` builds all three.
  - Update `.env.example` with two/three blocks (email / image / html) with
    distinct `PID/LOG`, `--env`, roots and Obscura settings.
  - Update `python-semantic-release` version sync to include all `Cargo.toml`
    files.
  - Verification: `just sync`, `just lint`, `just test`, `just build` green;
    wheel contains all three binaries; `pilotwave-email --help` etc. after
    install.

- [x] 8. Deprecate and remove the legacy crate.
  - After steps 3–5 are verified, migrate any remaining references from
    `rust/` to the workspace binaries.
  - Remove `rust/` (or keep a one-release shim that execs the new
    binary with a deprecation warning); update CI and docs.
  - Verification: no `rust` references in `justfile`, CI, docs, or
    pyproject.

- [x] 9. Final verification (blocking).
  - `cargo fmt --check` and `cargo clippy --workspace --all-targets -- -D warnings`.
  - `cargo test --workspace` (target: 121+ Rust tests).
  - `uv run ruff check/format --check` and `uv run pytest` (target: 14+ Python
    tests; currently 69).
  - `just build`; `dist/` ready; nothing published to PyPI.
  - Per-instance `status`/`is-alive` works; claim/reaper touch only their own
    queue; legacy heartbeat intact for email where applicable.

## Non-goals (per ADR-005)

- No runtime plugin system or dynamic worker registry.
- Html wave: no URL rendering and no MJML rendering in Rust (MJML stays in
  the producer).
- Image wave: no animated images, video, or multi-step pipelines in 0.5.x.
- No cross-worker orchestration; producers enqueue follow-ups explicitly.
- No supervisor process; operational sprawl mitigated by docs/playbooks.
- Object storage bridge, seccomp/namespaces, encryption at rest: accepted debt.

## Risks to track

- R2 validation drift between Python and Rust (must-fix).
- R3 TOCTOU on filesystem paths (must-fix).
- R4 image output safety and format ambiguity (must-fix).
- R6 image decode DoS (must-fix).
- R7 async runtime starvation (must-fix for loop responsiveness).
- R8 Obscura subprocess lifecycle/isolation (must-fix subset).
- R10 packaging multi-binary wheels (must-fix before release).
- R11 root guards and symlinked roots (must-fix).
- R15 logical queue isolation (accepted debt + guardrails).

## Open questions (carry from ADR-005)

- One wheel with all binaries vs separate distributions.
- Exact default limits after benchmarking.
- Whether `html` stays the task name if URL rendering is added later.
- Whether to ship `pilotwave doctor --all` aggregation command.
