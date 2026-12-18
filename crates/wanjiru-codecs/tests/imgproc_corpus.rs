//! The image operations on pages of real glyphs.
//!
//! `tools/oracles/make_glyph_corpus.py` draws pages of text from the outlines of real fonts (Liberation,
//! `DejaVu`, Carlito) with matplotlib and `FreeType`, turns them by known angles, and degrades them in known
//! ways. Its manifest records the truth of every page: the angle a skewed page was turned by, the
//! degradation a quality page had applied. These tests decode the PNG files with the decoder of this
//! crate and check what `wanjiru-imgproc` makes of them.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "tests report failures by panicking"
)]

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use wanjiru_codecs::{Limits, Pixels, decode};
use wanjiru_imgproc::{
    Canvas, Flags, Grey, Image, Interpolation, Quality, assess, estimate_skew,
    flatten_illumination, rotate, to_grey,
};
use wanjiru_math::digest::sha256_hex;
use wanjiru_types::{Page, Source};

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/corpora/glyphs")
}

struct Row {
    name: String,
    kind: String,
    template: String,
    value: String,
}

fn rows(kind: &str) -> Vec<Row> {
    let text = fs::read_to_string(dir().join("manifest.tsv")).expect("manifest");
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.starts_with("name\t"))
        .map(|line| {
            let c: Vec<&str> = line.split('\t').collect();
            Row {
                name: c[0].to_owned(),
                kind: c[1].to_owned(),
                template: c[2].to_owned(),
                value: c[4].to_owned(),
            }
        })
        .filter(|r| r.kind == kind)
        .collect()
}

fn grey_page(name: &str) -> Image<Grey> {
    let bytes = fs::read(dir().join(format!("{name}.png"))).expect("file");
    match decode(&bytes, &Limits::default()).expect("decodes").pixels {
        Pixels::Grey(g) => g,
        Pixels::Rgb(c) => to_grey(&c).unwrap(),
    }
}

/// The angle error and confidence of one page of the corpus.
fn measure(name: &str, truth: f64) -> (f64, f64) {
    let got = estimate_skew(&grey_page(name), 15.0).unwrap();
    ((got.angle_degrees - truth).abs(), got.confidence)
}

#[test]
fn skew_of_pages_of_text_is_measured_to_five_hundredths_of_a_degree() {
    let mut errors = Vec::new();
    for row in rows("skew").iter().filter(|r| r.template != "sparse") {
        let truth: f64 = row.value.parse().unwrap();
        let (error, confidence) = measure(&row.name, truth);
        assert!(
            error <= 0.05,
            "{}: turned by {truth}, error {error}",
            row.name
        );
        assert!(confidence >= 0.6, "{}: confidence {confidence}", row.name);
        errors.push(error);
    }
    assert!(errors.len() >= 50, "{} pages", errors.len());
    errors.sort_by(f64::total_cmp);
    // The goal is 0.05 degrees; the estimator does a good deal better on rendered text.
    assert!(
        errors[errors.len() - 1] <= 0.02,
        "worst {}",
        errors[errors.len() - 1]
    );
    assert!(
        errors[errors.len() / 2] <= 0.003,
        "median {}",
        errors[errors.len() / 2]
    );
}

#[test]
fn skew_of_sparse_pages_is_measured_and_doubted() {
    let sparse = rows("skew")
        .into_iter()
        .filter(|r| r.template == "sparse")
        .collect::<Vec<_>>();
    assert_eq!(sparse.len(), 3);
    for row in sparse {
        let truth: f64 = row.value.parse().unwrap();
        let (error, confidence) = measure(&row.name, truth);
        assert!(error <= 0.05, "{}: error {error}", row.name);
        // Three or four short lines: right, and the confidence says it is less sure than for a full page.
        assert!(
            (0.3..0.6).contains(&confidence),
            "{}: confidence {confidence}",
            row.name
        );
    }
}

