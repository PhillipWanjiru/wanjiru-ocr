#!/usr/bin/env python3
"""Make the input files that the ingest budgets are timed on (B-ingest-01 to B-ingest-04).

The page is the real-glyph A4 page of the corpus (`bench-a4-200dpi.png`, 1,654 x 2,339, 200 dpi), skewed
by 2.3 degrees with the paper colour filling the corners. Everything is made from those pixels, so the
three formats of B-ingest-01 hold the same picture. Nothing is written into the repository: the files go
to the directory named on the command line, and `crates/wanjiru-engine/examples/ingest_budgets.rs` reads
them from there.

    python3 -I tools/oracles/make_ingest_inputs.py DIR
    cargo run --release -p wanjiru-engine --example ingest_budgets -- DIR

Files (all deterministic: the same Pillow gives the same bytes):

    a4-grey.png        B-ingest-01: grey PNG, Pillow's default compression
    a4-rgb.jpg         B-ingest-01 and B-ingest-03: RGB JPEG, 4:2:0, quality 90, a fixed paper tint
    a4-grey-lzw.tif    B-ingest-01: grey TIFF, LZW
    a4-ramp.png        B-ingest-02: as a4-grey.png, lit by a ramp from full brightness on the left to 55 % on
                       the right
    photo-12mp.jpg     B-ingest-04: 4,000 x 3,000 RGB JPEG, 4:2:0, quality 90: the page at 3,000 pixels high in
                       the middle of the frame, skewed by 2.3 degrees, lit by a diagonal ramp from 100 % to 55 %
    small-rgb.jpg      a 96 x 96 JPEG of the page's top left corner, which the program decodes once before it
                       measures memory, so that the code is already loaded

Needs Pillow and NumPy. Prints what it wrote.
"""
import sys
from pathlib import Path

import numpy as np
from PIL import Image

SKEW_DEGREES = 2.3
TINT = (1.0, 0.97, 0.92)  # a warm paper: the channels of the grey page are scaled by these


def paper_level(grey):
    """The most common grey level of the page: the paper."""
    return int(np.bincount(np.asarray(grey).ravel(), minlength=256).argmax())


def skew(image, paper):
    """Turned by SKEW_DEGREES counter-clockwise, on the same canvas, the corners filled with paper."""
    return image.rotate(SKEW_DEGREES, resample=Image.Resampling.BICUBIC, fillcolor=paper)


def tinted(grey):
    """A colour page: the grey page with a fixed tint, so that the chroma planes are not flat."""
    channels = np.asarray(grey, dtype=np.float64)
    rgb = np.stack([channels * t for t in TINT], axis=-1)
    return Image.fromarray(np.rint(rgb).clip(0, 255).astype(np.uint8), "RGB")


def lit(image, ramp):
    """The image multiplied by a ramp (height x width, values in 0..1)."""
    pixels = np.asarray(image, dtype=np.float64)
    if pixels.ndim == 3:
        ramp = ramp[:, :, None]
    return Image.fromarray(np.rint(pixels * ramp).clip(0, 255).astype(np.uint8))


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    root = Path(__file__).resolve().parents[2]
    page = Image.open(root / "crates/wanjiru-codecs/tests/corpora/glyphs/bench-a4-200dpi.png").convert("L")
    assert page.size == (1654, 2339), page.size
    paper = paper_level(page)
    a4 = skew(page, paper)

    written = []

    def save(image, name, **options):
        path = out / name
        image.save(path, **options)
        written.append((name, image.size, image.mode, path.stat().st_size))

    save(a4, "a4-grey.png")
    save(tinted(a4), "a4-rgb.jpg", quality=90, subsampling=2)
    save(a4, "a4-grey-lzw.tif", compression="tiff_lzw")

    width, height = a4.size
    across = np.linspace(1.0, 0.55, width)
    save(lit(a4, np.broadcast_to(across, (height, width))), "a4-ramp.png")

    # The photograph: the page scaled to 3,000 pixels high, in the middle of a 4,000 x 3,000 frame of
    # paper, then skewed and lit. The frame is not noisy: this is rendered text, not a scan.
    scaled = page.resize((round(width * 3000 / height), 3000), Image.Resampling.BICUBIC)
    frame = Image.new("L", (4000, 3000), paper)
    frame.paste(scaled, ((4000 - scaled.width) // 2, 0))
    frame = skew(frame, paper)
    ys, xs = np.mgrid[0:3000, 0:4000]
    diagonal = 1.0 - 0.45 * (xs / 3999 + ys / 2999) / 2
    save(lit(tinted(frame), diagonal), "photo-12mp.jpg", quality=90, subsampling=2)

    save(tinted(page.crop((0, 0, 96, 96))), "small-rgb.jpg", quality=90, subsampling=2)

    for name, size, mode, nbytes in written:
        print(f"{name:18} {size[0]:5} x {size[1]:5} {mode:3} {nbytes:10} bytes")


if __name__ == "__main__":
    main()
