//! Sine, cosine and arctangent built from basic IEEE operations only (see the determinism rule in the
//! crate documentation).
//!
//! [`sin_cos`] reduces the argument modulo `pi/2` with three 33-bit pieces of `pi/2` (the Cody-Waite
//! scheme of fdlibm, constants derived here with 90-digit arithmetic) and sums a Taylor series on
//! `|r| <= pi/4`. [`atan`] reflects the argument into `[0, 1]`, subtracts the nearest of the angles
//! `atan(k/8)` with the addition formula `atan v = atan c + atan((v - c) / (1 + v c))` and sums a Taylor
//! series on the remainder (`|t| <= 1/16`).
//! The measured error against 90-digit references is in `tests/golden.rs` and in `CONTRACT.md`.

use core::f64::consts::{FRAC_2_PI, FRAC_PI_2};

/// The first 33 bits of `pi/2` (fdlibm `pio2_1`): `n * PIO2_1` is exact for `|n| < 2^20`.
const PIO2_1: f64 = f64::from_bits(0x3FF9_21FB_5440_0000);
/// The next 33 bits of `pi/2`.
const PIO2_2: f64 = f64::from_bits(0x3DD0_B461_1A60_0000);
/// The 33 bits after those.
const PIO2_3: f64 = f64::from_bits(0x3BA3_198A_2E00_0000);
/// `pi/2 - PIO2_1 - PIO2_2 - PIO2_3`, rounded to a double: the three pieces and this tail carry `pi/2` to
/// about 150 bits.
const PIO2_3_TAIL: f64 = f64::from_bits(0x397B_839A_2520_49C1);
/// `pi/2` minus the double `FRAC_PI_2`: together they carry `pi/2` to about 107 bits.
const FRAC_PI_2_TAIL: f64 = 6.123_233_995_736_766e-17;

/// The largest `|x|` that [`sin_cos`] reduces: `n * PIO2_k` is exact while `|n| < 2^20`.
pub const SIN_COS_MAX_ARGUMENT: f64 = 1.0e6;

/// Taylor coefficients `(-1)^k / (2k+1)!` for `k = 1..=8` (powers `y^3` to `y^17` of the sine).
const SIN_COEFFICIENTS: [f64; 8] = [
    -0.166_666_666_666_666_66,
    0.008_333_333_333_333_333,
    -0.000_198_412_698_412_698_4,
    2.755_731_922_398_589_3e-6,
    -2.505_210_838_544_172e-8,
    1.605_904_383_682_161_3e-10,
    -7.647_163_731_819_816e-13,
    2.811_457_254_345_520_6e-15,
];

/// Taylor coefficients `(-1)^k / (2k)!` for `k = 1..=9` (powers `y^2` to `y^18` of the cosine).
const COS_COEFFICIENTS: [f64; 9] = [
    -0.5,
    0.041_666_666_666_666_664,
    -0.001_388_888_888_888_889,
    2.480_158_730_158_73e-5,
    -2.755_731_922_398_589e-7,
    2.087_675_698_786_81e-9,
    -1.147_074_559_772_972_5e-11,
    4.779_477_332_387_385e-14,
    -1.561_920_696_858_622_5e-16,
];

/// Taylor coefficients `(-1)^k / (2k+1)` for `k = 1..=8` (powers `t^3` to `t^17` of the arctangent).
const ATAN_COEFFICIENTS: [f64; 8] = [
    -0.333_333_333_333_333_3,
    0.2,
    -0.142_857_142_857_142_85,
    0.111_111_111_111_111_1,
    -0.090_909_090_909_090_91,
    0.076_923_076_923_076_93,
    -0.066_666_666_666_666_67,
    0.058_823_529_411_764_705,
];

/// `atan(k/8)` for `k = 0..=8`, as a double (fdlibm's `atanhi` for 0.5 and 1 agree) ...
const ATAN_TABLE_HIGH: [f64; 9] = [
    f64::from_bits(0x0000_0000_0000_0000),
    f64::from_bits(0x3FBF_D5BA_9AAC_2F6E),
    f64::from_bits(0x3FCF_5B75_F92C_80DD),
    f64::from_bits(0x3FD6_F619_41E4_DEF1),
    f64::from_bits(0x3FDD_AC67_0561_BB4F),
    f64::from_bits(0x3FE1_E00B_ABDE_FEB4),
    f64::from_bits(0x3FE4_978F_A326_9EE1),
    f64::from_bits(0x3FE7_00A7_C578_4634),
    f64::from_bits(0x3FE9_21FB_5444_2D18),
];

