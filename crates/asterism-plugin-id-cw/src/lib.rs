//! # asterism-plugin-id-cw: station identification in CW
//!
//! A transmitting station identifies with its callsign (in the US, 47 CFR
//! §97.119: at least every ten minutes during a communication and at its
//! end). This crate is the sound of that identification for a radio port
//! (issue #36): the callsign in Morse code at [`WPM`] words per minute on
//! [`FREQ_HZ`], at a fixed peak level ([`ID_LEVEL`], −20 dBFS) below voice,
//! so an ID sent over someone talking does not drown them out. When to
//! identify is decided by `asterism-radio`.
//!
//! The Morse table, the PARIS element timing (one unit is 60 ms at 20 WPM)
//! and the sine table are those of the announcement CW
//! (`asterism-plugin-announce`); this crate streams them instead of
//! building a segment list, so it allocates nothing: a [`CwId`] holds the
//! callsign's elements in a fixed array and writes one 20 ms frame of
//! linear PCM at a time. Every element rises and falls over 5 ms
//! ([`synth::RAMP`]) so keying makes no clicks. `no_std`, no `unsafe`, no
//! floating point.
//!
//! Callsigns are letters, digits and `/` ([`valid_callsign`]); anything
//! else is refused rather than skipped, so an ID never goes out incomplete.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

use asterism_core::jitter::{Pcm, FRAME_SAMPLES};
use asterism_plugin_announce::{cw, synth};

/// Words per minute (PARIS).
pub const WPM: u32 = cw::WPM;
/// Tone frequency.
pub const FREQ_HZ: u32 = cw::FREQ_HZ;
/// Peak level of the ID tone: −20 dBFS (32 767 × 10^(−20/20)), 8 dB below
/// the announcement tones and below speech at a normal level.
pub const ID_LEVEL: i32 = 3_277;
/// Longest callsign accepted, `/` and suffixes included.
pub const MAX_CALLSIGN: usize = 16;
/// Silence before the first element and after the last, in units (120 ms
/// at 20 WPM): time for the transmitter to come up when the ID keys it.
pub const LEAD_UNITS: u8 = 2;

/// Segments: every element and the gap after it, plus lead and tail.
const MAX_SEGS: usize = MAX_CALLSIGN * 6 * 2 + 4;
/// Segment encoding: the top bit set for a tone, the rest its length in units.
const TONE: u8 = 0x80;

/// True for a callsign this crate can send: 3 to [`MAX_CALLSIGN`]
/// characters of letters, digits and `/`, with at least one letter and one
/// digit, not starting or ending with `/`.
pub fn valid_callsign(s: &str) -> bool {
    let b = s.as_bytes();
    (3..=MAX_CALLSIGN).contains(&b.len())
        && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'/')
        && b.iter().any(u8::is_ascii_alphabetic)
        && b.iter().any(u8::is_ascii_digit)
        && b[0] != b'/'
        && b[b.len() - 1] != b'/'
}

/// The callsign in CW, streamed 20 ms at a time.
#[derive(Debug, Clone)]
pub struct CwId {
    segs: [u8; MAX_SEGS],
    n: usize,
    unit: u32,
    step: u32,
    level: i32,
    // Playback.
    idx: usize,
    pos: u32,
    phase: u32,
}

impl CwId {
    /// The ID for `callsign` at [`WPM`], [`FREQ_HZ`] and [`ID_LEVEL`], or
    /// `None` if it is not a [`valid_callsign`].
    pub fn new(callsign: &str) -> Option<CwId> {
        CwId::with(callsign, WPM, FREQ_HZ, ID_LEVEL)
    }

