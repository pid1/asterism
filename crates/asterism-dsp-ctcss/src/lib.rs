//! # asterism-dsp-ctcss
//!
//! CTCSS (Continuous Tone-Coded Squelch System, "PL" or sub-audible tone)
//! for an Asterism radio port: an [`Encoder`] that adds a tone to the
//! transmit audio and a [`Decoder`] that detects one in the receive audio.
//! Both work on the node's audio frames ([`asterism_core::jitter::Pcm`]:
//! 160 samples, 20 ms at 8 kHz), one frame per call, sans-IO.
//!
//! `no_std`, no `unsafe`, no allocation and no floating point: the
//! ESP32-S2 has no FPU, so all arithmetic is integer (Q15 to Q30 fixed
//! point, 64-bit products). Filter coefficients were designed offline and
//! the tests check them, the sine table and the level tables against `f64`.
//!
//! ## Tones
//!
//! [`TONES_TENTHS`] is the 50-tone standard table, 67.0 to 254.1 Hz, in
//! tenths of a hertz; [`Tone`] names one entry. [`NON_EIA_TENTHS`] lists
//! the twelve that tone charts mark as later, non-EIA additions. 150.0 Hz
//! is left out (see [`NON_EIA_TENTHS`]).
//!
//! ## Encoder
//!
//! - The tone is generated digitally at 8 kHz: a 32-bit phase accumulator
//!   (frequency error under 0.001 Hz) driving a 1024-step sine table with
//!   linear interpolation (error under one least significant bit).
//! - Default level 18 dB below full-scale peak (peak 4125), configurable
//!   0 to 60 dB ([`EncoderConfig::level_db`]).
//! - The voice is high-passed first so the tone has its band to itself:
//!   8th-order Chebyshev type II, at least 40 dB down from DC to 256 Hz,
//!   −3 dB near 313 Hz, flat from 350 Hz.
//! - The oscillator never stops, so the tone is phase-continuous across
//!   frames and across PTT edges; at each edge it fades in or out over a
//!   raised cosine (10 ms by default, [`EncoderConfig::ramp_ms`]), so there
//!   is no click. Voice plus tone goes through the bridge's soft limiter
//!   ([`asterism_core::bridge::soft_limit`]).
//! - Cost: four biquads and one table lookup per sample.
//!
//! ## Decoder
//!
//! - Anti-alias low-pass (6th-order Chebyshev type I, 0.5 dB ripple to
//!   260 Hz, −51 dB at 500 Hz, over 75 dB down from 746 Hz) at 8 kHz, then
//!   one sample in 8 is kept: the detector runs at 1 kHz, 20 samples per
//!   frame. A DC blocker follows.
//! - Each frame, the Goertzel algorithm measures the configured tone and
//!   its two neighbours in the table (mirrored at the ends of the table)
//!   over the last 250 ms ([`DecoderConfig::window_ms`], 200 to 250 ms),
//!   and the configured tone again over each quarter of that window.
//! - The window passes when the tone is (a) at least 3 dB stronger than
//!   each neighbour ([`DecoderConfig::margin_db`]), (b) no more than 40 dB
//!   below full scale ([`DecoderConfig::floor_db`]), (c) at least 25 % of
//!   all the energy left in the detector's band
//!   ([`DecoderConfig::min_share_pct`]), which rejects noise, and (d)
//!   steady: within 3 dB of its average in the newer half of the window
//!   and present in the older half, which rejects the moving pitch of
//!   speech.
//! - Hysteresis: "present" after two passing frames in a row
//!   ([`DecoderConfig::open_frames`]). Once present, the tone only has to
//!   stay at least as strong as its neighbours, above a floor 6 dB lower,
//!   at half the share and within 6 dB in the newest quarter; "absent"
//!   comes after two frames failing that ([`DecoderConfig::close_frames`]).
//! - Latency with the defaults, measured by the tests: every standard tone
//!   is reported present 240 ms after it starts (inside the 250 ms window)
//!   and absent 80 to 100 ms after it stops, into silence or into
//!   receiver noise. With a 200 ms window the closest pairs need up to
//!   240 ms.
//! - Sensitivity, from the tests: a tone 0.3 % off frequency is detected;
//!   a tone at −30 dBFS holds without a dropout under white noise of
//!   2.8 times its RMS over the full 4 kHz band.
//! - Limits: the decoder needs the sub-audible band, so feed it flat or
//!   de-emphasised discriminator audio, not speaker audio that the radio
//!   has high-passed. Speech that holds a steady pitch on a tone frequency
//!   for a quarter second is, to any decoder, that tone: on speech as
//!   other radios transmit it (their own voice high-pass, modelled in the
//!   tests as 24 dB per octave below 300 Hz) the tests see no false
//!   detection, but on unfiltered microphone audio long steady vowels can
//!   open it. Gate it with the radio's COS so it only ever listens to a
//!   carrier.
//! - Cost: three biquads per 8 kHz sample, then four passes of the
//!   Goertzel recurrence over the 250-sample window per frame.
//!
//! ## Using it in a radio port
//!
//! The port picks one of three receive modes ([`RxTone`]) and one of three
//! transmit modes ([`TxTone`]), typically from its settings:
//!
//! - receive [`RxTone::Off`]: carrier squelch, the radio's COS alone keys
//!   the node; [`RxTone::Radio`]: the radio does tone squelch itself and
//!   its COS (or tone-detect line) already means "carrier and tone";
//!   [`RxTone::Decode`]: the node decodes the tone. In that mode the port
//!   feeds every received frame (flat audio, before any voice filtering)
//!   to [`Decoder::process`] and keys the node only while the radio's COS
//!   is up and [`Detection::present`] is true. The decoder needs flat or
//!   de-emphasised discriminator audio that still carries the sub-audible
//!   band; a radio whose speaker audio is high-passed cannot be decoded.
//! - transmit [`TxTone::Off`] or [`TxTone::Radio`] (the radio adds the
//!   tone): the audio goes out as it is. [`TxTone::Encode`]: every frame
//!   sent to the radio goes through [`Encoder::process`] with `keyed`
//!   true while the node transmits; after the node unkeys, the port keeps
//!   PTT up and calls with `keyed = false` until [`Encoder::tone_active`]
//!   is false (one frame with the default 10 ms ramp), then drops PTT.
//!
//! Not done here (later work): reverse tone burst and tail elimination,
//! and DCS.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod decoder;
mod encoder;
mod fixed;
mod tones;

