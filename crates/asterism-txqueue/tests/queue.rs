//! Queue behaviour on the host: order, contents, wrap-around, refusals,
//! a two-thread stress run, and the node core sending through it.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use asterism_core::frame::{FullFrame, IaxSubclass};
use asterism_core::ie::{self, Ie};
use asterism_core::node::NodeConfig;
use asterism_core::token::{self, TokenKey};
use asterism_core::{
    format, Auth, AuthDecision, Frame, FrameKind, InboundCall, LegKind, LegRole, Node, Transmit,
};
use asterism_txqueue::{record_len, with_capacity, QueueTransmit, Refused, HEADER};

fn v4(last: u8, port: u16) -> SocketAddr {
    SocketAddr::from((Ipv4Addr::new(192, 0, 2, last), port))
}

fn payload(seq: u32, len: usize) -> Vec<u8> {
    let mut v = vec![(seq & 0xff) as u8; len.max(4)];
    v[..4].copy_from_slice(&seq.to_le_bytes());
    v.truncate(len.max(4));
    v
}

fn drain(c: &mut asterism_txqueue::Consumer) -> Vec<(SocketAddr, Vec<u8>)> {
    let mut out = Vec::new();
    while let Some(d) = c.pop(|to, d| (to, d.to_vec())) {
        out.push(d);
    }
    out
}

#[test]
fn keeps_order_and_contents() {
    let (mut p, mut c) = with_capacity(4096);
    let six = SocketAddr::V6(SocketAddrV6::new(
        Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1),
        4569,
        7,
        3,
    ));
    let sent = vec![
        (v4(1, 4569), payload(1, 172)),
        (six, payload(2, 100)),
        (v4(2, 4570), payload(3, 4)),
        (v4(1, 4569), payload(4, 1)),
        (v4(1, 4569), Vec::new()),
    ];
    for (to, d) in &sent {
        p.push(*to, d).unwrap();
    }
    assert_eq!(drain(&mut c), sent);
    assert!(c.is_empty());
    assert_eq!(c.pop(|_, _| ()), None);
}

#[test]
fn wraps_around_many_times() {
    let (mut p, mut c) = with_capacity(1024);
    let mut seq = 0u32;
    let mut expect = 0u32;
    // Sizes chosen so records straddle the end of the ring at many offsets.
    for round in 0..20_000usize {
        let n = 1 + round % 3;
        for _ in 0..n {
            let len = 4 + (seq as usize * 37) % 300;
            if p.push(v4(1, 4569), &payload(seq, len)).is_ok() {
                seq += 1;
            } else {
                break;
            }
        }
        for _ in 0..(round % 4) {
            match c.pop(|to, d| (to, d.to_vec())) {
                Some((to, d)) => {
                    assert_eq!(to, v4(1, 4569));
                    let len = 4 + (expect as usize * 37) % 300;
                    assert_eq!(d, payload(expect, len), "record {expect}");
                    expect += 1;
                }
                None => break,
            }
        }
    }
    for (_, d) in drain(&mut c) {
        assert_eq!(u32::from_le_bytes([d[0], d[1], d[2], d[3]]), expect);
        expect += 1;
    }
    assert_eq!(expect, seq);
    assert!(seq > 10_000);
}

#[test]
fn refuses_when_full_and_when_too_big() {
    let (mut p, mut c) = with_capacity(1024);
    assert_eq!(
        p.push(v4(1, 1), &vec![0; 1024 / 2]),
        Err(Refused::TooBig),
        "a record over half the ring could never fit"
    );
    let per = record_len(172);
    let fits = 1024 / per;
    for i in 0..fits {
        p.push(v4(1, 1), &payload(i as u32, 172)).unwrap();
    }
    assert_eq!(p.push(v4(1, 1), &payload(99, 172)), Err(Refused::Full));
    assert_eq!(p.max_used(), fits * per);
    // Space comes back as the consumer catches up.
    c.pop(|_, _| ()).unwrap();
    p.push(v4(1, 1), &payload(100, 172)).unwrap();
    let got: Vec<u32> = drain(&mut c)
        .iter()
        .map(|(_, d)| u32::from_le_bytes([d[0], d[1], d[2], d[3]]))
        .collect();
    let mut want: Vec<u32> = (1..fits as u32).collect();
    want.push(100);
    assert_eq!(got, want);
    assert_eq!(HEADER % 8, 0);
}

