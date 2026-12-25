# Draws the app icon: a blue-violet glass tile with a black island pill near
# the top (a small cyan light at its right end). Writes res/simbol.ico
# (every size Windows asks for, each drawn on its own so small ones stay
# crisp) and the package logos.
#
#   python scripts/make-icon.py
import os

from PIL import Image, ImageDraw

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256]
SS = 8  # supersampling

TOP = (98, 132, 255)
BOTTOM = (124, 66, 246)
PILL = (10, 10, 16)
LIGHT = (54, 227, 240)


def lerp(a, b, t):
    return tuple(round(x + (y - x) * t) for x, y in zip(a, b))


def draw(size):
    n = size * SS
    pad = max(1, round(size * 0.06)) * SS if size >= 24 else SS // 2
    tile = (pad, pad, n - pad, n - pad)
    w = tile[2] - tile[0]
    radius = round(w * 0.24)

    # Diagonal gradient, clipped to the rounded tile.
    grad = Image.new("RGBA", (n, n))
    px = grad.load()
    for y in range(n):
        for x in range(n):
            px[x, y] = lerp(TOP, BOTTOM, (x + y) / (2 * n)) + (255,)
    mask = Image.new("L", (n, n), 0)
    ImageDraw.Draw(mask).rounded_rectangle(tile, radius, fill=255)
    img = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    img.paste(grad, (0, 0), mask)

    # Glass sheen over the top half.
    sheen = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    sd = ImageDraw.Draw(sheen)
    half = tile[1] + w // 2
    for y in range(tile[1], half):
        a = round(46 * (1 - (y - tile[1]) / (half - tile[1])))
        sd.line([(tile[0], y), (tile[2], y)], fill=(255, 255, 255, a))
    clipped = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    clipped.paste(sheen, (0, 0), mask)
    img = Image.alpha_composite(img, clipped)

    # The island: a black pill hanging near the top, with its light.
    d = ImageDraw.Draw(img)
    pw, ph = round(w * 0.58), max(round(w * 0.19), 3 * SS)
    px0 = tile[0] + (w - pw) // 2
    py0 = tile[1] + round(w * 0.17)
    d.rounded_rectangle((px0, py0, px0 + pw, py0 + ph), ph // 2, fill=PILL + (255,))
    if size >= 20:
        r = round(ph * 0.26)
        cx, cy = px0 + pw - ph // 2, py0 + ph // 2
        d.ellipse((cx - r, cy - r, cx + r, cy + r), fill=LIGHT + (255,))
    return img.resize((size, size), Image.LANCZOS)


def main():
    frames = [draw(s) for s in ICO_SIZES]
    big = frames[-1]
    big.save(os.path.join(ROOT, "res", "simbol.ico"), sizes=[(s, s) for s in ICO_SIZES], append_images=frames[:-1])
    assets = os.path.join(ROOT, "package", "content", "Assets")
    draw(150).save(os.path.join(assets, "logo.png"))
    draw(256).save(os.path.join(assets, "logo44.png"))
    store()
    print("icon written:", ICO_SIZES)


def store():
    """The Microsoft Store package's logos, each at the sizes Windows asks for."""
    to = os.path.join(ROOT, "package", "store", "Assets")
    os.makedirs(to, exist_ok=True)
    for name, size in [("StoreLogo", 50), ("Square44x44Logo", 44), ("Square150x150Logo", 150)]:
        for scale in (100, 200):
            draw(size * scale // 100).save(os.path.join(to, f"{name}.scale-{scale}.png"))
    for size in (16, 20, 24, 32, 40, 48, 64, 256):
        for kind in ("", "_altform-unplated", "_altform-lightunplated"):
            draw(size).save(os.path.join(to, f"Square44x44Logo.targetsize-{size}{kind}.png"))


if __name__ == "__main__":
    main()
