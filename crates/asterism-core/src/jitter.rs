//! Per-leg adaptive playout (jitter) buffer for 20 ms μ-law frames, with
//! packet loss concealment written from ITU-T G.711 Appendix I.
//!
//! The public surface is deliberately small ([`JitterBuffer::push`],
//! [`JitterBuffer::pop`], [`JitterBuffer::stats`], [`JitterBuffer::is_active`])
//! so the bridge does not depend on how playout works.
//!
//! # Clock
//!
//! The core has no clock. The buffer's receive clock is the number of
//! [`JitterBuffer::pop`] calls: the caller pops once per 20 ms frame period, and
//! a frame pushed between two pops is stamped with the clock of the next one.
//! That is the resolution that matters, since a frame either is or is not
//! there when its playout slot comes up. While a leg is idle nobody pops, so
//! the clock stops; every talk spurt is therefore anchored afresh.
//!
//! # Playout
//!
//! For each frame the buffer measures `x = clock - timestamp`: transit time
//! plus an unknown constant offset between the two clocks. Two quantities are
//! derived from it:
//!
//! - `x_min`, the smallest `x` over the last two blocks of
//!   [`BLOCK_FRAMES`] frames (2.6 to 5.1 s). It is the "fastest frame"
//!   reference; because it is windowed it follows clock skew between sender
//!   and receiver in either direction. It is reset at the start of each talk
//!   spurt and after a timestamp discontinuity.
//! - the spread `x - x_min`, tracked as a peak with a fast attack (a larger
//!   spread is taken at once) and a slow release (it decays towards the
//!   largest spread of the last two blocks with a time constant of about 5 s).
//!   Isolated outliers beyond [`OUTLIER_MS`], which no buffer this size could
//!   absorb, are ignored.
//!
//! The target playout delay is that spread plus [`MARGIN_MS`], clamped to
//! [`MIN_TARGET_MS`]..=[`MAX_TARGET_MS`]; it starts at the configured value
//! (default [`DEFAULT_TARGET_MS`]). The current playout delay is how long the
//! fastest frame waits: `(clock - next timestamp to play) - x_min`. It is
//! changed one frame (20 ms) at a time:
//!
//! - up: when it is 20 ms or more below target, a missing frame is waited for
//!   (a concealed frame is played and the playout point holds) instead of
//!   being given up as lost; with the frame present a concealed frame is
//!   inserted if the frame is quiet or the delay is 40 ms or more short. A
//!   buffer underrun also holds the playout point, which absorbs a delay
//!   spike and corrects a sender clock that runs slow.
//! - down: when it is 20 ms or more above target, one frame is dropped (with
//!   a short cross-fade) at most every [`DROP_COOLDOWN_POPS`] frames, and only
//!   on a quiet frame unless the excess reaches 60 ms or has lasted
//!   [`FORCE_ADJUST_POPS`] frames. This also corrects a sender clock that runs
//!   fast.
//!
//! Frames are held in [`MAX_FRAMES`] fixed slots matched by timestamp (half a
//! frame of slack for peers whose timestamps are not exactly on the 20 ms
//! grid), so reordering costs nothing and duplicates are found by timestamp.
//! Timestamps are compared with wrapping arithmetic. A frame more than
//! [`RESTART_AHEAD_MS`] ahead of the playout point, or more than
//! [`RESTART_BEHIND_MS`] behind it, is a timestamp discontinuity: playout
//! re-anchors on it as for a new talk spurt.
//!
//! # Concealment
//!
//! Written from the algorithm described in ITU-T Recommendation G.711
//! Appendix I (09/99). Output is delayed by [`PLC_DELAY`] samples (3.75 ms, a
//! quarter of the longest pitch period) so the start of an erasure can be
//! smoothed. On the first lost frame the pitch period (40 to 120 samples) is
//! estimated by normalised cross-correlation of the last 20 ms of history
//! against earlier segments, coarse at every second lag and then refined. The
//! last quarter period of history is overlap-added with the signal one period
//! earlier, and the last pitch period is repeated. After 10 ms of erasure the
//! last two periods are repeated, after 20 ms the last three, each change with
//! a quarter-period overlap-add. From 10 ms the output is attenuated linearly
//! by 20 % per 10 ms, so it is silent 60 ms into the erasure. The first good
//! frame after an erasure is overlap-added with the continued synthetic signal
//! over a quarter period plus 4 ms per further 10 ms of erasure, at most 10 ms.
//! All arithmetic is integer.
//!
//! # Cost
//!
//! Nothing is allocated per frame. The first [`JitterBuffer::push`]
//! allocates [`MAX_FRAMES`] μ-law slots and the concealment history, about
//! 4.4 KB in two heap blocks (see `per_leg_memory_is_bounded`); they are
//! freed with the buffer, so only legs that exist and have received audio
//! hold any.
//!
//! # End of transmission
//!
//! [`JitterBuffer::end_spurt`] (the node calls it on CONTROL UNKEY) marks an
//! intended end: when the buffer runs dry it plays out the delayed tail and
//! goes idle with no synthetic audio. Without it, running dry is treated as
//! a possible loss: concealed, then decayed to silence.

use alloc::boxed::Box;
use alloc::vec;

use crate::ulaw;

/// Samples in one 20 ms frame at 8 kHz.
pub const FRAME_SAMPLES: usize = 160;
/// Duration of one frame in milliseconds.
pub const FRAME_MS: u32 = 20;
/// Most frames held at once (400 ms: the largest target plus headroom for a
/// burst arriving after a stall).
pub const MAX_FRAMES: usize = 20;
/// Default (starting) target playout delay in milliseconds.
pub const DEFAULT_TARGET_MS: u32 = 60;
/// Smallest target playout delay in milliseconds.
pub const MIN_TARGET_MS: u32 = 40;
/// Largest target playout delay in milliseconds.
pub const MAX_TARGET_MS: u32 = 300;
/// Added to the measured spread to form the target.
pub const MARGIN_MS: u32 = 20;
/// Frames per block of the windowed minimum and maximum (2.56 s).
pub const BLOCK_FRAMES: u16 = 128;
/// A transit time this far above the minimum is an outlier (or, three times
/// in a row, a discontinuity).
pub const OUTLIER_MS: i32 = 400;
/// A frame this far ahead of the playout point re-anchors playout.
pub const RESTART_AHEAD_MS: i32 = 500;
/// A frame this far behind the playout point re-anchors playout (anything
/// less far behind is late).
pub const RESTART_BEHIND_MS: i32 = 1000;
/// Least number of frames between two dropped frames.
pub const DROP_COOLDOWN_POPS: u32 = 10;
/// An excess delay this old is trimmed even on a loud frame.
pub const FORCE_ADJUST_POPS: u32 = 250;
/// Least number of frames between two inserted frames.
const INSERT_COOLDOWN_POPS: u32 = 2;
/// Half a frame: timestamp slack when matching a frame to its slot.
const HALF_MS: i32 = (FRAME_MS / 2) as i32;
/// Spread fixed point: 1/16 ms.
const Q: u32 = 16;
/// Release time constant of the spread: 2^8 frames (about 5 s).
const RELEASE_SHIFT: u32 = 8;
/// Consecutive outliers that make a discontinuity.
const OUTLIERS_TO_RESET: u8 = 3;
/// Mean absolute sample value at or below which a frame counts as quiet
/// (about -48 dBFS).
const QUIET_MEAN_ABS: u32 = 128;
/// Concealed frames after which an empty buffer goes idle: three frames of
/// synthetic audio (silent 60 ms into the erasure) and one that plays out
/// the delayed tail.
const IDLE_AFTER_CONCEALED: u32 = 4;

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
    /// Playout slots given up with no frame while later frames were waiting,
    /// and slots skipped when audio resumed after the buffer ran dry. The
    /// second kind cannot tell a burst loss longer than the buffer from a
    /// talk spurt that restarts within 80 ms without an UNKEY: both count.
    pub lost: u32,
    /// Frames of synthetic audio played by loss concealment (losses, delay
    /// increases and the tail after an underrun).
    pub concealed: u32,
    /// Frames currently held.
    pub depth: u32,
    /// Current target playout delay in milliseconds.
    pub target_ms: u32,
    /// Frames discarded (with a cross-fade) to shorten the playout delay.
    pub dropped: u32,
}

