//! Asterism firmware for the Adafruit MagTag 2.9" (ESP32-S2 WROVER: single
//! core, 4 MB flash, 2 MB quad PSRAM, no Bluetooth).
//!
//! The same node as the other boards (configuration from NVS, Wi-Fi, IAX2,
//! registration, updates, the LAN web UI), plus the MagTag's own hardware:
//!
//! - the mini speaker plays what the node hears: linked audio and
//!   announcements ([`audio`], on a receive-only local leg);
//! - the e-ink panel shows the status screen the E290 uses ([`il0373`] and
//!   `asterism-plugin-display-e290`);
//! - the four NeoPixels show link changes, a level meter for incoming
//!   audio, the volume and the board's state; the four buttons mute, set
//!   the volume and turn the NeoPixels off ([`status`]).
//!
//! The S2 has no Bluetooth, so this board is set up over USB only
//! (`provision`). Provisioning key of the boards with a speaker: `volume` (u8,
//! 0 to 100, default 70; buttons B and C change and save it).

mod audio;
mod board;
mod boot_record;
mod il0373;
mod pixels;
mod status;
#[path = "../../asterism-e290/src/sysinfo.rs"]
mod sysinfo;

use std::time::Duration;

use asterism_platform_esp32::config::{DeviceConfig, NAMESPACE};
use asterism_platform_esp32::{sys, wifi, Extras, Running};
use asterism_plugin_display_e290::Display;
use asterism_plugin_ota_esp32::{BootCheck, Ota, OtaSetup};

// The app descriptor carries the crate version, which signed updates check.
asterism_plugin_ota_esp32::app_desc!();
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::gpio::{AnyIOPin, PinDriver, Pull};
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::hal::spi::config::{Config, DriverConfig};
use esp_idf_svc::hal::spi::{Dma, SpiDeviceDriver};
use esp_idf_svc::hal::units::Hertz;
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use log::{error, info, warn};

use status::{Buttons, Identity, Phase, Status, VOLUME_KEY};

fn main() -> anyhow::Result<()> {
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();

    info!("Asterism {} on {}", env!("CARGO_PKG_VERSION"), board::NAME);
    let record = boot_record::running();
    // First: notes whether this image is a new, unconfirmed update.
    let boot = BootCheck::start();
    sysinfo::log_boot_report();
    #[cfg(feature = "codec-bench")]
    asterism_platform_esp32::codec::bench();

    let p = Peripherals::take()?;
    let parts = board::split(p.pins, p.spi2);
    let sys_loop = EspSystemEventLoop::take()?;
    let nvs = EspDefaultNvsPartition::take()?;
    let cfg = DeviceConfig::load(nvs.clone())?;
    info!("config (from NVS): {cfg:?}");

    let display = match start_display(parts.panel) {
        Ok(d) => Some(d),
        Err(e) => {
            warn!("display: could not start ({e:#}); running without it");
            None
        }
    };
    let speaker = audio::start(parts.speaker, volume(&nvs));
    let pixels = pixels::Pixels::new(parts.pixels);
    let b = parts.buttons;
    let buttons = Buttons {
        a: PinDriver::input(b.a, Pull::Up)?,
        b: PinDriver::input(b.b, Pull::Up)?,
        c: PinDriver::input(b.c, Pull::Up)?,
        d: PinDriver::input(b.d, Pull::Up)?,
    };
    let status = Status::start(
        Identity {
            callsign: cfg.callsign.clone(),
            node_number: cfg.node_number.clone(),
        },
        pixels,
        buttons,
        speaker.as_ref().map(|(_, s)| s.clone()),
        display,
        nvs.clone(),
    );

    if let Err(problem) = cfg.check() {
        let why = format!("{problem}; set it up over USB (`provision`)");
        error!("config: {why}");
        status.phase(Phase::NotSetUp);
        record.log();
        idle(&why);
    }
    status.phase(Phase::Joining);
    usb_settle();
    record.log();
    let (ssid, pass) = (
        cfg.wifi_ssid.as_deref().unwrap_or_default(),
        cfg.wifi_pass.as_deref().unwrap_or_default(),
    );
    let station = match wifi::Station::join(p.modem, sys_loop, nvs.clone(), ssid, pass) {
        Ok(s) => s,
        Err(e) => {
            error!("Wi-Fi bring-up failed: {e:#}");
            status.phase(Phase::NoWifi);
            // A restart retries cleanly (the driver cannot be rebuilt here).
            std::thread::sleep(Duration::from_secs(30));
            esp_idf_svc::hal::reset::restart();
        }
    };
    sys::log_heap("after Wi-Fi");

    let running = Running::start_with(
        &cfg,
        station,
        Extras {
            speaker: speaker.map(|(tx, _)| tx),
        },
    )?;
    status.attach(running.status_feed());
    sys::log_heap("after node start");
    let ota = Ota::start(OtaSetup {
        board: board::OTA_ID,
        nvs: nvs.clone(),
        feed: running.status_feed(),
        boot,
    });
    // The LAN web UI (asterism-plugin-webui-esp32; `webui` setting, on by
    // default). If it cannot start, the node runs on without it.
    let _webui =
        asterism_plugin_webui_esp32::start(&nvs, &cfg, &running, board::NAME, Some(ota.clone()))
            .unwrap_or_else(|e| {
                error!("webui: not started: {e:#}");
                None
            });
    status.web_ui(_webui.is_some());
    running.service(move || {
        ota.each_second();
    })
}

