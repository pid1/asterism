//! What the MagTag shows and what its buttons do. One `status` thread,
//! every 50 ms, reads the four buttons and the node's state and drives the
//! NeoPixels; once a second it hands the e-ink screen the node's status.
//!
//! Buttons (A to D, left to right):
//! - A: mute or unmute the speaker;
//! - B, C: volume down, up (steps of 10; saved as `volume` a few seconds
//!   after the last press);
//! - D: NeoPixels off or on (dark mode; the e-ink screen stays).
//!
//! NeoPixels (left to right), highest priority first:
//! - for 1.5 s after B or C: the volume as a blue bar;
//! - a link comes up: a rainbow runs along the row; one drops: red flash;
//! - audio playing: a level meter (green, green, yellow, red);
//! - starting or joining Wi-Fi: a blue light sweeping back and forth;
//! - not set up or no Wi-Fi: amber, pulsing;
//! - running: the rightmost pixel dim green when registered, dim amber
//!   when not (LAN only or registration failing);
//! - muted: the leftmost pixel magenta, over any of the above.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use asterism_platform_esp32::config::NAMESPACE;
use asterism_platform_esp32::StatusFeed;
use asterism_plugin_display_e290::{status, status_without_node, Display, State};
use asterism_plugin_reg_asl_http::RegState;
use esp_idf_svc::hal::gpio::{Input, PinDriver};
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use log::{info, warn};

use crate::audio::Speaker;
use crate::pixels::{Pixels, Rgb, COUNT};

pub const VOLUME_KEY: &str = "volume";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Boot,
    NotSetUp,
    Joining,
    NoWifi,
    Running,
}

const PERIOD: Duration = Duration::from_millis(50);
const SHOW_VOLUME: Duration = Duration::from_millis(1_500);
const SAVE_VOLUME_AFTER: Duration = Duration::from_secs(3);
const LINK_UP: Duration = Duration::from_millis(1_200);
const LINK_DOWN: Duration = Duration::from_millis(1_000);
const VOLUME_STEP: u8 = 10;

const GREEN: Rgb = Rgb(0, 60, 0);
const YELLOW: Rgb = Rgb(60, 45, 0);
const RED: Rgb = Rgb(80, 0, 0);
const BLUE: Rgb = Rgb(0, 0, 70);
const AMBER: Rgb = Rgb(70, 30, 0);
const MAGENTA: Rgb = Rgb(50, 0, 50);

pub struct Buttons {
    pub a: PinDriver<'static, Input>,
    pub b: PinDriver<'static, Input>,
    pub c: PinDriver<'static, Input>,
    pub d: PinDriver<'static, Input>,
}

/// Identity for the screen.
pub struct Identity {
    pub callsign: Option<String>,
    pub node_number: Option<String>,
}

#[derive(Clone)]
pub struct Status {
    phase: Arc<Mutex<Phase>>,
    feed: Arc<Mutex<Option<StatusFeed>>>,
    /// The web UI is running: the screen shows a QR code of its address.
    web_ui: Arc<AtomicBool>,
}

impl Status {
    pub fn start(
        id: Identity,
        pixels: Option<Pixels>,
        buttons: Buttons,
        speaker: Option<Speaker>,
        display: Option<Display>,
        nvs: EspDefaultNvsPartition,
    ) -> Status {
        let s = Status {
            phase: Arc::new(Mutex::new(Phase::Boot)),
            feed: Arc::new(Mutex::new(None)),
            web_ui: Arc::new(AtomicBool::new(false)),
        };
        let shared = s.clone();
        let spawned = std::thread::Builder::new()
            .name("status".into())
            .stack_size(6 * 1024)
            .spawn(move || run(shared, id, pixels, buttons, speaker, display, nvs));
        if let Err(e) = spawned {
            warn!("status: thread not started ({e}); NeoPixels, buttons and screen idle");
        }
        s
    }

    pub fn phase(&self, p: Phase) {
        *self.phase.lock().unwrap_or_else(|e| e.into_inner()) = p;
    }

    pub fn attach(&self, feed: StatusFeed) {
        *self.feed.lock().unwrap_or_else(|e| e.into_inner()) = Some(feed);
        self.phase(Phase::Running);
    }

