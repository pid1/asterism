//! Per-leg playout (jitter) buffer for 20 ms μ-law frames.
//!
//! This is a simple first version; an adaptive buffer with G.711 Appendix I
//! loss concealment is planned. Today it has a fixed target depth, frames ordered by
//! their IAX2 timestamp, at most [`MAX_FRAMES`] frames held, and the simplest
//! concealment (repeat the last frame once at half amplitude, then silence).
//! The public surface is deliberately small ([`JitterBuffer::push`],
//! [`JitterBuffer::pop`], [`JitterBuffer::stats`], [`JitterBuffer::is_active`])
//! so the type can be replaced without touching the bridge.

use alloc::collections::VecDeque;

use crate::ulaw;

/// Samples in one 20 ms frame at 8 kHz.
pub const FRAME_SAMPLES: usize = 160;
/// Duration of one frame in milliseconds.
pub const FRAME_MS: u32 = 20;
/// Most frames held at once (300 ms).
pub const MAX_FRAMES: usize = 15;
/// Default target depth in milliseconds.
pub const DEFAULT_TARGET_MS: u32 = 60;
/// Consecutive missing frames after which an empty buffer goes idle.
const IDLE_AFTER_MISSES: u8 = 3;
/// A gap larger than this (ms) between the playout point and the next queued
/// frame is treated as a timestamp jump: playout resynchronises.
const RESYNC_GAP_MS: u32 = 200;

/// One decoded 20 ms frame of 16-bit linear samples.
pub type Pcm = [i16; FRAME_SAMPLES];

/// Counters exposed for status and the conformance harness.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JitterStats {
    /// Frames accepted into the buffer.
    pub received: u32,
    /// Frames dropped because they arrived after their playout time, were
    /// duplicates, or overflowed the buffer.
    pub late: u32,
    /// Playout slots with no frame while later frames were waiting.
    pub lost: u32,
    /// Slots filled by repeating the previous frame.
    pub concealed: u32,
    /// Frames currently held.
    pub depth: u32,
}

/// Fixed-depth playout buffer. See the module docs.
#[derive(Debug, Clone)]
pub struct JitterBuffer {
    target_frames: usize,
    frames: VecDeque<(u32, [u8; FRAME_SAMPLES])>,
    /// Timestamp of the next frame to play; `None` while idle (buffering).
    playout: Option<u32>,
    idle_waits: usize,
    misses: u8,
    last: Option<Pcm>,
    stats: JitterStats,
}

/// Wrapping "a is before b" for 32-bit timestamps.
fn ts_before(a: u32, b: u32) -> bool {
    a != b && b.wrapping_sub(a) < 0x8000_0000
}

impl JitterBuffer {
    /// A buffer that starts playout once `target_ms` of audio is queued.
    pub fn new(target_ms: u32) -> Self {
        let target_frames = (target_ms.div_ceil(FRAME_MS) as usize).clamp(1, MAX_FRAMES);
        JitterBuffer {
            target_frames,
            frames: VecDeque::with_capacity(MAX_FRAMES),
            playout: None,
            idle_waits: 0,
            misses: 0,
            last: None,
            stats: JitterStats::default(),
        }
    }

    /// Adds μ-law media with the sender's 32-bit timestamp. Payloads longer
    /// than one frame are split into 20 ms frames; a partial tail is padded
    /// with silence.
    pub fn push(&mut self, ts: u32, payload: &[u8]) {
        for (i, chunk) in payload.chunks(FRAME_SAMPLES).enumerate() {
            let mut frame = [ulaw::encode(0); FRAME_SAMPLES];
            frame[..chunk.len()].copy_from_slice(chunk);
            let t = ts.wrapping_add(FRAME_MS.wrapping_mul(i as u32));
            self.push_frame(t, frame);
        }
    }

    fn push_frame(&mut self, ts: u32, frame: [u8; FRAME_SAMPLES]) {
        if let Some(p) = self.playout {
            // Allow half a frame of slack for peers whose timestamps are not
            // exactly on the 20 ms grid.
            if ts_before(ts.wrapping_add(FRAME_MS / 2), p) {
                self.stats.late += 1;
                return;
            }
        }
        // Insert sorted by timestamp; drop duplicates.
        let pos = self
            .frames
            .iter()
            .position(|(t, _)| !ts_before(*t, ts))
            .unwrap_or(self.frames.len());
        if self.frames.get(pos).is_some_and(|(t, _)| *t == ts) {
            self.stats.late += 1;
            return;
        }
        self.frames.insert(pos, (ts, frame));
        self.stats.received += 1;
        while self.frames.len() > MAX_FRAMES {
            self.frames.pop_front();
            self.stats.late += 1;
        }
        self.stats.depth = self.frames.len() as u32;
    }

    /// Takes the next 20 ms of audio. Call once per frame period.
    ///
    /// Returns `None` while idle (nothing buffered, or still filling to the
    /// target depth) and after concealment has decayed to silence.
    pub fn pop(&mut self) -> Option<Pcm> {
        let out = self.pop_inner();
        self.stats.depth = self.frames.len() as u32;
        out
    }

