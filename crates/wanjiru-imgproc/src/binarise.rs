//! Turning grey into ink and paper: a global threshold (Otsu's), a fixed threshold, and Sauvola's
//! local one.
//!
//! A binary image is a [`Grey`] image whose samples are 0 (ink) and 255 (paper). Ink is the dark side:
//! a pixel is ink when `value <= threshold`. This is the opposite polarity to OpenCV's and
//! scikit-image's masks (where the foreground is `value > threshold`); the thresholds themselves are
//! the same numbers.
//!
//! Everything here is integer arithmetic, or `+ - * / sqrt` on doubles in a fixed order, so the results
//! are the same on every platform.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "sums over at most 2^28 pixels of 8-bit samples are below 2^36, and their squares below 2^44, \
              so every conversion to f64 is exact; the narrowing casts are of values known to be in range"
)]

use wanjiru_types::Result;

use crate::buffer::{Grey, Image, try_filled};
use crate::util::bad_argument;

/// The number of pixels at each of the 256 levels.
#[must_use]
pub fn histogram(img: &Image<Grey>) -> [u32; 256] {
    // Four partial histograms break the dependency between successive increments of the same bin.
    let mut parts = [[0_u32; 256]; 4];
    let mut chunks = img.as_raw().chunks_exact(4);
    for c in &mut chunks {
        for (part, &v) in parts.iter_mut().zip(c) {
            part[usize::from(v)] += 1;
        }
    }
    for &v in chunks.remainder() {
        parts[0][usize::from(v)] += 1;
    }
    let mut out = [0_u32; 256];
    for (level, slot) in out.iter_mut().enumerate() {
        *slot = parts[0][level] + parts[1][level] + parts[2][level] + parts[3][level];
    }
    out
}

/// Otsu's threshold of a histogram: the level `t` that maximises the variance between the pixels
/// `<= t` and the pixels `> t`. Among equal maxima (up to a relative `1e-12`, the rounding of the
/// arithmetic) the lowest level wins, so a two-valued image gets its lower value. An image with a
/// single level has no two classes: the result is that level minus one (255 gives 254: no ink, 0 gives
/// 0: all ink).
#[must_use]
pub fn otsu_from_histogram(hist: &[u32; 256]) -> u8 {
    let total: u64 = hist.iter().map(|&n| u64::from(n)).sum();
    let sum_all: u64 = hist
        .iter()
        .enumerate()
        .map(|(level, &n)| level as u64 * u64::from(n))
        .sum();
    let (mut n0, mut s0) = (0_u64, 0_u64);
    let mut best = -1.0_f64;
    let mut best_level = None;
    for (level, &n) in hist.iter().enumerate().take(255) {
        n0 += u64::from(n);
        s0 += level as u64 * u64::from(n);
        let n1 = total - n0;
        if n0 == 0 || n1 == 0 {
            continue;
        }
        let d = s0 as f64 / n0 as f64 - (sum_all - s0) as f64 / n1 as f64;
        let between = n0 as f64 * n1 as f64 * d * d;
        if between > best * (1.0 + 1e-12) {
            best = between;
            best_level = Some(level as u8);
        }
    }
    best_level.unwrap_or_else(|| {
        let only = hist.iter().position(|&n| n > 0).unwrap_or(0) as u8;
        only.saturating_sub(1)
    })
}

/// Otsu's threshold of an image (see [`otsu_from_histogram`]).
#[must_use]
pub fn otsu_threshold(img: &Image<Grey>) -> u8 {
    otsu_from_histogram(&histogram(img))
}

/// The binary image of `img`: ink (0) where `value <= level`, paper (255) elsewhere.
pub fn threshold(img: &Image<Grey>, level: u8) -> Result<Image<Grey>> {
    let mut out = Image::<Grey>::new(img.width(), img.height())?;
    for (dst, &v) in out.as_raw_mut().iter_mut().zip(img.as_raw()) {
        *dst = if v <= level { 0 } else { 255 };
    }
    Ok(out)
}

/// Sums and sums of squares over rectangles, from two integral images with a zero row and column
/// before the first.
pub(crate) struct Integral {
    stride: usize,
    sum: Vec<u64>,
    square: Vec<u64>,
}