/// ... and what is left of `atan(k/8)` after that double.
const ATAN_TABLE_LOW: [f64; 9] = [
    f64::from_bits(0x0000_0000_0000_0000),
    f64::from_bits(0xBC4C_D376_8676_0C17),
    f64::from_bits(0x3C68_AB6E_3CF7_AFBD),
    f64::from_bits(0xBC7C_63AA_E6F6_E918),
    f64::from_bits(0x3C7A_2B7F_222F_65E2),
    f64::from_bits(0xBC59_28DF_287A_668F),
    f64::from_bits(0x3C72_419A_87F2_A458),
    f64::from_bits(0xBC78_C34D_25AA_DEF6),
    f64::from_bits(0x3C81_A626_3314_5C07),
];

/// Knuth's `TwoSum`: `a + b = s + e` exactly, with `s = fl(a + b)`.
fn two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let z = s - a;
    (s, (a - (s - z)) + (b - z))
}

/// `x = n * pi/2 + y0 + y1` with `|y0| <= pi/4` (a little more at the edges) and `|y1| <= ulp(y0) / 2`.
fn reduce(x: f64) -> (i64, f64, f64) {
    let n = (x * FRAC_2_PI + 0.5).floor();
    // Three Cody-Waite subtractions. Each product `n * PIO2_k` is exact, the first subtraction is exact
    // (Sterbenz), and TwoSum recovers the rounding error of the other two, so
    // `x - n pi/2 = r3 + e2 + e3 - n * tail` holds to about 2^-150 relative to `n`. For n = 0 every
    // product is zero and the result is `(x, 0)`.
    let r1 = x - n * PIO2_1;
    let (r2, e2) = two_sum(r1, -(n * PIO2_2));
    let (r3, e3) = two_sum(r2, -(n * PIO2_3));
    let tail = (e2 + e3) - n * PIO2_3_TAIL;
    let (y0, y1) = two_sum(r3, tail);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "n is an integer with |n| < 2^20 by the argument bound"
    )]
    (n as i64, y0, y1)
}

/// `sin(y)` and `cos(y)` for `|y| <= pi/4 + epsilon`, by Taylor series in Horner form.
fn kernel(y: f64) -> (f64, f64) {
    let z = y * y;
    let mut s = SIN_COEFFICIENTS[7];
    for &c in SIN_COEFFICIENTS[..7].iter().rev() {
        s = c + z * s;
    }
    let mut c = COS_COEFFICIENTS[8];
    for &k in COS_COEFFICIENTS[..8].iter().rev() {
        c = k + z * c;
    }
    // sin y = y + y^3 (S1 + z (S2 + ...)),  cos y = 1 + z (C1 + z (C2 + ...)), with the leading
    // correction terms added last so that their rounding is a small fraction of the result.
    (y + (y * z) * s, 1.0 + z * c)
}

/// `(sin x, cos x)` for a finite `x` with `|x| <= SIN_COS_MAX_ARGUMENT`; both are NaN outside that range
/// (and for NaN). Accurate to about 1 ulp on the reduced range; the golden test prints the measured worst
/// error against 90-digit references.
#[must_use]
pub fn sin_cos(x: f64) -> (f64, f64) {
    if !x.is_finite() || x.abs() > SIN_COS_MAX_ARGUMENT {
        return (f64::NAN, f64::NAN);
    }
    if x == 0.0 {
        return (x, 1.0); // keeps the sign of a negative zero
    }
    let (n, y0, y1) = reduce(x);
    let (s0, c0) = kernel(y0);
    // First-order correction for the tail of the reduced argument.
    let s = s0 + y1 * c0;
    let c = c0 - y1 * s0;
    match n.rem_euclid(4) {
        0 => (s, c),
        1 => (c, -s),
        2 => (-s, -c),
        _ => (-c, s),
    }
}

/// `atan(v)` for `0 <= v <= 1`.
fn atan_unit(v: f64) -> f64 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "v is in [0, 1], so the index is in 0..=8"
    )]
    let index = (v * 8.0 + 0.5).floor() as usize;
    let centre = index as f64 / 8.0; // exact
    // v - centre is exact (Sterbenz) for index >= 1, and |rest| <= 1/16 + epsilon.
    let rest = (v - centre) / (1.0 + v * centre);
    let square = rest * rest;
    let mut poly = ATAN_COEFFICIENTS[7];
    for &coefficient in ATAN_COEFFICIENTS[..7].iter().rev() {
        poly = coefficient + square * poly;
    }
    ATAN_TABLE_HIGH[index] + (ATAN_TABLE_LOW[index] + (rest + (rest * square) * poly))
}

/// The arctangent, in `[-pi/2, pi/2]`; `atan(NaN)` is NaN, `atan(+-infinity)` is `+-pi/2`.
#[must_use]
pub fn atan(x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    let a = x.abs();
    let r = if a > 1.0 {
        // atan a = pi/2 - atan(1/a); the tail of pi/2 is added last.
        (FRAC_PI_2 - atan_unit(1.0 / a)) + FRAC_PI_2_TAIL
    } else {
        atan_unit(a)
    };
    r.copysign(x)
}

