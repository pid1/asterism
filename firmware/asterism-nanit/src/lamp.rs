//! The lamp: red, green, blue and white channels, an enable line and a
//! latch. To set a colour: drop the latch, set the channels, keep enable
//! high, raise the latch (colours take effect on its rising edge). Dropping
//! the latch turns the lamp off. Channels are on or off (partial duty does
//! not dim), so plain GPIO outputs drive them.

use esp_idf_svc::hal::gpio::{Output, PinDriver};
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
        }
    }
}

pub struct Lamp {
    channels: [PinDriver<'static, Output>; 4],
    latch: PinDriver<'static, Output>,
    _enable: PinDriver<'static, Output>,
    current: Colour,
}

impl Lamp {
    /// Sets up the lamp, off. `None` (logged) if a pin cannot be driven.
    pub fn new(p: LampPins) -> Option<Lamp> {
        let r = (|| -> Result<Lamp, esp_idf_svc::sys::EspError> {
            let mut latch = PinDriver::output(p.latch)?;
            latch.set_low()?;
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
                current: Colour::Off,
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

    /// Shows `c`, if it is not already showing.
    pub fn set(&mut self, c: Colour) {
        if c == self.current {
            return;
        }
        self.current = c;
        let _ = self.latch.set_low();
        if c == Colour::Off {
            return;
        }
        for (pin, on) in self.channels.iter_mut().zip(c.channels()) {
            let _ = if on { pin.set_high() } else { pin.set_low() };
        }
        let _ = self.latch.set_high();
    }
}
