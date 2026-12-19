//! A frame's 76 parameters and their 33-byte packing.

use crate::FRAME_BYTES;

/// The signature in the high nibble of every packed frame.
pub const SIGNATURE: u8 = 0xD;

/// Bits per LAR code.
const LAR_BITS: [u32; 8] = [6, 6, 5, 5, 4, 4, 3, 3];

/// One 20 ms frame's parameters (GSM 06.10 table 1.1), in the order the
/// standard and its test sequences list them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Params {
    /// Log-area ratios, 6, 6, 5, 5, 4, 4, 3 and 3 bits.
    pub larc: [i16; 8],
    /// LTP lag per sub-frame, 7 bits (40 to 120 when valid).
    pub nc: [i16; 4],
    /// LTP gain per sub-frame, 2 bits.
    pub bc: [i16; 4],
    /// RPE grid position per sub-frame, 2 bits.
    pub mc: [i16; 4],
    /// Coded block maximum per sub-frame, 6 bits.
    pub xmaxc: [i16; 4],
    /// The 13 RPE pulses per sub-frame, 3 bits each.
    pub xmc: [[i16; 13]; 4],
}

impl Params {
    /// Visits every field with its width, in wire order.
    fn fields(&self, mut f: impl FnMut(i16, u32)) {
        for (&v, &b) in self.larc.iter().zip(LAR_BITS.iter()) {
            f(v, b);
        }
        for k in 0..4 {
            f(self.nc[k], 7);
            f(self.bc[k], 2);
            f(self.mc[k], 2);
            f(self.xmaxc[k], 6);
            for &x in &self.xmc[k] {
                f(x, 3);
            }
        }
    }

    /// Visits every field mutably with its width, in wire order.
    fn fields_mut(&mut self, mut f: impl FnMut(&mut i16, u32)) {
        for (v, &b) in self.larc.iter_mut().zip(LAR_BITS.iter()) {
            f(v, b);
        }
        for k in 0..4 {
            f(&mut self.nc[k], 7);
            f(&mut self.bc[k], 2);
            f(&mut self.mc[k], 2);
            f(&mut self.xmaxc[k], 6);
            for x in &mut self.xmc[k] {
                f(x, 3);
            }
        }
    }

    /// Each field limited to its width, as a round trip through the wire
    /// format leaves it.
    pub fn masked(&self) -> Params {
        let mut p = *self;
        p.fields_mut(|v, b| *v &= (1 << b) - 1);
        p
    }

    /// Packs the frame as libgsm and Asterisk do: the signature 0xD, then
    /// every field most significant bit first, 264 bits in all.
    pub fn pack(&self) -> [u8; FRAME_BYTES] {
        let mut out = [0u8; FRAME_BYTES];
        let mut acc: u32 = u32::from(SIGNATURE);
        let mut bits: u32 = 4;
        let mut i = 0;
        self.fields(|v, b| {
            acc = acc << b | (v as u32 & ((1 << b) - 1));
            bits += b;
            while bits >= 8 {
                bits -= 8;
                out[i] = (acc >> bits) as u8;
                i += 1;
            }
        });
        out
    }

    /// Unpacks a frame; `None` if it does not carry the signature.
    pub fn unpack(frame: &[u8; FRAME_BYTES]) -> Option<Params> {
        if frame[0] >> 4 != SIGNATURE {
            return None;
        }
        let mut p = Params::default();
        let mut acc: u32 = u32::from(frame[0] & 0x0f);
        let mut bits: u32 = 4;
        let mut next = frame[1..].iter();
        p.fields_mut(|v, b| {
            while bits < b {
                acc = acc << 8 | u32::from(*next.next().unwrap_or(&0));
                bits += 8;
            }
            bits -= b;
            *v = ((acc >> bits) & ((1 << b) - 1)) as i16;
        });
        Some(p)
    }

    /// The 76 parameters as the standard's test sequences store them.
    pub fn to_words(&self) -> [i16; 76] {
        let mut w = [0i16; 76];
        let mut i = 0;
        self.fields(|v, _| {
            w[i] = v;
            i += 1;
        });
        w
    }

    /// The inverse of [`Params::to_words`].
    pub fn from_words(w: &[i16; 76]) -> Params {
        let mut p = Params::default();
        let mut i = 0;
        p.fields_mut(|v, _| {
            *v = w[i];
            i += 1;
        });
        p
    }
}
