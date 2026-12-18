//! Uneven lighting: the brightness of the paper over a page, and dividing it out.
//!
//! A page photographed with a phone is lit unevenly (a shadow across a corner, a lamp in the middle), so
//! the paper is brighter in some places than in others, which defeats a single threshold. The paper is
//! the brightest thing in every neighbourhood larger than a stroke, so its brightness is estimated from the
//! brightest sample of each block of the page; the page is then divided by that estimate, so that the
//! paper comes out at 255 wherever it was.
//!
//! The steps, all in integers (the same on every platform):
//!
//! 1. the maximum of every `block` by `block` block (the blocks at the right and bottom edges may be
//!    smaller);
//! 2. a closing over 3 by 3 blocks (maximum, then minimum), which fills the blocks that are ink from end
//!    to end (a heading, a stamp) from their neighbours and leaves slopes and peaks as they are, but kept
//!    only where it raises a block by more than a fifth (the one-sided windows at the edge of the page
//!    would otherwise raise the last block of a slope); a 3 by 3 mean (the ends extended by odd reflection, which leaves a linear ramp unchanged right to the
//!    edge), which removes the steps; and a correction for the fact that the brightest sample of a block
//!    on a slope lies at its bright corner, half a block from its centre: the background at the centre is
//!    the smoothed maximum less `(|dx| + |dy|) / 4`, `dx` and `dy` being the differences of the smoothed
//!    maxima across the block;
//! 3. the gain `255 / background` at the centre of every block, with the background taken to be at
//!    least [`MIN_BACKGROUND`] so that the gain never exceeds `255 / 32`, just under 8;
//! 4. the gain at every pixel by bilinear interpolation between the centres of the four nearest blocks,
//!    where one more row and column of blocks all round the page has its background extrapolated
//!    linearly, so that the half block at the edge is interpolated too (the gain is interpolated, not the
//!    background, so that no division is needed per pixel), limited to the range of the gains;
//! 5. `value * gain`, rounded and limited to 255.
//!
//! The paper never gets darker (the background is at most 255). A page already evenly white comes out
//! unchanged, sample for sample. Pick `block` larger than the thickest stroke that should survive, and
//! smaller than the scale at which the light changes: 32 to 64 pixels suit text at 150 to 300 dpi.
//! Ink regions much larger than a block are not recognised as ink and are brightened too.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "block counts and positions are below 2^28, so they fit every integer type used; backgrounds are \
              clamped to 32..=255 before they become bytes, fixed-point gains are below 2^20 and \
              interpolation weights are at most 256"
)]

use wanjiru_types::Result;

use crate::buffer::{Grey, Image, try_filled};
use crate::morph::close;
use crate::util::bad_argument;

/// The darkest background ever assumed: the gain is at most `255 / MIN_BACKGROUND`.
pub const MIN_BACKGROUND: u8 = 32;
/// The smallest and largest block sides.
pub const BLOCK_RANGE: core::ops::RangeInclusive<u32> = 4..=255;

/// The brightest sample of every block, as a small image of `ceil(w / block)` by `ceil(h / block)`.
pub(crate) fn block_maxima(img: &Image<Grey>, block: usize) -> Result<Image<Grey>> {
    let (width, height) = (img.width() as usize, img.height() as usize);
    let (columns, rows) = (width.div_ceil(block), height.div_ceil(block));
    let mut out = try_filled(columns * rows, 0_u8)?;
    let mut line = try_filled(width, 0_u8)?;
    for (by, slot_row) in out.chunks_exact_mut(columns).enumerate() {
        line.fill(0);
        for y in by * block..((by + 1) * block).min(height) {
            for (m, &v) in line.iter_mut().zip(img.row(y as u32)) {
                *m = (*m).max(v);
            }
        }
        for (slot, chunk) in slot_row.iter_mut().zip(line.chunks(block)) {
            *slot = chunk.iter().copied().max().unwrap_or(0);
        }
    }
    Image::from_raw(columns as u32, rows as u32, out)
}

