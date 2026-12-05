"""Multi-page demo: separate pages per wave with a shared base template."""

from pathlib import Path

from django.conf import settings
from django.db import transaction
from django.shortcuts import redirect, render
from django_tasks_db.models import DBTaskResult

from pilotwave.models import PilotwaveHeartbeat
from pilotwave.tasks import (
    email,
    html,
    image_convert,
    image_crop,
    image_optimize,
    image_resize,
    image_rotate,
    image_thumbnail,
)

DEFAULT_TO = 'team@example.com'
DEFAULT_FROM = 'noreply@example.com'
DEFAULT_SUBJECT = 'Pilotwave example'
DEFAULT_HTML = '<p>Hello from the Pilotwave example app.</p>'
DEFAULT_HTML_WIDTH = 1280
DEFAULT_HTML_HEIGHT = 720
DEFAULT_HTML_WAIT_MS = 1000
DEFAULT_HTML_TIMEOUT_SECS = 30
DEFAULT_IMAGE_WIDTH = 128
DEFAULT_IMAGE_OPERATION = 'thumbnail'

WAVE_QUEUES = {
    'email': 'pilotwave.email',
    'image': 'pilotwave.image',
    'html': 'pilotwave.html',
}
STATUS_CHOICES = ['READY', 'RUNNING', 'SUCCESSFUL', 'FAILED']

IMAGE_OPERATIONS = [
    ('thumbnail', 'Thumbnail'),
    ('resize', 'Resize'),
    ('rotate', 'Rotate'),
    ('crop', 'Crop'),
    ('convert', 'Convert'),
    ('optimize', 'Optimize'),
]

IMAGE_TASKS = {
    'thumbnail': image_thumbnail,
    'resize': image_resize,
    'rotate': image_rotate,
    'crop': image_crop,
    'convert': image_convert,
    'optimize': image_optimize,
}

# A 1x1 PNG so the image wave has a valid input without external assets.
_MINIMAL_PNG = bytes.fromhex(
    '89504e470d0a1a0a0000000d4948445200000001000000010802000000907753de'
    '0000000c49444154789c63606060000000040001f61738550000000049454e44ae426082'
)


def _ensure_sample_image() -> Path:
    read_root = Path(settings.PILOTWAVE_IMAGE_READ_ROOTS[0])
    read_root.mkdir(parents=True, exist_ok=True)
    sample = read_root / 'sample.png'
    if not sample.exists():
        sample.write_bytes(_MINIMAL_PNG)
    Path(settings.PILOTWAVE_IMAGE_WRITE_ROOTS[0]).mkdir(parents=True, exist_ok=True)
    Path(settings.PILOTWAVE_OBSCURA_OUTPUT_ROOTS[0]).mkdir(parents=True, exist_ok=True)
    return sample


def _int_or_none(value):
    value = (value or '').strip() if isinstance(value, str) else value
    if value is None or value == '':
        return None
    try:
        return int(value)
    except (TypeError, ValueError):
        return None


def _bool(value):
    if isinstance(value, bool):
        return value
    if value is None:
        return False
    return str(value).strip().lower() in {'1', 'true', 'yes', 'on', 'checked'}


def _format(value):
    value = (value or '').strip().lower() if isinstance(value, str) else value
    if not value:
        return None
    return value


def _normalize_image_operation(value):
    value = (value or '').strip().lower() if isinstance(value, str) else ''
    if not value:
        return DEFAULT_IMAGE_OPERATION
    if '.' in value:
        value = value.rsplit('.', 1)[-1]
    if value.startswith('image_'):
        value = value[len('image_') :]
    if value.startswith('pilotwave_tasks_'):
        value = value[len('pilotwave_tasks_') :]
    if value in {'thumb', 'thumbnail'}:
        value = 'thumbnail'
    if value in IMAGE_TASKS:
        return value
    # Accept task-path-like or already-canonical names.
    for key in IMAGE_TASKS:
        if key in value:
            return key
    return DEFAULT_IMAGE_OPERATION


