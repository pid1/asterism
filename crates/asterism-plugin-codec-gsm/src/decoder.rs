//! The GSM 06.10 decoder (section 4.3): RPE decoding, long-term synthesis,
//! short-term synthesis and post-processing. Ported from libgsm's
//! `decode.c` and `long_term.c` (notice in the crate docs).

use crate::arith::{add, mult_r};
use crate::encoder::QLB;
use crate::short_term::{decode_lars, interpolated_rp, synthesis_filter, SEGMENTS};
use crate::{rpe, Params, FRAME_SAMPLES};

/// One direction's decoder state. Starts at the standard's reset state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decoder {
    /// The reconstructed long-term residual: 120 samples of history, then
    /// the frame being built (as the encoder's `dp0`: one shift per frame,
    /// not per sub-frame).
    drp: [i16; 280],
    /// The last valid LTP lag, used when a frame carries one out of range.
    nrp: i16,
    /// Short-term synthesis filter memory (4.3.4).
    v: [i16; 9],
    /// The decoded LARs of the previous and this frame.
    larpp: [[i16; 8]; 2],
    j: usize,
    /// De-emphasis filter memory (4.3.5).
    msr: i16,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    /// The decoder in its reset state.
    pub const fn new() -> Self {
        Decoder {
            drp: [0; 280],
            nrp: 40,
            v: [0; 9],
            larpp: [[0; 8]; 2],
            j: 0,
            msr: 0,
        }
    }

    /// Decodes one frame's parameters to 160 samples. Each parameter is
    /// first limited to its field width on the wire, as unpacking does.
    pub fn decode_params(&mut self, p: &Params, out: &mut [i16; FRAME_SAMPLES]) {
        let p = p.masked();
        for k in 0..4 {
            let mut erp = [0i16; 40];
            rpe::decode(p.xmaxc[k], p.mc[k], &p.xmc[k], &mut erp);
            // Long-term synthesis (4.3.2).
            let nr = if (40..=120).contains(&p.nc[k]) {
                p.nc[k]
            } else {
                self.nrp
            };
            self.nrp = nr;
            let brp = QLB[p.bc[k] as usize];
            // The lag is at least 40, so the sub-frame reads only samples
            // before it.
            let (hist, cur) = self.drp.split_at_mut(120 + 40 * k);
            let past = &hist[hist.len() - nr as usize..][..40];
            for ((o, &e), &x) in cur[..40].iter_mut().zip(&erp).zip(past) {
                *o = add(e, mult_r(brp, x));
            }
        }

        // Short-term synthesis (4.3.3, 4.3.4).
        let cur = self.j;
        self.j ^= 1;
        decode_lars(&p.larc, &mut self.larpp[cur]);
        let (prev, now) = (self.larpp[self.j], self.larpp[cur]);
        for (seg, &(from, to)) in SEGMENTS.iter().enumerate() {
            let rp = interpolated_rp(seg, &prev, &now);
            let wt = &self.drp[120 + from..120 + to];
            synthesis_filter(&mut self.v, &rp, wt, &mut out[from..to]);
        }

        // De-emphasis, up-scaling and truncation to 13 bits (4.3.5 to 4.3.7).
        let mut msr = self.msr;
        for s in out.iter_mut() {
            msr = add(*s, mult_r(msr, 28180));
            *s = add(msr, msr) & !7;
        }
        self.msr = msr;
        self.drp.copy_within(160..280, 0);
    }

    /// Decodes a packed 33-byte frame to 160 samples. Returns false, and
    /// leaves `out` and the state alone, if the frame does not start with
    /// the GSM signature nibble 0xD (libgsm refuses such frames too).
    pub fn decode(
        &mut self,
        frame: &[u8; crate::FRAME_BYTES],
        out: &mut [i16; FRAME_SAMPLES],
    ) -> bool {
        match Params::unpack(frame) {
            Some(p) => {
                self.decode_params(&p, out);
                true
            }
            None => false,
        }
    }
}
