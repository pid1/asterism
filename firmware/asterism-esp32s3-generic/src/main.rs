//! Asterism firmware for a generic ESP32-S3 board with 16 MB of flash and
//! 8 MB of octal PSRAM. This is the build that releases ship.
//!
//! The same node as the board builds: logs chip, flash, PSRAM and heap over
//! the USB console, reads its configuration from NVS (written by `provision`;
//! the image holds no credentials), joins Wi-Fi and runs the node
//! (`asterism-platform-esp32`). It touches no pins except an optional status
//! LED ([`board::status_led`]) and an optional onboarding button
//! ([`board::button`]). Without Wi-Fi settings in NVS it says so, idles and
//! advertises for Bluetooth LE onboarding (`asterism-plugin-ble-onboard`).

mod board;
// The boot report is not board-specific; share the E290's rather than copy it.
#[path = "../../asterism-e290/src/sysinfo.rs"]
mod sysinfo;

use std::time::Duration;

use asterism_platform_esp32::config::DeviceConfig;
use asterism_platform_esp32::{sys, wifi, Running};
use asterism_plugin_ble_onboard::asterism_ble_onboard::BoardCaps;
use asterism_plugin_ble_onboard::{ButtonReader, Onboard, Setup};
use asterism_plugin_ota_esp32::{BootCheck, Ota, OtaSetup};

// The app descriptor carries the crate version, which signed updates check.
asterism_plugin_ota_esp32::app_desc!();
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::gpio::{Output, PinDriver};
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use log::{error, info};

fn main() -> anyhow::Result<()> {
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();

    info!("Asterism {} on {}", env!("CARGO_PKG_VERSION"), board::NAME);
    // First: notes whether this image is a new, unconfirmed update.
    let boot = BootCheck::start();
    sysinfo::log_boot_report();

    let peripherals = Peripherals::take()?;
    let sys_loop = EspSystemEventLoop::take()?;
    let nvs = EspDefaultNvsPartition::take()?;
    let mut led = board::status_led(&nvs);
    let button = board::button(&nvs);

    let cfg = DeviceConfig::load(nvs.clone())?;
    info!("config (from NVS): {cfg:?}");
    // Bluetooth onboarding, pairing by button press (no display). Without
    // a button, only a board that is not provisioned, has just applied
    // settings or has ble_boot_window set opens a window.
    let onboard = Onboard::start(
        Setup {
            board: board::NAME,
            button: button.map(|b| -> ButtonReader { Box::new(move || b.is_low()) }),
            passkey: None,
            saved: None,
            caps: BoardCaps {
                gpio_settings: true,
            },
        },
        nvs.clone(),
        &sys_loop,
        cfg.check().is_ok(),
    )?;
    if let Err(problem) = cfg.check() {
        // A board that cannot run has a Bluetooth setup window open.
        let why = format!("{problem}; or set up over Bluetooth (setup window open)");
        error!("config: {why}");
        idle(&mut led, &why);
    }
    let (ssid, pass) = (
        cfg.wifi_ssid.as_deref().unwrap_or_default(),
        cfg.wifi_pass.as_deref().unwrap_or_default(),
    );
    let station = match wifi::Station::join(peripherals.modem, sys_loop, nvs.clone(), ssid, pass) {
        Ok(s) => s,
        Err(e) => {
            error!("Wi-Fi bring-up failed: {e:#}");
            // A restart retries cleanly (the driver cannot be rebuilt here),
            // but not while an onboarding client may be reading why.
            std::thread::sleep(Duration::from_secs(30));
            onboard.wait_while_open();
            esp_idf_svc::hal::reset::restart();
        }
    };
    sys::log_heap("after Wi-Fi");

    let running = Running::start(&cfg, station)?;
    onboard.attach(running.status_feed());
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
        if let Some(led) = led.as_mut() {
            let _ = led.toggle();
        }
        ota.each_second();
    })
}

/// Blinks the status LED (if there is one) and repeats `why` every minute,
/// forever.
fn idle(led: &mut Option<PinDriver<'_, Output>>, why: &str) -> ! {
    let mut n: u32 = 0;
    loop {
        if let Some(led) = led.as_mut() {
            let _ = led.toggle();
        }
        std::thread::sleep(Duration::from_secs(1));
        n = n.wrapping_add(1);
        if n.is_multiple_of(60) {
            info!("idle: {why}");
        }
    }
}
