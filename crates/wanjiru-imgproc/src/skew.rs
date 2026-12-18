//! How far a page is turned from the horizontal, to a few hundredths of a degree.
//!
//! A positive angle means the page is turned clockwise as it is shown: the baseline of a line of text
//! descends to the right, as when [`rotate()`](crate::rotate()) is given a positive angle. Rotating the page by the
//! negative of the estimate straightens it.
//!
//! The method is the projection profile, made precise in two steps.
//!
//! 1. *Where.* The page is cut into vertical strips of 8 columns and each strip is summed along the rows
//!    into a profile of "darkness" (`Otsu level + 1 - value` for the ink pixels, those at or below the
//!    level; 0 for the rest). Lines of text make these profiles peaky. For every angle on a grid of a quarter of a degree, each pair of
//!    strips is shifted against the others by the amount the angle implies (`x tan a` rows, rounded to a
//!    whole row), the profiles are added, and the sum of the squares of the result is the *energy* of that
//!    angle: it is largest where the lines of all the strips fall on each other. A parabola through the
//!    best angle and its two neighbours gives the peak to a few hundredths of a degree.
//! 2. *How exactly.* The strips are then registered against their own mean by Lucas-Kanade iterations: with
//!    the strips shifted by `x t` rows (fractional shifts, linear interpolation), the least-squares change of
//!    the slope `t` that makes each strip equal the mean is `-sum(x_s <A_s, D>) / (sum(x_s^2) |D|^2)`, where
//!    `A_s` is strip `s` as shifted and `D` the derivative of the mean. Four iterations converge from the
//!    grid's answer (which is within a tenth of a degree of the truth). This step does not suffer from the
//!    bias that makes a search over finely spaced angles pull small angles to zero.
//!
//! `confidence` is `(peak_ratio - 1) / 0.5` limited to `[0, 1]`, where `peak_ratio` is the energy at the
//! peak divided by the mean of the energies at the angles 1.5 degrees to either side: 1 means the energy
//! does not depend on the angle (a blank page, a photograph, a page too degraded to have lines), and
//! pages of text reach 1.3 to 2.8 on the corpus. The thresholds are calibrated on rendered pages
//! (`CONTRACT.md` says what that does and does not show).
//!
//! Integer arithmetic for the profiles and the energies; the refinement uses doubles with `+ - * /` only,
//! in a fixed order, and the deterministic `sin_cos` and `atan` of `wanjiru-math`: the result is the same on
//! every platform.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    reason = "indices are bounded by the image size (at most 2^28 pixels); shifts are bounded by the image \
              size times the tangent of 45 degrees; sums of 8-bit samples are exact in f64"
)]

use wanjiru_math::trig::{atan, sin_cos};
use wanjiru_types::Result;

use crate::binarise::{histogram, otsu_from_histogram};
use crate::buffer::{Grey, Image, try_filled};
use crate::util::bad_argument;

/// Columns per strip.
const STRIP: usize = 8;
/// Spacing of the angles of the first search, in degrees.
const GRID_STEP_DEGREES: f64 = 0.25;
/// Lucas-Kanade iterations.
const REFINEMENTS: usize = 4;
/// Distance from the peak at which the energy is compared with the peak's, in degrees.
const PEAK_OFFSET_DEGREES: f64 = 1.5;
/// Pages narrower than this many strips, or shorter than this many rows, are not estimated.
const MIN_STRIPS: usize = 8;
const MIN_ROWS: usize = 64;

/// The result of [`estimate_skew`].
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Skew {
    /// The angle of the page, in degrees, positive clockwise as shown, within the requested limit.
    pub angle_degrees: f64,
    /// 0 when the estimate means nothing (no ink, no lines) to 1 when it is solid; see the module
    /// documentation for what this is calibrated on.
    pub confidence: f64,
    /// The energy at the peak over the mean energy 1.5 degrees to either side (1 or more).
    pub peak_ratio: f64,
}

impl Skew {
    const NONE: Self = Self {
        angle_degrees: 0.0,
        confidence: 0.0,
        peak_ratio: 1.0,
    };
}

/// Strip profiles: `profiles[s * rows + y]` is the darkness of the 8 pixels of row `y` in strip `s`.
fn strip_profiles(img: &Image<Grey>, strips: usize, level: u8) -> Result<(Vec<u16>, u64)> {
    let rows = img.height() as usize;
    let mut profiles = try_filled(strips * rows, 0_u16)?;
    let mut total = 0_u64;
    for y in 0..rows {
        let row = img.row(y as u32);
        for (s, chunk) in row.chunks_exact(STRIP).take(strips).enumerate() {
            let mut sum = 0_u16;
            for &v in chunk {
                sum += (u16::from(level) + 1).saturating_sub(u16::from(v));
            }
            profiles[s * rows + y] = sum;
            total += u64::from(sum);
        }
    }
    Ok((profiles, total))
}

