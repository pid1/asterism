//! # asterism-dsp-cos: software COS with pre-roll and a kerchunk filter
//!
//! Handheld radios of the class Asterism targets have no carrier-operated
//! squelch (COS) output, so the node decides from the receive audio itself
//! when someone is transmitting (issue #34). This crate is that decision,
//! sans-IO: the caller feeds 8 kHz, 16-bit receive audio one 20 ms frame
//! ([`Pcm`], [`FRAME_SAMPLES`] samples) at a time and gets back, in order,
//! the [`Event`]s (opened, closed, burst rejected) and the frames to forward
//! to the links. Time is implied by the sample count: one push is 20 ms.
//! There are no clocks, no I/O, no allocation, no floating point (the
//! ESP32-S2 has no FPU) and no `unsafe`.
//!
//! ## What decides
//!
//! Every frame is measured once (its mean removed, then the energy and the
//! autocorrelation at lags 1 and 2) and classed:
//!
//! - **loud**: at or above [`Config::open_dbfs`] (default −40 dBFS) and not
//!   hiss;
//! - **present**: at or above [`Config::close_dbfs`] (default −43 dBFS: 3 dB
//!   of level hysteresis) and not hiss;
//! - **hiss**: an order-2 linear predictor fitted to the frame leaves more
//!   than [`Config::hiss_residual_q8`]/256 of its energy unexplained
//!   (default 90/256, about 0.35). Noise is unpredictable; voiced speech,
//!   tones and DTMF pairs are not. On the test signals white noise leaves
//!   about 1.0 and the band-limited noise an FM receiver makes with no
//!   carrier (a squelch tail, an open squelch; 300 Hz to 2.5 or 3 kHz) 0.4
//!   to 0.8, while voiced speech leaves a median of 0.07 and every DTMF
//!   digit at most 0.23. Fricatives leave a lot, but they sit inside words, where the hang
//!   time bridges them, and the pre-roll keeps one that starts a word.
//!   Noise band-limited below about 2 kHz is predictable enough to pass:
//!   a receiver with an audio filter that narrow needs its squelch line or
//!   a higher `open_dbfs`.
//!
//! Two optional per-frame inputs, [`Gates`], come from the radio port: the
//! radio's own squelch line and a tone-squelch decision (CTCSS, issue #38).
//! `Some(false)` from either makes the frame neither loud nor present: the
//! radio says there is no signal. `None` means "not available" and gates
//! nothing. With [`Config::trust_squelch`], an open squelch line alone makes
//! the frame loud and present, for radios whose squelch line is a real
//! carrier detect.
//!
//! ## Timing (defaults)
//!
//! Durations in [`Config`] are milliseconds, rounded up to whole frames.
//!
//! | Setting | Default | Frames | Meaning |
//! |---|---|---|---|
//! | [`open_ms`](Config::open_ms) | 60 ms | 3 | consecutive loud frames that start a burst |
//! | [`close_ms`](Config::close_ms) | 500 ms | 25 | consecutive frames not present that end it (hang time) |
//! | [`preroll_ms`](Config::preroll_ms) | 200 ms | 10 | audio kept from before the burst's first loud frame |
//! | [`min_burst_ms`](Config::min_burst_ms) | 300 ms | 15 | loud audio a burst needs before it reaches the links |
//!
//! ## Kerchunk filter and pre-roll: the design
//!
//! A burst becomes a transmission only once it has carried `min_burst_ms`
//! of loud audio (counted in loud frames since its first loud frame, not
//! wall time, so a click at key-up and a squelch tail at unkey a second
//! later do not add up to a transmission). Until then the burst is
//! *pending*: nothing reaches the links and every frame is kept in the
//! ring. If the burst ends first (`close_ms` with nothing present), it is
//! dropped with [`Event::Rejected`] and the links never key.
//!
//! When the burst qualifies, [`Event::Opened`] is emitted and the audio is
//! released **retroactively**, starting `preroll_ms` before the burst's
//! first loud frame, so the first syllable is kept. Nothing is ever lost or
//! reordered; the cost is latency. At the moment of opening the backlog is
//! the pre-roll plus the time the burst took to qualify: with the defaults
//! and continuous sound 200 + 300 ms, so the first frame released is 480 ms
//! (24 frames) old; with the gaps of real speech somewhat more. A burst
//! that outgrows the ring before it qualifies loses its oldest pre-roll
//! first. After a close, the next burst's pre-roll never reaches back past
//! the close.
//!
//! How that backlog leaves is [`Config::release`]:
//!
//! - [`Release::Paced`] (default): one frame out per frame in, so the links
//!   see real-time audio and no burst. The backlog then shrinks by catching
//!   up in pauses: while frames are waiting, one *quiet* frame (below
//!   `close_dbfs`) at or after the burst's first loud frame is skipped per
//!   push, so pauses between words play at double speed until the output
//!   is live. Loud audio and the pre-roll are never skipped. A talker with
//!   ordinary pauses is live within a few seconds; one who never pauses
//!   stays 480 ms behind for the whole transmission.
//! - [`Release::Burst`]: the whole backlog comes out in the push that
//!   opens, then frames are live. Use it only when the consumer paces
//!   frames itself: a peer's jitter buffer drops a 25-frame burst
//!   (Asterism's own holds at most 400 ms), and pushing a burst into the
//!   core's local leg queue (`Node::local_push`, 50 frames) just turns it
//!   into a constant delay with no catch-up.
//!
//! At close, frames still waiting are released at once, minus quiet ones
//! (the hang time's silence), and then [`Event::Closed`]. In paced mode the
//! backlog is normally gone long before.
//!
//! Hang-time audio that is released live goes to the links as it is,
//! including a squelch tail at unkey: a tail never opens a transmission or
//! extends one (it is hiss, not present), but once the output is live there
//! is no lookahead to drop it. A tail eliminator (hold a short delay and
//! drop hiss that no speech follows) would cost that delay; it is not
//! built.
//!
//! Turning the kerchunk filter off (`min_burst_ms: 0`) opens after
//! `open_ms` with a backlog of pre-roll plus `open_ms` (260 ms).
//!
//! ## How a radio port uses it
//!
//! ```
//! use asterism_dsp_cos::{Config, Cos, Event, Gates, Output};
//! # use asterism_core::jitter::{Pcm, FRAME_SAMPLES};
//! # let mut node_link_keyed = false;
//! # let mut forwarded = 0;
//! // One per receiver. It holds the ring (about 15 KiB with the default
//! // size), so a board keeps it in a static or a long-lived task.
//! let mut cos: Cos = Cos::new(Config::default()).expect("valid config");
//!
//! // Every 20 ms, with the frame from the codec or ADC:
//! # let frame: Pcm = [0; FRAME_SAMPLES];
//! let gates = Gates { squelch: None, tone: None }; // or the radio's lines
//! for out in cos.push(&frame, gates) {
//!     match out {
//!         Output::Event(Event::Opened) => node_link_keyed = true,
//!         Output::Frame(_pcm) => forwarded += 1, // node.local_push(leg, _pcm)
//!         Output::Event(Event::Closed) => node_link_keyed = false,
//!         Output::Event(Event::Rejected) => {} // a kerchunk: log, count
//!     }
//! }
//! # let _ = (node_link_keyed, forwarded);
//! ```
//!
//! Drain the iterator every time: what it has not yielded when the next
//! [`Cos::push`] starts is discarded, events included. [`Cos::level_db`]
//! and [`Cos::is_open`] are there for a level meter and status line; tune
//! the thresholds on the real radio from an idle channel's level.
//!
//! ## Cost
//!
//! Per frame: a sum over 160 samples, then one pass with three
//! multiply-accumulates per sample into 64-bit sums, a handful of 128-bit
//! operations and one division for the predictor, one 320-byte copy into
//! the ring and one out. An estimate (not measured on a board): 4,000 to
//! 8,000 cycles, under 0.2 % of one core at 240 MHz.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub use asterism_core::jitter::{Pcm, FRAME_MS, FRAME_SAMPLES};