/// The mean of three neighbours along a line, the ends extended by odd reflection (`g[-1] = 2 g[0] -
/// g[1]`), so that a straight ramp is unchanged right up to its ends.
fn smooth_line(line: &mut [i32]) {
    let n = line.len();
    if n < 2 {
        return;
    }
    let before = line.to_vec();
    for i in 0..n {
        let left = if i == 0 {
            2 * before[0] - before[1]
        } else {
            before[i - 1]
        };
        let right = if i + 1 == n {
            2 * before[n - 1] - before[n - 2]
        } else {
            before[i + 1]
        };
        line[i] = (left + before[i] + right + 1).div_euclid(3);
    }
}

/// The background at the centre of every block from the (closed) maxima of the blocks; see the module
/// documentation.
fn background(closed: &Image<Grey>) -> Vec<u8> {
    let (columns, rows) = (closed.width() as usize, closed.height() as usize);
    let mut grid: Vec<i32> = closed.as_raw().iter().map(|&v| i32::from(v)).collect();
    for row in grid.chunks_exact_mut(columns) {
        smooth_line(row);
    }
    let mut column = vec![0_i32; rows];
    for x in 0..columns {
        for (y, c) in column.iter_mut().enumerate() {
            *c = grid[y * columns + x];
        }
        smooth_line(&mut column);
        for (y, &c) in column.iter().enumerate() {
            grid[y * columns + x] = c;
        }
    }
    let smooth = grid.clone();
    // The difference across the block and the number of block steps it spans (1 at an edge, else 2).
    let difference = |at: &dyn Fn(usize) -> i32, i: usize, n: usize| -> i32 {
        let (lo, hi) = (i.saturating_sub(1), (i + 1).min(n - 1));
        if hi == lo {
            0
        } else {
            (at(hi) - at(lo)).abs() * (2 / (hi - lo) as i32)
        }
    };
    for y in 0..rows {
        for x in 0..columns {
            let dx = difference(&|i| smooth[y * columns + i], x, columns);
            let dy = difference(&|j| smooth[j * columns + x], y, rows);
            let corrected = smooth[y * columns + x] - (dx + dy + 2).div_euclid(4);
            grid[y * columns + x] = corrected.clamp(i32::from(MIN_BACKGROUND), 255);
        }
    }
    grid.into_iter().map(|v| v as u8).collect()
}

/// For each of `n` pixels, the node `i` (of `nodes`) at or before its position and how far it is toward
/// node `i + 1`, in 256ths (`0..=256`): linear interpolation between the centres of the nodes. Node 0 is
/// the halo node, centred half a block before the page; node `j` is centred on block `j - 1`.
fn interpolation(n: usize, block: usize, nodes: usize) -> Vec<(usize, i32)> {
    (0..n)
        .map(|p| {
            // Position, in half pixels, from the centre of node 0.
            let numerator = 2 * p as i64 + 1 + block as i64;
            let denominator = 2 * block as i64;
            let node = (numerator / denominator).min(nodes as i64 - 2);
            let fraction = ((numerator - node * denominator) * 256 + block as i64) / denominator;
            (node as usize, fraction as i32)
        })
        .collect()
}

/// `line` with one more value at each end, by linear extrapolation (`2 a - b`), not below `low` and not
/// above 255; a single value is repeated.
fn extend(line: &[i32], low: i32) -> Vec<i32> {
    let n = line.len();
    let (first, last) = if n >= 2 {
        (2 * line[0] - line[1], 2 * line[n - 1] - line[n - 2])
    } else {
        (line[0], line[0])
    };
    let limit = |v: i32| v.clamp(low, 255);
    let mut out = Vec::with_capacity(n + 2);
    out.push(limit(first));
    out.extend_from_slice(line);
    out.push(limit(last));
    out
}

