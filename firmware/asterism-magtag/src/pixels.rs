//! The four NeoPixels (WS2812-type, GRB order) on GPIO1, driven by the RMT
//! peripheral: 10 MHz ticks, a 0 bit is 0.3 us high and 0.9 us low, a 1 bit
//! 0.9 us high and 0.3 us low. Power comes through GPIO21 (low = on).

use std::time::Duration;

use esp_idf_svc::hal::gpio::{Output, PinDriver};
use esp_idf_svc::hal::rmt::config::{TransmitConfig, TxChannelConfig};
use esp_idf_svc::hal::rmt::encoder::{BytesEncoder, BytesEncoderConfig};
use esp_idf_svc::hal::rmt::{PinState, Pulse, PulseTicks, RmtChannel, Symbol, TxChannelDriver};
use esp_idf_svc::hal::units::Hertz;
use log::warn;

use crate::board::PixelPins;

pub const COUNT: usize = 4;

/// An RGB colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const OFF: Rgb = Rgb(0, 0, 0);

    /// This colour at `level`/255 brightness.
    pub fn dim(self, level: u8) -> Rgb {
        let f = |c: u8| ((u16::from(c) * u16::from(level)) / 255) as u8;
        Rgb(f(self.0), f(self.1), f(self.2))
    }
}

pub struct Pixels {
    tx: TxChannelDriver<'static>,
    encoder: BytesEncoder,
    _power: PinDriver<'static, Output>,
    shown: Option<[Rgb; COUNT]>,
}

// SAFETY: the RMT encoder handle is used only through `&mut Pixels`, by
// one thread at a time (the status thread owns it once started).
unsafe impl Send for Pixels {}

impl Pixels {
    pub fn new(p: PixelPins) -> Option<Pixels> {
        match Self::try_new(p) {
            Ok(px) => Some(px),
            Err(e) => {
                warn!("pixels: not set up ({e:#}); NeoPixels stay dark");
                None
            }
        }
    }

    fn try_new(p: PixelPins) -> anyhow::Result<Pixels> {
        let mut power = PinDriver::output(p.power)?;
        power.set_low()?;
        let mut tx = TxChannelDriver::new(
            p.data,
            &TxChannelConfig {
                resolution: Hertz(10_000_000),
                ..Default::default()
            },
        )?;
        tx.enable()?;
        let t = |n| PulseTicks::new(n).expect("pulse ticks");
        let bit = |high, low| {
            Symbol::new(
                Pulse::new(PinState::High, t(high)),
                Pulse::new(PinState::Low, t(low)),
            )
        };
        let encoder = BytesEncoder::with_config(&BytesEncoderConfig {
            bit0: bit(3, 9),
            bit1: bit(9, 3),
            msb_first: true,
            ..Default::default()
        })?;
        Ok(Pixels {
            tx,
            encoder,
            _power: power,
            shown: None,
        })
    }

    /// Shows `colours`, left to right as seen from the front (pixel 3 is
    /// the leftmost: the chain starts at the right-hand end).
    pub fn set(&mut self, colours: [Rgb; COUNT]) {
        if self.shown == Some(colours) {
            return;
        }
        let mut data = [0u8; COUNT * 3];
        for (i, c) in colours.iter().rev().enumerate() {
            data[i * 3] = c.1; // green first
            data[i * 3 + 1] = c.0;
            data[i * 3 + 2] = c.2;
        }
        match self
            .tx
            .send_and_wait(&mut self.encoder, &data, &TransmitConfig::default())
            .and_then(|()| self.tx.wait_all_done(Some(Duration::from_millis(50))))
        {
            Ok(()) => self.shown = Some(colours),
            Err(e) => warn!("pixels: send failed ({e})"),
        }
        // The low time after the last bit (over 50 us) latches the colours;
        // the next update is at least 50 ms away.
    }
}