/// Default ring size in frames (960 ms, 15 KiB): the pre-roll plus a
/// pending burst. See [`Cos`].
pub const DEFAULT_RING_FRAMES: usize = 48;

/// Lowest threshold [`Config`] accepts, dBFS.
pub const MIN_DBFS: i16 = -90;

/// `round(2^16 * 10^(-r/10))` for r = 0..9: dB to linear without floats.
const DB_TENTHS_Q16: [u64; 10] = [
    65536, 52057, 41350, 32846, 26090, 20724, 16462, 13076, 10387, 8250,
];

/// Full-scale sum of squares over one frame: 0 dBFS (a full-scale square
/// wave; a full-scale sine is −3 dBFS).
const FULL_SCALE_SUM: u64 = (FRAME_SAMPLES as u64) << 30;

/// How a backlog leaves once a burst opens. See the crate docs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Release {
    /// One frame out per frame in; the backlog drains by skipping quiet
    /// frames in pauses.
    #[default]
    Paced,
    /// The whole backlog in the push that opens, then live.
    Burst,
}

/// Thresholds and timing. All have the defaults issue #34 starts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Level a frame must reach to count as loud, dBFS (−40).
    pub open_dbfs: i16,
    /// Level a frame must reach to hold an open burst, dBFS (−43). Not above
    /// `open_dbfs`.
    pub close_dbfs: i16,
    /// Consecutive loud audio that starts a burst, ms (60).
    pub open_ms: u32,
    /// Consecutive audio not present that ends a burst, ms (500).
    pub close_ms: u32,
    /// Audio released from before the burst's first loud frame, ms (200).
    pub preroll_ms: u32,
    /// Loud audio a burst needs before it is released, ms (300); 0 turns
    /// the kerchunk filter off.
    pub min_burst_ms: u32,
    /// Hiss check: a frame whose order-2 linear prediction leaves more than
    /// this many 256ths of its energy is hiss, never loud or present (90,
    /// about 0.35; 256 or more never calls a frame hiss). `None` turns the
    /// check off.
    pub hiss_residual_q8: Option<u16>,
    /// An open squelch line alone makes a frame loud and present (false).
    pub trust_squelch: bool,
    /// How the backlog leaves once a burst opens ([`Release::Paced`]).
    pub release: Release,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            open_dbfs: -40,
            close_dbfs: -43,
            open_ms: 60,
            close_ms: 500,
            preroll_ms: 200,
            min_burst_ms: 300,
            hiss_residual_q8: Some(90),
            trust_squelch: false,
            release: Release::Paced,
        }
    }
}

