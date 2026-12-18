//! Blurs: a Gaussian and a box (the mean over a window).
//!
//! Both are integer arithmetic, so the results are the same on every platform.
//!
//! # Gaussian
//!
//! `gaussian_blur(img, sigma)` is the separable convolution with the kernel
//! `exp(-i^2 / (2 sigma^2))`, `|i| <= floor(4 sigma + 0.5)`, the radius that SciPy's `gaussian_filter` uses
//! with its default `truncate = 4`. The weights are quantised to 16 bits so that they add up to exactly
//! 65536 (the taps are rounded so that their running sum stays within half a unit of the exact one; the centre
//! takes what is left). The horizontal pass keeps 8
//! bits of fraction (a `u16`), the vertical pass rounds to 8 bits, so a constant image stays exactly
//! constant and no pass can overflow. Outside the image the samples are the mirror image of the inside,
//! with the edge sample repeated (`d c b a | a b c d | d c b a`, SciPy's `reflect`), repeated as often as
//! the kernel needs. The result is within one level of SciPy's, which is computed in floating point.
//!
//! # Box
//!
//! `box_blur(img, window_x, window_y)` is the mean over the `window_x` by `window_y` rectangle whose
//! anchor is at `(window_x / 2, window_y / 2)` (the window is centred when its sides are odd; OpenCV's
//! convention for the others), clipped to the image: at an edge the mean is over the pixels that exist.
//! The mean is rounded half up, exactly.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "sizes are at most 2^28 pixels, kernels at most 513 taps; the narrowing casts are of values \
              bounded by the arithmetic described in the comments next to them"
)]

use wanjiru_math::special::exp;
use wanjiru_types::Result;

use crate::buffer::{Grey, Image, try_filled};
use crate::util::bad_argument;

/// The largest `sigma` accepted (a kernel of 513 taps).
pub const MAX_SIGMA: f64 = 64.0;
/// The largest side of a box window.
pub const MAX_BOX: u32 = 255;

/// The index of sample `i` of a row of `n` samples extended by reflection, edge sample repeated.
#[inline]
pub(crate) fn reflect(i: isize, n: usize) -> usize {
    let period = 2 * n as isize;
    let m = i.rem_euclid(period);
    if m < n as isize {
        m as usize
    } else {
        (period - 1 - m) as usize
    }
}

/// The Gaussian kernel of `sigma`: `kernel[i]` is the weight (out of 65536) of the taps `i` away from the
/// centre; the centre is `kernel[0]`. `kernel[0] + 2 * (kernel[1] + ...) == 65536`.
pub(crate) fn gaussian_kernel(sigma: f64) -> Result<Vec<u32>> {
    if !(sigma > 0.0 && sigma <= MAX_SIGMA) {
        return Err(bad_argument(format!(
            "sigma must be in (0, {MAX_SIGMA}], not {sigma}"
        )));
    }
    let radius = (4.0 * sigma + 0.5).floor() as usize;
    let denominator = 2.0 * sigma * sigma;
    let weights: Vec<f64> = (0..=radius)
        .map(|i| exp(-((i * i) as f64) / denominator))
        .collect();
    let mut total = weights[0];
    for w in &weights[1..] {
        total += 2.0 * w;
    }
    // The taps are rounded so that their running sum, from the outermost inwards, stays within half a
    // unit of the exact running sum: no tap is more than one unit off and the errors do not pile up on
    // the centre, which takes what is left.
    let scale = 65536.0 / total;
    let mut kernel = vec![0_u32; radius + 1];
    let (mut running, mut rounded_before) = (0.0_f64, 0_i64);
    for i in (1..=radius).rev() {
        running += weights[i] * scale;
        let rounded = (running + 0.5).floor() as i64;
        kernel[i] = (rounded - rounded_before) as u32;
        rounded_before = rounded;
    }
    let centre = 65536 - 2 * rounded_before;
    if centre <= 0 {
        return Err(bad_argument(format!(
            "sigma {sigma} gives a kernel that cannot be quantised"
        )));
    }
    kernel[0] = centre as u32;
    Ok(kernel)
}

