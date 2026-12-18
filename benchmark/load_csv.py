"""Load benchmark CSV rows into the django-tasks-db queue table.

Generalized payload construction via a registry keyed by ``task_path``.
Supports email, all six image variations, and html. Path resolution for
image/html roots and ``{n}`` placeholders is handled here.

Runnable as: ``.venv/bin/python benchmark/load_csv.py [--csv ...]``
"""

from __future__ import annotations

import argparse
import csv
import json
import os
import uuid
from pathlib import Path
from typing import Any

import psycopg

QUEUE_TABLE = 'django_tasks_database_dbtaskresult'
SENTINEL = '9999-01-01T00:00:00Z'


def dsn() -> str:
    return os.environ.get('DATABASE_URL') or os.environ.get('PILOTWAVE_DATABASE_URL', '')


def queue_scope() -> tuple[str, str]:
    return (
        os.environ.get('PILOTWAVE_QUEUE_NAME', 'pilotwave.email'),
        os.environ.get('PILOTWAVE_BACKEND_NAME', 'default'),
    )


def _first_env_root(name: str) -> str | None:
    raw = os.environ.get(name, '')
    if not raw.strip():
        return None
    return raw.split(',')[0].strip()


def _as_int(value: Any) -> int | None:
    if value is None:
        return None
    s = str(value).strip()
    if s == '':
        return None
    try:
        return int(s)
    except (TypeError, ValueError):
        return None


def _as_bool(value: Any) -> bool:
    if isinstance(value, bool):
        return value
    s = str(value).strip().lower()
    if s in ('1', 'true', 'yes', 'y'):
        return True
    if s in ('0', 'false', 'no', 'n', ''):
        return False
    return bool(s)


def resolve_path(value: Any, root: str | None, index: int = 1) -> str | None:
    """Resolve a possibly-relative path against ``root`` and expand ``{n}``.

    Payload paths are always emitted with forward slashes: the wave workers
    are Rust and accept Windows absolute paths in POSIX form (``C:/...``),
    and this keeps the payload identical on Linux and Windows.
    """
    if value is None:
        return None
    s = str(value).strip()
    if s == '':
        return None
    s = s.format(n=index)
    p = Path(s)
    if p.is_absolute():
        return p.as_posix()
    if root:
        return (Path(root) / s).as_posix()
    return p.as_posix()


def build_email_payload(row: dict[str, Any]) -> dict[str, Any]:
    return {
        'args': [],
        'kwargs': {
            'subject': row['subject'],
            'message': row['text_body'],
            'from_email': 'benchmark@example.com',
            'recipient_list': [row['to']],
            'html_message': row['html_body'],
        },
    }


def build_image_payload(
    task_path: str,
    row: dict[str, Any],
    read_root: str | None = None,
    write_root: str | None = None,
    index: int = 1,
) -> dict[str, Any]:
    # params_json forward-compat override
    params: dict[str, Any] = {}
    raw_params = (row.get('params_json') or '').strip() if row.get('params_json') is not None else ''
    if raw_params:
        params = json.loads(raw_params)

    input_raw = row.get('input') or row.get('input_path')
    output_raw = row.get('output') or row.get('output_path')
    input_path = resolve_path(input_raw, read_root, index)
    output_path = resolve_path(output_raw, write_root, index)

    kwargs: dict[str, Any] = {'input_path': input_path, 'output_path': output_path}

    # merge explicit columns
    width = _as_int(row.get('width'))
    height = _as_int(row.get('height'))
    crop_width = _as_int(row.get('crop_width'))
    crop_height = _as_int(row.get('crop_height'))
    degrees = _as_int(row.get('degrees'))
    left = _as_int(row.get('left'))
    top = _as_int(row.get('top'))
    quality = _as_int(row.get('quality'))
    fmt = (row.get('format') or '').strip() or None
    fit = (row.get('fit') or '').strip() or None
    enlarge_raw = row.get('enlarge')
    enlarge = None if enlarge_raw is None or str(enlarge_raw).strip() == '' else _as_bool(enlarge_raw)

    if task_path.endswith('image_thumbnail'):
        if width is not None:
            kwargs['width'] = width
        if height is not None:
            kwargs['height'] = height
        if fit:
            kwargs['fit'] = fit
        if fmt:
            kwargs['format'] = fmt
        if quality is not None:
            kwargs['quality'] = quality
    elif task_path.endswith('image_resize'):
        if width is not None:
            kwargs['width'] = width
        if height is not None:
            kwargs['height'] = height
        if fit:
            kwargs['fit'] = fit
        if enlarge is not None:
            kwargs['enlarge'] = enlarge
        if fmt:
            kwargs['format'] = fmt
        if quality is not None:
            kwargs['quality'] = quality
    elif task_path.endswith('image_rotate'):
        if degrees is not None:
            kwargs['degrees'] = degrees
        if fmt:
            kwargs['format'] = fmt
    elif task_path.endswith('image_crop'):
        if left is not None:
            kwargs['left'] = left
        if top is not None:
            kwargs['top'] = top
        wv = crop_width if crop_width is not None else width
        hv = crop_height if crop_height is not None else height
        if wv is not None:
            kwargs['width'] = wv
        if hv is not None:
            kwargs['height'] = hv
        if fmt:
            kwargs['format'] = fmt
    elif task_path.endswith('image_convert'):
        # format required; derive from output extension if missing
        if fmt:
            kwargs['format'] = fmt
        elif output_path:
            ext = Path(output_path).suffix.lstrip('.').lower()
            if ext == 'jpg':
                ext = 'jpeg'
            if ext in ('png', 'jpeg', 'webp'):
                kwargs['format'] = ext
        if quality is not None:
            kwargs['quality'] = quality
    elif task_path.endswith('image_optimize'):
        if fmt:
            kwargs['format'] = fmt
        if quality is not None:
            kwargs['quality'] = quality

    # params_json overrides
    if params:
        # params may be full kwargs or wrapped
        p_kwargs = params.get('kwargs', params) if isinstance(params, dict) else {}
        if isinstance(p_kwargs, dict):
            kwargs.update(p_kwargs)

    return {'args': [], 'kwargs': kwargs}