def _image_kwargs(operation, request, sample_input, image_output):
    input_path = request.POST.get('input_path', '').strip() or str(sample_input)
    output_path = request.POST.get('output_path', '').strip() or str(image_output)

    kwargs = {
        'input_path': input_path,
        'output_path': output_path,
    }

    width = _int_or_none(request.POST.get('width'))
    height = _int_or_none(request.POST.get('height'))
    fit = (request.POST.get('fit') or 'contain').strip() or 'contain'
    degrees = _int_or_none(request.POST.get('degrees'))
    left = _int_or_none(request.POST.get('left'))
    top = _int_or_none(request.POST.get('top'))
    crop_width = _int_or_none(request.POST.get('crop_width'))
    crop_height = _int_or_none(request.POST.get('crop_height'))
    if crop_width is None:
        crop_width = _int_or_none(request.POST.get('width'))
    if crop_height is None:
        crop_height = _int_or_none(request.POST.get('height'))
    fmt = _format(request.POST.get('format'))
    quality = _int_or_none(request.POST.get('quality'))
    enlarge = _bool(request.POST.get('enlarge'))

    if operation == 'thumbnail':
        kwargs['width'] = width if width is not None else DEFAULT_IMAGE_WIDTH
        if height is not None:
            kwargs['height'] = height
        if 'fit' in request.POST and (request.POST.get('fit') or '').strip():
            kwargs['fit'] = fit if fit in {'contain', 'cover'} else 'contain'
        if fmt is not None:
            kwargs['format'] = fmt
        if quality is not None:
            kwargs['quality'] = quality
    elif operation == 'resize':
        if width is not None:
            kwargs['width'] = width
        if height is not None:
            kwargs['height'] = height
        if 'fit' in request.POST and (request.POST.get('fit') or '').strip():
            kwargs['fit'] = fit if fit in {'contain', 'cover'} else 'contain'
        if 'enlarge' in request.POST:
            kwargs['enlarge'] = enlarge
        if fmt is not None:
            kwargs['format'] = fmt
        if quality is not None:
            kwargs['quality'] = quality
    elif operation == 'rotate':
        kwargs['degrees'] = degrees if degrees in {90, 180, 270} else 90
        if fmt is not None:
            kwargs['format'] = fmt
    elif operation == 'crop':
        kwargs['left'] = 0 if left is None else left
        kwargs['top'] = 0 if top is None else top
        kwargs['width'] = (
            crop_width
            if crop_width is not None
            else (width if width is not None else DEFAULT_IMAGE_WIDTH)
        )
        kwargs['height'] = (
            crop_height
            if crop_height is not None
            else (height if height is not None else DEFAULT_IMAGE_WIDTH)
        )
        if fmt is not None:
            kwargs['format'] = fmt
    elif operation == 'convert':
        kwargs['format'] = fmt if fmt is not None else 'png'
        if quality is not None:
            kwargs['quality'] = quality
    elif operation == 'optimize':
        if fmt is not None:
            kwargs['format'] = fmt
        if quality is not None:
            kwargs['quality'] = quality

    return kwargs


import json


def _fmt_dt(value):
    if value is None:
        return '-'
    return str(value)


def _pretty_json_or_raw(raw):
    if raw is None:
        return '-'
    if isinstance(raw, (dict, list)):
        return json.dumps(raw, indent=2, ensure_ascii=False)
    if isinstance(raw, str):
        try:
            return json.dumps(json.loads(raw), indent=2, ensure_ascii=False)
        except (ValueError, TypeError):
            return raw if raw else '-'
    return str(raw)


def _serialize_task(t):
    """Inspect-style detail for one DBTaskResult row (mirrors `inspect`)."""
    return {
        'id': str(t.id),
        'status': t.status,
        'task_path': t.task_path,
        'queue_name': t.queue_name,
        'backend_name': t.backend_name,
        'priority': t.priority,
        'run_after': _fmt_dt(t.run_after),
        'enqueued_at': _fmt_dt(t.enqueued_at),
        'started_at': _fmt_dt(t.started_at),
        'finished_at': _fmt_dt(t.finished_at),
        'worker_ids': _pretty_json_or_raw(t.worker_ids),
        'return_value': _pretty_json_or_raw(t.return_value),
        'exception_class_path': t.exception_class_path or '-',
        'traceback': t.traceback or '-',
        'args_kwargs': _pretty_json_or_raw(t.args_kwargs),
    }


def _tasks_context(fixed_wave=None, show_wave_filter=False, request=None):
    filter_wave = fixed_wave or ''
    if show_wave_filter:
        filter_wave = (request.GET.get('filter_wave', '').strip() if request else '')
    filter_status = (request.GET.get('filter_status', '').strip() if request else '')
    tasks_qs = DBTaskResult.objects.all().order_by('-enqueued_at')
    if fixed_wave in WAVE_QUEUES:
        tasks_qs = tasks_qs.filter(queue_name=WAVE_QUEUES[fixed_wave])
    elif show_wave_filter and filter_wave in WAVE_QUEUES:
        tasks_qs = tasks_qs.filter(queue_name=WAVE_QUEUES[filter_wave])
    if filter_status in STATUS_CHOICES:
        tasks_qs = tasks_qs.filter(status=filter_status)
    filtered_tasks = list(tasks_qs[:50])
    for t in filtered_tasks:
        t.detail = _serialize_task(t)
    return {
        'filtered_tasks': filtered_tasks,
        'filter_wave': filter_wave,
        'filter_status': filter_status,
        'wave_choices': list(WAVE_QUEUES.keys()),
        'status_choices': STATUS_CHOICES,
        'fixed_wave': fixed_wave or '',
        'show_wave_filter': show_wave_filter,
    }


def _nav_context(active_page, active_operation=''):
    return {
        'active_page': active_page,
        'active_operation': active_operation,
        'image_operations': IMAGE_OPERATIONS,
    }


def index(request):
    return redirect('email')


