"""Hostile TIFF files for the evil corpus, written byte by byte.

The builder is the smallest one that can say what a hostile file needs: any tag, of any type, with any count
and any value field; directories that lie about their size or link to each other; offsets that point
nowhere. It checks nothing and depends on nothing (not on the decoder, not on a TIFF library): a file is
whatever the case asks for.

Every case states the outcome the TIFF 6.0 specification demands, or, where the specification leaves a reader
free, the policy written in crates/wanjiru-codecs/src/tiff/mod.rs (a policy that is as lenient as libtiff says
so in the case's name or comment). Nothing is recorded from the decoder: a mismatch is a question, and is judged
as a decoder fault or as a wrong expectation.

The cases are in four modules by what they attack: the container (evil_tiff_container), the meaning of the
tags (evil_tiff_model), the compressed data (evil_tiff_streams) and the limits (evil_tiff_limits).
"""
import struct

BYTE, ASCII, SHORT, LONG, RATIONAL, SBYTE, UNDEFINED, SSHORT, SLONG, SRATIONAL, FLOAT, DOUBLE = range(1, 13)
SIZE = {BYTE: 1, ASCII: 1, SHORT: 2, LONG: 4, RATIONAL: 8, SBYTE: 1, UNDEFINED: 1, SSHORT: 2, SLONG: 4,
        SRATIONAL: 8, FLOAT: 4, DOUBLE: 8}

# The error codes of crates/wanjiru-types (the same strings as make_evil_corpus.py).
OK = "ok"
UNKNOWN, UNSUPPORTED_FEATURE = "WNJ-E2001", "WNJ-E2003"
TRUNCATED, CORRUPT, LIMIT_PIXELS, LIMIT_MEMORY = "WNJ-E2004", "WNJ-E2005", "WNJ-E2006", "WNJ-E2007"
LIMIT_FRAMES, LIMIT_RATIO, LIMIT_STRUCTURE = "WNJ-E2008", "WNJ-E2009", "WNJ-E2010"

NUM = {
    "width": 256, "height": 257, "bits": 258, "compression": 259, "photometric": 262, "fill": 266,
    "offsets": 273, "orientation": 274, "spp": 277, "rps": 278, "counts": 279, "xres": 282, "yres": 283,
    "planar": 284, "t4": 292, "t6": 293, "unit": 296, "predictor": 317, "colormap": 320, "tw": 322,
    "th": 323, "toffsets": 324, "tcounts": 325, "extra": 338, "format": 339, "jtables": 347, "icc": 34675,
}


class Raw:
    """An entry written as it is: the count, and the four bytes of the value field (an int is written in the
    byte order of the file, so that it can be an offset)."""

    def __init__(self, count, field=0):
        self.count, self.field = count, field


class End:
    """An offset counted back from the end of the file, so that a case can point exactly at, or past, the end."""

    def __init__(self, back):
        self.back = back


class Dir:
    """A directory with some of its structure overridden: `link` replaces the offset of the next directory (an
    int or an End), `count` replaces the number of entries the directory says it has."""

    def __init__(self, entries, link=None, count=None):
        self.entries, self.link, self.count = entries, link, count


def _pack(kind, values, order):
    if isinstance(values, (bytes, bytearray)):
        return bytes(values)
    if kind in (RATIONAL, SRATIONAL):
        form = "II" if kind == RATIONAL else "ii"
        return b"".join(struct.pack(order + form, n, d) for n, d in values)
    form = {BYTE: "B", ASCII: "B", SHORT: "H", LONG: "I", SBYTE: "b", UNDEFINED: "B", SSHORT: "h",
            SLONG: "i", FLOAT: "f", DOUBLE: "d"}[kind]
    return b"".join(struct.pack(order + form, v) for v in values)


def _build(dirs, data, order, first, header, tail, total):
    def at_end(v):
        return max(0, total - v.back) if isinstance(v, End) else v

    data = bytes(data) + (b"\0" if len(data) % 2 else b"")
    where = 8 + len(data)
    first_at = where if first is None else at_end(first)
    body = b""
    for i, d in enumerate(dirs):
        d = d if isinstance(d, Dir) else Dir(d)
        n = len(d.entries)
        values_at = where + 2 + 12 * n + 4
        entries, extra = b"", b""
        for tag, kind, values in d.entries:
            if isinstance(values, Raw):
                count, field = values.count, values.field
                field = field if isinstance(field, bytes) else struct.pack(order + "I", at_end(field))
            else:
                blob = _pack(kind, [at_end(v) for v in values] if not isinstance(values, (bytes, bytearray))
                             else values, order)
                count = len(blob) // SIZE[kind]
                if len(blob) <= 4:
                    field = blob + b"\0" * (4 - len(blob))
                else:
                    if (values_at + len(extra)) % 2:
                        extra += b"\0"
                    field = struct.pack(order + "I", values_at + len(extra))
                    extra += blob
            entries += struct.pack(order + "HHI", tag, kind, count) + field
        next_at = values_at + len(extra)
        next_at += next_at % 2
        if d.link is not None:
            link = at_end(d.link)
        else:
            link = next_at if i + 1 < len(dirs) else 0
        body += struct.pack(order + "H", n if d.count is None else d.count) + entries + struct.pack(order + "I", link)
        body += extra + b"\0" * (next_at - (values_at + len(extra)))
        where = next_at
    if header is None:
        header = (b"II*\0" if order == "<" else b"MM\0*") + struct.pack(order + "I", first_at)
    return header + data + body + tail


