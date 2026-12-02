//! The UDP sender: takes `send_to` off the node thread.
//!
//! On the board a `send_to` costs about 1 ms (it goes through lwIP's tcpip
//! task and waits for it), so a leg coming up, with five to seven
//! datagrams back to back, made audio ticks several milliseconds late, and
//! an 8-leg audio fan-out would cost several milliseconds of every 20 ms
//! tick. The node thread now only copies each datagram into one bounded
//! byte ring ([`asterism_txqueue`], in PSRAM) and wakes this thread once
//! per batch with a FreeRTOS task notification; it never blocks and never
//! allocates for it. A full ring refuses the datagram, which is counted
//! (`tx queue dropped` on the status line): audio frames are simply lost
//! and full frames are retransmitted by the core.
//!
//! One ring for every peer keeps the core's send order. The thread runs on
//! core 0 below the node thread and lwIP and above the HTTP server, DNS,
//! HTTPS and display threads.

use std::net::UdpSocket;
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::Arc;

use asterism_txqueue::{channel, Consumer, Producer, Refused};
use esp_idf_svc::hal::cpu::Core;
use esp_idf_svc::hal::delay::TickType;
use esp_idf_svc::hal::task::notification::{Notification, Notifier};

use crate::node::LogMsg;
use crate::setup_trace::SetupTrace;
use crate::sys::{self, spawn, StackIn, ThreadSpec};

/// Ring size in bytes: 8 KiB, in PSRAM. A 20 ms audio frame takes a
/// 208-byte record, so this holds about five ticks of an 8-leg fan-out
/// (40 frames) plus a leg-up burst; the largest datagram the core sends
/// (a link list naming 7 clients with long callsigns, under 2 KiB) fits.
pub const RING_BYTES: usize = 8 * 1024;
/// FreeRTOS priority: below the node thread (20) and lwIP (18), above the
/// HTTP server (5), DNS and HTTPS (4 and 5) and the display.
pub const PRIORITY: u8 = 12;
/// Stack, in PSRAM: the thread only calls `send_to` and formats the
/// occasional call-setup trace line.
const STACK: usize = 6 * 1024;
/// Wake up at least this often to record the stack high-water mark.
const IDLE_WAKE_MS: u64 = 1_000;

/// Counters kept by the sender thread.
#[derive(Debug, Default)]
pub struct SenderStats {
    /// Datagrams sent.
    pub sent: AtomicU32,
    /// `send_to` errors.
    pub errors: AtomicU32,
}

/// The node thread's end.
pub struct Sender {
    producer: Producer,
    notifier: Arc<Notifier>,
    pending: bool,
    /// Datagrams refused because the ring was full (or one was too big).
    pub dropped: u64,
    /// The sender thread's counters.
    pub stats: Arc<SenderStats>,
}

impl Sender {
    /// Queues one datagram. Never blocks.
    pub fn push(&mut self, to: std::net::SocketAddr, datagram: &[u8]) {
        match self.producer.push(to, datagram) {
            Ok(()) => self.pending = true,
            Err(Refused::Full | Refused::TooBig) => self.dropped += 1,
        }
    }

    /// Wakes the sender thread if anything was queued since the last call.
    /// Call it once after each core call (a batch).
    pub fn flush(&mut self) {
        if std::mem::take(&mut self.pending) {
            // SAFETY: the notifier belongs to the sender thread's task,
            // which never returns (its loop is endless), so the handle
            // stays valid. Notifying never blocks.
            unsafe {
                self.notifier.notify(NonZeroU32::MIN);
            }
        }
    }

    /// Most bytes ever queued at once.
    pub fn max_used(&self) -> usize {
        self.producer.max_used()
    }

    /// The ring's size.
    pub fn capacity(&self) -> usize {
        self.producer.capacity()
    }
}

/// The ring: PSRAM if it can be had, otherwise the normal heap.
fn ring_storage() -> Box<[u8]> {
    sys::psram_bytes(RING_BYTES).unwrap_or_else(|| {
        log::warn!("sender: no PSRAM for the {RING_BYTES}-byte send ring; using internal RAM");
        vec![0u8; RING_BYTES].into_boxed_slice()
    })
}

/// Starts the sender thread on core 0 with its own handle on `socket`.
/// `log` takes the call-setup trace lines of sent frames.
pub fn spawn_thread(socket: Arc<UdpSocket>, log: SyncSender<LogMsg>) -> anyhow::Result<Sender> {
    let (producer, consumer) = channel(ring_storage());
    let stats = Arc::new(SenderStats::default());
    let thread_stats = stats.clone();
    let (ready_tx, ready_rx) = sync_channel::<Arc<Notifier>>(1);
    spawn(
        ThreadSpec {
            name: c"udp-send",
            core: Core::Core0,
            priority: PRIORITY,
            stack: STACK,
            stack_in: StackIn::Psram,
        },
        move || {
            let notification = Notification::new();
            if ready_tx.send(notification.notifier()).is_err() {
                return;
            }
            run(&socket, consumer, &notification, &thread_stats, &log);
        },
    )?;
    let notifier = ready_rx.recv()?;
    Ok(Sender {
        producer,
        notifier,
        pending: false,
        dropped: 0,
        stats,
    })
}

fn run(
    socket: &UdpSocket,
    mut queue: Consumer,
    notification: &Notification,
    stats: &SenderStats,
    log: &SyncSender<LogMsg>,
) -> ! {
    let mut trace = SetupTrace::default();
    let idle = TickType::new_millis(IDLE_WAKE_MS).ticks();
    loop {
        // Notifications latch: one that arrives while the ring is being
        // drained wakes the next wait at once, so none is lost.
        notification.wait(idle);
        while queue
            .pop(|to, datagram| {
                trace.note(sys::now_ms(), "tx", to, datagram);
                match socket.send_to(datagram, to) {
                    Ok(_) => stats.sent.fetch_add(1, Ordering::Relaxed),
                    Err(_) => stats.errors.fetch_add(1, Ordering::Relaxed),
                };
            })
            .is_some()
        {}
        for line in trace.take() {
            let _ = log.try_send(LogMsg::Setup(Box::new(line)));
        }
        sys::record_stack_high_water(sys::StackSlot::Send);
    }
}
