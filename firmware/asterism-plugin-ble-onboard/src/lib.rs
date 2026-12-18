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
//! - an `onboard` thread (core 0, low priority, 6 KB stack in PSRAM) that
//!   runs only while a window is open (what touches flash, it hands to a
//!   short-lived `onboard-io` thread with an internal-RAM stack): it
//!   runs the state machine's clock, follows Wi-Fi and registration for
//!   the Status characteristic, and carries out the machine's actions:
//!   start and stop Bluetooth, show the passkey, write to flash, restart.
//!   It exits when the window closes, returning its stack;
//! - on boards with a button, a small `onboard-btn` thread that samples it
//!   every 20 ms (3 KB stack in PSRAM: it never touches flash) and starts
//!   the `onboard` thread when a long press opens a window.
//!
//! A window holds the board's maintenance lock from opening to closing: a
//! long press opens one only while no call, link or call setup is up and
//! no firmware update or web UI save is running (otherwise it is refused
//! with a log line saying which), and while it is open the node refuses
//! new calls and links. Outside a window
//! Bluetooth is not initialised at all: no controller, no host, no heap,
//! and no internal-RAM stack. The heap before and after is logged when a
//! window opens and closes.
//!
//! Never logged: setting values, the passkey, anything a client writes.

pub mod nimble;
pub mod store;

pub use asterism_ble_onboard;

use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use asterism_ble_onboard::button::{Button, Press};
use asterism_ble_onboard::machine::{Action, BootFacts, Onboarding};
use asterism_ble_onboard::wire::{NodeFacts, Registration, Wifi};
use asterism_ble_onboard::{BoardCaps, Pairing, Policy};
use asterism_platform_esp32::maintenance::{self, Activity, Busy, Guard};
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

/// How long after start the host must have synced before that is reported.
const SYNC_WAIT_MS: u64 = 5_000;
/// Button and clock sampling period.
const TICK: Duration = Duration::from_millis(20);
/// How often Wi-Fi and registration are re-read for Status.
const FACTS_EVERY_MS: u64 = 500;

/// Shows (`Some`) or clears (`None`) a passkey on the board's display.
pub type PasskeySink = Box<dyn Fn(Option<u32>) + Send>;
/// Called once when an apply starts writing the settings, before the
/// restart, so the board can show that they are being saved.
pub type SavedSink = Box<dyn Fn() + Send>;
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
    /// Shows that settings are being saved and the board will restart.
    pub saved: Option<SavedSink>,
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

/// True while an `onboard` thread is running (changed with [`SHARED`]
/// locked, so a window never ends up without one, or with two).
static WORKER_RUNNING: AtomicBool = AtomicBool::new(false);

/// What every `onboard` thread works with.
struct Ctx {
    nvs: EspDefaultNvsPartition,
    passkey: Mutex<Option<PasskeySink>>,
    saved: Mutex<Option<SavedSink>>,
    pairing: Pairing,
    wifi: Arc<Mutex<WifiSeen>>,
    feed: Arc<Mutex<Option<StatusFeed>>>,
    open: Arc<AtomicBool>,
    has_password: bool,
}

/// The maintenance lock, held from a window's opening to its closing:
/// the node refuses new calls and links meanwhile, and no firmware update
/// or web UI save runs.
static WINDOW: Mutex<Option<Guard<'static>>> = Mutex::new(None);

/// Takes the maintenance lock for a window that is about to open. Call
/// without [`SHARED`] locked: it may wait up to about a second for the
/// node thread.
fn claim_window() -> Result<(), Busy> {
    let mut w = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
    if w.is_none() {
        *w = Some(maintenance::begin(Activity::Onboarding)?);
    }
    Ok(())
}

/// Lets the lock go once the window has closed.
fn release_window() {
    let had = WINDOW.lock().unwrap_or_else(|e| e.into_inner()).take();
    if had.is_some() {
        info!("onboard: window closed; new calls and links are accepted again");
    }
}

/// Claims the worker slot if the machine needs a thread and none runs.
/// Call with [`SHARED`] locked.
fn needs_worker(s: &Shared) -> bool {
    s.machine.is_open() && !WORKER_RUNNING.swap(true, Ordering::AcqRel)
}