/// Why [`Cos::new`] refused a [`Config`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    /// A threshold is above 0 dBFS or below [`MIN_DBFS`].
    LevelOutOfRange,
    /// `close_dbfs` is above `open_dbfs`.
    CloseAboveOpen,
    /// The ring cannot hold the pre-roll plus the shortest qualifying burst
    /// plus one frame.
    RingTooSmall,
}

/// Per-frame inputs besides the audio. `None`: not available.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Gates {
    /// The radio's own squelch line: `Some(true)` open, `Some(false)` closed.
    pub squelch: Option<bool>,
    /// An external tone-squelch decision (CTCSS, issue #38).
    pub tone: Option<bool>,
}

/// What happened to the burst.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// A burst qualified: key the links. Its frames follow.
    Opened,
    /// The transmission ended: unkey the links. Follows its last frame.
    Closed,
    /// A burst ended before qualifying (a kerchunk or a noise burst); none
    /// of it was released.
    Rejected,
}

/// One item from [`Cos::push`], in order.
// No allocation, so no box: the frame travels by value, as `Pcm` does
// everywhere in the core.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    /// An event.
    Event(Event),
    /// A frame to forward to the links.
    Frame(Pcm),
}

/// Where the detector is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// No burst.
    Idle,
    /// A burst that has not yet qualified; nothing released.
    Pending,
    /// A transmission: frames are being released.
    Open,
}

