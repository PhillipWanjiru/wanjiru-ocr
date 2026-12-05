#!/usr/bin/env python3
"""The JPEG corpus for crates/wanjiru-codecs/src/jpeg, with ground truth that no Rust code produced.

Two kinds of file:

* Files written here by jpegw.py (its own entropy encoder, any sampling factors, sequential or
  progressive with any scan script, restart intervals, odd tables and markers). What a decoder must
  return is computed by jpegw.py's model of libjpeg-turbo from the coefficients that were written:
  nothing reads a JPEG to decide what is expected.
* Files written by Pillow's encoder (libjpeg-turbo itself) over a grid of sizes, sampling modes,
  qualities and options. There the expected samples are Pillow's own decode of the file; that is the
  oracle the other files are held to as well.

`--verify` decodes every file with Pillow and OpenCV (two builds of libjpeg-turbo) and requires both
to equal the expected samples exactly. Metadata that Pillow reads (density, EXIF orientation, ICC
profile) is checked as well. A file can be declared to differ from libjpeg on purpose (block smoothing
of incomplete progressive files, which this decoder does not do); for those the difference of Pillow
and OpenCV is reported, not required to be zero. ImageMagick is the third witness, and it can switch
block smoothing off (`-define jpeg:block-smoothing=off`), so it is held to the expected samples on every
file it opens, including the ones that Pillow and OpenCV may differ on.

`--check` rebuilds every file written here and compares it byte for byte with the committed one; for
Pillow-encoded files it re-decodes the committed file instead, because encoder output changes with
the libjpeg-turbo version. Versions used for the committed files: Pillow 12.3.0 (libjpeg-turbo
3.1.4.1), OpenCV 5.0.0, numpy 2.5.3, scipy 1.18.1.

Writes crates/wanjiru-codecs/tests/corpora/jpeg/{*.jpg, manifest.tsv}. The manifest has, per file:
name, kind (grey or rgb), width, height, SHA-256 of the samples, EXIF orientation, ICC profile
(length:sha16), density (x:y in dpi), warnings (comma separated).

Usage: make_jpeg_corpus.py [--check] [--verify]
"""
import hashlib
import io
import os
import subprocess
import sys
import tempfile

import numpy as np

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import jpegw as J  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "..", "crates", "wanjiru-codecs", "tests", "corpora", "jpeg")

# Block smoothing (libjpeg) changes the output of progressive files whose low-frequency coefficients
# are incomplete; this decoder does not smooth. Files that provoke it are listed in SMOOTHED.
SMOOTHED = set()


# --------------------------------------------------------------------------------------- test scenes
def splitmix_array(seed, n):
    """The first n outputs of SplitMix64(seed), as a uint64 array."""
    with np.errstate(over="ignore"):
        z = np.uint64(seed & J.MASK) + np.arange(1, n + 1, dtype=np.uint64) * np.uint64(0x9E3779B97F4A7C15)
        z = (z ^ (z >> np.uint64(30))) * np.uint64(0xBF58476D1CE4E5B9)
        z = (z ^ (z >> np.uint64(27))) * np.uint64(0x94D049BB133111EB)
        return z ^ (z >> np.uint64(31))


