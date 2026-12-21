//! # asterism-sx1262-rx
//!
//! A Semtech SX1262 LoRa **receiver**. The driver holds no command that
//! transmits: SetTx, the continuous-wave and preamble test modes, the power
//! amplifier and output power settings, and writing to the packet buffer are
//! not in it, and a test checks every command it sends against a list. The
//! chip's own default after a reset is standby, so a board running this
//! never puts a signal on the air.
//!
//! Written from the SX1261/2 data sheet (DS.SX1261-2.W.APP). The board gives
//! it a [`Bus`].
//!
//! Receive is continuous, with the boosted front-end gain: the board is on
//! mains power and listening is all this radio does.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

use core::fmt;

/// The "private network" LoRa sync word, which MeshCore uses.
pub const PRIVATE_NETWORK: u8 = 0x12;
/// Longest LoRa packet.
pub const MAX_PACKET: usize = 255;

/// What the driver needs of the board.
pub trait Bus {
    /// The board's error.
    type Error;
    /// One SPI transfer with the chip selected: sends `tx`, then clocks out
    /// `rx.len()` bytes into `rx`. Waits first until BUSY is low (at most a
    /// few ms, then an error).
    fn transfer(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<(), Self::Error>;
    /// Pulses the reset line low for at least 100 µs, then waits until the
    /// chip is ready.
    fn reset(&mut self) -> Result<(), Self::Error>;
    /// Waits at least this long.
    fn delay_ms(&mut self, ms: u32);
}

/// Radio settings that cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadSettings {
    /// Not 902 to 928 MHz or 863 to 870 MHz.
    Frequency,
    /// Not one of the chip's LoRa bandwidths.
    Bandwidth,
    /// Not 5 to 12.
    SpreadingFactor,
    /// Not 5 to 8.
    CodingRate,
}

impl fmt::Display for BadSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            BadSettings::Frequency => "the frequency must be 863 to 870 or 902 to 928 MHz",
            BadSettings::Bandwidth => {
                "the bandwidth must be 7.8, 10.4, 15.6, 20.8, 31.25, 41.7, 62.5, 125, 250 or 500 kHz"
            }
            BadSettings::SpreadingFactor => "the spreading factor must be 5 to 12",
            BadSettings::CodingRate => "the coding rate must be 5 to 8 (for 4/5 to 4/8)",
        })
    }
}

/// What to listen for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    freq_hz: u32,
    bw_hz: u32,
    bw_code: u8,
    sf: u8,
    cr: u8,
    sync: u8,
}

const BANDWIDTHS: [(u32, u8); 10] = [
    (7_810, 0x00),
    (10_420, 0x08),
    (15_630, 0x01),
    (20_830, 0x09),
    (31_250, 0x02),
    (41_670, 0x0a),
    (62_500, 0x03),
    (125_000, 0x04),
    (250_000, 0x05),
    (500_000, 0x06),
];

impl Settings {
    /// `cr` is the denominator of the coding rate: 5 for 4/5.
    pub fn new(freq_hz: u32, bw_hz: u32, sf: u8, cr: u8) -> Result<Settings, BadSettings> {
        if !(863_000_000..=870_000_000).contains(&freq_hz)
            && !(902_000_000..=928_000_000).contains(&freq_hz)
        {
            return Err(BadSettings::Frequency);
        }
        // Names round the exact value (7.8 for 7.81 kHz).
        let Some(&(bw_hz, bw_code)) = BANDWIDTHS
            .iter()
            .find(|(hz, _)| hz.abs_diff(bw_hz) * 200 <= *hz)
        else {
            return Err(BadSettings::Bandwidth);
        };
        if !(5..=12).contains(&sf) {
            return Err(BadSettings::SpreadingFactor);
        }
        if !(5..=8).contains(&cr) {
            return Err(BadSettings::CodingRate);
        }
        Ok(Settings {
            freq_hz,
            bw_hz,
            bw_code,
            sf,
            cr,
            sync: PRIVATE_NETWORK,
        })
    }

    /// Listens for this LoRa sync word instead of [`PRIVATE_NETWORK`], in the
    /// one-byte form mesh projects quote.
    pub fn with_sync_word(mut self, sync: u8) -> Settings {
        self.sync = sync;
        self
    }

    /// Bandwidth in Hz, spreading factor and coding rate denominator.
    pub fn modulation(&self) -> (u32, u8, u8) {
        (self.bw_hz, self.sf, self.cr)
    }

    /// The chip's two-byte form: each half, then a 4.
    fn sync_register(&self) -> [u8; 2] {
        [self.sync & 0xf0 | 0x04, self.sync << 4 | 0x04]
    }

    /// Frequency in Hz.
    pub fn freq_hz(&self) -> u32 {
        self.freq_hz
    }

    /// Low data rate optimisation: on when a symbol takes 16.38 ms or more.
    fn ldro(&self) -> bool {
        (1u64 << self.sf) * 100_000 / u64::from(self.bw_hz) >= 1_638
    }
}

