//! The mesh listener (`mesh` feature, issues #40 and #41): receives one
//! MeshCore or Meshtastic channel on the board's SX1262 LoRa radio and reads its messages
//! to the clients on this node, with speech from ElevenLabs.
//!
//! - **mesh-rx** (core 0): polls the radio, decodes, and decides what is
//!   read out (`asterism-mesh-text`). The driver cannot transmit.
//! - **mesh-say** (TLS core, low priority): fetches the speech for one
//!   sentence at a time and hands it to the node thread, which plays it as
//!   an announcement when nobody is talking.
//!
//! Only this node's own clients and speaker hear it, never a linked node
//! (`Target::Here`). While nobody is there to hear it nothing is sent to
//! ElevenLabs. If the speech cannot be had, two short beeps are played
//! instead.
//!
//! Logs hold no message text, sender, channel key or API key. A private
//! channel's name is left out too, as it is from the open status page.

use std::fmt;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use asterism_core::{ulaw, LegKind};
use asterism_device_config::mesh::{Channel, MeshConfig};
use asterism_mesh_text::{Config, Message, Reader, Stats};
use asterism_plugin_mesh_meshcore as meshcore;
use asterism_plugin_mesh_meshtastic as meshtastic;
use asterism_plugin_tts_elevenlabs as tts;
use asterism_sx1262_rx::{Board, Bus, Event, Receiver as Lora, MAX_PACKET};
use esp_idf_svc::hal::cpu::Core;
use esp_idf_svc::hal::gpio::{AnyIOPin, Input, Output, PinDriver, Pull};
use esp_idf_svc::hal::spi::config::{Config as SpiConfig, DriverConfig};
use esp_idf_svc::hal::spi::{Dma, Operation, SpiDeviceDriver, SpiDriver, SPI3};
use esp_idf_svc::hal::units::Hertz;
use esp_idf_svc::sys::EspError;
use log::{info, warn};

use crate::https;
use crate::node::NodeStats;
use crate::registration::NetSignal;
use crate::statpost::Clock;
use crate::sys::{now_ms, spawn, StackIn, ThreadSpec};

/// Speech for the node to play, μ-law.
pub type Speech = Arc<[u8]>;

/// How often the radio is asked for a packet. The shortest MeshCore packet
/// takes longer than this on the air, and the chip keeps one until the next
/// is complete.
const POLL: Duration = Duration::from_millis(20);
/// Whole-exchange deadline for one sentence, as asl-tts-ng's.
const DEADLINE: Duration = Duration::from_secs(15);
/// Largest reply read.
const MAX_REPLY: usize = tts::MAX_AUDIO + 16 * 1024;
/// The radio is set up again after an error, this long after.
const RETRY: Duration = Duration::from_secs(30);

/// The radio's wiring on the board.
pub struct Port {
    /// SPI controller.
    pub spi: SPI3<'static>,
    /// SPI clock.
    pub sck: AnyIOPin<'static>,
    /// SPI data to the radio.
    pub mosi: AnyIOPin<'static>,
    /// SPI data from the radio.
    pub miso: AnyIOPin<'static>,
    /// Chip select.
    pub cs: AnyIOPin<'static>,
    /// Reset (low = reset).
    pub rst: AnyIOPin<'static>,
    /// Busy (high = busy).
    pub busy: AnyIOPin<'static>,
    /// Oscillator and antenna switch.
    pub board: Board,
}

/// What the status page says about the listener.
#[derive(Debug, Clone, Default)]
pub struct Status {
    channel: String,
    radio: String,
    /// Why it is not listening.
    problem: Option<String>,
    /// Signal strength with nobody sending, dBm.
    noise: Option<i16>,
    packets: u32,
    damaged: u32,
    text: Stats,
    /// Senders' names learned (Meshtastic).
    names: usize,
    nobody: u32,
    /// The last sentence could not be spoken, and why.
    voice: Option<String>,
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(p) = &self.problem {
            return write!(f, "not listening: {p}");
        }
        write!(
            f,
            "listening to {} on {}{}; packets {} (damaged {}), messages {} (repeats {}, too old {}), read out {}",
            self.channel,
            self.radio,
            self.noise
                .map_or(String::new(), |n| format!(", noise {n} dBm")),
            self.packets,
            self.damaged,
            self.text.accepted,
            self.text.repeats,
            self.text.old,
            self.text.spoken.saturating_sub(self.nobody),
        )?;
        for (n, what) in [
            (self.nobody, "with nobody here to hear them"),
            (self.text.over_budget, "over the daily limit"),
            (self.text.overflow, "crowded out"),
        ] {
            if n > 0 {
                write!(f, ", {n} {what}")?;
            }
        }
        if self.names > 0 {
            write!(f, "; names known {}", self.names)?;
        }
        if let Some(v) = &self.voice {
            write!(f, "; voice: {v}")?;
        }
        Ok(())
    }
}

