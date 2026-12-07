"""Structural validation for Pilotwave producer payloads.

This module is the Python side of the enqueue contract.  It is deliberately
framework-light: the only Django objects it touches are ``settings`` (read
lazily) and ``InvalidTask``.  The Rust workers remain authoritative and
re-validate everything fail-closed; this module exists so an obviously bad
payload never reaches the ``INSERT``.

This code does **not** decode images.  A crop rectangle can only be proven to
fit inside the source after Rust decodes that source, so crop-inside-image is
explicitly left to ``pilotwave-image``.

Task paths and queues
---------------------

The canonical pairs are frozen in :data:`CANONICAL_TASK_PAIRS` (ADR-005 §2.3):

* ``pilotwave.email`` -> ``pilotwave.tasks.email``
* ``pilotwave.html`` -> ``pilotwave.tasks.html``
* ``pilotwave.image`` -> ``pilotwave.tasks.image_*``

Settings
--------

Roots are fail-closed: an empty, missing, or non-absolute setting denies all
paths.  Roots must also exist as directories.  Values may be a list/tuple of
absolute paths or a comma-separated string.

* ``PILOTWAVE_IMAGE_READ_ROOTS`` (default: empty) -- input roots for image
  tasks.
* ``PILOTWAVE_IMAGE_WRITE_ROOTS`` (default: empty) -- output roots for image
  tasks.
* ``PILOTWAVE_OBSCURA_OUTPUT_ROOTS`` (default: empty) -- PNG output roots for
  html tasks.
* ``PILOTWAVE_IMAGE_MAX_DIMENSION`` (default: 8192) -- maximum width/height
  for image dimensions and crop sizes.
* ``PILOTWAVE_IMAGE_MIN_QUALITY`` / ``PILOTWAVE_IMAGE_MAX_QUALITY``
  (defaults: 1 / 100) -- accepted ``quality`` range for JPEG/WebP.
* ``PILOTWAVE_EMAIL_MAX_SUBJECT_CHARS`` (default: 500).
* ``PILOTWAVE_EMAIL_MAX_MESSAGE_BYTES`` / ``PILOTWAVE_EMAIL_MAX_HTML_MESSAGE_BYTES``
  (defaults: 1 MiB each).
* ``PILOTWAVE_EMAIL_MAX_RECIPIENTS`` (default: 100).
* ``PILOTWAVE_HTML_MAX_HTML_BYTES`` (default: 1 MiB).
* ``PILOTWAVE_HTML_MAX_WIDTH`` / ``PILOTWAVE_HTML_MAX_HEIGHT``
  (defaults: 4096 each).
* ``PILOTWAVE_HTML_MAX_WAIT_MS`` (default: 30000).
* ``PILOTWAVE_HTML_MAX_TIMEOUT_SECS`` (default: 120).

The setting names mirror the Rust environment variables where they exist; the
limits use the same ``PILOTWAVE_*`` style.
"""

import os
import re
from pathlib import PurePosixPath
from typing import Any

from django.conf import settings
from django.tasks.exceptions import InvalidTask

QUEUE_EMAIL = 'pilotwave.email'
QUEUE_HTML = 'pilotwave.html'
QUEUE_IMAGE = 'pilotwave.image'

TASK_PATH_EMAIL = 'pilotwave.tasks.email'
TASK_PATH_HTML = 'pilotwave.tasks.html'
TASK_PATH_IMAGE_THUMBNAIL = 'pilotwave.tasks.image_thumbnail'
TASK_PATH_IMAGE_RESIZE = 'pilotwave.tasks.image_resize'
TASK_PATH_IMAGE_ROTATE = 'pilotwave.tasks.image_rotate'
TASK_PATH_IMAGE_CROP = 'pilotwave.tasks.image_crop'
TASK_PATH_IMAGE_CONVERT = 'pilotwave.tasks.image_convert'
TASK_PATH_IMAGE_OPTIMIZE = 'pilotwave.tasks.image_optimize'

CANONICAL_TASK_PAIRS = {
    TASK_PATH_EMAIL: QUEUE_EMAIL,
    TASK_PATH_HTML: QUEUE_HTML,
    TASK_PATH_IMAGE_THUMBNAIL: QUEUE_IMAGE,
    TASK_PATH_IMAGE_RESIZE: QUEUE_IMAGE,
    TASK_PATH_IMAGE_ROTATE: QUEUE_IMAGE,
    TASK_PATH_IMAGE_CROP: QUEUE_IMAGE,
    TASK_PATH_IMAGE_CONVERT: QUEUE_IMAGE,
    TASK_PATH_IMAGE_OPTIMIZE: QUEUE_IMAGE,
}

