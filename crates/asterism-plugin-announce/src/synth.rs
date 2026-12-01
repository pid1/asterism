//! Tone generator: sine tones at 8 kHz from a quarter-wave table (no
//! floating point), and the three tone shapes used when there is no phrase
//! bank.

use alloc::vec::Vec;

use crate::render::Seg;

/// Sample rate of everything this crate produces.
pub const SAMPLE_RATE: u32 = 8_000;
/// Peak level of tones and CW: 12 dB below full scale (32 767 x 10^(-12/20)).
pub const LEVEL: i32 = 8_231;
/// Rise and fall of every tone, in samples (5 ms), so keying makes no
/// clicks.
pub const RAMP: u32 = 40;

/// sin(i π / 128) x 32 767 for i in 0..=64: a quarter wave.
const QUARTER: [i16; 65] = [
    0, 804, 1608, 2410, 3212, 4011, 4808, 5602, 6393, 7179, 7962, 8739, 9512, 10278, 11039, 11793,
    12539, 13279, 14010, 14732, 15446, 16151, 16846, 17530, 18204, 18868, 19519, 20159, 20787,
    21403, 22005, 22594, 23170, 23731, 24279, 24811, 25329, 25832, 26319, 26790, 27245, 27683,
    28105, 28510, 28898, 29268, 29621, 29956, 30273, 30571, 30852, 31113, 31356, 31580, 31785,
    31971, 32137, 32285, 32412, 32521, 32609, 32678, 32728, 32757, 32767,
];

/// The sine table over a whole cycle of 256 steps.
fn table(i: usize) -> i32 {
    let i = i & 255;
    i32::from(match i >> 6 {
        0 => QUARTER[i],
        1 => QUARTER[128 - i],
        2 => -QUARTER[i - 128],
        _ => -QUARTER[256 - i],
    })
}

/// sin(2π phase / 2^32) x 32 767, linearly interpolated.
pub fn sine(phase: u32) -> i32 {
    let i = (phase >> 24) as usize;
    let frac = ((phase >> 16) & 0xFF) as i32;
    let (a, b) = (table(i), table(i + 1));
    a + (((b - a) * frac) >> 8)
}

/// Phase step per sample for `freq_hz`.
pub fn phase_step(freq_hz: u32) -> u32 {
    ((u64::from(freq_hz) << 32) / u64::from(SAMPLE_RATE)) as u32
}

/// Samples in `ms` milliseconds.
pub fn samples(ms: u32) -> u32 {
    ms * (SAMPLE_RATE / 1000)
}

/// Sample `pos` of a tone `len` samples long at phase `phase`: the sine at
/// [`LEVEL`] with a linear [`RAMP`] at each end.
pub(crate) fn tone_sample(phase: u32, pos: u32, len: u32) -> i16 {
    let edge = (pos + 1).min(len.saturating_sub(pos)).min(RAMP) as i32;
    let s = sine(phase) * LEVEL / 32_767 * edge / RAMP as i32;
    s as i16
}

pub(crate) fn push_tone(segs: &mut Vec<Seg>, freq_hz: u32, ms: u32) {
    segs.push(Seg::Tone {
        step: phase_step(freq_hz),
        len: samples(ms),
    });
}

pub(crate) fn push_silence(segs: &mut Vec<Seg>, ms: u32) {
    push_silence_samples(segs, samples(ms));
}

pub(crate) fn push_silence_samples(segs: &mut Vec<Seg>, len: u32) {
    if len == 0 {
        return;
    }
    if let Some(Seg::Silence { len: l }) = segs.last_mut() {
        *l += len;
    } else {
        segs.push(Seg::Silence { len });
    }
}

/// One note of a tone shape: a frequency (0 for a rest) and a duration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Note {
    /// Hz; 0 is a rest.
    pub freq_hz: u32,
    /// Milliseconds.
    pub ms: u32,
}

const fn n(freq_hz: u32, ms: u32) -> Note {
    Note { freq_hz, ms }
}

/// The fallback tones for link changes: three shapes that sound different
/// even without the CW node number that follows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToneShape {
    /// Rising: 660 Hz then 880 Hz.
    Connected,
    /// Falling: 880 Hz then 660 Hz.
    Disconnected,
    /// Three short low beeps at 400 Hz.
    Failed,
}

impl ToneShape {
    /// The notes, in order.
    pub fn notes(self) -> &'static [Note] {
        const CONNECTED: [Note; 3] = [n(660, 150), n(0, 50), n(880, 150)];
        const DISCONNECTED: [Note; 3] = [n(880, 150), n(0, 50), n(660, 150)];
        const FAILED: [Note; 5] = [n(400, 100), n(0, 80), n(400, 100), n(0, 80), n(400, 100)];
        match self {
            ToneShape::Connected => &CONNECTED,
            ToneShape::Disconnected => &DISCONNECTED,
            ToneShape::Failed => &FAILED,
        }
    }
}