def tiff(dirs, data=b"", order="<", first=None, header=None, tail=b""):
    """A file: the header, `data` (the image bytes, at offset 8), then each directory in turn, each followed by
    the values that did not fit in its entries. A directory is a list of entries `(tag, type, values)` or a Dir.
    `first` replaces the offset of the first directory in the header and `header` the whole header."""
    out = _build(dirs, data, order, first, header, tail, 0)
    return _build(dirs, data, order, first, header, tail, len(out))  # the lengths do not depend on the offsets


def S(*v):
    return (SHORT, list(v))


def L(*v):
    return (LONG, list(v))


def tags(**over):
    """The directory of an 8 x 8 picture of 8-bit grey, raw, in one strip of 64 bytes at offset 8, with some
    tags changed (a keyword is a name from NUM; None drops the tag) and `more` entries added. Entries are
    sorted by tag, as the specification requires, unless `sort=False`."""
    base = {"width": S(8), "height": S(8), "bits": S(8), "compression": S(1), "photometric": S(1),
            "offsets": L(8), "spp": S(1), "rps": S(8), "counts": L(64)}
    more = over.pop("more", [])
    srt = over.pop("sort", True)
    for k, v in over.items():
        if v is None:
            base.pop(k, None)
        else:
            base[k] = v
    entries = [(NUM[k], v[0], v[1]) for k, v in base.items()] + list(more)
    if srt:
        entries.sort(key=lambda e: e[0])
    return entries


GREY = bytes((x * 31 + y * 7) & 0xFF for y in range(8) for x in range(8))


def picture(data=GREY, order="<", **over):
    """A file of one directory over `tags(**over)`; the byte count of the strip is the length of `data`."""
    over.setdefault("counts", L(len(data)))
    return tiff([tags(**over)], data, order)


def rgb(data=bytes(range(192)), order="<", **over):
    """8 x 8 RGB, 8 bits, chunky, raw."""
    over = {"bits": S(8, 8, 8), "spp": S(3), "photometric": S(2), **over}
    return picture(data, order, **over)


def bilevel(data=bytes([0x0F, 0xF0] * 4), order="<", **over):
    """8 x 8 of 1 bit, black is zero, raw: 8 rows of 1 byte."""
    over = {"bits": S(1), **over}
    return picture(data, order, **over)


def palette(data=bytes(range(64)), order="<", bits=8, entries=None, **over):
    """8 x 8 palette picture of `bits` bits with a full colour map (a ramp) unless `entries` says otherwise."""
    n = 1 << bits
    values = [(i * 257 + 300) & 0xFFFF for i in range(3 * n)] if entries is None else entries
    over = {"bits": S(bits), "photometric": S(3), "colormap": (SHORT, values), **over}
    return picture(data, order, **over)


def lzw_literals(data, clear=True, end=True, width_rule=True):
    """An LZW stream (TIFF 6.0 section 13) that writes every byte as its own code, with a Clear code first and
    an End code last. Codes are nine bits wide while the table is short (up to 253 codes after the first), so
    this serves for small pictures; `lzw_codes` writes any list of codes at a width of the caller's choice."""
    codes = ([(256, 9)] if clear else []) + [(b, 9) for b in data] + ([(257, 9)] if end else [])
    return lzw_codes(codes)


def lzw_codes(codes):
    """Pack `(code, width)` pairs, most significant bit first, ones' complement padding with zeros."""
    out, acc, have = bytearray(), 0, 0
    for code, width in codes:
        acc = (acc << width) | code
        have += width
        while have >= 8:
            out.append((acc >> (have - 8)) & 0xFF)
            have -= 8
            acc &= (1 << have) - 1
    if have:
        out.append((acc << (8 - have)) & 0xFF)
    return bytes(out)


def packbits(data):
    """A PackBits stream that holds `data` as literal runs of at most 128 bytes."""
    out = bytearray()
    for i in range(0, len(data), 128):
        chunk = data[i:i + 128]
        out.append(len(chunk) - 1)
        out += chunk
    return bytes(out)


def bits(text):
    """A string of 0 and 1 (spaces ignored) as bytes, padded with zero bits."""
    text = text.replace(" ", "")
    text += "0" * (-len(text) % 8)
    return int(text, 2).to_bytes(len(text) // 8, "big") if text else b""


EOL = "000000000001"  # a CCITT end-of-line: eleven zeros and a one
G4_WHITE = bits("1" * 8 + EOL * 2)  # 8 white rows of 16 pixels: vertical mode 0 against a white line, then end of block


def g3_white(rows=8, two_dimensional=False, fill=0):
    """Group 3 (T.4) data for `rows` white rows of 16 pixels: an end-of-line, the one-dimensional tag bit when
    the data has two-dimensional lines, and the white run of 16 (`101010`). `fill` zero bits go before each EOL."""
    row = "0" * fill + EOL + ("1" if two_dimensional else "") + "101010"
    return bits(row * rows)


RLE_WHITE = bytes([0xA8] * 8)  # modified Huffman: the white run of 16 (`101010`) in a byte of its own, per row


def fax_picture(data, kind=4, order="<", **over):
    """16 x 8 of 1 bit, white is zero, compressed with CCITT `kind` (2 modified Huffman, 3 Group 3, 4 Group 4)."""
    over = {"width": S(16), "bits": S(1), "photometric": S(0), "compression": S(kind), **over}
    return picture(data, order, **over)


def tiff_cases(add, jpeg):
    """Add every hostile TIFF to the corpus. `jpeg` is the namespace of JPEG builders of make_evil_corpus.py."""
    import evil_tiff_container
    import evil_tiff_limits
    import evil_tiff_model
    import evil_tiff_streams
    evil_tiff_container.cases(add)
    evil_tiff_model.cases(add)
    evil_tiff_streams.cases(add, jpeg)
    evil_tiff_limits.cases(add)