/// Measurements of the last frame pushed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Measure {
    /// Sum of squares about the frame's mean.
    pub energy: u64,
    /// Share of the energy an order-2 linear predictor leaves, in 256ths
    /// (0 = fully predictable, 256 = white noise; capped at 512; 0 for
    /// digital silence).
    pub residual_q8: u16,
    /// Counted as loud.
    pub loud: bool,
    /// Counted as present.
    pub present: bool,
    /// Counted as hiss.
    pub hiss: bool,
}

/// Thresholds as frame counts and sums of squares.
#[derive(Debug, Clone, Copy)]
struct Derived {
    open_sum: u64,
    close_sum: u64,
    open_frames: u32,
    close_frames: u32,
    preroll_frames: u64,
    min_burst_frames: u32,
}

/// Milliseconds to frames, rounded up.
pub const fn frames(ms: u32) -> u32 {
    ms.div_ceil(FRAME_MS)
}

/// Sum of squares over one frame at `dbfs` (−90..=0; the sign is ignored),
/// integer only.
/// Within 0.05 dB of the exact value.
pub const fn sum_at_dbfs(dbfs: i16) -> u64 {
    let att = dbfs.unsigned_abs() as u32;
    let mut v = (FULL_SCALE_SUM * DB_TENTHS_Q16[(att % 10) as usize]) >> 16;
    let mut q = att / 10;
    while q > 0 {
        v /= 10;
        q -= 1;
    }
    v
}

/// `round(4096 * log2(1 + i/16))` for i = 0..=16.
const LOG2_Q12: [u32; 17] = [
    0, 358, 696, 1016, 1319, 1607, 1882, 2145, 2396, 2637, 2869, 3092, 3307, 3514, 3715, 3908, 4096,
];

/// log2 of a non-zero value in Q12 (table and linear interpolation; within
/// 0.002 octave).
fn log2_q12(v: u64) -> i64 {
    let msb = 63 - v.leading_zeros();
    // The 12 bits after the top bit.
    let m = if msb >= 12 {
        (v >> (msb - 12)) & 0xfff
    } else {
        (v << (12 - msb)) & 0xfff
    } as u32;
    let (i, r) = ((m >> 8) as usize, m & 0xff);
    let frac = LOG2_Q12[i] + ((LOG2_Q12[i + 1] - LOG2_Q12[i]) * r + 128) / 256;
    i64::from(msb) * 4096 + i64::from(frac)
}

/// Level of a frame's sum of squares in dBFS, rounded to the nearest dB
/// (within 0.1 dB before rounding); `None` for digital silence.
pub fn dbfs_of_sum(sum: u64) -> Option<i16> {
    if sum == 0 {
        return None;
    }
    // 10 log10(2) = 3.0103 dB per octave = 12330 / 4096.
    let db_q12 = (log2_q12(sum) - log2_q12(FULL_SCALE_SUM)) * 12330 / 4096;
    Some(((db_q12 + 2048).div_euclid(4096)) as i16)
}

/// Order-2 linear prediction residual over energy, in 256ths, from the
/// autocorrelation `r0`, `r1`, `r2`, capped at 512. 0 for `r0 == 0`.
///
/// With `det = r0² − r1²`, the residual energy is
/// `(r0³ − 2·r0·r1² + 2·r1²·r2 − r0·r2²) / det`.
fn residual_q8(r0: i64, r1: i64, r2: i64) -> u16 {
    if r0 <= 0 {
        return 0;
    }
    // Scale so r0 < 2^31: the cubes then fit i128 with room to spare.
    let shift = 64 - r0.leading_zeros();
    let shift = shift.saturating_sub(31);
    let (r0, r1, r2) = (
        i128::from(r0 >> shift),
        i128::from(r1 >> shift),
        i128::from(r2 >> shift),
    );
    let det = r0 * r0 - r1 * r1;
    if r0 == 0 || det <= 0 {
        // Perfectly predictable from one lag (a constant after scaling).
        return 0;
    }
    let num = r0 * r0 * r0 - 2 * r0 * r1 * r1 + 2 * r1 * r1 * r2 - r0 * r2 * r2;
    let q = (num.max(0) * 256) / (r0 * det);
    q.min(512) as u16
}

