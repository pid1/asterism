//! CPU per frame on this machine: `cargo run --release -p
//! asterism-plugin-codec-gsm --example bench [frames]`. The same
//! measurement as the E290 firmware's `codec-bench` feature
//! (`timing::run`), plus a total over all frames for sub-microsecond
//! precision.

use std::time::Instant;

use asterism_plugin_codec_gsm::timing;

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
}