#[test]
fn two_threads_lose_nothing_they_accept() {
    const N: u32 = 200_000;
    let (mut p, mut c) = with_capacity(2048);
    let done = Arc::new(AtomicBool::new(false));
    let d2 = done.clone();
    let consumer = std::thread::spawn(move || {
        let mut got = Vec::new();
        loop {
            match c.pop(|to, d| (to.port(), d.to_vec())) {
                Some((port, d)) => {
                    let seq = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
                    let len = 4 + (seq as usize % 200);
                    assert_eq!(d, payload(seq, len), "record {seq} corrupted");
                    assert_eq!(port, (seq % 1000) as u16);
                    got.push(seq);
                }
                None if d2.load(Ordering::Acquire) && c.is_empty() => break,
                None => std::hint::spin_loop(),
            }
        }
        got
    });
    let mut accepted = Vec::new();
    let mut refused = 0u32;
    for seq in 0..N {
        let len = 4 + (seq as usize % 200);
        match p.push(v4(9, (seq % 1000) as u16), &payload(seq, len)) {
            Ok(()) => accepted.push(seq),
            Err(Refused::Full) => refused += 1,
            Err(Refused::TooBig) => unreachable!(),
        }
    }
    done.store(true, Ordering::Release);
    let got = consumer.join().unwrap();
    assert_eq!(got, accepted, "every accepted record, once, in order");
    assert_eq!(got.len() as u32 + refused, N);
}

/// Records every send.
#[derive(Default)]
struct Direct(Vec<(SocketAddr, Vec<u8>)>);

impl Transmit for Direct {
    fn send(&mut self, to: SocketAddr, d: &[u8]) {
        self.0.push((to, d.to_vec()));
    }
}

fn new_frame(src_call: u16, token: &[u8]) -> Vec<u8> {
    let ies = vec![
        Ie::Version(2),
        Ie::CalledNumber("123456"),
        Ie::Username("example-client"),
        Ie::CallingName("EXAMPLE"),
        Ie::Capability(format::ULAW),
        Ie::Format(format::ULAW),
        Ie::CallToken(token),
    ];
    let payload = ie::encode_to_vec(&ies).unwrap();
    Frame::Full(FullFrame {
        src_call,
        dst_call: 0,
        retransmit: false,
        timestamp: 3,
        oseqno: 0,
        iseqno: 0,
        kind: FrameKind::Iax(IaxSubclass::New),
        payload: &payload,
    })
    .to_vec()
    .unwrap()
}

/// Test only: accepts every caller as a client (never built into firmware).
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

/// A token request, then two clients calling in (ACCEPT, link lists to
/// every leg), then 20 ticks: leg-up bursts.
fn script(out: &mut dyn Transmit) -> Node<AcceptClients> {
    let mut n = Node::new(
        NodeConfig {
            node_number: "123456".into(),
            ..NodeConfig::default()
        },
        AcceptClients,
        TokenKey::new(KEY),
        1,
    );
    n.handle_datagram(1_000, v4(1, 4569), &new_frame(5, &[]), out);
    for (i, peer) in [v4(1, 4569), v4(2, 4569)].into_iter().enumerate() {
        let t = token::issue(&TokenKey::new(KEY), peer, 1);
        let now = 1_000 + i as u64 * 100;
        n.handle_datagram(now, peer, &new_frame(6 + i as u16, t.as_bytes()), out);
    }
    for i in 0..20 {
        n.tick(1_200 + i * 20, out);
    }
    n
}

/// Through the queue nothing reaches the "socket" while the core runs (the
/// only way to it is `Consumer::pop`), and draining gives exactly the
/// datagrams, in the order, that a direct transport saw.
#[test]
fn node_sends_through_the_queue_unchanged() {
    let mut direct = Direct::default();
    let a = script(&mut direct);
    assert_eq!(a.snapshot().legs.len(), 2, "both clients up");
    assert!(direct.0.len() >= 5, "{} datagrams", direct.0.len());

    let (mut p, mut c) = with_capacity(8192);
    let mut refused = 0;
    {
        let mut q = QueueTransmit {
            producer: &mut p,
            refused: &mut refused,
        };
        script(&mut q);
    }
    assert!(!c.is_empty(), "everything still queued");
    assert_eq!(drain(&mut c), direct.0, "same datagrams, same order");
    assert_eq!(refused, 0);
}

#[test]
fn overflow_is_counted_not_blocked() {
    let (mut p, mut c) = with_capacity(1024);
    let mut refused = 0;
    {
        let mut q = QueueTransmit {
            producer: &mut p,
            refused: &mut refused,
        };
        for i in 0..20u32 {
            q.send(v4(1, 4569), &payload(i, 172));
        }
    }
    let kept = drain(&mut c).len() as u64;
    assert!(kept > 0 && refused > 0);
    assert_eq!(kept + refused, 20);
}
