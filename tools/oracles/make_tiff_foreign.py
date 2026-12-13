#!/usr/bin/env python3
"""Write the foreign-writer TIFF corpus: crates/wanjiru-codecs/tests/corpora/tiff-foreign/*.tif and manifest.tsv.

The main TIFF corpus (make_tiff_corpus.py) is written by this project's own tools and read back by libtiff.
This one is the other direction: the files are written by libtiff itself, through ImageMagick (libtiff
4.5.1) and Pillow (libtiff 4.7.1), from samples chosen here, so that the decoder is also checked against
what real writers put in a file: their strip sizes, their LZW and fax conventions, the tags they add.

Ground truth, by case ("truth"):

    source    the writer keeps the samples as they are (lossless, same depth): the pixels are worked out
              from the samples by tiff_model.expected, the rules of the manifest. Two libtiff readers
              (ImageMagick, Pillow) must give the same pixels from the file, or the file is not used.
    readers   the writer changes the picture (JPEG, palettes it chose, 2- and 4-bit depths): the pixels
              are what two libtiff readers agree on.
    stored    associated alpha: no reader gives the stored samples, so tifffile reads them and the pixels
              are worked out from those.

A file that this project does not decode is listed with kind `refused` and the code the decoder must
answer with in the sha256 column. Orientation, density and ICC profile are what the case asked the writer
to store; Pillow reads them back from the file as a check.

    python3 tools/oracles/make_tiff_foreign.py            write the files and the manifest
    python3 tools/oracles/make_tiff_foreign.py --check    rebuild in a temporary directory, compare the manifest
    python3 tools/oracles/make_tiff_foreign.py --verify   read the files on disk with two libtiff readers and
                                                          compare with the manifest

Manifest columns are those of tiff/manifest.tsv: name, frame, frames, kind (grey|rgb|refused), width, height,
sha256 of the samples, orientation, ICC (length:first 16 hex digits of the sha256, or -), dpi (x:y or -),
warnings (comma separated or -).
"""
import argparse
import hashlib
import os
import shutil
import subprocess
import sys
import tempfile
import warnings

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

import tiff_model as M  # noqa: E402
import tiff_verify as V  # noqa: E402
import tiffw as T  # noqa: E402

warnings.simplefilter("ignore")

OUT = os.path.join(os.path.dirname(os.path.dirname(HERE)), "crates", "wanjiru-codecs", "tests", "corpora",
                   "tiff-foreign")
UNSUPPORTED = "WNJ-E2003"


class Frame:
    """One picture: its size, samples per pixel, depth and scene, how a decoder must read the samples
    (photometric, extra samples), and for Pillow the image mode."""

    def __init__(self, w, h, spp, bits, scene="smooth", photometric=None, extras=None, bilevel=False,
                 mode=None, palette=None, read_as=None):
        self.w, self.h, self.spp, self.bits, self.scene = w, h, spp, bits, scene
        self.photometric = photometric if photometric is not None else (1 if spp in (1, 2) else 2)
        self.extras = extras if extras is not None else ([2] if spp in (2, 4) else None)
        self.bilevel, self.mode, self.palette = bilevel, mode, palette
        # How the readers' pictures are brought to the manifest's form, when that differs from the
        # samples: a palette the writer chose, a depth it reduced.
        self.read_as = read_as or dict(bits=bits, spp=spp, photometric=self.photometric, extras=self.extras)

    @property
    def kind(self):
        """Grey or colour, as the decoder reports the picture."""
        photometric = self.read_as["photometric"]
        if photometric == 3:
            return "grey" if self.palette is not None and self.palette_is_grey() else "rgb"
        return "grey" if photometric in (0, 1) else "rgb"

    def palette_is_grey(self):
        return bool((self.palette[:, 0] == self.palette[:, 1]).all() and (self.palette[:, 1] == self.palette[:, 2]).all())


class Case:
    def __init__(self, name, frames, writer="im", args=(), save=None, truth="source", refuses=None, meta=None, why=""):
        self.name, self.frames, self.writer = name, list(frames), writer
        self.args, self.save, self.truth, self.refuses = list(args), dict(save or {}), truth, refuses
        self.meta, self.why = dict(meta or {}), why


def sha(a):
    return hashlib.sha256(np.ascontiguousarray(a).tobytes()).hexdigest()


# ---- sources ------------------------------------------------------------------------------------------

