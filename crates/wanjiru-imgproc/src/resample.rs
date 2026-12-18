//! Resizing with Pillow's separable fixed-point filters.
//!
//! The algorithm is the one in Pillow's `Resample.c` (the horizontal pass first, then the vertical one,
//! an 8-bit image in between): for output pixel `i` along an axis with scale `s = in / out`, the filter
//! is centred on `(i + 0.5) s`, stretched by `max(s, 1)` when shrinking, sampled at the centres of the
//! source pixels it covers, normalised to sum to one, and turned into 22-bit integer weights that are
//! summed with a rounding half and shifted. Every step is integer arithmetic or `+ - * /` on doubles, so
//! the output is the same on every platform, and it equals Pillow's bit for bit (checked on 96 cases by
//! `tests/oracles.rs`, and on whole pages by the corpus tests in `wanjiru-codecs`). Pillow's `Lanczos` and
//! `Hamming` filters are not provided; `Nearest` follows Pillow's nearest-neighbour sampling, including
//! the rounding of its running position.
//!
//! The returned [`Affine`] is the scaling `(out_width / width, out_height / height)` of continuous
//! coordinates (pixel edges), under which the edges of the image map to the edges of the result.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "indices and counts are bounded by the image size (at most 2^28 pixels, sides below 2^28); the \
              float-to-int conversions are the truncating ones Pillow specifies"
)]

use wanjiru_types::{Affine, Frame, Result};

use crate::buffer::{Image, PixelFormat, try_filled};

/// The weight function of a resize.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Filter {
    /// The nearest source pixel to the centre of the output pixel; no averaging.
    Nearest,
    /// The mean of the source pixels under the output pixel (area averaging when shrinking).
    Box,
    /// The triangle filter: linear interpolation when enlarging, a tent average when shrinking.
    Bilinear,
    /// Cubic convolution with a = -0.5 (Catmull-Rom).
    Bicubic,
}

impl Filter {
    /// The half-width of the filter at scale one.
    fn support(self) -> f64 {
        match self {
            Self::Nearest | Self::Box => 0.5,
            Self::Bilinear => 1.0,
            Self::Bicubic => 2.0,
        }
    }

