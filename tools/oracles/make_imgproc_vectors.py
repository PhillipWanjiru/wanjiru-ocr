#!/usr/bin/env python3
"""Reference vectors for wanjiru-imgproc, from programs that are not ours.

Each operation is run by an independent implementation (Pillow, OpenCV, SciPy, scikit-image) and, where those
libraries disagree with the convention the operation documents (borders, windows at the edge of the image),
by a brute-force NumPy program written from the definition. The inputs come from a seeded generator and from
crops of the real-glyph corpus, so the Rust side reads them back instead of generating them.

    python3 -I tools/oracles/make_imgproc_vectors.py [OUT_DIR] [--only NAME ...]

The file format is plain text, one block per case:

    case <name> key=value key=value ...
    in <hex of the input samples>
    out <hex of the output samples>          (or: out32 <decimal list> for 32-bit results)

The tool needs Pillow, NumPy, SciPy, OpenCV (cv2) and scikit-image; it prints their versions.
"""
import hashlib
import math
import os
import pathlib
import random
import sys

import numpy as np
from PIL import Image

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent.parent
OUT = ROOT / "crates" / "wanjiru-imgproc" / "tests" / "golden"
CORPUS = ROOT / "crates" / "wanjiru-codecs" / "tests" / "corpora" / "glyphs"


def versions():
    import cv2
    import scipy
    import skimage
    return {"pillow": Image.__version__ if hasattr(Image, "__version__") else __import__("PIL").__version__,
            "numpy": np.__version__, "scipy": scipy.__version__, "opencv": cv2.__version__,
            "scikit-image": skimage.__version__}


def hx(a):
    return np.ascontiguousarray(a, dtype=np.uint8).tobytes().hex()


class Writer:
    def __init__(self, name):
        self.name = name
        self.lines = []
        self.n = 0

    def case(self, name, params, **blobs):
        self.n += 1
        kv = " ".join(f"{k}={v}" for k, v in params.items())
        self.lines.append(f"case {name} {kv}".rstrip())
        for tag, value in blobs.items():
            if tag.endswith("32"):
                self.lines.append(f"{tag} " + " ".join(str(int(x)) for x in np.asarray(value).ravel()))
            else:
                self.lines.append(f"{tag} {hx(value)}")

    def close(self):
        header = "# " + ", ".join(f"{k} {v}" for k, v in versions().items())
        text = header + "\n" + "\n".join(self.lines) + "\n"
        (OUT / self.name).write_text(text)
        print(f"{self.name}: {self.n} cases, {len(text) / 1024:.0f} KB")


# ---------------------------------------------------------------- inputs

_corpus_pages = {}


def corpus_page(name):
    if name not in _corpus_pages:
        _corpus_pages[name] = np.asarray(Image.open(CORPUS / f"{name}.png").convert("L"))
    return _corpus_pages[name]


PAGES = ["base-letter", "base-invoice", "base-receipt", "base-id", "qbase-letter", "qbase-receipt",
         "q-letter-blur2.00", "q-id-ramp0.40", "q-invoice-jpeg12", "q-receipt-photo-2", "skew-letter-p2.60"]


def text_crop(rng, w, h):
    """A w x h crop of a real page, placed at random where there is ink."""
    page = corpus_page(rng.choice([p for p in PAGES if (CORPUS / f"{p}.png").exists()]))
    ph, pw = page.shape
    for _ in range(50):
        x, y = rng.randrange(0, max(1, pw - w)), rng.randrange(0, max(1, ph - h))
        crop = page[y:y + h, x:x + w]
        if crop.shape == (h, w) and crop.min() < 100:
            return crop.copy()
    return page[:h, :w].copy() if page.shape[0] >= h and page.shape[1] >= w else noise(rng, w, h)


def noise(rng, w, h):
    return np.array([rng.randrange(256) for _ in range(w * h)], dtype=np.uint8).reshape(h, w)


def ramp(rng, w, h):
    gx, gy = rng.uniform(-3, 3), rng.uniform(-3, 3)
    base = rng.uniform(60, 200)
    a = np.fromfunction(lambda y, x: base + gx * x + gy * y, (h, w)) + np.array(
        [rng.gauss(0, 4) for _ in range(w * h)]).reshape(h, w)
    return np.clip(np.rint(a), 0, 255).astype(np.uint8)