/// The detector. `N` is the ring size in frames ([`DEFAULT_RING_FRAMES`]):
/// it holds the pre-roll and a pending burst, `N × 322` bytes. A pending
/// burst that outgrows it loses its oldest pre-roll first, then its onset.
#[derive(Debug, Clone)]
pub struct Cos<const N: usize = DEFAULT_RING_FRAMES> {
    config: Config,
    d: Derived,
    ring: [Pcm; N],
    /// Per slot: below `close_dbfs` (may be skipped when catching up).
    quiet: [bool; N],
    /// Frames written so far (index of the next one).
    head: u64,
    /// Oldest frame kept.
    tail: u64,
    /// Next frame to release.
    out: u64,
    /// Frames before this may be released in the current step.
    release_end: u64,
    /// Drop quiet frames (at or after `onset`) in the current release.
    drop_quiet: bool,
    /// First loud frame of the current burst.
    onset: u64,
    phase: Phase,
    /// Consecutive loud frames (idle).
    run: u32,
    /// Loud frames since onset (pending).
    voiced: u32,
    /// Consecutive frames not present (pending, open).
    gap: u32,
    lead: Option<Event>,
    trail: Option<Event>,
    last: Measure,
}

impl<const N: usize> Cos<N> {
    /// A detector with `config`, idle, its ring empty.
    pub fn new(config: Config) -> Result<Self, ConfigError> {
        let level_ok = |db: i16| (MIN_DBFS..=0).contains(&db);
        if !level_ok(config.open_dbfs) || !level_ok(config.close_dbfs) {
            return Err(ConfigError::LevelOutOfRange);
        }
        if config.close_dbfs > config.open_dbfs {
            return Err(ConfigError::CloseAboveOpen);
        }
        let open_frames = frames(config.open_ms).max(1);
        let d = Derived {
            open_sum: sum_at_dbfs(config.open_dbfs),
            close_sum: sum_at_dbfs(config.close_dbfs),
            open_frames,
            close_frames: frames(config.close_ms).max(1),
            preroll_frames: u64::from(frames(config.preroll_ms)),
            min_burst_frames: frames(config.min_burst_ms),
        };
        let needed = d.preroll_frames + u64::from(d.min_burst_frames.max(open_frames)) + 1;
        if (N as u64) < needed {
            return Err(ConfigError::RingTooSmall);
        }
        Ok(Cos {
            config,
            d,
            ring: [[0; FRAME_SAMPLES]; N],
            quiet: [true; N],
            head: 0,
            tail: 0,
            out: 0,
            release_end: 0,
            drop_quiet: false,
            onset: 0,
            phase: Phase::Idle,
            run: 0,
            voiced: 0,
            gap: 0,
            lead: None,
            trail: None,
            last: Measure::default(),
        })
    }

    /// The configuration in use.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Back to idle with an empty ring, as if new.
    pub fn reset(&mut self) {
        // Field by field: a whole new value would put the ring on the stack.
        self.quiet = [true; N];
        self.head = 0;
        self.tail = 0;
        self.out = 0;
        self.release_end = 0;
        self.drop_quiet = false;
        self.onset = 0;
        self.phase = Phase::Idle;
        self.run = 0;
        self.voiced = 0;
        self.gap = 0;
        self.lead = None;
        self.trail = None;
        self.last = Measure::default();
    }

    /// Where the detector is.
    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// True while a transmission is open (between [`Event::Opened`] and
    /// [`Event::Closed`]).
    pub fn is_open(&self) -> bool {
        self.phase == Phase::Open
    }

    /// Frames received but not yet released while open: the extra latency
    /// in frames (0 when live). 0 when not open.
    pub fn backlog_frames(&self) -> u32 {
        if self.phase == Phase::Open {
            (self.head - self.out.min(self.head)) as u32
        } else {
            0
        }
    }

