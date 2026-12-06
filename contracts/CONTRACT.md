# Pilotwave boundary contract

- **Queue table:** `django_tasks_database_dbtaskresult` (owned by `django-tasks-db==0.13.0`)
- **Heartbeat table:** `pilotwave_heartbeat` (owned by Pilotwave)
- **Status literals:** `READY`, `RUNNING`, `SUCCESSFUL`, `FAILED`
- **Queues (ADR-005):**
  - `pilotwave.email` → `pilotwave-email`
  - `pilotwave.image` → `pilotwave-image`
  - `pilotwave.html` → `pilotwave-html`
- **Shipped task paths (ADR-005 §2.3):**
  - `pilotwave.tasks.email` on `pilotwave.email`
  - `pilotwave.tasks.html` on `pilotwave.html`
  - `pilotwave.tasks.image_thumbnail`, `image_resize`, `image_rotate`,
    `image_crop`, `image_convert`, `image_optimize` on `pilotwave.image`
- **Backend name:** `pilotwave` (dedicated alias; never `default` for these queues)
- **Heartbeat keys:** one row per wave, keyed by the queue name:
  `pilotwave.email`, `pilotwave.image`, `pilotwave.html`. There is no legacy
  `pilotwave_worker` key.

## Invariants

### Queue row

| Column                 | Type          | Worker use                              |
| ---------------------- | ------------- | --------------------------------------- |
| `id`                   | `uuid`        | claim / finalize key                    |
| `status`               | `varchar`     | claim + finalize                        |
| `task_path`            | `text`        | allowlist filter                        |
| `args_kwargs`          | `jsonb`       | payload (see below)                     |
| `priority`             | `integer`     | `ORDER BY DESC`, range −100..100        |
| `run_after`            | `timestamptz` | due filter + retry scheduling           |
| `queue_name`           | `varchar(32)` | queue filter                            |
| `backend_name`         | `varchar(32)` | backend filter                          |
| `enqueued_at`          | `timestamptz` | FIFO tiebreak                           |
| `started_at`           | `timestamptz` | claim timestamp                         |
| `finished_at`          | `timestamptz` | finalize timestamp                      |
| `worker_ids`           | `jsonb` (array) | attempt counter (append on claim)     |
| `return_value`         | `jsonb`       | unused (tasks return nothing)           |
| `exception_class_path` | `text`        | failure code on `FAILED`               |
| `traceback`            | `text`        | sanitized + truncated detail            |

**Sentinel:** `run_after = 9999-01-01T00:00:00Z` means "not deferred". A due
check must be `(run_after <= NOW() OR run_after = sentinel)` — a bare
`run_after <= NOW()` misses every non-deferred row.

**Claim** is one atomic statement: `FOR UPDATE SKIP LOCKED`, ordered by
`priority DESC, run_after ASC, enqueued_at ASC`, appending the worker id to
`worker_ids` as **JSON** (`worker_ids || to_jsonb($worker_id::text)`).

### Payload (`args_kwargs`)

`django-tasks-db==0.13.0` writes `args_kwargs` as `{"args": [...], "kwargs":
{...}}`. The stored row looks like:

```json
{
  "args": [],
  "kwargs": {
    "subject": "Nuevo formulario: Contacto",
    "message": "...",
    "from_email": "sender@example.com",
    "recipient_list": ["team@example.com"]
  }
}
```

A `schema` key is ignored wherever it appears (old rows carrying one keep
draining). There is no version gate.

Rules (all enforced by the worker, never delegated to the producer):

- Email payload (`pilotwave.tasks.email`, queue `pilotwave.email`):
  - `subject`: required, ≤ 500 characters, no controls (`\r`, `\n`,
    `\u0000`–`\u001f`, `\u007f`).
  - `message`: required, ≤ 1 MiB.
  - `from_email`: required, single addr-spec, printable ASCII.
  - `recipient_list`: required, non-empty array of addr-specs (max 100).
  - `fail_silently`: optional boolean, default `false`. When `true`, a send
    failure (transient or permanent) is treated as success: the task is marked
    `SUCCESSFUL` and is not retried.
  - `html_message`: optional string, ≤ 1 MiB.
  - `attachment_paths` and `attachment_sizes`: optional arrays of equal
    length. Max 10 attachments, 6 MiB per file, 10 MiB total. Declared sizes
    are checked **before touching disk**.
  - At least `message` is always present; `html_message` is optional.
  - Attachments: path policy and size limits apply as below.
