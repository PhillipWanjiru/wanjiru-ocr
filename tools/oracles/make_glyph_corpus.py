#!/usr/bin/env python3
"""Real-glyph page corpora for the image operations: skew, quality, illumination and the benchmark page.

Every page is drawn from the outlines of real font files (Liberation, DejaVu, Carlito) by FreeType, through
matplotlib's text paths, and filled by Agg's exact-coverage rasteriser. A page is drawn upright and again at a
known angle by rotating the OUTLINES, not a bitmap, so the rotated pages carry no resampling blur: they are
what an ideal scan of a turned sheet would give. The angle that was used is the truth that the Rust estimator is
tested against, and nothing in this script shares code with the Rust crates.

Sign convention (the contract of `wanjiru-imgproc`): a positive angle turns the page clockwise as it is shown,
which is the way `Affine::rotation` turns points in a frame whose y axis points down: the baseline of a text
line runs down to the right.

Output, under crates/wanjiru-codecs/tests/corpora/glyphs/:

    base-<template>.png                 upright pages (letter, invoice, receipt, paragraphs, id, sparse)
    skew-<template>-<angle>.png         the same pages turned by the angle in the name
    qbase-<template>.png                the clean quality pages: a crop of the upright pages, 880 x 570
    q-<template>-<kind>-<level>.png     degraded copies of the qbase pages (blur, resolution, JPEG, lighting)
    bench-a4-200dpi.png                 an A4 page at 200 dpi (1654 x 2339) for the budgets
    manifest.tsv                        name, kind, template, parameter, value, width, height, sha256

Usage:
    make_glyph_corpus.py            write the corpus
    make_glyph_corpus.py --check    verify the committed files against the manifest (hashes, sizes)
    make_glyph_corpus.py --verify   run an independent estimator (SciPy projection profile) over the skew pages
                                    and print its error against the truth; this is the witness, not the test
"""
from __future__ import annotations

import argparse
import hashlib
import io
import math
import pathlib
import random
import sys

import numpy as np
from matplotlib.font_manager import FontProperties
from matplotlib.patches import PathPatch
from matplotlib.textpath import TextPath, TextToPath
from matplotlib.transforms import Affine2D
from matplotlib.backends.backend_agg import FigureCanvasAgg
from matplotlib.figure import Figure
from matplotlib.lines import Line2D
from PIL import Image

ROOT = pathlib.Path(__file__).resolve().parents[2]
OUT = ROOT / "crates" / "wanjiru-codecs" / "tests" / "corpora" / "glyphs"
POOL = pathlib.Path(__file__).resolve().parent / "glyph_text_pool.txt"

DPI = 200
W, H = 1000, 720
ANGLES = [-9.8, -5.0, -2.3, -1.1, -0.42, -0.07, 0.05, 0.31, 0.86, 2.6, 7.3]
ANGLES_DENSE = [-9.8, -2.3, -0.42, 0.05, 0.86, 7.3]  # the dense page is big: fewer angles
SKEW_TEMPLATES = ["letter", "invoice", "receipt", "paragraphs", "id"]
QUALITY_TEMPLATES = ["letter", "invoice", "receipt", "id"]
QUALITY_CROP = (60, 80, 940, 650)  # left, top, right, bottom of the page that the quality pages keep: 880 x 570
SPARSE_ANGLES = [-3.1, 0.4, 4.7]

FONT_FILES = {
    "serif": "/usr/share/fonts/truetype/liberation/LiberationSerif-Regular.ttf",
    "sans": "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    "sans-bold": "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
    "mono": "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
    "dejavu-serif": "/usr/local/lib/python3.13/dist-packages/matplotlib/mpl-data/fonts/ttf/DejaVuSerif.ttf",
    "dejavu-mono": "/usr/local/lib/python3.13/dist-packages/matplotlib/mpl-data/fonts/ttf/DejaVuSansMono.ttf",
    "carlito": "/usr/share/fonts/truetype/crosextra/Carlito-Regular.ttf",
    "carlito-bold": "/usr/share/fonts/truetype/crosextra/Carlito-Bold.ttf",
}

