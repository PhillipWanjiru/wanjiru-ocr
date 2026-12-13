"""Hostile TIFF files: what the tags mean. The colour model, the sizes of samples, the extra samples, the
predictor, the layout of strips and tiles, and how each of them fits the others.

An outcome of WNJ-E2003 says the specification defines the file and this decoder does not read it; WNJ-E2005
says the specification forbids the combination. Where the specification leaves a reader free, the case says
which way the policy of crates/wanjiru-codecs/src/tiff/mod.rs goes (and, in its name, that libtiff does the same).
"""
from evil_tiff import (CORRUPT, G4_WHITE, GREY, LIMIT_PIXELS, LONG, OK, SHORT, TRUNCATED, UNSUPPORTED_FEATURE as E2003,
                       L, Raw, S, bilevel, fax_picture, g3_white, lzw_literals, packbits, palette, picture, rgb)


def photometric(add):
    for value, expect in ((0, OK), (1, OK), (4, E2003), (5, E2003), (6, E2003), (7, CORRUPT), (8, E2003),
                          (9, E2003), (10, E2003), (11, CORRUPT), (12, CORRUPT), (32802, CORRUPT),
                          (32803, E2003), (32804, CORRUPT), (34891, CORRUPT), (34892, E2003), (34893, CORRUPT),
                          (65535, CORRUPT)):
        add(f"tiff-photometric-{value}", picture(photometric=S(value)), "default", expect)
    # Nonsense in the structure is refused before a colour model that is only not decoded is looked at.
    add("tiff-samples-0-with-cmyk", picture(spp=S(0), photometric=S(5)), "default", CORRUPT)
    add("tiff-samples-0-with-lab", picture(spp=S(0), photometric=S(8)), "default", CORRUPT)
    add("tiff-photometric-rgb-with-one-sample", picture(photometric=S(2)), "default", CORRUPT)
    add("tiff-photometric-rgb-with-two-samples", picture(data=bytes(128), photometric=S(2), spp=S(2), bits=S(8, 8)),
        "default", CORRUPT)
    add("tiff-photometric-rgb-ok", rgb(), "default", OK)
    add("tiff-photometric-rgb-ok-be", rgb(order=">"), "default", OK)
    add("tiff-photometric-palette-without-a-colour-map", palette(colormap=None), "default", CORRUPT)


def compression(add):
    for value in (0, 9, 10, 99, 32766, 32771, 32809, 34676, 34677, 34712, 34925, 50000, 50001, 65535):
        add(f"tiff-compression-{value}", picture(compression=S(value)), "default", E2003)
    add("tiff-compression-6-old-style-jpeg", picture(compression=S(6)), "default", E2003)


