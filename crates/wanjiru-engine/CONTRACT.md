# wanjiru-engine: contract

| | |
|---|---|
| Layer | L4 Orchestration (may depend on L0 to L3; budgets, scheduling, formats, metrics) |
| Status | Implemented in part: `ingest` (Phase 2). The recognition pipeline in Phase 3; cascade and compute-follows-ink in Phase 10. |
| First working code | Phase 2 |
| Unsafe zone | no |

This file is the contract of the crate. A change to the public API, an invariant, an oracle, the budget or the dependency list changes this file in the same commit, and an ADR when the change is a decision.

## Purpose

Run the stages in order under one time, memory and thread budget, with cooperative cancellation, and assemble the DocIR result with its provenance and its manifest (configuration, versions, hashes).

## Public API

Implemented in Phase 2, in the module `ingest` (the facade `wanjiru::ingest` re-exports it). Nothing is stable before Phase 8.

- `ingest(bytes, &IngestOptions) -> Result<Ingested>`: decode one frame of a PNG, JPEG or TIFF file; make it grey; turn it upright by the orientation the file states; reduce it to `max_page_pixels` if asked; assess its quality; flatten uneven lighting (`FlattenMode::Auto` does so only when the assessment flags `UNEVEN_ILLUMINATION`); estimate the skew on a reduced copy and turn the page back by it; assess again if anything changed the page.
- `IngestOptions { frame, limits, flatten, deskew, max_skew_degrees, min_skew_degrees, min_skew_confidence, max_page_pixels, hash_stages }`. The defaults are 15, 0.1 and 0.3 for the three skew numbers, deskewing on, flattening automatic, frame 0, no stage hashes. Options that cannot mean anything are `WNJ-E1009`.
- `Ingested`: `page()`, `into_page()`, `transform()` (the `Chain` from the frame `Source` to the frame `Page`, a single affine step), `report()`, `page_png()`, `to_json()` and `to_canonical_json()` (schema `wanjiru.ingest/0`, RFC 8785).
- `IngestReport`: format, input size, frame and frame count, stored size, orientation, resolution, colour-profile size, reduction, flattening block, analysis factor, skew estimate, turn applied, quality, page size, warnings and, with `hash_stages`, the SHA-256 of the input and of every intermediate image.

Planned. Nothing is stable until the exit check of the phase that implements it.

- `Engine::new(Config) -> Result<Engine>`, `Engine::process(Input, &Options) -> Result<Document>`.
- `Budget { deadline, max_memory, threads }`, `CancelToken`.
- `Manifest` embedded in every result.

## Invariants

1. Every result records the effective configuration, so any output can be reproduced from its own record.
2. A cancelled or over-budget run returns promptly with a stable code and releases all memory.
3. The engine owns the only thread pool; stages receive slices of the budget.
4. `ingest` is a function of the bytes and the options. The deadline is the one input that depends on time, and it only ever turns a result into `WNJ-E2011`; it is checked between steps, never inside one.
5. The chain from `Source` to `Page` maps every point of the file's pixel grid to the page it produced, with the orientation, the reduction and the turn in one affine step, so a box found on the page maps back to the file. A page that needs nothing comes back unchanged with the identity chain.
6. Corners brought in by a turn are paper (the paper level of the page, 255 after flattening), never black.
7. The quality in the report is that of the page returned: assessed at full size (its thresholds are calibrated on text height in pixels) and measured again when flattening or a turn changed the page.
8. Every failure is a typed error: `WNJ-E2001` to `WNJ-E2008` from the decoders, `WNJ-E2011` for the deadline, `WNJ-E1009` for options, `WNJ-E1008` for memory; a warning (`ingest.skew-at-limit`, and the decoders' own) never silently replaces an error.

## Oracles

What the crate is checked against, independently of its own tests:

- Golden hashes of every intermediate image of 29 inputs, and of each canonical report (`tests/ingest_golden.rs`, `tests/golden/ingest.txt`; `WANJIRU_BLESS=1` regenerates them). CI runs it on three operating systems.
- `tools/oracles/check_ingest_hashes.py` compares 52 of those hashes with Pillow, which shares no code with this crate: decode, grey conversion and orientation of the PNG, JPEG and TIFF inputs. (Pillow 12.3.0 garbles a TIFF whose orientation is 5 to 8 when the picture is not square, so the script reads TIFF samples from the strips the file's own tags name and uses Pillow only to turn them.)
- The skew of the 53 skewed pages of the glyph corpus is found within 0.05 degrees of the truth they were drawn with, and the page is turned back to within 0.06 degrees (44 turned, 9 under 0.1 degrees left alone).
- A marked point is carried through all eight orientations with a turn of 3.2 and of -6.5 degrees: the measured centre of the mark is within 0.75 pixel of where the chain says, and the inverse round-trips.
- Planted faults: `tools/oracles/faults/engine-ingest.json` holds 16 wrong changes to the pipeline (the sign of the turn, a step missing from the chain, no second assessment, black corners, flattening never done, blank pages estimated, a warning never raised, and others); `tools/oracles/mutate.py` runs the tests against each, and all 16 are caught.
- End-to-end golden outputs per determinism tier (hash comparison), from Phase 3.
- Cancellation latency test; budget-exceeded tests; thread-count invariance for tier 1 stages.

## Budget

- Entries `B-ingest-01` to `B-ingest-04` in `docs/budgets.md` (ingest of an A4 page at 200 dpi from PNG, JPEG and TIFF; with uneven lighting; scratch memory; a 12 megapixel photograph), measured by `crates/wanjiru-engine/examples/ingest_budgets.rs`.
- Latency per page by class at p50 and p95 against the quality contracts (`eval/contracts`); peak memory per page, from Phase 3.

## Unsafe policy

`#![forbid(unsafe_code)]`.

## Allowed dependencies

Checked by `cargo xtask check-contracts` against `Cargo.toml` and against the layer rule.

- Workspace: `wanjiru-types`, `wanjiru-math`, `wanjiru-docir`, `wanjiru-imgproc`, `wanjiru-codecs`, `wanjiru-pdf`, `wanjiru-barcode`, `wanjiru-runtime`, `wanjiru-models`, `wanjiru-detect`, `wanjiru-recognize`, `wanjiru-decode`, `wanjiru-fields`, `wanjiru-layout`, `wanjiru-calibrate`
- External: none
