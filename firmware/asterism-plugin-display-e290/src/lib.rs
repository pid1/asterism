//! # asterism-plugin-display-e290
//!
//! The node's status screen on the Heltec Vision Master E290's 2.9" e-ink
//! panel. What to draw and when to refresh come from
//! `asterism-plugin-display-status`; this crate owns the panel:
//!
//! - [`ssd1680`]: the panel driver (SPI2 at 4 MHz, write only; panel power
//!   on Vext);
//! - [`Display::start`]: a `display` thread on core 0 at low priority that
//!   receives [`Status`] values over a bounded channel, keeps only the
//!   newest, and refreshes the panel when the refresh policy says so. The
//!   20 ms node thread on core 1 never touches the panel or waits for it.
//!
//! Memory: everything the display thread allocates (the rendered frames,
//! the two panel images, the scene text) comes from PSRAM, through
//! [`PsramForChosenThreads`], the global allocator this crate installs:
//! about 25 KiB of internal RAM at peak before (issue #76). Only the
//! 64-byte buffer each SPI transfer is copied through stays internal; see
//! [`ssd1680`].
//!
//! Driven on hardware (refresh timing, frames identical to the host render,
//! no late ticks); what the panel shows has not been checked by eye yet. See
//! the bring-up results on the platform page (docs/platforms/heltec-e290.md).

pub mod ssd1680;

use std::net::Ipv4Addr;
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::time::Duration;

use asterism_platform_esp32::sys::{self, spawn, PsramForChosenThreads, StackIn, ThreadSpec};
use asterism_platform_esp32::StatusFeed;
use asterism_plugin_display_status::{Leg, RefreshKind, Registration, StatusDisplay};
pub use asterism_plugin_display_status::{State, Status};
use asterism_plugin_reg_asl_http::{FailReason, RegState};
use esp_idf_svc::hal::cpu::Core;
use esp_idf_svc::hal::gpio::{Gpio1, Gpio18, Gpio2, Gpio3, Gpio4, Gpio5, Gpio6, PinDriver, Pull};
use esp_idf_svc::hal::spi::config::{Config, DriverConfig};
use esp_idf_svc::hal::spi::{Dma, SpiDeviceDriver, SPI2};
use esp_idf_svc::hal::units::Hertz;
use log::{info, warn};

use crate::ssd1680::Panel;
pub use crate::ssd1680::Timing;

/// A 296 x 128 black-and-white e-ink panel the display thread can drive.
/// Panel images are [`ssd1680::RAM_BYTES`] long: 296 gate lines of 16
/// bytes, a set bit white.
pub trait EPaper: Send + 'static {
    /// Controller and bus, for the log.
    const NAME: &'static str;
    /// The panel's partial refresh has been seen to change the glass, so
    /// the display thread may use it between full refreshes (issue #98).
    const PARTIAL: bool = false;
    /// Renders `frame` into a panel image (`out` is [`ssd1680::RAM_BYTES`]
    /// long). The default is the E290's orientation.
    fn render(&self, frame: &asterism_plugin_display_status::Framebuffer, out: &mut [u8]) {
        ssd1680::to_panel_into(frame, out);
    }
    /// Shows `new`; `previous` is what the panel shows now, if known.
    fn update(
        &mut self,
        kind: RefreshKind,
        new: &[u8],
        previous: Option<&[u8]>,
    ) -> anyhow::Result<Timing>;
}

impl EPaper for Panel {
    const NAME: &'static str = "SSD1680, SPI 4 MHz";
    /// Seen to update the glass cleanly on 2026-12-17 (issue #98).
    const PARTIAL: bool = true;
    fn update(
        &mut self,
        kind: RefreshKind,
        new: &[u8],
        previous: Option<&[u8]>,
    ) -> anyhow::Result<Timing> {
        Panel::update(self, kind, new, previous)
    }
}

/// The display thread's heap allocations go to PSRAM; every other
/// thread's are served as before. Linked only with the `display` feature.
#[global_allocator]
static ALLOCATOR: PsramForChosenThreads = PsramForChosenThreads;

/// Statuses queued for the display thread; older ones are dropped.
const QUEUE: usize = 2;
/// SPI clock. The SSD1680 takes up to 20 MHz for writes; 4 MHz leaves
/// margin for the board's traces and still writes both RAMs (9.5 KB) in
/// about 20 ms.
const SPI_HZ: u32 = 4_000_000;
/// FreeRTOS priority: below the registration, DNS and validation threads
/// (4) and far below the node thread (20, on the other core).
const PRIORITY: u8 = 2;

