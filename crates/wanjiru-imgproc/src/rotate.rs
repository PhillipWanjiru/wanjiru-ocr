//! Rotation by any angle, by inverse mapping.
//!
//! A positive angle turns the picture clockwise as it is shown (the baseline of a line of text, which
//! runs along the x axis, comes to descend to the right); a skew estimate `a` from [`crate::skew`] is
//! undone by rotating by `-a`. Rotation is about the centre of the image, in continuous coordinates
//! (pixel edges on whole numbers, `wanjiru-types`).
//!
//! Every output pixel centre is carried back to the source by `x = c dx + s dy + w/2`,
//! `y = c dy - s dx + h/2` (with `dx`, `dy` measured from the centre of the output, `c` and `s` the
//! cosine and sine of the angle). A point outside the source rectangle gets the fill value; inside it
//! the sample is nearest, or bilinear with weights of 12 bits (so that the four-weight sum is exactly
//! 2^24 and the weighted sum of 8-bit samples fits a `u32`), taps beyond the edge repeating the edge
//! pixel. The cosine and sine come from `wanjiru_math::trig` (the same on every platform), and
//! multiples of a quarter turn use exact values, so a quarter turn moves pixels without changing one.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "coordinates are bounded by the image size (sides below 2^28); the float-to-int conversions are \
              floors of values already known to lie inside the image"
)]

use wanjiru_math::trig::sin_cos;
use wanjiru_types::{Affine, Frame, Result};

use crate::buffer::{Image, PixelFormat};
use crate::util::bad_argument;

/// How a sample between pixel centres is taken.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Interpolation {
    /// The pixel that contains the point.
    Nearest,
    /// Linear in x and then y, with 12-bit weights.
    Bilinear,
}

/// The size of the result.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Canvas {
    /// The size of the source: corners of the picture that leave it are lost, and the corners that
    /// come in are filled.
    Keep,
    /// The smallest canvas that holds the whole rotated rectangle.
    Expand,
}

/// `(sin, cos)` of an angle in degrees, exact at the multiples of 90.
#[allow(
    clippy::float_cmp,
    reason = "the multiples of 90 degrees are recognised by exact comparison, on purpose"
)]
fn sin_cos_degrees(angle: f64) -> (f64, f64) {
    let a = angle % 360.0;
    if a == 0.0 {
        (0.0, 1.0)
    } else if a == 90.0 || a == -270.0 {
        (1.0, 0.0)
    } else if a == 180.0 || a == -180.0 {
        (0.0, -1.0)
    } else if a == 270.0 || a == -90.0 {
        (-1.0, 0.0)
    } else {
        sin_cos(a * (core::f64::consts::PI / 180.0))
    }
}

/// The floor of a number in `[-1, 2^31)`, as `f64::floor` would give it, without a library call.
#[inline]
fn floor_to_i32(v: f64) -> i32 {
    let truncated = v as i32;
    truncated - i32::from(v < f64::from(truncated))
}

/// What the rotation of one image needs at every pixel.
struct Geometry {
    sin: f64,
    cos: f64,
    width: u32,
    height: u32,
    out_width: u32,
    out_height: u32,
    width_f: f64,
    height_f: f64,
    half_w: f64,
    half_h: f64,
    half_out_w: f64,
    half_out_h: f64,
}

impl Geometry {
    /// The geometry of turning a `width` x `height` picture by `angle_degrees` (already checked)
    /// onto `canvas`.
    fn new(width: u32, height: u32, angle_degrees: f64, canvas: Canvas) -> Self {
        let (sin, cos) = sin_cos_degrees(angle_degrees);
        let (width_f, height_f) = (f64::from(width), f64::from(height));
        let (out_width, out_height) = match canvas {
            Canvas::Keep => (width, height),
            Canvas::Expand => (
                ((width_f * cos.abs() + height_f * sin.abs()).ceil() as u32).max(1),
                ((width_f * sin.abs() + height_f * cos.abs()).ceil() as u32).max(1),
            ),
        };
        Self {
            sin,
            cos,
            width,
            height,
            out_width,
            out_height,
            width_f,
            height_f,
            half_w: width_f / 2.0,
            half_h: height_f / 2.0,
            half_out_w: f64::from(out_width) / 2.0,
            half_out_h: f64::from(out_height) / 2.0,
        }
    }