def email_view(request):
    sent = request.GET.get('sent', '') == 'email'
    if request.method == 'POST':
        to = request.POST.get('to', '').strip() or DEFAULT_TO
        subject = request.POST.get('subject', '').strip() or DEFAULT_SUBJECT
        transaction.on_commit(
            lambda: email.enqueue(
                subject=subject,
                message='Hello from the Pilotwave example app.',
                from_email=DEFAULT_FROM,
                recipient_list=[to],
            )
        )
        return redirect('/email/?sent=email')
    context = {
        'default_to': DEFAULT_TO,
        'default_subject': DEFAULT_SUBJECT,
        'sent': sent,
        'depth': DBTaskResult.objects.filter(
            status='READY', queue_name='pilotwave.email'
        ).count(),
        'heartbeat': PilotwaveHeartbeat.objects.filter(key='pilotwave_worker').first(),
        **_tasks_context(fixed_wave='email', request=request),
        **_nav_context('email'),
    }
    return render(request, 'demo/email.html', context)


def image_view(request, op):
    operation = _normalize_image_operation(op)
    if operation != op:
        return redirect('image', op=operation)
    sample_input = _ensure_sample_image()
    image_output = Path(settings.PILOTWAVE_IMAGE_WRITE_ROOTS[0]) / 'thumb.png'
    sent = request.GET.get('sent', '') == operation
    if request.method == 'POST':
        task_obj = IMAGE_TASKS.get(operation, image_thumbnail)
        kwargs = _image_kwargs(operation, request, sample_input, image_output)
        transaction.on_commit(lambda task=task_obj, payload=kwargs: task.enqueue(**payload))
        return redirect(f'/image/{operation}/?sent={operation}')
    label = dict(IMAGE_OPERATIONS).get(operation, operation)
    context = {
        'operation': operation,
        'operation_label': label,
        'sample_input': str(sample_input),
        'default_image_output': str(image_output),
        'default_image_width': DEFAULT_IMAGE_WIDTH,
        'sent': sent,
        'depth': DBTaskResult.objects.filter(
            status='READY', queue_name='pilotwave.image'
        ).count(),
        'heartbeat': PilotwaveHeartbeat.objects.filter(
            key='pilotwave_worker:pilotwave.image'
        ).first(),
        **_tasks_context(fixed_wave='image', request=request),
        **_nav_context('image', active_operation=operation),
    }
    return render(request, 'demo/image_form.html', context)


def html_view(request):
    sent = request.GET.get('sent', '') == 'html'
    html_output = Path(settings.PILOTWAVE_OBSCURA_OUTPUT_ROOTS[0]) / 'render.png'
    Path(settings.PILOTWAVE_OBSCURA_OUTPUT_ROOTS[0]).mkdir(parents=True, exist_ok=True)
    if request.method == 'POST':
        html_text = request.POST.get('html', '').strip() or DEFAULT_HTML
        output_path = request.POST.get('html_output_path', '').strip() or str(html_output)
        width = _int_or_none(request.POST.get('width')) or DEFAULT_HTML_WIDTH
        height = _int_or_none(request.POST.get('height')) or DEFAULT_HTML_HEIGHT
        wait_ms = _int_or_none(request.POST.get('wait_ms')) or DEFAULT_HTML_WAIT_MS
        timeout_secs = (
            _int_or_none(request.POST.get('timeout_secs')) or DEFAULT_HTML_TIMEOUT_SECS
        )
        payload = {
            'html': html_text,
            'output_path': output_path,
            'width': width,
            'height': height,
            'wait_ms': wait_ms,
            'timeout_secs': timeout_secs,
        }
        transaction.on_commit(lambda payload=payload: html.enqueue(**payload))
        return redirect('/html/?sent=html')
    context = {
        'default_html': DEFAULT_HTML,
        'default_html_output': str(html_output),
        'default_html_width': DEFAULT_HTML_WIDTH,
        'default_html_height': DEFAULT_HTML_HEIGHT,
        'default_html_wait_ms': DEFAULT_HTML_WAIT_MS,
        'default_html_timeout_secs': DEFAULT_HTML_TIMEOUT_SECS,
        'sent': sent,
        'depth': DBTaskResult.objects.filter(
            status='READY', queue_name='pilotwave.html'
        ).count(),
        'heartbeat': PilotwaveHeartbeat.objects.filter(
            key='pilotwave_worker:pilotwave.html'
        ).first(),
        **_tasks_context(fixed_wave='html', request=request),
        **_nav_context('html'),
    }
    return render(request, 'demo/html.html', context)


def tasks_view(request):
    context = {
        'email_depth': DBTaskResult.objects.filter(
            status='READY', queue_name='pilotwave.email'
        ).count(),
        'image_depth': DBTaskResult.objects.filter(
            status='READY', queue_name='pilotwave.image'
        ).count(),
        'html_depth': DBTaskResult.objects.filter(
            status='READY', queue_name='pilotwave.html'
        ).count(),
        **_tasks_context(show_wave_filter=True, request=request),
        **_nav_context('tasks'),
    }
    return render(request, 'demo/tasks.html', context)

