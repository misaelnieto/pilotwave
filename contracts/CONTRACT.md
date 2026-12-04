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
    "to": "team@example.com",
    "subject": "Nuevo formulario: Contacto",
    "text_body": "...",
    "html_body": "..."
  }
}
```

A `schema` key is ignored wherever it appears (old rows carrying one keep
draining). There is no version gate.

Rules (all enforced by the worker, never delegated to the producer):

- `to`: single addr-spec, printable ASCII, exactly one `@`, no spaces, `<`,
  `>` or controls. Violation → `pilotwave_worker.header_violation`, no retry.
- `subject`: ≤ 500 characters, no controls (`\r`, `\n`, `\u0000`–`\u001f`,
  `\u007f`). Same disposition.
- At least one of `text_body` / `html_body` is required. Each ≤ 1 MiB;
  the whole `args_kwargs` ≤ 2 MiB.
- Attachments: `attachment_paths` and `attachment_sizes` must be arrays of
  equal length. Max 10 attachments, 6 MiB per file, 10 MiB total. Declared
  sizes are checked **before touching disk**.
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
- Only compiled HTML is accepted. MJML must be rendered to HTML by the
  producer; a legacy markup field is rejected (`pilotwave_html.schema_error`,
  "send compiled html").
- `output_path`: non-empty, no controls, **absolute** PNG path; parent must
  exist; no symlink component; not `/proc` `/sys` `/dev` `/etc`; canonical
  parent under `PILOTWAVE_OBSCURA_OUTPUT_ROOTS`; existing destination must
  not be a symlink. Output roots are absolute, comma-separated,
  **fail-closed** (empty ⇒ deny all). PNG written atomically (temp + rename).
  Violation → `pilotwave_html`/`pilotwave_worker` output policy error
  (permanent).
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

### Failure codes

All permanent failures are written verbatim to `exception_class_path`:

- `pilotwave_worker.schema_error`
- `pilotwave_worker.header_violation`
- `pilotwave_worker.path_policy_violation`
- `pilotwave_worker.attachment_missing`
- `pilotwave_worker.smtp_permanent`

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
- `pilotwave_html.render_failed` (and obscura-missing / output-policy variants)

Transient (requeue `READY`, `run_after = NOW() + delay`, up to 5 attempts;
at cap → `pilotwave_html` exhausted, persisted):

- `pilotwave_html` transient render/IO errors

`traceback` always passes through secret redaction (`sanitize_detail`) +
truncation to exactly 4096 bytes (`TRACEBACK_MAX_BYTES=4096`), cutting on a
UTF-8 char boundary so multibyte sequences are never split.

#### Image route failure codes

Permanent/transient errors are reported under the `pilotwave_image.*`
namespace (`pilotwave_image.schema_error`, `pilotwave_image.processing_error`);
transient errors are requeued up to 5 attempts.

### Claim / zombie reaper

Every `drain_once` first runs the crash-recovery reaper, then a generic claim:

```sql
UPDATE django_tasks_database_dbtaskresult
SET status = 'READY'
WHERE status = 'RUNNING'
  AND queue_name = $1
  AND backend_name = $2
  AND task_path = ANY($3)
  AND started_at < NOW() - INTERVAL '5 minutes'
  AND worker_ids->>-1 LIKE 'pilotwave-%'
```

- Window: `started_at` older than 5 minutes.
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
`pilotwave_worker` (email), `pilotwave_worker:pilotwave.image` (image),
`pilotwave_worker:pilotwave.html` (html). Written with
`INSERT ... ON CONFLICT (key) DO UPDATE`, `last_seen = NOW()` set by the
database. `metadata` carries counters and operational identity only
(`version`, `queue_depth_seen`, `tasks_processed`, `last_task_id`,
`last_error_code`, `pid`, `uptime_secs`, `rss_kb`, `queue_name`,
`orphan_depth_seen`) — never PII.

## Pending decisions

All items are now decided -- no open bets remain.
```

This is okay. Now payloads. Remove thumbnail-v1.json, create html-v1.json and image-*.json. Let's create.<|end|><|start|>start-bash<|channel|>analysis <|constrain|>xml<|message|><rfl:parameter name="command">
cd /home/nnieto/Code/PHK/worktrees/pilotwave/feat/thumbnails-worker && rm -f contracts/payloads/thumbnail-v1.json && cat > contracts/payloads/html-v1.json <<'EOF'
{
  "args": [],
  "kwargs": {
    "html": "<p>Nombre: Ada</p>\n<p>Email: ada@example.com</p>",
    "output_path": "/srv/pilotwave/html/26f0c9ba-1c4e-4f2a-9d8b-9a0f5e2b7c11.png",
    "width": 1280,
    "height": 720,
    "wait_ms": 1000,
    "timeout_secs": 30
  }
}
EOF
cat > contracts/payloads/image-thumbnail-v1.json <<'EOF'
{
  "args": [],
  "kwargs": {
    "input_path": "/srv/pilotwave/images/input.png",
    "output_path": "/srv/pilotwave/images/thumb.png",
    "width": 128,
    "height": 128,
    "fit": "contain",
    "format": "png"
  }
}
EOF
cat > contracts/payloads/image-resize-v1.json <<'EOF'
{
  "args": [],
  "kwargs": {
    "input_path": "/srv/pilotwave/images/input.png",
    "output_path": "/srv/pilotwave/images/resized.png",
    "width": 640,
    "height": 480,
    "fit": "cover",
    "enlarge": false
  }
}
EOF
cat > contracts/payloads/image-rotate-v1.json <<'EOF'
{
  "args": [],
  "kwargs": {
    "input_path": "/srv/pilotwave/images/input.png",
    "output_path": "/srv/pilotwave/images/rotated.jpg",
    "degrees": 90,
    "format": "jpeg",
    "quality": 85
  }
}
EOF
cat > contracts/payloads/image-crop-v1.json <<'EOF'
{
  "args": [],
  "kwargs": {
    "input_path": "/srv/pilotwave/images/input.png",
    "output_path": "/srv/pilotwave/images/cropped.webp",
    "left": 10,
    "top": 20,
    "width": 100,
    "height": 80
  }
}
EOF
cat > contracts/payloads/image-convert-v1.json <<'EOF'
{
  "args": [],
  "kwargs": {
    "input_path": "/srv/pilotwave/images/input.png",
    "output_path": "/srv/pilotwave/images/converted.jpg",
    "format": "jpeg",
    "quality": 90
  }
}
EOF
cat > contracts/payloads/image-optimize-v1.json <<'EOF'
{
  "args": [],
  "kwargs": {
    "input_path": "/srv/pilotwave/images/input.png",
    "output_path": "/srv/pilotwave/images/optimized.png"
  }
}
EOF
ls contracts/payloads/