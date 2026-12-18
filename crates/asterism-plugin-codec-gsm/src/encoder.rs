//! The GSM 06.10 encoder (section 4.2): pre-processing, LPC analysis,
//! short-term analysis filtering, long-term prediction and RPE encoding.
//! Ported from libgsm's `code.c`, `preprocess.c`, `lpc.c` and
//! `long_term.c` (notice in the crate docs).

use crate::arith::{abs, add, div, max_abs, mult, mult_r, norm, sub};
use crate::short_term::{analysis_filter, decode_lars, interpolated_rp, SEGMENTS};
use crate::{rpe, Params, FRAME_SAMPLES};

/// Quantised LTP gains (`gsm_QLB`).
pub(crate) const QLB: [i16; 4] = [3277, 11469, 21299, 32767];
/// LTP gain decision levels (`gsm_DLB`).
const DLB: [i16; 4] = [6554, 16384, 26214, 32767];

/// One direction's encoder state. Starts at the standard's reset state
/// ("home"), all zeros.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Encoder {
    // Pre-processing (4.2.1 to 4.2.3).
    z1: i16,
    l_z2: i32,
    mp: i16,
    /// Short-term analysis filter memory (4.2.10).
    u: [i16; 8],
    /// The decoded LARs of the previous and this frame (4.2.9).
    larpp: [[i16; 8]; 2],
    j: usize,
    /// The reconstructed short-term residual: 120 samples of history, then
    /// the frame being built.
    dp0: [i16; 280],
}

impl Default for Encoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Encoder {
    /// The encoder in its reset state.
    pub const fn new() -> Self {
        Encoder {
            z1: 0,
            l_z2: 0,
            mp: 0,
            u: [0; 8],
            larpp: [[0; 8]; 2],
            j: 0,
            dp0: [0; 280],
        }
    }

    /// Encodes 160 16-bit samples (20 ms at 8 kHz) to the frame's 76
    /// parameters. Only the top 13 bits of each sample are used.
    pub fn encode_params(&mut self, pcm: &[i16; FRAME_SAMPLES]) -> Params {
        let mut p = Params::default();
        let mut so = [0i16; FRAME_SAMPLES];
        self.preprocess(pcm, &mut so);
        p.larc = lpc_analysis(&mut so);
        self.short_term_analysis(&p.larc, &mut so);

        // e[5..45] is the sub-frame's residual, with five zeros either side
        // for the RPE weighting filter.
        let mut e = [0i16; 50];
        for k in 0..4 {
            let d: &[i16; 40] = so[k * 40..k * 40 + 40].try_into().unwrap_or(&[0; 40]);
            let at = 120 + k * 40;
            let hist: &[i16; 120] = self.dp0[at - 120..at].try_into().unwrap_or(&[0; 120]);
            let (nc, bc) = ltp_parameters(d, hist);
            let mut dpp = [0i16; 40];
            let gain = QLB[bc as usize];
            let past = &self.dp0[at - nc as usize..][..40];
            for (((p, &x), &di), ei) in dpp.iter_mut().zip(past).zip(d).zip(&mut e[5..45]) {
                *p = mult_r(gain, x);
                *ei = sub(di, *p);
            }
            let r = rpe::encode(&mut e);
            for ((o, &ei), &p) in self.dp0[at..at + 40].iter_mut().zip(&e[5..45]).zip(&dpp) {
                *o = add(ei, p);
            }
            p.nc[k] = nc;
            p.bc[k] = bc;
            p.mc[k] = r.mc;
            p.xmaxc[k] = r.xmaxc;
            p.xmc[k] = r.xmc;
        }
        self.dp0.copy_within(160..280, 0);
        p
    }

    /// Encodes 160 samples to a packed 33-byte frame.
    pub fn encode(&mut self, pcm: &[i16; FRAME_SAMPLES]) -> [u8; crate::FRAME_BYTES] {
        self.encode_params(pcm).pack()
    }

