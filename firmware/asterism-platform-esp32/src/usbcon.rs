//! The ESP32-S3's built-in USB serial port (USB-Serial-JTAG), which carries
//! the console: what state it is in, for `status.json` (it stays reachable
//! over the network when the console does not, issue #62).
//!
//! The registers read here are the peripheral's own (ESP32-S3 TRM, chapter
//! "USB Serial/JTAG Controller"): the frame number of the last start-of-
//! frame the host sent (it advances every 1 ms while a host polls the
//! device) and the read and write positions of the console's IN endpoint
//! (data waiting that the host has not taken). Reads have no side effect.
//! On other chips (the ESP32-S2 has no USB-Serial-JTAG) nothing is read.

const BASE: usize = 0x6003_8000;
const FRAM_NUM: usize = BASE + 0x24;
const IN_EP1_ST: usize = BASE + 0x2C;

/// True on a chip that has the USB-Serial-JTAG console.
pub fn present() -> bool {
    esp_idf_svc::sys::CONFIG_IDF_TARGET == b"esp32s3\0"
}

fn read(addr: usize) -> u32 {
    // SAFETY: a read of a USB-Serial-JTAG register on the ESP32-S3 (only
    // called when `present()`); these reads have no side effects.
    unsafe { core::ptr::read_volatile(addr as *const u32) }
}

/// One look at the port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    /// Start-of-frame number (11 bits); advances while a host polls.
    pub sof: u16,
    /// The console IN endpoint's read position (what the host has taken).
    pub in_rd: u8,
    /// Its write position (what the firmware has written).
    pub in_wr: u8,
    /// Its state field.
    pub in_state: u8,
}

/// Reads the port, or `None` on a chip without it.
pub fn sample() -> Option<Sample> {
    if !present() {
        return None;
    }
    let st = read(IN_EP1_ST);
    Some(Sample {
        sof: (read(FRAM_NUM) & 0x7ff) as u16,
        in_rd: ((st >> 9) & 0x7f) as u8,
        in_wr: ((st >> 2) & 0x7f) as u8,
        in_state: (st & 0x3) as u8,
    })
}

/// Tracks the port once a second and describes it.
#[derive(Debug, Default)]
pub struct Watch {
    last: Option<Sample>,
    /// Seconds in a row the host polled while console output waited and
    /// nothing was taken.
    pub stuck_s: u32,
    /// Seconds in a row with no start-of-frame from a host.
    pub no_host_s: u32,
}

impl Watch {
    /// Takes this second's sample.
    pub fn tick(&mut self) {
        let Some(now) = sample() else { return };
        if let Some(prev) = self.last {
            let polled = now.sof != prev.sof;
            let waiting = now.in_rd != now.in_wr;
            let taken = now.in_rd != prev.in_rd;
            self.no_host_s = if polled {
                0
            } else {
                self.no_host_s.saturating_add(1)
            };
            self.stuck_s = if polled && waiting && !taken {
                self.stuck_s.saturating_add(1)
            } else {
                0
            };
        }
        self.last = Some(now);
    }

    /// For `status.json`.
    pub fn describe(&self) -> Option<String> {
        let s = self.last?;
        let state = if self.no_host_s >= 2 {
            format!("no host for {} s", self.no_host_s)
        } else if self.stuck_s >= 2 {
            format!(
                "host polling, console output not taken for {} s",
                self.stuck_s
            )
        } else {
            "host polling".to_string()
        };
        Some(format!(
            "{state} (sof {}, in rd {} wr {} state {})",
            s.sof, s.in_rd, s.in_wr, s.in_state
        ))
    }
}
