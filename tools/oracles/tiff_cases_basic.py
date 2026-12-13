"""TIFF corpus, part 1: geometry, strips, compressions, bit depths, palettes, and layouts that real
writers produce (padded last strip, counts that are too large, directory before the data, ...)."""
import numpy as np

import tiffw as T
from tiff_model import rng_for

SHORT, LONG = T.SHORT, T.LONG
COMPRESSIONS = {"raw": 1, "packbits": 32773, "lzw": 5, "deflate": 8, "zip": 32946}


def order_of(i):
    """Alternate the byte order over a list of cases."""
    return "<" if i % 2 == 0 else ">"


def colour_map(name, bits, kind):
    """A ColorMap as a flat list (all reds, all greens, all blues) of 16-bit values.

    colour16/grey16: full 16-bit values; ramp16: a grey ramp; colour8/grey8: values below 256, which are
    taken as 8-bit values; near-grey: the same as grey16 but for low bytes; off-grey: one entry a step
    away from grey in the high byte."""
    rng = rng_for(f"cmap/{name}")
    n = 1 << bits
    if kind == "colour16":
        cm = rng.integers(0, 65536, size=(3, n))
        cm[:, 0] = [0x1234, 0xFEDC, 0x00FF]  # something above 255 whatever the draw, and a high byte != low byte
    elif kind == "grey16":
        v = rng.integers(0, 65536, size=n)
        v[0] = 0xABCD
        cm = np.stack([v, v, v])
    elif kind == "ramp16":
        v = (np.arange(n) * 65535 + (n - 1) // 2) // (n - 1)
        cm = np.stack([v, v, v])
    elif kind == "colour8":
        cm = rng.integers(0, 256, size=(3, n))
        cm[:, 0] = [0, 7, 255]
    elif kind == "grey8":
        v = (np.arange(n) * 255 + (n - 1) // 2) // (n - 1)
        cm = np.stack([v, v, v])
    elif kind == "near-grey":
        v = rng.integers(0, 65536, size=n)
        v[0] = 0xABCD
        low = rng.integers(0, 256, size=(3, n))
        cm = np.stack([(v & 0xFF00) | low[0], (v & 0xFF00) | low[1], (v & 0xFF00) | low[2]])
    elif kind == "off-grey":
        v = rng.integers(0, 65536, size=n)
        v[0] = 0xABCD
        cm = np.stack([v, v, v])
        cm[1, n - 1] = (v[n - 1] + 0x0100) & 0xFFFF  # one entry no longer grey
    else:
        raise ValueError(kind)
    return [int(x) for x in cm.reshape(-1)]


def register(c):
    geometry(c)
    strips(c)
    compressions(c)
    bit_depths(c)
    palettes(c)
    drops(c)
    layouts(c)


# ---- geometry -----------------------------------------------------------------------------------------

def geometry(c):
    for w, h in [(1, 1), (7, 1), (1, 7), (2, 3), (16, 16), (17, 13), (64, 48), (101, 75), (255, 3), (3, 255), (256, 2)]:
        c.img(f"geo-grey-{w}x{h}", w, h)
    for w, h in [(1, 1), (5, 3), (33, 17)]:
        c.img(f"geo-rgb-{w}x{h}", w, h, spp=3, photometric=2)


# ---- rows per strip -----------------------------------------------------------------------------------

def strips(c):
    """Strips of every kind of height, for every compression that works on bytes. The last strip is
    short unless the height divides evenly; RowsPerStrip may be larger than the image or missing."""
    cases = [("1", dict(rps=1)), ("3", dict(rps=3)), ("8", dict(rps=8)), ("29", dict(rps=29)),
             ("tag200", dict(rps=29, rps_tag=200)), ("omit", dict(rps=29, rps_tag="omit")),
             ("max", dict(rps=29, rps_tag=4294967295))]
    for cname in ("raw", "packbits", "lzw", "deflate"):
        for label, kw in cases:
            c.img(f"strip-{cname}-{label}", 37, 29, compression=COMPRESSIONS[cname], **kw)


# ---- compressions -------------------------------------------------------------------------------------

def compressions(c):
    """Every byte-oriented compression, grey and colour, both byte orders, three kinds of content."""
    i = 0
    for cname, code in COMPRESSIONS.items():
        for kind, kw in [("grey", dict()), ("white-is-zero", dict(photometric=0)),
                         ("rgb", dict(spp=3, photometric=2))]:
            order = order_of(i)
            i += 1
            c.img(f"cmp-{cname}-{kind}-{'le' if order == '<' else 'be'}", 41, 23, compression=code,
                  rps=7, order=order, **kw)
    # Content that exercises the coders: long runs, no runs, short runs, and sizes that fill the tables.
    for scene in ("flat", "noise", "stripes", "smooth"):
        c.img(f"cmp-packbits-{scene}", 90, 40, scene=scene, compression=32773, rps=16)
        c.img(f"cmp-lzw-big-{scene}", 150, 100, scene=scene, compression=5, rps=40)
        c.img(f"cmp-deflate-big-{scene}", 150, 100, scene=scene, compression=8, rps=40)
    c.img("cmp-lzw-flat-single-strip", 300, 200, scene="flat", compression=5)
    c.img("cmp-lzw-noise-rgb", 80, 60, scene="noise", spp=3, photometric=2, compression=5, rps=20)
    c.img("cmp-lzw-noise-be", 120, 40, scene="noise", compression=5, rps=40, order=">")
    for level in (0, 1, 9):
        c.img(f"cmp-deflate-level{level}-noise", 70, 30, scene="noise", compression=8, rps=10, level=level)
        c.img(f"cmp-deflate-level{level}-smooth", 70, 30, compression=32946, rps=10, level=level)


# ---- bit depths ---------------------------------------------------------------------------------------

def bit_depths(c):
    """Grey at 1, 2, 4, 8 and 16 bits, either polarity, four compressions, rows that do not end on a
    byte, strips of four rows with a short one last."""
    i = 0
    for bits in (1, 2, 4, 8, 16):
        for photometric in (0, 1):
            for cname in ("raw", "packbits", "lzw", "deflate"):
                order = order_of(i)
                i += 1
                scene = "noise" if (i % 3 == 0) else "smooth"
                c.img(f"bit{bits}-photo{photometric}-{cname}-{'le' if order == '<' else 'be'}", 19, 11,
                      scene=scene, bits=bits, photometric=photometric, compression=COMPRESSIONS[cname],
                      rps=4, order=order)
    for bits in (1, 2, 4, 8, 16):
        c.img(f"bit{bits}-noise", 64, 4, scene="noise", bits=bits, order=order_of(bits))


# ---- palettes -----------------------------------------------------------------------------------------

def palettes(c):
    i = 0
    for bits in (1, 2, 4, 8):
        for kind in ("colour16", "grey16", "ramp16", "colour8", "grey8"):
            for cname in ("raw", "lzw"):
                name = f"pal{bits}-{kind}-{cname}"
                eight = kind.endswith("8")
                witnesses = {"pillow": "differs"} if eight else {}
                why = "Pillow reads every ColorMap entry as a 16-bit value" if eight else ""
                c.img(name, 24, 20, scene="noise", bits=bits, photometric=3, compression=COMPRESSIONS[cname],
                      rps=6, order=order_of(i), colormap=colour_map(name, bits, kind),
                      witnesses=witnesses, why=why)
                i += 1
    for bits in (2, 8):
        for kind in ("near-grey", "off-grey"):
            name = f"pal{bits}-{kind}"
            c.img(name, 24, 20, scene="noise", bits=bits, photometric=3, rps=6,
                  colormap=colour_map(name, bits, kind))
    c.img("pal4-deflate", 24, 20, scene="noise", bits=4, photometric=3, compression=8,
          colormap=colour_map("pal4-deflate", 4, "colour16"))


# ---- tags that may be left out ---------------------------------------------------------------------------

def drops(c):
    c.img("drop-samples-per-pixel", 21, 9, drop=[T.SAMPLES_PER_PIXEL])
    c.img("drop-compression", 21, 9, drop=[T.COMPRESSION])
    c.img("drop-bits-per-sample-bilevel", 21, 9, bits=1, photometric=0, drop=[T.BITS_PER_SAMPLE])
    c.img("drop-rows-per-strip-lzw", 21, 9, compression=5, drop=[T.ROWS_PER_STRIP])


# ---- layouts real writers produce ---------------------------------------------------------------------------

def layouts(c):
    for cname in ("raw", "packbits", "lzw", "deflate"):
        code = COMPRESSIONS[cname]
        # The last strip is as tall as the others, with rows below the image.
        c.img(f"quirk-padded-last-strip-{cname}", 30, 29, compression=code, rps=8, pad_last=True,
              witnesses={"magick": "differs"} if cname == "deflate" else None,
              why="ImageMagick reads the rows of a padded last strip of Deflate data differently")
        # Strip byte counts that include bytes after the data.
        frame, expect, order = c.frame(f"quirk-count-larger-{cname}", 30, 29, compression=code, rps=8)
        frame.pad_pieces = 7
        frame.counts = [len(p) + 7 for p in frame.pieces]
        c.add(f"quirk-count-larger-{cname}", T.build([frame], order=order), [expect])
        # Strips stored in another order than they are listed, and listed offsets that share data.
        frame, expect, order = c.frame(f"quirk-strips-reversed-{cname}", 30, 29, compression=code, rps=8)
        frame.order = [3, 2, 1, 0]
        c.add(f"quirk-strips-reversed-{cname}", T.build([frame], order=order), [expect])
        frame, expect, order = c.frame(f"quirk-strips-shared-{cname}", 30, 29, scene="stripes", compression=code,
                                      rps=8)
        frame.same = {1: 0, 2: 0, 3: 0}
        # Strips 1 to 3 are those of strip 0: the picture repeats every row, so it is the same picture.
        c.add(f"quirk-strips-shared-{cname}", T.build([frame], order=order), [expect])
        # The directory before the data, as scanners write it.
        frame, expect, order = c.frame(f"quirk-directory-first-{cname}", 30, 29, compression=code, rps=8)
        frame.ifd_first = True
        c.add(f"quirk-directory-first-{cname}", T.build([frame], order=order), [expect])
    frame, expect, order = c.frame("quirk-no-byte-counts-raw", 30, 29, rps=8)
    frame.omit_counts = True
    c.add("quirk-no-byte-counts-raw", T.build([frame], order=order), [expect],
          witnesses={"magick": "refuses", "tifffile": "differs"},
          why="libtiff requires StripByteCounts; this crate works the sizes out from the rows for raw data")
    frame, expect, order = c.frame("quirk-no-byte-counts-one-strip", 30, 29)
    frame.omit_counts = True
    c.add("quirk-no-byte-counts-one-strip", T.build([frame], order=order), [expect])
    frame, expect, order = c.frame("quirk-short-offsets", 30, 9, compression=32773, rps=4)
    frame.offset_type = frame.count_type = SHORT
    c.add("quirk-short-offsets", T.build([frame], order=order), [expect])
    frame, expect, order = c.frame("quirk-junk-after-header", 30, 9, compression=5, rps=4)
    c.add("quirk-junk-after-header", T.build([frame], order=order, junk_before=b"JUNK" * 5), [expect])
    frame, expect, order = c.frame("quirk-bits-per-sample-once", 30, 9, spp=3, photometric=2, rps=4,
                                  extra={T.BITS_PER_SAMPLE: (SHORT, [8])})
    c.add("quirk-bits-per-sample-once", T.build([frame], order=order), [expect])
