"""TIFF corpus, part 3: CCITT fax data: modified Huffman (compression 2), Group 3 in one and two
dimensions (3) and Group 4 (4)."""
import numpy as np

from tiff_cases_basic import order_of
from tiff_model import rng_for
from tiff_model import scene as model_scene

KINDS = {
    "rle": dict(compression=2),
    "g3": dict(compression=3),
    "g3-2d": dict(compression=3, g3_two_d=True),
    "g4": dict(compression=4),
}
PICTURES = ["text", "noise", "sparse", "checker", "hstripes", "vstripes", "diagonal", "slopes", "blocks",
            "jumps", "blank", "black"]


def picture(kind, w, h, name):
    """Samples (h, w, 1) of 0 (white) and 1 (black): what the encoders call a black pixel."""
    rng = rng_for(f"fax-picture/{name}")
    y, x = np.mgrid[0:h, 0:w]
    if kind == "text":
        a = model_scene(rng, w, h, 1, 1, "text")[:, :, 0]
    elif kind == "noise":
        a = rng.integers(0, 2, size=(h, w))
    elif kind == "sparse":
        a = rng.random((h, w)) < 0.03
    elif kind == "checker":
        a = (x + y) % 2
    elif kind == "hstripes":
        a = y % 2
    elif kind == "vstripes":
        a = (x // 3) % 2
    elif kind == "diagonal":  # lines that move one pixel a row: vertical codes
        a = (x - y) % 7 == 0
    elif kind == "slopes":  # lines that move two and three pixels a row
        a = ((x + 2 * y) % 13 < 4) | ((x - 3 * y) % 17 == 0)
    elif kind == "blocks":  # long runs, which need make-up codes
        a = np.zeros((h, w), np.int64)
        for _ in range(max(2, h // 4)):
            r0, c0 = int(rng.integers(0, h)), int(rng.integers(0, w))
            a[r0:r0 + int(rng.integers(1, max(2, h // 3))), c0:c0 + int(rng.integers(1, max(2, w // 2)))] = 1
    elif kind == "jumps":  # a black run that moves far from row to row: horizontal and pass modes
        a = np.zeros((h, w), np.int64)
        for r in range(h):
            n = int(rng.integers(1, max(2, w // 3)))
            s = int(rng.integers(0, max(1, w - n)))
            a[r, s:s + n] = 1
    elif kind == "blank":
        a = np.zeros((h, w), np.int64)
    elif kind == "black":
        a = np.ones((h, w), np.int64)
    else:
        raise ValueError(kind)
    return np.asarray(a, dtype=np.int64)[:, :, None]


def fax(c, name, w, h, kind, pic="text", photometric=0, witnesses=None, why="", **kw):
    options = dict(KINDS[kind])
    options.update(kw)
    samples = pic[:, :, None] if isinstance(pic, np.ndarray) else picture(pic, w, h, name)
    c.img(name, w, h, scene=samples, bits=1, photometric=photometric, witnesses=witnesses, why=why, **options)


def register(c):
    widths(c)
    pictures(c)
    polarity_and_bit_order(c)
    options(c)
    layouts(c)
    wide(c)
    all_runs(c)
    pages(c)


def widths(c):
    """Widths either side of the byte and the make-up code boundaries, nine rows in strips of four."""
    i = 0
    for w in (1, 7, 8, 9, 31, 32, 33, 63, 64, 65, 100, 1728, 2000):
        for kind in KINDS:
            pic = "noise" if w < 40 else "blocks" if w >= 1000 else "text"
            fax(c, f"fax-{kind}-w{w}", w, 9, kind, pic, rps=4, order=order_of(i))
            i += 1


def pictures(c):
    for pic in PICTURES:
        for kind in KINDS:
            fax(c, f"fax-{kind}-{pic}", 130, 40, kind, pic, rps=16)


def polarity_and_bit_order(c):
    """PhotometricInterpretation 0 and 1 and FillOrder 1 and 2 for every kind of data. Black runs are 1
    bits whatever the photometric, as libtiff has it."""
    i = 0
    for kind in ("rle", "g3", "g3-2d", "g4"):
        for photometric in (0, 1):
            for fill in (1, 2):
                fax(c, f"fax-{kind}-photo{photometric}-fill{fill}", 100, 24, kind, "text", photometric,
                    fill_order=fill, order=order_of(i))
                i += 1


def options(c):
    fax(c, "fax-g3-fill-bits", 100, 24, "g3", "text", g3_fill=True)
    fax(c, "fax-g3-2d-fill-bits", 100, 24, "g3-2d", "text", g3_fill=True)
    fax(c, "fax-g3-fill-bits-fill2", 100, 24, "g3", "text", g3_fill=True, fill_order=2)
    for k in (1, 2, 8):
        fax(c, f"fax-g3-2d-k{k}", 100, 24, "g3-2d", "jumps", g3_k=k)
    fax(c, "fax-g3-no-rtc", 100, 24, "g3", "text", g3_rtc=False)
    fax(c, "fax-g3-2d-no-rtc", 100, 24, "g3-2d", "text", g3_rtc=False)
    fax(c, "fax-g4-no-eofb", 100, 24, "g4", "text", g4_eofb=False)
    fax(c, "fax-g4-no-eofb-strips", 100, 24, "g4", "text", g4_eofb=False, rps=5)
    fax(c, "fax-g3-2d-one-row", 100, 1, "g3-2d", "text")
    fax(c, "fax-g4-one-row", 100, 1, "g4", "text")
    fax(c, "fax-g4-one-pixel", 1, 1, "g4", "black")


def layouts(c):
    for kind in ("rle", "g3", "g3-2d", "g4"):
        fax(c, f"fax-{kind}-rows-per-strip-1", 90, 12, kind, "text", rps=1)
        fax(c, f"fax-{kind}-rows-per-strip-3", 90, 12, kind, "slopes", rps=3)
        fax(c, f"fax-{kind}-padded-last-strip", 90, 11, kind, "text", rps=4, pad_last=True)
        fax(c, f"fax-{kind}-tiles-32x32", 90, 50, kind, "text", tile=(32, 32))
        fax(c, f"fax-{kind}-tiles-16x48", 90, 50, kind, "blocks", tile=(16, 48), fill_order=2, order=">")
        fax(c, f"fax-{kind}-tile-bigger-than-image", 50, 30, kind, "text", tile=(64, 64))


def wide(c):
    """Runs of more than 2560 pixels take several make-up codes."""
    for w in (2560, 2561, 2623, 2624, 5000, 6000):
        for kind in ("rle", "g3", "g4"):
            fax(c, f"fax-{kind}-w{w}", w, 6, kind, "blocks" if w > 3000 else "text")
    fax(c, "fax-g4-all-white-5000", 5000, 4, "g4", "blank")
    fax(c, "fax-g4-all-black-5000", 5000, 4, "g4", "black")


def all_runs(c):
    """Pictures with a run of every length from 0 to 2560, white in one and black in the other, so
    that every code of both tables is read. Two-dimensional data has a blank row between the rows, so
    that every run is coded by itself (horizontal mode) and not as a shift of the row above."""
    width = 2600
    for colour in ("white", "black"):
        for kind in KINDS:
            blank = kind in ("g3-2d", "g4")
            rows = 2561 * (2 if blank else 1)
            a = np.zeros((rows, width), np.int64)
            for n in range(2561):
                r = 2 * n if blank else n
                if colour == "white":  # n white, then black
                    a[r, n:] = 1
                else:  # n black, then white
                    a[r, :n] = 1
            fax(c, f"fax-{kind}-every-{colour}-run", width, rows, kind, a, photometric=0)


def glyph_page(w, h, name):
    """Lines of words of random glyphs, as dense as a typed page."""
    rng = rng_for(f"fax-page/{name}")
    a = np.zeros((h, w), np.int64)
    y = 80
    while y + 40 < h:
        x = 100
        while x + 60 < w - 100:
            for _ in range(int(rng.integers(3, 9))):
                glyph = (rng.random((16, 8)) < 0.45).astype(np.int64)
                a[y:y + 16, x:x + 8] = glyph
                x += 12
            x += 24
        y += 40
    return a[:, :, None]


def pages(c):
    for kind in ("g4", "g3-2d"):
        name = f"fax-{kind}-page-1728x1100"
        c.img(name, 1728, 1100, scene=glyph_page(1728, 1100, name), bits=1, photometric=0, rps=275,
              **KINDS[kind])
