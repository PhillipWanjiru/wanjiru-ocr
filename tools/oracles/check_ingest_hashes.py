#!/usr/bin/env python3
"""Check the hashes of ingest's intermediate images against Pillow, an independent implementation.

`crates/wanjiru-engine/tests/golden/ingest.txt` holds, for each input, the SHA-256 of every intermediate
image of the ingest pipeline. This script decodes the same files with Pillow (libpng and libjpeg-turbo
underneath), converts and turns them with Pillow's own operations, hashes the samples the same way
(`hashlib.sha256(image.tobytes())`) and compares. It compares only the stages that are exact operations:
`decoded`, `grey` (Pillow's `convert("L")`, ITU-R 601 luma in integer arithmetic), `oriented` (Pillow's
`transpose`), and `page` where nothing but those acted. A turn by a skew angle, a flattening or a reduction
has no bit-exact twin in Pillow (those operations are checked against NumPy, SciPy and OpenCV in
`wanjiru-imgproc`'s oracles).

TIFF is read differently. Pillow 12.3.0 turns a TIFF upright itself when it loads it, and for an
orientation of 5 to 8 it reads the strips as if the image were already turned (a 13 x 9 picture is read as
9 wide and 13 high) before turning that, so a picture that is not square comes out garbled and with the
wrong shape. So for a TIFF this script takes the stored samples straight from the strips named by the
file's own tags (StripOffsets, StripByteCounts; uncompressed 8-bit grey, which is what the corpus holds)
and uses Pillow only to turn them. A TIFF it cannot read that way is skipped with its reason.

    python3 -I tools/oracles/check_ingest_hashes.py [--root REPO_ROOT]

Exit status 0 if every compared hash matches, 1 if any differs, 2 if the inputs cannot be read.
Needs Pillow. Reads files; writes nothing.
"""
import argparse
import hashlib
import re
import sys
from pathlib import Path

try:
    from PIL import Image
except ImportError:  # pragma: no cover
    sys.exit("check_ingest_hashes.py needs Pillow (pip install pillow)")

# EXIF orientation value -> Pillow transpose method (the table of PIL.ImageOps.exif_transpose).
TRANSPOSE = {
    2: Image.Transpose.FLIP_LEFT_RIGHT,
    3: Image.Transpose.ROTATE_180,
    4: Image.Transpose.FLIP_TOP_BOTTOM,
    5: Image.Transpose.TRANSPOSE,
    6: Image.Transpose.ROTATE_270,
    7: Image.Transpose.TRANSVERSE,
    8: Image.Transpose.ROTATE_90,
}

# TIFF tags used to read the strips.
IMAGE_WIDTH, IMAGE_LENGTH, BITS_PER_SAMPLE, COMPRESSION, PHOTOMETRIC = 256, 257, 258, 259, 262
STRIP_OFFSETS, ORIENTATION, SAMPLES_PER_PIXEL, STRIP_BYTE_COUNTS = 273, 274, 277, 279

# The lower exact stages that can come before `page`, in pipeline order.
EXACT = ("decoded", "grey", "oriented", "page")


def sha(image):
    return hashlib.sha256(image.tobytes()).hexdigest()


def parse_label(label):
    """`path#frame` -> (relative path, frame)."""
    path, _, frame = label.partition("#")
    return path, int(frame) if frame else 0


def tiff_stored(image, path):
    """The samples a TIFF frame stores, read from its strips, and its orientation; or a reason it cannot be."""
    tags = image.tag_v2
    turn = int(tags.get(ORIENTATION, 1))
    plain = (
        tags.get(COMPRESSION, 1) == 1
        and tuple(tags.get(BITS_PER_SAMPLE, (1,))) == (8,)
        and tags.get(SAMPLES_PER_PIXEL, 1) == 1
        and tags.get(PHOTOMETRIC) == 1
    )
    if not plain:
        return None, turn, "not uncompressed 8-bit grey (BlackIsZero)"
    width, height = int(tags[IMAGE_WIDTH]), int(tags[IMAGE_LENGTH])
    data = path.read_bytes()
    raw = b"".join(
        data[offset : offset + count]
        for offset, count in zip(tags[STRIP_OFFSETS], tags[STRIP_BYTE_COUNTS])
    )
    if len(raw) != width * height:
        return None, turn, f"strips hold {len(raw)} bytes, not {width} x {height}"
    return Image.frombytes("L", (width, height), raw), turn, None


def stored_image(path, frame):
    """(stored samples, EXIF orientation, reason to skip). PNG and JPEG samples are what Pillow loads."""
    with Image.open(path) as image:
        image.seek(frame)
        if image.format == "TIFF":
            return tiff_stored(image, path)
        if image.mode not in ("L", "RGB"):
            return None, 1, f"Pillow mode {image.mode} has no plain twin"
        turn = int(image.getexif().get(ORIENTATION, 1))
        image.load()
        return image.copy(), turn, None


def expected_hashes(stored, turn):
    """The hashes of the exact stages, as Pillow computes them: stage name -> SHA-256."""
    expected = {"decoded": sha(stored)}
    grey = stored
    if stored.mode == "RGB":
        grey = stored.convert("L")
        expected["grey"] = sha(grey)
    if turn in TRANSPOSE:
        expected["oriented"] = sha(grey.transpose(TRANSPOSE[turn]))
    return expected


def turned_by_design(label):
    """Inputs the pipeline is meant to turn by a skew angle (so `page` differs from the last exact stage)."""
    if label.startswith("synthetic"):
        return True
    found = re.match(r"skew-.*[pm](\d+(?:\.\d+)?)$", label)
    return bool(found) and float(found.group(1)) >= 0.1  # below 0.1 degrees the page is left alone


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", default=str(Path(__file__).resolve().parents[2]))
    root = Path(parser.parse_args().root)
    golden = root / "crates/wanjiru-engine/tests/golden/ingest.txt"
    corpora = root / "crates/wanjiru-codecs/tests/corpora"
    checked = failed = skipped = 0
    print(f"Pillow {Image.__version__}")
    for line in golden.read_text().splitlines():
        if line.startswith("#") or not line:
            continue
        label, *fields = line.split("\t")
        stages = dict(f.split("=", 1) for f in fields)
        stages.pop("result", None)
        if "@" in label:
            continue  # options other than the defaults: the reduction or the flattening has no Pillow twin
        if label.startswith("synthetic"):
            continue  # made inside the tests, so there is no file for Pillow to read
        relative, frame = parse_label(label)
        path = corpora / (relative if "/" in relative else f"glyphs/{relative}.png")
        if not path.exists():
            print(f"cannot read {path}", file=sys.stderr)
            return 2
        stored, turn, reason = stored_image(path, frame)
        if reason:
            print(f"SKIP  {label}: {reason}")
            skipped += 1
            continue
        expected = expected_hashes(stored, turn)
        # `page` is the last exact stage when nothing but the exact stages acted: no reduction, no
        # flattening (those would show as stages of their own) and no turn by a skew angle.
        last = [name for name in EXACT if name in expected][-1]
        if not turned_by_design(label) and all(name in EXACT + ("analysis",) for name in stages):
            expected["page"] = expected[last]
        for name, want in expected.items():
            got = stages.get(name)
            if got is None:
                if name == "page":
                    continue
                print(f"FAIL  {label}: no {name} stage in the golden file")
                failed += 1
                continue
            checked += 1
            if got == want:
                print(f"ok    {label}: {name}")
            else:
                failed += 1
                print(f"FAIL  {label}: {name}\n        golden  {got}\n        pillow  {want}")
    print(f"{checked} hashes compared, {failed} different, {skipped} files skipped")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