/// A `columns` by `rows` grid with a halo of one extrapolated node all round: `(columns + 2)` by
/// `(rows + 2)`.
fn with_halo(grid: &[i32], columns: usize, rows: usize, low: i32) -> Vec<i32> {
    let wide = columns + 2;
    let padded_rows: Vec<Vec<i32>> = grid
        .chunks_exact(columns)
        .map(|row| extend(row, low))
        .collect();
    let mut out = vec![0_i32; wide * (rows + 2)];
    for x in 0..wide {
        let column: Vec<i32> = padded_rows.iter().map(|row| row[x]).collect();
        for (y, v) in extend(&column, low).into_iter().enumerate() {
            out[y * wide + x] = v;
        }
    }
    out
}

/// The gains are between 1 (the paper is already white) and 255 / `MIN_BACKGROUND`, in 16.16 fixed point.
const MIN_GAIN: i64 = 1 << 16;
const MAX_GAIN: i64 = ((255_i64 << 16) + MIN_BACKGROUND as i64 / 2) / MIN_BACKGROUND as i64;

/// `a + (b - a) * weight / 256`, rounded, limited to the range of the gains.
#[inline]
fn blend(a: u32, b: u32, weight: i32) -> u32 {
    let w = i64::from(weight);
    ((i64::from(a) * (256 - w) + i64::from(b) * w + 128) >> 8).clamp(MIN_GAIN, MAX_GAIN) as u32
}

