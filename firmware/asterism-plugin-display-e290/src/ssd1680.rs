//! Driver for the E290's panel: a DKE DEPG0290BNS800, 128 x 296 black and
//! white, on a Solomon Systech SSD1680 controller, over 4-wire SPI (write
//! only).
//!
//! Written from the SSD1680 datasheet (Solomon Systech, rev 1.4, April
//! 2021): command table and the operating sequence of its section 9. The
//! panel's waveforms are the ones in the controller's OTP; this driver
//! loads no LUT of its own.
//!
//! Every update runs the whole sequence: hardware reset (the only way out
//! of deep sleep), software reset, initial settings, both RAMs written,
//! display update, deep sleep. Partial updates use display mode 2, which
//! drives each pixel from its old value (RAM 0x26) to its new one (RAM
//! 0x24); full updates use display mode 1 with RAM 0x26 bypassed.
//!
//! The panel images may live in PSRAM (the display thread allocates
//! there). SPI runs without DMA, and the SPI driver's interrupt handler is
//! in IRAM and may run while the flash cache is off (during an NVS or OTA
//! flash write), when PSRAM cannot be read. So RAM data is never handed to
//! the driver in place: it is copied through [`Chunk`], a 64-byte buffer
//! (the SPI FIFO's size without DMA) allocated in internal RAM by
//! [`Panel::new`], which runs on the main task.

use std::thread::sleep;
use std::time::{Duration, Instant};

use asterism_plugin_display_status::framebuffer::{HEIGHT, WIDTH};
use asterism_plugin_display_status::{Framebuffer, RefreshKind};
use esp_idf_svc::hal::gpio::{Input, Output, PinDriver};
use esp_idf_svc::hal::spi::{SpiDeviceDriver, SpiDriver};

/// Source lines (columns of the panel's own portrait orientation).
const SOURCES: usize = HEIGHT as usize; // 128
/// Gate lines (rows of the panel's own portrait orientation).
const GATES: usize = WIDTH as usize; // 296
/// Bytes per gate line in the controller's RAM.
const LINE_BYTES: usize = SOURCES / 8; // 16
/// Bytes in one of the controller's RAMs: one whole panel image.
pub const RAM_BYTES: usize = GATES * LINE_BYTES; // 4736
/// Bytes per SPI transfer of RAM data.
const CHUNK: usize = 64;
/// The internal-RAM buffer each transfer is copied through.
type Chunk = Box<[u8; CHUNK]>;

/// First byte of the controller RAM window (one byte = eight sources).
/// Zero on the E290 as built: with 1, a real panel showed an eight-pixel
/// band of noise along one long edge (the unwritten byte 0) and lost the
/// last eight pixels of the image at the other.
const RAM_X_START: u8 = 0;
/// Turn the image upside down if the panel turns out to be mounted the
/// other way round from the assumption in [`to_panel`].
const ROTATE_180: bool = false;

/// Longest a display update may keep BUSY high before it is abandoned.
const BUSY_TIMEOUT: Duration = Duration::from_secs(10);

mod cmd {
    pub const DRIVER_OUTPUT: u8 = 0x01;
    pub const DEEP_SLEEP: u8 = 0x10;
    pub const DATA_ENTRY: u8 = 0x11;
    pub const SW_RESET: u8 = 0x12;
    pub const TEMP_SENSOR: u8 = 0x18;
    pub const MASTER_ACTIVATION: u8 = 0x20;
    pub const UPDATE_CONTROL_1: u8 = 0x21;
    pub const UPDATE_CONTROL_2: u8 = 0x22;
    pub const WRITE_BW: u8 = 0x24;
    pub const WRITE_RED: u8 = 0x26;
    pub const BORDER: u8 = 0x3C;
    pub const RAM_X_RANGE: u8 = 0x44;
    pub const RAM_Y_RANGE: u8 = 0x45;
    pub const RAM_X_COUNTER: u8 = 0x4E;
    pub const RAM_Y_COUNTER: u8 = 0x4F;
}