pub(crate) fn push_shape(segs: &mut Vec<Seg>, shape: ToneShape) {
    for note in shape.notes() {
        if note.freq_hz == 0 {
            push_silence(segs, note.ms);
        } else {
            push_tone(segs, note.freq_hz, note.ms);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::render::{Player, Sample};
    use alloc::vec;

    /// Renders segments to linear PCM.
    pub(crate) fn pcm(segs: Vec<Seg>) -> Vec<i16> {
        let mut p = Player::default();
        p.set(segs);
        let mut out = Vec::new();
        while let Some(s) = p.next(&[]) {
            out.push(match s {
                Sample::Pcm(x) => x,
                Sample::Ulaw(b) => asterism_core::ulaw::decode(b),
            });
        }
        out
    }

    /// Level of a sine in dB relative to a full-scale sine, from its RMS
    /// (the sampled peak of 800 Hz at 8 kHz misses the true peak).
    pub(crate) fn level_db(x: &[i16]) -> f64 {
        let ms = x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len() as f64;
        20.0 * (ms.sqrt() * core::f64::consts::SQRT_2 / 32_767.0).log10()
    }

    /// Frequency from upward zero crossings over `x`.
    pub(crate) fn freq(x: &[i16]) -> f64 {
        let ups: Vec<usize> = (1..x.len())
            .filter(|&i| x[i - 1] < 0 && x[i] >= 0)
            .collect();
        let (first, last) = (ups[0], ups[ups.len() - 1]);
        (ups.len() - 1) as f64 * f64::from(SAMPLE_RATE) / (last - first) as f64
    }

    /// Runs of non-zero samples as (start, length).
    pub(crate) fn bursts(x: &[i16]) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut start = None;
        // A tone crosses zero, so treat any sample within 3 of a non-silent
        // neighbour as part of the burst: silence is exactly 0 here.
        let on = |i: usize| {
            x[i.saturating_sub(2)..(i + 3).min(x.len())]
                .iter()
                .any(|v| *v != 0)
        };
        for i in 0..x.len() {
            match (on(i), start) {
                (true, None) => start = Some(i),
                (false, Some(s)) => {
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

    #[test]
    fn sine_table_is_accurate() {
        for k in 0..4096u32 {
            let phase = k << 20;
            let want =
                (f64::from(phase) / 4_294_967_296.0 * core::f64::consts::TAU).sin() * 32_767.0;
            let got = f64::from(sine(phase));
            assert!((got - want).abs() < 40.0, "phase {phase}: {got} vs {want}");
        }
    }

    #[test]
    fn tone_frequency_level_and_length() {
        for f in [400, 660, 800, 880, 1_000] {
            let mut segs = vec![];
            push_tone(&mut segs, f, 500);
            let x = pcm(segs);
            assert_eq!(x.len(), 4_000);
            assert!(
                (freq(&x) - f64::from(f)).abs() < 1.0,
                "{f} Hz: {}",
                freq(&x)
            );
            // -12 dBFS within 0.1 dB.
            let db = level_db(&x[RAMP as usize..x.len() - RAMP as usize]);
            assert!((db + 12.0).abs() < 0.1, "{f} Hz at {db} dBFS");
            // Ramps: the first and last samples are quiet.
            assert!(i32::from(x[0]).abs() < LEVEL / 20);
            assert!(i32::from(x[x.len() - 1]).abs() < LEVEL / 20);
        }
    }

    #[test]
    fn shapes_are_distinct() {
        let notes = |s: ToneShape| -> Vec<(u32, usize)> {
            let mut segs = vec![];
            push_shape(&mut segs, s);
            let x = pcm(segs);
            bursts(&x)
                .into_iter()
                .map(|(start, len)| (freq(&x[start..start + len]).round() as u32, len))
                .collect()
        };
        let c = notes(ToneShape::Connected);
        let d = notes(ToneShape::Disconnected);
        let f = notes(ToneShape::Failed);
        let near = |a: u32, b: u32| a.abs_diff(b) <= 3;
        assert_eq!(c.len(), 2);
        assert!(near(c[0].0, 660) && near(c[1].0, 880), "{c:?}");
        assert_eq!(d.len(), 2);
        assert!(near(d[0].0, 880) && near(d[1].0, 660), "{d:?}");
        assert_eq!(f.len(), 3);
        assert!(f.iter().all(|(hz, _)| near(*hz, 400)), "{f:?}");
        // Durations within the ramp: 150 ms notes, 100 ms beeps.
        assert!(c.iter().all(|(_, len)| len.abs_diff(1_200) <= 6), "{c:?}");
        assert!(f.iter().all(|(_, len)| len.abs_diff(800) <= 6), "{f:?}");
    }
}