def bits_and_samples(add):
    for value in (0, 65, 255, 65535):
        add(f"tiff-bits-{value}", picture(bits=S(value)), "default", CORRUPT)
    for value in (3, 5, 6, 7, 9, 12, 24, 32, 64):
        add(f"tiff-bits-{value}", picture(bits=S(value)), "default", E2003)
    for value, size in ((1, 8), (2, 16), (4, 32)):
        add(f"tiff-bits-{value}-ok", picture(bits=S(value), data=bytes(size)), "default", OK)
    add("tiff-bits-16-ok", picture(bits=S(16), data=bytes(128)), "default", OK)
    add("tiff-bits-16-ok-be", picture(bits=S(16), data=bytes(128), order=">"), "default", OK)
    add("tiff-bits-16-with-a-byte-count-of-64", picture(bits=S(16)), "default", CORRUPT)
    # One value for all the samples is read as the same value for each (as libtiff reads it).
    add("tiff-rgb-one-bits-value-for-three-samples", rgb(bits=S(8)), "default", OK)
    add("tiff-rgb-two-bits-values", rgb(bits=S(8, 8)), "default", CORRUPT)
    add("tiff-rgb-four-bits-values", rgb(bits=S(8, 8, 8, 8)), "default", CORRUPT)
    add("tiff-rgb-no-bits-values", rgb(bits=(SHORT, [])), "default", CORRUPT)
    add("tiff-rgb-bits-8-8-4", rgb(bits=S(8, 8, 4)), "default", E2003)
    add("tiff-rgb-bits-8-16-16", rgb(bits=S(8, 16, 16)), "default", E2003)
    add("tiff-rgb-bits-16-16-8", rgb(bits=S(16, 16, 8)), "default", E2003)
    add("tiff-rgb-bits-16-ok", rgb(bits=S(16, 16, 16), data=bytes(384)), "default", OK)

    add("tiff-samples-0", picture(spp=S(0)), "default", CORRUPT)
    for value in (17, 255, 65535):
        add(f"tiff-samples-{value}", picture(spp=S(value)), "default", E2003)
    add("tiff-samples-2-without-extra-samples-tag", picture(data=bytes(128), spp=S(2)), "default", OK)
    add("tiff-samples-16-grey", picture(data=bytes(1024), spp=S(16), bits=(SHORT, [8] * 16)), "default", OK)
    add("tiff-samples-16-grey-with-one-bits-value", picture(data=bytes(1024), spp=S(16)), "default", OK)
    # Samples of fewer than eight bits are decoded one to a pixel: a second sample shares the byte, and that is refused.
    for value, size in ((1, 16), (2, 32), (4, 64)):
        add(f"tiff-grey-and-alpha-of-{value}-bits", picture(data=bytes(size), spp=S(2), bits=S(value, value),
                                                            extra=S(2)), "default", E2003)
        add(f"tiff-two-samples-of-{value}-bits-without-the-extra-samples-tag",
            picture(data=bytes(size), spp=S(2), bits=S(value, value)), "default", E2003)
    add("tiff-three-samples-of-4-bits-in-the-colour-model-of-grey", picture(data=bytes(96), spp=S(3), bits=S(4, 4, 4)),
        "default", E2003)

    # SampleFormat: only unsigned whole numbers are decoded.
    add("tiff-sample-format-1-ok", picture(format=S(1)), "default", OK)
    for value in (0, 2, 3, 4):
        add(f"tiff-sample-format-{value}", picture(format=S(value)), "default", E2003)
    add("tiff-sample-format-count-2-for-one-sample", picture(format=S(1, 1)), "default", CORRUPT)
    add("tiff-sample-format-count-0", picture(format=(SHORT, [])), "default", CORRUPT)
    add("tiff-sample-format-as-long", picture(format=(LONG, [1])), "default", CORRUPT)
    add("tiff-sample-format-rgb-1-1-1", rgb(format=S(1, 1, 1)), "default", OK)
    add("tiff-sample-format-rgb-one-value", rgb(format=S(1)), "default", OK)
    add("tiff-sample-format-rgb-1-1-3", rgb(format=S(1, 1, 3)), "default", E2003)
    add("tiff-sample-format-rgb-1-1", rgb(format=S(1, 1)), "default", CORRUPT)


def extra_samples(add):
    grey_alpha = dict(data=bytes(128), spp=S(2), bits=S(8, 8))
    for value, expect in ((0, OK), (1, OK), (2, OK), (3, CORRUPT), (65535, CORRUPT)):
        add(f"tiff-extra-samples-{value}", picture(extra=S(value), **grey_alpha), "default", expect)
    add("tiff-extra-samples-absent", picture(**grey_alpha), "default", OK)
    add("tiff-extra-samples-two-for-one", picture(extra=S(2, 2), **grey_alpha), "default", CORRUPT)
    add("tiff-extra-samples-none-for-one", picture(extra=(SHORT, []), **grey_alpha), "default", CORRUPT)
    add("tiff-extra-samples-as-long", picture(extra=(LONG, [2]), **grey_alpha), "default", CORRUPT)
    add("tiff-extra-samples-for-an-image-without-any", picture(extra=S(2)), "default", CORRUPT)
    add("tiff-extra-samples-empty-for-an-image-without-any", picture(extra=(SHORT, [])), "default", OK)
    rgba = dict(data=bytes(256), spp=S(4), bits=S(8, 8, 8, 8))
    add("tiff-extra-samples-rgba", rgb(extra=S(2), **rgba), "default", OK)
    add("tiff-extra-samples-rgba-premultiplied", rgb(extra=S(1), **rgba), "default", OK)
    add("tiff-extra-samples-rgba-be", rgb(extra=S(2), order=">", **rgba), "default", OK)
    rgbaa = dict(data=bytes(320), spp=S(5), bits=(SHORT, [8] * 5))
    add("tiff-extra-samples-two-alphas-the-first-is-used", rgb(extra=S(2, 2), **rgbaa), "default", OK)
    add("tiff-extra-samples-unspecified-then-alpha", rgb(extra=S(0, 2), **rgbaa), "default", OK)
    add("tiff-extra-samples-two-for-one-in-rgba", rgb(extra=S(2, 2), **rgba), "default", CORRUPT)


