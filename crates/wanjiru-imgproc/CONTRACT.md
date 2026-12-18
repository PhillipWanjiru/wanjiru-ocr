# wanjiru-imgproc: contract

| | |
|---|---|
| Layer | L1 Core (may depend on L0; pure computation) |
| Status | Implemented (Phase 2, R4): image buffers, EXIF orientation and eleven operations (grey, resize, blur, illumination, morphology, binarisation, components, distance, rotation, skew, quality), each checked against independent oracles. The skew and quality measures are calibrated on rendered pages only: see *What was and was not validated*. |
| First working code | Phase 2 |
| Unsafe zone | no |

This file is the contract of the crate. A change to the public API, an invariant, an oracle, the budget or the dependency list changes this file in the same commit, and an ADR when the change is a decision.

## Purpose

Pure image computation under the pixel-centre convention of `wanjiru-types`: image buffers, colour conversion, resampling, blurs, binarisation (Otsu, Sauvola with integral images), illumination flattening, morphology, connected components with deterministic labelling, the exact distance transform, rotation, skew estimation and page-quality measures. A geometric operation that moves pixels returns the transform it applied (`Affine<A, B>`), so that DocIR provenance stays exact.

## Public API

Buffers (`buffer`): `Image<P>` over `Grey` and `Rgb` (8-bit samples, row-major, no padding): `new`, `filled`, `from_raw`, `row`, `row_mut`, `pixel`, `set_pixel`, `as_raw`, `as_raw_mut`, `into_raw`. Sizes are checked once (both sides at least 1, at most `MAX_PIXELS` = 2^28 pixels, data length exact) and allocation is fallible (`WNJ-E1008`). A binary image is a `Grey` image of 0 (ink) and 255 (paper).

`orient`: `Orientation` (EXIF 1 to 8): `from_exif`, `exif_value`, `swaps_axes`, `inverse`, `output_size`, `map_pixel`, `affine`, `apply`.

Operations (an out-of-range window, radius, angle, fill or kernel is `WNJ-E1009`; a result larger than the allowed size is `WNJ-E1008`):

