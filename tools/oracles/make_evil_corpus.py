#!/usr/bin/env python3
"""The evil corpus: files made to break a decoder, and what a decoder must answer.

Each case is written by this script with its intended outcome: `ok`, or the stable error code a decoder
must return (`WNJ-E2xxx`). The expectations come from reading the format specification, not from running
the decoder. `profile` picks the resource limits of the test (default | small | tight | unbounded | free-40;
see crates/wanjiru-codecs/tests/evil.rs).

Writes crates/wanjiru-codecs/tests/corpora/evil/{*.bin, manifest.tsv}. The PNG and JPEG cases are in this file; the
TIFF cases are in evil_tiff*.py (a byte-level builder, then the cases by what they attack).

Usage: make_evil_corpus.py [--check]
"""
import os
import struct
import sys
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
OUT = os.path.join(HERE, "..", "..", "crates", "wanjiru-codecs", "tests", "corpora", "evil")

SIG = b"\x89PNG\r\n\x1a\n"
UNKNOWN, UNSUPPORTED_FMT, UNSUPPORTED_FEATURE = "WNJ-E2001", "WNJ-E2002", "WNJ-E2003"
TRUNCATED, CORRUPT, LIMIT_PIXELS, LIMIT_MEMORY = "WNJ-E2004", "WNJ-E2005", "WNJ-E2006", "WNJ-E2007"
LIMIT_FRAMES, LIMIT_RATIO, LIMIT_STRUCTURE = "WNJ-E2008", "WNJ-E2009", "WNJ-E2010"


def chunk(kind, data, crc=None):
    body = kind + data
    c = zlib.crc32(body) & 0xFFFFFFFF if crc is None else crc
    return struct.pack(">I", len(data)) + body + struct.pack(">I", c)


def ihdr(w, h, depth=8, colour=2, comp=0, filt=0, interlace=0):
    return chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, depth, colour, comp, filt, interlace))


def image_data(w, h, bpp_bits, filter_byte=0, fill=0):
    row = (w * bpp_bits + 7) // 8
    return (bytes([filter_byte]) + bytes([fill]) * row) * h


def png(w, h, depth=8, colour=2, data=None, extra_before=b"", extra_after=b"", idat_parts=None, ihdr_bytes=None):
    bits = depth * {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}.get(colour, 1)
    raw = image_data(w, h, bits) if data is None else data
    stream = zlib.compress(raw)
    out = SIG + (ihdr_bytes if ihdr_bytes is not None else ihdr(w, h, depth, colour)) + extra_before
    for part in idat_parts if idat_parts is not None else [stream]:
        out += chunk(b"IDAT", part)
    return out + extra_after + chunk(b"IEND", b"")


# ---- JPEG: byte-level builders (T.81 Annex B), small enough to read. Entropy-coded data is always
# `00` per block: a DC code for "difference 0" and an end-of-block code, each one bit long in the
# one-symbol tables below, then ones to fill the last byte.
def jseg(marker, payload):
    return bytes([0xFF, marker]) + struct.pack(">H", len(payload) + 2) + payload


def jdqt(ident=0, precision=0, values=None):
    values = values or [1] * 64
    body = bytes([(precision << 4) | ident])
    body += bytes(values) if precision == 0 else b"".join(struct.pack(">H", v) for v in values)
    return jseg(0xDB, body)


def jsof(kind, w, h, comps, precision=8):
    body = struct.pack(">BHHB", precision, h, w, len(comps))
    body += b"".join(bytes([cid, (hh << 4) | vv, tq]) for cid, hh, vv, tq in comps)
    return jseg(kind, body)


def jdht(cls, ident, counts, symbols):
    return jseg(0xC4, bytes([(cls << 4) | ident]) + bytes(counts) + bytes(symbols))


def jsos(comps, ss=0, se=63, ah=0, al=0):
    body = bytes([len(comps)]) + b"".join(bytes([cid, (dc << 4) | ac]) for cid, dc, ac in comps)
    return jseg(0xDA, body + bytes([ss, se, (ah << 4) | al]))


ONE_BIT = [1] + [0] * 15  # one code, of length one: the code `0`
DC0 = jdht(0, 0, ONE_BIT, [0])  # DC category 0 (difference 0)
AC0 = jdht(1, 0, ONE_BIT, [0])  # AC symbol 0x00: end of block (in a progressive scan: a run of one block)
SOI, EOI = b"\xff\xd8", b"\xff\xd9"