#[test]
fn skew_of_degraded_pages_is_right_or_doubted() {
    let mut worst = 0.0_f64;
    // The pages of specks (no lines to measure) are in `skew_of_blank_pages_is_nothing`.
    for row in rows("quality").iter().filter(|r| r.template != "blank") {
        let (error, confidence) = measure(&row.name, 0.0);
        worst = worst.max(error);
        // Every error beyond 0.06 degrees comes with a confidence under 0.1.
        assert!(
            error <= 0.06 || confidence < 0.1,
            "{}: error {error}, confidence {confidence}",
            row.name
        );
        assert!(error <= 0.1, "{}: error {error}", row.name);
        // The worst page of all (a receipt photographed badly: blur, shading and noise together).
        if row.name == "q-receipt-photo-2" {
            assert!(confidence < 0.1, "{}: confidence {confidence}", row.name);
        }
    }
    assert!(worst > 0.0);
}

#[test]
fn skew_of_blank_pages_is_nothing() {
    for name in ["q-blank-white", "q-blank-black"] {
        let got = estimate_skew(&grey_page(name), 15.0).unwrap();
        assert!(
            got.angle_degrees == 0.0 && got.confidence == 0.0,
            "{name}: {got:?}"
        );
    }
    // A few specks have no lines: whatever angle comes out, it is not trusted.
    let got = estimate_skew(&grey_page("q-blank-specks"), 15.0).unwrap();
    assert!(got.confidence < 0.35, "{got:?}");
}

#[test]
fn turning_a_page_back_by_its_estimate_leaves_less_than_five_hundredths_of_a_degree() {
    for name in [
        "skew-letter-m9.80",
        "skew-invoice-p7.30",
        "skew-receipt-m2.30",
        "skew-id-p2.60",
        "skew-paragraphs-p0.86",
    ] {
        let img = grey_page(name);
        let angle = estimate_skew(&img, 15.0).unwrap().angle_degrees;
        let (straight, _) = rotate::<Grey, Source, Page>(
            &img,
            -angle,
            Interpolation::Bilinear,
            Canvas::Expand,
            255,
        )
        .unwrap();
        let left = estimate_skew(&straight, 15.0).unwrap().angle_degrees;
        assert!(
            left.abs() <= 0.05,
            "{name}: {left} left after turning back by {angle}"
        );
    }
}

const TEMPLATES: [&str; 4] = ["letter", "invoice", "receipt", "id"];

fn quality(name: &str) -> Quality {
    assess(&grey_page(name)).unwrap()
}

/// The measure of a degradation of a template at one strength, e.g. `q-letter-blur-2`.
fn degraded(template: &str, kind: &str, strength: &str) -> Quality {
    quality(&format!("q-{template}-{kind}-{strength}"))
}

#[test]
fn clean_pages_are_clean() {
    for name in [
        "base-letter",
        "qbase-letter",
        "qbase-invoice",
        "base-sparse",
        "base-paragraphs",
    ] {
        let q = quality(name);
        assert!(q.flags.is_empty(), "{name}: {:?} {q:?}", q.flags.names());
        assert!(q.score >= 0.6, "{name}: {q:?}");
        assert!(q.paper_level >= 254.0 && q.contrast > 0.85, "{name}: {q:?}");
        assert!(
            q.noise_sigma < 0.5 && q.unevenness < 0.02 && q.blur_sigma < 0.45,
            "{name}: {q:?}"
        );
        assert!(
            q.ink_fraction > 0.02 && q.ink_fraction < 0.15,
            "{name}: {q:?}"
        );
    }
    // JPEG compression does not make a clean page noisy or soft enough to be flagged.
    for t in TEMPLATES {
        for quality_setting in ["75", "40", "12"] {
            let q = degraded(t, "jpeg", quality_setting);
            assert!(
                q.noise_sigma < 1.0
                    && !q.flags.contains(Flags::NOISY)
                    && !q.flags.contains(Flags::BLURRED),
                "{t} jpeg {quality_setting}: {q:?}"
            );
        }
    }
}

#[test]
fn blur_is_measured_along_the_ladder() {
    for t in TEMPLATES {
        let sharp = quality(&format!("qbase-{t}")).blur_sigma;
        let mut previous = sharp;
        for (strength, sigma) in [("0.5", 0.5), ("1", 1.0), ("2", 2.0), ("3", 3.0)] {
            let q = degraded(t, "blur", strength);
            assert!(
                q.blur_sigma > previous,
                "{t} blur {strength}: {} after {previous}",
                q.blur_sigma
            );
            previous = q.blur_sigma;
            if sigma >= 1.0 {
                let ratio = q.blur_sigma / sigma;
                assert!(
                    (0.65..1.2).contains(&ratio),
                    "{t} blur {strength}: estimated {} ({ratio})",
                    q.blur_sigma
                );
            }
            assert_eq!(
                q.flags.contains(Flags::BLURRED),
                sigma >= 2.0,
                "{t} blur {strength}: {q:?}"
            );
        }
    }
}

