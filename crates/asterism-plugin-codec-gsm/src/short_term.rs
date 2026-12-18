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

/// The short-term analysis lattice filter over `s`, in place (4.2.10).
pub(crate) fn analysis_filter(u: &mut [i16; 8], rp: &[i16; 8], s: &mut [i16]) {
    for x in s.iter_mut() {
        let mut di = *x;
        let mut sav = di;
        for i in 0..8 {
            let ui = u[i];
            let rpi = rp[i];
            u[i] = sav;
            sav = add(ui, mult_r(rpi, di));
            di = add(di, mult_r(rpi, ui));
        }
        *x = di;
    }
}

/// The short-term synthesis lattice filter, `wt` in, `sr` out (4.3.4).
pub(crate) fn synthesis_filter(v: &mut [i16; 9], rrp: &[i16; 8], wt: &[i16], sr: &mut [i16]) {
    for (w, o) in wt.iter().zip(sr.iter_mut()) {
        let mut sri = *w;
        for i in (0..8).rev() {
            sri = sub(sri, mult_r(rrp[i], v[i]));
            v[i + 1] = add(v[i], mult_r(rrp[i], sri));
        }
        v[0] = sri;
        *o = sri;
    }
}