    /// Down-scaling, offset compensation and pre-emphasis (4.2.1 to 4.2.3).
    fn preprocess(&mut self, s: &[i16; FRAME_SAMPLES], so: &mut [i16; FRAME_SAMPLES]) {
        let (mut z1, mut l_z2, mut mp) = (self.z1, self.l_z2, self.mp);
        for (x, o) in s.iter().zip(so.iter_mut()) {
            let s0 = (*x >> 3) << 2;
            let s1 = s0.wrapping_sub(z1);
            z1 = s0;
            let mut l_s2 = i32::from(s1) << 15;
            // A 31 × 16 bit multiplication, as the standard does it.
            let msp = (l_z2 >> 15) as i16;
            let lsp = l_z2.wrapping_sub(i32::from(msp) << 15) as i16;
            l_s2 += i32::from(mult_r(lsp, 32735));
            l_z2 = (i32::from(msp) * 32735).saturating_add(l_s2);
            let l_temp = l_z2.saturating_add(16384);
            let m = mult_r(mp, -28180);
            mp = (l_temp >> 15) as i16;
            *o = add(mp, m);
        }
        (self.z1, self.l_z2, self.mp) = (z1, l_z2, mp);
    }

    /// Short-term analysis filtering with the interpolated coefficients
    /// (4.2.8 to 4.2.10), in place.
    fn short_term_analysis(&mut self, larc: &[i16; 8], s: &mut [i16; FRAME_SAMPLES]) {
        let cur = self.j;
        self.j ^= 1;
        decode_lars(larc, &mut self.larpp[cur]);
        let (prev, now) = (self.larpp[self.j], self.larpp[cur]);
        for (seg, &(from, to)) in SEGMENTS.iter().enumerate() {
            let rp = interpolated_rp(seg, &prev, &now);
            analysis_filter(&mut self.u, &rp, &mut s[from..to]);
        }
    }
}

/// LPC analysis (4.2.4 to 4.2.7): autocorrelation, Schur recursion, LARs
/// and their quantisation. `s` is scaled down and back up in place, as the
/// standard does, losing the low bits the scaling drops.
fn lpc_analysis(s: &mut [i16; FRAME_SAMPLES]) -> [i16; 8] {
    let acf = autocorrelation(s);
    let mut lar = reflection_coefficients(&acf);
    for r in lar.iter_mut() {
        let t = abs(*r);
        let t = if t < 22118 {
            t >> 1
        } else if t < 31130 {
            t - 11059
        } else {
            // black_box: LLVM folds this to `4t + 26624` (16-bit), and the
            // Xtensa backend of the esp toolchain cannot select that
            // constant ("Cannot select: i32 = Constant<26624>", 2026-12).
            (t - core::hint::black_box(26112)) << 2
        };
        *r = if *r < 0 { -t } else { t };
    }
    // (A, B, MAC, MIC) per coefficient.
    const Q: [(i16, i16, i16, i16); 8] = [
        (20480, 0, 31, -32),
        (20480, 0, 31, -32),
        (20480, 2048, 15, -16),
        (20480, -2560, 15, -16),
        (13964, 94, 7, -8),
        (15360, -1792, 7, -8),
        (8534, -341, 3, -4),
        (9036, -1144, 3, -4),
    ];
    for (r, &(a, b, mac, mic)) in lar.iter_mut().zip(Q.iter()) {
        let t = add(add(mult(a, *r), b), 256) >> 9;
        *r = if t > mac {
            mac - mic
        } else if t < mic {
            0
        } else {
            t - mic
        };
    }
    lar
}