    /// Measurements of the last frame pushed.
    pub fn measure(&self) -> Measure {
        self.last
    }

    /// Level of the last frame pushed, dBFS (nearest dB), `None`
    /// for digital silence. For a level meter and for tuning.
    pub fn level_db(&self) -> Option<i16> {
        dbfs_of_sum(self.last.energy)
    }

    /// Feeds one 20 ms frame. Returns the outputs of this step, in order:
    /// at most one leading [`Event::Opened`], the frames to forward, at most
    /// one trailing [`Event::Closed`] or [`Event::Rejected`]. Drain it
    /// before the next push.
    pub fn push(&mut self, frame: &Pcm, gates: Gates) -> Outputs<'_, N> {
        // Discard what the last step's caller did not take.
        self.lead = None;
        self.trail = None;
        self.out = self.out.max(self.release_end);
        self.drop_quiet = false;

        let m = self.analyse(frame, gates);
        self.last = m;

        let slot = (self.head % N as u64) as usize;
        self.ring[slot] = *frame;
        self.quiet[slot] = m.energy < self.d.close_sum;
        self.head += 1;
        if self.head - self.tail > N as u64 {
            self.tail = self.head - N as u64;
        }

        match self.phase {
            Phase::Idle => {
                self.run = if m.loud { self.run + 1 } else { 0 };
                let keep = self.d.preroll_frames + u64::from(self.run);
                self.tail = self.tail.max(self.head.saturating_sub(keep));
                self.out = self.head;
                self.release_end = self.head;
                if self.run >= self.d.open_frames {
                    self.phase = Phase::Pending;
                    self.onset = self.head - u64::from(self.run);
                    self.voiced = self.run;
                    self.gap = 0;
                    self.try_open();
                }
            }
            Phase::Pending => {
                self.out = self.head;
                self.release_end = self.head;
                if m.loud {
                    self.voiced += 1;
                }
                self.gap = if m.present { 0 } else { self.gap + 1 };
                if self.gap >= self.d.close_frames {
                    self.phase = Phase::Idle;
                    self.run = 0;
                    self.trail = Some(Event::Rejected);
                } else {
                    self.try_open();
                }
            }
            Phase::Open => {
                self.out = self.out.max(self.tail);
                self.gap = if m.present { 0 } else { self.gap + 1 };
                if self.gap >= self.d.close_frames {
                    self.release_end = self.head;
                    self.drop_quiet = true;
                    self.trail = Some(Event::Closed);
                    self.phase = Phase::Idle;
                    self.run = 0;
                    // Everything so far is handled: the next burst's
                    // pre-roll starts after this.
                    self.tail = self.head;
                } else {
                    self.step_open();
                }
            }
        }
        Outputs { cos: self }
    }

    /// Pending: open if the burst has qualified.
    fn try_open(&mut self) {
        if self.voiced < self.d.min_burst_frames {
            return;
        }
        self.phase = Phase::Open;
        self.gap = 0;
        self.lead = Some(Event::Opened);
        self.out = self.tail;
        match self.config.release {
            Release::Paced => self.release_end = self.out + 1,
            Release::Burst => self.release_end = self.head,
        }
    }

    /// Open, still going: release this step's frames.
    fn step_open(&mut self) {
        match self.config.release {
            Release::Burst => self.release_end = self.head,
            Release::Paced => {
                // Catch up: skip one quiet frame of the burst while behind.
                let i = self.out;
                if self.head - i > 1 && i >= self.onset && self.quiet[(i % N as u64) as usize] {
                    self.out += 1;
                }
                self.release_end = self.out + 1;
            }
        }
    }

    /// Measures and classes one frame.
    fn analyse(&self, frame: &Pcm, gates: Gates) -> Measure {
        let sum: i32 = frame.iter().map(|&s| i32::from(s)).sum();
        let mean = sum / FRAME_SAMPLES as i32;
        // Mean removed, |x| <= 65535, so each product fits i64 easily.
        let (mut r0, mut r1, mut r2) = (0i64, 0i64, 0i64);
        let (mut x1, mut x2) = (0i64, 0i64);
        for (n, &s) in frame.iter().enumerate() {
            let x = i64::from(i32::from(s) - mean);
            r0 += x * x;
            if n >= 1 {
                r1 += x * x1;
            }
            if n >= 2 {
                r2 += x * x2;
            }
            x2 = x1;
            x1 = x;
        }
        let energy = r0 as u64;
        let residual_q8 = residual_q8(r0, r1, r2);
        let hiss = match self.config.hiss_residual_q8 {
            Some(t) => residual_q8 > t,
            None => false,
        };
        let gated = gates.squelch != Some(false) && gates.tone != Some(false);
        let trusted = self.config.trust_squelch && gates.squelch == Some(true) && gated;
        let audible = gated && !hiss;
        Measure {
            energy,
            residual_q8,
            loud: trusted || (audible && energy >= self.d.open_sum),
            present: trusted || (audible && energy >= self.d.close_sum),
            hiss,
        }
    }

    fn next_output(&mut self) -> Option<Output> {
        if let Some(e) = self.lead.take() {
            return Some(Output::Event(e));
        }
        while self.out < self.release_end {
            let i = self.out;
            self.out += 1;
            let slot = (i % N as u64) as usize;
            if self.drop_quiet && i >= self.onset && self.quiet[slot] {
                continue;
            }
            return Some(Output::Frame(self.ring[slot]));
        }
        self.trail.take().map(Output::Event)
    }
}

