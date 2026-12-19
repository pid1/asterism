//! What the clock and the lamp show.
//!
//! The clock always says what is going on in characters; the lamp adds a
//! colour, so no state is shown by colour alone.
//!
//! | State | Clock | Lamp |
//! |---|---|---|
//! | Boot | node number scrolls once, then `----` | off |
//! | Not set up | `SEtUP` scrolling | amber |
//! | Joining Wi-Fi | `JOIn` | off |
//! | No Wi-Fi | `no nEt` scrolling | amber |
//! | Bluetooth setup window open | `bLE` | blue |
//! | Settings saved over Bluetooth, restarting | `donE` | green |
//! | Bluetooth pairing | `PAIr` and the six-digit passkey, scrolling | blue |
//! | Online, no links | `On` (`LAn` unregistered, `rEG` registering, `rEG-` failed) | off |
//! | Online, links up | `L` and the count, e.g. `L  2` | off |
//! | A link comes up | its node number scrolls once | white for 1 s |
//! | A link goes down | `-` and its node number scroll once | red for 1 s |
//! | Audio playing | colon lit | green (also while muted) |
//! | Speaker muted, or volume 0 | a point after the text, e.g. `On.` | purple, solid |
//!
//! While idle the node number scrolls once a minute.
//!
//! The buttons (the top one, and up and down for brightness and volume on
//! the side):
//!
//! | Button | Does | Clock for 1.5 s |
//! |---|---|---|
//! | Top, short press | mute or unmute the speaker (while no Bluetooth setup window is open; in one, it admits the client) | `OFF`, or the volume when unmuting |
//! | Top, held 3 s | opens a Bluetooth setup window (the onboarding plugin) | `bLE` (blue) until the window closes; `PAIr` and the passkey while pairing |
//! | Volume up, down | volume in steps of 10, 0 to 100; saved as `volume` 3 s after the last press | `u 70`, lamp blue (as the MagTag's blue volume bar; purple at 0) |
//! | Brightness up, down | the lamp's brightness, 0 (lamp off) to 7 (full, the default); saved as `brightness` 3 s after the last press | `br 3`, lamp white at the new level |
//!
//! At brightness 0 the lamp still shows the setup and pairing blue and a
//! button's colour, at the lowest level. The clock keeps its own fixed brightness.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use asterism_platform_esp32::config::NAMESPACE;
use asterism_platform_esp32::StatusFeed;
use asterism_plugin_ble_onboard::asterism_ble_onboard::button::{Button, Press};
use asterism_plugin_reg_asl_http::RegState;
use esp_idf_svc::hal::gpio::{Input, PinDriver};
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use log::{info, warn};

use crate::audio::Speaker;
use crate::clock::{Clock, Message};
use crate::lamp::{Colour, Lamp, MAX_LEVEL};

/// NVS keys this board reads (and the buttons write).
pub const VOLUME_KEY: &str = "volume";
pub const BRIGHTNESS_KEY: &str = "brightness";

const VOLUME_STEP: u8 = 10;
/// How long a button's readout stays on the clock.
const READOUT: Duration = Duration::from_millis(1_500);
/// A setting is saved this long after its last change.
const SAVE_AFTER: Duration = Duration::from_secs(3);

/// The top button's pin, shared with the onboarding plugin's sampler.
pub type TopButton = Arc<Mutex<PinDriver<'static, Input>>>;

/// What the buttons need: their pins, where settings are saved, and
/// whether a Bluetooth setup window is open (then a short press on the
/// top button belongs to the onboarding plugin).
pub struct Controls {
    pub top: TopButton,
    pub brightness_up: PinDriver<'static, Input>,
    pub brightness_down: PinDriver<'static, Input>,
    pub volume_up: PinDriver<'static, Input>,
    pub volume_down: PinDriver<'static, Input>,
    pub brightness: u8,
    pub nvs: EspDefaultNvsPartition,
}

/// The board's phase, set by `main`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Boot,
    NotSetUp,
    Joining,
    NoWifi,
    Running,
}

