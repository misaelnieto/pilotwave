"""Generate benchmark/tasks_image.csv (dev helper)."""

from __future__ import annotations

import csv
from pathlib import Path

OUT = Path(__file__).resolve().parent / 'tasks_image.csv'
INPUTS = ['source.png', 'source.jpg', 'source.webp']
ALPHA_INPUTS = {'source.png', 'source.webp'}
VARIATIONS = [
    'pilotwave.tasks.image_thumbnail',
    'pilotwave.tasks.image_resize',
    'pilotwave.tasks.image_rotate',
    'pilotwave.tasks.image_crop',
    'pilotwave.tasks.image_convert',
    'pilotwave.tasks.image_optimize',
]
ROWS_PER = 100


def ext_of(name: str) -> str:
    return name.rsplit('.', 1)[1].lower()


def main() -> None:
    rows = []
    idx = 0
    # grouped: 100 per variation
    for v in VARIATIONS:
        for j in range(ROWS_PER):
            idx += 1
            inp = INPUTS[(idx - 1) % len(INPUTS)]
            in_ext = ext_of(inp)
            if v.endswith('image_thumbnail'):
                fit = 'cover' if j % 2 == 0 else 'contain'
                # output same format as input
                out_ext = in_ext
                row = [v, inp, f'out-thumbnail-{idx}.{out_ext}', 320, 240, fit, '', '', '', '', '', '', '', '']
            elif v.endswith('image_resize'):
                out_ext = in_ext
                row = [v, inp, f'out-resize-{idx}.{out_ext}', 640, '', 'contain', 'false', '', '', '', '', '', '', '']
            elif v.endswith('image_rotate'):
                deg = [90, 180, 270][j % 3]
                out_ext = in_ext
                row = [v, inp, f'out-rotate-{idx}.{out_ext}', '', '', '', '', deg, '', '', '', '', '', '']
            elif v.endswith('image_crop'):
                out_ext = in_ext
                row = [v, inp, f'out-crop-{idx}.{out_ext}', '', '', '', '', '', 10, 10, 256, 256, '', '']
            elif v.endswith('image_convert'):
                # choose output format
                if inp in ALPHA_INPUTS:
                    out_ext = 'webp' if j % 2 == 0 else 'png'
                else:
                    out_ext = ['png', 'jpeg', 'webp'][j % 3]
                fmt = 'jpeg' if out_ext == 'jpg' else out_ext
                q = 85 if fmt in ('jpeg', 'webp') else ''
                row = [v, inp, f'out-convert-{idx}.{out_ext}', '', '', '', '', '', '', '', '', '', fmt, q]
            else:  # optimize
                out_ext = in_ext
                fmt = ''
                if out_ext in ('jpg', 'jpeg', 'webp'):
                    q = 80
                else:
                    q = ''
                row = [v, inp, f'out-optimize-{idx}.{out_ext}', '', '', '', '', '', '', '', '', '', fmt, q]
            rows.append(row)

    header = ['task_path', 'input', 'output', 'width', 'height', 'fit', 'enlarge',
              'degrees', 'left', 'top', 'crop_width', 'crop_height', 'format', 'quality']
    with OUT.open('w', newline='') as fh:
        w = csv.writer(fh)
        w.writerow(header)
        w.writerows(rows)
    print(f'wrote {len(rows)} rows to {OUT}')


if __name__ == '__main__':
    main()
