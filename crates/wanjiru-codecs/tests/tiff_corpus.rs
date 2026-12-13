//! The TIFF decoder against ground truth that no decoder produced.
//!
//! Two corpora, each with a manifest of the expected kind, size, SHA-256 of the output samples,
//! orientation, ICC profile, density and warnings of every frame.
//!
//! `tests/corpora/tiff` is written by `tools/oracles/make_tiff_corpus.py` itself (`tools/oracles/tiffw.py`:
//! its own container, `PackBits`, LZW and CCITT encoders, and Deflate through zlib) from samples it chooses,
//! and the pixels a decoder must return are worked out from those samples by `tools/oracles/tiff_model.py`;
//! JPEG pieces come from `tools/oracles/jpegw.py` and its model of libjpeg-turbo. The generator's `--verify`
//! decodes every file with libtiff (Pillow and `ImageMagick`) and, where it can, with tifffile, and finds
//! exactly the manifest's pixels, apart from the files each of them cannot read and that the generator
//! lists with the reason.
//!
//! `tests/corpora/tiff-foreign` is the other direction: written by libtiff itself, through `ImageMagick`
//! and Pillow, from known samples (`tools/oracles/make_tiff_foreign.py`), so that the decoder meets what
//! real writers put in a file. Its manifest also lists the files that must be refused, with the code.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "tests report failures by panicking"
)]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use wanjiru_codecs::{Decoded, Limits, Pixels, decode, decode_frame, probe};
use wanjiru_math::digest::sha256_hex;
use wanjiru_types::codes;

/// One of the two corpora: the name of its directory under `tests/corpora`.
#[derive(Clone, Copy, Debug)]
struct Corpus(&'static str);

const MAIN: Corpus = Corpus("tiff");
const FOREIGN: Corpus = Corpus("tiff-foreign");

impl Corpus {
    fn dir(self) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/corpora")
            .join(self.0)
    }
}

/// One frame of one file, as the manifest has it.
struct Row {
    corpus: Corpus,
    name: String,
    frame: u32,
    frames: u32,
    /// `grey`, `rgb`, or `refused`: the file is one this decoder does not read, and `sha` is the code.
    kind: String,
    width: u32,
    height: u32,
    sha: String,
    orientation: u16,
    icc: Option<(usize, String)>,
    dpi: Option<(f64, f64)>,
    warnings: Vec<String>,
}

impl Row {
    fn bytes(&self) -> Vec<u8> {
        fs::read(self.corpus.dir().join(format!("{}.tif", self.name))).expect("file")
    }

    fn refused(&self) -> bool {
        self.kind == "refused"
    }

    /// Bytes of the picture the decoder returns.
    fn output_bytes(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height) * if self.kind == "rgb" { 3 } else { 1 }
    }

    fn damaged_chain(&self) -> bool {
        self.warnings.iter().any(|w| w == "tiff.damaged-chain")
    }
}

fn rows_of(corpus: Corpus) -> Vec<Row> {
    let text = fs::read_to_string(corpus.dir().join("manifest.tsv")).expect("manifest");
    text.lines()
        .map(|line| {
            let c: Vec<&str> = line.split('\t').collect();
            assert_eq!(c.len(), 11, "{line}");
            Row {
                corpus,
                name: c[0].to_owned(),
                frame: c[1].parse().unwrap(),
                frames: c[2].parse().unwrap(),
                kind: c[3].to_owned(),
                width: c[4].parse().unwrap(),
                height: c[5].parse().unwrap(),
                sha: c[6].to_owned(),
                orientation: c[7].parse().unwrap(),
                icc: (c[8] != "-").then(|| {
                    let (len, sha) = c[8].split_once(':').unwrap();
                    (len.parse().unwrap(), sha.to_owned())
                }),
                dpi: (c[9] != "-").then(|| {
                    let (x, y) = c[9].split_once(':').unwrap();
                    (x.parse().unwrap(), y.parse().unwrap())
                }),
                warnings: if c[10] == "-" {
                    Vec::new()
                } else {
                    c[10].split(',').map(str::to_owned).collect()
                },
            }
        })
        .collect()
}

