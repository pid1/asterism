//! The CTCSS decoder: decimate to 1 kHz, Goertzel on the tone and its two
//! neighbours over a sliding window, thresholds with hysteresis.

use asterism_core::jitter::{Pcm, FRAME_SAMPLES};

use crate::fixed::{
    cos_q30, round_frac, Cascade, Coefs, AMPLITUDE_FOR_DB, MAX_DB, MAX_MARGIN_DB, PI_Q30,
    POWER_RATIO_Q8_FOR_DB, SAMPLE_FRAC_BITS,
};
use crate::tones::Tone;
use crate::SAMPLE_RATE;

/// Decimation factor: 8 kHz in, 1 kHz into the detector.
pub const DECIMATION: usize = 8;
/// The detector's sample rate, Hz.
pub const DETECTOR_RATE: u32 = SAMPLE_RATE / DECIMATION as u32;
/// Detector samples per 20 ms frame.
const DECIMATED_PER_FRAME: usize = FRAME_SAMPLES / DECIMATION;

/// Shortest window [`DecoderConfig::window_ms`] accepts.
pub const MIN_WINDOW_MS: u16 = 200;
/// Longest window, and the default. At 1 kHz one sample is one ms.
pub const MAX_WINDOW_MS: u16 = 250;
/// Default margin of the tone over each neighbour, dB.
pub const DEFAULT_MARGIN_DB: u8 = 3;
/// Default absolute floor: the tone's peak no more than 40 dB below full
/// scale.
pub const DEFAULT_FLOOR_DB: u8 = 40;
/// Default share of the window's energy the tone must hold, percent.
pub const DEFAULT_MIN_SHARE_PCT: u8 = 25;
/// Default number of consecutive passing frames before "present".
pub const DEFAULT_OPEN_FRAMES: u8 = 2;
/// Default number of consecutive failing frames before "absent".
pub const DEFAULT_CLOSE_FRAMES: u8 = 2;

/// The anti-alias low-pass ahead of the decimator: a 6th-order Chebyshev
/// type I filter at 8 kHz, 0.5 dB ripple up to 260 Hz, −13 dB at 300 Hz,
/// −37 dB at 400 Hz, −51 dB at 500 Hz and over 75 dB down from 746 Hz,
/// the lowest frequency that folds onto the CTCSS band at 1 kHz. Three
/// sections in Q28, each normalised to unity gain at DC, lowest Q first;
/// designed by bilinear transform with prewarping.
pub(crate) const ANTI_ALIAS_LPF: [Coefs; 3] = [
    [416_962, 833_923, 416_962, -505_155_655, 238_388_045],
    [1_583_947, 3_167_893, 1_583_947, -508_300_712, 246_201_042],
    [2_807_983, 5_615_966, 2_807_983, -517_318_184, 260_114_659],
];

/// DC blocker pole at 1 kHz, Q15 (0.98: corner near 3 Hz, settles in
/// about 50 ms).
const DC_POLE_Q15: i32 = 32_113;

/// Decoder settings. Defaults: [`DecoderConfig::new`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecoderConfig {
    /// The tone to detect.
    pub tone: Tone,
    /// Sliding window, ms (200 to 250; default 250). Longer separates
    /// close tones better; shorter answers sooner.
    pub window_ms: u16,
    /// How far the tone must stand above each neighbouring table tone, in
    /// dB of power (0 to 20; default 3).
    pub margin_db: u8,
    /// Absolute floor: the tone's peak must be no more than this many dB
    /// below full scale (0 to 60; default 40, a peak of 328). Received
    /// tones normally sit 20 to 25 dB below full scale.
    pub floor_db: u8,
    /// Share of all the energy in the detector's band (below about 300 Hz)
    /// the tone must hold over the window, percent (1 to 100; default 25).
    /// This is what keeps noise and speech out.
    pub min_share_pct: u8,
    /// Consecutive frames that must pass before the decoder says
    /// "present" (1 to 10; default 2).
    pub open_frames: u8,
    /// Consecutive frames that must fail the relaxed test before the
    /// decoder says "absent" (1 to 10; default 2).
    pub close_frames: u8,
}