impl fmt::Display for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}.{:03} MHz, {}.{:02} kHz, SF{}, CR 4/{}",
            self.freq_hz / 1_000_000,
            self.freq_hz % 1_000_000 / 1_000,
            self.bw_hz / 1_000,
            self.bw_hz % 1_000 / 10,
            self.sf,
            self.cr
        )
    }
}

/// How the chip is wired on the board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Board {
    /// A 1.8 V crystal oscillator powered from DIO3.
    pub tcxo_1v8: bool,
    /// The antenna switch is driven by DIO2.
    pub dio2_switch: bool,
}

/// What a failure was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error<E> {
    /// The bus failed or the chip stayed busy.
    Bus(E),
    /// Nothing answered like an SX1262.
    NoChip,
    /// The chip reports these error bits (GetDeviceErrors).
    Device(u16),
}

impl<E> From<E> for Error<E> {
    fn from(e: E) -> Self {
        Error::Bus(e)
    }
}

impl<E: fmt::Display> fmt::Display for Error<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Bus(e) => write!(f, "{e}"),
            Error::NoChip => f.write_str("no SX1262 answered"),
            Error::Device(bits) => write!(f, "the SX1262 reports error {bits:#06x}"),
        }
    }
}

/// A packet's signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Received {
    /// Length of the packet in the caller's buffer.
    pub len: usize,
    /// Signal strength in dBm.
    pub rssi_dbm: i16,
    /// Signal to noise in quarters of a dB.
    pub snr_q4: i8,
}

/// What [`Receiver::poll`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Nothing new.
    Idle,
    /// A packet with a good CRC.
    Packet(Received),
    /// A packet with a bad CRC or header.
    Damaged,
}

// Every command this driver sends.
const SET_STANDBY: u8 = 0x80;
const SET_RX: u8 = 0x82;
const CALIBRATE: u8 = 0x89;
const CALIBRATE_IMAGE: u8 = 0x98;
const SET_PACKET_TYPE: u8 = 0x8a;
const SET_FREQUENCY: u8 = 0x86;
const SET_MODULATION: u8 = 0x8b;
const SET_PACKET_PARAMS: u8 = 0x8c;
const SET_BUFFER_BASE: u8 = 0x8f;
const SET_DIO_IRQ: u8 = 0x08;
const SET_DIO2_SWITCH: u8 = 0x9d;
const SET_DIO3_TCXO: u8 = 0x97;
const SET_REGULATOR: u8 = 0x96;
const CLEAR_IRQ: u8 = 0x02;
const CLEAR_ERRORS: u8 = 0x07;
const WRITE_REGISTER: u8 = 0x0d;
const READ_REGISTER: u8 = 0x1d;
const READ_BUFFER: u8 = 0x1e;
const GET_IRQ: u8 = 0x12;
const GET_RX_BUFFER: u8 = 0x13;
const GET_PACKET_STATUS: u8 = 0x14;
const GET_ERRORS: u8 = 0x17;
const GET_RSSI: u8 = 0x15;

const REG_SYNC_WORD: u16 = 0x0740;
const REG_RX_GAIN: u16 = 0x08ac;
const REG_IQ: u16 = 0x0736;
/// The chip's sync word after a reset: [`PRIVATE_NETWORK`].
const SYNC_PRIVATE: [u8; 2] = [0x14, 0x24];

const IRQ_RX_DONE: u16 = 1 << 1;
const IRQ_HEADER_ERR: u16 = 1 << 5;
const IRQ_CRC_ERR: u16 = 1 << 6;
const IRQS: u16 = IRQ_RX_DONE | IRQ_HEADER_ERR | IRQ_CRC_ERR;

/// The receiver.
pub struct Receiver<B> {
    bus: B,
}

