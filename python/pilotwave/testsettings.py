"""Minimal settings for the package's own test suite.

Production/database configuration is supplied by the host project. These
settings exist only so the contract round-trip tests can run with ``pytest``
without any external services.
"""

import tempfile
from pathlib import Path

SECRET_KEY = 'pilotwave-tests-only'
DEBUG = False
USE_TZ = True
TIME_ZONE = 'UTC'

INSTALLED_APPS = [
    'django.contrib.contenttypes',
    'django.contrib.auth',
    'django_tasks_db',
    'pilotwave',
]

DATABASES = {
    'default': {
        'ENGINE': 'django.db.backends.sqlite3',
        'NAME': ':memory:',
    }
}

TASKS = {
    'default': {
        'BACKEND': 'django_tasks_db.DatabaseBackend',
        'QUEUES': ['default'],
    },
    'pilotwave': {
        'BACKEND': 'pilotwave.backends.PilotwaveBackend',
        'QUEUES': ['pilotwave.email', 'pilotwave.html', 'pilotwave.image'],
    },
}

# Test-safe filesystem roots. The directories are created eagerly so enqueues
# exercise the same fail-closed path policy as production.
_PILOTWAVE_TEST_ROOT = Path(tempfile.gettempdir()) / 'pilotwave-tests'
_PILOTWAVE_TEST_DIRS = {
    'image_read': _PILOTWAVE_TEST_ROOT / 'image-read',
    'image_write': _PILOTWAVE_TEST_ROOT / 'image-write',
    'html_output': _PILOTWAVE_TEST_ROOT / 'html-output',
}
for _directory in _PILOTWAVE_TEST_DIRS.values():
    _directory.mkdir(parents=True, exist_ok=True)

PILOTWAVE_IMAGE_READ_ROOTS = [str(_PILOTWAVE_TEST_DIRS['image_read'])]
PILOTWAVE_IMAGE_WRITE_ROOTS = [str(_PILOTWAVE_TEST_DIRS['image_write'])]
PILOTWAVE_OBSCURA_OUTPUT_ROOTS = [str(_PILOTWAVE_TEST_DIRS['html_output'])]
PILOTWAVE_IMAGE_MAX_DIMENSION = 8192
PILOTWAVE_IMAGE_MIN_QUALITY = 1
PILOTWAVE_IMAGE_MAX_QUALITY = 100
PILOTWAVE_EMAIL_MAX_SUBJECT_CHARS = 500
PILOTWAVE_EMAIL_MAX_MESSAGE_BYTES = 1024 * 1024
PILOTWAVE_EMAIL_MAX_HTML_MESSAGE_BYTES = 1024 * 1024
PILOTWAVE_EMAIL_MAX_RECIPIENTS = 100
PILOTWAVE_HTML_MAX_HTML_BYTES = 1024 * 1024
PILOTWAVE_HTML_MAX_WIDTH = 4096
PILOTWAVE_HTML_MAX_HEIGHT = 4096
PILOTWAVE_HTML_MAX_WAIT_MS = 30_000
PILOTWAVE_HTML_MAX_TIMEOUT_SECS = 120

DEFAULT_AUTO_FIELD = 'django.db.models.BigAutoField'
EMAIL_BACKEND = 'django.core.mail.backends.locmem.EmailBackend'
