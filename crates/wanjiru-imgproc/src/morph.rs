//! Morphology on grey images with a rectangle: erosion, dilation, opening and closing.
//!
//! The erosion at a pixel is the **minimum** over a window, the dilation the **maximum**. The window is
//! `window_x` by `window_y` pixels with its anchor at `(window_x / 2, window_y / 2)`: it reaches
//! `window_x / 2` pixels to the left and `window_x - 1 - window_x / 2` to the right (and likewise up and
//! down), so it is centred when its sides are odd. This is OpenCV's convention. Pixels outside the image
//! do not take part (they count as 255 for a minimum and 0 for a maximum).
//!
//! These are the names of grey-level morphology, in which bright is high. On an image whose ink is 0 and
//! whose paper is 255, the **erosion darkens**: it makes the ink thicker; the dilation thins it. Opening
//! (erosion, then dilation) removes bright features smaller than the window; closing (dilation, then
//! erosion) removes dark ones, ink strokes among them, which leaves the paper: that is how the
//! illumination of a page is estimated.
//!
//! The second step of an opening or closing uses the window reflected about the anchor, so the results
//! are real openings and closings (opening never brightens, closing never darkens, each is idempotent)
//! for every window, even or odd.
//!
//! # How
//!
//! A minimum over a window of `n` samples is the minimum of two minima over `p` samples, `p` the largest
//! power of two not above `n`, and the minimum over `2p` samples is the minimum of two over `p`: so
//! `log2(p)` passes, each the minimum of a row (or a column) with a shifted copy of itself, give all the
//! minima over `p` samples, and one more pass the minimum over `n`. Each pass is a minimum of two byte
//! slices, which the compiler turns into 16 comparisons at a time. The work does not grow with the window,
//! except by `log2(n)`.

use wanjiru_types::Result;

use crate::buffer::{Grey, Image, try_filled};
use crate::util::bad_argument;

/// The largest side of a window.
pub const MAX_WINDOW: u32 = 4095;

#[inline]
fn pick<const MIN: bool>(a: u8, b: u8) -> u8 {
    if MIN { a.min(b) } else { a.max(b) }
}

/// `dst[i] = pick(dst[i], other[i])`.
#[inline]
fn combine<const MIN: bool>(dst: &mut [u8], other: &[u8]) {
    for (d, &o) in dst.iter_mut().zip(other) {
        *d = pick::<MIN>(*d, o);
    }
}

/// Reach of the window from a pixel: `(before, after)`, so the window of pixel `i` is
/// `i - before ..= i + after`. Reaches beyond the image are cut to its size, which changes nothing
/// (what lies outside is neutral) and bounds the memory.
fn reach(window: u32, size: u32, reflected: bool) -> (usize, usize) {
    let before = (window / 2) as usize;
    let after = window as usize - 1 - before;
    let (before, after) = if reflected {
        (after, before)
    } else {
        (before, after)
    };
    let cap = size as usize - 1;
    (before.min(cap), after.min(cap))
}

/// Minima (or maxima) over windows of `window` samples of `cur`, a row of `length` samples: leaves
/// in `cur` the extremum over `p` samples starting at each index (valid up to `length - p`) and returns
/// `p`, the largest power of two not above `window`.
fn doubling<const MIN: bool>(
    cur: &mut Vec<u8>,
    next: &mut Vec<u8>,
    length: usize,
    window: usize,
) -> usize {
    let mut span = 1;
    while span * 2 <= window {
        let valid = length + 1 - 2 * span;
        for ((n, &a), &b) in next[..valid]
            .iter_mut()
            .zip(&cur[..valid])
            .zip(&cur[span..span + valid])
        {
            *n = pick::<MIN>(a, b);
        }
        std::mem::swap(cur, next);
        span *= 2;
    }
    span
}