#[derive(Clone, Copy)]
struct Slot {
    ts: u32,
    used: bool,
    data: [u8; FRAME_SAMPLES],
}

const EMPTY_SLOT: Slot = Slot {
    ts: 0,
    used: false,
    data: [0; FRAME_SAMPLES],
};

/// Signed distance from `b` to `a` on the wrapping 32-bit clock.
fn diff(a: u32, b: u32) -> i32 {
    a.wrapping_sub(b) as i32
}

/// Delay estimator. See the module docs.
#[derive(Debug, Clone)]
struct Estimator {
    min_cur: Option<u32>,
    min_prev: Option<u32>,
    peak_cur: u32,
    peak_prev: u32,
    count: u16,
    outliers: u8,
    /// Spread in 1/16 ms.
    spread: u32,
}

impl Estimator {
    fn new(target_ms: u32) -> Self {
        let t = target_ms.clamp(MIN_TARGET_MS, MAX_TARGET_MS);
        Estimator {
            min_cur: None,
            min_prev: None,
            peak_cur: 0,
            peak_prev: 0,
            count: 0,
            outliers: 0,
            spread: (t - MARGIN_MS) * Q,
        }
    }

    fn x_min(&self) -> Option<u32> {
        match (self.min_cur, self.min_prev) {
            (Some(a), Some(b)) => Some(if diff(a, b) < 0 { a } else { b }),
            (a, b) => a.or(b),
        }
    }

    fn reset_min(&mut self) {
        self.min_cur = None;
        self.min_prev = None;
        self.count = 0;
        self.outliers = 0;
    }

    fn observe(&mut self, x: u32) {
        if let Some(m) = self.x_min() {
            if diff(x, m) > OUTLIER_MS {
                self.outliers += 1;
                if self.outliers < OUTLIERS_TO_RESET {
                    return;
                }
                self.reset_min();
            }
        }
        self.outliers = 0;
        self.min_cur = Some(match self.min_cur {
            Some(c) if diff(c, x) <= 0 => c,
            _ => x,
        });
        let m = self.x_min().unwrap_or(x);
        let s = (diff(x, m).max(0) as u32).min(MAX_TARGET_MS);
        self.peak_cur = self.peak_cur.max(s);
        let peak = self.peak_cur.max(self.peak_prev) * Q;
        if s * Q > self.spread {
            self.spread = s * Q;
        } else if self.spread > peak {
            self.spread -= ((self.spread - peak) >> RELEASE_SHIFT).max(1);
        }
        self.count += 1;
        if self.count >= BLOCK_FRAMES {
            self.count = 0;
            self.min_prev = self.min_cur.take();
            self.peak_prev = self.peak_cur;
            self.peak_cur = 0;
        }
    }

    fn target_ms(&self) -> u32 {
        (self.spread.div_ceil(Q) + MARGIN_MS).clamp(MIN_TARGET_MS, MAX_TARGET_MS)
    }
}

// ---------------------------------------------------------------------------
// Concealment (ITU-T G.711 Appendix I, implemented from the recommendation)
// ---------------------------------------------------------------------------

/// Shortest pitch period searched (5 ms, 200 Hz).
const PITCH_MIN: usize = 40;
/// Longest pitch period searched (15 ms, 66.7 Hz).
const PITCH_MAX: usize = 120;
/// Correlation window: the last 20 ms of history.
const CORR_LEN: usize = 160;
/// Output delay in samples: a quarter of the longest pitch period.
pub const PLC_DELAY: usize = PITCH_MAX / 4;
/// History: three of the longest periods plus the output delay.
const HIST_LEN: usize = 3 * PITCH_MAX + PLC_DELAY;
/// Erasure length (samples) after which two, then three periods repeat, and
/// after which attenuation starts.
const STEP_10MS: u32 = 80;
/// Erasure length (samples) at which the output reaches silence.
const SILENT_AT: u32 = 6 * STEP_10MS;
/// Longest overlap-add when a good frame follows an erasure (10 ms).
const MAX_RECOVERY_OLA: usize = 80;

/// A read position cycling over `len` samples of history from `start`.
#[derive(Debug, Clone, Copy)]
struct Cursor {
    start: usize,
    len: usize,
    off: usize,
}

impl Cursor {
    fn next(&mut self, hist: &[i16]) -> i32 {
        let v = i32::from(hist[self.start + self.off]);
        self.off += 1;
        if self.off == self.len {
            self.off = 0;
        }
        v
    }
}

/// Concealment state: history, the output delay line and the erasure.
#[derive(Clone)]
struct Plc {
    /// Most recent input samples ([`HIST_LEN`]), newest last. Frozen during
    /// an erasure. Empty until the first frame (see `alloc`).
    hist: Box<[i16]>,
    /// Delayed output: the last [`PLC_DELAY`] input samples, not played yet.
    pend: [i16; PLC_DELAY],
    /// Something has played since the last reset.
    running: bool,
    /// An erasure is in progress.
    erasing: bool,
    /// Synthetic samples produced in this erasure.
    erased: u32,
    /// Frames returned by `conceal` since the last good frame.
    conceal_frames: u32,
    pitch: usize,
    periods: usize,
    gen: Cursor,
    /// Cross-fade from this cursor into `gen` over `fade_left` samples.
    fade: Cursor,
    fade_left: usize,
}

impl Plc {
    fn new() -> Self {
        Plc {
            hist: Box::default(),
            pend: [0; PLC_DELAY],
            running: false,
            erasing: false,
            erased: 0,
            conceal_frames: 0,
            pitch: PITCH_MAX,
            periods: 1,
            gen: Cursor {
                start: 0,
                len: 1,
                off: 0,
            },
            fade: Cursor {
                start: 0,
                len: 1,
                off: 0,
            },
            fade_left: 0,
        }
    }

    fn reset(&mut self) {
        self.hist.fill(0);
        self.pend = [0; PLC_DELAY];
        self.running = false;
        self.erasing = false;
        self.erased = 0;
        self.conceal_frames = 0;
        self.fade_left = 0;
    }

    /// Allocates the history (once, with the first frame).
    fn alloc(&mut self) {
        if self.hist.is_empty() {
            self.hist = vec![0; HIST_LEN].into_boxed_slice();
        }
    }

    fn ola_len(&self) -> usize {
        self.pitch / 4
    }

