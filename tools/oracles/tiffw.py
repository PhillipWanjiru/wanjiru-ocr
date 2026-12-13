"""A TIFF writer for the oracle: its own encoders, so that the files do not depend on the decoder
under test or on any library that decodes them.

    frame = Frame(width, height, ...)  # tags and the compressed pieces
    data = build([frame, ...], order="<")

`Frame.tags` is a dict from tag number to `(type, values)`; the writer places values that do not fit
in four bytes after the directory, writes the offsets and byte counts of the pieces itself (unless
told otherwise) and chains the directories. Hostile files are made by overriding any of it.
"""
import struct
import zlib

import numpy as np

import ccitt_enc

BYTE, ASCII, SHORT, LONG, RATIONAL, SBYTE, UNDEFINED, SSHORT, SLONG, SRATIONAL, FLOAT, DOUBLE = range(1, 13)
SIZE = {BYTE: 1, ASCII: 1, SHORT: 2, LONG: 4, RATIONAL: 8, SBYTE: 1, UNDEFINED: 1, SSHORT: 2, SLONG: 4,
        SRATIONAL: 8, FLOAT: 4, DOUBLE: 8}

# Tags.
IMAGE_WIDTH, IMAGE_LENGTH, BITS_PER_SAMPLE, COMPRESSION, PHOTOMETRIC = 256, 257, 258, 259, 262
FILL_ORDER, STRIP_OFFSETS, ORIENTATION, SAMPLES_PER_PIXEL, ROWS_PER_STRIP = 266, 273, 274, 277, 278
STRIP_BYTE_COUNTS, X_RESOLUTION, Y_RESOLUTION, PLANAR, T4_OPTIONS, T6_OPTIONS = 279, 282, 283, 284, 292, 293
RESOLUTION_UNIT, PREDICTOR, COLOUR_MAP, TILE_WIDTH, TILE_LENGTH = 296, 317, 320, 322, 323
TILE_OFFSETS, TILE_BYTE_COUNTS, EXTRA_SAMPLES, SAMPLE_FORMAT, JPEG_TABLES = 324, 325, 338, 339, 347
YCBCR_COEFFICIENTS, YCBCR_SUBSAMPLING, YCBCR_POSITIONING, REFERENCE_BLACK_WHITE = 529, 530, 531, 532
ICC_PROFILE = 34675


def pack_values(kind, values, order):
    e = order
    if kind in (BYTE, ASCII, UNDEFINED, SBYTE):
        return bytes(values) if not isinstance(values, bytes) else values
    if kind == SHORT:
        return b"".join(struct.pack(e + "H", v) for v in values)
    if kind == LONG:
        return b"".join(struct.pack(e + "I", v) for v in values)
    if kind == RATIONAL:
        return b"".join(struct.pack(e + "II", n, d) for n, d in values)
    if kind == SSHORT:
        return b"".join(struct.pack(e + "h", v) for v in values)
    if kind == SLONG:
        return b"".join(struct.pack(e + "i", v) for v in values)
    raise ValueError(kind)


class Frame:
    def __init__(self, tags=None, pieces=None, tiled=False):
        self.tags = dict(tags or {})
        self.pieces = list(pieces or [])  # the compressed strips or tiles
        self.tiled = tiled
        self.offsets = None  # override the offsets written
        self.counts = None  # override the byte counts written
        self.omit_counts = False
        self.extra_entries = []  # raw (tag, type, count, value bytes) entries added as they are
        self.pad_pieces = 0  # junk bytes after every piece
        self.next_override = None  # replace the link to the next directory
        self.order = None  # the order the pieces are written in: a permutation of range(len(pieces))
        self.same = {}  # piece -> the piece whose bytes it shares (and which is not written again)
        self.offset_type = LONG  # the type of the offsets and of the byte counts: SHORT or LONG
        self.count_type = LONG
        self.ifd_first = False  # write the directory before the data instead of after


def _write_pieces(out, frame):
    """Append the pieces of a frame to `out`; the offsets and byte counts, in the order of the pieces."""
    n = len(frame.pieces)
    order = frame.order if frame.order is not None else list(range(n))
    at, size = {}, {}
    for i in order:
        if i in frame.same:
            continue
        if len(out) % 2:
            out += b"\0"
        at[i], size[i] = len(out), len(frame.pieces[i])
        out += frame.pieces[i]
        out += b"\xA5" * frame.pad_pieces
    for i, j in frame.same.items():
        at[i], size[i] = at[j], size[j]
    return [at[i] for i in range(n)], [size[i] for i in range(n)]


