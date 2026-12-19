//! # asterism-dsp-dtmf: DTMF decoding from receive audio
//!
//! Finds DTMF digits (`0`–`9`, `*`, `#`, `A`–`D`) in 8 kHz, 16-bit audio,
//! one 20 ms frame ([`Pcm`], 160 samples) at a time. It is for a radio port
//! (issue #37): users send link commands (`*3<node>` and so on) from their
//! handhelds, the port decodes them from receive audio, and the digits go
//! to the same command collector as IAX2 DTMF. The same frames tell the port
//! when a tone is on, so it can keep DTMF off the outgoing link audio
//! ([`LinkMute`]).
//!
//! Sans-IO, `no_std`, no `alloc`, no `unsafe`, **no floating point** (the
//! ESP32-S2 has no FPU; like the rest of the audio path this is integer
//! DSP). A [`Decoder`] is under 1 KiB of state (plus a 410-byte
//! block on the stack while it analyses) and allocates nothing.
//!
//! ## How it decides
//!
//! Every 80 samples (10 ms, a *hop*) the decoder looks at the last
//! [`BLOCK_SAMPLES`] = 205 samples (25.6 ms, the classic DTMF block: its
//! 39 Hz bins resolve the 73 Hz between the closest rows), so blocks
//! overlap by 125 samples and each 20 ms frame ends exactly two of them. A
//! block is a Hamming-windowed Goertzel filter bank (Q15 window, Q14
//! coefficients, 32-bit state, 64-bit products) over the eight DTMF
//! frequencies. A block *matches* a digit only when all of these hold
//! (defaults in [`Config`]):
//!
//! 1. **Energy floor**: the strongest row and the strongest column each
//!    measure at least [`Config::min_level_db`] below a full-scale sine
//!    (default -36 dBFS, about -33 dBm0 on a μ-law path).
//! 2. **Twist**: the row tone (low group) may be up to
//!    [`Config::normal_twist_db`] (8 dB) louder than the column tone (high
//!    group), and the column up to [`Config::reverse_twist_db`] (6 dB)
//!    louder than the row ("normal" and "reverse" as in Asterisk's and
//!    spandsp's DTMF detectors).
//! 3. **Relative peak**: the chosen row beats each other row, and the
//!    chosen column each other column, by [`Config::relative_peak_db`]
//!    (10 dB).
//! 4. **Purity**: the two tones carry at least
//!    `-`[`Config::purity_db`] (-3 dB, half) of the block's windowed power.
//!    Speech spreads its power over many harmonics and formants; this check
//!    rejects most of it outright.
//! 5. **Second harmonics**: the energy at twice the row frequency is at
//!    least [`Config::row_harmonic_db`] below the row tone, and likewise
//!    for the column ([`Config::col_harmonic_db`]). A sine from a keypad has
//!    almost no second harmonic; voiced speech always has one. The row
//!    limit is lenient by default because 2 × 697 to 2 × 852 Hz lie within
//!    about 60 Hz of the column tones, whose leakage it would otherwise
//!    count as a harmonic.
//! 6. **Frequency**: each tone is within ±2.5 % of its nominal frequency,
//!    measured from the phase it advanced since the previous block (80
//!    samples earlier), not from its level. This is the ITU-T Q.24 style
//!    tolerance: tones within ±1.5 % are accepted and tones ±3.5 % off are
//!    rejected (`tests/detect.rs` checks both for all eight frequencies). For
//!    1477 and 1633 Hz a tone more than 50 Hz off aliases in phase, but by
//!    then it measures 15 dB or more down in its bin and fails the twist or
//!    purity check instead. Both blocks must be above the energy floor.
//!
//! ## Timing, debounce and events
//!
//! - A digit is reported once, when [`MIN_ON_BLOCKS`] (3) consecutive
//!   blocks match it: in practice tones of 40 ms or more are always
//!   reported and tones of 20 ms or less never are.
//! - It stays latched until [`MIN_GAP_BLOCKS`] (4) consecutive blocks do
//!   not match it: gaps of 40 ms or more always separate two presses of the
//!   same key, and gaps of 20 ms or less (a fade, a dropout, a short
//!   squelch hit) never do, so one key press gives exactly one digit. A
//!   different digit only counts once the first has been released.
//! - Reporting latency: a digit is reported about 40 ms after its tone
//!   starts (in the frame that ends the third matching block).
//! - [`DigitEvent::start_sample`] is the first sample of the first matching
//!   block, counted from the decoder's creation or [`Decoder::reset`]; the
//!   tone began 0 to 10 ms after it.
//!
//! ## Muting DTMF on the link
//!
//! [`FrameReport::tone`] is true for a frame in which a block matched any
//! digit, and while a digit is latched (up to about 42 ms past the tone's
//! end). A port that replaces each frame with silence when its own `tone`
//! is set leaks the start of every tone: a block needs about 16 ms of tone
//! before it matches, so up to 15 ms (120 samples, depending on where the
//! tone starts within the frame) of the onset goes out before the muting
//! starts. [`LinkMute`] delays link audio by one
//! frame (20 ms) and mutes a frame when it or the next one is flagged; then
//! no onset leaks (`tests/detect.rs` checks both). Speech that happens to
//! match one block (rare, and never reported as a digit) costs one muted
//! frame.
//!
//! ## How a radio port uses it
//!
//! `asterism-radio` runs it on every receive frame (before the software
//! squelch, and reset while the radio's squelch line is closed) and hands
//! the digits to the node's command handler; DTM-01 checks it through the
//! host's simulated radio. In outline:
//!
//! ```
//! use asterism_dsp_dtmf::{Decoder, LinkMute};
//! # let frames: [[i16; 160]; 2] = [[0; 160]; 2];
//! let mut dtmf = Decoder::new();
//! let mut mute = LinkMute::new();
//! for rx in &frames {
//!     let report = dtmf.push(rx);
//!     if let Some(d) = report.digit {
//!         // Hand `d.digit` (a char, as IAX2 DTMF arrives) to the command
//!         // collector, if this port may command at all (see below).
//!         let _ = d.digit;
//!     }
//!     let to_link = mute.push(rx, report.tone);
//!     # let _ = to_link;
//! }
//! ```
//!
//! Call [`Decoder::reset`] when the receiver squelches, so a tone cut by
//! the squelch tail cannot join one that follows.
//!
//! **Commands from RF must be conservative by default.** Anyone in range
//! can transmit DTMF, and a received digit says nothing about who sent it.
//! Until the permissions question in #37 is decided (everyone, or only
//! after a PIN), a radio port must not run link commands from decoded
//! digits unless its owner has turned that on explicitly; this crate only
//! decodes.
//!
//! ## Cost
//!
//! Per block: 205 window multiplies, the block power, and eight Goertzel
//! filters of 205 steps (one 32 × 32 → 64-bit multiply each); for a block
//! that passes the cheap checks, two more filters for the harmonics. About
//! 2,500 multiply-accumulate steps per block, 5,000 per frame: on the order
//! of 50,000 cycles per 20 ms frame on an ESP32 (about 0.2 ms at 240 MHz,
//! 1 % of one core). Not yet measured on a board.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod tables;

