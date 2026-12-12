//! Driver for this MagTag's e-ink panel: 128 x 296 on an IL0373 (UltraChip
//! UC8151-compatible) controller, over 4-wire SPI (write only).
//!
//! MagTags shipped with one of two controllers; CircuitPython tells them
//! apart by reading the SSD1680's user-ID register. This unit answered
//! 0xFF (no SSD1680 on the bus), so it has the IL0373 of the original
//! board (Good Display GDEW029T5 panel).
//!
//! Black and white only, with the controller's OTP waveform for that mode
//! (panel setting 0x1F) and a full refresh every time: the four-grey
//! waveforms CircuitPython loads are not needed for the status screen.
//! Every update runs the whole sequence: hardware reset, power settings,
//! power on, both images, refresh, power off, deep sleep. The images are
//! copied through a 64-byte internal-RAM buffer, as in the E290's driver
//! (the display thread's allocations are in PSRAM).

use std::thread::sleep;
use std::time::{Duration, Instant};

use asterism_plugin_display_e290::ssd1680::{to_panel_turned, RAM_BYTES};
use asterism_plugin_display_e290::{EPaper, Timing};
use asterism_plugin_display_status::{Framebuffer, RefreshKind};
use esp_idf_svc::hal::gpio::{Input, Output, PinDriver};
use esp_idf_svc::hal::spi::{SpiDeviceDriver, SpiDriver};

/// Bytes per SPI transfer of image data.
const CHUNK: usize = 64;
/// Longest a step may keep BUSY low before it is abandoned.
const BUSY_TIMEOUT: Duration = Duration::from_secs(10);
/// Turn the image a half turn: the MagTag's panel is mounted the other
/// way up from the E290's (seen on hardware).
const ROTATE_180: bool = true;

mod cmd {
    pub const PANEL_SETTING: u8 = 0x00;
    pub const POWER_SETTING: u8 = 0x01;
    pub const POWER_OFF: u8 = 0x02;
    pub const POWER_ON: u8 = 0x04;
    pub const BOOSTER: u8 = 0x06;
    pub const DEEP_SLEEP: u8 = 0x07;
    pub const DTM1: u8 = 0x10;
    pub const REFRESH: u8 = 0x12;
    pub const DTM2: u8 = 0x13;
    pub const CDI: u8 = 0x50;
    pub const RESOLUTION: u8 = 0x61;
}

pub struct Panel {
    spi: SpiDeviceDriver<'static, SpiDriver<'static>>,
    dc: PinDriver<'static, Output>,
    rst: PinDriver<'static, Output>,
    busy: PinDriver<'static, Input>,
    chunk: Box<[u8; CHUNK]>,
}

impl Panel {
    /// Call from a thread whose allocations are internal (the copy buffer
    /// is allocated here).
    pub fn new(
        spi: SpiDeviceDriver<'static, SpiDriver<'static>>,
        dc: PinDriver<'static, Output>,
        rst: PinDriver<'static, Output>,
        busy: PinDriver<'static, Input>,
    ) -> Panel {
        Panel {
            spi,
            dc,
            rst,
            busy,
            chunk: Box::new([0; CHUNK]),
        }
    }

    fn init(&mut self) -> anyhow::Result<()> {
        self.rst.set_low()?;
        sleep(Duration::from_millis(10));
        self.rst.set_high()?;
        sleep(Duration::from_millis(10));
        self.wait_busy()?;
        // VDS/VDG internal, VDH/VDL +-11 V, VDHR 3 V (as CircuitPython).
        self.command(cmd::POWER_SETTING, &[0x03, 0x00, 0x2b, 0x2b, 0x03])?;
        self.command(cmd::BOOSTER, &[0x17, 0x17, 0x17])?;
        self.command(cmd::POWER_ON, &[])?;
        self.wait_busy()?;
        // 128 x 296, LUT from OTP, black/white mode, scan up, shift right,
        // booster on, no soft reset.
        self.command(cmd::PANEL_SETTING, &[0x1f])?;
        // Border white; data: 1 = white.
        self.command(cmd::CDI, &[0x97])?;
        self.command(cmd::RESOLUTION, &[0x80, 0x01, 0x28])?;
        Ok(())
    }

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

    /// Waits for BUSY to go high (idle). True if it was low at all.
    fn wait_busy(&mut self) -> anyhow::Result<bool> {
        let start = Instant::now();
        let mut seen = false;
        while self.busy.is_low() {
            seen = true;
            if start.elapsed() > BUSY_TIMEOUT {
                anyhow::bail!("panel BUSY still low after {BUSY_TIMEOUT:?}");
            }
            sleep(Duration::from_millis(5));
        }
        Ok(seen)
    }
}

impl EPaper for Panel {
    const NAME: &'static str = "IL0373, SPI 4 MHz";

    fn render(&self, frame: &Framebuffer, out: &mut [u8]) {
        to_panel_turned(frame, out, ROTATE_180);
    }

    fn update(
        &mut self,
        _kind: RefreshKind,
        new: &[u8],
        previous: Option<&[u8]>,
    ) -> anyhow::Result<Timing> {
        anyhow::ensure!(new.len() == RAM_BYTES, "panel image is {} bytes", new.len());
        let start = Instant::now();
        self.init()?;
        let init = start.elapsed();
        let t = Instant::now();
        self.command(cmd::DTM1, previous.unwrap_or(new))?;
        self.command(cmd::DTM2, new)?;
        let write = t.elapsed();
        self.command(cmd::REFRESH, &[])?;
        sleep(Duration::from_millis(10));
        let t = Instant::now();
        let waited = self.wait_busy();
        let refresh = t.elapsed();
        // Border floating, then power off and deep sleep (a hardware reset
        // wakes it, which the next update starts with).
        self.command(cmd::CDI, &[0x17])?;
        self.command(cmd::POWER_OFF, &[])?;
        let _ = self.wait_busy();
        self.command(cmd::DEEP_SLEEP, &[0xa5])?;
        Ok(Timing {
            init,
            write,
            refresh,
            busy_seen: waited?,
        })
    }
}