def _entries(frame, offsets, counts, e):
    """The directory entries of a frame: (tag, type, count, value bytes), in tag order, then any raw
    entries the frame carries."""
    tags = dict(frame.tags)
    off_tag, cnt_tag = (TILE_OFFSETS, TILE_BYTE_COUNTS) if frame.tiled else (STRIP_OFFSETS, STRIP_BYTE_COUNTS)
    if frame.pieces or frame.offsets is not None:
        tags[off_tag] = (frame.offset_type, frame.offsets if frame.offsets is not None else offsets)
        if not frame.omit_counts:
            tags[cnt_tag] = (frame.count_type, frame.counts if frame.counts is not None else counts)
    entries = []
    for tag in sorted(tags):
        kind, values = tags[tag]
        data = pack_values(kind, values, e)
        entries.append((tag, kind, len(data) // SIZE[kind], data))
    return entries + list(frame.extra_entries)


def _directory(entries, ifd, e):
    """The bytes of a directory placed at `ifd`: the count, the entries, a link of 0 and the values that
    do not fit in an entry. Also where the link is, relative to the start."""
    out = bytearray(struct.pack(e + "H", len(entries)))
    heap_at = ifd + 2 + 12 * len(entries) + 4
    heap = bytearray()
    for tag, kind, count, data in entries:
        out += struct.pack(e + "HHI", tag, kind, count)
        if len(data) <= 4:
            out += data.ljust(4, b"\0")
        else:
            if (heap_at + len(heap)) % 2:
                heap += b"\0"
            out += struct.pack(e + "I", heap_at + len(heap))
            heap += data
    link = len(out)
    out += struct.pack(e + "I", 0)
    out += heap
    return bytes(out), link


def build(frames, order="<", header_override=None, junk_before=b""):
    """The bytes of a TIFF with the given frames."""
    e = order
    out = bytearray(b"II*\0" if e == "<" else b"MM\0*")
    out += b"\0\0\0\0"  # the first directory's position, filled in below
    out += junk_before
    link_at = 4  # where the link to the next directory is written
    own_link = False  # the previous frame sets its own link
    for frame in frames:
        n = len(frame.pieces)
        if frame.ifd_first:
            # The size of a directory does not depend on the values of the offsets: measure it with
            # placeholders, put the data after it, then write it for real.
            if len(out) % 2:
                out += b"\0"
            ifd = len(out)
            blob, _ = _directory(_entries(frame, [0] * n, [0] * n, e), ifd, e)
            out += b"\0" * len(blob)
            offsets, counts = _write_pieces(out, frame)
            blob2, link = _directory(_entries(frame, offsets, counts, e), ifd, e)
            assert len(blob2) == len(blob)
            out[ifd:ifd + len(blob2)] = blob2
        else:
            offsets, counts = _write_pieces(out, frame)
            if len(out) % 2:
                out += b"\0"
            ifd = len(out)
            blob, link = _directory(_entries(frame, offsets, counts, e), ifd, e)
            out += blob
        if not own_link:
            struct.pack_into(e + "I", out, link_at, ifd)
        own_link = frame.next_override is not None
        link_at = ifd + link
        if own_link:
            struct.pack_into(e + "I", out, link_at, frame.next_override)
    if header_override is not None:
        out[: len(header_override)] = header_override
    return bytes(out)


# ---- sample packing -------------------------------------------------------------------------------

def pack_row_bits(values, bits):
    """One row of samples (ints below 2**bits) as bytes, most significant bit first."""
    if bits == 8:
        return bytes(np.asarray(values, dtype=np.uint8).tobytes())
    if bits == 16:
        raise ValueError("use pack_row_16")
    s = "".join(format(int(v), f"0{bits}b") for v in values)
    s += "0" * (-len(s) % 8)
    return bytes(int(s[i:i + 8], 2) for i in range(0, len(s), 8))


def pack_row_16(values, order):
    return np.asarray(values, dtype=">u2" if order == ">" else "<u2").tobytes()


def row_bytes(row, bits, order):
    """A row of samples (one per element) in the stored layout."""
    return pack_row_16(row, order) if bits == 16 else pack_row_bits(row, bits)


def predictor_rows(rows, spp, bits):
    """Horizontal differencing: each sample minus the one `spp` places to the left (modulo 2**bits)."""
    out = []
    mask = (1 << bits) - 1
    for r in rows:
        r = np.asarray(r, dtype=np.int64).reshape(-1)
        d = r.copy()
        d[spp:] = (r[spp:] - r[:-spp]) & mask
        out.append(d)
    return out


# ---- compressors ----------------------------------------------------------------------------------

def packbits(data):
    """PackBits with runs of three or more repeated bytes, literals otherwise."""
    out = bytearray()
    i, n = 0, len(data)
    while i < n:
        j = i
        while j + 1 < n and data[j + 1] == data[i] and j - i < 127:
            j += 1
        run = j - i + 1
        if run >= 3:
            out += bytes([257 - run, data[i]])
            i = j + 1
            continue
        k = i
        while k < n and k - i < 128 and not (k + 2 < n and data[k] == data[k + 1] == data[k + 2]):
            k += 1
        if k == i:
            k = i + 1
        out += bytes([k - i - 1]) + bytes(data[i:k])
        i = k
    return bytes(out)


def lzw(data, clear_at=4094, early=True):
    """TIFF LZW, most significant bit first. A table that has `clear_at` entries is cleared, as libtiff
    does at 4094."""
    out = bytearray()
    acc = nbits = 0

    def put(code, width):
        nonlocal acc, nbits
        acc = (acc << width) | code
        nbits += width
        while nbits >= 8:
            out.append((acc >> (nbits - 8)) & 0xFF)
            nbits -= 8
        acc &= (1 << nbits) - 1

    table = {}
    nxt, width = 258, 9
    put(256, width)
    w = None
    for byte in data:
        if w is None:
            w = byte
            continue
        key = (w, byte)
        if key in table:
            w = table[key]
            continue
        put(w, width)
        table[key] = nxt
        nxt += 1
        if nxt >= clear_at:
            put(256, width)
            table = {}
            nxt, width = 258, 9
        elif nxt > (1 << width) - (1 if early else 0) and width < 12:
            width += 1
        w = byte
    if w is not None:
        put(w, width)
        nxt += 1
        if nxt > (1 << width) - (1 if early else 0) and width < 12 and nxt < clear_at:
            width += 1
    put(257, width)
    if nbits:
        out.append((acc << (8 - nbits)) & 0xFF)
    return bytes(out)


def deflate(data, level=6):
    return zlib.compress(bytes(data), level)
