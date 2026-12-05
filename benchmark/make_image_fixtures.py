"""Generate committed image fixtures for the image benchmark (dev-only, Pillow)."""

from __future__ import annotations

import os
from pathlib import Path

from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent / 'fixtures' / 'images'
W, H = 1920, 1080


def build_base() -> Image.Image:
    img = Image.new('RGBA', (W, H))
    draw = ImageDraw.Draw(img)
    # gradient-ish background
    for y in range(H):
        v = int(255 * y / H)
        for x in range(0, W, 4):
            draw.point((x, y), (v, 128, 255 - v, 255))
    # shapes
    draw.rectangle((100, 100, 600, 400), fill=(255, 0, 0, 200))
    draw.ellipse((700, 200, 1200, 700), fill=(0, 255, 0, 180))
    draw.text((50, 50), 'Pilotwave benchmark fixture', fill=(255, 255, 255, 255))
    return img


def main() -> None:
    ROOT.mkdir(parents=True, exist_ok=True)
    base = build_base()
    base.save(ROOT / 'source.png')
    base.convert('RGB').save(ROOT / 'source.jpg', quality=90)
    base.save(ROOT / 'source.webp', quality=90, method=6)
    print('wrote', ROOT)


if __name__ == '__main__':
    main()
