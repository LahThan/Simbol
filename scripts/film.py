"""The README's short film, and the picture shown with links to the page.

    python scripts/film.py        (needs Pillow, numpy and ffmpeg; takes some minutes)

Like pictures.py: tests called `film_...` draw each moment with the app's own
code and made-up content; this moves them over a made-up wallpaper. It writes
docs/pictures/film.webp (the README) and link.png, and dist/film.mp4 to share.
"""
import math
import os
import subprocess

import numpy as np
from PIL import Image, ImageDraw, ImageFilter, ImageFont

from pictures import OUT, ROOT, S, TINT, drawings, floating, hanging, put, wallpaper

W, H = 900, 506  # DIP
FPS = 25
OPEN, CLOSED = (536, 260, 28, 14), (160, 30, 15, 8)  # width, height, radius, shoulder
DOCK_UP = 8
FONT, BOLD = "segoeui.ttf", "seguisb.ttf"

# When things happen (s).
POINT, TYPE, SET, DRAG, DROP, LEAVE, ALONG, END, STOP = 0.9, 4.1, 6.0, 7.5, 8.7, 10.0, 10.6, 12.5, 14.6
CALENDAR_AT, SHELF_AT = 3.5, DRAG + 0.5
CAPTIONS = [
    (POINT + 0.2, CALENDAR_AT, "Point at the notch. It opens."),
    (CALENDAR_AT + 0.1, DRAG, "Type a reminder in your own words"),
    (DRAG + 0.1, LEAVE, "Drop files on it, take them out anywhere"),
    (LEAVE + 0.3, END, "And a glass dock for your apps"),
]


def font(name, dip):
    return ImageFont.truetype(name, round(dip * S))


def ease(t):
    t = min(1, max(0, t))
    return t * t * (3 - 2 * t)


def fade(t, a, b, ramp=0.25):
    return ease((t - a) / ramp) * ease((b - t) / ramp)


def spring(t):
    """The island's own: 0 to 1, a little over, and back."""
    if t <= 0:
        return 0.0
    z, w = 0.82, 22.0
    d = w * math.sqrt(1 - z * z)
    return 1 - math.exp(-z * w * t) * (math.cos(d * t) + z * w / d * math.sin(d * t))


def opened(t):
    return spring(t - POINT) - spring(t - LEAVE)


def along(t):
    """How far the film of the dock is, 0 to 1."""
    return min(1, max(0, (t - ALONG) / (END - ALONG)))


# The pointer: (time, x, y) in DIP; it glides between them.
DOCK_W = 571
DOCK_X = (W - DOCK_W) / 2
TAB = lambda x: ((W - OPEN[0]) / 2 + x, 21)
PATH = [
    (0.0, 620, 330), (0.25, 620, 330), (POINT, 452, 16), (1.5, 470, 120), (2.9, 470, 120), (CALENDAR_AT - 0.1, *TAB(156)), (TYPE - 0.3, *TAB(156)),
    (TYPE, 395, 250), (SET + 0.6, 395, 250), (DRAG - 0.4, 190, 372), (DRAG, 190, 372), (DROP - 0.15, 345, 130), (DROP + 0.2, 345, 130),
    (LEAVE - 0.6, 360, 150), (ALONG, DOCK_X + DOCK_W * 0.08, H - 34), (END, DOCK_X + DOCK_W * 0.68, H - 34), (STOP - 0.2, 620, 330), (STOP, 620, 330),
]


def pointer(t):
    if ALONG <= t <= END:  # as in film_dock
        return DOCK_X + DOCK_W * (0.08 + 0.6 * along(t)), H - 34
    for (a, ax, ay), (b, bx, by) in zip(PATH, PATH[1:]):
        if t < b:
            k = ease((t - a) / (b - a))
            return ax + (bx - ax) * k, ay + (by - ay) * k
    return PATH[-1][1:]


def arrow():
    n = 4
    img = Image.new("RGBA", (20 * S * n, 26 * S * n))
    p = [(x * S * n + 2 * S * n, y * S * n + 2 * S * n) for x, y in [(0, 0), (0, 16.5), (3.9, 12.9), (6.4, 18.6), (9.0, 17.5), (6.5, 11.9), (11.7, 11.7)]]
    ImageDraw.Draw(img).polygon(p, fill="white", outline="black", width=S * n)
    return img.resize((20 * S, 26 * S), Image.LANCZOS)


