"""Enqueue path: shipped tasks write contract-shaped rows.

No wrapper exists: producers call ``pilotwave.tasks.<task>`` directly
(``.enqueue(...)`` / ``.using(...).enqueue(...)``). The Rust workers validate
everything authoritatively; these tests pin the Python surface, the canonical
pairs, and the stored envelope shape.
"""

import json
from datetime import UTC, datetime
from pathlib import Path

import pytest
from django.conf import settings
from django_tasks_db.models import DBTaskResult

from pilotwave.tasks import (
    TASK_RUN_AFTER_SENTINEL,
    email,
    html,
    image_convert,
    image_crop,
    image_optimize,
    image_resize,
    image_rotate,
    image_thumbnail,
)

pytestmark = pytest.mark.django_db

EMAIL_KWARGS = {
    'subject': 'Hola',
    'message': 'cuerpo',
    'from_email': 'team@example.com',
    'recipient_list': ['team@example.com'],
}

_IMAGE_INPUT = str(Path(settings.PILOTWAVE_IMAGE_READ_ROOTS[0]) / 'input.png')
_IMAGE_OUTPUT = str(Path(settings.PILOTWAVE_IMAGE_WRITE_ROOTS[0]) / 'output.png')
_HTML_OUTPUT = str(Path(settings.PILOTWAVE_OBSCURA_OUTPUT_ROOTS[0]) / 'output.png')

CANONICAL_TASKS = [
    (email, 'pilotwave.tasks.email', 'pilotwave.email'),
    (html, 'pilotwave.tasks.html', 'pilotwave.html'),
    (image_thumbnail, 'pilotwave.tasks.image_thumbnail', 'pilotwave.image'),
    (image_resize, 'pilotwave.tasks.image_resize', 'pilotwave.image'),
    (image_rotate, 'pilotwave.tasks.image_rotate', 'pilotwave.image'),
    (image_crop, 'pilotwave.tasks.image_crop', 'pilotwave.image'),
    (image_convert, 'pilotwave.tasks.image_convert', 'pilotwave.image'),
    (image_optimize, 'pilotwave.tasks.image_optimize', 'pilotwave.image'),
]


@pytest.mark.parametrize(('task_obj', 'task_path', 'queue_name'), CANONICAL_TASKS)
def test_tasks_are_bound_to_canonical_pairs(task_obj, task_path, queue_name):
    assert task_obj.module_path == task_path
    assert task_obj.queue_name == queue_name
    assert task_obj.backend == 'pilotwave'


def test_email_body_raises():
    with pytest.raises(RuntimeError, match='pilotwave-email'):
        email.call(**EMAIL_KWARGS)


def test_html_body_raises():
    with pytest.raises(RuntimeError, match='pilotwave-html'):
        html.call(html='<p>x</p>', output_path='/tmp/out.png')


@pytest.mark.parametrize(
    ('task_obj', 'call_kwargs'),
    [
        (
            image_thumbnail,
            {'input_path': '/tmp/in.png', 'output_path': '/tmp/out.png', 'width': 10},
        ),
        (image_resize, {'input_path': '/tmp/in.png', 'output_path': '/tmp/out.png', 'width': 10}),
        (image_rotate, {'input_path': '/tmp/in.png', 'output_path': '/tmp/out.png', 'degrees': 90}),
        (
            image_crop,
            {
                'input_path': '/tmp/in.png',
                'output_path': '/tmp/out.png',
                'left': 0,
                'top': 0,
                'width': 10,
                'height': 10,
            },
        ),
        (
            image_convert,
            {'input_path': '/tmp/in.png', 'output_path': '/tmp/out.png', 'format': 'png'},
        ),
        (image_optimize, {'input_path': '/tmp/in.png', 'output_path': '/tmp/out.png'}),
    ],
)
def test_image_bodies_raise(task_obj, call_kwargs):
    with pytest.raises(RuntimeError, match='pilotwave-image'):
        task_obj.call(**call_kwargs)


def test_email_enqueue_writes_kwargs_only_payload():
    email.enqueue(**EMAIL_KWARGS)

    row = DBTaskResult.objects.get()
    assert row.status == 'READY'
    assert row.queue_name == 'pilotwave.email'
    assert row.backend_name == 'pilotwave'
    assert row.task_path == 'pilotwave.tasks.email'

    payload = json.loads(json.dumps(row.args_kwargs))
    assert payload == {'args': [], 'kwargs': EMAIL_KWARGS}
    assert set(payload) == {'args', 'kwargs'}
    assert 'schema' not in payload
    assert 'schema' not in payload['kwargs']


def test_image_enqueue_writes_canonical_row():
    image_thumbnail.enqueue(input_path=_IMAGE_INPUT, output_path=_IMAGE_OUTPUT, width=128)

    row = DBTaskResult.objects.get()
    assert row.status == 'READY'
    assert row.queue_name == 'pilotwave.image'
    assert row.backend_name == 'pilotwave'
    assert row.task_path == 'pilotwave.tasks.image_thumbnail'
    assert json.loads(json.dumps(row.args_kwargs)) == {
        'args': [],
        'kwargs': {
            'input_path': _IMAGE_INPUT,
            'output_path': _IMAGE_OUTPUT,
            'width': 128,
        },
    }


def test_html_enqueue_writes_canonical_row():
    html.enqueue(html='<p>x</p>', output_path=_HTML_OUTPUT)

    row = DBTaskResult.objects.get()
    assert row.status == 'READY'
    assert row.queue_name == 'pilotwave.html'
    assert row.backend_name == 'pilotwave'
    assert row.task_path == 'pilotwave.tasks.html'
    assert json.loads(json.dumps(row.args_kwargs)) == {
        'args': [],
        'kwargs': {'html': '<p>x</p>', 'output_path': _HTML_OUTPUT},
    }


def test_using_run_after_defers_row():
    email.using(run_after=datetime(2099, 1, 1, tzinfo=UTC)).enqueue(**EMAIL_KWARGS)
    assert DBTaskResult.objects.ready().count() == 0
    DBTaskResult.objects.update(run_after=TASK_RUN_AFTER_SENTINEL)
    assert DBTaskResult.objects.ready().count() == 1


def test_contract_fixtures_are_kwargs_only():
    contracts = Path(__file__).resolve().parents[1] / 'contracts' / 'payloads'
    for path in contracts.glob('*.json'):
        payload = json.loads(path.read_text())
        assert set(payload) == {'args', 'kwargs'}
        assert 'schema' not in payload
        assert 'schema' not in payload['kwargs']
