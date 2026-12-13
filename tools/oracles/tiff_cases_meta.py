"""TIFF corpus, part 5: what describes the page and not the pixels (orientation, resolution, ICC
profile), tags that are none of our business, files of several frames, and directories that go wrong
after the one that was asked for."""
import struct

import numpy as np

import tiff_model as M
import tiffw as T
from tiff_cases_basic import COMPRESSIONS, colour_map, order_of
from tiff_cases_fax import KINDS, picture

SHORT, LONG, RATIONAL, ASCII, BYTE, UNDEFINED = T.SHORT, T.LONG, T.RATIONAL, T.ASCII, T.BYTE, T.UNDEFINED
X_RES, Y_RES, RES_UNIT = T.X_RESOLUTION, T.Y_RESOLUTION, T.RESOLUTION_UNIT


def resolution(x, y, unit=None):
    tags = {X_RES: (RATIONAL, [x]), Y_RES: (RATIONAL, [y])}
    if unit is not None:
        tags[RES_UNIT] = (SHORT, [unit])
    return tags


def register(c):
    orientation(c)
    densities(c)
    profiles(c)
    ignored_tags(c)
    frames(c)
    broken_chains(c)


# ---- orientation --------------------------------------------------------------------------------------------

def orientation(c):
    for v in range(1, 9):
        c.img(f"meta-orientation-{v}", 13, 9, orientation=v, extra={T.ORIENTATION: (SHORT, [v])},
              order=order_of(v))
    c.img("meta-orientation-long", 13, 9, orientation=6, extra={T.ORIENTATION: (LONG, [6])})
    for v in (0, 9, 255, 65535):
        c.img(f"meta-orientation-invalid-{v}", 13, 9, orientation=1, extra={T.ORIENTATION: (SHORT, [v])},
              warn=["tiff.orientation-invalid"], witnesses={"magick": "refuses"},
              why="libtiff refuses an Orientation outside 1 to 8; this crate warns and reads the pixels")
    c.img("meta-orientation-two-values", 13, 9, orientation=1, extra={T.ORIENTATION: (SHORT, [6, 6])},
          warn=["tiff.unreadable-tag"])
    c.img("meta-orientation-wrong-type", 13, 9, orientation=1,
          extra={T.ORIENTATION: (T.RATIONAL, [(6, 1)])}, warn=["tiff.unreadable-tag"])


# ---- resolution ------------------------------------------------------------------------------------------------

def densities(c):
    c.img("meta-dpi-inch", 13, 9, dpi=(300.0, 300.0), extra=resolution((300, 1), (300, 1), 2))
    c.img("meta-dpi-unit-missing", 13, 9, dpi=(150.0, 150.0), extra=resolution((150, 1), (150, 1)), order=">")
    c.img("meta-dpi-cm", 13, 9, dpi=(118.11 * 2.54, 118.11 * 2.54), extra=resolution((11811, 100), (11811, 100), 3))
    c.img("meta-dpi-aspect", 13, 9, dpi=(200.0, 100.0), extra=resolution((200, 1), (100, 1), 2))
    c.img("meta-dpi-fraction", 13, 9, dpi=(299.7, 299.7), extra=resolution((2997, 10), (2997, 10), 2))
    c.img("meta-dpi-unit-none", 13, 9, extra=resolution((300, 1), (300, 1), 1))
    c.img("meta-dpi-unit-other", 13, 9, extra=resolution((300, 1), (300, 1), 7), witnesses={"magick": "refuses"},
          why="libtiff refuses a ResolutionUnit outside 1 to 3; this crate takes it as no unit")
    c.img("meta-dpi-zero", 13, 9, extra=resolution((0, 1), (300, 1), 2))
    c.img("meta-dpi-x-only", 13, 9, extra={X_RES: (RATIONAL, [(300, 1)]), RES_UNIT: (SHORT, [2])})
    c.img("meta-dpi-zero-denominator", 13, 9, warn=["tiff.unreadable-tag"], extra=resolution((300, 0), (300, 1), 2))
    c.img("meta-dpi-every-frame-tag", 13, 9, dpi=(72.0, 72.0), orientation=3,
          extra={**resolution((72, 1), (72, 1), 2), T.ORIENTATION: (SHORT, [3])})


# ---- ICC profiles ------------------------------------------------------------------------------------------------