/// Display update sequences (command 0x22): clock and analog on, load the
/// temperature and the OTP waveform for the mode, display, analog and
/// clock off.
const SEQUENCE_FULL: u8 = 0xF7; // display mode 1
const SEQUENCE_PARTIAL: u8 = 0xFF; // display mode 2

/// The panel and its control lines.
pub struct Panel {
    spi: SpiDeviceDriver<'static, SpiDriver<'static>>,
    dc: PinDriver<'static, Output>,
    rst: PinDriver<'static, Output>,
    busy: PinDriver<'static, Input>,
    vext: PinDriver<'static, Output>,
    chunk: Chunk,
}

/// How long one update took.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Reset and initial settings.
    pub init: Duration,
    /// Writing both RAMs over SPI.
    pub write: Duration,
    /// BUSY high after master activation: the refresh itself.
    pub refresh: Duration,
    /// BUSY was seen high after master activation (and then went low): the
    /// controller ran a waveform.
    pub busy_seen: bool,
}

impl Panel {
    /// Takes the pins; the panel stays unpowered until the first update.
    /// Call it from a thread whose allocations are internal (not the
    /// display thread): the SPI copy buffer is allocated here.
    pub fn new(
        spi: SpiDeviceDriver<'static, SpiDriver<'static>>,
        dc: PinDriver<'static, Output>,
        rst: PinDriver<'static, Output>,
        busy: PinDriver<'static, Input>,
        vext: PinDriver<'static, Output>,
    ) -> Self {
        Panel {
            spi,
            dc,
            rst,
            busy,
            vext,
            chunk: Box::new([0; CHUNK]),
        }
    }

    /// Shows `new`, a panel image from [`to_panel_into`]. For a partial
    /// update `previous` is the image the panel shows now; a partial update
    /// without it is done in full.
    pub fn update(
        &mut self,
        kind: RefreshKind,
        new: &[u8],
        previous: Option<&[u8]>,
    ) -> anyhow::Result<Timing> {
        let start = Instant::now();
        self.power_on()?;
        self.init()?;
        let init = start.elapsed();

        let (sequence, old) = match (kind, previous) {
            (RefreshKind::Partial, Some(p)) => (SEQUENCE_PARTIAL, p),
            _ => (SEQUENCE_FULL, new),
        };
        let red_ram = if sequence == SEQUENCE_FULL {
            0x40 // bypass RAM 0x26 as 0: mode 1 drives from the BW RAM alone
        } else {
            0x00 // normal: RAM 0x26 holds the old image
        };
        // Byte 2: S8 to S167 are the source outputs in use.
        self.command(cmd::UPDATE_CONTROL_1, &[red_ram, 0x80])?;
        let t = Instant::now();
        self.write_ram(cmd::WRITE_RED, old)?;
        self.write_ram(cmd::WRITE_BW, new)?;
        let write = t.elapsed();

        self.command(cmd::UPDATE_CONTROL_2, &[sequence])?;
        self.command(cmd::MASTER_ACTIVATION, &[])?;
        let t = Instant::now();
        let waited = self.wait_busy();
        let refresh = t.elapsed();
        // Deep sleep mode 1 (RAM kept; about 1 uA). Only a hardware reset
        // wakes it, which the next update starts with.
        self.command(cmd::DEEP_SLEEP, &[0x01])?;
        let busy_seen = waited?;
        Ok(Timing {
            init,
            write,
            refresh,
            busy_seen,
        })
    }