def build_html_payload(
    row: dict[str, Any],
    read_root: str | None = None,
    write_root: str | None = None,
    html_template: str | None = None,
    index: int = 1,
) -> dict[str, Any]:
    html_raw = (row.get('html') or '').strip()
    if html_raw == '@template':
        if html_template is None:
            raise ValueError('html_template required for @template')
        html = Path(html_template).read_text()
    else:
        html = html_raw

    output_path = resolve_path(row.get('output') or row.get('output_path'), write_root, index)

    kwargs: dict[str, Any] = {'html': html, 'output_path': output_path}
    for key in ('width', 'height', 'wait_ms', 'timeout_secs'):
        v = _as_int(row.get(key))
        if v is not None:
            kwargs[key] = v

    # params_json forward-compat
    raw_params = (row.get('params_json') or '').strip() if row.get('params_json') is not None else ''
    if raw_params:
        params = json.loads(raw_params)
        p_kwargs = params.get('kwargs', params) if isinstance(params, dict) else {}
        if isinstance(p_kwargs, dict):
            kwargs.update(p_kwargs)

    return {'args': [], 'kwargs': kwargs}


def build_payload(
    task_path: str,
    row: dict[str, Any],
    read_root: str | None = None,
    write_root: str | None = None,
    html_template: str | None = None,
    index: int = 1,
) -> dict[str, Any]:
    if task_path == 'pilotwave.tasks.email':
        return build_email_payload(row)
    if task_path.startswith('pilotwave.tasks.image_'):
        return build_image_payload(task_path, row, read_root, write_root, index)
    if task_path == 'pilotwave.tasks.html':
        return build_html_payload(row, read_root, write_root, html_template, index)
    raise ValueError(f'unknown task_path: {task_path}')


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument('--csv', default='benchmark/tasks_100.csv')
    parser.add_argument('--count', type=int, default=None, help='load first N rows (smoke test)')
    parser.add_argument('--no-clear', action='store_true', help='append, do not clear first')
    parser.add_argument('--wave', choices=['email', 'image', 'html'], default=None)
    parser.add_argument('--read-root', default=None, help='image input root')
    parser.add_argument('--write-root', default=None, help='image/html output root')
    parser.add_argument('--html-template', default=None, help='html fixture template')
    args = parser.parse_args()

    read_root = args.read_root or _first_env_root('PILOTWAVE_IMAGE_READ_ROOTS')
    write_root = args.write_root or _first_env_root('PILOTWAVE_IMAGE_WRITE_ROOTS') or _first_env_root('PILOTWAVE_OBSCURA_OUTPUT_ROOTS')
    html_template = args.html_template

    queue, backend = queue_scope()

    with open(args.csv, newline='') as fh:
        rows = list(csv.DictReader(fh))
    if args.count is not None:
        rows = rows[: args.count]

    # determine task path per row
    env_paths = os.environ.get('PILOTWAVE_TASK_PATHS', 'pilotwave.tasks.email')
    default_task_path = env_paths.split(',')[0].strip()

    row_task_paths: list[str] = []
    for row in rows:
        tp = (row.get('task_path') or '').strip()
        if not tp:
            tp = default_task_path
        row_task_paths.append(tp)

    distinct_paths = sorted(set(row_task_paths))

    with psycopg.connect(dsn(), autocommit=True) as conn, conn.cursor() as cur:
        if not args.no_clear:
            cur.execute(
                f'DELETE FROM {QUEUE_TABLE} WHERE queue_name=%s AND backend_name=%s AND task_path = ANY(%s)',
                (queue, backend, distinct_paths),
            )
            print(f'cleared queue={queue} backend={backend} paths={distinct_paths} ({cur.rowcount} rows)')
        else:
            cur.execute(
                f"SELECT count(*) FROM {QUEUE_TABLE} WHERE status='READY'"
                ' AND queue_name=%s AND backend_name=%s',
                (queue, backend),
            )
            if cur.fetchone()[0] > 0:
                print('queue already loaded, skipping (--no-clear)')
                return
        for idx, row in enumerate(rows, start=1):
            tp = row_task_paths[idx - 1]
            payload = build_payload(tp, row, read_root, write_root, html_template, idx)
            cur.execute(
                f'INSERT INTO {QUEUE_TABLE} (id, status, task_path, args_kwargs, priority,'
                f' run_after, queue_name, backend_name, enqueued_at, worker_ids,'
                ' return_value, exception_class_path, traceback)'
                " VALUES (%s::uuid, 'READY', %s, %s::jsonb, 0,"
                f" '{SENTINEL}', %s, %s, NOW(), '[]'::jsonb,"
                " 'null'::jsonb, '', '')",
                (str(uuid.uuid4()), tp, json.dumps(payload), queue, backend),
            )
    print(f'loaded {len(rows)} READY rows queue={queue}')


if __name__ == '__main__':
    main()