def predictor(add):
    lzw = dict(data=lzw_literals(GREY), compression=S(5))
    add("tiff-predictor-1-lzw", picture(predictor=S(1), **lzw), "default", OK)
    add("tiff-predictor-2-lzw", picture(predictor=S(2), **lzw), "default", OK)
    add("tiff-predictor-2-lzw-be", picture(predictor=S(2), order=">", **lzw), "default", OK)
    add("tiff-predictor-2-lzw-16-bit", picture(data=lzw_literals(bytes(128)), compression=S(5), bits=S(16),
                                               predictor=S(2)), "default", OK)
    add("tiff-predictor-2-raw-is-ignored", picture(predictor=S(2)), "default", OK)
    add("tiff-predictor-2-packbits-is-ignored", picture(data=packbits(GREY), compression=S(32773), predictor=S(2)),
        "default", OK)
    add("tiff-predictor-2-lzw-1-bit", bilevel(data=lzw_literals(bytes(8)), compression=S(5), predictor=S(2)),
        "default", E2003)
    add("tiff-predictor-2-lzw-4-bit", picture(data=lzw_literals(bytes(32)), compression=S(5), bits=S(4),
                                              predictor=S(2)), "default", E2003)
    add("tiff-predictor-3-floating-point", picture(predictor=S(3)), "default", E2003)
    add("tiff-predictor-3-floating-point-lzw", picture(predictor=S(3), **lzw), "default", E2003)
    for value in (0, 4, 65535):
        add(f"tiff-predictor-{value}", picture(predictor=S(value)), "default", CORRUPT)


def fill_order_and_planes(add):
    for value in (0, 3, 65535):
        add(f"tiff-fill-order-{value}", picture(fill=S(value)), "default", CORRUPT)
    add("tiff-fill-order-2-reverses-the-bits", picture(fill=S(2)), "default", OK)
    for value in (0, 3, 65535):
        add(f"tiff-planar-{value}", picture(planar=S(value)), "default", CORRUPT)
    add("tiff-planar-2-for-one-sample-is-chunky", picture(planar=S(2)), "default", OK)
    # Two samples are two planes, and three are three: the number of planes is not looked at only from three.
    add("tiff-planar-grey-and-alpha", picture(data=bytes(128), spp=S(2), bits=S(8, 8), extra=S(2), planar=S(2),
                                              offsets=L(8, 72), counts=L(64, 64)), "default", OK)
    add("tiff-planar-grey-and-alpha-with-one-strip-listed", picture(data=bytes(128), spp=S(2), bits=S(8, 8),
                                                                   extra=S(2), planar=S(2), offsets=L(8),
                                                                   counts=L(64)), "default", CORRUPT)
    planes = dict(planar=S(2), rps=S(8))
    add("tiff-planar-rgb", rgb(offsets=L(8, 72, 136), counts=L(64, 64, 64), **planes), "default", OK)
    add("tiff-planar-rgb-be", rgb(offsets=L(8, 72, 136), counts=L(64, 64, 64), order=">", **planes), "default", OK)
    add("tiff-planar-rgb-with-one-strip-listed", rgb(offsets=L(8), counts=L(64), **planes), "default", CORRUPT)
    add("tiff-planar-rgb-with-one-byte-count", rgb(offsets=L(8, 72, 136), counts=L(64), **planes), "default", CORRUPT)
    add("tiff-planar-rgb-with-the-last-plane-past-the-end", rgb(offsets=L(8, 72, 100000), counts=L(64, 64, 64),
                                                                **planes), "default", TRUNCATED)


def palettes(add):
    add("tiff-palette-8-bit-ok", palette(), "default", OK)
    add("tiff-palette-8-bit-ok-be", palette(order=">"), "default", OK)
    add("tiff-palette-4-bit-ok", palette(bits=4, data=bytes(range(32))), "default", OK)
    add("tiff-palette-2-bit-ok", palette(bits=2, data=bytes(range(16))), "default", OK)
    add("tiff-palette-1-bit-ok", palette(bits=1, data=bytes(range(8))), "default", OK)
    add("tiff-palette-entries-below-256-are-8-bit", palette(entries=[i % 256 for i in range(768)]), "default", OK)
    add("tiff-palette-all-grey", palette(entries=[i * 257 for i in range(256)] * 3), "default", OK)
    add("tiff-palette-767-values", palette(entries=[300] * 767), "default", CORRUPT)
    add("tiff-palette-769-values", palette(entries=[300] * 769), "default", CORRUPT)
    add("tiff-palette-no-values", palette(entries=[]), "default", CORRUPT)
    add("tiff-palette-4-bit-with-the-map-of-8-bit", palette(bits=4, data=bytes(range(32)), entries=[300] * 768),
        "default", CORRUPT)
    add("tiff-palette-8-bit-with-the-map-of-4-bit", palette(entries=[300] * 48), "default", CORRUPT)
    add("tiff-palette-colour-map-missing", palette(colormap=None), "default", CORRUPT)
    add("tiff-palette-colour-map-as-long", palette(colormap=(LONG, [300] * 768)), "default", CORRUPT)
    add("tiff-palette-colour-map-past-the-end", palette(colormap=(SHORT, Raw(768, 0xFFFFF000))), "default", TRUNCATED)
    add("tiff-palette-colour-map-over-the-end", palette(colormap=(SHORT, Raw(768, 100000))), "default", TRUNCATED)
    add("tiff-palette-16-bit", palette(bits=16, entries=[0] * 6), "default", E2003)
    add("tiff-palette-3-bit", palette(bits=3, entries=[0] * 24), "default", E2003)
    add("tiff-palette-with-extra-samples", palette(data=bytes(128), spp=S(2), entries=[300] * 768, bits=8),
        "default", E2003)
    add("tiff-palette-with-ccitt", palette(bits=1, data=G4_WHITE, compression=S(4), width=S(16), entries=[0, 65535] * 3),
        "default", CORRUPT)


