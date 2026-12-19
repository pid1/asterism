//! Integer building blocks: a sine table and oscillator, level tables, and
//! a fixed-point biquad cascade. Everything here is computed with integer
//! arithmetic (most of it at compile time); the tests check it against
//! `f64`.

/// 1.0 in Q30.
pub(crate) const ONE_Q30: i64 = 1 << 30;
/// π in Q30, `round(π × 2^30)`.
pub(crate) const PI_Q30: i64 = 3_373_259_426;
/// π/2 in Q30.
pub(crate) const HALF_PI_Q30: i64 = PI_Q30 / 2;

/// `sin(x)` in Q30 for `x` in Q30, `0 <= x <= π/2`: the Taylor series to
/// the x^13 term (error below 10^-8 on that range).
pub(crate) const fn sin_q30(x: i64) -> i64 {
    let x2 = (x * x) >> 30;
    // Horner form of x (1 - x²/(2·3) (1 - x²/(4·5) (1 - ...))).
    let dens: [i64; 6] = [156, 110, 72, 42, 20, 6];
    let mut t = ONE_Q30;
    let mut i = 0;
    while i < dens.len() {
        t = ONE_Q30 - ((x2 * t) >> 30) / dens[i];
        i += 1;
    }
    (x * t) >> 30
}

/// `cos(x)` in Q30 for `x` in Q30, `0 <= x <= π`.
pub(crate) const fn cos_q30(x: i64) -> i64 {
    if x <= HALF_PI_Q30 {
        sin_q30(HALF_PI_Q30 - x)
    } else {
        -sin_q30(x - HALF_PI_Q30)
    }
}

/// Entries in the quarter-wave sine table, plus one.
const QUARTER: usize = 256;

/// `round(32767 sin(i π / 512))` for `i` in `0..=256`: a quarter wave of a
/// 1024-step table.
pub(crate) const QUARTER_SINE: [i16; QUARTER + 1] = {
    let mut t = [0i16; QUARTER + 1];
    let mut i = 0;
    while i <= QUARTER {
        let x = HALF_PI_Q30 * i as i64 / QUARTER as i64;
        t[i] = ((sin_q30(x) * 32767 + (1 << 29)) >> 30) as i16;
        i += 1;
    }
    t
};

/// `32767 sin(2π phase / 2^32)`, from the table with linear interpolation
/// (error under one least significant bit).
pub(crate) fn sine(phase: u32) -> i32 {
    let idx = (phase >> 22) as usize; // 0..1024
    let frac = ((phase >> 6) & 0xffff) as i32; // 16 bits
    let i = idx & (QUARTER - 1);
    let (a, b) = match idx >> 8 {
        0 => (QUARTER_SINE[i], QUARTER_SINE[i + 1]),
        1 => (QUARTER_SINE[QUARTER - i], QUARTER_SINE[QUARTER - i - 1]),
        2 => (-QUARTER_SINE[i], -QUARTER_SINE[i + 1]),
        _ => (-QUARTER_SINE[QUARTER - i], -QUARTER_SINE[QUARTER - i - 1]),
    };
    let (a, b) = (i32::from(a), i32::from(b));
    a + (((b - a) * frac + (1 << 15)) >> 16)
}

/// `round(10^(-1/20) × 2^30)`: one decibel of amplitude, down.
const DB_DOWN_AMPLITUDE_Q30: i64 = 956_973_408;
/// `round(10^(1/10) × 2^30)`: one decibel of power, up.
const DB_UP_POWER_Q30: i64 = 1_351_760_868;

/// Largest level, in dB, the tables cover.
pub(crate) const MAX_DB: usize = 60;

/// `round(32767 × 10^(-dB/20))` for `dB` in `0..=60`: a peak amplitude
/// `dB` below full scale.
pub(crate) const AMPLITUDE_FOR_DB: [i32; MAX_DB + 1] = {
    let mut t = [0i32; MAX_DB + 1];
    let mut g = ONE_Q30;
    let mut i = 0;
    while i <= MAX_DB {
        t[i] = ((g * 32767 + (1 << 29)) >> 30) as i32;
        g = (g * DB_DOWN_AMPLITUDE_Q30 + (1 << 29)) >> 30;
        i += 1;
    }
    t
};

/// Largest margin, in dB, the power table covers.
pub(crate) const MAX_MARGIN_DB: usize = 20;

/// `round(256 × 10^(dB/10))` for `dB` in `0..=20`: a power ratio in Q8.
pub(crate) const POWER_RATIO_Q8_FOR_DB: [i64; MAX_MARGIN_DB + 1] = {
    let mut t = [0i64; MAX_MARGIN_DB + 1];
    let mut g: i64 = 1 << 16; // Q16: 100 × 2^16 × 2^31 stays below 2^63
    let mut i = 0;
    while i <= MAX_MARGIN_DB {
        t[i] = (g + (1 << 7)) >> 8;
        g = (g * DB_UP_POWER_Q30 + (1 << 29)) >> 30;
        i += 1;
    }
    t
};

