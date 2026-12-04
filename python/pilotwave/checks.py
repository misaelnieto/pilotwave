"""Django system checks for Pilotwave configuration."""

from django.conf import settings
from django.core.checks import Error, register

PILOTWAVE_ALIAS = 'pilotwave'
PILOTWAVE_QUEUE_PREFIX = 'pilotwave.'


@register
def check_queue_alias_leakage(app_configs=None, **kwargs) -> list[Error]:
    """Error when a ``pilotwave.*`` queue is configured under another alias.

    ``db_worker --backend=default`` must never see Pilotwave rows: the queue
    names belong exclusively to the dedicated ``pilotwave`` alias.  Malformed
    ``TASKS`` settings are ignored rather than crashing the check framework.
    """
    tasks = getattr(settings, 'TASKS', None)
    if not isinstance(tasks, dict):
        return []

    errors: list[Error] = []
    for alias, config in tasks.items():
        if alias == PILOTWAVE_ALIAS or not isinstance(config, dict):
            continue
        queues = config.get('QUEUES')
        if isinstance(queues, str):
            queues = [queues]
        if not isinstance(queues, (list, tuple, set, frozenset)):
            continue
        leaked = sorted(
            {
                queue
                for queue in queues
                if isinstance(queue, str) and queue.startswith(PILOTWAVE_QUEUE_PREFIX)
            }
        )
        if leaked:
            errors.append(
                Error(
                    f'Pilotwave queues {leaked!r} are configured under '
                    f'TASKS[{alias!r}], not TASKS[{PILOTWAVE_ALIAS!r}].',
                    hint=(
                        "Move every 'pilotwave.*' queue to the dedicated "
                        "'pilotwave' alias so db_worker --backend=default cannot claim them."
                    ),
                    id='pilotwave.E001',
                )
            )
    return errors