/// Pairs of strips added: 16 columns per strip, for the search over the grid of angles.
struct Coarse {
    rows: usize,
    data: Vec<u16>,
    /// Horizontal position of each coarse strip's centre, from the centre of the strips.
    centres: Vec<f64>,
}

impl Coarse {
    fn new(profiles: &[u16], strips: usize, rows: usize) -> Result<Self> {
        let n = strips / 2;
        let mut data = try_filled(n * rows, 0_u16)?;
        for s in 0..n {
            let (a, b) = (
                &profiles[2 * s * rows..(2 * s + 1) * rows],
                &profiles[(2 * s + 1) * rows..(2 * s + 2) * rows],
            );
            for ((d, &p), &q) in data[s * rows..(s + 1) * rows].iter_mut().zip(a).zip(b) {
                *d = p + q;
            }
        }
        let width = (n * 2 * STRIP) as f64;
        let centres = (0..n)
            .map(|s| (s as f64 + 0.5) * (2 * STRIP) as f64 - width / 2.0)
            .collect();
        Ok(Self {
            rows,
            data,
            centres,
        })
    }

    /// The energy of the profile sum when strip `s` is moved by `round(x_s tan a)` rows.
    fn energy(&self, angle_degrees: f64, bins: &mut Vec<u32>) -> u128 {
        let (sin, cos) = sin_cos(angle_degrees.to_radians());
        let slope = sin / cos;
        let shift = |x: f64| (x * slope).round() as isize;
        let (first, last) = (self.centres[0], self.centres[self.centres.len() - 1]);
        let margin = shift(first).abs().max(shift(last).abs()) as usize;
        bins.clear();
        bins.resize(self.rows + 2 * margin, 0);
        for (s, &x) in self.centres.iter().enumerate() {
            let start = (margin as isize - shift(x)) as usize;
            let src = &self.data[s * self.rows..(s + 1) * self.rows];
            for (b, &p) in bins[start..start + self.rows].iter_mut().zip(src) {
                *b += u32::from(p);
            }
        }
        bins.iter()
            .map(|&b| u128::from(u64::from(b) * u64::from(b)))
            .sum()
    }
}

/// `out[b]` is the profile at row `b - offset + shift`, interpolated linearly (zero outside the page).
fn shifted_row(profile: &[u16], shift: f64, offset: usize, out: &mut [f64]) {
    let q = shift.floor();
    let f = shift - q;
    let first_bin = (offset as isize - q as isize) as usize; // the bin of row 0
    let rows = profile.len();
    out.fill(0.0);
    out[first_bin - 1] = f * f64::from(profile[0]);
    for ((o, &p0), &p1) in out[first_bin..first_bin + rows - 1]
        .iter_mut()
        .zip(profile)
        .zip(&profile[1..])
    {
        *o = (1.0 - f) * f64::from(p0) + f * f64::from(p1);
    }
    out[first_bin + rows - 1] = (1.0 - f) * f64::from(profile[rows - 1]);
}

/// Lucas-Kanade registration of the strips against their mean, from `start` (a slope, the tangent of the
/// angle) to a refined slope, never beyond `limit`.
fn refine(profiles: &[u16], strips: usize, rows: usize, start: f64, limit: f64) -> Result<f64> {
    let centres: Vec<f64> = (0..strips)
        .map(|s| (s as f64 + 0.5) * STRIP as f64 - (strips * STRIP) as f64 / 2.0)
        .collect();
    let sum_centres_squared: f64 = centres.iter().map(|x| x * x).sum();
    let reach = centres[strips - 1] * limit;
    let offset = reach.ceil() as usize + 4;
    let bins = rows + 2 * offset;
    let mut mean = try_filled(bins, 0.0_f64)?;
    let mut derivative = try_filled(bins, 0.0_f64)?;
    let mut row = try_filled(bins, 0.0_f64)?;
    let mut slope = start.clamp(-limit, limit);
    for _ in 0..REFINEMENTS {
        mean.fill(0.0);
        for (s, &x) in centres.iter().enumerate() {
            shifted_row(
                &profiles[s * rows..(s + 1) * rows],
                x * slope,
                offset,
                &mut row,
            );
            for (m, &a) in mean.iter_mut().zip(&row) {
                *m += a;
            }
        }
        let inverse = 1.0 / strips as f64;
        for m in &mut mean {
            *m *= inverse;
        }
        for b in 1..bins - 1 {
            derivative[b] = (mean[b + 1] - mean[b - 1]) * 0.5;
        }
        let sum_derivative_squared: f64 = derivative.iter().map(|d| d * d).sum();
        let denominator = sum_centres_squared * sum_derivative_squared;
        if denominator == 0.0 {
            break;
        }
        let mut numerator = 0.0;
        for (s, &x) in centres.iter().enumerate() {
            shifted_row(
                &profiles[s * rows..(s + 1) * rows],
                x * slope,
                offset,
                &mut row,
            );
            let dot: f64 = row.iter().zip(&derivative).map(|(a, d)| a * d).sum();
            numerator += x * dot;
        }
        slope = (slope - numerator / denominator).clamp(-limit, limit);
    }
    Ok(slope)
}

