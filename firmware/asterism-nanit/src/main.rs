//! Asterism firmware for the Nanit Light & Sound night light
//! (ESP32-S3-WROOM-1U, 16 MB flash, 8 MB octal PSRAM).
//!
//! The same node as the other boards (configuration from NVS, Wi-Fi, IAX2,
//! registration, Bluetooth onboarding, updates, the LAN web UI), plus the
//! night light's own hardware:
//!
//! - the speaker plays what the node hears: linked audio and announcements
//!   ([`audio`], on a receive-only local leg);
//! - the four-digit clock shows the node number, status and the Bluetooth
//!   pairing passkey ([`clock`], [`status`]);
//! - the lamp lights for pairing, link changes and incoming audio
//!   ([`lamp`]);
//! - the top button opens a Bluetooth onboarding window (long press) and
//!   admits a client (short press).
//!
//! Provisioning key read by this board only: `volume` (u8, 0 to 100,
//! default 70).

mod audio;
mod board;
mod clock;
mod lamp;
mod status;
#[path = "../../asterism-e290/src/sysinfo.rs"]
mod sysinfo;

use std::time::Duration;

use asterism_platform_esp32::config::{DeviceConfig, NAMESPACE};
use asterism_platform_esp32::{sys, wifi, Extras, Running};
use asterism_plugin_ble_onboard::asterism_ble_onboard::BoardCaps;
use asterism_plugin_ble_onboard::{ButtonReader, Onboard, Setup};
use asterism_plugin_ota_esp32::{BootCheck, Ota, OtaSetup};

// The app descriptor carries the crate version, which signed updates check.
asterism_plugin_ota_esp32::app_desc!();
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::gpio::{PinDriver, Pull};
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use log::{error, info};

use status::{Phase, Status};

const VOLUME_KEY: &str = "volume";

fn main() -> anyhow::Result<()> {
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();

    info!("Asterism {} on {}", env!("CARGO_PKG_VERSION"), board::NAME);
    // First: notes whether this image is a new, unconfirmed update.
    let boot = BootCheck::start();
    sysinfo::log_boot_report();
    #[cfg(feature = "codec-bench")]
    asterism_platform_esp32::codec::bench();

    let p = Peripherals::take()?;
    let parts = board::split(p.pins, p.i2c0, p.i2s0, p.uart2);
    let sys_loop = EspSystemEventLoop::take()?;
    let nvs = EspDefaultNvsPartition::take()?;
    let cfg = DeviceConfig::load(nvs.clone())?;
    info!("config (from NVS): {cfg:?}");

    let clock = clock::Clock::start(parts.clock);
    let lamp = lamp::Lamp::new(parts.lamp);
    let volume = volume(&nvs);
    let speaker = audio::start(parts.audio, volume);
    let status = Status::start(
        cfg.node_number.clone(),
        clock,
        lamp,
        speaker.as_ref().map(|(_, s)| s.clone()),
    );

    let button = PinDriver::input(parts.button, Pull::Up)?;
    info!("onboarding button: GPIO{} (top)", board::BUTTON_GPIO);
    // Bluetooth onboarding: a window opens now if the board is not
    // provisioned (or after an apply, or with ble_boot_window); a long
    // press on the top button opens one later. Pairing shows a passkey on
    // the clock.
    let onboard = Onboard::start(
        Setup {
            board: board::NAME,
            button: Some(Box::new(move || button.is_low()) as ButtonReader),
            passkey: Some(status.passkey_sink()),
            caps: BoardCaps::default(),
        },
        nvs.clone(),
        &sys_loop,
        cfg.check().is_ok(),
    )?;
    if let Err(problem) = cfg.check() {
        let why = format!("{problem}; or set up over Bluetooth (setup window open)");
        error!("config: {why}");
        status.phase(Phase::NotSetUp);
        idle(&why);
    }
    // Let the node number scroll by once before the next state shows.
    std::thread::sleep(Duration::from_secs(3));
    status.phase(Phase::Joining);
    let (ssid, pass) = (
        cfg.wifi_ssid.as_deref().unwrap_or_default(),
        cfg.wifi_pass.as_deref().unwrap_or_default(),
    );
    let station = match wifi::Station::join(p.modem, sys_loop, nvs.clone(), ssid, pass) {
        Ok(s) => s,
        Err(e) => {
            error!("Wi-Fi bring-up failed: {e:#}");
            status.phase(Phase::NoWifi);
            // A restart retries cleanly (the driver cannot be rebuilt here),
            // but not while an onboarding client may be reading why.
            std::thread::sleep(Duration::from_secs(30));
            onboard.wait_while_open();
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
    onboard.attach(running.status_feed());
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
    running.service(move || {
        ota.each_second();
    })
}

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
