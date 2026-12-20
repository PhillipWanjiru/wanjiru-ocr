#!/usr/bin/env python3
"""An independent writer of the PNG that `wanjiru_codecs::write::png` produces, for one fixed image.

The Rust writer (`crates/wanjiru-codecs/src/write.rs`) builds a PNG whose zlib stream is stored blocks. Its
unit test compares the bytes of a 3 x 2 grey image with the constant `EXPECTED_3X2` in that file. This
script makes the same file with Python's `struct` and `zlib` (level 0 writes stored blocks), shares no
code with the Rust writer, and with `--check` confirms that the constant is what it makes:

    python3 -I tools/oracles/write_png_stored.py            # print the hex of the file
    python3 -I tools/oracles/write_png_stored.py --check    # compare it with EXPECTED_3X2 in write.rs

Exit status 0 if they match (or when only printing), 1 if they differ, 2 if the constant is not found.
"""
import re
import struct
import sys
import zlib
from pathlib import Path


def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


def png_grey(width, height, rows):
    """A grey, 8-bit, non-interlaced PNG with filter type 0 on every row and stored zlib blocks."""
    raw = b"".join(b"\x00" + bytes(row) for row in rows)
    header = struct.pack(">IIBBBBB", width, height, 8, 0, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(raw, 0))
        + chunk(b"IEND", b"")
    )


def main():
    made = png_grey(3, 2, [[0x00, 0x40, 0xFF], [0x10, 0x80, 0xF0]]).hex()
    if "--check" not in sys.argv[1:]:
        print(made)
        return 0
    source = Path(__file__).resolve().parents[2] / "crates/wanjiru-codecs/src/write.rs"
    # One string literal, continued over several lines with a backslash at the end of each.
    found = re.search(r'EXPECTED_3X2: &str = "((?:[^"\\]|\\\n)*)";', source.read_text())
    if not found:
        print("EXPECTED_3X2 is not in write.rs", file=sys.stderr)
        return 2
    constant = re.sub(r"\\\n\s*", "", found.group(1))
    if constant == made:
        print("ok: EXPECTED_3X2 is the file this script writes")
        return 0
    print(f"differ:\n  write.rs  {constant}\n  this file {made}")
    return 1


if __name__ == "__main__":
    sys.exit(main())
