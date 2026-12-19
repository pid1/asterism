//! The 16- and 32-bit fixed-point operations GSM 06.10 is specified in
//! (ported from libgsm's `add.c` and `private.h`; notice in the crate docs).
//!
//! `i16` is the standard's "word", `i32` its "longword". Where libgsm
//! stores an `int` result in a `word` the value is truncated (`as i16`),
//! exactly as C does; the saturating operations saturate.

/// Saturating 16-bit addition (`GSM_ADD`).
#[inline(always)]
pub(crate) fn add(a: i16, b: i16) -> i16 {
    a.saturating_add(b)
}

/// Saturating 16-bit subtraction (`GSM_SUB`).
#[inline(always)]
pub(crate) fn sub(a: i16, b: i16) -> i16 {
    a.saturating_sub(b)
}

/// `(a × b) >> 15` (`gsm_mult`), for operands that are not both
/// `i16::MIN`.
///
/// libgsm saturates `MIN × MIN` to `MAX`, the one product whose shifted
/// value does not fit 16 bits; every other pair gives the same result
/// without that test. No caller can pass `MIN` twice: at every call site
/// one operand is a table constant (`QLB`, `DLB`, `NRFAC`, `FAC`, the LAR
/// coding constants, the pre- and de-emphasis coefficients), a power of
/// two below 2^15 (autocorrelation scaling) or a reflection coefficient,
/// which is never `MIN` (`larp_to_rp` yields `-32767..=32767`, and the
/// Schur recursion's `±div(..)` is at most 32767 in magnitude). Dropping
/// the test removes a compare and two branches from every multiply, which
/// matters most in the lattice filters on Xtensa. Debug builds (the
/// tests) check the precondition.
#[inline(always)]
pub(crate) fn mult(a: i16, b: i16) -> i16 {
    debug_assert!(a != i16::MIN || b != i16::MIN);
    ((i32::from(a) * i32::from(b)) >> 15) as i16
}

/// `(a × b + 2^14) >> 15` (`gsm_mult_r`), for operands that are not both
/// `i16::MIN`: see [`mult`] for why no caller passes `MIN` twice. For any
/// other pair the rounded result is in `-32767..=32767` and the
/// truncation is exact.
#[inline(always)]
pub(crate) fn mult_r(a: i16, b: i16) -> i16 {
    debug_assert!(a != i16::MIN || b != i16::MIN);
    ((i32::from(a) * i32::from(b) + 16384) >> 15) as i16
}

/// Absolute value with `|MIN|` saturated (`GSM_ABS`).
#[inline(always)]
pub(crate) fn abs(a: i16) -> i16 {
    a.saturating_abs()
}

/// The largest [`abs`] of `s`, 0 for an empty slice. Saturation is
/// monotone, so the largest saturated magnitude is the saturated largest
/// magnitude: this takes the maximum in i32 (a branch-free `abs` and `max`
/// on Xtensa) and saturates once, instead of saturating every sample.
#[inline(always)]
pub(crate) fn max_abs(s: &[i16]) -> i16 {
    let m = s.iter().fold(0i32, |m, &v| m.max(i32::from(v).abs()));
    m.min(i32::from(i16::MAX)) as i16
}

/// The left shift that normalises `a` (`gsm_norm`): the number of
/// redundant sign bits of a 32-bit value. `a` must not be 0.
#[inline(always)]
pub(crate) fn norm(a: i32) -> i16 {
    debug_assert!(a != 0);
    let v = if a < 0 {
        if a <= -1_073_741_824 {
            return 0;
        }
        !a
    } else {
        a
    };
    // 0 <= v < 2^31, so leading_zeros >= 1.
    (v as u32).leading_zeros() as i16 - 1
}

/// Arithmetic shift right by `n`, left for negative `n` (`gsm_asr`).
#[inline(always)]
pub(crate) fn asr(a: i16, n: i16) -> i16 {
    if n >= 16 {
        -i16::from(a < 0)
    } else if n <= -16 {
        0
    } else if n < 0 {
        (i32::from(a) << -n) as i16
    } else {
        a >> n
    }
}

/// Shift left by `n`, right for negative `n` (`gsm_asl`).
#[inline(always)]
pub(crate) fn asl(a: i16, n: i16) -> i16 {
    if n >= 16 {
        0
    } else if n <= -16 {
        -i16::from(a < 0)
    } else if n < 0 {
        asr(a, -n)
    } else {
        (i32::from(a) << n) as i16
    }
}

/// `num / denum` as a Q15 fraction, `0 <= num <= denum` (`gsm_div`).
#[inline(always)]
pub(crate) fn div(num: i16, denum: i16) -> i16 {
    if num == 0 {
        return 0;
    }
    let mut l_num = i32::from(num);
    let l_denum = i32::from(denum);
    let mut d: i16 = 0;
    for _ in 0..15 {
        d <<= 1;
        l_num <<= 1;
        if l_num >= l_denum {
            l_num -= l_denum;
            d += 1;
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saturation_edges() {
        assert_eq!(add(32767, 1), 32767);
        assert_eq!(sub(-32768, 1), -32768);
        // libgsm saturates MIN × MIN; no caller passes it (see `mult`).
        // The largest products that remain:
        assert_eq!(mult(-32768, -32767), 32767);
        assert_eq!(mult_r(-32768, -32767), 32767);
        assert_eq!(mult_r(-32768, 32767), -32767);
        assert_eq!(mult_r(16384, 3), 2); // 1.5 rounds up
        assert_eq!(abs(-32768), 32767);
    }

    #[test]
    fn max_abs_saturates_like_abs() {
        assert_eq!(max_abs(&[]), 0);
        assert_eq!(max_abs(&[3, -7, 5]), 7);
        assert_eq!(max_abs(&[1, -32768, 2]), 32767);
        assert_eq!(max_abs(&[32767, -32767]), 32767);
    }

    #[test]
    fn norm_counts_redundant_sign_bits() {
        assert_eq!(norm(1), 30);
        assert_eq!(norm(0x4000_0000), 0);
        assert_eq!(norm(0x7fff_ffff), 0);
        assert_eq!(norm(-1), 31);
        assert_eq!(norm(-1_073_741_824), 0);
        assert_eq!(norm(-1_073_741_823), 1);
        assert_eq!(norm(32767 << 16), 0);
        assert_eq!(norm(1 << 16), 14);
    }

    #[test]
    fn shifts_and_division() {
        assert_eq!(asr(-5, 1), -3);
        assert_eq!(asr(-5, 20), -1);
        assert_eq!(asr(3, -2), 12);
        assert_eq!(asl(1, 9), 512);
        assert_eq!(asl(-4, -1), -2);
        assert_eq!(asl(1, 16), 0);
        assert_eq!(div(1, 2), 16384);
        assert_eq!(div(5, 5), 32767);
        assert_eq!(div(0, 7), 0);
    }
}
