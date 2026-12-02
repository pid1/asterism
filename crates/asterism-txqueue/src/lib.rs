//! # asterism-txqueue: outgoing datagrams off the real-time thread
//!
//! A bounded, lock-free, single-producer single-consumer queue of
//! datagrams (destination address plus bytes) in one fixed byte ring. The
//! node thread pushes what the core sends; a sender thread pops and calls
//! the socket. Pushing never blocks, never allocates and never waits for
//! the consumer: when the ring is full the datagram is refused and the
//! caller counts it.
//!
//! One queue for every destination keeps each peer's datagrams in the order
//! the core sent them (and every peer's relative to every other's).
//!
//! ## Layout
//!
//! Each record is a [`HEADER`]-byte header (length, address family, port,
//! IP address, IPv6 flow info and scope) followed by the datagram, padded
//! to a multiple of 8 bytes. A record never wraps: when it does not fit
//! before the end of the ring, the producer writes a skip marker there and
//! puts the record at the start. The capacity is a power of two so the
//! wrapping 32- or 64-bit positions stay consistent.
//!
//! ## Memory
//!
//! The ring is the caller's (any `Box<[u8]>`, PSRAM on the ESP32), plus
//! two positions; nothing else is allocated after [`channel`].

#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec;
use core::cell::UnsafeCell;
use core::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6};
use core::sync::atomic::{AtomicUsize, Ordering};

use asterism_core::Transmit;

/// Bytes of header before each datagram.
pub const HEADER: usize = 32;
/// Records start on multiples of this.
const ALIGN: usize = 8;
/// Length value of a skip marker: the rest of the ring up to its end is
/// unused and the next record starts at offset 0.
const SKIP: u16 = u16::MAX;
/// Smallest ring accepted.
pub const MIN_CAPACITY: usize = 256;

/// Why a datagram was not queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Not enough free space now (the sender is behind).
    Full,
    /// Larger than half the ring: it could never be queued.
    TooBig,
}

/// Bytes a record of `len` datagram bytes takes.
pub const fn record_len(len: usize) -> usize {
    (HEADER + len).div_ceil(ALIGN) * ALIGN
}

struct Ring {
    buf: Box<[UnsafeCell<u8>]>,
    /// Bytes consumed (wrapping); written by the consumer only.
    head: AtomicUsize,
    /// Bytes produced (wrapping); written by the producer only.
    tail: AtomicUsize,
}

// SAFETY: the producer only writes bytes in the free region (from `tail`
// up to `head + capacity`) and publishes them with a Release store of
// `tail`; the consumer only reads bytes in the filled region (from `head`
// up to the `tail` it loaded with Acquire) and frees them with a Release
// store of `head`, which the producer loads with Acquire before reusing
// them. The two regions never overlap, and there is exactly one producer
// and one consumer (neither handle is `Clone`).
unsafe impl Sync for Ring {}
// SAFETY: as above; the ring owns its bytes.
unsafe impl Send for Ring {}

impl Ring {
    fn cap(&self) -> usize {
        self.buf.len()
    }

    fn base(&self) -> *mut u8 {
        UnsafeCell::raw_get(self.buf.as_ptr())
    }

    /// # Safety
    /// `at..at + bytes.len()` is inside the ring and in the caller's region.
    unsafe fn write(&self, at: usize, bytes: &[u8]) {
        debug_assert!(at + bytes.len() <= self.cap());
        // SAFETY: in bounds (checked by the caller) and not aliased (the
        // caller's region).
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), self.base().add(at), bytes.len()) }
    }

    /// # Safety
    /// `at..at + len` is inside the ring and in the caller's region, and
    /// stays there while the slice lives.
    unsafe fn read(&self, at: usize, len: usize) -> &[u8] {
        debug_assert!(at + len <= self.cap());
        // SAFETY: in bounds and not written while the slice lives.
        unsafe { core::slice::from_raw_parts(self.base().add(at), len) }
    }
}

/// The pushing end (the real-time thread).
pub struct Producer {
    ring: Arc<Ring>,
    tail: usize,
    max_used: usize,
}

/// The popping end (the sender thread).
pub struct Consumer {
    ring: Arc<Ring>,
    head: usize,
}

/// A queue over `storage`, whose length must be a power of two of at least
/// [`MIN_CAPACITY`] bytes (its contents are ignored).
///
/// # Panics
/// If the length is not such a power of two.
pub fn channel(storage: Box<[u8]>) -> (Producer, Consumer) {
    let cap = storage.len();
    assert!(
        cap >= MIN_CAPACITY && cap.is_power_of_two(),
        "ring capacity must be a power of two of at least {MIN_CAPACITY} bytes"
    );
    let raw = Box::into_raw(storage) as *mut [UnsafeCell<u8>];
    // SAFETY: `UnsafeCell<u8>` has the same layout as `u8`
    // (`repr(transparent)`), so the allocation is the same.
    let buf = unsafe { Box::from_raw(raw) };
    let ring = Arc::new(Ring {
        buf,
        head: AtomicUsize::new(0),
        tail: AtomicUsize::new(0),
    });
    (
        Producer {
            ring: ring.clone(),
            tail: 0,
            max_used: 0,
        },
        Consumer { ring, head: 0 },
    )
}

