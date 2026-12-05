"""Minimal Python baseline worker for the image benchmark (Pillow).

Mirrors the Rust pilotwave-image hot path: claim via FOR UPDATE SKIP LOCKED
-> decode -> transform -> encode -> write -> finalize -> heartbeat.
"""

from __future__ import annotations

import argparse
import json
import os
import time
from io import BytesIO

import psycopg
from PIL import Image, ImageOps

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
    RETURNING id::text AS id, task_path AS task_path, args_kwargs::text AS args_kwargs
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

TASK_PATHS = [
    'pilotwave.tasks.image_thumbnail',
    'pilotwave.tasks.image_resize',
    'pilotwave.tasks.image_rotate',
    'pilotwave.tasks.image_crop',
    'pilotwave.tasks.image_convert',
    'pilotwave.tasks.image_optimize',
]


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


def _fmt_from_path(path: str) -> str | None:
    ext = os.path.splitext(path)[1].lower().lstrip('.')
    if ext == 'jpg':
        ext = 'jpeg'
    if ext in ('png', 'jpeg', 'webp'):
        return ext
    return None


def _open(path: str) -> Image.Image:
    return Image.open(path)


def process(task_path: str, kwargs: dict) -> None:
    input_path = kwargs['input_path']
    output_path = kwargs['output_path']
    img = _open(input_path)

    if task_path.endswith('image_thumbnail'):
        w = int(kwargs['width'])
        h = int(kwargs.get('height') or w)
        fit = kwargs.get('fit', 'contain')
        if fit == 'cover':
            out = ImageOps.fit(img, (w, h), method=Image.LANCZOS)
        else:
            out = img.resize((w, h), Image.LANCZOS)
    elif task_path.endswith('image_resize'):
        src_w, src_h = img.size
        w = kwargs.get('width')
        h = kwargs.get('height')
        if w is None and h is None:
            raise ValueError('resize requires width or height')
        if w is None:
            w = round(src_w * h / src_h)
        if h is None:
            h = round(src_h * w / src_w)
        w = max(1, int(w))
        h = max(1, int(h))
        enlarge = bool(kwargs.get('enlarge', False))
        if not enlarge:
            if w > src_w:
                w = src_w
            if h > src_h:
                h = src_h
            w = max(1, w)
            h = max(1, h)
        fit = kwargs.get('fit', 'contain')
        if w == src_w and h == src_h:
            out = img.copy()
        elif fit == 'cover':
            out = ImageOps.fit(img, (w, h), method=Image.LANCZOS)
        else:
            out = img.resize((w, h), Image.LANCZOS)
    elif task_path.endswith('image_rotate'):
        deg = int(kwargs['degrees'])
        if deg == 90:
            out = img.transpose(Image.Transpose.ROTATE_90)
        elif deg == 180:
            out = img.transpose(Image.Transpose.ROTATE_180)
        elif deg == 270:
            out = img.transpose(Image.Transpose.ROTATE_270)
        else:
            raise ValueError('degrees must be 90, 180, or 270')
    elif task_path.endswith('image_crop'):
        left = int(kwargs['left'])
        top = int(kwargs['top'])
        w = int(kwargs['width'])
        h = int(kwargs['height'])
        if left + w > img.width or top + h > img.height:
            raise ValueError('crop rectangle outside source image')
        out = img.crop((left, top, left + w, top + h))
    else:
        out = img.copy()

    # output format
    if task_path.endswith('image_convert'):
        fmt = kwargs['format']
    elif task_path.endswith('image_optimize'):
        fmt = kwargs.get('format') or _fmt_from_path(output_path) or _fmt_from_path(input_path)
        if fmt is None:
            fmt = 'png'
    else:
        fmt = kwargs.get('format') or _fmt_from_path(output_path) or _fmt_from_path(input_path)
        if fmt is None:
            fmt = 'png'

    fmt = fmt.lower()
    if fmt == 'jpg':
        fmt = 'jpeg'

    # alpha -> jpeg rejection
    if fmt == 'jpeg' and (out.mode in ('RGBA', 'LA') or (out.mode == 'P' and 'transparency' in out.info)):
        raise ValueError('converting image with alpha to JPEG is not supported')

    # convert mode for jpeg
    if fmt == 'jpeg' and out.mode not in ('RGB', 'L'):
        out = out.convert('RGB')

    quality = kwargs.get('quality')
    save_kwargs = {}
    if fmt == 'jpeg':
        q = int(quality) if quality is not None else 85
        if not (1 <= q <= 100):
            raise ValueError('quality must be 1..=100')
        save_kwargs['quality'] = q
    # webp lossless like Rust
    if fmt == 'webp':
        save_kwargs['lossless'] = True

    # write atomic
    tmp = output_path + f'.pilotwave-tmp-{os.getpid()}'
    buf = BytesIO()
    out.save(buf, format=fmt.upper(), **save_kwargs)
    with open(tmp, 'wb') as fh:
        fh.write(buf.getvalue())
    os.replace(tmp, output_path)


def run(args: argparse.Namespace) -> int:
    dsn = env('PILOTWAVE_DATABASE_URL') or env('DATABASE_URL')
    queue = env('PILOTWAVE_QUEUE_NAME', 'pilotwave.image')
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
            task_id, task_path, args_kwargs = row
            try:
                kwargs = json.loads(args_kwargs).get('kwargs', {})
                process(task_path, kwargs)
            except Exception as exc:  # noqa: BLE001
                cur.execute(
                    FAILED_SQL, ('pilotwave_worker.processing_error', str(exc)[:4096], task_id)
                )
                last_err = 'pilotwave_worker.processing_error'
            else:
                cur.execute(SUCCESS_SQL, (task_id,))
                last_err = None
            processed += 1
            last_id = task_id
            beat(cur, pid, seen, processed, last_id, last_err)
    return 0


def main() -> None:
    parser = argparse.ArgumentParser(description='Minimal Python image baseline.')
    parser.add_argument('--oneshot', action='store_true')
    parser.add_argument('--max-tasks', type=int, default=None)
    parser.add_argument('--poll-ms', type=int, default=200)
    raise SystemExit(run(parser.parse_args()))


if __name__ == '__main__':
    main()