/// Blur with a Gaussian of standard deviation `sigma` pixels; see the module documentation.
///
/// `sigma` must be in `(0, 64]`, else `WNJ-E1009`. A `sigma` below 0.125 has a radius of 0 and returns the
/// image unchanged.
pub fn gaussian_blur(img: &Image<Grey>, sigma: f64) -> Result<Image<Grey>> {
    let kernel = gaussian_kernel(sigma)?;
    let radius = kernel.len() - 1;
    let (width, height) = (img.width() as usize, img.height() as usize);
    if radius == 0 {
        return Ok(img.clone());
    }

    // Horizontal pass: rows to 16-bit samples with 8 bits of fraction.
    let mut mid = try_filled(width * height, 0_u16)?;
    let mut padded = try_filled(width + 2 * radius, 0_u8)?;
    let mut acc = try_filled(width, 0_u32)?;
    for (src, dst) in img
        .as_raw()
        .chunks_exact(width)
        .zip(mid.chunks_exact_mut(width))
    {
        padded[radius..radius + width].copy_from_slice(src);
        for k in 1..=radius {
            padded[radius - k] = src[reflect(-(k as isize), width)];
            padded[radius + width - 1 + k] = src[reflect((width - 1 + k) as isize, width)];
        }
        let centre = kernel[0];
        for (a, &c) in acc.iter_mut().zip(&padded[radius..radius + width]) {
            *a = centre * u32::from(c);
        }
        for (k, &weight) in kernel.iter().enumerate().skip(1) {
            let lo = &padded[radius - k..radius - k + width];
            let hi = &padded[radius + k..radius + k + width];
            for ((a, &l), &h) in acc.iter_mut().zip(lo).zip(hi) {
                // At most 65536 * 255 in total over the taps: no overflow.
                *a += weight * (u32::from(l) + u32::from(h));
            }
        }
        for (d, &a) in dst.iter_mut().zip(&acc) {
            *d = ((a + 128) >> 8) as u16;
        }
    }

    // Vertical pass: 16-bit rows to 8-bit rows.
    let mut out = try_filled(width * height, 0_u8)?;
    for (y, dst) in out.chunks_exact_mut(width).enumerate() {
        let row = |i: usize| &mid[i * width..(i + 1) * width];
        for (a, &c) in acc.iter_mut().zip(row(y)) {
            *a = kernel[0] * u32::from(c);
        }
        for (k, &weight) in kernel.iter().enumerate().skip(1) {
            let above = row(reflect(y as isize - k as isize, height));
            let below = row(reflect(y as isize + k as isize, height));
            for ((a, &l), &h) in acc.iter_mut().zip(above).zip(below) {
                // At most 65536 * 65280 in total over the taps: no overflow.
                *a += weight * (u32::from(l) + u32::from(h));
            }
        }
        for (d, &a) in dst.iter_mut().zip(&acc) {
            *d = ((a + (1 << 23)) >> 24) as u8;
        }
    }
    Image::from_raw(img.width(), img.height(), out)
}

/// A small amount added before truncating a product with a reciprocal, so that exact quotients (whose
/// product may come out a hair under the integer) are not rounded down. See [`box_blur`].
const RECIPROCAL_BIAS: f64 = 1.0 / 1_048_576.0;