def write_source(path, s, bits, bilevel):
    """The samples as a PNM, PAM or PBM file for ImageMagick."""
    h, w, spp = s.shape
    maxval = 65535 if bits == 16 else 255
    data = s.astype(">u2" if bits == 16 else "u1").tobytes()
    with open(path, "wb") as f:
        if bilevel:
            rows = [np.packbits((1 - s[y, :, 0]).astype(np.uint8)).tobytes() for y in range(h)]  # PBM: 1 is black
            f.write(b"P4\n%d %d\n" % (w, h) + b"".join(rows))
        elif spp == 1:
            f.write(b"P5\n%d %d\n%d\n" % (w, h, maxval) + data)
        elif spp == 3:
            f.write(b"P6\n%d %d\n%d\n" % (w, h, maxval) + data)
        else:
            tuple_type = {2: "GRAYSCALE_ALPHA", 4: "RGB_ALPHA"}[spp]
            header = "P7\nWIDTH %d\nHEIGHT %d\nDEPTH %d\nMAXVAL %d\nTUPLTYPE %s\nENDHDR\n" % (w, h, spp, maxval, tuple_type)
            f.write(header.encode() + data)


def pil_image(frame, s):
    from PIL import Image
    mode = frame.mode
    if mode == "1":
        return Image.fromarray((s[:, :, 0] * 255).astype(np.uint8)).convert("1", dither=Image.Dither.NONE)
    if mode == "L":
        return Image.fromarray(s[:, :, 0].astype(np.uint8))
    if mode in ("LA", "RGB", "RGBA"):
        return Image.fromarray(s.astype(np.uint8))
    if mode == "I;16":
        return Image.fromarray(s[:, :, 0].astype(np.uint16))
    if mode == "P":
        im = Image.fromarray(s[:, :, 0].astype(np.uint8))
        im.putpalette(frame.palette.astype(np.uint8).flatten().tolist())
        return im
    raise ValueError(mode)


def sample_arrays(case):
    """The samples of every frame of a case, from a generator seeded by the case's name."""
    out = []
    for i, f in enumerate(case.frames):
        rng = M.rng_for(f"foreign/{case.name}#{i}")
        if f.scene == "page":  # marks of value 0 (black) on a ground of 1 (white)
            out.append(1 - M.scene(rng, f.w, f.h, f.spp, f.bits, "text"))
        else:
            out.append(M.scene(rng, f.w, f.h, f.spp, f.bits, f.scene))
    return out


def icc_profile():
    """A valid sRGB profile (lcms) with the date that lcms stamps replaced, so that it is always the same."""
    from PIL import ImageCms
    data = bytearray(ImageCms.ImageCmsProfile(ImageCms.createProfile("sRGB")).tobytes())
    data[24:36] = bytes([0x07, 0xE4, 0, 1, 0, 1, 0, 0, 0, 0, 0, 0])  # 2020-01-01 00:00:00
    return bytes(data)


# ---- writers ------------------------------------------------------------------------------------------

ORIENT = {"TopLeft": 1, "TopRight": 2, "BottomRight": 3, "BottomLeft": 4, "LeftTop": 5, "RightTop": 6,
          "RightBottom": 7, "LeftBottom": 8}


def write_with_imagemagick(case, samples, dest, tmp):
    sources = []
    for i, (f, s) in enumerate(zip(case.frames, samples)):
        ext = ".pbm" if f.bilevel else ".pam" if f.spp in (2, 4) else ".pnm"
        path = os.path.join(tmp, f"src{i}{ext}")
        write_source(path, s, f.bits, f.bilevel)
        sources.append(path)
    args = list(case.args)
    if "orientation" in case.meta:
        args += ["-orient", case.meta["orientation"]]
    if "dpi" in case.meta:
        x, y, unit = case.meta["dpi"]
        args += ["-units", unit, "-density", f"{x}x{y}"]
    if case.meta.get("icc"):
        path = os.path.join(tmp, "profile.icc")
        with open(path, "wb") as fh:
            fh.write(icc_profile())
        args += ["-profile", path]
    target = case.meta.get("prefix", "") + dest
    p = subprocess.run(["convert"] + sources + args + [target], capture_output=True)
    if p.returncode != 0 or not os.path.exists(dest):
        raise RuntimeError(f"{case.name}: convert: {p.stderr.decode(errors='replace').strip()[:200]}")


