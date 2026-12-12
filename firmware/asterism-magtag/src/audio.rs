//! The mini speaker: received audio through DAC channel 1 (GPIO17) into
//! the board's class D amplifier (enable on GPIO16).
//!
//! The node hands over 8 kHz frames on a receive-only local leg (linked
//! audio and announcements). A `speaker` thread upsamples them four times
//! to 32 kHz (a polyphase windowed-sinc filter, 3.6 kHz cutoff, as on the
//! Nanit) and writes 8-bit codes to the DAC's DMA in continuous mode. The
//! amplifier is on only while audio plays, plus a short tail.
//!
//! Volume (0 to 100) and mute can change while running (the buttons); the
//! loudness of each frame is published for the NeoPixel level meter.

use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU8, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use asterism_core::jitter::{Pcm, FRAME_SAMPLES};
use asterism_platform_esp32::sys::{self, StackIn, ThreadSpec};
use esp_idf_svc::hal::cpu::Core;
use esp_idf_svc::hal::gpio::{Output, PinDriver};
use esp_idf_svc::sys::{self as idf, esp};
use log::{info, warn};

use crate::board::SpeakerPins;

/// DAC sample rate.
const RATE: u32 = 32_000;
/// Upsampling factor from the node's 8 kHz.
const UP: usize = 4;
/// Filter taps per phase.
const TAPS: usize = 8;
/// Frames queued between the node thread and the speaker (200 ms); the
/// node drops frames rather than wait when it is full.
pub const QUEUE: usize = 10;
/// Frames held before playback starts, so the DMA never runs dry at once.
const PREBUFFER: usize = 2;
/// The amplifier stays on this long after the last frame.
const TAIL: Duration = Duration::from_millis(1_500);
/// Volume without a `volume` setting.
pub const DEFAULT_VOLUME: u8 = 70;

/// What the rest of the board reads from and sets on the speaker.
#[derive(Clone)]
pub struct Speaker {
    /// Audio is playing (or within the tail).
    pub playing: Arc<AtomicBool>,
    /// Peak of the last frame, 0 to 32767 (before volume).
    pub level: Arc<AtomicU16>,
    /// 0 to 100.
    pub volume: Arc<AtomicU8>,
    /// Muted: frames are dropped and the amplifier stays off.
    pub muted: Arc<AtomicBool>,
}

/// Starts the DAC, the amplifier pin and the speaker thread. The sender
/// goes to the node (`Extras::speaker`). `None` if any part fails: the
/// node then runs without a speaker.
pub fn start(p: SpeakerPins, volume: u8) -> Option<(SyncSender<Pcm>, Speaker)> {
    let mut amp = match PinDriver::output(p.enable) {
        Ok(a) => a,
        Err(e) => {
            warn!("speaker: amplifier pin not set up ({e}); no speaker");
            return None;
        }
    };
    let _ = amp.set_low();
    let _dac_pin = p.dac; // the DAC driver claims GPIO17 by channel
    let cfg = idf::dac_continuous_config_t {
        chan_mask: idf::dac_channel_mask_t_DAC_CHANNEL_MASK_CH0,
        desc_num: 6,
        buf_size: FRAME_SAMPLES * UP, // one 20 ms frame per descriptor
        freq_hz: RATE,
        offset: 0,
        clk_src: idf::soc_periph_dac_digi_clk_src_t_DAC_DIGI_CLK_SRC_DEFAULT,
        chan_mode: idf::dac_continuous_channel_mode_t_DAC_CHANNEL_MODE_SIMUL,
    };
    let mut handle: idf::dac_continuous_handle_t = core::ptr::null_mut();
    // SAFETY: valid config and out pointer; the handle lives for the
    // program (the speaker thread owns it from here).
    if let Err(e) = esp!(unsafe { idf::dac_continuous_new_channels(&cfg, &mut handle) })
        .and_then(|()| esp!(unsafe { idf::dac_continuous_enable(handle) }))
    {
        warn!("speaker: DAC not set up ({e}); no speaker");
        return None;
    }
    let dac = Dac(handle);
    info!("speaker: DAC channel 1 (GPIO17) at 32 kHz, 8-bit; volume {volume}");

    let (tx, rx) = sync_channel::<Pcm>(QUEUE);
    let state = Speaker {
        playing: Arc::new(AtomicBool::new(false)),
        level: Arc::new(AtomicU16::new(0)),
        volume: Arc::new(AtomicU8::new(volume.min(100))),
        muted: Arc::new(AtomicBool::new(false)),
    };
    let shared = state.clone();
    let spawned = sys::spawn(
        ThreadSpec {
            name: c"speaker",
            core: Core::Core0,
            // Below the node thread (20), above the network threads.
            priority: 15,
            stack: 8 * 1024,
            stack_in: StackIn::Internal,
        },
        move || run(rx, dac, amp, shared),
    );
    if let Err(e) = spawned {
        warn!("speaker: thread not started ({e}); no speaker");
        return None;
    }
    Some((tx, state))
}

/// The DAC's continuous-mode handle.
struct Dac(idf::dac_continuous_handle_t);
// SAFETY: the handle is used by the speaker thread only.
unsafe impl Send for Dac {}

impl Dac {
    /// Loads `codes` into the DMA buffers, waiting for room.
    fn write(&mut self, codes: &mut [u8]) {
        let mut loaded = 0usize;
        // SAFETY: the buffer is valid for its length; the driver copies it.
        let r = unsafe {
            idf::dac_continuous_write(self.0, codes.as_mut_ptr(), codes.len(), &mut loaded, 100)
        };
        if r != idf::ESP_OK {
            warn!("speaker: DAC write failed ({r})");
        }
    }
}