impl<B: Bus> Receiver<B> {
    /// Resets the chip, sets it up and starts listening.
    pub fn start(mut bus: B, board: Board, s: &Settings) -> Result<Self, Error<B::Error>> {
        bus.reset()?;
        let mut r = Receiver { bus };
        r.command(&[SET_STANDBY, 0x00])?;
        // After a reset the sync word register reads as the private one: a
        // floating bus gives all zeroes or all ones.
        let mut sync = [0u8; 2];
        r.read_register(REG_SYNC_WORD, &mut sync)?;
        if sync != SYNC_PRIVATE {
            return Err(Error::NoChip);
        }
        if board.tcxo_1v8 {
            // 1.8 V, up to 5 ms (in 15.625 us steps) to start; then the
            // blocks that need the clock are calibrated again.
            r.command(&[SET_DIO3_TCXO, 0x02, 0x00, 0x01, 0x40])?;
            r.command(&[CLEAR_ERRORS, 0x00, 0x00])?;
            r.command(&[CALIBRATE, 0x7f])?;
            r.bus.delay_ms(10);
        }
        r.command(&[SET_REGULATOR, 0x01])?; // DC-DC
        if board.dio2_switch {
            r.command(&[SET_DIO2_SWITCH, 0x01])?;
        }
        r.command(&[SET_PACKET_TYPE, 0x01])?; // LoRa
        let band = if s.freq_hz < 900_000_000 {
            [0xd7, 0xdb]
        } else {
            [0xe1, 0xe9]
        };
        r.command(&[CALIBRATE_IMAGE, band[0], band[1]])?;
        r.bus.delay_ms(5);
        // Steps of 32 MHz / 2^25.
        let f = ((u64::from(s.freq_hz) << 25) / 32_000_000) as u32;
        let [a, b, c, d] = f.to_be_bytes();
        r.command(&[SET_FREQUENCY, a, b, c, d])?;
        r.command(&[
            SET_MODULATION,
            s.sf,
            s.bw_code,
            s.cr - 4,
            u8::from(s.ldro()),
        ])?;
        // Preamble, explicit header, any length, CRC on, normal IQ. A
        // receiver's preamble setting must be at least the sender's;
        // MeshCore sends 32 symbols up to SF8 and 16 above, Meshtastic 16.
        r.command(&[SET_PACKET_PARAMS, 0x00, 32, 0x00, 0xff, 0x01, 0x00])?;
        // Data sheet 15.4: bit 2 set for normal IQ.
        let mut iq = [0u8; 1];
        r.read_register(REG_IQ, &mut iq)?;
        r.write_register(REG_IQ, &[iq[0] | 0x04])?;
        r.write_register(REG_SYNC_WORD, &s.sync_register())?;
        r.write_register(REG_RX_GAIN, &[0x96])?;
        r.command(&[SET_BUFFER_BASE, 0x00, 0x00])?;
        let [h, l] = IRQS.to_be_bytes();
        r.command(&[SET_DIO_IRQ, h, l, h, l, 0, 0, 0, 0])?;
        r.command(&[CLEAR_IRQ, 0xff, 0xff])?;
        r.command(&[SET_RX, 0xff, 0xff, 0xff])?; // until told otherwise
        r.bus.delay_ms(10);
        match r.errors()? {
            0 => Ok(r),
            bits => Err(Error::Device(bits)),
        }
    }

    /// Reads what arrived since the last call, if anything. Call it when
    /// DIO1 goes high, or every few ms: a packet stays until the next one
    /// is complete.
    pub fn poll(&mut self, buf: &mut [u8; MAX_PACKET]) -> Result<Event, Error<B::Error>> {
        let mut irq = [0u8; 3]; // status, then the flags
        self.bus.transfer(&[GET_IRQ], &mut irq)?;
        let irq = u16::from_be_bytes([irq[1], irq[2]]) & IRQS;
        if irq == 0 {
            return Ok(Event::Idle);
        }
        let mut at = [0u8; 3];
        let mut sig = [0u8; 4];
        let good = irq == IRQ_RX_DONE;
        if good {
            self.bus.transfer(&[GET_RX_BUFFER], &mut at)?;
            self.bus.transfer(&[GET_PACKET_STATUS], &mut sig)?;
            let len = usize::from(at[1]);
            self.bus
                .transfer(&[READ_BUFFER, at[2], 0], &mut buf[..len])?;
        }
        let [h, l] = irq.to_be_bytes();
        self.command(&[CLEAR_IRQ, h, l])?;
        if !good || at[1] == 0 {
            return Ok(Event::Damaged);
        }
        Ok(Event::Packet(Received {
            len: usize::from(at[1]),
            rssi_dbm: -i16::from(sig[1]) / 2,
            snr_q4: sig[2] as i8,
        }))
    }

    /// The signal strength on the frequency right now, in dBm: with nobody
    /// sending, the noise floor. Between -90 and -125 is usual; a steady
    /// value outside that points at the antenna or the radio.
    pub fn rssi_dbm(&mut self) -> Result<i16, Error<B::Error>> {
        let mut r = [0u8; 2];
        self.bus.transfer(&[GET_RSSI], &mut r)?;
        Ok(-i16::from(r[1]) / 2)
    }

    fn errors(&mut self) -> Result<u16, Error<B::Error>> {
        let mut e = [0u8; 3];
        self.bus.transfer(&[GET_ERRORS], &mut e)?;
        Ok(u16::from_be_bytes([e[1], e[2]]))
    }

    fn command(&mut self, tx: &[u8]) -> Result<(), Error<B::Error>> {
        Ok(self.bus.transfer(tx, &mut [])?)
    }

    fn read_register(&mut self, reg: u16, out: &mut [u8]) -> Result<(), Error<B::Error>> {
        let [h, l] = reg.to_be_bytes();
        Ok(self.bus.transfer(&[READ_REGISTER, h, l, 0], out)?)
    }

    fn write_register(&mut self, reg: u16, v: &[u8]) -> Result<(), Error<B::Error>> {
        let [h, l] = reg.to_be_bytes();
        let mut tx = [WRITE_REGISTER, h, l, 0, 0];
        let n = v.len().min(2);
        tx[3..3 + n].copy_from_slice(&v[..n]);
        self.command(&tx[..3 + n])
    }
}

#[cfg(test)]
mod tests;
