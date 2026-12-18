//! CPU per frame on this machine: `cargo run --release -p
//! asterism-plugin-codec-gsm --example bench [frames]`. The same
//! measurement as the E290 firmware's `codec-bench` feature
//! (`timing::run`), plus a total over all frames for sub-microsecond
//! precision, and encode and decode alone in nanoseconds per frame (no
//! clock reads between frames; the best of five runs).

use std::hint::black_box;
use std::time::Instant;

use asterism_plugin_codec_gsm::{timing, Decoder, Encoder, FRAME_BYTES, FRAME_SAMPLES};

fn main() {
    let frames: u32 = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(5000);
    let t0 = Instant::now();
    let r = timing::run(frames, || t0.elapsed().as_micros() as u64);
    let total = t0.elapsed();
    println!(
        "gsm: {} frames: encode min/mean/max {}/{}/{} us, decode {}/{}/{} us",
        r.frames,
        r.encode.min_us,
        r.encode.mean_us,
        r.encode.max_us,
        r.decode.min_us,
        r.decode.mean_us,
        r.decode.max_us
    );
    println!(
        "gsm: {:.2} us per frame encode + decode (total {:.1} ms); 8 legs: {}% of the 20 ms tick at the mean, {}% at the slowest",
        total.as_secs_f64() * 1e6 / f64::from(frames),
        total.as_secs_f64() * 1e3,
        r.tick_percent(8, false),
        r.tick_percent(8, true)
    );

    // Encode alone, then decode alone, over the same frames.
    let n = frames.min(2000) as usize;
    let mut pcm = vec![[0i16; FRAME_SAMPLES]; n];
    for (i, f) in pcm.iter_mut().enumerate() {
        timing::test_frame(i as u32, f);
    }
    let mut coded = vec![[0u8; FRAME_BYTES]; n];
    let mut out = [0i16; FRAME_SAMPLES];
    let reps = (frames as usize / n).max(1);
    let (mut enc_ns, mut dec_ns) = (f64::MAX, f64::MAX);
    for _ in 0..5 {
        let t = Instant::now();
        for _ in 0..reps {
            let mut e = Encoder::new();
            for (p, c) in pcm.iter().zip(coded.iter_mut()) {
                *c = e.encode(black_box(p));
            }
            black_box(&coded);
        }
        enc_ns = enc_ns.min(t.elapsed().as_secs_f64() * 1e9 / (reps * n) as f64);
        let t = Instant::now();
        for _ in 0..reps {
            let mut d = Decoder::new();
            for c in &coded {
                d.decode(black_box(c), &mut out);
                black_box(&out);
            }
        }
        dec_ns = dec_ns.min(t.elapsed().as_secs_f64() * 1e9 / (reps * n) as f64);
    }
    println!("gsm: alone, best of 5: encode {enc_ns:.0} ns, decode {dec_ns:.0} ns per frame");
}
