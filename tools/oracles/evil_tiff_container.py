"""Hostile TIFF files: the container (header, directories, links), the entries (types, counts, value offsets)
and the places strips are said to be.

`picture()` is an 8 x 8 grey picture: the header, 64 bytes of pixels at offset 8, and one directory of nine
entries at offset 72, all values inside their entries; the file is 186 bytes.
"""
from evil_tiff import (ASCII, BYTE, CORRUPT, DOUBLE, End, FLOAT, GREY, LONG, OK, RATIONAL, SBYTE, SHORT, SLONG,
                       SSHORT, TRUNCATED, UNDEFINED, UNKNOWN, UNSUPPORTED_FEATURE, Dir, L, Raw, S, picture,
                       tags, tiff)

DIR_AT = 8 + 64  # where the directory of picture() starts
DUMMY = [(65000, LONG, [0])]  # a directory of one tag that nobody reads


def header_and_directories(add):
    base = picture()
    add("tiff-ok-raw-le", base, "default", OK)
    add("tiff-ok-raw-be", picture(order=">"), "default", OK)
    add("tiff-ok-two-frames", tiff([tags(), tags()], GREY), "default", OK)

    # The header. A signature that is not one of the four is not a TIFF at all.
    add("tiff-signature-only-ii", b"II*\0", "default", TRUNCATED)
    add("tiff-signature-only-mm", b"MM\0*", "default", TRUNCATED)
    add("tiff-header-seven-bytes", base[:7], "default", TRUNCATED)
    add("tiff-header-and-nothing-else", base[:8], "default", TRUNCATED)
    add("tiff-version-41", b"II\x29\0" + base[4:], "default", UNKNOWN)
    add("tiff-version-298", b"II*\1" + base[4:], "default", UNKNOWN)
    add("tiff-bad-byte-order-im", b"IM*\0" + base[4:], "default", UNKNOWN)
    add("tiff-bad-byte-order-mi", b"MI\0*" + base[4:], "default", UNKNOWN)
    add("tiff-byte-order-ii-with-big-endian-number", b"II\0*" + base[4:], "default", UNKNOWN)
    add("tiff-bigtiff-le", b"II+\0\x08\0\0\0" + bytes(8), "default", UNSUPPORTED_FEATURE)
    add("tiff-bigtiff-be", b"MM\0+\0\x08\0\0" + bytes(8), "default", UNSUPPORTED_FEATURE)
    add("tiff-bigtiff-signature-only", b"II+\0", "default", TRUNCATED)

    # Where the first directory is said to be.
    for at in (0, 4, 7):
        add(f"tiff-first-directory-at-{at}", tiff([tags()], GREY, first=at), "default", CORRUPT)
    add("tiff-first-directory-past-the-end", tiff([tags()], GREY, first=1000), "default", TRUNCATED)
    add("tiff-first-directory-at-the-end", tiff([tags()], GREY, first=End(0)), "default", TRUNCATED)
    add("tiff-first-directory-one-byte-from-the-end", tiff([tags()], GREY, first=End(1)), "default", TRUNCATED)
    add("tiff-first-directory-at-4-gib", tiff([tags()], GREY, first=0xFFFFFFFF), "default", TRUNCATED)
    add("tiff-first-directory-at-4-gib-be", tiff([tags()], GREY, first=0xFFFFFFFF, order=">"), "default", TRUNCATED)

    # A file cut inside its only directory.
    add("tiff-cut-before-the-directory", base[:DIR_AT], "default", TRUNCATED)
    add("tiff-cut-inside-the-entry-count", base[:DIR_AT + 1], "default", TRUNCATED)
    add("tiff-cut-after-the-entry-count", base[:DIR_AT + 2], "default", TRUNCATED)
    add("tiff-cut-inside-the-third-entry", base[:DIR_AT + 2 + 12 * 2 + 5], "default", TRUNCATED)
    add("tiff-cut-after-the-last-entry", base[:-4], "default", TRUNCATED)
    add("tiff-cut-inside-the-link", base[:-1], "default", TRUNCATED)

    # What the entry count says.
    add("tiff-empty-directory", tiff([[]], GREY), "default", CORRUPT)
    add("tiff-entry-count-65535", tiff([Dir(tags(), count=65535)], GREY), "default", TRUNCATED)
    add("tiff-entry-count-65535-be", tiff([Dir(tags(), count=65535)], GREY, order=">"), "default", TRUNCATED)
    add("tiff-entry-count-one-too-many", tiff([Dir(tags(), count=10)], GREY), "default", TRUNCATED)
    # One too few: the last entry (StripByteCounts, not needed for raw data) is read as the link, which points
    # nowhere. The picture is whole, so the damage is a warning.
    add("tiff-entry-count-one-too-few", tiff([Dir(tags(), count=8)], GREY), "default", OK)


