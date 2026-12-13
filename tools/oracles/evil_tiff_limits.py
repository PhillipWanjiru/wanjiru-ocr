"""Hostile TIFF files: the limits. Pictures that claim more than a profile allows, directories with more
entries than it allows, claims of output that no file this size could back, and large pictures that are
legitimate and must not be refused.

Profiles (crates/wanjiru-codecs/tests/evil.rs): `default` is Limits::default() (8192 x 8192 pixels, 1 GiB,
256 frames, 65536 to 1, the first 32 MiB of output free of the ratio rule, a million structural objects);
`small` is Limits::small() (2^22 pixels, 64 MiB, 16 frames, 8 MiB free, 65536 objects); `tight` is the default
with 20 000 bytes of memory and 1000 structural objects; `unbounded` is the default with no limit on pixels (the
ceiling of 2^28 pixels of an image buffer still stands); `free-40` is the default with 40 bytes of output free of the
ratio rule and no ratio beyond them. A directory counts as one structural object and each of its entries as one more.
"""
import zlib

from evil_tiff import (CORRUPT, EOL, L, LIMIT_FRAMES, LIMIT_MEMORY, LIMIT_PIXELS, LIMIT_RATIO, LIMIT_STRUCTURE, LONG,
                       OK, S, TRUNCATED, bits, fax_picture, lzw_codes, lzw_literals, packbits, picture, rgb)
from evil_tiff_streams import reverse_bits


def pixels(add):
    big = dict(rps=None)  # one strip, however many rows
    # The limit is on the product of the sides, and a picture exactly at it is not refused for its size (these have
    # no pixels in the file, so they end as truncated, which shows the size was accepted).
    add("tiff-small-2048-by-2048-is-at-the-limit", picture(width=S(2048), height=S(2048), **big), "small", TRUNCATED)
    add("tiff-small-4096-by-1024-is-at-the-limit", picture(width=S(4096), height=S(1024), **big), "small", TRUNCATED)
    add("tiff-small-2049-by-2048-is-over-the-limit", picture(width=S(2049), height=S(2048), **big), "small", LIMIT_PIXELS)
    add("tiff-small-1-by-4194305-is-over-the-limit", picture(width=S(1), height=L(4194305), **big), "small", LIMIT_PIXELS)
    add("tiff-default-8192-by-8192-is-at-the-limit", picture(width=S(8192), height=S(8192), **big), "default", TRUNCATED)
    add("tiff-default-8192-by-8193-is-over-the-limit", picture(width=S(8192), height=S(8193), **big), "default",
        LIMIT_PIXELS)
    add("tiff-default-65535-by-65535", picture(width=S(65535), height=S(65535), **big), "default", LIMIT_PIXELS)


def tiles(add):
    """The pixels of one tile are limited as the pixels of a picture are, whatever the size of the picture: a tile is
    read whole and its size is the claim of a file that may hold a few bytes. A tile exactly at the limit is accepted
    (the file has no data for it, so it ends as truncated), one pixel over is not. The ceiling of an image buffer
    (2^28 pixels) stands even when the caller allows more."""
    def tiled(tw, th):  # a picture of one pixel, so that any tile is the one tile that covers it
        return picture(bytes(8), width=S(1), height=S(1), rps=None, offsets=None, counts=None, tw=L(tw), th=L(th),
                       toffsets=L(8))

    add("tiff-small-tile-2048-by-2048-is-at-the-limit", tiled(2048, 2048), "small", TRUNCATED)
    add("tiff-small-tile-4194304-by-1-is-at-the-limit", tiled(4194304, 1), "small", TRUNCATED)
    add("tiff-small-tile-2048-by-2049-is-over-the-limit", tiled(2048, 2049), "small", LIMIT_PIXELS)
    add("tiff-small-tile-2049-by-2048-is-over-the-limit", tiled(2049, 2048), "small", LIMIT_PIXELS)
    add("tiff-small-tile-1-by-4194305-is-one-pixel-over-the-limit", tiled(1, 4194305), "small", LIMIT_PIXELS)
    add("tiff-small-tile-5-by-838861-is-one-pixel-over-the-limit", tiled(5, 838861), "small", LIMIT_PIXELS)
    add("tiff-unbounded-tile-16384-by-16384-is-at-the-ceiling", tiled(16384, 16384), "unbounded", TRUNCATED)
    add("tiff-unbounded-tile-1-by-268435456-is-at-the-ceiling", tiled(1, 1 << 28), "unbounded", TRUNCATED)
    add("tiff-unbounded-tile-1-by-268435457-is-over-the-ceiling", tiled(1, (1 << 28) + 1), "unbounded", LIMIT_PIXELS)
    add("tiff-unbounded-tile-16384-by-16385-is-over-the-ceiling", tiled(16384, 16385), "unbounded", LIMIT_PIXELS)
    add("tiff-unbounded-tile-4294967295-by-4294967295", tiled(0xFFFFFFFF, 0xFFFFFFFF), "unbounded", LIMIT_PIXELS)