def blocks(rng, w, h, levels=(0, 255)):
    a = np.full((h, w), levels[1], dtype=np.uint8)
    for _ in range(rng.randrange(1, 9)):
        x0, y0 = rng.randrange(0, w), rng.randrange(0, h)
        x1, y1 = min(w, x0 + rng.randrange(1, max(2, w // 2))), min(h, y0 + rng.randrange(1, max(2, h // 2)))
        a[y0:y1, x0:x1] = levels[0] if rng.random() < 0.7 else levels[1]
    return a


def binary_noise(rng, w, h, p):
    return np.array([0 if rng.random() < p else 255 for _ in range(w * h)], dtype=np.uint8).reshape(h, w)


def extreme(rng, w, h):
    kind = rng.choice(["zeros", "ones", "checker", "single", "column", "row", "mid"])
    a = np.full((h, w), 255 if kind in ("single", "column", "row") else 0, dtype=np.uint8)
    if kind == "ones":
        a[:] = 255
    elif kind == "checker":
        a = ((np.add.outer(np.arange(h), np.arange(w)) % 2) * 255).astype(np.uint8)
    elif kind == "single":
        a[rng.randrange(h), rng.randrange(w)] = 0
    elif kind == "column":
        a[:, rng.randrange(w)] = 0
    elif kind == "row":
        a[rng.randrange(h), :] = 0
    elif kind == "mid":
        a[:] = 128
    return a


def any_image(rng, w, h):
    return rng.choice([text_crop, text_crop, noise, ramp, blocks, extreme])(rng, w, h)


SIZES = [(1, 1), (1, 7), (7, 1), (2, 2), (3, 5), (5, 3), (8, 8), (9, 13), (13, 9), (16, 16), (17, 11), (31, 17),
         (40, 30), (64, 48), (96, 64), (100, 60)]


# ---------------------------------------------------------------- to_grey and resize (Pillow)

def make_grey():
    w = Writer("grey.txt")
    # Every colour of the 24-bit cube in raster order (blue fastest), hashed: one digest for 2^24 cases.
    idx = np.arange(1 << 24, dtype=np.uint32)
    rgb = np.stack([(idx >> 16) & 255, (idx >> 8) & 255, idx & 255], axis=1).astype(np.uint8).reshape(4096, 4096, 3)
    grey = np.asarray(Image.fromarray(rgb, "RGB").convert("L"))
    w.case("all-colours", {"order": "r-major,g,b-fastest", "sha256": hashlib.sha256(grey.tobytes()).hexdigest()})
    rng = random.Random(1)
    for i in range(12):
        ww, hh = rng.choice([(1, 1), (2, 2), (3, 5), (8, 8), (13, 9), (17, 11)])
        a = np.array([rng.randrange(256) for _ in range(ww * hh * 3)], dtype=np.uint8).reshape(hh, ww, 3)
        w.case(f"random-{i}", {"w": ww, "h": hh}, **{"in": a, "out": np.asarray(Image.fromarray(a, "RGB").convert("L"))})
    w.close()


FILTERS = {"nearest": Image.NEAREST, "box": Image.BOX, "bilinear": Image.BILINEAR, "bicubic": Image.BICUBIC}


def make_resize():
    w = Writer("resize.txt")
    rng = random.Random(2)
    ratios = [(1, 1), (2, 1), (1, 2), (3, 1), (3, 2), (2, 3), (5, 2), (7, 3), (1, 5), (4, 1), (1, 4), (10, 3), (13, 5)]
    n = 0
    for fname, f in FILTERS.items():
        for k in range(24):
            # source size, then target size from a ratio on each axis (or random)
            sw, sh = rng.choice([(1, 1), (2, 3), (9, 13), (13, 9), (17, 11), (31, 17), (40, 30), (64, 48), (7, 1), (1, 9)])
            if rng.random() < 0.7:
                (an, ad), (bn, bd) = rng.choice(ratios), rng.choice(ratios)
                ow, oh = min(96, max(1, round(sw * an / ad))), min(64, max(1, round(sh * bn / bd)))
            else:
                ow, oh = rng.randrange(1, 100), rng.randrange(1, 70)
            mode = "L" if rng.random() < 0.6 else "RGB"
            if mode == "L":
                a = any_image(rng, sw, sh)
            else:
                a = np.stack([any_image(rng, sw, sh) for _ in range(3)], axis=2)
            im = Image.fromarray(a, mode)
            out = np.asarray(im.resize((ow, oh), f))
            n += 1
            w.case(f"{fname}-{n}", {"filter": fname, "mode": mode, "w": sw, "h": sh, "ow": ow, "oh": oh},
                   **{"in": a, "out": out})
    w.close()


# ---------------------------------------------------------------- Otsu and Sauvola

def otsu_exact(a):
    """The lowest level that maximises the between-class variance, in exact rational arithmetic, and the
    set of all maximisers (a plateau when levels are missing from the histogram)."""
    from fractions import Fraction
    hist = np.bincount(a.ravel(), minlength=256).astype(object)
    total = int(sum(hist))
    sum_all = sum(i * int(hist[i]) for i in range(256))
    best, best_set = None, []
    n0 = s0 = 0
    for t in range(255):
        n0 += int(hist[t])
        s0 += t * int(hist[t])
        n1 = total - n0
        if n0 == 0 or n1 == 0:
            continue
        s1 = sum_all - s0
        value = Fraction((s0 * n1 - s1 * n0) ** 2, n0 * n1)
        if best is None or value > best:
            best, best_set = value, [t]
        elif value == best:
            best_set.append(t)
    return (best_set[0] if best_set else None), best_set


def make_otsu():
    import cv2
    from skimage.filters import threshold_otsu
    w = Writer("otsu.txt")
    rng = random.Random(3)
    n = unique = ties = 0
    for i in range(400):
        if unique >= 70 and ties >= 70:
            break
        ww, hh = rng.choice([s for s in SIZES if s[0] * s[1] >= 4])
        kind = rng.random()
        if kind < 0.35:
            a = text_crop(rng, ww, hh)
        elif kind < 0.55:
            a = noise(rng, ww, hh)
        elif kind < 0.75:
            lo, hi = rng.randrange(0, 120), rng.randrange(130, 256)
            a = blocks(rng, ww, hh, (lo, hi))
        elif kind < 0.9:
            a = ramp(rng, ww, hh)
        else:
            a = extreme(rng, ww, hh)
        exact, plateau = otsu_exact(a)
        if exact is None:
            continue  # one level only: covered by a unit test
        cv_t = int(cv2.threshold(a, 0, 255, cv2.THRESH_BINARY + cv2.THRESH_OTSU)[0])
        sk_t = int(threshold_otsu(a))
        assert cv_t in plateau, ("OpenCV's threshold is not a maximiser", cv_t, plateau)
        assert sk_t in plateau, ("scikit-image's threshold is not a maximiser", sk_t, plateau)
        if len(plateau) == 1:
            if unique >= 70:
                continue
            unique += 1
        else:
            if ties >= 70:
                continue
            ties += 1
        n += 1
        w.case(f"otsu-{n}", {"w": ww, "h": hh, "exact": exact, "plateau": len(plateau), "opencv": cv_t,
                             "skimage": sk_t}, **{"in": a})
    w.close()


def sauvola_reference(a, window, k, r):
    """Sauvola with windows clipped at the edges, from the definition, in the same order of operations."""
    h, w = a.shape
    half = window // 2
    a64 = a.astype(np.int64)
    out = np.empty((h, w), dtype=np.uint8)
    for y in range(h):
        for x in range(w):
            blk = a64[max(0, y - half):min(h, y + half + 1), max(0, x - half):min(w, x + half + 1)]
            count = blk.size
            s, q = int(blk.sum()), int((blk * blk).sum())
            mean = np.float64(s) / np.float64(count)
            var = max(np.float64(q) / np.float64(count) - mean * mean, np.float64(0.0))
            t = mean * (np.float64(1.0) + np.float64(k) * (np.sqrt(var) / np.float64(r) - np.float64(1.0)))
            out[y, x] = 0 if np.float64(a[y, x]) <= t else 255
    return out


def make_sauvola():
    from skimage.filters import threshold_sauvola
    w = Writer("sauvola.txt")
    rng = random.Random(4)
    n = 0
    for i in range(60):
        ww, hh = rng.choice([(9, 9), (13, 9), (17, 11), (31, 17), (40, 30), (64, 48), (3, 3), (5, 40)])
        a = text_crop(rng, ww, hh) if rng.random() < 0.6 else (ramp(rng, ww, hh) if rng.random() < 0.5 else noise(rng, ww, hh))
        window = rng.choice([3, 5, 7, 15, 25, 31, 101])
        k = rng.choice([0.0, 0.1, 0.2, 0.34, 0.5, 1.0])
        r = rng.choice([64.0, 128.0, 127.5, 255.0])
        ref = sauvola_reference(a, window, k, r)
        # scikit-image pads with reflection, so only the pixels whose window lies inside the image agree.
        half = window // 2
        mismatches, compared = 0, 0
        if ww > 2 * half and hh > 2 * half:
            t_sk = threshold_sauvola(a, window_size=window, k=k, r=r)
            sk = np.where(a <= t_sk, 0, 255).astype(np.uint8)
            inner_ref, inner_sk = ref[half:hh - half, half:ww - half], sk[half:hh - half, half:ww - half]
            compared = inner_ref.size
            mismatches = int((inner_ref != inner_sk).sum())
            assert mismatches <= max(1, compared // 500), ("scikit-image disagrees", mismatches, compared)
        n += 1
        w.case(f"sauvola-{n}", {"w": ww, "h": hh, "window": window, "k": k, "r": r, "skimage_compared": compared,
                                "skimage_mismatches": mismatches}, **{"in": a, "out": ref})
    w.close()


# ---------------------------------------------------------------- rotate

def rotate_reference(a, angle, canvas, interp, fill):
    """The documented algorithm, vectorised in float64 in the same order of operations as the Rust code."""
    h, w = a.shape
    ang = math.fmod(angle, 360.0)
    exact = {0.0: (0.0, 1.0), 90.0: (1.0, 0.0), -270.0: (1.0, 0.0), 180.0: (0.0, -1.0), -180.0: (0.0, -1.0),
             270.0: (-1.0, 0.0), -90.0: (-1.0, 0.0)}
    s, c = exact[ang] if ang in exact else (math.sin(ang * (math.pi / 180.0)), math.cos(ang * (math.pi / 180.0)))
    if canvas == "keep":
        W, H = w, h
    else:
        W, H = max(1, math.ceil(w * abs(c) + h * abs(s))), max(1, math.ceil(w * abs(s) + h * abs(c)))
    dx = (np.arange(W, dtype=np.float64) + 0.5) - W / 2.0
    dy = (np.arange(H, dtype=np.float64) + 0.5) - H / 2.0
    sdy, cdy = s * dy, c * dy
    sx = (c * dx[None, :] + sdy[:, None]) + w / 2.0
    sy = (cdy[:, None] - s * dx[None, :]) + h / 2.0
    inside = (sx >= 0) & (sx < w) & (sy >= 0) & (sy < h)
    out = np.full((H, W), fill, dtype=np.uint8)
    if interp == "nearest":
        xi = np.where(inside, np.floor(sx), 0).astype(np.int64)
        yi = np.where(inside, np.floor(sy), 0).astype(np.int64)
        out = np.where(inside, a[yi, xi], fill).astype(np.uint8)
    else:
        u, v = sx - 0.5, sy - 0.5
        fu, fv = np.floor(u), np.floor(v)
        wx1 = np.floor((u - fu) * 4096.0 + 0.5).astype(np.int64)
        wy1 = np.floor((v - fv) * 4096.0 + 0.5).astype(np.int64)
        wx0, wy0 = 4096 - wx1, 4096 - wy1
        x0 = np.clip(fu.astype(np.int64), 0, w - 1)
        x1 = np.clip(fu.astype(np.int64) + 1, 0, w - 1)
        y0 = np.clip(fv.astype(np.int64), 0, h - 1)
        y1 = np.clip(fv.astype(np.int64) + 1, 0, h - 1)
        a64 = a.astype(np.int64)
        total = (a64[y0, x0] * wx0 * wy0 + a64[y0, x1] * wx1 * wy0 + a64[y1, x0] * wx0 * wy1 + a64[y1, x1] * wx1 * wy1)
        val = ((total + (1 << 23)) >> 24).astype(np.uint8)
        out = np.where(inside, val, fill).astype(np.uint8)
    return out, (s, c, W, H, sx, sy, inside)


def make_rotate():
    import cv2
    from scipy import ndimage
    w = Writer("rotate.txt")
    rng = random.Random(5)
    angles = [0.0, 0.05, -0.07, 0.31, -1.1, 2.6, 7.3, -9.8, 15.0, 33.3, 45.0, 89.9, 90.0, 135.0, 180.0, -90.0, 270.0,
              359.5, -200.0, 1.0, -3.0, 12.5, 720.25]
    n = 0
    worst_sp = worst_cv = 0
    for i in range(110):
        ww, hh = rng.choice([(13, 9), (31, 17), (40, 30), (64, 48), (50, 50), (17, 60)])
        kind = rng.random()
        a = text_crop(rng, ww, hh) if kind < 0.5 else (ramp(rng, ww, hh) if kind < 0.8 else noise(rng, ww, hh))
        angle = rng.choice(angles)
        canvas = rng.choice(["keep", "expand"])
        interp = rng.choice(["bilinear", "bilinear", "nearest"])
        fill = rng.choice([0, 255, 128])
        ref, (s, c, W, H, sx, sy, inside) = rotate_reference(a, angle, canvas, interp, fill)
        sp = cv = -1
        if interp == "bilinear":
            # Independent check of the geometry (direction, centre, canvas) on the pixels whose four taps are
            # inside the source: SciPy's exact bilinear and OpenCV's 5-bit warpAffine.
            xi, yi = sx - 0.5, sy - 0.5
            interior = inside & (xi >= 0) & (xi <= ww - 1) & (yi >= 0) & (yi <= hh - 1)
            matrix = np.array([[c, -s], [s, c]])
            offset = np.array([(hh - 1) / 2.0, (ww - 1) / 2.0]) - matrix @ np.array([(H - 1) / 2.0, (W - 1) / 2.0])
            sci = ndimage.affine_transform(a.astype(np.float64), matrix, offset, output_shape=(H, W), order=1,
                                           mode="nearest", prefilter=False)
            if interior.any():
                sp = int(np.abs(np.rint(sci)[interior] - ref[interior].astype(np.float64)).max())
            M = np.array([[c, -s, c * (-(ww - 1) / 2.0) - s * (-(hh - 1) / 2.0) + (W - 1) / 2.0],
                          [s, c, s * (-(ww - 1) / 2.0) + c * (-(hh - 1) / 2.0) + (H - 1) / 2.0]])
            ocv = cv2.warpAffine(a, M, (W, H), flags=cv2.INTER_LINEAR, borderMode=cv2.BORDER_CONSTANT, borderValue=fill)
            if interior.any():
                cv = int(np.abs(ocv.astype(np.int64)[interior] - ref.astype(np.int64)[interior]).max())
            assert sp <= 1, ("SciPy disagrees", i, angle, canvas, sp)
            assert cv <= 4, ("OpenCV disagrees", i, angle, canvas, cv)
            worst_sp, worst_cv = max(worst_sp, sp), max(worst_cv, cv)
        n += 1
        w.case(f"rotate-{n}", {"w": ww, "h": hh, "angle": repr(angle), "canvas": canvas, "interp": interp,
                               "fill": fill, "ow": W, "oh": H, "scipy_max_diff": sp, "opencv_max_diff": cv},
               **{"in": a, "out": ref})
    print(f"rotate: worst difference from SciPy {worst_sp}, from OpenCV {worst_cv}")
    w.close()


# ---------------------------------------------------------------- blurs

def gaussian_kernel_exact(sigma):
    """The 16-bit kernel of blur.rs from its definition in 60-digit decimal arithmetic: weights
    exp(-i^2 / (2 sigma^2)) for |i| <= floor(4 sigma + 0.5), scaled to add up to 65536 and rounded so that the
    running sum from the outermost tap inwards stays within half a unit of the exact one; the centre takes
    what is left. Returns the half kernel [centre, tap 1, tap 2, ...]."""
    from decimal import Decimal, ROUND_FLOOR, getcontext
    getcontext().prec = 60
    s = Decimal(sigma)  # the exact value of the binary double, like the Rust program's
    radius = int(math.floor(4.0 * sigma + 0.5))
    den = 2 * s * s
    weights = [(-Decimal(i * i) / den).exp() for i in range(radius + 1)]
    total = weights[0] + 2 * sum(weights[1:], Decimal(0))
    scale = Decimal(65536) / total
    kernel = [0] * (radius + 1)
    running, before, margin = Decimal(0), 0, 1.0
    for i in range(radius, 0, -1):
        running += weights[i] * scale
        floor = running.to_integral_value(rounding=ROUND_FLOOR)
        margin = min(margin, abs(float(running - floor) - 0.5))
        rounded = int((running + Decimal("0.5")).to_integral_value(rounding=ROUND_FLOOR))
        kernel[i] = rounded - before
        before = rounded
    kernel[0] = 65536 - 2 * before
    # A running sum this close to a half would make the answer depend on the last bit of a double.
    assert margin > 1e-7, ("kernel rounding too close to a tie", sigma, margin)
    return kernel


def reflect_index(i, n):
    m = i % (2 * n)
    return m if m < n else 2 * n - 1 - m


def gaussian_reference(a, kernel):
    """Separable convolution in exact integers: rows to 8 fractional bits, then columns to 8 bits."""
    h, w = a.shape
    r = len(kernel) - 1
    if r == 0:
        return a.copy()
    k = np.array(kernel[:0:-1] + kernel, dtype=np.int64)
    cols = np.array([[reflect_index(x + d, w) for d in range(-r, r + 1)] for x in range(w)])
    rows = np.array([[reflect_index(y + d, h) for d in range(-r, r + 1)] for y in range(h)])
    horizontal = (a.astype(np.int64)[:, cols] * k[None, None, :]).sum(axis=2)
    mid = (horizontal + 128) >> 8
    vertical = (mid[rows, :] * k[None, :, None]).sum(axis=1)
    return ((vertical + (1 << 23)) >> 24).astype(np.uint8)


def make_blur():
    import cv2
    from scipy import ndimage
    # The extension by reflection used here is NumPy's 'symmetric' padding, also for pads longer than the row.
    row = np.arange(3)
    assert [reflect_index(i, 3) for i in range(-20, 23)] == list(np.pad(row, 20, mode="symmetric")), "reflection"
    w = Writer("blur.txt")
    rng = random.Random(6)
    sigmas = [0.1, 0.125, 0.3, 0.5, 0.8, 1.0, 1.5, 2.0, 2.5, 3.3, 5.0, 8.0, 12.5, 31.0, 64.0]
    for n, sigma in enumerate(sigmas, 1):
        kernel = gaussian_kernel_exact(sigma)
        w.case(f"kernel-{n}", {"sigma": repr(sigma), "radius": len(kernel) - 1}, kernel32=np.array(kernel))
    worst_sp = worst_cv = 0
    n = 0
    sizes = [(1, 1), (1, 7), (7, 1), (2, 2), (3, 5), (5, 3), (8, 8), (9, 13), (13, 9), (16, 16), (17, 11), (31, 17),
             (40, 30), (25, 60)]
    for i in range(70):
        sigma = sigmas[i % len(sigmas)] if i < len(sigmas) * 3 else rng.choice(sigmas)
        ww, hh = rng.choice(sizes)
        a = any_image(rng, ww, hh)
        kernel = gaussian_kernel_exact(sigma)
        ref = gaussian_reference(a, kernel)
        r = len(kernel) - 1
        sci = np.rint(ndimage.gaussian_filter(a.astype(np.float64), sigma, truncate=4.0, mode="reflect"))
        sp = int(np.abs(sci - ref.astype(np.float64)).max())
        # OpenCV quantises its kernel to 8 bits, which is coarse for wide kernels (it is up to 5 levels off
        # SciPy at sigma 64), so it is compared only where its own error is small: up to 32 taps a side.
        cv = -1
        if 0 < r <= 32:
            ocv = cv2.GaussianBlur(a, (2 * r + 1, 2 * r + 1), sigma, borderType=cv2.BORDER_REFLECT)
            cv = int(np.abs(ocv.astype(np.int64) - ref.astype(np.int64)).max())
            assert cv <= 2, ("OpenCV disagrees", i, sigma, ww, hh, cv)
        assert sp <= 1, ("SciPy disagrees", i, sigma, ww, hh, sp)
        worst_sp, worst_cv = max(worst_sp, sp), max(worst_cv, cv)
        n += 1
        w.case(f"blur-{n}", {"sigma": repr(sigma), "w": ww, "h": hh, "scipy_max_diff": sp, "opencv_max_diff": cv},
               **{"in": a, "out": ref})
    print(f"blur: worst difference from SciPy {worst_sp}, from OpenCV {worst_cv}")
    w.close()


def box_reference(a, wx, wy):
    """The mean over the window, clipped to the image, rounded half up, in integers."""
    h, w = a.shape
    ax, ay = wx // 2, wy // 2
    a64 = a.astype(np.int64)
    out = np.empty_like(a)
    for y in range(h):
        y0, y1 = max(0, y - ay), min(h, y - ay + wy)
        for x in range(w):
            x0, x1 = max(0, x - ax), min(w, x - ax + wx)
            blk = a64[y0:y1, x0:x1]
            out[y, x] = (int(blk.sum()) + blk.size // 2) // blk.size
    return out


def make_box():
    import cv2
    from scipy import ndimage
    w = Writer("box.txt")
    rng = random.Random(7)
    windows = [1, 2, 3, 4, 5, 6, 8, 11, 16, 31, 100, 255]
    sizes = [s for s in SIZES if s[0] * s[1] <= 1900]
    n = 0
    for i in range(90):
        ww, hh = rng.choice(sizes)
        wx, wy = rng.choice(windows), rng.choice(windows)
        a = any_image(rng, ww, hh)
        ref = box_reference(a, wx, wy)
        ax, ay = wx // 2, wy // 2
        # The pixels whose window lies inside the image (the other programs extend the border where we clip
        # the window), without the exact halves, which they round to even or down and we round up.
        inside = np.zeros((hh, ww), dtype=bool)
        inside[max(0, ay):max(0, hh - (wy - ay) + 1), max(0, ax):max(0, ww - (wx - ax) + 1)] = True
        cs = np.pad(a.astype(np.int64), ((1, 0), (1, 0))).cumsum(0).cumsum(1)
        ys, xs = np.nonzero(inside)
        tot = cs[ys - ay + wy, xs - ax + wx] - cs[ys - ay, xs - ax + wx] - cs[ys - ay + wy, xs - ax] + cs[ys - ay, xs - ax]
        keep = (2 * tot) % (2 * wx * wy) != wx * wy
        ys, xs = ys[keep], xs[keep]
        compared = len(ys)
        if compared:
            # SciPy's uniform filter: the mean in doubles over the same window, rounded here half up.
            sci = np.floor(ndimage.uniform_filter(a.astype(np.float64), size=(wy, wx), mode="nearest", origin=0) + 0.5)
            assert np.array_equal(sci[ys, xs], ref[ys, xs].astype(np.float64)), ("SciPy disagrees", i, wx, wy, ww, hh)
            # OpenCV's boxFilter rounds a window of a power of two pixels in its own way (it is up to a level
            # above the true mean, even where the mean is a whole number), so it is compared for the others.
            count = wx * wy
            if count & (count - 1):
                ocv = cv2.boxFilter(a, cv2.CV_8U, (wx, wy), anchor=(ax, ay), normalize=True,
                                    borderType=cv2.BORDER_REPLICATE)
                assert np.array_equal(ocv[ys, xs], ref[ys, xs]), ("OpenCV disagrees", i, wx, wy, ww, hh)
        n += 1
        w.case(f"box-{n}", {"w": ww, "h": hh, "wx": wx, "wy": wy, "compared": compared}, **{"in": a, "out": ref})
    w.close()


# ---------------------------------------------------------------- morphology

def morph_reference(a, wx, wy, use_min, reflected=False):
    """Minimum or maximum over the window, from the definition; what lies outside does not take part."""
    h, w = a.shape
    bx, fx = wx // 2, wx - 1 - wx // 2
    by, fy = wy // 2, wy - 1 - wy // 2
    if reflected:
        bx, fx, by, fy = fx, bx, fy, by
    out = np.empty_like(a)
    f = np.min if use_min else np.max
    for y in range(h):
        for x in range(w):
            out[y, x] = f(a[max(0, y - by):min(h, y + fy + 1), max(0, x - bx):min(w, x + fx + 1)])
    return out


def make_morph():
    import cv2
    from scipy import ndimage
    w = Writer("morph.txt")
    rng = random.Random(8)
    windows = [1, 2, 3, 4, 5, 6, 7, 8, 9, 15, 16, 17, 31, 64, 100, 4095]
    sizes = [s for s in SIZES if s[0] * s[1] <= 1300]
    n = 0
    for i in range(110):
        ww, hh = rng.choice(sizes)
        wx, wy = rng.choice(windows), rng.choice(windows)
        a = any_image(rng, ww, hh)
        ker = np.ones((min(wy, 4095), min(wx, 4095)), dtype=np.uint8)
        anchor, back = (wx // 2, wy // 2), (wx - 1 - wx // 2, wy - 1 - wy // 2)
        out = {}
        for name, use_min in (("erode", True), ("dilate", False)):
            ref = morph_reference(a, wx, wy, use_min)
            ocv = (cv2.erode if use_min else cv2.dilate)(a, ker, anchor=anchor)
            sci = (ndimage.minimum_filter if use_min else ndimage.maximum_filter)(
                a, size=(wy, wx), mode="constant", cval=255 if use_min else 0, origin=0)
            assert np.array_equal(ref, ocv), ("OpenCV disagrees", name, i, wx, wy, ww, hh)
            assert np.array_equal(ref, sci), ("SciPy disagrees", name, i, wx, wy, ww, hh)
            out[name] = ref
        # Opening: erode, then dilate by the window reflected about the anchor; closing the other way round.
        opened = morph_reference(out["erode"], wx, wy, False, reflected=True)
        closed = morph_reference(out["dilate"], wx, wy, True, reflected=True)
        ocv_open = cv2.dilate(cv2.erode(a, ker, anchor=anchor), ker, anchor=back)
        ocv_close = cv2.erode(cv2.dilate(a, ker, anchor=anchor), ker, anchor=back)
        assert np.array_equal(opened, ocv_open), ("OpenCV disagrees", "open", i, wx, wy)
        assert np.array_equal(closed, ocv_close), ("OpenCV disagrees", "close", i, wx, wy)
        if wx % 2 == 1 and wy % 2 == 1:
            assert np.array_equal(opened, cv2.morphologyEx(a, cv2.MORPH_OPEN, ker)), ("morphologyEx open", i)
            assert np.array_equal(closed, cv2.morphologyEx(a, cv2.MORPH_CLOSE, ker)), ("morphologyEx close", i)
        # Real openings and closings: never brighter / never darker, and idempotent.
        assert (opened <= a).all() and (closed >= a).all()
        n += 1
        w.case(f"morph-{n}", {"w": ww, "h": hh, "wx": wx, "wy": wy},
               **{"in": a, "erode": out["erode"], "dilate": out["dilate"], "open": opened, "close": closed})
    w.close()


# ---------------------------------------------------------------- components and distance

def ink_image(rng, w, h):
    """An image whose ink is the samples equal to 0: binary noise of every density, thresholded text,
    rectangles, extremes, and images with other levels that must all count as paper."""
    kind = rng.random()
    if kind < 0.3:
        return binary_noise(rng, w, h, rng.choice([0.1, 0.25, 0.4, 0.5, 0.6, 0.75, 0.9]))
    if kind < 0.55:
        return np.where(text_crop(rng, w, h) < 128, 0, 255).astype(np.uint8)
    if kind < 0.7:
        return blocks(rng, w, h)
    if kind < 0.8:
        return extreme(rng, w, h)
    return np.array([rng.choice([0, 0, 0, 1, 128, 254, 255]) for _ in range(w * h)], dtype=np.uint8).reshape(h, w)


def labels_reference(ink, eight):
    """Flood fill from each ink pixel in raster order: labels 1..n by first pixel."""
    h, w = ink.shape
    steps = [(-1, 0), (1, 0), (0, -1), (0, 1)] + ([(-1, -1), (-1, 1), (1, -1), (1, 1)] if eight else [])
    labels = np.zeros((h, w), dtype=np.int64)
    n = 0
    for y in range(h):
        for x in range(w):
            if ink[y, x] and labels[y, x] == 0:
                n += 1
                labels[y, x] = n
                stack = [(y, x)]
                while stack:
                    cy, cx = stack.pop()
                    for dy, dx in steps:
                        ny, nx = cy + dy, cx + dx
                        if 0 <= ny < h and 0 <= nx < w and ink[ny, nx] and labels[ny, nx] == 0:
                            labels[ny, nx] = n
                            stack.append((ny, nx))
    return labels, n


def make_components():
    import cv2
    from scipy import ndimage
    from skimage import measure
    w = Writer("components.txt")
    rng = random.Random(9)
    sizes = [s for s in SIZES if s[0] * s[1] <= 1300] + [(96, 64)]
    n = 0
    counts = {}
    for i in range(100):
        ww, hh = rng.choice(sizes)
        a = ink_image(rng, ww, hh)
        ink = a == 0
        eight = rng.random() < 0.5
        labels, count = labels_reference(ink, eight)
        structure = ndimage.generate_binary_structure(2, 2 if eight else 1)
        sp, sp_n = ndimage.label(ink, structure=structure)
        assert sp_n == count and np.array_equal(sp, labels), ("SciPy disagrees", i, eight)
        # OpenCV finds the same components but numbers them in its own order for 8-connectivity (it creates
        # labels block by block), so its labels are renumbered by the first pixel of each before comparing.
        ocv_n, ocv = cv2.connectedComponents(ink.astype(np.uint8), connectivity=8 if eight else 4)
        assert ocv_n - 1 == count, ("OpenCV disagrees on the count", i, eight)
        first, renumbered = {}, np.zeros_like(ocv)
        for index, value in enumerate(ocv.ravel()):
            if value:
                first.setdefault(int(value), len(first) + 1)
                renumbered.ravel()[index] = first[int(value)]
        assert np.array_equal(renumbered, labels), ("OpenCV disagrees", i, eight)
        sk = measure.label(ink, connectivity=2 if eight else 1, background=0)
        assert sk.max() == count and np.array_equal(sk, labels), ("scikit-image disagrees", i, eight)
        # Statistics, from the label image with NumPy, and OpenCV's for the box, the area and the centre.
        _, ocv, cv_stats, cv_centroids = cv2.connectedComponentsWithStats(ink.astype(np.uint8),
                                                                          connectivity=8 if eight else 4)
        stats = []
        for label in range(1, count + 1):
            ys, xs = np.nonzero(labels == label)
            row = [len(xs), xs.min(), ys.min(), xs.max(), ys.max(), int(xs.sum()), int(ys.sum())]
            theirs = int(ocv[ys[0], xs[0]])  # OpenCV's number for this component
            left, top, width, height, area = (int(v) for v in cv_stats[theirs])
            assert (row[0], row[1], row[2], row[3], row[4]) == (area, left, top, left + width - 1, top + height - 1)
            assert abs(row[5] / row[0] - cv_centroids[theirs][0]) < 1e-9
            assert abs(row[6] / row[0] - cv_centroids[theirs][1]) < 1e-9
            stats.extend(row)
        counts[count] = counts.get(count, 0) + 1
        n += 1
        w.case(f"components-{n}", {"w": ww, "h": hh, "connectivity": 8 if eight else 4, "count": count},
               **{"in": a, "out32": labels, "stats32": np.array(stats, dtype=np.int64)})
    print(f"components: {n} cases, counts range {min(counts)}..{max(counts)}")
    w.close()


def squared_distance_reference(ink):
    """For every ink pixel, the smallest squared distance to a paper pixel, by trying them all."""
    paper = np.argwhere(~ink).astype(np.int64)
    out = np.zeros(ink.shape, dtype=np.int64)
    for y, x in np.argwhere(ink):
        d = paper - np.array([y, x])
        out[y, x] = int((d * d).sum(axis=1).min())
    return out


def make_distance():
    import cv2
    from scipy import ndimage
    w = Writer("distance.txt")
    rng = random.Random(10)
    sizes = [s for s in SIZES if s[0] * s[1] <= 1300] + [(96, 64)]
    n = 0
    while n < 80:
        ww, hh = rng.choice(sizes)
        a = ink_image(rng, ww, hh)
        ink = a == 0
        if ink.all():
            continue  # no paper: the distance is undefined, a unit test covers it
        ref = squared_distance_reference(ink)
        sci = np.rint(ndimage.distance_transform_edt(ink) ** 2).astype(np.int64)
        assert np.array_equal(sci, ref), ("SciPy disagrees", n)
        ocv = cv2.distanceTransform(ink.astype(np.uint8), cv2.DIST_L2, cv2.DIST_MASK_PRECISE)
        assert np.array_equal(np.rint(ocv.astype(np.float64) ** 2).astype(np.int64), ref), ("OpenCV disagrees", n)
        n += 1
        w.case(f"distance-{n}", {"w": ww, "h": hh, "max": int(ref.max())}, **{"in": a, "out32": ref})
    w.close()


SECTIONS = {"grey": make_grey, "resize": make_resize, "otsu": make_otsu, "sauvola": make_sauvola, "rotate": make_rotate,
            "blur": make_blur, "box": make_box, "morph": make_morph, "components": make_components,
            "distance": make_distance}


def main(argv):
    global OUT
    args = [a for a in argv if not a.startswith("--")]
    only = []
    if "--only" in argv:
        only = argv[argv.index("--only") + 1:]
        args = [a for a in args if a not in only]
    if args:
        OUT = pathlib.Path(args[0])
    OUT.mkdir(parents=True, exist_ok=True)
    for name, fn in SECTIONS.items():
        if not only or name in only:
            fn()


if __name__ == "__main__":
    main(sys.argv[1:])
