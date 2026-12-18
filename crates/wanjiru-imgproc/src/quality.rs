//! How readable a page is: contrast, sharpness, noise, lighting, and the size of the text.
//!
//! [`assess`] measures a grey page and says what is wrong with it. Every measure is a number with a
//! meaning in pixels or grey levels, so that the pipeline can decide what to do (flatten the lighting,
//! sharpen, warn the person) and the tests can check each against a degradation of known size.
//!
//! | measure | what it is | how |
//! |---|---|---|
//! | `ink_fraction` | share of the pixels at or below Otsu's level | histogram |
//! | `paper_level`, `ink_level` | median of the pixels above, and at or below, Otsu's level | histogram |
//! | `contrast` | `(paper_level - ink_level) / 255` | |
//! | `black_clipped`, `white_clipped` | share of the pixels equal to 0, and to 255 | histogram |
//! | `blur_sigma` | the standard deviation, in pixels, of the Gaussian blur that would soften a sharp edge as much as the edges of this page are softened | the steepest edges (90th percentile of the central-difference gradient among the edge pixels) against the contrast: a step of height `d` blurred by `sigma` has the steepest central difference `d * erf(1 / (sigma sqrt 2))` |
//! | `noise_sigma` | the standard deviation, in grey levels, of the noise on flat areas | Immerkaer's method: the response of the 3 by 3 mask `1 -2 1 / -2 4 -2 / 1 -2 1` to white noise of deviation `s` has deviation `6 s`; the median of the absolute responses, after the strong responses (edges) are trimmed away, gives `s` |
//! | `unevenness` | how much the brightness of the paper varies over the page: `(p95 - p5) / p95` of the brightest sample of each 32 by 32 block that has paper in it | block maxima |
//! | `text_height` | the 90th percentile of the lengths of the vertical runs of ink, in pixels: the height of the stems of the letters, about three quarters of the size of the type | run lengths |
//!
//! The measures that sample (`blur_sigma`, `noise_sigma`) look at every second row of the page.
//!
//! # Score and flags
//!
//! Six factors, each 1 when the measure is as good as can be hoped for, 0 when it is hopeless, and in
//! between linear in the measure (see the `*_GOOD` and `*_BAD` constants), make up the `score`, which is
//! the smallest of them: a page is as readable as its worst fault allows. A flag is raised when a factor
//! is below one half. The limits are calibrated on pages of rendered text with known degradations (the
//! real-glyph corpus; `CONTRACT.md` says what that does and does not show); they are to be revisited
//! against recognition accuracy once there is a recogniser.
//!
//! The text height and the contrast assume lighting that is not too uneven (the ink is found with a
//! single threshold); when [`Flags::UNEVEN_ILLUMINATION`] is raised, flatten the page
//! ([`crate::flatten_illumination`]) and assess it again.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "counts are at most 2^28; histogram indices are below 1024; every ratio is of exact doubles"
)]

use core::ops::{BitOr, BitOrAssign};

use wanjiru_math::special::normal_quantile;
use wanjiru_types::Result;

use crate::binarise::{histogram, otsu_from_histogram};
use crate::buffer::{Grey, Image, try_filled};
use crate::illum::block_maxima;

/// Block side for the brightness of the paper.
const PAPER_BLOCK: usize = 32;
/// A page with a smaller share of ink than this has nothing on it.
const MIN_INK_FRACTION: f64 = 0.0005;

/// Contrast (`0..=1`) at which the factor is 1, and at which it is 0.
const CONTRAST_GOOD: f64 = 0.45;
const CONTRAST_BAD: f64 = 0.10;
/// Blur (pixels).
const BLUR_GOOD: f64 = 0.8;
const BLUR_BAD: f64 = 2.2;
/// Noise relative to the contrast (`noise_sigma / (paper - ink levels)`).
const NOISE_GOOD: f64 = 0.04;
const NOISE_BAD: f64 = 0.15;
/// Unevenness.
const UNEVEN_GOOD: f64 = 0.10;
const UNEVEN_BAD: f64 = 0.45;
/// Height of the text (pixels).
const HEIGHT_GOOD: f64 = 14.0;
const HEIGHT_BAD: f64 = 6.0;
/// Brightness of the paper (grey levels).
const PAPER_GOOD: f64 = 140.0;
const PAPER_BAD: f64 = 60.0;

