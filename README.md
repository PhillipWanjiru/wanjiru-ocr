# Wanjiru System

A local-first OCR engine in Rust, built around a quality contract: every claim about accuracy, calibration and
latency is a test that can fail. First target: business paper, meaning invoices, receipts and identity documents
with a machine-readable zone. The name is a dedication ([DEDICATION.md](DEDICATION.md)).

> **Status: Phase 2 of 10 (see the page), in progress. There is no OCR yet.** The repository holds the structure
> later phases stand on, the harness that will judge them, the decoders that turn a file into a page image (PNG, JPEG
> and TIFF, checked against their reference libraries), the image operations that clean the page (grey, resize,
> blur, binarise, illumination, morphology, components, rotation, skew, quality, checked bit for bit against Pillow,
> SciPy, OpenCV and scikit-image) and the ingest pipeline that joins them (`wanjiru ingest FILE`: a file in, an upright,
> flat, quality-scored page out). The PDF reader, the sandboxed worker, WebP and fuzzing are next
> (`crates/*/CONTRACT.md` say what lands when). The evaluation fixtures are fictional.

## What exists

- **Workspace:** 25 crates in six layers, each with a `CONTRACT.md`. Nine have code (`types`, `math`, `docir`,
  `eval`, `cli`, `imgproc`, `codecs`, `engine`, and the `wanjiru` facade); sixteen are contracts waiting for their
  phase.
- **DocIR v0** (`wanjiru-docir`): the format every stage reads and writes. JSON Schema, strict parser, RFC 8785
  canonical JSON with a stable SHA-256, geometry in source pixels with invertible transform chains (ADR-004).
- **`wanjiru eval`** (`wanjiru-eval`): exact and bootstrap-t intervals resampled by document, three-valued verdicts
  (pass, fail, inconclusive), a sample-size planner, independent validators for amounts, ISO dates, IBANs and ICAO
  machine-readable zones. Three draft quality contracts in `eval/contracts/`.
- **`cargo xtask check`:** the architecture rules below, as checks that fail the build.
- **Decoders** (`wanjiru-codecs`): PNG, JPEG and TIFF in safe Rust, with limits on pixels, memory, frames, expansion
  and time metered inside every decode. Each is checked against ground truth from an independent writer, against
  libpng, libjpeg-turbo and libtiff through Pillow, OpenCV and ImageMagick, against hostile files, and against
  planted faults (63, 737 and 1,218) that the tests must notice.
- **Image operations** (`wanjiru-imgproc`): the operations of the page chain, bit-exact on every platform (integer
  arithmetic or IEEE basics only), with 884 vectors from independent implementations, a corpus of 163 pages of real
  glyphs with known skew angles and degradations, and budgets set before measurement: the chain on an A4 page at
  200 dpi takes 37 ms against 70. Skew is measured within 0.02 degrees on rendered pages; nothing is claimed yet for
  real scans (`crates/wanjiru-imgproc/CONTRACT.md`).
- **Ingest** (`wanjiru-engine`, `wanjiru ingest`): decode, grey, upright by EXIF, flatten uneven light, find and undo
  skew, score the quality, in one pass over the page, with the map from the file's pixels to the page's kept as one
  affine step (so a box found on the page maps back to the file) and a JSON report that can carry the SHA-256 of every
  intermediate image. 52 of those hashes are compared with Pillow, 16 deliberately planted faults are caught by the
  tests, and an A4 page at 200 dpi takes 60 to 95 ms against a budget of 140 (rendered text; nothing is claimed yet
  for photographs or noisy scans).
- **Independent oracles** (`tools/oracles`): Python and Node re-implementations that generate the committed golden
  vectors and the image corpora, and a mutation check (17 planted faults in the harness, all caught).

## Quick start

Rust 1.97.0 is pinned in `rust-toolchain.toml`. There are no outside crates, so the build needs no network beyond
the toolchain.

