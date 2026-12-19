//! The speaker: an ES8311 codec (I2C 0x18) fed over I2S, and an amplifier
//! enable line.
//!
//! The board gives the codec no MCLK, so the ES8311 derives its clock from
//! BCLK. The register sequence follows Espressif's `esp_codec_dev` ES8311
//! driver (Apache-2.0) for that case, at the rate known to work on this
//! board: 32 kHz, 16-bit stereo Philips I2S, ES8311 as I2S slave.
//!
//! The node hands over 8 kHz frames ([`asterism_core::jitter::Pcm`], 20 ms
//! each); this thread upsamples them four times with a low-pass FIR, writes
//! both channels, and switches the amplifier on while there is sound and
//! off after a short tail of silence.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use asterism_core::jitter::{Pcm, FRAME_SAMPLES};
use asterism_platform_esp32::sys::{self, StackIn, ThreadSpec};
use esp_idf_svc::hal::cpu::Core;
use esp_idf_svc::hal::delay::BLOCK;
use esp_idf_svc::hal::gpio::{AnyIOPin, Output, PinDriver};
use esp_idf_svc::hal::i2c::{I2cConfig, I2cDriver};
use esp_idf_svc::hal::i2s::config::{
    Config as ChannelConfig, DataBitWidth, SlotMode, StdClkConfig, StdConfig, StdGpioConfig,
    StdSlotConfig,
};
use esp_idf_svc::hal::i2s::{I2sDriver, I2sTx};
use esp_idf_svc::hal::units::Hertz;
use log::{info, warn};

use crate::board::AudioPins;

/// The I2S rate.
const RATE: u32 = 32_000;
/// Upsampling factor from the node's 8 kHz.
const UP: usize = 4;
/// Taps per polyphase branch (the filter has `UP * TAPS` taps).
const TAPS: usize = 8;
/// ES8311 I2C address.
const ES8311: u8 = 0x18;
/// Frames the node may queue ahead of the I2S writer (about 200 ms).
pub const QUEUE: usize = 10;
/// Frames held before playback starts, against arrival jitter.
const PREBUFFER: usize = 2;
/// Silence after which the stream is over and the amplifier goes off.
const TAIL: Duration = Duration::from_millis(1_500);
/// Default output volume, 0 to 100.
pub const DEFAULT_VOLUME: u8 = 70;

/// What the rest of the board sees of the speaker.
#[derive(Clone)]
pub struct Speaker {
    /// True while frames are arriving (the node is receiving audio).
    pub playing: Arc<AtomicBool>,
    /// Output volume, 0 to 100; the audio thread applies a change within
    /// 20 ms.
    pub volume: Arc<AtomicU8>,
    /// Muted (the top button): the codec's output is off, the volume kept.
    pub muted: Arc<AtomicBool>,
}

