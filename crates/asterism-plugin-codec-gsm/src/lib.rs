//! # asterism-plugin-codec-gsm
//!
//! A [`Codec`] plugin for IAX2 media format 0x2 ([`format::GSM`]), GSM
//! 06.10 full rate (RPE-LTP, 13 kbit/s), which ASL3's packaged `iax.conf`
//! allows after μ-law and ADPCM. Installed with `Node::add_codec`, it lets
//! the node talk to a peer that offers GSM but not μ-law; μ-law stays the
//! node's preference (see [`asterism_core::codec`]).
//!
//! ## The codec and its wire format
//!
//! - GSM 06.10 (ETSI EN 300 961) in the standard's own 16- and 32-bit
//!   fixed-point arithmetic, so the output is bit-exact: 160 samples
//!   (20 ms at 8 kHz) in, 76 parameters ([`Params`]) out, and back. The
//!   codec works on 13-bit samples: the low 3 bits of the input are
//!   ignored and those of the output are 0.
//! - Each frame packed in 33 bytes as libgsm packs it and as Asterisk sends
//!   it over IAX2: the signature nibble 0xD, then the 76 parameters most
//!   significant bit first (260 bits). Not the 65-byte WAV49 ("MS GSM")
//!   layout. A frame without the signature is dropped, as libgsm drops it.
//! - One encoder and one decoder per leg, from the reset state at the start
//!   of the call, carried across frames.
//!
//! ## How it was validated
//!
//! - ASL3 (the reference VM, `reference/asl3`): its `codec_gsm` links
//!   Debian's libgsm 1.0.22. `reference/asl3/gsm-vectors.py` runs that
//!   libgsm directly and ASL3's `file convert` on test signals and on
//!   random frames; this crate reproduces every output bit for bit
//!   (`tests/asl3_vectors.rs`), as well as the first frames ASL3 sent for a
//!   known tone in a capture (`reference/asl3/capture gsm`).
//! - The ETSI test sequences (GSM 06.10 / EN 300 961), when a copy is
//!   provided: `tests/etsi_sequences.rs` (see there).
//!
//! ## Origin and licence
//!
//! The arithmetic is a port to Rust of libgsm, the GSM 06.10 implementation
//! by Jutta Degener and Carsten Bormann at TU Berlin (the library Asterisk
//! and ASL3 use), restructured for Rust: no `unsafe`, `no_std` + `alloc`
//! (allocation only for the per-leg state in [`Codec::session`]), nothing
//! allocated per frame. Its licence asks that this notice be kept:
//!
//! > Copyright 1992, 1993, 1994 by Jutta Degener and Carsten Bormann,
//! > Technische Universitaet Berlin
//! >
//! > Any use of this software is permitted provided that this notice is not
//! > removed and that neither the authors nor the Technische Universitaet
//! > Berlin are deemed to have made any representations as to the
//! > suitability of this software for any purpose nor are held responsible
//! > for any defects of this software.  THERE IS ABSOLUTELY NO WARRANTY FOR
//! > THIS SOFTWARE.
//! >
//! > As a matter of courtesy, the authors request to be informed about uses
//! > this software has found, about bugs in this software, and about any
//! > improvements that may be of general interest.
//! >
//! > Berlin, 28.11.1994
//! > Jutta Degener
//! > Carsten Bormann
//! >
//! > Since the original terms of 15 years ago maybe do not make our
//! > intentions completely clear given today's refined usage of the legal
//! > terms, we append this additional permission:
//! >
//! > > Permission to use, copy, modify, and distribute this software for any
//! > > purpose with or without fee is hereby granted, provided that this
//! > > notice is not removed and that neither the authors nor the Technische
//! > > Universitaet Berlin are deemed to have made any representations as to
//! > > the suitability of this software for any purpose nor are held
//! > > responsible for any defects of this software.  THERE IS ABSOLUTELY NO
//! > > WARRANTY FOR THIS SOFTWARE.
//! >
//! > Berkeley/Bremen, 05.04.2009
//! > Jutta Degener
//! > Carsten Bormann
//!
//! The crate is therefore under `BSD-3-Clause AND TU-Berlin-2.0` (SPDX):
//! the project's licence, plus libgsm's terms above for the ported code.
//!
//! ## CPU cost
//!
//! [`timing::run`] measures encode and decode time per frame on a target.
//! At 240 MHz, encode plus decode takes about 1.4 ms per frame on the
//! ESP32-S3 (E290) and 1.7 ms on the ESP32-S2 (MagTag): eight legs take
//! 57% and 67% of the 20 ms tick. Figures and how to measure them are in
//! `docs/plugins.md` ("codec-gsm").

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

use alloc::boxed::Box;

use asterism_core::codec::{Codec, CodecSession};
use asterism_core::format;
use asterism_core::jitter::Pcm;
pub use asterism_core::jitter::FRAME_SAMPLES;

mod arith;
mod decoder;
mod encoder;
mod frame;
mod rpe;
mod short_term;
pub mod timing;

pub use decoder::Decoder;
pub use encoder::Encoder;
pub use frame::{Params, SIGNATURE};

/// Bytes in one 20 ms frame.
pub const FRAME_BYTES: usize = 33;

// The node's buffers hold a frame.
const _: () = assert!(FRAME_BYTES <= asterism_core::codec::MAX_FRAME_BYTES);

/// The codec plugin: install with `Node::add_codec(Box::new(Gsm))`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Gsm;

impl Codec for Gsm {
    fn format(&self) -> u32 {
        format::GSM
    }

    fn frame_bytes(&self) -> usize {
        FRAME_BYTES
    }

