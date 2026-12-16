//! Reports starts that died before the USB console existed, from the startup
//! record `idf/components/boot_recorder` keeps. Nothing such a start prints
//! can be seen, so the next good one says it instead.

use log::{info, warn};

/// `boot_start_t` (idf/bootloader_components/boot_report/boot_record.h).
#[repr(C)]
#[derive(Default)]
struct Start {
    step: u32,
    notes: u32,
    reset: u32,
    ended: u32,
    pc: u32,
    cause: u32,
    vaddr: u32,
    text: [u32; 10],
}

/// `BOOT_NOTE_BROWNOUT_LOW` and `BOOT_NOTE_BROWNOUT_FREED`.
const BROWNOUT_LOW: u32 = 128;
const BROWNOUT_FREED: u32 = 256;
/// `BOOT_END_RESTART`.
const ENDED_RESTART: u32 = 2;

extern "C" {
    fn boot_recorder_running(last: *mut Start, notes: *mut u32) -> u32;
}

fn step_name(step: u32) -> &'static str {
    match step {
        1 => "clocks",
        2 => "flash",
        3 => "PSRAM detection",
        4 => "PSRAM mapping",
        5 => "PSRAM test",
        6 => "system start",
        _ => "unknown",
    }
}

/// What [`running`] found, for [`Report::log`].
pub struct Report {
    failures: u32,
    last: Start,
    notes: u32,
}

/// Marks this start as good. Call first thing.
pub fn running() -> Report {
    let mut last = Start::default();
    let mut notes = 0;
    // SAFETY: `Start` has the C struct's size and layout (seven u32 and 40
    // bytes); the call fills both.
    let failures = unsafe { boot_recorder_running(&mut last, &mut notes) };
    Report {
        failures,
        last,
        notes,
    }
}

impl Report {
    /// Logs the early failures before this start, if any. Once the USB
    /// console has settled: after a flash, earlier lines are not seen.
    pub fn log(&self) {
        let last = &self.last;
        match self.notes & (BROWNOUT_LOW | BROWNOUT_FREED) {
            0 => {}
            BROWNOUT_LOW => warn!("startup record: the brownout detector said the supply is low"),
            _ => warn!("startup record: the brownout detector was stuck at \"low\" and was freed"),
        }
        if self.failures == 0 {
            info!("startup record: the last start was good, or the power was cut");
            return;
        }
        warn!(
            "startup record: {} start(s) in a row died early before this one; the last in step {} ({}), reset reason {}, notes {}",
            self.failures,
            last.step,
            step_name(last.step),
            last.reset,
            last.notes
        );
        let bytes: Vec<u8> = last.text.iter().flat_map(|w| w.to_ne_bytes()).collect();
        let text: String = bytes
            .iter()
            .take_while(|b| (0x20..0x7f).contains(*b))
            .map(|b| *b as char)
            .collect();
        match last.ended {
            0 => {}
            ENDED_RESTART => warn!(
                "startup record: restarted by {text}, called from {:#010x}; RTC interrupts {:#010x}, brownout {:#010x}",
                last.pc, last.cause, last.vaddr
            ),
            _ => warn!(
                "startup record: panic: {text}; pc {:#010x} cause {} vaddr {:#010x}",
                last.pc, last.cause, last.vaddr
            ),
        }
    }
}