    /// The point of the source that the centre of output pixel `(out_x, out_y)` comes from.
    #[inline]
    fn source(&self, out_x: u32, out_y: u32) -> (f64, f64) {
        let dx = f64::from(out_x) + 0.5 - self.half_out_w;
        let dy = f64::from(out_y) + 0.5 - self.half_out_h;
        (
            (self.cos * dx + self.sin * dy) + self.half_w,
            (self.cos * dy - self.sin * dx) + self.half_h,
        )
    }

    /// Whether a source point lies in the picture.
    #[inline]
    fn contains(&self, x: f64, y: f64) -> bool {
        x >= 0.0 && x < self.width_f && y >= 0.0 && y < self.height_f
    }
}

/// The pixel at `(x, y)` (the point lies in the picture), by nearest neighbour.
fn sample_nearest<P: PixelFormat>(img: &Image<P>, x: f64, y: f64, dst: &mut [u8]) {
    let channels = P::CHANNELS;
    let (x, y) = (x as usize, y as u32);
    dst.copy_from_slice(&img.row(y)[x * channels..(x + 1) * channels]);
}

/// The weighted mean of the four pixels around `(x, y)` (the point lies in the picture): the weights of
/// the right and of the lower pixel are `floor(fraction * 4096 + 0.5)` of the fractions of the point
/// taken from pixel centres, so each pair adds up to 4096 and the four add up to 2^24; pixels beyond
/// the edge repeat the edge pixel. This is the definition, in doubles; the loop of [`rotate`] arrives at
/// the same numbers by a faster route and falls back to this one where it cannot be sure to.
fn sample_bilinear<P: PixelFormat>(img: &Image<P>, x: f64, y: f64, dst: &mut [u8]) {
    let (tap_x, tap_y) = (x - 0.5, y - 0.5);
    let (left, top) = (floor_to_i32(tap_x), floor_to_i32(tap_y));
    // The fractions are not negative, so the conversion truncates a floor.
    let wx1 = ((tap_x - f64::from(left)) * 4096.0 + 0.5) as u32;
    let wy1 = ((tap_y - f64::from(top)) * 4096.0 + 0.5) as u32;
    blend(img, left, top, wx1, wy1, dst);
}

/// The four-tap blend with the weights `wx1` and `wy1` (at most 4096) of the right and the lower pixel,
/// the upper left tap at `(left, top)`.
#[inline]
fn blend<P: PixelFormat>(img: &Image<P>, left: i32, top: i32, wx1: u32, wy1: u32, dst: &mut [u8]) {
    let channels = P::CHANNELS;
    let (wx0, wy0) = (4096 - wx1, 4096 - wy1);
    let max_x = img.width() as i32 - 1;
    let max_y = img.height() as i32 - 1;
    let column = |x: i32| x.clamp(0, max_x) as usize * channels;
    let (x0, x1) = (column(left), column(left + 1));
    let row0 = img.row(top.clamp(0, max_y) as u32);
    let row1 = img.row((top + 1).clamp(0, max_y) as u32);
    for (channel, sample) in dst.iter_mut().enumerate() {
        // (a wx0 + b wx1) wy0 + (c wx0 + d wx1) wy1, the same integer as the sum of the four terms;
        // each factor is at most 255 x 4096, so nothing overflows a `u32`.
        let upper = u32::from(row0[x0 + channel]) * wx0 + u32::from(row0[x1 + channel]) * wx1;
        let lower = u32::from(row1[x0 + channel]) * wx0 + u32::from(row1[x1 + channel]) * wx1;
        *sample = ((upper * wy0 + lower * wy1 + (1 << 23)) >> 24) as u8;
    }
}

/// One output pixel by the definition: the source point in doubles, the test against the picture, the
/// sample. A pixel whose source point is outside the picture is left as it is (the fill value).
fn exact_pixel<P: PixelFormat>(
    img: &Image<P>,
    g: &Geometry,
    interpolation: Interpolation,
    out_x: u32,
    out_y: u32,
    dst: &mut [u8],
) {
    let (x, y) = g.source(out_x, out_y);
    if !g.contains(x, y) {
        return; // outside the source: the fill value is already there
    }
    match interpolation {
        Interpolation::Nearest => sample_nearest(img, x, y, dst),
        Interpolation::Bilinear => sample_bilinear(img, x, y, dst),
    }
}

/// Fraction bits of the fixed-point numbers of the fast bilinear loop.
const FIXED_BITS: u32 = 30;
/// How far from a rounding edge a fixed-point value must be, in the same unit (2^-10 of a weight step),
/// for the fast loop to trust it. The largest error of the loop is below 2^-14 of a weight step (see
/// [`bilinear_row`]), so the margin is more than 16 times that.
const MARGIN: i64 = 1 << (FIXED_BITS - 10);
/// The fast loop is used for pictures at most this many pixels on a side, so that every number in it
/// stays below 2^60 and the error of the increments below 2^-15 of a weight step.
const FAST_SIDE: u32 = 1 << 16;

