"""Hostile TIFF files: the compressed data of a strip. LZW, PackBits, Deflate, the three CCITT codes and JPEG.

The streams are built by hand, bit by bit where that is the point (`bits`, `lzw_codes`), so that each case breaks
one rule of the compression and no other. The outcomes follow the specifications (TIFF 6.0 sections 9, 10 and 13,
Adobe's note on Deflate, ITU-T T.4 and T.6, T.81) and the policy in crates/wanjiru-codecs/src/tiff/: data that ends
before the picture is complete is WNJ-E2004, data that is not what the compression says is WNJ-E2005.
"""
import zlib

from evil_tiff import (CORRUPT, EOL, G4_WHITE, GREY, L, OK, RLE_WHITE, S, TRUNCATED, UNDEFINED, UNSUPPORTED_FEATURE
                       as E2003, Raw, SHORT, bits, fax_picture, g3_white, lzw_codes, lzw_literals, packbits,
                       picture)


def reverse_bits(data):
    return bytes(int(f"{b:08b}"[::-1], 2) for b in data)


def lzw(add):
    def case(name, data, expect, **over):
        add(f"tiff-lzw-{name}", picture(data, compression=S(5), **over), "default", expect)

    stream = lzw_literals(GREY)
    case("literals-ok", stream, OK)
    case("literals-ok-be", stream, OK, order=">")
    # A stream that does not start with a Clear code is read as if it did (libtiff does, and the specification
    # only says writers must start with one). The first byte is not zero, which would be the old bit order.
    case("no-initial-clear-code-is-read-like-libtiff", lzw_literals(bytes([200]) + GREY[1:], clear=False), OK)
    case("bits-reversed-with-fill-order-2", reverse_bits(stream), OK, fill=S(2))
    case("old-bit-order", b"\x00\x01" + bytes(20), E2003)
    case("first-code-after-clear-is-258", lzw_codes([(256, 9), (258, 9), (257, 9)]), CORRUPT)
    case("first-code-after-clear-is-511", lzw_codes([(256, 9), (511, 9), (257, 9)]), CORRUPT)
    case("code-beyond-the-table", lzw_codes([(256, 9), (65, 9), (300, 9), (257, 9)]), CORRUPT)
    case("code-511-beyond-the-table", lzw_codes([(256, 9), (65, 9), (66, 9), (511, 9), (257, 9)]), CORRUPT)
    case("clear-then-end", lzw_codes([(256, 9), (257, 9)]), TRUNCATED)
    case("empty", b"", TRUNCATED)
    case("ends-too-early", lzw_literals(GREY[:10]), TRUNCATED)
    case("ends-without-an-end-code", lzw_literals(GREY[:10], end=False), TRUNCATED)
    case("ends-one-byte-too-early", lzw_literals(GREY[:63]), TRUNCATED)
    case("end-code-in-the-middle", lzw_codes([(256, 9)] + [(b, 9) for b in GREY[:32]] + [(257, 9)]
                                             + [(b, 9) for b in GREY[32:]]), TRUNCATED)
    case("4100-clear-codes-and-nothing-else", lzw_codes([(256, 9)] * 4100 + [(257, 9)]), TRUNCATED)
    case("more-codes-than-the-picture-needs", lzw_literals(GREY + bytes(36)), OK)
    case("bytes-after-the-end-code", stream + b"junk", OK)
    case("missing-byte-counts", stream, CORRUPT, counts=None)
    case("byte-count-past-the-end", stream, TRUNCATED, counts=L(100000))
    # Strips of five rows hold 40 bytes and the last has three rows, 24. What a strip needs is what is read: a code
    # that is not in the table, after the 24 bytes, is not looked at.
    first = lzw_literals(GREY[:40])
    last = lzw_codes([(256, 9)] + [(b, 9) for b in GREY[40:]] + [(511, 9), (257, 9)])
    add("tiff-lzw-last-strip-with-a-bad-code-after-its-rows",
        picture(first + last, compression=S(5), rps=S(5), offsets=L(8, 8 + len(first)),
                counts=L(len(first), len(last))), "default", OK)
    # The same code inside the rows is damage.
    inside = lzw_codes([(256, 9)] + [(b, 9) for b in GREY[40:60]] + [(511, 9), (257, 9)])
    add("tiff-lzw-last-strip-with-a-bad-code-inside-its-rows",
        picture(first + inside, compression=S(5), rps=S(5), offsets=L(8, 8 + len(first)),
                counts=L(len(first), len(inside))), "default", CORRUPT)


