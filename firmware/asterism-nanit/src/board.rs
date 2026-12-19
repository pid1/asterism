//! Nanit Light & Sound pin assignments.
//!
//! Source: the pin map worked out for this unit in the knee-deep-in-the-crib
//! project (`docs/HARDWARE.md`), confirmed there on hardware: ESP32-S3-WROOM-1U
//! with 16 MB flash and 8 MB octal PSRAM, an ES8311 codec driving a speaker
//! amplifier, a TM1652 four-digit clock display on a UART, and an RGBW lamp
//! behind a latch.

use esp_idf_svc::hal::gpio::{
    Gpio0, Gpio10, Gpio11, Gpio12, Gpio13, Gpio14, Gpio2, Gpio21, Gpio38, Gpio39, Gpio40, Gpio41,
    Gpio42, Gpio46, Gpio47, Gpio48, Gpio7, Gpio9, Pins,
};
use esp_idf_svc::hal::i2c::I2C0;
use esp_idf_svc::hal::i2s::I2S0;
use esp_idf_svc::hal::ledc::{CHANNEL0, LEDC, TIMER0};
use esp_idf_svc::hal::uart::UART2;

pub const NAME: &str = "Nanit Light & Sound";

/// The board id update packages must carry.
pub const OTA_ID: &str = "nanit";

/// The top button: opens a Bluetooth onboarding window (long press),
/// admits a client while one is open (short press), and otherwise mutes or
/// unmutes the speaker (short press). Low while pressed. Holding it while
/// power comes on enters ROM download mode instead, which is harmless.
pub const BUTTON_GPIO: u8 = 0;

/// The four buttons on the side, low while pressed (mapped on hardware,
/// 2026-12-18): brightness up and down, volume up and down.
pub struct SideButtons {
    pub brightness_up: Gpio14<'static>,
    pub brightness_down: Gpio21<'static>,
    pub volume_up: Gpio48<'static>,
    pub volume_down: Gpio47<'static>,
}

/// The codec and amplifier.
pub struct AudioPins {
    pub i2c: I2C0<'static>,
    pub sda: Gpio41<'static>,
    pub scl: Gpio38<'static>,
    pub i2s: I2S0<'static>,
    pub bclk: Gpio40<'static>,
    pub ws: Gpio42<'static>,
    pub dout: Gpio39<'static>,
    /// Speaker amplifier enable, active high.
    pub amp: Gpio7<'static>,
}

/// The TM1652 clock display: UART2 transmit only.
pub struct ClockPins {
    pub uart: UART2<'static>,
    pub tx: Gpio2<'static>,
}

/// The lamp: colour channels, enable and latch.
pub struct LampPins {
    pub red: Gpio10<'static>,
    pub green: Gpio11<'static>,
    pub blue: Gpio12<'static>,
    pub white: Gpio13<'static>,
    /// Needs about 100 ms high before light appears.
    pub enable: Gpio9<'static>,
    /// Colours take effect on a rising edge; low turns the lamp off. Driven
    /// by PWM, its duty sets the brightness (checked on hardware,
    /// 2026-12-18: even from 5% to 100%, a slight flicker at 2%).
    pub latch: Gpio46<'static>,
    pub pwm_timer: TIMER0<'static>,
    pub pwm_channel: CHANNEL0<'static>,
}

pub struct Parts {
    pub button: Gpio0<'static>,
    pub side: SideButtons,
    pub audio: AudioPins,
    pub clock: ClockPins,
    pub lamp: LampPins,
}

pub fn split(
    pins: Pins,
    i2c: I2C0<'static>,
    i2s: I2S0<'static>,
    uart: UART2<'static>,
    ledc: LEDC,
) -> Parts {
    Parts {
        button: pins.gpio0,
        side: SideButtons {
            brightness_up: pins.gpio14,
            brightness_down: pins.gpio21,
            volume_up: pins.gpio48,
            volume_down: pins.gpio47,
        },
        audio: AudioPins {
            i2c,
            sda: pins.gpio41,
            scl: pins.gpio38,
            i2s,
            bclk: pins.gpio40,
            ws: pins.gpio42,
            dout: pins.gpio39,
            amp: pins.gpio7,
        },
        clock: ClockPins {
            uart,
            tx: pins.gpio2,
        },
        lamp: LampPins {
            red: pins.gpio10,
            green: pins.gpio11,
            blue: pins.gpio12,
            white: pins.gpio13,
            enable: pins.gpio9,
            latch: pins.gpio46,
            pwm_timer: ledc.timer0,
            pwm_channel: ledc.channel0,
        },
    }
}