- `to`/`text_body`/`html_body` are **not** part of the contract. The legacy
  fields are gone; producers use `recipient_list`, `message` and
  `html_message`.
- Path policy: canonicalize, reject symlinks and `/proc`, `/sys`, `/dev`,
  `/etc`, require the result under the configured attachment roots.
  `ENOENT`/`EACCES` → `pilotwave_worker.attachment_missing` (permanent).

### Html payload (`pilotwave.tasks.html`, queue `pilotwave.html`)

`django-tasks-db` writes `args_kwargs` as `{"args": [], "kwargs": {...}}`; a
`schema` key is ignored (no version gate). `task_path` =
`pilotwave.tasks.html`, `queue_name` = `pilotwave.html`,
`backend_name` = `pilotwave`. Stored row:

```json
{
  "args": [],
  "kwargs": {
    "html": "<p>Nombre: Ada</p>",
    "output_path": "/absolute/path/under/html-roots/name.png",
    "width": 1280,
    "height": 720,
    "wait_ms": 1000,
    "timeout_secs": 30
  }
}
```

Rules (enforced by the worker, never delegated to the producer):

- `html` is required, non-empty, ≤ 1 MiB; `args_kwargs` ≤ 2 MiB.
- Only compiled HTML is accepted. No markup-to-HTML conversion is performed
  by the worker; a legacy markup field is rejected (`pilotwave_html.schema_error`,
  "send compiled html").
- `output_path`: non-empty, no controls, **absolute** PNG path; parent must
  exist; no symlink component; not `/proc` `/sys` `/dev` `/etc`; canonical
  parent under `PILOTWAVE_OBSCURA_OUTPUT_ROOTS`; existing destination must
  not be a symlink. Output roots are absolute, comma-separated,
  **fail-closed** (empty ⇒ deny all). PNG written atomically (temp + rename).
  Violation → `pilotwave_html` output policy error (permanent).
- Viewport dimensions, wait time, and timeout have hard configured maxima.
- The resulting file must pass PNG validation before atomic publication.
- Obscura (`PILOTWAVE_OBSCURA_BIN`) is an external child process, not a
  linked library. Binary not found → `pilotwave_html` obscura-missing
  (permanent). Nonzero exit / no screenshot / invalid PNG → render-failed
  (permanent). Timeout / spawn / IO → transient (requeued up to 5 attempts,
  then exhausted).

### Image payloads (`pilotwave.tasks.image_*`, queue `pilotwave.image`)

Every image task accepts absolute `input_path` and `output_path` values.
`task_path` is one of `pilotwave.tasks.image_thumbnail`,
`image_resize`, `image_rotate`, `image_crop`, `image_convert`,
`image_optimize`; `queue_name` = `pilotwave.image`,
`backend_name` = `pilotwave`. Stored row example:

```json
{
  "args": [],
  "kwargs": {
    "input_path": "/absolute/input.png",
    "output_path": "/absolute/output.png",
    "width": 128
  }
}
```

Rules (enforced by the worker, never delegated to the producer):

- Input files must resolve under `PILOTWAVE_IMAGE_READ_ROOTS`.
- Output files must resolve under `PILOTWAVE_IMAGE_WRITE_ROOTS`.
- Empty or missing roots deny all access.
- Symlink components are rejected.
- The input format is detected from file contents, not from the extension.
- The output parent must exist.
- Existing output symlinks are rejected.
- Output is written with a unique temporary sibling followed by atomic rename.
- `overwrite` defaults to `true`.
- Limits: 25 MiB input, 16 million pixels, 8192 pixels per side
  (configurable).
- Supported formats: input/output `png`, `jpeg`, `webp`. Animated formats,
  PDF, SVG, TIFF, BMP, AVIF are out of scope.
- `image_resize` requires at least one of `width` or `height`.
- Dimensions must be positive and within configured limits.
- Crop coordinates and dimensions must describe a rectangle inside the
  decoded source image.
- `quality` is valid only for JPEG and WebP.
- Converting an image with alpha to JPEG is rejected.
- If `format` is omitted, it is derived from `output_path`. If supplied, it
  must agree with the output extension.
- `image_optimize` preserves the input format when `format` is omitted.

### Filesystem roots and temporary files

Configured roots are absolute, comma-separated and **fail-closed** (empty ⇒
deny all). Root entries and task-supplied paths are canonicalized; symlink
components, including symlinked roots, are rejected. `/proc`, `/sys`, `/dev`
and `/etc` are always denied. Outputs are published through a unique
temporary sibling in the same directory followed by an atomic rename; temp
files are removed on failure and stale leftovers may be swept on startup.