/// Starts an `onboard` thread for an open window.
fn spawn_worker(ctx: Arc<Ctx>) {
    let r = spawn(
        ThreadSpec {
            name: c"onboard",
            core: Core::Core0,
            priority: 3,
            // PSRAM: the window's whole life. What touches flash (NVS,
            // Bluetooth start and stop, the restart) runs on a short-lived
            // internal-RAM thread instead ([`on_internal_stack`]).
            stack: 6 * 1024,
            stack_in: StackIn::Psram,
        },
        move || {
            Worker {
                ctx,
                last_facts: 0,
                sync_due: None,
            }
            .run()
        },
    );
    if let Err(e) = r {
        warn!("onboard: could not start the onboarding thread: {e:#}");
        WORKER_RUNNING.store(false, Ordering::Release);
    }
}

/// Runs `f` on a short-lived thread whose stack is in internal RAM and
/// waits for it. A task with its stack in PSRAM must not write or read
/// flash (NVS), and Bluetooth start and stop may (PHY calibration); this
/// keeps the internal stack to the moments that need it instead of the
/// whole window. `None` if the thread could not start.
fn on_internal_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let h = spawn(
        ThreadSpec {
            name: c"onboard-io",
            core: Core::Core0,
            priority: 3,
            // The whole onboard thread used at most 2.7 KB of 6 KB on the
            // E290 with Bluetooth start and stop on it. Its least free
            // stack is logged (`onboard-io`) to size this from.
            stack: 6 * 1024,
            stack_in: StackIn::Internal,
        },
        move || {
            let r = f();
            IO_STACK_FREE.fetch_min(stack_free(), Ordering::Relaxed);
            r
        },
    );
    match h {
        Ok(h) => h.join().ok(),
        Err(e) => {
            warn!("onboard: could not start a flash thread: {e:#}");
            None
        }
    }
}

/// Wi-Fi's station has started (so the PHY is on and calibrated).
static WIFI_STARTED: AtomicBool = AtomicBool::new(false);

/// Least free stack seen on an `onboard-io` thread, bytes.
static IO_STACK_FREE: AtomicU32 = AtomicU32::new(u32::MAX);

/// The calling task's least free stack since it started, bytes.
pub(crate) fn stack_free() -> u32 {
    // SAFETY: a null handle means the calling task; ESP-IDF counts bytes.
    unsafe { esp_idf_svc::sys::uxTaskGetStackHighWaterMark(core::ptr::null_mut()) }
}

fn shown(v: u32) -> String {
    if v == u32::MAX {
        "-".into()
    } else {
        v.to_string()
    }
}

/// One line with the least free stack of the window's threads.
fn log_stacks(when: &str) {
    info!(
        "onboard: least free stack (bytes) {when}: onboard {}, onboard-io {}, nimble_host {}",
        stack_free(),
        shown(IO_STACK_FREE.load(Ordering::Relaxed)),
        shown(nimble::host_stack_free()),
    );
}

/// The running onboarding: keep it alive for as long as the firmware runs.
pub struct Onboard {
    open: Arc<AtomicBool>,
    feed: Arc<Mutex<Option<StatusFeed>>>,
    _subs: Vec<EspSubscription<'static, System>>,
}

impl Onboard {
    /// Reads the flags from NVS, decides whether a window opens now (then
    /// starts the `onboard` thread), and starts sampling the button.
    /// `provisioned`: the stored configuration passed the firmware's
    /// check.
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
                match e {
                    WifiEvent::StaStarted => WIFI_STARTED.store(true, Ordering::Relaxed),
                    WifiEvent::StaStopped => WIFI_STARTED.store(false, Ordering::Relaxed),
                    _ => {}
                }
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
        let ctx = Arc::new(Ctx {
            nvs,
            passkey: Mutex::new(setup.passkey),
            saved: Mutex::new(setup.saved),
            pairing,
            wifi,
            feed: feed.clone(),
            open: open.clone(),
            has_password,
        });
        // A window that opens at boot (not set up, after an apply, or
        // ble_boot_window) gets its thread now.
        if with_shared(|s| s.machine.is_open()).unwrap_or(false) {
            // Before the node starts there is nothing to wait for; the node
            // refuses new calls from its first tick until the window closes.
            if let Err(b) = claim_window() {
                warn!("onboard: the boot window holds no maintenance lock: {b}");
            }
        }
        if with_shared(|s| needs_worker(s)).unwrap_or(false) {
            spawn_worker(ctx.clone());
        }
        if let Some(read) = setup.button {
            let sampler = Sampler {
                read,
                button: Button::new(),
                ctx,
            };
            spawn(
                ThreadSpec {
                    name: c"onboard-btn",
                    core: Core::Core0,
                    priority: 3,
                    // Reads a GPIO and the shared state; never flash.
                    stack: 3 * 1024,
                    stack_in: StackIn::Psram,
                },
                move || sampler.run(),
            )?;
        }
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