def jbits(blocks, restart=0, mcu_blocks=1):
    """`00` for each block, ones to the byte boundary; with a restart interval (in MCUs), a marker between intervals."""
    out, rst, mcus = b"", 0, blocks // mcu_blocks
    done = 0
    while done < mcus:
        n = min(restart or mcus, mcus - done)
        bits = "00" * (n * mcu_blocks)
        bits += "1" * (-len(bits) % 8)
        out += int(bits, 2).to_bytes(len(bits) // 8, "big")
        done += n
        if done < mcus:
            out += bytes([0xFF, 0xD0 + rst])
            rst = (rst + 1) & 7
    return out


def mcu_blocks_of(comps):
    return sum(c[1] * c[2] for c in comps)


def jpeg(w, h, comps=((1, 1, 1, 0),), kind=0xC0, pre=b"", mid=b"", scan=None, data=None, restart=0, end=EOI,
         sof=None, dqt=None, tables=True):
    """A small, valid JPEG unless told otherwise. `scan`: the SOS segment (default: all components, tables 0)."""
    comps = list(comps)
    hmax, vmax = max(1, max(c[1] for c in comps)), max(1, max(c[2] for c in comps))  # a factor of 0 is a case, not a crash
    interleaved = len(comps) > 1
    mcus = ((w + 8 * hmax - 1) // (8 * hmax)) * ((h + 8 * vmax - 1) // (8 * vmax))
    blocks = mcus * mcu_blocks_of(comps) if interleaved else ((w + 7) // 8) * ((h + 7) // 8)
    out = SOI + pre + (jdqt() if dqt is None else dqt) + (jsof(kind, w, h, comps) if sof is None else sof)
    if restart:
        out += jseg(0xDD, struct.pack(">H", restart))
    if tables:
        out += DC0 + AC0
    out += mid
    out += jsos([(c[0], 0, 0) for c in comps]) if scan is None else scan
    out += jbits(blocks, restart, mcu_blocks_of(comps) if interleaved else 1) if data is None else data
    return out + end


C444 = ((1, 1, 1, 0), (2, 1, 1, 0), (3, 1, 1, 0))
C420 = ((1, 2, 2, 0), (2, 1, 1, 0), (3, 1, 1, 0))


def jpeg_cases(add):
    """Hostile and unsupported JPEG files. Outcomes follow T.81 and the policy in jpeg/mod.rs: an error where
    libjpeg would pad or guess, a typed refusal for what is not decoded."""
    # Valid ones first: what the builders write is a real, decodable image.
    add("jpeg-valid-grey-8x8", jpeg(8, 8), "default", "ok")
    add("jpeg-valid-grey-1x1", jpeg(1, 1), "default", "ok")
    add("jpeg-valid-rgb-444", jpeg(8, 8, C444), "default", "ok")
    add("jpeg-valid-rgb-420", jpeg(16, 16, C420), "default", "ok")
    add("jpeg-valid-restart-1", jpeg(32, 8, restart=1), "default", "ok")
    add("jpeg-valid-sof1", jpeg(8, 8, kind=0xC1), "default", "ok")
    prog_dc = jsos([(1, 0, 0)], 0, 0, 0, 0)
    add("jpeg-valid-progressive-dc-only", jpeg(8, 8, kind=0xC2, scan=prog_dc, data=b"\x7f"), "default", "ok")

    # Not a frame at all.
    add("jpeg-signature-only", b"\xff\xd8\xff", "default", TRUNCATED)
    add("jpeg-soi-eoi", SOI + b"\xff\xd9", "default", CORRUPT)
    add("jpeg-soi-and-a-cut-segment", SOI + b"\xff\xe0\x00", "default", TRUNCATED)
    add("jpeg-segment-length-past-the-end", SOI + b"\xff\xe0\xff\xffJFIF", "default", TRUNCATED)
    add("jpeg-segment-length-1", SOI + b"\xff\xe0\x00\x01" + jdqt(), "default", CORRUPT)
    add("jpeg-segment-length-0", SOI + b"\xff\xfe\x00\x00" + jdqt(), "default", CORRUPT)
    add("jpeg-no-frame-before-the-end", SOI + jdqt(), "default", TRUNCATED)
    add("jpeg-no-frame-then-eoi", SOI + jdqt() + EOI, "default", CORRUPT)
    add("jpeg-no-scan", SOI + jdqt() + jsof(0xC0, 8, 8, [(1, 1, 1, 0)]) + EOI, "default", CORRUPT)
    add("jpeg-no-scan-before-the-end", SOI + jdqt() + jsof(0xC0, 8, 8, [(1, 1, 1, 0)]), "default", TRUNCATED)
    add("jpeg-scan-before-the-frame", SOI + jdqt() + DC0 + AC0 + jsos([(1, 0, 0)]) + b"\x3f" + EOI, "default", CORRUPT)
    add("jpeg-second-soi", SOI + SOI + jdqt(), "default", CORRUPT)
    add("jpeg-second-frame", jpeg(8, 8, mid=jsof(0xC0, 8, 8, [(1, 1, 1, 0)])), "default", CORRUPT)
    add("jpeg-reserved-marker", jpeg(8, 8, pre=b"\xff\x02\x00\x02"), "default", CORRUPT)
    add("jpeg-second-full-scan", jpeg(8, 8, C444, end=jsos([(1, 0, 0), (2, 0, 0), (3, 0, 0)]) + b"\x03" + EOI),
        "default", CORRUPT)

    # Frames this build does not decode: a typed refusal, not a guess.
    for kind, what in ((0xC3, "lossless"), (0xC5, "differential-sequential"), (0xC6, "differential-progressive"),
                       (0xC7, "differential-lossless"), (0xC9, "arithmetic-sequential"), (0xCA, "arithmetic-progressive"),
                       (0xCB, "arithmetic-lossless"), (0xCD, "differential-arithmetic-sequential"),
                       (0xCE, "differential-arithmetic-progressive"), (0xCF, "differential-arithmetic-lossless")):
        add(f"jpeg-sof{kind - 0xC0}-{what}", jpeg(8, 8, kind=kind), "default", UNSUPPORTED_FEATURE)
    add("jpeg-12-bit", SOI + jdqt() + jsof(0xC1, 8, 8, [(1, 1, 1, 0)], precision=12) + DC0 + AC0, "default", UNSUPPORTED_FEATURE)
    add("jpeg-precision-16", SOI + jdqt() + jsof(0xC1, 8, 8, [(1, 1, 1, 0)], precision=16), "default", CORRUPT)
    add("jpeg-precision-0", SOI + jdqt() + jsof(0xC0, 8, 8, [(1, 1, 1, 0)], precision=0), "default", CORRUPT)
    add("jpeg-two-components", jpeg(8, 8, ((1, 1, 1, 0), (2, 1, 1, 0))), "default", UNSUPPORTED_FEATURE)
    add("jpeg-four-components", jpeg(8, 8, ((1, 1, 1, 0), (2, 1, 1, 0), (3, 1, 1, 0), (4, 1, 1, 0)),
                                     pre=jseg(0xEE, b"Adobe" + struct.pack(">HHHB", 100, 0, 0, 2))), "default", UNSUPPORTED_FEATURE)
    add("jpeg-five-components", jpeg(8, 8, tuple((i, 1, 1, 0) for i in range(1, 6))), "default", UNSUPPORTED_FEATURE)
    add("jpeg-zero-components", SOI + jdqt() + jsof(0xC0, 8, 8, []) + EOI, "default", CORRUPT)
    add("jpeg-height-zero-dnl", jpeg(8, 0), "default", UNSUPPORTED_FEATURE)
    add("jpeg-width-zero", jpeg(0, 8), "default", CORRUPT)
    add("jpeg-width-and-height-zero", jpeg(0, 0), "default", CORRUPT)  # width first: not a DNL image
    add("jpeg-sampling-3x1-with-2x1", jpeg(24, 8, ((1, 3, 1, 0), (2, 2, 1, 0), (3, 2, 1, 0)), scan=jsos([(1, 0, 0)])),
        "default", UNSUPPORTED_FEATURE)
    add("jpeg-jpeg-ls", SOI + jseg(0xF7, bytes(11)), "default", UNSUPPORTED_FEATURE)
    add("jpeg-jpeg-ls-extension", SOI + jseg(0xF8, bytes(11)), "default", UNSUPPORTED_FEATURE)
    add("jpeg-hierarchical-dhp", SOI + jseg(0xDE, bytes(6)), "default", UNSUPPORTED_FEATURE)
    add("jpeg-hierarchical-exp", SOI + jseg(0xDF, bytes(1)), "default", UNSUPPORTED_FEATURE)

    # Header fields out of range.
    add("jpeg-sampling-factor-0", jpeg(8, 8, ((1, 0, 1, 0),), scan=jsos([(1, 0, 0)])), "default", CORRUPT)
    add("jpeg-sampling-factor-5", jpeg(8, 8, ((1, 5, 1, 0),), scan=jsos([(1, 0, 0)])), "default", CORRUPT)
    add("jpeg-sampling-factor-5-vertical", jpeg(8, 8, ((1, 1, 5, 0),), scan=jsos([(1, 0, 0)])), "default", CORRUPT)
    add("jpeg-quant-selector-4", jpeg(8, 8, ((1, 1, 1, 4),)), "default", CORRUPT)
    add("jpeg-component-id-twice", jpeg(8, 8, ((1, 1, 1, 0), (1, 1, 1, 0), (3, 1, 1, 0)), scan=jsos([(1, 0, 0)])), "default", CORRUPT)
    add("jpeg-frame-header-too-short", jpeg(8, 8, sof=jseg(0xC0, bytes([8, 0, 8, 0, 8, 3, 1, 0x11, 0])), scan=jsos([(1, 0, 0)])),
        "default", CORRUPT)
    add("jpeg-frame-header-too-long", jpeg(8, 8, sof=jseg(0xC0, bytes([8, 0, 8, 0, 8, 1, 1, 0x11, 0, 0])), scan=jsos([(1, 0, 0)])),
        "default", CORRUPT)
    add("jpeg-frame-header-cut", jpeg(8, 8, sof=jseg(0xC0, bytes([8, 0, 8])), scan=jsos([(1, 0, 0)])), "default", CORRUPT)
    add("jpeg-interleaved-mcu-of-12-blocks", jpeg(32, 8, ((1, 4, 1, 0), (2, 4, 1, 0), (3, 4, 1, 0))), "default", CORRUPT)
    add("jpeg-interleaved-mcu-of-18-blocks", jpeg(32, 32, ((1, 4, 4, 0), (2, 1, 1, 0), (3, 1, 1, 0))), "default", CORRUPT)
    add("jpeg-interleaved-mcu-of-10-blocks-is-fine", jpeg(32, 16, ((1, 4, 2, 0), (2, 1, 1, 0), (3, 1, 1, 0))), "default", "ok")
    add("jpeg-interleaved-mcu-of-11-blocks", jpeg(24, 24, ((1, 3, 3, 0), (2, 1, 1, 0), (3, 1, 1, 0))), "default", CORRUPT)

    # Tables.
    add("jpeg-dqt-precision-2", jpeg(8, 8, dqt=jseg(0xDB, bytes([0x20]) + bytes([1] * 192))), "default", CORRUPT)
    add("jpeg-dqt-id-4", jpeg(8, 8, dqt=jseg(0xDB, bytes([0x04]) + bytes([1] * 64))), "default", CORRUPT)
    add("jpeg-dqt-cut-short", jpeg(8, 8, dqt=jseg(0xDB, bytes([0x00]) + bytes([1] * 63))), "default", CORRUPT)
    add("jpeg-dqt-16-bit-cut-short", jpeg(8, 8, dqt=jseg(0xDB, bytes([0x10]) + bytes([0, 1] * 63))), "default", CORRUPT)
    add("jpeg-quant-table-never-defined", jpeg(8, 8, dqt=b""), "default", CORRUPT)
    add("jpeg-dht-class-2", jpeg(8, 8, tables=False, mid=jdht(2, 0, ONE_BIT, [0]) + DC0 + AC0), "default", CORRUPT)
    add("jpeg-dht-id-4", jpeg(8, 8, tables=False, mid=jdht(0, 4, ONE_BIT, [0]) + DC0 + AC0), "default", CORRUPT)
    add("jpeg-dht-symbols-do-not-fit", jpeg(8, 8, tables=False, mid=jseg(0xC4, bytes([0x00]) + bytes(ONE_BIT)) + DC0 + AC0),
        "default", CORRUPT)  # the counts promise a symbol that the segment does not hold
    add("jpeg-dht-oversubscribed", jpeg(8, 8, tables=False, mid=jdht(0, 0, [3] + [0] * 15, [0, 1, 2]) + AC0), "default", CORRUPT)
    add("jpeg-dht-all-ones-code", jpeg(8, 8, tables=False, mid=jdht(0, 0, [2] + [0] * 15, [0, 1]) + AC0), "default", CORRUPT)
    add("jpeg-dht-dc-symbol-16", jpeg(8, 8, tables=False, mid=jdht(0, 0, ONE_BIT, [16]) + AC0), "default", CORRUPT)
    counts_257 = [0] * 8 + [255, 2] + [0] * 6  # 257 symbols: more than a table can hold
    add("jpeg-dht-257-symbols", jpeg(8, 8, tables=False, mid=jseg(0xC4, bytes([0]) + bytes(counts_257) + bytes(257)) + AC0),
        "default", CORRUPT)
    add("jpeg-dht-empty-table-is-fine", jpeg(8, 8, mid=jdht(0, 1, [0] * 16, [])), "default", "ok")
    # 255 codes of 8 bits and one of 9: 256 symbols, the most a table can hold; the data is a DC code `0` and
    # the 8-bit code `00000000` (symbol 0, end of block).
    add("jpeg-dht-256-symbols-is-fine",
        jpeg(8, 8, tables=False, mid=DC0 + jdht(1, 0, [0] * 7 + [255, 1] + [0] * 7, list(range(256))), data=b"\x00\x7f"),
        "default", "ok")
    add("jpeg-huffman-table-never-defined", jpeg(8, 8, tables=False, mid=DC0), "default", CORRUPT)
    add("jpeg-dc-table-never-defined", jpeg(8, 8, tables=False, mid=AC0), "default", CORRUPT)
    # Table 0 exists and the scan asks for table 1: an undefined table is never replaced by another.
    add("jpeg-dc-table-1-never-defined", jpeg(8, 8, scan=jsos([(1, 1, 0)])), "default", CORRUPT)
    add("jpeg-ac-table-1-never-defined", jpeg(8, 8, scan=jsos([(1, 0, 1)])), "default", CORRUPT)
    add("jpeg-dht-cut-short", jpeg(8, 8, tables=False, mid=jseg(0xC4, bytes([0x00]) + bytes(8)) + DC0 + AC0), "default", CORRUPT)
    add("jpeg-dri-3-bytes", jpeg(8, 8, mid=jseg(0xDD, bytes(3))), "default", CORRUPT)

    # Scan headers.
    add("jpeg-scan-component-unknown", jpeg(8, 8, scan=jsos([(9, 0, 0)])), "default", CORRUPT)
    add("jpeg-scan-component-twice", jpeg(8, 8, C444, scan=jsos([(1, 0, 0), (1, 0, 0)])), "default", CORRUPT)
    add("jpeg-scan-zero-components", jpeg(8, 8, scan=jseg(0xDA, bytes([0, 0, 63, 0]))), "default", CORRUPT)
    add("jpeg-scan-header-length-wrong", jpeg(8, 8, scan=jseg(0xDA, bytes([1, 1, 0, 0, 63, 0, 0]))), "default", CORRUPT)
    add("jpeg-scan-header-cut", jpeg(8, 8, scan=jseg(0xDA, bytes([1, 1]))), "default", CORRUPT)
    add("jpeg-scan-names-five-components", jpeg(8, 8, scan=jseg(0xDA, bytes([5]) + bytes(14))), "default", CORRUPT)
    prog = dict(kind=0xC2, data=b"\x7f")
    add("jpeg-progressive-dc-with-se-5", jpeg(8, 8, scan=jsos([(1, 0, 0)], 0, 5, 0, 0), **prog), "default", CORRUPT)
    add("jpeg-progressive-dc-with-se-1", jpeg(8, 8, scan=jsos([(1, 0, 0)], 0, 1, 0, 0), **prog), "default", CORRUPT)
    add("jpeg-progressive-ss-above-se", jpeg(8, 8, scan=jsos([(1, 0, 0)], 5, 3, 0, 0), **prog), "default", CORRUPT)
    add("jpeg-progressive-se-64", jpeg(8, 8, scan=jsos([(1, 0, 0)], 1, 64, 0, 0), **prog), "default", CORRUPT)
    add("jpeg-progressive-ac-scan-of-three-components", jpeg(8, 8, C444, scan=jsos([(1, 0, 0), (2, 0, 0), (3, 0, 0)], 1, 5, 0, 0), **prog),
        "default", CORRUPT)
    add("jpeg-progressive-ac-scan-of-two-components", jpeg(8, 8, C444, scan=jsos([(1, 0, 0), (2, 0, 0)], 1, 5, 0, 0), **prog),
        "default", CORRUPT)
    add("jpeg-progressive-ah-3-al-1", jpeg(8, 8, scan=jsos([(1, 0, 0)], 1, 5, 3, 1), **prog), "default", CORRUPT)
    add("jpeg-progressive-ah-1-al-3", jpeg(8, 8, scan=jsos([(1, 0, 0)], 1, 5, 1, 3), **prog), "default", CORRUPT)
    # Bit 13 is the last that a scan may carry up to; the file is whole but for the coefficients it never completes.
    add("jpeg-progressive-al-13-is-fine",
        jpeg(8, 8, kind=0xC2, scan=jsos([(1, 0, 0)], 0, 0, 0, 0), data=b"\x7f" + jsos([(1, 0, 0)], 1, 5, 0, 13) + b"\x7f"),
        "default", "ok")
    add("jpeg-progressive-al-14", jpeg(8, 8, scan=jsos([(1, 0, 0)], 1, 5, 0, 14), **prog), "default", CORRUPT)

    # Entropy-coded data.
    add("jpeg-data-ends-after-the-header", jpeg(8, 8, data=b"", end=b""), "default", TRUNCATED)
    add("jpeg-data-ends-at-eoi", jpeg(32, 8, data=b"\x0f"), "default", TRUNCATED)
    add("jpeg-data-one-block-short", jpeg(32, 8, data=jbits(3)), "default", TRUNCATED)
    add("jpeg-data-cut-without-eoi", jpeg(32, 8, data=jbits(3), end=b""), "default", TRUNCATED)
    add("jpeg-all-data-without-eoi-is-a-warning", jpeg(32, 8, end=b""), "default", "ok")
    add("jpeg-code-that-does-not-exist", jpeg(8, 8, data=b"\xfe"), "default", CORRUPT)
    # AC tables with two codes of two bits: `00` and `01`. Data: DC `0`, three ZRL (48 zeros, k = 49), then `01`, one bit.
    def run_table(symbol):
        return jdht(1, 0, [0, 2] + [0] * 14, [0xF0, symbol])

    add("jpeg-run-ends-at-the-last-coefficient", jpeg(8, 8, tables=False, mid=DC0 + run_table(0xE1), data=b"\x00\xff\x00"),
        "default", "ok")  # k = 49 + 14 = 63
    add("jpeg-run-leaves-the-block", jpeg(8, 8, tables=False, mid=DC0 + run_table(0xF1), data=b"\x00\xff\x00"),
        "default", CORRUPT)  # k = 49 + 15 = 64
    # ZRL after ZRL to the end of the block writes nothing out of place; libjpeg and this decoder both let it be.
    add("jpeg-trailing-zrl-fills-the-block-is-tolerated", jpeg(8, 8, tables=False, mid=DC0 + run_table(0x00), data=b"\x00\x7f"),
        "default", "ok")
    good = jpeg(16, 8, restart=1)
    rst_at = good.index(b"\xff\xd0")
    add("jpeg-wrong-restart-marker", good[:rst_at] + b"\xff\xd1" + good[rst_at + 2:], "default", CORRUPT)
    add("jpeg-restart-marker-missing", good[:rst_at] + good[rst_at + 2:], "default", TRUNCATED)
    add("jpeg-restart-marker-is-an-eoi", good[:rst_at + 1] + b"\xd9" + good[rst_at + 2:], "default", TRUNCATED)
    add("jpeg-eoi-inside-the-data", jpeg(32, 32, data=b"\x0f\xff\xd9\x0f"), "default", TRUNCATED)

    # Progressive AC scans of one block, band 1 to 5 (or 1 to 2), with one symbol the table can name: the code `0`.
    def ac_scan(symbol, se, ah=0, al=0, data=b"\x7f"):
        return jpeg(8, 8, kind=0xC2, tables=False, mid=jdht(1, 0, ONE_BIT, [symbol]),
                    scan=jsos([(1, 0, 0)], 1, se, ah, al), data=data)

    add("jpeg-progressive-run-ends-at-the-end-of-the-band", ac_scan(0x41, 5), "default", "ok")  # k = 1 + 4 = 5 = Se
    add("jpeg-progressive-run-leaves-the-band", ac_scan(0x51, 5), "default", CORRUPT)  # k = 1 + 5 = 6 > Se
    add("jpeg-progressive-run-leaves-the-band-by-ten", ac_scan(0xB1, 5), "default", CORRUPT)
    # Refinement scans: a symbol is a run of zeros, then a new coefficient of one bit (a sign), or an end of band.
    add("jpeg-progressive-refinement-symbol-of-size-2", ac_scan(0x02, 5, ah=1), "default", CORRUPT)
    add("jpeg-progressive-refinement-symbol-of-size-15", ac_scan(0x0F, 5, ah=1), "default", CORRUPT)
    add("jpeg-progressive-refinement-new-coefficient-at-the-end-of-the-band", ac_scan(0x11, 2, ah=1), "default", "ok")
    add("jpeg-progressive-refinement-new-coefficient-beyond-the-band", ac_scan(0x31, 2, ah=1), "default", CORRUPT)
    # Two codes of two bits, `00` for a new coefficient with no zeros before it and `01` for the end of the band:
    # the data `00 1 01` is one new positive coefficient, then the block is done.
    add("jpeg-progressive-refinement-one-new-coefficient-then-the-end",
        jpeg(8, 8, kind=0xC2, tables=False, mid=jdht(1, 0, [0, 2] + [0] * 14, [0x01, 0x00]),
             scan=jsos([(1, 0, 0)], 1, 5, 1, 0), data=b"\x2f"), "default", "ok")

    # Sizes that lie or overflow.
    add("jpeg-65535-square", jpeg(65535, 65535, data=b"\x3f"), "default", LIMIT_PIXELS)
    add("jpeg-4000-by-2000-over-the-small-limit", SOI + jdqt() + jsof(0xC0, 4000, 2000, [(1, 1, 1, 0)]), "small", LIMIT_PIXELS)
    add("jpeg-header-promises-more-than-the-file-holds", jpeg(8000, 8000, data=b"\x3f"), "default", TRUNCATED)
    add("jpeg-header-promises-more-than-the-file-holds-tight", jpeg(8000, 8000, data=b"\x3f"), "tight", TRUNCATED)
    add("jpeg-colour-header-promises-more-than-the-file-holds", jpeg(4000, 4000, C420, data=b"\x3f"), "default", TRUNCATED)
    # A scan is refused for its length before any buffer is made, if its data cannot hold the least that its
    # blocks take: 2 bits for a sequential block, 1 for a progressive DC one (a run of end-of-band blocks takes
    # none). The tight limit on memory is what shows that nothing was allocated: a decoder that went on would
    # stop at LIMIT_MEMORY, not TRUNCATED. The data is counted from the end of the scan header, the two bytes
    # of the end-of-image marker included: 400 x 400 is 2500 blocks, so at least 5000 bits.
    add("jpeg-data-holds-a-bit-a-block-but-not-two", jpeg(400, 400, data=bytes(400)), "tight", TRUNCATED)
    add("jpeg-data-is-two-bits-short-of-the-least", jpeg(328, 488, data=bytes(623)), "tight", TRUNCATED)  # 2501 blocks
    add("jpeg-progressive-dc-scan-too-short-for-its-blocks",
        jpeg(400, 400, kind=0xC2, scan=jsos([(1, 0, 0)], 0, 0, 0, 0), data=bytes(100)), "tight", TRUNCATED)
    add("jpeg-colour-data-holds-the-mcus-but-not-the-blocks", jpeg(400, 400, C420, data=bytes(400)), "tight", TRUNCATED)
    add("jpeg-long-header-then-too-little-data",
        jpeg(400, 400, data=bytes(100), pre=b"".join(jseg(0xFE, bytes(100)) for _ in range(20))), "tight", TRUNCATED)
    add("jpeg-valid-but-too-big-for-tight-memory", jpeg(700, 700), "tight", LIMIT_MEMORY)
    add("jpeg-valid-and-big-enough-for-default", jpeg(700, 700), "default", "ok")

    # Structure limits: scans and segments.
    def scans(n):
        return b"".join(jsos([(1, 0, 0)], 0, 0, 0, 0) + b"\x7f" for _ in range(n))

    def prog_file(n):
        return SOI + jdqt() + jsof(0xC2, 8, 8, [(1, 1, 1, 0)]) + DC0 + scans(n) + EOI

    add("jpeg-1024-scans", prog_file(1024), "default", "ok")
    add("jpeg-1025-scans", prog_file(1025), "default", LIMIT_STRUCTURE)
    comments = b"".join(jseg(0xFE, b"") for _ in range(5000))
    add("jpeg-5000-comments-default", jpeg(8, 8, pre=comments), "default", "ok")
    add("jpeg-5000-comments-tight", jpeg(8, 8, pre=comments), "tight", LIMIT_STRUCTURE)


def cases():
    out = []

    def add(name, data, profile, expect):
        out.append((name, data, profile, expect))

    # Not images, and images this build does not decode.
    add("empty", b"", "default", UNKNOWN)
    add("one-byte", b"\x89", "default", UNKNOWN)
    add("random-text", b"The quick brown fox jumps over the lazy dog. " * 4, "default", UNKNOWN)
    add("riff-wave", b"RIFF\x24\0\0\0WAVEfmt " + bytes(20), "default", UNKNOWN)
    add("gif", b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;", "default", UNSUPPORTED_FMT)
    add("bmp", b"BM\x3a\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0\x01\0\0\0\x01\0\0\0\x01\0\x18\0" + bytes(24), "default", UNSUPPORTED_FMT)
    add("pdf-is-not-an-image", b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\ntrailer\n<<>>\n%%EOF\n", "default", UNSUPPORTED_FMT)
    add("heif", b"\0\0\0\x18ftypheic\0\0\0\0heicmif1", "default", UNSUPPORTED_FMT)
    add("jpeg2000", bytes([0, 0, 0, 12]) + b"jP  \r\n\x87\n" + bytes(20), "default", UNSUPPORTED_FMT)

    # PNG: the signature and the header.
    add("png-signature-only", SIG, "default", TRUNCATED)
    add("png-truncated-ihdr", SIG + struct.pack(">I", 13) + b"IHDR\0\0", "default", TRUNCATED)
    add("png-ihdr-length-12", SIG + chunk(b"IHDR", bytes(12)), "default", CORRUPT)
    good_2x2 = zlib.compress(image_data(2, 2, 24))
    add("png-ihdr-bad-crc", SIG + chunk(b"IHDR", struct.pack(">IIBBBBB", 2, 2, 8, 2, 0, 0, 0), crc=0x12345678)
        + chunk(b"IDAT", good_2x2) + chunk(b"IEND", b""), "default", CORRUPT)
    add("png-first-chunk-not-ihdr", SIG + chunk(b"tEXt", b"a\0b") + ihdr(2, 2), "default", CORRUPT)
    add("png-zero-width", png(0, 2, data=b""), "default", CORRUPT)
    add("png-zero-height", png(2, 0, data=b""), "default", CORRUPT)
    add("png-width-over-2-31", png(0x80000000, 1, data=b"\0"), "default", CORRUPT)
    add("png-bad-colour-type", png(2, 2, colour=5, data=b"\0" * 20), "default", CORRUPT)
    # Every (colour type, depth) pair the specification forbids, with image data of the right size and a
    # palette where one is needed, so that a decoder which accepted the pair would decode it.
    allowed = {0: (1, 2, 4, 8, 16), 2: (8, 16), 3: (1, 2, 4, 8), 4: (8, 16), 6: (8, 16)}
    for colour in (0, 2, 3, 4, 6):
        for depth in (1, 2, 4, 8, 16):
            if depth in allowed[colour]:
                continue
            before = chunk(b"PLTE", bytes(3)) if colour == 3 else b""
            add(f"png-colour-{colour}-depth-{depth}", png(2, 2, depth=depth, colour=colour, extra_before=before), "default", CORRUPT)
    add("png-depth-3", png(2, 2, depth=3, colour=0, data=b"\0" * 20), "default", CORRUPT)
    add("png-compression-method-1", png(2, 2, ihdr_bytes=ihdr(2, 2, comp=1)), "default", CORRUPT)
    add("png-filter-method-1", png(2, 2, ihdr_bytes=ihdr(2, 2, filt=1)), "default", CORRUPT)
    add("png-interlace-method-2", png(2, 2, ihdr_bytes=ihdr(2, 2, interlace=2)), "default", CORRUPT)

    # PNG: sizes that lie or overflow.
    add("png-2-31-by-2-31", png(0x7FFFFFFF, 0x7FFFFFFF, data=b"\0"), "default", LIMIT_PIXELS)
    add("png-65536-square-grey", png(65536, 65536, colour=0, data=b"\0"), "default", LIMIT_PIXELS)
    add("png-one-row-too-many-pixels", png(1 << 27, 1, colour=0, data=b"\0"), "default", LIMIT_PIXELS)
    add("png-16384-by-16384-over-the-small-limit", png(16384, 16384, colour=0, data=b"\0"), "small", LIMIT_PIXELS)
    add("png-3000-square-over-the-small-limit", png(3000, 3000, colour=0, data=b"\0" * 10), "small", LIMIT_PIXELS)
    add("png-lying-header-ratio", png(4096, 4096, colour=2, data=b"\0" * 10), "default", LIMIT_RATIO)
    add("png-memory-tight", png(100, 100, colour=2), "tight", LIMIT_MEMORY)
    # The memory limit applies to the picture the header declares, before any data is read: this 1-bit image
    # becomes 50 000 bytes of grey (the "tight" limit is 20 000) and its data is not even a zlib stream, so a
    # decoder that looked at the data first would answer CORRUPT.
    add("png-memory-checked-before-the-data", png(500, 100, depth=1, colour=0, idat_parts=[b"not zlib"]), "tight", LIMIT_MEMORY)

    # PNG: the image data.
    ok_raw = image_data(4, 4, 24)
    add("png-valid-4x4", png(4, 4), "default", "ok")
    add("png-idat-too-long", png(4, 4, data=ok_raw + b"\0" * 7), "default", CORRUPT)
    add("png-idat-one-byte-too-long", png(4, 4, data=ok_raw + b"\0"), "default", CORRUPT)
    add("png-idat-too-short", png(4, 4, data=ok_raw[:-1]), "default", TRUNCATED)
    add("png-idat-empty-stream", png(4, 4, idat_parts=[b""]), "default", TRUNCATED)
    stream = zlib.compress(ok_raw)
    add("png-idat-no-adler", png(4, 4, idat_parts=[stream[:-4]]), "default", TRUNCATED)
    add("png-idat-cut-in-the-middle", png(4, 4, idat_parts=[stream[: len(stream) // 2]]), "default", TRUNCATED)
    add("png-idat-bad-adler", png(4, 4, idat_parts=[stream[:-1] + bytes([stream[-1] ^ 0xFF])]), "default", CORRUPT)
    add("png-idat-not-zlib", png(4, 4, idat_parts=[b"this is not a zlib stream at all"]), "default", CORRUPT)
    add("png-idat-bad-crc", SIG + ihdr(4, 4) + chunk(b"IDAT", stream, crc=0) + chunk(b"IEND", b""), "default", CORRUPT)
    add("png-idat-split-in-two", png(4, 4, idat_parts=[stream[:7], stream[7:]]), "default", "ok")
    add("png-idat-split-by-another-chunk",
        SIG + ihdr(4, 4) + chunk(b"IDAT", stream[:7]) + chunk(b"tEXt", b"a\0b") + chunk(b"IDAT", stream[7:]) + chunk(b"IEND", b""),
        "default", TRUNCATED)
    add("png-no-idat", SIG + ihdr(4, 4) + chunk(b"IEND", b""), "default", CORRUPT)
    add("png-no-idat-eof", SIG + ihdr(4, 4), "default", TRUNCATED)
    add("png-no-idat-eof-palette", SIG + ihdr(4, 4, depth=8, colour=3), "default", TRUNCATED)
    add("png-second-ihdr", SIG + ihdr(4, 4) + ihdr(4, 4) + chunk(b"IDAT", stream) + chunk(b"IEND", b""), "default", CORRUPT)
    add("png-filter-type-5", png(4, 4, data=image_data(4, 4, 24, filter_byte=5)), "default", CORRUPT)
    add("png-filter-type-255", png(4, 4, data=image_data(4, 4, 24, filter_byte=255)), "default", CORRUPT)

    # PNG: palettes.
    pal = chunk(b"PLTE", bytes(range(12)))
    idx = image_data(4, 4, 8)
    add("png-palette-ok", png(4, 4, colour=3, data=idx, extra_before=pal), "default", "ok")
    add("png-palette-missing", png(4, 4, colour=3, data=idx), "default", CORRUPT)
    add("png-palette-length-4", png(4, 4, colour=3, data=idx, extra_before=chunk(b"PLTE", bytes(4))), "default", CORRUPT)
    add("png-palette-length-0", png(4, 4, colour=3, data=idx, extra_before=chunk(b"PLTE", b"")), "default", CORRUPT)
    add("png-palette-257-entries", png(4, 4, colour=3, data=idx, extra_before=chunk(b"PLTE", bytes(3 * 257))), "default", CORRUPT)
    add("png-palette-twice", png(4, 4, colour=3, data=idx, extra_before=pal + pal), "default", CORRUPT)
    add("png-palette-bad-crc", png(4, 4, colour=3, data=idx, extra_before=chunk(b"PLTE", bytes(12), crc=1)), "default", CORRUPT)
    add("png-palette-index-out-of-range", png(4, 4, colour=3, data=image_data(4, 4, 8, fill=4), extra_before=pal), "default", CORRUPT)
    add("png-palette-last-index-in-range", png(4, 4, colour=3, data=image_data(4, 4, 8, fill=3), extra_before=pal), "default", "ok")

    # PNG: chunks.
    add("png-unknown-critical-chunk", png(4, 4, extra_before=chunk(b"ABCD", b"xx")), "default", UNSUPPORTED_FEATURE)
    add("png-unknown-ancillary-chunk", png(4, 4, extra_before=chunk(b"abcd", b"xx")), "default", "ok")
    add("png-chunk-length-4-gib", SIG + ihdr(4, 4) + b"\xff\xff\xff\xffIDAT" + bytes(40), "default", CORRUPT)
    add("png-chunk-length-2-gib", SIG + ihdr(4, 4) + b"\x80\0\0\0IDAT" + bytes(40), "default", CORRUPT)
    add("png-chunk-length-past-eof", SIG + ihdr(4, 4) + struct.pack(">I", 1000) + b"IDAT" + bytes(10), "default", TRUNCATED)
    add("png-chunk-type-not-letters", SIG + ihdr(4, 4) + chunk(b"ID4T", stream) + chunk(b"IEND", b""), "default", CORRUPT)
    many = b"".join(chunk(b"tEXt", b"") for _ in range(5000))
    add("png-5000-chunks-tight", png(4, 4, extra_before=many), "tight", LIMIT_STRUCTURE)
    add("png-5000-chunks-default", png(4, 4, extra_before=many), "default", "ok")
    add("png-trns-on-rgba-ignored", png(4, 4, colour=6, data=image_data(4, 4, 32), extra_before=chunk(b"tRNS", bytes(6))), "default", "ok")
    jpeg_cases(add)
    tiff_cases(add)
    return out


def tiff_cases(add):
    """Hostile TIFF files (evil_tiff*.py). Their JPEG strips are built with the JPEG builders above."""
    import types

    import evil_tiff
    evil_tiff.tiff_cases(add, types.SimpleNamespace(jpeg=jpeg, jdqt=jdqt, jbits=jbits, DC0=DC0, AC0=AC0, SOI=SOI,
                                                    EOI=EOI, C444=C444))


def build():
    cs = cases()
    files = {}
    rows = []
    for name, data, profile, expect in cs:
        files[name + ".bin"] = data
        rows.append(f"{name}\t{profile}\t{expect}\n")
    return files, "".join(rows)


def main():
    files, manifest = build()
    if "--check" in sys.argv:
        bad = False
        for name, content in list(files.items()) + [("manifest.tsv", manifest.encode())]:
            content = content if isinstance(content, bytes) else content.encode()
            path = os.path.join(OUT, name)
            if not os.path.exists(path) or open(path, "rb").read() != content:
                print(f"{name}: differs from the committed file")
                bad = True
        sys.exit(1 if bad else 0)
    os.makedirs(OUT, exist_ok=True)
    for stale in os.listdir(OUT):
        os.remove(os.path.join(OUT, stale))
    for name, content in files.items():
        with open(os.path.join(OUT, name), "wb") as f:
            f.write(content)
    with open(os.path.join(OUT, "manifest.tsv"), "w") as f:
        f.write(manifest)
    print(f"{len(files)} files, {sum(len(c) for c in files.values())} bytes")


if __name__ == "__main__":
    main()