const PERIOD: Duration = Duration::from_millis(50);
const FLASH: Duration = Duration::from_secs(1);
const IDLE_SCROLL: Duration = Duration::from_secs(60);

/// Shared state the status thread reads.
#[derive(Clone)]
pub struct Status {
    phase: Arc<Mutex<Phase>>,
    passkey: Arc<Mutex<Option<u32>>>,
    feed: Arc<Mutex<Option<StatusFeed>>>,
    /// The onboarding plugin's "window open" flag, once it has started.
    window: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    /// Settings sent over Bluetooth are being saved (restart follows).
    saved: Arc<AtomicBool>,
}

impl Status {
    /// Starts the status thread, which owns the lamp.
    pub fn start(
        node_number: Option<String>,
        clock: Clock,
        lamp: Option<Lamp>,
        speaker: Option<Speaker>,
        controls: Controls,
    ) -> Status {
        let s = Status {
            phase: Arc::new(Mutex::new(Phase::Boot)),
            passkey: Arc::new(Mutex::new(None)),
            feed: Arc::new(Mutex::new(None)),
            window: Arc::new(Mutex::new(None)),
            saved: Arc::new(AtomicBool::new(false)),
        };
        let shared = s.clone();
        let spawned = std::thread::Builder::new()
            .name("status".into())
            .stack_size(6 * 1024)
            .spawn(move || run(shared, node_number, clock, lamp, speaker, controls));
        if let Err(e) = spawned {
            warn!("status: thread not started ({e}); clock and lamp idle");
        }
        s
    }

    pub fn phase(&self, p: Phase) {
        *self.phase.lock().unwrap() = p;
    }

    /// Attaches the running node's status.
    pub fn attach(&self, feed: StatusFeed) {
        *self.feed.lock().unwrap() = Some(feed);
        self.phase(Phase::Running);
    }

    /// Hands over the onboarding plugin's "window open" flag. Until then
    /// the top button does not mute.
    pub fn attach_window(&self, open: Arc<AtomicBool>) {
        *self.window.lock().unwrap() = Some(open);
    }

    /// The onboarding plugin's passkey sink: shows or clears a passkey.
    pub fn passkey_sink(&self) -> asterism_plugin_ble_onboard::PasskeySink {
        let p = self.passkey.clone();
        Box::new(move |k| *p.lock().unwrap() = k)
    }

    /// The onboarding plugin's "settings saved" sink: the clock shows
    /// `donE` and the lamp is green until the restart.
    pub fn saved_sink(&self) -> asterism_plugin_ble_onboard::SavedSink {
        let s = self.saved.clone();
        Box::new(move || s.store(true, Ordering::Relaxed))
    }
}

