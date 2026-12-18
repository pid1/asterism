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
    /// the sub-frame being built.
    drp: [i16; 160],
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
            drp: [0; 160],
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
        let mut wt = [0i16; FRAME_SAMPLES];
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
            let nr = nr as usize;
            for i in 0..40 {
                let drpp = mult_r(brp, self.drp[120 + i - nr]);
                self.drp[120 + i] = add(erp[i], drpp);
            }
            wt[k * 40..k * 40 + 40].copy_from_slice(&self.drp[120..160]);
            self.drp.copy_within(40..160, 0);
        }

        // Short-term synthesis (4.3.3, 4.3.4).
        let cur = self.j;
        self.j ^= 1;
        decode_lars(&p.larc, &mut self.larpp[cur]);
        let (prev, now) = (self.larpp[self.j], self.larpp[cur]);
        for (seg, &(from, to)) in SEGMENTS.iter().enumerate() {
            let rp = interpolated_rp(seg, &prev, &now);
            synthesis_filter(&mut self.v, &rp, &wt[from..to], &mut out[from..to]);
        }

        // De-emphasis, up-scaling and truncation to 13 bits (4.3.5 to 4.3.7).
        let mut msr = self.msr;
        for s in out.iter_mut() {
            msr = add(*s, mult_r(msr, 28180));
            *s = add(msr, msr) & !7;
        }
        self.msr = msr;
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
