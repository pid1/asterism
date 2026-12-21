//! Heltec Vision Master E290 pin assignments used by this firmware.
//!
//! Source: the Meshtastic variant for this board
//! (`variants/esp32s3/heltec_vision_master_e290/variant.h`), which notes that
//! the LED is not populated on the earliest board revision and names the
//! second built-in button `PIN_BUTTON2` on GPIO21 (the first, `BUTTON_PIN`,
//! is BOOT on GPIO0), and arduino-esp32's
//! `variants/heltec_vision_master_e290/pins_arduino.h`.

use esp_idf_svc::hal::gpio::{Gpio21, Gpio45, Pins};
#[cfg(feature = "display")]
use esp_idf_svc::hal::spi::SPI2;
#[cfg(feature = "mesh")]
use esp_idf_svc::hal::spi::SPI3;

pub const NAME: &str = "Heltec Vision Master E290";

/// The board id update packages must carry.
pub const OTA_ID: &str = "e290";

/// The button that opens a Bluetooth onboarding window (long press) and
/// admits a client (short press): the board's second built-in button,
/// read with the internal pull-up, low while pressed. Not BOOT (GPIO0), so
/// a press can never coincide with the strapping pin being sampled at
/// reset.
pub const BUTTON_GPIO: u8 = 21;

/// The board's parts used by this firmware.
pub struct Parts {
    /// The white LED on GPIO45.
    pub led: Gpio45<'static>,
    /// The onboarding button, GPIO21 ([`BUTTON_GPIO`]).
    pub button: Gpio21<'static>,
    /// The e-ink panel: SPI on GPIO 1 (data), 2 (clock), 3 (CS); DC 4,
    /// RST 5, BUSY 6; panel power (Vext) on 18.
    #[cfg(feature = "display")]
    pub display: asterism_plugin_display_e290::Pins,
    /// The SX1262 LoRa radio: SPI on GPIO 9 (clock), 10 (to the radio), 11
    /// (from it), 8 (CS); RST 12, BUSY 13. DIO1 (14) is not used. As in
    /// Meshtastic's and MeshCore's variants for the board, its oscillator is
    /// powered from DIO3 at 1.8 V and DIO2 drives the antenna switch.
    #[cfg(feature = "mesh")]
    pub lora: asterism_platform_esp32::mesh::Port,
}

/// Takes the pins this firmware uses.
pub fn split(
    pins: Pins,
    #[cfg(feature = "display")] spi2: SPI2<'static>,
    #[cfg(feature = "mesh")] spi3: SPI3<'static>,
) -> Parts {
    Parts {
        led: pins.gpio45,
        button: pins.gpio21,
        #[cfg(feature = "display")]
        display: asterism_plugin_display_e290::Pins {
            spi: spi2,
            mosi: pins.gpio1,
            sck: pins.gpio2,
            cs: pins.gpio3,
            dc: pins.gpio4,
            rst: pins.gpio5,
            busy: pins.gpio6,
            vext: pins.gpio18,
        },
        #[cfg(feature = "mesh")]
        lora: asterism_platform_esp32::mesh::Port {
            spi: spi3,
            sck: pins.gpio9.into(),
            mosi: pins.gpio10.into(),
            miso: pins.gpio11.into(),
            cs: pins.gpio8.into(),
            rst: pins.gpio12.into(),
            busy: pins.gpio13.into(),
            board: asterism_sx1262_rx::Board {
                tcxo_1v8: true,
                dio2_switch: true,
            },
        },
    }
}
