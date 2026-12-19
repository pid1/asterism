//! Test signals and a harness. Floating point is fine here: these run on
//! the host only.

#![allow(dead_code)]

use std::collections::HashMap;
use std::f64::consts::PI;

use asterism_dsp_cos::{Cos, Event, Gates, Measure, Output, FRAME_SAMPLES};

pub const RATE: f64 = 8000.0;

/// Samples in `ms` milliseconds.
pub fn ms(ms: usize) -> usize {
    ms * 8
}

/// Frames in `ms` milliseconds.
pub fn fr(ms: usize) -> usize {
    ms / 20
}

pub struct Rng(u32);

impl Rng {
    pub fn new(seed: u32) -> Self {
        Rng(seed.max(1))
    }
    pub fn next_u32(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }
    /// Uniform in [0, 1).
    pub fn unit(&mut self) -> f64 {
        f64::from(self.next_u32()) / 4_294_967_296.0
    }
    /// Approximately Gaussian, unit variance.
    pub fn gauss(&mut self) -> f64 {
        (0..12).map(|_| self.unit()).sum::<f64>() - 6.0
    }
}

/// RMS for a level in dBFS (0 dBFS: full-scale square wave).
pub fn rms_at(dbfs: f64) -> f64 {
    32768.0 * 10f64.powf(dbfs / 20.0)
}

