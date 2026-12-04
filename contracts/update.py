#!/usr/bin/env python
import importlib
import inspect
import json
import os
import sys
from pathlib import Path

from django.tasks import Task
from pydantic import TypeAdapter

HERE = Path(__file__).resolve().parent
REPO_ROOT = HERE.parent
sys.path.insert(0, str(REPO_ROOT / 'python'))
sys.path.insert(0, str(HERE))
os.environ.setdefault('DJANGO_SETTINGS_MODULE', '_dummy_settings')


def find_tasks(module) -> list[Task]:
    """Inspect a module and return the callables decorated with @task."""
    if isinstance(module, str):
        module = importlib.import_module(module)

    tasks = []
    for obj in vars(module).values():
        if (
            isinstance(obj, Task)
            and getattr(getattr(obj, 'func', None), '__module__', None) == module.__name__
        ):
            tasks.append(obj)
    return tasks


def _pascal_case(name: str) -> str:
    return ''.join(part.capitalize() for part in name.split('_') if part)


class ContractValidationError(ValueError, AssertionError, TypeError):
    """Raised when a task does not satisfy the contract invariants."""


def _validate_task_contract(task_func: Task) -> None:
    inner_func = task_func.func
    signature = inspect.signature(inner_func)
    parameters = list(signature.parameters.values())

    takes_context = getattr(task_func, 'takes_context', False)
    if takes_context and (not parameters or parameters[0].name != 'context'):
        raise ContractValidationError(
            "takes_context=True requires the first parameter to be named 'context'"
        )

    params_to_validate = parameters[1:] if takes_context else parameters
    for param in params_to_validate:
        if param.kind != inspect.Parameter.KEYWORD_ONLY:
            raise ContractValidationError(f'parameter {param.name!r} must be KEYWORD_ONLY')
        if param.annotation is inspect.Parameter.empty:
            raise ContractValidationError(f'parameter {param.name!r} must have type hints')
        if param.default is not inspect.Parameter.empty:
            try:
                json.dumps(param.default)
            except (TypeError, ValueError) as exc:
                raise ContractValidationError(
                    f'default for {param.name!r} must be JSON serializable'
                ) from exc


def dump_task_contract(task_func: Task) -> dict:
    _validate_task_contract(task_func)
    inner_func = task_func.func
    schema = TypeAdapter(inner_func).json_schema()
    if getattr(task_func, 'takes_context', False):
        properties = schema.get('properties')
        if isinstance(properties, dict):
            properties.pop('context', None)
        required = schema.get('required')
        if isinstance(required, list):
            schema['required'] = [name for name in required if name != 'context']
    schema['title'] = f'{_pascal_case(inner_func.__name__)}Kwargs'
    return {
        'task_path': task_func.module_path,
        'queue_name': task_func.queue_name,
        'backend': task_func.backend,
        'priority': task_func.priority,
        'takes_context': task_func.takes_context,
        'parameters': schema,
    }


def save_task_contract(contract_name: str, contract: dict):
    tasks_repo = HERE / 'tasks'
    tasks_repo.mkdir(parents=True, exist_ok=True)
    with open(tasks_repo / f'{contract_name}.json', 'w') as f:
        f.write(json.dumps(contract, indent=2, ensure_ascii=False))


if __name__ == '__main__':
    import pilotwave.tasks as tasks_module

    tasks_repo = HERE / 'tasks'
    tasks_repo.mkdir(parents=True, exist_ok=True)
    for stale in tasks_repo.glob('*.json'):
        stale.unlink()

    for task in find_tasks(tasks_module):
        save_task_contract(task.func.__name__, dump_task_contract(task))
