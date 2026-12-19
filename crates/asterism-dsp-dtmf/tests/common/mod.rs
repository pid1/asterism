//! Signal generators and a frame-by-frame driver shared by the tests
//! (floating point is fine here: tests run on the host only).

#![allow(dead_code)]

use std::f64::consts::PI;

use asterism_core::jitter::FRAME_SAMPLES;
use asterism_dsp_dtmf::{Decoder, DigitEvent, COL_HZ, KEYPAD, ROW_HZ};

pub const SR: f64 = 8000.0;

/// Samples in `ms` milliseconds.
pub fn ms(ms: u32) -> usize {
    ms as usize * 8
}

/// Peak amplitude of a sine `db` dB below full scale.
pub fn amp(dbfs: f64) -> f64 {
    32767.0 * 10f64.powf(dbfs / 20.0)
}

/// Row and column frequency of a digit.
pub fn freqs(digit: char) -> (f64, f64) {
    for (r, row) in KEYPAD.iter().enumerate() {
        for (c, &d) in row.iter().enumerate() {
            if d == digit {
                return (f64::from(ROW_HZ[r]), f64::from(COL_HZ[c]));
            }
        }
    }
    panic!("not a digit: {digit}");
}

pub const ALL_DIGITS: [char; 16] = [
    '1', '2', '3', 'A', '4', '5', '6', 'B', '7', '8', '9', 'C', '*', '0', '#', 'D',
];

/// A float signal under construction.
#[derive(Default, Clone)]
pub struct Sig(pub Vec<f64>);

impl Sig {
    pub fn silence(mut self, n: usize) -> Self {
        self.0.extend(std::iter::repeat(0.0).take(n));
        self
    }

    /// Two tones: frequencies, levels (dBFS per tone), length in samples.
    /// Phases follow the signal's own clock (fixed, arbitrary offsets), so
    /// tones start at whatever phase that gives.
    pub fn pair(mut self, f1: f64, db1: f64, f2: f64, db2: f64, n: usize) -> Self {
        let (a1, a2) = (amp(db1), amp(db2));
        let t0 = self.0.len();
        for i in 0..n {
            let t = (t0 + i) as f64 / SR;
            self.0
                .push(a1 * (2.0 * PI * f1 * t + 0.3).sin() + a2 * (2.0 * PI * f2 * t + 1.1).sin());
        }
        self
    }

    /// A digit at `db` dBFS per tone.
    pub fn digit(self, d: char, db: f64, n: usize) -> Self {
        let (r, c) = freqs(d);
        self.pair(r, db, c, db, n)
    }

    /// Adds white noise at `db` dBFS RMS over the whole signal.
    pub fn noise(mut self, db: f64, seed: u32) -> Self {
        let mut rng = Rng(seed);
        // Uniform in [-1, 1) has RMS 1/sqrt(3).
        let a = 32767.0 * 10f64.powf(db / 20.0) * 3f64.sqrt();
        for s in &mut self.0 {
            *s += a * rng.uniform();
        }
        self
    }

    pub fn pcm(&self) -> Vec<i16> {
        self.0
            .iter()
            .map(|&v| v.round().clamp(-32768.0, 32767.0) as i16)
            .collect()
    }
}

/// xorshift32, uniform in [-1, 1).
pub struct Rng(pub u32);

impl Rng {
    pub fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    pub fn uniform(&mut self) -> f64 {
        f64::from(self.next()) / 2147483648.0 - 1.0
    }
}

/// What a run produced: the digits and each frame's tone flag.
pub struct Run {
    pub events: Vec<DigitEvent>,
    pub tone: Vec<bool>,
}

impl Run {
    pub fn digits(&self) -> String {
        self.events.iter().map(|e| e.digit).collect()
    }
}

/// Feeds `pcm` (zero-padded to whole frames, plus 200 ms of silence so a
/// last digit is released) through a decoder.
pub fn run_with(dec: &mut Decoder, pcm: &[i16]) -> Run {
    let mut pcm = pcm.to_vec();
    pcm.extend(std::iter::repeat(0).take(ms(200)));
    while pcm.len() % FRAME_SAMPLES != 0 {
        pcm.push(0);
    }
    let mut run = Run {
        events: Vec::new(),
        tone: Vec::new(),
    };
    for f in pcm.chunks_exact(FRAME_SAMPLES) {
        let r = dec.push(f.try_into().unwrap());
        run.events.extend(r.digit);
        run.tone.push(r.tone);
    }
    run
}

pub fn run(pcm: &[i16]) -> Run {
    run_with(&mut Decoder::new(), pcm)
}