    /// Like [`CwId::new`] with another speed (5 to 40 WPM), frequency
    /// (300 to 3 000 Hz) and peak level (1 to 32 767).
    pub fn with(callsign: &str, wpm: u32, freq_hz: u32, level: i32) -> Option<CwId> {
        if !valid_callsign(callsign)
            || !(5..=40).contains(&wpm)
            || !(300..=3_000).contains(&freq_hz)
            || !(1..=32_767).contains(&level)
        {
            return None;
        }
        let mut segs = [0u8; MAX_SEGS];
        let mut n = 0;
        let mut push = |s: u8| {
            // Bounded by MAX_SEGS: at most 5 elements per character, each
            // with one gap after it, plus lead and tail.
            if let Some(slot) = segs.get_mut(n) {
                *slot = s;
                n += 1;
            }
        };
        push(LEAD_UNITS);
        for (i, c) in callsign.chars().enumerate() {
            let code = cw::morse(c)?;
            if i > 0 {
                push(3); // gap between characters
            }
            for (j, e) in code.chars().enumerate() {
                if j > 0 {
                    push(1); // gap inside a character
                }
                push(TONE | if e == '-' { 3 } else { 1 });
            }
        }
        push(LEAD_UNITS);
        Some(CwId {
            segs,
            n,
            unit: synth::SAMPLE_RATE * 1_200 / 1_000 / wpm,
            step: synth::phase_step(freq_hz),
            level,
            idx: 0,
            pos: 0,
            phase: 0,
        })
    }

    /// One unit (a dot) in samples: 480 at 20 WPM.
    pub fn unit_samples(&self) -> u32 {
        self.unit
    }

    /// Length of the whole ID, lead and tail included, in samples.
    pub fn total_samples(&self) -> u32 {
        self.segs[..self.n]
            .iter()
            .map(|s| u32::from(s & !TONE) * self.unit)
            .sum()
    }

    /// Starts again from the beginning.
    pub fn rewind(&mut self) {
        self.idx = 0;
        self.pos = 0;
        self.phase = 0;
    }

    /// True once every sample has been written.
    pub fn is_done(&self) -> bool {
        self.idx >= self.n
    }

    fn next_sample(&mut self) -> Option<i16> {
        loop {
            let seg = *self.segs[..self.n].get(self.idx)?;
            let len = u32::from(seg & !TONE) * self.unit;
            if self.pos >= len {
                self.idx += 1;
                self.pos = 0;
                self.phase = 0;
                continue;
            }
            let pos = self.pos;
            self.pos += 1;
            let s = if seg & TONE == 0 {
                0
            } else {
                let edge = (pos + 1).min(len - pos).min(synth::RAMP) as i32;
                let s = synth::sine(self.phase) * self.level / 32_767 * edge / synth::RAMP as i32;
                self.phase = self.phase.wrapping_add(self.step);
                s as i16
            };
            if self.pos >= len {
                // Step past a finished segment now, so `is_done` is true
                // right after the last sample.
                self.idx += 1;
                self.pos = 0;
                self.phase = 0;
            }
            return Some(s);
        }
    }

    /// Writes the next 20 ms into `out` (silence after the end). Returns
    /// false, leaving `out` alone, when the ID was already finished.
    pub fn fill(&mut self, out: &mut Pcm) -> bool {
        if self.is_done() {
            return false;
        }
        for o in out.iter_mut() {
            *o = self.next_sample().unwrap_or(0);
        }
        true
    }

    /// Frames ([`FRAME_SAMPLES`] each) the whole ID takes, rounded up.
    pub fn frames(&self) -> u32 {
        self.total_samples().div_ceil(FRAME_SAMPLES as u32)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    fn render(id: &mut CwId) -> Vec<i16> {
        let mut out = Vec::new();
        let mut f = [0i16; FRAME_SAMPLES];
        while id.fill(&mut f) {
            out.extend_from_slice(&f);
        }
        out
    }

    /// Runs of non-silent audio as (start, length).
    fn bursts(x: &[i16]) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut start = None;
        // Inside a tone a zero sample has a non-zero neighbour.
        let on = |i: usize| {
            x[i.saturating_sub(2)..(i + 3).min(x.len())]
                .iter()
                .any(|&v| v != 0)
        };
        for i in 0..x.len() {
            match (start, on(i)) {
                (None, true) => start = Some(i),
                (Some(s), false) => {
                    out.push((s, i - s));
                    start = None;
                }
                _ => {}
            }
        }
        if let Some(s) = start {
            out.push((s, x.len() - s));
        }
        out
    }

