"""Check the TIFF corpus against readers that are not this crate: Pillow and ImageMagick (both libtiff),
and tifffile (the stored samples, decoded in Python). Run through `make_tiff_corpus.py --verify`.

Pillow and ImageMagick give pictures, which are brought to the form of the manifest (8-bit grey or
RGB, 16-bit samples rounded, palettes expanded, alpha composited over white by the manifest's own
rule) before they are compared. tifffile gives the samples as stored, which are compared with the
samples the file was written from.

A witness is expected to agree ("equal"), to fail to open the file ("refuses") or to read something
else ("differs"); a case says so when it is not "equal", with the reason. A picture that cannot be
brought to the manifest's form (an unusual pixel mode, say) is counted as not comparable.
"""
import logging
import os
import subprocess
import sys
import tempfile
import warnings
from collections import Counter

import numpy as np

import tiff_model as M
import tiffw as T


warnings.simplefilter("ignore")  # Pillow warns about every odd tag it finds, which is the point of some files
logging.getLogger("tifffile").setLevel(logging.CRITICAL)


class NotComparable(Exception):
    pass


def _collapse(rgb, expect):
    """Grey where the manifest says grey: a colour picture whose three channels agree."""
    if expect.pixels.ndim == 2 and rgb.ndim == 3:
        if not ((rgb[:, :, 0] == rgb[:, :, 1]).all() and (rgb[:, :, 1] == rgb[:, :, 2]).all()):
            return rgb
        return rgb[:, :, 0]
    return rgb


# ---- Pillow -------------------------------------------------------------------------------------------------

def _base(spec):
    """Colour samples of the model: one for grey and palette, three for RGB."""
    return 1 if spec.photometric in (0, 1, 3) else 3


def pillow_limit(spec, expect):
    """Why Pillow's picture cannot be compared with the manifest, if it cannot. These are limits of
    Pillow, not of libtiff: ImageMagick reads the same files."""
    base = _base(spec)
    if spec.bits == 16 and (base == 3 or spec.spp > base):
        return "Pillow keeps only the high byte of 16-bit colour and has no 16-bit grey with alpha"
    if spec.bits == 16 and spec.photometric == 0:
        return "Pillow does not invert 16-bit WhiteIsZero"
    if spec.extras and 1 in spec.extras:
        return "Pillow converts associated alpha by its own rule"
    if spec.spp > base + 1:
        return "Pillow has no pixel mode for more than one extra sample"
    if spec.spp > base and spec.extras is None:
        return "Pillow takes an unlabelled extra sample as alpha"
    if spec.photometric == 0 and spec.spp > 1:
        return "Pillow has no pixel mode for WhiteIsZero with alpha"
    return None


