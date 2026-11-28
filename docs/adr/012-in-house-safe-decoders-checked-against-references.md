# ADR-012: Image and PDF decoders are written in-house in safe Rust and checked against the reference libraries

| | |
|---|---|
| Status | Proposed |
| Date | 2026-11-28 |
| Phase | 2 (decided while writing the codecs; takes effect in Phase 2) |
| Supersedes | none |
| Enforced by | `cargo xtask check` (crate dependency lists in `CONTRACT.md` must match `Cargo.toml`; `unsafe` only in the unsafe zones with `// SAFETY:` comments); the oracle corpora under `crates/wanjiru-codecs/tests/corpora` |

Becomes Accepted when the owner confirms it, and when the JPEG and TIFF decoders have passed their reference
checks (Phase 2 exit check). This record was written a second time: the first was lost with the work
described in the lab note of 2026-11-28.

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
   Pillow and ImageMagick as witnesses for PNG, libjpeg (through Pillow) for JPEG, libtiff (through tifffile)
   for TIFF, Poppler or pdfium for PDF page images.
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
- What was only assumed: that a safe-Rust PNG and JPEG decoder can meet the decode budget. The PNG decoder
  has been measured (lab note, Phase 2); the others have not.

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