    /// Pitch period in samples: the lag in `PITCH_MIN..=PITCH_MAX` whose
    /// segment best matches the last `CORR_LEN` samples (normalised
    /// cross-correlation), searched at every second lag and refined at +-1.
    fn estimate_pitch(&self) -> usize {
        let h = &self.hist;
        let from = HIST_LEN - CORR_LEN - PITCH_MAX;
        let peak = h[from..]
            .iter()
            .map(|s| i32::from(*s).unsigned_abs())
            .max()
            .unwrap_or(0);
        // Scale to magnitudes of at most 2^11, so a sum of 160 products
        // fits in i32 (and its square in i64).
        let bits = 32 - peak.leading_zeros();
        let shift = bits.saturating_sub(11);
        let score = |lag: usize, step: usize| -> i64 {
            let mut c: i32 = 0;
            let mut e: i32 = 0;
            let mut i = HIST_LEN - CORR_LEN;
            while i < HIST_LEN {
                let a = i32::from(h[i] >> shift);
                let b = i32::from(h[i - lag] >> shift);
                c += a * b;
                e += b * b;
                i += step;
            }
            if c <= 0 {
                0
            } else {
                i64::from(c) * i64::from(c) / i64::from(e.max(1))
            }
        };
        let mut best = PITCH_MAX;
        let mut best_score = 0;
        let mut lag = PITCH_MIN;
        while lag <= PITCH_MAX {
            let s = score(lag, 2);
            if s > best_score {
                best_score = s;
                best = lag;
            }
            lag += 2;
        }
        if best_score == 0 {
            return PITCH_MAX;
        }
        let mut fine = best;
        let mut fine_score = 0;
        for lag in best.saturating_sub(1).max(PITCH_MIN)..=(best + 1).min(PITCH_MAX) {
            let s = score(lag, 1);
            if s > fine_score {
                fine_score = s;
                fine = lag;
            }
        }
        fine
    }

    fn start_erasure(&mut self) {
        let p = self.estimate_pitch();
        let q = p / 4;
        self.pitch = p;
        // Blend the last quarter period (not played yet: it is inside the
        // output delay) into the signal one period earlier, which flows
        // straight into the first repeated sample `hist[HIST_LEN - p]`.
        for i in 0..q {
            let a = i32::from(self.hist[HIST_LEN - q + i]);
            let b = i32::from(self.hist[HIST_LEN - p - q + i]);
            let v = (a * (q - i) as i32 + b * (i + 1) as i32) / (q + 1) as i32;
            self.hist[HIST_LEN - q + i] = v as i16;
        }
        self.pend
            .copy_from_slice(&self.hist[HIST_LEN - PLC_DELAY..]);
        self.erasing = true;
        self.erased = 0;
        self.periods = 1;
        self.gen = Cursor {
            start: HIST_LEN - p,
            len: p,
            off: 0,
        };
        self.fade_left = 0;
    }

    /// Gain in Q15 at `t` samples into the erasure.
    fn gain(t: u32) -> i32 {
        if t < STEP_10MS {
            1 << 15
        } else if t >= SILENT_AT {
            0
        } else {
            ((SILENT_AT - t) * (1 << 15) / (SILENT_AT - STEP_10MS)) as i32
        }
    }

    /// The next synthetic sample.
    fn synth(&mut self) -> i16 {
        let t = self.erased;
        self.erased = self.erased.saturating_add(1);
        if t >= SILENT_AT {
            return 0;
        }
        let p = self.pitch;
        if (t == STEP_10MS || t == 2 * STEP_10MS) && self.periods < 3 {
            // Repeat one more period; keep the phase, fade from the old
            // window into the new one.
            self.fade = self.gen;
            self.fade_left = self.ola_len();
            self.periods += 1;
            let len = self.periods * p;
            self.gen = Cursor {
                start: HIST_LEN - len,
                len,
                off: self.gen.off,
            };
        }
        let mut v = self.gen.next(&self.hist);
        if self.gen.off == 0 && self.periods > 1 {
            // The window wrapped from its newest sample back to its oldest:
            // fade from the natural continuation of the newest sample (one
            // period back, as at the start of the erasure).
            self.fade = Cursor {
                start: HIST_LEN - p,
                len: p,
                off: 0,
            };
            self.fade_left = self.ola_len();
        } else if self.fade_left > 0 {
            let q = self.ola_len() as i32;
            let k = self.fade_left as i32;
            let old = self.fade.next(&self.hist);
            v = (old * k + v * (q + 1 - k)) / (q + 1);
            self.fade_left -= 1;
        }
        ((v * Self::gain(t)) >> 15) as i16
    }

    fn push_history(&mut self, pcm: &Pcm) {
        self.hist.copy_within(FRAME_SAMPLES.., 0);
        self.hist[HIST_LEN - FRAME_SAMPLES..].copy_from_slice(pcm);
    }

    /// Emits the delayed output for input frame `pcm` and keeps its tail.
    fn emit(&mut self, pcm: &Pcm) -> Pcm {
        let mut out = [0; FRAME_SAMPLES];
        out[..PLC_DELAY].copy_from_slice(&self.pend);
        out[PLC_DELAY..].copy_from_slice(&pcm[..FRAME_SAMPLES - PLC_DELAY]);
        self.pend.copy_from_slice(&pcm[FRAME_SAMPLES - PLC_DELAY..]);
        out
    }

    /// A good frame. After an erasure its start is overlap-added with the
    /// continued synthetic signal.
    fn play(&mut self, mut pcm: Pcm) -> Pcm {
        if self.erasing {
            let extra = self.erased.saturating_sub(STEP_10MS) / STEP_10MS;
            let len = (self.ola_len() + 32 * extra as usize).min(MAX_RECOVERY_OLA);
            let l = len as i32;
            for (i, s) in pcm.iter_mut().take(len).enumerate() {
                let syn = i32::from(self.synth());
                let i = i as i32;
                *s = ((syn * (l - i) + i32::from(*s) * (i + 1)) / (l + 1)) as i16;
            }
            self.erasing = false;
        }
        self.running = true;
        self.conceal_frames = 0;
        self.push_history(&pcm);
        self.emit(&pcm)
    }

    /// Drops frame `a`, plays `b`: the delayed tail cross-fades into the end
    /// of `a`, which flows into `b`.
    fn splice(&mut self, a: Pcm, b: Pcm) -> Pcm {
        if self.erasing {
            return self.play(b);
        }
        let tail = &a[FRAME_SAMPLES - PLC_DELAY..];
        let n = PLC_DELAY as i32;
        for (i, (p, t)) in self.pend.iter_mut().zip(tail).enumerate() {
            let i = i as i32;
            *p = ((i32::from(*p) * (n - i) + i32::from(*t) * (i + 1)) / (n + 1)) as i16;
        }
        self.push_history(&a);
        self.play(b)
    }

    /// The end of a talk spurt: the delayed tail, faded out, then silence.
    /// `None` if nothing is pending.
    fn finish(&mut self) -> Option<Pcm> {
        if !self.running || self.pend.iter().all(|v| *v == 0) {
            return None;
        }
        let mut out = [0; FRAME_SAMPLES];
        let n = PLC_DELAY as i32;
        for (i, (o, p)) in out.iter_mut().zip(self.pend.iter()).enumerate() {
            *o = (i32::from(*p) * (n - i as i32) / n) as i16;
        }
        Some(out)
    }

