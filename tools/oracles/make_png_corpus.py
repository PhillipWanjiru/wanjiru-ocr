#!/usr/bin/env python3
"""The PNG corpus for crates/wanjiru-codecs/src/png.rs, with ground truth that does not come from a decoder.

Every image starts as known samples (colour type, bit depth, values). This file encodes them to PNG with its
own writer (all five colour types, all depths, all five row filters, Adam7, multi-chunk IDAT, ancillary
chunks) and computes what a decoder must return with numpy, from the samples and the conversion rules in the
header of png.rs. Nothing here reads a PNG to decide what is expected.

Pillow and ImageMagick are then used only to check the *files*: `--verify` decodes each with Pillow and
compares its raw samples with the ground truth (exact for 8 bits and below, high byte for 16-bit), and
decodes each with ImageMagick to report how far its composited 8-bit output is from ours. The colour keys of
truecolour files are also checked against libpng itself, through OpenCV.

Writes crates/wanjiru-codecs/tests/corpora/png/{*.png, manifest.tsv}.

Usage: make_png_corpus.py [--check] [--verify]
"""
import hashlib
import io
import os
import struct
import subprocess
import sys
import tempfile
import zlib

import numpy as np

MASK = (1 << 64) - 1
HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "..", "crates", "wanjiru-codecs", "tests", "corpora", "png")

CHANNELS = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}
DEPTHS = {0: (1, 2, 4, 8, 16), 2: (8, 16), 3: (1, 2, 4, 8), 4: (8, 16), 6: (8, 16)}
ADAM7 = [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)]


class SplitMix64:
    def __init__(self, seed):
        self.state = seed & MASK

    def next(self):
        self.state = (self.state + 0x9E3779B97F4A7C15) & MASK
        z = self.state
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & MASK
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & MASK
        return z ^ (z >> 31)

    def below(self, n):
        return self.next() % n


