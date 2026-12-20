//! The result of ingest, and every intermediate image on the way to it, are the same on every platform.
//!
//! For each input the golden file holds one line: the SHA-256 of the canonical JSON of the result (which
//! holds the report, the numbers of the map to the page and the hashes below), then the hash of each
//! intermediate image in pipeline order (see `IngestReport::stages`). A hash is of the samples, row after
//! row, nothing else: the same as `hashlib.sha256(image.tobytes())` in Python, so that the pixels of
//! another decoder can be compared by eye.
//!
//! The three operating systems of the CI run this test against the same file, so it is also the test that
//! the pipeline is bit-exact across them: orientation, reduction, flattening and rotation use integer or
//! fixed-point arithmetic, and the angles use the deterministic `sin_cos` of `wanjiru-math`.
//!
//! When the pipeline changes on purpose, `WANJIRU_BLESS=1 cargo test -p wanjiru-engine --test
//! ingest_golden` writes the file again; read the diff before committing it.

use std::fmt::Write as _;
use std::path::PathBuf;

use wanjiru_codecs::write;
use wanjiru_engine::ingest::{Grey, Image, IngestOptions, Orientation, ingest};
use wanjiru_imgproc::{Canvas, Interpolation, rotate};
use wanjiru_math::digest::sha256_hex;
use wanjiru_types::Page;

mod common;
use common::{file, glyph, lined_page};

/// The synthetic page (lines of words and a mark), skewed by `angle` degrees, stored so that
/// `orientation` brings it upright, as a PNG that says so.
fn synthetic(angle: f64, orientation: Orientation) -> Vec<u8> {
    let (skewed, _) = rotate::<Grey, Page, Page>(
        &lined_page(),
        angle,
        Interpolation::Bilinear,
        Canvas::Keep,
        255,
    )
    .expect("rotates");
    let stored: Image<Grey> = orientation.inverse().apply(&skewed).expect("turns");
    write::png(&stored, orientation)
}

fn inputs() -> Vec<(String, Vec<u8>, IngestOptions)> {
    let hashed = IngestOptions {
        hash_stages: true,
        ..IngestOptions::default()
    };
    let mut list: Vec<(String, Vec<u8>, IngestOptions)> = Vec::new();
    let mut add = |label: &str, bytes: Vec<u8>, options: &IngestOptions| {
        list.push((label.to_owned(), bytes, options.clone()));
    };

    // Pages of the real-glyph corpus: clean, skewed in both directions, sparse, unevenly lit, degraded,
    // blank, low resolution, and the A4 page of the budgets (reduced for the skew estimate).
    for name in [
        "base-letter",
        "base-invoice",
        "base-receipt",
        "skew-letter-m9.80",
        "skew-invoice-p2.60",
        "skew-receipt-m0.42",
        "skew-id-p7.30",
        "skew-letter-p0.05",
        "skew-sparse-m3.10",
        "q-letter-ramp-0.6",
        "q-invoice-vignette-0.7",
        "q-receipt-photo-2",
        "q-id-lowres-2",
        "q-blank-white",
        "bench-a4-200dpi",
    ] {
        add(name, glyph(name), &hashed);
    }
    let reduced = IngestOptions {
        max_page_pixels: Some(1_000_000),
        ..hashed.clone()
    };
    add("bench-a4-200dpi@1MP", glyph("bench-a4-200dpi"), &reduced);
    let never = IngestOptions {
        flatten: wanjiru_engine::ingest::FlattenMode::Never,
        deskew: false,
        ..hashed.clone()
    };
    add(
        "q-letter-ramp-0.6@no-flatten-no-deskew",
        glyph("q-letter-ramp-0.6"),
        &never,
    );

    // Files of the codec corpora that carry an orientation, a resolution, several frames, colour.
    for relative in [
        "png/exif-orientation-6-be.png",
        "png/exif-orientation-3-le.png",
        "jpeg/meta-exif-dpi-and-orient.jpg",
        "jpeg/cs-adobe0-420.jpg",
        "tiff/meta-orientation-6.tif",
        "tiff/meta-orientation-8.tif",
        "tiff/meta-icc-dpi-orientation.tif",
    ] {
        add(relative, file(relative), &hashed);
    }
    for frame in 0..2 {
        let options = IngestOptions {
            frame,
            ..hashed.clone()
        };
        add(
            &format!("tiff/frames-orientation-per-frame.tif#{frame}"),
            file("tiff/frames-orientation-per-frame.tif"),
            &options,
        );
    }

    // Pictures made here, whose geometry is known: skewed lines stored in several orientations.
    add(
        "synthetic-3.2-normal",
        synthetic(3.2, Orientation::Normal),
        &hashed,
    );
    add(
        "synthetic-m6.5-rotate90",
        synthetic(-6.5, Orientation::Rotate90Clockwise),
        &hashed,
    );
    add(
        "synthetic-0-transverse",
        synthetic(0.0, Orientation::Transverse),
        &hashed,
    );
    list
}

fn lines() -> String {
    let mut out = String::from(
        "# name, SHA-256 of the canonical JSON of the result, then each intermediate image in order\n",
    );
    for (label, bytes, options) in inputs() {
        let result = ingest(&bytes, &options).unwrap_or_else(|e| panic!("{label}: {e}"));
        let json = result.to_canonical_json().expect("writes");
        write!(out, "{label}\tresult={}", sha256_hex(json.as_bytes())).expect("a string");
        for stage in &result.report().stages {
            write!(out, "\t{}={}", stage.name, stage.sha256).expect("a string");
        }
        out.push('\n');
    }
    out
}

#[test]
fn the_result_and_every_intermediate_image_are_the_same_on_every_platform() {
    let got = lines();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden/ingest.txt");
    if std::env::var_os("WANJIRU_BLESS").is_some() {
        std::fs::write(&path, &got).expect("written");
        return;
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e} (WANJIRU_BLESS=1 writes it)", path.display()));
    let (got_lines, want_lines): (Vec<&str>, Vec<&str>) =
        (got.lines().collect(), want.lines().collect());
    for (g, w) in got_lines.iter().zip(&want_lines) {
        assert_eq!(
            g, w,
            "a result changed; if that is intended run with WANJIRU_BLESS=1 and read the diff"
        );
    }
    assert_eq!(
        got_lines.len(),
        want_lines.len(),
        "the number of inputs changed"
    );
}