/// The shared status.
pub type Shared = Arc<Mutex<Status>>;

/// What the threads read.
pub struct Inputs {
    /// The node thread's published stats (who is connected).
    pub stats: Arc<Mutex<NodeStats>>,
    /// The wall clock.
    pub clock: Clock,
    /// Whether the network is up.
    pub net: Arc<NetSignal>,
    /// Speech to the node thread.
    pub speech: SyncSender<Speech>,
    /// Announcements are on: without them nothing can be played.
    pub announce: bool,
}

/// A status for a listener that cannot start.
pub fn off(why: impl Into<String>) -> Shared {
    Arc::new(Mutex::new(Status {
        problem: Some(why.into()),
        ..Status::default()
    }))
}

/// Starts the listener.
pub fn spawn_threads(cfg: MeshConfig, port: Port, inputs: Inputs) -> anyhow::Result<Shared> {
    if !inputs.announce {
        warn!("mesh: off: the `announce` setting is off, so nothing could be read out");
        return Ok(off("announcements are off"));
    }
    let shared = Arc::new(Mutex::new(Status {
        channel: channel_line(&cfg.channel),
        radio: cfg.radio.to_string(),
        problem: Some("starting".into()),
        ..Status::default()
    }));
    let bus = RadioBus::new(port)?;
    let (say, sentences) = std::sync::mpsc::sync_channel::<String>(1);
    let (stats, status) = (inputs.stats.clone(), shared.clone());
    let voice = cfg.tts.clone();
    let (net, speech) = (inputs.net, inputs.speech);
    spawn(
        ThreadSpec {
            name: c"mesh-say",
            core: crate::sys::tls_core(),
            priority: 3,
            stack: 12 * 1024, // as statpost's: a TLS handshake
            stack_in: StackIn::Psram,
        },
        move || speak(&voice, &sentences, &stats, &net, &speech, &status),
    )?;
    let (status, clock) = (shared.clone(), inputs.clock);
    spawn(
        ThreadSpec {
            name: c"mesh-rx",
            core: Core::Core0,
            priority: 4,
            stack: 8 * 1024,
            stack_in: StackIn::Psram,
        },
        move || listen(&cfg, bus, &clock, &say, &status),
    )?;
    Ok(shared)
}

/// The channel and its network, for the log and the status page.
fn channel_line(c: &Channel) -> String {
    format!("{} ({})", c.public_name(), c.network().name())
}

/// What a packet turned out to be.
enum Got {
    Message(Message),
    Malformed,
    Nothing,
}

/// Reads a packet with the network's own decoder.
fn decode(raw: &[u8], channel: &Channel, names: &mut meshtastic::Names) -> Got {
    let (message, malformed) = match channel {
        Channel::MeshCore(c) => match meshcore::receive(raw, c) {
            Ok(m) => (Some(m), false),
            Err(e) => (None, e == meshcore::Skip::Malformed),
        },
        Channel::Meshtastic(c) => match meshtastic::receive(raw, c, names) {
            Ok(m) => (Some(m), false),
            Err(e) => (None, e == meshtastic::Skip::Malformed),
        },
    };
    match message {
        Some(m) => Got::Message(m),
        None if malformed => Got::Malformed,
        None => Got::Nothing,
    }
}

fn update(status: &Shared, f: impl FnOnce(&mut Status)) {
    if let Ok(mut s) = status.lock() {
        f(&mut s);
    }
}