```sh
rustup toolchain install        # the pinned toolchain
cargo test --workspace          # unit, golden-vector, transcript and robustness tests
cargo xtask check               # layers, contracts, unsafe, determinism, licences
cargo run --release -p wanjiru-cli -- eval \
  --contract eval/contracts/invoice-fields-v1.yaml \
  --truth eval/fixtures/synthetic-v0/truth.jsonl \
  --pred eval/fixtures/synthetic-v0/predictions.jsonl \
  --baseline eval/fixtures/synthetic-v0/baseline.jsonl
echo $?                         # 3 = inconclusive: 120 documents cannot prove a 99.9 % promise
cargo run --release -p wanjiru-cli -- ingest \
  crates/wanjiru-codecs/tests/corpora/glyphs/skew-invoice-p2.60.png --page /tmp/page.png
                                # turns the page back by the 2.6 degrees it was drawn with and says what it did
```

`wanjiru help` lists the commands and `wanjiru errors` the error codes (`docs/errors.md`).

## Architecture

Dependencies point down only (`cargo xtask check-layers`; ADR-011 lists the exceptions).

| Layer | Crates (prefix `wanjiru-`) | Role |
|---|---|---|
| L5 Surfaces | `wanjiru` (facade), `cli`, `ffi`, `worker`, `server`, `py` | public API, C ABI, sandboxed decode worker, HTTP, Python |
| L4 Orchestration | `engine`, `emit`, `eval` | pipeline, output formats, evaluation |
| L3 Domain | `detect`, `recognize`, `decode`, `fields`, `layout`, `calibrate` | find, read, decode, extract fields, calibrate confidence |
| L2 I/O and runtime | `codecs`, `pdf`, `barcode`, `runtime`, `models` | parsers of untrusted input, model runtime and packages |
| L1 Core | `docir`, `simd`, `imgproc` | document IR, SIMD kernels, image processing |
| L0 Foundations | `types`, `math` | typed geometry, error codes, deterministic maths |

## Rules and what enforces them

| Rule | Enforced by |
|---|---|
| Lower layers only; each contract agrees with its manifest | `cargo xtask check-layers`, `check-contracts` |
| `unsafe` only in six crates, each block with a `SAFETY:` comment (ADR-007) | `cargo xtask check-unsafe` |
| The deterministic subset (`math`, `docir`, `eval`) is bit-identical across platforms: no platform libm, no hash-seeded containers, no clocks (ADR-005) | `cargo xtask check-determinism`, golden vectors, oracles |
| Only allowed licences in the dependency graph | `cargo xtask licences`, `cargo deny` in CI |
| Untrusted bytes are decoded in a separate process, with a fuzz target per parser (ADR-002, `SECURITY.md`) | from Phase 2 |
| No telemetry; recognition makes no network call (ADR-008) | contracts name every dependency |
| A performance budget is written before it is measured, and a miss stays a miss | `docs/budgets.md` |

Decisions are in `docs/adr/` (seven accepted, five proposed). What the checks themselves were tested against is in
`docs/lab/`.

## Known gaps

- No OCR, no models, no real documents. Nothing here is a claim about accuracy. The decoders have not met a file from
  a scanner or a phone.
- One budget is missed: parsing, validating and canonicalising a 1 MB DocIR document takes 23.6 ms against a 20 ms
  target (`docs/budgets.md`). Timings come from shared machines, not a reference machine.
- The tests have run on x86-64 Linux only.
- CI (`.github/workflows`) was written without access to GitHub. Treat its first runs as unverified: `cargo deny`
  and `cargo audit` have never run, and the actions are pinned by major version, not by hash.
- The ADRs cite a design blueprint that is not in this repository.
- Open decisions for the owner, the licence among them: [docs/open-inputs.md](docs/open-inputs.md).

## Licence

Apache-2.0 ([LICENSE](LICENSE), [NOTICE](NOTICE)). Models and datasets keep their own licences (ADR-009, proposed).