CANONICAL_QUEUES = (QUEUE_EMAIL, QUEUE_HTML, QUEUE_IMAGE)
CANONICAL_QUEUE_SET = frozenset(CANONICAL_QUEUES)

_FORMATS = frozenset({'png', 'jpeg', 'webp'})
_SUFFIX_TO_FORMAT = {
    '.png': 'png',
    '.jpg': 'jpeg',
    '.jpeg': 'jpeg',
    '.webp': 'webp',
}
_FIT_VALUES = frozenset({'contain', 'cover'})
_ROTATION_DEGREES = frozenset({90, 180, 270})
# Printable ASCII addr-spec with exactly one ``@`` and no header metacharacters.
_ADDRESS_RE = re.compile(r'^[^\s<>@,;]+@[^\s<>@,;]+$')

_IMAGE_REQUIRED = frozenset({'input_path', 'output_path'})
_IMAGE_KNOWN = _IMAGE_REQUIRED | {'format', 'quality'}
_IMAGE_SPECS = {
    TASK_PATH_IMAGE_THUMBNAIL: (
        _IMAGE_REQUIRED | {'width'},
        _IMAGE_KNOWN | {'width', 'height', 'fit'},
    ),
    TASK_PATH_IMAGE_RESIZE: (
        _IMAGE_REQUIRED,
        _IMAGE_KNOWN | {'width', 'height', 'fit', 'enlarge'},
    ),
    TASK_PATH_IMAGE_ROTATE: (
        _IMAGE_REQUIRED | {'degrees'},
        _IMAGE_KNOWN | {'degrees'},
    ),
    TASK_PATH_IMAGE_CROP: (
        _IMAGE_REQUIRED | {'left', 'top', 'width', 'height'},
        _IMAGE_KNOWN | {'left', 'top', 'width', 'height'},
    ),
    TASK_PATH_IMAGE_CONVERT: (
        _IMAGE_REQUIRED | {'format'},
        _IMAGE_KNOWN,
    ),
    TASK_PATH_IMAGE_OPTIMIZE: (
        _IMAGE_REQUIRED,
        _IMAGE_KNOWN,
    ),
}

_SPECS = {
    TASK_PATH_EMAIL: (
        frozenset({'subject', 'message', 'from_email', 'recipient_list'}),
        frozenset(
            {
                'subject',
                'message',
                'from_email',
                'recipient_list',
                'fail_silently',
                'html_message',
                'attachment_paths',
                'attachment_sizes',
            }
        ),
    ),
    TASK_PATH_HTML: (
        frozenset({'html', 'output_path'}),
        frozenset({'html', 'output_path', 'width', 'height', 'wait_ms', 'timeout_secs'}),
    ),
    **_IMAGE_SPECS,
}


def validate_task_payload(task_path: str, args: Any, kwargs: Any) -> None:
    """Validate one enqueued payload, raising ``InvalidTask`` on any problem."""
    if task_path not in CANONICAL_TASK_PAIRS:
        known = ', '.join(sorted(CANONICAL_TASK_PAIRS))
        raise InvalidTask(
            f'Unknown Pilotwave task path {task_path!r}. Canonical task paths are: {known}.'
        )
    if args:
        raise InvalidTask(
            f'{task_path} accepts keyword-only arguments; positional args are not allowed.'
        )
    if not isinstance(kwargs, dict):
        raise InvalidTask(f'{task_path} payload must be a mapping of keyword arguments.')

    required, known = _SPECS[task_path]
    missing = sorted(required - kwargs.keys())
    if missing:
        raise InvalidTask(f'{task_path} is missing required keyword(s): {", ".join(missing)}.')
    unknown = sorted(kwargs.keys() - known)
    if unknown:
        raise InvalidTask(f'{task_path} does not accept keyword(s): {", ".join(unknown)}.')

    if task_path == TASK_PATH_EMAIL:
        _validate_email(kwargs)
    elif task_path == TASK_PATH_HTML:
        _validate_html(kwargs)
    else:
        _validate_image(task_path, kwargs)


# ── email ────────────────────────────────────────────────────────────────────