/// The constants of the fast bilinear loop, per axis: `T = 4096 x - 2047.5` is the source coordinate
/// `x` expressed as `floor(T)` = `4096 floor(x - 0.5) + weight`, where `weight` is what the definition
/// gives (`floor(fraction * 4096 + 0.5)`, with the edge case of 4096 shifted to the next pixel, which
/// gives the same sample).
struct Fast {
    /// `T` per step of the output column, then per step of the output row, for x and for y, in units
    /// of 2^-30.
    dx_per_column: i64,
    dy_per_column: i64,
    /// Where the picture begins and how long it is along x and along y, shrunk by the margin on each
    /// side, as `T` in units of 2^-30: a point is surely inside when it is in `[lo, lo + span)`.
    lo_x: i64,
    span_x: u64,
    lo_y: i64,
    span_y: u64,
    /// Edges of the picture, unshrunk and extended by the margin: a point is surely outside when it
    /// lies before `out_lo` or from `out_hi` on.
    out_lo_x: i64,
    out_hi_x: i64,
    out_lo_y: i64,
    out_hi_y: i64,
}

impl Fast {
    fn new(g: &Geometry) -> Self {
        let unit = (1_u64 << FIXED_BITS) as f64;
        let per_step = 4096.0 * unit;
        // T = 4096 x - 2047.5: the picture is x in [0, width), that is T in [-2047.5, 4096 width - 2047.5).
        let lo = -(4095_i64 << (FIXED_BITS - 1));
        let hi_x = (i64::from(g.width) << (12 + FIXED_BITS)) + lo;
        let hi_y = (i64::from(g.height) << (12 + FIXED_BITS)) + lo;
        Self {
            dx_per_column: (g.cos * per_step).round() as i64,
            dy_per_column: (-g.sin * per_step).round() as i64,
            lo_x: lo + MARGIN,
            span_x: (hi_x - lo - 2 * MARGIN) as u64,
            lo_y: lo + MARGIN,
            span_y: (hi_y - lo - 2 * MARGIN) as u64,
            out_lo_x: lo - MARGIN,
            out_hi_x: hi_x + MARGIN,
            out_lo_y: lo - MARGIN,
            out_hi_y: hi_y + MARGIN,
        }
    }
}

/// `T` of a source coordinate, in units of 2^-30.
#[inline]
fn fixed(source: f64) -> i64 {
    ((source * 4096.0 - 2047.5) * (1_u64 << FIXED_BITS) as f64) as i64
}