    /// Whether the web UI is running.
    pub fn web_ui(&self, on: bool) {
        self.web_ui.store(on, Ordering::Relaxed);
    }
}

/// A button's last reading, for press edges.
#[derive(Default)]
struct Edge(bool);

impl Edge {
    /// True once per press.
    fn pressed(&mut self, pin: &PinDriver<'static, Input>) -> bool {
        let down = pin.is_low();
        let edge = down && !self.0;
        self.0 = down;
        edge
    }
}

fn run(
    s: Status,
    id: Identity,
    mut pixels: Option<Pixels>,
    buttons: Buttons,
    speaker: Option<Speaker>,
    display: Option<Display>,
    nvs: EspDefaultNvsPartition,
) {
    let (mut ea, mut eb, mut ec, mut ed) = (
        Edge::default(),
        Edge::default(),
        Edge::default(),
        Edge::default(),
    );
    let mut dark = false;
    let mut volume_shown: Option<Instant> = None;
    let mut volume_dirty: Option<Instant> = None;
    let mut legs: BTreeSet<String> = BTreeSet::new();
    let mut link_up: Option<Instant> = None;
    let mut link_down: Option<Instant> = None;
    let mut meter = 0f32;
    let mut last_screen: Option<Instant> = None;
    let start = Instant::now();
    loop {
        let phase = *s.phase.lock().unwrap_or_else(|e| e.into_inner());
        let feed = s.feed.lock().unwrap_or_else(|e| e.into_inner()).clone();

        // Buttons.
        if let Some(sp) = &speaker {
            if ea.pressed(&buttons.a) {
                let muted = !sp.muted.load(Ordering::Relaxed);
                sp.muted.store(muted, Ordering::Relaxed);
                info!("button A: speaker {}", if muted { "muted" } else { "on" });
            }
            let mut step = |up: bool| {
                let v = sp.volume.load(Ordering::Relaxed);
                let v = if up {
                    v.saturating_add(VOLUME_STEP).min(100)
                } else {
                    v.saturating_sub(VOLUME_STEP)
                };
                sp.volume.store(v, Ordering::Relaxed);
                info!("button {}: volume {v}", if up { "C" } else { "B" });
                volume_shown = Some(Instant::now());
                volume_dirty = Some(Instant::now());
            };
            if eb.pressed(&buttons.b) {
                step(false);
            }
            if ec.pressed(&buttons.c) {
                step(true);
            }
            if volume_dirty.is_some_and(|t| t.elapsed() >= SAVE_VOLUME_AFTER) {
                volume_dirty = None;
                save_volume(&nvs, sp.volume.load(Ordering::Relaxed));
            }
        }
        if ed.pressed(&buttons.d) {
            dark = !dark;
            info!("button D: NeoPixels {}", if dark { "off" } else { "on" });
        }

        // Links coming and going.
        let mut registered = false;
        if let Some(feed) = &feed {
            let now: BTreeSet<String> = feed
                .snapshot()
                .map(|sn| {
                    sn.legs
                        .iter()
                        .filter(|l| l.kind.is_some())
                        .map(|l| l.id.clone())
                        .collect()
                })
                .unwrap_or_default();
            if now.difference(&legs).next().is_some() {
                link_up = Some(Instant::now());
            }
            if legs.difference(&now).next().is_some() {
                link_down = Some(Instant::now());
            }
            legs = now;
            registered = matches!(feed.registration(), Some(RegState::Registered(_)));
        }

        // The screen, once a second.
        if last_screen.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            last_screen = Some(Instant::now());
            if let Some(d) = &display {
                let st = match (&feed, phase) {
                    (Some(f), Phase::Running) => status(
                        id.callsign.as_deref(),
                        id.node_number.as_deref().unwrap_or_default(),
                        f,
                        s.web_ui.load(Ordering::Relaxed),
                    ),
                    (_, p) => status_without_node(
                        id.callsign.as_deref(),
                        id.node_number.as_deref(),
                        match p {
                            Phase::NotSetUp => State::NotProvisioned,
                            Phase::NoWifi => State::NoWifi,
                            _ => State::Starting,
                        },
                    ),
                };
                d.show(st);
            }
        }

        // The NeoPixels.
        let playing = speaker
            .as_ref()
            .is_some_and(|sp| sp.playing.load(Ordering::Relaxed));
        let muted = speaker
            .as_ref()
            .is_some_and(|sp| sp.muted.load(Ordering::Relaxed));
        let level = speaker
            .as_ref()
            .map_or(0, |sp| sp.level.load(Ordering::Relaxed));
        let lit = lit_for(level);
        meter = if lit > meter {
            lit
        } else {
            (meter - 0.25).max(lit)
        };
        let t = start.elapsed().as_millis() as u64;
        let mut c = [Rgb::OFF; COUNT];
        if let Some(when) = volume_shown.filter(|w| w.elapsed() < SHOW_VOLUME) {
            let _ = when;
            let v = speaker
                .as_ref()
                .map_or(0, |sp| sp.volume.load(Ordering::Relaxed));
            for (i, px) in c.iter_mut().enumerate() {
                let full = (i as u32 + 1) * 25;
                let v = u32::from(v);
                *px = if v >= full {
                    BLUE
                } else if v + 25 > full && v > 0 {
                    BLUE.dim(((v + 25 - full) * 255 / 25) as u8)
                } else {
                    Rgb::OFF
                };
            }
        } else if let Some(w) = link_up.filter(|w| w.elapsed() < LINK_UP) {
            let p = w.elapsed().as_millis() as u32;
            for (i, px) in c.iter_mut().enumerate() {
                *px = wheel(((p / 4) + i as u32 * 64) as u8).dim(90);
            }
        } else if link_down.is_some_and(|w| w.elapsed() < LINK_DOWN) {
            let on = (link_down.unwrap().elapsed().as_millis() / 250).is_multiple_of(2);
            c = [if on { RED } else { Rgb::OFF }; COUNT];
        } else if (playing || muted) && meter > 0.0 {
            let colours = [GREEN, GREEN, YELLOW, RED];
            for (i, px) in c.iter_mut().enumerate() {
                let f = (meter - i as f32).clamp(0.0, 1.0);
                *px = colours[i].dim((f * 255.0) as u8);
            }
        } else {
            match phase {
                Phase::Boot | Phase::Joining => {
                    // A light sweeping 0 1 2 3 2 1 ...
                    let i = [0, 1, 2, 3, 2, 1][((t / 150) % 6) as usize];
                    c[i] = BLUE;
                }
                Phase::NotSetUp | Phase::NoWifi => {
                    let phase = (t % 2000) as u32;
                    let tri = if phase < 1000 { phase } else { 2000 - phase };
                    c = [AMBER.dim((40 + tri * 215 / 1000) as u8); COUNT];
                }
                Phase::Running => {
                    c[COUNT - 1] = if registered {
                        GREEN.dim(60)
                    } else {
                        AMBER.dim(60)
                    };
                }
            }
        }
        if muted {
            c[0] = MAGENTA;
        }
        if dark {
            c = [Rgb::OFF; COUNT];
        }
        if let Some(px) = pixels.as_mut() {
            px.set(c);
        }
        std::thread::sleep(PERIOD);
    }
}

