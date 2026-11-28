//! The eight orientations of a stored image, as the EXIF `Orientation` tag numbers them.
//!
//! A camera stores the sensor's rows and columns and records, in one tag, how the picture must be turned
//! to be seen upright. The tag's value `v` in `1..=8` names the dihedral transformation to apply to the
//! stored pixels; it is applied once, and the transform that it made is returned as an affine map so
//! that DocIR coordinates in the stored image (the `source` frame) can be carried to the upright page.
//!
//! | value | name | stored pixel `(x, y)` of a `w x h` image goes to |
//! |---|---|---|
//! | 1 | normal | `(x, y)` |
//! | 2 | mirror horizontal | `(w-1-x, y)` |
//! | 3 | rotate 180 | `(w-1-x, h-1-y)` |
//! | 4 | mirror vertical | `(x, h-1-y)` |
//! | 5 | transpose | `(y, x)` |
//! | 6 | rotate 90 clockwise | `(h-1-y, x)` |
//! | 7 | transverse | `(h-1-y, w-1-x)` |
//! | 8 | rotate 90 counter-clockwise | `(y, w-1-x)` |
//!
//! Values 5 to 8 swap the sides: the result is `h x w`.

use wanjiru_types::{Affine, Frame, Result};

use crate::buffer::{Image, PixelFormat};

/// One of the eight orientations.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Orientation {
    /// EXIF 1: as stored.
    Normal,
    /// EXIF 2: left and right exchanged.
    MirrorHorizontal,
    /// EXIF 3: turned half a turn.
    Rotate180,
    /// EXIF 4: top and bottom exchanged.
    MirrorVertical,
    /// EXIF 5: rows and columns exchanged.
    Transpose,
    /// EXIF 6: turned a quarter turn clockwise.
    Rotate90Clockwise,
    /// EXIF 7: transposed and turned half a turn.
    Transverse,
    /// EXIF 8: turned a quarter turn counter-clockwise.
    Rotate90CounterClockwise,
}

impl Orientation {
    /// The orientation for an EXIF tag value, or `None` outside `1..=8`.
    #[must_use]
    pub const fn from_exif(value: u16) -> Option<Self> {
        Some(match value {
            1 => Self::Normal,
            2 => Self::MirrorHorizontal,
            3 => Self::Rotate180,
            4 => Self::MirrorVertical,
            5 => Self::Transpose,
            6 => Self::Rotate90Clockwise,
            7 => Self::Transverse,
            8 => Self::Rotate90CounterClockwise,
            _ => return None,
        })
    }

    /// The EXIF tag value, `1..=8`.
    #[must_use]
    pub const fn exif_value(self) -> u16 {
        match self {
            Self::Normal => 1,
            Self::MirrorHorizontal => 2,
            Self::Rotate180 => 3,
            Self::MirrorVertical => 4,
            Self::Transpose => 5,
            Self::Rotate90Clockwise => 6,
            Self::Transverse => 7,
            Self::Rotate90CounterClockwise => 8,
        }
    }

    /// Whether the result has the stored image's height as its width.
    #[must_use]
    pub const fn swaps_axes(self) -> bool {
        self.exif_value() >= 5
    }

    /// The orientation that undoes this one.
    #[must_use]
    pub const fn inverse(self) -> Self {
        match self {
            Self::Rotate90Clockwise => Self::Rotate90CounterClockwise,
            Self::Rotate90CounterClockwise => Self::Rotate90Clockwise,
            other => other,
        }
    }

    /// The size of the result for a stored image of `width x height`.
    #[must_use]
    pub const fn output_size(self, width: u32, height: u32) -> (u32, u32) {
        if self.swaps_axes() {
            (height, width)
        } else {
            (width, height)
        }
    }

    /// Where stored pixel `(x, y)` of a `width x height` image lands. The pixel must be inside the image.
    #[must_use]
    pub const fn map_pixel(self, x: u32, y: u32, width: u32, height: u32) -> (u32, u32) {
        match self {
            Self::Normal => (x, y),
            Self::MirrorHorizontal => (width - 1 - x, y),
            Self::Rotate180 => (width - 1 - x, height - 1 - y),
            Self::MirrorVertical => (x, height - 1 - y),
            Self::Transpose => (y, x),
            Self::Rotate90Clockwise => (height - 1 - y, x),
            Self::Transverse => (height - 1 - y, width - 1 - x),
            Self::Rotate90CounterClockwise => (y, width - 1 - x),
        }
    }

