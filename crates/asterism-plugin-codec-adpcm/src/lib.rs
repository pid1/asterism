//! # asterism-plugin-codec-adpcm
//!
//! A [`Codec`] plugin for IAX2 media format 0x20 ([`format::ADPCM`]), the
//! 4-bit ADPCM that ASL3's packaged `iax.conf` allows after μ-law. Installed
//! with `Node::add_codec`, it lets the node talk to a peer that offers ADPCM
//! but not μ-law; μ-law stays the node's preference (see
//! [`asterism_core::codec`]).
//!
//! ## The variant, and how it was established
//!
//! RFC 5456 names the format "ADPCM" and says no more. Which ADPCM ASL3
//! sends was established from the reference VM (`reference/asl3`), as a
//! black box, not from any implementation's source code:
//!
//! - a capture of ASL3 sending a known 1 kHz tone as format 0x20
//!   (`reference/asl3/capture adpcm`): 80-byte payloads per 20 ms frame,
//!   decodable only as below with the high nibble first and the state
//!   carried from one frame to the next;
//! - ASL3's own codec driven through `file convert` (Asterisk's
//!   `.vox` file format holds the same bytes that go on the wire: the
//!   capture's payloads equal the converted file byte for byte) on test
//!   signals and on random bytes (`reference/asl3/adpcm-vectors.py`). This
//!   crate reproduces both directions bit for bit (`tests/asl3_vectors.rs`).
//!
//! What it is: the Dialogic ("OKI", "VOX") ADPCM described in Dialogic's
//! published application note on its ADPCM algorithm: 12-bit samples, 49
//! step sizes `floor(16 × 1.1^n)`, step index adjusted by -1, -1, -1, -1,
//! +2, +4, +6, +8 for magnitudes 0 to 7. Details observed on ASL3:
//!
//! - a 16-bit sample enters as `sample >> 4` (arithmetic shift) and leaves
//!   as `predictor << 4`;
//! - the encoder picks the magnitude by successive approximation against
//!   `step`, `step >> 1` and `step >> 2` (`>=`), with bit 3 the sign;
//! - the decoder adds `step >> 3`, plus `step` for bit 2, `(step + 1) >> 1`
//!   for bit 1 (the half step rounds up) and `step >> 2` for bit 0, and
//!   clamps the predictor to -2047..=2047; the encoder tracks the same
//!   reconstruction;
//! - two samples per byte, the earlier in the high nibble; 160 samples in
//!   80 bytes per 20 ms frame;
//! - predictor 0 and step index 0 at the start of the call, then carried
//!   across frames (never reset per frame).
//!
//! `no_std` + `alloc`, no `unsafe`, nothing allocated per frame.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

use alloc::boxed::Box;

use asterism_core::codec::{Codec, CodecSession};
use asterism_core::format;
use asterism_core::jitter::{Pcm, FRAME_SAMPLES};

/// Bytes in one 20 ms frame: 160 samples, two per byte.
pub const FRAME_BYTES: usize = FRAME_SAMPLES / 2;

/// The 49 step sizes, `floor(16 × 1.1^n)`.
pub const STEPS: [i16; 49] = [
    16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97, 107, 118, 130,
    143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796,
    876, 963, 1060, 1166, 1282, 1411, 1552,
];

/// Step index change for code magnitudes 0 to 7.
const INDEX_ADJUST: [i8; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];

/// Largest predictor magnitude (12-bit, symmetric).
const PRED_MAX: i16 = 2047;

/// One direction's state: the 12-bit predictor and the step index.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct State {
    pred: i16,
    index: u8,
}

impl State {
    /// The state at the start of a call.
    pub const fn new() -> Self {
        State { pred: 0, index: 0 }
    }

    /// Applies one 4-bit code (as the decoder does) and returns the
    /// reconstructed 16-bit sample.
    fn apply(&mut self, code: u8) -> i16 {
        let step = STEPS[usize::from(self.index)];
        let mag = code & 7;
        let mut d = step >> 3;
        if mag & 4 != 0 {
            d += step;
        }
        if mag & 2 != 0 {
            d += (step + 1) >> 1;
        }
        if mag & 1 != 0 {
            d += step >> 2;
        }
        // |pred| <= 2047 and d <= 1552 + 776 + 388 + 194: no overflow.
        let p = if code & 8 != 0 {
            self.pred - d
        } else {
            self.pred + d
        };
        self.pred = p.clamp(-PRED_MAX, PRED_MAX);
        let i = i16::from(self.index) + i16::from(INDEX_ADJUST[usize::from(mag)]);
        // Clamped to 0..=48, so the cast is exact.
        self.index = i.clamp(0, STEPS.len() as i16 - 1) as u8;
        self.pred << 4
    }

    /// Decodes one 4-bit code (the low nibble of `code`) to a 16-bit
    /// sample.
    pub fn decode(&mut self, code: u8) -> i16 {
        self.apply(code & 0x0f)
    }