| Operation | Signature, in short | What it is | Range |
|---|---|---|---|
| `to_grey` | `Image<Rgb> -> Image<Grey>` | ITU-R BT.601 luma in 16-bit fixed point (Pillow's `convert("L")` weights) | |
| `resize` | `(img, w, h, Filter) -> (Image, Affine)` | Pillow's separable fixed-point resampling: `Nearest`, `Box`, `Bilinear`, `Bicubic` | any valid size |
| `gaussian_blur` | `(img, sigma)` | separable, 16-bit kernel summing to exactly 65536, radius `floor(4 sigma + 0.5)`, mirror edges (SciPy `reflect`) | `0 < sigma <= 64` |
| `box_blur` | `(img, window_x, window_y)` | mean over the window clipped to the image, rounded half up, anchor `(w/2, h/2)` | windows `1..=255` |
| `erode`, `dilate`, `open`, `close` | `(img, window_x, window_y)` | rectangle morphology, anchor `(w/2, h/2)`, outside pixels do not take part; the second step of `open` and `close` uses the reflected window | windows `1..=4095` |
| `otsu_threshold`, `threshold`, `histogram`, `otsu_from_histogram` | | a pixel is ink when `value <= level` | |
| `sauvola` | `(img, window, k, r)` | local threshold from integral images (`u64`) | `window` odd in `3..=2049`, `k` in `[0, 1]`, `r` in `(0, 255]` |
| `flatten_illumination` | `(img, block)` | divides the page by an estimate of the paper's brightness (block maxima, closing, smoothing, bilinear gain) | `block` in `4..=255` |
| `label_components` | `(binary, Connectivity)` | labels `1..=n` in raster order of each component's first pixel; area, bounding box and first moments of each component | |
| `distance_squared` | `binary -> DistanceMap` | exact squared Euclidean distance of every ink pixel to the nearest paper pixel (Meijster et al.) | |
| `rotate` | `(img, degrees, Interpolation, Canvas, fill) -> (Image, Affine)` | inverse mapping about the centre; `Nearest` or `Bilinear` with 12-bit weights; `Keep` or `Expand` canvas; exact at multiples of 90 degrees | finite, within 36000 degrees |
| `estimate_skew` | `(img, max_degrees) -> Skew` | projection profile on strips, then Lucas-Kanade refinement; `angle_degrees`, `confidence`, `peak_ratio` | `0 < max <= 45` |
| `assess` | `img -> Quality` | contrast, paper and ink levels, clipping, blur (Gaussian sigma), noise sigma (Immerkaer), unevenness, text height, a `score` and `Flags` (blank, low-contrast, dark, blurred, noisy, uneven-illumination, low-resolution) | |

## Conventions

1. **Pixel centres.** Pixel `(i, j)` covers `[i, i + 1) x [j, j + 1)` and its centre is at `(i + 0.5, j + 0.5)`. Resampling maps the centre of a destination pixel to the source: `x_src = x_dst / s` in continuous coordinates, which is `(i + 0.5) / s - 0.5` for pixel indices. A constant image stays constant.
2. **Angles.** A positive angle turns the picture **clockwise as it is shown** (the baseline of a line of text then descends to the right). A skew estimate `a` is undone by rotating by `-a`.
3. **Polarity.** Ink is the dark side: a pixel is ink when `value <= threshold`, and a binary image has ink 0, paper 255. This is the opposite of OpenCV's and scikit-image's foreground masks; the thresholds are the same numbers.
4. **Windows.** A window of `n` samples reaches `n / 2` samples to the left or above the anchor and `n - 1 - n / 2` to the right or below (OpenCV's anchor), so it is centred when `n` is odd.
5. **Morphology names are grey-level names:** erosion is the minimum, so on an image whose ink is 0 it makes ink thicker.

## Invariants

1. **Bit-exact on every platform.** Every operation is integer arithmetic, or `+ - * / sqrt` on IEEE doubles in a fixed order, plus the deterministic `exp`, `sin_cos` and `atan` of `wanjiru-math`. No library call whose result differs between platforms is used, and no operation reads the clock, the environment or a random source. The same input gives the same bytes on Linux, macOS and Windows (the CI matrix), which the determinism tests below check.
2. Connected-component labels are assigned in raster order of each component's first pixel; any correct labelling that numbers them that way gives the same label image.
3. Integral images use `u64`; no operation overflows for images up to 2^28 pixels. A result that does not fit is an error, never a wrapped number.
4. `rotate` by a multiple of a quarter turn moves pixels without changing one; four quarter turns restore the image. `rotate`'s fast bilinear loop gives the same bytes as the definition (below).
5. No hidden global state; threads are provided by the caller.

### The rotation's fast loop

`rotate` is defined per output pixel in doubles (`Geometry::source`, `sample_bilinear`: the source point, the test against the picture, 12-bit weights `floor(fraction * 4096 + 0.5)`). For bilinear interpolation on pictures up to 2^16 pixels on a side the loop instead keeps the source point as a 30-bit fixed-point number that moves by one step per pixel, and uses it only where the pixel is surely inside or outside the picture and its weights are more than 2^-10 of a weight step from a rounding edge (the loop's error is below 2^-14 of a step); the other pixels, about four in a thousand, go through the definition. The two are tested against each other (`src/rotate.rs`: 2,000 random pictures, angles and canvases, the longest rows, a page) and the definition alone is what the independent oracles were run against. A change to the loop must keep both tests and the oracle vectors unchanged.

## Oracles

What the crate is checked against, independently of its own tests. The generator is `tools/oracles/make_imgproc_vectors.py`, which shares no code with the Rust crates and writes `tests/golden/*.txt` (884 cases, about 2.9 MB); the Rust tests in `tests/oracles.rs` compare **bit for bit** with what it wrote.

| Operation | Reference that wrote the expected bytes | Other implementations that confirm it |
|---|---|---|
| `to_grey` (13) | Pillow `convert("L")` | one digest over all 2^24 colours, and random pictures |
| `resize` (96 cases) | Pillow `resize` | whole pages in `wanjiru-codecs` |
| `gaussian_blur` (85 cases with the kernel tables) | exact integer program, the kernel computed in 60-digit decimal arithmetic with a tie-margin check | SciPy `gaussian_filter` within 1 level on every case; OpenCV `GaussianBlur` within 2 levels where its 8-bit kernel is fine enough (radius up to 32) |
| `box_blur` (90) | brute-force mean over the clipped window, rounded half up | SciPy `uniform_filter` on interior pixels away from ties; OpenCV `boxFilter` where the window count is not a power of two |
| `erode`, `dilate`, `open`, `close` (110) | brute-force minimum and maximum | OpenCV `erode`/`dilate` (with the reflected anchor for the second step), SciPy minimum and maximum filters |
| `otsu_threshold` (140: 70 with one best level, 70 with ties) | exhaustive search over all 256 levels, the lowest maximiser | scikit-image `threshold_otsu` and OpenCV `THRESH_OTSU` must be among the maximisers (checked when the vectors are made) |
| `sauvola` (60) | NumPy from the definition, in the same order of operations, windows clipped at the edges | scikit-image `threshold_sauvola` on the pixels whose window lies inside the image (at most 0.2 % of them differ) |
| `label_components` (100 cases, 1,000+ components) | flood fill, labels and the seven statistics | SciPy `ndimage.label`, scikit-image `label`, OpenCV `connectedComponentsWithStats` (same partition and statistics, numbered by first pixel) |
| `distance_squared` (80) | exhaustive squared distance | SciPy `distance_transform_edt` squared, OpenCV `distanceTransform` (precise L2) |
| `rotate` (110) | NumPy reference of the definition | SciPy `affine_transform` within 1 level and OpenCV `warpAffine` within 4 (its own 5-bit weights; the worst difference seen is 1 for both) on the pixels whose four taps lie inside the source |

Beyond the vectors:

- **Metamorphic and property tests** in each module: constant images stay constant (blur, resize, rotate) and an evenly white page is unchanged by flattening; four quarter turns are the identity; the laws of morphology (erosion is the dilation of the negative, opening never brightens and closing never darkens, both are idempotent, opening is below closing) for even and odd windows; labels equal a flood fill on random images and a spiral is one component however it is visited; distances equal the brute-force definition; the flattened page is never darker; the rotation's fast loop equals its definition.
- **Skew** against the angle a page was drawn at (below), and a witness that shares no code with the Rust estimator (`make_glyph_corpus.py --verify`, SciPy projection profile).
- **Determinism golden file** `tests/golden/determinism.txt`: one line per result of every operation on synthetic pages (an xorshift64* generator, turned, unevenly lit and noisy pages, with variants), blessed once and compared line by line on every platform in the CI matrix (`WANJIRU_BLESS=1` rewrites it; a change to it is reviewed as a change of behaviour).
- **Planted faults**: not yet in the nightly mutation job. The rotation's fast loop was attacked by hand with nine deliberate faults (eight caught, one absorbed by the safety margin by design); extending `tools/oracles/mutants.py` to the other operations is listed for R8.

## Corpora

`crates/wanjiru-codecs/tests/corpora/glyphs` (8.5 MB, 163 pages and two index files), made by `tools/oracles/make_glyph_corpus.py` and checked by `make_glyph_corpus.py --check` against `manifest.tsv` (names, sizes, SHA-256). Every page is drawn from the outlines of real font files (Liberation, DejaVu, Carlito) by FreeType through matplotlib, and the rotated pages are drawn by rotating the **outlines**, so they carry no resampling blur: the truth is the angle that was used. Six templates (letter, invoice, receipt, paragraphs, id card, sparse): 6 upright pages, 53 skewed pages (angles from -9.8 to 7.3 degrees, including 0.05), 4 clean quality pages and 99 degraded copies (blur, resolution, JPEG, contrast, darkness, lighting ramps and vignettes, photograph-like composites, blank pages) and an A4 page at 200 dpi for the budgets. The tests are `wanjiru-codecs/tests/imgproc_corpus.rs` (they decode the PNG files with this workspace's own decoder first). `crates/wanjiru-codecs/tests/corpora/glyphs/measurements.sha256` holds a digest of every measurement of every page (skew, quality, flattening), compared on every platform.

What the tests assert:

- Skew of the 50 full pages of text: every error at most 0.02 degrees (the goal is 0.05), the median at most 0.003, confidence at least 0.6. The three sparse pages: error at most 0.05 and confidence between 0.3 and 0.6 (right, and less sure). Degraded pages: error at most 0.1 degrees, and every error beyond 0.06 comes with a confidence under 0.1. Blank pages: angle 0, confidence 0. Turning a page back by its estimate leaves at most 0.05 degrees.
- Quality: clean pages carry no flag, and JPEG at any quality does not make a clean page noisy or soft enough to be flagged; blur is estimated within 0.65 to 1.2 times the Gaussian sigma that was applied (from sigma 1) and flagged from sigma 2; the text height follows the reduction of the page to within a pixel below and 3.5 above the proportion, and is flagged low-resolution from a reduction by 2; contrast and brightness move along their ladders; uneven lighting is flagged and `flatten_illumination` repairs it (its distance from the evenly lit page falls); blank pages are flagged blank.

## What was and was not validated

Stated plainly, because the numbers above are easy to over-read:

- **Validated:** each operation does what its definition says, to the bit, against references that were written separately; the platform-independence of the results; the skew estimator on rendered pages with known angles from the tiny (0.05 degrees) to 9.8 degrees; the direction and rough size of every quality measure under known degradations.
- **Not validated:** anything on real scans or phone photographs. The corpus is rendered text: no paper texture, no scanner noise, no creases, no curled pages, no shadows with sharp edges, no stamps or handwriting, no photographs of curved pages. The skew error of 0.02 degrees is for such pages and says nothing about a crumpled receipt. The quality thresholds (the `*_GOOD` and `*_BAD` constants of `quality.rs`) and the skew confidence scale are **provisional**: they are calibrated on rendered degradations and are to be revisited against recognition accuracy once there is a recogniser (Phase 3), and against real documents once there are any (an open owner input: document source and consent route).
- Illumination flattening assumes paper is the brightest thing in every neighbourhood larger than a stroke; ink regions much larger than a block are brightened too.

## Budget

- Entries `B-imgproc-01` to `B-imgproc-15` in `docs/budgets.md`: milliseconds per megapixel and bytes of scratch memory per pixel, with their targets set before the operations existed. Measured (R4): every time target met (after one miss, the rotation, fixed without dropping work), one scratch target missed by 0.1 % (`sauvola`, 16.016 against 16 bytes per pixel) and reported as missed; the chain on an A4 page at 200 dpi takes 37 ms against its 70 ms share of the page budget.
- Measure with `cargo run --release -p wanjiru-codecs --example imgproc_budgets`.

## Unsafe policy

`#![forbid(unsafe_code)]`. Fast paths come from `wanjiru-simd` only where a kernel is at least twice as fast as the scalar code (Phase 2, R8); none is used so far.

## Allowed dependencies

Checked by `cargo xtask check-contracts` against `Cargo.toml` and against the layer rule.

- Workspace: `wanjiru-types`, `wanjiru-math`
- External: none

## Open questions

- The layer table allows an L1 crate to depend only on L0, yet resampling and binarisation are the natural callers of `wanjiru-simd` (also L1). The workspace therefore lists `wanjiru-imgproc -> wanjiru-simd` as a proposed same-layer exception (ADR-011, status Proposed). It stays Proposed until R8 decides whether any kernel earns its place (at least twice as fast as the scalar code); if none does, the exception is not needed and the ADR is withdrawn.
- Calibrating the quality thresholds and the skew confidence against real documents and against recognition accuracy (see above).
- `sauvola`'s two integral images carry a border row and column, which is the 0.1 % scratch miss; fixing it is a design choice (no border, or 32-bit sums for pages under 2^24 pixels), left to R8.