use asterism_core::jitter::{Pcm, FRAME_SAMPLES};

use tables::{COEF, COEF_2ND, DB_DOWN_Q32, HALF_WINDOW, HOP_COS, HOP_SIN, MAX_SLIP_COS, SIN};

/// Sample rate the decoder expects (Hz).
pub const SAMPLE_RATE: u32 = 8_000;
/// Samples in one analysis block (25.6 ms).
pub const BLOCK_SAMPLES: usize = 205;
/// Samples between the ends of two blocks (10 ms); two per 20 ms frame.
pub const HOP_SAMPLES: usize = 80;
/// Row (low group) frequencies, Hz.
pub const ROW_HZ: [u16; 4] = [697, 770, 852, 941];
/// Column (high group) frequencies, Hz.
pub const COL_HZ: [u16; 4] = [1209, 1336, 1477, 1633];
/// The keypad: `KEYPAD[row][column]`.
pub const KEYPAD: [[char; 4]; 4] = [
    ['1', '2', '3', 'A'],
    ['4', '5', '6', 'B'],
    ['7', '8', '9', 'C'],
    ['*', '0', '#', 'D'],
];
/// Consecutive matching blocks that report a digit.
pub const MIN_ON_BLOCKS: u8 = 3;
/// Consecutive non-matching blocks that release a latched digit.
pub const MIN_GAP_BLOCKS: u8 = 4;

const _: () = assert!(FRAME_SAMPLES % HOP_SAMPLES == 0);
const _: () = assert!(HALF_WINDOW.len() == BLOCK_SAMPLES.div_ceil(2));

/// Largest dB value a [`Config`] field may hold; larger values are treated
/// as this.
pub const MAX_DB: u8 = 60;