/// Turns one row of the output by bilinear interpolation. The source point of each pixel moves by the
/// same step from one pixel to the next, so it is kept as a fixed-point number with 30 fraction bits
/// that is increased by that step (a few integer operations), instead of being computed from the
/// angle again. A value of that number is trusted only when it is surely inside the picture or surely
/// outside it, and its fractions are at least 2^-10 of a weight step from the edge where
/// `floor(fraction * 4096 + 0.5)` changes. Its error against the real number that the definition
/// evaluates is below 2^-14 of a step: 2^-31 for each of at most 2^16 increments (rounding the step
/// to 30 bits) is 2^-15, the rest (the start of the row, the roundings of the definition itself,
/// about 2^-20 for a picture of 2^16 pixels) is smaller. So the weights and the decision are those of
/// the definition, which differs from the real number by no more than that. Every other pixel (about
/// four in a thousand) goes through the definition itself, [`exact_pixel`]. Returns how many did.
fn bilinear_row<P: PixelFormat>(
    img: &Image<P>,
    g: &Geometry,
    fast: &Fast,
    row: &mut [u8],
    out_y: u32,
) -> usize {
    let channels = P::CHANNELS;
    let data = img.as_raw();
    let stride = img.width() as usize * channels;
    let (max_x, max_y) = (g.width - 1, g.height - 1);
    let (x_start, y_start) = g.source(0, out_y);
    let (mut tx, mut ty) = (fixed(x_start), fixed(y_start));
    let mask = (1_i64 << FIXED_BITS) - 1;
    let fraction_span = ((1_i64 << FIXED_BITS) - 2 * MARGIN) as u64;
    let mut exact = 0;
    for (out_x, dst) in row.chunks_exact_mut(channels).enumerate() {
        let (cx, cy) = (tx, ty);
        tx += fast.dx_per_column;
        ty += fast.dy_per_column;
        let inside = (cx.wrapping_sub(fast.lo_x) as u64) < fast.span_x
            && (cy.wrapping_sub(fast.lo_y) as u64) < fast.span_y;
        if inside {
            let clear = ((cx & mask).wrapping_sub(MARGIN) as u64) < fraction_span
                && ((cy & mask).wrapping_sub(MARGIN) as u64) < fraction_span;
            if clear {
                let (nx, ny) = (cx >> FIXED_BITS, cy >> FIXED_BITS);
                let (left, top) = ((nx >> 12) as i32, (ny >> 12) as i32);
                let (wx1, wy1) = ((nx & 4095) as u32, (ny & 4095) as u32);
                if (left as u32) < max_x && (top as u32) < max_y {
                    // All four taps lie in the picture.
                    let base = top as usize * stride + left as usize * channels;
                    let upper = &data[base..base + 2 * channels];
                    let lower = &data[base + stride..base + stride + 2 * channels];
                    let (wx0, wy0) = (4096 - wx1, 4096 - wy1);
                    for (channel, sample) in dst.iter_mut().enumerate() {
                        let up = u32::from(upper[channel]) * wx0
                            + u32::from(upper[channels + channel]) * wx1;
                        let low = u32::from(lower[channel]) * wx0
                            + u32::from(lower[channels + channel]) * wx1;
                        *sample = ((up * wy0 + low * wy1 + (1 << 23)) >> 24) as u8;
                    }
                } else {
                    blend(img, left, top, wx1, wy1, dst);
                }
                continue;
            }
        } else if cx < fast.out_lo_x
            || cx >= fast.out_hi_x
            || cy < fast.out_lo_y
            || cy >= fast.out_hi_y
        {
            continue; // surely outside: the fill value is already there
        }
        exact += 1;
        exact_pixel(img, g, Interpolation::Bilinear, out_x as u32, out_y, dst);
    }
    exact
}

/// `img` turned clockwise by `angle_degrees`, and the map from `img`'s frame `A` to the result's
/// frame `B` (`x' = c x - s y + tx`, `y' = s x + c y + ty`).
///
/// `angle_degrees` must be finite, in `[-36000, 36000]`; otherwise the error is `WNJ-E1009`. A result
/// larger than the allowed image size is `WNJ-E1008`.
pub fn rotate<P: PixelFormat, A: Frame, B: Frame>(
    img: &Image<P>,
    angle_degrees: f64,
    interpolation: Interpolation,
    canvas: Canvas,
    fill: u8,
) -> Result<(Image<P>, Affine<A, B>)> {
    let (out, affine, _) = rotate_counting(img, angle_degrees, interpolation, canvas, fill)?;
    Ok((out, affine))
}