/// Sets up the codec and starts the audio thread. Returns the sender to
/// give the node and the speaker's state. `None` (logged) if the codec or
/// I2S cannot be set up: the node then runs without a speaker.
pub fn start(p: AudioPins, volume: u8) -> Option<(SyncSender<Pcm>, Speaker)> {
    let mut amp = match PinDriver::output(p.amp) {
        Ok(a) => a,
        Err(e) => {
            warn!("speaker: amplifier pin not set up ({e}); no speaker");
            return None;
        }
    };
    let _ = amp.set_low();
    let i2s_cfg = StdConfig::new(
        ChannelConfig::default().auto_clear(true),
        StdClkConfig::from_sample_rate_hz(RATE),
        StdSlotConfig::philips_slot_default(DataBitWidth::Bits16, SlotMode::Stereo),
        StdGpioConfig::default(),
    );
    let mut i2s = match I2sDriver::new_std_tx(
        p.i2s,
        &i2s_cfg,
        p.bclk,
        p.dout,
        Option::<AnyIOPin>::None,
        p.ws,
    ) {
        Ok(d) => d,
        Err(e) => {
            warn!("speaker: I2S not set up ({e}); no speaker");
            return None;
        }
    };
    if let Err(e) = i2s.tx_enable() {
        warn!("speaker: I2S not enabled ({e}); no speaker");
        return None;
    }
    // BCLK is running now, which the codec needs to clock from.
    let i2c_cfg = I2cConfig::new()
        .baudrate(Hertz(100_000))
        .sda_enable_pullup(true)
        .scl_enable_pullup(true);
    let mut i2c = match I2cDriver::new(p.i2c, p.sda, p.scl, &i2c_cfg) {
        Ok(d) => d,
        Err(e) => {
            warn!("speaker: I2C not set up ({e}); no speaker");
            return None;
        }
    };
    let mut codec = Es8311 { i2c: &mut i2c };
    match codec.id() {
        Ok(id) => info!("speaker: ES8311 found (chip id {id:04x})"),
        Err(e) => {
            warn!("speaker: no ES8311 at 0x{ES8311:02x} ({e}); no speaker");
            return None;
        }
    }
    if let Err(e) = codec.init(volume) {
        warn!("speaker: ES8311 setup failed ({e}); no speaker");
        return None;
    }
    info!("speaker: ES8311 at 32 kHz from BCLK, volume {volume}");

    let (tx, rx) = sync_channel::<Pcm>(QUEUE);
    let playing = Arc::new(AtomicBool::new(false));
    let state = Speaker {
        playing: playing.clone(),
        volume: Arc::new(AtomicU8::new(volume.min(100))),
        muted: Arc::new(AtomicBool::new(false)),
    };
    let level = Level {
        volume: state.volume.clone(),
        muted: state.muted.clone(),
        applied: volume.min(100),
    };
    let spawned = sys::spawn(
        ThreadSpec {
            name: c"speaker",
            core: Core::Core0,
            priority: 15,
            stack: 12 * 1024,
            stack_in: StackIn::Internal,
        },
        move || run(rx, i2s, amp, playing, i2c, level),
    );
    if let Err(e) = spawned {
        warn!("speaker: thread not started ({e}); no speaker");
        return None;
    }
    Some((tx, state))
}

/// The volume and mute the buttons set, and the level last written to the
/// codec.
struct Level {
    volume: Arc<AtomicU8>,
    muted: Arc<AtomicBool>,
    applied: u8,
}

impl Level {
    /// Writes the codec's volume register if the buttons changed it.
    fn apply(&mut self, i2c: &mut I2cDriver<'static>) {
        let want = if self.muted.load(Ordering::Relaxed) {
            0
        } else {
            self.volume.load(Ordering::Relaxed).min(100)
        };
        if want == self.applied {
            return;
        }
        match (Es8311 { i2c }).set_volume(want) {
            Ok(()) => self.applied = want,
            Err(e) => warn!("speaker: volume not set ({e})"),
        }
    }
}