def _validate_email(kwargs: dict[str, Any]) -> None:
    subject = _require_str(kwargs, 'subject', 'subject')
    _require_str(kwargs, 'message', 'message')
    from_email = _require_str(kwargs, 'from_email', 'from_email')
    _validate_address(from_email, 'from_email')

    max_subject = _int_setting('PILOTWAVE_EMAIL_MAX_SUBJECT_CHARS', 500)
    if len(subject) > max_subject:
        raise InvalidTask(f'subject must be at most {max_subject} characters.')

    _check_encoded_size(
        kwargs['message'],
        'message',
        'PILOTWAVE_EMAIL_MAX_MESSAGE_BYTES',
        1024 * 1024,
    )

    recipient_list = kwargs['recipient_list']
    if not isinstance(recipient_list, list) or not recipient_list:
        raise InvalidTask('recipient_list must be a non-empty list of email addresses.')
    max_recipients = _int_setting('PILOTWAVE_EMAIL_MAX_RECIPIENTS', 100)
    if len(recipient_list) > max_recipients:
        raise InvalidTask(f'recipient_list must contain at most {max_recipients} addresses.')
    for index, recipient in enumerate(recipient_list):
        _validate_address(recipient, f'recipient_list[{index}]')

    fail_silently = kwargs.get('fail_silently', False)
    if not isinstance(fail_silently, bool):
        raise InvalidTask('fail_silently must be a boolean.')

    html_message = kwargs.get('html_message')
    if html_message is not None:
        if not isinstance(html_message, str):
            raise InvalidTask('html_message must be a string or None.')
        _check_encoded_size(
            html_message,
            'html_message',
            'PILOTWAVE_EMAIL_MAX_HTML_MESSAGE_BYTES',
            1024 * 1024,
        )

    attachment_paths = kwargs.get('attachment_paths')
    attachment_sizes = kwargs.get('attachment_sizes')
    if attachment_paths is None and attachment_sizes is None:
        return
    if attachment_paths is None or attachment_sizes is None:
        raise InvalidTask('attachment paths/sizes must be paired.')
    if not isinstance(attachment_paths, list) or not isinstance(attachment_sizes, list):
        raise InvalidTask('attachments must be arrays.')
    if len(attachment_paths) != len(attachment_sizes):
        raise InvalidTask('attachment length mismatch.')
    if len(attachment_paths) > 10:
        raise InvalidTask('too many attachments.')
    total = 0
    for index, (path, size) in enumerate(zip(attachment_paths, attachment_sizes, strict=False)):
        if not isinstance(path, str) or not path:
            raise InvalidTask(f'invalid path at {index}.')
        if isinstance(size, bool) or not isinstance(size, int) or size < 0:
            raise InvalidTask(f'invalid size at {index}.')
        if size > 6 * 1024 * 1024:
            raise InvalidTask('file exceeds per-file cap.')
        total += size
        if total > 10 * 1024 * 1024:
            raise InvalidTask('attachments exceed total cap.')


def _validate_address(value: Any, field: str) -> None:
    if not isinstance(value, str) or not value:
        raise InvalidTask(f'{field} must be a non-empty email address.')
    if not value.isascii() or _has_controls(value) or not _ADDRESS_RE.match(value):
        raise InvalidTask(f'{field} must be a single printable ASCII addr-spec with one @.')


# ── html ─────────────────────────────────────────────────────────────────────


def _validate_html(kwargs: dict[str, Any]) -> None:
    html = _require_str(kwargs, 'html', 'html')
    _check_encoded_size(html, 'html', 'PILOTWAVE_HTML_MAX_HTML_BYTES', 1024 * 1024)

    output_path = _require_str(kwargs, 'output_path', 'output_path')
    output_path = _validate_output_path(output_path, 'PILOTWAVE_OBSCURA_OUTPUT_ROOTS')
    if PurePosixPath(output_path).suffix.lower() != '.png':
        raise InvalidTask('output_path for html tasks must end with .png.')

    _positive_int(kwargs.get('width', 1280), 'width', 'PILOTWAVE_HTML_MAX_WIDTH', 4096)
    _positive_int(kwargs.get('height', 720), 'height', 'PILOTWAVE_HTML_MAX_HEIGHT', 4096)
    _positive_int(kwargs.get('wait_ms', 1000), 'wait_ms', 'PILOTWAVE_HTML_MAX_WAIT_MS', 30_000)
    _positive_int(
        kwargs.get('timeout_secs', 30),
        'timeout_secs',
        'PILOTWAVE_HTML_MAX_TIMEOUT_SECS',
        120,
    )