_props: dict[str, FontProperties] = {}
_widths: dict[tuple[str, float, str], float] = {}


def prop(font: str) -> FontProperties:
    if font not in _props:
        path = FONT_FILES[font]
        if not pathlib.Path(path).exists():
            sys.exit(f"font file missing: {path}")
        _props[font] = FontProperties(fname=path)
    return _props[font]


def size_px(points: float) -> float:
    return points * DPI / 72.0


def advance(font: str, px: float, s: str) -> float:
    """Advance width of `s` in pixels (kerning included)."""
    key = (font, px, s)
    if key not in _widths:
        pt = px * 72.0 / DPI
        p = prop(font).copy()
        p.set_size(pt)
        w, _h, _d = TextToPath().get_text_width_height_descent(s, p, False)
        _widths[key] = w * DPI / 72.0
    return _widths[key]


def text_pool() -> list[str]:
    return [ln for ln in POOL.read_text().splitlines() if ln.strip()]


def wrap(font: str, px: float, words_source: list[str], width: float, rng: random.Random, lines: int) -> list[str]:
    """Wrap sentences drawn from the pool into `lines` lines no wider than `width` pixels."""
    words: list[str] = []
    while len(words) < lines * 18:
        words += rng.choice(words_source).split()
    out: list[str] = []
    cur = ""
    for w in words:
        t = (cur + " " + w).strip()
        if advance(font, px, t) <= width:
            cur = t
        else:
            out.append(cur)
            cur = w
            if len(out) == lines:
                break
    return out[:lines]


# ---------------------------------------------------------------------------------------------------------------
# Templates: each returns a list of items in page pixels, y down, the origin at the top left.
#   ("text", x, y_baseline, string, font, size_px, ha, grey)
#   ("line", x0, y0, x1, y1, width_px)
# ---------------------------------------------------------------------------------------------------------------

NAMES = ["Wanjiru Njeri", "Amani Otieno", "Kamau Mwangi", "Achieng Odhiambo", "Baraka Kiprop", "Zawadi Mutua"]
STREETS = ["14 Kimathi Street", "7 Moi Avenue", "52 Ngong Road", "3 Mombasa Road", "21 Tom Mboya Street"]
TOWNS = ["Nairobi", "Mombasa", "Kisumu", "Nakuru", "Eldoret"]
ITEMS = ["Consulting services", "Software licence", "Printer toner", "Travel expenses", "Courier and postage",
         "Office supplies", "Cleaning contract", "Network cabling", "Training course", "Equipment hire"]
SHOP = ["SAFARI SUPERMARKET", "MAMA NGINA GROCERS", "KILIMANJARO CAFE", "TUSKER PHARMACY"]
GOODS = ["MILK 500ML", "BREAD", "SUGAR 1KG", "RICE 2KG", "TEA LEAVES", "COOKING OIL", "EGGS TRAY", "SOAP BAR",
         "TOMATOES", "FLOUR 2KG", "BANANAS", "COFFEE"]


def money(rng: random.Random, lo: int, hi: int) -> str:
    v = rng.randint(lo * 100, hi * 100) / 100.0
    return f"{v:,.2f}"


def t_letter(rng: random.Random) -> list:
    pool = text_pool()
    f, px = "serif", size_px(10.5)
    pitch = px * 1.27
    items: list = []
    x0, xr = 110.0, W - 110.0
    y = 120.0
    for line in (rng.choice(NAMES), rng.choice(STREETS), rng.choice(TOWNS)):
        items.append(("text", xr, y, line, f, px, "right", 0.0))
        y += pitch
    y += pitch * 0.6
    items.append(("text", x0, y, f"{rng.randint(1, 28)} December 2026", f, px, "left", 0.0))
    y += pitch * 1.5
    items.append(("text", x0, y, f"Dear {rng.choice(NAMES).split()[0]},", f, px, "left", 0.0))
    y += pitch * 1.2
    for line in wrap(f, px, pool, 780, rng, 9):
        if y > H - 120:
            break
        items.append(("text", x0, y, line, f, px, "left", 0.0))
        y += pitch
    y += pitch * 0.4
    if y < H - 90:
        items.append(("text", x0, y, "Yours sincerely,", f, px, "left", 0.0))
    return items