/// What is wrong with a page: a set of flags.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Flags(u16);

impl Flags {
    /// Nothing to read: no ink, or no paper.
    pub const BLANK: Self = Self(1);
    /// The ink is barely darker than the paper.
    pub const LOW_CONTRAST: Self = Self(2);
    /// The paper itself is dark: underexposed.
    pub const DARK: Self = Self(4);
    /// The edges are soft: out of focus, or moved.
    pub const BLURRED: Self = Self(8);
    /// Noise comparable with the contrast.
    pub const NOISY: Self = Self(16);
    /// The lighting varies a lot over the page.
    pub const UNEVEN_ILLUMINATION: Self = Self(32);
    /// The text is too small, in pixels, to read.
    pub const LOW_RESOLUTION: Self = Self(64);

    /// No flag.
    #[must_use]
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Whether every flag of `other` is set.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether no flag is set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The flags as bits, for storage.
    #[must_use]
    pub const fn bits(self) -> u16 {
        self.0
    }

    /// The names of the flags that are set, in a stable order.
    #[must_use]
    pub fn names(self) -> Vec<&'static str> {
        [
            (Self::BLANK, "blank"),
            (Self::LOW_CONTRAST, "low-contrast"),
            (Self::DARK, "dark"),
            (Self::BLURRED, "blurred"),
            (Self::NOISY, "noisy"),
            (Self::UNEVEN_ILLUMINATION, "uneven-illumination"),
            (Self::LOW_RESOLUTION, "low-resolution"),
        ]
        .into_iter()
        .filter(|&(flag, _)| self.contains(flag))
        .map(|(_, name)| name)
        .collect()
    }
}

impl BitOr for Flags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for Flags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// The measures of a page; see the module documentation.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Quality {
    /// Share of the pixels at or below Otsu's level, `0..=1`.
    pub ink_fraction: f64,
    /// Median of the pixels above Otsu's level (grey levels).
    pub paper_level: f64,
    /// Median of the pixels at or below Otsu's level.
    pub ink_level: f64,
    /// `(paper_level - ink_level) / 255`.
    pub contrast: f64,
    /// Share of the pixels equal to 0.
    pub black_clipped: f64,
    /// Share of the pixels equal to 255.
    pub white_clipped: f64,
    /// Blur of the edges, in pixels of Gaussian deviation (0 when there are no edges to measure).
    pub blur_sigma: f64,
    /// Noise on flat areas, in grey levels.
    pub noise_sigma: f64,
    /// Variation of the brightness of the paper over the page, `0..=1`.
    pub unevenness: f64,
    /// Height of the stems of the letters in pixels (0 if there is too little text to say).
    pub text_height: f64,
    /// What is wrong.
    pub flags: Flags,
    /// Readability, `0..=1`: the smallest of the six factors.
    pub score: f64,
}

/// The factor of a measure: 1 at `good`, 0 at `bad`, linear between and constant beyond. (Works whether
/// `good` is above or below `bad`.)
fn factor(x: f64, good: f64, bad: f64) -> f64 {
    ((x - bad) / (good - bad)).clamp(0.0, 1.0)
}

/// The smallest `v` such that the bins `from..=to` of `hist` hold at least `numerator / denominator` of
/// their total up to `v`; `None` if they hold nothing.
fn percentile(
    hist: &[u32],
    from: usize,
    to: usize,
    numerator: u64,
    denominator: u64,
) -> Option<usize> {
    let total: u64 = hist[from..=to].iter().map(|&n| u64::from(n)).sum();
    if total == 0 {
        return None;
    }
    let mut cumulative = 0_u64;
    for (i, &n) in hist[from..=to].iter().enumerate() {
        cumulative += u64::from(n);
        if cumulative * denominator >= total * numerator {
            return Some(from + i);
        }
    }
    Some(to)
}

/// The deviation of Gaussian noise from the median of the absolute responses of the mask (whose own
/// deviation is `6 sigma`): the median of a half-normal is `0.6745` of its scale.
const MASK_TO_SIGMA: f64 = 1.0 / (0.674_489_750_196_081_7 * 6.0);

/// Responses of the sampled rows: the absolute Immerkaer response (clipped to 1023) and the larger of the
/// two central differences (0..=255).
struct Responses {
    noise: Vec<u32>,
    edge: Vec<u32>,
}