def fax_needs(add):
    """What CCITT compression requires of the picture: one sample of one bit, grey."""
    add("tiff-ccitt-8-bit-samples", fax_picture(G4_WHITE, bits=S(8)), "default", CORRUPT)
    add("tiff-ccitt-2-bit-samples", fax_picture(G4_WHITE, bits=S(2)), "default", CORRUPT)
    add("tiff-ccitt-three-samples", fax_picture(G4_WHITE, bits=S(1, 1, 1), spp=S(3), photometric=S(2)),
        "default", CORRUPT)
    add("tiff-ccitt-two-samples", fax_picture(G4_WHITE, bits=S(1, 1), spp=S(2)), "default", CORRUPT)
    add("tiff-ccitt-two-samples-one-of-them-alpha", fax_picture(G4_WHITE, bits=S(1, 1), spp=S(2), extra=S(2)),
        "default", CORRUPT)
    add("tiff-ccitt-palette", fax_picture(G4_WHITE, photometric=S(3), colormap=(SHORT, [0, 65535] * 3)),
        "default", CORRUPT)
    add("tiff-ccitt-g3-8-bit-samples", fax_picture(g3_white(), kind=3, bits=S(8)), "default", CORRUPT)
    add("tiff-ccitt-rle-8-bit-samples", fax_picture(bytes([0xA8] * 8), kind=2, bits=S(8)), "default", CORRUPT)
    add("tiff-ccitt-g3-uncompressed-mode", fax_picture(g3_white(), kind=3, t4=L(2)), "default", E2003)
    add("tiff-ccitt-g3-uncompressed-mode-and-2d", fax_picture(g3_white(), kind=3, t4=L(3)), "default", E2003)
    add("tiff-ccitt-g4-uncompressed-mode", fax_picture(G4_WHITE, t6=L(2)), "default", E2003)
    add("tiff-ccitt-g4-uncompressed-mode-be", fax_picture(G4_WHITE, t6=L(2), order=">"), "default", E2003)