/// Fractional bits of the coefficients in [`Biquad`].
pub(crate) const COEF_BITS: u32 = 28;
/// Extra fractional bits carried by samples inside a [`Cascade`].
pub(crate) const SAMPLE_FRAC_BITS: u32 = 8;

/// One second-order section, direct form I: `[b0, b1, b2, a1, a2]` in Q28
/// (`a0` = 1). Designed offline (see each filter's docs) and checked by the
/// tests against the intended response.
pub(crate) type Coefs = [i32; 5];

/// Direct-form-I state of one section. Samples carry
/// [`SAMPLE_FRAC_BITS`] fractional bits; products are summed in `i64`
/// (coefficients below 2^29 in magnitude, samples below 2^31, five terms:
/// no overflow) and rounded once.
#[derive(Debug, Clone, Copy, Default)]
struct Biquad {
    x1: i32,
    x2: i32,
    y1: i32,
    y2: i32,
}

impl Biquad {
    #[inline(always)]
    fn step(&mut self, c: &Coefs, x: i32) -> i32 {
        let acc = i64::from(c[0]) * i64::from(x)
            + i64::from(c[1]) * i64::from(self.x1)
            + i64::from(c[2]) * i64::from(self.x2)
            - i64::from(c[3]) * i64::from(self.y1)
            - i64::from(c[4]) * i64::from(self.y2);
        let y = ((acc + (1 << (COEF_BITS - 1))) >> COEF_BITS)
            .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

/// A cascade of `N` sections with fixed coefficients.
#[derive(Debug, Clone)]
pub(crate) struct Cascade<const N: usize> {
    coefs: &'static [Coefs; N],
    state: [Biquad; N],
}

impl<const N: usize> Cascade<N> {
    pub(crate) const fn new(coefs: &'static [Coefs; N]) -> Self {
        Self {
            coefs,
            state: [Biquad {
                x1: 0,
                x2: 0,
                y1: 0,
                y2: 0,
            }; N],
        }
    }

    /// Filters one sample; input and output carry [`SAMPLE_FRAC_BITS`]
    /// fractional bits.
    #[inline(always)]
    pub(crate) fn step(&mut self, x: i32) -> i32 {
        let mut v = x;
        for (s, c) in self.state.iter_mut().zip(self.coefs.iter()) {
            v = s.step(c, v);
        }
        v
    }
}

/// Rounds a sample with [`SAMPLE_FRAC_BITS`] fractional bits to an integer.
#[inline(always)]
pub(crate) fn round_frac(v: i32) -> i32 {
    (v + (1 << (SAMPLE_FRAC_BITS - 1))) >> SAMPLE_FRAC_BITS
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::f64::consts::PI;

    #[test]
    fn sin_and_cos_match_f64() {
        for i in 0..=1000 {
            let x = PI * f64::from(i) / 1000.0;
            let xq = (x * (1u64 << 30) as f64).round() as i64;
            let c = cos_q30(xq) as f64 / (1u64 << 30) as f64;
            assert!((c - x.cos()).abs() < 1e-8, "cos({x}) = {c}");
            if x <= PI / 2.0 {
                let s = sin_q30(xq) as f64 / (1u64 << 30) as f64;
                assert!((s - x.sin()).abs() < 1e-8, "sin({x}) = {s}");
            }
        }
    }

    #[test]
    fn sine_table_and_oscillator_match_f64() {
        for (i, v) in QUARTER_SINE.iter().enumerate() {
            let want = (32767.0 * (PI * i as f64 / 512.0).sin()).round() as i16;
            assert_eq!(*v, want, "entry {i}");
        }
        let mut worst = 0f64;
        for k in 0..100_000u32 {
            let phase = k.wrapping_mul(2_654_435_761);
            let want = 32767.0 * (2.0 * PI * f64::from(phase) / 4_294_967_296.0).sin();
            worst = worst.max((f64::from(sine(phase)) - want).abs());
        }
        assert!(worst < 1.1, "worst error {worst} LSB");
    }

    #[test]
    fn level_tables_match_f64() {
        for (db, a) in AMPLITUDE_FOR_DB.iter().enumerate() {
            let want = 32767.0 * 10f64.powf(-(db as f64) / 20.0);
            assert!((f64::from(*a) - want).abs() <= 1.0, "{db} dB: {a}");
        }
        for (db, r) in POWER_RATIO_Q8_FOR_DB.iter().enumerate() {
            let want = 256.0 * 10f64.powf(db as f64 / 10.0);
            assert!((*r as f64 - want).abs() <= 1.0, "{db} dB: {r}");
        }
    }
}
