//! The PNG decoder against ground truth that no decoder produced.
//!
//! `tools/oracles/make_png_corpus.py` builds every image from known samples, writes it with its own PNG
//! encoder, and computes the pixels a decoder must return by the conversion rules of `png.rs`, with numpy.
//! Pillow (exact samples) and `ImageMagick` (within one level of the composited output) checked the files
//! themselves. For each file the manifest holds the expected kind, size, SHA-256 of the output samples,
//! orientation, ICC profile, density and warnings.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "tests report failures by panicking"
)]

use std::fs;
use std::path::PathBuf;

use wanjiru_codecs::{Limits, Pixels, decode, probe};
use wanjiru_math::digest::sha256_hex;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/corpora/png")
}

struct Row {
    name: String,
    kind: String,
    width: u32,
    height: u32,
    sha: String,
    orientation: u16,
    icc: Option<(usize, String)>,
    dpi: Option<(f64, f64)>,
    warnings: Vec<String>,
}

fn rows() -> Vec<Row> {
    let text = fs::read_to_string(dir().join("manifest.tsv")).expect("manifest");
    text.lines()
        .map(|line| {
            let c: Vec<&str> = line.split('\t').collect();
            Row {
                name: c[0].to_owned(),
                kind: c[1].to_owned(),
                width: c[2].parse().unwrap(),
                height: c[3].parse().unwrap(),
                sha: c[4].to_owned(),
                orientation: c[5].parse().unwrap(),
                icc: (c[6] != "-").then(|| {
                    let (len, sha) = c[6].split_once(':').unwrap();
                    (len.parse().unwrap(), sha.to_owned())
                }),
                dpi: (c[7] != "-").then(|| {
                    let (x, y) = c[7].split_once(':').unwrap();
                    (x.parse().unwrap(), y.parse().unwrap())
                }),
                warnings: if c[8] == "-" {
                    Vec::new()
                } else {
                    c[8].split(',').map(str::to_owned).collect()
                },
            }
        })
        .collect()
}

#[test]
fn every_file_decodes_to_the_ground_truth() {
    let rows = rows();
    assert!(
        rows.len() >= 190,
        "the corpus is thinner than expected: {}",
        rows.len()
    );
    let mut wrong: Vec<String> = Vec::new();
    for row in &rows {
        let bytes = fs::read(dir().join(format!("{}.png", row.name))).expect("file");
        let decoded = match decode(&bytes, &Limits::default()) {
            Ok(d) => d,
            Err(e) => {
                wrong.push(format!("{}: {e}", row.name));
                continue;
            }
        };
        let kind = match decoded.pixels {
            Pixels::Grey(_) => "grey",
            Pixels::Rgb(_) => "rgb",
        };
        let mut problems: Vec<String> = Vec::new();
        if kind != row.kind {
            problems.push(format!("kind {kind}, expected {}", row.kind));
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
        let mut warnings: Vec<String> =
            decoded.warnings.iter().map(|w| w.code.to_owned()).collect();
        warnings.sort();
        let mut expected = row.warnings.clone();
        expected.sort();
        if warnings != expected {
            problems.push(format!("warnings {warnings:?}, expected {expected:?}"));
        }
        if (decoded.frame, decoded.frames) != (0, 1) {
            problems.push("frame numbers".to_owned());
        }
        if !problems.is_empty() {
            wrong.push(format!("{}: {}", row.name, problems.join("; ")));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} files are wrong:\n{}",
        wrong.len(),
        rows.len(),
        wrong.join("\n")
    );
}

#[test]
fn probe_reports_the_size_without_decoding() {
    for row in rows() {
        let bytes = fs::read(dir().join(format!("{}.png", row.name))).expect("file");
        let info = probe(&bytes, &Limits::default()).expect("header");
        assert_eq!(
            (info.width, info.height, info.frames),
            (row.width, row.height, 1),
            "{}",
            row.name
        );
    }
}

#[test]
fn the_small_limits_still_decode_the_whole_corpus() {
    // Nothing in the corpus is near 4 megapixels or 64 MiB.
    for row in rows() {
        let bytes = fs::read(dir().join(format!("{}.png", row.name))).expect("file");
        decode(&bytes, &Limits::small()).unwrap_or_else(|e| panic!("{}: {e}", row.name));
    }
}