def packbits_cases(add):
    def case(name, data, expect, **over):
        add(f"tiff-packbits-{name}", picture(data, compression=S(32773), **over), "default", expect)

    case("literals-ok", packbits(GREY), OK)
    case("literals-ok-be", packbits(GREY), OK, order=">")
    case("one-repeat-run-ok", bytes([0xC1, 0x55]), OK)
    case("no-op-then-data-ok", bytes([0x80]) + packbits(GREY), OK)
    case("empty", b"", TRUNCATED)
    case("literal-run-cut", bytes([63]) + bytes(10), TRUNCATED)
    case("literal-run-one-byte-short", bytes([62]) + GREY[:63], TRUNCATED)
    case("repeat-header-without-its-byte", bytes([0xC1]), TRUNCATED)
    case("no-ops-only", bytes([0x80]) * 10000, TRUNCATED)
    case("repeat-run-longer-than-the-strip-is-cut", bytes([0x81, 0x55]), OK)
    case("literal-run-longer-than-the-strip-is-cut", bytes([127]) + GREY + GREY, OK)
    case("bytes-after-the-picture", packbits(GREY) + b"junk", OK)
    case("missing-byte-counts", packbits(GREY), CORRUPT, counts=None)
    case("byte-count-past-the-end", packbits(GREY), TRUNCATED, counts=L(100000))
    case("fill-order-2", reverse_bits(packbits(GREY)), OK, fill=S(2))
    # A writer may pad the last strip to a whole one: the rows after the picture are cut off.
    first, last = packbits(GREY[:40]), packbits(GREY[40:] + bytes(16))
    add("tiff-packbits-last-strip-padded-to-a-whole-strip",
        picture(first + last, compression=S(32773), rps=S(5), offsets=L(8, 8 + len(first)),
                counts=L(len(first), len(last))), "default", OK)


def zheader(cmf, flags=0):
    """The two bytes of a zlib header with a correct check value."""
    return bytes([cmf, flags + (31 - (cmf * 256 + flags) % 31) % 31])


