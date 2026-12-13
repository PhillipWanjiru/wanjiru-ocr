#!/usr/bin/env python3
"""An independent JPEG writer, and a model of what libjpeg does after entropy decoding.

Neither is derived from the Rust decoder in crates/wanjiru-codecs/src/jpeg or from a JPEG library:

* The writer takes quantised coefficients and produces a JPEG stream: baseline and extended sequential
  (interleaved or not, with restart intervals) and progressive (spectral selection, successive
  approximation with refinement scans, end-of-band runs), with Huffman tables built here, to any
  sampling factors the format allows. It follows ITU-T T.81 Annexes F and G; the refinement encoder
  follows the structure of the standard's flow charts (G.1.2.3).
* The model takes the same coefficients and computes the samples libjpeg-turbo returns with its
  defaults: dequantise, the accurate integer inverse DCT (jidctint.c), "fancy" chroma upsampling
  (jdsample.c), fixed-point YCbCr to RGB (jdcolor.c). It is a second implementation, written as
  literal row-by-row ports of the published algorithms, so that the Rust decoder's different code
  structure is checked against it, and both are checked against Pillow and OpenCV, which wrap
  libjpeg-turbo itself.

Used by make_jpeg_corpus.py and make_evil_corpus.py.
"""
import struct

import numpy as np
from scipy.fft import dctn

MASK = (1 << 64) - 1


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


def seed_of(name):
    """A seed derived from a name, so that adding a case never changes another."""
    h = 0xCBF29CE484222325
    for byte in name.encode():
        h = ((h ^ byte) * 0x100000001B3) & MASK
    return h


def _zigzag():
    """Zigzag position -> natural (row-major) position, walked as in T.81 Figure A.6."""
    out = []
    for d in range(15):
        cells = [(r, d - r) for r in range(max(0, d - 7), min(d, 7) + 1)]  # rows ascending
        if d % 2 == 0:
            cells.reverse()
        out += [r * 8 + c for r, c in cells]
    return out


ZIGZAG = _zigzag()
assert ZIGZAG[:10] == [0, 1, 8, 16, 9, 2, 3, 10, 17, 24] and sorted(ZIGZAG) == list(range(64))

# T.81 Annex K.1, natural order.
STD_LUMA = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55,
    14, 13, 16, 24, 40, 57, 69, 56, 14, 17, 22, 29, 51, 87, 80, 62,
    18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113, 92,
    49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
]
STD_CHROMA = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99,
    24, 26, 56, 99, 99, 99, 99, 99, 47, 66, 99, 99, 99, 99, 99, 99,
] + [99] * 32