def t_invoice(rng: random.Random) -> list:
    f, fb, px = "sans", "sans-bold", size_px(10.0)
    items: list = []
    items.append(("text", 80.0, 130.0, "INVOICE", fb, size_px(20.0), "left", 0.0))
    items.append(("text", 920.0, 100.0, f"Invoice No. INV-2026-{rng.randint(100, 999):04d}", f, px, "right", 0.0))
    items.append(("text", 920.0, 138.0, f"Date: {rng.randint(1, 28)} Dec 2026", f, px, "right", 0.0))
    xs = {"desc": 80.0, "qty": 590.0, "unit": 750.0, "amt": 920.0}
    y = 218.0
    items.append(("text", xs["desc"], y, "Description", fb, px, "left", 0.0))
    items.append(("text", xs["qty"], y, "Qty", fb, px, "right", 0.0))
    items.append(("text", xs["unit"], y, "Unit price", fb, px, "right", 0.0))
    items.append(("text", xs["amt"], y, "Amount", fb, px, "right", 0.0))
    items.append(("line", 80.0, y + 16.0, 920.0, y + 16.0, 3.0))
    total = 0.0
    y += 52.0
    for name in rng.sample(ITEMS, 5):
        q = rng.randint(1, 9)
        unit = rng.randint(400, 9800) / 100.0
        amt = q * unit
        total += amt
        items.append(("text", xs["desc"], y, name, f, px, "left", 0.0))
        items.append(("text", xs["qty"], y, str(q), f, px, "right", 0.0))
        items.append(("text", xs["unit"], y, f"{unit:,.2f}", f, px, "right", 0.0))
        items.append(("text", xs["amt"], y, f"{amt:,.2f}", f, px, "right", 0.0))
        y += 40.0
    items.append(("line", 560.0, y - 18.0, 920.0, y - 18.0, 2.0))
    vat = total * 0.16
    for label, val, bold in (("Subtotal", total, False), ("VAT 16%", vat, False), ("Total", total + vat, True)):
        items.append(("text", xs["unit"], y + 14.0, label, fb if bold else f, px, "right", 0.0))
        items.append(("text", xs["amt"], y + 14.0, f"{val:,.2f}", fb if bold else f, px, "right", 0.0))
        y += 38.0
    return items


def t_receipt(rng: random.Random) -> list:
    f, px = "mono", size_px(10.0)
    pitch = px * 1.22
    items: list = []
    xl, xc = 250.0, 500.0
    y = 100.0
    items.append(("text", xc, y, rng.choice(SHOP), f, px, "center", 0.0))
    y += pitch
    items.append(("text", xc, y, rng.choice(STREETS).upper(), f, px, "center", 0.0))
    y += pitch
    items.append(("text", xc, y, f"TEL 020 {rng.randint(100, 999)} {rng.randint(1000, 9999)}", f, px, "center", 0.0))
    y += pitch * 1.3
    items.append(("text", xl, y, f"12/12/2026  {rng.randint(8, 20):02d}:{rng.randint(0, 59):02d}  #{rng.randint(1000, 9999)}", f, px, "left", 0.0))
    y += pitch * 1.1
    items.append(("text", xl, y, "-" * 30, f, px, "left", 0.0))
    y += pitch
    total = 0
    for name in rng.sample(GOODS, 7):
        q = rng.randint(1, 4)
        price = rng.randint(50, 900)
        total += q * price
        left = f"{q} x {name}"
        right = f"{q * price:,}.00"
        items.append(("text", xl, y, left.ljust(30 - len(right)) + right, f, px, "left", 0.0))
        y += pitch
    items.append(("text", xl, y, "-" * 30, f, px, "left", 0.0))
    y += pitch
    right = f"{total:,}.00"
    items.append(("text", xl, y, "TOTAL KES".ljust(30 - len(right)) + right, f, px, "left", 0.0))
    y += pitch * 1.3
    items.append(("text", xc, y, "THANK YOU, KARIBU TENA", f, px, "center", 0.0))
    return items