/// Autocorrelation of `s` for lags 0 to 8 (4.2.4), with the standard's
/// dynamic scaling.
fn autocorrelation(s: &mut [i16; FRAME_SAMPLES]) -> [i32; 9] {
    let smax = max_abs(s);
    let scalauto = if smax == 0 {
        0
    } else {
        4 - norm(i32::from(smax) << 16)
    };
    if scalauto > 0 {
        let f = 16384 >> (scalauto - 1);
        for v in s.iter_mut() {
            *v = mult_r(*v, f);
        }
    }
    // acf[k] = sum over i of s[i] * s[i - k], with s zero before its start:
    // eight leading zeros make every lag a full 160-term sum, computed three
    // lags at a time (`xcorr3`). The terms and their order do not matter:
    // the sums wrap, as libgsm's do, and wrapping addition is associative.
    let mut sp = [0i16; FRAME_SAMPLES + 8];
    sp[8..].copy_from_slice(s);
    let mut acf = [0i32; 9];
    for (k0, a) in [0, 3, 6].into_iter().zip(acf.chunks_exact_mut(3)) {
        // Lag k0 + j pairs s[i] with sp[8 + i - k0 - j] = x[2 - j + i].
        let x: &[i16; FRAME_SAMPLES + 2] = sp[6 - k0..][..FRAME_SAMPLES + 2]
            .try_into()
            .unwrap_or(&[0; FRAME_SAMPLES + 2]);
        for (a, c) in a.iter_mut().zip(xcorr3(s, x)) {
            *a = c << 1;
        }
    }
    if scalauto > 0 {
        for v in s.iter_mut() {
            *v = (i32::from(*v) << scalauto) as i16;
        }
    }
    acf
}

/// Reflection coefficients by Schur recursion in 16-bit arithmetic
/// (4.2.5).
fn reflection_coefficients(l_acf: &[i32; 9]) -> [i16; 8] {
    let mut r = [0i16; 8];
    if l_acf[0] == 0 {
        return r;
    }
    let temp = norm(l_acf[0]);
    let mut acf = [0i16; 9];
    for (a, &l) in acf.iter_mut().zip(l_acf.iter()) {
        *a = (l.wrapping_shl(temp as u32) >> 16) as i16;
    }
    let mut p = acf;
    let mut k = acf; // K[1..=7] are used
    for n in 1..=8 {
        let t = abs(p[1]);
        if p[0] < t {
            // r[n - 1..] stay 0.
            return r;
        }
        let mut rn = div(t, p[0]);
        if p[1] > 0 {
            rn = -rn;
        }
        r[n - 1] = rn;
        if n == 8 {
            break;
        }
        p[0] = add(p[0], mult_r(p[1], rn));
        for m in 1..=8 - n {
            p[m] = add(p[m + 1], mult_r(k[m], rn));
            k[m] = add(k[m], mult_r(p[m + 1], rn));
        }
    }
    r
}

/// The LTP lag and coded gain for sub-frame `d` against the reconstructed
/// residual history `hist`, the 120 samples before it (4.2.11).
fn ltp_parameters(d: &[i16; 40], hist: &[i16; 120]) -> (i16, i16) {
    let dmax = max_abs(d);
    let temp = if dmax == 0 {
        0
    } else {
        norm(i32::from(dmax) << 16)
    };
    let scal = if temp > 6 { 0 } else { 6 - temp };
    let mut wt = [0i16; 40];
    for (w, &v) in wt.iter_mut().zip(d.iter()) {
        *w = v >> scal;
    }

    // The lag with the largest cross-correlation, first wins: three lags
    // at a time (`xcorr3`), the blocks in ascending lag order, so ties
    // resolve as in libgsm. |wt| <= 2^9 (the scaling above) and
    // |dp| <= 2^15, so the 40-term sums stay below 2^30 and cannot wrap;
    // libgsm sums them unsaturated too.
    let mut l_max: i32 = 0;
    let mut nc: usize = 40;
    for b in 0..27 {
        // Lags 40 + 3b + j, j = 0..3: lag lambda pairs wt[i] with
        // hist[120 - lambda + i], so lag lambda + j with x[2 - j + i].
        let lambda = 40 + 3 * b;
        let x: &[i16; 42] = hist[118 - lambda..][..42].try_into().unwrap_or(&[0; 42]);
        for (j, l) in xcorr3(&wt, x).into_iter().enumerate() {
            if l > l_max {
                nc = lambda + j;
                l_max = l;
            }
        }
    }
    l_max <<= 1;
    l_max >>= 6 - scal;

    let mut l_power: i32 = 0;
    for &x in &hist[120 - nc..][..40] {
        let t = i32::from(x >> 3);
        l_power = l_power.wrapping_add(t * t);
    }
    l_power <<= 1;

    let bc = if l_max <= 0 {
        0
    } else if l_max >= l_power {
        3
    } else {
        let t = norm(l_power) as u32;
        let r = ((l_max << t) >> 16) as i16;
        let s = ((l_power << t) >> 16) as i16;
        let mut bc = 0;
        while bc <= 2 && r > mult(s, DLB[bc]) {
            bc += 1;
        }
        bc as i16
    };
    (nc as i16, bc)
}

