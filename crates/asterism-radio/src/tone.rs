//! The timeout tone: a falling three-note "bonk" the transmitter sends when
//! it comes back after a time-out, so the channel hears why it went quiet.

use asterism_core::jitter::Pcm;
use asterism_plugin_announce::synth;

/// Peak level of the timeout tone: the station ID's level (−20 dBFS).
pub const TONE_LEVEL: i32 = asterism_plugin_id_cw::ID_LEVEL;

/// (frequency in Hz, 0 for silence; duration in ms). Starts with 120 ms of
/// silence for the transmitter to come up.
pub const TIMEOUT_NOTES: [(u32, u32); 6] = [
    (0, 120),
    (600, 200),
    (0, 80),
    (450, 200),
    (0, 80),
    (300, 400),
];

/// Plays [`TIMEOUT_NOTES`] 20 ms at a time.
#[derive(Debug, Clone, Default)]
pub struct TimeoutTone {
    note: usize,
    pos: u32,
    phase: u32,
}

impl TimeoutTone {
    /// Total length in samples.
    pub fn total_samples() -> u32 {
        TIMEOUT_NOTES
            .iter()
            .map(|&(_, ms)| synth::samples(ms))
            .sum()
    }

    /// True once every note has played.
    pub fn is_done(&self) -> bool {
        self.note >= TIMEOUT_NOTES.len()
    }

    /// Writes the next 20 ms (silence after the end). False when already
    /// finished.
    pub fn fill(&mut self, out: &mut Pcm) -> bool {
        if self.is_done() {
            return false;
        }
        for o in out.iter_mut() {
            *o = 0;
            let Some(&(hz, ms)) = TIMEOUT_NOTES.get(self.note) else {
                continue;
            };
            let len = synth::samples(ms);
            if hz != 0 {
                let edge = (self.pos + 1).min(len - self.pos).min(synth::RAMP) as i32;
                *o = (synth::sine(self.phase) * TONE_LEVEL / 32_767 * edge / synth::RAMP as i32)
                    as i16;
                self.phase = self.phase.wrapping_add(synth::phase_step(hz));
            }
            self.pos += 1;
            if self.pos >= len {
                self.note += 1;
                self.pos = 0;
                self.phase = 0;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use asterism_core::jitter::FRAME_SAMPLES;

    #[test]
    fn plays_once_below_the_id_level() {
        let mut t = TimeoutTone::default();
        let mut f = [0i16; FRAME_SAMPLES];
        let mut frames = 0u32;
        let mut peak = 0i32;
        while t.fill(&mut f) {
            frames += 1;
            peak = peak.max(f.iter().map(|v| i32::from(*v).abs()).max().unwrap_or(0));
        }
        assert_eq!(
            frames,
            TimeoutTone::total_samples().div_ceil(FRAME_SAMPLES as u32)
        );
        assert!(peak <= TONE_LEVEL && peak > TONE_LEVEL / 2, "{peak}");
        assert!(!t.fill(&mut f));
    }
}
