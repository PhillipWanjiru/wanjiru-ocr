#!/usr/bin/env python3
"""Write the TIFF corpus: crates/wanjiru-codecs/tests/corpora/tiff/*.tif and manifest.tsv.

Every file is written by tiffw.py (its own container, LZW, PackBits, Deflate and CCITT encoders) from
samples chosen here, and the pixels a decoder must return are worked out from those samples by
tiff_model.py: nothing a decoder produced is in the loop. JPEG pieces are written by jpegw.py and their
pixels come from its model of libjpeg-turbo, which make_jpeg_corpus.py checks against three decoders.

    python3 tools/oracles/make_tiff_corpus.py            write the files and the manifest
    python3 tools/oracles/make_tiff_corpus.py --check    rebuild in memory, compare with what is on disk
    python3 tools/oracles/make_tiff_corpus.py --verify   decode with libtiff (Pillow, ImageMagick) and
                                                         tifffile and compare with the manifest

Manifest columns: name, frame, frames, kind (grey|rgb), width, height, sha256 of the samples,
orientation, ICC (length:first 16 hex digits of the sha256, or -), dpi (x:y or -), warnings
(comma separated or -).
"""
import argparse
import hashlib
import os
import sys

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

import tiff_model as M  # noqa: E402
import tiffw as T  # noqa: E402

OUT = os.path.join(os.path.dirname(os.path.dirname(HERE)), "crates", "wanjiru-codecs", "tests", "corpora", "tiff")


rng_for = M.rng_for


Expect = M.Expect


class Case:
    """A file, the frames it must decode to, and how the outside witnesses relate to them.

    `witnesses` maps a witness (pillow, magick, tifffile) to "equal" (it must decode to the
    manifest's pixels), "skip" (not run: it cannot give the samples in a comparable form), "refuses"
    (it must fail to open the file) or "differs" (it must open it and read different pixels). The
    default is `DEFAULT_WITNESSES`; `why` says what a deviation from it is about."""

    def __init__(self, name, data, frames, witnesses=None, why=""):
        self.name, self.data, self.frames, self.why = name, data, frames, why
        self.witnesses = dict(DEFAULT_WITNESSES)
        self.witnesses.update(witnesses or {})


DEFAULT_WITNESSES = {"pillow": "equal", "magick": "equal", "tifffile": "equal"}


class Corpus:
    def __init__(self):
        self.cases = []
        self.names = set()

    def add(self, name, data, frames, witnesses=None, why=""):
        assert name not in self.names, name
        self.names.add(name)
        self.cases.append(Case(name, data, frames, witnesses, why))

    def frame(self, name, w, h, scene="smooth", extra=None, warn=(), orientation=1, icc=None, dpi=None,
              index=0, seed=None, **kw):
        """One frame from a Spec: the `tiffw.Frame`, what it must decode to, and the byte order. Files
        given the same `seed` (it is the name by default) hold the same samples."""
        spec = M.Spec(w, h, **kw)
        rng = rng_for(f"{seed or name}#{index}")
        samples = scene if isinstance(scene, np.ndarray) else M.scene(rng, w, h, spec.spp, spec.bits, scene)
        assert samples.shape == (h, w, spec.spp), (samples.shape, (h, w, spec.spp))
        frame = M.frame_of(samples, spec, rng, extra)
        pixels, model_warn = M.expected(samples, spec.bits, spec.photometric, spec.extras, spec.colormap)
        expect = Expect(pixels, orientation, icc, dpi, list(warn) + model_warn, stored=samples, spec=spec,
                        tags=frame.tags)
        return frame, expect, spec.order

    def img(self, name, w, h, witnesses=None, why="", **kw):
        """A file of one frame."""
        frame, expect, order = self.frame(name, w, h, **kw)
        data = T.build([frame], order=order)
        self.add(name, data, [expect], witnesses, why)
        return data

    def multi(self, name, parts, order="<", witnesses=None, why=""):
        """A file of several frames; `parts` are keyword dicts for `frame` (with w and h)."""
        frames, expects = [], []
        for i, part in enumerate(parts):
            part = dict(part, order=order, index=i)
            f, x, _ = self.frame(name, **part)
            frames.append(f)
            expects.append(x)
        self.add(name, T.build(frames, order=order), expects, witnesses, why)


def sha(a):
    return hashlib.sha256(np.ascontiguousarray(a).tobytes()).hexdigest()


def manifest_lines(cases):
    lines = []
    for c in cases:
        for i, f in enumerate(c.frames):
            h, w = f.pixels.shape[:2]
            icc = "-" if f.icc is None else f"{len(f.icc)}:{hashlib.sha256(f.icc).hexdigest()[:16]}"
            dpi = "-" if f.dpi is None else f"{f.dpi[0]}:{f.dpi[1]}"
            warn = ",".join(f.warn) or "-"
            lines.append("\t".join(str(v) for v in (c.name, i, len(c.frames), f.kind, w, h, sha(f.pixels),
                                                   f.orientation, icc, dpi, warn)))
    return lines


def build_all():
    import tiff_cases_basic
    import tiff_cases_colour
    import tiff_cases_fax
    import tiff_cases_jpeg
    import tiff_cases_meta

    c = Corpus()
    for module in (tiff_cases_basic, tiff_cases_colour, tiff_cases_fax, tiff_cases_jpeg, tiff_cases_meta):
        module.register(c)
    return c


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true")
    ap.add_argument("--verify", action="store_true")
    ap.add_argument("--filter", default="")
    args = ap.parse_args()
    corpus = build_all()
    cases = [c for c in corpus.cases if args.filter in c.name]
    if args.verify:
        import tiff_verify
        sys.exit(tiff_verify.run(cases))
    manifest = "\n".join(manifest_lines(corpus.cases)) + "\n"
    if args.check:
        bad = notes = 0
        for c in corpus.cases:
            path = os.path.join(OUT, c.name + ".tif")
            if not os.path.exists(path):
                print("missing:", c.name)
                bad += 1
            elif open(path, "rb").read() != c.data:
                # Deflate output depends on the zlib that is installed; the pixels in the manifest
                # (checked below) do not.
                if any(f.spec is not None and f.spec.compression in (8, 32946) for f in c.frames):
                    notes += 1
                else:
                    print("differs:", c.name)
                    bad += 1
        on_disk = {f for f in os.listdir(OUT) if f.endswith(".tif")} if os.path.isdir(OUT) else set()
        for extra in sorted(on_disk - {c.name + ".tif" for c in corpus.cases}):
            print("not in the generator:", extra)
            bad += 1
        mp = os.path.join(OUT, "manifest.tsv")
        if not os.path.exists(mp) or open(mp).read() != manifest:
            print("manifest.tsv differs")
            bad += 1
        print(f"{len(corpus.cases)} files, {bad} problems" + (f" ({notes} Deflate files differ in bytes: zlib build)" if notes else ""))
        sys.exit(1 if bad else 0)
    os.makedirs(OUT, exist_ok=True)
    for f in os.listdir(OUT):
        os.remove(os.path.join(OUT, f))
    for c in corpus.cases:
        with open(os.path.join(OUT, c.name + ".tif"), "wb") as fh:
            fh.write(c.data)
    with open(os.path.join(OUT, "manifest.tsv"), "w") as fh:
        fh.write(manifest)
    total = sum(len(c.data) for c in corpus.cases)
    print(f"{len(corpus.cases)} files, {sum(len(c.frames) for c in corpus.cases)} frames, {total} bytes")


if __name__ == "__main__":
    main()