fn sample_responses(img: &Image<Grey>) -> Responses {
    let (width, height) = (img.width() as usize, img.height() as usize);
    // Four partial histograms (by column) so that equal responses do not wait for each other.
    let mut noise = vec![0_u32; 4 * 1024];
    let mut edge = vec![0_u32; 4 * 256];
    if width >= 3 && height >= 3 {
        for y in (1..height - 1).step_by(2) {
            let (up, cur, down) = (
                img.row(y as u32 - 1),
                img.row(y as u32),
                img.row(y as u32 + 1),
            );
            for (x, ((u, c), d)) in up
                .windows(3)
                .zip(cur.windows(3))
                .zip(down.windows(3))
                .enumerate()
            {
                let corners = i32::from(u[0]) + i32::from(u[2]) + i32::from(d[0]) + i32::from(d[2]);
                let sides = i32::from(u[1]) + i32::from(c[0]) + i32::from(c[2]) + i32::from(d[1]);
                let response = corners - 2 * sides + 4 * i32::from(c[1]);
                let gx = i32::from(c[2]) - i32::from(c[0]);
                let gy = i32::from(d[1]) - i32::from(u[1]);
                let lane = x & 3;
                noise[lane * 1024 + (response.unsigned_abs() as usize).min(1023)] += 1;
                edge[lane * 256 + gx.abs().max(gy.abs()) as usize] += 1;
            }
        }
    }
    let merge = |parts: &[u32], n: usize| {
        (0..n)
            .map(|i| (0..4).map(|lane| parts[lane * n + i]).sum())
            .collect()
    };
    Responses {
        noise: merge(&noise, 1024),
        edge: merge(&edge, 256),
    }
}

/// Noise deviation from the histogram of absolute responses; see the module documentation.
fn noise_sigma(noise: &[u32]) -> f64 {
    let total: u64 = noise.iter().map(|&n| u64::from(n)).sum();
    if total < 100 {
        return 0.0;
    }
    let Some(median) = percentile(noise, 0, 1023, 1, 2) else {
        return 0.0;
    };
    // Drop the responses of edges: those beyond three deviations of the response as first estimated.
    let first = median as f64 * MASK_TO_SIGMA;
    let cap = ((18.0 * first).ceil() as usize).clamp(4, 1023);
    let trimmed = percentile(noise, 0, cap, 1, 2).unwrap_or(0);
    trimmed as f64 * MASK_TO_SIGMA
}

/// Blur from the histogram of the central differences, given the contrast in grey levels.
fn blur_sigma(edge: &[u32], delta: f64) -> f64 {
    if delta < 8.0 {
        return 0.0;
    }
    let edge_min = ((delta / 6.0).ceil() as usize).clamp(8, 255);
    let strong: u64 = edge[edge_min..].iter().map(|&n| u64::from(n)).sum();
    if strong < 64 {
        return 0.0;
    }
    let steep = percentile(edge, edge_min, 255, 9, 10).unwrap_or(255);
    let ratio = (steep as f64 / delta).min(0.999);
    1.0 / normal_quantile(f64::midpoint(1.0, ratio))
}

/// The length of the vertical runs of ink at the 90th percentile.
fn text_height(img: &Image<Grey>, level: u8) -> Result<f64> {
    let width = img.width() as usize;
    let mut run = try_filled(width, 0_u16)?;
    let mut lengths = [0_u32; 256];
    for y in 0..img.height() {
        for (r, &v) in run.iter_mut().zip(img.row(y)) {
            if v <= level {
                *r = r.saturating_add(1);
            } else if *r != 0 {
                lengths[usize::from((*r).min(255))] += 1;
                *r = 0;
            }
        }
    }
    // Runs of 255 or more are rules and borders, not letters.
    let letters: u64 = lengths[1..255].iter().map(|&n| u64::from(n)).sum();
    if letters < 64 {
        return Ok(0.0);
    }
    Ok(percentile(&lengths, 1, 254, 9, 10).unwrap_or(0) as f64)
}