def structure(add):
    def entries(n):
        return picture(more=[(60000 + i, LONG, [0]) for i in range(n - 9)])

    add("tiff-tight-999-entries-is-the-most", entries(999), "tight", OK)
    add("tiff-tight-1000-entries-is-one-too-many", entries(1000), "tight", LIMIT_STRUCTURE)
    add("tiff-tight-1500-entries", entries(1500), "tight", LIMIT_STRUCTURE)
    add("tiff-default-1500-entries", entries(1500), "default", OK)


def memory(add):
    add("tiff-tight-100-by-100-grey-fits", picture(bytes(10000), width=S(100), height=S(100), rps=S(100)), "tight", OK)
    add("tiff-tight-100-by-100-rgb-does-not-fit", rgb(bytes(30000), width=S(100), height=S(100), rps=S(100)),
        "tight", LIMIT_MEMORY)
    # 2048 x 2048 samples of 16 samples of 16 bits is 128 MiB of strip, claimed by a file of 4 KiB: the ratio rule
    # allows it (4 KiB x 65536 is more) and the memory limit of the profile does not.
    claim = dict(width=S(2048), height=S(2048), rps=None, spp=S(16), bits=S(16))
    add("tiff-small-claims-128-mib-of-strip-in-packbits", picture(bytes(4096), compression=S(32773), **claim), "small",
        LIMIT_MEMORY)
    add("tiff-small-claims-128-mib-of-strip-in-lzw", picture(bytes(4096), compression=S(5), **claim), "small",
        LIMIT_MEMORY)
    add("tiff-small-claims-128-mib-of-strip-in-deflate", picture(bytes([0x78, 0x01]) + bytes(4094), compression=S(8),
                                                                  **claim), "small", LIMIT_MEMORY)


def reuse(add):
    """What a strip needs is given back when the strip is done: a picture of many strips costs the picture and one
    strip. The `tight` profile holds 20 000 bytes; this picture is 15 000 and each strip 1 000, so the strips one at a
    time fit (16 000) and all together (30 000) would not. The data of a strip that is read with its bits turned
    (FillOrder 2) is held beside the strip that is made from it, and that is counted too."""
    rows = [bytes((x * 3 + y * 5) & 0xFF for x in range(100)) for y in range(150)]
    strips = [packbits(b"".join(rows[i:i + 10])) for i in range(0, 150, 10)]
    offsets, at = [], 8
    for strip in strips:
        offsets.append(at)
        at += len(strip)
    add("tiff-tight-15-packbits-strips-reuse-their-memory",
        picture(b"".join(strips), compression=S(32773), width=S(100), height=S(150), rps=S(10), offsets=L(*offsets),
                counts=L(*map(len, strips))), "tight", OK)
    # 10 000 bytes of picture and one strip of 10 000 are 20 000, the whole of the profile; the 10 079 bytes of
    # packed data, turned bit by bit into a copy, are the bytes over it.
    stream = packbits(bytes((x * 7 + y) & 0xFF for y in range(100) for x in range(100)))
    one = dict(compression=S(32773), width=S(100), height=S(100), rps=S(100))
    add("tiff-tight-packbits-100-by-100-fits-exactly", picture(stream, **one), "tight", OK)
    add("tiff-tight-packbits-100-by-100-with-reversed-bits-does-not-fit", picture(reverse_bits(stream), fill=S(2), **one),
        "tight", LIMIT_MEMORY)
    # A bilevel strip is a bit to a pixel and the picture a byte: 400 x 40 is 16 000 bytes of picture, 2 000 of
    # strip and 3 224 of changing elements (two lines of 403 words of 4 bytes) for the decoder, 21 224 in all.
    for rows, expect, word in ((30, OK, "fits"), (40, LIMIT_MEMORY, "does-not-fit")):
        add(f"tiff-tight-ccitt-g4-400-by-{rows}-{word}",
            fax_picture(bits("1" * rows + EOL * 2), 4, width=S(400), height=S(rows), rps=None), "tight", expect)