impl DecoderConfig {
    /// `tone` with the default window, margin, floor, share and hysteresis.
    pub const fn new(tone: Tone) -> Self {
        Self {
            tone,
            window_ms: MAX_WINDOW_MS,
            margin_db: DEFAULT_MARGIN_DB,
            floor_db: DEFAULT_FLOOR_DB,
            min_share_pct: DEFAULT_MIN_SHARE_PCT,
            open_frames: DEFAULT_OPEN_FRAMES,
            close_frames: DEFAULT_CLOSE_FRAMES,
        }
    }
}

/// What the detector measured over the window at the end of the last
/// frame. Powers are Goertzel powers, `|X|²` over the window in sample
/// units; a steady sine of peak `A` exactly on a bin gives `(A·N/2)²`
/// for an `N`-sample window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Measurement {
    /// Power at the configured tone.
    pub tone: u64,
    /// Power at the neighbour below.
    pub below: u64,
    /// Power at the neighbour above.
    pub above: u64,
    /// Power at the configured tone over each quarter of the window,
    /// oldest first (a steady tone puts a sixteenth of [`Self::tone`] in
    /// each).
    pub tone_quarters: [u64; 4],
    /// Energy in the window, `Σ x²`.
    pub energy: u64,
    /// Window length in detector samples.
    pub window: u16,
}

impl Measurement {
    /// The tone's share of the window's energy, percent (100 for a clean
    /// tone, near 0 for noise).
    pub fn share_pct(&self) -> u32 {
        let denom = u128::from(self.window) * u128::from(self.energy);
        if denom == 0 {
            return 0;
        }
        (u128::from(self.tone) * 200 / denom).min(100) as u32
    }

    /// The tone's estimated peak amplitude in 8 kHz sample units.
    pub fn tone_amplitude(&self) -> u32 {
        if self.window == 0 {
            return 0;
        }
        (isqrt(self.tone) * 2 / u64::from(self.window)) as u32
    }
}

/// The decoder's verdict after one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Detection {
    /// The tone is present (after hysteresis).
    pub present: bool,
    /// `present` changed with this frame.
    pub changed: bool,
}

/// Detects one CTCSS tone in receive audio, one 20 ms frame at a time.
///
/// Sans-IO: feed it every received frame (8 kHz, the radio's flat or
/// de-emphasised receive audio, before any voice high-pass) while the
/// carrier is up, and use [`Detection::present`] to gate the receiver.
/// Feed it silence, or [`Decoder::reset`] it, when the carrier drops.
#[derive(Debug, Clone)]
pub struct Decoder {
    config: DecoderConfig,
    lpf: Cascade<3>,
    dc_x1: i32,
    dc_y1: i32,
    ring: [i16; MAX_WINDOW_MS as usize],
    pos: usize,
    energy: i64,
    coef: [i64; 3],
    floor_power: i64,
    margin_q8: i64,
    present: bool,
    run: u8,
    last: Measurement,
}

impl Decoder {
    /// A new decoder, tone absent. Out-of-range settings are clamped.
    pub fn new(config: DecoderConfig) -> Self {
        let config = DecoderConfig {
            window_ms: config.window_ms.clamp(MIN_WINDOW_MS, MAX_WINDOW_MS),
            margin_db: config.margin_db.min(MAX_MARGIN_DB as u8),
            floor_db: config.floor_db.min(MAX_DB as u8),
            min_share_pct: config.min_share_pct.clamp(1, 100),
            open_frames: config.open_frames.clamp(1, 10),
            close_frames: config.close_frames.clamp(1, 10),
            ..config
        };
        let (below, above) = config.tone.neighbours_tenths();
        let n = i64::from(config.window_ms);
        let floor_amp = i64::from(AMPLITUDE_FOR_DB[usize::from(config.floor_db)]);
        let half = floor_amp * n / 2;
        Self {
            config,
            lpf: Cascade::new(&ANTI_ALIAS_LPF),
            dc_x1: 0,
            dc_y1: 0,
            ring: [0; MAX_WINDOW_MS as usize],
            pos: 0,
            energy: 0,
            coef: [
                goertzel_coef(config.tone.tenths()),
                goertzel_coef(below),
                goertzel_coef(above),
            ],
            floor_power: half * half,
            margin_q8: POWER_RATIO_Q8_FOR_DB[usize::from(config.margin_db)],
            present: false,
            run: 0,
            last: Measurement::default(),
        }
    }