#[cfg(test)]
#[allow(
    clippy::float_cmp,
    reason = "exact values and bit-for-bit symmetries are what these tests check"
)]
mod tests {
    use super::*;

    fn ulps(a: f64, b: f64) -> u64 {
        a.to_bits().abs_diff(b.to_bits())
    }

    fn ulp_of_half_pi() -> f64 {
        f64::from_bits(FRAC_PI_2.to_bits() + 1) - FRAC_PI_2
    }

    #[test]
    fn the_pieces_of_pi_over_two_add_up() {
        // Each piece has at most 33 significant bits, so n * piece is exact for n < 2^20.
        for p in [PIO2_1, PIO2_2, PIO2_3] {
            let m = p.to_bits() & ((1 << 52) - 1);
            assert!(
                m.trailing_zeros() >= 52 - 32,
                "piece {p:e} has more than 33 bits"
            );
        }
        // pi/2 = P1 + P2 + P3 + tail: the sum in double precision is FRAC_PI_2, and what is left of
        // FRAC_PI_2 after the pieces is the documented tail of the double.
        assert_eq!(((PIO2_3_TAIL + PIO2_3) + PIO2_2) + PIO2_1, FRAC_PI_2);
        assert_eq!(FRAC_PI_2 + FRAC_PI_2_TAIL, FRAC_PI_2);
        assert!(FRAC_PI_2_TAIL.to_bits() > 0 && FRAC_PI_2_TAIL < ulp_of_half_pi());
    }

    #[test]
    fn exact_values_at_the_axes() {
        assert_eq!(sin_cos(0.0), (0.0, 1.0));
        let (s, c) = sin_cos(FRAC_PI_2);
        assert_eq!(s, 1.0);
        assert!(c.abs() < 1e-16);
        let (s, c) = sin_cos(-FRAC_PI_2);
        assert_eq!(s, -1.0);
        assert!(c.abs() < 1e-16);
        let (s, c) = sin_cos(core::f64::consts::PI);
        assert!(s.abs() < 2e-16);
        assert_eq!(c, -1.0);
        assert_eq!(atan(0.0).to_bits(), 0.0_f64.to_bits());
        assert_eq!(atan(-0.0).to_bits(), (-0.0_f64).to_bits());
        assert_eq!(atan(1.0), core::f64::consts::FRAC_PI_4);
        assert_eq!(atan(f64::INFINITY), FRAC_PI_2);
        assert_eq!(atan(f64::NEG_INFINITY), -FRAC_PI_2);
    }

    #[test]
    fn out_of_range_arguments_are_nan() {
        for x in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            1.0e6 + 1.0,
            -2.0e9,
            1.0e300,
        ] {
            let (s, c) = sin_cos(x);
            assert!(s.is_nan() && c.is_nan(), "sin_cos({x})");
        }
        assert!(atan(f64::NAN).is_nan());
        assert!(!sin_cos(SIN_COS_MAX_ARGUMENT).0.is_nan());
    }

    #[test]
    fn sine_squared_plus_cosine_squared_is_one_and_symmetries_hold() {
        let mut x = -300.0_f64;
        while x < 300.0 {
            let (s, c) = sin_cos(x);
            assert!((s * s + c * c - 1.0).abs() < 4e-16, "x = {x}");
            let (sn, cn) = sin_cos(-x);
            assert_eq!((sn, cn), (-s, c), "x = {x}");
            x += 0.173;
        }
        for v in [-1e9, -3.0, -0.4, 0.0, 0.3, 1.0, 7.0, 1e12] {
            assert_eq!(atan(-v), -atan(v));
        }
    }

    #[test]
    fn angle_sum_and_arctangent_of_tangent() {
        let mut a = -1.5;
        while a < 1.5 {
            let (s, c) = sin_cos(a);
            assert!((atan(s / c) - a).abs() < 1e-15, "a = {a}");
            let (s2, c2) = sin_cos(2.0 * a);
            assert!((s2 - 2.0 * s * c).abs() < 1e-15 && (c2 - (c * c - s * s)).abs() < 1e-15);
            a += 0.0137;
        }
    }

    #[test]
    fn matches_the_platform_to_a_few_ulp_on_typical_angles() {
        // A sanity net only: the real oracle is the 90-digit reference in tests/golden.rs.
        let mut x = -7.0;
        while x < 7.0 {
            let (s, c) = sin_cos(x);
            let (ps, pc) = x.sin_cos();
            assert!(ulps(s, ps) <= 4 || (s - ps).abs() < 1e-16, "sin({x})");
            assert!(ulps(c, pc) <= 4 || (c - pc).abs() < 1e-16, "cos({x})");
            assert!(ulps(atan(x), x.atan()) <= 4, "atan({x})");
            x += 0.0731;
        }
    }
}