/// Volume 0 to 100 as a gain (256 = unity): a square law, so the low end
/// is usable, with the default (70) at about unity and 100 at about twice
/// that (loud peaks clip). The board's speaker is small and the DAC 8-bit:
/// at unity the test tones were only about 15 dB over the room at the
/// Mac's microphone.
fn gain(volume: u8) -> i32 {
    let v = i32::from(volume.min(100));
    v * v * 512 / 10_000
}

fn run(rx: Receiver<Pcm>, mut dac: Dac, mut amp: PinDriver<'static, Output>, s: Speaker) {
    let mut up = Upsampler::new();
    let mut held: Vec<Pcm> = Vec::with_capacity(PREBUFFER);
    let mut primed = false;
    let mut out = vec![0u8; FRAME_SAMPLES * UP];
    let mut last_frame = Instant::now();
    let stop = |amp: &mut PinDriver<'static, Output>, s: &Speaker| {
        let _ = amp.set_low();
        s.playing.store(false, Ordering::Relaxed);
        s.level.store(0, Ordering::Relaxed);
    };
    loop {
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(frame) => {
                let peak = frame.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
                s.level.store(peak.min(32767), Ordering::Relaxed);
                last_frame = Instant::now();
                if s.muted.load(Ordering::Relaxed) {
                    if s.playing.load(Ordering::Relaxed) {
                        stop(&mut amp, &s);
                    }
                    continue;
                }
                if !s.playing.load(Ordering::Relaxed) {
                    let _ = amp.set_high();
                    s.playing.store(true, Ordering::Relaxed);
                    up.reset();
                    held.clear();
                    primed = false;
                }
                let g = gain(s.volume.load(Ordering::Relaxed));
                if primed {
                    up.process(&frame, g, &mut out);
                    dac.write(&mut out);
                    continue;
                }
                held.push(frame);
                if held.len() >= PREBUFFER {
                    for f in held.drain(..) {
                        up.process(&f, g, &mut out);
                        dac.write(&mut out);
                    }
                    primed = true;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if last_frame.elapsed() >= Duration::from_millis(100) {
                    s.level.store(0, Ordering::Relaxed);
                }
                if !s.playing.load(Ordering::Relaxed) {
                    continue;
                }
                // A lone short burst (one frame of a tone): play what is
                // held rather than wait for a second frame.
                if !primed && last_frame.elapsed() >= Duration::from_millis(60) {
                    let g = gain(s.volume.load(Ordering::Relaxed));
                    for f in held.drain(..) {
                        up.process(&f, g, &mut out);
                        dac.write(&mut out);
                    }
                    primed = true;
                }
                if last_frame.elapsed() >= TAIL {
                    stop(&mut amp, &s);
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                stop(&mut amp, &s);
                warn!("speaker: node gone; speaker off");
                return;
            }
        }
    }
}

/// 4x polyphase interpolator: zero-stuffing followed by a windowed-sinc
/// low-pass, computed per phase, in integer arithmetic: the S2 has no
/// floating-point unit, and the same filter in `f32` (as on the Nanit's S3)
/// kept the single core so busy that the task watchdog restarted the board
/// within seconds of audio starting (seen on hardware).
struct Upsampler {
    /// Branch coefficients, `[phase][tap]`, Q12, scaled for unity passband
    /// gain. Each phase's taps sum to about 1.0, so an accumulator over
    /// 16-bit samples stays far inside `i32`.
    coef: [[i32; TAPS]; UP],
    /// The last [`TAPS`] input samples, newest last.
    hist: [i32; TAPS],
}

/// Fraction bits of the coefficients.
const Q: u32 = 12;

impl Upsampler {
    /// Designs the filter (floating point, once at start).
    fn new() -> Upsampler {
        let n = UP * TAPS;
        let fc = 3_600.0 / RATE as f32; // cutoff, cycles per output sample
        let mid = (n - 1) as f32 / 2.0;
        let mut h = vec![0f32; n];
        for (i, v) in h.iter_mut().enumerate() {
            let x = i as f32 - mid;
            let sinc = if x == 0.0 {
                2.0 * fc
            } else {
                (2.0 * core::f32::consts::PI * fc * x).sin() / (core::f32::consts::PI * x)
            };
            let w = 0.5 - 0.5 * (2.0 * core::f32::consts::PI * i as f32 / (n - 1) as f32).cos();
            *v = sinc * w;
        }
        let sum: f32 = h.iter().sum();
        let gain = UP as f32 / sum;
        let mut coef = [[0i32; TAPS]; UP];
        for (i, v) in h.iter().enumerate() {
            coef[i % UP][i / UP] = (v * gain * (1 << Q) as f32).round() as i32;
        }
        Upsampler {
            coef,
            hist: [0; TAPS],
        }
    }

    fn reset(&mut self) {
        self.hist = [0; TAPS];
    }

    /// Upsamples `frame` into `out` (`FRAME_SAMPLES * UP` bytes) as 8-bit
    /// unsigned DAC codes; `gain` is 0 to 512 (256 = unity).
    fn process(&mut self, frame: &Pcm, gain: i32, out: &mut [u8]) {
        let mut o = 0;
        for &s in frame.iter() {
            self.hist.copy_within(1.., 0);
            self.hist[TAPS - 1] = i32::from(s);
            for phase in &self.coef {
                let mut acc = 0i32;
                for (k, c) in phase.iter().enumerate() {
                    acc += c * self.hist[TAPS - 1 - k];
                }
                // Q12 to 16-bit, volume (Q8), 16-bit to 8-bit, offset.
                let v = (((acc >> Q) * gain) >> 16) + 128;
                out[o] = v.clamp(0, 255) as u8;
                o += 1;
            }
        }
    }
}
