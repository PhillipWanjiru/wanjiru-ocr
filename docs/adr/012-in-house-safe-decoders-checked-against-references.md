# ADR-012: Image and PDF decoders are written in-house in safe Rust and checked against the reference libraries

| | |
|---|---|
| Status | Proposed |
| Date | 2026-11-28 |
| Phase | 2 (decided while writing the codecs; takes effect in Phase 2) |
| Supersedes | none |
| Enforced by | `cargo xtask check` (crate dependency lists in `CONTRACT.md` must match `Cargo.toml`; `unsafe` only in the unsafe zones with `// SAFETY:` comments); the oracle corpora under `crates/wanjiru-codecs/tests/corpora` |

Becomes Accepted when the owner confirms it; the JPEG and TIFF decoders have passed their reference checks (the
Phase 2 exit check asks for both). This record was written a second time: the first was lost with the work
described in the lab note of 2026-11-28.

Evidence so far: DEFLATE and PNG passed their reference checks (lab notes of 2026-11-28 and 2026-11-29). JPEG
passed its own on 2026-12-04: 442 files whose expected samples come from an independent encoder and a model of
libjpeg-turbo, decoded sample for sample by this decoder and confirmed by Pillow, OpenCV and ImageMagick; 208 hostile
files; damage sweeps; 86 of 87 real files from this machine decoded (85 identical to Pillow's samples, one a truncated
progressive file that equals libjpeg's with block smoothing off, the CMYK one refused); and 737 planted faults caught
by the tests or shown equivalent (`docs/lab/2026-12-04.md`). An early look at the speed of the JPEG decoder (33 ms
for a 3.87-megapixel 4:2:0 page, 1.6 to 2.0 times libjpeg-turbo's) is in the same note; the budget entry waits for the
benchmark program. TIFF passed its own on 2026-12-12: 699 files whose expected pixels come from an independent writer
and a model of the format, decoded exactly and confirmed by libtiff (through Pillow and ImageMagick) and tifffile; 236
files written by libtiff itself; 581 hostile TIFF files; damage sweeps; and 1,218 planted faults caught by the tests or
shown equivalent (`docs/lab/2026-12-12.md`). The same note has an early look at its speed.

## Context

Phase 2 must turn every supported file into a page image, or into a typed error. That needs decoders for
PNG, JPEG, TIFF and WebP, and a PDF reader. The blueprint left the choice open ("vetted decoders").

- A decoder is the first code an attacker's bytes reach. It should be small enough to read, fuzz and bound,
  and it must enforce resource limits (pixels, memory, frames, ratio, time) *inside* the decode, not around
  it.
- ADR-007 sets a dependency policy: every crate needs a reason, a licence row and an audit. The build
  environment used so far cannot reach crates.io, so the workspace builds with the standard library only;
  that is also the state the CI and the owner's first build start from.
- The reference libraries (zlib, libpng, libjpeg, libtiff, pdfium or Poppler) are available as oracles
  through Python (`zlib`, Pillow, tifffile, `pdftoppm`) and as tools (`convert`, `qpdf`), so the decoders can
  be checked against them without linking them.
- The working budget for ingest is 70 ms of decoding for a 3.87-megapixel page (`docs/budgets.md`).

## Decision

1. `wanjiru-codecs` and `wanjiru-pdf` implement their formats themselves, in safe Rust, using only the
   standard library and the workspace crates below them. `unsafe` stays denied until a measurement shows a
   need, and then only in a private module with a `// SAFETY:` comment (ADR-007).
2. Every decoder is checked against the reference implementation of its format by a committed corpus whose
   expected values do not come from the decoder: zlib's verdicts for DEFLATE, ground-truth samples with
   Pillow and ImageMagick as witnesses for PNG, libjpeg (through Pillow) for JPEG, libtiff (through Pillow,
   ImageMagick and tifffile) for TIFF, Poppler or pdfium for PDF page images.
3. Every decoder takes a `Limits` and meters itself with a `Budget`: the dimensions are checked before any
   allocation, every later allocation is reserved first, expansion is bounded, and the deadline is tested
   at least once per row or block.
4. Decoding runs inside the worker process (ADR-002) when called through the engine. The library entry
   points remain usable directly, and are safe to call on untrusted bytes, because of 3.
5. Formats that are recognised but not decoded (GIF, BMP, JPEG 2000, HEIF, arithmetic-coded JPEG, lossless
   JPEG) fail with `WNJ-E2002` or `WNJ-E2003`, never with a guess.

## Consequences

- More code to own: about 3,000 lines per format. Each has a fuzz target, a corpus and a place in the
  budgets. In exchange the dependency graph stays empty and every limit is ours to enforce.
- Performance is ours to earn. Decoding is a row of entries in `docs/budgets.md`, set before the first
  measurement; where a decoder misses, the answer is an optimisation measured against the oracle corpus,
  not a swap of library.
- The oracle corpora double as the safety net for a later swap: if a vetted crate becomes acceptable, it
  must pass the same corpora to replace a decoder.
- What was only assumed: that a safe-Rust PNG, JPEG and TIFF decoder can meet the decode budget. The PNG decoder
  has been measured (lab note, Phase 2); JPEG and TIFF have had an early look (lab notes of 2026-12-04 and
  2026-12-12); the budget entries wait for the benchmark program.

## Alternatives considered

- **`-sys` bindings to libpng, libjpeg-turbo, libtiff, pdfium.** Faster to a first result and fast in
  production, but each brings a C attack surface into the process, a build dependency on the owner's
  machine, and unsafe blocks in the zone we most want to keep small. Kept as the fallback if a decoder
  cannot meet its budget.
- **Pure-Rust crates (`png`, `jpeg-decoder`, `tiff`, `image-webp`, `lopdf` and others).** The right default
  where crates.io is reachable, and reasonable to adopt later behind the same oracle corpora. Not usable
  in the current build environment, and the limit enforcement would sit around them, not inside.
- **Calling system tools (`convert`, `pdftoppm`) at run time.** Rejected: a local-first product cannot
  depend on binaries the user may not have, and a subprocess per page is slower than the budget allows.

## Triggers for revisiting

- A decoder misses its budget after one round of optimisation, and a `-sys` binding or crate would meet it.
- A fuzzing campaign finds a memory-safety bug class that the safe subset cannot have (it should not) or a
  logic bug class the oracles do not reach.
- crates.io becomes reachable in the build environment and ADR-007's audit of a candidate crate passes.
