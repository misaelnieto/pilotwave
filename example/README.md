# Pilotwave example app

Minimal Django host that demonstrates the Pilotwave producer API. It uses the
same Postgres service as the rest of the project (see `just demo-up`), so the
worker and the demo share one database and heartbeats are visible. Only the
dependencies already in `pyproject.toml` (`django`, `django-tasks-db`,
`psycopg`) are used.

## What it demonstrates

- Enqueueing a test task for each wave from the browser:
  `pilotwave.tasks.email`, `pilotwave.tasks.image_thumbnail` and
  `pilotwave.tasks.html` (never by building `args_kwargs` by hand).
  The workers validate everything.
- Reading queue depth for each wave with a plain `DBTaskResult` query.
- Reading each wave's worker heartbeat (`PilotwaveHeartbeat`: `key` /
  `last_seen` / `metadata`).
- PRG: after POST the view redirects to `/?sent=<wave>`, so a page
  refresh never double-enqueues.
  The enqueue is deferred with `transaction.on_commit` (`Task.enqueue`
  INSERTs immediately and never defers for you).

No attachments — the example stays minimal on purpose. For attachment
roots (`PILOTWAVE_ATTACHMENT_ROOTS`, explicit, no `MEDIA_ROOT` fallback —
P-3), see
[02-CONFIGURATION.md](../docs/07-USER-GUIDE/02-CONFIGURATION.md#attachments).

## Run it

```bash
just demo-up   # starts Postgres, migrates, runs the dev server
```

Or manually:

```bash
cd example
uv run python manage.py migrate   # queue + heartbeat tables on Postgres
uv run python manage.py check     # sanity check
uv run python manage.py runserver # open http://127.0.0.1:8000/
```

Press **Enqueue test email**: the page reloads with `Enqueued.`
and the READY depth grows by one.

## Draining the queue (needs the real worker)

The wave binaries (Rust) drain their queues — `pilotwave-email` for
`pilotwave.email`, `pilotwave-image` for `pilotwave.image`,
`pilotwave-html` for `pilotwave.html` — no Python fallback ships (P-5).
**Without a live worker the enqueued rows stay `READY` forever**; that is
expected, not a bug. To drain against a real Postgres host project:

```bash
just pilotwave-email            # oneshot: claim + send one READY task, then exit
just pilotwave-email -- --fg    # persistent foreground loop
```

`just worker-status` shows queue counts plus the heartbeat the worker
writes. Because the demo now uses the same Postgres database as the
workers, heartbeats and queue depths are visible on the page as soon as a
worker has run.
