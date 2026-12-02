//! Host measurement of what the node core does on the paths that made
//! audio ticks late on the board: a client coming up (NEW to ACCEPT, link
//! lists to every leg) and ordinary frames. Counts datagrams sent, heap
//! allocations and time per operation, with the core sending into the
//! queue (as on the board) so no socket time is included.
//!
//! `cargo run --release -p asterism-txqueue --example core_cost`
//!
//! Host times are far below the board's; the allocation counts are the
//! same on both and are what to compare between versions.

use std::alloc::{GlobalAlloc, Layout, System};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use asterism_core::frame::{FullFrame, IaxSubclass, MiniFrame};
use asterism_core::ie::{self, Ie};
use asterism_core::node::NodeConfig;
use asterism_core::token::{self, TokenKey};
use asterism_core::{
    format, Auth, AuthDecision, Frame, FrameKind, InboundCall, LegKind, LegRole, Node,
};
use asterism_txqueue::{with_capacity, Consumer, QueueTransmit};

struct Counting;

static ALLOCS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

// SAFETY: forwards to the system allocator; only counts.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(l.size() as u64, Ordering::Relaxed);
        // SAFETY: forwarded unchanged.
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        // SAFETY: forwarded unchanged.
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(n as u64, Ordering::Relaxed);
        // SAFETY: forwarded unchanged.
        unsafe { System.realloc(p, l, n) }
    }
}

#[global_allocator]
static A: Counting = Counting;

/// Example only: accepts every caller as a client.
struct AcceptClients;

impl Auth for AcceptClients {
    fn decide(&self, _: &InboundCall<'_>) -> AuthDecision {
        AuthDecision::Accept {
            role: LegRole::Transceive,
            kind: LegKind::Client,
        }
    }
}

const KEY: [u8; 32] = [7; 32];

fn peer(i: u8) -> SocketAddr {
    SocketAddr::from((Ipv4Addr::new(192, 0, 2, i), 4569))
}

fn full(src: u16, dst: u16, ts: u32, oseq: u8, iseq: u8, kind: FrameKind, p: &[u8]) -> Vec<u8> {
    Frame::Full(FullFrame {
        src_call: src,
        dst_call: dst,
        retransmit: false,
        timestamp: ts,
        oseqno: oseq,
        iseqno: iseq,
        kind,
        payload: p,
    })
    .to_vec()
    .unwrap()
}

fn new_frame(src: u16, tok: &[u8]) -> Vec<u8> {
    let ies = ie::encode_to_vec(&[
        Ie::Version(2),
        Ie::CalledNumber("123456"),
        Ie::Username("example-client"),
        Ie::CallingName("EXAMPLE"),
        Ie::Capability(format::ULAW),
        Ie::Format(format::ULAW),
        Ie::CallToken(tok),
    ])
    .unwrap();
    full(src, 0, 3, 0, 0, FrameKind::Iax(IaxSubclass::New), &ies)
}

struct Meter {
    n: u64,
    allocs: u64,
    bytes: u64,
    sent: u64,
    nanos: u128,
}

impl Meter {
    fn new() -> Self {
        Meter {
            n: 0,
            allocs: 0,
            bytes: 0,
            sent: 0,
            nanos: 0,
        }
    }
    fn run(&mut self, c: &mut Consumer, f: impl FnOnce()) {
        let (a0, b0) = (
            ALLOCS.load(Ordering::Relaxed),
            BYTES.load(Ordering::Relaxed),
        );
        let t = Instant::now();
        f();
        self.nanos += t.elapsed().as_nanos();
        self.allocs += ALLOCS.load(Ordering::Relaxed) - a0;
        self.bytes += BYTES.load(Ordering::Relaxed) - b0;
        while c.pop(|_, _| ()).is_some() {
            self.sent += 1;
        }
        self.n += 1;
    }
    fn print(&self, what: &str) {
        let n = self.n.max(1);
        println!(
            "{what:<44} {:>6.1} datagrams {:>7.1} allocations {:>8.0} bytes {:>8.2} us",
            self.sent as f64 / n as f64,
            self.allocs as f64 / n as f64,
            self.bytes as f64 / n as f64,
            self.nanos as f64 / n as f64 / 1000.0
        );
    }
}

fn main() {
    const ROUNDS: u32 = 200;
    let (mut p, mut c) = with_capacity(65536);
    let mut refused = 0u64;
    let mut legup = [Meter::new(), Meter::new(), Meter::new()];
    let mut ping = Meter::new();
    let mut voice = Meter::new();
    let mut tick = Meter::new();
    let mut snap = Meter::new();
    for _ in 0..ROUNDS {
        let mut n = Node::new(
            NodeConfig {
                node_number: "123456".into(),
                ..NodeConfig::default()
            },
            AcceptClients,
            TokenKey::new(KEY),
            1,
        );
        let mut calls = Vec::new();
        // Clients 1..=3 come up; each leg-up re-sends link lists to all.
        for (k, m) in legup.iter_mut().enumerate() {
            let i = k as u8 + 1;
            let tok = token::issue(&TokenKey::new(KEY), peer(i), 1);
            let d = new_frame(10 + u16::from(i), tok.as_bytes());
            let mut q = QueueTransmit {
                producer: &mut p,
                refused: &mut refused,
            };
            m.run(&mut c, || {
                n.handle_datagram(1_000, peer(i), &d, &mut q);
            });
            let local = n.snapshot().legs.last().unwrap().leg.0;
            calls.push((i, 10 + u16::from(i), local));
        }
        // An ordinary full frame needing an ACK and a reply: PING.
        let (i, src, dst) = calls[0];
        let d = full(
            src,
            dst,
            2_000,
            1,
            4,
            FrameKind::Iax(IaxSubclass::Ping),
            &[],
        );
        {
            let mut q = QueueTransmit {
                producer: &mut p,
                refused: &mut refused,
            };
            ping.run(&mut c, || n.handle_datagram(2_000, peer(i), &d, &mut q));
        }
        // Audio: a full voice frame, then mini frames, with ticks between.
        let pcm = [0xffu8; 160];
        let d = full(src, dst, 2_020, 2, 4, FrameKind::Voice(format::ULAW), &pcm);
        let mut q = QueueTransmit {
            producer: &mut p,
            refused: &mut refused,
        };
        snap.run(&mut c, || {
            std::hint::black_box(n.snapshot());
        });
        n.handle_datagram(2_020, peer(i), &d, &mut q);
        for k in 0..50u32 {
            let ts = 2_040 + k * 20;
            let m = Frame::Mini(MiniFrame {
                src_call: src,
                timestamp: ts as u16,
                payload: &pcm,
            })
            .to_vec()
            .unwrap();
            voice.run(&mut c, || {
                n.handle_datagram(u64::from(ts), peer(i), &m, &mut q)
            });
            tick.run(&mut c, || n.tick(u64::from(ts), &mut q));
        }
    }
    println!("core cost per operation on the host ({ROUNDS} rounds; sends queued, not timed):");
    for (k, m) in legup.iter().enumerate() {
        m.print(&format!("client {} up (NEW with token to ACCEPT)", k + 1));
    }
    ping.print("PING (ACK and PONG)");
    voice.print("mini voice frame in");
    tick.print("tick, 3 legs, one talking");
    snap.print("status snapshot, 3 legs (board: once a second)");
    assert_eq!(refused, 0);
}