# ── image ────────────────────────────────────────────────────────────────────


def _validate_image(task_path: str, kwargs: dict[str, Any]) -> None:
    input_path = _require_str(kwargs, 'input_path', 'input_path')
    _validate_input_path(input_path)

    output_path = _require_str(kwargs, 'output_path', 'output_path')
    output_path = _validate_output_path(output_path, 'PILOTWAVE_IMAGE_WRITE_ROOTS')

    fmt = kwargs.get('format')
    if fmt is not None and fmt not in _FORMATS:
        raise InvalidTask("format must be one of 'png', 'jpeg', or 'webp'.")
    if task_path == TASK_PATH_IMAGE_CONVERT and fmt is None:
        raise InvalidTask('image_convert requires an explicit format.')
    effective_format = _validate_output_format(output_path, fmt)
    _validate_quality(kwargs.get('quality'), effective_format)

    if task_path == TASK_PATH_IMAGE_THUMBNAIL:
        _positive_int(kwargs['width'], 'width', 'PILOTWAVE_IMAGE_MAX_DIMENSION', 8192)
        if kwargs.get('height') is not None:
            _positive_int(kwargs['height'], 'height', 'PILOTWAVE_IMAGE_MAX_DIMENSION', 8192)
        _validate_fit(kwargs.get('fit', 'contain'))
    elif task_path == TASK_PATH_IMAGE_RESIZE:
        width = kwargs.get('width')
        height = kwargs.get('height')
        if width is None and height is None:
            raise InvalidTask('image_resize requires at least one of width or height.')
        if width is not None:
            _positive_int(width, 'width', 'PILOTWAVE_IMAGE_MAX_DIMENSION', 8192)
        if height is not None:
            _positive_int(height, 'height', 'PILOTWAVE_IMAGE_MAX_DIMENSION', 8192)
        _validate_fit(kwargs.get('fit', 'contain'))
        if not isinstance(kwargs.get('enlarge', False), bool):
            raise InvalidTask('enlarge must be a boolean.')
    elif task_path == TASK_PATH_IMAGE_ROTATE:
        degrees = kwargs['degrees']
        if isinstance(degrees, bool) or degrees not in _ROTATION_DEGREES:
            raise InvalidTask('degrees must be one of 90, 180, or 270.')
    elif task_path == TASK_PATH_IMAGE_CROP:
        _non_negative_int(kwargs['left'], 'left')
        _non_negative_int(kwargs['top'], 'top')
        _positive_int(kwargs['width'], 'width', 'PILOTWAVE_IMAGE_MAX_DIMENSION', 8192)
        _positive_int(kwargs['height'], 'height', 'PILOTWAVE_IMAGE_MAX_DIMENSION', 8192)


def _validate_fit(value: Any) -> None:
    if value not in _FIT_VALUES:
        raise InvalidTask("fit must be either 'contain' or 'cover'.")


def _validate_output_format(output_path: str, fmt: str | None) -> str:
    suffix_format = _SUFFIX_TO_FORMAT.get(PurePosixPath(output_path).suffix.lower())
    if suffix_format is None:
        raise InvalidTask(
            'output_path must end in .png, .jpg, .jpeg, or .webp so the output format is known.'
        )
    if fmt is not None and fmt != suffix_format:
        raise InvalidTask(f'format {fmt!r} does not agree with output_path suffix {output_path!r}.')
    return fmt if fmt is not None else suffix_format


def _validate_quality(quality: Any, effective_format: str) -> None:
    if quality is None:
        return
    if isinstance(quality, bool) or not isinstance(quality, int):
        raise InvalidTask('quality must be an integer or None.')
    if effective_format not in {'jpeg', 'webp'}:
        raise InvalidTask('quality is only valid for JPEG or WebP output.')
    minimum = _int_setting('PILOTWAVE_IMAGE_MIN_QUALITY', 1)
    maximum = _int_setting('PILOTWAVE_IMAGE_MAX_QUALITY', 100)
    if not minimum <= quality <= maximum:
        raise InvalidTask(f'quality must be between {minimum} and {maximum}.')


# ── paths ────────────────────────────────────────────────────────────────────


