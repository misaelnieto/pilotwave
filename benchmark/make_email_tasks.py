"""Generate benchmark/tasks_1000.csv (dev helper)."""

from __future__ import annotations

import csv
from pathlib import Path

NAMES = [
    ('alice', 'martin', 'Welcome to our newsletter'),
    ('bruno', 'diaz', 'Your order has shipped'),
    ('carla', 'ruiz', 'Password reset request'),
    ('diego', 'torres', 'Monthly statement ready'),
    ('elena', 'vidal', 'Appointment reminder'),
    ('farid', 'khan', 'New comment on your post'),
    ('greta', 'moser', 'Invoice #INV-{i:04d} is due'),
    ('hugo', 'silva', 'Your booking confirmation'),
    ('irene', 'costa', 'Security alert: new login'),
    ('jorge', 'luna', 'Thanks for contacting us'),
]

TEXTS = [
    'Hello {first}, thanks for reaching out. We will reply within 2 business days.',
    'Hi {first}, your request #{i} is being processed. Reference: ref-{i:04d}.',
    'Dear {first}, this is a friendly reminder about your upcoming appointment.',
    'Hello {first}, your monthly summary is ready. Log in to view the details.',
]

OUT = Path(__file__).resolve().parent / 'tasks_1000.csv'


def main(count: int = 1000) -> None:
    with OUT.open('w', newline='') as fh:
        w = csv.writer(fh)
        w.writerow(['to', 'subject', 'text_body', 'html_body'])
        for i in range(1, count + 1):
            first, last, subject_tmpl = NAMES[(i - 1) % len(NAMES)]
            subject = subject_tmpl.format(i=i)
            to = f'{first}.{last}{i}@example.com'
            text = TEXTS[(i - 1) % len(TEXTS)].format(first=first.capitalize(), i=i)
            html = f'<p>{text}</p><p>Ref <b>ref-{i:04d}</b> — benchmark message, please ignore.</p>'
            w.writerow([to, subject, text, html])
    print(f'wrote {count} rows to {OUT}')


if __name__ == '__main__':
    main()