/// The mean over a window, clipped to the image; see the module documentation.
///
/// Both sides of the window must be in `1..=255`, else `WNJ-E1009`.
///
/// The division by the number of pixels is done with a reciprocal in doubles. For a sum `v` below 2^24
/// and a count `d` below 2^16, `floor(v * (1 / d) + 2^-20)` is exactly `floor(v / d)`: the product is
/// within 2^-27 of `v / d`, and `v / d` is either an integer or at least `1 / d`, more than 2^-16,
/// below the next one.
pub fn box_blur(img: &Image<Grey>, window_x: u32, window_y: u32) -> Result<Image<Grey>> {
    for (name, w) in [("window_x", window_x), ("window_y", window_y)] {
        if !(1..=MAX_BOX).contains(&w) {
            return Err(bad_argument(format!(
                "{name} must be in 1..={MAX_BOX}, not {w}"
            )));
        }
    }
    let (width, height) = (img.width() as usize, img.height() as usize);
    let (wx, wy) = (window_x as usize, window_y as usize);
    let (ax, ay) = (wx / 2, wy / 2);

    // The window of column x is [lo, hi) with lo = x - ax and hi = lo + wx, clipped.
    let spans = |n: usize, w: usize, a: usize| -> Vec<(usize, usize)> {
        (0..n)
            .map(|i| (i.saturating_sub(a), (i + w - a).min(n)))
            .collect()
    };
    let columns = spans(width, wx, ax);
    let rows = spans(height, wy, ay);

    // Horizontal sums of every row: at most 255 * 255.
    let mut sums = try_filled(width * height, 0_u16)?;
    let mut prefix = try_filled(width + 1, 0_u32)?;
    for (src, dst) in img
        .as_raw()
        .chunks_exact(width)
        .zip(sums.chunks_exact_mut(width))
    {
        for (x, &v) in src.iter().enumerate() {
            prefix[x + 1] = prefix[x] + u32::from(v);
        }
        for (d, &(lo, hi)) in dst.iter_mut().zip(&columns) {
            *d = (prefix[hi] - prefix[lo]) as u16;
        }
    }

    // 1 / (columns in the window), for the reciprocal of the count.
    let column_reciprocal: Vec<f64> = columns
        .iter()
        .map(|&(lo, hi)| 1.0 / (hi - lo) as f64)
        .collect();
    let column_count: Vec<u32> = columns.iter().map(|&(lo, hi)| (hi - lo) as u32).collect();

    // Vertical sliding sums, at most 255 * 255 * 255 < 2^24.
    let mut out = try_filled(width * height, 0_u8)?;
    let mut column_sum = try_filled(width, 0_u32)?;
    let (mut top, mut bottom) = (0_usize, 0_usize);
    for (y, dst) in out.chunks_exact_mut(width).enumerate() {
        let (lo, hi) = rows[y];
        while bottom < hi {
            for (s, &v) in column_sum
                .iter_mut()
                .zip(&sums[bottom * width..(bottom + 1) * width])
            {
                *s += u32::from(v);
            }
            bottom += 1;
        }
        while top < lo {
            for (s, &v) in column_sum
                .iter_mut()
                .zip(&sums[top * width..(top + 1) * width])
            {
                *s -= u32::from(v);
            }
            top += 1;
        }
        let height_count = (hi - lo) as u32;
        let height_reciprocal = 1.0 / f64::from(height_count);
        for (((d, &s), &c), &r) in dst
            .iter_mut()
            .zip(&column_sum)
            .zip(&column_count)
            .zip(&column_reciprocal)
        {
            let count = c * height_count;
            let value = s + (count >> 1);
            *d = (f64::from(value) * (r * height_reciprocal) + RECIPROCAL_BIAS) as u8;
        }
    }
    Image::from_raw(img.width(), img.height(), out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn random(width: u32, height: u32, seed: u32) -> Image<Grey> {
        let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
        let data = (0..width * height)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state >> 7) as u8
            })
            .collect();
        Image::from_raw(width, height, data).unwrap()
    }

    #[test]
    fn reflection_matches_the_definition() {
        // n = 4: ... 1 0 | 0 1 2 3 | 3 2 1 0 | 0 1 ... with period 8.
        let pattern = [0_usize, 1, 2, 3, 3, 2, 1, 0];
        for i in -20_isize..20 {
            assert_eq!(reflect(i, 4), pattern[i.rem_euclid(8) as usize], "{i}");
        }
        for (i, want) in [(-1, 0), (-2, 1), (-4, 3), (4, 3), (5, 2), (8, 0)] {
            assert_eq!(reflect(i, 4), want, "{i}");
        }
        assert_eq!(reflect(-3, 1), 0);
        assert_eq!(reflect(9, 1), 0);
    }

    #[test]
    fn kernels_add_up_to_65536_and_are_bell_shaped() {
        for sigma in [0.125, 0.5, 1.0, 1.5, 2.0, 3.7, 8.0, 31.0, 64.0] {
            let k = gaussian_kernel(sigma).unwrap();
            let total: u64 =
                u64::from(k[0]) + 2 * k[1..].iter().map(|&q| u64::from(q)).sum::<u64>();
            assert_eq!(total, 65536, "sigma {sigma}");
            assert_eq!(
                k.len() - 1,
                (4.0 * sigma + 0.5).floor() as usize,
                "sigma {sigma}"
            );
            // Bell shaped: decreasing, but for the rounding of nearly equal taps (one unit).
            assert!(
                k.windows(2).all(|w| w[0] + 1 >= w[1]),
                "sigma {sigma}: not decreasing"
            );
        }
        assert_eq!(gaussian_kernel(0.1).unwrap(), vec![65536]);
        // sigma = 1: radius 4; the weights of exp(-i^2 / 2), normalised.
        assert_eq!(
            gaussian_kernel(1.0).unwrap(),
            vec![26146, 15857, 3539, 290, 9]
        );
    }

    #[test]
    fn kernels_equal_those_of_the_decimal_arithmetic_program() {
        // `tests/golden/blur.txt` holds the half kernels that `tools/oracles/make_imgproc_vectors.py` computed
        // from the definition in 60-digit decimal arithmetic (after checking that no running sum is within
        // 1e-7 of a rounding tie, so that the doubles of this program cannot round differently).
        let text = include_str!("../tests/golden/blur.txt");
        let mut lines = text.lines();
        let mut checked = 0;
        while let Some(line) = lines.next() {
            let Some(rest) = line.strip_prefix("case kernel-") else {
                continue;
            };
            let sigma: f64 = rest
                .split(' ')
                .find_map(|kv| kv.strip_prefix("sigma="))
                .expect("a sigma")
                .parse()
                .expect("a number");
            let want: Vec<u32> = lines
                .next()
                .and_then(|l| l.strip_prefix("kernel32 "))
                .expect("a kernel line")
                .split(' ')
                .map(|t| t.parse().expect("an integer"))
                .collect();
            assert_eq!(gaussian_kernel(sigma).unwrap(), want, "sigma {sigma}");
            checked += 1;
        }
        assert!(checked >= 15, "kernels checked: {checked}");
    }

    #[test]
    fn hostile_sigmas_are_refused() {
        let img = Image::<Grey>::filled(8, 8, 1).unwrap();
        for sigma in [
            0.0,
            -1.0,
            64.001,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            let e = gaussian_blur(&img, sigma).unwrap_err();
            assert_eq!(e.code(), wanjiru_types::codes::IMAGE_ARGUMENT, "{sigma}");
        }
        assert!(gaussian_blur(&img, 64.0).is_ok());
    }

    #[test]
    fn a_constant_image_stays_exactly_constant() {
        for (w, h) in [(1, 1), (1, 9), (9, 1), (5, 7), (40, 30)] {
            for v in [0_u8, 1, 127, 128, 254, 255] {
                let img = Image::<Grey>::filled(w, h, v).unwrap();
                for sigma in [0.3, 1.0, 2.5, 9.0] {
                    assert_eq!(
                        gaussian_blur(&img, sigma).unwrap(),
                        img,
                        "{w}x{h} v={v} sigma={sigma}"
                    );
                }
            }
        }
    }

    #[test]
    fn small_sigma_is_the_identity() {
        let img = random(17, 11, 3);
        assert_eq!(gaussian_blur(&img, 0.1).unwrap(), img);
    }

    #[test]
    fn the_response_to_an_impulse_is_symmetric_and_keeps_the_light() {
        let mut img = Image::<Grey>::filled(41, 41, 0).unwrap();
        img.row_mut(20)[20] = 255;
        let out = gaussian_blur(&img, 2.0).unwrap();
        for d in 0..=20_u32 {
            for e in 0..=20_u32 {
                let v = out.row(20 + d)[(20 + e) as usize];
                assert_eq!(v, out.row(20 - d)[(20 + e) as usize]);
                assert_eq!(v, out.row(20 + d)[(20 - e) as usize]);
                assert_eq!(v, out.row(e + 20)[(d + 20) as usize], "transpose symmetry");
            }
        }
        let sum: u32 = out.as_raw().iter().map(|&v| u32::from(v)).sum();
        // 255 spread over a few hundred pixels, each rounded: the total stays within rounding.
        assert!((200..=320).contains(&sum), "{sum}");
        assert!(
            out.row(20)[20] >= 6 && out.row(20)[20] <= 12,
            "{}",
            out.row(20)[20]
        );
    }

    /// The Gaussian blur in floating point, as the definition says.
    fn gaussian_reference(img: &Image<Grey>, sigma: f64) -> Vec<f64> {
        let radius = (4.0 * sigma + 0.5).floor() as isize;
        let weights: Vec<f64> = (-radius..=radius)
            .map(|i| (-((i * i) as f64) / (2.0 * sigma * sigma)).exp())
            .collect();
        let total: f64 = weights.iter().sum();
        let (w, h) = (img.width() as usize, img.height() as usize);
        let at = |x: isize, y: isize| f64::from(img.row(reflect(y, h) as u32)[reflect(x, w)]);
        let mut mid = vec![0.0; w * h];
        for y in 0..h {
            for x in 0..w {
                mid[y * w + x] = (-radius..=radius)
                    .map(|i| weights[(i + radius) as usize] * at(x as isize + i, y as isize))
                    .sum::<f64>()
                    / total;
            }
        }
        let mut out = vec![0.0; w * h];
        for y in 0..h {
            for x in 0..w {
                out[y * w + x] = (-radius..=radius)
                    .map(|i| {
                        weights[(i + radius) as usize] * mid[reflect(y as isize + i, h) * w + x]
                    })
                    .sum::<f64>()
                    / total;
            }
        }
        out
    }

    #[test]
    fn the_blur_is_within_a_level_of_the_floating_point_definition() {
        for (i, &(w, h, sigma)) in [
            (30, 20, 1.0),
            (23, 31, 2.0),
            (7, 5, 3.0),
            (3, 40, 0.8),
            (50, 9, 5.5),
            (1, 12, 2.0),
        ]
        .iter()
        .enumerate()
        {
            let img = random(w, h, i as u32 + 10);
            let got = gaussian_blur(&img, sigma).unwrap();
            let want = gaussian_reference(&img, sigma);
            for (g, x) in got.as_raw().iter().zip(&want) {
                assert!(
                    (f64::from(*g) - x).abs() <= 0.6,
                    "{w}x{h} sigma {sigma}: {g} vs {x}"
                );
            }
        }
    }

    /// The mean over the clipped window, by the definition.
    fn box_reference(img: &Image<Grey>, wx: usize, wy: usize) -> Vec<u8> {
        let (w, h) = (img.width() as usize, img.height() as usize);
        let (ax, ay) = (wx / 2, wy / 2);
        let mut out = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let (mut sum, mut count) = (0_u64, 0_u64);
                for yy in y.saturating_sub(ay)..(y + wy - ay).min(h) {
                    for xx in x.saturating_sub(ax)..(x + wx - ax).min(w) {
                        sum += u64::from(img.row(yy as u32)[xx]);
                        count += 1;
                    }
                }
                out.push(((sum + count / 2) / count) as u8);
            }
        }
        out
    }

    #[test]
    fn box_blur_equals_the_definition() {
        let sizes = [(1, 1), (1, 6), (6, 1), (9, 8), (33, 21), (64, 3)];
        let windows = [1, 2, 3, 4, 5, 8, 17, 31, 64, 255];
        let mut cases = 0;
        for (i, &(w, h)) in sizes.iter().enumerate() {
            let img = random(w, h, i as u32 + 40);
            for &wx in &windows {
                for &wy in &[1, 2, 3, 7, 16, 31, 255] {
                    let got = box_blur(&img, wx, wy).unwrap();
                    assert_eq!(
                        got.as_raw(),
                        &box_reference(&img, wx as usize, wy as usize)[..],
                        "{w}x{h} window {wx}x{wy}"
                    );
                    cases += 1;
                }
            }
        }
        assert!(cases > 300);
    }

    #[test]
    fn box_blur_of_extreme_images_is_exact() {
        // All 255 with the largest window: the mean is 255 exactly (a reciprocal that rounds down would give 254).
        for (w, h) in [(300, 300), (255, 255), (256, 1), (1, 300)] {
            let white = Image::<Grey>::filled(w, h, 255).unwrap();
            assert_eq!(box_blur(&white, 255, 255).unwrap(), white);
            let black = Image::<Grey>::filled(w, h, 0).unwrap();
            assert_eq!(box_blur(&black, 255, 255).unwrap(), black);
        }
    }

    #[test]
    fn the_reciprocal_division_is_exact() {
        // floor(v / d) for every count d = a * b up to the largest, at the sums where a division is most
        // likely to go wrong: just below, at and just above each multiple of d.
        for a in 1..=255_u32 {
            for b in (1..=255_u32).step_by(if a < 8 { 1 } else { 17 }) {
                let d = a * b;
                let reciprocal = (1.0 / f64::from(a)) * (1.0 / f64::from(b));
                let mut k = 0_u64;
                while k * u64::from(d) < (1 << 24) - u64::from(d) {
                    for delta in [-1_i64, 0, 1] {
                        let v = (k * u64::from(d)) as i64 + delta;
                        if v < 0 {
                            continue;
                        }
                        let got = (v as f64 * reciprocal + RECIPROCAL_BIAS) as u64;
                        assert_eq!(got, v as u64 / u64::from(d), "v {v} d {d}");
                    }
                    k += 1 + k / 64;
                }
            }
        }
    }

    #[test]
    fn hostile_box_windows_are_refused() {
        let img = Image::<Grey>::filled(8, 8, 1).unwrap();
        for (x, y) in [(0, 1), (1, 0), (256, 1), (1, 256), (u32::MAX, 3)] {
            assert_eq!(
                box_blur(&img, x, y).unwrap_err().code(),
                wanjiru_types::codes::IMAGE_ARGUMENT,
                "{x} {y}"
            );
        }
        assert_eq!(box_blur(&img, 1, 1).unwrap(), img);
    }
}
