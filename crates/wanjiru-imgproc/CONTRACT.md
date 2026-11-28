# wanjiru-imgproc: contract

| | |
|---|---|
| Layer | L1 Core (may depend on L0; pure computation) |
| Status | Implemented in part (Phase 2, in progress): image buffers and EXIF orientation. The operations listed under Public API follow in this phase. |
| First working code | Phase 2 |
| Unsafe zone | no |

This file is the contract of the crate. A change to the public API, an invariant, an oracle, the budget or the dependency list changes this file in the same commit, and an ADR when the change is a decision.

## Purpose

Pure image computation under the pixel-centre convention: image buffers, colour conversion, resampling, binarisation (Sauvola with integral images), skew estimation, connected components with deterministic labelling, and morphology. Every operation reports the transform it applied so that DocIR provenance stays exact.

## Public API

Implemented so far:

- `Image<P>` over `Grey` and `Rgb` (8-bit samples, row-major, no padding): `new`, `filled`, `from_raw`, `row`, `row_mut`, `pixel`, `set_pixel`, `as_raw`, `into_raw`; sizes are checked once (both sides at least 1, at most `MAX_PIXELS` = 2^28 pixels, data length exact) and allocation is fallible (`WNJ-E1008`).
- `Orientation` (EXIF 1 to 8): `from_exif`, `exif_value`, `swaps_axes`, `inverse`, `output_size`, `map_pixel`, `affine`, `apply`.

Planned in this phase: `resample`, `to_grey`, illumination flattening, `sauvola`, `estimate_skew`, `deskew`, `label_components`, morphology, `quality`. Each geometric operation returns `(Image, Affine<A, B>)`.

## Invariants

1. Resampling maps the centre of a destination pixel to the source: `x_src = x_dst / s` in continuous coordinates, which is `(i + 0.5) / s - 0.5` for pixel indices; a constant image stays constant; integer scale factors preserve the mean to within one grey level.
2. Connected-component labels are assigned in raster order of each component's first pixel (union-find with deterministic tie-breaks).
3. Integral images use `u64`; no operation overflows for images up to 2^28 pixels.
4. No hidden global state; threads are provided by the caller.

## Oracles

What the crate is checked against, independently of its own tests:

- Golden hashes of every operation on the synthetic test set (a test directory that arrives with the operations).
- Metamorphic: four 90-degree rotations are the identity; scale-up then scale-down bounded error; skew estimate recovers a known applied rotation within 0.05 degrees.
- Cross-check against OpenCV, SciPy, scikit-image and Pillow, with vectors from tools/oracles (offline, tolerance stated per operation). `Orientation` is checked against Pillow's `ImageOps.exif_transpose` on all eight values, and by property: every orientation's inverse undoes it pixel for pixel, and `affine` carries pixel centres exactly where `apply` puts the pixels.

## Budget

- Entries per operation in `docs/budgets.md`: milliseconds per megapixel and bytes of scratch memory per megapixel.

## Unsafe policy

`#![forbid(unsafe_code)]`. Fast paths come from `wanjiru-simd`.

## Allowed dependencies

Checked by `cargo xtask check-contracts` against `Cargo.toml` and against the layer rule.

- Workspace: `wanjiru-types`, `wanjiru-math`
- External: none

## Open questions

- The layer table allows an L1 crate to depend only on L0, yet resampling and binarisation are the natural callers of `wanjiru-simd` (also L1). The workspace therefore lists `wanjiru-imgproc -> wanjiru-simd` as a proposed same-layer exception (ADR-011, status Proposed). Decide before Phase 2 starts: accept the exception, or move the kernel trait into L0.