impl Default for Cos<DEFAULT_RING_FRAMES> {
    fn default() -> Self {
        // The default config fits the default ring (10 + 15 + 1 <= 48).
        match Self::new(Config::default()) {
            Ok(c) => c,
            Err(_) => unreachable!(),
        }
    }
}

/// The outputs of one [`Cos::push`], in order. Yields frames by value.
#[must_use = "drain the outputs: what is not taken before the next push is discarded"]
#[derive(Debug)]
pub struct Outputs<'a, const N: usize> {
    cos: &'a mut Cos<N>,
}

impl<const N: usize> Iterator for Outputs<'_, N> {
    type Item = Output;
    fn next(&mut self) -> Option<Output> {
        self.cos.next_output()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ms_round_up_to_frames() {
        assert_eq!(frames(0), 0);
        assert_eq!(frames(1), 1);
        assert_eq!(frames(20), 1);
        assert_eq!(frames(60), 3);
        assert_eq!(frames(61), 4);
        assert_eq!(frames(500), 25);
    }

    #[test]
    fn full_scale_is_zero_dbfs() {
        assert_eq!(sum_at_dbfs(0), FULL_SCALE_SUM);
        assert_eq!(dbfs_of_sum(FULL_SCALE_SUM), Some(0));
        assert_eq!(dbfs_of_sum(0), None);
    }

    #[test]
    fn config_validation() {
        let ok = Cos::<DEFAULT_RING_FRAMES>::new(Config::default());
        assert!(ok.is_ok());
        let bad = |c: Config| Cos::<DEFAULT_RING_FRAMES>::new(c).err();
        let d = Config::default();
        assert_eq!(
            bad(Config { open_dbfs: 1, ..d }),
            Some(ConfigError::LevelOutOfRange)
        );
        assert_eq!(
            bad(Config {
                close_dbfs: -91,
                ..d
            }),
            Some(ConfigError::LevelOutOfRange)
        );
        assert_eq!(
            bad(Config {
                close_dbfs: -30,
                ..d
            }),
            Some(ConfigError::CloseAboveOpen)
        );
        assert_eq!(
            bad(Config {
                preroll_ms: 700,
                ..d
            }),
            Some(ConfigError::RingTooSmall)
        );
        // 10 + 15 + 1 = 26 frames is the least the defaults need.
        assert!(Cos::<26>::new(d).is_ok());
        assert_eq!(Cos::<25>::new(d).err(), Some(ConfigError::RingTooSmall));
    }
}
