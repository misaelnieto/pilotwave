"""Pilotwave shipped tasks (pure Django Tasks API, no wrapper).

Every task is keyword-only, explicitly typed, JSON-round-trippable, and bound
to the dedicated ``pilotwave`` backend alias.  There is **no Python fallback**:
each body unconditionally raises ``RuntimeError`` because the Rust worker
binary is the only executor.

Canonical pairs (ADR-005 §2.3):

* ``pilotwave.tasks.email`` -> ``pilotwave.email`` -> ``pilotwave-email``
* ``pilotwave.tasks.html`` -> ``pilotwave.html`` -> ``pilotwave-html``
* ``pilotwave.tasks.image_*`` -> ``pilotwave.image`` -> ``pilotwave-image``

Enqueue directly — ``email.enqueue(...)`` or ``.using(...).enqueue(...)``.
``Task.enqueue`` writes the row immediately: it does NOT defer to
``transaction.on_commit``.  Callers inside a transaction must wrap the call
themselves, e.g. ``transaction.on_commit(lambda: email.enqueue(...))``.
``.using(run_after=..., priority=..., queue_name=...)`` keeps working; it is
plain ``django.tasks`` API and the queue must remain canonical for the task.
"""

from datetime import UTC, datetime
from typing import Literal

from django.tasks import task

from pilotwave.validation import (
    CANONICAL_QUEUES,
    CANONICAL_TASK_PAIRS,
    QUEUE_EMAIL,
    QUEUE_HTML,
    QUEUE_IMAGE,
    TASK_PATH_EMAIL,
    TASK_PATH_HTML,
    TASK_PATH_IMAGE_CONVERT,
    TASK_PATH_IMAGE_CROP,
    TASK_PATH_IMAGE_OPTIMIZE,
    TASK_PATH_IMAGE_RESIZE,
    TASK_PATH_IMAGE_ROTATE,
    TASK_PATH_IMAGE_THUMBNAIL,
)

__all__ = [
    'CANONICAL_QUEUES',
    'CANONICAL_TASK_PAIRS',
    'QUEUE_EMAIL',
    'QUEUE_IMAGE',
    'QUEUE_NAMES',
    'QUEUE_HTML',
    'TASK_PATHS',
    'TASK_PATH_EMAIL',
    'TASK_PATH_IMAGE_CONVERT',
    'TASK_PATH_IMAGE_CROP',
    'TASK_PATH_IMAGE_OPTIMIZE',
    'TASK_PATH_IMAGE_RESIZE',
    'TASK_PATH_IMAGE_ROTATE',
    'TASK_PATH_IMAGE_THUMBNAIL',
    'TASK_PATH_HTML',
    'TASK_RUN_AFTER_SENTINEL',
    'email',
    'image_convert',
    'image_crop',
    'image_optimize',
    'image_resize',
    'image_rotate',
    'image_thumbnail',
    'html',
]

QUEUE_NAMES = CANONICAL_QUEUES
TASK_PATHS = tuple(CANONICAL_TASK_PAIRS)

# Same sentinel the worker uses: run_after "not deferred" (contract §Queue row).
TASK_RUN_AFTER_SENTINEL = datetime(9999, 1, 1, tzinfo=UTC)


@task(queue_name=QUEUE_EMAIL, backend='pilotwave')
def email(
    *,
    subject: str,
    message: str,
    from_email: str,
    recipient_list: list[str],
    fail_silently: bool = False,
    html_message: str | None = None,
    attachment_paths: list[str] | None = None,
    attachment_sizes: list[int] | None = None,
) -> None:
    """Send an email; drained only by ``pilotwave-email``."""
    raise RuntimeError('drained only by pilotwave-email')


@task(queue_name=QUEUE_HTML, backend='pilotwave')
def html(
    *,
    html: str,
    output_path: str,
    width: int = 1280,
    height: int = 720,
    wait_ms: int = 1000,
    timeout_secs: int = 30,
) -> None:
    """Render HTML to a PNG; drained only by ``pilotwave-html``."""
    raise RuntimeError('drained only by pilotwave-html')


@task(queue_name=QUEUE_IMAGE, backend='pilotwave')
def image_thumbnail(
    *,
    input_path: str,
    output_path: str,
    width: int,
    height: int | None = None,
    fit: Literal['contain', 'cover'] = 'contain',
    format: Literal['png', 'jpeg', 'webp'] | None = None,
    quality: int | None = None,
) -> None:
    """Create a thumbnail; drained only by ``pilotwave-image``."""
    raise RuntimeError('drained only by pilotwave-image')


@task(queue_name=QUEUE_IMAGE, backend='pilotwave')
def image_resize(
    *,
    input_path: str,
    output_path: str,
    width: int | None = None,
    height: int | None = None,
    fit: Literal['contain', 'cover'] = 'contain',
    enlarge: bool = False,
    format: Literal['png', 'jpeg', 'webp'] | None = None,
    quality: int | None = None,
) -> None:
    """Resize an image; drained only by ``pilotwave-image``."""
    raise RuntimeError('drained only by pilotwave-image')


@task(queue_name=QUEUE_IMAGE, backend='pilotwave')
def image_rotate(
    *,
    input_path: str,
    output_path: str,
    degrees: Literal[90, 180, 270],
    format: Literal['png', 'jpeg', 'webp'] | None = None,
) -> None:
    """Rotate an image; drained only by ``pilotwave-image``."""
    raise RuntimeError('drained only by pilotwave-image')


@task(queue_name=QUEUE_IMAGE, backend='pilotwave')
def image_crop(
    *,
    input_path: str,
    output_path: str,
    left: int,
    top: int,
    width: int,
    height: int,
    format: Literal['png', 'jpeg', 'webp'] | None = None,
) -> None:
    """Crop an image; drained only by ``pilotwave-image``."""
    raise RuntimeError('drained only by pilotwave-image')


@task(queue_name=QUEUE_IMAGE, backend='pilotwave')
def image_convert(
    *,
    input_path: str,
    output_path: str,
    format: Literal['png', 'jpeg', 'webp'],
    quality: int | None = None,
) -> None:
    """Convert an image; drained only by ``pilotwave-image``."""
    raise RuntimeError('drained only by pilotwave-image')


@task(queue_name=QUEUE_IMAGE, backend='pilotwave')
def image_optimize(
    *,
    input_path: str,
    output_path: str,
    format: Literal['png', 'jpeg', 'webp'] | None = None,
    quality: int | None = None,
) -> None:
    """Optimize an image; drained only by ``pilotwave-image``."""
    raise RuntimeError('drained only by pilotwave-image')
