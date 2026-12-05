//! The JPEG decoder against ground truth that no decoder produced.
//!
//! `tools/oracles/make_jpeg_corpus.py` writes most of these files itself (`tools/oracles/jpegw.py`: its own
//! entropy encoder, any sampling factors, sequential and progressive scans, restart intervals, odd tables
//! and markers) and computes the samples a decoder must return with its own model of libjpeg-turbo, from
//! the coefficients it wrote. The rest were written by Pillow's encoder. Pillow and `OpenCV`, which both wrap
//! libjpeg-turbo, decode every file to exactly the manifest's samples (the generator's `--verify` checks
//! that), apart from five progressive files that stop early, where libjpeg smooths blocks and this decoder
//! does not. For each file the manifest holds the expected kind, size, SHA-256 of the output samples,
//! orientation, ICC profile, density and warnings.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "tests report failures by panicking"
)]

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use wanjiru_codecs::{Limits, Pixels, decode, probe};
use wanjiru_math::digest::sha256_hex;
use wanjiru_types::codes;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/corpora/jpeg")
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

fn read(name: &str) -> Vec<u8> {
    fs::read(dir().join(format!("{name}.jpg"))).expect("file")
}

#[test]
fn every_file_decodes_to_the_ground_truth() {
    let rows = rows();
    assert!(
        rows.len() >= 400,
        "the corpus is thinner than expected: {}",
        rows.len()
    );
    let mut wrong: Vec<String> = Vec::new();
    for row in &rows {
        let bytes = read(&row.name);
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
        let bytes = read(&row.name);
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
    // The largest image is 2.56 megapixels (`prog-eobrun-long`) and nothing needs near 64 MiB.
    for row in rows() {
        let bytes = read(&row.name);
        decode(&bytes, &Limits::small()).unwrap_or_else(|e| panic!("{}: {e}", row.name));
    }
}

#[test]
fn a_deadline_that_has_passed_stops_the_decode_of_every_file() {
    // A deadline of zero has passed at the first check, so every file, whatever its kind (grey or
    // colour, sequential or progressive, with or without restart intervals), is refused with the
    // deadline's code and not decoded. Which check fired is not observable without a clock.
    let limits = Limits {
        deadline: Some(Duration::ZERO),
        ..Limits::default()
    };
    for row in rows() {
        let error = decode(&read(&row.name), &limits).expect_err(&row.name);
        assert_eq!(error.code(), codes::DEADLINE, "{}", row.name);
    }
}

#[test]
fn the_same_coefficients_sent_in_any_order_give_the_same_picture() {
    // `rnd-*` files carry one set of coefficients per size, as one scan, as separate scans, and as
    // several progressive scripts. The manifest holds a digest for each; they must all be one.
    let rows = rows();
    let digest = |name: &str| {
        rows.iter()
            .find(|r| r.name == name)
            .expect(name)
            .sha
            .clone()
    };
    for tag in ["grey", "420", "444", "422"] {
        let one = digest(&format!("rnd-seq-{tag}"));
        for other in [
            "prog",
            "prog-spectral",
            "prog-ac-successive",
            "prog-dc-successive",
            "sep",
        ] {
            assert_eq!(digest(&format!("rnd-{other}-{tag}")), one, "{other} {tag}");
        }
    }
}

/// Files for the damage sweeps: sequential, progressive with refinement, restart intervals, long codes.
const SWEEP: [&str; 6] = [
    "geo-s420-17x31",
    "prog-s420-33x18",
    "rst-420-i4",
    "rnd-prog-ac-successive-420",
    "huff-seq-420-skewed",
    "seq-sep-444-33x18",
];

#[test]
fn every_prefix_of_a_file_is_a_clean_error_or_a_warned_decode() {
    let rows = rows();
    for name in SWEEP {
        let bytes = read(name);
        let row = rows.iter().find(|r| r.name == name).expect(name);
        for len in 0..bytes.len() {
            match decode(&bytes[..len], &Limits::small()) {
                Ok(d) => {
                    // Only a cut that leaves every block of the last scan in place can decode, and
                    // then the end-of-image marker is what is missing.
                    assert!(
                        d.warnings.iter().any(|w| w.code == "jpeg.missing-eoi"),
                        "{name} cut at {len}: decoded without a warning for the missing marker"
                    );
                    assert_eq!(
                        (d.pixels.width(), d.pixels.height()),
                        (row.width, row.height),
                        "{name} cut at {len}"
                    );
                }
                Err(e) => {
                    // Under three bytes there is not yet a signature to recognise.
                    let expected = if len < 3 {
                        codes::UNKNOWN_FORMAT
                    } else {
                        codes::TRUNCATED
                    };
                    assert!(
                        e.code() == expected || e.code() == codes::CORRUPT,
                        "{name} cut at {len}: {e}"
                    );
                }
            }
        }
    }
}

#[test]
fn damaged_files_end_in_an_error_or_a_decode_never_a_panic_or_a_hang() {
    let started = Instant::now();
    let mut decoded = 0_u32;
    let mut refused = 0_u32;
    for name in SWEEP {
        let bytes = read(name);
        for at in 0..bytes.len() {
            for flip in [0xFF_u8, 0x01, 0x80] {
                let mut damaged = bytes.clone();
                damaged[at] ^= flip;
                let one = Instant::now();
                match decode(&damaged, &Limits::small()) {
                    Ok(_) => decoded += 1,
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