/// `(p95 - p5) / p95` of the brightness of the paper, over the blocks that have paper in them: those
/// whose brightest sample is at least 0.3 of the 95th percentile of all the blocks (a block that is ink
/// from end to end is much darker than the shaded paper of any page that can be read at all).
fn unevenness(img: &Image<Grey>) -> Result<f64> {
    let maxima = block_maxima(img, PAPER_BLOCK)?;
    let mut all: Vec<u8> = maxima.as_raw().to_vec();
    all.sort_unstable();
    let at = |v: &[u8], p: usize| f64::from(v[(v.len() - 1) * p / 100]);
    let reference = at(&all, 95);
    if reference <= 0.0 {
        return Ok(0.0);
    }
    let paper: Vec<u8> = all
        .iter()
        .copied()
        .filter(|&m| f64::from(m) >= 0.3 * reference)
        .collect();
    if paper.len() < 4 {
        return Ok(0.0);
    }
    let (low, high) = (at(&paper, 5), at(&paper, 95));
    Ok(((high - low) / high).clamp(0.0, 1.0))
}

/// Measure a page; see the module documentation.
///
/// Fails only if memory cannot be had (`WNJ-E1008`).
pub fn assess(img: &Image<Grey>) -> Result<Quality> {
    let pixels = (img.width() as usize * img.height() as usize) as f64;
    let hist = histogram(img);
    let level = otsu_from_histogram(&hist);
    let ink_count: u64 = hist[..=usize::from(level)]
        .iter()
        .map(|&n| u64::from(n))
        .sum();
    let ink_fraction = ink_count as f64 / pixels;
    let ink = percentile(&hist, 0, usize::from(level), 1, 2);
    let paper = if level < 255 {
        percentile(&hist, usize::from(level) + 1, 255, 1, 2)
    } else {
        None
    };
    let (ink_level, paper_level) = match (ink, paper) {
        (Some(i), Some(p)) => (i as f64, p as f64),
        (Some(only), None) | (None, Some(only)) => (only as f64, only as f64),
        (None, None) => (0.0, 0.0),
    };
    let delta = paper_level - ink_level;
    let contrast = delta / 255.0;
    let black_clipped = f64::from(hist[0]) / pixels;
    let white_clipped = f64::from(hist[255]) / pixels;

    let blank = ink.is_none() || paper.is_none() || ink_fraction < MIN_INK_FRACTION;
    let responses = sample_responses(img);
    // The depth of the ink for judging edges: its darkest tenth, which blurring thins out far less than the
    // median of the ink.
    let depth =
        percentile(&hist, 0, usize::from(level), 1, 10).map_or(0.0, |d| paper_level - d as f64);
    let blur = if blank {
        0.0
    } else {
        blur_sigma(&responses.edge, depth)
    };
    let noise = noise_sigma(&responses.noise);
    let uneven = unevenness(img)?;
    let height = if blank { 0.0 } else { text_height(img, level)? };

    let noise_ratio = if delta > 0.0 { noise / delta } else { 0.0 };
    let factors = [
        factor(contrast, CONTRAST_GOOD, CONTRAST_BAD),
        factor(blur, BLUR_GOOD, BLUR_BAD),
        factor(noise_ratio, NOISE_GOOD, NOISE_BAD),
        factor(uneven, UNEVEN_GOOD, UNEVEN_BAD),
        // Unknown text size (nothing to measure) is not held against the page.
        if height > 0.0 {
            factor(height, HEIGHT_GOOD, HEIGHT_BAD)
        } else {
            1.0
        },
        factor(paper_level, PAPER_GOOD, PAPER_BAD),
    ];
    let mut flags = Flags::empty();
    if blank {
        flags |= Flags::BLANK;
    } else {
        for (f, flag) in factors.iter().zip([
            Flags::LOW_CONTRAST,
            Flags::BLURRED,
            Flags::NOISY,
            Flags::UNEVEN_ILLUMINATION,
            Flags::LOW_RESOLUTION,
            Flags::DARK,
        ]) {
            if *f < 0.5 {
                flags |= flag;
            }
        }
    }
    let score = if blank {
        0.0
    } else {
        factors.iter().copied().fold(1.0, f64::min)
    };
    Ok(Quality {
        ink_fraction,
        paper_level,
        ink_level,
        contrast,
        black_clipped,
        white_clipped,
        blur_sigma: blur,
        noise_sigma: noise,
        unevenness: uneven,
        text_height: height,
        flags,
        score,
    })
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    clippy::many_single_char_names,
    clippy::naive_bytecount,
    reason = "tests use small pictures and compare exact floating-point results on purpose"
)]
mod tests {
    use super::*;