def write_with_pillow(case, samples, dest, tmp):
    from PIL import Image, TiffImagePlugin
    images = [pil_image(f, s) for f, s in zip(case.frames, samples)]
    kwargs = dict(case.save)
    info = dict(kwargs.pop("tiffinfo", {}))
    if "orientation" in case.meta:
        info[274] = ORIENT[case.meta["orientation"]]
    if "dpi" in case.meta:
        x, y, unit = case.meta["dpi"]
        if unit == "PixelsPerInch":
            kwargs["dpi"] = (x, y)
        else:  # Pillow's `dpi` is always inches: the tags are written as they are
            info.update({T.X_RESOLUTION: float(x), T.Y_RESOLUTION: float(y), T.RESOLUTION_UNIT: 3})
    if case.meta.get("icc"):
        kwargs["icc_profile"] = icc_profile()
    if info:
        ifd = TiffImagePlugin.ImageFileDirectory_v2()
        for tag, value in info.items():
            ifd[tag] = value
        kwargs["tiffinfo"] = ifd
    first, rest = images[0], images[1:]
    first.save(dest, format="TIFF", save_all=bool(rest), append_images=rest, **kwargs)


# ---- truth ----------------------------------------------------------------------------------------------

def spec_of(frame):
    r = frame.read_as
    return M.Spec(frame.w, frame.h, bits=r["bits"], spp=r["spp"], photometric=r["photometric"], extras=r["extras"])


def readers_pixels(path, index, frame, kind, case):
    """What ImageMagick and Pillow make of frame `index`, in the form of the manifest: a dict of the
    readers that could be compared."""
    shape = (frame.h, frame.w) if kind == "grey" else (frame.h, frame.w, 3)
    tags = {}
    if "orientation" in case.meta:
        tags[T.ORIENTATION] = (T.SHORT, [ORIENT[case.meta["orientation"]]])
    expect = M.Expect(np.zeros(shape, np.uint8), spec=spec_of(frame), tags=tags)
    got = {}
    for name, read in (("magick", V.magick), ("pillow", V.pillow)):
        try:
            got[name] = read(path, index, expect)
        except V.NotComparable:
            pass
    return got


def frame_truth(case, path, index, frame, samples):
    """The pixels of one frame, and what two readers said about them: (pixels, problems)."""
    problems = []
    kind = frame.kind
    if case.truth == "stored":
        import tifffile
        with tifffile.TiffFile(path) as tf:
            stored = tf.pages[index].asarray().astype(np.int64)
        assert stored.shape[2] == 4, stored.shape
        pixels = M.over_white_premultiplied(stored[:, :, :3], stored[:, :, 3:4])
        return pixels, problems
    got = readers_pixels(path, index, frame, kind, case)
    if case.truth == "source":
        if frame.palette is not None:
            pixels = frame.palette[samples[:, :, 0]].astype(np.uint8)
            if kind == "grey":
                pixels = pixels[:, :, 0]
        else:
            pixels = M.expected(samples, frame.bits, frame.photometric, frame.extras, None)[0]
        for name, a in got.items():
            if not np.array_equal(a, pixels):
                problems.append(f"{name} reads other pixels than the source")
        return pixels, problems
    # readers
    if not got:
        problems.append("no reader can give this picture in the form of the manifest")
        return np.zeros((frame.h, frame.w)), problems
    first = next(iter(got.values()))
    for name, a in got.items():
        if not np.array_equal(a, first):
            problems.append(f"the readers disagree ({name})")
    return first, problems


def check_metadata(case, path):
    """Pillow reads back what the case asked the writer to store."""
    from PIL import Image
    problems = []
    with Image.open(path) as im:
        tag = im.tag_v2.get(274)
        dpi = im.info.get("dpi")
        profile = im.info.get("icc_profile")
    if "orientation" in case.meta and tag != ORIENT[case.meta["orientation"]]:
        problems.append(f"orientation {tag}")
    if "dpi" in case.meta:
        x, y, unit = case.meta["dpi"]
        scale = 2.54 if unit == "PixelsPerCentimeter" else 1.0
        if dpi is None or abs(float(dpi[0]) - x * scale) > 1e-3 or abs(float(dpi[1]) - y * scale) > 1e-3:
            problems.append(f"dpi {dpi}")
    if case.meta.get("icc") and profile != icc_profile():
        problems.append("the ICC profile differs")
    return problems


def expected_metadata(case):
    orientation = ORIENT[case.meta["orientation"]] if "orientation" in case.meta else 1
    icc = icc_profile() if case.meta.get("icc") else None
    dpi = None
    if "dpi" in case.meta:
        x, y, unit = case.meta["dpi"]
        scale = 2.54 if unit == "PixelsPerCentimeter" else 1.0
        dpi = (x * scale, y * scale)
    return orientation, icc, dpi


def number(v):
    """A density the way Python prints it, without a needless fraction."""
    return repr(float(v)) if float(v) != int(v) else str(int(v))


