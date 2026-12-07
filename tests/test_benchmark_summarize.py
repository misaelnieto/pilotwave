import csv
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from benchmark.summarize import stats  # noqa: E402


def test_stats_basic(tmp_path):
    p = tmp_path / 'python.csv'
    with p.open('w', newline='') as fh:
        w = csv.writer(fh)
        w.writerow(['rss_kb', 'pss_kb'])
        for v in [100, 200, 150]:
            w.writerow([v, v // 2])
    s = stats(p)
    assert s['samples'] == 3
    assert s['rss_max'] == 200
    assert s['rss_mean'] == 150