fn run(
    rx: Receiver<Pcm>,
    mut i2s: I2sDriver<'static, I2sTx>,
    mut amp: PinDriver<'static, Output>,
    playing: Arc<AtomicBool>,
    mut i2c: I2cDriver<'static>,
    mut level: Level,
) {
    let mut up = Upsampler::new();
    let mut held: Vec<Pcm> = Vec::with_capacity(PREBUFFER);
    let mut primed = false;
    let mut out = vec![0i16; FRAME_SAMPLES * UP * 2];
    let mut last_frame = Instant::now();
    loop {
        level.apply(&mut i2c);
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(frame) => {
                if !playing.load(Ordering::Relaxed) {
                    // A new stream: amplifier on, then fill the prebuffer.
                    let _ = amp.set_high();
                    playing.store(true, Ordering::Relaxed);
                    up.reset();
                    held.clear();
                    primed = false;
                }
                last_frame = Instant::now();
                if primed {
                    write(&mut i2s, &mut up, &frame, &mut out);
                    continue;
                }
                held.push(frame);
                if held.len() >= PREBUFFER {
                    for f in held.drain(..) {
                        write(&mut i2s, &mut up, &f, &mut out);
                    }
                    primed = true;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if !playing.load(Ordering::Relaxed) {
                    continue;
                }
                // A stream shorter than the prebuffer: play what came.
                if !primed && last_frame.elapsed() >= Duration::from_millis(60) {
                    for f in held.drain(..) {
                        write(&mut i2s, &mut up, &f, &mut out);
                    }
                    primed = true;
                }
                if last_frame.elapsed() >= TAIL {
                    playing.store(false, Ordering::Relaxed);
                    let _ = amp.set_low();
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                let _ = amp.set_low();
                playing.store(false, Ordering::Relaxed);
                warn!("speaker: node gone; speaker off");
                return;
            }
        }
    }
}

fn write(i2s: &mut I2sDriver<'static, I2sTx>, up: &mut Upsampler, frame: &Pcm, out: &mut [i16]) {
    up.process(frame, out);
    // SAFETY: reinterpreting an initialised i16 slice as bytes; i16 has no
    // padding and u8 has alignment 1.
    let bytes = unsafe { core::slice::from_raw_parts(out.as_ptr().cast::<u8>(), out.len() * 2) };
    let mut done = 0;
    while done < bytes.len() {
        match i2s.write(&bytes[done..], BLOCK) {
            Ok(n) => done += n,
            Err(_) => return,
        }
    }
}

/// 8 kHz to 32 kHz: zero-stuffing by four and a windowed-sinc low-pass at
/// 3.6 kHz, run as four polyphase branches of [`TAPS`] taps.
struct Upsampler {
    /// Branch coefficients, `[phase][tap]`, scaled for unity passband gain.
    coef: [[f32; TAPS]; UP],
    /// The last [`TAPS`] input samples, newest last.
    hist: [f32; TAPS],
}

impl Upsampler {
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
        // Each phase should sum to 1 (zero-stuffing loses a factor of UP).
        let sum: f32 = h.iter().sum();
        let gain = UP as f32 / sum;
        let mut coef = [[0f32; TAPS]; UP];
        for (i, v) in h.iter().enumerate() {
            coef[i % UP][i / UP] = v * gain;
        }
        Upsampler {
            coef,
            hist: [0.0; TAPS],
        }
    }

    fn reset(&mut self) {
        self.hist = [0.0; TAPS];
    }

    /// Writes `frame` upsampled into `out` as interleaved stereo.
    fn process(&mut self, frame: &Pcm, out: &mut [i16]) {
        let mut o = 0;
        for &s in frame.iter() {
            self.hist.copy_within(1.., 0);
            self.hist[TAPS - 1] = s as f32;
            for phase in &self.coef {
                let mut acc = 0f32;
                // hist newest last; coefficient k pairs with hist[TAPS-1-k].
                for (k, c) in phase.iter().enumerate() {
                    acc += c * self.hist[TAPS - 1 - k];
                }
                let v = acc.clamp(i16::MIN as f32, i16::MAX as f32) as i16;
                out[o] = v;
                out[o + 1] = v;
                o += 2;
            }
        }
    }
}

/// ES8311 register access.
struct Es8311<'a, 'd> {
    i2c: &'a mut I2cDriver<'d>,
}

type I2cResult<T> = Result<T, esp_idf_svc::sys::EspError>;

impl Es8311<'_, '_> {
    fn w(&mut self, reg: u8, val: u8) -> I2cResult<()> {
        self.i2c.write(ES8311, &[reg, val], BLOCK)
    }

    fn r(&mut self, reg: u8) -> I2cResult<u8> {
        let mut b = [0u8];
        self.i2c.write_read(ES8311, &[reg], &mut b, BLOCK)?;
        Ok(b[0])
    }

