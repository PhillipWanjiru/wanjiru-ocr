# wanjiru-codecs: contract

| | |
|---|---|
| Layer | L2 I/O and runtime (may depend on L0 to L1 and `-sys` crates; parsers and FFI wrappers, sandbox first) |
| Status | Implemented in part (Phase 2, in progress): resource limits, format sniffing, DEFLATE and zlib, EXIF, PNG, JPEG, TIFF. WebP follows in this phase. |
| First working code | Phase 2 |
| Unsafe zone | yes |

This file is the contract of the crate. A change to the public API, an invariant, an oracle, the budget or the dependency list changes this file in the same commit, and an ADR when the change is a decision.

## Purpose

Turn untrusted bytes into pixel buffers with metadata: JPEG, PNG, TIFF, WebP and others through vetted decoders, EXIF orientation, ICC profile handling, and hard resource limits (pixels, bytes, frames, decompression ratio). This is the first parser an attacker reaches, so it runs inside the worker process (`wanjiru-worker`) and is fuzzed from day one.

## Public API

Described in the crate documentation; the list is the contract.

- `decode(bytes, &Limits) -> Result<Decoded>` and `decode_frame(bytes, &Limits, frame)`; `probe(bytes, &Limits) -> Result<Info>` reads the header only.
- Formats decoded so far: PNG (all colour types and depths, Adam7, APNG default image) and JPEG (baseline, extended sequential and progressive, Huffman-coded, 8-bit, grey or three components, any whole-number sampling ratio, restart intervals). Arithmetic-coded, lossless, hierarchical, 12-bit and JPEG-LS files, JPEG with a height set by a DNL marker, and JPEG with two, four or five components (CMYK and YCCK arrive with the PDF reader, later in this phase) fail with `WNJ-E2003`. TIFF: classic files in either byte order, any number of frames (one per directory), strips or tiles, chunky or planar; no compression, PackBits, LZW, Deflate, CCITT run-length, Group 3 and Group 4, and JPEG; 1, 2, 4, 8 and 16-bit whole-number samples as grey (either polarity), palette or RGB, with alpha; the horizontal predictor. BigTIFF, signed, floating-point or other sample sizes, CMYK, Lab, raw camera data, YCbCr without JPEG, JPEG with extra samples, planes or old-style data, JPEG 2000, LZMA, Zstandard, WebP and JBIG compression, the floating-point predictor, the uncompressed mode of CCITT and LZW in its old bit order also fail with `WNJ-E2003`; a frame past the last fails with `WNJ-E2012`. Formats that are recognised and not decoded fail with `WNJ-E2002`.
- `Decoded { pixels, format, orientation, icc, density, frame, frames, warnings }`, with `Pixels::{Grey, Rgb}` of 8-bit samples; `Info { format, width, height, frames }`; `Warning { code, message }` with stable codes such as `png.missing-iend`, `jpeg.missing-eoi`, `tiff.damaged-chain` and `exif.unreadable`.
- `Limits { max_pixels, max_memory, max_frames, max_ratio, ratio_free_bytes, max_structure, deadline }` with conservative defaults (`Limits::default()`: 67 megapixels, 1 GiB, 256 frames, ratio 65,536 above 32 MiB, 2^20 structures, no deadline) and `Limits::small()` for tests; `Budget`, the meter every decoder asks before it allocates.
- `sniff(bytes) -> Format` (`Png`, `Jpeg`, `Tiff`, `WebP`, `Pdf`, `Gif`, `Bmp`, `Jpeg2000`, `Heif`, `Unknown`), never trusting file extensions.
- `inflate::{zlib, deflate}`: DEFLATE and zlib decompression with a caller-chosen output bound and error code, shared with the TIFF decoder and the PDF reader.
- `embedded::{jpeg, jpeg_info, fax, Fax, FaxPage}`: the JPEG and CCITT streams of a PDF image, which the PDF reader decodes here because a PDF names the size, the colour space and the fax parameters (`/K`, `/Columns`, `/Rows`, `/EndOfLine`, `/EncodedByteAlign`, `/BlackIs1`) itself. `fax` is the one decoder that returns a partial result: damage after the first rows is reported in `FaxPage::stopped` and the other rows are white; only the limits of the caller make the call fail.
- `exif::{parse, Exif, Density}`: orientation and resolution from EXIF; `checksum::{crc32, crc32_update, adler32}`.
- `write::png(&Image<P>, Orientation) -> Vec<u8>`: the one encoder. It writes an uncompressed PNG (stored DEFLATE blocks, filter type 0, 8-bit grey or RGB, the orientation in an `eXIf` chunk when it is not `Normal`), so that a page can be looked at, kept and read back by any PNG reader.

