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
//!
//! Bluetooth LE onboarding (`asterism-plugin-ble-onboard`): a board without
//! settings advertises until it is set up; a long press on the button
//! (GPIO21) opens a 5-minute window on a configured one. With the display,
//! pairing uses a passkey shown on the panel; without it, a button press.

mod board;
mod screen;
mod sysinfo;

use std::time::Duration;

use asterism_platform_esp32::config::DeviceConfig;
use asterism_platform_esp32::{sys, wifi, Running};
use asterism_plugin_ble_onboard::asterism_ble_onboard::BoardCaps;
use asterism_plugin_ble_onboard::{Onboard, Setup};
use asterism_plugin_ota_esp32::{BootCheck, Ota, OtaSetup};

// The app descriptor carries the crate version, which signed updates check.
asterism_plugin_ota_esp32::app_desc!();
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::gpio::{PinDriver, Pull};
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
    #[cfg(feature = "codec-bench")]
    codec_bench();

    let peripherals = Peripherals::take()?;
    #[cfg(feature = "display")]
    let parts = board::split(peripherals.pins, peripherals.spi2);
    #[cfg(not(feature = "display"))]
    let parts = board::split(peripherals.pins);
    let mut led = PinDriver::output(parts.led)?;
    let button = PinDriver::input(parts.button, Pull::Up)?;
    #[cfg(feature = "display")]
    let screen = screen::Screen::start(parts.display);
    #[cfg(not(feature = "display"))]
    let screen = screen::Screen;
    let sys_loop = EspSystemEventLoop::take()?;
    let nvs = EspDefaultNvsPartition::take()?;

    let cfg = DeviceConfig::load(nvs.clone())?;
    info!("config (from NVS): {cfg:?}");
    info!("onboarding button: GPIO{}", board::BUTTON_GPIO);
    // Bluetooth onboarding: a window opens now if the board is not
    // provisioned (or after an apply, or with ble_boot_window); a long
    // press on the button opens one later.
    let onboard = Onboard::start(
        Setup {
            board: board::NAME,
            button: Some(Box::new(move || button.is_low())),
            passkey: screen.passkey_sink(),
            caps: BoardCaps::default(),
        },
        nvs.clone(),
        &sys_loop,
        cfg.check().is_ok(),
    )?;
    if let Err(problem) = cfg.check() {
        // A board that cannot run has a Bluetooth setup window open.
        let why = format!("{problem}; or set up over Bluetooth (setup window open)");
        error!("config: {why}");
        screen.not_provisioned(&cfg);
        idle(&mut led, &why);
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

/// Test only (`codec-bench`): times the GSM 06.10 codec on this CPU at
/// boot, before Wi-Fi and the node start, and logs the cost per 20 ms frame
/// and what eight legs (each encoding and decoding one frame per tick)
/// would take. 1000 frames in batches of 50, sleeping 10 ms between
/// batches so the idle task (and its watchdog) runs.
#[cfg(feature = "codec-bench")]
fn codec_bench() {
    use asterism_plugin_codec_gsm::timing::Bench;
    let t0 = std::time::Instant::now();
    let now = || u64::try_from(t0.elapsed().as_micros()).unwrap_or(u64::MAX);
    let mut b = Bench::new();
    for _ in 0..20 {
        b.run(50, now);
        std::thread::sleep(Duration::from_millis(10));
    }
    let r = b.report();
    info!(
        "codec-bench gsm: {} frames, encode min/mean/max {}/{}/{} us, decode {}/{}/{} us",
        r.frames,
        r.encode.min_us,
        r.encode.mean_us,
        r.encode.max_us,
        r.decode.min_us,
        r.decode.mean_us,
        r.decode.max_us
    );
    info!(
        "codec-bench gsm: 8 legs encode + decode = {}% of the 20 ms tick at the mean, {}% at the slowest",
        r.tick_percent(8, false),
        r.tick_percent(8, true)
    );
}
