//! The same answers on every platform.
//!
//! The operations that have no independent program to compare with (the skew estimate, the illumination
//! flattening, the quality measures) and a chain of the others are run here on pages made by this file from a
//! seeded generator and integer arithmetic. Every result becomes one line of text, a number printed in its
//! shortest round-trip form or the SHA-256 of an image, and `tests/golden/determinism.txt` holds the lines
//! that Linux on x86-64 produced. The CI runs the same test on Linux, macOS and Windows, so a difference in
//! the last bit of any result on any of them fails the build.
//!
//! When an algorithm changes on purpose, `WANJIRU_BLESS=1 cargo test -p wanjiru-imgproc --test determinism`
//! writes the file again; read the diff before committing it.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "a test reports failures by panicking, and the pages are a few hundred pixels across"
)]

use std::fmt::Write as _;
use std::path::PathBuf;

use wanjiru_imgproc::resample::{Filter, resize};
use wanjiru_imgproc::rotate::{Canvas, Interpolation, rotate};
use wanjiru_imgproc::{
    Connectivity, Grey, Image, assess, binarise, box_blur, close, dilate, distance_squared, erode,
    estimate_skew, flatten_illumination, gaussian_blur, label_components, open,
};
use wanjiru_math::digest::sha256_hex;
use wanjiru_types::{Page, Source};

/// xorshift64*: a fixed, platform-free stream of numbers.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u32) -> u32 {
        ((self.next() >> 32) % u64::from(n)) as u32
    }
}

fn fill(page: &mut Image<Grey>, x: u32, y: u32, w: u32, h: u32, value: u8) {
    for yy in y..(y + h).min(page.height()) {
        for xx in x..(x + w).min(page.width()) {
            page.set_pixel(xx, yy, &[value]);
        }
    }
}

/// A page of "text": lines of words made of stems, bars and rings, dark on light paper.
fn text_page(width: u32, height: u32, seed: u64) -> Image<Grey> {
    let mut rng = Rng(seed | 1);
    let mut page = Image::<Grey>::filled(width, height, 244).unwrap();
    let (ink, line_pitch) = (28_u8, 17_u32);
    let mut baseline = 22;
    while baseline + 6 < height {
        let mut x = 14;
        while x + 12 < width.saturating_sub(14) {
            for _ in 0..=rng.below(6) {
                let top = baseline - 9;
                match rng.below(4) {
                    // a stem with a foot: l, i, t
                    0 => {
                        fill(&mut page, x, top, 2, 10, ink);
                        fill(&mut page, x, baseline, 4, 1, ink);
                    }
                    // a ring: o
                    1 => {
                        fill(&mut page, x, top + 3, 5, 7, ink);
                        fill(&mut page, x + 1, top + 4, 3, 5, 244);
                    }
                    // a stem with a bowl: b, d, p
                    2 => {
                        fill(&mut page, x, top, 2, 14, ink);
                        fill(&mut page, x + 2, top + 3, 4, 2, ink);
                        fill(&mut page, x + 2, top + 8, 4, 2, ink);
                        fill(&mut page, x + 4, top + 3, 2, 7, ink);
                    }
                    // a crossbar: e, z
                    _ => {
                        fill(&mut page, x, top + 3, 6, 2, ink);
                        fill(&mut page, x, top + 6, 6, 2, ink);
                        fill(&mut page, x, top + 9, 6, 1, ink);
                        fill(&mut page, x + 5, top + 3, 1, 7, ink);
                    }
                }
                x += 8;
            }
            x += 7;
        }
        baseline += line_pitch;
    }
    page
}

fn turned(page: &Image<Grey>, degrees: f64) -> Image<Grey> {
    rotate::<Grey, Source, Page>(page, degrees, Interpolation::Bilinear, Canvas::Expand, 244)
        .unwrap()
        .0
}

/// The page lit unevenly: the light falls off towards the bottom right by `permille` of its brightness.
fn lit_unevenly(page: &Image<Grey>, permille: u32) -> Image<Grey> {
    let (w, h) = (page.width(), page.height());
    let mut out = page.clone();
    for y in 0..h {
        for x in 0..w {
            let loss = permille * (x + y) / (w + h);
            let v = u32::from(page.pixel(x, y)[0]) * (1000 - loss);
            out.set_pixel(x, y, &[((v + 500) / 1000) as u8]);
        }
    }
    out
}

fn with_noise(page: &Image<Grey>, amplitude: u32, seed: u64) -> Image<Grey> {
    let mut rng = Rng(seed | 1);
    let mut out = page.clone();
    for v in out.as_raw_mut() {
        let delta = rng.below(2 * amplitude + 1) as i32 - amplitude as i32;
        *v = (i32::from(*v) + delta).clamp(0, 255) as u8;
    }
    out
}

