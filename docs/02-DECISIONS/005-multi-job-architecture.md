---
title: From one queue to many Pilotwave waves
type: decision
status: accepted
date: 2026-11-30
---

# Decision 005: From one queue to many Pilotwave waves

## Context

Pilotwave began as a single Rust binary draining one email queue. This ADR describes how Pilotwave will support additional *waves* (specialized workers) beyond email: image processing and limited headless browser rendering.

Because the project is still in a very early stage, breaking backwards compatibility is low risk. When accepted, this ADR supersedes the single-binary execution model and task naming used in released versions 0.4.x.

## Decision

### 1. Pilotwave becomes opinionated and adds more waves

Pilotwave is no longer a generic task framework. It is an opinionated producer plus Rust-only executor pair: Django enqueues tasks, and a set of small, specialized Rust binaries drain them. That opinion collides with `django-tasks-db`, which is deliberately generic — any `task_path` can run on any Python worker. To address this, Pilotwave will create a dedicated backend alias that inherits all functionality from `django_tasks_db.DatabaseBackend`, keeping the `django.tasks` API while separating Pilotwave queues from other projects that may use Django tasks. The Python/Django API will also be improved to remove uncertainty about parameters.

Besides email, Pilotwave will also provide:

- Image processing: thumbnails, resizing, rotation, cropping, conversion, and optimization.
- Simple HTML rendering through the Obscura headless browser.

To support this, the Rust code will be reorganized into one shared library plus one binary per *wave*, with the binaries shipped inside the Pilotwave wheel.

This ADR assumes one process per worker in order to focus on functionality first. Multiprocessing across workers will be addressed in later ADRs.

#### Non goals

- No runtime plugin system or dynamic worker registry.
- Html *wave*: no URL rendering and no MJML rendering in Rust.
- Image *wave*: no animated images, video, or multi-step image pipelines in v 0.5.x.
- No cross-worker orchestration mechanism. Producers can enqueue follow-up tasks explicitly when a pipeline is required.


### 2. Pilotwave's Pilot API

The Pilotwave 0.4.x release had some important flaws:

1. The `mail` task's `**kwargs` function signature **removed Python-side validation**:
   accepts anything at enqueue time. Wrong or missing params are stored as a
   row and only fail seconds later in Rust. The function signature — the one
   free check `django.tasks` gives you (binding, IDE, type checkers,
   `ImmediateBackend` in dev) — was thrown away.
2. **The placeholder body lies.** Returning a payload echo means a
   Python worker that claims the row marks it `SUCCESSFUL` without sending
   anything. `./manage.py db_worker` stealing a `pilotwave.*` row is therefore
   a silent loss, not a noisy error.
3. **Queue sharing invites theft.** If `pilotwave.email` is listed under
   `TASKS['default']['QUEUES']`, `db_worker --backend=default` is told the
   queue is its own. The theft is then configuration, not accident.
4. `BaseTaskBackend.validate_task()` (Django 6.1) only validates mechanism —
   module-level function, `queue_name` in `QUEUES`, `priority` range, aware
   `run_after` — never business payload. Other well-known backends (`django-tasks-db`,
   `django-tasks-rq`, Huey) leave payload checking to the explicit function
   signature plus real execution. Pilotwave must do the same, plus one extra
   opinion: **these tasks never run in Python.**

#### 2.1 Dedicated backend alias for `pilotwave`

To address the concern for task theft in queue sharing we considered the possibility of writing our **own queue table / full `BaseTaskBackend` from scratch**. The only advantage in our analysis is that we get hard isolation from Django's tasks `db_worker`, but we pay for migrations, admin, GC, and tracking an unstable API to fix what alias separation already fixes. We acknowledge that this is a potential weakness because we share the tasks table with potentially many other processes and revisit the issue later as we gather more production experience. Isolation here is logical (via `backend_name` and queue naming), not physical: a misconfigured worker or backend that lists `pilotwave.*` queues can still claim rows. Mitigations are the dedicated alias, system checks, and documentation; if a real collision occurs, revisit a dedicated table.