/// The E290's panel pins (Heltec's pin table for the board; see the
/// platform page).
pub struct Pins {
    /// SPI controller for the panel.
    pub spi: SPI2<'static>,
    /// SPI data out (panel SDI), GPIO1.
    pub mosi: Gpio1<'static>,
    /// SPI clock, GPIO2.
    pub sck: Gpio2<'static>,
    /// Chip select, GPIO3.
    pub cs: Gpio3<'static>,
    /// Data/command, GPIO4.
    pub dc: Gpio4<'static>,
    /// Reset (low = reset), GPIO5.
    pub rst: Gpio5<'static>,
    /// Busy (high = busy), GPIO6.
    pub busy: Gpio6<'static>,
    /// Vext: panel power, high = on, GPIO18.
    pub vext: Gpio18<'static>,
}

/// The running display: send it statuses.
pub struct Display {
    tx: SyncSender<Status>,
}

impl Display {
    /// Sets up SPI and the control pins and starts the display thread.
    pub fn start(pins: Pins) -> anyhow::Result<Display> {
        let spi = SpiDeviceDriver::new_single(
            pins.spi,
            pins.sck,
            pins.mosi,
            Option::<esp_idf_svc::hal::gpio::AnyIOPin>::None,
            Some(pins.cs),
            &DriverConfig::new().dma(Dma::Disabled),
            &Config::new().baudrate(Hertz(SPI_HZ)),
        )?;
        let mut rst = PinDriver::output(pins.rst)?;
        rst.set_high()?;
        let mut vext = PinDriver::output(pins.vext)?;
        vext.set_low()?;
        let panel = Panel::new(
            spi,
            PinDriver::output(pins.dc)?,
            rst,
            PinDriver::input(pins.busy, Pull::Floating)?,
            vext,
        );
        Display::start_with(panel)
    }

    /// Starts the display thread on any [`EPaper`] panel: the E290's
    /// SSD1680 ([`Display::start`]) or another board's 296 x 128 panel.
    pub fn start_with<P: EPaper>(panel: P) -> anyhow::Result<Display> {
        let (tx, rx) = sync_channel(QUEUE);
        spawn(
            ThreadSpec {
                name: c"display",
                core: Core::Core0,
                priority: PRIORITY,
                // The frames live on the heap; the stack holds SPI and
                // rendering locals only. Nothing here is time-critical, so
                // the stack is in PSRAM.
                stack: 8 * 1024,
                stack_in: StackIn::Psram,
            },
            move || run(panel, rx),
        )?;
        info!(
            "display: e-ink status screen on ({}, thread on core 0 priority {PRIORITY})",
            P::NAME
        );
        Ok(Display { tx })
    }

    /// Queues `status` for the display. Never blocks: if the display
    /// thread is busy refreshing, the status is dropped (another follows
    /// within a second).
    pub fn show(&self, status: Status) {
        match self.tx.try_send(status) {
            Ok(()) | Err(TrySendError::Full(_)) => {}
            Err(TrySendError::Disconnected(_)) => warn!("display: thread has stopped"),
        }
    }
}

