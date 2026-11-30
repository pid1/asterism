//! Thin wrappers over ESP-IDF: clock, RNG, thread spawning with core and
//! priority, task watchdog, heap figures.

use std::ffi::CStr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::JoinHandle;

use esp_idf_svc::hal::cpu::Core;
use esp_idf_svc::hal::task::thread::{MallocCap, ThreadSpawnConfiguration};
use esp_idf_svc::sys;

/// Microseconds since boot (monotonic, `esp_timer`).
pub fn now_us() -> u64 {
    // SAFETY: plain query.
    let t = unsafe { sys::esp_timer_get_time() };
    u64::try_from(t).unwrap_or(0)
}

/// Milliseconds since boot.
pub fn now_ms() -> u64 {
    now_us() / 1000
}

/// Fills `buf` from the hardware RNG. True random while Wi-Fi (or Bluetooth)
/// is running; call it after Wi-Fi is up for key material.
pub fn random(buf: &mut [u8]) {
    // SAFETY: writes exactly buf.len() bytes into buf.
    unsafe { sys::esp_fill_random(buf.as_mut_ptr().cast(), buf.len()) };
}

/// A random u64.
pub fn random_u64() -> u64 {
    let mut b = [0u8; 8];
    random(&mut b);
    u64::from_le_bytes(b)
}

/// Where and how to run a thread.
#[derive(Debug, Clone, Copy)]
pub struct ThreadSpec {
    /// FreeRTOS task name (NUL-terminated).
    pub name: &'static CStr,
    /// Core to pin to.
    pub core: Core,
    /// FreeRTOS priority, 1 to 24.
    pub priority: u8,
    /// Stack size in bytes.
    pub stack: usize,
    /// Where the stack is allocated.
    pub stack_in: StackIn,
}

/// Where a thread's stack lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackIn {
    /// Internal SRAM (needed by anything time-critical, or that runs while
    /// the flash cache is off).
    Internal,
    /// PSRAM: for slow network threads (HTTPS, DNS), to keep internal RAM
    /// for Wi-Fi, lwIP and the node.
    Psram,
}

/// Spawns a std thread as a FreeRTOS task pinned to `spec.core` at
/// `spec.priority`, then restores the default spawn configuration.
pub fn spawn<F, T>(spec: ThreadSpec, f: F) -> anyhow::Result<JoinHandle<T>>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    ThreadSpawnConfiguration {
        name: Some(spec.name),
        stack_size: spec.stack,
        priority: spec.priority,
        inherit: false,
        pin_to_core: Some(spec.core),
        stack_alloc_caps: match spec.stack_in {
            StackIn::Internal => MallocCap::Internal | MallocCap::Cap8bit,
            StackIn::Psram => MallocCap::Spiram | MallocCap::Cap8bit,
        },
    }
    .set()?;
    let handle = std::thread::Builder::new()
        .name(spec.name.to_string_lossy().into_owned())
        .stack_size(spec.stack)
        .spawn(f);
    ThreadSpawnConfiguration::default().set()?;
    Ok(handle?)
}

/// Subscribes the calling task to the task watchdog.
pub fn watchdog_subscribe() -> bool {
    // SAFETY: a null handle means the calling task.
    unsafe { sys::esp_task_wdt_add(core::ptr::null_mut()) == sys::ESP_OK }
}

/// Feeds the task watchdog for the calling task.
pub fn watchdog_feed() {
    // SAFETY: plain call for the calling (subscribed) task.
    unsafe { sys::esp_task_wdt_reset() };
}

/// Heap figures for one capability class, in bytes.
#[derive(Debug, Clone, Copy)]
pub struct Heap {
    /// Free now.
    pub free: usize,
    /// Total.
    pub total: usize,
    /// Lowest free since boot.
    pub min_free: usize,
    /// Largest free block.
    pub largest: usize,
}

impl Heap {
    fn query(caps: u32) -> Self {
        // SAFETY: heap_caps_* queries take a capability mask and only read.
        unsafe {
            Heap {
                free: sys::heap_caps_get_free_size(caps),
                total: sys::heap_caps_get_total_size(caps),
                min_free: sys::heap_caps_get_minimum_free_size(caps),
                largest: sys::heap_caps_get_largest_free_block(caps),
            }
        }
    }

    /// Internal SRAM.
    pub fn internal() -> Self {
        Self::query(sys::MALLOC_CAP_INTERNAL)
    }

    /// PSRAM.
    pub fn psram() -> Self {
        Self::query(sys::MALLOC_CAP_SPIRAM)
    }
}

/// One log line with internal and PSRAM heap, including low-water marks.
pub fn log_heap(when: &str) {
    let i = Heap::internal();
    let p = Heap::psram();
    log::info!(
        "heap {when}: internal {} free / {} KiB, low-water {} KiB, used at peak {} KiB, largest block {} KiB; PSRAM {} free / {} KiB, low-water {} KiB",
        i.free / 1024,
        i.total / 1024,
        i.min_free / 1024,
        (i.total - i.min_free) / 1024,
        i.largest / 1024,
        p.free / 1024,
        p.total / 1024,
        p.min_free / 1024,
    );
}

/// Threads whose stack use is tracked for the status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackSlot {
    /// The node thread.
    Node = 0,
    /// The `allstar-public` validator.
    Validate = 1,
    /// Registration.
    Register = 2,
    /// The DNS worker.
    Dns = 3,
    /// The main task (event logger).
    Main = 4,
}

const SLOTS: usize = 5;
#[allow(clippy::declare_interior_mutable_const)]
const UNKNOWN: AtomicU32 = AtomicU32::new(u32::MAX);
static STACK_FREE_MIN: [AtomicU32; SLOTS] = [UNKNOWN; SLOTS];

/// Records the calling task's stack high-water mark (least free stack
/// since it started, bytes) in `slot`.
pub fn record_stack_high_water(slot: StackSlot) {
    // SAFETY: a null handle means the calling task; ESP-IDF counts bytes.
    let free = unsafe { sys::uxTaskGetStackHighWaterMark(core::ptr::null_mut()) };
    STACK_FREE_MIN[slot as usize].store(free, Ordering::Relaxed);
}

/// Least free stack (bytes) seen per thread: node, validate, register,
/// dns, main. `None` until that thread has recorded it.
pub fn stack_free_min() -> [Option<u32>; SLOTS] {
    let mut out = [None; SLOTS];
    for (o, a) in out.iter_mut().zip(STACK_FREE_MIN.iter()) {
        let v = a.load(Ordering::Relaxed);
        *o = (v != u32::MAX).then_some(v);
    }
    out
}
