//! # asterism-plugin-ble-onboard
//!
//! Bluetooth LE onboarding on an ESP32-S3 with NimBLE (through
//! esp-idf-svc's bindings): a phone or laptop writes Wi-Fi and node
//! settings over the GATT profile in `docs/ble-onboarding.md`.
//!
//! The profile, validation and the window and pairing rules are in
//! `asterism-ble-onboard` (host-tested); this crate is the glue:
//!
//! - [`nimble`]: the GATT server and GAP events;
//! - [`store`]: reading the configuration from NVS and committing a plan;
//! - an `onboard` thread (core 0, low priority) that samples the button,
//!   runs the state machine's clock, follows Wi-Fi and registration for
//!   the Status characteristic, and carries out the machine's actions:
//!   start and stop Bluetooth, show the passkey, write to flash, restart.
//!
//! Outside a window Bluetooth is not initialised at all: no controller, no
//! host, no heap. The heap before and after is logged when a window opens
//! and closes.
//!
//! Never logged: setting values, the passkey, anything a client writes.

pub mod nimble;
pub mod store;

pub use asterism_ble_onboard;

use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use asterism_ble_onboard::button::{Button, Press};
use asterism_ble_onboard::machine::{Action, BootFacts, Onboarding};
use asterism_ble_onboard::wire::{NodeFacts, Registration, Wifi};
use asterism_ble_onboard::{BoardCaps, Pairing, Policy};
use asterism_platform_esp32::sys::{self, now_ms, spawn, StackIn, ThreadSpec};
use asterism_platform_esp32::StatusFeed;
use asterism_plugin_reg_asl_http::{FailReason, RegState};
use esp_idf_svc::eventloop::{EspSubscription, EspSystemEventLoop, System};
use esp_idf_svc::hal::cpu::Core;
use esp_idf_svc::ipv4;
use esp_idf_svc::netif::IpEvent;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::wifi::WifiEvent;
use log::{info, warn};

/// Button and clock sampling period.
const TICK: Duration = Duration::from_millis(20);
/// How often Wi-Fi and registration are re-read for Status.
const FACTS_EVERY_MS: u64 = 500;

/// Shows (`Some`) or clears (`None`) a passkey on the board's display.
pub type PasskeySink = Box<dyn Fn(Option<u32>) + Send>;
/// Reads the button: true while pressed.
pub type ButtonReader = Box<dyn FnMut() -> bool + Send>;

/// What the board provides.
pub struct Setup {
    /// Board name for the Info characteristic.
    pub board: &'static str,
    /// Its button, if it has a usable one.
    pub button: Option<ButtonReader>,
    /// Its display, if it can show a passkey. With one, pairing is by
    /// passkey; without, by button press.
    pub passkey: Option<PasskeySink>,
    /// Board-specific settings it takes.
    pub caps: BoardCaps,
}

/// The state shared by the NimBLE callbacks and the onboarding thread.
pub(crate) struct Shared {
    pub(crate) machine: Onboarding,
    facts: NodeFacts,
    board: &'static str,
    conn: Option<u16>,
    pub(crate) subscribed: bool,
}

impl Shared {
    pub(crate) fn connected(&mut self, conn: u16) {
        self.conn = Some(conn);
        self.subscribed = false;
        self.machine.connected(conn);
    }

    pub(crate) fn disconnected(&mut self, conn: u16) {
        if self.conn == Some(conn) {
            self.conn = None;
            self.subscribed = false;
        }
        self.machine.disconnected(conn);
    }

    pub(crate) fn info(&self) -> Vec<u8> {
        self.machine.info(env!("CARGO_PKG_VERSION"), self.board)
    }

    pub(crate) fn status(&self, conn: u16) -> Vec<u8> {
        self.machine.status(conn, now_ms(), &self.facts)
    }
}

static SHARED: Mutex<Option<Shared>> = Mutex::new(None);

/// Runs `f` on the shared state; `None` before [`Onboard::start`].
pub(crate) fn with_shared<T>(f: impl FnOnce(&mut Shared) -> T) -> Option<T> {
    let mut g = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    g.as_mut().map(f)
}

/// Wi-Fi as the event loop reports it.
#[derive(Clone, Copy)]
struct WifiSeen {
    wifi: Wifi,
}

/// The running onboarding: keep it alive for as long as the firmware runs.
pub struct Onboard {
    open: Arc<AtomicBool>,
    feed: Arc<Mutex<Option<StatusFeed>>>,
    _subs: Vec<EspSubscription<'static, System>>,
}

