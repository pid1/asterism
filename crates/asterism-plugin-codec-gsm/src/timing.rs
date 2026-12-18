//! A timing hook for measuring the codec's CPU cost on a target: encodes
//! and decodes a deterministic speech-like test signal frame by frame and
//! reports microseconds per frame, read from a clock the caller supplies.
//! The E290 firmware runs it at boot with its `codec-bench` feature; on the
//! host, `cargo run --release -p asterism-plugin-codec-gsm --example bench`.

use crate::{Decoder, Encoder, FRAME_SAMPLES};

/// Per-frame times in microseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Fastest frame.
    pub min_us: u32,
    /// Mean over all frames.
    pub mean_us: u32,
    /// Slowest frame.
    pub max_us: u32,
}

/// What [`run`] measured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Frames encoded and decoded.
    pub frames: u32,
    /// Encoding one 20 ms frame.
    pub encode: Stats,
    /// Decoding one 20 ms frame.
    pub decode: Stats,
}

impl Report {
    /// The share of a 20 ms tick, in percent, that `legs` legs each
    /// encoding and decoding one frame take at the mean (or, with
    /// `worst`, the slowest) times.
    pub fn tick_percent(&self, legs: u32, worst: bool) -> u32 {
        let per_leg = if worst {
            self.encode.max_us + self.decode.max_us
        } else {
            self.encode.mean_us + self.decode.mean_us
        };
        legs * per_leg / 200
    }
}

/// Frame `n` of the test signal: a vowel-like harmonic series on a gliding
/// pitch plus noise, at speech level, so every path of the encoder (LTP
/// search, gain coding, all RPE grids) is exercised.
pub fn test_frame(n: u32, out: &mut [i16; FRAME_SAMPLES]) {
    let mut rng = 0x2545_f491u32 ^ n.wrapping_mul(0x9e37_79b9);
    // Pitch period 50 to 110 samples (73 to 160 Hz), changing per frame.
    let period = 50 + (n * 7) % 61;
    for (i, o) in out.iter_mut().enumerate() {
        let t = n * FRAME_SAMPLES as u32 + i as u32;
        let ph = t % period;
        // A decaying pulse each period (glottal-like), plus noise.
        let pulse = 12_000i32 - (ph as i32 * 24_000 / period as i32);
        let pulse = if ph < period / 3 { pulse } else { pulse / 4 };
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        let noise = (rng >> 20) as i32 - 2048;
        *o = (pulse + noise).clamp(-32768, 32767) as i16;
    }
}

/// Encodes then decodes `frames` frames of [`test_frame`], timing each call
/// with `now_us` (a monotonic microsecond clock). Allocates nothing.
pub fn run(frames: u32, now_us: impl FnMut() -> u64) -> Report {
    let mut b = Bench::new();
    b.run(frames, now_us);
    b.report()
}

/// [`run`] in batches, so a caller can yield (to a watchdog, say) between
/// them: one encoder and decoder carried through, times accumulated.
#[derive(Clone, Debug, Default)]
pub struct Bench {
    enc: Encoder,
    dec: Decoder,
    next: u32,
    e: Acc,
    d: Acc,
}

impl Bench {
    /// A fresh codec and no times.
    pub fn new() -> Self {
        Self::default()
    }

    /// Encodes and decodes the next `frames` frames of [`test_frame`].
    pub fn run(&mut self, frames: u32, mut now_us: impl FnMut() -> u64) {
        let mut pcm = [0i16; FRAME_SAMPLES];
        let mut out = [0i16; FRAME_SAMPLES];
        for _ in 0..frames {
            test_frame(self.next, &mut pcm);
            self.next = self.next.wrapping_add(1);
            let t0 = now_us();
            let frame = core::hint::black_box(self.enc.encode(core::hint::black_box(&pcm)));
            let t1 = now_us();
            let ok = self.dec.decode(core::hint::black_box(&frame), &mut out);
            let t2 = now_us();
            core::hint::black_box((ok, &out));
            self.e.add(t1.saturating_sub(t0));
            self.d.add(t2.saturating_sub(t1));
        }
    }

    /// The times so far.
    pub fn report(&self) -> Report {
        Report {
            frames: u32::try_from(self.e.n).unwrap_or(u32::MAX),
            encode: self.e.stats(),
            decode: self.d.stats(),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct Acc {
    n: u64,
    sum: u64,
    min: u64,
    max: u64,
}

impl Acc {
    fn add(&mut self, us: u64) {
        if self.n == 0 || us < self.min {
            self.min = us;
        }
        self.max = self.max.max(us);
        self.sum += us;
        self.n += 1;
    }

    fn stats(&self) -> Stats {
        let c = |v: u64| u32::try_from(v).unwrap_or(u32::MAX);
        Stats {
            min_us: c(self.min),
            mean_us: c(self.sum.checked_div(self.n).unwrap_or(0)),
            max_us: c(self.max),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batches_add_up_and_the_clock_is_read_three_times_a_frame() {
        let mut t = 0u64;
        let mut b = Bench::new();
        for _ in 0..3 {
            b.run(4, || {
                t += 5;
                t
            });
        }
        let r = b.report();
        assert_eq!(r.frames, 12);
        assert_eq!(
            r.encode,
            Stats {
                min_us: 5,
                mean_us: 5,
                max_us: 5
            }
        );
        assert_eq!(r.decode.mean_us, 5);
        // 8 legs at 10 us per frame: 80 us of 20 000, 0 %.
        assert_eq!(r.tick_percent(8, false), 0);
        let slow = Report {
            encode: Stats {
                min_us: 1000,
                mean_us: 1500,
                max_us: 2000,
            },
            decode: Stats {
                min_us: 250,
                mean_us: 250,
                max_us: 500,
            },
            ..r
        };
        assert_eq!(slow.tick_percent(8, false), 70);
        assert_eq!(slow.tick_percent(8, true), 100);
    }

    #[test]
    fn the_test_signal_is_speech_level() {
        let mut f = [0i16; FRAME_SAMPLES];
        test_frame(3, &mut f);
        let rms = (f.iter().map(|&v| i64::from(v).pow(2)).sum::<i64>() / 160) as f64;
        assert!((1000.0..10_000.0).contains(&rms.sqrt()));
    }
}