    fn id(&mut self) -> I2cResult<u16> {
        Ok(u16::from(self.r(0xfd)?) << 8 | u16::from(self.r(0xfe)?))
    }

    /// Open, set the format and rate, and start the DAC path, as
    /// `esp_codec_dev` does for DAC mode, slave, no MCLK, 32 kHz, 16-bit.
    fn init(&mut self, volume: u8) -> I2cResult<()> {
        // Open. The first write is repeated: the chip sometimes misses it.
        self.w(0x44, 0x08)?;
        self.w(0x44, 0x08)?;
        self.w(0x01, 0x30)?;
        self.w(0x02, 0x00)?;
        self.w(0x03, 0x10)?;
        self.w(0x16, 0x24)?;
        self.w(0x04, 0x10)?;
        self.w(0x05, 0x00)?;
        self.w(0x0b, 0x00)?;
        self.w(0x0c, 0x00)?;
        self.w(0x10, 0x1f)?;
        self.w(0x11, 0x7f)?;
        self.w(0x00, 0x80)?;
        // Slave mode.
        let v = self.r(0x00)? & 0xbf;
        self.w(0x00, v)?;
        // Internal MCLK from SCLK (BCLK), not inverted.
        self.w(0x01, 0x3f | 0x80)?;
        let v = self.r(0x06)? & !0x20;
        self.w(0x06, v)?;
        self.w(0x13, 0x10)?;
        self.w(0x1b, 0x0a)?;
        self.w(0x1c, 0x6a)?;
        self.w(0x44, 0x58)?;

        // Format: 16-bit, standard I2S.
        let dac = (self.r(0x09)? | 0x0c) & 0xfc;
        let adc = (self.r(0x0a)? | 0x0c) & 0xfc;
        self.w(0x09, dac)?;
        self.w(0x0a, adc)?;

        // Clocks for 32 kHz with the internal MCLK at 256 fs: BCLK (32 fs)
        // multiplied by 8 (pre_multi forced to x8 without MCLK), pre_div 1,
        // ADC and DAC dividers 1, single speed, OSR 0x10, LRCK divider
        // 0x00ff, BCLK divider 4.
        let v = (self.r(0x02)? & 0x07) | (3 << 3);
        self.w(0x02, v)?;
        self.w(0x05, 0x00)?;
        let v = (self.r(0x03)? & 0x80) | 0x10;
        self.w(0x03, v)?;
        let v = (self.r(0x04)? & 0x80) | 0x10;
        self.w(0x04, v)?;
        let v = self.r(0x07)? & 0xc0;
        self.w(0x07, v)?;
        self.w(0x08, 0xff)?;
        let v = (self.r(0x06)? & 0xe0) | (4 - 1);
        self.w(0x06, v)?;

        // Start: slave, clocks on, DAC input enabled, ADC input off.
        self.w(0x00, 0x80)?;
        self.w(0x01, 0x3f | 0x80)?;
        let dac = self.r(0x09)? & !0x40;
        let adc = self.r(0x0a)? | 0x40;
        self.w(0x09, dac)?;
        self.w(0x0a, adc)?;
        self.w(0x17, 0xbf)?;
        self.w(0x0e, 0x02)?;
        self.w(0x12, 0x00)?;
        self.w(0x14, 0x1a)?;
        let v = self.r(0x14)? & !0x40;
        self.w(0x14, v)?;
        self.w(0x0d, 0x01)?;
        self.w(0x15, 0x40)?;
        self.w(0x37, 0x08)?;
        self.w(0x45, 0x00)?;
        self.set_volume(volume)
    }

    /// 0 mutes; 1 to 100 maps onto -49.5 dB to 0 dB in 0.5 dB steps.
    fn set_volume(&mut self, volume: u8) -> I2cResult<()> {
        let reg = if volume == 0 {
            0
        } else {
            0xbf - (100 - volume.min(100))
        };
        self.w(0x32, reg)
    }
}
