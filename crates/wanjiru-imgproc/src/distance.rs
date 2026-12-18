//! The exact Euclidean distance transform of the ink of a binary image.
//!
//! For every ink pixel (a sample of 0) the **squared** distance, in pixels, to the nearest paper pixel
//! (any other sample), measured between pixel centres; paper pixels get 0. If the image has no paper at
//! all the ink has no nearest paper and gets `u32::MAX`, as does a distance whose square does not fit
//! (an ink region more than 65535 pixels deep, possible only in images of more than 65536 pixels on a
//! side). Squares are kept because they are integers: the answer is exact, and `sqrt` of it is as exact
//! as a square root is.
//!
//! Half the largest distance to the paper inside a stroke is half its thickness, and that is what this
//! is used for: measuring the strokes of the text on a page.
//!
//! # How
//!
//! Meijster, Roerdink and Hesselink's algorithm ("A general algorithm for computing distance transforms
//! in linear time", 2000). One pass down and one up each column finds the distance to the nearest paper
//! pixel of the column; then each row is the lower envelope of the parabolas `(x - i)^2 + g(i)^2`, found in
//! one scan with a stack. All arithmetic is in integers; the intersections of parabolas use floor
//! division, which is what makes the answer exact.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "positions are below 2^28, their squares below 2^58: every conversion is of a value in range"
)]

use wanjiru_types::Result;

use crate::buffer::{Grey, Image, try_filled};

/// Squared distances of the ink of an image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DistanceMap {
    width: u32,
    height: u32,
    squared: Vec<u32>,
}

impl DistanceMap {
    /// Width of the image.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Height of the image.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// The squared distances, row after row.
    #[must_use]
    pub fn squared(&self) -> &[u32] {
        &self.squared
    }

    /// The squared distance at `(x, y)`. Panics outside the image.
    #[must_use]
    pub fn squared_at(&self, x: u32, y: u32) -> u32 {
        assert!(
            x < self.width && y < self.height,
            "pixel ({x}, {y}) is outside the image"
        );
        self.squared[y as usize * self.width as usize + x as usize]
    }

    /// The largest finite squared distance (0 if there is no ink, or no paper).
    #[must_use]
    pub fn max_squared(&self) -> u32 {
        self.squared
            .iter()
            .copied()
            .filter(|&d| d != u32::MAX)
            .max()
            .unwrap_or(0)
    }
}