## Invariants

1. No decoder allocates before the declared dimensions have been checked against `Limits`; every later allocation is reserved through the `Budget` first, so a file cannot allocate its way past `max_memory`.
2. A decode either returns a complete image or an error with a stable `WNJ-E2xxx` code (`WNJ-E1008` for an image buffer that cannot be built); there are no partial results. Damage that leaves the pixels whole (a bad checksum in an ancillary chunk, unreadable EXIF or ICC data, a missing end marker) is a `Warning`, never silence.
3. Decoders report the orientation the file states and never apply it. The pipeline applies it once (`Orientation::apply`) and records it in the transform chain.
4. Output is a pure function of the input bytes and the limits (the deadline is the one input that depends on time, and it only ever turns a result into `WNJ-E2011`).
5. Output is 8-bit grey or 8-bit RGB. Bilevel and 2 or 4-bit samples are scaled to the full range; 16-bit samples are rounded (`(v * 255 + 32767) / 65535`); transparency is composited over white (`(c * a + 255 * (255 - a) + 127) / 255`); palettes are expanded, and a palette whose colours are all grey gives grey. JPEG samples are the ones libjpeg-turbo prints: the accurate integer inverse DCT, triangle ("fancy") chroma up-sampling for 2:1 ratios (across, down or both; other ratios repeat samples), and the fixed-point YCbCr conversion, so every other decoder's output can be compared with ours byte for byte. Colour profiles are recorded, not applied. TIFF follows the same rules for alpha (colours are taken as already multiplied when `ExtraSamples` says so) and for 16-bit samples; a palette whose entries are all below 256 is read as 8-bit values, as libtiff reads it, with the warning `tiff.palette-8-bit`; a frame is a directory of the chain, and a damaged link after the frame asked for is a warning on it (`tiff.damaged-chain`).
6. The DEFLATE decoder accepts exactly the streams zlib accepts and produces the same bytes (a stream that expands past the caller's bound fails with the code the caller named).
7. No input makes a decoder panic or run past its deadline by more than one row or block.
8. `write::png` is a function of the samples and the orientation alone, and what it writes decodes with this crate's decoder to the same samples and orientation (sizes from 1 x 1 to 1 x 70,000, which needs three stored blocks; grey and RGB; all eight orientations).

## Oracles

What the crate is checked against, independently of its own tests:

- DEFLATE and zlib against Python's zlib (the C library) on 1,200 real and structured-random streams and 8,192 damaged copies of them: `tests/corpora/deflate`, built by tools/oracles/make_deflate_corpus.py. Every verdict, every output hash and every byte count must agree.
- PNG against ground truth that no decoder produced: tools/oracles/make_png_corpus.py builds 210 files from known samples with its own encoder (all colour types and depths, all five filters, Adam7, split IDAT, ancillary chunks) and computes the expected pixels with numpy; Pillow confirms the files decode to the same samples, ImageMagick's composited output is within one level, and libpng (through OpenCV) agrees on which pixels a colour key makes transparent (`tests/corpora/png`).
- JPEG against ground truth that no decoder produced: tools/oracles/make_jpeg_corpus.py builds 442 files with its own encoder (tools/oracles/jpegw.py: every sampling ratio, sequential and progressive scans with every kind of refinement, restart intervals, odd tables and markers, EXIF, ICC, JFIF and Adobe segments) and computes the samples with its own model of libjpeg-turbo from the coefficients it wrote; Pillow (libjpeg-turbo 3.1.4.1) and OpenCV decode them to the same samples (436 of 441 and 435 of 440 files; the five that differ in each are progressive files cut short, where libjpeg smooths the blocks that lack precision and this decoder keeps them as the scans left them), and ImageMagick with block smoothing switched off does so on all 437 files it opens. The same coefficients sent as one scan, as separate scans and as several progressive scripts must give one picture (`tests/corpora/jpeg`).
- TIFF against ground truth that no decoder produced: tools/oracles/make_tiff_corpus.py builds 699 files with 729 frames with its own writer (tools/oracles/tiffw.py and ccitt_enc.py: both byte orders, strips and tiles, chunky and planar, its own PackBits, LZW and CCITT encoders, Deflate from zlib, JPEG pieces from tools/oracles/jpegw.py, palettes, alpha, predictors, orientation, resolution, ICC, broken chains) and computes the expected pixels from its own model of the format (tools/oracles/tiff_model.py). libtiff confirms them through Pillow 12.3.0 (libtiff 4.7.1) and ImageMagick 6.9.12 (libtiff 4.5.1), and so does tifffile: over the 729 frames, Pillow returns exactly the expected samples on 627 (16 differ as the cases declare, 86 cannot be compared), ImageMagick on 679 (1 differs and 12 refuse as declared, 34 cannot be compared, 3 are skipped), and tifffile on 325 (1 differs as declared; it has no decoder here for LZW, CCITT or JPEG data). A second corpus of 236 files with 249 frames was written by libtiff itself, through ImageMagick and Pillow, and the decoder returns the pixels that they read back (`tests/corpora/tiff`, `tests/corpora/tiff-foreign`).
- `tests/corpora/evil`: 789 hostile files with the outcome the format specification demands, written by tools/oracles/make_evil_corpus.py (decompression bombs, lying headers, truncation, bad checksums, impossible palettes and Huffman tables, unknown critical chunks, structure floods, scan and marker floods; for TIFF, broken chains and directories, every photometric value, the edges of the grammar of every compression, and limits on tiles, memory and expansion met to the byte); every one must fail with its code, or decode with its warning, inside its limits.
- Damage fuzzing: every valid PNG is truncated at every byte and damaged thousands of ways with its checksums repaired, six JPEG files (sequential, progressive with refinement, restart intervals, long codes) and nineteen TIFF files (every scheme, tiles, planes, palettes, alpha, several frames, a broken chain) are cut at every byte and have every byte flipped three ways, the directories of 600 small TIFF files are rewritten in 28,800 ways, and 4,000 random strings follow a valid TIFF header; the decoder must answer with a picture or a code, within three to five seconds, never a panic.
- Planted faults: tools/oracles/mutate.py with the lists in tools/oracles/faults (63 in the PNG decoder, 737 in the JPEG decoder, 1,218 in the TIFF decoder); every behaviour-changing fault must be caught by the tests above, and a fault that cannot change behaviour is declared equivalent in the list, with its reason. The runner edits sources in place, so a campaign runs on a scratch copy of the tree.
- The page corpora of `wanjiru-imgproc` live here, because the pages are PNG files that this crate's decoder reads first: `tests/corpora/glyphs` (163 pages of real glyphs, drawn by `tools/oracles/make_glyph_corpus.py` and checked by its `--check` against a manifest of sizes and SHA-256) and `tests/imgproc_corpus.rs` (twelve tests: skew, quality, illumination, and a digest of every measurement of every page compared on every platform). The contract of `wanjiru-imgproc` says what they show and do not show.
- Planned in this phase: cargo-fuzz targets per format.

## Budget

- Entries in docs/budgets.md: decode time and peak memory per format at 12 megapixels; the memory limit is enforced by `Budget` inside the decoder and again by the worker process, not assumed.
- `examples/imgproc_budgets.rs` measures `B-imgproc-01` to `B-imgproc-15` (the image operations of `wanjiru-imgproc`; the example is here because it reads the corpus page through this crate's PNG decoder).

## Unsafe policy

Unsafe zone, limited to the `-sys` wrappers and their safe façades. `#![deny(unsafe_code)]` at the root, `#[allow(unsafe_code)]` per module, SAFETY comments mandatory. Every `unsafe` block, `unsafe impl` and `unsafe` attribute has a `// SAFETY:` comment directly above it that says why it is sound; every `unsafe fn` and `unsafe trait` has a `# Safety` section in its documentation that says what the caller must guarantee. `cargo xtask check-unsafe` enforces both, and `unsafe` outside the six unsafe zones (`wanjiru-simd`, `wanjiru-runtime`, `wanjiru-codecs`, `wanjiru-pdf`, `wanjiru-ffi`, `wanjiru-worker`) is refused (ADR-007). The decoders written so far contain no `unsafe`; the zone stays open for the SIMD-free fast paths and the sandbox glue that may need it.

## Allowed dependencies

Checked by `cargo xtask check-contracts` against `Cargo.toml` and against the layer rule.

- Workspace: `wanjiru-types`, `wanjiru-imgproc`, `wanjiru-math` (tests only: SHA-256 of decoded pixels)
- External: none

The decoders are written in this crate, in safe Rust, because crates.io is unreachable from the build environment and a parser of untrusted bytes is better owned than imported; the oracles above check them against the reference libraries.
