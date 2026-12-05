//! From component planes to pixels: chroma upsampling (libjpeg's `jdsample.c`) and conversion from
//! YCbCr to RGB (`jdcolor.c`).
//!
//! libjpeg's default is "fancy" upsampling: a triangle filter for the common 2:1 ratios, plain
//! replication for the rest. The formulas, rounding constants and edge rules are libjpeg's, so the
//! samples are the ones it produces:
//!
//! - a component that is a half as wide is interpolated by `3/4 near + 1/4 far` per sample (when it
//!   is more than two samples wide, else replicated); one that is a half as high likewise, with
//!   the rows above and below as the far neighbour; both together by `9/16, 3/16, 3/16, 1/16`;
//! - the rows above the first and below the last row of a component are copies of that row, and the
//!   neighbour of the last column is that column: nothing is read from the padding of a block;
//! - the conversion is fixed-point with 16 fractional bits and clamps to 0..=255.

use wanjiru_types::{ErrorKind, Result, WnjError, codes};

use crate::limits::Budget;

/// How a component is brought to the size of the image.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Method {
    /// Already full size.
    Full,
    /// Each sample repeated `h` times across and `v` times down.
    Replicate { h: usize, v: usize },
    /// Half as wide: interpolated across.
    H2V1,
    /// Half as high: interpolated down.
    H1V2,
    /// Half as wide and half as high: interpolated both ways.
    H2V2,
}

/// The method for a component with sampling factors `h` and `v` in a frame whose largest are `hmax`
/// and `vmax`, `width` samples wide. Ratios that are not whole numbers are not decoded.
pub(super) fn method(h: u32, v: u32, hmax: u32, vmax: u32, width: u32) -> Result<Method> {
    Ok(if h == hmax && v == vmax {
        Method::Full
    } else if h * 2 == hmax && v == vmax {
        if width > 2 {
            Method::H2V1
        } else {
            Method::Replicate { h: 2, v: 1 }
        }
    } else if h == hmax && v * 2 == vmax {
        Method::H1V2
    } else if h * 2 == hmax && v * 2 == vmax {
        if width > 2 {
            Method::H2V2
        } else {
            Method::Replicate { h: 2, v: 2 }
        }
    } else if hmax % h == 0 && vmax % v == 0 {
        Method::Replicate {
            h: (hmax / h) as usize,
            v: (vmax / v) as usize,
        }
    } else {
        return Err(WnjError::new(
            codes::UNSUPPORTED_FEATURE,
            ErrorKind::Unsupported,
            format!(
                "jpeg: a component sampled {h}x{v} in a frame sampled {hmax}x{vmax} would need a \
                 fractional upsampling ratio"
            ),
        ));
    })
}

/// How the components of a three-component image are to be read.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Space {
    /// One component: grey.
    Grey,
    /// Three components that are already red, green and blue.
    Rgb,
    /// Three components: luma and two chroma, to be converted.
    YCbCr,
}

impl Space {
    /// Samples per pixel of the result.
    pub(super) const fn channels(self) -> usize {
        match self {
            Self::Grey => 1,
            Self::Rgb | Self::YCbCr => 3,
        }
    }
}

/// One component's samples and how to bring them to full size.
pub(super) struct Source<'a> {
    /// The decoded samples: `stride` bytes per row.
    pub data: &'a [u8],
    pub stride: usize,
    /// Samples across and down that hold image data.
    pub width: usize,
    pub height: usize,
    pub method: Method,
}

impl Source<'_> {
    /// How many bytes [`row`](Self::row) needs to write.
    fn row_len(&self) -> usize {
        match self.method {
            Method::Full | Method::H1V2 => self.width,
            Method::Replicate { h, .. } => self.width * h,
            Method::H2V1 | Method::H2V2 => self.width * 2,
        }
    }

    fn line(&self, r: usize) -> &[u8] {
        &self.data[r * self.stride..r * self.stride + self.width]
    }

    /// The nearest and next-nearest input rows of output row `y` when the component is half as
    /// high, and the rounding bias of that row.
    fn neighbours(&self, y: usize) -> (&[u8], &[u8], u32) {
        let near = y / 2;
        if y % 2 == 0 {
            (self.line(near), self.line(near.saturating_sub(1)), 1)
        } else {
            let below = (near + 1).min(self.height - 1);
            (self.line(near), self.line(below), 2)
        }
    }

    /// Row `y` of the component at the size of the image, written to the start of `out`.
    fn row(&self, y: usize, out: &mut [u8]) {
        match self.method {
            Method::Full => out[..self.width].copy_from_slice(self.line(y)),
            Method::Replicate { h, v } => {
                for (&sample, run) in self.line(y / v).iter().zip(out.chunks_exact_mut(h)) {
                    run.fill(sample);
                }
            }
            Method::H2V1 => upsample_h2v1(self.line(y), out),
            Method::H1V2 => {
                let (near, far, bias) = self.neighbours(y);
                for ((o, &n), &f) in out.iter_mut().zip(near).zip(far) {
                    *o = ((3 * u32::from(n) + u32::from(f) + bias) >> 2) as u8;
                }
            }
            Method::H2V2 => {
                let (near, far, _) = self.neighbours(y);
                upsample_h2v2(near, far, out);
            }
        }
    }
}

