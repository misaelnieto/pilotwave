"""Pilotwave backend: canonical pairs, payload validation and system checks."""

import pytest
from django.tasks import Task
from django.tasks.exceptions import InvalidTask
from django.test import override_settings
from django_tasks_db.models import DBTaskResult

from pilotwave.backends import PilotwaveBackend
from pilotwave.checks import check_queue_alias_leakage
from pilotwave.tasks import email
from pilotwave.validation import (
    CANONICAL_QUEUES,
    TASK_PATH_EMAIL,
    validate_task_payload,
)


def not_pilotwave():
    return None


def test_backend_is_registered_with_pinned_queues():
    from django.tasks import task_backends

    backend = task_backends['pilotwave']
    assert isinstance(backend, PilotwaveBackend)
    assert backend.queues == set(CANONICAL_QUEUES)
    assert backend.configured_queues == frozenset(CANONICAL_QUEUES)
    assert backend.check() == []


def test_validate_task_rejects_foreign_queue():
    with pytest.raises(InvalidTask):
        email.using(queue_name='default')


def test_validate_task_rejects_foreign_task_path():
    with pytest.raises(InvalidTask, match='not a Pilotwave task'):
        Task(func=not_pilotwave, queue_name='pilotwave.email', backend='pilotwave')


def test_backend_check_flags_wrong_queues():
    backend = PilotwaveBackend(
        'pilotwave',
        {
            'BACKEND': 'pilotwave.backends.PilotwaveBackend',
            'QUEUES': ['pilotwave.email'],
        },
    )
    assert backend.queues == set(CANONICAL_QUEUES)
    messages = backend.check()
    assert [message.id for message in messages] == ['pilotwave.E002']


@pytest.mark.django_db
def test_enqueue_writes_canonical_row():
    email.enqueue(
        subject='Hola',
        message='cuerpo',
        from_email='team@example.com',
        recipient_list=['team@example.com'],
    )
    row = DBTaskResult.objects.get()
    assert row.status == 'READY'
    assert row.queue_name == 'pilotwave.email'
    assert row.task_path == TASK_PATH_EMAIL
    assert row.backend_name == 'pilotwave'
    assert row.args_kwargs == {
        'args': [],
        'kwargs': {
            'subject': 'Hola',
            'message': 'cuerpo',
            'from_email': 'team@example.com',
            'recipient_list': ['team@example.com'],
        },
    }


@pytest.mark.django_db
def test_invalid_payload_inserts_no_row():
    with pytest.raises(InvalidTask):
        email.enqueue(
            subject='Hola',
            message='cuerpo',
            from_email='team@example.com',
            recipient_list=[],
        )
    assert DBTaskResult.objects.count() == 0


def test_system_check_flags_pilotwave_queue_under_default():
    leaky = {
        'default': {
            'BACKEND': 'django_tasks_db.DatabaseBackend',
            'QUEUES': ['default', 'pilotwave.email'],
        },
        'pilotwave': {
            'BACKEND': 'pilotwave.backends.PilotwaveBackend',
            'QUEUES': list(CANONICAL_QUEUES),
        },
    }
    with override_settings(TASKS=leaky):
        messages = check_queue_alias_leakage()
    assert [message.id for message in messages] == ['pilotwave.E001']
    assert 'pilotwave.email' in messages[0].msg


def test_system_check_passes_for_correct_config():
    correct = {
        'default': {
            'BACKEND': 'django_tasks_db.DatabaseBackend',
            'QUEUES': ['default'],
        },
        'pilotwave': {
            'BACKEND': 'pilotwave.backends.PilotwaveBackend',
            'QUEUES': list(CANONICAL_QUEUES),
        },
    }
    with override_settings(TASKS=correct):
        assert check_queue_alias_leakage() == []


def test_system_check_tolerates_malformed_settings():
    with override_settings(TASKS=None):
        assert check_queue_alias_leakage() == []
    with override_settings(TASKS={'default': 'not-a-mapping'}):
        assert check_queue_alias_leakage() == []


def test_validate_task_payload_rejects_positional_args():
    with pytest.raises(InvalidTask, match='keyword-only'):
        validate_task_payload(
            TASK_PATH_EMAIL,
            ('positional',),
            {
                'subject': 's',
                'message': 'm',
                'from_email': 'a@b.com',
                'recipient_list': ['a@b.com'],
            },
        )
