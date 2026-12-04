"""Single-page demo: enqueue test tasks for the email, image and html waves."""

from pathlib import Path

from django.conf import settings
from django.db import transaction
from django.shortcuts import redirect, render
from django_tasks_db.models import DBTaskResult

from pilotwave.models import PilotwaveHeartbeat
from pilotwave.tasks import email, html, image_thumbnail

DEFAULT_TO = 'team@example.com'
DEFAULT_FROM = 'noreply@example.com'
DEFAULT_SUBJECT = 'Pilotwave example'
DEFAULT_HTML = '<p>Hello from the Pilotwave example app.</p>'
DEFAULT_IMAGE_WIDTH = 128

WAVE_QUEUES = {
    'email': 'pilotwave.email',
    'image': 'pilotwave.image',
    'html': 'pilotwave.html',
}
STATUS_CHOICES = ['READY', 'RUNNING', 'SUCCESSFUL', 'FAILED']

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


def index(request):
    sample_input = _ensure_sample_image()

    filter_wave = request.GET.get('filter_wave', '').strip()
    filter_status = request.GET.get('filter_status', '').strip()
    tasks_qs = DBTaskResult.objects.all().order_by('-enqueued_at')
    if filter_wave in WAVE_QUEUES:
        tasks_qs = tasks_qs.filter(queue_name=WAVE_QUEUES[filter_wave])
    if filter_status in STATUS_CHOICES:
        tasks_qs = tasks_qs.filter(status=filter_status)
    filtered_tasks = list(tasks_qs[:50])
    image_output = Path(settings.PILOTWAVE_IMAGE_WRITE_ROOTS[0]) / 'thumb.png'
    html_output = Path(settings.PILOTWAVE_OBSCURA_OUTPUT_ROOTS[0]) / 'render.png'

    context = {
        'default_to': DEFAULT_TO,
        'default_subject': DEFAULT_SUBJECT,
        'default_html': DEFAULT_HTML,
        'default_image_width': DEFAULT_IMAGE_WIDTH,
        'sample_input': str(sample_input),
        'default_image_output': str(image_output),
        'default_html_output': str(html_output),
        'sent': request.GET.get('sent', ''),
        'filtered_tasks': filtered_tasks,
        'filter_wave': filter_wave,
        'filter_status': filter_status,
        'wave_choices': list(WAVE_QUEUES.keys()),
        'status_choices': STATUS_CHOICES,
        'email_depth': DBTaskResult.objects.filter(
            status='READY', queue_name='pilotwave.email'
        ).count(),
        'image_depth': DBTaskResult.objects.filter(
            status='READY', queue_name='pilotwave.image'
        ).count(),
        'html_depth': DBTaskResult.objects.filter(
            status='READY', queue_name='pilotwave.html'
        ).count(),
        'email_heartbeat': PilotwaveHeartbeat.objects.filter(
            key='pilotwave_worker'
        ).first(),
        'image_heartbeat': PilotwaveHeartbeat.objects.filter(
            key='pilotwave_worker:pilotwave.image'
        ).first(),
        'html_heartbeat': PilotwaveHeartbeat.objects.filter(
            key='pilotwave_worker:pilotwave.html'
        ).first(),
    }

    if request.method != 'POST':
        return render(request, 'demo/index.html', context)

    wave = request.POST.get('wave', '').strip()

    if wave == 'email':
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
        return redirect('/?sent=email')

    if wave == 'image':
        input_path = request.POST.get('input_path', '').strip() or str(sample_input)
        output_path = request.POST.get('output_path', '').strip() or str(image_output)
        try:
            width = int(request.POST.get('width', '').strip() or DEFAULT_IMAGE_WIDTH)
        except ValueError:
            width = DEFAULT_IMAGE_WIDTH
        transaction.on_commit(
            lambda: image_thumbnail.enqueue(
                input_path=input_path,
                output_path=output_path,
                width=width,
            )
        )
        return redirect('/?sent=image')

    if wave == 'html':
        html_text = request.POST.get('html', '').strip() or DEFAULT_HTML
        output_path = request.POST.get('html_output_path', '').strip() or str(html_output)
        transaction.on_commit(
            lambda: html.enqueue(html=html_text, output_path=output_path)
        )
        return redirect('/?sent=html')

    return redirect('/')