# ------------------------------------------------------------------ ground-truth samples
def make_samples(w, h, channels, maxval, seed):
    """Samples with structure (gradients, edges, runs) and noise, shape (h, w, channels), values 0..maxval."""
    rng = SplitMix64(seed)
    ys, xs = np.mgrid[0:h, 0:w]
    out = np.zeros((h, w, channels), dtype=np.int64)
    for c in range(channels):
        a, b = 1 + rng.below(7), 1 + rng.below(5)
        base = (xs * a + ys * b + c * 37) % (maxval + 1)
        noise = np.array([[rng.below(5) for _ in range(w)] for _ in range(h)])
        plane = (base + noise) % (maxval + 1)
        # a flat block and a stripe, so that Up and Sub have runs to find
        if w > 6 and h > 6:
            plane[h // 4 : h // 2, w // 4 : w // 2] = rng.below(maxval + 1)
            plane[:, w // 8] = maxval
        out[:, :, c] = plane
    return out


def pack_row(values, depth):
    """Pack one row of samples (flat list) into bytes, most significant bit first."""
    if depth == 8:
        return bytes(values)
    if depth == 16:
        return b"".join(struct.pack(">H", v) for v in values)
    per_byte = 8 // depth
    out = bytearray()
    for i in range(0, len(values), per_byte):
        byte = 0
        for k in range(per_byte):
            v = values[i + k] if i + k < len(values) else 0
            byte |= v << (8 - depth * (k + 1))
        out.append(byte)
    return bytes(out)


# ------------------------------------------------------------------ row filters
def paeth(a, b, c):
    p = a + b - c
    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    return b if pb <= pc else c


def filter_row(ftype, cur, prev, unit):
    out = bytearray(len(cur))
    for i, x in enumerate(cur):
        a = cur[i - unit] if i >= unit else 0
        b = prev[i]
        c = prev[i - unit] if i >= unit else 0
        pred = (0, a, b, (a + b) // 2, paeth(a, b, c))[ftype]
        out[i] = (x - pred) & 255
    return bytes(out)


def filtered(rows, unit, strategy, rng):
    """The raw (filtered) image data for rows of packed bytes."""
    out = bytearray()
    prev = bytes(len(rows[0]))
    for y, row in enumerate(rows):
        if strategy == "mixed":
            ftype = rng.below(5)
        elif strategy == "adaptive":  # the filter with the smallest sum of absolute values, as encoders do
            cands = [filter_row(t, row, prev, unit) for t in range(5)]
            ftype = min(range(5), key=lambda t: sum(v if v < 128 else 256 - v for v in cands[t]))
        else:
            ftype = ("none", "sub", "up", "avg", "paeth").index(strategy)
        out.append(ftype)
        out += filter_row(ftype, row, prev, unit)
        prev = row
    return bytes(out)


# ------------------------------------------------------------------ the PNG writer
def chunk(kind, data):
    body = kind + data
    return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)


def raw_image_data(samples, depth, colour, interlace, strategy, seed):
    h, w, ch = samples.shape
    unit = max(1, ch * depth // 8)
    rng = SplitMix64(seed ^ 0xF117)
    if not interlace:
        rows = [pack_row(samples[y].reshape(-1).tolist(), depth) for y in range(h)]
        return filtered(rows, unit, strategy, rng)
    data = b""
    for x0, y0, dx, dy in ADAM7:
        sub = samples[y0::dy, x0::dx]
        if sub.shape[0] == 0 or sub.shape[1] == 0:
            continue
        rows = [pack_row(sub[y].reshape(-1).tolist(), depth) for y in range(sub.shape[0])]
        data += filtered(rows, unit, strategy, rng)
    return data


def exif_block(orientation, dpi, big):
    """A TIFF-structured EXIF block with IFD0 holding the orientation and/or the resolution (in inches)."""
    e = ">" if big else "<"
    tags = []
    if orientation is not None:
        tags.append((0x0112, 3, 1, struct.pack(e + "H", orientation) + b"\0\0"))
    if dpi is not None:
        tags.append((0x011A, 5, 1, ("heap", struct.pack(e + "II", dpi, 1))))
        tags.append((0x011B, 5, 1, ("heap", struct.pack(e + "II", dpi, 1))))
        tags.append((0x0128, 3, 1, struct.pack(e + "H", 2) + b"\0\0"))
    tags.sort(key=lambda t: t[0])
    heap_start = 8 + 2 + 12 * len(tags) + 4
    heap = b""
    entries = b""
    for tag, kind, count, value in tags:
        if isinstance(value, tuple):
            value, heap = struct.pack(e + "I", heap_start + len(heap)), heap + value[1]
        entries += struct.pack(e + "HHI", tag, kind, count) + value
    out = (b"MM\0*" if big else b"II*\0") + struct.pack(e + "I", 8) + struct.pack(e + "H", len(tags))
    return out + entries + struct.pack(e + "I", 0) + heap


def write_png(spec, samples):
    depth, colour = spec["depth"], spec["colour"]
    h, w, _ = samples.shape
    out = bytearray(b"\x89PNG\r\n\x1a\n")
    out += chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, depth, colour, 0, 0, spec.get("interlace", 0)))
    for kind, data in spec.get("before", []):
        out += chunk(kind, data)
    if spec.get("plte") is not None:
        out += chunk(b"PLTE", bytes(v for rgb in spec["plte"] for v in rgb))
    if spec.get("trns") is not None:
        out += chunk(b"tRNS", spec["trns"])
    for kind, data in spec.get("after_plte", []):
        out += chunk(kind, data)
    raw = raw_image_data(samples, depth, colour, spec.get("interlace", 0), spec.get("filt", "adaptive"), spec["seed"])
    stream = zlib.compress(raw, spec.get("level", 6)) + spec.get("idat_tail", b"")
    split = spec.get("split", 0)
    pos = 0
    first = True
    while pos < len(stream) or first:
        n = split if split else len(stream)
        piece = stream[pos : pos + n]
        out += chunk(b"IDAT", piece)
        if spec.get("empty_idat") and not first:
            out += chunk(b"IDAT", b"")
        pos += n
        first = False
        if not split:
            break
    for kind, data in spec.get("after", []):
        out += chunk(kind, data)
    if not spec.get("omit_iend"):
        out += chunk(b"IEND", b"")
    out += spec.get("garbage", b"")
    return bytes(out)


# ------------------------------------------------------------------ what a decoder must return
def over_white(c, a):
    return (c * a + 255 * (255 - a) + 127) // 255


def narrow(v, depth):
    v = v.astype(np.int64)
    if depth == 16:
        return (v * 255 + 32767) // 65535
    if depth == 8:
        return v
    return v * (255 // ((1 << depth) - 1))


def expected(spec, samples):
    """(kind, 8-bit array) a decoder must produce for these samples."""
    depth, colour = spec["depth"], spec["colour"]
    trns = spec.get("trns")
    s = samples
    mask = 0xFFFF if depth == 16 else (1 << depth) - 1
    if colour == 0:
        out = narrow(s[:, :, 0], depth)
        if trns is not None:
            key = struct.unpack(">H", trns)[0] & mask
            out = np.where(s[:, :, 0] == key, 255, out)
        return "grey", out
    if colour == 4:
        g, a = narrow(s[:, :, 0], depth), narrow(s[:, :, 1], depth)
        return "grey", over_white(g, a)
    if colour == 2:
        out = narrow(s, depth)
        if trns is not None:
            key = [v & mask for v in struct.unpack(">HHH", trns)]
            hit = np.all(s == np.array(key), axis=2)
            out = np.where(hit[:, :, None], 255, out)
        return "rgb", out
    if colour == 6:
        a = narrow(s[:, :, 3], depth)
        return "rgb", over_white(narrow(s[:, :, :3], depth), a[:, :, None])
    palette = [list(c) for c in spec["plte"]][: 1 << depth]  # entries beyond the depth are dropped
    alphas = list(trns) if trns is not None else []
    table = []
    for i, (r, g, b) in enumerate(palette):
        a = alphas[i] if i < len(alphas) else 255
        table.append([over_white(r, a), over_white(g, a), over_white(b, a)])
    table = np.array(table)
    rgb = table[s[:, :, 0]]
    if all(c[0] == c[1] == c[2] for c in table.tolist()):
        return "grey", rgb[:, :, 0]
    return "rgb", rgb


# ------------------------------------------------------------------ the corpus
def specs():
    out = []
    n = 0
    strategies = ["none", "sub", "up", "avg", "paeth", "mixed", "adaptive"]

    def add(**kw):
        nonlocal n
        n += 1
        # The samples of a case come from its name, not from its position: adding a case must not change the
        # bytes of any other. (The first family below still uses the counter n for its filters and palettes;
        # nothing is ever inserted before it.)
        kw.setdefault("seed", 1000 + int.from_bytes(hashlib.sha256(kw["name"].encode()).digest()[:4], "big"))
        out.append(kw)

    # Every colour type and depth, interlaced or not, at three sizes, cycling through the filters.
    for colour in (0, 2, 3, 4, 6):
        for depth in DEPTHS[colour]:
            for interlace in (0, 1):
                for size in ((1, 1), (7, 5), (33, 17)):
                    strategy = strategies[n % len(strategies)]
                    spec = dict(
                        name=f"t{colour}-d{depth}-i{interlace}-{size[0]}x{size[1]}",
                        w=size[0], h=size[1], depth=depth, colour=colour, interlace=interlace, filt=strategy,
                        level=(1, 6, 9)[n % 3], split=(0, 0, 23)[n % 3],
                    )
                    if colour == 3:
                        entries = 1 << depth
                        rng = SplitMix64(n)
                        spec["plte"] = [(rng.below(256), rng.below(256), rng.below(256)) for _ in range(entries)]
                    add(**spec)
    # One filter at a time on a larger image, so that each filter sees real rows.
    for strategy in strategies:
        for colour, depth in ((0, 8), (2, 8), (6, 8), (2, 16), (0, 1)):
            add(name=f"filter-{strategy}-t{colour}-d{depth}", w=61, h=43, depth=depth, colour=colour, filt=strategy)
    for strategy in ("sub", "paeth", "adaptive"):
        add(name=f"filter-{strategy}-interlaced", w=61, h=43, depth=8, colour=2, interlace=1, filt=strategy)
    # Transparency.
    for depth in (1, 2, 4, 8, 16):
        for interlace in (0, 1):
            key = (1 << depth) // 2 if depth < 16 else 0x8000
            add(name=f"trns-grey-d{depth}-i{interlace}", w=19, h=11, depth=depth, colour=0, interlace=interlace,
                trns=struct.pack(">H", key), keyed=True)
    for depth in (8, 16):
        add(name=f"trns-rgb-d{depth}", w=19, h=11, depth=depth, colour=2, trns=struct.pack(">HHH", 5, 5, 5), keyed=True)
    for depth in (1, 2, 4, 8):
        entries = 1 << depth
        rng = SplitMix64(900 + depth)
        plte = [(rng.below(256), rng.below(256), rng.below(256)) for _ in range(entries)]
        alphas = bytes(rng.below(256) for _ in range(max(1, entries // 2)))
        add(name=f"trns-palette-d{depth}", w=29, h=13, depth=depth, colour=3, plte=plte, trns=alphas)
        add(name=f"trns-palette-all-d{depth}", w=29, h=13, depth=depth, colour=3, plte=plte,
            trns=bytes(rng.below(256) for _ in range(entries)))
    # tRNS values with bits above the sample depth: libpng uses the low bits, and so does the decoder.
    add(name="trns-grey-d8-highbits", w=19, h=11, depth=8, colour=0, trns=struct.pack(">H", 0x0105), keyed=True)
    add(name="trns-grey-d4-highbits", w=19, h=11, depth=4, colour=0, trns=struct.pack(">H", 0x00F5), keyed=True)
    add(name="trns-rgb-d8-highbits", w=19, h=11, depth=8, colour=2, trns=struct.pack(">HHH", 0x1205, 0x3407, 0x5609), keyed=True)
    # tRNS where it is not allowed is ignored with a warning.
    add(name="trns-on-rgba", w=19, h=11, depth=8, colour=6, trns=bytes(6), warn=["png.trns-ignored"])
    add(name="trns-on-grey-alpha", w=19, h=11, depth=8, colour=4, trns=bytes(2), warn=["png.trns-ignored"])
    # A palette longer than the depth allows is cut to what the indices can name (as libpng does).
    add(name="palette-too-long-d2", w=23, h=9, depth=2, colour=3, index_max=3, warn=["png.palette-too-long"],
        plte=[(0, 0, 0), (85, 85, 85), (170, 170, 170), (255, 255, 255), (255, 0, 0), (0, 255, 0), (0, 0, 255), (9, 8, 7)])
    # Palettes that are grey, short, and full.
    for depth in (1, 2, 4, 8):
        entries = 1 << depth
        add(name=f"palette-grey-d{depth}", w=23, h=9, depth=depth, colour=3,
            plte=[(v * 255 // (entries - 1),) * 3 for v in range(entries)])
        add(name=f"palette-short-d{depth}", w=23, h=9, depth=depth, colour=3, short=True,
            plte=[(v * 37 % 256, v * 91 % 256, v * 13 % 256) for v in range(max(2, entries // 2))])
    # 16-bit extremes: all samples at 0, at 0xFFFF, and values that round differently from a shift.
    add(name="extremes-grey16", w=5, h=5, depth=16, colour=0, fixed=[0, 1, 127, 128, 255, 256, 257, 32767, 32768, 65534, 65535])
    add(name="extremes-rgba16", w=5, h=5, depth=16, colour=6, fixed=[0, 1, 127, 128, 255, 256, 257, 32767, 32768, 65534, 65535])
    add(name="extremes-ga8", w=5, h=5, depth=8, colour=4, fixed=[0, 1, 2, 126, 127, 128, 253, 254, 255])
    # Chunk structure.
    base = dict(w=25, h=15, depth=8, colour=2)
    add(name="idat-split-1", split=1, w=9, h=5, depth=8, colour=2)
    add(name="idat-split-7-empty", split=7, empty_idat=True, **base)
    add(name="ancillary-assorted", **base,
        before=[(b"gAMA", struct.pack(">I", 45455)), (b"cHRM", bytes(32)), (b"sRGB", b"\0"), (b"sBIT", b"\x08\x08\x08"),
                (b"tEXt", b"Comment\0hello"), (b"zTXt", b"Title\0\0" + zlib.compress(b"x" * 50)), (b"bKGD", b"\0\xff\0\xff\0\xff"),
                (b"prVt", b"private ancillary")],
        after=[(b"tIME", bytes(7)), (b"tEXt", b"After\0data")])
    add(name="suggested-palette-in-rgb", plte=[(1, 2, 3), (4, 5, 6)], **base)
    add(name="phys-300dpi", **base, before=[(b"pHYs", struct.pack(">IIB", 11811, 11811, 1))], dpi=(11811 * 0.0254, 11811 * 0.0254))
    add(name="phys-unit-unknown", **base, before=[(b"pHYs", struct.pack(">IIB", 100, 50, 0))])
    profile = bytes(SplitMix64(77).below(256) for _ in range(400))
    add(name="icc-profile", **base, before=[(b"iCCP", b"test profile\0\0" + zlib.compress(profile))], icc=profile)
    add(name="icc-bomb", **base, before=[(b"iCCP", b"bomb\0\0" + zlib.compress(bytes(20 << 20), 9))], warn=["png.icc-dropped"])
    add(name="ztxt-bomb", **base, before=[(b"zTXt", b"Title\0\0" + zlib.compress(bytes(20 << 20), 9))])
    add(name="extra-image-data", **base, idat_tail=b"junk after the zlib stream", warn=["png.extra-image-data"])
    add(name="icc-bad-method", **base, before=[(b"iCCP", b"profile\0\x01" + zlib.compress(profile))], warn=["png.icc-dropped"])
    add(name="icc-bad-stream", **base, before=[(b"iCCP", b"bad\0\0" + b"not zlib data")], warn=["png.icc-dropped"])
    for orientation in range(1, 9):
        for big in (False, True):
            if orientation in (2, 4, 5, 7) and big:
                continue
            add(name=f"exif-orientation-{orientation}-{'be' if big else 'le'}", **base,
                before=[(b"eXIf", exif_block(orientation, None, big))], orient=orientation)
    add(name="exif-after-idat", **base, after=[(b"eXIf", exif_block(6, 300, False))], orient=6, dpi=(300.0, 300.0))
    add(name="exif-and-phys-phys-wins", **base, before=[(b"eXIf", exif_block(3, 150, False)), (b"pHYs", struct.pack(">IIB", 11811, 11811, 1))],
        orient=3, dpi=(11811 * 0.0254, 11811 * 0.0254))
    add(name="exif-resolution-only", **base, before=[(b"eXIf", exif_block(None, 200, True))], dpi=(200.0, 200.0))
    add(name="exif-orientation-invalid", **base, before=[(b"eXIf", exif_block(9, None, False))], warn=["exif.orientation-invalid"])
    add(name="exif-unreadable", **base, before=[(b"eXIf", b"not exif at all")], warn=["exif.unreadable"])
    add(name="apng", **base,
        before=[(b"acTL", struct.pack(">II", 2, 0))], after=[(b"fcTL", bytes(26)), (b"fdAT", bytes(8))], warn=["png.animated"])
    add(name="no-iend", omit_iend=True, **base, warn=["png.missing-iend"])
    add(name="trailing-after-iend", garbage=b"\0" * 33, **base, warn=["png.trailing-data"])
    add(name="trailing-one-byte", garbage=b"\0", **base, warn=["png.trailing-data"])
    add(name="bad-ancillary-crc", **base, bad_crc=b"tEXt", before=[(b"tEXt", b"Comment\0damaged")], warn=[])
    add(name="bad-phys-crc", **base, bad_crc=b"pHYs", before=[(b"pHYs", struct.pack(">IIB", 11811, 11811, 1))],
        warn=["png.chunk-checksum"])
    # Realistic pages: a document-like image at several types.
    for colour, depth in ((0, 8), (2, 8), (3, 8), (6, 8), (0, 1), (4, 8), (2, 16)):
        add(name=f"page-t{colour}-d{depth}", w=157, h=211, depth=depth, colour=colour, filt="adaptive", level=9,
            **({"plte": [(i, i // 2, 255 - i) for i in range(256)]} if colour == 3 else {}))
    add(name="page-interlaced-rgb", w=157, h=211, depth=8, colour=2, interlace=1, filt="adaptive", level=9)
    add(name="wide-row", w=3000, h=3, depth=8, colour=2, filt="adaptive")
    add(name="tall-column", w=3, h=3000, depth=1, colour=0, filt="paeth")
    return out


def sample_array(spec):
    colour, depth = spec["colour"], spec["depth"]
    w, h = spec["w"], spec["h"]
    channels = CHANNELS[colour]
    maxval = (1 << depth) - 1
    if colour == 3:
        maxval = spec.get("index_max", len(spec["plte"]) - 1)
    s = make_samples(w, h, channels, maxval, spec["seed"])
    if spec.get("fixed"):
        vals = spec["fixed"]
        rng = SplitMix64(spec["seed"])
        s = np.array([[[vals[rng.below(len(vals))] for _ in range(channels)] for _ in range(w)] for _ in range(h)], dtype=np.int64)
    if spec.get("keyed"):
        # make sure the transparent key occurs, and occurs next to similar values
        key = struct.unpack(">" + "H" * (len(spec["trns"]) // 2), spec["trns"])
        mask = 0xFFFF if depth == 16 else (1 << depth) - 1
        for i in range(0, w * h, 3):
            for c in range(channels):
                s[i // w, i % w, c] = key[c] & mask
        # near misses: the key with one channel changed by one, so that a comparison of fewer channels
        # (or of the wrong bits) shows
        near = 0
        for i in range(1, w * h, 7):
            if i % 3 == 0:
                continue
            for c in range(channels):
                s[i // w, i % w, c] = key[c] & mask
            c = near % channels  # each channel in turn, so that a comparison that skips one shows
            s[i // w, i % w, c] = (s[i // w, i % w, c] + 1) & mask
            near += 1
    return s


def build():
    files = {}
    rows = []
    for spec in specs():
        samples = sample_array(spec)
        data = write_png(spec, samples)
        if spec.get("bad_crc"):
            kind = spec["bad_crc"]
            at = data.index(kind)
            length = struct.unpack(">I", data[at - 4 : at])[0]
            crc_at = at + 4 + length
            data = data[:crc_at] + bytes([data[crc_at] ^ 0xFF]) + data[crc_at + 1 :]
            if kind == b"pHYs":
                spec.pop("dpi", None)
        kind, out = expected(spec, samples)
        h, w = out.shape[:2]
        out = out.astype(np.uint8)
        sha = hashlib.sha256(out.tobytes()).hexdigest()
        icc = spec.get("icc")
        dpi = spec.get("dpi")
        rows.append([
            spec["name"], kind, str(w), str(h), sha,
            str(spec.get("orient") or 1),
            "-" if icc is None else f"{len(icc)}:{hashlib.sha256(icc).hexdigest()[:16]}",
            "-" if dpi is None else f"{dpi[0]!r}:{dpi[1]!r}",
            ",".join(spec.get("warn", [])) or "-",
        ])
        files[spec["name"] + ".png"] = data
    manifest = "".join("\t".join(r) + "\n" for r in rows)
    return files, manifest, specs()


def libpng_check(files, spec_list):
    """libpng, reached through OpenCV: does it make the same pixels transparent as the expected output?

    OpenCV passes tRNS to libpng for truecolour images and drops it for grey, so this covers the 8- and 16-bit
    RGB files with a colour key, among them the one whose key has bits above the sample depth: libpng warns
    "out-of-range samples" and then compares the low bits, which is what the decoder does. (The specification
    gives a key's range as 0 to 2^depth - 1, so such a key is malformed and has no normative answer.)
    """
    try:
        import cv2
    except ImportError:
        print("opencv is not installed: the libpng check of tRNS colour keys is skipped")
        return 0
    problems = checked = 0
    for spec in spec_list:
        if not (spec.get("keyed") and spec["colour"] == 2):
            continue
        mask = 0xFFFF if spec["depth"] == 16 else (1 << spec["depth"]) - 1
        key = np.array([k & mask for k in struct.unpack(">HHH", spec["trns"])])
        want = int((sample_array(spec) == key).all(axis=2).sum())
        image = cv2.imdecode(np.frombuffer(files[spec["name"] + ".png"], dtype=np.uint8), cv2.IMREAD_UNCHANGED)
        got = int((image[:, :, 3] == 0).sum()) if image is not None and image.ndim == 3 and image.shape[2] == 4 else -1
        checked += 1
        if got != want:
            problems += 1
            print(f"libpng makes {got} pixels transparent in {spec['name']}; the expected output has {want}")
    print(f"libpng (via OpenCV): {checked - problems} of {checked} colour-keyed RGB files make the expected pixels transparent")
    return problems


def verify(files, spec_list):
    """Check the files with Pillow (raw samples) and ImageMagick (composited output)."""
    from PIL import Image
    odd = {"no-iend", "bad-ancillary-crc", "bad-phys-crc", "icc-bad-stream", "icc-bad-method", "exif-unreadable", "ztxt-bomb", "icc-bomb"}
    # tRNS keys with bits above the sample depth: libpng masks them (and says so) and so does the decoder;
    # ImageMagick leaves those pixels opaque. The specification has no answer for them.
    imagemagick_unmasked = {"trns-grey-d8-highbits", "trns-grey-d4-highbits", "trns-rgb-d8-highbits"}
    problems = 0
    checked = 0
    for spec in spec_list:
        data = files[spec["name"] + ".png"]
        samples = sample_array(spec)
        depth, colour = spec["depth"], spec["colour"]
        try:
            im = Image.open(io.BytesIO(data))
            im.load()
        except Exception as e:  # Pillow is stricter about some of the deliberately odd files
            if spec["name"] not in odd:
                problems += 1
                print(f"Pillow cannot open {spec['name']}: {e}")
            continue
        got = np.array(im).astype(np.int64)
        want = samples[:, :, 0] if CHANNELS[colour] == 1 else samples
        if depth == 16 and colour != 0:
            want = want >> 8  # Pillow keeps the high byte
        if colour == 0 and 1 < depth < 8:
            want = want * (255 // ((1 << depth) - 1))  # Pillow scales 2 and 4-bit grey to 8 bits
        if depth == 16 and colour == 4:  # Pillow turns 16-bit grey with alpha into RGBA
            got = np.stack([got[:, :, 0], got[:, :, 3]], axis=2)
            want = samples >> 8
        checked += 1
        if not np.array_equal(got, want):
            problems += 1
            print(f"Pillow disagrees with the ground truth on {spec['name']} (mode {im.mode})")
    print(f"pillow: {checked - problems} of {checked} files decode to the ground-truth samples")
    problems += libpng_check(files, spec_list)
    # ImageMagick: how far is its composited output from the expected one?
    worst, exact, total = 0, 0, 0
    with tempfile.TemporaryDirectory() as tmp:
        for spec in spec_list:
            if spec["name"] in odd or spec["name"] in imagemagick_unmasked:
                continue
            path = os.path.join(tmp, "x.png")
            with open(path, "wb") as f:
                f.write(files[spec["name"] + ".png"])
            kind, want = expected(spec, sample_array(spec))
            h, w = want.shape[:2]
            channels = 1 if kind == "grey" else 3
            cmd = ["convert", path, "-background", "white", "-alpha", "remove", "-alpha", "off", "-depth", "8",
                   "gray:-" if channels == 1 else "rgb:-"]
            r = subprocess.run(cmd, capture_output=True)
            if r.returncode != 0 or len(r.stdout) != w * h * channels:
                print(f"imagemagick could not render {spec['name']}: {r.stderr[:80]!r}")
                continue
            got = np.frombuffer(r.stdout, dtype=np.uint8).reshape(want.shape).astype(np.int64)
            diff = int(np.abs(got - want.astype(np.int64)).max())
            total += 1
            exact += diff == 0
            worst = max(worst, diff)
            if diff > 1 and spec["depth"] < 16:
                print(f"imagemagick differs by {diff} on {spec['name']}")
    print(f"imagemagick: {exact} of {total} files identical to the expected output, largest difference {worst}")
    return problems


def main():
    files, manifest, spec_list = build()
    if "--check" in sys.argv:
        bad = False
        for name, content in list(files.items()) + [("manifest.tsv", manifest.encode())]:
            path = os.path.join(OUT, name)
            if not os.path.exists(path) or open(path, "rb").read() != (content if isinstance(content, bytes) else content.encode()):
                print(f"{name}: differs from the committed file")
                bad = True
        sys.exit(1 if bad else 0)
    if "--verify" in sys.argv:
        sys.exit(1 if verify(files, spec_list) else 0)
    os.makedirs(OUT, exist_ok=True)
    for stale in os.listdir(OUT):
        os.remove(os.path.join(OUT, stale))
    for name, content in files.items():
        with open(os.path.join(OUT, name), "wb") as f:
            f.write(content)
    with open(os.path.join(OUT, "manifest.tsv"), "w") as f:
        f.write(manifest)
    total = sum(len(c) for c in files.values())
    print(f"{len(files)} files, {total} bytes")


if __name__ == "__main__":
    main()