### Failure codes

All permanent failures are written verbatim to `exception_class_path`:

- `pilotwave_worker.schema_error`
- `pilotwave_worker.header_violation`
- `pilotwave_worker.path_policy_violation`
- `pilotwave_worker.attachment_missing`
- `pilotwave_worker.smtp_permanent`
- `pilotwave_worker.unknown_task`
- `pilotwave_worker.handler_panic`

Transient failures use `pilotwave_worker.transient` (never persisted) and
`pilotwave_worker.exhausted` (persisted at the attempt cap); `smtp_transient`
(`pilotwave_worker.smtp_transient`) is the only email-specific transient code
and is never persisted.

Transient failures are re-queued (`status = READY`, `run_after = NOW() + delay`)
up to 5 attempts; at the cap → `pilotwave_worker.smtp_exhausted` (persisted to
`exception_class_path`).

`smtp_transient` (`pilotwave_worker.smtp_transient`) is the only code that is
never persisted: after a requeue it is returned as the cycle's error code and
is valid only in heartbeat `metadata.last_error_code`. It never appears in
`exception_class_path` or `traceback`.

#### Html route failure codes (own; `smtp_*` never reused)

Permanent (written verbatim to `exception_class_path`; no retry):

- `pilotwave_html.schema_error`
- `pilotwave_html.unknown_task`
- `pilotwave_html.output_policy_violation`
- `pilotwave_html.obscura_missing`
- `pilotwave_html.render_failed`

Transient (requeue `READY`, `run_after = NOW() + delay`, up to 5 attempts;
at cap → `pilotwave_html.exhausted`, persisted):

- `pilotwave_html.transient` (never persisted)
- `pilotwave_html.exhausted`



`traceback` always passes through secret redaction (`sanitize_detail`) +
truncation to exactly 4096 bytes (`TRACEBACK_MAX_BYTES=4096`), cutting on a
UTF-8 char boundary so multibyte sequences are never split.

#### Image route failure codes

Failure codes under the `pilotwave_image.*` namespace:

- `pilotwave_image.schema_error`
- `pilotwave_image.unknown_task`
- `pilotwave_image.path_policy_violation`
- `pilotwave_image.limit_violation`
- `pilotwave_image.not_implemented`
- `pilotwave_image.processing_error`
- `pilotwave_image.transient` (never persisted)
- `pilotwave_image.exhausted` (persisted at the attempt cap)

### Claim / zombie reaper

Every `drain_once` first runs the crash-recovery reaper, then a generic claim:

```sql
UPDATE django_tasks_database_dbtaskresult
SET status = 'READY'
WHERE status = 'RUNNING'
  AND queue_name = $1
  AND backend_name = $2
  AND task_path = ANY($3)
  AND started_at < NOW() - INTERVAL '5 minutes'  -- window: PILOTWAVE_REAPER_TIMEOUT_SECS
  AND worker_ids->>-1 LIKE 'pilotwave-%'
```

- Window: `started_at` older than `PILOTWAVE_REAPER_TIMEOUT_SECS` seconds (default 300).
- Filter `worker_ids->>-1 LIKE 'pilotwave-%'`: only rows last claimed by this
  worker family are recycled.
- Scope (`queue_name`, `backend_name`, `task_path` allowlist) matches the
  claim scope, so the reaper cannot steal another queue's work. This holds
  for every queue: an email-scoped instance reaps only
  `pilotwave.tasks.email` rows on `pilotwave.email`; an image-scoped instance
  reaps only `pilotwave.tasks.image_*` rows on `pilotwave.image`; a
  html-scoped instance reaps only `pilotwave.tasks.html` rows on
  `pilotwave.html`.
- Motive is crash-recovery under at-least-once semantics (P-4).

### Heartbeat

One row per wave with `key` equal to the worker's heartbeat namespace:
`pilotwave.email`, `pilotwave.image`, `pilotwave.html`. Written with
`INSERT ... ON CONFLICT (key) DO UPDATE`, `last_seen = NOW()` set by the
database. `metadata` carries counters and operational identity only
(`version`, `queue_depth_seen`, `tasks_processed`, `last_task_id`,
`last_error_code`, `pid`, `uptime_secs`, `rss_kb`, `queue_name`,
`orphan_depth_seen`, `last_task_attempt`) — never PII.

## Pending decisions

All items are now decided -- no open bets remain.