def lines_for(case, pixels_by_frame):
    out = []
    orientation, icc, dpi = expected_metadata(case)
    icc_text = "-" if icc is None else f"{len(icc)}:{hashlib.sha256(icc).hexdigest()[:16]}"
    dpi_text = "-" if dpi is None else f"{number(dpi[0])}:{number(dpi[1])}"
    if case.refuses:
        return ["\t".join(str(v) for v in (case.name, 0, 1, "refused", 0, 0, case.refuses, 1, "-", "-", "-"))]
    for i, pixels in enumerate(pixels_by_frame):
        h, w = pixels.shape[:2]
        kind = "grey" if pixels.ndim == 2 else "rgb"
        out.append("\t".join(str(v) for v in (case.name, i, len(pixels_by_frame), kind, w, h, sha(pixels), orientation,
                                              icc_text, dpi_text, "-")))
    return out


def build(cases, out_dir, keep=True):
    """Write every case into out_dir; return (manifest lines, problems)."""
    manifest, problems = [], []
    with tempfile.TemporaryDirectory() as tmp:
        for case in cases:
            dest = os.path.join(out_dir, case.name + ".tif")
            samples = sample_arrays(case)
            try:
                (write_with_imagemagick if case.writer == "im" else write_with_pillow)(case, samples, dest, tmp)
            except Exception as e:
                problems.append(f"{case.name}: could not write: {type(e).__name__}: {str(e)[:160]}")
                continue
            if case.refuses:
                manifest += lines_for(case, [])
                continue
            pixels = []
            for i, (f, s) in enumerate(zip(case.frames, samples)):
                px, found = frame_truth(case, dest, i, f, s)
                pixels.append(np.ascontiguousarray(px))
                problems += [f"{case.name}[{i}]: {p}" for p in found]
            problems += [f"{case.name}: metadata: {p}" for p in check_metadata(case, dest)]
            manifest += lines_for(case, pixels)
    return manifest, problems


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true")
    ap.add_argument("--verify", action="store_true")
    ap.add_argument("--filter", default="")
    args = ap.parse_args()
    import tiff_foreign_cases
    cases = [c for c in tiff_foreign_cases.cases(Case, Frame) if args.filter in c.name]
    names = [c.name for c in cases]
    assert len(names) == len(set(names)), "duplicate case names"
    if args.verify:
        sys.exit(verify(cases))
    if args.check:
        with tempfile.TemporaryDirectory() as tmp:
            manifest, problems = build(cases, tmp)
            for p in problems:
                print("PROBLEM", p)
            mp = os.path.join(OUT, "manifest.tsv")
            text = "\n".join(manifest) + "\n"
            same = os.path.exists(mp) and open(mp).read() == text
            if not same:
                print("manifest.tsv differs")
            notes = sum(1 for c in cases
                        if not os.path.exists(os.path.join(OUT, c.name + ".tif"))
                        or open(os.path.join(OUT, c.name + ".tif"), "rb").read() != open(os.path.join(tmp, c.name + ".tif"), "rb").read())
            print(f"{len(cases)} cases, {len(problems)} problems" + (f" ({notes} files differ in bytes: the writers' versions)" if notes else ""))
            sys.exit(0 if same and not problems else 1)
    os.makedirs(OUT, exist_ok=True)
    for f in os.listdir(OUT):
        os.remove(os.path.join(OUT, f))
    manifest, problems = build(cases, OUT)
    for p in problems:
        print("PROBLEM", p)
    if problems:
        sys.exit(1)
    with open(os.path.join(OUT, "manifest.tsv"), "w") as fh:
        fh.write("\n".join(manifest) + "\n")
    total = sum(os.path.getsize(os.path.join(OUT, f)) for f in os.listdir(OUT))
    print(f"{len(cases)} files, {len(manifest)} frames, {total} bytes")


def verify(cases):
    """The files on disk, read by two libtiff readers, against the manifest."""
    rows = {}
    for line in open(os.path.join(OUT, "manifest.tsv")):
        c = line.rstrip("\n").split("\t")
        rows.setdefault(c[0], []).append(c)
    bad = checked = 0
    for case in cases:
        if case.refuses or case.truth == "stored":
            continue
        path = os.path.join(OUT, case.name + ".tif")
        for i, f in enumerate(case.frames):
            row = rows[case.name][i]
            got = readers_pixels(path, i, f, row[3], case)
            for name, a in got.items():
                checked += 1
                if sha(a) != row[6]:
                    print("PROBLEM", f"{case.name}[{i}]: {name} reads other pixels than the manifest")
                    bad += 1
    print(f"{checked} readings, {bad} problems")
    return 1 if bad else 0


if __name__ == "__main__":
    main()