/// [`rotate`], and the number of pixels the fast loop sent through the definition.
fn rotate_counting<P: PixelFormat, A: Frame, B: Frame>(
    img: &Image<P>,
    angle_degrees: f64,
    interpolation: Interpolation,
    canvas: Canvas,
    fill: u8,
) -> Result<(Image<P>, Affine<A, B>, usize)> {
    if !angle_degrees.is_finite() || angle_degrees.abs() > 36_000.0 {
        return Err(bad_argument(format!(
            "a rotation angle must be finite and within 36000 degrees, not {angle_degrees}"
        )));
    }
    let g = Geometry::new(img.width(), img.height(), angle_degrees, canvas);
    let (sin, cos) = (g.sin, g.cos);
    let (out_w, out_h) = (g.out_width, g.out_height);
    let mut out = Image::<P>::filled(out_w, out_h, fill)?;
    let channels = P::CHANNELS;
    let use_fast = interpolation == Interpolation::Bilinear
        && g.width.max(g.height).max(out_w).max(out_h) <= FAST_SIDE;
    let fast = Fast::new(&g);
    let mut exact = 0;
    for out_y in 0..out_h {
        let row = out.row_mut(out_y);
        if use_fast {
            exact += bilinear_row(img, &g, &fast, row, out_y);
        } else {
            for (out_x, dst) in row.chunks_exact_mut(channels).enumerate() {
                exact_pixel(img, &g, interpolation, out_x as u32, out_y, dst);
            }
        }
    }
    let affine = Affine::from_matrix([
        cos,
        sin,
        -sin,
        cos,
        g.half_out_w - cos * g.half_w + sin * g.half_h,
        g.half_out_h - sin * g.half_w - cos * g.half_h,
    ]);
    Ok((out, affine, exact))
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

    fn pattern(w: u32, h: u32) -> Image<Grey> {
        let data = (0..w * h)
            .map(|i| ((i * 73 + i / w * 29 + 5) % 251) as u8)
            .collect();
        Image::from_raw(w, h, data).unwrap()
    }

    fn turn(img: &Image<Grey>, angle: f64, i: Interpolation, c: Canvas) -> Image<Grey> {
        rotate::<Grey, Source, Page>(img, angle, i, c, 255)
            .unwrap()
            .0
    }

    #[test]
    fn angle_zero_is_a_copy() {
        let img = pattern(13, 9);
        for i in [Interpolation::Nearest, Interpolation::Bilinear] {
            for c in [Canvas::Keep, Canvas::Expand] {
                assert_eq!(turn(&img, 0.0, i, c), img);
                assert_eq!(turn(&img, 360.0, i, c), img);
                assert_eq!(turn(&img, -720.0, i, c), img);
            }
        }
    }

    #[test]
    fn quarter_turns_move_pixels_exactly_and_four_of_them_restore_the_image() {
        let img = pattern(13, 9);
        for i in [Interpolation::Nearest, Interpolation::Bilinear] {
            let once = turn(&img, 90.0, i, Canvas::Expand);
            assert_eq!((once.width(), once.height()), (9, 13));
            // 90 degrees clockwise: source (x, y) goes to (h - 1 - y, x), like EXIF orientation 6.
            for y in 0..9_u32 {
                for x in 0..13_u32 {
                    assert_eq!(
                        once.row(x)[(8 - y) as usize],
                        img.row(y)[x as usize],
                        "({x}, {y})"
                    );
                }
            }
            let mut again = img.clone();
            for _ in 0..4 {
                again = turn(&again, 90.0, i, Canvas::Expand);
            }
            assert_eq!(again, img);
            assert_eq!(
                turn(
                    &turn(&img, 180.0, i, Canvas::Expand),
                    180.0,
                    i,
                    Canvas::Expand
                ),
                img
            );
            assert_eq!(
                turn(&img, -90.0, i, Canvas::Expand),
                turn(&img, 270.0, i, Canvas::Expand)
            );
        }
    }

    #[test]
    fn a_positive_angle_turns_clockwise_as_shown() {
        // A dark horizontal bar; rotated by +10 degrees its right end must be lower than its left end.
        let mut img = Image::<Grey>::filled(101, 101, 255).unwrap();
        for x in 10..91 {
            img.row_mut(50)[x] = 0;
            img.row_mut(51)[x] = 0;
        }
        let out = turn(&img, 10.0, Interpolation::Bilinear, Canvas::Keep);
        let mean_row = |x: u32| {
            let (mut sum, mut weight) = (0.0, 0.0);
            for y in 0..101_u32 {
                let ink = f64::from(255 - out.row(y)[x as usize]);
                sum += ink * f64::from(y);
                weight += ink;
            }
            sum / weight
        };
        let (left, right) = (mean_row(30), mean_row(70));
        // The bar's slope is tan(10 degrees) = 0.176 over 40 pixels.
        assert!(
            (right - left - 40.0 * 10.0_f64.to_radians().tan()).abs() < 0.2,
            "{left} {right}"
        );
        assert!(right > left);
    }

    #[test]
    fn the_affine_is_the_forward_map_and_matches_the_pixels() {
        let img = pattern(31, 17);
        let (out, a) =
            rotate::<Grey, Source, Page>(&img, 3.0, Interpolation::Nearest, Canvas::Expand, 255)
                .unwrap();
        // The centre of the source goes to the centre of the result.
        let (cx, cy) = a.apply_f64(31.0 / 2.0, 17.0 / 2.0);
        assert!(
            (cx - f64::from(out.width()) / 2.0).abs() < 1e-12
                && (cy - f64::from(out.height()) / 2.0).abs() < 1e-12
        );
        // Every source pixel centre lands on the output pixel that holds its value (nearest sampling,
        // so up to the pixels that two sources compete for).
        let mut agree = 0;
        for y in 0..17_u32 {
            for x in 0..31_u32 {
                let (px, py) = a.apply_f64(f64::from(x) + 0.5, f64::from(y) + 0.5);
                let (ox, oy) = (px.floor() as u32, py.floor() as u32);
                if out.row(oy)[ox as usize] == img.row(y)[x as usize] {
                    agree += 1;
                }
            }
        }
        assert!(agree >= 31 * 17 * 9 / 10, "{agree} of {}", 31 * 17);
    }

    #[test]
    fn a_constant_image_stays_constant_inside_and_the_corners_take_the_fill() {
        let img = Image::<Grey>::filled(40, 30, 100).unwrap();
        let out =
            rotate::<Grey, Source, Page>(&img, 20.0, Interpolation::Bilinear, Canvas::Keep, 7)
                .unwrap()
                .0;
        assert_eq!(out.row(15)[20], 100);
        assert_eq!(out.row(0)[0], 7);
        assert_eq!(out.row(29)[39], 7);
        assert!(
            out.as_raw()
                .iter()
                .all(|&v| v == 100 || v == 7 || (7..=100).contains(&v))
        );
        let big =
            rotate::<Grey, Source, Page>(&img, 20.0, Interpolation::Bilinear, Canvas::Expand, 7)
                .unwrap()
                .0;
        assert!(big.width() > 40 && big.height() > 30);
        let kept = big.as_raw().iter().filter(|&&v| v == 100).count();
        // The rotated rectangle's area is the original's, 1200 pixels, up to its blurred border.
        assert!((1100..=1300).contains(&kept), "{kept}");
    }

    #[test]
    fn colour_pixels_rotate_as_a_unit() {
        let data: Vec<u8> = (0..5 * 4 * 3).map(|i| (i * 7 % 256) as u8).collect();
        let img = Image::<Rgb>::from_raw(5, 4, data).unwrap();
        let (out, _) =
            rotate::<Rgb, Source, Page>(&img, 90.0, Interpolation::Bilinear, Canvas::Expand, 0)
                .unwrap();
        assert_eq!((out.width(), out.height()), (4, 5));
        for y in 0..4_u32 {
            for x in 0..5_u32 {
                assert_eq!(out.pixel(3 - y, x), img.pixel(x, y));
            }
        }
    }

    #[test]
    fn rotating_there_and_back_stays_close() {
        let img = pattern(64, 48);
        let there =
            rotate::<Grey, Source, Page>(&img, 4.0, Interpolation::Bilinear, Canvas::Expand, 128)
                .unwrap()
                .0;
        let back =
            rotate::<Grey, Page, Source>(&there, -4.0, Interpolation::Bilinear, Canvas::Keep, 128)
                .unwrap()
                .0;
        assert_eq!(
            (back.width(), back.height()),
            (there.width(), there.height())
        );
        // The pattern is pseudo-random, the worst case for two interpolations; compare the smooth part.
        let smooth = Image::<Grey>::from_raw(
            64,
            48,
            (0..64 * 48)
                .map(|i| (60 + (i % 64) * 2 + (i / 64)) as u8)
                .collect(),
        )
        .unwrap();
        let there = rotate::<Grey, Source, Page>(
            &smooth,
            4.0,
            Interpolation::Bilinear,
            Canvas::Expand,
            128,
        )
        .unwrap()
        .0;
        let back =
            rotate::<Grey, Page, Source>(&there, -4.0, Interpolation::Bilinear, Canvas::Keep, 128)
                .unwrap()
                .0;
        let (ox, oy) = ((back.width() - 64) / 2, (back.height() - 48) / 2);
        for y in 6..42_u32 {
            for x in 6..58_u32 {
                let got = i32::from(back.row(y + oy)[(x + ox) as usize]);
                let want = i32::from(smooth.row(y)[x as usize]);
                assert!((got - want).abs() <= 2, "({x}, {y}): {got} vs {want}");
            }
        }
        let _ = img;
    }

    #[test]
    fn arguments_are_checked() {
        let img = pattern(4, 4);
        for a in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 36_000.5, -1e300] {
            let e = rotate::<Grey, Source, Page>(&img, a, Interpolation::Nearest, Canvas::Keep, 0)
                .unwrap_err();
            assert_eq!(e.code(), wanjiru_types::codes::IMAGE_ARGUMENT, "{a}");
        }
        assert!(
            rotate::<Grey, Source, Page>(&img, 36_000.0, Interpolation::Nearest, Canvas::Keep, 0)
                .is_ok()
        );
        // An expanded canvas that would pass the size limit is an image-size error.
        let long = Image::<Grey>::filled(30_000, 1, 0).unwrap();
        let e =
            rotate::<Grey, Source, Page>(&long, 45.0, Interpolation::Nearest, Canvas::Expand, 0)
                .unwrap_err();
        assert_eq!(e.code(), wanjiru_types::codes::IMAGE_SIZE);
    }

    // ---- the fast loop against the definition ----------------------------------------------------

    /// A stream of numbers that is the same on every platform (xorshift64*), for the random cases.
    struct Rng(u64);

    impl Rng {
        fn next_u64(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        /// A number in `0..n`.
        fn below(&mut self, n: u32) -> u32 {
            ((self.next_u64() >> 32) % u64::from(n)) as u32
        }

        /// A number in `[-1, 1)`.
        fn signed(&mut self) -> f64 {
            (self.next_u64() >> 11) as f64 / (1_u64 << 52) as f64 - 1.0
        }
    }

    /// One of five kinds of picture (see [`picture_of_kind`]), chosen at random.
    fn random_picture<P: PixelFormat>(rng: &mut Rng, w: u32, h: u32) -> Image<P> {
        let kind = rng.below(5);
        picture_of_kind(rng, w, h, kind)
    }

    /// A picture of kind 0 to 4: noise, a smooth ramp, stripes of black and white, one level, or noise
    /// with many extreme values.
    fn picture_of_kind<P: PixelFormat>(rng: &mut Rng, w: u32, h: u32, kind: u32) -> Image<P> {
        let (level, stripe) = (rng.below(256) as u8, 1 + rng.below(4));
        let mut data = Vec::new();
        for y in 0..h {
            for x in 0..w {
                for channel in 0..P::CHANNELS as u32 {
                    data.push(match kind {
                        0 => rng.below(256) as u8,
                        1 => (u32::midpoint(x * 255 / (w - 1).max(1), y * 255 / (h - 1).max(1))
                            + channel * 40)
                            .min(255) as u8,
                        2 => {
                            if (x / stripe + y / stripe + channel) % 2 == 0 {
                                0
                            } else {
                                255
                            }
                        }
                        3 => level,
                        _ => match rng.below(4) {
                            0 => 0,
                            1 => 255,
                            _ => rng.below(256) as u8,
                        },
                    });
                }
            }
        }
        Image::from_raw(w, h, data).unwrap()
    }

    /// An angle from a mix of ranges: anywhere, the tiny ones, the ones next to a quarter turn, the
    /// ones the skew correction uses, and a few that matter.
    fn random_angle(rng: &mut Rng) -> f64 {
        const KNOWN: [f64; 10] = [0.0, 0.05, -0.05, 3.0, -3.7, 15.0, 45.0, 90.0, 180.0, -90.0];
        match rng.below(6) {
            0 => rng.signed() * 360.0,
            1 => rng.signed() * 1e-3,
            2 => rng.signed() * 1e-6,
            3 => (f64::from(rng.below(9)) - 4.0) * 90.0 + rng.signed() * 1e-4,
            4 => KNOWN[rng.below(10) as usize],
            _ => rng.signed() * 20.0,
        }
    }

    /// A side from 1 to 70, and half of the time from 1 to 8, where the edge cases live.
    fn random_side(rng: &mut Rng) -> u32 {
        if rng.below(2) == 0 {
            1 + rng.below(8)
        } else {
            1 + rng.below(70)
        }
    }

    /// The rotation as the definition has it, every pixel by [`exact_pixel`].
    fn by_definition<P: PixelFormat>(
        img: &Image<P>,
        angle: f64,
        canvas: Canvas,
        fill: u8,
    ) -> Image<P> {
        let g = Geometry::new(img.width(), img.height(), angle, canvas);
        let mut out = Image::<P>::filled(g.out_width, g.out_height, fill).unwrap();
        for y in 0..g.out_height {
            for (x, dst) in out.row_mut(y).chunks_exact_mut(P::CHANNELS).enumerate() {
                exact_pixel(img, &g, Interpolation::Bilinear, x as u32, y, dst);
            }
        }
        out
    }

    /// Turns `img` by the loop and by the definition and asserts that the bytes are the same; returns
    /// the number of pixels the loop sent through the definition, and the number of pixels.
    fn same_both_ways<P: PixelFormat>(
        img: &Image<P>,
        angle: f64,
        canvas: Canvas,
        fill: u8,
    ) -> (usize, usize) {
        let (fast, _, exact) =
            rotate_counting::<P, Source, Page>(img, angle, Interpolation::Bilinear, canvas, fill)
                .unwrap();
        let slow = by_definition(img, angle, canvas, fill);
        assert_eq!(
            (fast.width(), fast.height()),
            (slow.width(), slow.height()),
            "{}x{} {canvas:?} {angle}: the size",
            img.width(),
            img.height()
        );
        let width = fast.width() as usize;
        if let Some(i) = fast
            .as_raw()
            .iter()
            .zip(slow.as_raw())
            .position(|(a, b)| a != b)
        {
            let pixel = i / P::CHANNELS;
            panic!(
                "{}x{} {canvas:?} {angle}: pixel ({}, {}) is {} from the loop and {} by the definition",
                img.width(),
                img.height(),
                pixel % width,
                pixel / width,
                fast.as_raw()[i],
                slow.as_raw()[i]
            );
        }
        (exact, fast.as_raw().len() / P::CHANNELS)
    }

    #[test]
    fn the_fast_loop_gives_what_the_definition_gives_on_random_pictures() {
        let mut rng = Rng(0x57A1_E5EE_D0C0_FFEE);
        let (mut exact, mut pixels) = (0, 0);
        for round in 0..2000 {
            // Mostly small pictures; every tenth one is up to 300 pixels on a side.
            let (w, h) = if round % 10 == 9 {
                (1 + rng.below(300), 1 + rng.below(300))
            } else {
                (random_side(&mut rng), random_side(&mut rng))
            };
            let angle = random_angle(&mut rng);
            let canvas = if rng.below(2) == 0 {
                Canvas::Keep
            } else {
                Canvas::Expand
            };
            let fill = rng.below(256) as u8;
            let (e, p) = if round % 2 == 0 {
                same_both_ways(&random_picture::<Grey>(&mut rng, w, h), angle, canvas, fill)
            } else {
                same_both_ways(&random_picture::<Rgb>(&mut rng, w, h), angle, canvas, fill)
            };
            exact += e;
            pixels += p;
        }
        // The cases do reach the fall-back to the definition, and it stays a small part of the work.
        assert!(exact > 0, "no random case reached the fall-back");
        assert!(exact * 50 < pixels, "{exact} of {pixels} pixels fell back");
    }

    #[test]
    fn the_fast_loop_gives_what_the_definition_gives_on_the_longest_rows_it_takes() {
        // The longest row the loop is used for (2^16 pixels) is where the steps add up the most.
        let mut rng = Rng(0x0DDB_1A5E_5BAD_5EED);
        // Three rows tall, so that tiny angles keep the row inside the picture ...
        for round in 0..8 {
            let angle = rng.signed() * 0.004;
            if round % 2 == 0 {
                let img = random_picture::<Grey>(&mut rng, FAST_SIDE, 3);
                same_both_ways(&img, angle, Canvas::Keep, 9);
            } else {
                let img = random_picture::<Rgb>(&mut rng, FAST_SIDE, 2);
                same_both_ways(&img, angle, Canvas::Keep, 9);
            }
        }
        // ... and 64 rows tall with noise, so that the fractions of the source points cover every value
        // along the whole row and a pixel beside a rounding edge is found at its far end as well.
        for angle in [0.05, -0.037, 0.011, 0.0003] {
            let img = picture_of_kind::<Grey>(&mut rng, FAST_SIDE, 64, 0);
            same_both_ways(&img, angle, Canvas::Keep, 9);
        }
        let img = picture_of_kind::<Rgb>(&mut rng, FAST_SIDE, 16, 4);
        same_both_ways(&img, -0.02, Canvas::Keep, 9);
        // And the tall ones, where the start of each row is the far end of a long diagonal.
        for angle in [0.003, -0.0041, 0.05, 3.0] {
            let img = random_picture::<Grey>(&mut rng, 3, FAST_SIDE);
            same_both_ways(&img, angle, Canvas::Keep, 9);
        }
    }

    #[test]
    fn the_fast_loop_hands_few_pixels_to_the_definition_on_a_page() {
        // The share of pixels that fall within 2^-10 of a rounding edge in x or in y is about four in a
        // thousand, whatever the picture holds; at a quarter turn or none it is nil.
        let mut rng = Rng(0xFACE_FEED_1234_5678);
        let page = random_picture::<Grey>(&mut rng, 1000, 800);
        for angle in [3.0, -3.7, 0.05, 11.0] {
            let (exact, pixels) = same_both_ways(&page, angle, Canvas::Keep, 255);
            assert!(exact > 0, "{angle}: nothing fell back");
            assert!(
                exact * 100 < pixels,
                "{angle}: {exact} of {pixels} pixels fell back"
            );
        }
        for angle in [0.0, 90.0, 180.0, -90.0] {
            let (exact, _) = same_both_ways(&page, angle, Canvas::Expand, 255);
            assert_eq!(exact, 0, "{angle}");
        }
    }
}