    /// The same map on continuous coordinates (pixel edges, `(0, 0)` the top-left corner of the top-left
    /// pixel): the centre `(x + 0.5, y + 0.5)` of a stored pixel goes to the centre of the pixel
    /// [`map_pixel`](Self::map_pixel) names.
    #[must_use]
    pub fn affine<A: Frame, B: Frame>(self, width: u32, height: u32) -> Affine<A, B> {
        let (w, h) = (f64::from(width), f64::from(height));
        // [xx, yx, xy, yy, tx, ty]: x' = xx x + xy y + tx, y' = yx x + yy y + ty.
        Affine::from_matrix(match self {
            Self::Normal => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            Self::MirrorHorizontal => [-1.0, 0.0, 0.0, 1.0, w, 0.0],
            Self::Rotate180 => [-1.0, 0.0, 0.0, -1.0, w, h],
            Self::MirrorVertical => [1.0, 0.0, 0.0, -1.0, 0.0, h],
            Self::Transpose => [0.0, 1.0, 1.0, 0.0, 0.0, 0.0],
            Self::Rotate90Clockwise => [0.0, 1.0, -1.0, 0.0, h, 0.0],
            Self::Transverse => [0.0, -1.0, -1.0, 0.0, h, w],
            Self::Rotate90CounterClockwise => [0.0, -1.0, 1.0, 0.0, 0.0, w],
        })
    }

    /// The image turned upright. Exact: no sample changes, only its place.
    pub fn apply<P: PixelFormat>(self, img: &Image<P>) -> Result<Image<P>> {
        if self == Self::Normal {
            return Ok(img.clone());
        }
        let (width, height) = (img.width(), img.height());
        let (out_width, out_height) = self.output_size(width, height);
        let mut out = Image::<P>::new(out_width, out_height)?;
        if self.swaps_axes() {
            self.transpose_tiled(img, &mut out);
        } else {
            let flip_x = matches!(self, Self::MirrorHorizontal | Self::Rotate180);
            let flip_y = matches!(self, Self::MirrorVertical | Self::Rotate180);
            let channels = P::CHANNELS;
            for y in 0..height {
                let from = img.row(y);
                let to = out.row_mut(if flip_y { height - 1 - y } else { y });
                if flip_x {
                    for x in 0..width as usize {
                        let d = (width as usize - 1 - x) * channels;
                        to[d..d + channels]
                            .copy_from_slice(&from[x * channels..(x + 1) * channels]);
                    }
                } else {
                    to.copy_from_slice(from);
                }
            }
        }
        Ok(out)
    }

