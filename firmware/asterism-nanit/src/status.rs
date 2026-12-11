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
//! | Bluetooth pairing | `PAIr` and the six-digit passkey, scrolling | blue |
//! | Online, no links | `On` (`LAn` unregistered, `rEG` registering, `rEG-` failed) | off |
//! | Online, links up | `L` and the count, e.g. `L  2` | off |
//! | A link comes up | its node number scrolls once | white for 1 s |
//! | A link goes down | `-` and its node number scroll once | red for 1 s |
//! | Audio playing | colon lit | green |
//!
//! While idle the node number scrolls once a minute.

use std::collections::BTreeSet;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use asterism_platform_esp32::StatusFeed;
use asterism_plugin_reg_asl_http::RegState;
use log::warn;

use crate::audio::Speaker;
use crate::clock::{Clock, Message};
use crate::lamp::{Colour, Lamp};

/// The board's phase, set by `main`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Boot,
    NotSetUp,
    Joining,
    NoWifi,
    Running,
}

const PERIOD: Duration = Duration::from_millis(100);
const FLASH: Duration = Duration::from_secs(1);
const IDLE_SCROLL: Duration = Duration::from_secs(60);

/// Shared state the status thread reads.
#[derive(Clone)]
pub struct Status {
    phase: Arc<Mutex<Phase>>,
    passkey: Arc<Mutex<Option<u32>>>,
    feed: Arc<Mutex<Option<StatusFeed>>>,
}

impl Status {
    /// Starts the status thread, which owns the lamp.
    pub fn start(
        node_number: Option<String>,
        clock: Clock,
        lamp: Option<Lamp>,
        speaker: Option<Speaker>,
    ) -> Status {
        let s = Status {
            phase: Arc::new(Mutex::new(Phase::Boot)),
            passkey: Arc::new(Mutex::new(None)),
            feed: Arc::new(Mutex::new(None)),
        };
        let shared = s.clone();
        let spawned = std::thread::Builder::new()
            .name("status".into())
            .stack_size(6 * 1024)
            .spawn(move || run(shared, node_number, clock, lamp, speaker));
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

    /// The onboarding plugin's passkey sink: shows or clears a passkey.
    pub fn passkey_sink(&self) -> asterism_plugin_ble_onboard::PasskeySink {
        let p = self.passkey.clone();
        Box::new(move |k| *p.lock().unwrap() = k)
    }
}

fn run(
    s: Status,
    node_number: Option<String>,
    clock: Clock,
    mut lamp: Option<Lamp>,
    speaker: Option<Speaker>,
) {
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

        // The clock.
        if let Some(k) = passkey {
            clock.show(Message::Text(format!("PAIr {k:06}")));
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
        let colour = if passkey.is_some() {
            Colour::Blue
        } else if let Some((c, _)) = flash {
            c
        } else if playing {
            Colour::Green
        } else if matches!(phase, Phase::NotSetUp | Phase::NoWifi) {
            Colour::Amber
        } else {
            Colour::Off
        };
        if let Some(l) = lamp.as_mut() {
            l.set(colour);
        }
        std::thread::sleep(PERIOD);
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
