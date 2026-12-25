"""The README's pictures, drawn by the app's own code with made-up content.

    python scripts/pictures.py        (needs Pillow)
    python scripts/pictures.py store  (the Store's, into dist/store-pictures)

Tests called `picture_...` draw the tabs and the dock without a background
(and one of the setup draws its window); this puts them on glass over a made-up wallpaper, into docs/pictures.
"""
import glob
import math
import os
import re
import subprocess
import sys
import tempfile

from PIL import Image, ImageChops, ImageDraw, ImageFilter

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "docs", "pictures")
TINT = (0x1C, 0x1C, 0x1E, 0x80)  # the glass theme
S = 2  # pixels to a DIP
STORE = ["music", "search", "controls", "calendar", "clipboard", "widgets", "tools", "screentime"]


def wallpaper(w, h):
    """Soft evening hills."""
    n = 4  # drawn small: it is smooth, and the hills are drawn after
    sky = Image.new("RGB", (w // n, h // n))
    px = sky.load()
    for y in range(h // n):
        for x in range(w // n):
            u, v = x * n / w, y * n / h
            t = min(1, v * 1.25)
            glow = max(0, 1 - math.hypot(u - 0.72, (v - 0.55) * 0.8) * 1.9) ** 2
            px[x, y] = tuple(int(min(255, a + (b - a) * t + g * glow)) for a, b, g in zip((44, 38, 110), (214, 120, 140), (90, 100, 60)))
    img = sky.resize((w, h), Image.BICUBIC)
    for i, c in enumerate([(128, 74, 128), (86, 52, 110), (52, 36, 84), (28, 22, 54)]):
        hill = Image.new("L", (w, h), 0)
        top = [(x, h * (0.6 + 0.1 * i + 0.05 * math.sin(x / w * (5 + i * 1.7) + i * 2.1) + 0.015 * math.sin(x / w * 17 + i))) for x in range(0, w + 8, 8)]
        ImageDraw.Draw(hill).polygon(top + [(w, h), (0, h)], fill=255)
        img.paste(c, mask=hill)
    return img


def floating(w, h, r):
    big = Image.new("L", (w * 2, h * 2), 0)
    ImageDraw.Draw(big).rounded_rectangle([0, 0, w * 2 - 1, h * 2 - 1], r * 2, fill=255)
    return big.resize((w, h), Image.LANCZOS)


def hanging(w, h, r, shoulder):
    """Round below; above, it runs out into the edge of the screen."""
    full = Image.new("L", ((w + 2 * shoulder) * 2, h * 2), 0)
    d = ImageDraw.Draw(full)
    s = shoulder * 2
    d.rounded_rectangle([s, -r * 4, s + w * 2 - 1, h * 2 - 1], r * 2, fill=255)
    for x0, x1, cx in [(0, s, 0), (s + w * 2, 2 * s + w * 2, 2 * s + w * 2)]:
        d.rectangle([x0, 0, x1, s], fill=255)
        d.ellipse([cx - s, 0, cx + s, 2 * s], fill=0)
    d.rectangle([s, 0, s + w * 2 - 1, s * 2], fill=255)
    return full.resize((w + 2 * shoulder, h), Image.LANCZOS)


def put(img, drawn, shape, at):
    """Glass in `shape` at `at`, with what was drawn in its middle."""
    mask = Image.new("L", img.size, 0)
    mask.paste(shape, at)
    shadow = ImageChops.offset(mask, 0, 8 * S).filter(ImageFilter.GaussianBlur(14 * S)).point(lambda v: int(v * 0.35))
    img.paste((0, 0, 0), mask=ImageChops.subtract(shadow, mask))
    glass = img.filter(ImageFilter.GaussianBlur(30 * S))
    glass = Image.blend(glass, Image.new("RGB", img.size, TINT[:3]), TINT[3] / 255)
    img.paste(glass, mask=mask)
    img.paste(drawn, (at[0] + (shape.width - drawn.width) // 2, at[1] + (shape.height - drawn.height) // 2), drawn)


def drawings(*tests):
    with tempfile.TemporaryDirectory() as d:
        subprocess.run(["cargo", "test", "--quiet", "--", *tests, "--include-ignored"], cwd=ROOT, env={**os.environ, "NP_SHOTS": d}, check=True)
        found = {}
        for f in glob.glob(os.path.join(d, "*.raw")):
            name, w, h = re.fullmatch(r"(.+)-(\d+)x(\d+)\.raw", os.path.basename(f)).groups()
            with open(f, "rb") as raw:
                found[name] = Image.frombytes("RGBa", (int(w), int(h)), raw.read(), "raw", "BGRa").convert("RGBA")
        return found


def island(img, d):
    shape = hanging(d.width, d.height, 28 * S, 14 * S)
    put(img, d, shape, ((img.width - shape.width) // 2, 0))


def bottom(img, d):
    put(img, d, floating(d.width, d.height, 14 * S), ((img.width - d.width) // 2, img.height - d.height - 8 * S))


def store():
    """Whole screens: the Store wants at least 1366 x 768. The dock is off at
    first, so it is only in the first one."""
    out = os.path.join(ROOT, "dist", "store-pictures")
    os.makedirs(out, exist_ok=True)
    made = drawings("picture_")
    back = wallpaper(960 * S, 540 * S)
    for i, name in enumerate(STORE, 1):
        img = back.copy()
        island(img, made["tab-" + name])
        if i == 1:
            bottom(img, made["dock"])
        img.save(os.path.join(out, f"{i}-{name}.png"), optimize=True)


def main():
    os.makedirs(OUT, exist_ok=True)
    made = drawings("picture_", "each_page_offers")
    save = lambda img, name: img.save(os.path.join(OUT, name + ".png"), optimize=True)
    dock = lambda img: bottom(img, made["dock"])

    whole = wallpaper(1100 * S, 560 * S)
    island(whole, made["tab-music"])
    dock(whole)
    save(whole.resize((1650, 840), Image.LANCZOS), "desktop")

    back = wallpaper(1100 * S, 560 * S)
    for name in made:
        if name.startswith("tab-"):
            img = back.crop((230 * S, 60 * S, 870 * S, 360 * S))
            island(img, made[name])
            save(img.resize((960, 450), Image.LANCZOS), name[4:])

    d = made["setup-install"]
    d.putalpha(floating(d.width, d.height, 8 * S))
    save(d.resize((780, 558), Image.LANCZOS), "setup")

    strip = back.crop((230 * S, 60 * S, 870 * S, 130 * S))
    d = made["closed"]
    shape = hanging(d.width, d.height, 15 * S, 8 * S)
    put(strip, d, shape, ((strip.width - shape.width) // 2, 0))
    save(strip.resize((960, 105), Image.LANCZOS), "closed")

    strip = back.crop((230 * S, 490 * S, 870 * S, 560 * S))
    dock(strip)
    save(strip.resize((960, 105), Image.LANCZOS), "dock")


if __name__ == "__main__":
    store() if sys.argv[1:] == ["store"] else main()
