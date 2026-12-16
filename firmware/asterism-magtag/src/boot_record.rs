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
    panicked: u32,
    pc: u32,
    cause: u32,
    vaddr: u32,
    text: [u32; 10],
}

extern "C" {
    fn boot_recorder_running(last: *mut Start) -> u32;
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

/// Marks this start as good, and logs the early failures before it, if any.
pub fn running() {
    let mut last = Start::default();
    // SAFETY: `Start` has the C struct's size and layout (seven u32 and 40
    // bytes); the call fills it.
    let n = unsafe { boot_recorder_running(&mut last) };
    if n == 0 {
        info!("startup record: the last start was good, or the power was cut");
        return;
    }
    warn!(
        "startup record: {n} start(s) in a row died early before this one; the last in step {} ({}), reset reason {}, notes {}",
        last.step,
        step_name(last.step),
        last.reset,
        last.notes
    );
    if last.panicked != 0 {
        let bytes: Vec<u8> = last.text.iter().flat_map(|w| w.to_ne_bytes()).collect();
        let text: String = bytes
            .iter()
            .take_while(|b| (0x20..0x7f).contains(*b))
            .map(|b| *b as char)
            .collect();
        if last.panicked == 2 {
            warn!(
                "startup record: restarted by {text}, called from {:#010x}; RTC interrupts {:#010x}, brownout {:#010x}",
                last.pc, last.cause, last.vaddr
            );
            return;
        }
        warn!(
            "startup record: panic: {text}; pc {:#010x} cause {} vaddr {:#010x}",
            last.pc, last.cause, last.vaddr
        );
    }
}