fn listen(
    cfg: &MeshConfig,
    mut bus: RadioBus,
    clock: &Clock,
    say: &SyncSender<String>,
    status: &Shared,
) {
    let mut reader = Reader::new(Config::default(), now_ms());
    let mut buf = Box::new([0u8; MAX_PACKET]);
    let board = bus.board;
    let mut waiting: Option<String> = None;
    let mut failing = false;
    let mut quietest = NoiseFloor::default();
    let (bw, sf, cr) = cfg.radio.modulation();
    let mut names = meshtastic::Names::new(meshtastic::preset(bw, sf, cr));
    loop {
        let mut radio = match Lora::start(&mut bus, board, &cfg.radio) {
            Ok(r) => {
                info!(
                    "mesh: listening to {} on {}; receive only",
                    channel_line(&cfg.channel),
                    cfg.radio
                );
                update(status, |s| s.problem = None);
                failing = false;
                r
            }
            Err(e) => {
                if !failing {
                    warn!(
                        "mesh: LoRa radio: {e}; trying again every {} s",
                        RETRY.as_secs()
                    );
                }
                failing = true;
                update(status, |s| s.problem = Some(format!("LoRa radio: {e}")));
                std::thread::sleep(RETRY);
                continue;
            }
        };
        loop {
            std::thread::sleep(POLL);
            let now = now_ms();
            let event = match radio.poll(&mut buf) {
                Ok(e) => e,
                Err(e) => {
                    warn!("mesh: LoRa radio: {e}; setting it up again");
                    break;
                }
            };
            match event {
                Event::Idle => {}
                Event::Damaged => update(status, |s| s.damaged += 1),
                Event::Packet(p) => {
                    let got = decode(&buf[..p.len], &cfg.channel, &mut names);
                    if let Got::Message(m) = &got {
                        let unix = clock.lock().ok().and_then(|c| c.unix_secs(now));
                        let new = reader.offer(now, unix, m);
                        info!(
                            "mesh: a channel message, {} characters, {} hops, {} dBm, SNR {} dB{}",
                            m.text.chars().count(),
                            m.hops,
                            p.rssi_dbm,
                            p.snr_q4 / 4,
                            if new {
                                ""
                            } else {
                                " (not read out: a repeat, too old or empty)"
                            }
                        );
                    }
                    let malformed = matches!(got, Got::Malformed);
                    update(status, |s| {
                        s.packets += 1;
                        s.damaged += u32::from(malformed);
                    });
                }
            }
            match radio.rssi_dbm() {
                Ok(r) => quietest.add(r),
                Err(e) => {
                    warn!("mesh: LoRa radio: {e}; setting it up again");
                    break;
                }
            }
            if waiting.is_none() {
                waiting = reader.next(now);
            }
            if let Some(w) = waiting.take() {
                // The voice is still busy with the last one: offer it again.
                if let Err(TrySendError::Full(w)) = say.try_send(w) {
                    waiting = Some(w);
                }
            }
            update(status, |s| {
                s.text = reader.stats();
                s.names = names.len();
                s.noise = quietest.last.or(s.noise);
            });
        }
    }
}

/// The weakest signal seen in each 10 s: the noise floor, whoever sends.
#[derive(Default)]
struct NoiseFloor {
    n: u32,
    min: i16,
    last: Option<i16>,
}

impl NoiseFloor {
    fn add(&mut self, dbm: i16) {
        self.min = self.min.min(dbm);
        self.n += 1;
        if self.n == 500 {
            *self = NoiseFloor {
                last: Some(self.min),
                ..Default::default()
            };
        }
    }
}

/// Whether a client or the board's speaker is there to hear it.
fn somebody_here(stats: &Mutex<NodeStats>) -> bool {
    stats.lock().ok().is_some_and(|s| {
        s.snapshot
            .as_ref()
            .is_some_and(|n| n.legs.iter().any(|l| l.kind != Some(LegKind::Node)))
    })
}