    fn weight(self, x: f64) -> f64 {
        match self {
            // Pillow: `x > -0.5 && x <= 0.5`.
            Self::Nearest | Self::Box => {
                if x > -0.5 && x <= 0.5 {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Bilinear => {
                let x = x.abs();
                if x < 1.0 { 1.0 - x } else { 0.0 }
            }
            Self::Bicubic => {
                const A: f64 = -0.5;
                let x = x.abs();
                if x < 1.0 {
                    ((A + 2.0) * x - (A + 3.0)) * x * x + 1.0
                } else if x < 2.0 {
                    (((x - 5.0) * x + 8.0) * x - 4.0) * A
                } else {
                    0.0
                }
            }
        }
    }
}

/// Fractional bits of the integer weights (Pillow: 32 - 8 - 2).
const PRECISION_BITS: u32 = 22;
const ROUNDING: i32 = 1 << (PRECISION_BITS - 1);

/// The weights of one axis: output position `i` sums source samples `first[i] .. first[i] + count[i]`
/// with `weights[i * stride ..]`.
struct Kernels {
    stride: usize,
    first: Vec<u32>,
    count: Vec<u32>,
    weights: Vec<i32>,
}

fn kernels(in_size: u32, out_size: u32, filter: Filter) -> Result<Kernels> {
    let scale = f64::from(in_size) / f64::from(out_size);
    let filter_scale = scale.max(1.0);
    let support = filter.support() * filter_scale;
    let stride = (support.ceil() as usize) * 2 + 1;
    let ss = 1.0 / filter_scale;
    let n = out_size as usize;
    let mut first = try_filled(n, 0_u32)?;
    let mut count = try_filled(n, 0_u32)?;
    let mut weights = try_filled(n * stride, 0_i32)?;
    let mut taps = try_filled(stride, 0.0_f64)?;
    for i in 0..n {
        let center = (i as f64 + 0.5) * scale;
        let low = center - support + 0.5;
        let xmin = if low < 0.0 { 0 } else { low as usize };
        let xmax = ((center + support + 0.5) as usize).min(in_size as usize) - xmin;
        let mut total = 0.0;
        for (x, tap) in taps.iter_mut().enumerate().take(xmax) {
            let w = filter.weight(((x + xmin) as f64 - center + 0.5) * ss);
            *tap = w;
            total += w;
        }
        let row = &mut weights[i * stride..(i + 1) * stride];
        for (x, out) in row.iter_mut().enumerate().take(xmax) {
            let w = if total == 0.0 {
                taps[x]
            } else {
                taps[x] / total
            };
            // Round half away from zero, as Pillow's `normalize_coeffs_8bpc` does.
            *out = if w < 0.0 {
                (-0.5 + w * f64::from(1_u32 << PRECISION_BITS)) as i32
            } else {
                (0.5 + w * f64::from(1_u32 << PRECISION_BITS)) as i32
            };
        }
        first[i] = xmin as u32;
        count[i] = xmax as u32;
    }
    Ok(Kernels {
        stride,
        first,
        count,
        weights,
    })
}

fn clip(v: i32) -> u8 {
    (v >> PRECISION_BITS).clamp(0, 255) as u8
}

/// The horizontal pass over `rows` rows of `in_w` pixels of `CH` samples.
fn horizontal<const CH: usize>(src: &[u8], in_w: usize, rows: usize, k: &Kernels, dst: &mut [u8]) {
    let out_w = k.first.len();
    for y in 0..rows {
        let s_row = &src[y * in_w * CH..(y + 1) * in_w * CH];
        let d_row = &mut dst[y * out_w * CH..(y + 1) * out_w * CH];
        for x in 0..out_w {
            let first = k.first[x] as usize;
            let n = k.count[x] as usize;
            let w = &k.weights[x * k.stride..x * k.stride + n];
            let s = &s_row[first * CH..(first + n) * CH];
            for c in 0..CH {
                let mut acc = ROUNDING;
                for (t, &wt) in w.iter().enumerate() {
                    acc += i32::from(s[t * CH + c]) * wt;
                }
                d_row[x * CH + c] = clip(acc);
            }
        }
    }
}

/// The vertical pass: `src` has rows of `row_len` samples.
fn vertical(src: &[u8], row_len: usize, k: &Kernels, dst: &mut [u8]) -> Result<()> {
    let mut acc = try_filled(row_len, 0_i32)?;
    for y in 0..k.first.len() {
        acc.fill(ROUNDING);
        let first = k.first[y] as usize;
        let n = k.count[y] as usize;
        for (t, &wt) in k.weights[y * k.stride..y * k.stride + n].iter().enumerate() {
            let row = &src[(first + t) * row_len..(first + t + 1) * row_len];
            for (a, &p) in acc.iter_mut().zip(row) {
                *a += i32::from(p) * wt;
            }
        }
        for (d, &a) in dst[y * row_len..(y + 1) * row_len].iter_mut().zip(&acc) {
            *d = clip(a);
        }
    }
    Ok(())
}

/// The source index of each output position along one axis, as Pillow's `ImagingScaleAffine` computes
/// it: start at `scale / 2` and add `scale` for every output pixel, truncating. The running sum rounds
/// like Pillow's, which differs from the exact rational `floor((2 i + 1) in / (2 out))` where that is a
/// whole number.
fn nearest_indices(in_size: u32, out_size: u32) -> Vec<usize> {
    let scale = f64::from(in_size) / f64::from(out_size);
    let last = in_size as usize - 1;
    let mut position = scale * 0.5;
    (0..out_size)
        .map(|_| {
            let index = (position as usize).min(last);
            position += scale;
            index
        })
        .collect()
}

fn nearest<P: PixelFormat>(img: &Image<P>, out: &mut Image<P>) {
    let columns = nearest_indices(img.width(), out.width());
    let rows = nearest_indices(img.height(), out.height());
    let ch = P::CHANNELS;
    for (y, &sy) in rows.iter().enumerate() {
        let src = img.row(sy as u32);
        let dst = out.row_mut(y as u32);
        for (x, &sx) in columns.iter().enumerate() {
            dst[x * ch..(x + 1) * ch].copy_from_slice(&src[sx * ch..(sx + 1) * ch]);
        }
    }
}

/// `img` resampled to `out_width x out_height`, and the scaling that carries coordinates of `img`'s
/// frame `A` to the result's frame `B`.
///
/// The sizes must be valid image sizes (at least one pixel, within [`crate::MAX_PIXELS`]);
/// otherwise the error is `WNJ-E1008`. Enlarging or shrinking by any ratio is allowed.
pub fn resize<P: PixelFormat, A: Frame, B: Frame>(
    img: &Image<P>,
    out_width: u32,
    out_height: u32,
    filter: Filter,
) -> Result<(Image<P>, Affine<A, B>)> {
    let (w, h) = (img.width(), img.height());
    let affine = Affine::scale(
        f64::from(out_width) / f64::from(w),
        f64::from(out_height) / f64::from(h),
    );
    let mut out = Image::<P>::new(out_width, out_height)?;
    if filter == Filter::Nearest {
        nearest(img, &mut out);
        return Ok((out, affine));
    }
    let (need_h, need_v) = (out_width != w, out_height != h);
    let row_len = |width: u32| width as usize * P::CHANNELS;
    if need_h && need_v {
        let kh = kernels(w, out_width, filter)?;
        let kv = kernels(h, out_height, filter)?;
        let mut tmp = try_filled(row_len(out_width) * h as usize, 0_u8)?;
        if P::CHANNELS == 1 {
            horizontal::<1>(img.as_raw(), w as usize, h as usize, &kh, &mut tmp);
        } else {
            horizontal::<3>(img.as_raw(), w as usize, h as usize, &kh, &mut tmp);
        }
        vertical(&tmp, row_len(out_width), &kv, out.as_raw_mut())?;
    } else if need_h {
        let kh = kernels(w, out_width, filter)?;
        if P::CHANNELS == 1 {
            horizontal::<1>(img.as_raw(), w as usize, h as usize, &kh, out.as_raw_mut());
        } else {
            horizontal::<3>(img.as_raw(), w as usize, h as usize, &kh, out.as_raw_mut());
        }
    } else if need_v {
        let kv = kernels(h, out_height, filter)?;
        vertical(img.as_raw(), row_len(w), &kv, out.as_raw_mut())?;
    } else {
        out.as_raw_mut().copy_from_slice(img.as_raw());
    }
    Ok((out, affine))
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
    use crate::buffer::{Grey, Rgb};
    use wanjiru_types::{Page, Source};

    fn ramp(w: u32, h: u32) -> Image<Grey> {
        let data = (0..w * h)
            .map(|i| ((i * 37 + i / w * 11) % 256) as u8)
            .collect();
        Image::from_raw(w, h, data).unwrap()
    }

    fn resized(img: &Image<Grey>, w: u32, h: u32, f: Filter) -> Image<Grey> {
        resize::<Grey, Source, Page>(img, w, h, f).unwrap().0
    }

    #[test]
    fn same_size_is_a_copy_for_every_filter() {
        let img = ramp(17, 9);
        for f in [
            Filter::Nearest,
            Filter::Box,
            Filter::Bilinear,
            Filter::Bicubic,
        ] {
            assert_eq!(resized(&img, 17, 9, f), img, "{f:?}");
        }
    }

    #[test]
    fn a_constant_image_stays_constant() {
        for v in [0_u8, 1, 127, 128, 254, 255] {
            let img = Image::<Grey>::filled(23, 14, v).unwrap();
            for f in [Filter::Box, Filter::Bilinear, Filter::Bicubic] {
                for (w, h) in [(5, 3), (23, 7), (46, 28), (1, 1), (100, 61)] {
                    let out = resized(&img, w, h, f);
                    assert!(
                        out.as_raw().iter().all(|&s| s == v),
                        "{f:?} {w}x{h} value {v}"
                    );
                }
            }
        }
    }

    #[test]
    fn halving_with_box_averages_two_by_two_blocks() {
        let img = Image::<Grey>::from_raw(4, 2, vec![10, 20, 30, 41, 50, 60, 70, 81]).unwrap();
        let out = resized(&img, 2, 1, Filter::Box);
        // (10 + 20 + 50 + 60) / 4 = 35 and (30 + 41 + 70 + 81) / 4 = 55.5, which rounds to 56.
        assert_eq!(out.as_raw(), &[35, 56]);
    }

    #[test]
    fn nearest_doubling_repeats_pixels_and_halving_picks_the_lower_right_of_a_pair() {
        let img = Image::<Grey>::from_raw(2, 1, vec![7, 9]).unwrap();
        assert_eq!(resized(&img, 4, 1, Filter::Nearest).as_raw(), &[7, 7, 9, 9]);
        let img = Image::<Grey>::from_raw(4, 1, vec![1, 2, 3, 4]).unwrap();
        // floor((2 i + 1) * 4 / 4) = 1 and 3.
        assert_eq!(resized(&img, 2, 1, Filter::Nearest).as_raw(), &[2, 4]);
    }

    #[test]
    fn colour_channels_are_resized_independently() {
        let img = Image::<Rgb>::from_raw(2, 1, vec![0, 100, 200, 100, 200, 250]).unwrap();
        let (out, _) = resize::<Rgb, Source, Page>(&img, 1, 1, Filter::Box).unwrap();
        assert_eq!(out.as_raw(), &[50, 150, 225]);
    }

    #[test]
    fn the_affine_maps_edges_to_edges_and_centres_to_centres() {
        let img = ramp(40, 30);
        let (out, a) = resize::<Grey, Source, Page>(&img, 10, 15, Filter::Bilinear).unwrap();
        assert_eq!((out.width(), out.height()), (10, 15));
        assert_eq!(a.apply_f64(40.0, 30.0), (10.0, 15.0));
        assert_eq!(a.apply_f64(0.0, 0.0), (0.0, 0.0));
        // The centre of source pixel (3, 5) lands at (0.875, 2.75), inside output pixel (0, 2).
        assert_eq!(a.apply_f64(3.5, 5.5), (0.875, 2.75));
    }

    #[test]
    fn bad_sizes_are_image_size_errors() {
        let img = ramp(4, 4);
        for (w, h) in [(0, 3), (3, 0), (1 << 20, 1 << 20)] {
            let e = resize::<Grey, Source, Page>(&img, w, h, Filter::Box).unwrap_err();
            assert_eq!(e.code(), wanjiru_types::codes::IMAGE_SIZE, "{w}x{h}");
        }
    }

    #[test]
    fn extreme_ratios_work() {
        let img = ramp(300, 2);
        let narrow = resized(&img, 1, 1, Filter::Bicubic);
        assert_eq!((narrow.width(), narrow.height()), (1, 1));
        let tiny = Image::<Grey>::from_raw(1, 1, vec![200]).unwrap();
        let wide = resized(&tiny, 300, 200, Filter::Bicubic);
        assert!(wide.as_raw().iter().all(|&s| s == 200));
    }

    #[test]
    fn weights_sum_to_one_with_rounding_slack() {
        for (i, o) in [(100, 37), (37, 100), (64, 32), (5, 2), (2, 5)] {
            for f in [Filter::Box, Filter::Bilinear, Filter::Bicubic] {
                let k = kernels(i, o, f).unwrap();
                for x in 0..o as usize {
                    let n = k.count[x] as usize;
                    let sum: i64 = k.weights[x * k.stride..x * k.stride + n]
                        .iter()
                        .map(|&w| i64::from(w))
                        .sum();
                    assert!(
                        (sum - (1 << PRECISION_BITS)).abs() <= n as i64,
                        "{f:?} {i}->{o} at {x}: {sum}"
                    );
                }
            }
        }
    }
}
