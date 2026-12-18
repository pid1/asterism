//! Short-term (LPC) filtering shared by the encoder and the decoder:
//! decoding the log-area ratios, their interpolation across a frame, and
//! the analysis and synthesis lattice filters (GSM 06.10 sections 4.2.8 to
//! 4.2.10 and 4.3.4; ported from libgsm's `short_term.c`, notice in the
//! crate docs).

use crate::arith::{add, mult_r, sub};

/// Decodes the coded log-area ratios `larc` to `larpp` (4.2.8).
pub(crate) fn decode_lars(larc: &[i16; 8], larpp: &mut [i16; 8]) {
    // (B, MIC, INVA) per coefficient.
    const P: [(i16, i16, i16); 8] = [
        (0, -32, 13107),
        (0, -32, 13107),
        (2048, -16, 13107),
        (-2560, -16, 13107),
        (94, -8, 19223),
        (-1792, -8, 17476),
        (-341, -4, 31454),
        (-1144, -4, 29708),
    ];
    for ((c, o), &(b, mic, inva)) in larc.iter().zip(larpp.iter_mut()).zip(P.iter()) {
        let t = (i32::from(add(*c, mic)) << 10) as i16;
        let t = sub(t, b << 1);
        let t = mult_r(inva, t);
        *o = add(t, t);
    }
}

/// The four interpolation segments of a frame: samples 0-12, 13-26, 27-39
/// and 40-159 (4.2.9.1).
pub(crate) const SEGMENTS: [(usize, usize); 4] = [(0, 13), (13, 27), (27, 40), (40, 160)];

/// The interpolated LARs for segment `seg` from the previous frame's
/// `prev` and this frame's `cur`, converted to reflection coefficients
/// (4.2.9.1 and 4.2.9.2).
pub(crate) fn interpolated_rp(seg: usize, prev: &[i16; 8], cur: &[i16; 8]) -> [i16; 8] {
    let mut larp = [0i16; 8];
    for i in 0..8 {
        larp[i] = match seg {
            0 => add(add(prev[i] >> 2, cur[i] >> 2), prev[i] >> 1),
            1 => add(prev[i] >> 1, cur[i] >> 1),
            2 => add(add(prev[i] >> 2, cur[i] >> 2), cur[i] >> 1),
            _ => cur[i],
        };
    }
    larp_to_rp(&mut larp);
    larp
}

/// LARs to reflection coefficients (4.2.9.2), in place.
fn larp_to_rp(larp: &mut [i16; 8]) {
    for v in larp.iter_mut() {
        let neg = *v < 0;
        let t = if neg {
            if *v == i16::MIN {
                i16::MAX
            } else {
                -*v
            }
        } else {
            *v
        };
        let r = if t < 11059 {
            t << 1
        } else if t < 20070 {
            t + 11059
        } else {
            add(t >> 2, 26112)
        };
        *v = if neg { -r } else { r };
    }
}

// The lattice filters below keep their 16-bit values widened to i32, so
// the compiler need not re-sign-extend them before every multiply (on
// Xtensa a `sext` per operand and per result). Every value stays in 16-bit
// range, so this is the same arithmetic: `add_w` and `sub_w` saturate to 16
// bits like `add` and `sub`, and `mult_r_w` is `mult_r`, whose result always fits 16 bits (its
// first operand, a reflection coefficient, is never `i16::MIN`; see
// `arith::mult`).

/// [`add`] on 16-bit values held in i32.
#[inline(always)]
fn add_w(a: i32, b: i32) -> i32 {
    (a + b).clamp(i32::from(i16::MIN), i32::from(i16::MAX))
}

/// [`sub`] on 16-bit values held in i32.
#[inline(always)]
fn sub_w(a: i32, b: i32) -> i32 {
    (a - b).clamp(i32::from(i16::MIN), i32::from(i16::MAX))
}

/// [`mult_r`] on 16-bit values held in i32, `rp` not `i16::MIN`.
#[inline(always)]
fn mult_r_w(rp: i32, x: i32) -> i32 {
    debug_assert!(rp != i32::from(i16::MIN));
    (rp * x + 16384) >> 15
}

/// The short-term analysis lattice filter over `s`, in place (4.2.10).
pub(crate) fn analysis_filter(u: &mut [i16; 8], rp: &[i16; 8], s: &mut [i16]) {
    let rp = rp.map(i32::from);
    let mut uw = u.map(i32::from);
    for x in s.iter_mut() {
        let mut di = i32::from(*x);
        let mut sav = di;
        for (ui, &rpi) in uw.iter_mut().zip(&rp) {
            let prev = *ui;
            *ui = sav;
            sav = add_w(prev, mult_r_w(rpi, di));
            di = add_w(di, mult_r_w(rpi, prev));
        }
        *x = di as i16;
    }
    *u = uw.map(|v| v as i16);
}

/// The short-term synthesis lattice filter, `wt` in, `sr` out (4.3.4).
pub(crate) fn synthesis_filter(v: &mut [i16; 9], rrp: &[i16; 8], wt: &[i16], sr: &mut [i16]) {
    let rrp = rrp.map(i32::from);
    let mut vw = v.map(i32::from);
    for (w, o) in wt.iter().zip(sr.iter_mut()) {
        let mut sri = i32::from(*w);
        for i in (0..8).rev() {
            sri = sub_w(sri, mult_r_w(rrp[i], vw[i]));
            vw[i + 1] = add_w(vw[i], mult_r_w(rrp[i], sri));
        }
        vw[0] = sri;
        *o = sri as i16;
    }
    *v = vw.map(|x| x as i16);
}
