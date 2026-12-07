"""Dedicated Django Tasks backend for Pilotwave producer queues.

``PilotwaveBackend`` reuses ``django-tasks-db`` storage (same table, same
worker) and adds only opinion:

* its queue scope is pinned to the three canonical ``pilotwave.*`` queues;
* ``validate_task`` rejects a task whose queue/task-path pair is not canonical;
* ``enqueue``/``aenqueue`` validate the payload before the row is inserted.

Rust remains authoritative; these checks exist so a bad payload fails before
``INSERT`` instead of seconds later in a worker.
"""

from typing import Any

from django.core import checks
from django.tasks.exceptions import InvalidTask
from django_tasks_db.backend import DatabaseBackend

from pilotwave.validation import (
    CANONICAL_QUEUES,
    CANONICAL_TASK_PAIRS,
    validate_task_payload,
)


class PilotwaveBackend(DatabaseBackend):
    """``django-tasks-db`` storage with Pilotwave's queue/task/payload opinion."""

    def __init__(self, alias: str, params: dict[str, Any]) -> None:
        super().__init__(alias, params)
        raw_queues = params.get('QUEUES', ())
        if isinstance(raw_queues, str):
            self.configured_queues = frozenset({raw_queues})
        elif isinstance(raw_queues, (list, tuple, set, frozenset)):
            self.configured_queues = frozenset(raw_queues)
        else:
            self.configured_queues = frozenset()
        # Pin the scope regardless of a misconfigured QUEUES list; ``check``
        # reports the mismatch so it cannot pass silently.
        self.queues = set(CANONICAL_QUEUES)

    def validate_task(self, task: Any) -> None:
        super().validate_task(task)

        expected_queue = CANONICAL_TASK_PAIRS.get(task.module_path)
        if expected_queue is None:
            known = ', '.join(sorted(CANONICAL_TASK_PAIRS))
            raise InvalidTask(
                f'Task path {task.module_path!r} is not a Pilotwave task. '
                f'Canonical task paths are: {known}.'
            )
        if task.queue_name != expected_queue:
            raise InvalidTask(
                f'Task {task.module_path!r} must use queue {expected_queue!r}, '
                f'not {task.queue_name!r}.'
            )

    def enqueue(self, task: Any, args: Any, kwargs: Any) -> Any:
        self.validate_task(task)
        validate_task_payload(task.module_path, args, kwargs)
        return super().enqueue(task, args, kwargs)

    async def aenqueue(self, task: Any, args: Any, kwargs: Any) -> Any:
        self.validate_task(task)
        validate_task_payload(task.module_path, args, kwargs)
        return await super().aenqueue(task, args, kwargs)

    def check(self, **kwargs: Any) -> list[checks.CheckMessage]:
        messages = list(super().check(**kwargs))
        if self.configured_queues != frozenset(CANONICAL_QUEUES):
            expected = ', '.join(sorted(CANONICAL_QUEUES))
            configured = ', '.join(sorted(self.configured_queues)) or '<missing>'
            messages.append(
                checks.Error(
                    f'Pilotwave backend {self.alias!r} has QUEUES={configured}; '
                    f'expected exactly {expected}.',
                    hint=(
                        "Set TASKS['pilotwave']['QUEUES'] to the three canonical "
                        "'pilotwave.*' queues."
                    ),
                    id='pilotwave.E002',
                )
            )
        return messages