    /// A synthetic frame. Returns it and whether it holds any non-silent
    /// synthetic audio.
    fn conceal(&mut self) -> (Pcm, bool) {
        if !self.erasing {
            self.start_erasure();
        }
        let audible = self.erased < SILENT_AT;
        let mut s = [0; FRAME_SAMPLES];
        for v in &mut s {
            *v = self.synth();
        }
        self.conceal_frames += 1;
        (self.emit(&s), audible)
    }
}

// ---------------------------------------------------------------------------
// Buffer
// ---------------------------------------------------------------------------

/// Adaptive playout buffer. See the module docs.
#[derive(Clone)]
pub struct JitterBuffer {
    slots: Box<[Slot]>,
    held: usize,
    /// Receive clock in ms: 20 per [`JitterBuffer::pop`].
    clock: u32,
    /// Timestamp of the next frame to play; `None` while idle.
    playout: Option<u32>,
    /// The last concealment was an underrun (empty buffer), not a loss.
    underrun: bool,
    /// Playout point when an underrun re-anchored playout: slots from here
    /// to where playout resumes count as lost.
    resume_from: Option<u32>,
    /// Pops since the last inserted or dropped frame.
    since_adjust: u32,
    /// Timestamp of the sender's UNKEY for the current talk spurt: once
    /// the buffer runs dry the spurt ends without concealment, and frames
    /// of that spurt arriving afterwards are late.
    end_ts: Option<u32>,
    /// The ended spurt has finished playing.
    ended: bool,
    est: Estimator,
    plc: Plc,
    stats: JitterStats,
}

impl core::fmt::Debug for JitterBuffer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("JitterBuffer")
            .field("playout", &self.playout)
            .field("held", &self.held)
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

fn decode(data: &[u8; FRAME_SAMPLES]) -> Pcm {
    let mut pcm = [0; FRAME_SAMPLES];
    ulaw::decode_slice(data, &mut pcm);
    pcm
}

fn is_quiet(pcm: &Pcm) -> bool {
    let sum: u32 = pcm.iter().map(|s| i32::from(*s).unsigned_abs()).sum();
    sum <= QUIET_MEAN_ABS * FRAME_SAMPLES as u32
}

impl JitterBuffer {
    /// A buffer whose target playout delay starts at `target_ms` (clamped to
    /// [`MIN_TARGET_MS`]..=[`MAX_TARGET_MS`]) and then adapts.
    pub fn new(target_ms: u32) -> Self {
        let est = Estimator::new(target_ms);
        JitterBuffer {
            slots: Box::default(),
            held: 0,
            clock: 0,
            playout: None,
            underrun: false,
            resume_from: None,
            since_adjust: 0,
            end_ts: None,
            ended: false,
            stats: JitterStats {
                target_ms: est.target_ms(),
                ..JitterStats::default()
            },
            est,
            plc: Plc::new(),
        }
    }

    /// Adds μ-law media with the sender's 32-bit timestamp. Payloads longer
    /// than one frame are split into 20 ms frames; a partial tail is padded
    /// with silence.
    ///
    /// The buffer's memory is allocated by the first push (a leg that never
    /// receives audio holds none) and freed with the buffer.
    pub fn push(&mut self, ts: u32, payload: &[u8]) {
        if self.slots.is_empty() {
            self.slots = vec![EMPTY_SLOT; MAX_FRAMES].into_boxed_slice();
            self.plc.alloc();
        }
        for (i, chunk) in payload.chunks(FRAME_SAMPLES).enumerate() {
            let mut frame = [ulaw::encode(0); FRAME_SAMPLES];
            frame[..chunk.len()].copy_from_slice(chunk);
            let t = ts.wrapping_add(FRAME_MS.wrapping_mul(i as u32));
            self.push_frame(t, &frame);
        }
        self.stats.depth = self.held as u32;
        self.stats.target_ms = self.est.target_ms();
    }

    /// The sender unkeyed (CONTROL UNKEY) at its timestamp `ts`: the talk
    /// spurt ends after the frames before `ts`. When the buffer runs dry
    /// it plays out the delayed tail (3.75 ms, faded) and goes idle with no
    /// synthetic audio, and nothing counts as concealed or lost. A spurt
    /// that stops without an UNKEY is concealed and decays as for a loss.
    pub fn end_spurt(&mut self, ts: u32) {
        if self.end_ts != Some(ts) {
            self.end_ts = Some(ts);
            self.ended = false;
        }
    }

    fn push_frame(&mut self, ts: u32, frame: &[u8; FRAME_SAMPLES]) {
        if let Some(e) = self.end_ts {
            let d = diff(ts, e);
            if !(-RESTART_BEHIND_MS..0).contains(&d) {
                // A new spurt (or a new timeline).
                self.end_ts = None;
                self.ended = false;
            } else if self.ended {
                // A straggler of the spurt that already ended.
                self.stats.late += 1;
                return;
            }
        }
        if let Some(p) = self.playout {
            let ahead = diff(ts, p);
            if !(-RESTART_BEHIND_MS..RESTART_AHEAD_MS).contains(&ahead) {
                // Timestamp discontinuity: drop what is held and re-anchor.
                self.stats.late += self.held as u32;
                self.clear_slots();
                self.playout = None;
                self.resume_from = None;
                self.underrun = false;
            } else if ahead < -HALF_MS {
                self.est.observe(self.clock.wrapping_sub(ts));
                self.stats.late += 1;
                return;
            }
        }
        if self.playout.is_none() && self.held == 0 {
            // A new talk spurt: the receive clock stood still while idle.
            self.est.reset_min();
        }
        self.est.observe(self.clock.wrapping_sub(ts));
        if self.find(ts, HALF_MS - 1).is_some() {
            self.stats.late += 1; // duplicate
            return;
        }
        let idx = match self.slots.iter().position(|s| !s.used) {
            Some(i) => i,
            None => {
                // Full: the oldest frame goes (or this one, if older still).
                let Some(oldest) = self.earliest() else {
                    return;
                };
                self.stats.late += 1;
                if diff(ts, self.slots[oldest].ts) < 0 {
                    return;
                }
                self.slots[oldest].used = false;
                self.held -= 1;
                oldest
            }
        };
        self.slots[idx] = Slot {
            ts,
            used: true,
            data: *frame,
        };
        self.held += 1;
        self.stats.received += 1;
    }

    fn clear_slots(&mut self) {
        for s in self.slots.iter_mut() {
            s.used = false;
        }
        self.held = 0;
    }