fn rms(x: &[f64]) -> f64 {
    (x.iter().map(|v| v * v).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

/// Scales `x` to `dbfs` RMS.
pub fn normalise(mut x: Vec<f64>, dbfs: f64) -> Vec<f64> {
    let r = rms(&x);
    if r > 0.0 {
        let k = rms_at(dbfs) / r;
        x.iter_mut().for_each(|v| *v *= k);
    }
    x
}

/// To 16-bit with ±1 LSB of dither, so frames are unique (the harness maps
/// output frames back to input frames by content).
pub fn to_pcm(x: &[f64], seed: u32) -> Vec<i16> {
    let mut rng = Rng::new(seed ^ 0x5bd1_e995);
    x.iter()
        .map(|v| {
            let d = f64::from(rng.next_u32() % 3) - 1.0;
            (v.round() + d).clamp(-32768.0, 32767.0) as i16
        })
        .collect()
}

pub fn silence(n: usize) -> Vec<f64> {
    vec![0.0; n]
}

pub fn tone(freq: f64, dbfs: f64, n: usize) -> Vec<f64> {
    let a = rms_at(dbfs) * 2f64.sqrt();
    (0..n)
        .map(|i| a * (2.0 * PI * freq * i as f64 / RATE).sin())
        .collect()
}

pub fn white(dbfs: f64, n: usize, seed: u32) -> Vec<f64> {
    let mut rng = Rng::new(seed);
    normalise((0..n).map(|_| rng.gauss()).collect(), dbfs)
}

/// RBJ cookbook biquad, Q = 0.707.
#[derive(Clone, Copy)]
pub struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    fn new(kind: char, f: f64, q: f64) -> Self {
        let w = 2.0 * PI * f / RATE;
        let (s, c) = w.sin_cos();
        let alpha = s / (2.0 * q);
        let a0 = 1.0 + alpha;
        let b = match kind {
            'l' => [(1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0],
            'h' => [(1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0],
            // Band-pass, 0 dB peak.
            _ => [alpha, 0.0, -alpha],
        };
        Biquad {
            b: [b[0] / a0, b[1] / a0, b[2] / a0],
            a: [-2.0 * c / a0, (1.0 - alpha) / a0],
            z: [0.0; 2],
        }
    }
    pub fn lowpass(f: f64) -> Self {
        Self::new('l', f, 0.707)
    }
    pub fn highpass(f: f64) -> Self {
        Self::new('h', f, 0.707)
    }
    /// A resonance at `f` with bandwidth `bw`.
    pub fn resonator(f: f64, bw: f64) -> Self {
        Self::new('b', f, f / bw)
    }
    pub fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// Noise band-limited to `lo`..`hi` Hz: what an FM receiver gives with no
/// carrier (squelch tail, open squelch) after its audio filter.
pub fn band_noise(lo: f64, hi: f64, dbfs: f64, n: usize, seed: u32) -> Vec<f64> {
    let mut rng = Rng::new(seed);
    let (mut h1, mut h2) = (Biquad::highpass(lo), Biquad::highpass(lo));
    let (mut l1, mut l2) = (Biquad::lowpass(hi), Biquad::lowpass(hi));
    let x: Vec<f64> = (0..n)
        .map(|_| l2.run(l1.run(h2.run(h1.run(rng.gauss())))))
        .collect();
    normalise(x, dbfs)
}

/// Low-frequency (brown-ish) noise: idle hum and rumble on a quiet channel.
pub fn rumble(dbfs: f64, n: usize, seed: u32) -> Vec<f64> {
    let mut rng = Rng::new(seed);
    let (mut l1, mut l2) = (Biquad::lowpass(300.0), Biquad::lowpass(300.0));
    let x: Vec<f64> = (0..n).map(|_| l2.run(l1.run(rng.gauss()))).collect();
    normalise(x, dbfs)
}

/// Speech-like audio: a glottal pulse train (f0 about 110-140 Hz) through
/// three formant resonators that move per syllable, plus breath noise,
/// shaped into syllables of 120-260 ms with 30-110 ms gaps and a 200-350 ms
/// pause after every fourth syllable; some syllables start with a 50-80 ms
/// fricative (noise above 2 kHz). The syllables' RMS is `dbfs`.
pub fn speech(dbfs: f64, n: usize, seed: u32) -> Vec<f64> {
    let mut rng = Rng::new(seed);
    let mut env = vec![0.0; n];
    let mut fric = vec![0.0; n];
    let mut f1 = vec![0.0; n];
    let mut f2 = vec![0.0; n];
    let mut i = 0;
    let mut syl = 0;
    while i < n {
        let len = ms(120 + (rng.unit() * 140.0) as usize);
        let (a, b) = (500.0 + rng.unit() * 300.0, 900.0 + rng.unit() * 1100.0);
        let fr_len = if rng.unit() < 0.3 {
            ms(50 + (rng.unit() * 30.0) as usize)
        } else {
            0
        };
        for k in 0..fr_len {
            if i + k < n {
                fric[i + k] = 0.6;
            }
        }
        i += fr_len;
        for k in 0..len {
            if i + k >= n {
                break;
            }
            let t = k as f64 / len as f64;
            // Raised-cosine attack and decay, flat middle.
            let e = if t < 0.15 {
                0.5 - 0.5 * (PI * t / 0.15).cos()
            } else if t > 0.8 {
                0.5 + 0.5 * (PI * (t - 0.8) / 0.2).cos()
            } else {
                1.0
            };
            env[i + k] = e;
            f1[i + k] = a;
            f2[i + k] = b;
        }
        i += len;
        syl += 1;
        let gap = if syl % 4 == 0 {
            200 + (rng.unit() * 150.0) as usize
        } else {
            30 + (rng.unit() * 80.0) as usize
        };
        i += ms(gap);
    }
    let mut phase = 0.0;
    let mut glottal = Biquad::lowpass(800.0);
    let mut fric_hp = (Biquad::highpass(2000.0), Biquad::highpass(2000.0));
    let mut out = vec![0.0; n];
    let mut last = (0.0, 0.0);
    let mut res = (
        Biquad::resonator(600.0, 90.0),
        Biquad::resonator(1500.0, 120.0),
        Biquad::resonator(2500.0, 200.0),
    );
    for k in 0..n {
        if env[k] > 0.0 && (f1[k], f2[k]) != last {
            last = (f1[k], f2[k]);
            let z = (res.0.z, res.1.z);
            res.0 = Biquad::resonator(f1[k], 90.0);
            res.1 = Biquad::resonator(f2[k], 120.0);
            res.0.z = z.0;
            res.1.z = z.1;
        }
        let f0 = 125.0 + 15.0 * (2.0 * PI * 0.7 * k as f64 / RATE).sin();
        phase += f0 / RATE;
        let pulse = if phase >= 1.0 {
            phase -= 1.0;
            1.0
        } else {
            0.0
        };
        let src = glottal.run(pulse * 40.0) + 0.05 * rng.gauss();
        let voiced = res.0.run(src) + 0.5 * res.1.run(src) + 0.25 * res.2.run(src);
        let hiss = fric_hp.1.run(fric_hp.0.run(rng.gauss())) * fric[k];
        out[k] = voiced * env[k] + hiss * 0.15;
    }
    // Scale on the syllables only.
    let active: Vec<f64> = out
        .iter()
        .zip(&env)
        .filter(|(_, e)| **e > 0.5)
        .map(|(v, _)| *v)
        .collect();
    let k = rms_at(dbfs) / rms(&active);
    out.iter_mut().for_each(|v| *v *= k);
    out
}

/// Concatenates signals.
pub fn cat(parts: &[Vec<f64>]) -> Vec<f64> {
    parts.concat()
}

/// What came out, by push.
#[derive(Debug, Default)]
pub struct Trace {
    /// (push index, event).
    pub events: Vec<(usize, Event)>,
    /// (push index, input frame index) of each frame released.
    pub frames: Vec<(usize, usize)>,
    /// Per push: the frame's measurements.
    pub measures: Vec<Measure>,
    /// Per push, after draining: [`Cos::backlog_frames`].
    pub backlog: Vec<u32>,
}

impl Trace {
    pub fn opened(&self) -> Vec<usize> {
        self.at(Event::Opened)
    }
    pub fn closed(&self) -> Vec<usize> {
        self.at(Event::Closed)
    }
    pub fn rejected(&self) -> Vec<usize> {
        self.at(Event::Rejected)
    }
    fn at(&self, e: Event) -> Vec<usize> {
        self.events
            .iter()
            .filter(|(_, x)| *x == e)
            .map(|(i, _)| *i)
            .collect()
    }
    /// Frames released by push `i`.
    pub fn released_at(&self, i: usize) -> usize {
        self.frames.iter().filter(|(p, _)| *p == i).count()
    }
    /// Input frame indices released, in order.
    pub fn released(&self) -> Vec<usize> {
        self.frames.iter().map(|(_, f)| *f).collect()
    }
}

/// Feeds `pcm` frame by frame and records the outputs, checking the
/// ordering rules on the way: frames only inside Opened..Closed, Opened
/// first in its step, Closed and Rejected last, released frames in input
/// order and each at most once, none from the future.
pub fn run<const N: usize>(cos: &mut Cos<N>, pcm: &[i16], gates: impl Fn(usize) -> Gates) -> Trace {
    let frames: Vec<&[i16]> = pcm.chunks_exact(FRAME_SAMPLES).collect();
    let mut index: HashMap<&[i16], usize> = HashMap::new();
    let mut trace = Trace::default();
    let mut open = false;
    let mut last_released: Option<usize> = None;
    for (i, f) in frames.iter().enumerate() {
        index.entry(f).or_insert(i);
        let frame: [i16; FRAME_SAMPLES] = (*f).try_into().unwrap();
        let mut ended = false;
        for (pos, out) in cos.push(&frame, gates(i)).enumerate() {
            assert!(!ended, "push {i}: output after a closing event");
            match out {
                Output::Event(Event::Opened) => {
                    assert!(!open && pos == 0, "push {i}: misplaced Opened");
                    open = true;
                    trace.events.push((i, Event::Opened));
                }
                Output::Event(e @ (Event::Closed | Event::Rejected)) => {
                    assert_eq!(open, e == Event::Closed, "push {i}: misplaced {e:?}");
                    open = false;
                    ended = true;
                    trace.events.push((i, e));
                }
                Output::Frame(p) => {
                    assert!(open, "push {i}: frame outside a transmission");
                    let src = *index
                        .get(&p[..])
                        .unwrap_or_else(|| panic!("push {i}: unknown frame"));
                    assert!(src <= i, "push {i}: frame from the future");
                    if let Some(l) = last_released {
                        assert!(src > l, "push {i}: frame {src} after {l}");
                    }
                    last_released = Some(src);
                    trace.frames.push((i, src));
                }
            }
        }
        assert_eq!(cos.is_open(), open, "push {i}: is_open disagrees");
        trace.measures.push(cos.measure());
        trace.backlog.push(cos.backlog_frames());
    }
    trace
}

/// No gates.
pub fn none(_: usize) -> Gates {
    Gates::default()
}

/// Frame-aligned length in samples.
pub fn frames_to_samples(n: usize) -> usize {
    n * FRAME_SAMPLES
}