In the meanwhile, the best tradeoff right now is to create `PilotwaveBackend` as a subclass of `DatabaseBackend`, e.g.:

```python
TASKS = {
    'default': {
        'BACKEND': 'django_tasks_db.DatabaseBackend',
        'QUEUES': ['default'],
    },
    'pilotwave': {
        'BACKEND': 'pilotwave.backends.PilotwaveBackend',
        'QUEUES': ['pilotwave.email', 'pilotwave.image', 'pilotwave.html'],
    },
}
```

We make it obvious that `pilotwave.*` queues are ours while we reject those queues under any other alias via system checks, and override
`enqueue`/`validate_task` to fail fast with `InvalidTask` on semantic
violations (bad `to`, oversized bodies, paths outside roots, bad thumbnail
dimensions) before the row exists. Rust still re-validates authoritatively and
fail-closed while Python regains early validation for developer speed.

We update the documentation to want the user to never list `pilotwave.*` under `default` so that `db_worker --backend=default` cannot see these rows (`backend_name` filter).
Running `db_worker` explicitly against `pilotwave` remains user error — made
visible by §2.2.

#### 2.2 Task Bodies in python/django should never succeed

On Pilotwave 0.4.x the email task body was written as:

```python
@task(...)
def email(**kwargs):
    return kwargs.get('reference')
```

Django doesn't know we have a dedicated Rust worker consuming tasks, so if someone were to
run `manage.py --queue-name pilotwave.email` it would claim a task and mark it as successful, though it didn't do anything, therefore losing information. To make it explicit that there is no Python fallback, task bodies unconditionally raise `RuntimeError`. This enforces even better the decision on ADR-002 P-5.

```python
@task(queue_name='pilotwave.email', backend='pilotwave')
def email(...):
    raise RuntimeError('drained only by pilotwave-email')
```

Every shipped body follows the same pattern: `pilotwave-email`,
`pilotwave-image`, and `pilotwave-html` never run in Python.

The consequence is intentional. Running `manage.py --queue-name pilotwave.email` will raise a `RuntimeError` instead of silently masking an error as a success.

#### 2.3 Public task API is predictable and fully typed

The public task API stays under `pilotwave.tasks` and is flat. This ensures API compatibility for `Task.enqueue` and avoids wrappers.

Canonical pairs:

| Queue | Task path | Rust Worker |
| --- | --- | --- |
| `pilotwave.email` | `pilotwave.tasks.email` | `pilotwave-email` |
| `pilotwave.html` | `pilotwave.tasks.html` | `pilotwave-html` |
| `pilotwave.image` | `pilotwave.tasks.image_thumbnail` | `pilotwave-image` |
| `pilotwave.image` | `pilotwave.tasks.image_resize` | `pilotwave-image` |
| `pilotwave.image` | `pilotwave.tasks.image_rotate` | `pilotwave-image` |
| `pilotwave.image` | `pilotwave.tasks.image_crop` | `pilotwave-image` |
| `pilotwave.image` | `pilotwave.tasks.image_convert` | `pilotwave-image` |
| `pilotwave.image` | `pilotwave.tasks.image_optimize` | `pilotwave-image` |

All tasks use the dedicated `pilotwave` backend alias from §2.1 and retain
explicit, keyword-only Python signatures.

With regards to the function parameters, we are moving away from `**kwargs`, which offered the illusion of compatibility but discarded binding, typing, and dev-time execution.

We will discuss Python parameters in the following sections when we approach each worker wave.

### 3 Pilotwave Rust crate reorganization

The Rust code becomes a Cargo workspace with four architectural crates plus
one packaging aggregator (five packages total), all living inside `rust/`:

| Crate | Kind | Responsibility |
| --- | --- | --- |
| `pilotwave` | library | Common execution infrastructure and CLI behavior |
| `pilotwave-email` | binary | Claim and execute email tasks |
| `pilotwave-image` | binary | Process existing image files |
| `pilotwave-html` | binary | Render HTML to PNG with Obscura |
| `pilotwave-bins` | aggregator (`publish = false`) | Packaging-only crate: declares the three worker binaries as `[[bin]]` pointing at their sibling `src/main.rs`, so maturin (`bindings = "bin"`, single manifest) ships all three in one wheel. Owns no source and no architecture; exists solely to satisfy maturin's packaging model (see §3.0). |

Each independently compiled binary provides a specific worker wave/queue path. A worker process never loads another worker's wave dependencies or handlers.

The core library owns:

- environment loading and common configuration types;
- queue scope, claim, finalization, retries, and backoff;
- heartbeat and daemon behavior;
- the common CLI surface and exit-code policy;
- shared filesystem policy and atomic-write helpers;
- generic task context, outcomes, and errors.

Domain crates own:

- their payload parsing and validation;
- their operational configuration;
- their failure codes;
- their concrete execution logic;
- their external dependencies.

The core must not depend on `lettre`, `image`, `mrml`, or any Obscura client.
Worker crates depend on `pilotwave`, never the reverse.

With this arrangement, we aim to keep a small memory footprint for every worker and let Pilotwave users control execution of each worker without having to ship a supervisor process to govern.

#### 3.0 Packaging note — the `pilotwave-bins` aggregator

maturin builds and packages **one Rust package per invocation** and, with
`bindings = "bin"`, ships **every `[[bin]]` declared in that package's
manifest**. It does not build a whole Cargo workspace and cannot consume the
virtual workspace root (`rust/Cargo.toml`, which has no `[package]`).

To ship `pilotwave-email`, `pilotwave-image`, and `pilotwave-html` in a
single wheel without custom build scripts or merging wheels, Pilotwave uses a
fifth package, `pilotwave-bins` (`publish = false`), that owns no source and
only declares the three workers' mains as `[[bin]]` with
`path = "../<crate>/src/main.rs"`:

- `pilotwave-bins` depends on `pilotwave` plus every crate a worker main
  pulls in (`lettre`, `image`, `clap`, `tokio`, `libc`, `serde_json`), so
  the external mains compile under its dependency graph.
- `pyproject.toml` sets `manifest-path = "rust/crates/pilotwave-bins/Cargo.toml"`,
  and `just build` / CI invoke maturin with that manifest and an explicit
  `--target x86_64-unknown-linux-musl` (maturin runs cargo from the repo
  root, so `rust/.cargo/config.toml` is not auto-discovered).
- The resulting wheel contains all three binaries under
  `.data/scripts/` plus the Python module (via `python-source = "python"`).

Consequences:

- The SBOM and installed wheel metadata are named after `pilotwave-bins`,
  not after any worker. That is cosmetic; the user-facing executables keep
  their worker names.
- `pilotwave-bins` is a packaging artifact, not an architectural boundary:
  it must never gain domain logic, configuration, or a public API. If it
  starts to, that logic belongs in `pilotwave` or in the relevant worker crate.
- Separate distributions (one wheel per worker) remain a future option if
  packaging size or the platform matrix ever demands it; v1 ships one wheel.

#### 3.1 Worker and task-handler contracts

The core exposes a small worker contract. A worker declares its immutable
queue/task scope and implements a handler for claimed tasks.

Conceptually:

```rust
pub trait WorkerSpec {
    const QUEUE: &'static str;
    const TASK_PATHS: &'static [&'static str];
    const HEARTBEAT_NAMESPACE: &'static str;
}

pub trait TaskHandler: WorkerSpec {
    async fn handle(
        &self,
        task: &ClaimedTask,
        ctx: &TaskContext<'_>,
    ) -> Result<TaskOutcome, TaskError>;
}
```

The core is responsible for turning a handler result into the appropriate
database transition:

```rust
pub enum TaskOutcome {
    Success,
}

pub enum TaskError {
    Permanent {
        code: &'static str,
        detail: String,
    },
    Transient {
        code: &'static str,
        exhausted_code: &'static str,
        detail: String,
    },
}
```

The handler does not write queue rows, compute retry delays, or manage the
heartbeat. The core does not know what SMTP, an image encoder, or a headless browser is.

A worker may register multiple task paths in its wave queue. The core must
dispatch by `task_path` and fail closed on an unknown path.

All worker binaries share the operational CLI:

- `run`
- `status`
- `list`
- `inspect`
- `is-alive`
- `stop`
- `log`

Each worker may add a `doctor` command for wave preflight checks. For
example, `pilotwave-html doctor` verifies the external binary and output
roots, while `pilotwave-image doctor` verifies read/write roots and encoder
availability.

The queue and task paths are fixed by each worker's `WorkerSpec`. They are not
user-selectable CLI flags. Payload parameters belong to enqueued tasks, not
to the worker command line.

Read-only commands must not require wave runtime configuration. For example,
`pilotwave-html status` must not require a working Obscura binary, and
`pilotwave-email status` must not require SMTP credentials.

#### 3.2 The `email` wave

The `pilotwave-email` worker processes emails. We already have the code for this and it will be reused, but the configuration and setup will change:

- The legacy single-binary worker is removed; use the wave binaries
  (`pilotwave-email`, `pilotwave-image`, `pilotwave-html`) with similar
  usage patterns.
- The Task Path will not be configurable as this is an important distinction to know how to distinguish between a mail task from another.