fn with_contrast(page: &Image<Grey>, percent: u32) -> Image<Grey> {
    let mut out = page.clone();
    for v in out.as_raw_mut() {
        let d = i64::from(*v) - 128;
        *v = (128 + (d * i64::from(percent) + 50).div_euclid(100)).clamp(0, 255) as u8;
    }
    out
}

fn digest(img: &Image<Grey>) -> String {
    format!(
        "{}x{} {}",
        img.width(),
        img.height(),
        sha256_hex(img.as_raw())
    )
}

fn words_digest(words: &[u32]) -> String {
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    sha256_hex(&bytes)
}

/// Appends one line of results.
macro_rules! line {
    ($out:expr, $($arg:tt)*) => {
        writeln!($out, $($arg)*).unwrap()
    };
}

/// Skew: pages turned by known angles, and pages with the kinds of trouble of the corpus.
fn skew_lines(out: &mut String, letter: &Image<Grey>, tall: &Image<Grey>) {
    for degrees in [-12.0, -7.0, -2.5, -0.3, 0.0, 0.05, 1.1, 4.2, 9.9, 14.0] {
        let skew = estimate_skew(&turned(letter, degrees), 15.0).unwrap();
        line!(out, "skew letter turned {degrees:?}: {skew:?}");
    }
    let skew = estimate_skew(&turned(tall, 3.3), 20.0).unwrap();
    line!(out, "skew tall turned 3.3: {skew:?}");
    let skew = estimate_skew(&with_noise(&turned(letter, -5.0), 30, 7), 10.0).unwrap();
    line!(out, "skew noisy turned -5: {skew:?}");
    let binary_turned = binarise::threshold(&turned(letter, 4.2), 128).unwrap();
    let skew = estimate_skew(&binary_turned, 15.0).unwrap();
    line!(out, "skew binary turned 4.2: {skew:?}");
}

/// Quality: the clean page and each way of spoiling it; illumination: the pages flattened.
fn quality_lines(out: &mut String, letter: &Image<Grey>) {
    let small = resize::<Grey, Source, Page>(letter, 160, 120, Filter::Box)
        .unwrap()
        .0;
    let variants: Vec<(&str, Image<Grey>)> = vec![
        ("clean", letter.clone()),
        ("blur 1.0", gaussian_blur(letter, 1.0).unwrap()),
        ("blur 2.5", gaussian_blur(letter, 2.5).unwrap()),
        ("noise 12", with_noise(letter, 12, 3)),
        ("noise 40", with_noise(letter, 40, 4)),
        ("faint 25%", with_contrast(letter, 25)),
        ("uneven 350", lit_unevenly(letter, 350)),
        ("uneven 700", lit_unevenly(letter, 700)),
        ("small", small),
        ("blank", Image::<Grey>::filled(300, 200, 240).unwrap()),
        ("black", Image::<Grey>::filled(300, 200, 0).unwrap()),
    ];
    for (name, page) in &variants {
        line!(out, "assess {name}: {:?}", assess(page).unwrap());
    }
    for (name, page) in &variants {
        if name.starts_with("uneven") || *name == "clean" || *name == "faint 25%" {
            for block in [16, 32, 64] {
                let flat = flatten_illumination(page, block).unwrap();
                line!(out, "flatten {name} block {block}: {}", digest(&flat));
            }
        }
    }
}

/// The morphology of the plain and the turned page, and chains of two windows. The strokes of these
/// pages are one or two pixels thick, so a window of three or more removes them all from a closing and
/// from an opening of the plain page; the chains give those two something to keep. (A closing of an
/// erosion by the same window is that erosion, and an opening of a dilation is that dilation, so the
/// chains use two windows.)
fn morphology_lines(out: &mut String, letter: &Image<Grey>, turned_page: &Image<Grey>) {
    // Ink is dark and thin, so a maximum over a window larger than a stroke erases it and the result is
    // one flat page that says nothing about any platform. Erosion and opening therefore take the page as
    // it is, and dilation and closing take its negative (white strokes on black), where they have
    // something to do for every window.
    let (letter_negative, turned_negative) = (negative(letter), negative(turned_page));
    for (name, f, page, turned_one) in [
        (
            "erode",
            erode as fn(&Image<Grey>, u32, u32) -> _,
            letter,
            turned_page,
        ),
        ("dilate", dilate, &letter_negative, &turned_negative),
        ("open", open, letter, turned_page),
        ("close", close, &letter_negative, &turned_negative),
    ] {
        for (wx, wy) in [(3, 1), (1, 3), (2, 2), (5, 3), (12, 12)] {
            line!(
                out,
                "{name} {wx}x{wy}: {}",
                digest(&f(page, wx, wy).unwrap())
            );
        }
        line!(
            out,
            "{name} 4x4 turned: {}",
            digest(&f(turned_one, 4, 4).unwrap())
        );
    }
    let thick = erode(letter, 3, 1).unwrap();
    line!(
        out,
        "close 5x3 of eroded 3x1: {}",
        digest(&close(&thick, 5, 3).unwrap())
    );
    let thick = erode(turned_page, 2, 2).unwrap();
    line!(
        out,
        "close 4x4 of eroded 2x2 turned: {}",
        digest(&close(&thick, 4, 4).unwrap())
    );
    let thin = dilate(letter, 3, 1).unwrap();
    line!(
        out,
        "open 5x3 of dilated 3x1: {}",
        digest(&open(&thin, 5, 3).unwrap())
    );
}