def free_allowance(add):
    """Output is counted by the rows a strip needs and not by the room of a whole strip: the last strip of a picture
    is shorter than the others and counts at its own size. The `free-40` profile leaves 40 bytes of output free and
    allows no ratio beyond them, so 40 bytes pass and 41 do not, in every scheme."""
    def strips(encode, compression, rows):
        grey = bytes((x * 31 + y * 7) & 0xFF for y in range(rows) for x in range(8))
        chunks = [encode(grey[i:i + 32]) for i in range(0, len(grey), 32)]  # four rows to a strip
        offsets, at = [], 8
        for chunk in chunks:
            offsets.append(at)
            at += len(chunk)
        return picture(b"".join(chunks), compression=S(compression), width=S(8), height=S(rows), rps=S(4),
                       offsets=L(*offsets), counts=L(*map(len, chunks)))

    for name, encode, compression in (("packbits", packbits, 32773), ("lzw", lzw_literals, 5),
                                      ("deflate", zlib.compress, 8)):
        add(f"tiff-free-40-{name}-5-rows-of-8-is-40-bytes", strips(encode, compression, 5), "free-40", OK)
        add(f"tiff-free-40-{name}-6-rows-of-8-is-48-bytes", strips(encode, compression, 6), "free-40", LIMIT_RATIO)
    # Two bytes a row of 16 pixels.
    for rows, expect in ((20, OK), (21, LIMIT_RATIO)):
        add(f"tiff-free-40-ccitt-g4-{rows}-rows-of-2-is-{2 * rows}-bytes",
            fax_picture(bits("1" * rows + EOL * 2), 4, height=S(rows), rps=None), "free-40", expect)


def bombs(add):
    """A claim of output out of proportion to the file is refused before it is produced; a claim under the free
    allowance, or in proportion, is not."""
    tiny_lzw = lzw_codes([(256, 9), (257, 9)])
    wide = dict(rps=None)
    add("tiff-bomb-6000-by-6000-lzw", picture(tiny_lzw, compression=S(5), width=S(6000), height=S(6000), **wide),
        "default", LIMIT_RATIO)
    add("tiff-bomb-6000-by-6000-packbits", picture(bytes([0xC1, 0x55]), compression=S(32773), width=S(6000),
                                                   height=S(6000), **wide), "default", LIMIT_RATIO)
    add("tiff-bomb-6000-by-6000-deflate", picture(zlib.compress(bytes(100)), compression=S(8), width=S(6000),
                                                  height=S(6000), **wide), "default", LIMIT_RATIO)
    add("tiff-bomb-6000-by-6000-lzw-be", picture(tiny_lzw, compression=S(5), width=S(6000), height=S(6000),
                                                 order=">", **wide), "default", LIMIT_RATIO)
    # 25 MB is under the 32 MiB that the ratio rule leaves free: the picture is accepted and its data is too short.
    add("tiff-bomb-5000-by-5000-is-under-the-free-allowance", picture(tiny_lzw, compression=S(5), width=S(5000),
                                                                       height=S(5000), **wide), "default", TRUNCATED)
    add("tiff-bomb-2000-by-2000-rgb-packbits-small", rgb(bytes([0xC1, 0x55]), compression=S(32773), width=S(2000),
                                                         height=S(2000), **wide), "small", LIMIT_RATIO)
    add("tiff-bomb-2000-by-2000-rgb-packbits-default", rgb(bytes([0xC1, 0x55]), compression=S(32773), width=S(2000),
                                                           height=S(2000), **wide), "default", TRUNCATED)
    # Bilevel data is eight pixels to the byte: 8000 x 8000 is 8 MB of strip, under the free allowance.
    add("tiff-bomb-8000-by-8000-ccitt-with-no-rows", fax_picture(bits(EOL * 2), 4, width=S(8000), height=S(8000), **wide),
        "default", TRUNCATED)


def large_and_legitimate(add):
    """Big pictures that cost the file almost nothing and are fine: blank scans."""
    add("tiff-deflate-blank-4000-by-4000-grey-ok", picture(zlib.compress(bytes(4000 * 4000), 9), compression=S(8),
                                                           width=S(4000), height=S(4000), rps=None), "default", OK)
    add("tiff-packbits-blank-2000-by-2000-grey-ok", picture(packbits_blank(2000 * 2000), compression=S(32773),
                                                            width=S(2000), height=S(2000), rps=None), "default", OK)
    add("tiff-ccitt-g4-blank-8000-by-8000-ok", fax_picture(bits("1" * 8000 + EOL * 2), 4, width=S(8000), height=S(8000),
                                                           rps=None), "default", OK)


def packbits_blank(n):
    """PackBits of `n` zero bytes: runs of 128."""
    out = bytearray()
    while n > 0:
        run = min(n, 128)
        out += bytes([(257 - run) & 0xFF, 0])
        n -= run
    return bytes(out)


def cases(add):
    pixels(add)
    tiles(add)
    structure(add)
    memory(add)
    reuse(add)
    free_allowance(add)
    bombs(add)
    large_and_legitimate(add)
