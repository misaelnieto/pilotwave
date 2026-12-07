"""Summarize benchmark measurement CSVs into per-wave and aggregate reports."""

from __future__ import annotations

import argparse
import csv
import os
import sys
from pathlib import Path


def stats(path: Path) -> dict | None:
    rss: list[int] = []
    pss: list[int] = []
    if not path.exists():
        return None
    with path.open() as fh:
        for row in csv.DictReader(fh):
            if row.get('rss_kb'):
                rss.append(int(row['rss_kb']))
            if row.get('pss_kb'):
                pss.append(int(row['pss_kb']))
    if not rss:
        return None
    idle = rss[-60:] if len(rss) >= 60 else rss
    return {
        'samples': len(rss),
        'rss_max': max(rss),
        'rss_mean': sum(rss) // len(rss),
        'rss_idle_max': max(idle),
        'rss_idle_mean': sum(idle) // len(idle),
        'pss_max': max(pss) if pss else 0,
        'pss_mean': (sum(pss) // len(pss)) if pss else 0,
    }


def fmt(s: dict) -> str:
    return (
        f"samples={s['samples']} rss_max={s['rss_max']}kB rss_mean={s['rss_mean']}kB "
        f"rss_idle_max={s['rss_idle_max']}kB rss_idle_mean={s['rss_idle_mean']}kB "
        f"pss_max={s['pss_max']}kB pss_mean={s['pss_mean']}kB"
    )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument('results', nargs='?', default='benchmark/results')
    args = parser.parse_args()
    results = Path(args.results)

    waves: list[str] = []
    # known waves first
    for name in ('email', 'image', 'html'):
        if (results / name).is_dir():
            waves.append(name)
    # any other dirs with csvs
    if results.is_dir():
        for child in sorted(results.iterdir()):
            if child.is_dir() and child.name not in waves:
                if (child / 'python.csv').exists() or (child / 'rust.csv').exists():
                    waves.append(child.name)
    # top-level fallback
    if (results / 'python.csv').exists() or (results / 'rust.csv').exists():
        if 'default' not in waves:
            waves.insert(0, 'default')

    aggregate_lines = ['wave,worker,samples,rss_max_kb,rss_mean_kb,rss_idle_max_kb,rss_idle_mean_kb,pss_max_kb,pss_mean_kb']
    print('== benchmark summary ==')
    for wave in waves:
        base = results / wave if wave != 'default' else results
        per_wave = []
        summary = {}
        for worker in ('python', 'rust'):
            s = stats(base / f'{worker}.csv')
            if s is None:
                continue
            summary[worker] = s
            per_wave.append(f'{worker}: {fmt(s)}')
            aggregate_lines.append(
                f"{wave},{worker},{s['samples']},{s['rss_max']},{s['rss_mean']},"
                f"{s['rss_idle_max']},{s['rss_idle_mean']},{s['pss_max']},{s['pss_mean']}"
            )
        # per-wave summary.txt
        lines = ['worker,samples,rss_max_kb,rss_mean_kb,rss_idle_max_kb,rss_idle_mean_kb,pss_max_kb,pss_mean_kb']
        for worker in ('python', 'rust'):
            if worker in summary:
                s = summary[worker]
                lines.append(
                    f"{worker},{s['samples']},{s['rss_max']},{s['rss_mean']},"
                    f"{s['rss_idle_max']},{s['rss_idle_mean']},{s['pss_max']},{s['pss_mean']}"
                )
        if 'python' in summary and 'rust' in summary:
            py, rs = summary['python'], summary['rust']
            lines.append('')
            lines.append(f"rss_max: python={py['rss_max']}kB rust={rs['rss_max']}kB ratio={py['rss_max'] / max(rs['rss_max'], 1):.1f}x")
            lines.append(
                f"rss_idle_mean: python={py['rss_idle_mean']}kB rust={rs['rss_idle_mean']}kB"
                f" ratio={py['rss_idle_mean'] / max(rs['rss_idle_mean'], 1):.1f}x"
            )
        (base / 'summary.txt').write_text('\n'.join(lines) + '\n')
        print(f'[{wave}]')
        for line in per_wave:
            print('  ' + line)
        if 'python' in summary and 'rust' in summary:
            py, rs = summary['python'], summary['rust']
            print(f"  rss_max ratio: {py['rss_max'] / max(rs['rss_max'], 1):.1f}x  rss_idle_mean ratio: {py['rss_idle_mean'] / max(rs['rss_idle_mean'], 1):.1f}x")

    # aggregate ratios section
    aggregate_lines.append('')
    # group by wave for ratios
    for wave in waves:
        base = results / wave if wave != 'default' else results
        # recompute quickly from files
        py = stats(base / 'python.csv')
        rs = stats(base / 'rust.csv')
        if py and rs:
            aggregate_lines.append(
                f"{wave}: rss_max python={py['rss_max']}kB rust={rs['rss_max']}kB ratio={py['rss_max'] / max(rs['rss_max'], 1):.1f}x; "
                f"rss_idle_mean python={py['rss_idle_mean']}kB rust={rs['rss_idle_mean']}kB ratio={py['rss_idle_mean'] / max(rs['rss_idle_mean'], 1):.1f}x"
            )

    (results / 'summary.txt').write_text('\n'.join(aggregate_lines) + '\n')
    print(f'wrote {results}/summary.txt')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