/// SPI and control pins for the panel, then the display thread. Runs on
/// the main task, so the SPI copy buffer is in internal RAM.
fn start_display(pins: board::PanelPins) -> anyhow::Result<Display> {
    let spi = SpiDeviceDriver::new_single(
        pins.spi,
        pins.sck,
        pins.mosi,
        Option::<AnyIOPin>::None,
        Some(pins.cs),
        &DriverConfig::new().dma(Dma::Disabled),
        &Config::new().baudrate(Hertz(4_000_000)),
    )?;
    let mut rst = PinDriver::output(pins.rst)?;
    rst.set_high()?;
    let panel = il0373::Panel::new(
        spi,
        PinDriver::output(pins.dc)?,
        rst,
        PinDriver::input(pins.busy, Pull::Floating)?,
    );
    Display::start_with(panel)
}

/// Waits until [`USB_SETTLE_MS`] after boot before Wi-Fi starts.
///
/// On this board the USB console (the S2's USB OTG with ESP-IDF's ROM CDC
/// stack: the board's only serial port) dropped off the host for good when
/// Wi-Fi started during the first second or so after a reset, and stayed
/// up when Wi-Fi started 4 s or 20 s later, including across
/// software restarts (seen on hardware; transmit power made no
/// difference). Without the console the board can no longer be flashed or
/// provisioned over USB without its Boot and Reset buttons. The cause
/// inside ESP-IDF is not known; the wait costs 4 s at boot.
fn usb_settle() {
    let since_boot = sys::now_ms();
    if since_boot < USB_SETTLE_MS {
        info!(
            "USB: waiting {} ms for the console to settle before Wi-Fi",
            USB_SETTLE_MS - since_boot
        );
        std::thread::sleep(Duration::from_millis(USB_SETTLE_MS - since_boot));
    }
}

/// See [`usb_settle`].
const USB_SETTLE_MS: u64 = 4_000;

/// The `volume` setting, 0 to 100 (default [`audio::DEFAULT_VOLUME`]).
fn volume(nvs: &EspDefaultNvsPartition) -> u8 {
    EspNvs::<NvsDefault>::new(nvs.clone(), NAMESPACE, false)
        .ok()
        .and_then(|n| n.get_u8(VOLUME_KEY).ok().flatten())
        .map(|v| v.min(100))
        .unwrap_or(audio::DEFAULT_VOLUME)
}

/// Repeats `why` every minute, forever.
fn idle(why: &str) -> ! {
    loop {
        std::thread::sleep(Duration::from_secs(60));
        info!("idle: {why}");
    }
}
