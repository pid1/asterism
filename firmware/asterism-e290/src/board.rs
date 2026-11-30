//! Heltec Vision Master E290 pin assignments used by this firmware.
//!
//! Source: the Meshtastic variant for this board
//! (`variants/esp32s3/heltec_vision_master_e290/variant.h`), which notes that
//! the LED is not populated on the earliest board revision.

use esp_idf_svc::hal::gpio::{Gpio45, Pins};

pub const NAME: &str = "Heltec Vision Master E290";

/// The white LED on GPIO45.
pub fn led(pins: Pins) -> Gpio45<'static> {
    pins.gpio45
}