    /// The four orientations that swap the axes read rows and write columns; tiles keep both within
    /// the cache.
    fn transpose_tiled<P: PixelFormat>(self, img: &Image<P>, out: &mut Image<P>) {
        const TILE: u32 = 32;
        let (width, height) = (img.width(), img.height());
        let channels = P::CHANNELS;
        let src = img.as_raw();
        let dst_stride = out.width() as usize * channels;
        let dst = out.as_raw_mut();
        for tile_y in (0..height).step_by(TILE as usize) {
            for tile_x in (0..width).step_by(TILE as usize) {
                for y in tile_y..(tile_y + TILE).min(height) {
                    for x in tile_x..(tile_x + TILE).min(width) {
                        let (dx, dy) = self.map_pixel(x, y, width, height);
                        let from = (y as usize * width as usize + x as usize) * channels;
                        let to = dy as usize * dst_stride + dx as usize * channels;
                        dst[to..to + channels].copy_from_slice(&src[from..from + channels]);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the test patterns wrap on purpose"
)]
mod tests {
    use super::*;
    use crate::buffer::{Grey, Rgb};
    use wanjiru_types::frames::{Page, Source};

    const ALL: [Orientation; 8] = [
        Orientation::Normal,
        Orientation::MirrorHorizontal,
        Orientation::Rotate180,
        Orientation::MirrorVertical,
        Orientation::Transpose,
        Orientation::Rotate90Clockwise,
        Orientation::Transverse,
        Orientation::Rotate90CounterClockwise,
    ];

    /// The stored image [[1, 2, 3], [4, 5, 6]] turned upright by Pillow's `ImageOps.exif_transpose` for
    /// each EXIF value: width, height and the samples. Written down from Pillow 12.3.0, not computed here.
    const PILLOW: [(u32, u32, [u8; 6]); 8] = [
        (3, 2, [1, 2, 3, 4, 5, 6]),
        (3, 2, [3, 2, 1, 6, 5, 4]),
        (3, 2, [6, 5, 4, 3, 2, 1]),
        (3, 2, [4, 5, 6, 1, 2, 3]),
        (2, 3, [1, 4, 2, 5, 3, 6]),
        (2, 3, [4, 1, 5, 2, 6, 3]),
        (2, 3, [6, 3, 5, 2, 4, 1]),
        (2, 3, [3, 6, 2, 5, 1, 4]),
    ];

    #[test]
    fn every_orientation_matches_pillow() {
        let stored = Image::<Grey>::from_raw(3, 2, vec![1, 2, 3, 4, 5, 6]).expect("image");
        for (o, (w, h, samples)) in ALL.iter().zip(PILLOW) {
            let out = o.apply(&stored).expect("apply");
            assert_eq!((out.width(), out.height()), (w, h), "{o:?}");
            assert_eq!(out.as_raw(), &samples, "{o:?}");
        }
    }

    #[test]
    fn exif_values_round_trip_and_nothing_else_is_accepted() {
        for (i, o) in ALL.iter().enumerate() {
            assert_eq!(o.exif_value() as usize, i + 1);
            assert_eq!(Orientation::from_exif(o.exif_value()), Some(*o));
        }
        for bad in [0, 9, 10, 255, u16::MAX] {
            assert_eq!(Orientation::from_exif(bad), None);
        }
    }

    #[test]
    fn only_the_transposing_orientations_swap_the_sides() {
        for o in ALL {
            assert_eq!(o.swaps_axes(), o.exif_value() >= 5, "{o:?}");
            let (w, h) = o.output_size(7, 3);
            assert_eq!((w, h), if o.swaps_axes() { (3, 7) } else { (7, 3) });
        }
    }

    #[test]
    fn the_inverse_undoes_the_orientation_on_every_pixel() {
        let (w, h) = (5_u32, 3_u32);
        for o in ALL {
            let (ow, oh) = o.output_size(w, h);
            for y in 0..h {
                for x in 0..w {
                    let (dx, dy) = o.map_pixel(x, y, w, h);
                    assert!(dx < ow && dy < oh, "{o:?} sends ({x}, {y}) outside");
                    assert_eq!(o.inverse().map_pixel(dx, dy, ow, oh), (x, y), "{o:?}");
                }
            }
        }
    }

    #[test]
    fn an_orientation_is_a_bijection_of_the_pixels() {
        let (w, h) = (4_u32, 7_u32);
        for o in ALL {
            let mut seen = std::collections::BTreeSet::new();
            for y in 0..h {
                for x in 0..w {
                    assert!(seen.insert(o.map_pixel(x, y, w, h)), "{o:?}");
                }
            }
            assert_eq!(seen.len(), (w * h) as usize);
        }
    }

    #[test]
    fn apply_follows_map_pixel_for_grey_and_colour() {
        let (w, h) = (37_u32, 70_u32); // larger than one tile in both directions, and not a multiple
        let data: Vec<u8> = (0..w * h * 3).map(|i| (i * 7 + i / 5) as u8).collect();
        let rgb = Image::<Rgb>::from_raw(w, h, data.clone()).expect("rgb");
        let grey = Image::<Grey>::from_raw(w, h * 3, data).expect("grey");
        for o in ALL {
            let out = o.apply(&rgb).expect("apply rgb");
            for y in 0..h {
                for x in 0..w {
                    let (dx, dy) = o.map_pixel(x, y, w, h);
                    assert_eq!(out.pixel(dx, dy), rgb.pixel(x, y), "{o:?} ({x}, {y})");
                }
            }
            let out = o.apply(&grey).expect("apply grey");
            let gh = h * 3;
            for y in (0..gh).step_by(17) {
                for x in 0..w {
                    let (dx, dy) = o.map_pixel(x, y, w, gh);
                    assert_eq!(out.pixel(dx, dy), grey.pixel(x, y), "{o:?} ({x}, {y})");
                }
            }
        }
    }

    #[test]
    fn the_affine_carries_pixel_centres_to_pixel_centres() {
        let (w, h) = (6_u32, 4_u32);
        for o in ALL {
            let m: Affine<Source, Page> = o.affine(w, h);
            for y in 0..h {
                for x in 0..w {
                    let (px, py) = m.apply_f64(f64::from(x) + 0.5, f64::from(y) + 0.5);
                    let (dx, dy) = o.map_pixel(x, y, w, h);
                    assert!((px - (f64::from(dx) + 0.5)).abs() < 1e-12, "{o:?}");
                    assert!((py - (f64::from(dy) + 0.5)).abs() < 1e-12, "{o:?}");
                }
            }
        }
    }

    #[test]
    fn four_quarter_turns_are_the_identity() {
        let data: Vec<u8> = (0..5 * 3 * 3).map(|i| (i * 13) as u8).collect();
        let img = Image::<Rgb>::from_raw(5, 3, data).expect("image");
        let mut turned = img.clone();
        for _ in 0..4 {
            turned = Orientation::Rotate90Clockwise.apply(&turned).expect("turn");
        }
        assert_eq!(turned, img);
        let there = Orientation::Transverse.apply(&img).expect("apply");
        assert_eq!(
            Orientation::Transverse
                .inverse()
                .apply(&there)
                .expect("undo"),
            img
        );
    }
}
