"""Generate benchmark/tasks_html.csv (dev helper)."""

from __future__ import annotations

import csv
from pathlib import Path

OUT = Path(__file__).resolve().parent / 'tasks_html.csv'


def main() -> None:
    rows = []
    for i in range(1, 101):
        width = 1280 if i % 2 == 0 else 800
        height = 720 if i % 2 == 0 else 600
        wait_ms = 1000 if i % 3 != 0 else 1500
        timeout_secs = 30
        rows.append([
            'pilotwave.tasks.html', '@template', f'out-html-{i}.png',
            width, height, wait_ms, timeout_secs,
        ])
    header = ['task_path', 'html', 'output_path', 'width', 'height', 'wait_ms', 'timeout_secs']
    with OUT.open('w', newline='') as fh:
        w = csv.writer(fh)
        w.writerow(header)
        w.writerows(rows)
    print(f'wrote {len(rows)} rows to {OUT}')


if __name__ == '__main__':
    main()
