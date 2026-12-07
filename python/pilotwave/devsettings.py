"""Settings for standalone local development (docker-compose Postgres).

The host project supplies its own settings in production; this module exists
so `just migrate` and manual exploration work in a fresh checkout.
"""

import os
import tempfile
from pathlib import Path

SECRET_KEY = os.environ.get('PILOTWAVE_SECRET_KEY', 'pilotwave-dev-only')
DEBUG = True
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
        'ENGINE': 'django.db.backends.postgresql',
        'NAME': os.environ.get('PILOTWAVE_DB_NAME', 'pilotwave'),
        'USER': os.environ.get('PILOTWAVE_DB_USER', 'pilotwave'),
        'PASSWORD': os.environ.get('PILOTWAVE_DB_PASSWORD', 'pilotwave'),
        'HOST': os.environ.get('PILOTWAVE_DB_HOST', 'localhost'),
        'PORT': os.environ.get('PILOTWAVE_DB_PORT', '5432'),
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

# Usable local roots under the system temp directory. Production hosts must
# point these at their own directories; roots are fail-closed when empty.
_PILOTWAVE_DEV_ROOT = Path(tempfile.gettempdir()) / 'pilotwave-dev'
_PILOTWAVE_DEV_DIRS = {
    'image_read': _PILOTWAVE_DEV_ROOT / 'image-read',
    'image_write': _PILOTWAVE_DEV_ROOT / 'image-write',
    'html_output': _PILOTWAVE_DEV_ROOT / 'html-output',
}
for _directory in _PILOTWAVE_DEV_DIRS.values():
    _directory.mkdir(parents=True, exist_ok=True)

PILOTWAVE_IMAGE_READ_ROOTS = [str(_PILOTWAVE_DEV_DIRS['image_read'])]
PILOTWAVE_IMAGE_WRITE_ROOTS = [str(_PILOTWAVE_DEV_DIRS['image_write'])]
PILOTWAVE_OBSCURA_OUTPUT_ROOTS = [str(_PILOTWAVE_DEV_DIRS['html_output'])]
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
EMAIL_BACKEND = 'django.core.mail.backends.console.EmailBackend'