def layout(add):
    add("tiff-rows-per-strip-0", picture(rps=S(0)), "default", CORRUPT)
    add("tiff-rows-per-strip-4294967295", picture(rps=L(0xFFFFFFFF)), "default", OK)
    add("tiff-rows-per-strip-3-the-last-strip-is-short", picture(rps=S(3), offsets=L(8, 32, 56), counts=L(24, 24, 16)),
        "default", OK)
    add("tiff-rows-per-strip-5-the-last-strip-is-padded", picture(data=bytes(80), rps=S(5), offsets=L(8, 48),
                                                                  counts=L(40, 40)), "default", OK)
    add("tiff-rows-per-strip-5-the-last-strip-is-short", picture(rps=S(5), offsets=L(8, 48), counts=L(40, 24)),
        "default", OK)
    add("tiff-strips-3-offsets-for-4", picture(rps=S(2), offsets=L(8, 24, 40), counts=L(16, 16, 16, 16)),
        "default", CORRUPT)
    add("tiff-strips-5-offsets-for-4", picture(rps=S(2), offsets=L(8, 24, 40, 56, 60), counts=L(16, 16, 16, 16)),
        "default", CORRUPT)
    add("tiff-strips-3-byte-counts-for-4", picture(rps=S(2), offsets=L(8, 24, 40, 56), counts=L(16, 16, 16)),
        "default", CORRUPT)
    add("tiff-strips-no-offsets", picture(offsets=(LONG, [])), "default", CORRUPT)
    add("tiff-strips-two-offsets-for-one-strip", picture(rps=None, offsets=L(8, 40)), "default", CORRUPT)
    add("tiff-strips-height-9-for-one-strip-of-8", picture(height=S(9)), "default", CORRUPT)

    tiled = dict(tw=S(8), th=S(8), toffsets=L(8), tcounts=L(64), offsets=None, counts=None, rps=None)

    def tiles(**over):
        return picture(**{**tiled, **over})

    add("tiff-tile-one-ok", tiles(), "default", OK)
    add("tiff-tile-one-ok-be", tiles(order=">"), "default", OK)
    add("tiff-tile-without-a-byte-count-is-fine-for-raw-data", tiles(tcounts=None), "default", OK)
    add("tiff-tile-width-missing", tiles(tw=None), "default", CORRUPT)
    add("tiff-tile-length-missing", tiles(th=None), "default", CORRUPT)
    add("tiff-tile-offsets-missing", tiles(toffsets=None), "default", CORRUPT)
    add("tiff-tile-only-offsets-listed", tiles(tw=None, th=None), "default", CORRUPT)
    add("tiff-tile-width-0", tiles(tw=S(0)), "default", CORRUPT)
    add("tiff-tile-length-0", tiles(th=S(0)), "default", CORRUPT)
    add("tiff-tile-offsets-two-for-one", tiles(toffsets=L(8, 8)), "default", CORRUPT)
    add("tiff-tile-byte-counts-two-for-one", tiles(tcounts=L(64, 64)), "default", CORRUPT)
    add("tiff-tile-offsets-none", tiles(toffsets=(LONG, [])), "default", CORRUPT)
    add("tiff-tile-bigger-than-the-image-and-all-there", picture(data=bytes(256), tw=S(16), th=S(16),
                                                                 toffsets=L(8), tcounts=L(256), offsets=None,
                                                                 counts=None, rps=None), "default", OK)
    add("tiff-tile-bigger-than-the-image-and-cut", tiles(tw=S(16), th=S(16), tcounts=L(256)), "default", TRUNCATED)
    # A tile width that is not a multiple of 16 breaks the specification; libtiff reads such files, and so does this.
    add("tiff-tile-7-by-5-is-read-like-libtiff", picture(data=bytes(140), tw=S(7), th=S(5), toffsets=L(8, 43, 78, 113),
                                                         tcounts=L(35, 35, 35, 35), offsets=None, counts=None,
                                                         rps=None), "default", OK)
    add("tiff-tile-65535-by-65535", tiles(tw=S(65535), th=S(65535)), "default", LIMIT_PIXELS)
    add("tiff-tile-4294967295-by-4294967295", tiles(tw=L(0xFFFFFFFF), th=L(0xFFFFFFFF)), "default", LIMIT_PIXELS)
    add("tiff-tile-4294967295-by-8", tiles(tw=L(0xFFFFFFFF), th=S(8)), "default", LIMIT_PIXELS)
    add("tiff-tile-8-by-4294967295", tiles(tw=S(8), th=L(0xFFFFFFFF)), "default", LIMIT_PIXELS)
    # A tile one pixel wide (or high) needs eight of them to cover the picture; the layout is wrong before the
    # size is, and the directory lists one.
    add("tiff-tile-4294967295-by-1-needs-eight-tiles", tiles(tw=L(0xFFFFFFFF), th=S(1)), "default", CORRUPT)
    add("tiff-tile-1-by-4294967295-needs-eight-tiles", tiles(tw=S(1), th=L(0xFFFFFFFF)), "default", CORRUPT)
    # The limit on pixels is on a whole tile as much as on the picture.
    add("tiff-tile-2048-by-2048-small-is-at-the-limit-and-cut", tiles(tw=S(2048), th=S(2048), tcounts=L(1 << 22)),
        "small", TRUNCATED)
    add("tiff-tile-2048-by-2049-small-is-over-the-limit", tiles(tw=S(2048), th=S(2049), tcounts=L(1 << 22)),
        "small", LIMIT_PIXELS)
    add("tiff-tile-2048-by-2049-default-is-cut", tiles(tw=S(2048), th=S(2049), tcounts=L(1 << 22)),
        "default", TRUNCATED)


def cases(add):
    photometric(add)
    compression(add)
    bits_and_samples(add)
    extra_samples(add)
    predictor(add)
    fill_order_and_planes(add)
    palettes(add)
    fax_needs(add)
    layout(add)