    /// The held frame closest to `ts`, if within `slack` ms of it.
    fn find(&self, ts: u32, slack: i32) -> Option<usize> {
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.used)
            .map(|(i, s)| (i, diff(s.ts, ts).abs()))
            .filter(|&(_, d)| d <= slack)
            .min_by_key(|&(_, d)| d)
            .map(|(i, _)| i)
    }

    /// The held frame with the earliest timestamp.
    fn earliest(&self) -> Option<usize> {
        let mut best: Option<usize> = None;
        for (i, s) in self.slots.iter().enumerate() {
            if s.used && best.map_or(true, |b| diff(s.ts, self.slots[b].ts) < 0) {
                best = Some(i);
            }
        }
        best
    }

    fn take(&mut self, i: usize) -> (u32, Pcm) {
        let s = &mut self.slots[i];
        s.used = false;
        self.held -= 1;
        (s.ts, decode(&s.data))
    }

    /// Playout delay of the fastest recent frame if the next frame to play
    /// were `p`.
    fn delay(&self, p: u32) -> i32 {
        let o = self.clock.wrapping_sub(p);
        self.est.x_min().map_or(0, |m| diff(o, m))
    }

    /// Takes the next 20 ms of audio. Call once per frame period.
    ///
    /// Returns `None` while idle (nothing buffered, or still filling to the
    /// target delay) and once concealment has decayed to silence after the
    /// buffer ran dry.
    pub fn pop(&mut self) -> Option<Pcm> {
        let out = self.pop_inner();
        self.clock = self.clock.wrapping_add(FRAME_MS);
        self.since_adjust = self.since_adjust.saturating_add(1);
        self.stats.depth = self.held as u32;
        self.stats.target_ms = self.est.target_ms();
        out
    }

    fn conceal(&mut self) -> Pcm {
        let (pcm, audible) = self.plc.conceal();
        if audible {
            self.stats.concealed += 1;
        }
        pcm
    }

    fn pop_inner(&mut self) -> Option<Pcm> {
        let target = self.est.target_ms() as i32;
        let frame_ms = FRAME_MS as i32;
        let p = match self.playout {
            Some(p) => p,
            None => {
                let first = self.earliest().map(|i| self.slots[i].ts);
                match first {
                    Some(ts) if self.delay(ts) >= target => {
                        if let Some(from) = self.resume_from.take() {
                            let gap = diff(ts, from).max(0) as u32;
                            self.stats.lost += (gap + FRAME_MS / 2) / FRAME_MS;
                        }
                        self.playout = Some(ts);
                        self.since_adjust = 0;
                        ts
                    }
                    _ => {
                        // Waiting. Concealment in progress runs on (into
                        // silence while a frame is waiting) so the next
                        // frame fades in from it.
                        if self.plc.running
                            && (self.plc.conceal_frames < IDLE_AFTER_CONCEALED || first.is_some())
                        {
                            return Some(self.conceal());
                        }
                        self.plc.reset();
                        self.resume_from = None;
                        return None;
                    }
                }
            }
        };
        // Frames left behind by a drop or a jump.
        for s in self.slots.iter_mut() {
            if s.used && diff(s.ts, p) < -HALF_MS {
                s.used = false;
                self.held -= 1;
                self.stats.late += 1;
            }
        }
        let delay = self.delay(p);
        if let Some(i) = self.find(p, HALF_MS) {
            let quiet = is_quiet(&decode(&self.slots[i].data));
            let short = target - delay;
            if short >= frame_ms
                && (quiet || short >= 2 * frame_ms)
                && self.since_adjust >= INSERT_COOLDOWN_POPS
            {
                // Too little delay: insert a frame, keep this one.
                self.since_adjust = 0;
                return Some(self.conceal());
            }
            let excess = delay - target;
            if excess >= frame_ms && self.since_adjust >= DROP_COOLDOWN_POPS {
                let force = excess >= 3 * frame_ms || self.since_adjust >= FORCE_ADJUST_POPS;
                if quiet || force {
                    let next = self.slots[i].ts.wrapping_add(FRAME_MS);
                    if let Some(j) = self.find(next, HALF_MS) {
                        let (_, a) = self.take(i);
                        let (ts_b, b) = self.take(j);
                        self.stats.dropped += 1;
                        self.since_adjust = 0;
                        self.underrun = false;
                        self.playout = Some(ts_b.wrapping_add(FRAME_MS));
                        return Some(self.plc.splice(a, b));
                    }
                }
            }
            let (ts, pcm) = self.take(i);
            self.underrun = false;
            self.playout = Some(ts.wrapping_add(FRAME_MS));
            return Some(self.plc.play(pcm));
        }
        if self.held == 0 && self.end_ts.is_some() {
            // The sender unkeyed and everything before it has played.
            self.ended = true;
            self.playout = None;
            self.underrun = false;
            self.resume_from = None;
            let tail = self.plc.finish();
            self.plc.reset();
            return tail;
        }
        if self.held == 0 {
            // Underrun: hold the playout point (absorbs a delay spike) and
            // conceal; go idle once concealment has decayed.
            if self.plc.conceal_frames >= IDLE_AFTER_CONCEALED {
                self.playout = None;
                self.underrun = false;
                self.plc.reset();
                return None;
            }
            self.underrun = true;
            return Some(self.conceal());
        }
        if self.underrun {
            // The buffer ran dry and audio resumed with a later frame: a
            // burst loss longer than the buffer, or a new talk spurt.
            // Re-anchor on it as from idle (the receive clock kept running,
            // so the estimate still holds), concealing until it is due.
            // Slots still missing when playout resumes count as lost: a gap
            // longer than the concealment has already sent the buffer idle.
            self.underrun = false;
            self.resume_from = Some(p);
            self.playout = None;
            return self.pop_inner();
        }
        if target - delay >= frame_ms {
            // Too little delay: wait for this frame.
            return Some(self.conceal());
        }
        self.stats.lost += 1;
        self.playout = Some(p.wrapping_add(FRAME_MS));
        Some(self.conceal())
    }

    /// True while playing out or holding frames.
    pub fn is_active(&self) -> bool {
        self.playout.is_some() || self.held > 0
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
    extern crate std;

    use super::*;
    use alloc::vec::Vec;
    use core::f64::consts::PI;

    /// A packet on the wire: arrival time (ms on the receiver's clock),
    /// sender timestamp, payload.
    #[derive(Clone)]
    struct Pkt {
        arrive: u32,
        ts: u32,
        data: [u8; FRAME_SAMPLES],
    }

    /// Input signal: sample index to value.
    type Signal = fn(usize) -> i16;

    fn sin(x: f64) -> f64 {
        std::primitive::f64::sin(x)
    }

    fn tone_1k(i: usize) -> i16 {
        (8000.0 * sin(2.0 * PI * 1000.0 * i as f64 / 8000.0)) as i16
    }

    /// Voice-like: a 109.6 Hz fundamental (period 73 samples) and four
    /// harmonics with falling amplitude.
    fn voice(i: usize) -> i16 {
        let ph = 2.0 * PI * i as f64 / 73.0;
        let v = 4000.0 * sin(ph)
            + 2500.0 * sin(2.0 * ph + 0.5)
            + 1500.0 * sin(3.0 * ph + 1.0)
            + 800.0 * sin(4.0 * ph + 1.7)
            + 400.0 * sin(5.0 * ph + 2.1);
        v as i16
    }

    fn silence(_: usize) -> i16 {
        0
    }

    /// Frame `n` carries a constant level that identifies `n % 16`.
    fn marker_level(n: usize) -> i16 {
        ((n % 16) as i16) * 1500 + 300
    }

    fn marker(i: usize) -> i16 {
        marker_level(i / FRAME_SAMPLES)
    }

    /// Which marker frame an output frame ends with (its last sample is the
    /// frame's sample 129: output is delayed by `PLC_DELAY`).
    fn marker_of(p: &Pcm) -> Option<usize> {
        (0..16).find(|&k| {
            let mut d = [0i16; 1];
            ulaw::decode_slice(&[ulaw::encode(marker_level(k))], &mut d);
            p[FRAME_SAMPLES - 1] == d[0]
        })
    }

    fn frame_of(sig: Signal, n: u32) -> [u8; FRAME_SAMPLES] {
        let mut f = [0u8; FRAME_SAMPLES];
        for (i, b) in f.iter_mut().enumerate() {
            *b = ulaw::encode(sig(n as usize * FRAME_SAMPLES + i));
        }
        f
    }

    /// Frames `0..n` sent every 20 ms from `start` ms with timestamps from
    /// `ts0`; `delay(k)` is frame k's network delay in ms, `None` for a loss.
    fn send(
        n: u32,
        start: u32,
        ts0: u32,
        sig: Signal,
        mut delay: impl FnMut(u32) -> Option<u32>,
    ) -> Vec<Pkt> {
        (0..n)
            .filter_map(|k| {
                delay(k).map(|d| Pkt {
                    arrive: start + k * FRAME_MS + d,
                    ts: ts0.wrapping_add(k * FRAME_MS),
                    data: frame_of(sig, k),
                })
            })
            .collect()
    }

    /// The receiver: every 20 ms it pushes what has arrived, then pops if
    /// the buffer is active (as the node does: an idle leg is not popped,
    /// so the buffer's clock stops). Calls `each` after every tick.
    fn run_with(
        jb: &mut JitterBuffer,
        pkts: &[Pkt],
        ticks: u32,
        mut each: impl FnMut(u32, &JitterBuffer),
    ) -> Vec<Option<Pcm>> {
        let mut pkts = pkts.to_vec();
        pkts.sort_by_key(|p| p.arrive);
        let mut out = Vec::new();
        let mut k = 0;
        for t in 0..ticks {
            while k < pkts.len() && pkts[k].arrive <= t * FRAME_MS {
                jb.push(pkts[k].ts, &pkts[k].data);
                k += 1;
            }
            out.push(if jb.is_active() { jb.pop() } else { None });
            each(t, jb);
        }
        out
    }

    fn run(jb: &mut JitterBuffer, pkts: &[Pkt], ticks: u32) -> Vec<Option<Pcm>> {
        run_with(jb, pkts, ticks, |_, _| {})
    }

    /// Deterministic pseudo-random numbers in `0..m`.
    fn lcg(seed: u32) -> impl FnMut(u32) -> u32 {
        let mut s = seed;
        move |m| {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (s >> 8) % m
        }
    }

    /// The played sample stream (silence for `None`).
    fn stream(out: &[Option<Pcm>]) -> Vec<i16> {
        out.iter()
            .flat_map(|o| o.unwrap_or([0; FRAME_SAMPLES]))
            .collect()
    }

    fn max_step(s: &[i16]) -> i32 {
        s.windows(2)
            .map(|w| (i32::from(w[1]) - i32::from(w[0])).abs())
            .max()
            .unwrap_or(0)
    }

    /// Largest step in the played stream after the first frame (the test
    /// signals start abruptly, so the onset itself is a step).
    fn worst_step(out: &[Option<Pcm>]) -> i32 {
        let first = out.iter().position(Option::is_some).unwrap_or(0);
        max_step(&stream(&out[first + 1..]))
    }

    /// Largest sample-to-sample step of the signal itself after μ-law.
    fn natural_step(sig: Signal) -> i32 {
        let s: Vec<i16> = (0..8000)
            .map(|i| {
                let mut d = [0i16; 1];
                ulaw::decode_slice(&[ulaw::encode(sig(i))], &mut d);
                d[0]
            })
            .collect();
        max_step(&s)
    }

    fn rms(p: &Pcm) -> i64 {
        let e: i64 = p.iter().map(|s| i64::from(*s) * i64::from(*s)).sum();
        let mut r = 0i64;
        while (r + 1) * (r + 1) * FRAME_SAMPLES as i64 <= e {
            r += 1;
        }
        r
    }

    fn played_markers(out: &[Option<Pcm>]) -> Vec<usize> {
        out.iter().flatten().filter_map(marker_of).collect()
    }

    fn assert_consecutive(played: &[usize]) {
        for w in played.windows(2) {
            assert_eq!(w[1], (w[0] + 1) % 16, "{played:?}");
        }
    }

    #[test]
    fn starts_after_target_and_plays_in_order() {
        let mut jb = JitterBuffer::default();
        assert_eq!(jb.stats().target_ms, DEFAULT_TARGET_MS);
        let pkts = send(40, 0, 1000, marker, |_| Some(5));
        let out = run(&mut jb, &pkts, 50);
        // Frame 0 arrives at 5 ms, is pushed at the 20 ms tick and plays
        // 60 ms (three pops) later.
        let first = out.iter().position(Option::is_some).unwrap();
        assert_eq!(first, 1 + 3);
        let played: Vec<usize> = out[first..first + 40]
            .iter()
            .map(|o| marker_of(o.as_ref().unwrap()).unwrap())
            .collect();
        for (n, m) in played.iter().enumerate() {
            assert_eq!(*m, n % 16);
        }
        let s = jb.stats();
        assert_eq!((s.received, s.late, s.lost), (40, 0, 0));
    }

    #[test]
    fn adapts_down_on_a_clean_link() {
        let mut jb = JitterBuffer::default();
        let pkts = send(1000, 0, 0, tone_1k, |_| Some(3));
        let out = run(&mut jb, &pkts, 1010);
        let s = jb.stats();
        assert_eq!(s.target_ms, MIN_TARGET_MS);
        assert_eq!((s.late, s.lost), (0, 0));
        // 60 ms trimmed to 40: one frame fewer played than received, plus
        // the concealed tail.
        let played = out.iter().filter(|o| o.is_some()).count();
        assert_eq!(played, 999 + 4, "played {played} frames");
        assert!(worst_step(&out) <= 2 * natural_step(tone_1k));
    }

    #[test]
    fn adapts_up_quickly_and_down_slowly() {
        // 10 s clean, 10 s of up to 150 ms jitter, 40 s clean.
        let mut rnd = lcg(7);
        let pkts = send(3000, 0, 0, voice, |k| {
            Some(if (500..1000).contains(&k) {
                rnd(150)
            } else {
                2
            })
        });
        let mut jb = JitterBuffer::default();
        let mut targets = Vec::new();
        let mut misses = Vec::new();
        run_with(&mut jb, &pkts, 3020, |_, jb| {
            let s = jb.stats();
            targets.push(s.target_ms);
            misses.push(s.late + s.lost);
        });
        assert_eq!(
            targets[499], MIN_TARGET_MS,
            "a clean link settles at the minimum"
        );
        assert_eq!(misses[499], 0);
        // The first delayed frames are missed: no estimate can see them coming.
        assert!(misses[560] <= 8, "{} missed adapting", misses[560]);
        assert!(
            targets[550] >= 140,
            "target {} 1 s into the jitter",
            targets[550]
        );
        assert_eq!(misses[3019], misses[560], "nothing missed once adapted");
        assert!(targets[1100] >= 100, "target {} 2 s after", targets[1100]);
        assert!(targets[2500] <= 60, "target {} 30 s after", targets[2500]);
    }

    #[test]
    fn burst_loss_is_concealed_then_silent_and_counted() {
        let mut jb = JitterBuffer::default();
        let pkts = send(100, 0, 0, voice, |k| (!(50..55).contains(&k)).then_some(1));
        let out = run(&mut jb, &pkts, 110);
        let s = jb.stats();
        // Three concealed frames for the burst, three for the tail at the end.
        assert_eq!((s.lost, s.concealed, s.late), (5, 6, 0), "{s:?}");
        let first = out.iter().position(Option::is_some).unwrap();
        // The gap plays when the frames would have.
        let e: Vec<i64> = out[first + 50..first + 55]
            .iter()
            .map(|o| rms(o.as_ref().unwrap()))
            .collect();
        assert!(e[0] > 1000, "first concealed frame is loud: {e:?}");
        assert!(
            e[0] >= e[1] && e[1] >= e[2] && e[2] >= e[3],
            "decays: {e:?}"
        );
        assert_eq!(e[4], 0, "silent by the fifth: {e:?}");
        // Then the audio resumes on schedule.
        assert!(rms(out[first + 55].as_ref().unwrap()) > 500);
        assert!(out[first..first + 100].iter().all(Option::is_some));
        assert!(worst_step(&out) <= 2 * natural_step(voice));
    }

    #[test]
    fn single_losses_are_concealed_without_clicks() {
        for sig in [voice as Signal, tone_1k] {
            let mut jb = JitterBuffer::default();
            // Every 7th frame lost; later frames are always waiting.
            let pkts = send(300, 0, 0, sig, |k| (k % 7 != 3).then_some(1));
            let out = run(&mut jb, &pkts, 310);
            let s = jb.stats();
            assert_eq!(s.lost, 43, "{s:?}");
            let st = stream(&out);
            let start = st.iter().position(|v| *v != 0).unwrap();
            let natural = natural_step(sig);
            let worst = max_step(&st[start + 200..]);
            assert!(
                worst <= natural * 3 / 2,
                "step {worst} vs natural {natural}"
            );
            // A concealed frame carries the signal at close to full level.
            let first = out.iter().position(Option::is_some).unwrap();
            let c = rms(out[first + 3].as_ref().unwrap());
            let g = rms(out[first + 2].as_ref().unwrap());
            assert!(c * 10 >= g * 7, "concealed rms {c} vs good {g}");
        }
    }

    #[test]
    fn concealment_decays_to_silence_and_goes_idle() {
        let mut jb = JitterBuffer::default();
        let pkts = send(20, 0, 0, voice, |_| Some(1));
        let out = run(&mut jb, &pkts, 40);
        let first = out.iter().position(Option::is_some).unwrap();
        let last = out.iter().rposition(Option::is_some).unwrap();
        assert_eq!(last - first + 1, 20 + 4, "four frames of tail");
        let tail: Vec<i64> = out[last - 3..=last]
            .iter()
            .map(|o| rms(o.as_ref().unwrap()))
            .collect();
        assert!(
            tail[0] > tail[1] && tail[1] > tail[2] && tail[2] > tail[3],
            "{tail:?}"
        );
        let end = out[last].unwrap();
        assert!(end[PLC_DELAY..].iter().all(|v| *v == 0));
        assert!(end.iter().all(|v| v.abs() < 600), "near silent: {end:?}");
        assert!(!jb.is_active());
        let s = jb.stats();
        assert_eq!((s.concealed, s.lost), (3, 0), "an underrun is not a loss");
        assert!(worst_step(&out) <= 2 * natural_step(voice));
    }

    #[test]
    fn reordered_frames_play_in_order() {
        let mut jb = JitterBuffer::default();
        // Each odd frame overtakes the even one before it.
        let pkts = send(200, 0, 0, marker, |k| Some(if k % 2 == 0 { 30 } else { 5 }));
        let out = run(&mut jb, &pkts, 220);
        let played = played_markers(&out);
        assert!(played.len() >= 195, "{}", played.len());
        assert_consecutive(&played);
        let s = jb.stats();
        assert_eq!((s.late, s.lost), (0, 0));
    }

    #[test]
    fn duplicates_are_dropped() {
        let mut jb = JitterBuffer::default();
        let mut pkts = send(100, 0, 0, marker, |_| Some(5));
        let dups: Vec<Pkt> = pkts
            .iter()
            .map(|p| Pkt {
                arrive: p.arrive + 17,
                ..p.clone()
            })
            .collect();
        pkts.extend(dups);
        let out = run(&mut jb, &pkts, 110);
        let played = played_markers(&out);
        assert_eq!(played.len(), 100);
        assert_consecutive(&played);
        let s = jb.stats();
        assert_eq!((s.received, s.late, s.lost), (100, 100, 0));
    }

    #[test]
    fn timestamps_wrap() {
        let mut jb = JitterBuffer::default();
        let pkts = send(100, 0, u32::MAX - 20 * 30 + 1, marker, |_| Some(5));
        let out = run(&mut jb, &pkts, 110);
        let played = played_markers(&out);
        assert_eq!(played.len(), 100);
        assert_consecutive(&played);
        let s = jb.stats();
        assert_eq!((s.received, s.late, s.lost), (100, 0, 0));
    }

    #[test]
    fn long_silence_then_restart() {
        let mut jb = JitterBuffer::default();
        let mut pkts = send(50, 0, 0, marker, |_| Some(5));
        // 10 s later the same call talks again; its clock ran on.
        pkts.extend(send(50, 11_000, 11_000, marker, |_| Some(5)));
        let out = run(&mut jb, &pkts, 700);
        let s = jb.stats();
        assert_eq!((s.received, s.late, s.lost), (100, 0, 0));
        assert!(!jb.is_active());
        // The second spurt starts 60 ms after its first frame is pushed and
        // plays out complete.
        let t0 = 11_000 / 20 + 1;
        let first = (t0..out.len()).find(|&t| out[t].is_some()).unwrap();
        assert_eq!(first, t0 + 3);
        let played: Vec<usize> = out[first..first + 50]
            .iter()
            .map(|o| marker_of(o.as_ref().unwrap()).unwrap())
            .collect();
        for (n, m) in played.iter().enumerate() {
            assert_eq!(*m, n % 16, "{played:?}");
        }
    }

    #[test]
    fn short_pause_keeps_timing() {
        // A new spurt 40 ms after the last one, before the buffer went idle,
        // plays exactly as if the gap had been audio.
        let mut jb = JitterBuffer::default();
        let mut pkts = send(50, 0, 0, voice, |_| Some(1));
        pkts.extend(send(50, 1040, 1040, voice, |_| Some(1)));
        let out = run(&mut jb, &pkts, 120);
        let first = out.iter().position(Option::is_some).unwrap();
        assert!(out[first..first + 102].iter().all(Option::is_some));
        // The two skipped slots count as lost: they are indistinguishable
        // from a burst loss.
        let s = jb.stats();
        assert_eq!((s.lost, s.late), (2, 0));
    }

    #[test]
    fn timestamp_jumps_reanchor() {
        for jump in [100_000u32, 0u32.wrapping_sub(100_000)] {
            let mut jb = JitterBuffer::default();
            let mut pkts = send(50, 0, 0, marker, |_| Some(5));
            pkts.extend(send(50, 1000, jump, marker, |_| Some(5)));
            let out = run(&mut jb, &pkts, 120);
            let s = jb.stats();
            assert_eq!(s.received, 100);
            assert!(s.late <= 3, "{s:?}"); // held frames of the old timeline
            assert_eq!(s.lost, 0);
            let played = played_markers(&out).len();
            assert!(played >= 96, "played {played}");
            assert!(s.target_ms <= DEFAULT_TARGET_MS);
        }
    }

    #[test]
    fn follows_clock_skew_both_ways() {
        // 60 s with the sender's clock 0.5 % fast, then 0.5 % slow.
        for (num, den) in [(199u32, 200u32), (201, 200)] {
            let mut jb = JitterBuffer::default();
            let pkts: Vec<Pkt> = (0..3000)
                .map(|k| Pkt {
                    arrive: k * FRAME_MS * num / den + 3,
                    ts: k * FRAME_MS,
                    data: frame_of(voice, k),
                })
                .collect();
            let mut max_depth = 0;
            run_with(&mut jb, &pkts, 3100, |t, jb| {
                if (100..2900).contains(&t) {
                    max_depth = max_depth.max(jb.stats().depth);
                }
            });
            let s = jb.stats();
            assert_eq!((s.late, s.lost), (0, 0), "{num}/{den}: {s:?}");
            assert!(max_depth <= 5, "{num}/{den}: depth {max_depth}");
            // A slow sender needs about one inserted frame per 200.
            assert!(s.concealed <= 25, "{num}/{den}: {s:?}");
        }
    }

    #[test]
    fn late_frames_and_outliers() {
        let mut jb = JitterBuffer::default();
        // Frame 30 is 500 ms late: lost in its slot, late on arrival, and
        // not taken as jitter.
        let pkts = send(100, 0, 0, voice, |k| Some(if k == 30 { 500 } else { 2 }));
        run(&mut jb, &pkts, 110);
        let s = jb.stats();
        assert_eq!((s.late, s.lost), (1, 1), "{s:?}");
        assert!(s.target_ms <= DEFAULT_TARGET_MS);
    }

    #[test]
    fn overflow_drops_the_oldest() {
        let mut jb = JitterBuffer::default();
        for k in 0..25u32 {
            jb.push(k * FRAME_MS, &frame_of(silence, k));
        }
        let s = jb.stats();
        assert_eq!((s.received, s.late, s.depth), (25, 5, MAX_FRAMES as u32));
    }

    #[test]
    fn long_payload_is_split_and_wraps() {
        let mut jb = JitterBuffer::new(20);
        assert_eq!(jb.stats().target_ms, MIN_TARGET_MS);
        jb.push(u32::MAX - 19, &[0xff; 320]);
        assert_eq!((jb.stats().received, jb.stats().depth), (2, 2));
    }

    #[test]
    fn pitch_estimate_finds_the_period() {
        for period in [40usize, 58, 73, 100, 120] {
            let mut plc = Plc::new();
            plc.alloc();
            for (i, s) in plc.hist.iter_mut().enumerate() {
                let ph = 2.0 * PI * i as f64 / period as f64;
                *s = (5000.0 * sin(ph) + 2000.0 * sin(2.0 * ph + 1.0)) as i16;
            }
            let p = plc.estimate_pitch();
            assert_eq!(p % period, 0, "period {period}: got {p}");
        }
        // Full scale (no overflow): a square wave with an 80-sample period.
        let mut plc = Plc::new();
        plc.alloc();
        for (i, s) in plc.hist.iter_mut().enumerate() {
            *s = if i % 80 < 40 { i16::MAX } else { i16::MIN };
        }
        assert_eq!(plc.estimate_pitch(), 80);
        // Silence: no correlation, longest period.
        let mut plc = Plc::new();
        plc.alloc();
        assert_eq!(plc.estimate_pitch(), PITCH_MAX);
    }

    #[test]
    fn per_leg_memory_is_bounded() {
        let total = core::mem::size_of::<JitterBuffer>()
            + MAX_FRAMES * core::mem::size_of::<Slot>()
            + HIST_LEN * core::mem::size_of::<i16>();
        assert!(total <= 4500, "{total} bytes per leg");
        // Nothing is allocated until the first frame.
        let mut jb = JitterBuffer::default();
        assert!(jb.slots.is_empty() && jb.plc.hist.is_empty());
        assert_eq!(jb.pop(), None);
        jb.push(0, &[0xff; FRAME_SAMPLES]);
        assert_eq!((jb.slots.len(), jb.plc.hist.len()), (MAX_FRAMES, HIST_LEN));
    }

    /// Pushes `pkts` and, at `unkey_at` ms, an UNKEY with timestamp
    /// `unkey_ts`; pops every 20 ms while active.
    fn run_unkey(
        pkts: &[Pkt],
        unkey_at: u32,
        unkey_ts: u32,
        ticks: u32,
    ) -> (JitterBuffer, Vec<Option<Pcm>>) {
        let mut jb = JitterBuffer::default();
        let mut pkts = pkts.to_vec();
        pkts.sort_by_key(|p| p.arrive);
        let mut out = Vec::new();
        let mut k = 0;
        let mut unkeyed = false;
        for t in 0..ticks {
            let now = t * FRAME_MS;
            while k < pkts.len() && pkts[k].arrive <= now {
                jb.push(pkts[k].ts, &pkts[k].data);
                k += 1;
            }
            if !unkeyed && unkey_at <= now {
                jb.end_spurt(unkey_ts);
                unkeyed = true;
            }
            out.push(if jb.is_active() { jb.pop() } else { None });
        }
        (jb, out)
    }

    #[test]
    fn unkey_ends_the_spurt_without_concealment() {
        // 20 frames (ts 0..=380), UNKEY at ts 400 right after the last.
        let pkts = send(20, 0, 0, voice, |_| Some(1));
        let (jb, out) = run_unkey(&pkts, 390, 400, 40);
        let s = jb.stats();
        assert_eq!((s.concealed, s.lost, s.late), (0, 0, 0), "{s:?}");
        let first = out.iter().position(Option::is_some).unwrap();
        let last = out.iter().rposition(Option::is_some).unwrap();
        // The 20 frames, then one frame with the faded 3.75 ms tail.
        assert_eq!(last - first + 1, 21);
        let tail = out[last].unwrap();
        assert!(
            tail[PLC_DELAY..].iter().all(|v| *v == 0),
            "silence after the tail"
        );
        assert!(!jb.is_active());
        assert!(worst_step(&out) <= 2 * natural_step(voice));
        // The same spurt without UNKEY is concealed and decays.
        let (jb, _) = run_unkey(&pkts, u32::MAX, 0, 40);
        assert_eq!(jb.stats().concealed, 3);
    }

    #[test]
    fn unkey_still_conceals_a_loss_before_it_and_drops_stragglers() {
        // Frame 10 lost mid-spurt; frame 19 overtaken by the UNKEY and
        // arriving after the spurt has ended.
        let pkts = send(20, 0, 0, voice, |k| match k {
            10 => None,
            19 => Some(200),
            _ => Some(1),
        });
        let (jb, out) = run_unkey(&pkts, 375, 400, 40);
        let s = jb.stats();
        assert_eq!((s.concealed, s.lost, s.late), (1, 1, 1), "{s:?}");
        assert!(!jb.is_active());
        // A new spurt after the UNKEY plays normally.
        let mut pkts2 = pkts.clone();
        pkts2.extend(send(20, 2000, 2000, voice, |_| Some(1)));
        let (jb, out2) = run_unkey(&pkts2, 375, 400, 140);
        assert_eq!(jb.stats().received, 18 + 20);
        assert!(out2.iter().flatten().count() > out.iter().flatten().count() + 19);
    }
}