def scene_plane(w, h, seed, detail=8, smooth=False):
    """One plane with structure (ramps with hard wraps, a flat patch, a stripe) and noise of amplitude `detail`."""
    ys, xs = np.mgrid[0:h, 0:w]
    a, b = 1 + seed % 5, 1 + (seed // 7) % 4
    if smooth:
        base = (xs * 120 // max(w, 1) + ys * 100 // max(h, 1)) % 256
    else:
        base = (xs * a + ys * b + seed % 97) % 256
    noise = (splitmix_array(seed, w * h) % np.uint64(max(detail, 1))).astype(np.int64).reshape(h, w) if detail else 0
    plane = base + noise
    if w > 6 and h > 6:
        plane[h // 4 : h // 2, w // 4 : w // 2] = (seed * 31) % 256  # a flat patch
        plane[:, w // 8] = 255 - (seed % 64)  # a stripe
    return (plane % 256).astype(np.uint8)


def scene_planes(w, h, n, name, **kw):
    s = J.seed_of(name)
    return [scene_plane(w, h, (s >> (8 * i)) % 100003 + i, **kw) for i in range(n)]


# ----------------------------------------------------------------------------------- expectations
def latched_tables(comps, quant, scans):
    """The quantisation table each component first meets in a scan (what a decoder uses)."""
    cur = {k: list(v) for k, v in quant.items()}
    latched = [None] * len(comps)
    for s in scans:
        if "quant" in s:
            tq, values, _ = s["quant"]
            cur[tq] = list(values)
        elif "comps" in s:
            for c in s["comps"]:
                if latched[c] is None:
                    latched[c] = list(cur[comps[c][3]])
    return [t if t is not None else list(quant[comps[i][3]]) for i, t in enumerate(latched)]


def progress(ncomps, scans, progressive):
    """Replays the scans as libjpeg's bookkeeping does: the lowest bit each coefficient has been
    carried to (-1 not yet) and whether the order of the scans was off. Returns (bits, bogus)."""
    bits = [[-1] * 64 for _ in range(ncomps)]
    bogus = False
    for s in scans:
        if "comps" not in s:
            continue
        # A sequential scan is read as a whole one whatever its header says (libjpeg warns and goes on).
        ss, se, ah, al = (s["ss"], s["se"], s["ah"], s["al"]) if progressive else (0, 63, 0, 0)
        for c in s["comps"]:
            if progressive and ss > 0 and bits[c][0] < 0:
                bogus = True
            for k in range(ss, se + 1):
                if progressive and ah != max(bits[c][k], 0):
                    bogus = True
                bits[c][k] = al
    return bits, bogus


def delivered(coefs, bits):
    """The coefficients as the scans leave them: each truncated to the bit it was carried to."""
    out = []
    for i, arr in enumerate(coefs):
        res = arr.copy()
        for k in range(64):
            p, nat = bits[i][k], J.ZIGZAG[k]
            col = arr[..., nat]
            if p < 0:
                res[..., nat] = 0
            elif p > 0:
                res[..., nat] = (col >> p) << p if k == 0 else np.sign(col) * ((np.abs(col) >> p) << p)
        out.append(res)
    return out


class Case:
    def __init__(self, name, data, pixels, kind, **meta):
        self.name, self.data, self.pixels, self.kind = name, data, pixels, kind
        self.orientation = meta.get("orientation", 1)
        self.icc = meta.get("icc")
        self.dpi = meta.get("dpi")
        self.warnings = meta.get("warn", [])
        # "equal"; "free": libjpeg differs on purpose, report only; "refuses": Pillow cannot open the file
        self.pillow = meta.get("pillow", "equal")
        self.check_meta = meta.get("check_meta", True)  # compare density, ICC and orientation with Pillow's reading
        self.encoder = meta.get("encoder", "own")  # "own" or "pillow"


CASES = []


def add(case):
    assert case.name not in {c.name for c in CASES}, case.name
    CASES.append(case)
    return case


def own(name, w, h, comps, scans, *, sof=0, space=None, planes=None, coefs=None, quant=None, scene=None,
        warn=(), orientation=1, icc=None, dpi=None, pillow="equal", check_meta=True, **enc):
    """A file written by jpegw. `comps`: [(id, h, v, tq)]. `scans`: see jpegw.encode."""
    geom = J.Geometry(w, h, comps)
    quant = quant or {0: J.STD_LUMA, 1: J.STD_CHROMA}
    space = space or ("grey" if len(comps) == 1 else "ycc")
    if coefs is None:
        planes = planes or scene_planes(w, h, len(comps), name, **(scene or {}))
        cp = J.component_planes(geom, planes)
        tables = latched_tables(comps, quant, scans)
        coefs = [J.forward_blocks(cp[i], tables[i], geom.pbw[i], geom.pbh[i]) for i in range(len(comps))]
    data = J.encode(geom, coefs, quant, [dict(s) for s in scans], sof_kind=sof, **enc)
    bits, bogus = progress(len(comps), scans, sof == 2)
    expect_warn = list(warn)
    if bogus:
        expect_warn.append("jpeg.bogus-progression")
    if any(b != 0 for row in bits for b in row):
        expect_warn.append("jpeg.incomplete-progression")
    final = delivered(coefs, bits)
    tables = latched_tables(comps, quant, scans)
    pixels = J.model_pixels(geom, final, [np.array(t) for t in tables], space)
    kind = "grey" if space == "grey" else "rgb"
    return add(Case(name, data, pixels, kind, orientation=orientation, icc=icc, dpi=dpi,
                    warn=sorted(set(expect_warn)), pillow=pillow, check_meta=check_meta))


def full_scan(n, dc=None, ac=None):
    """One interleaved baseline scan of all components."""
    return dict(comps=list(range(n)), ss=0, se=63, ah=0, al=0,
                dc=dc or [0] + [1] * (n - 1), ac=ac or [0] + [1] * (n - 1))


def separate_scans(n, dc=None, ac=None):
    dc = dc or [0] + [1] * (n - 1)
    ac = ac or [0] + [1] * (n - 1)
    return [dict(comps=[i], ss=0, se=63, ah=0, al=0, dc=[dc[i]], ac=[ac[i]]) for i in range(n)]


def prog_script(n, kind="libjpeg"):
    """Progressive scan scripts for 1 or 3 components. A one-component script is the three-component one
    restricted to the first component, except for the "libjpeg" kind, which has its own (jcparam.c)."""
    if n == 1 and kind != "libjpeg":
        out = []
        for s in prog_script(3, kind):
            if 0 in s["comps"]:
                t = dict(s, comps=[0])
                t.update({key: [0] for key in ("dc", "ac") if key in s})
                out.append(t)
        return out
    if n == 1:
        return [
            dict(comps=[0], ss=0, se=0, ah=0, al=1, dc=[0]),
            dict(comps=[0], ss=1, se=5, ah=0, al=2, ac=[0]),
            dict(comps=[0], ss=6, se=63, ah=0, al=2, ac=[0]),
            dict(comps=[0], ss=1, se=63, ah=2, al=1, ac=[0]),
            dict(comps=[0], ss=0, se=0, ah=1, al=0),
            dict(comps=[0], ss=1, se=63, ah=1, al=0, ac=[0]),
        ]
    if kind == "libjpeg":
        return [
            dict(comps=[0, 1, 2], ss=0, se=0, ah=0, al=1, dc=[0, 1, 1]),
            dict(comps=[0], ss=1, se=5, ah=0, al=2, ac=[0]),
            dict(comps=[2], ss=1, se=63, ah=0, al=1, ac=[1]),
            dict(comps=[1], ss=1, se=63, ah=0, al=1, ac=[1]),
            dict(comps=[0], ss=6, se=63, ah=0, al=2, ac=[0]),
            dict(comps=[0], ss=1, se=63, ah=2, al=1, ac=[0]),
            dict(comps=[0, 1, 2], ss=0, se=0, ah=1, al=0),
            dict(comps=[2], ss=1, se=63, ah=1, al=0, ac=[1]),
            dict(comps=[1], ss=1, se=63, ah=1, al=0, ac=[1]),
            dict(comps=[0], ss=1, se=63, ah=1, al=0, ac=[0]),
        ]
    if kind == "spectral":
        return [
            dict(comps=[0, 1, 2], ss=0, se=0, ah=0, al=0, dc=[0, 1, 1]),
            dict(comps=[0], ss=1, se=5, ah=0, al=0, ac=[0]),
            dict(comps=[0], ss=6, se=63, ah=0, al=0, ac=[0]),
            dict(comps=[1], ss=1, se=63, ah=0, al=0, ac=[1]),
            dict(comps=[2], ss=1, se=63, ah=0, al=0, ac=[1]),
        ]
    if kind == "dc-separate":
        return [
            dict(comps=[0], ss=0, se=0, ah=0, al=0, dc=[0]),
            dict(comps=[1], ss=0, se=0, ah=0, al=0, dc=[1]),
            dict(comps=[2], ss=0, se=0, ah=0, al=0, dc=[1]),
        ] + [dict(comps=[i], ss=1, se=63, ah=0, al=0, ac=[0 if i == 0 else 1]) for i in range(3)]
    if kind == "dc-successive":
        return [
            dict(comps=[0, 1, 2], ss=0, se=0, ah=0, al=2, dc=[0, 1, 1]),
            dict(comps=[0, 1, 2], ss=0, se=0, ah=2, al=1),
            dict(comps=[0, 1, 2], ss=0, se=0, ah=1, al=0),
        ] + [dict(comps=[i], ss=1, se=63, ah=0, al=0, ac=[0 if i == 0 else 1]) for i in range(3)]
    if kind == "ac-successive":
        s = [dict(comps=[0, 1, 2], ss=0, se=0, ah=0, al=0, dc=[0, 1, 1])]
        for i in range(3):
            t = 0 if i == 0 else 1
            s.append(dict(comps=[i], ss=1, se=63, ah=0, al=3, ac=[t]))
        for al in (2, 1, 0):
            for i in range(3):
                t = 0 if i == 0 else 1
                s.append(dict(comps=[i], ss=1, se=63, ah=al + 1, al=al, ac=[t]))
        return s
    raise ValueError(kind)


def ycc_sampling(name):
    return {
        "grey": [(1, 1, 1, 0)],
        "grey22": [(1, 2, 2, 0)],
        "s444": [(1, 1, 1, 0), (2, 1, 1, 1), (3, 1, 1, 1)],
        "s422": [(1, 2, 1, 0), (2, 1, 1, 1), (3, 1, 1, 1)],
        "s420": [(1, 2, 2, 0), (2, 1, 1, 1), (3, 1, 1, 1)],
        "s440": [(1, 1, 2, 0), (2, 1, 1, 1), (3, 1, 1, 1)],
        "s411": [(1, 4, 1, 0), (2, 1, 1, 1), (3, 1, 1, 1)],
        "s410": [(1, 4, 2, 0), (2, 1, 1, 1), (3, 1, 1, 1)],
        "s421": [(1, 2, 2, 0), (2, 1, 2, 1), (3, 1, 1, 1)],
        "slumadown": [(1, 1, 1, 0), (2, 2, 2, 1), (3, 2, 2, 1)],
        "s31": [(1, 3, 1, 0), (2, 1, 1, 1), (3, 1, 1, 1)],
        "s44": [(1, 4, 4, 0), (2, 1, 1, 1), (3, 1, 1, 1)],
        "s22x12": [(1, 2, 2, 0), (2, 2, 1, 1), (3, 1, 1, 1)],
    }[name]


# ------------------------------------------------------------------------------ more test material
def doc_plane(w, h, seed):
    """A page: pale paper, lines of dark word-like bars, a ruled line and a little noise (what the engine reads)."""
    plane = np.full((h, w), 245, dtype=np.int64)
    rng = J.SplitMix64(seed)
    line_h, gap, y = 9, 6, 8
    while y + line_h < h - 4:
        x = 8
        while x < w - 12:
            word = 4 + rng.below(30)
            if x + word >= w - 8:
                break
            for bx in range(x, x + word, 3):
                bar = 3 + rng.below(line_h - 3)
                plane[y + line_h - bar : y + line_h, bx : bx + 2] = 20 + rng.below(40)
            x += word + 5
        y += line_h + gap
    if h > 6 and w > 8:
        plane[h - 3, 4 : w - 4] = 90
    noise = (splitmix_array(seed ^ 0x5555, w * h) % np.uint64(5)).astype(np.int64).reshape(h, w)
    return np.clip(plane + noise - 2, 0, 255).astype(np.uint8)


def island_plane(w, h, seed):
    """Flat grey with one patch of strong noise: most blocks are empty, a few are full."""
    plane = np.full((h, w), 128, dtype=np.uint8)
    pw, ph = max(w // 5, 1), max(h // 5, 1)
    noise = (splitmix_array(seed, pw * ph) % np.uint64(256)).astype(np.uint8).reshape(ph, pw)
    plane[:ph, :pw] = noise
    return plane


def draws(name, tag, n):
    return splitmix_array(J.seed_of(f"{name}/{tag}"), n)


def random_coefs(geom, name, density_pm=1500, amp_bits=5, dc_amp=200, decay=(9, 10)):
    """Quantised coefficients drawn without floating point, shape (pbh, pbw, 64) in natural order.

    The chance (in ten-thousandths) that zigzag position k is non-zero is density_pm * decay**k; a
    non-zero one has 1 to amp_bits bits, each length half as likely as the one before; DC is uniform
    in +-dc_amp. Everything comes from SplitMix64 and integer arithmetic, so no library can change it.
    """
    out = []
    for i in range(len(geom.comps)):
        shape = (geom.pbh[i], geom.pbw[i])
        n = shape[0] * shape[1]
        c = np.zeros((n, 64), dtype=np.int64)
        c[:, 0] = (draws(name, f"dc{i}", n) % np.uint64(2 * dc_amp + 1)).astype(np.int64) - dc_amp
        for k in range(1, 64):
            threshold = density_pm * decay[0] ** k // decay[1] ** k
            hit = (draws(name, f"hit{i}.{k}", n) % np.uint64(10000)) < np.uint64(threshold)
            r = draws(name, f"mag{i}.{k}", n)
            bits = np.ones(n, dtype=np.int64)
            for j in range(1, amp_bits):
                bits += ((r >> np.uint64(48)) < np.uint64(65536 >> j)).astype(np.int64)
            low = (r & np.uint64(0xFFFFFF)).astype(np.int64) % np.left_shift(1, bits - 1)
            mag = np.left_shift(1, bits - 1) + low
            sign = np.where(((r >> np.uint64(40)) & np.uint64(1)) == 1, 1, -1)
            c[:, J.ZIGZAG[k]] = np.where(hit, sign * mag, 0)
        out.append(c.astype(np.int32).reshape(shape + (64,)))
    return out


Q_FLAT = {0: [2] * 64, 1: [3] * 64}
Q_ONES = {0: [1] * 64, 1: [1] * 64}


def rnd(name, w, h, comps, scans, seed=None, **kw):
    geom = J.Geometry(w, h, comps)
    opts = {k: kw.pop(k) for k in ("density_pm", "amp_bits", "dc_amp", "decay") if k in kw}
    coefs = random_coefs(geom, seed or name, **opts)
    return own(name, w, h, comps, scans, coefs=coefs, **kw)


def rnd_no_ones(name, w, h, comps, scans, seed=None, **kw):
    """Like rnd, with no AC coefficient of +-1. For scans that refine a bit a decoder holds already: a writer
    takes a +-1 for new at the last bit, a decoder that holds it from an earlier scan does not."""
    geom = J.Geometry(w, h, comps)
    opts = {k: kw.pop(k) for k in ("density_pm", "amp_bits", "dc_amp", "decay") if k in kw}
    coefs = random_coefs(geom, seed or name, **opts)
    for arr in coefs:
        ac = arr[..., 1:]
        ac[np.abs(ac) == 1] *= 2
    return own(name, w, h, comps, scans, coefs=coefs, **kw)


def remap(script, dc, ac):
    """The same script with other Huffman table numbers: dc and ac map old number -> new."""
    out = []
    for s in script:
        t = dict(s)
        if "dc" in s:
            t["dc"] = [dc[i] for i in s["dc"]]
        if "ac" in s:
            t["ac"] = [ac[i] for i in s["ac"]]
        out.append(t)
    return out


def blocks_in_mcu(comps):
    return sum(c[1] * c[2] for c in comps)


def with_ids(comps, ids):
    return [(ids[i], c[1], c[2], c[3]) for i, c in enumerate(comps)]


# JFIF as libjpeg writes it with no density given: aspect ratio 1:1, no unit. Cases that want a density say so.
JF = J.app0_jfif(units=0, xd=1, yd=1)


# ------------------------------------------------------------------------------------- the groups
def group_geometry():
    """Every sampling layout at sizes that fall on, inside and across block and MCU edges."""
    sizes = [(1, 1), (3, 2), (8, 8), (9, 17), (16, 16), (17, 31), (33, 18)]
    tiny = [(2, 2), (4, 4), (5, 5), (4, 9), (9, 4)]  # chroma at most 2 samples wide: no "fancy" upsampling
    for mode in ("grey", "grey22", "s444", "s422", "s420", "s440", "s411", "s410", "s421", "slumadown",
                 "s31", "s44", "s22x12"):
        comps = ycc_sampling(mode)
        extra = tiny if len(comps) == 3 and max(c[1] for c in comps) == 2 else []
        # A frame whose MCU would hold more than ten blocks can only be read one component at a time.
        scans = [full_scan(len(comps))] if blocks_in_mcu(comps) <= 10 else separate_scans(len(comps))
        for w, h in sizes + extra:
            own(f"geo-{mode}-{w}x{h}", w, h, comps, scans, pre=JF)


def group_restart():
    c420, c444, grey = ycc_sampling("s420"), ycc_sampling("s444"), ycc_sampling("grey")
    for n in (1, 2, 4, 7, 14, 15, 100, 65535):  # the image has 15 MCUs: 14 and 15 are the edge cases
        own(f"rst-420-i{n}", 70, 40, c420, [full_scan(3)], restart=n, pre=JF)
    own("rst-444-i4", 70, 40, c444, [full_scan(3)], restart=4, pre=JF)
    own("rst-grey-i1", 70, 40, grey, [full_scan(1)], restart=1)  # 45 blocks, 44 markers: the numbers wrap five times
    own("rst-grey-i5", 70, 40, grey, [full_scan(1)], restart=5)
    own("rst-sep-i3", 70, 40, c420, separate_scans(3), restart=3, pre=JF)
    own("rst-fill-i2", 70, 40, c420, [full_scan(3)], restart=2, fill=True, pre=JF)
    own("rst-dri-before-sof", 70, 40, c420, [dict(full_scan(3), restart=3)], pre=J.dri(3) + JF)
    own("rst-prog-i1", 70, 40, c420, prog_script(3), sof=2, restart=1, pre=JF)
    own("rst-prog-i3", 70, 40, c420, prog_script(3), sof=2, restart=3, pre=JF)
    own("rst-prog-grey-i2", 70, 40, grey, prog_script(1), sof=2, restart=2)
    own("rst-prog-ac-successive-i2", 70, 40, c444, prog_script(3, "ac-successive"), sof=2, restart=2, pre=JF)
    scans = prog_script(3)
    for i, s in enumerate(scans):
        s["restart"] = (0, 2, 5, 1)[i % 4]  # the interval changes from scan to scan, and is switched off
    own("rst-prog-varying", 70, 40, c420, scans, sof=2, restart=0, pre=JF)


def group_progressive():
    g = ycc_sampling("grey")
    for w, h in [(40, 24), (33, 18), (9, 17)]:
        own(f"prog-grey-{w}x{h}", w, h, g, prog_script(1), sof=2)
        for mode in ("s420", "s444", "s422", "s440"):
            own(f"prog-{mode}-{w}x{h}", w, h, ycc_sampling(mode), prog_script(3), sof=2, pre=JF)
    c420 = ycc_sampling("s420")
    for kind in ("spectral", "dc-separate", "dc-successive", "ac-successive"):
        own(f"prog-script-{kind}", 40, 24, c420, prog_script(3, kind), sof=2, pre=JF)
        own(f"prog-script-{kind}-grey", 40, 24, g, prog_script(1, kind), sof=2)
    for strategy in ("flat", "short", "skewed"):
        own(f"prog-upfront-{strategy}", 40, 24, c420, prog_script(3), sof=2, dht="upfront", strategy=strategy, pre=JF)
    own("prog-tables-mixed", 40, 24, c420, remap(prog_script(3), {0: 2, 1: 3}, {0: 3, 1: 2}), sof=2, pre=JF)
    # End-of-band runs: long ones, and ones that carry correction bits.
    own("prog-eobrun-flat", 64, 64, g, prog_script(1), sof=2, planes=[np.full((64, 64), 100, np.uint8)])
    flat = np.full((1600, 1600), 90, np.uint8)
    flat[:8, :] = scene_plane(1600, 8, 11)
    own("prog-eobrun-long", 1600, 1600, g, prog_script(1), sof=2, planes=[flat])  # a run longer than 0x7FFF blocks
    own("prog-island-ac-successive", 130, 130, g, prog_script(1, "ac-successive"), sof=2,
        planes=[island_plane(130, 130, 5)])
    own("prog-island-libjpeg", 130, 130, g, prog_script(1), sof=2, planes=[island_plane(130, 130, 6)])
    own("prog-noise-ac-successive", 100, 80, g, prog_script(1, "ac-successive"), sof=2,
        scene=dict(detail=200))  # many correction bits waiting behind each end-of-band run
    own("prog-noise-420", 96, 64, c420, prog_script(3, "ac-successive"), sof=2, scene=dict(detail=250), pre=JF)
    # Files that stop early. libjpeg smooths the blocks of these; this decoder does not, so Pillow is not held to them.
    base = prog_script(3)
    for n in (1, 4, 6, 9):
        own(f"prog-trunc-{n}", 40, 24, c420, base[:n], sof=2, pre=JF, pillow="free")
    ac9 = [dict(comps=[0, 1, 2], ss=0, se=0, ah=0, al=0, dc=[0, 1, 1])] + [
        dict(comps=[i], ss=1, se=9, ah=0, al=0, ac=[0 if i == 0 else 1]) for i in range(3)
    ]
    own("prog-trunc-ac9", 40, 24, c420, ac9, sof=2, pre=JF)  # the first nine AC are complete: libjpeg does not smooth
    own("prog-trunc-dc-only", 40, 24, c420, ac9[:1], sof=2, pre=JF, pillow="free")
    ac62 = [dict(comps=[0, 1, 2], ss=0, se=0, ah=0, al=0, dc=[0, 1, 1])] + [
        dict(comps=[i], ss=1, se=62, ah=0, al=0, ac=[0 if i == 0 else 1]) for i in range(3)
    ]
    own("prog-trunc-no-last-coefficient", 40, 24, c420, ac62, sof=2, pre=JF)  # all but coefficient 63
    own("prog-trunc-luma-only", 40, 24, c420, [dict(comps=[0], ss=0, se=0, ah=0, al=0, dc=[0])]
        + [dict(comps=[0], ss=1, se=63, ah=0, al=0, ac=[0])], sof=2, pre=JF, pillow="free")
    # Bands of one coefficient, the first and the last of them too.
    bands = [(1, 1), (2, 2), (3, 62), (63, 63)]
    singles = [dict(comps=[0, 1, 2], ss=0, se=0, ah=0, al=0, dc=[0, 1, 1])] + [
        dict(comps=[i], ss=lo, se=hi, ah=0, al=0, ac=[0 if i == 0 else 1]) for i in range(3) for lo, hi in bands
    ]
    own("prog-single-coefficient-bands", 40, 24, c420, singles, sof=2, pre=JF)
    # Refinements of bits that the scans before them carried already: the decoder reads the correction bits
    # and, as libjpeg does, leaves a bit that is set alone; the order is reported as bogus.
    again = [dict(comps=[0], ss=0, se=0, ah=0, al=0, dc=[0]),
             dict(comps=[0], ss=1, se=63, ah=0, al=0, ac=[0]),
             dict(comps=[0], ss=1, se=63, ah=1, al=0, ac=[0]),
             dict(comps=[0], ss=0, se=0, ah=1, al=0)]
    rnd_no_ones("prog-refine-after-complete", 41, 29, g, again, sof=2, quant=Q_ONES, amp_bits=3, density_pm=6000,
                decay=(99, 100), dc_amp=100)
    ac_first = [dict(comps=[i], ss=1, se=63, ah=0, al=0, ac=[0 if i == 0 else 1]) for i in range(3)]
    own("prog-ac-before-dc", 40, 24, c420, ac_first + [dict(comps=[0, 1, 2], ss=0, se=0, ah=0, al=0, dc=[0, 1, 1])],
        sof=2, pre=JF, warn=["jpeg.bogus-progression"])


def group_scans():
    c420, c444, c422 = ycc_sampling("s420"), ycc_sampling("s444"), ycc_sampling("s422")
    for w, h in [(33, 18), (17, 31)]:
        own(f"seq-sep-420-{w}x{h}", w, h, c420, separate_scans(3), pre=JF)
        own(f"seq-sep-444-{w}x{h}", w, h, c444, separate_scans(3), pre=JF)
    own("seq-sep-grey22", 33, 18, ycc_sampling("grey22"), separate_scans(1))
    pair = dict(comps=[1, 2], ss=0, se=63, ah=0, al=0, dc=[1, 1], ac=[1, 1])
    luma = dict(comps=[0], ss=0, se=63, ah=0, al=0, dc=[0], ac=[0])
    own("seq-y-then-cbcr-420", 33, 18, c420, [luma, pair], pre=JF)
    own("seq-cbcr-then-y-422", 33, 18, c422, [pair, luma], pre=JF)
    own("seq-y-cb-then-cr", 33, 18, c420, [dict(comps=[0, 1], ss=0, se=63, ah=0, al=0, dc=[0, 1], ac=[0, 1]),
                                           dict(comps=[2], ss=0, se=63, ah=0, al=0, dc=[1], ac=[1])], pre=JF)
    own("seq-cr-cb-y", 33, 18, c420, [dict(s, comps=[i], dc=[0 if i == 0 else 1], ac=[0 if i == 0 else 1])
                                      for s, i in zip([luma] * 3, (2, 1, 0))], pre=JF)
    own("seq-tables-2-3", 33, 18, c420, [full_scan(3, dc=[2, 3, 3], ac=[2, 3, 3])], pre=JF)
    own("seq-upfront-dht", 33, 18, c420, [full_scan(3)], dht="upfront", pre=JF)
    own("seq-sep-upfront-flat", 33, 18, c420, separate_scans(3), dht="upfront", strategy="flat", pre=JF)
    own("seq-missing-chroma", 33, 18, c420, [luma], pre=JF)  # chroma never sent: its coefficients are all zero
    own("seq-sof1", 33, 18, c420, [full_scan(3)], sof=1, pre=JF)


def group_quant():
    c420 = ycc_sampling("s420")
    own("q-16bit-sof1", 33, 18, c420, [full_scan(3)], sof=1, dqt_precision=1, pre=JF)
    big = {0: [200 + 7 * (k % 11) for k in range(64)], 1: [300 + 5 * (k % 13) for k in range(64)]}
    own("q-16bit-large", 33, 18, c420, [full_scan(3)], sof=1, dqt_precision=1, quant=big, pre=JF)
    own("q-split-dqt", 33, 18, c420, [full_scan(3)], dqt_split=True, pre=JF)
    own("q-ids-0-2-3", 33, 18, [(1, 2, 2, 0), (2, 1, 1, 2), (3, 1, 1, 3)], [full_scan(3)],
        quant={0: J.STD_LUMA, 2: J.STD_CHROMA, 3: [5 + k for k in range(64)]}, pre=JF)
    own("q-all-ones", 33, 18, c420, [full_scan(3)], quant=Q_ONES, pre=JF)
    own("q-all-255", 33, 18, c420, [full_scan(3)], quant={0: [255] * 64, 1: [255] * 64}, pre=JF)
    rough = [1 + int(x % np.uint64(255)) for x in draws("q-random", "t", 128)]
    own("q-random", 33, 18, c420, [full_scan(3)], quant={0: rough[:64], 1: rough[64:]}, pre=JF)
    three0 = [(1, 1, 1, 0), (2, 1, 1, 0), (3, 1, 1, 0)]
    changed = [200 - k for k in range(64)]
    seps = separate_scans(3, dc=[0, 0, 0], ac=[0, 0, 0])
    own("q-latch-seq", 24, 16, three0, [seps[0], {"quant": (0, changed, 0)}, seps[1], seps[2]], quant={0: J.STD_LUMA},
        pre=JF)
    own("q-redefined-before-scan", 24, 16, three0, [{"quant": (0, changed, 0)}, full_scan(3, dc=[0, 0, 0], ac=[0, 0, 0])],
        quant={0: J.STD_LUMA}, pre=JF)
    prog = prog_script(3, "dc-separate")
    steps = prog[:1] + [{"quant": (0, changed, 0)}] + prog[1:]
    own("q-latch-prog", 24, 16, three0, steps, sof=2, quant={0: J.STD_LUMA}, pre=JF)  # Y keeps the old table; Cb and Cr take the new


def group_colour():
    c444, c420 = ycc_sampling("s444"), ycc_sampling("s420")
    ids123, idsRGB = (1, 2, 3), (82, 71, 66)
    def a(t, **kw):
        return J.app14_adobe(t, **kw)

    own("cs-jfif-ids123", 24, 16, c444, [full_scan(3)], pre=JF, space="ycc")
    own("cs-jfif-idsRGB", 24, 16, with_ids(c444, idsRGB), [full_scan(3)], pre=JF, space="ycc")  # JFIF says YCbCr
    own("cs-adobe0", 24, 16, c444, [full_scan(3)], pre=a(0), space="rgb")
    own("cs-adobe1", 24, 16, c444, [full_scan(3)], pre=a(1), space="ycc")
    own("cs-adobe2", 24, 16, c444, [full_scan(3)], pre=a(2), space="ycc", warn=["jpeg.adobe-transform"])
    own("cs-adobe0-jfif", 24, 16, c444, [full_scan(3)], pre=JF + a(0), space="ycc")  # JFIF comes first in libjpeg's order
    own("cs-adobe0-idsRGB", 24, 16, with_ids(c444, idsRGB), [full_scan(3)], pre=a(0), space="rgb")
    own("cs-adobe1-idsRGB", 24, 16, with_ids(c444, idsRGB), [full_scan(3)], pre=a(1), space="ycc")  # Adobe beats the ids
    own("cs-adobe0-420", 33, 18, c420, [full_scan(3)], pre=a(0), space="rgb")  # RGB with subsampled planes
    own("cs-adobe-v101", 24, 16, c444, [full_scan(3)], pre=a(0, version=101, flags0=0x8000, flags1=1), space="rgb")
    own("cs-ids-RGB", 24, 16, with_ids(c444, idsRGB), [full_scan(3)], space="rgb")
    own("cs-ids-RGB-422", 33, 18, with_ids(ycc_sampling("s422"), idsRGB), [full_scan(3)], space="rgb")
    own("cs-ids-123", 24, 16, c444, [full_scan(3)], space="ycc")
    own("cs-ids-123-420", 33, 18, c420, [full_scan(3)], space="ycc")
    own("cs-ids-789", 24, 16, with_ids(c444, (7, 8, 9)), [full_scan(3)], space="ycc")
    own("cs-ids-012", 24, 16, with_ids(c444, (0, 1, 2)), [full_scan(3)], space="ycc")
    own("cs-ids-321", 24, 16, with_ids(c444, (3, 2, 1)), [full_scan(3)], space="ycc")
    own("cs-ids-GRB", 24, 16, with_ids(c444, (71, 82, 66)), [full_scan(3)], space="ycc")
    short_jfif = J.seg(0xE0, b"JFIF\0" + bytes([1, 1, 0, 0, 72]))  # too short to be JFIF
    own("cs-jfif-short-idsRGB", 24, 16, with_ids(c444, idsRGB), [full_scan(3)], pre=short_jfif, space="rgb")
    short13 = J.seg(0xE0, b"JFIF\0" + bytes([1, 1, 1, 0, 72, 0, 72, 0]))  # 13 bytes: one short of a JFIF marker
    own("cs-jfif-13-bytes-idsRGB", 24, 16, with_ids(c444, idsRGB), [full_scan(3)], pre=short13, space="rgb", check_meta=False)
    adobe11 = J.seg(0xEE, b"Adobe" + bytes([0, 100, 0, 0, 0, 0]))  # 11 bytes: the transform byte is missing
    own("cs-adobe-11-bytes-idsRGB", 24, 16, with_ids(c444, idsRGB), [full_scan(3)], pre=adobe11, space="rgb")
    other14 = J.seg(0xEE, b"Adobx" + bytes([0, 100, 0, 0, 0, 0, 1]))  # 12 bytes that say YCbCr, under another name
    own("cs-app14-other-name-idsRGB", 24, 16, with_ids(c444, idsRGB), [full_scan(3)], pre=other14, space="rgb")
    own("cs-jfxx-idsRGB", 24, 16, with_ids(c444, idsRGB), [full_scan(3)], pre=J.seg(0xE0, b"JFXX\0" + bytes(20)), space="rgb")
    own("cs-adobe-short-idsRGB", 24, 16, with_ids(c444, idsRGB), [full_scan(3)], pre=J.seg(0xEE, b"Adobe" + bytes(5)),
        space="rgb")
    # Markers after the first scan change nothing: the colour space was settled when the first scan began.
    own("cs-late-adobe0", 24, 16, c444, separate_scans(3), raw_after_scan={0: a(0)}, space="ycc")
    own("cs-late-jfif", 24, 16, with_ids(c444, idsRGB), separate_scans(3), raw_after_scan={0: JF}, space="rgb")
    own("cs-adobe-grey", 24, 16, ycc_sampling("grey"), [full_scan(1)], pre=a(1))
    own("cs-jfif-grey", 24, 16, ycc_sampling("grey"), [full_scan(1)], pre=JF)
    own("cs-adobe0-prog", 33, 18, c420, prog_script(3), sof=2, pre=a(0), space="rgb")


def group_metadata():
    c444, c420 = ycc_sampling("s444"), ycc_sampling("s420")
    w, h = 24, 16
    densities = [
        ("units1-72", dict(units=1, xd=72, yd=72), (72.0, 72.0)),
        ("units1-300", dict(units=1, xd=300, yd=300), (300.0, 300.0)),
        ("units1-aniso", dict(units=1, xd=100, yd=200), (100.0, 200.0)),
        ("units2-cm", dict(units=2, xd=118, yd=118), (118 * 2.54, 118 * 2.54)),
        ("units2-cm-aniso", dict(units=2, xd=50, yd=100), (50 * 2.54, 100 * 2.54)),
        ("units0-aspect", dict(units=0, xd=1, yd=1), None),
        ("units0-aspect-2-1", dict(units=0, xd=2, yd=1), None),
        ("units1-zero", dict(units=1, xd=0, yd=0), None),
        ("units1-zero-y", dict(units=1, xd=72, yd=0), None),
        ("units3-undefined", dict(units=3, xd=72, yd=72), None),
        ("v100", dict(version=(1, 0), units=1, xd=96, yd=96), (96.0, 96.0)),
        ("v102", dict(version=(1, 2), units=1, xd=96, yd=96), (96.0, 96.0)),
    ]
    for tag, kw, dpi in densities:
        own(f"meta-jfif-{tag}", w, h, c444, [full_scan(3)], pre=J.app0_jfif(**kw), dpi=dpi, check_meta=dpi is not None)
    thumb = J.seg(0xE0, b"JFIF\0" + bytes([1, 2, 1]) + struct_pack_hh(300, 300) + bytes([2, 2]) + bytes(range(12)))
    own("meta-jfif-thumbnail", w, h, c444, [full_scan(3)], pre=thumb, dpi=(300.0, 300.0))
    own("meta-jfif-twice", w, h, c444, [full_scan(3)], pre=J.app0_jfif(units=1, xd=100, yd=100) + J.app0_jfif(units=1, xd=200, yd=200),
        dpi=(100.0, 100.0), check_meta=False)  # the first counts
    # EXIF orientation, both byte orders.
    for o in range(1, 9):
        own(f"meta-orient-{o}", w, h, c444, [full_scan(3)], pre=JF + J.app1_exif(J.exif_block(orientation=o, big=o % 2 == 0)),
            orientation=o)
    for o in (0, 9, 99):
        own(f"meta-orient-{o}-invalid", w, h, c444, [full_scan(3)], pre=JF + J.app1_exif(J.exif_block(orientation=o)),
            warn=["exif.orientation-invalid"], orientation=1)
    own("meta-orient-no-jfif", w, h, c444, [full_scan(3)], pre=J.app1_exif(J.exif_block(orientation=6)), orientation=6)
    own("meta-orient-after-icc", w, h, c444, [full_scan(3)],
        pre=JF + J.app2_icc_chunks(icc_bytes(500, 1)) + J.app1_exif(J.exif_block(orientation=3)), orientation=3,
        icc=icc_bytes(500, 1))
    own("meta-orient-prog", 33, 18, c420, prog_script(3), sof=2, pre=JF + J.app1_exif(J.exif_block(orientation=8)),
        orientation=8)
    own("meta-exif-twice", w, h, c444, [full_scan(3)],
        pre=JF + J.app1_exif(J.exif_block(orientation=2)) + J.app1_exif(J.exif_block(orientation=5)), orientation=2,
        check_meta=False)  # the first block counts
    # EXIF resolution: inches (2), centimetres (3), none (1), and who wins against JFIF.
    own("meta-exif-dpi-inch", w, h, c444, [full_scan(3)], pre=J.app1_exif(J.exif_block(dpi=150, unit=2)), dpi=(150.0, 150.0))
    own("meta-exif-dpi-cm", w, h, c444, [full_scan(3)], pre=J.app1_exif(J.exif_block(dpi=118, unit=3)),
        dpi=(118 * 2.54, 118 * 2.54), check_meta=False)
    own("meta-exif-dpi-none", w, h, c444, [full_scan(3)], pre=J.app1_exif(J.exif_block(dpi=150, unit=1)), check_meta=False)
    own("meta-exif-dpi-big-endian", w, h, c444, [full_scan(3)], pre=J.app1_exif(J.exif_block(dpi=200, big=True)),
        dpi=(200.0, 200.0))
    own("meta-exif-dpi-and-orient", w, h, c444, [full_scan(3)],
        pre=J.app1_exif(J.exif_block(orientation=6, dpi=96)), dpi=(96.0, 96.0), orientation=6)
    own("meta-jfif-beats-exif", w, h, c444, [full_scan(3)],
        pre=J.app0_jfif(units=1, xd=72, yd=72) + J.app1_exif(J.exif_block(dpi=300)), dpi=(72.0, 72.0))
    own("meta-jfif-units0-exif-dpi", w, h, c444, [full_scan(3)],
        pre=J.app0_jfif(units=0, xd=1, yd=1) + J.app1_exif(J.exif_block(dpi=200)), dpi=(200.0, 200.0))
    # EXIF that cannot be read: a warning, and the image is decoded all the same.
    own("meta-exif-garbage", w, h, c444, [full_scan(3)], pre=JF + J.seg(0xE1, b"Exif\0\0" + b"this is not a TIFF header"),
        warn=["exif.unreadable"])
    own("meta-exif-short", w, h, c444, [full_scan(3)], pre=JF + J.seg(0xE1, b"Exif\0\0II*"), warn=["exif.unreadable"])
    own("meta-exif-ifd-outside", w, h, c444, [full_scan(3)],
        pre=JF + J.seg(0xE1, b"Exif\0\0" + b"II*\0" + struct_pack_i(4000) + bytes(8)), warn=["exif.unreadable"])
    own("meta-exif-xmp-not-exif", w, h, c444, [full_scan(3)],
        pre=JF + J.seg(0xE1, b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta/>"), orientation=1)
    own("meta-exif-prefix-only", w, h, c444, [full_scan(3)],
        pre=JF + J.seg(0xE1, b"Exif\0X" + b"MM\0*\0\0\0\x08" + bytes(20)), orientation=1, check_meta=False)  # not "Exif\0\0"
    # ICC profiles: whole, in pieces, in any order, and damaged sets (dropped, with a warning).
    for tag, size, per_chunk in (("1chunk", 3000, 60000), ("3chunks", 2500, 1000), ("exact-multiple", 2000, 1000),
                                 ("70k-2chunks", 70000, 65519), ("tiny", 1, 60000)):
        p = icc_bytes(size, size)
        own(f"meta-icc-{tag}", w, h, c444, [full_scan(3)], pre=JF + J.app2_icc_chunks(p, per_chunk=per_chunk), icc=p)
    p = icc_bytes(2500, 7)
    own("meta-icc-reordered", w, h, c444, [full_scan(3)], pre=JF + J.app2_icc_chunks(p, per_chunk=1000, order=[2, 0, 1]), icc=p)
    own("meta-icc-reversed", w, h, c444, [full_scan(3)], pre=JF + J.app2_icc_chunks(p, per_chunk=1000, order=[2, 1, 0]), icc=p)
    own("meta-icc-missing-chunk", w, h, c444, [full_scan(3)], pre=JF + J.app2_icc_chunks(p, per_chunk=1000, order=[0, 2]),
        warn=["jpeg.icc-dropped"], check_meta=False)
    own("meta-icc-duplicate-seq", w, h, c444, [full_scan(3)],
        pre=JF + J.app2_icc_chunks(p, per_chunk=1000, seqs=[1, 1, 3]), warn=["jpeg.icc-dropped"], check_meta=False)
    own("meta-icc-seq-zero", w, h, c444, [full_scan(3)],
        pre=JF + J.app2_icc_chunks(p, per_chunk=1000, seqs=[0, 1, 2]), warn=["jpeg.icc-dropped"], check_meta=False)
    own("meta-icc-count-zero", w, h, c444, [full_scan(3)], pre=JF + J.app2_icc_chunks(p, per_chunk=60000, count=0),
        warn=["jpeg.icc-dropped"], check_meta=False)
    own("meta-icc-count-disagrees", w, h, c444, [full_scan(3)],
        pre=JF + J.app2_icc_chunks(p[:1000], per_chunk=1000, count=2) + J.app2_icc_chunks(p[1000:2000], per_chunk=1000, count=3, seqs=[2]),
        warn=["jpeg.icc-dropped"], check_meta=False)
    own("meta-icc-extra-chunk", w, h, c444, [full_scan(3)],
        pre=JF + J.app2_icc_chunks(p, per_chunk=1000, seqs=[1, 2, 3], count=2), warn=["jpeg.icc-dropped"], check_meta=False)
    own("meta-icc-extra-duplicate", w, h, c444, [full_scan(3)],
        pre=JF + J.app2_icc_chunks(p, per_chunk=1000, seqs=[1, 2, 2], count=2), warn=["jpeg.icc-dropped"], check_meta=False)
    own("meta-icc-late", w, h, c444, separate_scans(3), raw_after_scan={0: J.app2_icc_chunks(p, per_chunk=1000)}, icc=p,
        check_meta=False)  # Pillow stops reading markers at the first scan
    own("meta-icc-prog", 33, 18, c420, prog_script(3), sof=2, pre=JF + J.app2_icc_chunks(p, per_chunk=1000), icc=p)
    own("meta-icc-empty-chunk", w, h, c444, [full_scan(3)], pre=JF + J.app2_icc_chunks(b""), check_meta=False)  # no bytes: no profile
    # Pillow indexes byte 13 of the segment, which is not there, and cannot open the file; libjpeg-turbo can.
    own("meta-icc-13-bytes", w, h, c444, [full_scan(3)], pre=JF + J.seg(0xE2, b"ICC_PROFILE\0\x01"), check_meta=False,
        pillow="refuses")
    own("meta-app2-mpf", w, h, c444, [full_scan(3)], pre=JF + J.seg(0xE2, b"MPF\0" + bytes(40)))  # an APP2 that is not ICC
    own("meta-comments-and-apps", w, h, c444, [full_scan(3)],
        pre=JF + J.com(b"a comment") + J.seg(0xE3, b"APP3 data") + J.seg(0xED, b"Photoshop 3.0\0" + bytes(30))
        + J.seg(0xEF, b"APP15") + J.com(b""))


def struct_pack_hh(a, b):
    return bytes([a >> 8, a & 255, b >> 8, b & 255])


def struct_pack_i(v):
    return bytes([v & 255, (v >> 8) & 255, (v >> 16) & 255, v >> 24])


def icc_bytes(n, seed):
    """n bytes standing in for a profile (decoders keep the bytes; none of them is a real profile)."""
    return (draws("icc", str(seed), n) & np.uint64(255)).astype(np.uint8).tobytes() if n else b""


def group_entropy():
    c420, g = ycc_sampling("s420"), ycc_sampling("grey")
    for strategy in ("flat", "short", "skewed"):
        own(f"huff-seq-420-{strategy}", 40, 24, c420, [full_scan(3)], strategy=strategy, pre=JF)
        own(f"huff-prog-420-{strategy}", 40, 24, c420, prog_script(3), sof=2, strategy=strategy, pre=JF)
        own(f"huff-seq-grey-{strategy}", 40, 24, g, [full_scan(1)], strategy=strategy)
    own("huff-noisy-long-codes", 64, 48, c420, [full_scan(3)], scene=dict(detail=255), pre=JF)
    own("huff-noisy-short-codes", 64, 48, c420, [full_scan(3)], scene=dict(detail=255), strategy="short", pre=JF)


def group_structure():
    c420, g = ycc_sampling("s420"), ycc_sampling("grey")
    sep = separate_scans(3)
    own("warn-missing-eoi", 33, 18, c420, [full_scan(3)], end=False, warn=["jpeg.missing-eoi"], pre=JF)
    own("warn-missing-eoi-prog", 33, 18, c420, prog_script(3), sof=2, end=False, warn=["jpeg.missing-eoi"], pre=JF)
    own("warn-trailing-bytes", 33, 18, c420, [full_scan(3)], tail=b"\0trailing bytes after the image" * 3,
        warn=["jpeg.trailing-data"], pre=JF)
    own("warn-trailing-eoi", 33, 18, c420, [full_scan(3)], tail=b"\xff\xd9", warn=["jpeg.trailing-data"], pre=JF)
    own("warn-trailing-one-byte", 33, 18, c420, [full_scan(3)], tail=b"\0", warn=["jpeg.trailing-data"], pre=JF)
    thumb = own("_thumb", 4, 4, g, [full_scan(1)])
    CASES.remove(thumb)
    own("warn-trailing-image", 33, 18, c420, [full_scan(3)], tail=thumb.data, warn=["jpeg.trailing-data"], pre=JF)
    own("warn-stray-rst", 24, 16, c420, sep, raw_after_scan={0: b"\xff\xd0", 1: b"\xff\xd1"}, warn=["jpeg.stray-marker"], pre=JF)
    own("warn-stray-tem", 24, 16, c420, sep, raw_after_scan={0: b"\xff\x01"}, warn=["jpeg.stray-marker"], pre=JF)
    own("warn-stray-rst7", 24, 16, c420, sep, raw_after_scan={0: b"\xff\xd7"}, warn=["jpeg.stray-marker"], pre=JF)
    own("warn-junk-between-segments", 33, 18, c420, [{"raw": b"JUNK BETWEEN SEGMENTS"}, full_scan(3)],
        warn=["jpeg.extraneous-data"], pre=JF)
    own("warn-junk-after-scan", 24, 16, c420, sep, raw_after_scan={1: b"junk after the data"}, warn=["jpeg.extraneous-data"], pre=JF)
    own("warn-junk-few-bytes-after-scan", 24, 16, c420, sep, raw_after_scan={1: b"xyz"}, warn=["jpeg.extraneous-data"], pre=JF)
    own("warn-seq-scan-parameters", 33, 18, c420, [dict(full_scan(3), se=40)], warn=["jpeg.sequential-scan-parameters"], pre=JF)
    for tag, change in (("ss", dict(ss=1)), ("ah", dict(ah=1)), ("al", dict(al=1))):
        own(f"warn-seq-scan-parameters-{tag}", 33, 18, c420, [dict(full_scan(3), **change)],
            warn=["jpeg.sequential-scan-parameters"], pre=JF)
    own("warn-junk-one-byte-between-segments", 33, 18, c420, [{"raw": b"J"}, full_scan(3)],
        warn=["jpeg.extraneous-data"], pre=JF)
    own("warn-junk-one-byte-after-scan", 24, 16, c420, sep, raw_after_scan={1: b"x"}, warn=["jpeg.extraneous-data"], pre=JF)
    own("struct-fill-bytes", 33, 18, c420, [{"raw": b"\xff\xff\xff"}, full_scan(3)], pre=JF)
    own("struct-dnl-ignored", 24, 16, c420, sep, raw_after_scan={0: bytes([0xFF, 0xDC, 0, 4, 0, 16])}, pre=JF)
    own("struct-dac-ignored", 33, 18, c420, [{"raw": bytes([0xFF, 0xCC, 0, 4, 0x10, 1])}, full_scan(3)], pre=JF)
    own("struct-unknown-apps-and-comments", 33, 18, c420, [full_scan(3)],
        pre=JF + J.seg(0xE5, b"x" * 300) + J.com(b"y" * 1000) + J.seg(0xE9, b""), )


def group_sizes():
    """The largest sides libjpeg accepts (65500), one pixel thick; smooth content keeps the files small."""
    c420, g = ycc_sampling("s420"), ycc_sampling("grey")
    smooth = dict(detail=0, smooth=True)
    own("size-65500x1-grey", 65500, 1, g, [full_scan(1)], scene=smooth)
    own("size-1x65500-grey", 1, 65500, g, [full_scan(1)], scene=smooth)
    own("size-65500x1-420", 65500, 1, c420, [full_scan(3)], scene=smooth, pre=JF)
    own("size-1x65500-420", 1, 65500, c420, [full_scan(3)], scene=smooth, pre=JF)
    own("size-65500x1-prog-grey", 65500, 1, g, prog_script(1), sof=2, scene=smooth)


def group_random():
    g, c420, c444, c422 = (ycc_sampling(m) for m in ("grey", "s420", "s444", "s422"))
    for tag, w, h, comps, n in (("grey", 41, 29, g, 1), ("420", 50, 37, c420, 3), ("444", 33, 20, c444, 3),
                                ("422", 45, 18, c422, 3)):
        common = dict(quant=Q_FLAT, seed=f"rnd-{tag}", density_pm=2500, amp_bits=6, dc_amp=300, pre=JF if n == 3 else b"")
        rnd(f"rnd-seq-{tag}", w, h, comps, [full_scan(n)], **common)
        rnd(f"rnd-prog-{tag}", w, h, comps, prog_script(n), sof=2, **common)
        rnd(f"rnd-prog-spectral-{tag}", w, h, comps, prog_script(n, "spectral"), sof=2, **common)
        rnd(f"rnd-prog-ac-successive-{tag}", w, h, comps, prog_script(n, "ac-successive"), sof=2, **common)
        rnd(f"rnd-prog-dc-successive-{tag}", w, h, comps, prog_script(n, "dc-successive"), sof=2, **common)
        rnd(f"rnd-sep-{tag}", w, h, comps, separate_scans(n), **common)
    # The ends of the range: category 10 AC, category 11 DC differences, blocks with no end-of-block, only DC.
    ones = dict(quant=Q_ONES, pre=JF)
    rnd("rnd-amp10-444", 33, 20, c444, [full_scan(3)], amp_bits=10, density_pm=120, dc_amp=1000, **ones)
    rnd("rnd-amp10-444-prog", 33, 20, c444, prog_script(3, "ac-successive"), sof=2, seed="rnd-amp10-444", amp_bits=10,
        density_pm=120, dc_amp=1000, **ones)
    rnd("rnd-dc-extremes", 40, 24, c444, [full_scan(3)], amp_bits=1, density_pm=0, dc_amp=1023, **ones)
    rnd("rnd-dc-extremes-prog", 40, 24, c444, prog_script(3, "dc-successive"), sof=2, seed="rnd-dc-extremes", amp_bits=1,
        density_pm=0, dc_amp=1023, **ones)
    rnd("rnd-dense-grey", 41, 29, g, [full_scan(1)], quant=Q_ONES, amp_bits=2, density_pm=9500, decay=(99, 100), dc_amp=100)
    rnd("rnd-dense-grey-prog", 41, 29, g, prog_script(1), sof=2, seed="rnd-dense-grey", quant=Q_ONES, amp_bits=2,
        density_pm=9500, decay=(99, 100), dc_amp=100)
    rnd("rnd-sparse-zrl-grey", 80, 48, g, [full_scan(1)], quant=Q_FLAT, amp_bits=7, density_pm=400, decay=(98, 100), dc_amp=50)
    rnd("rnd-sparse-zrl-grey-prog", 80, 48, g, prog_script(1, "ac-successive"), sof=2, seed="rnd-sparse-zrl-grey",
        quant=Q_FLAT, amp_bits=7, density_pm=400, decay=(98, 100), dc_amp=50)
    rnd("rnd-dc-only-420", 33, 18, c420, [full_scan(3)], quant=Q_FLAT, density_pm=0, dc_amp=300, pre=JF)


# ------------------------------------------------------------------------------------ Pillow's own
PILLOW = []  # (name, w, h, mode, scene, save arguments, metadata the file should show)


def pillow_specs():
    specs = []

    def add(name, w, h, mode, scene="photo", **save):
        meta = save.pop("meta", {})
        specs.append((name, w, h, mode, scene, save, meta))

    configs = [
        ("L-q75", "L", dict(quality=75)),
        ("L-q95-prog", "L", dict(quality=95, progressive=True)),
        ("rgb444-q90", "RGB", dict(quality=90, subsampling=0)),
        ("rgb422-q75", "RGB", dict(quality=75, subsampling=1)),
        ("rgb420-q75", "RGB", dict(quality=75, subsampling=2)),
        ("rgb420-q30-prog", "RGB", dict(quality=30, subsampling=2, progressive=True)),
        ("rgb420-q100", "RGB", dict(quality=100, subsampling=2)),
        ("rgb444-q5-prog", "RGB", dict(quality=5, subsampling=0, progressive=True)),
        ("rgb420-opt", "RGB", dict(quality=75, subsampling=2, optimize=True)),
        ("rgb422-rst3", "RGB", dict(quality=70, subsampling=1, restart_marker_blocks=3)),
        ("rgb420-rst-rows", "RGB", dict(quality=70, subsampling=2, restart_marker_rows=1)),
        ("rgb420-prog-opt", "RGB", dict(quality=60, subsampling=2, progressive=True, optimize=True)),
    ]
    for w, h in [(1, 1), (5, 7), (16, 16), (31, 17), (64, 48)]:
        for tag, mode, kw in configs:
            add(f"pil-{tag}-{w}x{h}", w, h, mode, **kw)
    for w, h in [(120, 80), (200, 120)]:
        add(f"pil-doc-L-q60-{w}x{h}", w, h, "L", "doc", quality=60)
        add(f"pil-doc-rgb420-q50-{w}x{h}", w, h, "RGB", "doc", quality=50, subsampling=2)
        add(f"pil-doc-rgb444-q90-{w}x{h}", w, h, "RGB", "doc", quality=90, subsampling=0)
        add(f"pil-doc-rgb420-prog-q75-{w}x{h}", w, h, "RGB", "doc", quality=75, subsampling=2, progressive=True)
    add("pil-keep-rgb", 40, 24, "RGB", quality=85, keep_rgb=True)
    add("pil-keep-rgb-prog", 40, 24, "RGB", quality=85, keep_rgb=True, progressive=True)
    ones = [1] * 64
    add("pil-qtables-ones", 40, 24, "RGB", qtables=[ones, ones], subsampling=0)
    add("pil-qtables-coarse", 40, 24, "RGB", qtables=[[90] * 64, [120] * 64], subsampling=2)
    add("pil-dpi-300", 40, 24, "RGB", quality=80, dpi=(300, 300), meta=dict(dpi=(300.0, 300.0)))
    add("pil-dpi-aniso", 40, 24, "RGB", quality=80, dpi=(72, 144), meta=dict(dpi=(72.0, 144.0)))
    p = icc_bytes(4000, 99)
    add("pil-icc", 40, 24, "RGB", quality=80, icc_profile=p, meta=dict(icc=p))
    add("pil-exif-orient-3", 40, 24, "RGB", quality=80, exif=b"Exif\0\0" + J.exif_block(orientation=3), meta=dict(orientation=3))
    add("pil-exif-orient-8-dpi", 40, 24, "RGB", quality=80, exif=b"Exif\0\0" + J.exif_block(orientation=8, dpi=150),
        meta=dict(orientation=8, dpi=(150.0, 150.0)))
    add("pil-comment", 40, 24, "RGB", quality=80, comment=b"made by Pillow for the corpus")
    return specs


def pillow_scene(w, h, mode, scene, name):
    if scene == "doc":
        planes = [doc_plane(w, h, J.seed_of(name) + i) for i in range(3)]
    else:
        planes = scene_planes(w, h, 3, name)
    return planes[0] if mode == "L" else np.stack(planes, axis=-1)


def pillow_case(spec, existing):
    from PIL import Image

    name, w, h, mode, scene, save, meta = spec
    path = os.path.join(existing, name + ".jpg") if existing else None
    if path and os.path.exists(path):
        data = open(path, "rb").read()
    else:
        buf = io.BytesIO()
        Image.fromarray(pillow_scene(w, h, mode, scene, name)).save(buf, "JPEG", **save)
        data = buf.getvalue()
    pixels = pillow_decode(data)[1]
    return add(Case(name, data, pixels, "grey" if pixels.ndim == 2 else "rgb", orientation=meta.get("orientation", 1),
                    icc=meta.get("icc"), dpi=meta.get("dpi"), warn=[], encoder="pillow"))


def pillow_decode(data, lenient=False):
    """Pillow's reading. It refuses a file that ends without the end-of-image marker even when every block is
    there; `lenient` lets it go on (libjpeg itself only warns)."""
    from PIL import Image, ImageFile

    ImageFile.LOAD_TRUNCATED_IMAGES = lenient
    try:
        im = Image.open(io.BytesIO(data))
        im.load()
        return im, np.array(im)
    finally:
        ImageFile.LOAD_TRUNCATED_IMAGES = False


# -------------------------------------------------------------------------------------------- build
def build(existing=None, reencode=False):
    """Every case, in a fixed order. With `existing`, Pillow-encoded files already there are kept as they are
    (unless `reencode`), because what Pillow's encoder writes changes with its libjpeg-turbo."""
    CASES.clear()
    for group in (group_geometry, group_restart, group_progressive, group_scans, group_quant, group_colour,
                  group_metadata, group_entropy, group_structure, group_sizes, group_random):
        group()
    # The same coefficients, however they are sent, must give the same picture.
    by_name = {c.name: c for c in CASES}
    for tag in ("grey", "420", "444", "422"):
        ref = by_name[f"rnd-seq-{tag}"].pixels
        for other in ("prog", "prog-spectral", "prog-ac-successive", "prog-dc-successive", "sep"):
            assert np.array_equal(ref, by_name[f"rnd-{other}-{tag}"].pixels), (tag, other)
    for a, b in (("rnd-amp10-444", "rnd-amp10-444-prog"), ("rnd-dc-extremes", "rnd-dc-extremes-prog"),
                 ("rnd-dense-grey", "rnd-dense-grey-prog"), ("rnd-sparse-zrl-grey", "rnd-sparse-zrl-grey-prog")):
        assert np.array_equal(by_name[a].pixels, by_name[b].pixels), (a, b)
    for spec in pillow_specs():
        pillow_case(spec, None if reencode else existing)
    rows = []
    for c in CASES:
        out = np.ascontiguousarray(c.pixels, dtype=np.uint8)
        height, width = out.shape[:2]
        rows.append([
            c.name, c.kind, str(width), str(height), hashlib.sha256(out.tobytes()).hexdigest(), str(c.orientation),
            "-" if c.icc is None else f"{len(c.icc)}:{hashlib.sha256(c.icc).hexdigest()[:16]}",
            "-" if c.dpi is None else f"{c.dpi[0]!r}:{c.dpi[1]!r}",
            ",".join(sorted(c.warnings)) or "-",
        ])
    return list(CASES), "".join("\t".join(r) + "\n" for r in rows)


# ------------------------------------------------------------------------------------------ verify
def to_rgb(arr):
    return arr[:, :, ::-1] if arr.ndim == 3 else arr


def opencv_decode(data, grey):
    import cv2

    flags = (cv2.IMREAD_GRAYSCALE if grey else cv2.IMREAD_COLOR) | cv2.IMREAD_IGNORE_ORIENTATION
    img = cv2.imdecode(np.frombuffer(data, dtype=np.uint8), flags)
    return None if img is None else to_rgb(img)


def imagemagick_decode(data, grey, shape):
    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, "x.jpg")
        with open(path, "wb") as f:
            f.write(data)
        r = subprocess.run(
            ["convert", "-define", "jpeg:block-smoothing=off", path, "-depth", "8", "gray:-" if grey else "rgb:-"],
            capture_output=True,
        )
    if r.returncode != 0 or len(r.stdout) != int(np.prod(shape)):
        return None
    return np.frombuffer(r.stdout, dtype=np.uint8).reshape(shape)


def verify(cases):
    """Hold every file to Pillow and OpenCV (both libjpeg-turbo) and, without block smoothing, to ImageMagick."""
    problems = 0
    counts = {"pillow": [0, 0], "opencv": [0, 0], "magick": [0, 0]}
    worst_free, worst_magick = {}, 0
    for c in cases:
        grey = c.kind == "grey"
        want = c.pixels
        refused = False
        try:
            im, got = pillow_decode(c.data, lenient="jpeg.missing-eoi" in c.warnings)
        except Exception as e:  # noqa: BLE001
            if c.pillow != "refuses":
                problems += 1
                print(f"Pillow cannot open {c.name}: {e}")
                continue
            refused, im, got = True, None, None  # known: the other two witnesses are held to the file
        free = c.pillow == "free"
        for label, other in (("pillow", got), ("opencv", opencv_decode(c.data, grey))):
            if label == "pillow" and refused:
                print(f"pillow refuses {c.name} (as declared); not held to it")
                continue
            if other is None:
                if "jpeg.missing-eoi" in c.warnings:  # OpenCV refuses a file with no end-of-image marker, as Pillow does
                    print(f"{label} refuses {c.name} (no end-of-image marker); not held to it")
                    continue
                problems += 1
                print(f"{label} cannot decode {c.name}")
                continue
            same = other.shape == want.shape and np.array_equal(other, want)
            counts[label][0] += same
            counts[label][1] += 1
            if not same:
                d = int(np.abs(other.astype(np.int64) - want.astype(np.int64)).max()) if other.shape == want.shape else -1
                if free:
                    worst_free[c.name] = d
                else:
                    problems += 1
                    print(f"{label} disagrees with the expected samples on {c.name} (largest difference {d})")
        mg = imagemagick_decode(c.data, grey, want.shape)
        if mg is not None:
            counts["magick"][1] += 1
            same = np.array_equal(mg, want)
            counts["magick"][0] += same
            if not same:
                d = int(np.abs(mg.astype(np.int64) - want.astype(np.int64)).max())
                worst_magick = max(worst_magick, d)
                problems += 1
                print(f"imagemagick (block smoothing off) disagrees with the expected samples on {c.name} (largest difference {d})")
        if c.check_meta:
            problems += check_meta(c, im)
    for label, (ok, total) in counts.items():
        print(f"{label}: {ok} of {total} files give the expected samples")
    print(f"imagemagick (block smoothing off): largest difference {worst_magick}")
    if worst_free:
        print("files libjpeg smooths (Pillow not held to them): " + ", ".join(f"{k} {v}" for k, v in sorted(worst_free.items())))
    return problems


def check_meta(c, im):
    """What Pillow reads from the markers, against what was put in them."""
    problems = 0
    icc = im.info.get("icc_profile")
    if c.icc is not None and icc != c.icc:
        problems += 1
        print(f"{c.name}: Pillow reads an ICC profile of {None if icc is None else len(icc)} bytes, expected {len(c.icc)}")
    if c.icc is None and icc:
        problems += 1
        print(f"{c.name}: Pillow reads an ICC profile of {len(icc)} bytes, none was written")
    dpi = im.info.get("dpi")
    if c.dpi is not None:
        if dpi is None or any(abs(a - b) > 0.51 for a, b in zip(dpi, c.dpi)):
            problems += 1
            print(f"{c.name}: Pillow reads density {dpi}, expected {c.dpi}")
    try:
        o = im.getexif().get(0x0112, 1)
    except Exception:  # noqa: BLE001
        o = 1
    if "exif.orientation-invalid" not in c.warnings and o != c.orientation:
        problems += 1
        print(f"{c.name}: Pillow reads orientation {o}, expected {c.orientation}")
    return problems


# --------------------------------------------------------------------------------------------- main
def main():
    check, ver, reencode = "--check" in sys.argv, "--verify" in sys.argv, "--reencode" in sys.argv
    cases, manifest = build(existing=OUT if os.path.isdir(OUT) else None, reencode=reencode)
    if check:
        bad = False
        for c in cases:
            path = os.path.join(OUT, c.name + ".jpg")
            if not os.path.exists(path):
                print(f"{c.name}.jpg: missing")
                bad = True
            elif c.encoder == "own" and open(path, "rb").read() != c.data:
                print(f"{c.name}.jpg: differs from what the generator writes")
                bad = True
        stale = set(os.listdir(OUT)) - {c.name + ".jpg" for c in cases} - {"manifest.tsv"} if os.path.isdir(OUT) else set()
        for name in sorted(stale):
            print(f"{name}: not produced by the generator")
            bad = True
        path = os.path.join(OUT, "manifest.tsv")
        if not os.path.exists(path) or open(path).read() != manifest:
            print("manifest.tsv: differs from the committed file")
            bad = True
        sys.exit(1 if bad else 0)
    if ver:
        sys.exit(1 if verify(cases) else 0)
    os.makedirs(OUT, exist_ok=True)
    keep = {c.name + ".jpg" for c in cases}
    for stale in os.listdir(OUT):
        if stale not in keep:
            os.remove(os.path.join(OUT, stale))
    for c in cases:
        if c.encoder == "own" or reencode or not os.path.exists(os.path.join(OUT, c.name + ".jpg")):
            with open(os.path.join(OUT, c.name + ".jpg"), "wb") as f:
                f.write(c.data)
    with open(os.path.join(OUT, "manifest.tsv"), "w") as f:
        f.write(manifest)
    total = sum(len(c.data) for c in cases)
    print(f"{len(cases)} files, {total} bytes")


if __name__ == "__main__":
    main()