impl Onboard {
    /// Reads the flags from NVS, decides whether a window opens now, and
    /// starts the `onboard` thread. `provisioned`: the stored
    /// configuration passed the firmware's check.
    pub fn start(
        setup: Setup,
        nvs: EspDefaultNvsPartition,
        sys_loop: &EspSystemEventLoop,
        provisioned: bool,
    ) -> anyhow::Result<Onboard> {
        let pairing = if setup.passkey.is_some() {
            Pairing::Passkey
        } else {
            Pairing::Button
        };
        let policy = Policy {
            pairing,
            has_button: setup.button.is_some(),
            caps: setup.caps,
        };
        let facts = BootFacts {
            provisioned,
            boot_window: store::boot_window(&nvs),
            after_apply: store::take_after_apply(&nvs),
        };
        let stored = store::read(&nvs).unwrap_or_default();
        let has_password = stored.contains("node_password");
        let mut machine = Onboarding::new(policy);
        machine.set_stored(stored);
        machine.boot(now_ms(), facts);
        info!(
            "onboard: Bluetooth LE onboarding, pairing by {}, button {}, window after power-on {}; {}",
            match pairing {
                Pairing::Passkey => "passkey on the display",
                Pairing::Button => "button press",
            },
            if policy.has_button { "yes" } else { "none" },
            if facts.boot_window { "on" } else { "off" },
            machine.describe()
        );
        *SHARED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Shared {
            machine,
            facts: NodeFacts {
                wifi: if provisioned {
                    Wifi::Joining
                } else {
                    Wifi::NotConfigured
                },
                registration: Registration::Off,
            },
            board: setup.board,
            conn: None,
            subscribed: false,
        });

        let wifi = Arc::new(Mutex::new(WifiSeen {
            wifi: if provisioned {
                Wifi::Joining
            } else {
                Wifi::NotConfigured
            },
        }));
        let mut subs = Vec::new();
        {
            let w = wifi.clone();
            subs.push(sys_loop.subscribe::<WifiEvent, _>(move |e| {
                let new = match e {
                    WifiEvent::StaStarted | WifiEvent::StaConnected(_) => Some(Wifi::Joining),
                    WifiEvent::StaDisconnected(d) => Some(Wifi::Failed { reason: d.reason() }),
                    _ => None,
                };
                if let (Some(n), Ok(mut g)) = (new, w.lock()) {
                    g.wifi = n;
                }
            })?);
            let w = wifi.clone();
            subs.push(sys_loop.subscribe::<IpEvent, _>(move |e| {
                if let IpEvent::DhcpIpAssigned(a) = e {
                    let ip: ipv4::Ipv4Addr = a.ip();
                    if let Ok(mut g) = w.lock() {
                        g.wifi = Wifi::Connected(Ipv4Addr::from(ip.octets()));
                    }
                }
            })?);
        }