    fn text_page(width: u32, height: u32, ink: u8, paper: u8) -> Image<Grey> {
        // Lines of "letters": 3-pixel-wide stems 18 pixels tall with 5-pixel gaps, a line every 34 rows.
        let mut img = Image::<Grey>::filled(width, height, paper).unwrap();
        let mut y0 = 12;
        while y0 + 20 < height {
            let mut x = 20;
            while x + 8 < width.saturating_sub(20) {
                for y in y0..y0 + 18 {
                    for dx in 0..3 {
                        img.row_mut(y)[(x + dx) as usize] = ink;
                    }
                }
                // A cross-bar on every second stem.
                if (x / 8) % 2 == 0 {
                    for dx in 3..8 {
                        img.row_mut(y0 + 7)[(x + dx) as usize] = ink;
                    }
                }
                x += 8;
            }
            y0 += 34;
        }
        img
    }

    /// Gaussian-ish noise: the sum of twelve uniforms minus six has deviation 1.
    fn noisy(img: &Image<Grey>, sigma: f64, seed: u32) -> Image<Grey> {
        let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(99);
        let mut uniform = move || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            f64::from(state >> 8) / f64::from(1_u32 << 24)
        };
        let data = img
            .as_raw()
            .iter()
            .map(|&v| {
                let n: f64 = (0..12).map(|_| uniform()).sum::<f64>() - 6.0;
                (f64::from(v) + sigma * n).round().clamp(0.0, 255.0) as u8
            })
            .collect();
        Image::from_raw(img.width(), img.height(), data).unwrap()
    }

    #[test]
    fn flags_have_names_and_combine() {
        let both = Flags::BLURRED | Flags::NOISY;
        assert!(
            both.contains(Flags::BLURRED)
                && both.contains(Flags::NOISY)
                && !both.contains(Flags::DARK)
        );
        assert_eq!(both.names(), vec!["blurred", "noisy"]);
        assert!(Flags::empty().is_empty() && Flags::empty().names().is_empty());
        assert_eq!(both.bits(), 8 | 16);
    }

    #[test]
    fn factors_are_linear_between_the_limits() {
        assert_eq!(factor(0.45, 0.45, 0.10), 1.0);
        assert_eq!(factor(0.10, 0.45, 0.10), 0.0);
        assert_eq!(factor(5.0, 0.45, 0.10), 1.0);
        assert!((factor(0.275, 0.45, 0.10) - 0.5).abs() < 1e-12);
        // Lower is better.
        assert_eq!(factor(1.0, 1.0, 2.5), 1.0);
        assert_eq!(factor(2.5, 1.0, 2.5), 0.0);
        assert!((factor(1.75, 1.0, 2.5) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn a_clean_page_is_clean() {
        let q = assess(&text_page(400, 300, 20, 240)).unwrap();
        assert!(q.flags.is_empty(), "{q:?}");
        assert!(q.score > 0.9, "{q:?}");
        assert!(
            (q.paper_level - 240.0).abs() < 1.0 && (q.ink_level - 20.0).abs() < 1.0,
            "{q:?}"
        );
        assert!((q.contrast - 220.0 / 255.0).abs() < 0.01);
        assert!(q.ink_fraction > 0.05 && q.ink_fraction < 0.4, "{q:?}");
        assert!(q.noise_sigma < 0.5, "{q:?}");
        assert!(q.unevenness < 0.01, "{q:?}");
        assert!((q.text_height - 18.0).abs() <= 1.0, "{q:?}");
        assert!(q.blur_sigma < 0.5, "{q:?}");
    }

    #[test]
    fn blank_pages_are_blank() {
        for v in [0_u8, 128, 255] {
            let q = assess(&Image::<Grey>::filled(100, 80, v).unwrap()).unwrap();
            assert!(q.flags.contains(Flags::BLANK), "{v}: {q:?}");
            assert_eq!(q.score, 0.0);
        }
        // Three specks.
        let mut img = Image::<Grey>::filled(300, 300, 255).unwrap();
        for (x, y) in [(10, 10), (100, 200), (250, 40)] {
            img.row_mut(y)[x] = 0;
        }
        assert!(assess(&img).unwrap().flags.contains(Flags::BLANK));
    }

    #[test]
    fn small_images_do_not_fail() {
        for (w, h) in [(1, 1), (2, 2), (3, 3), (1, 50), (50, 1), (7, 9)] {
            let data = (0..w * h)
                .map(|i| if i % 3 == 0 { 0 } else { 255 })
                .collect();
            let q = assess(&Image::<Grey>::from_raw(w, h, data).unwrap()).unwrap();
            assert!((0.0..=1.0).contains(&q.score), "{w}x{h}: {q:?}");
        }
    }

    #[test]
    fn noise_is_estimated_within_a_fifth() {
        let clean = text_page(480, 360, 20, 235);
        for sigma in [1.0, 2.0, 4.0, 8.0, 16.0] {
            let q = assess(&noisy(&clean, sigma, sigma as u32 + 1)).unwrap();
            let ratio = q.noise_sigma / sigma;
            assert!(
                (0.85..1.2).contains(&ratio),
                "sigma {sigma}: estimated {} ({ratio})",
                q.noise_sigma
            );
        }
    }

    #[test]
    fn blur_is_estimated_and_grows_with_the_blur() {
        let clean = text_page(480, 360, 20, 235);
        let mut previous = 0.0;
        for sigma in [0.5, 1.0, 1.5, 2.0, 3.0] {
            let blurred = crate::blur::gaussian_blur(&clean, sigma).unwrap();
            let q = assess(&blurred).unwrap();
            assert!(
                q.blur_sigma > previous,
                "sigma {sigma}: {} after {previous}",
                q.blur_sigma
            );
            previous = q.blur_sigma;
            if sigma >= 1.0 {
                // The page's own strokes are 3 pixels thick, which softens the steepest gradient
                // a little: the estimate is within 30 % of the truth from 1 pixel up.
                assert!(
                    (q.blur_sigma / sigma - 1.0).abs() < 0.3,
                    "sigma {sigma}: estimated {}",
                    q.blur_sigma
                );
            }
        }
    }

    #[test]
    fn contrast_and_brightness_are_measured_and_flagged() {
        for (ink, paper, low_contrast, dark) in [
            (20, 240, false, false),
            (110, 150, true, false),
            (0, 90, false, true),
        ] {
            let q = assess(&text_page(300, 200, ink, paper)).unwrap();
            assert_eq!(
                q.flags.contains(Flags::LOW_CONTRAST),
                low_contrast,
                "{ink}/{paper}: {q:?}"
            );
            assert_eq!(q.flags.contains(Flags::DARK), dark, "{ink}/{paper}: {q:?}");
            assert!(
                (q.ink_level - f64::from(ink)).abs() < 1.0
                    && (q.paper_level - f64::from(paper)).abs() < 1.0
            );
        }
    }

    #[test]
    fn a_shadow_is_uneven_illumination() {
        let clean = text_page(480, 320, 20, 240);
        let shaded: Vec<u8> = clean
            .as_raw()
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                let x = (i % 480) as f64 / 480.0;
                (f64::from(v) * (1.0 - 0.6 * x)).round() as u8
            })
            .collect();
        let q = assess(&Image::from_raw(480, 320, shaded).unwrap()).unwrap();
        assert!(q.unevenness > 0.4, "{q:?}");
        assert!(q.flags.contains(Flags::UNEVEN_ILLUMINATION), "{q:?}");
        // Flattening repairs it.
        let flat = crate::illum::flatten_illumination(
            &Image::from_raw(
                480,
                320,
                clean
                    .as_raw()
                    .iter()
                    .enumerate()
                    .map(|(i, &v)| {
                        (f64::from(v) * (1.0 - 0.6 * (i % 480) as f64 / 480.0)).round() as u8
                    })
                    .collect(),
            )
            .unwrap(),
            32,
        )
        .unwrap();
        assert!(assess(&flat).unwrap().unevenness < 0.1);
    }

    #[test]
    fn small_text_is_flagged() {
        // Stems 5 pixels tall.
        let mut img = Image::<Grey>::filled(400, 200, 240).unwrap();
        for line in 0..10 {
            for stem in 0..40 {
                for y in 0..5 {
                    img.row_mut(10 + line * 14 + y)[(10 + stem * 9) as usize] = 20;
                    img.row_mut(10 + line * 14 + y)[(11 + stem * 9) as usize] = 20;
                }
            }
        }
        let q = assess(&img).unwrap();
        assert!((q.text_height - 5.0).abs() < 0.5, "{q:?}");
        assert!(q.flags.contains(Flags::LOW_RESOLUTION), "{q:?}");
    }
}