impl Integral {
    pub(crate) fn new(img: &Image<Grey>) -> Result<Self> {
        let (w, h) = (img.width() as usize, img.height() as usize);
        let stride = w + 1;
        let mut sum = try_filled(stride * (h + 1), 0_u64)?;
        let mut square = try_filled(stride * (h + 1), 0_u64)?;
        for y in 0..h {
            let row = img.row(y as u32);
            let (mut run, mut run_sq) = (0_u64, 0_u64);
            let (above, below) = sum.split_at_mut((y + 1) * stride);
            let (above_sq, below_sq) = square.split_at_mut((y + 1) * stride);
            let prev = &above[y * stride..];
            let prev_sq = &above_sq[y * stride..];
            for x in 0..w {
                let v = u64::from(row[x]);
                run += v;
                run_sq += v * v;
                below[x + 1] = prev[x + 1] + run;
                below_sq[x + 1] = prev_sq[x + 1] + run_sq;
            }
        }
        Ok(Self {
            stride,
            sum,
            square,
        })
    }

    /// `(sum, sum of squares)` over the pixels `x0 <= x < x1`, `y0 <= y < y1`.
    #[inline]
    pub(crate) fn window(&self, x0: usize, y0: usize, x1: usize, y1: usize) -> (u64, u64) {
        let stride = self.stride;
        let at = |x: usize, y: usize| (self.sum[y * stride + x], self.square[y * stride + x]);
        let (top_left, top_left_sq) = at(x0, y0);
        let (top_right, top_right_sq) = at(x1, y0);
        let (bottom_left, bottom_left_sq) = at(x0, y1);
        let (bottom_right, bottom_right_sq) = at(x1, y1);
        (
            (bottom_right + top_left) - (top_right + bottom_left),
            (bottom_right_sq + top_left_sq) - (top_right_sq + bottom_left_sq),
        )
    }
}

