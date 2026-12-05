//! The inverse DCT: libjpeg's accurate integer method (`jpeg_idct_islow`, `JDCT_ISLOW`).
//!
//! The arithmetic is that of libjpeg-turbo's `jidctint.c`, step for step, so that the samples are
//! the ones libjpeg produces: 13-bit constants, two passes with two extra bits between them, the
//! results rounded by adding half before the shift. Temporaries are 64-bit (`JLONG` on 64-bit
//! Linux); the workspace between the passes is 32-bit. The shortcuts for columns and rows whose
//! alternating-current terms are all zero compute exactly what the full butterfly would.
//!
//! The values written are the samples before colour conversion: 0 to 255, the level shift of 128
//! included and out-of-range sums clamped.

#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::cast_possible_truncation,
    reason = "the names are those of the published algorithm (z1 to z5, tmp0 to tmp13) so that it can be checked against libjpeg line by line; the workspace deliberately narrows to 32 bits as libjpeg does"
)]

const CONST_BITS: u32 = 13;
const PASS1_BITS: u32 = 2;

const FIX_0_298631336: i64 = 2446;
const FIX_0_390180644: i64 = 3196;
const FIX_0_541196100: i64 = 4433;
const FIX_0_765366865: i64 = 6270;
const FIX_0_899976223: i64 = 7373;
const FIX_1_175875602: i64 = 9633;
const FIX_1_501321110: i64 = 12299;
const FIX_1_847759065: i64 = 15137;
const FIX_1_961570560: i64 = 16069;
const FIX_2_053119869: i64 = 16819;
const FIX_2_562915447: i64 = 20995;
const FIX_3_072711026: i64 = 25172;

/// `DESCALE`: shift right by `n` bits, rounding to nearest.
#[inline]
const fn descale(x: i64, n: u32) -> i64 {
    (x + (1_i64 << (n - 1))) >> n
}

/// The sample for an inverse-DCT result `x` (before the level shift): `+128`, clamped to 0..=255.
///
/// libjpeg's C code does this with a table and a 10-bit mask, which clamps only results within
/// -512..=511 and folds the rest back into that range, so that a very bright block can come out black.
/// Its SIMD code, which is what runs almost everywhere (Pillow, `OpenCV`, browsers), clamps, and so does
/// this. Results that far out come only from coefficients no 8-bit image has.
#[inline]
fn sample(x: i64) -> u8 {
    (x.clamp(-128, 127) + 128) as u8
}

/// The odd part of the butterfly: from the four odd-indexed inputs `i0..i3` (`y7, y5, y3, y1`) the
/// four terms to be added to and subtracted from the even part.
#[inline]
const fn odd_part(i0: i64, i1: i64, i2: i64, i3: i64) -> [i64; 4] {
    let z1 = i0 + i3;
    let z2 = i1 + i2;
    let z3 = i0 + i2;
    let z4 = i1 + i3;
    let z5 = (z3 + z4) * FIX_1_175875602;

    let t0 = i0 * FIX_0_298631336;
    let t1 = i1 * FIX_2_053119869;
    let t2 = i2 * FIX_3_072711026;
    let t3 = i3 * FIX_1_501321110;
    let z1 = z1 * -FIX_0_899976223;
    let z2 = z2 * -FIX_2_562915447;
    let z3 = z3 * -FIX_1_961570560 + z5;
    let z4 = z4 * -FIX_0_390180644 + z5;

    [t0 + z1 + z3, t1 + z2 + z4, t2 + z2 + z3, t3 + z1 + z4]
}

/// The even part: from `y0, y2, y4, y6` the four terms `tmp10..tmp13`.
#[inline]
const fn even_part(y0: i64, y2: i64, y4: i64, y6: i64) -> [i64; 4] {
    let z1 = (y2 + y6) * FIX_0_541196100;
    let t2 = z1 + y6 * -FIX_1_847759065;
    let t3 = z1 + y2 * FIX_0_765366865;
    let t0 = (y0 + y4) << CONST_BITS;
    let t1 = (y0 - y4) << CONST_BITS;
    [t0 + t3, t1 + t2, t1 - t2, t0 - t3]
}