def photo(drawn):
    """The file being dragged: its tile on the shelf, cut out."""
    tile = drawn.crop((16 * S, 80 * S, 112 * S, 161 * S))
    card = Image.new("RGBA", tile.size, (52, 46, 74, 235))
    card.alpha_composite(tile)
    ImageDraw.Draw(card).rectangle([80 * S, 2 * S, 94 * S, 18 * S], fill=card.getpixel((76 * S, 10 * S)))  # no "x" on it yet
    card.putalpha(floating(card.width, card.height, 10 * S))
    return card


def faded(img, k):
    if k >= 0.999:
        return img
    out = img.copy()
    out.putalpha(img.getchannel("A").point(lambda v: int(v * k)))
    return out


class Film:
    def __init__(self, made):
        self.made = made
        self.back = wallpaper(W * S, H * S)
        glass = self.back.filter(ImageFilter.GaussianBlur(30 * S))
        self.glass = Image.blend(glass, Image.new("RGB", glass.size, TINT[:3]), TINT[3] / 255)
        self.arrow, self.photo = arrow(), photo(made["film-shelf-001"])
        self.texts = {text: self.words(text, font(BOLD, 25)) for _, _, text in CAPTIONS}

    def words(self, text, f):
        img = Image.new("RGBA", (W * S, 60 * S))
        at = (img.width // 2, img.height // 2)
        ImageDraw.Draw(img).text(at, text, font=f, fill=(0, 0, 0, 150), anchor="mm")
        img = img.filter(ImageFilter.GaussianBlur(5 * S))
        ImageDraw.Draw(img).text(at, text, font=f, fill="white", anchor="mm")
        return img

    def on_glass(self, img, shape, at):
        n = 8  # a shadow is soft: it is made small
        small = Image.new("L", (img.width // n, img.height // n))
        small.paste(shape.resize((max(1, shape.width // n), max(1, shape.height // n))), (at[0] // n, at[1] // n + S))
        shadow = small.filter(ImageFilter.GaussianBlur(14 * S / n)).point(lambda v: int(v * 0.35)).resize(img.size, Image.BICUBIC)
        img.paste((0, 0, 0), mask=shadow)
        mask = Image.new("L", img.size)
        mask.paste(shape, at)
        img.paste(self.glass, mask=mask)

    def content(self, t):
        """What the open island shows, and how strongly (0 to 1)."""
        shown = ease((t - POINT - 0.09) / 0.16) * (1 - ease((t - LEAVE) / 0.09))
        if t < CALENDAR_AT:
            return f"film-music-{int(t * FPS) % 35:03}", shown
        if t < SHELF_AT:
            typed = 22 if t >= SET else min(21, max(0, int((t - TYPE) / (SET - 0.35 - TYPE) * 21)))
            return f"film-calendar-{typed:03}", shown * ease((t - CALENDAR_AT) / 0.16)
        if t < DROP:
            return "film-shelf-000", shown * ease((t - SHELF_AT) / 0.16)
        return "film-shelf-001", shown * ease((t - DROP) / 0.16)

    def island(self, img, t):
        k = opened(t)
        w, h, r, s = (round((a + (b - a) * k) * S) for a, b in zip(CLOSED, OPEN))
        shape = hanging(w, h, r, s)
        x = (img.width - shape.width) // 2
        self.on_glass(img, shape, (x, 0))
        layer = Image.new("RGBA", shape.size)
        rest = (1 - ease((t - POINT) / 0.09)) if t < LEAVE else ease((t - LEAVE - 0.09) / 0.16)
        name, strength = self.content(t)
        for picture, k in [(self.made["closed"], rest), (self.made.get(name), strength)]:
            if k > 0.01:
                layer.paste(faded(picture, k), ((layer.width - picture.width) // 2, 0))
        alpha = np.minimum(np.asarray(layer.getchannel("A")), np.asarray(shape))
        layer.putalpha(Image.fromarray(alpha))
        img.paste(layer, (x, 0), layer)

    def dock(self, img, t):
        on = ALONG <= t <= END
        i = round(along(t) * 43) if on else 0
        drawn = self.made[f"film-dock-{i:03}"]
        # As much as the dock has grown: film_dock's own numbers, and lens.rs's.
        grown = ease(min(i, 43 - i) / 4) if on else 0
        h = round((48 + 10 * grown) * S)
        shape = floating(drawn.width, h, 14 * S)
        x, bottom = (img.width - drawn.width) // 2, img.height - DOCK_UP * S
        self.on_glass(img, shape, (x, bottom - h))
        img.paste(drawn, (x, bottom - drawn.height), drawn)

    def end(self, img, t):
        k = fade(t, END + 0.1, STOP - 0.05, 0.3)
        if k <= 0:
            return
        logo = Image.open(os.path.join(ROOT, "package", "content", "Assets", "logo.png")).convert("RGBA").resize((76 * S, 76 * S), Image.LANCZOS)
        layer = Image.new("RGBA", img.size)
        layer.paste(logo, ((img.width - logo.width) // 2, 108 * S), logo)
        layer.alpha_composite(self.words("Simbol", font(BOLD, 44)), (0, 196 * S))
        layer.alpha_composite(self.words("Free and open source. One small download.", font(FONT, 21)), (0, 246 * S))
        layer = faded(layer, k)
        img.paste(layer, (0, 0), layer)

    def frame(self, t):
        img = self.back.copy()
        self.dock(img, t)
        self.island(img, t)
        for a, b, text in CAPTIONS:
            k = fade(t, a, b)
            if k > 0.01:
                words = faded(self.texts[text], k)
                img.paste(words, (0, 318 * S), words)
        self.end(img, t)
        x, y = pointer(t)
        carried = fade(t, DRAG - 0.35, DROP + 0.1, 0.2)
        if carried > 0.01:
            card = faded(self.photo, carried)
            img.paste(card, (round((x - 70) * S), round((y - 40) * S)), card)
        img.paste(self.arrow, (round((x - 2) * S), round((y - 2) * S)), self.arrow)
        return img


def link_picture(made):
    """1280x640, as GitHub asks for."""
    img = wallpaper(1280, 640)
    smaller = lambda i, k: i.resize((round(i.width * k), round(i.height * k)), Image.LANCZOS)
    d = made["tab-music"]
    shape = smaller(hanging(d.width, d.height, 28 * S, 14 * S), 0.62)
    put(img, smaller(d, 0.62), shape, ((1280 - shape.width) // 2, 0))
    d = smaller(made["dock"], 0.8)
    put(img, d, floating(d.width, d.height, 22), ((1280 - d.width) // 2, 640 - d.height - 18))
    for text, f, y in [("Simbol", ImageFont.truetype(BOLD, 76), 404), ("A Dynamic Island and a glass dock for Windows 11", ImageFont.truetype(FONT, 33), 474)]:
        soft = Image.new("RGBA", img.size)
        ImageDraw.Draw(soft).text((640, y), text, font=f, fill=(0, 0, 0, 170), anchor="mm")
        soft = soft.filter(ImageFilter.GaussianBlur(10))
        ImageDraw.Draw(soft).text((640, y), text, font=f, fill="white", anchor="mm")
        img.paste(soft, (0, 0), soft)
    img.save(os.path.join(OUT, "link.png"), optimize=True)


def encode(*how):
    size = f"{W * S}x{H * S}"
    return subprocess.Popen(["ffmpeg", "-y", "-v", "error", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", size, "-r", str(FPS), "-i", "-", *how], stdin=subprocess.PIPE)


def main():
    made = drawings("film_calendar", "film_music", "film_shelf", "film_dock", "picture_")
    link_picture(made)
    film = Film(made)
    os.makedirs(os.path.join(ROOT, "dist"), exist_ok=True)
    mp4 = encode("-vf", "scale=1800:-2", "-c:v", "libx264", "-crf", "18", "-pix_fmt", "yuv420p", "-movflags", "+faststart", os.path.join(ROOT, "dist", "film.mp4"))
    webp = encode("-vf", f"scale={W}:-1:flags=lanczos", "-c:v", "libwebp_anim", "-quality", "92", "-compression_level", "6", "-loop", "0", os.path.join(OUT, "film.webp"))
    for i in range(round(STOP * FPS)):
        raw = film.frame(i / FPS).tobytes()
        for to in (mp4, webp):
            to.stdin.write(raw)
    for to in (mp4, webp):
        to.stdin.close()
        if to.wait() != 0:
            raise SystemExit("ffmpeg failed")


if __name__ == "__main__":
    main()