/// Sauvola's local threshold, `T = m (1 + k (s / r - 1))`, where `m` and `s` are the mean and the
/// standard deviation of the `window x window` square around the pixel and `r` is the largest
/// standard deviation expected (128 for 8-bit text). A pixel is ink when `value <= T`. Windows are
/// clipped at the edges of the image: `m` and `s` are taken over the pixels that exist.
///
/// `window` must be odd and between 3 and 2049, `k` in `[0, 1]`, `r` in `(0, 255]`; otherwise the
/// error is `WNJ-E1009`.
pub fn sauvola(img: &Image<Grey>, window: u32, k: f64, r: f64) -> Result<Image<Grey>> {
    if !(3..=2049).contains(&window) || window % 2 == 0 {
        return Err(bad_argument(format!(
            "a Sauvola window must be odd and in 3..=2049, not {window}"
        )));
    }
    if !(0.0..=1.0).contains(&k) {
        return Err(bad_argument(format!(
            "Sauvola's k must be in [0, 1], not {k}"
        )));
    }
    if !(r > 0.0 && r <= 255.0) {
        return Err(bad_argument(format!(
            "Sauvola's r must be in (0, 255], not {r}"
        )));
    }
    let (width, height) = (img.width() as usize, img.height() as usize);
    let half = (window / 2) as usize;
    let integral = Integral::new(img)?;
    let mut out = Image::<Grey>::new(img.width(), img.height())?;
    for y in 0..height {
        let (y0, y1) = (y.saturating_sub(half), (y + half + 1).min(height));
        let src = img.row(y as u32);
        let dst = out.row_mut(y as u32);
        for x in 0..width {
            let (x0, x1) = (x.saturating_sub(half), (x + half + 1).min(width));
            let count = ((x1 - x0) * (y1 - y0)) as f64;
            let (sum, squares) = integral.window(x0, y0, x1, y1);
            let mean = sum as f64 / count;
            let variance = (squares as f64 / count - mean * mean).max(0.0);
            let t = mean * (1.0 + k * (variance.sqrt() / r - 1.0));
            dst[x] = if f64::from(src[x]) <= t { 0 } else { 255 };
        }
    }
    Ok(out)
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

    fn image(w: u32, h: u32, f: impl Fn(u32, u32) -> u8) -> Image<Grey> {
        let data = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| f(x, y))
            .collect();
        Image::from_raw(w, h, data).unwrap()
    }

    #[test]
    fn histogram_counts_every_pixel() {
        let img = image(7, 5, |x, y| (x * 40 + y) as u8);
        let hist = histogram(&img);
        assert_eq!(hist.iter().map(|&n| u64::from(n)).sum::<u64>(), 35);
        for &v in img.as_raw() {
            assert!(hist[usize::from(v)] > 0);
        }
        // Lengths that are not a multiple of the four partial histograms.
        for len in 1..=9_u32 {
            let img = image(len, 1, |x, _| x as u8);
            let h = histogram(&img);
            assert_eq!(h.iter().sum::<u32>(), len);
            assert!((0..len).all(|i| h[i as usize] == 1));
        }
    }

    #[test]
    fn otsu_splits_two_clusters_and_takes_the_lower_value_of_a_two_valued_image() {
        let img = image(10, 10, |x, _| if x < 5 { 30 } else { 200 });
        assert_eq!(otsu_threshold(&img), 30);
        let img = image(10, 10, |x, _| {
            if x < 5 {
                30 + (x as u8)
            } else {
                190 + (x as u8)
            }
        });
        let t = otsu_threshold(&img);
        assert!((34..190).contains(&t), "{t}");
    }

    #[test]
    fn a_single_level_has_no_two_classes() {
        for (v, t) in [(0_u8, 0_u8), (1, 0), (128, 127), (254, 253), (255, 254)] {
            assert_eq!(
                otsu_threshold(&Image::<Grey>::filled(5, 3, v).unwrap()),
                t,
                "level {v}"
            );
        }
    }

    #[test]
    fn threshold_marks_the_dark_side_as_ink() {
        let img = image(4, 1, |x, _| [0, 99, 100, 255][x as usize]);
        assert_eq!(threshold(&img, 99).unwrap().as_raw(), &[0, 0, 255, 255]);
        assert_eq!(threshold(&img, 0).unwrap().as_raw(), &[0, 255, 255, 255]);
        assert_eq!(threshold(&img, 255).unwrap().as_raw(), &[0, 0, 0, 0]);
    }

    #[test]
    fn integral_windows_match_direct_sums() {
        let img = image(9, 6, |x, y| (x * 29 + y * 53 + 7) as u8);
        let integral = Integral::new(&img).unwrap();
        for (x0, y0, x1, y1) in [
            (0, 0, 9, 6),
            (2, 1, 5, 4),
            (0, 0, 1, 1),
            (8, 5, 9, 6),
            (3, 3, 3, 5),
        ] {
            let (mut s, mut q) = (0_u64, 0_u64);
            for y in y0..y1 {
                for x in x0..x1 {
                    let v = u64::from(img.row(y as u32)[x]);
                    s += v;
                    q += v * v;
                }
            }
            assert_eq!(
                integral.window(x0, y0, x1, y1),
                (s, q),
                "{x0},{y0}..{x1},{y1}"
            );
        }
    }

    #[test]
    fn sauvola_finds_dark_strokes_on_a_gradient_that_defeats_a_global_threshold() {
        // Paper brightness falls from 250 to 120 across the page; a stroke 60 levels darker than paper.
        let img = image(60, 20, |x, y| {
            let paper = 250 - (x * 130 / 59) as i32;
            let ink = y == 10 || x % 15 == 7;
            (if ink { paper - 60 } else { paper }) as u8
        });
        let bin = sauvola(&img, 15, 0.2, 128.0).unwrap();
        for y in 0..20_u32 {
            for x in 0..60_u32 {
                let ink = y == 10 || x % 15 == 7;
                let got = bin.row(y)[x as usize] == 0;
                // Away from the border of the page the answer is exact on this synthetic page.
                if (8..52).contains(&x) && (4..16).contains(&y) {
                    assert_eq!(got, ink, "({x}, {y})");
                }
            }
        }
    }

    #[test]
    fn sauvola_arguments_are_checked() {
        let img = Image::<Grey>::filled(8, 8, 100).unwrap();
        for (w, k, r) in [
            (2, 0.2, 128.0),
            (4, 0.2, 128.0),
            (2051, 0.2, 128.0),
            (5, -0.1, 128.0),
            (5, 1.1, 128.0),
            (5, f64::NAN, 128.0),
            (5, 0.2, 0.0),
            (5, 0.2, 300.0),
            (5, 0.2, f64::NAN),
        ] {
            let e = sauvola(&img, w, k, r).unwrap_err();
            assert_eq!(
                e.code(),
                wanjiru_types::codes::IMAGE_ARGUMENT,
                "window {w} k {k} r {r}"
            );
        }
        assert!(sauvola(&img, 3, 0.0, 1.0).is_ok());
        assert!(sauvola(&img, 2049, 1.0, 255.0).is_ok());
    }

    #[test]
    fn a_flat_page_is_all_paper_for_small_k() {
        // m = 100, s = 0: T = 100 (1 - k); with k = 0.2 that is 80, below every pixel.
        let img = Image::<Grey>::filled(20, 11, 100).unwrap();
        assert!(
            sauvola(&img, 5, 0.2, 128.0)
                .unwrap()
                .as_raw()
                .iter()
                .all(|&v| v == 255)
        );
    }
}