def chains(add):
    d0 = tags()
    # Chains that end badly after a first directory that is fine: the picture is whole, the rest is a warning.
    add("tiff-chain-link-to-itself", tiff([Dir(d0, link=DIR_AT)], GREY), "default", OK)
    add("tiff-chain-loop-of-two", tiff([d0, Dir(DUMMY, link=DIR_AT)], GREY), "default", OK)
    add("tiff-chain-loop-of-two-be", tiff([d0, Dir(DUMMY, link=DIR_AT)], GREY, order=">"), "default", OK)
    add("tiff-chain-link-into-the-header", tiff([Dir(d0, link=4)], GREY), "default", OK)
    add("tiff-chain-link-to-the-first-byte", tiff([Dir(d0, link=1)], GREY), "default", OK)
    add("tiff-chain-link-past-the-end", tiff([Dir(d0, link=100000)], GREY), "default", OK)
    add("tiff-chain-link-at-4-gib", tiff([Dir(d0, link=0xFFFFFFFF)], GREY), "default", OK)
    add("tiff-chain-link-to-the-end", tiff([Dir(d0, link=End(0))], GREY), "default", OK)
    add("tiff-chain-link-to-an-empty-directory", tiff([d0, []], GREY), "default", OK)
    add("tiff-chain-second-directory-cut", tiff([d0, Dir(DUMMY, count=65535)], GREY), "default", OK)
    add("tiff-chain-second-directory-is-nonsense",
        tiff([d0, [(256, SHORT, [0]), (257, ASCII, [3]), (262, LONG, [1, 2, 3])]], GREY), "default", OK)
    add("tiff-chain-second-directory-is-another-picture-with-no-pixels",
        tiff([d0, tags(offsets=L(100000))], GREY), "default", OK)

    # The number of frames. Every directory counts, whether or not it is ever read.
    for frames, profile, expect in ((16, "small", OK), (17, "small", "WNJ-E2008"),
                                    (256, "default", OK), (257, "default", "WNJ-E2008")):
        add(f"tiff-frames-{frames}-{profile}", tiff([d0] + [DUMMY] * (frames - 1), GREY), profile, expect)