def profile_bytes(n, name):
    return bytes(M.rng_for(f"icc/{name}").integers(0, 256, size=n, dtype=np.uint8))


def profiles(c):
    for n in (128, 5000, 100_000):
        p = profile_bytes(n, str(n))
        c.img(f"meta-icc-{n}", 13, 9, icc=p, extra={T.ICC_PROFILE: (UNDEFINED, p)})
    p = profile_bytes(3, "tiny")
    c.img("meta-icc-3-bytes", 13, 9, icc=p, extra={T.ICC_PROFILE: (UNDEFINED, p)}, witnesses={"magick": "refuses"},
          why="ImageMagick cannot read a file whose ICC profile is shorter than four bytes")
    p = profile_bytes(300, "byte-type")
    c.img("meta-icc-byte-type", 13, 9, icc=p, extra={T.ICC_PROFILE: (BYTE, p)}, order=">")
    c.img("meta-icc-empty", 13, 9, extra={T.ICC_PROFILE: (UNDEFINED, b"")}, witnesses={"magick": "refuses"},
          why="libtiff refuses a tag with a count of 0")
    p = profile_bytes(400, "with-everything")
    c.img("meta-icc-dpi-orientation", 13, 9, icc=p, dpi=(96.0, 96.0), orientation=8,
          extra={T.ICC_PROFILE: (UNDEFINED, p), T.ORIENTATION: (SHORT, [8]), **resolution((96, 1), (96, 1), 2)})
    # A profile that lies outside the file costs a warning, not the picture.
    frame, expect, order = c.frame("meta-icc-outside-the-file", 13, 9, warn=["tiff.unreadable-tag"])
    frame.extra_entries.append((T.ICC_PROFILE, UNDEFINED, 5000, struct.pack("<I", 0x7FFFFF00)))
    c.add("meta-icc-outside-the-file", T.build([frame], order=order), [expect])


# ---- tags that are none of our business ------------------------------------------------------------------------------

def ignored_tags(c):
    extra = {
        254: (LONG, [2]),  # NewSubfileType: a page of a multi-page file
        270: (ASCII, b"a description that does not fit in four bytes\0"),  # ImageDescription
        271: (ASCII, b"Make\0"),
        272: (ASCII, b"Model\0"),
        280: (SHORT, [0]),  # MinSampleValue
        281: (SHORT, [255]),  # MaxSampleValue
        285: (ASCII, b"page one\0"),  # PageName
        286: (RATIONAL, [(0, 1)]), 287: (RATIONAL, [(0, 1)]),  # XPosition, YPosition
        297: (SHORT, [1, 3]),  # PageNumber
        305: (ASCII, b"wanjiru oracle\0"),  # Software
        306: (ASCII, b"2026:12:07 08:00:00\0"),  # DateTime
        315: (ASCII, b"the artist\0"),
        33432: (ASCII, b"Copyright\0"),
        700: (BYTE, b"<x:xmpmeta>" + b"x" * 200 + b"</x:xmpmeta>"),  # XMP
        33723: (UNDEFINED, b"IPTC" * 10),
        50000: (SHORT, [1, 2, 3]),  # a private tag
        50001: (LONG, [7]),
    }
    c.img("meta-exif-pointer-outside-the-file", 21, 9, extra={34665: (LONG, [0x7FFF0000])},
          witnesses={"magick": "skip"}, why="ImageMagick exits with an error status for an Exif directory that is not there, though it writes the picture")
    c.img("meta-ignored-tags", 21, 9, extra=extra, compression=5, rps=4)
    c.img("meta-ignored-tags-be", 21, 9, extra=extra, order=">", witnesses={"magick": "skip"},
          why="ImageMagick 6.9.12 crashes (heap corruption) on a big-endian IPTC tag of type UNDEFINED")
    # An unknown tag with a value outside the file is not read at all.
    frame, expect, order = c.frame("meta-ignored-tag-outside-the-file", 21, 9)
    frame.extra_entries.append((50002, LONG, 1_000_000, struct.pack("<I", 0x7FFFFF00)))
    c.add("meta-ignored-tag-outside-the-file", T.build([frame], order=order), [expect],
          witnesses={"magick": "skip"}, why="libtiff may refuse a directory entry that lies outside the file")


# ---- several frames ------------------------------------------------------------------------------------------------------

