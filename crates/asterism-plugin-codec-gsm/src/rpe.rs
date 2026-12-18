//! Regular pulse excitation: the encoder's weighting filter, grid selection
//! and APCM quantisation, and the inverse quantisation and grid positioning
//! both sides use (GSM 06.10 sections 4.2.13 to 4.2.17 and 4.3.1; ported
//! from libgsm's `rpe.c`, notice in the crate docs).

use crate::arith::{abs, add, asl, asr, mult, mult_r, sub};

/// Inverse mantissa, 1/(1 + m/8) in Q15 (`gsm_NRFAC`).
const NRFAC: [i16; 8] = [29128, 26215, 23832, 21846, 20165, 18725, 17476, 16384];
/// Normalised mantissa (`gsm_FAC`).
const FAC: [i16; 8] = [18431, 20479, 22527, 24575, 26623, 28671, 30719, 32767];

/// The weighting filter's impulse response (4.2.13); symmetric.
const H: [i32; 11] = [-134, -374, 0, 2054, 5741, 8192, 5741, 2054, 0, -374, -134];

/// One sub-frame's RPE parameters.
pub(crate) struct Rpe {
    pub xmaxc: i16,
    pub mc: i16,
    pub xmc: [i16; 13],
}

/// Encodes the residual `e[5..45]` (with five zeros either side) and
/// replaces it with the decoder's reconstruction (4.2.13 to 4.2.17).
pub(crate) fn encode(e: &mut [i16; 50]) -> Rpe {
    // Weighting filter (4.2.13).
    let mut x = [0i16; 40];
    for (k, xk) in x.iter_mut().enumerate() {
        let mut l: i32 = 4096;
        for (i, h) in H.iter().enumerate() {
            l += i32::from(e[k + i]) * h;
        }
        *xk = (l >> 13).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
    }

    // Grid selection (4.2.14): the grid with the most energy, first wins.
    let energy = |m: usize, from: usize, to: usize| -> i32 {
        (from..to)
            .map(|i| {
                let t = i32::from(x[m + 3 * i] >> 2);
                t * t
            })
            .sum()
    };
    let common_0_3 = energy(0, 1, 13);
    let mut em = (common_0_3 + energy(0, 0, 1)) << 1;
    let mut mc = 0usize;
    for (m, l) in [
        (1, energy(1, 0, 13) << 1),
        (2, energy(2, 0, 13) << 1),
        (3, (common_0_3 + energy(3, 12, 13)) << 1),
    ] {
        if l > em {
            mc = m;
            em = l;
        }
    }
    let mut xm = [0i16; 13];
    for (i, v) in xm.iter_mut().enumerate() {
        *v = x[mc + 3 * i];
    }

    // APCM quantisation (4.2.15).
    let xmax = xm.iter().fold(0i16, |m, &v| m.max(abs(v)));
    let mut exp: i16 = 0;
    let mut temp = xmax >> 9;
    let mut itest = false;
    for _ in 0..6 {
        itest |= temp <= 0;
        temp >>= 1;
        if !itest {
            exp += 1;
        }
    }
    let xmaxc = add(xmax >> (exp + 5), exp << 3);
    let (exp, mant) = exp_mant(xmaxc);
    let t1 = 6 - exp;
    let t2 = NRFAC[mant as usize];
    let mut xmc = [0i16; 13];
    for (c, &v) in xmc.iter_mut().zip(xm.iter()) {
        let t = (i32::from(v) << t1) as i16;
        *c = (mult(t, t2) >> 12) + 4;
    }

    // The decoder's view (4.2.16, 4.2.17), for the long-term predictor.
    let xmp = dequantize(&xmc, mant, exp);
    let mut ep = [0i16; 40];
    position(mc as i16, &xmp, &mut ep);
    e[5..45].copy_from_slice(&ep);
    Rpe {
        xmaxc,
        mc: mc as i16,
        xmc,
    }
}

/// Decodes one sub-frame's excitation into `erp` (4.3.1).
pub(crate) fn decode(xmaxc: i16, mc: i16, xmc: &[i16; 13], erp: &mut [i16; 40]) {
    let (exp, mant) = exp_mant(xmaxc);
    let xmp = dequantize(xmc, mant, exp);
    position(mc, &xmp, erp);
}

/// The exponent and mantissa of a coded block maximum (4.2.15).
fn exp_mant(xmaxc: i16) -> (i16, i16) {
    let mut exp: i16 = 0;
    if xmaxc > 15 {
        exp = (xmaxc >> 3) - 1;
    }
    let mut mant = xmaxc - (exp << 3);
    if mant == 0 {
        exp = -4;
        mant = 7;
    } else {
        while mant <= 7 {
            mant = mant << 1 | 1;
            exp -= 1;
        }
        mant -= 8;
    }
    (exp, mant)
}

/// APCM inverse quantisation (4.2.16).
fn dequantize(xmc: &[i16; 13], mant: i16, exp: i16) -> [i16; 13] {
    let t1 = FAC[mant as usize];
    let t2 = sub(6, exp);
    let t3 = asl(1, sub(t2, 1));
    let mut xmp = [0i16; 13];
    for (p, &c) in xmp.iter_mut().zip(xmc.iter()) {
        // Codes are 3 bits: (2c - 7) << 12 fits in 16 bits.
        let t = ((c << 1) - 7) << 12;
        let t = add(mult_r(t1, t), t3);
        *p = asr(t, t2);
    }
    xmp
}

/// RPE grid positioning (4.2.17): pulse `i` at `mc + 3i`, zeros elsewhere.
fn position(mc: i16, xmp: &[i16; 13], ep: &mut [i16; 40]) {
    ep.fill(0);
    let mc = (mc & 3) as usize;
    for (i, &v) in xmp.iter().enumerate() {
        ep[mc + 3 * i] = v;
    }
}