    /// Encodes one 16-bit sample to a 4-bit code, updating the state as
    /// the decoder will.
    pub fn encode(&mut self, sample: i16) -> u8 {
        let x = sample >> 4;
        let step = STEPS[usize::from(self.index)];
        let mut diff = x - self.pred;
        let mut code = 0u8;
        if diff < 0 {
            code = 8;
            diff = -diff;
        }
        if diff >= step {
            code |= 4;
            diff -= step;
        }
        if diff >= step >> 1 {
            code |= 2;
            diff -= step >> 1;
        }
        if diff >= step >> 2 {
            code |= 1;
        }
        self.apply(code);
        code
    }
}

/// Encodes `pcm` into `out`, two samples per byte, the earlier in the high
/// nibble. Returns the bytes written: `min(pcm.len() / 2, out.len())`
/// (an odd last sample is ignored).
pub fn encode(state: &mut State, pcm: &[i16], out: &mut [u8]) -> usize {
    let mut n = 0;
    for (pair, o) in pcm.chunks_exact(2).zip(out.iter_mut()) {
        let hi = state.encode(pair[0]);
        let lo = state.encode(pair[1]);
        *o = hi << 4 | lo;
        n += 1;
    }
    n
}

/// Decodes `codes` into `out`, high nibble first. Returns the samples
/// written: `min(2 × codes.len(), out.len())` rounded down to even.
pub fn decode(state: &mut State, codes: &[u8], out: &mut [i16]) -> usize {
    let mut n = 0;
    for (b, pair) in codes.iter().zip(out.chunks_exact_mut(2)) {
        pair[0] = state.decode(b >> 4);
        pair[1] = state.decode(b & 0x0f);
        n += 2;
    }
    n
}

/// The codec plugin: install with `Node::add_codec(Box::new(Adpcm))`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Adpcm;

impl Codec for Adpcm {
    fn format(&self) -> u32 {
        format::ADPCM
    }

    fn frame_bytes(&self) -> usize {
        FRAME_BYTES
    }

    fn session(&self) -> Box<dyn CodecSession> {
        Box::new(AdpcmSession::default())
    }
}

/// One leg's encoder and decoder state.
#[derive(Debug, Clone, Copy, Default)]
pub struct AdpcmSession {
    enc: State,
    dec: State,
}

impl CodecSession for AdpcmSession {
    fn encode(&mut self, pcm: &Pcm, out: &mut [u8]) -> usize {
        encode(&mut self.enc, pcm, out)
    }

    fn decode(&mut self, payload: &[u8], pcm: &mut Pcm) -> usize {
        decode(&mut self.dec, payload, pcm)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    #[test]
    fn step_table_is_the_published_formula() {
        for (n, s) in STEPS.iter().enumerate() {
            let f = (16.0f64 * 1.1f64.powi(n as i32)).floor() as i16;
            assert_eq!(*s, f, "step {n}");
        }
    }

    #[test]
    fn codec_describes_format_0x20() {
        assert_eq!(Adpcm.format(), 0x20);
        assert_eq!(Adpcm.frame_bytes(), 80);
    }

    #[test]
    fn hand_worked_first_codes() {
        // From the algorithm by hand: state (0, step 16).
        let mut s = State::new();
        // x = 5657 >> 4 = 353; diff 353 >= 16, 337 >= 8, 329 >= 4: code 7;
        // d = 2 + 16 + 8 + 4 = 30; index 0 + 8.
        assert_eq!(s.encode(5657), 7);
        assert_eq!(s, State { pred: 30, index: 8 });
        // x = 0; diff -30: sign; 30 < 34, 30 >= 17 -> 13 left, 13 >= 8: code 0b1011;
        // d = 4 + 17 + 8 = 29 -> pred 1; index 8 - 1.
        assert_eq!(s.encode(0), 11);
        assert_eq!(s, State { pred: 1, index: 7 });
        let mut d = State::new();
        assert_eq!(d.decode(7), 30 << 4);
        assert_eq!(d.decode(11), 1 << 4);
    }

    #[test]
    fn decoder_clamps_and_index_saturates() {
        let mut s = State::new();
        for _ in 0..40 {
            s.decode(7);
        }
        assert_eq!(
            s,
            State {
                pred: 2047,
                index: 48
            }
        );
        for _ in 0..40 {
            s.decode(15);
        }
        assert_eq!(s.pred, -2047);
        for _ in 0..60 {
            s.decode(0);
        }
        assert_eq!(s.index, 0);
    }

    #[test]
    fn nibble_order_is_high_first() {
        let mut a = State::new();
        let mut b = State::new();
        let mut out = [0i16; 2];
        decode(&mut a, &[0x70], &mut out);
        assert_eq!(out[0], b.decode(7));
        assert_eq!(out[1], b.decode(0));
        let mut e = State::new();
        let mut byte = [0u8; 1];
        assert_eq!(encode(&mut e, &[5657, 0], &mut byte), 1);
        assert_eq!(byte[0], 0x7b);
    }

    #[test]
    fn short_buffers_are_respected() {
        let mut s = State::new();
        let mut out = [0u8; 3];
        assert_eq!(encode(&mut s, &[1; 9], &mut out), 3);
        let mut pcm = [0i16; 5];
        assert_eq!(decode(&mut s, &[0x11; 4], &mut pcm), 4);
    }
}
