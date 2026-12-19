//! Voice codecs other than μ-law, linked in as plugins.
//!
//! μ-law ([`crate::ulaw`]) is built into the core: it is the AllStarLink
//! common format, every leg can use it and it is always the preferred format.
//! Another codec is offered only when a plugin implementing [`Codec`] is
//! installed with [`crate::Node::add_codec`]. A call then uses it only when
//! the peer cannot do μ-law:
//!
//! - inbound, the node answers with μ-law if the NEW's CAPABILITY or FORMAT
//!   includes it, else with the first installed codec the caller offers, else
//!   it REJECTs the call ("Unable to negotiate codec", cause 58);
//! - outbound, the NEW offers μ-law and every installed codec in CAPABILITY,
//!   with μ-law as FORMAT, and the node follows the FORMAT of the ACCEPT if it
//!   is μ-law or an installed codec (and hangs up otherwise).
//!
//! A leg using a plugin codec gets its own [`CodecSession`] (encoder and
//! decoder state). Inbound audio is decoded on arrival, in arrival order, and
//! enters the jitter buffer as μ-law like any other leg's, so playout and
//! concealment work the same for every codec; outbound audio is encoded from
//! the leg's 16-bit mix.

use alloc::boxed::Box;

use crate::jitter::{Pcm, FRAME_SAMPLES};

/// Largest 20 ms frame a [`Codec`] may declare ([`Codec::frame_bytes`]), in
/// bytes: 16-bit linear would need this much.
pub const MAX_FRAME_BYTES: usize = 2 * FRAME_SAMPLES;

/// A voice codec plugin: describes the format and makes per-leg state.
pub trait Codec: Send {
    /// The IAX2 media format this codec implements: exactly one bit of
    /// [`crate::format::AUDIO_MASK`], at 8 kHz, and not
    /// [`crate::format::ULAW`].
    fn format(&self) -> u32;

    /// Bytes in one 20 ms frame (160 samples); at most [`MAX_FRAME_BYTES`].
    fn frame_bytes(&self) -> usize;

    /// Fresh state for one leg (both directions), made when the leg starts
    /// using this codec.
    fn session(&self) -> Box<dyn CodecSession>;
}

/// One leg's encoder and decoder state. Neither method may allocate.
pub trait CodecSession: Send {
    /// Encodes one 20 ms frame into `out` (at least [`Codec::frame_bytes`]
    /// long) and returns the bytes written.
    fn encode(&mut self, pcm: &Pcm, out: &mut [u8]) -> usize;

    /// Decodes up to one 20 ms frame (`payload` is at most
    /// [`Codec::frame_bytes`] long) into `pcm` and returns the samples
    /// written.
    fn decode(&mut self, payload: &[u8], pcm: &mut Pcm) -> usize;
}

impl<T: Codec + ?Sized> Codec for Box<T> {
    fn format(&self) -> u32 {
        (**self).format()
    }
    fn frame_bytes(&self) -> usize {
        (**self).frame_bytes()
    }
    fn session(&self) -> Box<dyn CodecSession> {
        (**self).session()
    }
}

/// Whether `c` may be installed: one 8 kHz audio bit other than μ-law, and a
/// frame size the node's buffers hold.
pub(crate) fn acceptable(c: &dyn Codec) -> bool {
    let f = c.format();
    f.count_ones() == 1
        && f & crate::format::AUDIO_MASK == f
        && f != crate::format::ULAW
        && crate::format::sample_rate(f) == Some(8000)
        && (1..=MAX_FRAME_BYTES).contains(&c.frame_bytes())
}

/// A leg's voice format and, for a plugin codec, its state.
pub(crate) struct Media {
    /// The negotiated format: [`crate::format::ULAW`] or a plugin's.
    pub(crate) format: u32,
    /// `None` for μ-law.
    session: Option<(usize, Box<dyn CodecSession>)>,
}

impl core::fmt::Debug for Media {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Media")
            .field("format", &self.format)
            .finish_non_exhaustive()
    }
}

impl Media {
    /// μ-law, the default.
    pub(crate) fn ulaw() -> Self {
        Media {
            format: crate::format::ULAW,
            session: None,
        }
    }

    /// A plugin codec, with fresh state.
    pub(crate) fn with(codec: &dyn Codec) -> Self {
        Media {
            format: codec.format(),
            session: Some((codec.frame_bytes(), codec.session())),
        }
    }

    /// Puts one voice payload with timestamp `ts` into `jitter` as μ-law
    /// (a payload longer than one frame is split into 20 ms frames).
    pub(crate) fn push_rx(
        &mut self,
        jitter: &mut crate::jitter::JitterBuffer,
        ts: u32,
        payload: &[u8],
    ) {
        let Some((frame_bytes, s)) = self.session.as_mut() else {
            jitter.push(ts, payload);
            return;
        };
        let mut t = ts;
        for chunk in payload.chunks((*frame_bytes).max(1)) {
            let mut pcm = [0i16; FRAME_SAMPLES];
            let n = s.decode(chunk, &mut pcm).min(FRAME_SAMPLES);
            let mut ulaw = [0u8; FRAME_SAMPLES];
            crate::ulaw::encode_slice(&pcm[..n], &mut ulaw[..n]);
            jitter.push(t, &ulaw[..n]);
            t = t.wrapping_add(20);
        }
    }

    /// Encodes one 20 ms frame of the mix for this leg; returns the bytes
    /// to send from `out`.
    pub(crate) fn encode_tx(&mut self, pcm: &Pcm, out: &mut [u8; MAX_FRAME_BYTES]) -> usize {
        match self.session.as_mut() {
            None => {
                crate::ulaw::encode_slice(pcm, &mut out[..FRAME_SAMPLES]);
                FRAME_SAMPLES
            }
            Some((frame_bytes, s)) => s.encode(pcm, &mut out[..*frame_bytes]).min(*frame_bytes),
        }
    }
}