#[test]
fn text_height_falls_along_the_resolution_ladder() {
    for t in TEMPLATES {
        let base = quality(&format!("qbase-{t}")).text_height;
        let mut previous = base;
        for (strength, factor) in [("1.5", 1.5), ("2", 2.0), ("3", 3.0), ("4", 4.0)] {
            let q = degraded(t, "lowres", strength);
            assert!(
                q.text_height <= previous && q.text_height > 0.0,
                "{t} lowres {strength}: {} after {previous}",
                q.text_height
            );
            previous = q.text_height;
            // The height of the stems shrinks with the page. Below five pixels the runs of ink stop
            // shrinking (a stroke is a pixel or two however small the page), so the height reads a
            // little high there: within a pixel below and three and a half above the proportion.
            let excess = q.text_height - base / factor;
            assert!(
                (-1.0..=3.5).contains(&excess),
                "{t} lowres {strength}: {} against {}",
                q.text_height,
                base / factor
            );
            if factor >= 2.0 {
                assert!(
                    q.flags.contains(Flags::LOW_RESOLUTION),
                    "{t} lowres {strength}: {q:?}"
                );
            }
        }
    }
    assert!(
        !quality("qbase-letter")
            .flags
            .contains(Flags::LOW_RESOLUTION)
    );
}

#[test]
fn contrast_and_brightness_are_measured_along_their_ladders() {
    for t in TEMPLATES {
        let base = quality(&format!("qbase-{t}"));
        for (strength, c) in [("0.7", 0.7), ("0.45", 0.45), ("0.25", 0.25)] {
            let q = degraded(t, "contrast", strength);
            assert!(
                (q.contrast - c * base.contrast).abs() <= 0.05,
                "{t} contrast {strength}: {} against {}",
                q.contrast,
                c * base.contrast
            );
            assert_eq!(
                q.flags.contains(Flags::LOW_CONTRAST),
                c <= 0.25,
                "{t} contrast {strength}: {q:?}"
            );
        }
        for (strength, g) in [("0.7", 0.7), ("0.5", 0.5), ("0.3", 0.3)] {
            let q = degraded(t, "dark", strength);
            assert!(
                (q.paper_level - 255.0 * g).abs() <= 3.0,
                "{t} dark {strength}: paper {}",
                q.paper_level
            );
            assert_eq!(
                q.flags.contains(Flags::DARK),
                g <= 0.3,
                "{t} dark {strength}: {q:?}"
            );
        }
    }
}

/// Mean absolute difference between two pages of the same size.
fn mean_difference(a: &Image<Grey>, b: &Image<Grey>) -> f64 {
    assert_eq!((a.width(), a.height()), (b.width(), b.height()));
    let total: u64 = a
        .as_raw()
        .iter()
        .zip(b.as_raw())
        .map(|(&p, &q)| u64::from(p.abs_diff(q)))
        .sum();
    total as f64 / a.as_raw().len() as f64
}