/// `h2v1_fancy_upsample`: `row` has at least three samples; `out` takes twice as many.
fn upsample_h2v1(row: &[u8], out: &mut [u8]) {
    let n = row.len();
    let at = |i: usize| u32::from(row[i]);
    out[0] = row[0];
    out[1] = ((3 * at(0) + at(1) + 2) >> 2) as u8;
    for i in 1..n - 1 {
        let three = 3 * at(i);
        out[2 * i] = ((three + at(i - 1) + 1) >> 2) as u8;
        out[2 * i + 1] = ((three + at(i + 1) + 2) >> 2) as u8;
    }
    out[2 * n - 2] = ((3 * at(n - 1) + at(n - 2) + 1) >> 2) as u8;
    out[2 * n - 1] = row[n - 1];
}

/// `h2v2_fancy_upsample` for one output row: `near` and `far` have at least three samples.
fn upsample_h2v2(near: &[u8], far: &[u8], out: &mut [u8]) {
    let n = near.len();
    let column = |i: usize| 3 * u32::from(near[i]) + u32::from(far[i]);
    let mut this = column(0);
    let mut next = column(1);
    out[0] = ((this * 4 + 8) >> 4) as u8;
    out[1] = ((this * 3 + next + 7) >> 4) as u8;
    let mut last = this;
    this = next;
    for i in 1..n - 1 {
        next = column(i + 1);
        out[2 * i] = ((this * 3 + last + 8) >> 4) as u8;
        out[2 * i + 1] = ((this * 3 + next + 7) >> 4) as u8;
        last = this;
        this = next;
    }
    out[2 * n - 2] = ((this * 3 + last + 8) >> 4) as u8;
    out[2 * n - 1] = ((this * 4 + 7) >> 4) as u8;
}

/// The tables of `jdcolor.c`: `R = Y + 1.402 Cr`, `B = Y + 1.772 Cb`,
/// `G = Y - 0.34414 Cb - 0.71414 Cr`, in fixed point with 16 fractional bits.
struct YccTables {
    cr_r: [i32; 256],
    cb_b: [i32; 256],
    cr_g: [i32; 256],
    cb_g: [i32; 256],
}

impl YccTables {
    fn new() -> Self {
        let mut t = Self {
            cr_r: [0; 256],
            cb_b: [0; 256],
            cr_g: [0; 256],
            cb_g: [0; 256],
        };
        for i in 0..256_usize {
            let x = i as i32 - 128;
            t.cr_r[i] = (91_881 * x + 32_768) >> 16; // FIX(1.40200)
            t.cb_b[i] = (116_130 * x + 32_768) >> 16; // FIX(1.77200)
            t.cr_g[i] = -46_802 * x; // -FIX(0.71414)
            t.cb_g[i] = -22_554 * x + 32_768; // -FIX(0.34414), with the rounding half added
        }
        t
    }
}

