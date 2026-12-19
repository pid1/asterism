//! Codec plugins on the device (cargo features `codec-adpcm`, `codec-gsm`)
//! and a boot-time CPU benchmark for GSM 06.10 (`codec-bench`, test only).

use asterism_core::{Auth, Node};

/// Installs the codec plugins built in: offered after μ-law, used only with
/// peers that cannot do μ-law. ADPCM comes before GSM, as on the host:
/// better audio for less CPU, where a peer offers both.
pub fn install<A: Auth>(node: &mut Node<A>) {
    #[cfg(feature = "codec-adpcm")]
    if node.add_codec(Box::new(asterism_plugin_codec_adpcm::Adpcm)) {
        log::info!("codec: ADPCM (format 0x20) offered after mu-law");
    }
    #[cfg(feature = "codec-gsm")]
    if node.add_codec(Box::new(asterism_plugin_codec_gsm::Gsm)) {
        log::info!("codec: GSM 06.10 (format 0x2) offered after mu-law");
    }
    #[cfg(not(any(feature = "codec-adpcm", feature = "codec-gsm")))]
    let _ = node;
}

/// Test only (`codec-bench`): times the GSM 06.10 codec on this CPU and
/// logs the cost per 20 ms frame and what eight legs (each encoding and
/// decoding one frame per tick) would take. Call it at boot, before Wi-Fi
/// and the node start. 1000 frames in batches of 50, sleeping 10 ms between
/// batches so the idle task (and its watchdog) runs.
#[cfg(feature = "codec-bench")]
pub fn bench() {
    // Its own thread with a known stack, so the log can say how much of it
    // the codec used (the main task's stack is only 6 KiB).
    const STACK: usize = 16 * 1024;
    let run = std::thread::Builder::new()
        .name("codec-bench".into())
        .stack_size(STACK)
        .spawn(bench_on_this_thread)
        .and_then(|h| h.join().map_err(|_| std::io::Error::other("panicked")));
    if let Err(e) = run {
        log::warn!("codec-bench gsm: did not run: {e}");
    }
}

#[cfg(feature = "codec-bench")]
fn bench_on_this_thread() {
    use asterism_plugin_codec_gsm::timing::Bench;
    use std::time::{Duration, Instant};
    let t0 = Instant::now();
    let now = || u64::try_from(t0.elapsed().as_micros()).unwrap_or(u64::MAX);
    let mut b = Bench::new();
    for _ in 0..20 {
        b.run(50, now);
        std::thread::sleep(Duration::from_millis(10));
    }
    let r = b.report();
    log::info!(
        "codec-bench gsm: {} frames, encode min/mean/max {}/{}/{} us, decode {}/{}/{} us",
        r.frames,
        r.encode.min_us,
        r.encode.mean_us,
        r.encode.max_us,
        r.decode.min_us,
        r.decode.mean_us,
        r.decode.max_us
    );
    log::info!(
        "codec-bench gsm: 8 legs encode + decode = {}% of the 20 ms tick at the mean, {}% at the slowest",
        r.tick_percent(8, false),
        r.tick_percent(8, true)
    );
    // SAFETY: a null handle asks about the calling task.
    let free = unsafe { esp_idf_svc::sys::uxTaskGetStackHighWaterMark(core::ptr::null_mut()) };
    log::info!(
        "codec-bench gsm: stack used at most {} of {} bytes (bench thread)",
        (16 * 1024usize).saturating_sub(free as usize),
        16 * 1024
    );
}
