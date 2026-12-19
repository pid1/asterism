//! The CTCSS encoder: voice high-pass plus a digitally generated tone.

use asterism_core::bridge::soft_limit;
use asterism_core::jitter::Pcm;

use crate::fixed::{round_frac, sine, Cascade, Coefs, AMPLITUDE_FOR_DB, MAX_DB, SAMPLE_FRAC_BITS};
use crate::tones::Tone;
use crate::SAMPLE_RATE;

/// Default tone level: 18 dB below full-scale peak.
pub const DEFAULT_LEVEL_DB: u8 = 18;
/// Default ramp: the tone fades in and out over 10 ms at PTT edges.
pub const DEFAULT_RAMP_MS: u8 = 10;
/// Longest ramp [`EncoderConfig::ramp_ms`] accepts.
pub const MAX_RAMP_MS: u8 = 50;

/// The voice high-pass: an 8th-order Chebyshev type II filter at 8 kHz,
/// at least 40 dB down from DC to 256 Hz (the whole CTCSS band, 67.0 to
/// 254.1 Hz), −3 dB near 313 Hz, flat (under 0.3 dB) from 350 Hz up.
/// Four sections in Q28, each normalised to unity gain at 4 kHz; designed
/// by bilinear transform with prewarping.
pub(crate) const VOICE_HPF: [Coefs; 4] = [
    [
        259_898_475,
        -509_720_343,
        259_898_475,
        -507_066_825,
        254_015_012,
    ],
    [
        247_556_833,
        -488_196_693,
        247_556_833,
        -485_662_270,
        229_212_634,
    ],
    [
        238_787_630,
        -474_584_919,
        238_787_630,
        -472_130_784,
        211_593_940,
    ],
    [
        234_250_321,
        -468_137_919,
        234_250_321,
        -465_723_789,
        202_479_316,
    ],
];

/// Encoder settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderConfig {
    /// The tone to send.
    pub tone: Tone,
    /// Tone peak level in dB below full scale (0 to 60; default
    /// [`DEFAULT_LEVEL_DB`], 18 dB: a peak of 4125). Set it so the radio's
    /// tone deviation is right (typically 0.5 to 0.75 kHz on a 5 kHz
    /// channel, 10 to 15 % of peak deviation) for the radio's audio input
    /// level.
    pub level_db: u8,
    /// Fade-in and fade-out time at PTT edges in ms (1 to 50; default
    /// [`DEFAULT_RAMP_MS`]). The fade is a raised cosine.
    pub ramp_ms: u8,
}

impl EncoderConfig {
    /// `tone` at the default level and ramp.
    pub const fn new(tone: Tone) -> Self {
        Self {
            tone,
            level_db: DEFAULT_LEVEL_DB,
            ramp_ms: DEFAULT_RAMP_MS,
        }
    }
}

/// Generates a CTCSS tone and mixes it with high-passed voice, one 20 ms
/// frame at a time.
///
/// Call [`Encoder::process`] once per frame for as long as the radio port
/// runs, keyed or not: the oscillator, the fade and the high-pass all carry
/// their state from frame to frame, so the output is continuous across
/// frames and across PTT edges. When the port stops transmitting, keep the
/// PTT up and keep calling with `keyed = false` until
/// [`Encoder::tone_active`] is false, so the fade-out is sent.
#[derive(Debug, Clone)]
pub struct Encoder {
    config: EncoderConfig,
    phase: u32,
    increment: u32,
    amplitude: i32,
    ramp_len: u32,
    ramp_pos: u32,
    /// A quarter cycle of phase (2^30) divided by `ramp_len`.
    ramp_step: u32,
    hpf: Cascade<4>,
}

impl Encoder {
    /// A new encoder, unkeyed (tone faded out). Out-of-range settings are
    /// clamped.
    pub fn new(config: EncoderConfig) -> Self {
        let level_db = usize::from(config.level_db).min(MAX_DB);
        let ramp_ms = config.ramp_ms.clamp(1, MAX_RAMP_MS);
        let config = EncoderConfig {
            level_db: level_db as u8,
            ramp_ms,
            ..config
        };
        let ramp_len = u32::from(ramp_ms) * SAMPLE_RATE / 1000;
        Self {
            config,
            phase: 0,
            increment: phase_increment(config.tone.tenths()),
            amplitude: AMPLITUDE_FOR_DB[level_db],
            ramp_len,
            ramp_pos: 0,
            ramp_step: (1 << 30) / ramp_len,
            hpf: Cascade::new(&VOICE_HPF),
        }
    }

    /// The settings in use (after clamping).
    pub fn config(&self) -> EncoderConfig {
        self.config
    }

    /// The tone's peak amplitude when fully faded in.
    pub fn amplitude(&self) -> i16 {
        self.amplitude as i16
    }

    /// True while any tone is in the output: keyed, or still fading out.
    pub fn tone_active(&self) -> bool {
        self.ramp_pos > 0
    }

    /// One frame: `voice` (the audio to transmit, 8 kHz) through the
    /// high-pass, plus the tone while `keyed` (faded in at the key-up, out
    /// at the unkey), into `out`. The sum passes through the bridge's soft
    /// limiter, so it never wraps.
    pub fn process(&mut self, keyed: bool, voice: &Pcm, out: &mut Pcm) {
        for (o, &v) in out.iter_mut().zip(voice.iter()) {
            if keyed {
                self.ramp_pos = (self.ramp_pos + 1).min(self.ramp_len);
            } else {
                self.ramp_pos = self.ramp_pos.saturating_sub(1);
            }
            let filtered = round_frac(self.hpf.step(i32::from(v) << SAMPLE_FRAC_BITS));
            let mut tone = 0;
            if self.ramp_pos > 0 {
                let s = sine(self.phase) * self.amplitude;
                let g = self.gain_q15();
                // |s| < 2^30; scale to Q15 then apply the fade.
                tone = ((((s + (1 << 14)) >> 15) * g) + (1 << 14)) >> 15;
            }
            self.phase = self.phase.wrapping_add(self.increment);
            *o = soft_limit(filtered + tone);
        }
    }

    /// The fade gain in Q15: `sin²(π/2 · pos/len)`.
    fn gain_q15(&self) -> i32 {
        if self.ramp_pos >= self.ramp_len {
            return 1 << 15;
        }
        // A quarter cycle is 2^30 of phase; pos < len, so p < 2^30.
        let s = sine(self.ramp_pos * self.ramp_step); // 0..=32767
        (s * s + (1 << 14)) >> 15
    }
}

/// Phase step per 8 kHz sample for `tenths` tenths of a hertz:
/// `round(tenths / 80000 × 2^32)`.
pub(crate) const fn phase_increment(tenths: u16) -> u32 {
    let rate_tenths = SAMPLE_RATE as u64 * 10;
    ((((tenths as u64) << 32) + rate_tenths / 2) / rate_tenths) as u32
}