    /// The settings in use (after clamping).
    pub fn config(&self) -> DecoderConfig {
        self.config
    }

    /// True while the tone is present.
    pub fn is_present(&self) -> bool {
        self.present
    }

    /// The last frame's measurement (for a level meter or diagnostics).
    pub fn measurement(&self) -> Measurement {
        self.last
    }

    /// Forgets all audio: tone absent, window empty.
    pub fn reset(&mut self) {
        *self = Self::new(self.config);
    }

    /// One received frame. Returns the verdict for the window ending with
    /// it.
    pub fn process(&mut self, frame: &Pcm) -> Detection {
        for chunk in frame.chunks_exact(DECIMATION) {
            let mut y = 0;
            for &x in chunk {
                y = self.lpf.step(i32::from(x) << SAMPLE_FRAC_BITS);
            }
            let d = self.dc_block(y);
            self.push(d);
        }
        debug_assert_eq!(frame.len() / DECIMATION, DECIMATED_PER_FRAME);
        self.last = self.measure();
        let (pass, hold) = self.judge(&self.last);
        let was = self.present;
        if self.present {
            if hold {
                self.run = 0;
            } else {
                self.run += 1;
                if self.run >= self.config.close_frames {
                    self.present = false;
                    self.run = 0;
                }
            }
        } else if pass {
            self.run += 1;
            if self.run >= self.config.open_frames {
                self.present = true;
                self.run = 0;
            }
        } else {
            self.run = 0;
        }
        Detection {
            present: self.present,
            changed: self.present != was,
        }
    }

    /// First-order DC blocker at 1 kHz on a sample with fractional bits;
    /// returns an integer sample.
    fn dc_block(&mut self, x: i32) -> i16 {
        let fb = ((i64::from(DC_POLE_Q15) * i64::from(self.dc_y1) + (1 << 14)) >> 15) as i32;
        let y = x.saturating_sub(self.dc_x1).saturating_add(fb);
        self.dc_x1 = x;
        self.dc_y1 = y;
        round_frac(y).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
    }

    fn push(&mut self, x: i16) {
        let n = usize::from(self.config.window_ms);
        // The sample leaving the window (n samples back) and the new one.
        let old = self.ring[(self.pos + MAX_WINDOW_MS as usize - n) % MAX_WINDOW_MS as usize];
        self.energy += i64::from(x) * i64::from(x) - i64::from(old) * i64::from(old);
        self.ring[self.pos] = x;
        self.pos = (self.pos + 1) % MAX_WINDOW_MS as usize;
    }

    /// The ring's samples from `count` samples before the newest, oldest
    /// first, as at most two slices (no division per sample).
    fn recent(&self, count: usize) -> (&[i16], &[i16]) {
        let len = MAX_WINDOW_MS as usize;
        let start = (self.pos + len - count) % len;
        if start + count <= len {
            (&self.ring[start..start + count], &[])
        } else {
            (&self.ring[start..], &self.ring[..start + count - len])
        }
    }

    fn measure(&self) -> Measurement {
        let n = usize::from(self.config.window_ms);
        let quarter = n / 4;
        let power = |coef: i64, count: usize, skip_newest: usize| {
            let (a, b) = self.recent(count + skip_newest);
            let samples = a.iter().chain(b).take(count);
            goertzel(coef, samples)
        };
        Measurement {
            tone: power(self.coef[0], n, 0),
            below: power(self.coef[1], n, 0),
            above: power(self.coef[2], n, 0),
            tone_quarters: core::array::from_fn(|q| {
                power(self.coef[0], quarter, (3 - q) * quarter)
            }),
            energy: self.energy.max(0) as u64,
            window: self.config.window_ms,
        }
    }