fn speak(
    voice: &tts::Settings,
    sentences: &Receiver<String>,
    stats: &Mutex<NodeStats>,
    net: &NetSignal,
    speech: &SyncSender<Speech>,
    status: &Shared,
) {
    crate::sys::share_cpu_with_idle();
    let url = voice.url();
    let mut logged_stack = false;
    while let Ok(sentence) = sentences.recv() {
        if !somebody_here(stats) {
            update(status, |s| s.nobody += 1);
            continue;
        }
        let started = now_ms();
        let got = if net.up() {
            fetch(voice, &url, &sentence)
        } else {
            Err("no network".into())
        };
        let audio = match got {
            Ok(a) => {
                info!(
                    "mesh: speech for {} characters in {} ms, {:.1} s long",
                    sentence.chars().count(),
                    now_ms() - started,
                    a.len() as f32 / 8000.0
                );
                update(status, |s| s.voice = None);
                a
            }
            Err(why) => {
                warn!("mesh: no speech: {why}; beeps instead");
                update(status, |s| s.voice = Some(why));
                beeps()
            }
        };
        if speech.try_send(audio.into()).is_err() {
            warn!("mesh: the node is still busy with the last message; this one is dropped");
        }
        if !logged_stack {
            logged_stack = true;
            info!(
                "mesh: least free stack after the first sentence: {} bytes",
                crate::sys::stack_free_now()
            );
        }
    }
}

fn fetch(voice: &tts::Settings, url: &str, sentence: &str) -> Result<Vec<u8>, String> {
    let r = https::post(
        url,
        &[
            ("xi-api-key", voice.key()),
            ("accept", "audio/basic"),
            ("content-type", "application/json"),
        ],
        tts::body(sentence).as_bytes(),
        DEADLINE,
        MAX_REPLY,
    )
    .map_err(|e| format!("ElevenLabs: {e:#}"))?;
    tts::speech(r.status, r.body).map_err(|e| e.to_string())
}

/// Two short 800 Hz beeps, 12 dB below full scale, as the tones the node
/// already uses.
fn beeps() -> Vec<u8> {
    let tone = (0..960).map(|i| {
        let ramp = (i.min(959 - i) as f32 / 40.0).min(1.0);
        let w = core::f32::consts::TAU * 800.0 / 8000.0;
        ulaw::encode(((i as f32 * w).sin() * ramp * 8000.0) as i16)
    });
    let gap = core::iter::repeat_n(ulaw::encode(0), 640);
    tone.clone().chain(gap).chain(tone).collect()
}

/// What can go wrong between the board and the radio.
#[derive(Debug)]
pub enum BusError {
    /// SPI or a pin.
    Esp(EspError),
    /// BUSY did not go low.
    Busy,
}

impl From<EspError> for BusError {
    fn from(e: EspError) -> Self {
        BusError::Esp(e)
    }
}

impl fmt::Display for BusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BusError::Esp(e) => write!(f, "{e}"),
            BusError::Busy => f.write_str("the chip stays busy"),
        }
    }
}

/// The board's side of the driver.
struct RadioBus {
    spi: SpiDeviceDriver<'static, SpiDriver<'static>>,
    rst: PinDriver<'static, Output>,
    busy: PinDriver<'static, Input>,
    board: Board,
}

impl RadioBus {
    fn new(p: Port) -> anyhow::Result<Self> {
        let spi = SpiDeviceDriver::new_single(
            p.spi,
            p.sck,
            p.mosi,
            Some(p.miso),
            Some(p.cs),
            &DriverConfig::new().dma(Dma::Disabled),
            // Mode 0, as by default. The chip takes up to 16 MHz.
            &SpiConfig::new().baudrate(Hertz(4_000_000)),
        )?;
        let mut rst = PinDriver::output(p.rst)?;
        rst.set_high()?;
        Ok(RadioBus {
            spi,
            rst,
            busy: PinDriver::input(p.busy, Pull::Floating)?,
            board: p.board,
        })
    }

    fn ready(&mut self) -> Result<(), BusError> {
        // Microseconds for most commands, 3.5 ms after a calibration.
        for _ in 0..50 {
            if self.busy.is_low() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Err(BusError::Busy)
    }
}

impl Bus for &mut RadioBus {
    type Error = BusError;

    fn transfer(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<(), BusError> {
        self.ready()?;
        if rx.is_empty() {
            self.spi.write(tx)?;
        } else {
            self.spi
                .transaction(&mut [Operation::Write(tx), Operation::Read(rx)])?;
        }
        Ok(())
    }

    fn reset(&mut self) -> Result<(), BusError> {
        self.rst.set_low()?;
        std::thread::sleep(Duration::from_millis(2));
        self.rst.set_high()?;
        std::thread::sleep(Duration::from_millis(10));
        self.ready()
    }

    fn delay_ms(&mut self, ms: u32) {
        std::thread::sleep(Duration::from_millis(ms.into()));
    }
}