    fn session(&self) -> Box<dyn CodecSession> {
        Box::new(GsmSession::default())
    }
}

/// One leg's encoder and decoder state.
#[derive(Debug, Clone, Default)]
pub struct GsmSession {
    enc: Encoder,
    dec: Decoder,
}

impl CodecSession for GsmSession {
    fn encode(&mut self, pcm: &Pcm, out: &mut [u8]) -> usize {
        let Some(o) = out.get_mut(..FRAME_BYTES) else {
            return 0;
        };
        o.copy_from_slice(&self.enc.encode(pcm));
        FRAME_BYTES
    }

    fn decode(&mut self, payload: &[u8], pcm: &mut Pcm) -> usize {
        let Ok(frame) = <&[u8; FRAME_BYTES]>::try_from(payload) else {
            // Not a whole frame: nothing to decode.
            return 0;
        };
        if self.dec.decode(frame, pcm) {
            FRAME_SAMPLES
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codec_describes_format_0x2() {
        assert_eq!(Gsm.format(), 0x2);
        assert_eq!(Gsm.frame_bytes(), 33);
    }

    #[test]
    fn silence_from_reset_is_the_known_frame() {
        // libgsm's (and ASL3's) first frame for 160 zero samples.
        let f = Encoder::new().encode(&[0; FRAME_SAMPLES]);
        assert_eq!(f[0] >> 4, SIGNATURE);
        let p = Params::unpack(&f).unwrap();
        // All-zero input: every LAR 0, coded as (B + 256) >> 9 - MIC; lag
        // 40, gain 0, grid 0, xmaxc 0, every pulse at the middle code 4.
        assert_eq!(p.larc, [32, 32, 20, 11, 8, 5, 3, 2]);
        assert_eq!(p.nc, [40; 4]);
        assert_eq!(p.bc, [0; 4]);
        assert_eq!(p.mc, [0; 4]);
        assert_eq!(p.xmaxc, [0; 4]);
        assert_eq!(p.xmc, [[4; 13]; 4]);
        // The frame ASL3 sends for silence on a GSM node link (capture
        // asl3-gsm-1998-1999, 194 of its link's payloads).
        let mut e = Encoder::new();
        for _ in 0..3 {
            let f = e.encode(&[0; FRAME_SAMPLES]);
            assert_eq!(
                f,
                [
                    0xd8, 0x20, 0xa2, 0xe1, 0x5a, 0x50, 0x00, 0x49, 0x24, 0x92, 0x49, 0x24, 0x50,
                    0x00, 0x49, 0x24, 0x92, 0x49, 0x24, 0x50, 0x00, 0x49, 0x24, 0x92, 0x49, 0x24,
                    0x50, 0x00, 0x49, 0x24, 0x92, 0x49, 0x24
                ]
            );
        }
    }

    #[test]
    fn packing_round_trips_and_is_msb_first() {
        let mut p = Params::default();
        for (i, w) in p.larc.iter_mut().enumerate() {
            *w = [63, 1, 31, 2, 15, 3, 7, 5][i];
        }
        p.nc = [120, 40, 0, 127];
        p.bc = [3, 0, 1, 2];
        p.mc = [0, 1, 2, 3];
        p.xmaxc = [63, 0, 17, 42];
        for (k, x) in p.xmc.iter_mut().enumerate() {
            for (i, v) in x.iter_mut().enumerate() {
                *v = ((i + k) % 8) as i16;
            }
        }
        let f = p.pack();
        assert_eq!(f[0], 0xdf); // signature, then LARc[0] = 0b111111's top 4
        assert_eq!(f[1], 0xc1); // LARc[0]'s low 2, LARc[1] = 1
        assert_eq!(Params::unpack(&f), Some(p));
        let w = p.to_words();
        assert_eq!(Params::from_words(&w), p);
        assert_eq!(w[8], 120);
        assert_eq!(w[75], p.xmc[3][12]);
    }

    #[test]
    fn frames_without_the_signature_are_refused() {
        let mut f = Params::default().pack();
        f[0] = 0x0f;
        let mut d = Decoder::new();
        let mut out = [1i16; FRAME_SAMPLES];
        assert!(!d.decode(&f, &mut out));
        assert_eq!(out, [1; FRAME_SAMPLES]);
        assert_eq!(d, Decoder::new());
        let mut s = Gsm.session();
        assert_eq!(s.decode(&f, &mut out), 0);
        assert_eq!(s.decode(&f[..32], &mut out), 0);
    }

    #[test]
    fn session_writes_33_bytes() {
        let mut s = Gsm.session();
        let mut out = [0u8; 40];
        assert_eq!(s.encode(&[0; FRAME_SAMPLES], &mut out), 33);
        assert_eq!(out[0] >> 4, 0xd);
        let mut pcm = [0; FRAME_SAMPLES];
        assert_eq!(s.decode(&out[..33], &mut pcm), FRAME_SAMPLES);
        assert_eq!(s.encode(&[0; FRAME_SAMPLES], &mut out[..10]), 0);
    }

    #[test]
    fn out_of_range_fields_are_masked_like_the_wire() {
        let mut p = Params::default();
        p.nc[0] = 200; // 7 bits: 72
        p.xmc[1][3] = -1; // 3 bits: 7
        let mut a = Decoder::new();
        let mut b = Decoder::new();
        let (mut x, mut y) = ([0; FRAME_SAMPLES], [0; FRAME_SAMPLES]);
        a.decode_params(&p, &mut x);
        b.decode(&p.pack(), &mut y);
        assert_eq!(x, y);
    }
}