def t_paragraphs(rng: random.Random) -> list:
    pool = text_pool()
    f, px = "dejavu-serif", size_px(9.0)
    pitch = px * 1.22
    items: list = []
    y = 100.0
    for line in wrap(f, px, pool, 860, rng, 40):
        if y > H - 70:
            break
        items.append(("text", 70.0, y, line, f, px, "left", 0.0))
        y += pitch
    return items


def t_id(rng: random.Random) -> list:
    fl, fb, fm, px = "carlito", "carlito-bold", "dejavu-mono", size_px(8.0)
    pv = size_px(12.0)
    items: list = []
    for (a, b, c, d) in ((70, 90, 930, 90), (930, 90, 930, 640), (930, 640, 70, 640), (70, 640, 70, 90)):
        items.append(("line", float(a), float(b), float(c), float(d), 4.0))
    for (a, b, c, d) in ((100, 140, 330, 140), (330, 140, 330, 430), (330, 430, 100, 430), (100, 430, 100, 140)):
        items.append(("line", float(a), float(b), float(c), float(d), 2.0))
    sur, given = rng.choice(NAMES).split()[::-1]
    fields = [("SURNAME", sur.upper()), ("GIVEN NAMES", given.upper()), ("DATE OF BIRTH", f"{rng.randint(1, 28):02d} {rng.choice(['JAN', 'MAR', 'JUL', 'NOV'])} {rng.randint(1960, 2001)}"),
              ("SEX", rng.choice(["F", "M"])), ("NATIONALITY", "KENYAN"), ("DOCUMENT NO.", f"{rng.randint(10, 99)}{rng.randint(100000, 999999)}")]
    for i, (label, value) in enumerate(fields):
        x = 370.0 if i % 2 == 0 else 690.0
        y = 165.0 + (i // 2) * 85.0
        items.append(("text", x, y, label, fl, px, "left", 0.35))
        items.append(("text", x, y + 34.0, value, fb, pv, "left", 0.0))
    l1 = ("P<KEN" + sur.upper() + "<<" + given.upper().replace(" ", "<")).ljust(44, "<")[:44]
    l2 = (f"{rng.randint(10, 99)}{rng.randint(100000, 999999)}<{rng.randint(0, 9)}KEN{rng.randint(60, 99)}{rng.randint(1, 12):02d}{rng.randint(1, 28):02d}{rng.randint(0, 9)}F{rng.randint(27, 35)}0101{rng.randint(0, 9)}").ljust(44, "<")[:44]
    items.append(("text", 100.0, 560.0, l1, fm, size_px(11.0), "left", 0.0))
    items.append(("text", 100.0, 602.0, l2, fm, size_px(11.0), "left", 0.0))
    return items


def t_sparse(rng: random.Random) -> list:
    f, px = "sans", size_px(22.0)
    return [("text", 500.0, 300.0 + 62.0 * i, s, f, px, "center", 0.0)
            for i, s in enumerate(["Thank you for your order", f"Ref {rng.randint(10, 99)}-{rng.randint(100, 999)}-{rng.randint(100, 999)}", "Please keep this slip"])]


TEMPLATES = {"letter": t_letter, "invoice": t_invoice, "receipt": t_receipt, "paragraphs": t_paragraphs, "id": t_id, "sparse": t_sparse}
SEEDS = {"letter": 11, "invoice": 23, "receipt": 37, "paragraphs": 41, "id": 53, "sparse": 67}


def render(items: list, width: int, height: int, angle: float) -> np.ndarray:
    """Draw the items on a white page of width x height, the whole page turned by `angle` degrees about its centre."""
    fig = Figure(figsize=(width / DPI, height / DPI), dpi=DPI)
    canvas = FigureCanvasAgg(fig)
    cx, cy = width / 2.0, height / 2.0
    th = math.radians(angle)
    c, s = math.cos(th), math.sin(th)

    def rot(x: float, y: float) -> tuple[float, float]:
        dx, dy = x - cx, y - cy
        return cx + c * dx - s * dy, cy + s * dx + c * dy

    k = DPI / 72.0
    for it in items:
        if it[0] == "text":
            _, x, y, string, font, px, ha, grey = it
            pt = px * 72.0 / DPI
            p = prop(font).copy()
            p.set_size(pt)
            path = TextPath((0.0, 0.0), string, size=pt, prop=p)
            w_adv = advance(font, px, string)
            shift = {"left": 0.0, "center": -w_adv / 2.0, "right": -w_adv}[ha]
            bx, by = rot(x, y)
            # path units are points; scale to pixels, shift for the alignment, turn, then move to the anchor.
            # In display coordinates y points up, so a clockwise turn on the page is a negative angle here.
            tr = Affine2D().scale(k).translate(shift, 0.0).rotate_deg(-angle).translate(bx, height - by)
            fig.add_artist(PathPatch(path, facecolor=str(grey), edgecolor="none", linewidth=0.0, transform=tr, antialiased=True))
        else:
            _, x0, y0, x1, y1, lw = it
            ax, ay = rot(x0, y0)
            bx, by = rot(x1, y1)
            fig.add_artist(Line2D([ax, bx], [height - ay, height - by], linewidth=lw * 72.0 / DPI, color="black",
                                  solid_capstyle="butt", antialiased=True, transform=Affine2D()))
    canvas.draw()
    rgba = np.asarray(canvas.buffer_rgba())
    assert rgba.shape[:2] == (height, width), rgba.shape
    return rgba[..., 0].copy()


# ---------------------------------------------------------------------------------------------------------------
# Degradations. They are applied to upright pages with SciPy, OpenCV and Pillow, never with the Rust code.
# ---------------------------------------------------------------------------------------------------------------

def to_u8(a: np.ndarray) -> np.ndarray:
    return np.clip(np.floor(a + 0.5), 0, 255).astype(np.uint8)


def blur(a: np.ndarray, sigma: float) -> np.ndarray:
    import scipy.ndimage as ndi
    return to_u8(ndi.gaussian_filter(a.astype(np.float64), sigma, mode="reflect", truncate=4.0))


def lowres(a: np.ndarray, factor: float) -> np.ndarray:
    import cv2
    h, w = a.shape
    return cv2.resize(a, (round(w / factor), round(h / factor)), interpolation=cv2.INTER_AREA)


def jpeg(a: np.ndarray, quality: int) -> np.ndarray:
    buf = io.BytesIO()
    Image.fromarray(a, "L").save(buf, "JPEG", quality=quality)
    return np.asarray(Image.open(io.BytesIO(buf.getvalue())).convert("L")).copy()


def illum_ramp(a: np.ndarray, strength: float) -> np.ndarray:
    h, w = a.shape
    yy, xx = np.mgrid[0:h, 0:w].astype(np.float64)
    ang = math.radians(25.0)
    t = ((xx + 0.5) * math.cos(ang) + (yy + 0.5) * math.sin(ang))
    t = (t - t.min()) / (t.max() - t.min())
    return to_u8(a.astype(np.float64) * (1.0 - strength * t))


def illum_vignette(a: np.ndarray, strength: float) -> np.ndarray:
    h, w = a.shape
    yy, xx = np.mgrid[0:h, 0:w].astype(np.float64)
    r2 = ((xx + 0.5 - w / 2.0) ** 2 + (yy + 0.5 - h / 2.0) ** 2) / ((w / 2.0) ** 2 + (h / 2.0) ** 2)
    return to_u8(a.astype(np.float64) * (1.0 - strength * r2))


def contrast(a: np.ndarray, c: float) -> np.ndarray:
    return to_u8(128.0 + c * (a.astype(np.float64) - 128.0))


def dark(a: np.ndarray, g: float) -> np.ndarray:
    return to_u8(a.astype(np.float64) * g)


def photo(a: np.ndarray, level: int) -> np.ndarray:
    p = {1: (1.2, 0.4, 40, 0.7), 2: (2.0, 0.6, 20, 0.5)}[level]
    x = blur(a, p[0])
    x = illum_ramp(x, p[1])
    x = contrast(x, p[3])
    return jpeg(x, p[2])


QUALITY_KINDS = [
    ("blur", [0.5, 1.0, 2.0, 3.0], blur),
    ("lowres", [1.5, 2.0, 3.0, 4.0], lowres),
    ("jpeg", [75, 40, 12], jpeg),
    ("ramp", [0.2, 0.4, 0.6], illum_ramp),
    ("vignette", [0.4, 0.7], illum_vignette),
    ("contrast", [0.7, 0.45, 0.25], contrast),
    ("dark", [0.7, 0.5, 0.3], dark),
    ("photo", [1, 2], photo),
]


def tag(v: float) -> str:
    return f"{abs(v):.2f}".rstrip("0").rstrip(".") if isinstance(v, float) else str(v)


def angle_tag(a: float) -> str:
    return ("m" if a < 0 else "p") + f"{abs(a):.2f}"


# ---------------------------------------------------------------------------------------------------------------

def png_bytes(a: np.ndarray) -> bytes:
    buf = io.BytesIO()
    Image.fromarray(a, "L").save(buf, "PNG", optimize=True, compress_level=9)
    return buf.getvalue()


def build() -> list[tuple[str, str, str, str, str, np.ndarray]]:
    """(name, kind, template, parameter, value, pixels) for every file of the corpus."""
    files = []
    items = {t: TEMPLATES[t](random.Random(SEEDS[t])) for t in TEMPLATES}
    for t in TEMPLATES:
        files.append((f"base-{t}", "base", t, "angle", "0", render(items[t], W, H, 0.0)))
    for t in SKEW_TEMPLATES:
        for a in (ANGLES_DENSE if t == "paragraphs" else ANGLES):
            files.append((f"skew-{t}-{angle_tag(a)}", "skew", t, "angle", f"{a}", render(items[t], W, H, a)))
    for a in SPARSE_ANGLES:
        files.append((f"skew-sparse-{angle_tag(a)}", "skew", "sparse", "angle", f"{a}", render(items["sparse"], W, H, a)))
    l, tp, r, bt = QUALITY_CROP
    bases = {t: next(f[5] for f in files if f[0] == f"base-{t}")[tp:bt, l:r].copy() for t in QUALITY_TEMPLATES}
    for t in QUALITY_TEMPLATES:
        files.append((f"qbase-{t}", "qbase", t, "crop", f"{l},{tp},{r},{bt}", bases[t]))
        for kind, levels, fn in QUALITY_KINDS:
            for lv in levels:
                files.append((f"q-{t}-{kind}-{tag(lv)}", "quality", t, kind, f"{lv}", fn(bases[t], lv)))
    qh, qw = bt - tp, r - l
    white = np.full((qh, qw), 255, np.uint8)
    specks = white.copy()
    rng = np.random.default_rng(5)
    for _ in range(25):
        y, x = rng.integers(20, qh - 20), rng.integers(20, qw - 20)
        specks[y:y + 3, x:x + 3] = 90
    files.append(("q-blank-white", "quality", "blank", "blank", "0", white))
    files.append(("q-blank-specks", "quality", "blank", "blank", "1", specks))
    files.append(("q-blank-black", "quality", "blank", "blank", "2", np.full((qh, qw), 25, np.uint8)))
    # the benchmark page: A4 at 200 dpi, dense text
    pool = text_pool()
    rng_b = random.Random(71)
    f, px = "dejavu-serif", size_px(10.0)
    bench_items = [("text", 140.0, 160.0 + i * px * 1.3, ln, f, px, "left", 0.0)
                   for i, ln in enumerate(wrap(f, px, pool, 1370, rng_b, 60))]
    bench_items.append(("line", 140.0, 120.0, 1514.0, 120.0, 3.0))
    files.append(("bench-a4-200dpi", "bench", "paragraphs", "dpi", "200", render(bench_items, 1654, 2339, 0.0)))
    return files


def manifest_text(rows: list[tuple]) -> str:
    import matplotlib
    import cv2
    import scipy
    from matplotlib import ft2font
    head = [
        "# Real-glyph page corpora (tools/oracles/make_glyph_corpus.py). Fonts: Liberation, DejaVu, Carlito.",
        f"# matplotlib {matplotlib.__version__}, FreeType {ft2font.__freetype_version__}, Pillow {Image.__version__}, "
        f"SciPy {scipy.__version__}, OpenCV {cv2.__version__}, NumPy {np.__version__}",
        "# angle: degrees, positive = clockwise as shown (the baseline runs down to the right)",
        "name\tkind\ttemplate\tparameter\tvalue\twidth\theight\tsha256",
    ]
    return "\n".join(head + ["\t".join(map(str, r)) for r in rows]) + "\n"


def write() -> int:
    OUT.mkdir(parents=True, exist_ok=True)
    rows = []
    total = 0
    for name, kind, tpl, par, val, px in build():
        data = png_bytes(px)
        (OUT / f"{name}.png").write_bytes(data)
        total += len(data)
        rows.append((name, kind, tpl, par, val, px.shape[1], px.shape[0], hashlib.sha256(data).hexdigest()))
    (OUT / "manifest.tsv").write_text(manifest_text(rows))
    print(f"{len(rows)} files, {total / 1e6:.2f} MB")
    return 0


def read_manifest() -> list[dict]:
    rows = []
    for ln in (OUT / "manifest.tsv").read_text().splitlines():
        if ln.startswith("#") or ln.startswith("name\t"):
            continue
        n, k, t, p, v, w, h, sha = ln.split("\t")
        rows.append(dict(name=n, kind=k, template=t, parameter=p, value=v, width=int(w), height=int(h), sha256=sha))
    return rows


def check() -> int:
    problems = 0
    rows = read_manifest()
    names = {r["name"] for r in rows}
    for r in rows:
        p = OUT / f"{r['name']}.png"
        if not p.exists():
            print("missing", p.name)
            problems += 1
            continue
        data = p.read_bytes()
        if hashlib.sha256(data).hexdigest() != r["sha256"]:
            print("hash differs", p.name)
            problems += 1
        im = Image.open(io.BytesIO(data))
        if im.mode != "L" or im.size != (r["width"], r["height"]):
            print("wrong mode or size", p.name, im.mode, im.size)
            problems += 1
    for p in OUT.glob("*.png"):
        if p.stem not in names:
            print("not in the manifest", p.name)
            problems += 1
    print(f"{len(rows)} files, {problems} problems")
    return 1 if problems else 0


def witness_skew(a: np.ndarray) -> float:
    """An independent estimator: maximise the sum of squares of the row profile of the ink points."""
    from skimage.filters import threshold_otsu
    ink = a <= threshold_otsu(a)
    ys, xs = np.nonzero(ink)
    xs = xs + 0.5 - a.shape[1] / 2.0
    ys = ys + 0.5 - a.shape[0] / 2.0

    def score(theta_deg: float) -> float:
        t = math.radians(theta_deg)
        yp = ys * math.cos(t) - xs * math.sin(t)
        h = np.bincount(np.floor(yp - yp.min()).astype(np.int64)).astype(np.float64)
        return float((h * h).sum())

    best = max(np.arange(-15.0, 15.0001, 0.25), key=score)
    best = max(np.arange(best - 0.3, best + 0.3001, 0.02), key=score)
    return float(best)


def verify() -> int:
    worst = 0.0
    errs = []
    for r in read_manifest():
        if r["kind"] != "skew" or r["template"] == "sparse":
            continue
        a = np.asarray(Image.open(OUT / f"{r['name']}.png"))
        est = witness_skew(a)
        err = est - float(r["value"])
        errs.append((abs(err), r["name"], est, float(r["value"])))
        worst = max(worst, abs(err))
    errs.sort(reverse=True)
    print(f"witness over {len(errs)} skew pages: worst error {worst:.3f} deg, median {np.median([e[0] for e in errs]):.3f}")
    for e in errs[:8]:
        print(f"  {e[1]:32s} truth {e[3]:+.2f}  witness {e[2]:+.2f}  error {e[2] - e[3]:+.3f}")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true")
    ap.add_argument("--verify", action="store_true")
    args = ap.parse_args()
    if args.check:
        return check()
    if args.verify:
        return verify()
    return write()


if __name__ == "__main__":
    sys.exit(main())