def deflate_cases(add):
    z = zlib.compress(GREY)
    stored = zlib.compress(GREY, 0)

    def case(name, data, expect, code=8, **over):
        add(f"tiff-deflate-{name}", picture(data, compression=S(code), **over), "default", expect)

    case("ok", z, OK)
    case("ok-be", z, OK, order=">")
    case("ok-with-the-old-code-32946", z, OK, code=32946)
    case("ok-stored-blocks", stored, OK)
    case("ok-bits-reversed-with-fill-order-2", reverse_bits(z), OK, fill=S(2))
    case("bytes-after-the-check-value", z + b"junk", OK)
    case("empty", b"", TRUNCATED)
    case("one-byte", z[:1], TRUNCATED)
    case("not-zlib", b"this is not a zlib stream at all", CORRUPT)
    case("raw-deflate-without-the-zlib-header", stored[2:-4], CORRUPT)
    case("header-check-value-wrong", bytes([0x78, 0x00]) + z[2:], CORRUPT)
    case("header-method-9", zheader(0x79) + z[2:], CORRUPT)
    case("header-window-64-kib", zheader(0x88) + z[2:], CORRUPT)
    case("header-asks-for-a-dictionary", zheader(0x78, 0x20) + bytes(4) + z[2:], CORRUPT)
    case("block-type-3", b"\x78\x01\x07" + bytes(10), CORRUPT)
    case("stored-block-length-and-its-complement-disagree", stored[:5] + bytes([stored[5] ^ 0xFF]) + stored[6:], CORRUPT)
    case("check-value-wrong", z[:-1] + bytes([z[-1] ^ 0xFF]), CORRUPT)
    case("check-value-missing", z[:-4], TRUNCATED)
    case("check-value-cut", z[:-1], TRUNCATED)
    case("cut-in-the-middle", z[:len(z) // 2], TRUNCATED)
    case("one-byte-too-many", zlib.compress(GREY + b"\0"), CORRUPT)
    case("one-byte-too-few", zlib.compress(GREY[:63]), TRUNCATED)
    case("missing-byte-counts", z, CORRUPT, counts=None)
    case("byte-count-past-the-end", z, TRUNCATED, counts=L(100000))


def ccitt_cases(add):
    # Group 4 (T.6): two-dimensional codes against the line above. A white line is the code `1` (vertical mode 0
    # against a white reference line), and the data ends with the end-of-facsimile-block (two EOLs).
    def g4(name, data, expect, **over):
        add(f"tiff-ccitt-g4-{name}", fax_picture(data, 4, **over), "default", expect)

    g4("white-ok", G4_WHITE, OK)
    g4("white-ok-be", G4_WHITE, OK, order=">")
    g4("white-without-the-end-of-block-is-read-like-libtiff", bits("1" * 8), OK)
    g4("white-with-more-rows-than-needed", bits("1" * 20 + EOL * 2), OK)
    g4("bits-reversed-with-fill-order-2", reverse_bits(G4_WHITE), OK, fill=S(2))
    g4("end-of-block-first", bits(EOL * 2), TRUNCATED)
    g4("one-row-then-the-end-of-block", bits("1" + EOL * 2), TRUNCATED)
    g4("four-rows-and-the-data-ends", bits("1111"), TRUNCATED)
    g4("ends-inside-a-code", bits("11" + "000001"), TRUNCATED)
    g4("only-zero-bits", bytes(8), TRUNCATED)
    g4("empty", b"", TRUNCATED)
    g4("sixteen-zeros-then-a-one", bits("0" * 16 + "1"), CORRUPT)
    g4("end-of-line-inside-a-row", bits("001" + EOL), CORRUPT)
    g4("white-run-of-64-in-a-row-of-16", bits("001" + "11011" + "00110101" + "0000110111"), CORRUPT)
    g4("vertical-right-3-leaves-the-row", bits("0000011"), CORRUPT)
    g4("vertical-left-moves-backwards", bits("010" + "000010"), CORRUPT)
    g4("extension-code", bits("0000001111"), E2003)
    g4("missing-byte-counts", G4_WHITE, CORRUPT, counts=None)
    g4("byte-count-past-the-end", G4_WHITE, TRUNCATED, counts=L(100000))

    # Group 3 (T.4): every line starts with an end-of-line code.
    def g3(name, data, expect, **over):
        add(f"tiff-ccitt-g3-{name}", fax_picture(data, 3, **over), "default", expect)

    g3("white-ok", g3_white(), OK)
    g3("white-ok-be", g3_white(), OK, order=">")
    g3("white-with-a-return-to-control-ok", g3_white() + bits(EOL * 6), OK)
    g3("white-two-dimensional-ok", g3_white(two_dimensional=True), OK, t4=L(1))
    g3("white-with-fill-bits-ok", g3_white(fill=5), OK, t4=L(4))
    g3("white-with-fill-bits-and-no-flag-ok", g3_white(fill=5), OK)
    g3("line-without-an-end-of-line", bits("101010" * 8), CORRUPT)
    g3("three-lines-and-the-data-ends", g3_white(3), TRUNCATED)
    g3("empty", b"", TRUNCATED)
    g3("white-run-of-64-in-a-row-of-16", bits(EOL + "11011" + "00110101"), CORRUPT)
    g3("no-code-after-the-end-of-line", bits(EOL + "0" * 15 + "1"), CORRUPT)
    g3("missing-byte-counts", g3_white(), CORRUPT, counts=None)

    # Modified Huffman (RLE, compression 2): the runs of a row, then padding to a byte boundary.
    def rle(name, data, expect, **over):
        add(f"tiff-ccitt-rle-{name}", fax_picture(data, 2, **over), "default", expect)

    rle("white-ok", RLE_WHITE, OK)
    rle("white-ok-be", RLE_WHITE, OK, order=">")
    rle("white-run-of-64-in-a-row-of-16", bits("11011" + "00110101"), CORRUPT)
    rle("three-rows-and-the-data-ends", RLE_WHITE[:3], TRUNCATED)
    rle("only-zero-bits", bytes(8), TRUNCATED)
    rle("empty", b"", TRUNCATED)
    rle("garbage-with-a-one-at-the-end", bytes([0, 1] * 4), CORRUPT)
    rle("missing-byte-counts", RLE_WHITE, CORRUPT, counts=None)

    # Runs of length 0 add changing elements and no pixels. A row of 16 pixels has room for 19 elements; a row of
    # zero-length runs may not outgrow that, however long the data is, or the lists would grow without being
    # accounted for.
    white0, black0, white16, horizontal = "00110101", "0000110111", "101010", "001"
    one_row = dict(height=S(1), rps=S(1))
    rle("nine-zero-length-pairs-and-a-white-run-ok", bits((white0 + black0) * 9 + white16), OK, **one_row)
    rle("ten-zero-length-pairs-and-a-white-run", bits((white0 + black0) * 10 + white16), CORRUPT, **one_row)
    rle("zero-length-runs-until-the-data-ends", bits((white0 + black0) * 4000), CORRUPT, **one_row)
    g3("nine-zero-length-pairs-and-a-white-run-ok", bits(EOL + (white0 + black0) * 9 + white16), OK, **one_row)
    g3("ten-zero-length-pairs-and-a-white-run", bits(EOL + (white0 + black0) * 10 + white16), CORRUPT, **one_row)
    g4("eight-zero-length-horizontal-modes-ok", bits((horizontal + white0 + black0) * 8 + horizontal + white16 + black0),
       OK, **one_row)
    g4("nine-zero-length-horizontal-modes", bits((horizontal + white0 + black0) * 9 + horizontal + white16 + black0),
       CORRUPT, **one_row)
    g4("zero-length-horizontal-modes-until-the-data-ends", bits((horizontal + white0 + black0) * 4000), CORRUPT, **one_row)

    # The edges of a row: where a run, a vertical code or an end-of-line code is one step from being allowed.
    white2, black2, white3, black1, white9, black9, white17 = "0111", "11", "1000", "010", "10100", "000100", "101011"
    vertical0, pass_, left1, right1, right2 = "1", "0001", "010", "011", "000011"
    two_rows = dict(height=S(2), rps=S(2))
    rle("white-run-of-17-in-a-row-of-16", bits(white17), CORRUPT, **one_row)
    g3("line-with-ten-zeros-before-the-one", bits("0" * 10 + "1" + white16), CORRUPT, **one_row)
    g4("end-of-line-after-a-zero-length-horizontal-mode", bits(horizontal + white0 + black0 + EOL), CORRUPT, **one_row)
    g4("end-of-line-after-a-short-horizontal-mode", bits(horizontal + white2 + black2 + EOL), CORRUPT, **one_row)
    g4("horizontal-runs-that-overflow-together", bits(horizontal + white9 + black9), CORRUPT, **one_row)
    g4("pass-in-a-white-row-ok", bits(pass_ + vertical0), OK, **two_rows)
    g4("pass-ends-a-black-row-ok", bits("0000010" + pass_), OK, **one_row)
    g4("pass-ends-a-black-row-under-an-odd-reference-ok", bits("0000010" + pass_ + vertical0 + vertical0), OK, **two_rows)
    g4("vertical-right-1-leaves-the-row", bits(right1), CORRUPT, **one_row)
    g4("vertical-right-2-leaves-the-row", bits(right2), CORRUPT, **one_row)
    g4("vertical-left-stays-in-place", bits(horizontal + white3 + black1 + vertical0 + vertical0 + left1), CORRUPT, **two_rows)


def jpeg_cases(add, J):
    strip = J.jpeg(8, 8)

    def case(name, data, expect, **over):
        add(f"tiff-jpeg-{name}", picture(data, compression=S(7), **over), "default", expect)

    case("grey-ok", strip, OK)
    case("grey-ok-be", strip, OK, order=">")
    case("ycbcr-ok", J.jpeg(8, 8, J.C444), OK, photometric=S(6), spp=S(3), bits=S(8, 8, 8))
    case("rgb-ok", J.jpeg(8, 8, J.C444), OK, photometric=S(2), spp=S(3), bits=S(8, 8, 8))
    tables = J.SOI + J.jdqt() + J.DC0 + J.AC0 + J.EOI
    abbreviated = J.jpeg(8, 8, dqt=b"", tables=False)
    case("shared-tables-ok", abbreviated, OK, jtables=(UNDEFINED, tables))
    case("shared-tables-ok-be", abbreviated, OK, jtables=(UNDEFINED, tables), order=">")
    case("the-shared-tables-are-missing", abbreviated, CORRUPT)
    case("shared-tables-without-a-start-of-image", abbreviated, CORRUPT, jtables=(UNDEFINED, tables[2:]))
    case("shared-tables-past-the-end", strip, TRUNCATED, jtables=(UNDEFINED, Raw(100, 100000)))
    case("shared-tables-count-4294967295", strip, TRUNCATED, jtables=(UNDEFINED, Raw(0xFFFFFFFF, 72)))
    case("shared-tables-as-short", strip, CORRUPT, jtables=(SHORT, [1, 2, 3, 4]))
    case("garbage-instead-of-a-strip", GREY, CORRUPT)
    case("strip-wider-than-the-picture", J.jpeg(16, 8), CORRUPT)
    case("strip-shorter-than-the-picture", J.jpeg(8, 4), CORRUPT)
    case("strip-taller-than-the-picture-is-read-for-its-rows", J.jpeg(8, 16), OK)
    case("three-components-for-a-grey-picture", J.jpeg(8, 8, J.C444), CORRUPT)
    case("one-component-for-a-colour-picture", strip, CORRUPT, photometric=S(2), spp=S(3), bits=S(8, 8, 8))
    case("data-one-block-short", J.jpeg(32, 8, data=J.jbits(3)), TRUNCATED, width=S(32))
    case("missing-byte-counts", strip, CORRUPT, counts=None)
    case("byte-count-past-the-end", strip, TRUNCATED, counts=L(100000))
    case("12-bit-samples", strip, E2003, bits=S(12))
    # Sizes that a TIFF may have and that JPEG does not: the picture contradicts its own compression.
    for size in (1, 2, 4, 16):
        case(f"{size}-bit-samples", strip, CORRUPT, bits=S(size))
    case("16-bit-colour-samples", J.jpeg(8, 8, J.C444), CORRUPT, photometric=S(2), spp=S(3), bits=S(16, 16, 16))
    case("with-extra-samples", strip, E2003, spp=S(2), bits=S(8, 8))
    case("with-separate-planes", J.jpeg(8, 8), E2003, planar=S(2), photometric=S(2), spp=S(3), bits=S(8, 8, 8),
         offsets=L(8, 8, 8), counts=L(len(strip), len(strip), len(strip)))
    # Two strips of four rows each.
    half = J.jpeg(8, 4)
    two = dict(rps=S(4), offsets=L(8, 8 + len(half)), counts=L(len(half), len(half)))
    case("two-strips-ok", half + half, OK, **two)
    case("two-strips-the-second-is-garbage", half + bytes(len(half)), CORRUPT, **two)
    case("two-strips-the-second-is-for-another-width", half + J.jpeg(16, 4), CORRUPT, **{
        **two, "counts": L(len(half), len(J.jpeg(16, 4)))})


def cases(add, jpeg):
    lzw(add)
    packbits_cases(add)
    deflate_cases(add)
    ccitt_cases(add)
    jpeg_cases(add, jpeg)