/// A queue over a fresh heap ring of `capacity` bytes (see [`channel`]).
pub fn with_capacity(capacity: usize) -> (Producer, Consumer) {
    channel(vec![0u8; capacity].into_boxed_slice())
}

fn encode_header(to: SocketAddr, len: u16) -> [u8; HEADER] {
    let mut h = [0u8; HEADER];
    h[0..2].copy_from_slice(&len.to_le_bytes());
    h[4..6].copy_from_slice(&to.port().to_le_bytes());
    match to {
        SocketAddr::V4(a) => {
            h[2] = 4;
            h[6..10].copy_from_slice(&a.ip().octets());
        }
        SocketAddr::V6(a) => {
            h[2] = 6;
            h[6..22].copy_from_slice(&a.ip().octets());
            h[22..26].copy_from_slice(&a.flowinfo().to_le_bytes());
            h[26..30].copy_from_slice(&a.scope_id().to_le_bytes());
        }
    }
    h
}

fn decode_header(h: &[u8]) -> (SocketAddr, usize) {
    let len = usize::from(u16::from_le_bytes([h[0], h[1]]));
    let port = u16::from_le_bytes([h[4], h[5]]);
    let addr = if h[2] == 6 {
        let mut ip = [0u8; 16];
        ip.copy_from_slice(&h[6..22]);
        let flow = u32::from_le_bytes([h[22], h[23], h[24], h[25]]);
        let scope = u32::from_le_bytes([h[26], h[27], h[28], h[29]]);
        SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::from(ip), port, flow, scope))
    } else {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(h[6], h[7], h[8], h[9])), port)
    };
    (addr, len)
}

impl Producer {
    /// Queues `datagram` for `to`. Never blocks or allocates.
    pub fn push(&mut self, to: SocketAddr, datagram: &[u8]) -> Result<(), Refused> {
        let ring = &*self.ring;
        let cap = ring.cap();
        let need = record_len(datagram.len());
        if datagram.len() >= usize::from(SKIP) || need > cap / 2 {
            return Err(Refused::TooBig);
        }
        let head = ring.head.load(Ordering::Acquire);
        let used = self.tail.wrapping_sub(head);
        let pos = self.tail & (cap - 1);
        let contig = cap - pos;
        let skip = if contig < need { contig } else { 0 };
        if used + skip + need > cap {
            return Err(Refused::Full);
        }
        // SAFETY: everything written below lies in the free region (checked
        // just above against the consumer's published `head`), inside the
        // ring (`pos + 2 <= cap` as positions are multiples of 8, and the
        // record fits before the end once skipped).
        unsafe {
            if skip > 0 {
                ring.write(pos, &SKIP.to_le_bytes());
            }
            let at = (pos + skip) & (cap - 1);
            ring.write(at, &encode_header(to, datagram.len() as u16));
            ring.write(at + HEADER, datagram);
        }
        self.tail = self.tail.wrapping_add(skip + need);
        ring.tail.store(self.tail, Ordering::Release);
        self.max_used = self.max_used.max(used + skip + need);
        Ok(())
    }

    /// Most bytes ever in use (records, padding and skipped tails).
    pub fn max_used(&self) -> usize {
        self.max_used
    }

    /// The ring's size in bytes.
    pub fn capacity(&self) -> usize {
        self.ring.cap()
    }
}

impl Consumer {
    /// Takes the oldest datagram, if any, and hands it to `f` (which may
    /// block, e.g. on the socket) before freeing its space.
    pub fn pop<R>(&mut self, f: impl FnOnce(SocketAddr, &[u8]) -> R) -> Option<R> {
        let ring = &*self.ring;
        let cap = ring.cap();
        let tail = ring.tail.load(Ordering::Acquire);
        if self.head == tail {
            return None;
        }
        let mut pos = self.head & (cap - 1);
        // SAFETY: the filled region starts at `head` and holds at least one
        // record (head != tail); a skip marker is always followed by a
        // record published with the same `tail` store.
        let r = unsafe {
            let first = ring.read(pos, 2);
            if u16::from_le_bytes([first[0], first[1]]) == SKIP {
                self.head = self.head.wrapping_add(cap - pos);
                pos = 0;
            }
            let (to, len) = decode_header(ring.read(pos, HEADER));
            let r = f(to, ring.read(pos + HEADER, len));
            self.head = self.head.wrapping_add(record_len(len));
            r
        };
        ring.head.store(self.head, Ordering::Release);
        Some(r)
    }

    /// True if nothing is queued now.
    pub fn is_empty(&self) -> bool {
        self.ring.tail.load(Ordering::Acquire) == self.head
    }
}

/// A [`Transmit`] that queues every datagram and counts refusals: the core
/// sends through it on the real-time thread, and nothing reaches a socket
/// until the [`Consumer`] is drained.
pub struct QueueTransmit<'a> {
    /// The queue.
    pub producer: &'a mut Producer,
    /// Datagrams refused (full or too big).
    pub refused: &'a mut u64,
}

impl Transmit for QueueTransmit<'_> {
    fn send(&mut self, to: SocketAddr, datagram: &[u8]) {
        if self.producer.push(to, datagram).is_err() {
            *self.refused += 1;
        }
    }
}