    fn pop_inner(&mut self) -> Option<Pcm> {
        let Some(p) = self.playout else {
            if self.frames.is_empty() {
                self.idle_waits = 0;
                return None;
            }
            self.idle_waits += 1;
            // Start once the target depth is queued, or once a short burst
            // has waited as long as the target depth would have taken.
            if self.frames.len() < self.target_frames && self.idle_waits < self.target_frames {
                return None;
            }
            self.idle_waits = 0;
            let (ts, frame) = self.frames.pop_front()?;
            return Some(self.play(ts, frame));
        };
        if let Some(&(ts, _)) = self.frames.front() {
            if !ts_before(p.wrapping_add(FRAME_MS / 2), ts) {
                let (ts, frame) = self.frames.pop_front()?;
                return Some(self.play(ts, frame));
            }
            if ts.wrapping_sub(p) > RESYNC_GAP_MS {
                let (ts, frame) = self.frames.pop_front()?;
                return Some(self.play(ts, frame));
            }
            self.stats.lost += 1;
        }
        self.conceal(p)
    }

    fn play(&mut self, ts: u32, frame: [u8; FRAME_SAMPLES]) -> Pcm {
        let mut pcm = [0i16; FRAME_SAMPLES];
        ulaw::decode_slice(&frame, &mut pcm);
        self.playout = Some(ts.wrapping_add(FRAME_MS));
        self.misses = 0;
        self.last = Some(pcm);
        pcm
    }

    fn conceal(&mut self, p: u32) -> Option<Pcm> {
        self.misses = self.misses.saturating_add(1);
        self.playout = Some(p.wrapping_add(FRAME_MS));
        if self.frames.is_empty() && self.misses >= IDLE_AFTER_MISSES {
            self.playout = None;
            self.last = None;
            return None;
        }
        if self.misses == 1 {
            if let Some(last) = self.last {
                self.stats.concealed += 1;
                return Some(last.map(|s| s / 2));
            }
        }
        Some([0; FRAME_SAMPLES])
    }

    /// True while playing out or holding frames.
    pub fn is_active(&self) -> bool {
        self.playout.is_some() || !self.frames.is_empty()
    }

    /// Current counters.
    pub fn stats(&self) -> JitterStats {
        self.stats
    }
}

impl Default for JitterBuffer {
    fn default() -> Self {
        Self::new(DEFAULT_TARGET_MS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(level: i16) -> [u8; FRAME_SAMPLES] {
        [ulaw::encode(level); FRAME_SAMPLES]
    }

    fn level(p: &Pcm) -> i16 {
        p[0]
    }

    #[test]
    fn waits_for_target_then_plays_in_order() {
        let mut jb = JitterBuffer::new(60);
        jb.push(100, &frame(1000));
        assert_eq!(jb.pop(), None);
        // Out of order arrival.
        jb.push(140, &frame(3000));
        jb.push(120, &frame(2000));
        let a = jb.pop().unwrap();
        let b = jb.pop().unwrap();
        let c = jb.pop().unwrap();
        assert!(level(&a) < level(&b) && level(&b) < level(&c));
        let s = jb.stats();
        assert_eq!((s.received, s.late, s.lost, s.depth), (3, 0, 0, 0));
    }

    #[test]
    fn loss_is_concealed_then_silent_then_idle() {
        let mut jb = JitterBuffer::new(20);
        jb.push(0, &frame(8000));
        let first = jb.pop().unwrap();
        // Frame 20 is lost; 40 arrives.
        jb.push(40, &frame(4000));
        let c = jb.pop().unwrap();
        assert_eq!(level(&c), level(&first) / 2);
        assert_eq!(jb.stats().lost, 1);
        assert_eq!(jb.stats().concealed, 1);
        assert_eq!(
            level(&jb.pop().unwrap()),
            level(&{
                let mut p = [0; FRAME_SAMPLES];
                ulaw::decode_slice(&frame(4000), &mut p);
                p
            })
        );
        // Underrun: one concealed frame, then silence, then idle.
        assert_eq!(jb.pop().map(|p| p[0] != 0), Some(true));
        assert_eq!(jb.pop(), Some([0; FRAME_SAMPLES]));
        assert_eq!(jb.pop(), None);
        assert!(!jb.is_active());
        assert_eq!(jb.stats().concealed, 2);
    }

    #[test]
    fn late_duplicate_and_overflow_counted() {
        let mut jb = JitterBuffer::new(20);
        jb.push(1000, &frame(1));
        jb.push(1000, &frame(1));
        assert_eq!(jb.stats().late, 1);
        jb.pop().unwrap();
        jb.push(980, &frame(1)); // already past playout
        assert_eq!(jb.stats().late, 2);
        for i in 0..20u32 {
            jb.push(1020 + i * 20, &frame(1));
        }
        assert_eq!(jb.stats().depth as usize, MAX_FRAMES);
        assert_eq!(jb.stats().late, 2 + 5);
    }

    #[test]
    fn long_payload_is_split_and_wraps() {
        let mut jb = JitterBuffer::new(20);
        jb.push(u32::MAX - 19, &[0xff; 320]);
        assert_eq!(jb.stats().received, 2);
        assert!(jb.pop().is_some());
        assert!(jb.pop().is_some());
        assert_eq!(jb.stats().lost, 0);
    }

    #[test]
    fn timestamp_jump_resyncs() {
        let mut jb = JitterBuffer::new(20);
        jb.push(0, &frame(1));
        jb.pop().unwrap();
        jb.push(10_000, &frame(1));
        assert!(jb.pop().is_some());
        assert_eq!(jb.stats().lost, 0);
        jb.push(10_020, &frame(1));
        assert!(jb.pop().is_some());
    }
}