def _validate_input_path(path: str) -> None:
    path = _validate_absolute_path(path, 'input_path')
    _reject_symlink_components(path)
    _ensure_under_roots(path, 'PILOTWAVE_IMAGE_READ_ROOTS')
    if os.path.exists(path) and not os.path.isfile(path):
        raise InvalidTask(f'input_path {path!r} is not a regular file.')


def _validate_output_path(path: str, roots_setting: str) -> None:
    path = _validate_absolute_path(path, 'output_path')
    _reject_symlink_components(path)
    if os.path.islink(path):
        raise InvalidTask(f'output_path {path!r} must not be a symlink.')
    parent = os.path.dirname(path)
    if not os.path.isdir(parent):
        raise InvalidTask(f'output_path parent directory {parent!r} does not exist.')
    _ensure_under_roots(path, roots_setting)
    return path


def _validate_absolute_path(path: Any, field: str) -> str:
    if not isinstance(path, str) or not path:
        raise InvalidTask(f'{field} must be a non-empty absolute path string.')
    if _has_controls(path):
        raise InvalidTask(f'{field} must not contain control characters.')
    if not os.path.isabs(path):
        raise InvalidTask(f'{field} must be an absolute path.')
    if '..' in PurePosixPath(path).parts:
        raise InvalidTask(f'{field} must not contain ".." path components.')
    return os.path.normpath(path)


def _reject_symlink_components(path: str) -> None:
    current = path
    while True:
        if os.path.islink(current):
            raise InvalidTask(f'Path {path!r} contains a symlink component.')
        parent = os.path.dirname(current)
        if parent == current:
            return
        current = parent


def _ensure_under_roots(path: str, setting_name: str) -> None:
    roots = _configured_roots(setting_name)
    if not roots:
        raise InvalidTask(
            f'{setting_name} is empty or has no usable directory; access is denied (fail-closed).'
        )
    for root in roots:
        try:
            if os.path.commonpath([path, root]) == root:
                return
        except ValueError:  # pragma: no cover - different drives, not on POSIX
            continue
    raise InvalidTask(f'Path {path!r} is outside the roots configured in {setting_name}.')


def _configured_roots(setting_name: str) -> tuple[str, ...]:
    value = getattr(settings, setting_name, ())
    if isinstance(value, str):
        raw = [part.strip() for part in value.split(',') if part.strip()]
    elif isinstance(value, (list, tuple, set, frozenset)):
        raw = []
        for part in value:
            if isinstance(part, os.PathLike):
                part = os.fspath(part)
            if isinstance(part, str) and part.strip():
                raw.append(part)
    else:
        return ()

    roots = []
    home = os.path.expanduser('~')
    for root in raw:
        if not os.path.isabs(root):
            continue
        normalized = os.path.normpath(root)
        # Root guards (R11): reject filesystem root, the user's home
        # directory, and symlinked roots. Such roots are dropped so that
        # access fails closed rather than allowing broad traversal.
        if normalized in ('/', home):
            continue
        if os.path.islink(normalized):
            continue
        if os.path.isdir(normalized):
            roots.append(normalized)
    return tuple(roots)


# ── primitives ───────────────────────────────────────────────────────────────


def _require_str(kwargs: dict[str, Any], key: str, field: str) -> str:
    value = kwargs[key]
    if not isinstance(value, str) or not value:
        raise InvalidTask(f'{field} must be a non-empty string.')
    return value


def _positive_int(value: Any, field: str, setting_name: str, default: int) -> int:
    if isinstance(value, bool) or not isinstance(value, int) or value <= 0:
        raise InvalidTask(f'{field} must be a positive integer.')
    maximum = _int_setting(setting_name, default)
    if value > maximum:
        raise InvalidTask(f'{field} must be at most {maximum}.')
    return value


def _non_negative_int(value: Any, field: str) -> int:
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        raise InvalidTask(f'{field} must be a non-negative integer.')
    return value


def _int_setting(name: str, default: int) -> int:
    try:
        return int(getattr(settings, name, default))
    except TypeError, ValueError:
        return default


def _check_encoded_size(value: str, field: str, setting_name: str, default: int) -> None:
    maximum = _int_setting(setting_name, default)
    size = len(value.encode('utf-8'))
    if size > maximum:
        raise InvalidTask(f'{field} is {size} bytes; the maximum is {maximum} bytes.')


def _has_controls(value: str) -> bool:
    return any(ord(char) < 0x20 or ord(char) == 0x7F for char in value)