pub use decoder::{
    Decoder, DecoderConfig, Detection, Measurement, DECIMATION, DEFAULT_CLOSE_FRAMES,
    DEFAULT_FLOOR_DB, DEFAULT_MARGIN_DB, DEFAULT_MIN_SHARE_PCT, DEFAULT_OPEN_FRAMES, DETECTOR_RATE,
    MAX_WINDOW_MS, MIN_WINDOW_MS,
};
pub use encoder::{Encoder, EncoderConfig, DEFAULT_LEVEL_DB, DEFAULT_RAMP_MS, MAX_RAMP_MS};
pub use tones::{Tone, NON_EIA_TENTHS, TONES_TENTHS};

/// Audio sample rate, Hz (the node's 8 kHz signed linear audio).
pub const SAMPLE_RATE: u32 = 8000;

/// How the receive side squelches on tone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RxTone {
    /// Carrier squelch only: no tone required.
    Off,
    /// The radio decodes the tone itself (its own tone squelch); its COS
    /// line already means "carrier and tone". No decoder runs.
    Radio,
    /// The node decodes the tone with a [`Decoder`].
    Decode(DecoderConfig),
}

impl RxTone {
    /// A decoder if this mode needs one.
    pub fn decoder(&self) -> Option<Decoder> {
        match self {
            RxTone::Decode(c) => Some(Decoder::new(*c)),
            RxTone::Off | RxTone::Radio => None,
        }
    }
}

/// How the transmit side sends a tone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxTone {
    /// No tone.
    Off,
    /// The radio adds the tone itself. No encoder runs.
    Radio,
    /// The node adds the tone with an [`Encoder`].
    Encode(EncoderConfig),
}

impl TxTone {
    /// An encoder if this mode needs one.
    pub fn encoder(&self) -> Option<Encoder> {
        match self {
            TxTone::Encode(c) => Some(Encoder::new(*c)),
            TxTone::Off | TxTone::Radio => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_build_what_they_need() {
        let t = Tone::from_tenths(1000).unwrap();
        assert!(RxTone::Off.decoder().is_none());
        assert!(RxTone::Radio.decoder().is_none());
        assert!(RxTone::Decode(DecoderConfig::new(t)).decoder().is_some());
        assert!(TxTone::Off.encoder().is_none());
        assert!(TxTone::Radio.encoder().is_none());
        assert!(TxTone::Encode(EncoderConfig::new(t)).encoder().is_some());
    }
}