def entries(add):
    """Tags that are missing, doubled, of the wrong type or count."""
    # Missing. A tag with a default in the specification may be left out.
    for key, label, expect in (("width", "width", CORRUPT), ("height", "height", CORRUPT),
                               ("photometric", "photometric", CORRUPT), ("offsets", "strip-offsets", CORRUPT),
                               ("bits", "bits-per-sample-defaults-to-one-bit", OK),
                               ("spp", "samples-per-pixel-defaults-to-one", OK),
                               ("compression", "compression-defaults-to-none", OK),
                               ("rps", "rows-per-strip-defaults-to-one-strip", OK),
                               ("counts", "strip-byte-counts-is-not-needed-for-raw-data", OK)):
        add(f"tiff-missing-{label}", picture(**{key: None}), "default", expect)

    # Twice in one directory: the file does not say which one it means.
    add("tiff-duplicate-width", picture(more=[(256, SHORT, [8])]), "default", CORRUPT)
    add("tiff-duplicate-width-differing", picture(more=[(256, SHORT, [9])]), "default", CORRUPT)
    add("tiff-duplicate-strip-offsets", picture(more=[(273, LONG, [8])]), "default", CORRUPT)
    add("tiff-duplicate-orientation", picture(orientation=S(1), more=[(274, SHORT, [1])]), "default", CORRUPT)
    add("tiff-duplicate-unknown-tag", picture(more=[(65000, LONG, [1]), (65000, LONG, [2])]), "default", OK)
    add("tiff-unsorted-tags", picture(sort=False, more=[(254, LONG, [0])]), "default", OK)

    # Sizes that are zero, absurd or untrue.
    add("tiff-width-0", picture(width=S(0)), "default", CORRUPT)
    add("tiff-height-0", picture(height=S(0)), "default", CORRUPT)
    add("tiff-width-and-height-0", picture(width=S(0), height=S(0)), "default", CORRUPT)
    add("tiff-width-65535-height-65535", picture(width=S(65535), height=S(65535)), "default", "WNJ-E2006")
    add("tiff-width-4294967295", picture(width=L(0xFFFFFFFF), height=S(1)), "default", "WNJ-E2006")
    add("tiff-height-4294967295", picture(width=S(1), height=L(0xFFFFFFFF), rps=None), "default", "WNJ-E2006")
    add("tiff-width-and-height-4294967295", picture(width=L(0xFFFFFFFF), height=L(0xFFFFFFFF)), "default", "WNJ-E2006")
    add("tiff-width-in-a-long-is-fine", picture(width=L(8)), "default", OK)
    add("tiff-width-100-over-64-bytes", picture(width=S(100)), "default", TRUNCATED)
    add("tiff-height-100-over-64-bytes", picture(height=S(100), rps=None), "default", TRUNCATED)
    add("tiff-height-100-with-strips-for-8", picture(height=S(100)), "default", CORRUPT)

    # Types and counts that a tag may not have. The values are whole numbers (BYTE is accepted by this decoder
    # and by libtiff and is not tried here: the specification names SHORT and LONG).
    for kind, label, values in ((ASCII, "ascii", [8]), (RATIONAL, "rational", [(8, 1)]), (FLOAT, "float", [8.0]),
                                (DOUBLE, "double", [8.0]), (SLONG, "slong", [8]), (SSHORT, "sshort", [8]),
                                (SBYTE, "sbyte", [8])):
        add(f"tiff-width-as-{label}", picture(width=(kind, values)), "default", CORRUPT)
    add("tiff-width-as-type-0", picture(width=(0, Raw(1, 8))), "default", CORRUPT)
    add("tiff-width-as-type-99", picture(width=(99, Raw(1, 8))), "default", CORRUPT)
    add("tiff-width-as-type-65535", picture(width=(65535, Raw(1, 8))), "default", CORRUPT)
    add("tiff-width-count-2", picture(width=S(8, 8)), "default", CORRUPT)
    add("tiff-width-count-0", picture(width=(SHORT, [])), "default", CORRUPT)
    add("tiff-width-count-4294967295", picture(width=(SHORT, Raw(0xFFFFFFFF, 0xFFFFFFF0))), "default", CORRUPT)
    add("tiff-width-as-ascii-be", picture(width=(ASCII, [8]), order=">"), "default", CORRUPT)
    add("tiff-width-count-2-be", picture(width=S(8, 8), order=">"), "default", CORRUPT)
    add("tiff-height-count-2", picture(height=S(8, 8)), "default", CORRUPT)
    add("tiff-compression-count-2", picture(compression=S(1, 1)), "default", CORRUPT)
    add("tiff-photometric-as-long-is-fine", picture(photometric=L(1)), "default", OK)
    add("tiff-photometric-as-rational", picture(photometric=(RATIONAL, [(1, 1)])), "default", CORRUPT)
    add("tiff-bits-as-long", picture(bits=L(8)), "default", CORRUPT)
    add("tiff-bits-as-byte", picture(bits=(BYTE, [8])), "default", CORRUPT)
    add("tiff-bits-as-ascii", picture(bits=(ASCII, [8])), "default", CORRUPT)
    add("tiff-strip-offsets-as-short-is-fine", picture(offsets=S(8)), "default", OK)
    add("tiff-strip-offsets-as-short-is-fine-be", picture(offsets=S(8), order=">"), "default", OK)
    for kind, label, values in ((BYTE, "byte", [8]), (ASCII, "ascii", [8]), (RATIONAL, "rational", [(8, 1)]),
                                (SLONG, "slong", [8]), (DOUBLE, "double", [8.0])):
        add(f"tiff-strip-offsets-as-{label}", picture(offsets=(kind, values)), "default", CORRUPT)
        add(f"tiff-strip-byte-counts-as-{label}", picture(counts=(kind, values)), "default", CORRUPT)