/// Divide out the brightness of the paper; see the module documentation.
///
/// `block` must be in `4..=255`, else `WNJ-E1009`.
pub fn flatten_illumination(img: &Image<Grey>, block: u32) -> Result<Image<Grey>> {
    if !BLOCK_RANGE.contains(&block) {
        return Err(bad_argument(format!(
            "block must be in {}..={}, not {block}",
            BLOCK_RANGE.start(),
            BLOCK_RANGE.end()
        )));
    }
    let block = block as usize;
    let (width, height) = (img.width() as usize, img.height() as usize);
    let maxima = block_maxima(img, block)?;
    let (columns, rows) = (maxima.width() as usize, maxima.height() as usize);
    // The closing, on the maxima with a halo that continues their slope, so that the windows at the edge
    // of the page do not raise the blocks there.
    let halo: Vec<u8> = with_halo(
        &maxima
            .as_raw()
            .iter()
            .map(|&v| i32::from(v))
            .collect::<Vec<_>>(),
        columns,
        rows,
        0,
    )
    .into_iter()
    .map(|v| v as u8)
    .collect();
    let closed = close(
        &Image::from_raw(columns as u32 + 2, rows as u32 + 2, halo)?,
        3,
        3,
    )?;
    let mut filled = Vec::with_capacity(columns * rows);
    for y in 0..rows {
        for x in 0..columns {
            let (m, c) = (
                u32::from(maxima.row(y as u32)[x]),
                u32::from(closed.row(y as u32 + 1)[x + 1]),
            );
            filled.push(if (c - m) * 5 > c { c } else { m } as u8);
        }
    }
    let levels = background(&Image::from_raw(columns as u32, rows as u32, filled)?);

    // The background on the grid of nodes: the blocks, and a halo of one node all round (extrapolated),
    // so that every pixel lies between four nodes. Then the gain at every node, 16.16 fixed point.
    let wide = columns + 2;
    let nodes = with_halo(
        &levels.iter().map(|&v| i32::from(v)).collect::<Vec<_>>(),
        columns,
        rows,
        i32::from(MIN_BACKGROUND),
    );
    let mut gains = try_filled(wide * (rows + 2), 0_u32)?;
    for (g, &level) in gains.iter_mut().zip(&nodes) {
        let level = level as u32;
        *g = ((255_u32 << 16) + level / 2) / level;
    }

    let across = interpolation(width, block, wide);
    let down = interpolation(height, block, rows + 2);
    let mut line = try_filled(wide, 0_u32)?;
    let mut out = try_filled(width * height, 0_u8)?;
    for (y, (dst, src)) in out
        .chunks_exact_mut(width)
        .zip(img.as_raw().chunks_exact(width))
        .enumerate()
    {
        let (node, weight) = down[y];
        let upper = &gains[node * wide..(node + 1) * wide];
        let lower = &gains[(node + 1) * wide..(node + 2) * wide];
        for ((l, &a), &b) in line.iter_mut().zip(upper).zip(lower) {
            *l = blend(a, b, weight);
        }
        for ((d, &v), &(i, f)) in dst.iter_mut().zip(src).zip(&across) {
            let gain = blend(line[i], line[i + 1], f);
            *d = ((u32::from(v) * gain + 0x8000) >> 16).min(255) as u8;
        }
    }
    Image::from_raw(img.width(), img.height(), out)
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

    /// A page of text-like strokes on paper of brightness `paper(x, y)`.
    fn page(width: u32, height: u32, paper: impl Fn(u32, u32) -> f64) -> Image<Grey> {
        let mut data = Vec::new();
        for y in 0..height {
            for x in 0..width {
                // Horizontal dashes 2 rows thick every 12 rows, 6 on and 4 off: 30 % ink in the line rows.
                let ink = y % 12 < 2 && x % 10 < 6;
                let p = paper(x, y);
                data.push(if ink {
                    (p * 0.1).round() as u8
                } else {
                    p.round() as u8
                });
            }
        }
        Image::from_raw(width, height, data).unwrap()
    }

    #[test]
    fn an_evenly_white_page_is_unchanged() {
        let img = page(200, 150, |_, _| 255.0);
        for block in [4, 16, 32, 255] {
            assert_eq!(
                flatten_illumination(&img, block).unwrap(),
                img,
                "block {block}"
            );
        }
        let white = Image::<Grey>::filled(33, 17, 255).unwrap();
        assert_eq!(flatten_illumination(&white, 8).unwrap(), white);
    }

    #[test]
    fn a_ramp_and_a_vignette_are_flattened() {
        let clean = page(320, 240, |_, _| 255.0);
        let ramp = page(320, 240, |x, y| {
            255.0 * (1.0 - 0.6 * (f64::from(x) / 320.0 * 0.9 + f64::from(y) / 240.0 * 0.1))
        });
        let vignette = page(320, 240, |x, y| {
            let (dx, dy) = (f64::from(x) - 160.0, f64::from(y) - 120.0);
            255.0 * (1.0 - 0.6 * (dx * dx + dy * dy) / (160.0 * 160.0 + 120.0 * 120.0))
        });
        let error = |a: &Image<Grey>, b: &Image<Grey>| -> f64 {
            a.as_raw()
                .iter()
                .zip(b.as_raw())
                .map(|(&p, &q)| (f64::from(p) - f64::from(q)).abs())
                .sum::<f64>()
                / a.as_raw().len() as f64
        };
        for (name, uneven) in [("ramp", &ramp), ("vignette", &vignette)] {
            let before = error(uneven, &clean);
            let flat = flatten_illumination(uneven, 32).unwrap();
            let after = error(&flat, &clean);
            assert!(before > 40.0, "{name}: before {before}");
            assert!(
                after < before / 8.0,
                "{name}: before {before}, after {after}"
            );
            // The paper (the brightest pixels of each 32 x 32 block) is within a few levels of white.
            let paper = block_maxima(&flat, 32).unwrap();
            assert!(
                paper.as_raw().iter().all(|&v| v >= 240),
                "{name}: {:?}",
                paper.as_raw().iter().min()
            );
        }
    }

    #[test]
    fn the_flattened_page_never_gets_darker() {
        let ramp = page(200, 100, |x, _| 255.0 * (1.0 - 0.5 * f64::from(x) / 200.0));
        let flat = flatten_illumination(&ramp, 16).unwrap();
        assert!(flat.as_raw().iter().zip(ramp.as_raw()).all(|(f, r)| f >= r));
    }

    #[test]
    fn small_and_odd_sizes_work_and_block_sizes_are_checked() {
        for (w, h) in [(1, 1), (1, 30), (30, 1), (5, 7), (33, 65)] {
            let img = page(w, h, |x, _| 200.0 - f64::from(x));
            let out = flatten_illumination(&img, 8).unwrap();
            assert_eq!((out.width(), out.height()), (w, h));
        }
        let img = Image::<Grey>::filled(10, 10, 100).unwrap();
        for block in [0, 3, 256, u32::MAX] {
            assert_eq!(
                flatten_illumination(&img, block).unwrap_err().code(),
                wanjiru_types::codes::IMAGE_ARGUMENT,
                "{block}"
            );
        }
        // A dark flat page (everything 100): brightened to 255.
        assert!(
            flatten_illumination(&img, 4)
                .unwrap()
                .as_raw()
                .iter()
                .all(|&v| v == 255)
        );
        // The gain is limited to 255 / 32: a page of 20s becomes 159.
        let dim = Image::<Grey>::filled(10, 10, 20).unwrap();
        assert!(
            flatten_illumination(&dim, 4)
                .unwrap()
                .as_raw()
                .iter()
                .all(|&v| v == 159)
        );
    }

    #[test]
    fn interpolation_weights_are_consistent() {
        // Block 4 over 12 pixels (3 blocks and a halo node at each end: centres at -2, 2, 6, 10, 14).
        let table = interpolation(12, 4, 5);
        let expect: [(usize, i32); 12] = [
            (0, 160),
            (0, 224),
            (1, 32),
            (1, 96),
            (1, 160),
            (1, 224),
            (2, 32),
            (2, 96),
            (2, 160),
            (2, 224),
            (3, 32),
            (3, 96),
        ];
        assert_eq!(table, expect);
        // Every position of any page is between two nodes.
        for (n, block) in [(1_usize, 4_usize), (7, 16), (100, 32), (33, 255)] {
            let nodes = n.div_ceil(block) + 2;
            assert!(
                interpolation(n, block, nodes)
                    .iter()
                    .all(|&(i, f)| i + 1 < nodes && (0..=256).contains(&f)),
                "{n} {block}"
            );
        }
    }

    #[test]
    fn extension_continues_a_line() {
        assert_eq!(extend(&[100, 110, 120], 32), vec![90, 100, 110, 120, 130]);
        assert_eq!(extend(&[200], 32), vec![200, 200, 200]);
        assert_eq!(extend(&[40, 35], 32), vec![45, 40, 35, 32]); // limited below
        assert_eq!(extend(&[40, 35], 0), vec![45, 40, 35, 30]);
        assert_eq!(extend(&[250, 255], 32), vec![245, 250, 255, 255]);
        // A grid is extended along both axes, the corners included.
        let grid = [10, 20, 30, 20, 30, 40];
        assert_eq!(
            with_halo(&grid, 3, 2, 0),
            vec![
                0, 0, 10, 20, 30, 0, 10, 20, 30, 40, 10, 20, 30, 40, 50, 20, 30, 40, 50, 60
            ]
        );
    }

    #[test]
    fn blending_extrapolates_a_straight_line_and_stays_within_the_gains() {
        let (a, b) = (100_000_u32, 200_000_u32);
        assert_eq!(blend(a, b, 0), a);
        assert_eq!(blend(a, b, 256), b);
        assert_eq!(blend(a, b, 128), 150_000);
        assert_eq!(blend(a, b, 320), 225_000); // beyond b, on the same line
        assert_eq!(blend(a, b, -64), 75_000);
        assert_eq!(i64::from(blend(a, b, 100_000)), MAX_GAIN);
        assert_eq!(i64::from(blend(a, b, -100_000)), MIN_GAIN);
    }
}
