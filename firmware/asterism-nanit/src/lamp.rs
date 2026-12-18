//! The lamp: red, green, blue and white channels, an enable line and a
//! latch. The channels are on or off (partial duty on them does not dim),
//! so plain GPIO outputs drive them; colours take effect on the latch's
//! rising edge, and the latch low turns the lamp off. The latch is driven by
//! PWM (5 kHz): every period re-latches the channels, and its duty sets the
//! brightness, eight levels from off to full.

use esp_idf_svc::hal::gpio::{Output, PinDriver};
use esp_idf_svc::hal::ledc::{config::TimerConfig, LedcDriver, LedcTimerDriver, Resolution};
use esp_idf_svc::hal::units::Hertz;
use log::warn;

use crate::board::LampPins;

/// Lamp colours, as channel sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Colour {
    Off,
    Red,
    Green,
    Blue,
    White,
    /// Red and green.
    Amber,
    /// Red and blue: the speaker is muted.
    Purple,
}

impl Colour {
    fn channels(self) -> [bool; 4] {
        match self {
            Colour::Off => [false; 4],
            Colour::Red => [true, false, false, false],
            Colour::Green => [false, true, false, false],
            Colour::Blue => [false, false, true, false],
            Colour::White => [false, false, false, true],
            Colour::Amber => [true, true, false, false],
            Colour::Purple => [true, false, true, false],
        }
    }
}

/// Brightness levels: the latch's duty in percent, off to full. Level 1
/// stays above 2%, where the lamp flickers slightly.
const DUTY: [u32; 8] = [0, 5, 10, 20, 30, 50, 75, 100];
/// The brightest level, the default.
pub const MAX_LEVEL: u8 = 7;

pub struct Lamp {
    channels: [PinDriver<'static, Output>; 4],
    latch: LedcDriver<'static>,
    _enable: PinDriver<'static, Output>,
    current: Option<(Colour, u8)>,
}

impl Lamp {
    /// Sets up the lamp, off. `None` (logged) if a pin cannot be driven.
    pub fn new(p: LampPins) -> Option<Lamp> {
        let r = (|| -> Result<Lamp, esp_idf_svc::sys::EspError> {
            let timer = LedcTimerDriver::new(
                p.pwm_timer,
                &TimerConfig::new()
                    .frequency(Hertz(5_000))
                    .resolution(Resolution::Bits10),
            )?;
            let mut latch = LedcDriver::new(p.pwm_channel, timer, p.latch)?;
            latch.set_duty(0)?;
            let mut enable = PinDriver::output(p.enable)?;
            enable.set_high()?;
            let mut channels = [
                PinDriver::output(p.red)?,
                PinDriver::output(p.green)?,
                PinDriver::output(p.blue)?,
                PinDriver::output(p.white)?,
            ];
            for c in &mut channels {
                c.set_low()?;
            }
            Ok(Lamp {
                channels,
                latch,
                _enable: enable,
                current: None,
            })
        })();
        match r {
            Ok(l) => Some(l),
            Err(e) => {
                warn!("lamp: not set up ({e}); lamp off");
                None
            }
        }
    }

    /// Shows `c` at brightness `level` (0 off to [`MAX_LEVEL`]), if it is
    /// not already showing.
    pub fn set(&mut self, c: Colour, level: u8) {
        let level = level.min(MAX_LEVEL);
        if self.current == Some((c, level)) {
            return;
        }
        self.current = Some((c, level));
        if c == Colour::Off || level == 0 {
            let _ = self.latch.set_duty(0);
            return;
        }
        // The next rising edge of the latch takes the new channels.
        for (pin, on) in self.channels.iter_mut().zip(c.channels()) {
            let _ = if on { pin.set_high() } else { pin.set_low() };
        }
        let max = self.latch.get_max_duty();
        let _ = self.latch.set_duty(max * DUTY[usize::from(level)] / 100);
    }
}