fn filter<const MIN: bool>(
    img: &Image<Grey>,
    (xa, xb): (usize, usize),
    (ya, yb): (usize, usize),
) -> Result<Image<Grey>> {
    let neutral = if MIN { 255 } else { 0 };
    let (width, height) = (img.width() as usize, img.height() as usize);
    let rows = height + ya + yb;
    let mut buf = try_filled(rows * width, neutral)?;
    buf[ya * width..(ya + height) * width].copy_from_slice(img.as_raw());

    // Along the rows.
    if xa + xb > 0 {
        let length = width + xa + xb;
        let window = xa + xb + 1;
        let mut cur = try_filled(length, neutral)?;
        let mut next = try_filled(length, neutral)?;
        for row in buf[ya * width..(ya + height) * width].chunks_exact_mut(width) {
            cur[..xa].fill(neutral);
            cur[xa..xa + width].copy_from_slice(row);
            cur[xa + width..].fill(neutral);
            let span = doubling::<MIN>(&mut cur, &mut next, length, window);
            let extra = window - span;
            row.copy_from_slice(&cur[..width]);
            if extra > 0 {
                combine::<MIN>(row, &cur[extra..extra + width]);
            }
        }
    }

    // Down the columns: whole rows at a time, in place, each row combined with a row below it.
    if ya + yb > 0 {
        let window = ya + yb + 1;
        let mut span = 1;
        while span * 2 <= window {
            for y in 0..rows + 1 - 2 * span {
                let (head, tail) = buf.split_at_mut((y + span) * width);
                combine::<MIN>(&mut head[y * width..(y + 1) * width], &tail[..width]);
            }
            span *= 2;
        }
        let extra = window - span;
        if extra > 0 {
            for y in 0..height {
                let (head, tail) = buf.split_at_mut((y + extra) * width);
                combine::<MIN>(&mut head[y * width..(y + 1) * width], &tail[..width]);
            }
        }
    }
    buf.truncate(width * height);
    Image::from_raw(img.width(), img.height(), buf)
}

fn run<const MIN: bool>(
    img: &Image<Grey>,
    window_x: u32,
    window_y: u32,
    reflected: bool,
) -> Result<Image<Grey>> {
    for (name, w) in [("window_x", window_x), ("window_y", window_y)] {
        if !(1..=MAX_WINDOW).contains(&w) {
            return Err(bad_argument(format!(
                "{name} must be in 1..={MAX_WINDOW}, not {w}"
            )));
        }
    }
    filter::<MIN>(
        img,
        reach(window_x, img.width(), reflected),
        reach(window_y, img.height(), reflected),
    )
}

/// The minimum over the window at every pixel: darkens (thickens ink). See the module documentation.
///
/// Both sides of the window must be in `1..=4095`, else `WNJ-E1009`; the same holds for the other three.
pub fn erode(img: &Image<Grey>, window_x: u32, window_y: u32) -> Result<Image<Grey>> {
    run::<true>(img, window_x, window_y, false)
}

/// The maximum over the window at every pixel: brightens (thins ink).
pub fn dilate(img: &Image<Grey>, window_x: u32, window_y: u32) -> Result<Image<Grey>> {
    run::<false>(img, window_x, window_y, false)
}

/// Erosion, then dilation by the reflected window: removes bright features smaller than the window.
pub fn open(img: &Image<Grey>, window_x: u32, window_y: u32) -> Result<Image<Grey>> {
    let eroded = run::<true>(img, window_x, window_y, false)?;
    run::<false>(&eroded, window_x, window_y, true)
}