/// Detection thresholds, all in whole dB. See the crate docs for what each
/// check does. [`Config::DEFAULT`] is what [`Decoder::new`] uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Each tone must measure at least this many dB below a full-scale sine
    /// (a larger value accepts weaker tones). Default 36: -36 dBFS.
    pub min_level_db: u8,
    /// How much louder the row tone may be than the column tone. Default 8.
    pub normal_twist_db: u8,
    /// How much louder the column tone may be than the row tone. Default 6.
    /// A port that takes flat (not de-emphasised) discriminator audio sees
    /// the high group lifted by about 5 dB and may need more.
    pub reverse_twist_db: u8,
    /// How far the chosen row (column) must exceed every other row
    /// (column). Default 10.
    pub relative_peak_db: u8,
    /// How far the second harmonic of the row tone must be below it.
    /// Default 0 (lenient, see the crate docs).
    pub row_harmonic_db: u8,
    /// How far the second harmonic of the column tone must be below it.
    /// Default 10.
    pub col_harmonic_db: u8,
    /// The two tones must carry at least this many dB below the block's
    /// total (windowed) power. Default 3: half of it.
    pub purity_db: u8,
}

impl Config {
    /// The defaults.
    pub const DEFAULT: Config = Config {
        min_level_db: 36,
        normal_twist_db: 8,
        reverse_twist_db: 6,
        relative_peak_db: 10,
        row_harmonic_db: 0,
        col_harmonic_db: 10,
        purity_db: 3,
    };
}

impl Default for Config {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// A digit, reported once per key press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DigitEvent {
    /// `0`–`9`, `*`, `#` or `A`–`D` (upper case), as IAX2 DTMF frames carry
    /// it.
    pub digit: char,
    /// The first sample of the first block that matched, counted from the
    /// decoder's creation or last [`Decoder::reset`]. The tone began about
    /// 0 to 10 ms later.
    pub start_sample: u64,
}

/// What one frame produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FrameReport {
    /// A digit confirmed in this frame (at most one per frame).
    pub digit: Option<DigitEvent>,
    /// A DTMF tone is on in this frame (or a digit is still latched): keep
    /// this frame off the link.
    pub tone: bool,
}