/// The page with every level `v` replaced by `255 - v`.
fn negative(page: &Image<Grey>) -> Image<Grey> {
    let data = page.as_raw().iter().map(|v| 255 - v).collect();
    Image::from_raw(page.width(), page.height(), data).unwrap()
}

/// Blurs, thresholds, components, distances, resampling and rotation: pinned against independent
/// programs elsewhere, these are the larger images and the combinations.
fn operation_lines(out: &mut String, letter: &Image<Grey>, tall: &Image<Grey>) {
    let turned_page = turned(letter, 6.5);
    line!(
        out,
        "gaussian 1.7: {}",
        digest(&gaussian_blur(letter, 1.7).unwrap())
    );
    line!(
        out,
        "gaussian 6.0 tall: {}",
        digest(&gaussian_blur(tall, 6.0).unwrap())
    );
    line!(out, "box 7x5: {}", digest(&box_blur(letter, 7, 5).unwrap()));
    morphology_lines(out, letter, &turned_page);
    let level = binarise::otsu_threshold(&turned_page);
    let binary = binarise::threshold(&turned_page, level).unwrap();
    line!(out, "otsu turned: {level}");
    line!(out, "threshold turned: {}", digest(&binary));
    let uneven = lit_unevenly(letter, 500);
    line!(
        out,
        "sauvola 31: {}",
        digest(&binarise::sauvola(&uneven, 31, 0.34, 128.0).unwrap())
    );
    // The turned page, and a page speckled so that pixels touch at corners.
    let speckled = binarise::threshold(&with_noise(letter, 120, 9), 128).unwrap();
    for (what, page) in [("turned", &binary), ("speckled", &speckled)] {
        for (name, conn) in [("4", Connectivity::Four), ("8", Connectivity::Eight)] {
            let labelling = label_components(page, conn).unwrap();
            let (count, labels) = (labelling.count(), words_digest(labelling.labels()));
            line!(
                out,
                "components {what} {name}: count {count} labels {labels}"
            );
        }
    }
    let map = distance_squared(&binary).unwrap();
    line!(
        out,
        "distance: max {} {}",
        map.max_squared(),
        words_digest(map.squared())
    );
    for (name, filter) in [
        ("box", Filter::Box),
        ("bilinear", Filter::Bilinear),
        ("bicubic", Filter::Bicubic),
    ] {
        let half = resize::<Grey, Source, Page>(letter, 192, 144, filter)
            .unwrap()
            .0;
        let big = resize::<Grey, Source, Page>(letter, 577, 433, filter)
            .unwrap()
            .0;
        line!(
            out,
            "resize {name}: half {} big {}",
            digest(&half),
            digest(&big)
        );
    }
    let (rotated, _) =
        rotate::<Grey, Source, Page>(letter, -3.7, Interpolation::Bilinear, Canvas::Keep, 0)
            .unwrap();
    line!(out, "rotate keep -3.7: {}", digest(&rotated));
}

fn lines() -> String {
    let mut out = String::new();
    let letter = text_page(384, 288, 1);
    let tall = text_page(200, 400, 2);
    skew_lines(&mut out, &letter, &tall);
    quality_lines(&mut out, &letter);
    operation_lines(&mut out, &letter, &tall);
    out
}

#[test]
fn every_result_is_the_same_on_every_platform() {
    let got = lines();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden/determinism.txt");
    if std::env::var_os("WANJIRU_BLESS").is_some() {
        std::fs::write(&path, &got).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e} (WANJIRU_BLESS=1 writes it)", path.display()));
    // Compare line by line so that the first difference is shown, not two walls of text.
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
        "the number of results changed"
    );
}
