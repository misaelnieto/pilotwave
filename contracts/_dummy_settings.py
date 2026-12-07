SECRET_KEY='very-secret'
DEBUG = True
INSTALLED_APPS = [
    'django.contrib.contenttypes',
    'django.contrib.auth',
    'django_tasks_db',
    'pilotwave',
]
DATABASES = {
    'default': {
        'ENGINE': 'django.db.backends.postgresql',
        'NAME': 'pilotwave',
        'USER': 'pilotwave',
        'PASSWORD': 'pilotwave',
        'HOST': 'localhost',
        'PORT': '5432',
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