/// The decoder. One per receive audio stream.
#[derive(Debug, Clone)]
pub struct Decoder {
    cfg: Config,
    /// Per-tone energy floor, in Goertzel units.
    floor: u64,
    /// The last [`BLOCK_SAMPLES`] samples.
    buf: [i16; BLOCK_SAMPLES],
    /// The previous block's complex bin outputs and energies.
    prev: [(i32, i32); 8],
    prev_e: [u64; 8],
    /// Blocks analysed since reset.
    blocks: u64,
    latched: Option<u8>,
    misses: u8,
    cand: Option<u8>,
    cand_hits: u8,
    cand_start: u64,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

/// The Hamming window value for sample `n` of a block (Q15).
fn window(n: usize) -> i32 {
    let i = if n < HALF_WINDOW.len() {
        n
    } else {
        BLOCK_SAMPLES - 1 - n
    };
    i32::from(HALF_WINDOW[i])
}

/// `(sum w, sum w^2)` over the window, Q15 and Q30.
const fn window_sums() -> (u64, u64) {
    let (mut s1, mut s2) = (0u64, 0u64);
    let mut n = 0;
    while n < BLOCK_SAMPLES {
        let i = if n < HALF_WINDOW.len() {
            n
        } else {
            BLOCK_SAMPLES - 1 - n
        };
        let w = HALF_WINDOW[i] as u64;
        s1 += w;
        s2 += w * w;
        n += 1;
    }
    (s1, s2)
}

const W_SUM: u64 = window_sums().0;
const W_SUM_SQ: u64 = window_sums().1;
/// Bin energy of a full-scale (amplitude 32767) sine exactly on frequency:
/// `(32767 / 2 * sum w / 32768)^2`.
const E_FULL_SCALE: u64 = {
    let a = 32767 * W_SUM / 65536;
    a * a
};

/// `x` lowered by `db` dB (power).
fn db_down(x: u128, db: u8) -> u128 {
    (x * u128::from(DB_DOWN_Q32[usize::from(db.min(MAX_DB))])) >> 32
}

/// Runs one Goertzel filter over a block; returns the last two states.
fn goertzel(x: &[i16; BLOCK_SAMPLES], coef: i32) -> (i32, i32) {
    let (mut s1, mut s2) = (0i32, 0i32);
    let c = i64::from(coef);
    for &v in x {
        // |s| stays below 2^24 for any input (|x| <= 2^15, 205 steps,
        // sin(w) > 0.5 for every bin), so the sum fits easily in i32.
        let s0 = i32::from(v) + ((c * i64::from(s1) + (1 << 13)) >> 14) as i32 - s2;
        s2 = s1;
        s1 = s0;
    }
    (s1, s2)
}

/// Bin energy from the last two states: `s1^2 + s2^2 - coef s1 s2`.
fn goertzel_energy(s1: i32, s2: i32, coef: i32) -> u64 {
    let (a, b) = (i64::from(s1), i64::from(s2));
    let cross = ((i64::from(coef) * a + (1 << 13)) >> 14) * b;
    (a * a + b * b - cross).max(0) as u64
}

/// Scales a complex value so both parts fit in 15 bits.
fn normalise((re, im): (i32, i32)) -> (i64, i64) {
    let m = re.unsigned_abs().max(im.unsigned_abs());
    let sh = (32 - m.leading_zeros()).saturating_sub(14);
    (i64::from(re >> sh), i64::from(im >> sh))
}

/// Whether bin `k`'s tone advanced, over one hop, the phase of a tone within
/// 2.5 % of the bin's frequency.
fn on_frequency(now: (i32, i32), prev: (i32, i32), k: usize) -> bool {
    let (a, b) = normalise(now);
    let (c, d) = normalise(prev);
    // now * conj(prev): the phase advanced over the hop.
    let (zr, zi) = (a * c + b * d, b * c - a * d);
    // Minus the advance of a tone exactly on frequency.
    let (hc, hs) = (i64::from(HOP_COS[k]), i64::from(HOP_SIN[k]));
    let rr = i128::from((zr * hc + zi * hs) >> 14);
    let ri = i128::from((zi * hc - zr * hs) >> 14);
    let m2 = rr * rr + ri * ri;
    if m2 == 0 {
        return false;
    }
    // |slip| <= max  <=>  rr >= |z| cos(max).
    let c = i128::from(MAX_SLIP_COS[k]);
    let lhs = (rr * rr) << 30;
    let rhs = m2 * c * c;
    if c >= 0 {
        rr > 0 && lhs >= rhs
    } else {
        rr >= 0 || lhs <= rhs
    }
}

/// Index of the largest value.
fn argmax(e: &[u64]) -> usize {
    let mut best = 0;
    for (i, &v) in e.iter().enumerate() {
        if v > e[best] {
            best = i;
        }
    }
    best
}

impl Decoder {
    /// A decoder with [`Config::DEFAULT`].
    pub const fn new() -> Self {
        Self::with_config(Config::DEFAULT)
    }

    /// A decoder with the given thresholds.
    pub const fn with_config(cfg: Config) -> Self {
        let db = if cfg.min_level_db > MAX_DB {
            MAX_DB
        } else {
            cfg.min_level_db
        };
        let floor = ((E_FULL_SCALE as u128 * DB_DOWN_Q32[db as usize] as u128) >> 32) as u64;
        Decoder {
            cfg,
            floor,
            buf: [0; BLOCK_SAMPLES],
            prev: [(0, 0); 8],
            prev_e: [0; 8],
            blocks: 0,
            latched: None,
            misses: 0,
            cand: None,
            cand_hits: 0,
            cand_start: 0,
        }
    }

    /// The thresholds in use.
    pub fn config(&self) -> &Config {
        &self.cfg
    }

    /// Forgets all audio and any digit in progress, and restarts the
    /// sample count. Call it when the receiver squelches.
    pub fn reset(&mut self) {
        *self = Self::with_config(self.cfg);
    }

    /// Samples taken since creation or the last [`Decoder::reset`].
    pub fn samples(&self) -> u64 {
        self.blocks * HOP_SAMPLES as u64
    }

    /// Whether a digit is latched (its tone is on, or ended less than
    /// [`MIN_GAP_BLOCKS`] blocks ago).
    pub fn tone_active(&self) -> bool {
        self.latched.is_some()
    }

    /// Takes one 20 ms frame of receive audio.
    pub fn push(&mut self, frame: &Pcm) -> FrameReport {
        let mut report = FrameReport::default();
        for hop in frame.chunks_exact(HOP_SAMPLES) {
            self.buf.copy_within(HOP_SAMPLES.., 0);
            self.buf[BLOCK_SAMPLES - HOP_SAMPLES..].copy_from_slice(hop);
            self.blocks += 1;
            let hit = self.analyse();
            report.tone |= hit.is_some();
            if let Some(ev) = self.track(hit) {
                report.digit.get_or_insert(ev);
            }
        }
        report.tone |= self.latched.is_some();
        report
    }

