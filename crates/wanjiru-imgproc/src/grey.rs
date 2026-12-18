//! Colour to grey.
//!
//! The weights are the ones Pillow uses for `convert("L")`, ITU-R BT.601 luma in 16-bit fixed point:
//! `L = (19595 R + 38470 G + 7471 B + 32768) >> 16`. They add up to 65536, so grey in gives grey out
//! and the result is the rounded value of `0.299 R + 0.587 G + 0.114 B` (up to the weights' own
//! rounding). Integer arithmetic only: the result is the same on every platform, and equal to Pillow's
//! bit for bit (the oracle test checks all 2^24 colours on a sample and the whole grey axis).

use wanjiru_types::Result;

use crate::buffer::{Grey, Image, Rgb};

/// The luma of one colour: `(19595 r + 38470 g + 7471 b + 32768) >> 16`.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    reason = "the shifted value is at most 255"
)]
pub const fn luma(r: u8, g: u8, b: u8) -> u8 {
    // At most 255 * 65536 + 32768 < 2^32, and the shifted value is at most 255.
    let v = r as u32 * 19_595 + g as u32 * 38_470 + b as u32 * 7_471 + 0x8000;
    (v >> 16) as u8
}

/// The grey image of a colour image.
pub fn to_grey(img: &Image<Rgb>) -> Result<Image<Grey>> {
    let mut out = Image::<Grey>::new(img.width(), img.height())?;
    for (dst, px) in out
        .as_raw_mut()
        .iter_mut()
        .zip(img.as_raw().chunks_exact(3))
    {
        *dst = luma(px[0], px[1], px[2]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grey_in_grey_out() {
        for v in 0..=255_u8 {
            assert_eq!(luma(v, v, v), v);
        }
    }

    #[test]
    fn the_primaries_and_the_extremes() {
        assert_eq!(luma(0, 0, 0), 0);
        assert_eq!(luma(255, 255, 255), 255);
        assert_eq!(luma(255, 0, 0), 76); // 0.299 * 255 = 76.2
        assert_eq!(luma(0, 255, 0), 150); // 0.587 * 255 = 149.7
        assert_eq!(luma(0, 0, 255), 29); // 0.114 * 255 = 29.07
    }

    #[test]
    fn a_small_image() {
        let img = Image::<Rgb>::from_raw(2, 1, vec![255, 0, 0, 10, 20, 30]).unwrap();
        let grey = to_grey(&img).unwrap();
        assert_eq!((grey.width(), grey.height()), (2, 1));
        assert_eq!(grey.as_raw(), &[76, luma(10, 20, 30)]);
    }
}