    /// Vext powers the panel only (high = on). The datasheet asks for
    /// 10 ms after VCI comes up before the first command.
    fn power_on(&mut self) -> anyhow::Result<()> {
        if !self.vext.is_set_high() {
            self.vext.set_high()?;
            sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    fn init(&mut self) -> anyhow::Result<()> {
        self.rst.set_low()?;
        sleep(Duration::from_millis(10));
        self.rst.set_high()?;
        sleep(Duration::from_millis(10));
        self.command(cmd::SW_RESET, &[])?;
        sleep(Duration::from_millis(10));
        self.wait_busy()?;

        let last_gate = (GATES - 1) as u16;
        let [g_lo, g_hi] = last_gate.to_le_bytes();
        // 296 gate lines, G0 first, scanning G0 to G295.
        self.command(cmd::DRIVER_OUTPUT, &[g_lo, g_hi, 0x00])?;
        // X then Y increment, address counter moves along X.
        self.command(cmd::DATA_ENTRY, &[0x03])?;
        let x_end = RAM_X_START + LINE_BYTES as u8 - 1;
        self.command(cmd::RAM_X_RANGE, &[RAM_X_START, x_end])?;
        self.command(cmd::RAM_Y_RANGE, &[0x00, 0x00, g_lo, g_hi])?;
        // Border: GS transition, follow LUT 1 (white, as the background).
        self.command(cmd::BORDER, &[0x05])?;
        // Internal temperature sensor.
        self.command(cmd::TEMP_SENSOR, &[0x80])?;
        Ok(())
    }

    /// Writes a whole RAM; [`Panel::command`] copies the image through the
    /// internal chunk buffer (it may be in PSRAM; see the module notes).
    fn write_ram(&mut self, ram: u8, data: &[u8]) -> anyhow::Result<()> {
        self.command(cmd::RAM_X_COUNTER, &[RAM_X_START])?;
        self.command(cmd::RAM_Y_COUNTER, &[0x00, 0x00])?;
        self.command(ram, data)
    }

    /// One command byte (DC low) and its parameters (DC high), both sent
    /// from the internal chunk buffer (the display thread's stack is in
    /// PSRAM). Parameters are a few bytes; RAM data goes through
    /// [`Panel::write_ram`].
    fn command(&mut self, command: u8, data: &[u8]) -> anyhow::Result<()> {
        self.dc.set_low()?;
        self.chunk[0] = command;
        self.spi.write(&self.chunk[..1])?;
        if !data.is_empty() {
            self.dc.set_high()?;
            for part in data.chunks(CHUNK) {
                self.chunk[..part.len()].copy_from_slice(part);
                self.spi.write(&self.chunk[..part.len()])?;
            }
        }
        Ok(())
    }

    /// Waits for BUSY to go low, sleeping (not spinning) between checks.
    /// True if BUSY was high at all.
    fn wait_busy(&mut self) -> anyhow::Result<bool> {
        let start = Instant::now();
        let mut seen = false;
        while self.busy.is_high() {
            seen = true;
            if start.elapsed() > BUSY_TIMEOUT {
                anyhow::bail!("panel BUSY still high after {BUSY_TIMEOUT:?}");
            }
            sleep(Duration::from_millis(5));
        }
        Ok(seen)
    }
}

/// The frame in the controller's RAM layout: 296 gate lines of 16 bytes,
/// eight source pixels per byte, most significant bit first; a set bit is
/// white.
///
/// The landscape frame is turned a quarter turn: landscape column `x` is
/// gate line `x`, and landscape row `y` is source `127 - y`. With
/// [`ROTATE_180`] both are reversed.
pub fn to_panel(frame: &Framebuffer) -> Vec<u8> {
    let mut out = vec![0u8; RAM_BYTES];
    to_panel_into(frame, &mut out);
    out
}

/// [`to_panel`] into `out` ([`RAM_BYTES`] long), allocating nothing.
pub fn to_panel_into(frame: &Framebuffer, out: &mut [u8]) {
    to_panel_turned(frame, out, ROTATE_180);
}

/// [`to_panel_into`] with the half turn chosen by the caller, for other
/// boards' panels in the same RAM layout.
pub fn to_panel_turned(frame: &Framebuffer, out: &mut [u8], rotate_180: bool) {
    assert_eq!(out.len(), RAM_BYTES);
    for gate in 0..GATES {
        for byte in 0..LINE_BYTES {
            let mut b = 0u8;
            for bit in 0..8 {
                let source = byte * 8 + bit;
                let (x, y) = if rotate_180 {
                    (GATES - 1 - gate, source)
                } else {
                    (gate, SOURCES - 1 - source)
                };
                if !frame.is_ink(x as u32, y as u32) {
                    b |= 0x80 >> bit;
                }
            }
            out[gate * LINE_BYTES + byte] = b;
        }
    }
}