    /// Debounce: one block's match (or none) in, a confirmed digit out.
    fn track(&mut self, hit: Option<u8>) -> Option<DigitEvent> {
        let start = self.samples().saturating_sub(BLOCK_SAMPLES as u64);
        if hit.is_some() && hit == self.cand {
            self.cand_hits = self.cand_hits.saturating_add(1);
        } else {
            self.cand = hit;
            self.cand_hits = u8::from(hit.is_some());
            self.cand_start = start;
        }
        if let Some(l) = self.latched {
            if hit == Some(l) {
                self.misses = 0;
            } else {
                self.misses += 1;
                if self.misses >= MIN_GAP_BLOCKS {
                    self.latched = None;
                }
            }
        }
        match self.cand {
            Some(d) if self.latched.is_none() && self.cand_hits >= MIN_ON_BLOCKS => {
                self.latched = Some(d);
                self.misses = 0;
                Some(DigitEvent {
                    digit: KEYPAD[usize::from(d / 4)][usize::from(d % 4)],
                    start_sample: self.cand_start,
                })
            }
            _ => None,
        }
    }

    /// Analyses the block in `buf`: the digit it matches, as
    /// `row * 4 + column`, if every check passes.
    fn analyse(&mut self) -> Option<u8> {
        let mut xw = [0i16; BLOCK_SAMPLES];
        let mut power: u64 = 0;
        for (n, (o, &x)) in xw.iter_mut().zip(&self.buf).enumerate() {
            // |x w| < 2^30, so the result fits in i16.
            let v = (i32::from(x) * window(n) + (1 << 14)) >> 15;
            *o = v as i16;
            power += (v * v) as u64;
        }
        let mut y = [(0i32, 0i32); 8];
        let mut e = [0u64; 8];
        for k in 0..8 {
            let (s1, s2) = goertzel(&xw, COEF[k]);
            // y = s1 - e^{-jw} s2 = sum x[n] e^{jw(N-1-n)}.
            let re = s1 - ((i64::from(COEF[k]) * i64::from(s2) + (1 << 14)) >> 15) as i32;
            let im = ((i64::from(SIN[k]) * i64::from(s2) + (1 << 14)) >> 15) as i32;
            y[k] = (re, im);
            e[k] = (i64::from(re) * i64::from(re) + i64::from(im) * i64::from(im)) as u64;
        }
        let prev = core::mem::replace(&mut self.prev, y);
        let prev_e = core::mem::replace(&mut self.prev_e, e);

        let r = argmax(&e[..4]);
        let c = 4 + argmax(&e[4..]);
        let (er, ec) = (u128::from(e[r]), u128::from(e[c]));
        let cfg = &self.cfg;
        let floor = u128::from(self.floor);
        if er < floor || ec < floor {
            return None;
        }
        if ec < db_down(er, cfg.normal_twist_db) || er < db_down(ec, cfg.reverse_twist_db) {
            return None;
        }
        for (i, &v) in e.iter().enumerate() {
            let best = if i < 4 { (r, er) } else { (c, ec) };
            if i != best.0 && u128::from(v) > db_down(best.1, cfg.relative_peak_db) {
                return None;
            }
        }
        // Purity: (er + ec) / (power * G) with G = W_SUM^2 / (2 W_SUM_SQ),
        // the ratio of a pure tone's bin energy to its windowed power.
        let lhs = (er + ec) * 2 * u128::from(W_SUM_SQ);
        let rhs = u128::from(power) * u128::from(W_SUM) * u128::from(W_SUM);
        if lhs < db_down(rhs, cfg.purity_db) {
            return None;
        }
        for (k, ek, db) in [(r, er, cfg.row_harmonic_db), (c, ec, cfg.col_harmonic_db)] {
            let (s1, s2) = goertzel(&xw, COEF_2ND[k]);
            let h = u128::from(goertzel_energy(s1, s2, COEF_2ND[k]));
            if h > db_down(ek, db) {
                return None;
            }
        }
        for k in [r, c] {
            if prev_e[k] < self.floor || !on_frequency(y[k], prev[k], k) {
                return None;
            }
        }
        Some((r * 4 + (c - 4)) as u8)
    }
}

/// Keeps DTMF off the outgoing link audio, with no onset leak, at the cost
/// of one frame (20 ms) of delay.
///
/// Feed it every receive frame with its [`FrameReport::tone`]; it returns
/// the previous frame, or silence if that frame or this one was flagged.
/// Without it, muting each frame on its own flag lets up to 15 ms of each
/// tone's start through (see the crate docs).
#[derive(Debug, Clone)]
pub struct LinkMute {
    held: Pcm,
    held_tone: bool,
}

impl Default for LinkMute {
    fn default() -> Self {
        Self::new()
    }
}

impl LinkMute {
    /// Starts with one frame of silence held.
    pub const fn new() -> Self {
        LinkMute {
            held: [0; FRAME_SAMPLES],
            held_tone: false,
        }
    }