        let open = Arc::new(AtomicBool::new(false));
        let feed: Arc<Mutex<Option<StatusFeed>>> = Arc::new(Mutex::new(None));
        let worker = Worker {
            nvs,
            button: setup.button.map(|r| (r, Button::new())),
            passkey: setup.passkey,
            pairing,
            wifi,
            feed: feed.clone(),
            open: open.clone(),
            has_password,
            last_facts: 0,
        };
        spawn(
            ThreadSpec {
                name: c"onboard",
                core: Core::Core0,
                priority: 3,
                // Internal RAM: this thread writes NVS (flash), which a
                // task with its stack in PSRAM must not do. It also runs
                // nimble_port_init and _deinit.
                stack: 6 * 1024,
                stack_in: StackIn::Internal,
            },
            move || worker.run(),
        )?;
        Ok(Onboard {
            open,
            feed,
            _subs: subs,
        })
    }

    /// Hands over the running node's status, for registration in Status.
    pub fn attach(&self, feed: StatusFeed) {
        if let Ok(mut f) = self.feed.lock() {
            *f = Some(feed);
        }
    }

    /// Whether a window is open.
    pub fn window_open(&self) -> bool {
        self.open.load(Ordering::Relaxed)
    }

    /// Blocks while a window is open (so a restart does not cut a client
    /// off while it reads why Wi-Fi failed).
    pub fn wait_while_open(&self) {
        while self.window_open() {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

struct Worker {
    nvs: EspDefaultNvsPartition,
    button: Option<(ButtonReader, Button)>,
    passkey: Option<PasskeySink>,
    pairing: Pairing,
    wifi: Arc<Mutex<WifiSeen>>,
    feed: Arc<Mutex<Option<StatusFeed>>>,
    open: Arc<AtomicBool>,
    has_password: bool,
    last_facts: u64,
}

impl Worker {
    fn run(mut self) {
        loop {
            let now = now_ms();
            let press = self
                .button
                .as_mut()
                .and_then(|(read, b)| b.sample(now, read()));
            let facts = (now.saturating_sub(self.last_facts) >= FACTS_EVERY_MS).then(|| {
                self.last_facts = now;
                self.facts()
            });
            let actions = with_shared(|s| {
                match press {
                    Some(Press::Long) => {
                        info!("onboard: long press");
                        s.machine.long_press(now);
                    }
                    Some(Press::Short) => {
                        info!("onboard: short press");
                        s.machine.short_press(now);
                    }
                    None => {}
                }
                let mut changed = false;
                if let Some(f) = facts {
                    if f != s.facts {
                        s.facts = f;
                        changed = true;
                    }
                }
                s.machine.tick(now);
                let mut a = s.machine.take_actions();
                if changed && s.conn.is_some() {
                    a.push(Action::Notify);
                }
                self.open.store(s.machine.is_open(), Ordering::Relaxed);
                a
            })
            .unwrap_or_default();
            for a in actions {
                self.carry_out(a);
            }
            std::thread::sleep(TICK);
        }
    }

    fn facts(&self) -> NodeFacts {
        let wifi = self.wifi.lock().map(|w| w.wifi).unwrap_or(Wifi::Joining);
        let feed = self.feed.lock().ok().and_then(|f| f.clone());
        let registration = match feed.as_ref().map(StatusFeed::registration) {
            None if self.has_password => Registration::Pending,
            None => Registration::Off,
            Some(None) => Registration::Off,
            Some(Some(RegState::Unregistered)) => Registration::Pending,
            Some(Some(RegState::Registered(p))) => Registration::Registered {
                address: p.ip,
                port: p.port,
            },
            Some(Some(RegState::Failed(r))) => Registration::Failed {
                network: matches!(r, FailReason::Transport(_)),
            },
        };
        NodeFacts { wifi, registration }
    }

    fn carry_out(&mut self, a: Action) {
        match a {
            Action::StartBle => {
                if let Ok(stored) = store::read(&self.nvs) {
                    with_shared(|s| s.machine.set_stored(stored));
                }
                sys::log_heap("onboard: before Bluetooth");
                match nimble::start(self.pairing == Pairing::Passkey) {
                    Ok(()) => {
                        info!("onboard: window open, Bluetooth on");
                        sys::log_heap("onboard: Bluetooth on");
                    }
                    Err(e) => warn!("onboard: Bluetooth did not start: {e}"),
                }
            }
            Action::StopBle => {
                nimble::stop();
                info!("onboard: window closed, Bluetooth off and de-initialised");
                sys::log_heap("onboard: Bluetooth off");
                // SAFETY: a null handle means the calling task.
                let free =
                    unsafe { esp_idf_svc::sys::uxTaskGetStackHighWaterMark(core::ptr::null_mut()) };
                info!("onboard: least free stack {free} bytes");
            }
            Action::Advertise => nimble::advertise(),
            Action::Disconnect(c) => nimble::disconnect(c),
            Action::ShowPasskey(p) => {
                if let Some(show) = &self.passkey {
                    show(Some(p.value()));
                }
            }
            Action::HidePasskey => {
                if let Some(show) = &self.passkey {
                    show(None);
                }
            }
            Action::Commit(plan) => {
                info!("onboard: apply: writing {:?}", plan.writes);
                let ok = match store::commit(&self.nvs, &plan) {
                    Ok(()) => true,
                    Err(e) => {
                        warn!("onboard: apply failed: {e}");
                        false
                    }
                };
                with_shared(|s| s.machine.commit_done(now_ms(), ok));
                if ok {
                    info!("onboard: settings stored; restarting in 2 s");
                }
            }
            Action::Notify => {
                let msg = with_shared(|s| match (s.conn, s.subscribed) {
                    (Some(c), true) => Some((c, s.status(c))),
                    _ => None,
                })
                .flatten();
                if let Some((c, v)) = msg {
                    nimble::notify(c, &v);
                }
            }
            Action::Restart => {
                info!("onboard: restarting with the new settings");
                std::thread::sleep(Duration::from_millis(200));
                esp_idf_svc::hal::reset::restart();
            }
        }
    }
}
