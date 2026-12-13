//! From stored samples to the pixels this crate returns: undoing the predictor, scaling samples to
//! 8 bits, applying palettes, compositing alpha over white. The rules are those of the PNG decoder
//! (see `CONTRACT.md`, invariant 5).

use super::plan::{Alpha, Colour, Plan};

/// Composite an 8-bit sample `c` of alpha `a` over white, with straight (unassociated) alpha.
#[inline]
const fn over_white(c: u8, a: u8) -> u8 {
    ((c as u32 * a as u32 + 255 * (255 - a as u32) + 127) / 255) as u8
}

/// The same, when `c` has already been multiplied by the alpha.
#[inline]
const fn over_white_premultiplied(c: u8, a: u8) -> u8 {
    let v = c as u32 + (255 - a as u32);
    if v > 255 { 255 } else { v as u8 }
}

/// A 16-bit sample rounded to 8 bits.
#[inline]
const fn narrow16(v: u16) -> u8 {
    ((v as u32 * 255 + 32767) / 65535) as u8
}

/// Reads and converts the rows of one frame.
pub(super) struct Converter<'p, 'a> {
    plan: &'p Plan<'a>,
    /// The byte order of the file, which is that of 16-bit samples.
    big: bool,
}

impl<'p, 'a> Converter<'p, 'a> {
    pub const fn new(plan: &'p Plan<'a>, big: bool) -> Self {
        Self { plan, big }
    }

    /// Undo horizontal differencing in one stored row, in place. `width` is the pixels in the row.
    pub fn undo_predictor(&self, row: &mut [u8], width: usize) {
        let unit = self.plan.piece_samples();
        let count = width * unit;
        if self.plan.bits == 8 {
            for i in unit..count.min(row.len()) {
                row[i] = row[i].wrapping_add(row[i - unit]);
            }
        } else {
            // 16 bits: the sums are of 16-bit words in the byte order of the file.
            for i in unit..count {
                let (a, b) = (2 * i, 2 * (i - unit));
                if a + 1 >= row.len() {
                    break;
                }
                let (cur, prev) = if self.big {
                    (
                        u16::from_be_bytes([row[a], row[a + 1]]),
                        u16::from_be_bytes([row[b], row[b + 1]]),
                    )
                } else {
                    (
                        u16::from_le_bytes([row[a], row[a + 1]]),
                        u16::from_le_bytes([row[b], row[b + 1]]),
                    )
                };
                let sum = cur.wrapping_add(prev);
                let bytes = if self.big {
                    sum.to_be_bytes()
                } else {
                    sum.to_le_bytes()
                };
                row[a] = bytes[0];
                row[a + 1] = bytes[1];
            }
        }
    }

    /// Stored sample number `index` of a row, as the number in the file.
    #[inline]
    fn sample(&self, row: &[u8], index: usize) -> u16 {
        match self.plan.bits {
            8 => u16::from(row[index]),
            16 => {
                let i = 2 * index;
                if self.big {
                    u16::from_be_bytes([row[i], row[i + 1]])
                } else {
                    u16::from_le_bytes([row[i], row[i + 1]])
                }
            }
            bits => {
                // 1, 2 or 4 bits, most significant first; one sample per pixel.
                let bits = bits as usize;
                let at = index * bits;
                let shift = 8 - bits - (at % 8);
                u16::from((row[at / 8] >> shift) & ((1_u8 << bits) - 1))
            }
        }
    }

    /// A sample scaled to the full 8-bit range.
    #[inline]
    fn level(&self, v: u16) -> u8 {
        match self.plan.bits {
            8 => v as u8,
            16 => narrow16(v),
            bits => ((u32::from(v) * 255) / ((1_u32 << bits) - 1)) as u8,
        }
    }