/// Dilation, then erosion by the reflected window: removes dark features (ink) smaller than the window.
pub fn close(img: &Image<Grey>, window_x: u32, window_y: u32) -> Result<Image<Grey>> {
    let dilated = run::<false>(img, window_x, window_y, false)?;
    run::<true>(&dilated, window_x, window_y, true)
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

    fn random(width: u32, height: u32, seed: u32) -> Image<Grey> {
        let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(7);
        let data = (0..width * height)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state >> 9) as u8
            })
            .collect();
        Image::from_raw(width, height, data).unwrap()
    }

    /// The extremum over the window by the definition.
    fn reference(img: &Image<Grey>, wx: u32, wy: u32, min: bool, reflected: bool) -> Vec<u8> {
        let (w, h) = (img.width() as usize, img.height() as usize);
        let (xa, xb) = reach(wx, img.width(), reflected);
        let (ya, yb) = reach(wy, img.height(), reflected);
        let mut out = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let mut acc = if min { 255 } else { 0 };
                for yy in y.saturating_sub(ya)..=(y + yb).min(h - 1) {
                    for xx in x.saturating_sub(xa)..=(x + xb).min(w - 1) {
                        let v = img.row(yy as u32)[xx];
                        acc = if min { acc.min(v) } else { acc.max(v) };
                    }
                }
                out.push(acc);
            }
        }
        out
    }

    #[test]
    fn a_row_by_hand() {
        let img = Image::<Grey>::from_raw(7, 1, vec![5, 3, 8, 1, 9, 2, 7]).unwrap();
        assert_eq!(erode(&img, 3, 1).unwrap().as_raw(), &[3, 3, 1, 1, 1, 2, 2]);
        assert_eq!(dilate(&img, 3, 1).unwrap().as_raw(), &[5, 8, 8, 9, 9, 9, 7]);
        // Even window: the anchor is at 2, so the window of x is x-2 ..= x+1.
        assert_eq!(erode(&img, 4, 1).unwrap().as_raw(), &[3, 3, 1, 1, 1, 1, 2]);
        assert_eq!(dilate(&img, 4, 1).unwrap().as_raw(), &[5, 8, 8, 9, 9, 9, 9]);
        // The same down a column.
        let col = Image::<Grey>::from_raw(1, 7, vec![5, 3, 8, 1, 9, 2, 7]).unwrap();
        assert_eq!(erode(&col, 1, 4).unwrap().as_raw(), &[3, 3, 1, 1, 1, 1, 2]);
        assert_eq!(dilate(&col, 1, 3).unwrap().as_raw(), &[5, 8, 8, 9, 9, 9, 7]);
    }

    #[test]
    fn every_operation_equals_the_definition() {
        let sizes = [(1, 1), (1, 7), (7, 1), (10, 9), (37, 23), (64, 5)];
        let windows = [1, 2, 3, 4, 5, 7, 8, 9, 16, 17, 31, 32, 33, 255, 4095];
        let mut cases = 0;
        for (i, &(w, h)) in sizes.iter().enumerate() {
            let img = random(w, h, i as u32 + 1);
            for &wx in &windows {
                for &wy in &[1, 2, 3, 6, 8, 15, 31, 4095] {
                    assert_eq!(
                        erode(&img, wx, wy).unwrap().as_raw(),
                        &reference(&img, wx, wy, true, false)[..],
                        "erode {w}x{h} {wx}x{wy}"
                    );
                    assert_eq!(
                        dilate(&img, wx, wy).unwrap().as_raw(),
                        &reference(&img, wx, wy, false, false)[..],
                        "dilate {w}x{h} {wx}x{wy}"
                    );
                    let eroded =
                        Image::from_raw(w, h, reference(&img, wx, wy, true, false)).unwrap();
                    let opened = reference(&eroded, wx, wy, false, true);
                    assert_eq!(
                        open(&img, wx, wy).unwrap().as_raw(),
                        &opened[..],
                        "open {w}x{h} {wx}x{wy}"
                    );
                    let dilated =
                        Image::from_raw(w, h, reference(&img, wx, wy, false, false)).unwrap();
                    let closed = reference(&dilated, wx, wy, true, true);
                    assert_eq!(
                        close(&img, wx, wy).unwrap().as_raw(),
                        &closed[..],
                        "close {w}x{h} {wx}x{wy}"
                    );
                    cases += 1;
                }
            }
        }
        assert!(cases > 600);
    }

    fn invert(img: &Image<Grey>) -> Image<Grey> {
        Image::from_raw(
            img.width(),
            img.height(),
            img.as_raw().iter().map(|&v| 255 - v).collect(),
        )
        .unwrap()
    }

    #[test]
    fn the_laws_of_morphology_hold_for_even_and_odd_windows() {
        let img = random(41, 29, 77);
        for (wx, wy) in [(3, 3), (4, 4), (5, 2), (8, 7), (16, 1), (1, 9), (12, 12)] {
            // Duality: erosion is dilation of the negative.
            assert_eq!(
                erode(&img, wx, wy).unwrap(),
                invert(&dilate(&invert(&img), wx, wy).unwrap()),
                "{wx}x{wy}"
            );
            let opened = open(&img, wx, wy).unwrap();
            let closed = close(&img, wx, wy).unwrap();
            // Anti-extensive and extensive.
            assert!(
                opened
                    .as_raw()
                    .iter()
                    .zip(img.as_raw())
                    .all(|(o, v)| o <= v),
                "{wx}x{wy}"
            );
            assert!(
                closed
                    .as_raw()
                    .iter()
                    .zip(img.as_raw())
                    .all(|(c, v)| c >= v),
                "{wx}x{wy}"
            );
            // Idempotent.
            assert_eq!(open(&opened, wx, wy).unwrap(), opened, "{wx}x{wy}");
            assert_eq!(close(&closed, wx, wy).unwrap(), closed, "{wx}x{wy}");
            // Opening is below closing.
            assert!(
                opened
                    .as_raw()
                    .iter()
                    .zip(closed.as_raw())
                    .all(|(o, c)| o <= c)
            );
        }
    }

    #[test]
    fn closing_removes_thin_ink_and_opening_removes_thin_paper() {
        // A page of paper with a 2-pixel-wide ink stroke and a 1-pixel speck.
        let mut img = Image::<Grey>::filled(40, 30, 230).unwrap();
        for y in 5..25 {
            img.row_mut(y)[10] = 20;
            img.row_mut(y)[11] = 20;
        }
        img.row_mut(2)[30] = 10;
        let closed = close(&img, 5, 5).unwrap();
        assert!(closed.as_raw().iter().all(|&v| v == 230), "ink is gone");
        // A 2-wide gap of paper in a black page.
        let mut dark = Image::<Grey>::filled(40, 30, 10).unwrap();
        for y in 0..30 {
            dark.row_mut(y)[20] = 240;
            dark.row_mut(y)[21] = 240;
        }
        assert!(open(&dark, 5, 5).unwrap().as_raw().iter().all(|&v| v == 10));
        // A wide gap survives.
        let mut wide = Image::<Grey>::filled(40, 30, 10).unwrap();
        for y in 0..30 {
            for x in 10..20 {
                wide.row_mut(y)[x] = 240;
            }
        }
        assert_eq!(open(&wide, 5, 5).unwrap(), wide);
    }

    #[test]
    fn hostile_windows_are_refused_or_cheap() {
        let img = random(8, 8, 5);
        for (x, y) in [(0, 1), (1, 0), (4096, 1), (1, 4096), (u32::MAX, 1)] {
            for result in [
                erode(&img, x, y),
                dilate(&img, x, y),
                open(&img, x, y),
                close(&img, x, y),
            ] {
                assert_eq!(
                    result.unwrap_err().code(),
                    wanjiru_types::codes::IMAGE_ARGUMENT,
                    "{x} {y}"
                );
            }
        }
        // The largest window on a small image is the global extremum: and costs nothing.
        let min = *img.as_raw().iter().min().unwrap();
        assert!(
            erode(&img, 4095, 4095)
                .unwrap()
                .as_raw()
                .iter()
                .all(|&v| v == min)
        );
        // A window of 1 changes nothing.
        assert_eq!(erode(&img, 1, 1).unwrap(), img);
        assert_eq!(close(&img, 1, 1).unwrap(), img);
    }
}
