//! Adafruit MagTag 2.9" (ESP32-S2) pin assignments.
//!
//! Source: Adafruit's MagTag guide (pinouts page) and CircuitPython's board
//! definition (`ports/espressif/boards/adafruit_magtag_2.9_grayscale`,
//! pins.c and board.c).

use esp_idf_svc::hal::gpio::{
    Gpio1, Gpio11, Gpio12, Gpio14, Gpio15, Gpio16, Gpio17, Gpio21, Gpio35, Gpio36, Gpio5, Gpio6,
    Gpio7, Gpio8, Pins,
};
use esp_idf_svc::hal::spi::SPI2;

pub const NAME: &str = "Adafruit MagTag";

/// The board id update packages must carry.
pub const OTA_ID: &str = "magtag";

/// The mini speaker: a class D amplifier fed from DAC channel 1 (GPIO17).
pub struct SpeakerPins {
    /// DAC output; the DAC driver takes the pin by channel, so this only
    /// reserves it.
    pub dac: Gpio17<'static>,
    /// Amplifier enable, active high (external pull-down: off at reset).
    pub enable: Gpio16<'static>,
}

/// The four NeoPixels along the bottom edge.
pub struct PixelPins {
    pub data: Gpio1<'static>,
    /// Power for the NeoPixels and the light sensor, active low.
    pub power: Gpio21<'static>,
}

/// The four buttons along the bottom edge, A to D left to right. No
/// external pull-ups; pressed reads low.
pub struct ButtonPins {
    pub a: Gpio15<'static>,
    pub b: Gpio14<'static>,
    pub c: Gpio12<'static>,
    pub d: Gpio11<'static>,
}

/// The 2.9" e-ink panel (this unit: IL0373 controller; see il0373.rs).
pub struct PanelPins {
    pub spi: SPI2<'static>,
    pub sck: Gpio36<'static>,
    pub mosi: Gpio35<'static>,
    pub cs: Gpio8<'static>,
    pub dc: Gpio7<'static>,
    pub rst: Gpio6<'static>,
    /// Low while the controller is busy.
    pub busy: Gpio5<'static>,
}

pub struct Parts {
    pub speaker: SpeakerPins,
    pub pixels: PixelPins,
    pub buttons: ButtonPins,
    pub panel: PanelPins,
}

pub fn split(pins: Pins, spi2: SPI2<'static>) -> Parts {
    Parts {
        speaker: SpeakerPins {
            dac: pins.gpio17,
            enable: pins.gpio16,
        },
        pixels: PixelPins {
            data: pins.gpio1,
            power: pins.gpio21,
        },
        buttons: ButtonPins {
            a: pins.gpio15,
            b: pins.gpio14,
            c: pins.gpio12,
            d: pins.gpio11,
        },
        panel: PanelPins {
            spi: spi2,
            sck: pins.gpio36,
            mosi: pins.gpio35,
            cs: pins.gpio8,
            dc: pins.gpio7,
            rst: pins.gpio6,
            busy: pins.gpio5,
        },
    }
}