    /// `(pass, hold)`: whether the window passes the full test (to open:
    /// floor, margin, share, and a steady level through the window),
    /// and the relaxed one (to stay open: half the share, 6 dB under the
    /// floor, at least as strong as both neighbours, and still in the
    /// newest quarter).
    fn judge(&self, m: &Measurement) -> (bool, bool) {
        let tone = m.tone as i64;
        let strongest_neighbour = m.below.max(m.above) as i64;
        let n = i64::from(m.window);
        let share_lhs = tone * 200; // 2·P / (N·E) in percent
        let share_rhs = i64::from(self.config.min_share_pct) * n * m.energy as i64;
        // A steady tone puts a sixteenth of the window's power in each
        // quarter. To open, the newer two quarters must each hold half to
        // twice that (within 3 dB) and the older two a sixteenth to twice
        // that (a tone that started during the window has not filled them
        // yet): steady now, present throughout.
        let q = m.tone_quarters.map(|x| x as i64 * 16);
        let steady = q.iter().all(|&x| x <= 2 * tone)
            && q[2] * 2 >= tone
            && q[3] * 2 >= tone
            && q[0] * 16 >= tone
            && q[1] * 16 >= tone;
        let pass = tone >= self.floor_power
            && tone * 256 >= self.margin_q8 * strongest_neighbour
            && share_lhs >= share_rhs
            && steady;
        // To stay open the tone must still be in the newest quarter (at
        // least a quarter of its steady share, −6 dB), so a tone that
        // stops is let go in about a quarter of the window, not a whole one.
        let hold = tone * 4 >= self.floor_power
            && tone >= strongest_neighbour
            && share_lhs * 2 >= share_rhs
            && q[3] * 4 >= tone;
        (pass, hold)
    }
}

/// `2 cos(2π f / 1000)` in Q30 for `f` in tenths of a hertz (up to 500 Hz).
pub(crate) const fn goertzel_coef(tenths: u16) -> i64 {
    // ω = 2π · tenths / (10 · 1000).
    let omega = 2 * PI_Q30 * tenths as i64 / (10 * DETECTOR_RATE as i64);
    2 * cos_q30(omega)
}

/// Goertzel power `|X|²` at `coef` (`2 cos ω`, Q30) over `samples`.
fn goertzel<'a>(coef: i64, samples: impl Iterator<Item = &'a i16>) -> u64 {
    let (mut s1, mut s2) = (0i64, 0i64);
    for &x in samples {
        let s0 = i64::from(x) + ((coef * s1 + (1 << 29)) >> 30) - s2;
        s2 = s1;
        s1 = s0;
    }
    let cross = ((coef * s1 + (1 << 29)) >> 30) * s2;
    (s1 * s1 + s2 * s2 - cross).max(0) as u64
}

/// Integer square root (floor).
fn isqrt(v: u64) -> u64 {
    if v < 2 {
        return v;
    }
    let mut x = 1u64 << (v.ilog2() / 2 + 1);
    loop {
        let y = (x + v / x) / 2;
        if y >= x {
            return x;
        }
        x = y;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goertzel_coefficients_match_f64() {
        extern crate std;
        for t in Tone::all() {
            let (b, a) = t.neighbours_tenths();
            for f in [t.tenths(), b, a] {
                let want = 2.0 * (2.0 * core::f64::consts::PI * f64::from(f) / 10_000.0).cos();
                let got = goertzel_coef(f) as f64 / f64::from(1u32 << 30);
                assert!((got - want).abs() < 1e-8, "{f}: {got} vs {want}");
            }
        }
    }

    #[test]
    fn isqrt_is_exact() {
        for v in [
            0u64,
            1,
            2,
            3,
            4,
            15,
            16,
            17,
            1 << 40,
            (1 << 40) + 1,
            u64::MAX,
        ] {
            let r = isqrt(v);
            assert!(u128::from(r) * u128::from(r) <= u128::from(v));
            assert!(u128::from(r + 1) * u128::from(r + 1) > u128::from(v));
        }
    }
}