def _written_orientation(expect):
    """The Orientation the file was written with (Pillow acts on the first value, whatever the type)."""
    t = expect.tags.get(T.ORIENTATION)
    if t is None or not t[1]:
        return None
    v = t[1][0]
    return int(v[0] // v[1]) if isinstance(v, tuple) else int(v)


def pillow(path, frame, expect):
    from PIL import Image
    reason = pillow_limit(expect.spec, expect)
    if reason:
        raise NotComparable(reason)
    if _written_orientation(expect) in range(2, 9):
        # It turns the picture, and does so differently when it is given a path and when it is given
        # bytes; ImageMagick reads these files as stored.
        raise NotComparable("Pillow turns the picture as the Orientation tag says")
    with Image.open(path) as im:
        im.seek(frame)
        im.load()
        mode = im.mode
        a = np.asarray(im)
        if mode == "1":
            return a.astype(np.uint8) * 255
        if mode == "L" or mode == "RGB":
            return _collapse(a, expect)
        if mode in ("I;16", "I;16L", "I;16B", "I"):
            return M.narrow(a.astype(np.int64), 16)
        if mode == "P":
            return _collapse(np.asarray(im.convert("RGB")), expect)
        if mode == "LA":
            return M.over_white(a[:, :, 0], a[:, :, 1])
        if mode == "La":
            return M.over_white_premultiplied(a[:, :, 0], a[:, :, 1])
        if mode == "RGBA":
            return M.over_white(a[:, :, :3], a[:, :, 3:4])
        if mode == "RGBa":
            return M.over_white_premultiplied(a[:, :, :3], a[:, :, 3:4])
        raise NotComparable(f"Pillow mode {mode}")


# ---- ImageMagick ----------------------------------------------------------------------------------------------

def magick(path, frame, expect):
    spec = expect.spec
    h, w = expect.pixels.shape[:2]
    extras = spec.extras or []
    base = _base(spec)
    if spec.bits in (2, 4) and spec.photometric == 0:
        raise NotComparable("ImageMagick reads 2- and 4-bit WhiteIsZero as MinIsBlack")
    if spec.spp > base:
        # One straight alpha sample as the only extra sample: ask for it and composite here. Any other
        # extra sample is a matter for the readers' own rules.
        if spec.spp != base + 1 or extras != [2] or spec.photometric == 3:
            raise NotComparable("extra samples that are not one straight alpha")
        if spec.photometric == 0:
            raise NotComparable("ImageMagick does not invert grey that has alpha")
        channels, alpha = base + 1, True
        fmt = "rgba:-" if base == 3 else "graya:-"
    else:
        channels, alpha = (3, False)
        fmt = "rgb:-"
    # 16 bits, so that the rounding to 8 bits is ours: ImageMagick truncates (v / 257).
    p = subprocess.run(["convert", f"{path}[{frame}]", "-depth", "16", "-endian", "MSB", fmt],
                       capture_output=True, timeout=60)
    if p.returncode != 0 or not p.stdout:
        raise RuntimeError("convert: " + p.stderr.decode(errors="replace").strip()[:100])
    a = np.frombuffer(p.stdout, dtype=">u2").astype(np.int64)
    if a.size != w * h * channels:
        raise RuntimeError(f"convert gave {a.size} samples for {w}x{h}x{channels}")
    a = a.reshape(h, w, channels)
    # Palette entries are kept at 16 bits and the manifest takes their high byte; samples are rounded.
    a = (a >> 8).astype(np.uint8) if spec.photometric == 3 else M.narrow(a, 16)
    if alpha:
        a = M.over_white(a[:, :, :-1], a[:, :, -1:])
        return a[:, :, 0] if channels == 2 else a
    return _collapse(a, expect)


# ---- tifffile ------------------------------------------------------------------------------------------------------

# Compressions tifffile decodes without the imagecodecs package.
TIFFFILE_CAN = {1, 8, 32946, 32773}


def tifffile_samples(path, frame, expect):
    spec = expect.spec
    if spec.compression not in TIFFFILE_CAN:
        raise NotComparable(f"tifffile cannot decode compression {spec.compression} here")
    if expect.tags.get(T.PREDICTOR, (0, [1]))[1] != [1] and spec.compression not in (5, 8, 32946):
        raise NotComparable("tifffile applies the Predictor tag whatever the compression")
    if spec.bits in (2, 4):
        raise NotComparable("tifffile needs imagecodecs for 2- and 4-bit samples")
    import tifffile
    with tifffile.TiffFile(path) as tf:
        a = tf.pages[frame].asarray()
    if spec.planar and a.ndim == 3:
        a = np.moveaxis(a, 0, -1)
    if a.ndim == 2:
        a = a[:, :, None]
    return a.astype(np.int64)


def pillow_meta(path, frame, count_frames):
    from PIL import Image
    with Image.open(path) as im:
        im.seek(frame)
        info = dict(im.info)
        return {"orientation": im.tag_v2.get(274), "dpi": info.get("dpi"), "icc": info.get("icc_profile"),
                "frames": getattr(im, "n_frames", 1) if count_frames else None}


def meta_problems(got, expect, frames, damaged):
    """Orientation, density, ICC profile and the number of frames, as Pillow reads them from the tags,
    against the manifest. Values the decoder is meant to refuse are not compared."""
    out = []
    t = expect.tags.get(T.ORIENTATION)
    if t is not None and t[0] in (T.SHORT, T.LONG) and len(t[1]) == 1 and 1 <= t[1][0] <= 8:
        if got["orientation"] != t[1][0]:
            out.append(f"orientation {got['orientation']}, expected {t[1][0]}")
    elif t is None and got["orientation"] not in (None, 1):
        out.append(f"orientation {got['orientation']} where the file has none")
    if expect.dpi is not None:
        d = got["dpi"]
        if d is None or any(abs(float(a) - b) > 1e-6 * max(1.0, b) for a, b in zip(d, expect.dpi)):
            out.append(f"dpi {d}, expected {expect.dpi}")
    elif T.X_RESOLUTION not in expect.tags and got["dpi"] not in (None, (1, 1)):  # Pillow's default is (1, 1)
        out.append(f"dpi {got['dpi']} where the file has none")
    if expect.icc is not None:
        if got["icc"] != expect.icc:
            out.append("the ICC profile differs")
    elif T.ICC_PROFILE not in expect.tags and got["icc"] is not None:
        out.append("an ICC profile where the file has none")
    if not damaged and got["frames"] != frames:
        out.append(f"{got['frames']} frames, expected {frames}")
    return out


WITNESSES = {"pillow": pillow, "magick": magick, "tifffile": tifffile_samples}


def _differ(a, b):
    if a.shape != b.shape:
        return f"shape {a.shape} against {b.shape}"
    bad = np.argwhere(a != b)
    i = tuple(bad[0])
    return f"{len(bad)} samples differ, the first at {i}: {a[i]} against {b[i]}"


def run(cases):
    stats = Counter()
    problems = []
    reasons = Counter()
    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, "case.tif")
        for case in cases:
            with open(path, "wb") as fh:
                fh.write(case.data)
            damaged = any("tiff.damaged-chain" in f.warn for f in case.frames)
            for index, expect in enumerate(case.frames):
                if case.witnesses.get("pillow", "equal") == "equal" and pillow_limit(expect.spec, expect) is None:
                    try:
                        found = meta_problems(pillow_meta(path, index, not damaged), expect, len(case.frames), damaged)
                    except Exception as e:
                        found = [f"metadata: {type(e).__name__}: {str(e)[:80]}"]
                    stats["meta", "checked"] += 1
                    problems += [f"{case.name}[{index}] meta: {m}" for m in found]
                for wname, read in WITNESSES.items():
                    flag = case.witnesses.get(wname, "equal")
                    if flag == "skip":
                        stats[wname, "skipped"] += 1
                        continue
                    want = expect.stored if wname == "tifffile" else expect.pixels
                    try:
                        got, error = read(path, index, expect), None
                    except NotComparable as e:
                        stats[wname, "not comparable"] += 1
                        reasons[wname, str(e)] += 1
                        continue
                    except Exception as e:  # the witness could not read it
                        got, error = None, f"{type(e).__name__}: {str(e)[:100]}"
                    where = f"{case.name}[{index}] {wname}"
                    if flag == "refuses":
                        if error is None:
                            problems.append(f"{where}: opened a file it should refuse")
                        else:
                            stats[wname, "refuses, as expected"] += 1
                    elif error is not None:
                        problems.append(f"{where}: {error}")
                    elif flag == "differs":
                        if np.array_equal(got, want):
                            problems.append(f"{where}: reads the same pixels but the case says it differs")
                        else:
                            stats[wname, "differs, as expected"] += 1
                    elif np.array_equal(got, want):
                        stats[wname, "equal"] += 1
                    else:
                        problems.append(f"{where}: {_differ(got, want)}")
    for wname in list(WITNESSES) + ["meta"]:
        row = {k[1]: v for k, v in stats.items() if k[0] == wname}
        print(f"{wname:9s}", ", ".join(f"{v} {k}" for k, v in sorted(row.items())))
    for (wname, why), n in sorted(reasons.items()):
        print(f"  {wname}: {n} not comparable: {why}")
    for p in problems:
        print("PROBLEM", p)
    print(f"{len(problems)} problems")
    return 1 if problems else 0
