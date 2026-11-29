#!/usr/bin/env python3
"""The evil corpus: files made to break a decoder, and what a decoder must answer.

Each case is written by this script with its intended outcome: `ok`, or the stable error code a decoder
must return (`WNJ-E2xxx`). The expectations come from reading the format specification, not from running
the decoder. `profile` picks the resource limits of the test (default | small | tight; see
crates/wanjiru-codecs/tests/evil.rs).

Writes crates/wanjiru-codecs/tests/corpora/evil/{*.bin, manifest.tsv}.

Usage: make_evil_corpus.py [--check]
"""
import os
import struct
import sys
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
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
    return out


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
