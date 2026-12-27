# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). The project follows semantic versioning
once it has a release; until then every `0.x` version may change anything.

## [Unreleased]

### Added (Phase 2, in progress: see the page)

- `wanjiru-imgproc`: the image buffer (`Image`, 8-bit grey and RGB, checked sizes), EXIF orientation with its
  eight transforms, applied once and recorded in the transform chain, and the operations of the page chain, all
  bit-exact on every platform: colour to grey, resizing (Pillow's fixed-point filters), Gaussian and box blur,
  erosion, dilation, opening and closing, Otsu and Sauvola binarisation, illumination flattening, connected
  components with deterministic labels, the exact distance transform, rotation by any angle, skew estimation (within
  0.02 degrees on the 50 rendered pages of text, against a goal of 0.05) and page-quality measures with flags.
- `wanjiru-math`: sine, cosine and arctangent (`trig`) without the platform's maths library, within 1 ulp of a
  90-digit reference.
- `wanjiru-codecs`: format sniffing, decoding limits (pixels, memory, frames, expansion ratio, structure, time) in
  one `Budget` that every allocation goes through, an EXIF reader, CRC-32 and Adler-32, a DEFLATE/zlib inflater
  that accepts and rejects exactly what zlib does, and a PNG decoder (all colour types and depths, Adam7,
  transparency, palettes, ICC and density, APNG default image, stable warnings for damaged ancillary data), and a
  JPEG decoder (baseline, extended sequential and progressive, Huffman-coded, 8-bit grey and three-component,
  every whole-number sampling ratio, restart intervals, EXIF orientation and density, ICC profiles, JFIF and Adobe
  colour rules) whose output equals libjpeg-turbo's sample for sample, with stable `jpeg.*` warnings for files
  that are damaged but whole (a missing end marker, stray or trailing data, a progression that never completes),
  and a TIFF decoder (classic files in either byte order, any number of frames, strips or tiles, chunky or planar;
  no compression, PackBits, LZW, Deflate, CCITT run-length, Group 3 and Group 4, and JPEG; 1 to 16-bit grey, palette
  and RGB, with alpha; the horizontal predictor) that follows the PNG rules for pixels and has stable `tiff.*`
  warnings for files that are damaged but whole (a broken chain of directories, unreadable orientation, resolution
  or ICC data, ignored extra samples, 8-bit palettes), and the embedded-stream decoders for the PDF reader: JPEG, and
  CCITT fax with every PDF parameter (Group 3 with or without end-of-line codes, Group 4, byte alignment, `/BlackIs1`),
  which returns the rows it could read from damaged data.
- Error codes `WNJ-E1008`, `E1009` and `E2001` to `E2014` (`docs/errors.md`); `E2013` is an encrypted PDF and `E2014` a PDF
  page drawn with text or vector graphics, which this build does not render.
- Independent oracles and corpora: DEFLATE against Python's zlib on 1,200 streams and 8,192 damaged copies; PNG
  against ground truth no decoder produced (210 files) with Pillow, libpng (through OpenCV) and ImageMagick as
  witnesses; JPEG against ground truth from its own encoder and a model of libjpeg-turbo (442 files) with
  Pillow, OpenCV and ImageMagick as witnesses; TIFF against ground truth from its own writer and a model of the
  format (699 files, 729 frames) with libtiff, through Pillow and ImageMagick, and tifffile as witnesses, and 236
  files written by libtiff itself; 789 hostile files (581 of them TIFF); damage fuzzing of every valid PNG, of six
  JPEG files and of nineteen TIFF files, and 28,800 damaged TIFF directories.
- Oracles for the image operations (`tools/oracles/make_imgproc_vectors.py`): 884 committed vectors whose expected
  bytes come from Pillow, NumPy and brute-force definitions and are confirmed by SciPy, OpenCV and scikit-image,
  compared bit for bit; a corpus of 163 pages of real glyphs (Liberation, DejaVu, Carlito, drawn by FreeType, turned
  by known angles by rotating the outlines, degraded in known ways) with its manifest and `--check`; and
  platform-independence goldens (one digest per measurement of every page, and a line per result of every
  operation on synthetic pages). The rotation's fast loop is tested against its definition on 2,000 random cases.
- The image-operation budgets of `docs/budgets.md`, set before the operations existed, are measured
  (`cargo run --release -p wanjiru-codecs --example imgproc_budgets`): every time target is met, the page chain
  takes 37 ms against 70. The first measurement missed on rotation (36 ms per megapixel against 7); the rewrite that
  fixed it gives the same bytes and is told in full there.
- `tools/oracles/mutate.py` and planted faults in the decoders (63 in PNG, 737 in JPEG, 1,218 in TIFF), all caught
  by the tests or proven unable to change behaviour (`docs/lab`).
- `wanjiru-engine`, `ingest`: from the bytes of a PNG, JPEG or TIFF file to a page the recogniser can read, and the map
  from the file's pixels to the page's. One frame is decoded, made grey, turned upright by its EXIF orientation,
  reduced if a pixel limit was asked, assessed, flattened if the lighting is uneven, measured for skew on a reduced
  copy, turned back if the skew is believed and worth correcting (at least 0.1 degree, confidence at least 0.3), and
  assessed again if anything changed it. The result carries the page, the transform chain from `Source` to `Page` (one
  affine step that holds the orientation, the reduction and the turn), and a report in canonical JSON
  (`wanjiru.ingest/0`) that can also hold the SHA-256 of every intermediate image. Options that mean nothing are
  `WNJ-E1009`; the deadline is checked between steps (`WNJ-E2011`). It is re-exported by the facade (`wanjiru::ingest`).
- `wanjiru ingest FILE` (`wanjiru-cli`): the pipeline on the command line. `--page` writes the page as a PNG,
  `--report` the JSON report, `--stages` adds the stage hashes; it refuses to overwrite the file it reads and reads at
  most 1 GiB of it. Exit status 0, or 2 with the error code.
- `wanjiru-codecs`, `write::png`: an uncompressed PNG writer (grey and RGB, the orientation in an `eXIf` chunk) so that
  a page can be looked at; it reads back through the decoder in every size and orientation tested, and its bytes for a
  fixed image equal those of an independent Python writer (`tools/oracles/write_png_stored.py`).
- Oracles for ingest: golden hashes of every intermediate image of 29 inputs; 52 of those hashes compared with Pillow
  (`tools/oracles/check_ingest_hashes.py`; it also found that Pillow 12.3.0 garbles non-square TIFFs whose orientation
  is 5 to 8, so it reads their strips directly); the 53 skewed pages of the glyph corpus turned back to within 0.05
  degree; a marked point carried through all eight orientations with a turn; and 16 planted faults in the pipeline
  (`tools/oracles/faults/engine-ingest.json`), all caught after one missing test (the warning for a skew at the edge of
  the search) was added.
- The ingest budgets of `docs/budgets.md`, set before the pipeline was written, are measured
  (`tools/oracles/make_ingest_inputs.py`, `cargo run --release -p wanjiru-engine --example ingest_budgets`): an A4 page
  at 200 dpi takes 60 to 95 ms against 140, the same page lit unevenly and flattened 83 ms against 190, a 12-megapixel
  photograph 247 ms against 450, and the scratch memory is 3.5 bytes per pixel against 8.
- ADR-012 (in-house safe decoders checked against reference decoders), proposed.

### Fixed

- The `nightly` workflow's mutation job failed on all 23 scheduled runs since 2026-11-07: its script read cargo's
  text and the workflow turns on coloured output. The script now asks for no colour and strips escape codes
  (`docs/lab/2026-11-29.md`, 3).
- A let chain in `wanjiru-codecs` needed Rust 1.88; the declared minimum is 1.85. The informational `ci` job for
  the minimum version had caught it (`docs/lab/2026-11-29.md`, 4).

### Added (Phase 1, the foundation)

- A workspace of 25 crates in six layers, each with a `CONTRACT.md` (`crates/*`). Five have code:
  `wanjiru-types`, `wanjiru-math`, `wanjiru-docir`, `wanjiru-eval`, `wanjiru-cli`.
- `wanjiru-types`: geometry in typed coordinate frames, units and the pixel-centre convention, the error taxonomy
  (`WNJ-E<layer><number>`) and the registry from which `docs/errors.md` is generated.
- `wanjiru-math`: Myers edit distance, exact binomial and Clopper-Pearson intervals, summation in a fixed order,
  xoshiro256** seeded by SplitMix64, SHA-256 and `exp` without the platform's maths library.
- `wanjiru-docir`: DocIR v0 with its JSON Schema, a strict JSON parser, canonical JSON (RFC 8785) and transform
  chains between frames.
- `wanjiru-eval` and the `wanjiru eval` command: selective accuracy and coverage, character error rate,
  bootstrap-t intervals by document, three-valued verdicts, a sampling-size planner, and independent validators for
  amounts, ISO dates, IBANs and ICAO machine-readable zones.
- `wanjiru docir check|canon`, `wanjiru errors`, `wanjiru version`.
- Three draft quality contracts (`eval/contracts`) for invoices, receipts and identity documents, and 300
  fictional synthetic documents with four transcripts of runs.
- `cargo xtask check`: layers, contracts against manifests, unsafe policy, determinism and licences.
- Independent oracles (Python, Node) and committed golden vectors; a mutation check with 17 planted faults.
- ADRs 001 to 011 (seven accepted, four proposed); registries for licences, datasets, models and fonts; the datasheet
  and manifest of the planned golden set; `docs/budgets.md` with eight measured entries; `docs/lab` notes.
- Discovery research plan, interview guide, consent-form template and competitive-audit protocol; personas,
  jobs, journey map and success metrics written as hypotheses (`design/`).
- Continuous-integration workflows (`ci`, `security`, `nightly`) and a Dependabot configuration. (First run on
  GitHub: 2026-11-06; see Fixed.)
- Placeholder folders for later phases (`apps/`, `training/`, `models/`, `include/`, `tests/`, `fuzz/`, `benches/`,
  `examples/`, `packaging/`), each saying what will live there and why it is empty.
- `docs/open-inputs.md`: the owner's open questions, moved out of the README, which is now short and technical.

### Fixed

- The YAML reader crashed (stack overflow) on a contract with very deep nesting. It now refuses nesting deeper
  than 128, the limit of the JSON reader (`docs/lab/2026-10-29.md`, A1).

### Known problems

- The DocIR budget `B-docir-01` is missed: 23.6 ms against a target below 20 ms (`docs/budgets.md`).
- The memory budget `B-imgproc-07` (Sauvola) is missed by 0.1 %: 16.016 bytes per pixel against 16, from the border
  row and column of its two integral images (`docs/budgets.md`).
- The skew confidence and the quality thresholds of `wanjiru-imgproc` are calibrated on rendered pages only; nothing
  has been measured on a real scan or a phone photograph.
- There is no OCR, no model and no real document in the repository.