/// A side button's last reading, for press edges.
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
    node_number: Option<String>,
    clock: Clock,
    mut lamp: Option<Lamp>,
    speaker: Option<Speaker>,
    c: Controls,
) {
    let start = Instant::now();
    let mut top = Button::new();
    let (mut bu, mut bd, mut vu, mut vd) = (
        Edge::default(),
        Edge::default(),
        Edge::default(),
        Edge::default(),
    );
    let mut brightness = c.brightness.min(MAX_LEVEL);
    // A button's readout, its lamp colour, and when it goes away.
    let mut readout: Option<(String, Instant)> = None;
    let mut readout_colour = Colour::Off;
    let mut volume_dirty: Option<Instant> = None;
    let mut brightness_dirty: Option<Instant> = None;
    let number = node_number.unwrap_or_default();
    let mut legs: BTreeSet<String> = BTreeSet::new();
    let mut flash: Option<(Colour, Instant)> = None;
    // A one-off scroll in progress: text and when it ends.
    let mut once: Option<(String, Instant)> = None;
    let mut last_idle_scroll = Instant::now();
    let mut boot_shown = false;
    loop {
        let phase = *s.phase.lock().unwrap();
        let passkey = *s.passkey.lock().unwrap();
        let window_open = s
            .window
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|w| w.load(Ordering::Relaxed));

        // Buttons.
        let now_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        let top_down = c.top.lock().unwrap_or_else(|e| e.into_inner()).is_low();
        if top.sample(now_ms, top_down) == Some(Press::Short)
            && passkey.is_none()
            && s.window
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|w| !w.load(Ordering::Relaxed))
        {
            if let Some(sp) = &speaker {
                let muted = !sp.muted.load(Ordering::Relaxed);
                sp.muted.store(muted, Ordering::Relaxed);
                info!("top button: speaker {}", if muted { "muted" } else { "on" });
                let text = if muted {
                    "OFF".to_string()
                } else {
                    volume_text(sp.volume.load(Ordering::Relaxed))
                };
                readout = Some((text, Instant::now() + READOUT));
                let silent = muted || sp.volume.load(Ordering::Relaxed) == 0;
                readout_colour = if silent { Colour::Purple } else { Colour::Blue };
            }
        }
        if let Some(sp) = &speaker {
            let up = vu.pressed(&c.volume_up);
            let down = vd.pressed(&c.volume_down);
            if up != down {
                let v = sp.volume.load(Ordering::Relaxed);
                let v = if up {
                    v.saturating_add(VOLUME_STEP).min(100)
                } else {
                    v.saturating_sub(VOLUME_STEP)
                };
                sp.volume.store(v, Ordering::Relaxed);
                info!(
                    "volume {} button: volume {v}",
                    if up { "up" } else { "down" }
                );
                readout = Some((volume_text(v), Instant::now() + READOUT));
                // Volume 0 is as good as muted, and shows as muted.
                readout_colour = if v == 0 { Colour::Purple } else { Colour::Blue };
                volume_dirty = Some(Instant::now());
            }
            if volume_dirty.is_some_and(|t| t.elapsed() >= SAVE_AFTER) {
                volume_dirty = None;
                save(&c.nvs, VOLUME_KEY, sp.volume.load(Ordering::Relaxed));
            }
        }
        let up = bu.pressed(&c.brightness_up);
        let down = bd.pressed(&c.brightness_down);
        if up != down {
            brightness = if up {
                (brightness + 1).min(MAX_LEVEL)
            } else {
                brightness.saturating_sub(1)
            };
            info!(
                "brightness {} button: brightness {brightness}",
                if up { "up" } else { "down" }
            );
            readout = Some((format!("br{brightness:>2}"), Instant::now() + READOUT));
            readout_colour = Colour::White;
            brightness_dirty = Some(Instant::now());
        }
        if brightness_dirty.is_some_and(|t| t.elapsed() >= SAVE_AFTER) {
            brightness_dirty = None;
            save(&c.nvs, BRIGHTNESS_KEY, brightness);
        }
        if readout
            .as_ref()
            .is_some_and(|(_, end)| Instant::now() >= *end)
        {
            readout = None;
        }
        // Muted, or turned down to 0: the speaker is silent either way.
        let muted = speaker.as_ref().is_some_and(|sp| {
            sp.muted.load(Ordering::Relaxed) || sp.volume.load(Ordering::Relaxed) == 0
        });
        // At 0 the lamp is off but for a passkey or a readout, which show
        // at the lowest level.
        let lamp_level =
            if brightness == 0 && (passkey.is_some() || readout.is_some() || window_open) {
                1
            } else {
                brightness
            };
        let playing = speaker
            .as_ref()
            .is_some_and(|sp| sp.playing.load(Ordering::Relaxed));

        // What the node says, when running.
        let mut base = String::from("----");
        if phase == Phase::Running {
            let feed = s.feed.lock().unwrap().clone();
            if let Some(feed) = feed {
                let snap = feed.snapshot();
                let now: BTreeSet<String> = snap
                    .as_ref()
                    .map(|sn| {
                        sn.legs
                            .iter()
                            .filter(|l| l.kind.is_some())
                            .map(|l| l.id.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                for up in now.difference(&legs) {
                    once = Some(scroll_once(&clock, up, &base_text(&feed, now.len())));
                    flash = Some((Colour::White, Instant::now()));
                }
                for down in legs.difference(&now) {
                    let t = format!("-{down}");
                    once = Some(scroll_once(&clock, &t, &base_text(&feed, now.len())));
                    flash = Some((Colour::Red, Instant::now()));
                }
                legs = now;
                base = base_text(&feed, legs.len());
            }
        }

        let saved = s.saved.load(Ordering::Relaxed);

        // The clock.
        if saved {
            clock.text("donE");
            once = None;
        } else if let Some(k) = passkey {
            clock.show(Message::Text(format!("PAIr {k:06}")));
            once = None;
        } else if let Some((text, _)) = &readout {
            clock.text(text);
            once = None;
        } else if window_open && phase != Phase::NotSetUp {
            clock.text("bLE");
            once = None;
        } else if once.as_ref().is_some_and(|(_, end)| Instant::now() < *end) {
            // A one-off scroll is running; it ends on `base` by itself.
        } else {
            once = None;
            match phase {
                Phase::Boot => {
                    if !boot_shown && !number.is_empty() {
                        once = Some(scroll_once(&clock, &number, "----"));
                        boot_shown = true;
                    }
                }
                Phase::NotSetUp => clock.text("SEtUP"),
                Phase::Joining => clock.text("JOIn"),
                Phase::NoWifi => clock.text("no nEt"),
                Phase::Running => {
                    if legs.is_empty()
                        && !playing
                        && !number.is_empty()
                        && last_idle_scroll.elapsed() >= IDLE_SCROLL
                    {
                        last_idle_scroll = Instant::now();
                        once = Some(scroll_once(&clock, &number, &base));
                    } else if muted {
                        clock.text(&format!("{base}."));
                    } else {
                        clock.text(&base);
                    }
                }
            }
        }
        clock.colon(playing);

        // The lamp.
        if flash.is_some_and(|(_, t)| t.elapsed() >= FLASH) {
            flash = None;
        }
        let colour = if saved {
            Colour::Green
        } else if passkey.is_some() {
            Colour::Blue
        } else if readout.is_some() {
            readout_colour
        } else if window_open && phase != Phase::NotSetUp {
            Colour::Blue
        } else if let Some((c, _)) = flash {
            c
        } else if playing {
            // Green while someone transmits, muted or not.
            Colour::Green
        } else if muted {
            Colour::Purple
        } else if matches!(phase, Phase::NotSetUp | Phase::NoWifi) {
            Colour::Amber
        } else {
            Colour::Off
        };
        if let Some(l) = lamp.as_mut() {
            l.set(colour, lamp_level);
        }
        std::thread::sleep(PERIOD);
    }
}

/// The volume readout, e.g. `u 70`.
fn volume_text(v: u8) -> String {
    format!("u{v:>3}")
}

/// Saves a button-changed setting to NVS.
fn save(nvs: &EspDefaultNvsPartition, key: &str, value: u8) {
    match EspNvs::<NvsDefault>::new(nvs.clone(), NAMESPACE, true).and_then(|n| n.set_u8(key, value))
    {
        Ok(()) => info!("{key} {value} saved"),
        Err(e) => warn!("{key} not saved ({e})"),
    }
}

/// Starts a one-off scroll of `text` ending on `then`; returns it with the
/// time it will have finished.
fn scroll_once(clock: &Clock, text: &str, then: &str) -> (String, Instant) {
    clock.show(Message::Once {
        text: text.to_string(),
        then: then.to_string(),
    });
    // 300 ms a step, text length plus four blank steps.
    let steps = text.chars().count() as u64 + 4;
    (
        text.to_string(),
        Instant::now() + Duration::from_millis(300 * steps),
    )
}

/// The resting text: the link count, or the registration state.
fn base_text(feed: &StatusFeed, links: usize) -> String {
    if links > 0 {
        return format!("L{links:>3}");
    }
    match feed.registration() {
        None => "LAn".into(),
        Some(RegState::Registered(_)) => "On".into(),
        Some(RegState::Unregistered) => "rEG".into(),
        Some(RegState::Failed(_)) => "rEG-".into(),
    }
}