def ceil_div(a, b):
    return -(-a // b)


# ------------------------------------------------------------------------------------------ geometry
class Geometry:
    """Frame geometry exactly as T.81 defines it (A.1.1, B.2.3)."""

    def __init__(self, width, height, comps):
        self.w, self.h = width, height
        self.comps = comps  # [(id, h, v, tq)]
        self.hmax = max(c[1] for c in comps)
        self.vmax = max(c[2] for c in comps)
        self.dw = [ceil_div(width * c[1], self.hmax) for c in comps]
        self.dh = [ceil_div(height * c[2], self.vmax) for c in comps]
        self.bw = [ceil_div(d, 8) for d in self.dw]  # real blocks across
        self.bh = [ceil_div(d, 8) for d in self.dh]
        self.mcus_x = ceil_div(width, 8 * self.hmax)
        self.mcus_y = ceil_div(height, 8 * self.vmax)
        # Blocks an interleaved scan reaches, real or not.
        self.pbw = [self.mcus_x * c[1] for c in comps]
        self.pbh = [self.mcus_y * c[2] for c in comps]


def downsample(plane, fx, fy, dw, dh):
    """Box-average a full-size plane down by whole factors, replicating the edge."""
    h, w = plane.shape
    padded = np.pad(plane.astype(np.float64), ((0, dh * fy - h), (0, dw * fx - w)), mode="edge")
    return np.rint(padded.reshape(dh, fy, dw, fx).mean(axis=(1, 3))).astype(np.uint8)


def component_planes(geom, full_planes):
    """The sample plane of each component at its own resolution, from full-size planes."""
    out = []
    for i, c in enumerate(geom.comps):
        out.append(downsample(full_planes[i], geom.hmax // c[1], geom.vmax // c[2], geom.dw[i], geom.dh[i]))
    return out


def forward_blocks(plane, table, pbw, pbh):
    """Quantised DCT blocks of a plane, shape (pbh, pbw, 64) in natural order. Padding replicates the edge."""
    h, w = plane.shape
    padded = np.pad(plane, ((0, pbh * 8 - h), (0, pbw * 8 - w)), mode="edge").astype(np.float64) - 128.0
    blocks = padded.reshape(pbh, 8, pbw, 8).transpose(0, 2, 1, 3)
    freq = dctn(blocks, type=2, norm="ortho", axes=(2, 3))
    q = np.array(table, dtype=np.float64).reshape(8, 8)
    return np.floor(freq / q + 0.5).astype(np.int32).reshape(pbh, pbw, 64)


# ------------------------------------------------------------------------------------- Huffman tables
class HuffTable:
    """A Huffman table: counts of codes per length (index 1..16) and the symbols in code order."""

    def __init__(self, counts, symbols):
        assert len(counts) == 17 and sum(counts) == len(symbols) <= 256
        self.counts, self.symbols = list(counts), list(symbols)
        self.code = {}
        code, k = 0, 0
        for length in range(1, 17):
            for _ in range(counts[length]):
                self.code[symbols[k]] = (code, length)
                code += 1
                k += 1
            assert code < (1 << length) or counts[length] == 0 and code <= (1 << length), "over-subscribed"
            code <<= 1
        for sym, (c, length) in self.code.items():
            assert c != (1 << length) - 1, "the all-ones code is reserved"

    def dht(self, cls, ident):
        return bytes([(cls << 4) | ident]) + bytes(self.counts[1:]) + bytes(self.symbols)


def make_table(freq, strategy):
    """A table that can code every symbol in `freq`.

    "skewed": the most frequent symbols get the shortest codes, one length each from 2 up, and every
    symbol beyond the fourteenth gets 16 bits, so that the long-code path of a decoder is used.
    "flat": all symbols get 8 bits.
    "short": as skewed, but the lengths stop at 9 bits (symbols beyond the eighth share 9).
    """
    syms = sorted(freq, key=lambda s: (-freq[s], s))
    n = len(syms)
    counts = [0] * 17
    if strategy == "flat":
        assert n <= 255
        counts[8] = n
    elif strategy == "skewed":
        for rank in range(n):
            counts[min(rank + 2, 16)] += 1
    elif strategy == "short":
        for rank in range(n):
            counts[min(rank + 2, 9)] += 1
    else:
        raise ValueError(strategy)
    # Symbols in order of code length, ties in frequency order: that is the order of `syms`.
    return HuffTable(counts, syms)


# --------------------------------------------------------------------------------------- bit emission
class BitWriter:
    def __init__(self):
        self.out = bytearray()
        self.acc = 0
        self.n = 0

    def put(self, value, nbits):
        if nbits == 0:
            return
        assert 0 <= value < (1 << nbits), (value, nbits)
        self.acc = (self.acc << nbits) | value
        self.n += nbits
        while self.n >= 8:
            byte = (self.acc >> (self.n - 8)) & 0xFF
            self.out.append(byte)
            if byte == 0xFF:
                self.out.append(0)  # byte stuffing
            self.n -= 8
        self.acc &= (1 << self.n) - 1

    def flush(self):
        if self.n:
            self.put((1 << (8 - self.n)) - 1, 8 - self.n)  # pad with ones


def emit_scan(events, tables, fill=False):
    """Entropy-coded bytes for a list of events.

    ("s", cls, id, symbol): a Huffman symbol; ("b", value, nbits): raw bits; ("r",): a restart marker.
    """
    bw = BitWriter()
    rst = 0
    for ev in events:
        if ev[0] == "s":
            code, length = tables[(ev[1], ev[2])].code[ev[3]]
            bw.put(code, length)
        elif ev[0] == "b":
            bw.put(ev[1], ev[2])
        else:
            bw.flush()
            if fill:
                bw.out += b"\xff"
            bw.out += bytes([0xFF, 0xD0 + rst])
            rst = (rst + 1) & 7
    bw.flush()
    return bytes(bw.out)


# ---------------------------------------------------------------------------------------- scan events
def mcu_list(geom, scan_comps):
    """The MCUs of a scan: each a list of (component, bx, by) in coding order."""
    mcus = []
    if len(scan_comps) == 1:
        c = scan_comps[0]
        for by in range(geom.bh[c]):
            for bx in range(geom.bw[c]):
                mcus.append([(c, bx, by)])
    else:
        for my in range(geom.mcus_y):
            for mx in range(geom.mcus_x):
                blocks = []
                for c in scan_comps:
                    h, v = geom.comps[c][1], geom.comps[c][2]
                    for dy in range(v):
                        for dx in range(h):
                            blocks.append((c, mx * h + dx, my * v + dy))
                mcus.append(blocks)
    return mcus


def _category(value):
    return abs(value).bit_length()


def _magnitude_bits(value, size):
    return value if value >= 0 else value + (1 << size) - 1


def _dc_events(ev, cls_id, diff):
    size = _category(diff)
    ev.append(("s", 0, cls_id, size))
    if size:
        ev.append(("b", _magnitude_bits(diff, size), size))


class _Run:
    """Progressive AC state: the pending end-of-band run and its correction bits."""

    def __init__(self):
        self.eobrun = 0
        self.be = []


def _emit_eobrun(ev, st, ac_id):
    if st.eobrun > 0:
        nbits = st.eobrun.bit_length() - 1
        ev.append(("s", 1, ac_id, nbits << 4))
        if nbits:
            ev.append(("b", st.eobrun & ((1 << nbits) - 1), nbits))
        st.eobrun = 0
        for bit in st.be:
            ev.append(("b", bit, 1))
        st.be = []


def _zz(block):
    return [int(block[ZIGZAG[k]]) for k in range(64)]


def scan_events(geom, coefs, scan, restart):
    """Events for one scan. `scan` has comps, ss, se, ah, al, dc, ac (table ids per component in the scan)."""
    comps, ss, se, ah, al = scan["comps"], scan["ss"], scan["se"], scan["ah"], scan["al"]
    dc_ids, ac_ids = scan.get("dc", [0] * len(comps)), scan.get("ac", [0] * len(comps))
    progressive = scan.get("progressive", False)
    ev = []
    last_dc = [0] * len(comps)
    st = _Run()
    for n, blocks in enumerate(mcu_list(geom, comps)):
        if restart and n and n % restart == 0:
            if progressive and ss > 0:
                _emit_eobrun(ev, st, ac_ids[0])
            ev.append(("r",))
            last_dc = [0] * len(comps)
            st = _Run()
        for c, bx, by in blocks:
            si = comps.index(c)
            blk = coefs[c][by, bx]
            if not progressive:
                diff = int(blk[0]) - last_dc[si]
                last_dc[si] = int(blk[0])
                _dc_events(ev, dc_ids[si], diff)
                zz = _zz(blk)
                run = 0
                for k in range(1, 64):
                    if zz[k] == 0:
                        run += 1
                        continue
                    while run > 15:
                        ev.append(("s", 1, ac_ids[si], 0xF0))
                        run -= 16
                    size = _category(zz[k])
                    ev.append(("s", 1, ac_ids[si], (run << 4) | size))
                    ev.append(("b", _magnitude_bits(zz[k], size), size))
                    run = 0
                if run > 0:
                    ev.append(("s", 1, ac_ids[si], 0x00))
            elif ss == 0 and ah == 0:
                v = int(blk[0]) >> al
                diff = v - last_dc[si]
                last_dc[si] = v
                _dc_events(ev, dc_ids[si], diff)
            elif ss == 0:
                ev.append(("b", (int(blk[0]) >> al) & 1, 1))
            elif ah == 0:
                _ac_first(ev, st, _zz(blk), ss, se, al, ac_ids[0])
            else:
                _ac_refine(ev, st, _zz(blk), ss, se, al, ac_ids[0])
    if progressive and ss > 0:
        _emit_eobrun(ev, st, ac_ids[0])
    return ev


def _ac_first(ev, st, zz, ss, se, al, ac_id):
    r = 0
    for k in range(ss, se + 1):
        t = zz[k]
        if t == 0:
            r += 1
            continue
        # Point transform: division with rounding towards zero.
        mag = abs(t) >> al
        if mag == 0:
            r += 1
            continue
        _emit_eobrun(ev, st, ac_id)
        while r > 15:
            ev.append(("s", 1, ac_id, 0xF0))
            r -= 16
        size = mag.bit_length()
        ev.append(("s", 1, ac_id, (r << 4) | size))
        value = mag if t > 0 else (~mag) & ((1 << size) - 1)
        ev.append(("b", value, size))
        r = 0
    if r > 0:
        st.eobrun += 1
        if st.eobrun == 0x7FFF:
            _emit_eobrun(ev, st, ac_id)


MAX_CORR_BITS = 1000


def _ac_refine(ev, st, zz, ss, se, al, ac_id):
    absv = {}
    eob = 0
    for k in range(ss, se + 1):
        t = abs(zz[k]) >> al
        absv[k] = t
        if t == 1:
            eob = k  # the last coefficient that becomes non-zero in this scan
    r = 0
    br = []  # correction bits of this block, waiting for the symbol they belong to
    for k in range(ss, se + 1):
        t = absv[k]
        if t == 0:
            r += 1
            continue
        while r > 15 and k <= eob:
            _emit_eobrun(ev, st, ac_id)
            ev.append(("s", 1, ac_id, 0xF0))
            r -= 16
            ev.extend(("b", bit, 1) for bit in br)
            br = []
        if t > 1:
            br.append(t & 1)  # already non-zero: only a correction bit
            continue
        _emit_eobrun(ev, st, ac_id)
        ev.append(("s", 1, ac_id, (r << 4) | 1))
        ev.append(("b", 0 if zz[k] < 0 else 1, 1))
        ev.extend(("b", bit, 1) for bit in br)
        br = []
        r = 0
    if r > 0 or br:
        st.eobrun += 1
        st.be += br
        if st.eobrun == 0x7FFF or len(st.be) > MAX_CORR_BITS - 63:
            _emit_eobrun(ev, st, ac_id)


# ------------------------------------------------------------------------------------------ segments
def seg(marker, payload):
    return bytes([0xFF, marker]) + struct.pack(">H", len(payload) + 2) + payload


def soi():
    return b"\xff\xd8"


def eoi():
    return b"\xff\xd9"


def dqt(tables):
    """tables: [(id, values in natural order, precision 0 or 1)]; stored in zigzag order."""
    body = b""
    for ident, values, precision in tables:
        body += bytes([(precision << 4) | ident])
        for k in range(64):
            v = values[ZIGZAG[k]]
            body += bytes([v]) if precision == 0 else struct.pack(">H", v)
    return seg(0xDB, body)


def sof(kind, geom, precision=8):
    body = struct.pack(">BHHB", precision, geom.h, geom.w, len(geom.comps))
    for cid, h, v, tq in geom.comps:
        body += bytes([cid, (h << 4) | v, tq])
    return seg(0xC0 + kind, body)


def dri(n):
    return seg(0xDD, struct.pack(">H", n))


def sos(geom, scan):
    comps = scan["comps"]
    dc_ids, ac_ids = scan.get("dc", [0] * len(comps)), scan.get("ac", [0] * len(comps))
    body = bytes([len(comps)])
    for i, c in enumerate(comps):
        body += bytes([geom.comps[c][0], (dc_ids[i] << 4) | ac_ids[i]])
    body += bytes([scan["ss"], scan["se"], (scan["ah"] << 4) | scan["al"]])
    return seg(0xDA, body)


def app0_jfif(units=1, xd=72, yd=72, version=(1, 1), thumb=b""):
    body = b"JFIF\0" + bytes(version) + bytes([units]) + struct.pack(">HH", xd, yd) + b"\0\0" + thumb
    return seg(0xE0, body)


def app1_exif(tiff):
    return seg(0xE1, b"Exif\0\0" + tiff)


def app2_icc_chunks(profile, per_chunk=60000, order=None, count=None, seqs=None):
    """APP2 segments carrying an ICC profile in chunks; `order`, `count` and `seqs` allow damaged sets."""
    parts = [profile[i : i + per_chunk] for i in range(0, len(profile), per_chunk)] or [b""]
    n = len(parts)
    out = []
    for i in order if order is not None else range(n):
        seq = seqs[i] if seqs is not None else i + 1
        out.append(seg(0xE2, b"ICC_PROFILE\0" + bytes([seq, count if count is not None else n]) + parts[i]))
    return b"".join(out)


def app14_adobe(transform, version=100, flags0=0, flags1=0):
    return seg(0xEE, b"Adobe" + struct.pack(">HHHB", version, flags0, flags1, transform))


def com(text):
    return seg(0xFE, text)


def exif_block(orientation=None, dpi=None, big=False, unit=2):
    """A TIFF-structured EXIF block with IFD0 holding the orientation and/or the resolution."""
    e = ">" if big else "<"
    tags = []
    if orientation is not None:
        tags.append((0x0112, 3, 1, struct.pack(e + "H", orientation) + b"\0\0"))
    if dpi is not None:
        tags.append((0x011A, 5, 1, ("heap", struct.pack(e + "II", dpi, 1))))
        tags.append((0x011B, 5, 1, ("heap", struct.pack(e + "II", dpi, 1))))
        tags.append((0x0128, 3, 1, struct.pack(e + "H", unit) + b"\0\0"))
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


# ------------------------------------------------------------------------------------- whole files
def encode(geom, coefs, quant, scans, sof_kind=0, restart=0, strategy="skewed", dht="per-scan",
           pre=b"", between=None, tail=b"", fill=False, dqt_precision=0, dqt_split=False, end=True,
           raw_after_scan=None, tables=None):
    """Write a JPEG.

    geom: Geometry. coefs: per component (pbh, pbw, 64) quantised coefficients, natural order.
    quant: {tq: natural-order values}. scans: [{comps, ss, se, ah, al, dc, ac, progressive}] or
    {"raw": bytes} (inserted as is) or {"quant": (tq, values, precision)} (a DQT, also changing what
    components that meet it later latch). `pre`: segments after SOI (APPn, comments). `tail` follows EOI.
    `tables`: {(class, id): HuffTable} to use for every scan, written in one DHT before the first scan,
    instead of tables built from the symbols of the image (so that several images can share them).
    """
    out = bytearray(soi() + pre)
    tables_def = [(tq, quant[tq], dqt_precision) for tq in sorted(quant)]
    if dqt_split:
        for t in tables_def:
            out += dqt([t])
    else:
        out += dqt(tables_def)
    out += sof(sof_kind, geom)
    if restart:
        out += dri(restart)
    real = [s for s in scans if "comps" in s]
    # Tables per scan: symbol frequencies per (class, id).
    all_events = []
    for s in real:
        s.setdefault("progressive", sof_kind == 2)
        all_events.append(scan_events(geom, coefs, s, s.get("restart", restart)))
    freqs = []
    for evs in all_events:
        f = {}
        for e in evs:
            if e[0] == "s":
                d = f.setdefault((e[1], e[2]), {})
                d[e[3]] = d.get(e[3], 0) + 1
        freqs.append(f)
    if tables is not None:
        dht = "upfront"
        shared = tables
        out += seg(0xC4, b"".join(t.dht(k[0], k[1]) for k, t in sorted(shared.items())))
    elif dht == "upfront":
        union = {}
        for f in freqs:
            for key, d in f.items():
                u = union.setdefault(key, {})
                for sym, n in d.items():
                    u[sym] = u.get(sym, 0) + n
        shared = {key: make_table(d, strategy) for key, d in union.items()}
        out += seg(0xC4, b"".join(t.dht(k[0], k[1]) for k, t in sorted(shared.items())))
    i = 0
    current_interval = restart
    for step in scans:
        if "raw" in step:
            out += step["raw"]
            continue
        if "quant" in step:
            tq, values, precision = step["quant"]
            out += dqt([(tq, values, precision)])
            continue
        if step.get("restart", restart) != current_interval:
            current_interval = step.get("restart", restart)
            out += dri(current_interval)
        tables = shared if dht == "upfront" else {k: make_table(d, strategy) for k, d in freqs[i].items()}
        if dht != "upfront":
            # one DHT segment per scan; a table used by both classes with the same id is two tables
            out += seg(0xC4, b"".join(t.dht(k[0], k[1]) for k, t in sorted(tables.items())))
        out += sos(geom, step)
        out += emit_scan(all_events[i], tables, fill=fill)
        if raw_after_scan is not None and i in raw_after_scan:
            out += raw_after_scan[i]
        i += 1
    if end:
        out += eoi()
    out += tail
    return bytes(out)


# ------------------------------------------------------------------------------ the decoder's model
def descale(x, n):
    return (x + (1 << (n - 1))) >> n


def idct_islow(coef, quant):
    """libjpeg's jpeg_idct_islow on blocks: coef (N, 64) natural order, quant (64,) -> (N, 8, 8) uint8.

    Pass 1 on columns (scaled by 2**2), pass 2 on rows, constants with 13 bits, rounding by adding
    half before shifting; no zero-column shortcut is needed because it computes the same values.
    """
    c = (coef.astype(np.int64) * np.asarray(quant, dtype=np.int64)).reshape(-1, 8, 8)

    def one_d(x, axis_rows, shift):
        # x: int64 array; the 8 inputs are taken along `axis_rows`.
        i = [np.take(x, k, axis=axis_rows) for k in range(8)]
        z1 = (i[2] + i[6]) * 4433
        t2 = z1 + i[6] * -15137
        t3 = z1 + i[2] * 6270
        t0 = (i[0] + i[4]) << 13
        t1 = (i[0] - i[4]) << 13
        t10, t13, t11, t12 = t0 + t3, t0 - t3, t1 + t2, t1 - t2
        a0, a1, a2, a3 = i[7], i[5], i[3], i[1]
        z1, z2, z3, z4 = a0 + a3, a1 + a2, a0 + a2, a1 + a3
        z5 = (z3 + z4) * 9633
        a0, a1, a2, a3 = a0 * 2446, a1 * 16819, a2 * 25172, a3 * 12299
        z1, z2, z3, z4 = z1 * -7373, z2 * -20995, z3 * -16069, z4 * -3196
        z3, z4 = z3 + z5, z4 + z5
        a0, a1, a2, a3 = a0 + z1 + z3, a1 + z2 + z4, a2 + z2 + z3, a3 + z1 + z4
        outs = [t10 + a3, t11 + a2, t12 + a1, t13 + a0, t13 - a0, t12 - a1, t11 - a2, t10 - a3]
        return np.stack([descale(o, shift) for o in outs], axis=axis_rows)

    ws = one_d(c, 1, 11)  # columns: the inputs run down axis 1 (rows of the block)
    out = one_d(ws, 2, 18)  # rows: the inputs run along axis 2
    return np.clip(out + 128, 0, 255).astype(np.uint8)


def blocks_to_plane(coefs, quant, bw, bh, dw, dh):
    """Inverse-transform the real blocks (bh x bw) of a component into its plane, cropped to dw x dh."""
    real = coefs[:bh, :bw].reshape(-1, 64)
    parts = [idct_islow(real[i : i + 8192], quant) for i in range(0, len(real), 8192)]
    px = np.concatenate(parts).reshape(bh, bw, 8, 8).transpose(0, 2, 1, 3).reshape(bh * 8, bw * 8)
    return px[:dh, :dw]


def up_h2v1(p):
    dh, dw = p.shape
    p = p.astype(np.int64)
    out = np.zeros((dh, 2 * dw), np.int64)
    out[:, 0] = p[:, 0]
    out[:, 1] = (3 * p[:, 0] + p[:, 1] + 2) >> 2
    for i in range(1, dw - 1):
        out[:, 2 * i] = (3 * p[:, i] + p[:, i - 1] + 1) >> 2
        out[:, 2 * i + 1] = (3 * p[:, i] + p[:, i + 1] + 2) >> 2
    out[:, 2 * dw - 2] = (3 * p[:, dw - 1] + p[:, dw - 2] + 1) >> 2
    out[:, 2 * dw - 1] = p[:, dw - 1]
    return out


def up_h1v2(p):
    dh, dw = p.shape
    p = p.astype(np.int64)
    out = np.zeros((2 * dh, dw), np.int64)
    for r in range(dh):
        out[2 * r] = (3 * p[r] + p[max(r - 1, 0)] + 1) >> 2
        out[2 * r + 1] = (3 * p[r] + p[min(r + 1, dh - 1)] + 2) >> 2
    return out


def up_h2v2(p):
    dh, dw = p.shape
    p = p.astype(np.int64)
    out = np.zeros((2 * dh, 2 * dw), np.int64)
    for r in range(dh):
        for v in (0, 1):
            far = p[max(r - 1, 0)] if v == 0 else p[min(r + 1, dh - 1)]
            cs = 3 * p[r] + far
            o = out[2 * r + v]
            o[0] = (cs[0] * 4 + 8) >> 4
            o[1] = (cs[0] * 3 + cs[1] + 7) >> 4
            o[2 : 2 * dw - 2 : 2] = (cs[1:-1] * 3 + cs[:-2] + 8) >> 4
            o[3 : 2 * dw - 2 : 2] = (cs[1:-1] * 3 + cs[2:] + 7) >> 4
            o[2 * dw - 2] = (cs[dw - 1] * 3 + cs[dw - 2] + 8) >> 4
            o[2 * dw - 1] = (cs[dw - 1] * 4 + 7) >> 4
    return out


def upsample(plane, h, v, hmax, vmax):
    """The full-size plane of a component with sampling h x v in a frame with maxima hmax x vmax."""
    dh, dw = plane.shape
    if h == hmax and v == vmax:
        return plane.astype(np.int64)
    if h * 2 == hmax and v == vmax:
        return up_h2v1(plane) if dw > 2 else np.repeat(plane, 2, axis=1).astype(np.int64)
    if h == hmax and v * 2 == vmax:
        return up_h1v2(plane)
    if h * 2 == hmax and v * 2 == vmax:
        return up_h2v2(plane) if dw > 2 else np.repeat(np.repeat(plane, 2, axis=1), 2, axis=0).astype(np.int64)
    assert hmax % h == 0 and vmax % v == 0
    return np.repeat(np.repeat(plane, hmax // h, axis=1), vmax // v, axis=0).astype(np.int64)


def ycc_to_rgb(y, cb, cr):
    """jdcolor.c: 16-bit fixed point, tables indexed by the 8-bit chroma values."""
    x = np.arange(256, dtype=np.int64) - 128
    cr_r = (91881 * x + 32768) >> 16
    cb_b = (116130 * x + 32768) >> 16
    cr_g = -46802 * x
    cb_g = -22554 * x + 32768
    y, cb, cr = y.astype(np.int64), cb.astype(np.int64), cr.astype(np.int64)
    r = np.clip(y + cr_r[cr], 0, 255)
    g = np.clip(y + ((cb_g[cb] + cr_g[cr]) >> 16), 0, 255)
    b = np.clip(y + cb_b[cb], 0, 255)
    return np.stack([r, g, b], axis=-1).astype(np.uint8)


def model_pixels(geom, coefs, quants, space):
    """What libjpeg-turbo returns for these coefficients. `quants[i]` is the table component i latched.
    space: "grey", "rgb" (components are already R, G, B) or "ycc"."""
    full = []
    for i, (cid, h, v, tq) in enumerate(geom.comps):
        plane = blocks_to_plane(coefs[i], quants[i], geom.bw[i], geom.bh[i], geom.dw[i], geom.dh[i])
        full.append(upsample(plane, h, v, geom.hmax, geom.vmax)[: geom.h, : geom.w])
    if space == "grey":
        return full[0].astype(np.uint8)
    if space == "rgb":
        return np.stack(full, axis=-1).astype(np.uint8)
    return ycc_to_rgb(*full)
