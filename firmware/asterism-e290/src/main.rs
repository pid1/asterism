//! Asterism firmware for the Heltec Vision Master E290 (ESP32-S3R8, 16 MB
//! flash, 8 MB octal PSRAM).
//!
//! Logs chip, flash, PSRAM and heap over the USB console, reads its
//! configuration from NVS (written by `provision` at flash time; the image
//! holds no credentials), joins Wi-Fi and runs the node
//! (`asterism-platform-esp32`): IAX2 on UDP, HTTPS registration when a node
//! password is configured, and a status line every 60 s. Without Wi-Fi
//! settings in NVS it says so and idles, blinking the LED.
//!
//! With the `display` feature (off by default) it also shows its status on
//! the e-ink panel ([`screen`]).

mod board;
mod screen;
mod sysinfo;

use std::time::Duration;

use asterism_platform_esp32::config::DeviceConfig;
use asterism_platform_esp32::{sys, wifi, Running};
use asterism_plugin_ota_esp32::{BootCheck, Ota, OtaSetup};

// The app descriptor carries the crate version, which signed updates check.
asterism_plugin_ota_esp32::app_desc!();
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::gpio::PinDriver;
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
    #[cfg(feature = "display")]
    let parts = board::split(peripherals.pins, peripherals.spi2);
    #[cfg(not(feature = "display"))]
    let parts = board::split(peripherals.pins);
    let mut led = PinDriver::output(parts.led)?;
    #[cfg(feature = "display")]
    let screen = screen::Screen::start(parts.display);
    #[cfg(not(feature = "display"))]
    let screen = screen::Screen;
    let sys_loop = EspSystemEventLoop::take()?;
    let nvs = EspDefaultNvsPartition::take()?;

    let cfg = DeviceConfig::load(nvs.clone())?;
    info!("config (from NVS): {cfg:?}");
    if let Err(problem) = cfg.check() {
        error!("config: {problem}");
        screen.not_provisioned(&cfg);
        idle(&mut led, &problem.to_string());
    }
    screen.starting(&cfg);
    let (ssid, pass) = (
        cfg.wifi_ssid.as_deref().unwrap_or_default(),
        cfg.wifi_pass.as_deref().unwrap_or_default(),
    );
    let station = match wifi::Station::join(peripherals.modem, sys_loop, nvs.clone(), ssid, pass) {
        Ok(s) => s,
        Err(e) => {
            error!("Wi-Fi bring-up failed: {e:#}");
            screen.no_wifi(&cfg);
            // A restart retries cleanly (the driver cannot be rebuilt here).
            std::thread::sleep(Duration::from_secs(30));
            esp_idf_svc::hal::reset::restart();
        }
    };
    sys::log_heap("after Wi-Fi");

    let running = Running::start(&cfg, station)?;
    sys::log_heap("after node start");
    let ota = Ota::start(OtaSetup {
        board: board::OTA_ID,
        nvs: nvs.clone(),
        feed: running.status_feed(),
        boot,
    });
    // The LAN web UI (asterism-plugin-webui-esp32; `webui` setting, on by
    // default). If it cannot start, the node runs on without it.
    let _webui = asterism_plugin_webui_esp32::start(
        &nvs,
        &cfg,
        running.status_feed(),
        board::NAME,
        Some(ota.clone()),
    )
    .unwrap_or_else(|e| {
        error!("webui: not started: {e:#}");
        None
    });
    let mut show_status = screen.each_second(&cfg, running.status_feed());
    running.service(move || {
        let _ = led.toggle();
        show_status();
        ota.each_second();
    })
}

/// Blinks the LED and repeats `why` every minute, forever.
fn idle(led: &mut PinDriver<'_, esp_idf_svc::hal::gpio::Output>, why: &str) -> ! {
    let mut n: u32 = 0;
    loop {
        let _ = led.toggle();
        std::thread::sleep(Duration::from_secs(1));
        n = n.wrapping_add(1);
        if n.is_multiple_of(60) {
            info!("idle: {why}");
        }
    }
}