/// Estimate the skew of a page, searching `-max_angle_degrees ..= max_angle_degrees`.
///
/// `max_angle_degrees` must be in `(0, 45]`; otherwise the error is `WNJ-E1009`. A page smaller than 64
/// pixels in either direction, or without ink, gives angle 0 with confidence 0.
pub fn estimate_skew(img: &Image<Grey>, max_angle_degrees: f64) -> Result<Skew> {
    if !(max_angle_degrees > 0.0 && max_angle_degrees <= 45.0) {
        return Err(bad_argument(format!(
            "the largest skew angle to search must be in (0, 45] degrees, not {max_angle_degrees}"
        )));
    }
    let (width, rows) = (img.width() as usize, img.height() as usize);
    let strips = width / STRIP;
    if strips < MIN_STRIPS || rows < MIN_ROWS {
        return Ok(Skew::NONE);
    }
    let hist = histogram(img);
    if hist.iter().filter(|&&n| n > 0).count() < 2 {
        return Ok(Skew::NONE);
    }
    let level = otsu_from_histogram(&hist);
    let (profiles, total) = strip_profiles(img, strips, level)?;
    if total == 0 {
        return Ok(Skew::NONE);
    }

    // Step 1: the grid of angles.
    let coarse = Coarse::new(&profiles, strips, rows)?;
    let mut bins = Vec::new();
    let steps = (max_angle_degrees / GRID_STEP_DEGREES).floor() as i32;
    let energies: Vec<u128> = (-steps..=steps)
        .map(|k| coarse.energy(f64::from(k) * GRID_STEP_DEGREES, &mut bins))
        .collect();
    let mut best = 0;
    for (i, &e) in energies.iter().enumerate() {
        if e > energies[best] {
            best = i;
        }
    }
    let mut peak = f64::from(best as i32 - steps) * GRID_STEP_DEGREES;
    if best > 0 && best + 1 < energies.len() {
        let (y0, y1, y2) = (
            energies[best - 1] as f64,
            energies[best] as f64,
            energies[best + 1] as f64,
        );
        let curvature = y0 - 2.0 * y1 + y2;
        if curvature != 0.0 {
            peak += GRID_STEP_DEGREES * 0.5 * (y0 - y2) / curvature;
        }
    }

    // How much the angle matters: the energy at the peak against the energy a little way off.
    let at_peak = coarse.energy(peak, &mut bins) as f64;
    let off = (coarse.energy(peak - PEAK_OFFSET_DEGREES, &mut bins) as f64
        + coarse.energy(peak + PEAK_OFFSET_DEGREES, &mut bins) as f64)
        * 0.5;
    let peak_ratio = if off > 0.0 {
        (at_peak / off).max(1.0)
    } else {
        1.0
    };

    // Step 2: registration of the strips.
    let limit = {
        let (s, c) = sin_cos((max_angle_degrees + 0.5).min(80.0).to_radians());
        s / c
    };
    let start = {
        let (s, c) = sin_cos(peak.to_radians());
        s / c
    };
    let slope = refine(&profiles, strips, rows, start, limit)?;
    let angle = atan(slope)
        .to_degrees()
        .clamp(-max_angle_degrees, max_angle_degrees);
    Ok(Skew {
        angle_degrees: angle,
        confidence: ((peak_ratio - 1.0) / 0.5).clamp(0.0, 1.0),
        peak_ratio,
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
    use crate::rotate::{Canvas, Interpolation, rotate};
    use wanjiru_types::{Page, Source};

    /// A synthetic page of text lines: words of strokes (some taller) on a fixed pitch.
    fn page(width: u32, height: u32) -> Image<Grey> {
        let mut img = Image::<Grey>::filled(width, height, 255).unwrap();
        let mut state = 0x2545_f491_u32;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        let mut base = 30;
        while base + 20 < height {
            let mut x = 40;
            while x + 30 < width - 40 {
                let len = 4 + next() % 24;
                for column in x..x + len {
                    let top = if next() % 7 == 0 { 18 } else { 12 };
                    for y in base + 18 - top..base + 18 {
                        img.row_mut(y)[column as usize] = 20;
                    }
                }
                x += len + 3 + next() % 6;
            }
            base += 30;
        }
        img
    }

    fn skew_of(img: &Image<Grey>) -> Skew {
        estimate_skew(img, 15.0).unwrap()
    }

    #[test]
    fn a_page_turned_by_a_known_angle_is_measured_with_the_right_sign() {
        let upright = page(800, 600);
        let base = skew_of(&upright);
        assert!(base.angle_degrees.abs() < 0.05, "{base:?}");
        assert!(base.confidence > 0.5, "{base:?}");
        for angle in [-9.8, -2.3, -0.4, 0.05, 0.31, 1.7, 6.0, 12.5] {
            let turned = rotate::<Grey, Source, Page>(
                &upright,
                angle,
                Interpolation::Bilinear,
                Canvas::Expand,
                255,
            )
            .unwrap()
            .0;
            let got = skew_of(&turned);
            assert!(
                (got.angle_degrees - angle).abs() < 0.08,
                "turned by {angle}: {got:?}"
            );
        }
    }

    #[test]
    fn undoing_the_estimate_straightens_the_page() {
        let upright = page(800, 600);
        let turned = rotate::<Grey, Source, Page>(
            &upright,
            4.2,
            Interpolation::Bilinear,
            Canvas::Expand,
            255,
        )
        .unwrap()
        .0;
        let est = skew_of(&turned).angle_degrees;
        let fixed = rotate::<Grey, Page, Source>(
            &turned,
            -est,
            Interpolation::Bilinear,
            Canvas::Expand,
            255,
        )
        .unwrap()
        .0;
        assert!(skew_of(&fixed).angle_degrees.abs() < 0.05);
    }

    #[test]
    fn blank_and_featureless_pages_have_no_confidence() {
        for v in [0_u8, 128, 255] {
            let s = skew_of(&Image::<Grey>::filled(400, 300, v).unwrap());
            assert_eq!(s, Skew::NONE, "level {v}");
        }
        // Noise has ink but no lines.
        let mut state = 7_u32;
        let data = (0..400 * 300)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 24) as u8
            })
            .collect();
        let noise = Image::<Grey>::from_raw(400, 300, data).unwrap();
        assert!(skew_of(&noise).confidence < 0.2, "{:?}", skew_of(&noise));
    }

    #[test]
    fn small_pages_are_not_estimated() {
        for (w, h) in [(63, 400), (400, 63), (10, 10), (1, 1)] {
            assert_eq!(
                skew_of(&Image::<Grey>::filled(w, h, 255).unwrap()),
                Skew::NONE
            );
        }
    }

    #[test]
    fn the_search_range_is_respected_and_checked() {
        let upright = page(800, 600);
        let turned = rotate::<Grey, Source, Page>(
            &upright,
            8.0,
            Interpolation::Bilinear,
            Canvas::Expand,
            255,
        )
        .unwrap()
        .0;
        let limited = estimate_skew(&turned, 3.0).unwrap();
        assert!(limited.angle_degrees.abs() <= 3.0, "{limited:?}");
        for bad in [0.0, -1.0, 45.5, f64::NAN, f64::INFINITY] {
            let e = estimate_skew(&turned, bad).unwrap_err();
            assert_eq!(e.code(), wanjiru_types::codes::IMAGE_ARGUMENT, "{bad}");
        }
        assert!(estimate_skew(&turned, 45.0).is_ok());
        assert!(estimate_skew(&turned, 0.1).is_ok());
    }

    #[test]
    fn shifted_rows_interpolate_and_place_the_profile() {
        let profile = [0_u16, 10, 20, 30];
        let mut out = vec![0.0; 4 + 2 * 3];
        shifted_row(&profile, 0.0, 3, &mut out);
        assert_eq!(&out[3..7], &[0.0, 10.0, 20.0, 30.0]);
        shifted_row(&profile, 1.25, 3, &mut out);
        // out[b] = profile at b - 3 + 1.25.
        assert_eq!(out[1], 0.25 * 0.0);
        assert_eq!(out[2], 0.75 * 0.0 + 0.25 * 10.0);
        assert_eq!(out[3], 0.75 * 10.0 + 0.25 * 20.0);
        assert_eq!(out[4], 0.75 * 20.0 + 0.25 * 30.0);
        assert_eq!(out[5], 0.75 * 30.0);
        assert_eq!(out[6], 0.0);
    }
}