def lying_values(add):
    """Values that are said to be somewhere they are not."""
    add("tiff-strip-offsets-array-past-the-end", picture(rps=S(1), offsets=(LONG, Raw(8, 100000)), counts=None),
        "default", TRUNCATED)
    add("tiff-strip-offsets-array-over-the-end", picture(rps=S(1), offsets=(LONG, Raw(8, End(31))), counts=None),
        "default", TRUNCATED)
    add("tiff-strip-offsets-count-4294967295", picture(rps=S(1), offsets=(LONG, Raw(0xFFFFFFFF, 72)), counts=None),
        "default", TRUNCATED)
    add("tiff-strip-offsets-count-4294967295-be",
        picture(rps=S(1), offsets=(LONG, Raw(0xFFFFFFFF, 72)), counts=None, order=">"), "default", TRUNCATED)
    add("tiff-strip-byte-counts-array-past-the-end", picture(rps=S(1), counts=(LONG, Raw(8, 100000))),
        "default", TRUNCATED)
    add("tiff-strip-byte-counts-count-4294967295", picture(rps=S(1), counts=(LONG, Raw(0xFFFFFFFF, 72))),
        "default", TRUNCATED)
    add("tiff-strip-offsets-short-array-past-the-end", picture(rps=S(1), offsets=(SHORT, Raw(8, 100000)), counts=None),
        "default", TRUNCATED)
    add("tiff-bits-array-past-the-end", picture(bits=(SHORT, Raw(3, 0xFFFFFF00)), spp=S(3), photometric=S(2)),
        "default", TRUNCATED)


def strip_positions(add):
    """Where the pixels are said to be, for raw data: the size of a strip is known from the picture."""
    add("tiff-strip-past-the-end", picture(offsets=L(100000)), "default", TRUNCATED)
    add("tiff-strip-at-the-end", picture(offsets=L(End(0))), "default", TRUNCATED)
    add("tiff-strip-one-byte-short-of-the-end", picture(offsets=L(End(63))), "default", TRUNCATED)
    add("tiff-strip-ends-at-the-end", picture(offsets=L(End(64))), "default", OK)
    add("tiff-strip-at-4-gib", picture(offsets=L(0xFFFFFFFF)), "default", TRUNCATED)
    add("tiff-strip-at-4-gib-be", picture(offsets=L(0xFFFFFFFF), order=">"), "default", TRUNCATED)
    add("tiff-strip-over-the-header", picture(offsets=L(0)), "default", OK)
    add("tiff-strip-over-the-directory", picture(offsets=L(DIR_AT)), "default", OK)
    add("tiff-strip-at-an-odd-offset", picture(offsets=L(9)), "default", OK)
    add("tiff-two-strips-the-second-past-the-end", picture(rps=S(4), offsets=L(8, 100000), counts=L(32, 32)),
        "default", TRUNCATED)
    add("tiff-two-strips-the-same-bytes", picture(rps=S(4), offsets=L(8, 8), counts=L(32, 32)), "default", OK)
    add("tiff-two-strips-in-the-wrong-order", picture(rps=S(4), offsets=L(40, 8), counts=L(32, 32)), "default", OK)
    add("tiff-last-strip-short-by-the-end-of-the-file", picture(rps=S(4), offsets=L(8, End(31)), counts=L(32, 32)),
        "default", TRUNCATED)
    add("tiff-byte-count-one-short", picture(counts=L(63)), "default", CORRUPT)
    add("tiff-byte-count-0", picture(counts=L(0)), "default", CORRUPT)
    add("tiff-byte-count-longer-than-the-data", picture(counts=L(65)), "default", OK)
    add("tiff-byte-count-4-gib", picture(counts=L(0xFFFFFFFF)), "default", OK)
    add("tiff-byte-count-short-in-one-of-two-strips", picture(rps=S(4), offsets=L(8, 40), counts=L(32, 31)),
        "default", CORRUPT)


