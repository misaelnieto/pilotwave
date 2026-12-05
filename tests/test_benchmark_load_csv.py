import csv
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from benchmark.load_csv import build_payload  # noqa: E402


def test_email_payload_builder():
    row = {
        'to': 'a@example.com',
        'subject': 's',
        'text_body': 't',
        'html_body': 'h',
    }
    p = build_payload('pilotwave.tasks.email', row)
    assert p['kwargs']['recipient_list'] == ['a@example.com']
    assert p['kwargs']['message'] == 't'
    assert p['kwargs']['html_message'] == 'h'


def test_image_payload_builders_all_variations():
    with open(ROOT / 'benchmark' / 'tasks_image.csv', newline='') as fh:
        rows = list(csv.DictReader(fh))
    seen = set()
    for r in rows:
        tp = r['task_path']
        if tp in seen:
            continue
        seen.add(tp)
        p = build_payload(tp, r, read_root='/r', write_root='/w', index=1)
        assert p['kwargs']['input_path'].startswith('/r/')
        assert p['kwargs']['output_path'].startswith('/w/')
    assert len(seen) == 6


def test_html_payload_builder_template(tmp_path):
    tpl = tmp_path / 'page.html'
    tpl.write_text('<p>hi</p>')
    row = {
        'html': '@template',
        'output_path': 'out.png',
        'width': '800',
        'height': '600',
        'wait_ms': '500',
        'timeout_secs': '10',
    }
    p = build_payload('pilotwave.tasks.html', row, write_root='/w', html_template=str(tpl), index=2)
    assert p['kwargs']['html'] == '<p>hi</p>'
    assert p['kwargs']['output_path'] == '/w/out.png'
    assert p['kwargs']['width'] == 800