    /// Decodes on/off timing back to text (units from the shortest burst).
    fn decode(x: &[i16]) -> std::string::String {
        let b = bursts(x);
        let unit = b.iter().map(|&(_, l)| l).min().unwrap() as f64;
        let mut text = std::string::String::new();
        let mut code = std::string::String::new();
        let table: Vec<(char, &str)> = ('A'..='Z')
            .chain('0'..='9')
            .chain(['/'])
            .map(|c| (c, cw::morse(c).unwrap()))
            .collect();
        let flush = |code: &mut std::string::String, text: &mut std::string::String| {
            let c = table.iter().find(|(_, m)| *m == code.as_str()).unwrap().0;
            text.push(c);
            code.clear();
        };
        for (i, &(s, l)) in b.iter().enumerate() {
            if i > 0 {
                let gap = (s - (b[i - 1].0 + b[i - 1].1)) as f64 / unit;
                if gap > 2.0 {
                    flush(&mut code, &mut text);
                }
            }
            code.push(if l as f64 / unit > 2.0 { '-' } else { '.' });
        }
        flush(&mut code, &mut text);
        text
    }

    #[test]
    fn callsigns() {
        for ok in ["N0CALL", "W1AW", "KA1XYZ/R", "VE3ABC/M", "N0CALL/QRP"] {
            assert!(valid_callsign(ok), "{ok}");
            assert!(CwId::new(ok).is_some());
        }
        for bad in [
            "",
            "N0",
            "NOCALL",
            "123",
            "N0 CALL",
            "/N0CALL",
            "N0CALL/",
            "N0-CALL",
            "N0CALL#",
            "N0CALLN0CALLN0CAL",
        ] {
            assert!(!valid_callsign(bad), "{bad}");
            assert!(CwId::new(bad).is_none(), "{bad}");
        }
        assert!(CwId::with("N0CALL", 4, 800, ID_LEVEL).is_none());
        assert!(CwId::with("N0CALL", 20, 100, ID_LEVEL).is_none());
        assert!(CwId::with("N0CALL", 20, 800, 0).is_none());
    }

    #[test]
    fn sends_the_callsign_at_20_wpm_800_hz_and_id_level() {
        let mut id = CwId::new("N0CALL/R").unwrap();
        assert_eq!(id.unit_samples(), 480);
        let x = render(&mut id);
        assert!(id.is_done());
        assert_eq!(x.len() as u32, id.frames() * FRAME_SAMPLES as u32);
        assert_eq!(decode(&x), "N0CALL/R");
        // Lead-in: nothing in the first 120 ms.
        assert!(x[..960].iter().all(|&v| v == 0));
        // Every dot is one unit (within the ramps' edge samples).
        let b = bursts(&x);
        assert!(
            b.iter()
                .all(|&(_, l)| l.abs_diff(480) <= 4 || l.abs_diff(1440) <= 4),
            "{b:?}"
        );
        // 800 Hz from zero crossings in the first dash ("N" is dash dot).
        let (s, l) = b[0];
        let ups = (s + 1..s + l)
            .filter(|&i| x[i - 1] < 0 && x[i] >= 0)
            .count();
        let hz = ups as f64 * 8000.0 / l as f64;
        assert!((hz - 800.0).abs() < 10.0, "{hz}");
        // Peak at most ID_LEVEL, and close to it.
        let peak = x.iter().map(|v| i32::from(*v).abs()).max().unwrap();
        assert!(peak <= ID_LEVEL && peak > ID_LEVEL * 95 / 100, "{peak}");
        // Rewind plays it again identically.
        id.rewind();
        assert_eq!(render(&mut id), x);
        let mut f = [7i16; FRAME_SAMPLES];
        assert!(!id.fill(&mut f));
        assert_eq!(f, [7i16; FRAME_SAMPLES]);
    }

    #[test]
    fn length_is_paris_timing() {
        // "W1AW": W .-- (1+1+3+1+3 = 9), 1 .---- (17), A .- (5), W (9); three
        // character gaps (9); plus 2 + 2 units of lead and tail.
        let id = CwId::new("W1AW").unwrap();
        assert_eq!(id.total_samples(), (9 + 17 + 5 + 9 + 9 + 4) * 480);
        // The longest callsign fits the segment table.
        let long = CwId::new("N000000000000000").unwrap();
        assert_eq!(long.total_samples(), (5 + 15 * 19 + 15 * 3 + 4) * 480);
    }
}
