//! Thin wrappers over ESP-IDF: clock, RNG, thread spawning with core and
//! priority, task watchdog, heap figures.

use std::alloc::{GlobalAlloc, Layout, System};
use std::ffi::CStr;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};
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

/// The core for threads that do TLS (registration, token validation):
/// core 1 on the dual-core ESP32-S3, where the node thread (priority 20)
/// still preempts them, and core 0 on the single-core ESP32-S2. See
/// [`share_cpu_with_idle`] for why their priority matters more.
pub fn tls_core() -> Core {
    if esp_idf_svc::hal::cpu::CORES > 1 {
        Core::from(1) // Core::Core1 exists on dual-core chips only
    } else {
        Core::Core0
    }
}

/// For threads that can compute for long stretches without blocking (a TLS
/// handshake is about 4 s of elliptic-curve maths in software). On the
/// dual-core ESP32-S3 they run on core 1 ([`tls_core`]), whose idle task
/// is not watched, so nothing changes. On the single-core ESP32-S2 they
/// share core 0 with its idle task: the thread drops to the idle task's
/// priority (0) so the two time-slice, and core 0's idle task keeps the
/// task watchdog fed. Without that, a handshake under heavy UDP load ran
/// for more than 5 s above the idle task and the watchdog reset the board
/// (#101). ESP-IDF's thread settings refuse priority 0, so the thread sets
/// it itself.
pub fn share_cpu_with_idle() {
    if esp_idf_svc::hal::cpu::CORES == 1 {
        // SAFETY: changes only the calling task's own priority.
        unsafe { esp_idf_svc::sys::vTaskPrioritySet(core::ptr::null_mut(), 0) };
    }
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

/// `len` zeroed bytes in PSRAM, or `None` if PSRAM has no room. Freed
/// normally when dropped.
pub fn psram_bytes(len: usize) -> Option<Box<[u8]>> {
    if len == 0 {
        return None;
    }
    // SAFETY: plain allocation; checked for null below.
    let p = unsafe { sys::heap_caps_calloc(len, 1, sys::MALLOC_CAP_SPIRAM | sys::MALLOC_CAP_8BIT) };
    if p.is_null() {
        return None;
    }
    // SAFETY: `p` points to `len` initialised (zeroed) bytes with alignment
    // 1, from ESP-IDF's heap; dropping the box frees it through the global
    // allocator, whose `dealloc` calls ESP-IDF's `free`, which releases
    // PSRAM blocks too.
    Some(unsafe { Box::from_raw(core::ptr::slice_from_raw_parts_mut(p.cast::<u8>(), len)) })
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

/// Internal RAM that ESP-IDF sets aside at boot for DMA and internal-only
/// allocations when PSRAM is in the heap
/// (`CONFIG_SPIRAM_MALLOC_RESERVE_INTERNAL`). It allocates that much from
/// internal RAM and adds the same memory back as a region of its own, so
/// `heap_caps_get_total_size` counts it twice and the allocation counts as
/// used forever. [`log_heap`] subtracts it once from the total and the used
/// figures.
pub const INTERNAL_DMA_RESERVE: usize = sys::CONFIG_SPIRAM_MALLOC_RESERVE_INTERNAL as usize;

/// The CPU clock in MHz, read from the running chip (boards run at the
/// chip's maximum, AGENTS.md rule 9).
pub fn cpu_mhz() -> u32 {
    // SAFETY: a ROM function with no arguments that reads the clock setting.
    unsafe { sys::ets_get_cpu_frequency() }
}

/// One log line with the CPU clock and internal and PSRAM heap, including
/// low-water marks. Internal total and "used at peak" are real SRAM
/// figures: the DMA reserve ([`INTERNAL_DMA_RESERVE`]) is counted once.
/// The clock is here because this line also reaches the log on boards
/// whose USB console starts after the boot messages (the MagTag).
pub fn log_heap(when: &str) {
    let i = Heap::internal();
    let p = Heap::psram();
    let total = i.total.saturating_sub(INTERNAL_DMA_RESERVE);
    log::info!(
        "heap {when}: CPU {} MHz; internal {} free / {} KiB, low-water {} KiB, used at peak {} KiB, largest block {} KiB; PSRAM {} free / {} KiB, low-water {} KiB",
        cpu_mhz(),
        i.free / 1024,
        total / 1024,
        i.min_free / 1024,
        total.saturating_sub(i.min_free) / 1024,
        i.largest / 1024,
        p.free / 1024,
        p.total / 1024,
        p.min_free / 1024,
    );
}

/// ESP-IDF's own tasks whose stacks are in internal RAM, by FreeRTOS name.
const SYSTEM_TASKS: [&CStr; 8] = [
    c"IDLE0",
    c"IDLE1",
    c"main",
    c"tiT",
    c"wifi",
    c"sys_evt",
    c"esp_timer",
    c"ipc0",
];

/// Least free stack (bytes) of ESP-IDF's tasks, for sizing their stacks:
/// `name bytes` pairs, `name -` for a task that does not exist.
pub fn system_task_stacks() -> String {
    SYSTEM_TASKS
        .iter()
        .map(|name| {
            // SAFETY: a NUL-terminated name; a null handle means not found.
            let h = unsafe { sys::xTaskGetHandle(name.as_ptr()) };
            let n = name.to_str().unwrap_or("?");
            if h.is_null() {
                format!("{n} -")
            } else {
                // SAFETY: a live task handle; ESP-IDF counts bytes.
                format!("{n} {}", unsafe { sys::uxTaskGetStackHighWaterMark(h) })
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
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
    /// The UDP sender.
    Send = 5,
    /// The transient `ota` thread (one per update). Kept as the least
    /// free stack over every update since boot.
    Ota = 6,
}

const SLOTS: usize = 7;
#[allow(clippy::declare_interior_mutable_const)]
const UNKNOWN: AtomicU32 = AtomicU32::new(u32::MAX);
static STACK_FREE_MIN: [AtomicU32; SLOTS] = [UNKNOWN; SLOTS];

/// Records the calling task's stack high-water mark (least free stack
/// since it started, bytes) in `slot`.
pub fn record_stack_high_water(slot: StackSlot) {
    // SAFETY: a null handle means the calling task; ESP-IDF counts bytes.
    let free = unsafe { sys::uxTaskGetStackHighWaterMark(core::ptr::null_mut()) };
    match slot {
        // A new thread per update: keep the worst over all of them.
        StackSlot::Ota => STACK_FREE_MIN[slot as usize].fetch_min(free, Ordering::Relaxed),
        _ => STACK_FREE_MIN[slot as usize].swap(free, Ordering::Relaxed),
    };
}

/// The calling task's least free stack so far, in bytes.
pub fn stack_free_now() -> u32 {
    // SAFETY: a null handle means the calling task.
    unsafe { sys::uxTaskGetStackHighWaterMark(core::ptr::null_mut()) }
}

/// Least free stack (bytes) seen per thread: node, validate, register,
/// dns, main, send, ota. `None` until that thread has recorded it.
pub fn stack_free_min() -> [Option<u32>; SLOTS] {
    let mut out = [None; SLOTS];
    for (o, a) in out.iter_mut().zip(STACK_FREE_MIN.iter()) {
        let v = a.load(Ordering::Relaxed);
        *o = (v != u32::MAX).then_some(v);
    }
    out
}

/// A global allocator that serves chosen threads from PSRAM and everyone
/// else as before. ESP-IDF's `malloc` puts anything under
/// `CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL` (16 KiB) in internal RAM first,
/// which is right for the node, Wi-Fi and lwIP but wastes internal RAM on
/// threads whose data is neither time-critical nor touched with the flash
/// cache off (the e-ink display's frames, for one).
///
/// A thread opts in with [`prefer_psram_for_this_thread`]; its allocations
/// then go to PSRAM (falling back to the normal heap if PSRAM is full).
/// Every other thread pays one task-handle comparison per allocation.
/// Install it with `#[global_allocator]` in the crate that registers a
/// thread.
pub struct PsramForChosenThreads;

/// Up to this many threads may opt in.
const PSRAM_THREADS: usize = 2;
static PSRAM_TASKS: [AtomicPtr<core::ffi::c_void>; PSRAM_THREADS] =
    [const { AtomicPtr::new(core::ptr::null_mut()) }; PSRAM_THREADS];

/// From now on, heap allocations made by the calling thread go to PSRAM
/// (with [`PsramForChosenThreads`] installed). Never call it from a thread
/// whose data an interrupt or a flash-cache-off path reads. Returns false
/// if no slot is left.
pub fn prefer_psram_for_this_thread() -> bool {
    // SAFETY: plain query of the calling task's handle.
    let me = unsafe { sys::xTaskGetCurrentTaskHandle() }.cast::<core::ffi::c_void>();
    PSRAM_TASKS.iter().any(|slot| {
        slot.compare_exchange(
            core::ptr::null_mut(),
            me,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_ok()
    })
}

fn wants_psram() -> bool {
    // SAFETY: plain query of the calling task's handle.
    let me = unsafe { sys::xTaskGetCurrentTaskHandle() }.cast::<core::ffi::c_void>();
    PSRAM_TASKS
        .iter()
        .any(|slot| slot.load(Ordering::Relaxed) == me)
}

// SAFETY: every pointer returned is either from `System` or from
// `heap_caps_*` with at least the requested size and alignment; ESP-IDF's
// `free` (which `System::dealloc` calls) releases both, aligned ones
// included (ESP-IDF v5).
unsafe impl GlobalAlloc for PsramForChosenThreads {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if wants_psram() {
            let caps = sys::MALLOC_CAP_SPIRAM | sys::MALLOC_CAP_8BIT;
            // SAFETY: size and alignment come from a valid Layout.
            let p = unsafe {
                if layout.align() <= 4 {
                    sys::heap_caps_malloc(layout.size(), caps)
                } else {
                    sys::heap_caps_aligned_alloc(layout.align(), layout.size(), caps)
                }
            };
            if !p.is_null() {
                return p.cast();
            }
        }
        // SAFETY: forwarded unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `alloc` above; `free` takes either kind.
        unsafe { System.dealloc(ptr, layout) }
    }
}
