#!/usr/bin/env python
import importlib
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
        if isinstance(obj, Task) \
            and getattr(getattr(obj, "func", None), "__module__", None) == module.__name__:
            tasks.append(obj)
    return tasks


def dump_task_contract(task_func: Task) ->dict:
    inner_func= task_func.func
    return {
        "task_path": task_func.module_path,
        "queue_name": task_func.queue_name,
        "backend": task_func.backend,
        "priority": task_func.priority,
        "takes_context": task_func.takes_context,
        "parameters": TypeAdapter(inner_func).json_schema(),
    }


def save_task_contract(contract_name:str, contract:dict):
    tasks_repo = HERE /"tasks"
    if not tasks_repo.exists():
        tasks_repo.mkdir()
    with open(tasks_repo/ f"{contract_name}.json", "w") as f:
        f.write(json.dumps(contract, indent=2, ensure_ascii=False))

if __name__ == "__main__":
    import pilotwave.tasks as tasks_module

    for task in find_tasks(tasks_module):
        save_task_contract(
            task.func.__name__,
            dump_task_contract(task)
        )
