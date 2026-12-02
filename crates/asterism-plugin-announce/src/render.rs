//! Turns a list of segments (clips from the bank, tones, silence) into
//! 20 ms μ-law frames. Allocation happens only when the list is built;
//! filling frames allocates nothing.

use alloc::vec::Vec;

use asterism_core::jitter::FRAME_SAMPLES;
use asterism_core::ulaw;

use crate::synth;

/// One piece of an announcement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Seg {
    /// `len` μ-law bytes from the bank buffer at `start`, played verbatim.
    Clip { start: usize, len: usize },
    /// A sine tone (phase step per sample) of `len` samples, with
    /// [`synth::RAMP`]-sample ramps at both ends.
    Tone { step: u32, len: u32 },
    /// `len` samples of silence.
    Silence { len: u32 },
}

impl Seg {
    fn len(&self) -> usize {
        match *self {
            Seg::Clip { len, .. } => len,
            Seg::Tone { len, .. } | Seg::Silence { len } => len as usize,
        }
    }
}

/// One output sample: a μ-law byte from a clip, or linear PCM from the
/// generators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sample {
    Ulaw(u8),
    Pcm(i16),
}

/// Plays a segment list.
#[derive(Debug, Default, Clone)]
pub(crate) struct Player {
    segs: Vec<Seg>,
    idx: usize,
    pos: usize,
    phase: u32,
}

impl Player {
    /// Empties the list (keeping its capacity) and rewinds.
    pub(crate) fn clear(&mut self) {
        self.segs.clear();
        self.idx = 0;
        self.pos = 0;
        self.phase = 0;
    }

    /// The list, to append segments to.
    pub(crate) fn segs_mut(&mut self) -> &mut Vec<Seg> {
        &mut self.segs
    }

    /// Replaces the list and rewinds.
    pub(crate) fn set(&mut self, segs: Vec<Seg>) {
        self.clear();
        self.segs = segs;
    }

    /// Samples in the whole list.
    pub(crate) fn total_samples(&self) -> usize {
        self.segs.iter().map(Seg::len).sum()
    }

    /// The next sample, or `None` at the end. `clips` is the bank buffer
    /// that [`Seg::Clip`] offsets refer to.
    pub(crate) fn next(&mut self, clips: &[u8]) -> Option<Sample> {
        loop {
            let seg = *self.segs.get(self.idx)?;
            if self.pos >= seg.len() {
                self.idx += 1;
                self.pos = 0;
                self.phase = 0;
                continue;
            }
            let pos = self.pos;
            self.pos += 1;
            return Some(match seg {
                Seg::Clip { start, .. } => {
                    Sample::Ulaw(clips.get(start + pos).copied().unwrap_or(0xFF))
                }
                Seg::Silence { .. } => Sample::Pcm(0),
                Seg::Tone { step, len } => {
                    let s = synth::tone_sample(self.phase, pos as u32, len);
                    self.phase = self.phase.wrapping_add(step);
                    Sample::Pcm(s)
                }
            });
        }
    }

    /// Writes the next frame (padded with silence at the end). Returns false,
    /// leaving `out` alone, when nothing was left.
    pub(crate) fn fill(&mut self, clips: &[u8], out: &mut [u8; FRAME_SAMPLES]) -> bool {
        if self.idx >= self.segs.len() {
            return false;
        }
        let mut any = false;
        for o in out.iter_mut() {
            *o = match self.next(clips) {
                Some(Sample::Ulaw(b)) => {
                    any = true;
                    b
                }
                Some(Sample::Pcm(s)) => {
                    any = true;
                    ulaw::encode(s)
                }
                None => ulaw::encode(0),
            };
        }
        any
    }
}