def metadata(add):
    """Tags that describe the page, not how to read it: whatever they hold, the picture is still the picture."""
    for value in (0, 9, 65535):
        add(f"tiff-orientation-{value}", picture(orientation=S(value)), "default", OK)
    add("tiff-orientation-4294967295", picture(orientation=L(0xFFFFFFFF)), "default", OK)
    add("tiff-orientation-as-ascii", picture(orientation=(ASCII, [1])), "default", OK)
    add("tiff-orientation-count-2", picture(orientation=S(1, 1)), "default", OK)
    add("tiff-orientation-count-0", picture(orientation=(SHORT, [])), "default", OK)
    for unit in (0, 1, 4, 99, 65535):
        add(f"tiff-resolution-unit-{unit}", picture(xres=(RATIONAL, [(300, 1)]), yres=(RATIONAL, [(300, 1)]),
                                                    unit=S(unit)), "default", OK)
    for label, num, den in (("denominator-0", 300, 0), ("zero", 0, 1), ("huge", 0xFFFFFFFF, 1),
                            ("tiny", 1, 0xFFFFFFFF), ("both-zero", 0, 0)):
        add(f"tiff-resolution-{label}", picture(xres=(RATIONAL, [(num, den)]), yres=(RATIONAL, [(num, den)])),
            "default", OK)
        add(f"tiff-resolution-{label}-in-centimetres", picture(xres=(RATIONAL, [(num, den)]),
                                                                yres=(RATIONAL, [(num, den)]), unit=S(3)),
            "default", OK)
    add("tiff-resolution-only-x", picture(xres=(RATIONAL, [(300, 1)])), "default", OK)
    add("tiff-resolution-as-short", picture(xres=S(300), yres=S(300)), "default", OK)
    add("tiff-resolution-past-the-end", picture(xres=(RATIONAL, Raw(1, 100000)), yres=(RATIONAL, Raw(1, 100000))),
        "default", OK)
    add("tiff-resolution-count-2", picture(xres=(RATIONAL, [(300, 1), (300, 1)]), yres=(RATIONAL, [(300, 1)])),
        "default", OK)
    add("tiff-icc-past-the-end", picture(icc=(UNDEFINED, Raw(1000, 100000))), "default", OK)
    add("tiff-icc-count-4294967295", picture(icc=(UNDEFINED, Raw(0xFFFFFFFF, 72))), "default", OK)
    add("tiff-icc-count-0", picture(icc=(UNDEFINED, [])), "default", OK)
    add("tiff-icc-as-short", picture(icc=(SHORT, [1, 2, 3, 4])), "default", OK)
    add("tiff-icc-as-ascii", picture(icc=(ASCII, b"not a profile\0")), "default", OK)
    add("tiff-icc-of-nonsense-bytes", picture(icc=(UNDEFINED, bytes(range(200)))), "default", OK)
    # Tags nobody reads are not read, whatever they claim to hold.
    add("tiff-unknown-tag-count-4294967295", picture(more=[(65001, DOUBLE, Raw(0xFFFFFFFF, 0xFFFFFFF0))]),
        "default", OK)
    add("tiff-unknown-tag-type-0", picture(more=[(65001, 0, Raw(7, 100000))]), "default", OK)
    add("tiff-unknown-tag-type-99", picture(more=[(65001, 99, Raw(0xFFFFFFFF, 100000))]), "default", OK)
    add("tiff-unknown-tag-offset-past-the-end", picture(more=[(65001, UNDEFINED, Raw(1000, 0xFFFFFFFF))]),
        "default", OK)
    add("tiff-unknown-tag-count-0", picture(more=[(65001, UNDEFINED, [])]), "default", OK)
    add("tiff-tags-of-the-spec-that-are-not-read", picture(more=[(305, ASCII, b"a program\0"), (306, ASCII, b"2026:12:09 00:00:00\0"),
                                                                 (270, ASCII, b"a description\0"), (700, BYTE, bytes(40))]),
        "default", OK)


def cases(add):
    header_and_directories(add)
    chains(add)
    entries(add)
    lying_values(add)
    strip_positions(add)
    metadata(add)