/// Inverse-transform one block: `coef` in natural order, dequantised by `quant` (natural order),
/// written as an 8 by 8 square of samples at the start of `out`, rows `stride` bytes apart.
pub(super) fn idct(coef: &[i16; 64], quant: &[u16; 64], out: &mut [u8], stride: usize) {
    let mut ws = [0_i32; 64];

    // Pass 1: the columns, scaled up by 2^PASS1_BITS.
    for col in 0..8 {
        let dq = |row: usize| -> i64 {
            i64::from(i32::from(coef[row * 8 + col]) * i32::from(quant[row * 8 + col]))
        };
        if (1..8).all(|row| coef[row * 8 + col] == 0) {
            let dc = (dq(0) << PASS1_BITS) as i32;
            for row in 0..8 {
                ws[row * 8 + col] = dc;
            }
            continue;
        }
        let [t10, t11, t12, t13] = even_part(dq(0), dq(2), dq(4), dq(6));
        let [t0, t1, t2, t3] = odd_part(dq(7), dq(5), dq(3), dq(1));
        let shift = CONST_BITS - PASS1_BITS;
        ws[col] = descale(t10 + t3, shift) as i32;
        ws[7 * 8 + col] = descale(t10 - t3, shift) as i32;
        ws[8 + col] = descale(t11 + t2, shift) as i32;
        ws[6 * 8 + col] = descale(t11 - t2, shift) as i32;
        ws[2 * 8 + col] = descale(t12 + t1, shift) as i32;
        ws[5 * 8 + col] = descale(t12 - t1, shift) as i32;
        ws[3 * 8 + col] = descale(t13 + t0, shift) as i32;
        ws[4 * 8 + col] = descale(t13 - t0, shift) as i32;
    }

    // Pass 2: the rows, descaled by 2^3 for the transform and by 2^PASS1_BITS for pass 1.
    for row in 0..8 {
        let w = &ws[row * 8..row * 8 + 8];
        let dest = &mut out[row * stride..row * stride + 8];
        let shift = CONST_BITS + PASS1_BITS + 3;
        if w[1..].iter().all(|&v| v == 0) {
            let dc = sample(descale(i64::from(w[0]), PASS1_BITS + 3));
            dest.fill(dc);
            continue;
        }
        let [t10, t11, t12, t13] = even_part(
            i64::from(w[0]),
            i64::from(w[2]),
            i64::from(w[4]),
            i64::from(w[6]),
        );
        let [t0, t1, t2, t3] = odd_part(
            i64::from(w[7]),
            i64::from(w[5]),
            i64::from(w[3]),
            i64::from(w[1]),
        );
        dest[0] = sample(descale(t10 + t3, shift));
        dest[7] = sample(descale(t10 - t3, shift));
        dest[1] = sample(descale(t11 + t2, shift));
        dest[6] = sample(descale(t11 - t2, shift));
        dest[2] = sample(descale(t12 + t1, shift));
        dest[5] = sample(descale(t12 - t1, shift));
        dest[3] = sample(descale(t13 + t0, shift));
        dest[4] = sample(descale(t13 - t0, shift));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same transform without the zero-column and zero-row shortcuts.
    fn idct_full(coef: &[i16; 64], quant: &[u16; 64]) -> [u8; 64] {
        let mut ws = [0_i32; 64];
        for col in 0..8 {
            let dq = |row: usize| -> i64 {
                i64::from(i32::from(coef[row * 8 + col]) * i32::from(quant[row * 8 + col]))
            };
            let [t10, t11, t12, t13] = even_part(dq(0), dq(2), dq(4), dq(6));
            let [t0, t1, t2, t3] = odd_part(dq(7), dq(5), dq(3), dq(1));
            let s = CONST_BITS - PASS1_BITS;
            ws[col] = descale(t10 + t3, s) as i32;
            ws[56 + col] = descale(t10 - t3, s) as i32;
            ws[8 + col] = descale(t11 + t2, s) as i32;
            ws[48 + col] = descale(t11 - t2, s) as i32;
            ws[16 + col] = descale(t12 + t1, s) as i32;
            ws[40 + col] = descale(t12 - t1, s) as i32;
            ws[24 + col] = descale(t13 + t0, s) as i32;
            ws[32 + col] = descale(t13 - t0, s) as i32;
        }
        let mut out = [0_u8; 64];
        for row in 0..8 {
            let w = &ws[row * 8..row * 8 + 8];
            let [t10, t11, t12, t13] = even_part(
                i64::from(w[0]),
                i64::from(w[2]),
                i64::from(w[4]),
                i64::from(w[6]),
            );
            let [t0, t1, t2, t3] = odd_part(
                i64::from(w[7]),
                i64::from(w[5]),
                i64::from(w[3]),
                i64::from(w[1]),
            );
            let s = CONST_BITS + PASS1_BITS + 3;
            let o = &mut out[row * 8..row * 8 + 8];
            o[0] = sample(descale(t10 + t3, s));
            o[7] = sample(descale(t10 - t3, s));
            o[1] = sample(descale(t11 + t2, s));
            o[6] = sample(descale(t11 - t2, s));
            o[2] = sample(descale(t12 + t1, s));
            o[5] = sample(descale(t12 - t1, s));
            o[3] = sample(descale(t13 + t0, s));
            o[4] = sample(descale(t13 - t0, s));
        }
        out
    }

    /// A tiny deterministic generator for the property tests.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 33
        }
    }

    #[test]
    fn the_shortcuts_change_nothing() {
        let mut rng = Lcg(7);
        for round in 0..20_000 {
            let mut coef = [0_i16; 64];
            // Mostly sparse blocks, so that both shortcuts are taken often.
            let density = 1 + round % 9;
            for c in &mut coef {
                if rng.next() % 10 < density as u64 {
                    *c = (rng.next() % 2001) as i16 - 1000;
                }
            }
            let mut quant = [1_u16; 64];
            for q in &mut quant {
                *q = 1 + (rng.next() % 40) as u16;
            }
            let mut got = [0_u8; 64];
            idct(&coef, &quant, &mut got, 8);
            assert_eq!(got, idct_full(&coef, &quant), "round {round}");
        }
    }

    #[test]
    fn a_dc_only_block_is_flat_and_rounds_like_libjpeg() {
        let quant = [1_u16; 64];
        // dc * q / 8 + 128, rounded half up: libjpeg computes (dc + 4) >> 3 for the flat case.
        for dc in [
            -1100_i16, -1024, -513, -9, -5, -4, -3, 0, 3, 4, 5, 11, 12, 100, 1023, 1100,
        ] {
            let mut coef = [0_i16; 64];
            coef[0] = dc;
            let mut out = [0_u8; 64];
            idct(&coef, &quant, &mut out, 8);
            let expect = (((i32::from(dc) + 4) >> 3) + 128).clamp(0, 255) as u8;
            assert!(
                out.iter().all(|&v| v == expect),
                "dc {dc}: {out:?} vs {expect}"
            );
        }
    }

    #[test]
    fn the_sample_is_a_clamp_whatever_the_result() {
        for x in -5000..=5000_i64 {
            assert_eq!(sample(x), (x + 128).clamp(0, 255) as u8, "x = {x}");
        }
        assert_eq!((sample(i64::MIN), sample(i64::MAX)), (0, 255));
    }

    #[test]
    fn a_block_far_outside_the_range_saturates_instead_of_folding_back() {
        // A DC of 12000 is a flat +1500 after the transform: white. libjpeg's C table would give black.
        let mut coef = [0_i16; 64];
        coef[0] = 750;
        let mut quant = [1_u16; 64];
        quant[0] = 16;
        let mut out = [0_u8; 64];
        idct(&coef, &quant, &mut out, 8);
        assert!(out.iter().all(|&v| v == 255), "{out:?}");
        coef[0] = -750;
        idct(&coef, &quant, &mut out, 8);
        assert!(out.iter().all(|&v| v == 0), "{out:?}");
    }

    #[test]
    fn the_output_goes_where_the_stride_says() {
        let mut coef = [0_i16; 64];
        coef[0] = 80; // flat 10 + 128
        let quant = [1_u16; 64];
        let mut out = vec![7_u8; 8 * 20];
        idct(&coef, &quant, &mut out, 20);
        for row in 0..8 {
            assert!(out[row * 20..row * 20 + 8].iter().all(|&v| v == 138));
            assert!(out[row * 20 + 8..(row + 1) * 20].iter().all(|&v| v == 7));
        }
    }
}