/// The squared distance from every ink pixel to the nearest paper pixel; see the module documentation.
///
/// Fails only if memory cannot be had (`WNJ-E1008`).
pub fn distance_squared(img: &Image<Grey>) -> Result<DistanceMap> {
    let (width, height) = (img.width() as usize, img.height() as usize);
    // Larger than any distance inside the image: "no paper in this column".
    let infinity = (width + height) as u32;
    let mut g = try_filled(width * height, 0_u32)?;

    // Down each column: the distance to the nearest paper pixel above (or at).
    for (y, (row, samples)) in g
        .chunks_exact_mut(width)
        .zip(img.as_raw().chunks_exact(width))
        .enumerate()
    {
        if y == 0 {
            for (d, &s) in row.iter_mut().zip(samples) {
                *d = if s == 0 { infinity } else { 0 };
            }
        }
    }
    for y in 1..height {
        let (done, rest) = g.split_at_mut(y * width);
        let previous = &done[(y - 1) * width..];
        for ((d, &p), &s) in rest[..width]
            .iter_mut()
            .zip(previous)
            .zip(&img.as_raw()[y * width..(y + 1) * width])
        {
            *d = if s == 0 { (p + 1).min(infinity) } else { 0 };
        }
    }
    // Up each column: the nearest paper pixel below, if nearer.
    for y in (0..height.saturating_sub(1)).rev() {
        let (rest, done) = g.split_at_mut((y + 1) * width);
        for (d, &p) in rest[y * width..].iter_mut().zip(&done[..width]) {
            *d = (*d).min((p + 1).min(infinity));
        }
    }

    // Along each row: the lower envelope of the parabolas.
    let mut column = try_filled(width, 0_u32)?;
    let mut start = try_filled(width, 0_u32)?; // s[q]: the column whose parabola is lowest from t[q] on
    let mut from = try_filled(width, 0_u32)?; // t[q]
    let none = i64::from(infinity) * i64::from(infinity);
    let parabola = |x: i64, i: i64, gi: i64| (x - i) * (x - i) + gi * gi;
    for row in g.chunks_exact_mut(width) {
        column.copy_from_slice(row);
        let g_at = |i: usize| i64::from(column[i]);
        let mut q = 0_usize;
        start[0] = 0;
        from[0] = 0;
        for u in 1..width {
            let (uu, gu) = (u as i64, g_at(u));
            // Drop parabolas that the new one is below from where they start.
            loop {
                let s = start[q] as usize;
                if parabola(i64::from(from[q]), s as i64, g_at(s))
                    > parabola(i64::from(from[q]), uu, gu)
                {
                    if q == 0 {
                        start[0] = u as u32;
                        from[0] = 0;
                        break;
                    }
                    q -= 1;
                } else {
                    // The new parabola is lowest from the first integer after the crossing.
                    let (i, gi) = (i64::from(start[q]), g_at(start[q] as usize));
                    let crossing = (uu * uu - i * i + gu * gu - gi * gi).div_euclid(2 * (uu - i));
                    let begins = crossing + 1;
                    if begins < width as i64 {
                        q += 1;
                        start[q] = u as u32;
                        from[q] = begins as u32;
                    }
                    break;
                }
            }
        }
        for u in (0..width).rev() {
            let d = parabola(u as i64, i64::from(start[q]), g_at(start[q] as usize));
            row[u] = if d >= none {
                u32::MAX
            } else {
                d.min(i64::from(u32::MAX)) as u32
            };
            if u as u32 == from[q] && q > 0 {
                q -= 1;
            }
        }
    }
    Ok(DistanceMap {
        width: img.width(),
        height: img.height(),
        squared: g,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn random(width: u32, height: u32, seed: u32, ink_per_256: u32) -> Image<Grey> {
        let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(3);
        let data = (0..width * height)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                if (state >> 8) % 256 < ink_per_256 {
                    0
                } else {
                    255
                }
            })
            .collect();
        Image::from_raw(width, height, data).unwrap()
    }

    /// Every ink pixel against every paper pixel.
    fn brute_force(img: &Image<Grey>) -> Vec<u32> {
        let (w, h) = (img.width() as usize, img.height() as usize);
        let paper: Vec<(i64, i64)> = (0..w * h)
            .filter(|&i| img.as_raw()[i] != 0)
            .map(|i| ((i % w) as i64, (i / w) as i64))
            .collect();
        (0..w * h)
            .map(|i| {
                if img.as_raw()[i] != 0 {
                    return 0;
                }
                let (x, y) = ((i % w) as i64, (i / w) as i64);
                paper
                    .iter()
                    .map(|&(px, py)| (x - px) * (x - px) + (y - py) * (y - py))
                    .min()
                    .map_or(u32::MAX, |d| d as u32)
            })
            .collect()
    }

    #[test]
    fn a_block_by_hand() {
        // A 5 x 5 block of ink in a 9 x 7 page: the centre pixel is 3 from the paper (above and below:
        // rows 0,1 of paper above and 5,6 below; the block spans rows 1..6 and columns 2..7).
        let mut img = Image::<Grey>::filled(9, 7, 255).unwrap();
        for y in 1..6 {
            for x in 2..7 {
                img.row_mut(y)[x] = 0;
            }
        }
        let d = distance_squared(&img).unwrap();
        assert_eq!(d.squared_at(4, 3), 9); // 3 from the paper above and below
        assert_eq!(d.squared_at(2, 1), 1);
        assert_eq!(d.squared_at(3, 2), 4);
        assert_eq!(d.squared_at(0, 0), 0);
        assert_eq!(d.max_squared(), 9);
    }

    #[test]
    fn equals_the_brute_force_definition() {
        let mut compared = 0;
        for (i, &(w, h)) in [(1, 1), (1, 9), (9, 1), (7, 5), (23, 17), (40, 31), (64, 20)]
            .iter()
            .enumerate()
        {
            for density in [8, 64, 128, 200, 240, 256, 255] {
                let img = random(w, h, i as u32 * 7 + density, density);
                assert_eq!(
                    distance_squared(&img).unwrap().squared(),
                    &brute_force(&img)[..],
                    "{w}x{h} density {density}"
                );
                compared += 1;
            }
        }
        assert_eq!(compared, 49);
    }

    #[test]
    fn ink_without_paper_has_no_distance() {
        let black = Image::<Grey>::filled(10, 6, 0).unwrap();
        assert!(
            distance_squared(&black)
                .unwrap()
                .squared()
                .iter()
                .all(|&d| d == u32::MAX)
        );
        assert_eq!(distance_squared(&black).unwrap().max_squared(), 0);
        let white = Image::<Grey>::filled(10, 6, 255).unwrap();
        assert!(
            distance_squared(&white)
                .unwrap()
                .squared()
                .iter()
                .all(|&d| d == 0)
        );
        // One paper pixel in the corner of a black page: distances to it.
        let mut img = Image::<Grey>::filled(12, 9, 0).unwrap();
        img.row_mut(0)[0] = 255;
        assert_eq!(
            distance_squared(&img).unwrap().squared(),
            &brute_force(&img)[..]
        );
    }

    #[test]
    fn stroke_thickness_shows_in_the_largest_distance() {
        for thickness in [1_u32, 2, 3, 5, 8, 13] {
            let mut img = Image::<Grey>::filled(60, 40, 255).unwrap();
            for y in 10..10 + thickness {
                for x in 5..55 {
                    img.row_mut(y)[x] = 0;
                }
            }
            let d = distance_squared(&img).unwrap();
            // The middle of a stroke of t pixels is (t + 1) / 2 from the paper, rounded down.
            let expect = (thickness.div_ceil(2)) * (thickness.div_ceil(2));
            assert_eq!(d.max_squared(), expect, "thickness {thickness}");
        }
    }
}
