"""Minimal Python baseline worker for the html benchmark.

Invokes Obscura via subprocess (mirroring Rust env scrubbing). Measures the
orchestrator process only.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import tempfile
import time
from pathlib import Path

import psycopg

QUEUE_TABLE = 'django_tasks_database_dbtaskresult'
HEARTBEAT_TABLE = 'pilotwave_heartbeat'
HEARTBEAT_KEY = 'pilotwave_worker'
SENTINEL = '9999-01-01T00:00:00Z'

CLAIM_SQL = f"""
    UPDATE {QUEUE_TABLE}
    SET status = 'RUNNING',
        started_at = NOW(),
        worker_ids = worker_ids || to_jsonb(%s::text)
    WHERE id = (
        SELECT id FROM {QUEUE_TABLE}
        WHERE status = 'READY'
          AND queue_name = %s
          AND backend_name = %s
          AND task_path = ANY(%s)
          AND (run_after <= NOW() OR run_after = '{SENTINEL}')
        ORDER BY priority DESC, run_after ASC, enqueued_at ASC
        FOR UPDATE SKIP LOCKED
        LIMIT 1
    )
    RETURNING id::text AS id, args_kwargs::text AS args_kwargs
"""

SUCCESS_SQL = f"UPDATE {QUEUE_TABLE} SET status='SUCCESSFUL', finished_at=NOW() WHERE id=%s::uuid"
FAILED_SQL = (
    f"UPDATE {QUEUE_TABLE} SET status='FAILED', finished_at=NOW(),"
    ' exception_class_path=%s, traceback=%s WHERE id=%s::uuid'
)
COUNT_SQL = (
    f"SELECT count(*) FROM {QUEUE_TABLE} WHERE status='READY' AND queue_name=%s"
    ' AND backend_name=%s AND task_path = ANY(%s)'
)
HEARTBEAT_SQL = (
    f'INSERT INTO {HEARTBEAT_TABLE} (key, last_seen, metadata) VALUES (%s, NOW(), %s::jsonb)'
    ' ON CONFLICT (key) DO UPDATE SET last_seen = NOW(), metadata = EXCLUDED.metadata'
)

TASK_PATHS = ['pilotwave.tasks.html']
PNG_MAGIC = b'\x89PNG\r\n\x1a\n'


def env(name: str, default: str = '') -> str:
    return os.environ.get(name, default) or default


def read_rss_kb() -> int | None:
    try:
        with open('/proc/self/status') as fh:
            for line in fh:
                if line.startswith('VmRSS:'):
                    return int(line.split()[1])
    except (OSError, ValueError, IndexError):
        return None
    return None


def beat(cur, pid: int, seen: int, n: int, last_id: str | None, last_err: str | None) -> None:
    meta = {
        'version': 1,
        'queue_depth_seen': seen,
        'tasks_processed': n,
        'last_task_id': last_id,
        'last_error_code': last_err,
        'pid': pid,
        'uptime_secs': None,
        'rss_kb': read_rss_kb(),
    }
    cur.execute(HEARTBEAT_SQL, (HEARTBEAT_KEY, json.dumps(meta)))


def process(kwargs: dict) -> None:
    html = kwargs['html']
    output_path = kwargs['output_path']
    width = int(kwargs.get('width', 1280))
    height = int(kwargs.get('height', 720))
    wait_ms = int(kwargs.get('wait_ms', 1000))
    timeout_secs = int(kwargs.get('timeout_secs', 30))

    bin_path = env('PILOTWAVE_OBSCURA_BIN', 'obscura')
    if not os.path.exists(bin_path) and not any(
        os.path.exists(os.path.join(p, bin_path)) for p in env('PATH', '').split(':')
    ):
        raise FileNotFoundError(f'obscura binary not found: {bin_path}')

    workspace = Path(tempfile.mkdtemp(prefix='pilotwave-html-'))
    try:
        input_html = workspace / 'input.html'
        input_html.write_text(html)
        screenshot = workspace / 'screenshot.png'
        url = f'file://{input_html}'
        wait_secs = f'{wait_ms / 1000.0:.3}'
        cmd = [
            bin_path, 'fetch', url,
            '--screenshot', str(screenshot),
            '--wait', wait_secs,
            '--timeout', str(timeout_secs),
            '--quiet',
        ]
        run_env = {'PATH': env('PATH', '')}
        run_env['OBSCURA_SHOT_W'] = str(width)
        run_env['OBSCURA_SHOT_H'] = str(height)

        proc = subprocess.run(
            cmd,
            cwd=str(workspace),
            env=run_env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            timeout=timeout_secs + 5,
        )
        if proc.returncode != 0:
            raise RuntimeError(f'obscura exited {proc.returncode}: {proc.stderr.decode(errors="replace")[:2048]}')
        png = screenshot.read_bytes()
        if not png.startswith(PNG_MAGIC):
            raise RuntimeError('obscura output is not a PNG')
        # atomic rename
        tmp = Path(output_path).with_suffix(Path(output_path).suffix + f'.pilotwave-tmp-{os.getpid()}')
        tmp.write_bytes(png)
        os.replace(tmp, output_path)
    finally:
        import shutil
        shutil.rmtree(workspace, ignore_errors=True)


def run(args: argparse.Namespace) -> int:
    dsn = env('PILOTWAVE_DATABASE_URL') or env('DATABASE_URL')
    queue = env('PILOTWAVE_QUEUE_NAME', 'pilotwave.html')
    backend = env('PILOTWAVE_BACKEND_NAME', 'default')
    task_paths = TASK_PATHS
    worker_id = env('PILOTWAVE_ID', f'pilotwave-py-{os.getpid()}')
    pid = os.getpid()
    processed, last_id, last_err = 0, None, None

    with psycopg.connect(dsn, autocommit=True) as conn, conn.cursor() as cur:
        while True:
            if args.max_tasks is not None and processed >= args.max_tasks:
                break
            cur.execute(COUNT_SQL, (queue, backend, task_paths))
            seen = cur.fetchone()[0]
            row = cur.execute(CLAIM_SQL, (worker_id, queue, backend, task_paths)).fetchone()
            if row is None:
                beat(cur, pid, seen, processed, last_id, last_err)
                if args.oneshot:
                    break
                time.sleep(args.poll_ms / 1000.0)
                continue
            task_id, args_kwargs = row
            try:
                kwargs = json.loads(args_kwargs).get('kwargs', {})
                process(kwargs)
            except Exception as exc:  # noqa: BLE001
                cur.execute(
                    FAILED_SQL, ('pilotwave_worker.render_failed', str(exc)[:4096], task_id)
                )
                last_err = 'pilotwave_worker.render_failed'
            else:
                cur.execute(SUCCESS_SQL, (task_id,))
                last_err = None
            processed += 1
            last_id = task_id
            beat(cur, pid, seen, processed, last_id, last_err)
    return 0


def main() -> None:
    parser = argparse.ArgumentParser(description='Minimal Python html baseline.')
    parser.add_argument('--oneshot', action='store_true')
    parser.add_argument('--max-tasks', type=int, default=None)
    parser.add_argument('--poll-ms', type=int, default=200)
    raise SystemExit(run(parser.parse_args()))


if __name__ == '__main__':
    main()