fn run<P: EPaper>(mut panel: P, rx: Receiver<Status>) {
    if !sys::prefer_psram_for_this_thread() {
        warn!("display: frames stay in internal RAM (no PSRAM thread slot left)");
    }
    let mut display = if P::PARTIAL || cfg!(feature = "partial-demo") {
        StatusDisplay::with_partial()
    } else {
        StatusDisplay::new()
    };
    // `partial-demo`: a counter in place of the callsign, one step every
    // few seconds, so each partial refresh can be checked by eye.
    let demo_start = sys::now_ms();
    let mut latest: Option<Status> = None;
    // The panel images, in the controller's layout: what to show, and what
    // the panel shows now (for a partial refresh). Allocated here, so in
    // PSRAM; reused for every refresh.
    let mut new = vec![0u8; ssd1680::RAM_BYTES];
    let mut shown = vec![0u8; ssd1680::RAM_BYTES];
    let mut have_shown = false;
    let mut counts = (0u32, 0u32);
    loop {
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(s) => latest = Some(s),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        // Only the newest status matters.
        while let Ok(s) = rx.try_recv() {
            latest = Some(s);
        }
        if cfg!(feature = "partial-demo") {
            if let Some(s) = latest.as_mut() {
                s.callsign = Some(format!("P{}", (sys::now_ms() - demo_start) / 6_000));
            }
        }
        let Some(status) = &latest else { continue };
        let Some((kind, frame)) = display.update(sys::now_ms(), status) else {
            continue;
        };
        panel.render(frame, &mut new);
        let frame_checksum = frame.checksum();
        // What was drawn, so the frame can be checked against a host render
        // of the same scene (`--example frame-checksum` in
        // asterism-plugin-display-status) without seeing the panel.
        let scene = asterism_plugin_display_status::scene::describe(status, display.last_heard());
        let previous = have_shown.then_some(&shown[..]);
        match panel.update(kind, &new, previous) {
            Ok(t) => {
                match kind {
                    RefreshKind::Full => counts.0 += 1,
                    RefreshKind::Partial => counts.1 += 1,
                }
                // The scene's state word (never a passkey's digits) and
                // whether the controller ran a waveform, so a log tells
                // "requested and driven" from "not requested".
                let state = scene
                    .split_whitespace()
                    .find(|f| f.starts_with("state="))
                    .unwrap_or("state=?");
                info!(
                    "display: {} refresh {} ms (init {} ms, SPI {} ms, BUSY {}); {state}; {} full, {} partial since boot; least free stack {} bytes",
                    match kind {
                        RefreshKind::Full => "full",
                        RefreshKind::Partial => "partial",
                    },
                    t.refresh.as_millis(),
                    t.init.as_millis(),
                    t.write.as_millis(),
                    if t.busy_seen {
                        "went high and back low"
                    } else {
                        "never high"
                    },
                    counts.0,
                    counts.1,
                    stack_free(),
                );
                if matches!(status.state, State::Passkey(_)) {
                    // A checksum of the passkey frame would give the
                    // passkey away (a million candidates to try).
                    info!("display: scene {scene} (no checksum: it would reveal the passkey)");
                } else {
                    // The frame checksum, to compare with the host's rendering
                    // (heltec-e290.md); quiet unless built with `frame-log`.
                    log::log!(
                        if cfg!(feature = "frame-log") {
                            log::Level::Info
                        } else {
                            log::Level::Debug
                        },
                        "display: frame fnv1a 0x{:08x} (panel RAM fnv1a 0x{:08x}); scene {scene}",
                        frame_checksum,
                        asterism_plugin_display_status::framebuffer::fnv1a32(&new),
                    );
                }
            }
            Err(e) => warn!("display: refresh failed: {e:#}"),
        }
        // As before: after a failed refresh the next partial one still
        // starts from this frame.
        core::mem::swap(&mut new, &mut shown);
        have_shown = true;
    }
}

/// The screen's view of a running node: identity from the configuration,
/// the rest from the node, registration and Wi-Fi. `web_ui`: the web UI
/// is running, so the screen shows a QR code of its address.
pub fn status(
    callsign: Option<&str>,
    node_number: &str,
    feed: &StatusFeed,
    web_ui: bool,
) -> Status {
    let state = match feed.ip() {
        None => State::NoWifi,
        Some(ip) => State::Online {
            registration: registration(feed.registration().as_ref()),
            address: address(ip),
            web_ui,
            legs: feed
                .snapshot()
                .map(|s| Leg::from_snapshot(&s))
                .unwrap_or_default(),
        },
    };
    Status {
        callsign: callsign.map(str::to_string),
        node_number: Some(node_number.to_string()),
        state,
    }
}

/// A status without the node: booting, not provisioned or no Wi-Fi.
pub fn status_without_node(
    callsign: Option<&str>,
    node_number: Option<&str>,
    state: State,
) -> Status {
    Status {
        callsign: callsign.map(str::to_string),
        node_number: node_number.map(str::to_string),
        state,
    }
}

/// Least free stack of the calling task since it started, bytes.
fn stack_free() -> u32 {
    // SAFETY: a null handle means the calling task; ESP-IDF counts bytes.
    unsafe { esp_idf_svc::sys::uxTaskGetStackHighWaterMark(core::ptr::null_mut()) }
}

fn address(ip: Ipv4Addr) -> String {
    ip.to_string()
}

/// `None` means no node password, so no registration is attempted.
fn registration(state: Option<&RegState>) -> Registration {
    match state {
        Some(RegState::Registered(_)) => Registration::Registered,
        Some(RegState::Failed(FailReason::Transport(_))) => Registration::NoNetwork,
        _ => Registration::NotRegistered,
    }
}