The Python task signature is as follows (mimics Django's `send_mail`, but only allows keyword-only parameters):

```python
@task(queue_name="pilotwave.email")
def email(
    *,
    subject: str,
    message: str,
    from_email: str,
    recipient_list: list[str],
    fail_silently=False,
    html_message: str|None=None,
) -> None: ...
```

#### 3.3 The `image` wave


`pilotwave-image` processes image files that already exist on disk. It does
not render HTML and does not access the network.

Every image task accepts absolute `input_path` and `output_path` values.

- Input files must resolve under `PILOTWAVE_IMAGE_READ_ROOTS`.
- Output files must resolve under `PILOTWAVE_IMAGE_WRITE_ROOTS`.
- Empty or missing roots deny all access.
- Symlink components are rejected.
- The input format is detected from file contents, not from the extension.
- The output parent must exist.
- Existing output symlinks are rejected.
- Output is written with a unique temporary sibling followed by atomic rename.
- `overwrite` defaults to `true`; at-least-once execution must be able to
  replace an earlier complete output safely.

Limits are operational configuration, not task payload fields. Initial
defaults should bound compressed input size, decoded pixel count, and maximum
dimension. A reasonable starting point is 25 MiB input, 16 million pixels,
and 8192 pixels per side, subject to benchmarking.

Supported formats:

- input: `png`, `jpeg`, `webp`;
- output: `png`, `jpeg`, `webp`.

Animated formats, PDF, SVG, TIFF, BMP, and AVIF are out of scope for now.

To support multiple operations with the same worker we have the following signatures:

```python
@task(queue_name="pilotwave.image")
def image_thumbnail(
    *,
    input_path: str,
    output_path: str,
    width: int,
    height: int | None = None,
    fit: Literal["contain", "cover"] = "contain",
    format: Literal["png", "jpeg", "webp"] | None = None,
    quality: int | None = None,
) -> None: ...


@task(queue_name="pilotwave.image")
def image_resize(
    *,
    input_path: str,
    output_path: str,
    width: int | None = None,
    height: int | None = None,
    fit: Literal["contain", "cover"] = "contain",
    enlarge: bool = False,
    format: Literal["png", "jpeg", "webp"] | None = None,
    quality: int | None = None,
) -> None: ...


@task(queue_name="pilotwave.image")
def image_rotate(
    *,
    input_path: str,
    output_path: str,
    degrees: Literal[90, 180, 270],
    format: Literal["png", "jpeg", "webp"] | None = None,
) -> None: ...


@task(queue_name="pilotwave.image")
def image_crop(
    *,
    input_path: str,
    output_path: str,
    left: int,
    top: int,
    width: int,
    height: int,
    format: Literal["png", "jpeg", "webp"] | None = None,
) -> None: ...


@task(queue_name="pilotwave.image")
def image_convert(
    *,
    input_path: str,
    output_path: str,
    format: Literal["png", "jpeg", "webp"],
    quality: int | None = None,
) -> None: ...


@task(queue_name="pilotwave.image")
def image_optimize(
    *,
    input_path: str,
    output_path: str,
    format: Literal["png", "jpeg", "webp"] | None = None,
    quality: int | None = None,
) -> None: ...
```

Validation rules:

- `image_resize` requires at least one of `width` or `height`.
- Dimensions must be positive and within configured limits.
- Crop coordinates and dimensions must describe a rectangle inside the
  decoded source image.
- `quality` is valid only for JPEG and WebP and must be within the encoder's
  supported range.
- Converting an image with alpha to JPEG is rejected in v 0.5.x unless an explicit
  background/flattening policy is added later.
- If `format` is omitted, it is derived from `output_path`. If supplied, it
  must agree with the output extension.
- `image_optimize` preserves the input format when `format` is omitted


#### 3.4 The `html` wave

`pilotwave-html` renders producer-supplied HTML to a PNG. It is a worker
binary, not a general-purpose browser service. It needs `PILOTWAVE_OBSCURA_BIN` to be able to work, otherwise it fails to run tasks.

The Python task signature is:

```python
@task(queue_name="pilotwave.html")
def html(
    *,
    html: str,
    output_path: str,
    width: int = 1280,
    height: int = 720,
    wait_ms: int = 1000,
    timeout_secs: int = 30,
) -> None: ...
```

Rules:

- `html` is required and must be non-empty.
- Other popular formats like `xml` or `MJML` are not accepted. MJML should be rendered to HTML by the producer.
- `url` is not accepted yet. Rendering arbitrary internal URLs requires a
  separate task with an explicit origin allowlist and network policy.
- `output_path` must be absolute, end in `.png`, and resolve under
  `PILOTWAVE_OBSCURA_OUTPUT_ROOTS`.
- Output roots are fail-closed.
- Viewport dimensions, wait time, and timeout have hard configured maxima.
- The resulting file must pass PNG validation before atomic publication.

Security and process policy

Obscura is an external binary and is not linked into the Rust worker.

- The worker resolves and validates the binary at startup or through a
  worker-specific `doctor` command.
- The child environment is scrubbed. It must not inherit database DSNs, SMTP
  credentials, or unrelated Pilotwave configuration.
- `OBSCURA_ALLOW_PRIVATE_NETWORK` and `OBSCURA_PROXY` are not inherited or
  enabled by default.
- The child must not receive arbitrary command-line flags from task payloads.
- Timeout handling must terminate the complete child process group.
- Child stdout and stderr are bounded or redirected; they are not buffered
  without limit.
- Temporary HTML and screenshots use unique private directories with
  restrictive permissions and best-effort cleanup.
- Untrusted HTML must be treated as hostile. OS-level isolation with a
  read-only filesystem and restricted network is the intended deployment
  boundary; Obscura's internal protections are not a substitute for it.

If a page needs external assets, those assets must be inlined or served
through an explicitly controlled mechanism. The worker must not silently turn
into a general Internet fetcher.


## Consequences

### Positive

- Email, image, and html rendering can be deployed, scaled, and restarted
  independently.
- Domain dependencies (`lettre`, `image`, any Obscura client) stay out of the
  core and out of unrelated binaries, keeping each worker's footprint small.
- The Python API is flat, typed, and intention-revealing: misuse fails before
  the `INSERT`, and a stolen `pilotwave.*` row fails loudly instead of being
  marked `SUCCESSFUL`.
- Image processing and html rendering no longer compete with email for the
  same process or failure domain.
- Shared behavior stays centralized in `pilotwave`: claim, retry, heartbeat,
  CLI, and path policy.
- Queue separation is explicit in configuration: `pilotwave.*` queues use a
  dedicated backend alias and fixed queue/task-path pairs.

### Negative

- **Operational sprawl.** Each wave is a separate binary and process with its
  own pid/log/env files. Deployment, monitoring, and upgrades multiply.
  Mitigation is documentation and operator playbooks, not a supervisor process
  (see R14).
- **Logical isolation only.** Pilotwave shares Django's `django-tasks-db`
  table. Separation relies on `backend_name`, queue naming, the dedicated
  alias, and correct configuration; it is not physical isolation.
- **Lockstep upgrades.** The Python producer package and the Rust workers must
  be upgraded together; version skew is a deployment hazard.
- **Read-only commands still need the database.** `status`, `list`, `inspect`,
  and `is-alive` do not need wave runtime configuration (SMTP, Obscura), but
  they still need a working reader DSN.
- **Local filesystem contract.** Image and html tasks accept absolute local
  paths. Producers using S3/GCS must stage files to a shared filesystem first;
  object storage is not part of v1.
- **Obscura isolation is a deployment boundary.** The worker manages the
  subprocess, but OS-level isolation (read-only filesystem, network policy,
  seccomp/namespaces) is the operator's responsibility, not something the
  binary can guarantee.
- **Two-language validation surface.** Python validates early and Rust
  re-validates authoritatively; rules must be kept in sync.

### Heartbeat / metadata contract

Heartbeat `metadata` carries counters and operational identity only. Alongside
`last_task_id` and `last_error_code`, it includes `last_task_attempt`
(integer: the number of `worker_ids` registered for the last touched task).
Decided: yes, expose `last_task_attempt` as operational metadata (no PII).
Metadata carries counters/identity only, so `last_task_attempt` is operational,
not PII. The worker updates `last_task_attempt` after each completed or failed
task.

## Risks and mitigations

Status key:

- **Must-fix** — blocks implementation or a published release.
- **Accepted debt** — allowed for v1; revisit when the stated trigger occurs.
- **Document** — behavior is defined and documented; no code mechanism
  required.

### Correctness and data safety

- **R1. Lease expiry, duplicate claims, and overwrite clobbering.**
  A task can outlive its lease or be claimed twice; with at-least-once
  delivery and overwrite semantics, an older write can replace a newer output.
  *Mitigation:* lease duration longer than the maximum task duration plus
  margin; heartbeat renewal during execution; task-id-keyed temporary files;
  atomic rename; requeue only after a safe visibility window; `SKIP LOCKED` or
  an equivalent claim mechanism when multiple claimers are allowed. Document
  whether concurrent outputs are last-writer-wins or idempotency-keyed.
  *Implementation (v0.5.x):* image/html `write_atomic` embeds the task id in
  the temporary filename, avoiding collisions on concurrent writes to the
  same output path.
  *Status:* **Must-fix**.

- **R2. Validation drift between Python and Rust.**
  Python `validate_task`/`enqueue` mirrors Rust authority (paths, dimensions,
  formats, quality). Rules drifting apart produce "passed enqueue, failed in
  worker" errors.
  *Mitigation:* a single Python validation module reused by the backend;
  shared test vectors/contract fixtures; Rust remains authoritative and
  fail-closed; contract tests cover invalid payloads on both sides. Runtime
  enforcement lives in validation, not in `Literal`/type hints.
  *Status:* **Must-fix**.

- **R3. TOCTOU and filesystem races.**
  Checking a path and later opening it allows a symlink or parent-directory
  swap between validation and use.
  *Mitigation:* resolve and verify at use time with `openat`/`O_NOFOLLOW`-style
  operations; reject symlink components; canonicalize and prefix-check roots
  immediately before the open; create outputs as unique temporary siblings and
  rename atomically.
  *Status:* **Must-fix**.

- **R4. Image output safety and format ambiguity.**
  Undefined behavior for `height=None`, `input_path == output_path`, missing
  parent directories, and overwrite; alpha-to-JPEG conversion, polyglot
  outputs, and leaked EXIF/GPS metadata are also hazards.
  *Mitigation:* freeze semantics in the contract and tests; detect input
  format from content, not extension; derive output format from `format` or
  the output suffix and require agreement; reject alpha-to-JPEG in v1; reject
  ambiguous same-file input/output; require the parent to exist; fully
  re-encode outputs and strip metadata; add format/alpha/polyglot vectors.
  *Status:* **Must-fix** for semantics and metadata stripping.

### Resource limits

- **R5. Unbounded payloads and database bloat.**
  Email bodies and html HTML have no hard cap; large payloads inflate the
  shared task table and memory use.
  *Mitigation:* enforce caps in Python before the `INSERT` and in Rust before
  decoding or allocating; define `PILOTWAVE_EMAIL_MAX_*`,
  `PILOTWAVE_HTML_MAX_HTML_BYTES`, and equivalent limits; reject oversized
  payloads with a permanent, explicit error.
  *Status:* **Must-fix**.

- **R6. Image decode denial of service.**
  Decoders can allocate heavily before dimension checks complete.
  *Mitigation:* bound compressed input size, decoded pixel count, and maximum
  side; check dimensions first where the format permits and enforce limits
  during decode; use bounded memory and fuzz/property tests; reject animated
  inputs and unsupported formats before decode.
  *Status:* **Must-fix**.

- **R7. Async-runtime starvation and CPU contention.**
  CPU-bound image decode/encode can block the claim and heartbeat loop, and
  one process per wave serializes CPU work.
  *Mitigation:* run image work on `spawn_blocking` or a dedicated bounded
  pool/semaphore; keep claim, heartbeat, and finalization responsive;
  document the per-process concurrency limit; scale horizontally with more
  worker instances.
  *Implementation (v0.5.x):* `pilotwave-image` acquires a process-local Tokio
  semaphore with `PILOTWAVE_IMAGE_CONCURRENCY` permits (default 4) before
  `spawn_blocking`; the permit is held for the whole task duration, bounding
  in-process CPU contention while keeping claim/heartbeat responsive.
  *Status:* **Must-fix** for loop responsiveness; **Accepted debt** for
  multi-process orchestration (future ADR).

### Process and isolation

- **R8. Obscura subprocess lifecycle and isolation.**
  A timeout can leave the process group running; detached descendants, or
  unbounded stdio can exhaust the host; the child can inherit secrets; temp
  HTML can leak; the binary can be swapped or mismatch the worker.
  *Mitigation:* terminate the complete process group on timeout; bound or
  redirect child stdout/stderr; scrub the child environment (no DSNs, SMTP
  credentials, or unrelated Pilotwave configuration) and force
  `OBSCURA_ALLOW_PRIVATE_NETWORK`/`OBSCURA_PROXY` off; use unique private temp
  directories with restrictive permissions, RAII cleanup, and a startup sweep;
  resolve and validate the binary, pass no task-controlled flags, and validate
  the PNG before atomic publication.
  *Status:* **Must-fix** for process-group termination, environment scrubbing,
  bounded stdio, temp cleanup, and PNG validation. **Accepted debt** for
  seccomp/namespaces, read-only filesystem and network isolation,
  detached-descendant containment (cgroups/PID namespace), and robust binary
  pinning across upgrades; these are the intended deployment boundary.

- **R9. In-process failure isolation.**
  A panic or memory blow-up takes down the whole worker and its current claim.
  *Mitigation:* a panic boundary around each task (implemented in
  `worker.rs`: a panicked handler finalizes the row as
  `pilotwave_worker.handler_panic`); a watchdog that restarts or stops the
  worker when the heartbeat stalls; memory limits from the service manager;
  one binary per wave already limits blast radius across domains.
  *Status:* **Implemented** (panic boundary); accepted debt remains for
  watchdog/restart and memory limits.

### Packaging, operations, and data

- **R10. Platform-specific binaries and version skew.**
  Shipping native Rust binaries inside a Python wheel requires per-platform
  wheels/tags, a build matrix, a discovery mechanism, and protection against
  Python/Rust version mismatch.
  *Mitigation:* define supported platforms and wheel tags; add a discovery
  shim with an explicit error when the binary is missing; expose a version
  handshake (`--version`/`doctor`) and require the Python package and worker to
  match; pin both sides in lockstep.
  *Status:* **Must-fix** before the first published release; **Accepted debt**
  for a broad platform matrix beyond the documented set.

- **R11. Producer/worker filesystem contract and object storage.**
  Producers supply local absolute paths; S3/GCS-backed deployments do not fit,
  roots can be too broad, and symlinked roots weaken the policy.
  *Mitigation:* document the shared roots contract and require producers to
  stage object-storage files locally; add a startup guard rejecting `/`, home
  directories, and symlinked roots; fail fast in Python when roots are
  missing; revisit a first-class object-storage bridge later.
  *Implementation (v0.5.x):* Rust config parsers reject `/`, the home
  directory, and symlinked roots at startup; Python `_configured_roots`
  filters the same entries out so enqueue fails closed.
  *Status:* **Must-fix** for the root guard and documentation; **Accepted
  debt** for object storage in v1.

- **R12. Sensitive payloads and database exposure.**
  Payloads and paths are stored in plaintext in the shared task table, are
  visible through the Django admin, and can leak into logs or heartbeats; any
  database role with table access can read them.
  *Mitigation:* least-privilege database roles; redact payloads and paths in
  logs and heartbeat metadata; never put secrets in task arguments; document
  the admin/migration exposure; consider column encryption or payload
  tokenization later.
  *Status:* **Must-fix** for roles and redaction; **Accepted debt** for
  encryption at rest.

- **R13. Development/production parity.**
  `ImmediateBackend` cannot execute the raising bodies, so a naive dev setup
  either lies or fails confusingly.
  *Mitigation:* document `DummyBackend` for unit tests and a real worker
  instance for end-to-end dev; never add a Python fallback; tests assert the
  stored row rather than a fake success.
  *Status:* **Document**.

- **R14. Operational sprawl and observability.**
  N binaries/processes without a supervisor increase deployment and monitoring
  burden, and per-wave health can be ambiguous.
  *Mitigation:* user-facing docs and playbooks; per-wave `doctor`; per-queue
  heartbeat keys; orphan-depth visibility in `status` and heartbeat; example
  systemd/container units. No supervisor process in v1.
  *Status:* **Accepted debt**; revisit if operators ask for an aggregation
  command or supervisor.

- **R15. Logical queue isolation.**
  The shared task table means a misconfigured `db_worker` or backend listing
  `pilotwave.*` queues can claim rows.
  *Mitigation:* dedicated `pilotwave` alias; system check rejecting
  `pilotwave.*` queues under other aliases; documentation; revisit a dedicated
  table if a real collision occurs.
  *Status:* **Accepted debt** with compensating guardrails: the dedicated
  alias and the system check.

## Open questions

- All worker binaries ship in **one Python wheel** (decided): via the
  `pilotwave-bins` aggregator crate, because maturin builds one package per
  invocation and `bindings = "bin"` packages every `[[bin]]` declared in that
  package. Separate distributions remain a future option if packaging size or
  the platform matrix ever demands it.
- What are the exact default limits after benchmarking: input bytes, decoded
  pixels, maximum side, html HTML bytes, viewport size, wait time, and timeout?
- Should `html` remain the task name if URL rendering is added, or should that
  be a separate `html_url` task?
- When should first-class object-storage inputs/outputs be added, if ever?
- Should Pilotwave ship an aggregation command such as `pilotwave doctor --all`,
  or is per-wave `doctor` plus operator tooling sufficient?