/// Three cross-correlations at once: `c[j]` is the sum over `i` of
/// `w[i] * x[2 - j + i]`, for `x` two samples longer than `w`.
///
/// Sliding a window of three samples of `x` (in registers) along `w` loads
/// each sample of `w` and `x` once for three products, instead of twice per
/// product, and gives the CPU three independent multiply-accumulate chains;
/// on Xtensa, without SIMD, loads, address arithmetic and multiply latency
/// are what such a loop costs. The body takes three samples a step, so the
/// window comes back to the same registers without moves; the fixed-size
/// arguments and the slice patterns let LLVM step two pointers with
/// immediate offsets and one counter. Three lags, not four: four sums, a
/// four-sample window and the pointers do not fit the 14 general registers
/// an Xtensa function has. Not inlined, for the same reason: a windowed
/// Xtensa call gives the loop a fresh set of registers, where inlined it
/// shares them with the caller's loop and spills. The sums wrap, as
/// libgsm's `longword` sums do, so their order does not matter.
#[inline(never)]
fn xcorr3<const N: usize, const M: usize>(w: &[i16; N], x: &[i16; M]) -> [i32; 3] {
    const { assert!(M == N + 2) };
    let (mut s0, mut s1, mut s2) = (0i32, 0i32, 0i32);
    let (mut x0, mut x1) = (i32::from(x[0]), i32::from(x[1]));
    let (mut w, mut x): (&[i16], &[i16]) = (w, &x[2..]);
    while let ([w0, w1, w2, wr @ ..], [x2, x3, x4, xr @ ..]) = (w, x) {
        let (w0, w1, w2) = (i32::from(*w0), i32::from(*w1), i32::from(*w2));
        let (x2, x3, x4) = (i32::from(*x2), i32::from(*x3), i32::from(*x4));
        s0 = s0.wrapping_add(w0 * x2);
        s1 = s1.wrapping_add(w0 * x1);
        s2 = s2.wrapping_add(w0 * x0);
        s0 = s0.wrapping_add(w1 * x3);
        s1 = s1.wrapping_add(w1 * x2);
        s2 = s2.wrapping_add(w1 * x1);
        s0 = s0.wrapping_add(w2 * x4);
        s1 = s1.wrapping_add(w2 * x3);
        s2 = s2.wrapping_add(w2 * x2);
        (x0, x1) = (x3, x4);
        (w, x) = (wr, xr);
    }
    // The last one or two samples when N is not a multiple of three.
    for (&wi, &x2) in w.iter().zip(x) {
        let (wi, x2) = (i32::from(wi), i32::from(x2));
        s0 = s0.wrapping_add(wi * x2);
        s1 = s1.wrapping_add(wi * x1);
        s2 = s2.wrapping_add(wi * x0);
        (x0, x1) = (x1, x2);
    }
    [s0, s1, s2]
}