#[inline]
fn clamp(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

/// Bring every component to full size, convert, and write the image.
pub(super) fn assemble(
    width: usize,
    height: usize,
    sources: &[Source<'_>],
    space: Space,
    out: &mut [u8],
    budget: &mut Budget,
) -> Result<()> {
    let tables = YccTables::new();
    let mark = budget.mark();
    let mut rows: Vec<Vec<u8>> = Vec::with_capacity(sources.len());
    for source in sources {
        rows.push(budget.alloc(source.row_len())?);
    }
    let channels = space.channels();
    for (y, out_row) in out
        .chunks_exact_mut(width * channels)
        .take(height)
        .enumerate()
    {
        budget.tick()?;
        for (source, row) in sources.iter().zip(rows.iter_mut()) {
            source.row(y, row);
        }
        match (space, rows.as_slice()) {
            (Space::Grey, [grey]) => out_row.copy_from_slice(&grey[..width]),
            (Space::Rgb, [r, g, b]) => {
                for (x, pixel) in out_row.chunks_exact_mut(3).enumerate() {
                    pixel[0] = r[x];
                    pixel[1] = g[x];
                    pixel[2] = b[x];
                }
            }
            (Space::YCbCr, [luma, blue, red]) => {
                for (x, pixel) in out_row.chunks_exact_mut(3).enumerate() {
                    let y = i32::from(luma[x]);
                    let cb = usize::from(blue[x]);
                    let cr = usize::from(red[x]);
                    pixel[0] = clamp(y + tables.cr_r[cr]);
                    pixel[1] = clamp(y + ((tables.cb_g[cb] + tables.cr_g[cr]) >> 16));
                    pixel[2] = clamp(y + tables.cb_b[cb]);
                }
            }
            _ => {
                return Err(WnjError::new(
                    codes::CORRUPT,
                    ErrorKind::Internal,
                    "jpeg: the components do not fit the colour space",
                ));
            }
        }
    }
    budget.rewind_to(mark);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(data: &[u8], width: usize, height: usize, method: Method) -> Source<'_> {
        Source {
            data,
            stride: width,
            width,
            height,
            method,
        }
    }

    #[test]
    fn the_rows_are_held_while_the_image_is_made_and_given_back_after() {
        let mut budget = Budget::new(&crate::limits::Limits::default(), 0);
        let (luma, blue, red) = ([100_u8, 150], [128_u8, 128], [128_u8, 255]);
        let sources = [
            source(&luma, 2, 1, Method::Full),
            source(&blue, 2, 1, Method::Full),
            source(&red, 2, 1, Method::Full),
        ];
        let mut out = [0_u8; 6];
        assemble(2, 1, &sources, Space::YCbCr, &mut out, &mut budget).expect("assembles");
        // One row of each of the three components, two bytes each, while the image was made.
        assert_eq!(budget.peak_memory(), 6);
        assert_eq!(budget.mark(), 0, "nothing is held once the image is made");
    }

    #[test]
    fn the_method_follows_the_sampling_ratio() {
        assert_eq!(method(2, 2, 2, 2, 100).expect("ok"), Method::Full);
        assert_eq!(method(1, 2, 2, 2, 100).expect("ok"), Method::H2V1);
        assert_eq!(
            method(1, 2, 2, 2, 2).expect("ok"),
            Method::Replicate { h: 2, v: 1 }
        );
        assert_eq!(method(2, 1, 2, 2, 100).expect("ok"), Method::H1V2);
        assert_eq!(method(1, 1, 2, 2, 100).expect("ok"), Method::H2V2);
        assert_eq!(
            method(1, 1, 2, 2, 2).expect("ok"),
            Method::Replicate { h: 2, v: 2 }
        );
        assert_eq!(
            method(1, 1, 4, 2, 100).expect("ok"),
            Method::Replicate { h: 4, v: 2 }
        );
        assert_eq!(
            method(1, 1, 4, 1, 100).expect("ok"),
            Method::Replicate { h: 4, v: 1 }
        );
        assert_eq!(
            method(1, 1, 1, 3, 100).expect("ok"),
            Method::Replicate { h: 1, v: 3 }
        );
        assert_eq!(
            method(2, 1, 3, 1, 100).expect_err("3 / 2").code(),
            codes::UNSUPPORTED_FEATURE
        );
        // The vertical ratio must be whole too, even when the horizontal one is.
        assert_eq!(
            method(1, 2, 1, 3, 100).expect_err("3 / 2").code(),
            codes::UNSUPPORTED_FEATURE
        );
    }

    #[test]
    fn h2v1_matches_the_published_formula() {
        // in = 10, 20, 30, 50: out = 10, (30+20+2)/4=13, (60+10+1)/4=17, (60+30+2)/4=23,
        // (90+20+1)/4=27, (90+50+2)/4=35, (150+30+1)/4=45, 50.
        let row = [10_u8, 20, 30, 50];
        let mut out = [0_u8; 8];
        upsample_h2v1(&row, &mut out);
        assert_eq!(out, [10, 13, 17, 23, 27, 35, 45, 50]);
    }

    #[test]
    fn h2v2_of_a_flat_area_is_flat_and_of_a_ramp_is_the_weighted_mean() {
        let flat = [77_u8; 5];
        let mut out = [0_u8; 10];
        upsample_h2v2(&flat, &flat, &mut out);
        assert_eq!(out, [77; 10]);
        // near = 16, 32, 48; far = 0, 0, 0: column sums 48, 96, 144.
        let near = [16_u8, 32, 48];
        let far = [0_u8; 3];
        let mut out = [0_u8; 6];
        upsample_h2v2(&near, &far, &mut out);
        // out0 = (48*4+8)>>4 = 12; out1 = (144+96+7)>>4 = 15; out2 = (288+48+8)>>4 = 21;
        // out3 = (288+144+7)>>4 = 27; out4 = (432+96+8)>>4 = 33; out5 = (576+7)>>4 = 36.
        assert_eq!(out, [12, 15, 21, 27, 33, 36]);
    }

    #[test]
    fn rows_above_the_first_and_below_the_last_are_the_edge_rows() {
        // Two rows of a 3-wide plane, half as high as the image (4 rows of output).
        let data = [10_u8, 10, 10, 90, 90, 90];
        let s = source(&data, 3, 2, Method::H1V2);
        let mut rows = Vec::new();
        for y in 0..4 {
            let mut out = [0_u8; 3];
            s.row(y, &mut out);
            rows.push(out[0]);
        }
        // y=0: near row 0, far = row 0 (above the top is the top): (30+10+1)>>2 = 10.
        // y=1: near row 0, far row 1: (30+90+2)>>2 = 30.
        // y=2: near row 1, far row 0: (270+10+1)>>2 = 70.
        // y=3: near row 1, far = row 1 (below the bottom is the bottom): (270+90+2)>>2 = 90.
        assert_eq!(rows, vec![10, 30, 70, 90]);
    }

    #[test]
    fn the_colour_tables_are_the_published_constants() {
        // FIX(x) = (long)(x * 65536 + 0.5)
        let fix = |x: f64| (x * 65536.0 + 0.5) as i32;
        assert_eq!(fix(1.402), 91_881);
        assert_eq!(fix(1.772), 116_130);
        assert_eq!(fix(0.714_14), 46_802);
        assert_eq!(fix(0.344_14), 22_554);
        let t = YccTables::new();
        assert_eq!(t.cr_r[128], 0);
        assert_eq!(t.cr_r[255], (91_881 * 127 + 32_768) >> 16);
        assert_eq!(t.cb_b[0], (116_130 * -128 + 32_768) >> 16);
        // Every entry is the formula of jdcolor.c with constants derived here from the coefficients.
        let (red, blue) = (fix(1.402), fix(1.772));
        let green = (fix(0.714_14), fix(0.344_14));
        for i in 0..256_usize {
            let x = i as i32 - 128;
            assert_eq!(t.cr_r[i], (red * x + 32_768) >> 16, "Cr {i} to red");
            assert_eq!(t.cb_b[i], (blue * x + 32_768) >> 16, "Cb {i} to blue");
            assert_eq!(t.cr_g[i], -green.0 * x, "Cr {i} to green");
            assert_eq!(t.cb_g[i], -green.1 * x + 32_768, "Cb {i} to green");
        }
    }

    #[test]
    fn grey_and_rgb_pass_through_and_ycbcr_converts() {
        let mut budget = Budget::new(&crate::limits::Limits::default(), 0);
        let y = [100_u8, 150];
        let cb = [128_u8, 128];
        let cr = [128_u8, 255];
        let sources = [
            source(&y, 2, 1, Method::Full),
            source(&cb, 2, 1, Method::Full),
            source(&cr, 2, 1, Method::Full),
        ];
        let mut out = [0_u8; 6];
        assemble(2, 1, &sources, Space::YCbCr, &mut out, &mut budget).expect("assembles");
        // Neutral chroma leaves the grey; Cr = 255 adds (91881*127+32768)>>16 = 178 to red.
        assert_eq!(&out[..3], &[100, 100, 100]);
        assert_eq!(out[3], 255); // 150 + 178 clamps
        let mut rgb = [0_u8; 6];
        assemble(2, 1, &sources, Space::Rgb, &mut rgb, &mut budget).expect("assembles");
        assert_eq!(rgb, [100, 128, 128, 150, 128, 255]);
        let mut grey = [0_u8; 2];
        assemble(2, 1, &sources[..1], Space::Grey, &mut grey, &mut budget).expect("assembles");
        assert_eq!(grey, [100, 150]);
    }
}