    /// Convert the first `width` pixels of a stored row. `planes` holds one row per plane (one in all
    /// for chunky data); `out` receives `width * out_channels` bytes.
    pub fn convert_row(&self, planes: &[&[u8]], width: usize, out: &mut [u8]) {
        let plan = self.plan;
        let unit = plan.piece_samples();
        let (grey_invert, grey) = match plan.colour {
            Colour::Grey { invert } => (invert, true),
            _ => (false, false),
        };
        // Fast paths for what scanners write: 8 bits, no alpha.
        if plan.alpha == Alpha::None && plan.bits == 8 && !plan.planar {
            match (&plan.colour, plan.samples) {
                (Colour::Grey { invert: false }, 1) => {
                    out[..width].copy_from_slice(&planes[0][..width]);
                    return;
                }
                (Colour::Grey { invert: true }, 1) => {
                    for (o, &s) in out[..width].iter_mut().zip(&planes[0][..width]) {
                        *o = 255 - s;
                    }
                    return;
                }
                (Colour::Rgb | Colour::YCbCr, 3) => {
                    out[..3 * width].copy_from_slice(&planes[0][..3 * width]);
                    return;
                }
                _ => {}
            }
        }
        if grey && plan.bits == 1 && plan.alpha == Alpha::None {
            // Bilevel: eight pixels to a byte.
            let (on, off) = if grey_invert { (0, 255) } else { (255, 0) };
            let row = planes[0];
            for (x, o) in out[..width].iter_mut().enumerate() {
                *o = if (row[x / 8] >> (7 - x % 8)) & 1 == 1 {
                    on
                } else {
                    off
                };
            }
            return;
        }

        // The general path: one sample at a time.
        let at = |x: usize, s: usize| -> u16 {
            if plan.planar {
                self.sample(planes[s], x)
            } else {
                self.sample(planes[0], x * unit + s)
            }
        };
        let composite = |c: u8, x: usize| -> u8 {
            match plan.alpha {
                Alpha::None => c,
                Alpha::Straight(i) => over_white(c, self.level(at(x, i))),
                Alpha::Premultiplied(i) => over_white_premultiplied(c, self.level(at(x, i))),
            }
        };
        match &plan.colour {
            Colour::Grey { invert } => {
                for (x, o) in out[..width].iter_mut().enumerate() {
                    let l = self.level(at(x, 0));
                    *o = composite(if *invert { 255 - l } else { l }, x);
                }
            }
            Colour::PaletteGrey(table) => {
                for (x, o) in out[..width].iter_mut().enumerate() {
                    *o = table[usize::from(at(x, 0)).min(table.len() - 1)];
                }
            }
            Colour::PaletteRgb(table) => {
                for (x, o) in out[..3 * width].chunks_exact_mut(3).enumerate() {
                    o.copy_from_slice(&table[usize::from(at(x, 0)).min(table.len() - 1)]);
                }
            }
            Colour::Rgb | Colour::YCbCr => {
                for (x, o) in out[..3 * width].chunks_exact_mut(3).enumerate() {
                    for (c, v) in o.iter_mut().enumerate() {
                        *v = composite(self.level(at(x, c)), x);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiff::ifd::Values;
    use crate::tiff::plan::{Compression, Layout};
    use wanjiru_imgproc::Orientation;

    /// A plan with the given sample size and nothing else that the converter looks at.
    fn plan(bits: u32, samples: usize, planar: bool) -> Plan<'static> {
        Plan {
            width: 4,
            height: 1,
            bits,
            samples,
            planar,
            compression: Compression::None,
            predictor: true,
            reverse_bits: false,
            colour: Colour::Grey { invert: false },
            alpha: Alpha::None,
            layout: Layout::Strips { rows: 1 },
            out_channels: 1,
            offsets: Values::none(),
            counts: None,
            across: 1,
            down: 1,
            jpeg_tables: None,
            orientation: Orientation::Normal,
            density: None,
            icc: None,
            warnings: Vec::new(),
        }
    }

    fn undone(
        bits: u32,
        samples: usize,
        planar: bool,
        big: bool,
        width: usize,
        row: &[u8],
    ) -> Vec<u8> {
        let plan = plan(bits, samples, planar);
        let mut row = row.to_vec();
        Converter::new(&plan, big).undo_predictor(&mut row, width);
        row
    }

    #[test]
    fn the_predictor_adds_the_pixel_before_and_stays_inside_the_row() {
        // One 8-bit sample per pixel: a running sum modulo 256; the bytes after the pixels are left alone.
        assert_eq!(
            undone(8, 1, false, false, 4, &[1, 2, 3, 250, 9, 9]),
            [1, 3, 6, 0, 9, 9]
        );
        // Three samples per pixel, chunky: each sample is added to the same sample of the pixel before.
        assert_eq!(
            undone(8, 3, false, false, 3, &[10, 20, 30, 1, 2, 3, 1, 1, 1, 7, 7]),
            [10, 20, 30, 11, 22, 33, 12, 23, 34, 7, 7]
        );
        // Planar data has one sample per pixel in a row, whatever the number of samples.
        assert_eq!(
            undone(8, 3, true, false, 4, &[5, 1, 1, 1, 9]),
            [5, 6, 7, 8, 9]
        );
        // A row shorter than its pixels: what is there is done, nothing is read past the end.
        assert_eq!(undone(8, 1, false, false, 5, &[1, 1, 1]), [1, 2, 3]);
        assert_eq!(
            undone(8, 3, false, false, 2, &[1, 2, 3, 1, 1]),
            [1, 2, 3, 2, 3]
        );
        assert_eq!(undone(8, 1, false, false, 3, &[]), Vec::<u8>::new());
        assert_eq!(undone(8, 1, false, false, 0, &[4, 4]), [4, 4]);
    }

    #[test]
    fn the_predictor_adds_sixteen_bit_words_in_the_byte_order_of_the_file() {
        // Little-endian words 1, 2, 65535, 3 become 1, 3, 2 (wrapped), 5.
        let little = [1, 0, 2, 0, 0xFF, 0xFF, 3, 0];
        assert_eq!(
            undone(16, 1, false, false, 4, &little),
            [1, 0, 3, 0, 2, 0, 5, 0]
        );
        // The same words, big-endian: the bytes of a sum are written in the same order they were read.
        let big = [0, 1, 0, 2, 0xFF, 0xFF, 0, 3];
        assert_eq!(
            undone(16, 1, false, true, 4, &big),
            [0, 1, 0, 3, 0, 2, 0, 5]
        );
        // A carry between the two bytes of a word.
        assert_eq!(
            undone(16, 1, false, false, 2, &[0xFF, 0x00, 0x01, 0x00]),
            [0xFF, 0x00, 0x00, 0x01]
        );
        assert_eq!(
            undone(16, 1, false, true, 2, &[0x00, 0xFF, 0x00, 0x01]),
            [0x00, 0xFF, 0x01, 0x00]
        );
        // Two samples per pixel: a sample is added to the one two words before it, not the one before.
        assert_eq!(
            undone(16, 2, false, false, 2, &[1, 0, 10, 0, 2, 0, 20, 0]),
            [1, 0, 10, 0, 3, 0, 30, 0]
        );
        // The words after the pixels are left alone, and a word cut by the end of the row is too.
        assert_eq!(
            undone(16, 1, false, false, 2, &[1, 0, 2, 0, 7, 7, 7]),
            [1, 0, 3, 0, 7, 7, 7]
        );
        assert_eq!(
            undone(16, 1, false, false, 4, &[1, 0, 2, 0, 3]),
            [1, 0, 3, 0, 3]
        );
        assert_eq!(undone(16, 1, false, false, 4, &[1, 0, 2]), [1, 0, 2]);
        assert_eq!(undone(16, 1, false, false, 4, &[1]), [1]);
        // Planar: one word per pixel.
        assert_eq!(
            undone(16, 3, true, true, 3, &[0, 1, 0, 1, 0, 1]),
            [0, 1, 0, 2, 0, 3]
        );
    }

    #[test]
    fn alpha_over_white_agrees_with_the_png_rule() {
        // Opaque keeps the colour, transparent is white, half is the rounded middle.
        assert_eq!(over_white(10, 255), 10);
        assert_eq!(over_white(10, 0), 255);
        assert_eq!(over_white(0, 128), 127);
        assert_eq!(over_white(255, 7), 255);
        // Premultiplied: the colour has already been scaled; what is missing is white.
        assert_eq!(over_white_premultiplied(0, 0), 255);
        assert_eq!(over_white_premultiplied(100, 100), 255);
        assert_eq!(over_white_premultiplied(20, 200), 75);
        assert_eq!(over_white_premultiplied(250, 100), 255);
    }

    #[test]
    fn sixteen_bits_round_to_eight() {
        assert_eq!(narrow16(0), 0);
        assert_eq!(narrow16(65535), 255);
        assert_eq!(narrow16(128), 0);
        assert_eq!(narrow16(129), 1);
        // The nearest of the 256 levels, for every 16-bit value. 65535 / 255 is 257, so the halves fall
        // between two integers and no value is a tie.
        for v in 0..=65535_u16 {
            assert_eq!(narrow16(v), (f64::from(v) / 257.0).round() as u8, "{v}");
        }
        // Inverting and narrowing commute: 255 - narrow(v) == narrow(65535 - v).
        for v in (0..=65535_u32).step_by(7) {
            let v = v as u16;
            assert_eq!(255 - narrow16(v), narrow16(65535 - v), "{v}");
        }
    }
}