#[test]
fn uneven_lighting_is_measured_and_flattening_repairs_it() {
    for t in TEMPLATES {
        let clean = grey_page(&format!("qbase-{t}"));
        for (kind, strengths) in [
            ("ramp", ["0.2", "0.4", "0.6"]),
            ("vignette", ["0.4", "0.7", "0.7"]),
        ] {
            let mut previous = 0.0;
            for strength in strengths {
                let name = format!("q-{t}-{kind}-{strength}");
                let page = grey_page(&name);
                let q = assess(&page).unwrap();
                let s: f64 = strength.parse().unwrap();
                // About four fifths of the strength shows between the 5th and 95th percentiles.
                assert!(
                    (q.unevenness - 0.8 * s).abs() <= 0.1,
                    "{name}: unevenness {}",
                    q.unevenness
                );
                assert_eq!(
                    q.flags.contains(Flags::UNEVEN_ILLUMINATION),
                    s >= 0.4,
                    "{name}: {q:?}"
                );
                if kind == "ramp" {
                    assert!(q.unevenness >= previous, "{name}");
                    previous = q.unevenness;
                }
                // Flatten, and look again.
                let flat = flatten_illumination(&page, 32).unwrap();
                let after = assess(&flat).unwrap();
                let (error_before, error_after) = (
                    mean_difference(&page, &clean),
                    mean_difference(&flat, &clean),
                );
                assert!(
                    error_after < 1.0 && error_after < error_before / 20.0,
                    "{name}: error {error_before} -> {error_after}"
                );
                assert!(
                    after.unevenness < 0.03,
                    "{name}: unevenness {} after",
                    after.unevenness
                );
                assert!(
                    !after.flags.contains(Flags::UNEVEN_ILLUMINATION)
                        && !after.flags.contains(Flags::LOW_CONTRAST),
                    "{name}: {:?}",
                    after.flags.names()
                );
                let base = quality(&format!("qbase-{t}"));
                assert!(
                    after.contrast >= base.contrast - 0.02,
                    "{name}: contrast {} after, {} clean",
                    after.contrast,
                    base.contrast
                );
            }
        }
    }
}

#[test]
fn blank_pages_are_flagged_blank() {
    for name in ["q-blank-white", "q-blank-specks", "q-blank-black"] {
        let q = quality(name);
        assert!(
            q.flags.contains(Flags::BLANK) && q.score == 0.0,
            "{name}: {q:?}"
        );
    }
    for name in ["base-letter", "q-letter-photo-2"] {
        assert!(!quality(name).flags.contains(Flags::BLANK), "{name}");
    }
}

/// What the measuring operations make of one page, to the last bit: the skew, the quality, and the digest
/// of the page with its lighting flattened.
fn measurement_line(name: &str) -> String {
    let page = grey_page(name);
    let skew = estimate_skew(&page, 15.0).unwrap();
    let quality = assess(&page).unwrap();
    let flat = sha256_hex(flatten_illumination(&page, 32).unwrap().as_raw());
    format!("{name} {skew:?} {quality:?} {flat}")
}

/// The same measurements on every platform: `measurements.sha256` has one digest of the line above for
/// each page of the corpus, as Linux on x86-64 made them, and the CI runs this on Linux, macOS and
/// Windows. A difference shows the whole line of the page. `WANJIRU_BLESS=1` writes the file (read the
/// diff first) and `WANJIRU_SHOW=1` prints the lines.
#[test]
fn every_measurement_of_every_page_is_the_same_on_every_platform() {
    let manifest = fs::read_to_string(dir().join("manifest.tsv")).expect("manifest");
    let lines: Vec<String> = manifest
        .lines()
        .filter(|l| !l.starts_with('#') && !l.starts_with("name\t"))
        .map(|l| measurement_line(l.split('\t').next().expect("a name")))
        .collect();
    assert!(lines.len() >= 160, "{} pages", lines.len());
    if std::env::var_os("WANJIRU_SHOW").is_some() {
        for line in &lines {
            println!("{line}");
        }
        return;
    }
    let mut digests = String::new();
    for line in &lines {
        let name = line.split(' ').next().expect("a name");
        writeln!(digests, "{name} {}", sha256_hex(line.as_bytes())).expect("writes to a string");
    }
    let path = dir().join("measurements.sha256");
    if std::env::var_os("WANJIRU_BLESS").is_some() {
        fs::write(&path, &digests).expect("writes");
        return;
    }
    let want = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e} (WANJIRU_BLESS=1 writes it)", path.display()));
    let (got_lines, want_lines): (Vec<&str>, Vec<&str>) =
        (digests.lines().collect(), want.lines().collect());
    for (i, (g, w)) in got_lines.iter().zip(&want_lines).enumerate() {
        assert_eq!(
            g, w,
            "a measurement changed:\n{}\n(WANJIRU_BLESS=1 writes the new digests)",
            lines[i]
        );
    }
    assert_eq!(
        got_lines.len(),
        want_lines.len(),
        "the number of pages changed"
    );
}
