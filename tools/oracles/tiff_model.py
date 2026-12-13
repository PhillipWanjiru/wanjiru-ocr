"""What a TIFF decoder must return, worked out from the samples a file was built from, and the code
that builds the file.

The rules are those of CONTRACT.md invariant 5, the same as for PNG: samples are scaled to 8 bits
(16 bits rounded), palettes are expanded (to grey if every colour is grey), alpha is composited over
white, with colours taken as already multiplied by alpha when ExtraSamples says 1. Nothing here
looks at a decoder.
"""
import zlib

import numpy as np

import ccitt_enc
import tiffw as T


def rng_for(name):
    """A random generator that depends on `name` only, so that every file is the same on every run."""
    return np.random.default_rng(zlib.crc32(name.encode()))


def narrow(v, bits):
    """A sample of `bits` bits scaled to 0..255."""
    v = np.asarray(v, dtype=np.int64)
    if bits == 16:
        return ((v * 255 + 32767) // 65535).astype(np.uint8)
    if bits == 8:
        return v.astype(np.uint8)
    return (v * 255 // ((1 << bits) - 1)).astype(np.uint8)


def over_white(c, a):
    c = c.astype(np.int64)
    a = a.astype(np.int64)
    return ((c * a + 255 * (255 - a) + 127) // 255).astype(np.uint8)


def over_white_premultiplied(c, a):
    return np.minimum(c.astype(np.int64) + 255 - a.astype(np.int64), 255).astype(np.uint8)


def palette_to_8(colormap, bits):
    """The colours of a ColorMap as 8-bit triples, and whether the values were taken as 8-bit."""
    n = 1 << bits
    cm = np.asarray(colormap, dtype=np.int64).reshape(3, n)
    eight = bool((cm < 256).all())
    rgb = (cm if eight else cm >> 8).T.astype(np.uint8)
    return rgb, eight


def expected(samples, bits, photometric, extras=None, colormap=None):
    """The pixels a decoder returns for `samples` (shape h, w, spp): an array (h, w) of grey or
    (h, w, 3) of colour, and the warnings that follow from the colour model."""
    s = np.asarray(samples, dtype=np.int64)
    warn = []
    if photometric == 3:
        rgb, eight = palette_to_8(colormap, bits)
        if eight:
            warn.append("tiff.palette-8-bit")
        pix = rgb[s[:, :, 0]]
        if (rgb[:, 0] == rgb[:, 1]).all() and (rgb[:, 1] == rgb[:, 2]).all():
            return pix[:, :, 0], warn
        return pix, warn
    base = 1 if photometric in (0, 1) else 3
    colour = narrow(s[:, :, :base], bits)
    if photometric == 0:
        colour = 255 - colour
    alpha = None
    extras = list(extras or [])
    for i, e in enumerate(extras):
        if e in (1, 2) and alpha is None:
            alpha = (e, narrow(s[:, :, base + i], bits))
    if s.shape[2] - base > (1 if alpha is not None else 0):
        warn.append("tiff.extra-samples-ignored")
    if alpha is not None:
        a = alpha[1][:, :, None]
        colour = over_white(colour, a) if alpha[0] == 2 else over_white_premultiplied(colour, a)
    return (colour[:, :, 0] if base == 1 else colour), warn


class Expect:
    """What one frame of a file must decode to, and what it was built from."""

    def __init__(self, pixels, orientation=1, icc=None, dpi=None, warn=(), stored=None, spec=None, tags=None):
        self.pixels = np.ascontiguousarray(pixels)
        self.kind = "grey" if self.pixels.ndim == 2 else "rgb"
        self.orientation, self.icc, self.dpi = orientation, icc, dpi
        self.warn = sorted(set(warn))
        self.stored = stored  # the samples as written, shape (h, w, samples per pixel), or None
        self.spec = spec
        self.tags = tags or {}  # the tags of the directory, as written


# ---- samples ----------------------------------------------------------------------------------------

def scene(rng, w, h, spp, bits, kind="smooth"):
    """Samples (h, w, spp) of `bits` bits: smooth with a little noise (compresses), noise, flat,
    text-like marks on white (bilevel), vertical stripes."""
    top = (1 << bits) - 1
    y, x = np.mgrid[0:h, 0:w]
    if kind == "noise":
        return rng.integers(0, top + 1, size=(h, w, spp))
    if kind == "flat":
        return np.full((h, w, spp), top // 3 if top > 1 else 1)
    if kind == "ramp":  # every value in turn, so that all of them appear when w * h > top
        v = y * w + x
        return np.stack([(v + k * 85) % (top + 1) for k in range(spp)], axis=-1)
    if kind == "stripes":
        v = np.where(x % 5 < 2, top, 0)
        return np.repeat(v[:, :, None], spp, axis=2)
    if kind == "text":  # 1 = black marks, as the fax encoders want them
        a = np.zeros((h, w), np.int64)
        for _ in range(max(1, h * w // 60)):
            r, c, n = rng.integers(0, h), rng.integers(0, w), rng.integers(1, 12)
            a[r:r + 2, c:c + n] = 1
        return a[:, :, None]
    chans = []
    for k in range(spp):
        base = ((x * (3 + k) + y * (2 + 2 * k)) * ((top + 1) // 256 if top >= 255 else 1)) % (top + 1)
        noise = rng.integers(0, max(2, (top + 1) // 32), size=(h, w))
        chans.append(np.minimum(base // max(1, (top + 1) // 32) * max(1, (top + 1) // 32) + noise, top))
    return np.stack(chans, axis=-1)


# ---- building files ---------------------------------------------------------------------------------

FAX = (2, 3, 4)


class Spec:
    """How to write a file. Defaults give an uncompressed 8-bit grey image in one strip."""

    def __init__(self, w, h, **kw):
        self.w, self.h = w, h
        self.bits = kw.pop("bits", 8)
        self.spp = kw.pop("spp", 1)
        self.photometric = kw.pop("photometric", 1)
        self.compression = kw.pop("compression", 1)
        self.rps = kw.pop("rps", None)
        self.rps_tag = kw.pop("rps_tag", None)  # None: the rows per strip; an int; "omit": no tag
        self.tile = kw.pop("tile", None)
        self.planar = kw.pop("planar", False)
        self.predictor = kw.pop("predictor", 1)
        self.order = kw.pop("order", "<")
        self.fill_order = kw.pop("fill_order", 1)
        self.extras = kw.pop("extras", None)
        self.colormap = kw.pop("colormap", None)
        self.t4_options = kw.pop("t4_options", None)
        self.g3_two_d = kw.pop("g3_two_d", False)
        self.g3_fill = kw.pop("g3_fill", False)
        self.g3_k = kw.pop("g3_k", 4)
        self.g3_rtc = kw.pop("g3_rtc", True)  # the closing run of end-of-line codes
        self.g3_leading_eol = kw.pop("g3_leading_eol", True)
        self.g4_eofb = kw.pop("g4_eofb", True)
        self.level = kw.pop("level", 6)
        self.tags = kw.pop("tags", {})
        self.junk_tiles = kw.pop("junk_tiles", True)
        self.pad_last = kw.pop("pad_last", False)  # the last strip holds as many rows as the others
        self.drop = kw.pop("drop", [])  # tags to leave out
        if kw:
            raise TypeError(f"unknown spec fields {sorted(kw)}")


def _rows_bytes(rows, spec, spp):
    """Stored bytes of rows of samples (each a 1-D array); the predictor applies first."""
    rows = [np.asarray(r).reshape(-1) for r in rows]
    if spec.predictor == 2:
        rows = T.predictor_rows(rows, spp, spec.bits)
    return b"".join(T.row_bytes(r, spec.bits, spec.order) for r in rows)


def _compress(data, rows_bits, spec):
    c = spec.compression
    if c == 1:
        out = data
    elif c == 32773:
        out = T.packbits(data)
    elif c == 5:
        out = T.lzw(data)
    elif c in (8, 32946):
        out = T.deflate(data, spec.level)
    elif c == 2:
        out = ccitt_enc.encode_rle(rows_bits)
    elif c == 3:
        out = ccitt_enc.encode_g3(rows_bits, two_d=spec.g3_two_d, k=spec.g3_k, fill_to_byte=spec.g3_fill,
                                  rtc=spec.g3_rtc, leading_eol=spec.g3_leading_eol)
    elif c == 4:
        out = ccitt_enc.encode_g4(rows_bits, eofb=spec.g4_eofb)
    else:
        raise ValueError(c)
    if spec.fill_order == 2:
        out = bytes(int(f"{b:08b}"[::-1], 2) for b in out)
    return out


def pieces_of(samples, spec, rng):
    """The compressed strips or tiles of an image, in file order, as a list of bytes."""
    h, w, spp = samples.shape
    planes = [samples[:, :, p:p + 1] for p in range(spp)] if spec.planar else [samples]
    out = []
    top = (1 << spec.bits) - 1
    for plane in planes:
        unit = plane.shape[2]
        if spec.tile:
            tw, th = spec.tile
            for y0 in range(0, h, th):
                for x0 in range(0, w, tw):
                    block = rng.integers(0, top + 1, size=(th, tw, unit)) if spec.junk_tiles else np.zeros((th, tw, unit), np.int64)
                    part = plane[y0:y0 + th, x0:x0 + tw]
                    block[:part.shape[0], :part.shape[1]] = part
                    out.append(_piece(block, spec, unit))
        else:
            rps = min(spec.rps or h, h)
            for y0 in range(0, h, rps):
                block = plane[y0:y0 + rps]
                if spec.pad_last and block.shape[0] < rps:
                    pad = rng.integers(0, top + 1, size=(rps - block.shape[0], w, unit))
                    block = np.concatenate([block, pad], axis=0)
                out.append(_piece(block, spec, unit))
    return out


def _piece(block, spec, unit):
    rows = [block[r] for r in range(block.shape[0])]
    bits_rows = [r.reshape(-1).astype(np.uint8) for r in rows] if spec.compression in (2, 3, 4) else None
    return _compress(_rows_bytes(rows, spec, unit), bits_rows, spec)


def tags_of(spec, extra=None):
    short_or_long = lambda v: (T.SHORT, [v]) if v < 65536 else (T.LONG, [v])
    t = {
        T.IMAGE_WIDTH: short_or_long(spec.w),
        T.IMAGE_LENGTH: short_or_long(spec.h),
        T.BITS_PER_SAMPLE: (T.SHORT, [spec.bits] * spec.spp),
        T.COMPRESSION: (T.SHORT, [spec.compression]),
        T.PHOTOMETRIC: (T.SHORT, [spec.photometric]),
        T.SAMPLES_PER_PIXEL: (T.SHORT, [spec.spp]),
    }
    if spec.tile:
        t[T.TILE_WIDTH] = short_or_long(spec.tile[0])
        t[T.TILE_LENGTH] = short_or_long(spec.tile[1])
    else:
        if spec.rps_tag != "omit":
            t[T.ROWS_PER_STRIP] = short_or_long(spec.rps_tag if spec.rps_tag is not None else min(spec.rps or spec.h, spec.h))
    if spec.planar:
        t[T.PLANAR] = (T.SHORT, [2])
    if spec.predictor != 1:
        t[T.PREDICTOR] = (T.SHORT, [spec.predictor])
    if spec.fill_order != 1:
        t[T.FILL_ORDER] = (T.SHORT, [spec.fill_order])
    if spec.extras is not None:
        t[T.EXTRA_SAMPLES] = (T.SHORT, list(spec.extras))
    if spec.colormap is not None:
        t[T.COLOUR_MAP] = (T.SHORT, list(spec.colormap))
    if spec.t4_options is not None or spec.g3_two_d or spec.g3_fill:
        t[T.T4_OPTIONS] = (T.LONG, [spec.t4_options if spec.t4_options is not None
                                    else (1 if spec.g3_two_d else 0) | (4 if spec.g3_fill else 0)])
    t.update(spec.tags)
    if extra:
        t.update(extra)
    for tag in spec.drop:
        t.pop(tag, None)
    return t


def frame_of(samples, spec, rng, extra=None):
    """A `tiffw.Frame` for an image."""
    return T.Frame(tags_of(spec, extra), pieces_of(samples, spec, rng), tiled=bool(spec.tile))