    /// Takes this frame and its flag; returns the frame to send now.
    pub fn push(&mut self, frame: &Pcm, tone: bool) -> Pcm {
        let out = if self.held_tone || tone {
            [0; FRAME_SAMPLES]
        } else {
            self.held
        };
        self.held = *frame;
        self.held_tone = tone;
        out
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use core::f64::consts::PI;

    fn close(table: &[i32], want: impl Iterator<Item = f64>) {
        for (i, (got, w)) in table.iter().zip(want).enumerate() {
            assert_eq!(*got, w.round() as i32, "entry {i}");
        }
    }

    fn freqs() -> impl Iterator<Item = f64> + Clone {
        ROW_HZ.iter().chain(&COL_HZ).map(|&f| f64::from(f))
    }

    #[test]
    fn tables_match_their_formulas() {
        let sr = f64::from(SAMPLE_RATE);
        let hop = HOP_SAMPLES as f64;
        for (n, &w) in HALF_WINDOW.iter().enumerate() {
            let want = 32767.0 * (0.54 - 0.46 * (2.0 * PI * n as f64 / 204.0).cos());
            assert_eq!(i32::from(w), want.round() as i32, "window {n}");
        }
        close(
            &COEF,
            freqs().map(|f| 2.0 * (2.0 * PI * f / sr).cos() * 16384.0),
        );
        close(&SIN, freqs().map(|f| (2.0 * PI * f / sr).sin() * 32768.0));
        close(
            &COEF_2ND,
            freqs().map(|f| 2.0 * (4.0 * PI * f / sr).cos() * 16384.0),
        );
        close(
            &HOP_COS,
            freqs().map(|f| (2.0 * PI * f * hop / sr).cos() * 16384.0),
        );
        close(
            &HOP_SIN,
            freqs().map(|f| (2.0 * PI * f * hop / sr).sin() * 16384.0),
        );
        close(
            &MAX_SLIP_COS,
            freqs().map(|f| (2.0 * PI * 0.025 * f * hop / sr).cos() * 32768.0),
        );
        for (d, &v) in DB_DOWN_Q32.iter().enumerate() {
            let want = 4294967296.0 * 10f64.powf(-(d as f64) / 10.0);
            assert_eq!(v, want.round() as u64, "dB {d}");
        }
    }

    #[test]
    fn full_scale_energy_matches_a_real_tone() {
        // A full-scale 1000 Hz sine, exactly a bin... use 697 Hz (not a
        // bin centre of the block, but the Goertzel is evaluated at it).
        let mut d = Decoder::new();
        let mut buf = [0i16; BLOCK_SAMPLES];
        for (n, s) in buf.iter_mut().enumerate() {
            *s = (32767.0 * (2.0 * PI * 697.0 * n as f64 / 8000.0).sin()).round() as i16;
        }
        d.buf = buf;
        d.analyse();
        let ratio = d.prev_e[0] as f64 / E_FULL_SCALE as f64;
        assert!((ratio - 1.0).abs() < 0.01, "{ratio}");
    }

    #[test]
    fn goertzel_state_stays_in_range_for_worst_case_input() {
        // Input that tracks the sign of the resonance drives the state
        // hardest; the products must not overflow and the result must stay
        // within the documented bound.
        for &coef in COEF.iter().chain(&COEF_2ND) {
            let w = (f64::from(coef) / 32768.0).acos();
            let mut x = [0i16; BLOCK_SAMPLES];
            for (n, v) in x.iter_mut().enumerate() {
                let s = ((BLOCK_SAMPLES - n) as f64 * w).sin();
                *v = if s >= 0.0 { i16::MAX } else { i16::MIN };
            }
            let (s1, s2) = goertzel(&x, coef);
            assert!(s1.unsigned_abs() < 1 << 24 && s2.unsigned_abs() < 1 << 24);
        }
    }
}
