//! What this build assumes about the board: an ESP32-S3 with 16 MB of flash
//! and 8 MB of octal PSRAM (for example an ESP32-S3-WROOM-1-N16R8 module),
//! console on the chip's own USB Serial/JTAG port. No display, no radio, no
//! fixed pins.
//!
//! The only pin it may drive is an optional status LED, chosen at
//! provisioning time with `status_led_gpio` and off (not driven at all)
//! unless that is set.

use esp_idf_svc::hal::gpio::{AnyOutputPin, Output, PinDriver};
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use log::{info, warn};

use asterism_platform_esp32::config::NAMESPACE;

pub const NAME: &str = "generic ESP32-S3 (16 MB flash, 8 MB octal PSRAM)";

/// The board id update packages must carry.
pub const OTA_ID: &str = "esp32s3-generic";

/// NVS key (u8) for the status LED's GPIO number.
const LED_KEY: &str = "status_led_gpio";

/// GPIOs a status LED may be on. Left out: strapping pins (0, 3, 45, 46),
/// USB D-/D+ (19, 20), the SPI flash and octal PSRAM (26 to 37), UART0
/// (43, 44), and numbers the ESP32-S3 does not have (22 to 25).
pub fn led_gpio_allowed(gpio: u8) -> bool {
    matches!(gpio, 1 | 2 | 4..=18 | 21 | 38..=42 | 47 | 48)
}

/// The status LED, if `status_led_gpio` is provisioned and allowed. A plain
/// LED, lit when the pin is high; addressable RGB LEDs are not driven.
pub fn status_led(nvs: &EspDefaultNvsPartition) -> Option<PinDriver<'static, Output>> {
    let gpio = EspNvs::<NvsDefault>::new(nvs.clone(), NAMESPACE, false)
        .ok()?
        .get_u8(LED_KEY)
        .ok()??;
    if !led_gpio_allowed(gpio) {
        warn!("status LED: GPIO{gpio} is not allowed on this build; LED off");
        return None;
    }
    // SAFETY: the board crate drives no other pin, and the platform crate
    // takes only the modem, so nothing else owns this GPIO.
    let pin = unsafe { AnyOutputPin::steal(gpio) };
    match PinDriver::output(pin) {
        Ok(led) => {
            info!("status LED: GPIO{gpio}");
            Some(led)
        }
        Err(e) => {
            warn!("status LED: GPIO{gpio} could not be set up ({e}); LED off");
            None
        }
    }
}