def frames(c):
    c.multi("frames-3-mixed", [
        dict(w=31, h=17, compression=5, rps=6),
        dict(w=20, h=40, spp=3, photometric=2, compression=8, rps=9, scene="noise"),
        dict(w=24, h=12, bits=4, photometric=3, colormap=colour_map("frames-3", 4, "colour16"), scene="noise"),
    ])
    c.multi("frames-3-mixed-be", [
        dict(w=31, h=17, bits=16, compression=8, predictor=2),
        dict(w=20, h=40, spp=4, photometric=2, extras=[2], compression=5),
        dict(w=9, h=9, bits=1, photometric=0, scene="noise"),
    ], order=">")
    c.multi("frames-orientation-per-frame", [
        dict(w=13, h=9, orientation=6, extra={T.ORIENTATION: (SHORT, [6])}),
        dict(w=9, h=13, orientation=3, extra={T.ORIENTATION: (SHORT, [3])}),
        dict(w=9, h=13),
    ])
    c.multi("frames-dpi-per-frame", [
        dict(w=13, h=9, dpi=(200.0, 200.0), extra=resolution((200, 1), (200, 1), 2)),
        dict(w=13, h=9, dpi=(100.0, 100.0), extra=resolution((100, 1), (100, 1), 2)),
        dict(w=13, h=9),
    ])
    pages = []
    for i in range(3):
        name = f"frames-fax-pages#{i}"
        pages.append(dict(w=120, h=60, scene=picture("text", 120, 60, name), bits=1, photometric=0,
                          rps=30, **KINDS["g4"]))
    c.multi("frames-fax-pages", pages)
    c.multi("frames-fax-mixed", [
        dict(w=64, h=30, scene=picture("blocks", 64, 30, "fm0"), bits=1, photometric=0, **KINDS["rle"]),
        dict(w=64, h=30, scene=picture("jumps", 64, 30, "fm1"), bits=1, photometric=0, **KINDS["g3-2d"]),
        dict(w=64, h=30, scene=picture("slopes", 64, 30, "fm2"), bits=1, photometric=1, fill_order=2,
              **KINDS["g4"]),
    ])
    c.multi("frames-sixteen", [dict(w=5 + i, h=4 + i, scene="noise", compression=COMPRESSIONS["packbits"])
                               for i in range(16)])
    c.multi("frames-two-tiled", [
        dict(w=50, h=37, tile=(16, 16), compression=5),
        dict(w=50, h=37, tile=(32, 32), spp=3, photometric=2, compression=8),
    ])


# ---- directories that go wrong after the one asked for -----------------------------------------------------------------

def build_with_links(c, name, parts, break_after, link=None, order="<", witnesses=None, why=""):
    """A file of `parts` frames whose chain is broken after frame `break_after`: the link of that
    frame points to `link` (a position, or "first" for the first directory, i.e. a loop)."""
    frames_, expects = [], []
    for i, part in enumerate(parts):
        f, x, _ = c.frame(name, order=order, index=i, **part)
        frames_.append(f)
        expects.append(x)
    reachable = frames_[:break_after + 1]
    for x in expects[:break_after + 1]:
        x.warn = sorted(set(x.warn) | {"tiff.damaged-chain"})
    data = T.build(frames_, order=order)
    if link == "first":
        link = struct.unpack_from(order + "I", data, 4)[0]
    frames_[break_after].next_override = link
    data = T.build(frames_, order=order)
    # Frames after the break cannot be reached: the file is what its reachable frames say.
    c.add(name, data, expects[:break_after + 1], witnesses, why)
    return reachable


def broken_chains(c):
    base = [dict(w=13, h=9), dict(w=11, h=7, compression=5), dict(w=9, h=5, spp=3, photometric=2)]
    refused = dict(witnesses={"magick": "refuses"},
                   why="libtiff, as ImageMagick uses it, walks the whole chain and refuses a damaged one; "
                       "this crate and Pillow read the frames that can be reached")
    build_with_links(c, "chain-link-outside-the-file", base[:1], 0, link=0x7FFFFF00, **refused)
    build_with_links(c, "chain-link-into-the-header", base[:1], 0, link=3, **refused)
    build_with_links(c, "chain-loop-to-first", base[:2], 1, link="first")
    build_with_links(c, "chain-loop-to-itself", base[:1], 0, link="first")
    build_with_links(c, "chain-broken-after-second", base, 1, link=0x7FFFFF00, order=">", **refused)