/// Lit pixels (fractional) for a frame peak: about 10 dB per pixel, the
/// first at -40 dBFS.
fn lit_for(peak: u16) -> f32 {
    if peak < 50 {
        return 0.0;
    }
    let db = 20.0 * (f32::from(peak) / 32768.0).log10(); // <= 0
    ((db + 40.0) / 10.0 + 1.0).clamp(0.0, COUNT as f32)
}

/// A colour wheel: 0 to 255 runs red, green, blue and back to red.
fn wheel(pos: u8) -> Rgb {
    let p = pos as u16;
    match p {
        0..=84 => Rgb((255 - p * 3) as u8, (p * 3) as u8, 0),
        85..=169 => {
            let p = p - 85;
            Rgb(0, (255 - p * 3) as u8, (p * 3) as u8)
        }
        _ => {
            let p = p - 170;
            Rgb((p * 3) as u8, 0, (255 - p * 3) as u8)
        }
    }
}

fn save_volume(nvs: &EspDefaultNvsPartition, volume: u8) {
    match EspNvs::<NvsDefault>::new(nvs.clone(), NAMESPACE, true)
        .and_then(|n| n.set_u8(VOLUME_KEY, volume))
    {
        Ok(()) => info!("volume {volume} saved"),
        Err(e) => warn!("volume not saved ({e})"),
    }
}