    /// The flag behind [`Onboard::window_open`], for a thread of the
    /// board's own (the Nanit's top button mutes only while no window is
    /// open, since a short press in one admits the client).
    pub fn window_flag(&self) -> Arc<AtomicBool> {
        self.open.clone()
    }

    /// The name the board advertises in a window (`Asterism-` and the last
    /// two bytes of its Bluetooth address), for its screen to show.
    pub fn advertised_name(&self) -> String {
        nimble::advertised_name()
    }

    /// Blocks while a window is open (so a restart does not cut a client
    /// off while it reads why Wi-Fi failed).
    pub fn wait_while_open(&self) {
        while self.window_open() {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

/// Samples the button every 20 ms for as long as the firmware runs.
struct Sampler {
    read: ButtonReader,
    button: Button,
    ctx: Arc<Ctx>,
}

impl Sampler {
    fn run(mut self) {
        loop {
            let now = now_ms();
            let press = self.button.sample(now, (self.read)());
            if let Some(press) = press {
                // A long press that would open a window needs the
                // maintenance lock: an idle node, no update or save running.
                let opening =
                    press == Press::Long && !with_shared(|s| s.machine.is_open()).unwrap_or(true);
                let idle = if opening {
                    match claim_window() {
                        Ok(()) => true,
                        Err(b) => {
                            info!("onboard: long press refused: {b}");
                            false
                        }
                    }
                } else {
                    true
                };
                let start = with_shared(|s| {
                    match press {
                        Press::Long => {
                            if s.machine.long_press_if_idle(now, idle) {
                                info!("onboard: long press");
                            }
                        }
                        Press::Short => {
                            info!("onboard: short press");
                            s.machine.short_press(now);
                        }
                    }
                    needs_worker(s)
                })
                .unwrap_or(false);
                if start {
                    spawn_worker(self.ctx.clone());
                }
            }
            std::thread::sleep(TICK);
        }
    }
}

/// Runs a window: from the first action after it opens until it has
/// closed and every action is done. Then the thread exits.
struct Worker {
    ctx: Arc<Ctx>,
    last_facts: u64,
    /// When the host should have synced after a start; cleared once it
    /// has, or once the missing sync was reported.
    sync_due: Option<u64>,
}

impl Worker {
    fn run(mut self) {
        loop {
            let now = now_ms();
            if let Some(due) = self.sync_due {
                if nimble::synced() {
                    self.sync_due = None;
                } else if now >= due {
                    warn!(
                        "onboard: the Bluetooth host has not synced with the controller {} s after start: not advertising",
                        SYNC_WAIT_MS / 1000
                    );
                    self.sync_due = None;
                }
            }
            let facts = (now.saturating_sub(self.last_facts) >= FACTS_EVERY_MS).then(|| {
                self.last_facts = now;
                self.facts()
            });
            let (actions, done) = with_shared(|s| {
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
                self.ctx.open.store(s.machine.is_open(), Ordering::Relaxed);
                // Closed and nothing left to do: this thread ends. Decided
                // with SHARED locked, so a press that reopens the window
                // starts a new thread.
                let done = !s.machine.is_open() && a.is_empty() && s.conn.is_none();
                if done {
                    WORKER_RUNNING.store(false, Ordering::Release);
                }
                (a, done)
            })
            .unwrap_or((Vec::new(), true));
            for a in actions {
                self.carry_out(a);
            }
            if done {
                release_window();
                return;
            }
            std::thread::sleep(TICK);
        }
    }

    fn facts(&self) -> NodeFacts {
        let wifi = self
            .ctx
            .wifi
            .lock()
            .map(|w| w.wifi)
            .unwrap_or(Wifi::Joining);
        let feed = self.ctx.feed.lock().ok().and_then(|f| f.clone());
        let registration = match feed.as_ref().map(StatusFeed::registration) {
            None if self.ctx.has_password => Registration::Pending,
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
                let nvs = self.ctx.nvs.clone();
                if let Some(Ok(stored)) = on_internal_stack(move || store::read(&nvs)) {
                    with_shared(|s| s.machine.set_stored(stored));
                }
                sys::log_heap("onboard: before Bluetooth");
                let passkey = self.ctx.pairing == Pairing::Passkey;
                let start = move || nimble::start(passkey).map_err(|e| e.to_string());
                // With Wi-Fi started the radio's PHY is already on and
                // calibrated, so starting Bluetooth touches no flash and
                // runs here, on this PSRAM stack: no internal stack on top
                // of what controller enable allocates (7 KiB measured on a
                // running node). Before Wi-Fi (at boot, or on a board that
                // is not provisioned) the PHY's first enable may read its
                // calibration from NVS, so it runs on onboard-io; the node
                // is not running then.
                let started = if WIFI_STARTED.load(Ordering::Relaxed) {
                    Some(start())
                } else {
                    on_internal_stack(start)
                };
                match started {
                    Some(Ok(())) => {
                        info!("onboard: window open, Bluetooth on");
                        self.sync_due = Some(now_ms() + SYNC_WAIT_MS);
                        sys::log_heap("onboard: Bluetooth on");
                    }
                    Some(Err(e)) => warn!("onboard: Bluetooth did not start: {e}"),
                    None => warn!("onboard: Bluetooth did not start"),
                }
            }
            Action::StopBle => {
                // On this thread, in PSRAM: stopping and de-initialising
                // touches no flash (no bonds, no stored CCCDs), and a new
                // internal stack here would add to what Bluetooth still
                // holds until it is freed.
                nimble::stop();
                info!("onboard: Bluetooth off and de-initialised");
                sys::log_heap("onboard: Bluetooth off");
                log_stacks("at Bluetooth off");
            }
            Action::Advertise => nimble::advertise(),
            Action::Disconnect(c) => nimble::disconnect(c),
            Action::ShowPasskey(p) => {
                if let Ok(Some(show)) = self.ctx.passkey.lock().as_deref() {
                    show(Some(p.value()));
                }
            }
            Action::HidePasskey => {
                if let Ok(Some(show)) = self.ctx.passkey.lock().as_deref() {
                    show(None);
                }
            }
            Action::Commit(plan) => {
                if let Ok(Some(show)) = self.ctx.saved.lock().as_deref() {
                    show();
                }
                info!("onboard: apply: writing {:?}", plan.writes);
                let nvs = self.ctx.nvs.clone();
                let ok = match on_internal_stack(move || {
                    store::commit(&nvs, &plan).map_err(|e| e.to_string())
                }) {
                    Some(Ok(())) => true,
                    Some(Err(e)) => {
                        warn!("onboard: apply failed: {e}");
                        false
                    }
                    None => false,
                };
                with_shared(|s| s.machine.commit_done(now_ms(), ok));
                log_stacks("after the apply");
                if ok {
                    info!("onboard: settings stored; restarting");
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
                // Long enough for a display to show that the settings were
                // saved (an e-ink partial refresh takes about 0.5 s).
                let shows = self.ctx.saved.lock().is_ok_and(|s| s.is_some());
                std::thread::sleep(Duration::from_millis(if shows { 1_500 } else { 200 }));
                // Shutdown handlers may write flash (Wi-Fi state).
                on_internal_stack(|| -> () { esp_idf_svc::hal::reset::restart() });
                // Only if that thread could not start.
                esp_idf_svc::hal::reset::restart();
            }
        }
    }
}
