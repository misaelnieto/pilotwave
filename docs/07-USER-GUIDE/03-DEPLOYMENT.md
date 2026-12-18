# Deploying Pilotwave

This guide is for the operator: you installed the `pilotwave` wheel,
finished the [quickstart](01-QUICKSTART.md), tuned the settings in
the [configuration reference](02-CONFIGURATION.md), and now want the
worker running day and night. It treats Pilotwave as a black box:
what to run, what to watch, and examples you can copy.

> [!NOTE]
> Pilotwave is alpha software in the process of hardening. If you
> find a problem, please
> [open a bug](https://github.com/misaelnieto/pilotwave/issues)
> with information about how to reproduce it.

Every setting below (`PILOTWAVE_*`, `EMAIL_*`) is described in full
in [02-CONFIGURATION.md](02-CONFIGURATION.md) — this guide names
them but never repeats their values or validation rules. Start from
the complete production-shaped example there.

## Daemon mode without a supervisor (`run --bg`)

On hosts with no process supervisor (plain shared hosting), run the
same loop detached:

```bash
pilotwave-email run --bg
```

> [!NOTE]
> **Windows:** `run --fg` works, but `run --bg` is not supported yet
> (issue #17) and fails with a clear message. Keep `run --fg` alive with
> Task Scheduler (restart on failure) or a service wrapper for now; see
> [Windows Development](../05-DEVELOPERS/windows.md).

It writes its process id to `PILOTWAVE_PID_FILE` and appends logs to
`PILOTWAVE_LOG_FILE` (both documented in
[02-CONFIGURATION.md](02-CONFIGURATION.md)). Operate it with:

```bash
pilotwave-email stop        # SIGTERM, wait, SIGKILL if needed;
                             # idempotent, never touches the DB
pilotwave-email log -n 50   # last 50 lines of the log file
pilotwave-email log -f      # follow new lines (Ctrl-C to quit)
pilotwave-email log -n 50 -f  # last 50 lines, then follow
```

`stop` with no daemon running exits 0 — safe to call blindly. `log`
is read-only and never touches the database.

`stop`, `status` and `is-alive` only treat the pidfile as live when the
process holding it is a Pilotwave wave binary (identified by its
`argv[0]` name: `pilotwave-email`, `pilotwave-image` or
`pilotwave-html`). A recycled PID from an unrelated process is ignored,
so a stale pidfile can never make them signal or report a stranger.

## Keep-alive without systemd (cron + `is-alive`)

If cron is all you have, `is-alive` is the probe and cron is the
supervisor. It prints exactly one machine-readable line on stdout:

```text
fresh age_secs=3 pid=1234        # exit 0: local daemon running + fresh heartbeat
stale age_secs=400 pid=1234      # exit 1: local daemon running but heartbeat old
down reason=daemon_not_running   # exit 1: local daemon stopped (restart with run --bg)
down reason=no_heartbeat         # exit 1: no heartbeat row yet (restart with run --bg)
error reason=daemon_not_configured # exit 2: no PID file configured (needs human)
error reason=db_unavailable      # exit 2: alert, never restart
```

`run --bg` is idempotent: if a worker is already running it is a
no-op exit 0, so a blind restart on exit 1 is always safe. Exit 2
means retrying cannot help — paging is the only correct response.

The restart threshold is yours via `--max-age-secs` (default 90):
allow one full cron interval plus margin. A 5-minute cron uses 360.
Copy-paste one-liner (cron must see the same variables as the
worker, hence the env file; only exit 1 restarts):

```cron
*/5 * * * * set -a && . /etc/pilotwave/worker.env && set +a && flock -n /run/pilotwave/keepalive.lock sh -c 'pilotwave-email is-alive --max-age-secs 360; [ $? -eq 1 ] && pilotwave-email run --bg'
```

`flock -n` holds the same lock across both the probe and the
conditional restart, so two cron ticks never overlap: a second tick
exits immediately while one probe+restart sequence is still in flight
instead of probing stale state and spawning a duplicate daemon. (`run
--bg` additionally serializes concurrent starters on
`<pidfile>.lock` and never overwrites the winning child's PID, so even
a manual double start stays idempotent.) Point it at the
real binary path (for example `/srv/app/.venv/bin/pilotwave-email`,
`C:\app\.venv\Scripts\pilotwave-email.exe` on Windows) if
`pilotwave-email` is not on cron's `PATH`.

On Windows, cron and `flock` do not exist: use Task Scheduler to run
`pilotwave-email is-alive --max-age-secs 360` every 5 minutes and start
`pilotwave-email run --fg` when it exits 1 (exit 2 still means a human
must look). Task Scheduler's "restart on failure" can also keep
`run --fg` alive directly. Details in
[Windows Development](../05-DEVELOPERS/windows.md).

## Monitoring

The worker upserts one row into the `pilotwave_heartbeat` table on
every loop: `last_seen` plus counters and identity in `metadata`.
Alert when `last_seen` stops advancing:

Each wave writes its own row keyed by its queue name
(`pilotwave.email`, `pilotwave.image`, `pilotwave.html`). For the email
worker:

```sql
SELECT last_seen, NOW() - last_seen AS age,
       metadata->>'last_error_code' AS last_error
FROM pilotwave_heartbeat
WHERE key = 'pilotwave.email';
```

If `age` grows past a few minutes, the worker is dead or stuck —
this is the signal your uptime check should watch. `last_error`
tells you the most recent send problem the worker saw:

- `pilotwave_worker.smtp_transient` — the mail server hiccuped; the
  mail stays queued and is retried. Normal during an outage.
- `pilotwave_worker.smtp_exhausted` — a mail used up all its
  attempts and was marked failed. Look at it with `list failed` and
  `inspect <UUID>` and fix the underlying cause (bad address, dead
  server, rejected login).

For a human check, `pilotwave-email status` prints queue counts plus
one `daemon:` line (for `--bg` mode) and one `heartbeat:` line
(fresh/stale, tasks processed, last error) in plain text.

## Logs

Without `PILOTWAVE_LOG_FILE` the worker logs to standard output —
read them with `journalctl` or `docker logs` as shown above. With
`PILOTWAVE_LOG_FILE` set (daemon mode), logs append to that file and
`pilotwave-email log -n/-f` reads them.

Rotation is safe either way: if the file is replaced (logrotate
`create`) or shrunk (logrotate `copytruncate`), the worker prints a
warning and reopens from the start of the new file — it never keeps
writing to a deleted file and never re-reads old lines as new.

## Hardening checklist

- [ ] Least-privilege database roles: the worker connects with the
  limited role and operators check with the read-only one — see
  [02-CONFIGURATION.md](02-CONFIGURATION.md).
- [ ] Encrypted database connections (`?sslmode=require`) whenever
  the database host is not your own machine — see
  [02-CONFIGURATION.md](02-CONFIGURATION.md).
- [ ] SMTP encrypted with login in production. Never enable the
  plaintext or anonymous opt-ins outside local testing — see
  [02-CONFIGURATION.md](02-CONFIGURATION.md).
- [ ] Attachment directories explicit and minimal. Anything outside
  the listed roots is refused — see
  [02-CONFIGURATION.md](02-CONFIGURATION.md).
- [ ] Backpressure in the view: when the queue grows past what you
  can drain, answer `429` so callers retry later instead of piling
  up rows:

```python
from django.http import HttpResponse

MAX_QUEUED = 1000

def ship_order(request, order_id):
    if email_queue_depth() > MAX_QUEUED:
        return HttpResponse("Email queue full, try again later.",
                            status=429)
    # ... enqueue as usual, see the quickstart
```

```sql
-- email_queue_depth(): READY rows on this worker's queue
SELECT COUNT(*) FROM django_tasks_database_dbtaskresult
WHERE status = 'READY' AND queue_name = 'pilotwave.email';
```

## Next steps

- [01-QUICKSTART.md](01-QUICKSTART.md) — revisit the first-mail flow
  when something above misbehaves.
- [02-CONFIGURATION.md](02-CONFIGURATION.md) — every setting named
  on this page, in full.