/// The frames of the main corpus.
fn rows() -> Vec<Row> {
    rows_of(MAIN)
}

/// Every frame of both corpora that is meant to decode.
fn decodable() -> Vec<Row> {
    let mut all = rows_of(MAIN);
    all.extend(rows_of(FOREIGN));
    all.retain(|r| !r.refused());
    all
}

fn read(name: &str) -> Vec<u8> {
    fs::read(MAIN.dir().join(format!("{name}.tif"))).expect("file")
}

fn kind_of(decoded: &Decoded) -> &'static str {
    match decoded.pixels {
        Pixels::Grey(_) => "grey",
        Pixels::Rgb(_) => "rgb",
    }
}

/// What is wrong with a decoded frame, compared with its manifest row.
fn problems(decoded: &Decoded, row: &Row) -> Vec<String> {
    let mut problems: Vec<String> = Vec::new();
    if kind_of(decoded) != row.kind {
        problems.push(format!("kind {}, expected {}", kind_of(decoded), row.kind));
    }
    if (decoded.pixels.width(), decoded.pixels.height()) != (row.width, row.height) {
        problems.push(format!(
            "size {}x{}, expected {}x{}",
            decoded.pixels.width(),
            decoded.pixels.height(),
            row.width,
            row.height
        ));
    }
    if sha256_hex(decoded.pixels.as_raw()) != row.sha {
        problems.push("pixels differ".to_owned());
    }
    if decoded.orientation.exif_value() != row.orientation {
        problems.push(format!(
            "orientation {}, expected {}",
            decoded.orientation.exif_value(),
            row.orientation
        ));
    }
    let icc = decoded
        .icc
        .as_ref()
        .map(|p| (p.len(), sha256_hex(p)[..16].to_owned()));
    if icc != row.icc {
        problems.push(format!(
            "icc {:?}, expected {:?}",
            icc.as_ref().map(|i| i.0),
            row.icc.as_ref().map(|i| i.0)
        ));
    }
    let dpi = decoded.density.map(|d| (d.x.get(), d.y.get()));
    let same = match (dpi, row.dpi) {
        (None, None) => true,
        (Some(a), Some(b)) => (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6,
        _ => false,
    };
    if !same {
        problems.push(format!("density {dpi:?}, expected {:?}", row.dpi));
    }
    let mut warnings: Vec<String> = decoded.warnings.iter().map(|w| w.code.to_owned()).collect();
    warnings.sort();
    let mut expected = row.warnings.clone();
    expected.sort();
    if warnings != expected {
        problems.push(format!("warnings {warnings:?}, expected {expected:?}"));
    }
    if (decoded.frame, decoded.frames) != (row.frame, row.frames) {
        problems.push(format!(
            "frame {} of {}, expected {} of {}",
            decoded.frame, decoded.frames, row.frame, row.frames
        ));
    }
    problems
}

#[test]
fn every_frame_decodes_to_the_ground_truth() {
    let mut all = rows_of(MAIN);
    all.extend(rows_of(FOREIGN));
    assert!(
        all.len() >= 950,
        "the corpora are thinner than expected: {} frames",
        all.len()
    );
    let mut wrong: Vec<String> = Vec::new();
    for row in &all {
        let bytes = row.bytes();
        let tag = format!("{}/{}[{}]", row.corpus.0, row.name, row.frame);
        if row.refused() {
            // Refused with the code the manifest gives.
            match decode_frame(&bytes, &Limits::default(), 0) {
                Ok(_) => wrong.push(format!("{tag}: decoded a file that is to be refused")),
                Err(e) if e.code().to_string() != row.sha => {
                    wrong.push(format!("{tag}: {e}, expected {}", row.sha));
                }
                Err(_) => {}
            }
            continue;
        }
        let decoded = match decode_frame(&bytes, &Limits::default(), row.frame) {
            Ok(d) => d,
            Err(e) => {
                wrong.push(format!("{tag}: {e}"));
                continue;
            }
        };
        let found = problems(&decoded, row);
        if !found.is_empty() {
            wrong.push(format!("{tag}: {}", found.join("; ")));
        }
        if row.frame == 0 {
            // Without a frame number the first frame is meant.
            match decode(&bytes, &Limits::default()) {
                Ok(first) => {
                    if first.pixels != decoded.pixels || first.warnings != decoded.warnings {
                        wrong.push(format!("{tag}: decode and frame 0 differ"));
                    }
                }
                Err(e) => wrong.push(format!("{tag}: decode: {e}")),
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} frames are wrong:\n{}",
        wrong.len(),
        all.len(),
        wrong.join("\n")
    );
}

#[test]
fn the_manifests_and_the_directories_list_the_same_files() {
    for (corpus, least) in [(MAIN, 690), (FOREIGN, 200)] {
        let mut listed: Vec<String> = rows_of(corpus)
            .into_iter()
            .filter(|r| r.frame == 0)
            .map(|r| r.name)
            .collect();
        listed.sort();
        let mut on_disk: Vec<String> = fs::read_dir(corpus.dir())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter_map(|n| n.strip_suffix(".tif").map(str::to_owned))
            .collect();
        on_disk.sort();
        assert_eq!(listed, on_disk, "{}", corpus.0);
        assert!(
            listed.len() >= least,
            "{}: {} files",
            corpus.0,
            listed.len()
        );
        // Every file lists each of its frames once, in order.
        let mut seen: BTreeMap<String, Vec<u32>> = BTreeMap::new();
        for row in rows_of(corpus) {
            seen.entry(row.name.clone()).or_default().push(row.frame);
            assert!(row.frame < row.frames, "{}", row.name);
        }
        for (name, frames) in seen {
            let want: Vec<u32> = (0..u32::try_from(frames.len()).unwrap()).collect();
            assert_eq!(frames, want, "{name}");
        }
    }
}

#[test]
fn probe_reports_the_first_frame_and_the_number_of_frames() {
    for corpus in [MAIN, FOREIGN] {
        for row in rows_of(corpus).into_iter().filter(|r| r.frame == 0) {
            let bytes = row.bytes();
            let result = probe(&bytes, &Limits::default());
            if row.refused() {
                let e = result.expect_err(&row.name);
                assert_eq!(e.code().to_string(), row.sha, "{}: {e}", row.name);
                continue;
            }
            let info = result.unwrap_or_else(|e| panic!("{}: {e}", row.name));
            assert_eq!(
                (info.width, info.height, info.frames),
                (row.width, row.height, row.frames),
                "{}",
                row.name
            );
            assert_eq!(info.format, wanjiru_codecs::Format::Tiff, "{}", row.name);
        }
    }
}

#[test]
fn a_frame_past_the_last_is_refused_with_its_own_code() {
    for row in decodable().into_iter().filter(|r| r.frame == 0) {
        let bytes = row.bytes();
        for frame in [row.frames, row.frames + 1, u32::MAX] {
            let error = decode_frame(&bytes, &Limits::default(), frame)
                .expect_err(&format!("{} frame {frame}", row.name));
            if row.damaged_chain() {
                // The chain ended early because it is damaged: that is what the caller is told.
                assert!(
                    error.code() == codes::CORRUPT || error.code() == codes::TRUNCATED,
                    "{} frame {frame}: {error}",
                    row.name
                );
            } else {
                assert_eq!(
                    error.code(),
                    codes::NO_SUCH_FRAME,
                    "{} frame {frame}: {error}",
                    row.name
                );
            }
        }
    }
}

#[test]
fn a_damaged_chain_says_which_frame_is_the_last_that_can_be_reached() {
    // Three directories were written and the link after the second is bad: two frames can be reached, and
    // whichever of them is decoded, the warning names the last one (frame 1), not the frame asked for.
    let bytes = read("chain-broken-after-second");
    for frame in 0..2 {
        let decoded =
            decode_frame(&bytes, &Limits::default(), frame).expect("a frame of the chain");
        let warning = decoded
            .warnings
            .iter()
            .find(|w| w.code == "tiff.damaged-chain")
            .unwrap_or_else(|| panic!("frame {frame} has no warning for the chain"));
        assert!(
            warning
                .message
                .starts_with("the frames after frame 1 cannot be reached: "),
            "frame {frame}: {}",
            warning.message
        );
    }
}

#[test]
fn a_warning_of_the_jpeg_decoder_is_passed_on_once_however_many_pieces_give_it() {
    // Every strip and every tile of these files has a byte after its end-of-image marker, and the JPEG
    // decoder warns of it for each: the frame has the warning once.
    for name in [
        "jpeg-grey-strips-trailing-data",
        "jpeg-ycc-420-tiles-trailing-data",
    ] {
        let decoded = decode(&read(name), &Limits::default()).expect(name);
        let codes: Vec<&str> = decoded.warnings.iter().map(|w| w.code).collect();
        assert_eq!(codes, ["jpeg.trailing-data"], "{name}");
    }
}

#[test]
fn every_warning_the_decoder_can_give_is_in_the_corpus() {
    let seen: std::collections::BTreeSet<String> =
        rows().into_iter().flat_map(|r| r.warnings).collect();
    for code in [
        "tiff.unreadable-tag",
        "tiff.orientation-invalid",
        "tiff.extra-samples-ignored",
        "tiff.predictor-ignored",
        "tiff.palette-8-bit",
        "tiff.damaged-chain",
    ] {
        assert!(seen.contains(code), "no file has the warning {code}");
    }
}

#[test]
fn the_small_limits_decode_what_fits_and_refuse_the_rest_by_pixel_count() {
    let limit = Limits::small().max_pixels;
    let (mut fits, mut over) = (0_u32, 0_u32);
    for row in decodable() {
        let bytes = row.bytes();
        let pixels = u64::from(row.width) * u64::from(row.height);
        let result = decode_frame(&bytes, &Limits::small(), row.frame);
        if pixels <= limit {
            result.unwrap_or_else(|e| panic!("{}[{}]: {e}", row.name, row.frame));
            fits += 1;
        } else {
            let error = result.expect_err(&row.name);
            assert_eq!(error.code(), codes::LIMIT_PIXELS, "{}: {error}", row.name);
            over += 1;
        }
    }
    // The files that hold every run length of a fax line are the large ones.
    assert!(fits > 900 && over >= 6, "{fits} fit, {over} do not");
}

#[test]
fn a_deadline_that_has_passed_stops_the_decode_of_every_file() {
    // A deadline of zero has passed at the first check, so every file, whatever its compression or
    // layout, is refused with the deadline's code and not decoded.
    let limits = Limits {
        deadline: Some(Duration::ZERO),
        ..Limits::default()
    };
    for row in decodable() {
        let error = decode_frame(&row.bytes(), &limits, row.frame).expect_err(&row.name);
        assert_eq!(error.code(), codes::DEADLINE, "{}[{}]", row.name, row.frame);
    }
}

#[test]
fn memory_is_accounted_and_every_limit_below_the_need_is_a_clean_refusal() {
    // For each frame of the pictures up to a megabyte: find the smallest `max_memory` that lets the
    // decode through by halving, and check that every limit tried below it ended in LIMIT_MEMORY (not a
    // panic, not another code) and that the need is near the size of the picture, not a multiple of it.
    let mut worst = (0.0_f64, String::new());
    for row in decodable() {
        let out = row.output_bytes();
        if out > 1 << 20 {
            continue;
        }
        let bytes = row.bytes();
        let bound = 4 * out + 4 * bytes.len() as u64 + (64 << 10);
        let attempt = |max_memory: u64| {
            let limits = Limits {
                max_memory,
                ..Limits::default()
            };
            decode_frame(&bytes, &limits, row.frame)
        };
        assert!(
            attempt(bound).is_ok(),
            "{}[{}] needs more than {bound} bytes for a picture of {out}",
            row.name,
            row.frame
        );
        let (mut fails, mut works) = (0_u64, bound);
        assert_eq!(
            attempt(fails).unwrap_err().code(),
            codes::LIMIT_MEMORY,
            "{}",
            row.name
        );
        while works - fails > 1 {
            let mid = fails + (works - fails) / 2;
            match attempt(mid) {
                Ok(_) => works = mid,
                Err(e) => {
                    assert_eq!(e.code(), codes::LIMIT_MEMORY, "{} at {mid}: {e}", row.name);
                    fails = mid;
                }
            }
        }
        assert!(
            works >= out,
            "{}[{}]: {works} bytes cannot hold the picture of {out}",
            row.name,
            row.frame
        );
        let ratio = works as f64 / (out + bytes.len() as u64) as f64;
        if ratio > worst.0 {
            worst = (ratio, format!("{}[{}]", row.name, row.frame));
        }
    }
    println!(
        "largest need against picture plus file: {:.2} ({})",
        worst.0, worst.1
    );
}

/// Files for the damage sweeps: every compression, strips, tiles and planes, a palette, an ICC profile,
/// several frames and a broken chain.
const SWEEP: [&str; 19] = [
    "cmp-lzw-rgb-le",
    "cmp-packbits-grey-be",
    "pred-deflate-grey-8-le",
    "pred-lzw-rgb-16-be",
    "fax-g4-w65",
    "fax-g3-2d-w33",
    "fax-rle-w100",
    "fax-g3-fill-bits",
    "jpeg-grey-one-strip",
    "jpeg-ycc-420-tile-bigger-than-image",
    "tile-lzw-grey-16x16-le",
    "plane-rgb8-lzw-le",
    "pal4-colour16-lzw",
    "pal8-colour16-raw",
    "alpha-rgba-8-lzw-be",
    "quirk-directory-first-lzw",
    "meta-icc-128",
    "frames-3-mixed-be",
    "chain-broken-after-second",
];

#[test]
fn every_prefix_of_a_file_is_a_clean_error_or_the_right_picture() {
    let rows = rows();
    for name in SWEEP {
        let bytes = read(name);
        let first = rows
            .iter()
            .find(|r| r.name == name && r.frame == 0)
            .expect(name);
        for len in 0..bytes.len() {
            match decode(&bytes[..len], &Limits::small()) {
                Ok(d) => {
                    // The cut took only what the picture does not need (the later frames, bytes after
                    // the last strip): the picture is the whole one.
                    assert_eq!(
                        sha256_hex(d.pixels.as_raw()),
                        first.sha,
                        "{name} cut at {len}: decoded to another picture"
                    );
                }
                Err(e) => {
                    // Under four bytes there is not yet a signature to recognise.
                    let allowed = if len < 4 {
                        [codes::UNKNOWN_FORMAT, codes::TRUNCATED]
                    } else {
                        [codes::TRUNCATED, codes::CORRUPT]
                    };
                    assert!(allowed.contains(&e.code()), "{name} cut at {len}: {e}");
                }
            }
            // A probe of the same bytes must not panic either.
            let _ = probe(&bytes[..len], &Limits::small());
        }
    }
}

#[test]
fn damaged_files_end_in_an_error_or_a_decode_never_a_panic_or_a_hang() {
    let rows = rows();
    let started = Instant::now();
    let mut decoded = 0_u32;
    let mut refused = 0_u32;
    for name in SWEEP {
        let bytes = read(name);
        let frames = rows
            .iter()
            .filter(|r| r.name == name)
            .map(|r| r.frame)
            .max()
            .unwrap()
            + 1;
        for at in 0..bytes.len() {
            for flip in [0xFF_u8, 0x01, 0x80] {
                let mut damaged = bytes.clone();
                damaged[at] ^= flip;
                for frame in 0..frames {
                    let one = Instant::now();
                    match decode_frame(&damaged, &Limits::small(), frame) {
                        Ok(d) => {
                            decoded += 1;
                            assert_eq!(
                                d.pixels.as_raw().len(),
                                d.pixels.width() as usize
                                    * d.pixels.height() as usize
                                    * d.pixels.channels(),
                                "{name} byte {at} ^ {flip:#x}"
                            );
                        }
                        Err(_) => refused += 1,
                    }
                    assert!(
                        one.elapsed() < Duration::from_secs(5),
                        "{name} byte {at} ^ {flip:#x} took {:?}",
                        one.elapsed()
                    );
                }
            }
        }
    }
    assert!(
        decoded > 0 && refused > 0,
        "{decoded} decoded, {refused} refused"
    );
    assert!(
        started.elapsed() < Duration::from_secs(120),
        "the sweep took {:?}",
        started.elapsed()
    );
}

#[test]
fn one_picture_stored_in_every_way_decodes_to_one_picture() {
    // `same-<picture>-<how>` files hold the same samples as strips of any height, tiles, planes, with
    // each compression, with and without the predictor, in both byte orders. The manifest gives each a
    // digest, worked out from the samples; here they must all be one, and so must what is decoded.
    let mut groups: BTreeMap<String, Vec<Row>> = BTreeMap::new();
    for row in rows() {
        if let Some(rest) = row.name.strip_prefix("same-") {
            let picture = rest.split('-').next().unwrap().to_owned();
            groups.entry(picture).or_default().push(row);
        }
    }
    let labels: Vec<&str> = groups.keys().map(String::as_str).collect();
    assert_eq!(
        labels,
        ["bilevel", "grey16", "grey8", "rgb16", "rgb8", "rgba8"]
    );
    for (picture, members) in &groups {
        // Twelve ways for every picture; the others only where the samples allow them (a predictor
        // needs whole bytes, planes need more than one sample).
        assert!(members.len() >= 12, "{picture}: {} files", members.len());
        let want = &members[0].sha;
        for row in members {
            assert_eq!(&row.sha, want, "{} in the manifest", row.name);
            let d = decode(&read(&row.name), &Limits::default()).unwrap();
            assert_eq!(&sha256_hex(d.pixels.as_raw()), want, "{}", row.name);
        }
    }
}

/// A little-endian TIFF of 8 x 8 grey (raw, one strip of 64 bytes at offset 8) with an ICC profile of
/// `icc` bytes at the end of the file.
fn with_icc(icc: usize) -> Vec<u8> {
    const SHORT: u16 = 3;
    const LONG: u16 = 4;
    const UNDEFINED: u16 = 7;
    let entries: [(u16, u16, u32, u32); 10] = [
        (256, SHORT, 1, 8),
        (257, SHORT, 1, 8),
        (258, SHORT, 1, 8),
        (259, SHORT, 1, 1),
        (262, SHORT, 1, 1),
        (273, LONG, 1, 8),
        (277, SHORT, 1, 1),
        (278, SHORT, 1, 8),
        (279, LONG, 1, 64),
        (
            34675,
            UNDEFINED,
            u32::try_from(icc).unwrap(),
            72 + 2 + 10 * 12 + 4,
        ),
    ];
    let mut out = b"II*\0".to_vec();
    out.extend_from_slice(&72_u32.to_le_bytes());
    out.extend(0..64_u8);
    out.extend_from_slice(&10_u16.to_le_bytes());
    for (tag, kind, count, value) in entries {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend((0..icc).map(|i| u8::try_from(i % 251).unwrap()));
    out
}

#[test]
fn an_icc_profile_is_kept_up_to_eight_mebibytes_and_dropped_with_a_warning_beyond() {
    const LIMIT: usize = 8 << 20;
    let at_the_limit = decode(&with_icc(LIMIT), &Limits::default()).unwrap();
    assert_eq!(at_the_limit.icc.as_ref().map(Vec::len), Some(LIMIT));
    assert!(
        at_the_limit.warnings.is_empty(),
        "{:?}",
        at_the_limit.warnings
    );

    let over = decode(&with_icc(LIMIT + 1), &Limits::default()).unwrap();
    assert!(over.icc.is_none());
    let codes: Vec<&str> = over.warnings.iter().map(|w| w.code).collect();
    assert_eq!(codes, ["tiff.icc-dropped"]);
    // The picture is the same either way.
    assert_eq!(over.pixels, at_the_limit.pixels);

    let none = decode(&with_icc(0), &Limits::default()).unwrap();
    assert!(none.icc.is_none() && none.warnings.is_empty());
}
