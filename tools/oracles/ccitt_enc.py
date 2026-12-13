"""CCITT bilevel encoders for the TIFF oracle: modified Huffman rows, Group 3 (T.4, one- and
two-dimensional) and Group 4 (T.6). Written from the Recommendations; the code tables are the ones the
Rust decoder uses (crates/wanjiru-codecs/src/tiff/ccitt_tables.rs, generated from an independent
source), so that a wrong table could not hide: libtiff decodes everything built here
(make_tiff_corpus.py --verify).

A row is a numpy array of 0 (white) and 1 (black).
"""
import bisect
import os
import re

import numpy as np

_TABLES = os.path.join(
    os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))),
    "crates", "wanjiru-codecs", "src", "tiff", "ccitt_tables.rs",
)


def _load():
    text = open(_TABLES, encoding="utf-8").read()
    out = {}
    for colour in ("WHITE", "BLACK"):
        block = text.split(f"pub(super) const {colour}:")[1].split("];")[0]
        out[colour] = {int(r): format(int(c, 2), f"0{int(n)}b") for r, n, c in re.findall(r"\((\d+), (\d+), 0b([01]+)\)", block)}
    return out


CODES = _load()
EOL = "000000000001"
MODE_PASS = "0001"
MODE_HORIZONTAL = "001"
VERTICAL = {0: "1", 1: "011", 2: "000011", 3: "0000011", -1: "010", -2: "000010", -3: "0000010"}


def run_bits(black, n):
    """The code words of a run of `n` pixels: make-up codes then a terminating code."""
    table = CODES["BLACK" if black else "WHITE"]
    out = []
    while n >= 2624:  # more than the largest make-up code and a terminating code
        out.append(table[2560])
        n -= 2560
    if n >= 64:
        out.append(table[n // 64 * 64])
        n %= 64
    out.append(table[n])
    return "".join(out)


def runs_of(row):
    """Alternating run lengths of a row, white first (the first may be 0)."""
    a = np.asarray(row, dtype=np.int8)
    if a.size == 0:
        return [0]
    bounds = np.concatenate(([0], np.flatnonzero(np.diff(a)) + 1, [a.size]))
    runs = np.diff(bounds).tolist()
    return [0] + runs if a[0] == 1 else runs


def row_1d(row):
    return "".join(run_bits(i % 2 == 1, n) for i, n in enumerate(runs_of(row)))


def _black_runs(row):
    """Starts and ends (exclusive) of the black runs of a row, as two lists."""
    a = np.asarray(row, dtype=np.int8)
    edge = np.diff(np.concatenate(([0], a, [0])))
    return np.flatnonzero(edge == 1).tolist(), np.flatnonzero(edge == -1).tolist()


def _first_other(runs, w, start, colour):
    """First x >= start with row[x] != colour; w if none."""
    if start >= w:
        return w
    starts, ends = runs
    i = bisect.bisect_right(ends, start)  # the first black run that ends after `start`
    inside = i < len(starts) and starts[i] <= start
    if colour == 0:  # looking for black
        return start if inside else (starts[i] if i < len(starts) else w)
    return ends[i] if inside else start  # looking for white


def row_2d(row, ref):
    """The two-dimensional code of `row` against the row above, T.4 4.2."""
    w = len(row)
    cur, old = _black_runs(row), _black_runs(ref)
    bits = []
    a0 = -1
    colour = 0
    while a0 < w:
        a1 = _first_other(cur, w, a0 + 1, colour)
        a2 = _first_other(cur, w, a1 + 1, colour ^ 1) if a1 < w else w
        # b1: first changing element on the reference row right of a0, of the colour opposite to a0's
        # (the start of a black run if a0 is white, its end if a0 is black); b2: the next change.
        starts, ends = old
        if colour == 0:
            i = bisect.bisect_left(starts, a0 + 1)
            b1 = starts[i] if i < len(starts) else w
            b2 = ends[i] if i < len(starts) else w
        else:
            i = bisect.bisect_left(ends, a0 + 1)
            b1 = ends[i] if i < len(ends) else w
            b2 = (starts[i + 1] if i + 1 < len(starts) else w) if i < len(ends) else w
        if b1 >= w:
            b2 = w
        if b2 < a1:
            bits.append(MODE_PASS)
            a0 = b2
        elif abs(a1 - b1) <= 3:
            bits.append(VERTICAL[a1 - b1])
            a0 = a1
            colour ^= 1
        else:
            start = max(a0, 0)
            bits.append(MODE_HORIZONTAL + run_bits(colour == 1, a1 - start) + run_bits(colour == 0, a2 - a1))
            a0 = a2
    return "".join(bits)


def pack(bits, fill_order=1):
    """A string of 0 and 1 as bytes, most significant bit first (least first if fill_order is 2),
    padded with zeros."""
    bits += "0" * (-len(bits) % 8)
    chunks = (bits[i:i + 8] for i in range(0, len(bits), 8))
    if fill_order == 2:
        chunks = (c[::-1] for c in chunks)
    return bytes(int(c, 2) for c in chunks)


def encode_rle(rows):
    """Compression 2: every row byte-aligned, no end-of-line codes."""
    return b"".join(pack(row_1d(r)) for r in rows)


def encode_g3(rows, two_d=False, k=4, fill_to_byte=False, rtc=True, leading_eol=True):
    """Compression 3. Every row is preceded by an end-of-line code (with a tag bit in two-dimensional
    coding); with `fill_to_byte` zeros are inserted so that each end-of-line code ends on a byte
    boundary; `rtc` adds the six closing end-of-line codes."""
    out = []
    size = 0
    ref = None

    def put(s):
        nonlocal size
        out.append(s)
        size += len(s)

    def eol(tag):
        if fill_to_byte:
            n = len(EOL) + (1 if two_d else 0)
            put("0" * (-(size + n) % 8))
        put(EOL + (tag if two_d else ""))

    for i, row in enumerate(rows):
        if leading_eol or i > 0:
            one_dimensional = (not two_d) or ref is None or i % k == 0
            eol("1" if one_dimensional else "0")
        else:
            one_dimensional = True
        put(row_1d(row) if one_dimensional else row_2d(row, ref))
        ref = row
    if rtc:
        for _ in range(6):
            eol("1")
    return pack("".join(out))


def encode_g4(rows, eofb=True):
    """Compression 4: two-dimensional rows against the one above; the first reference row is white."""
    out = []
    ref = np.zeros(len(rows[0]), dtype=np.uint8)
    for row in rows:
        out.append(row_2d(row, ref))
        ref = row
    if eofb:
        out.append(EOL + EOL)
    return pack("".join(out))
