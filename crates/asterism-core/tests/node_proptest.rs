//! Property test: arbitrary datagrams from arbitrary addresses into
//! `Node::handle_datagram` and `Node::tick` never panic and keep state
//! bounded.

use asterism_core::bridge::MAX_LEGS;
use asterism_core::call::RETRANSMIT_QUEUE_CAP;
use asterism_core::frame::{FrameType, IaxSubclass};
use asterism_core::ie::Ie;
use asterism_core::token::{self, TokenKey};
use asterism_core::{format, ie};
use asterism_core::{
    Auth, AuthDecision, DenyAll, Frame, FrameKind, FullFrame, InboundCall, LegKind, LegRole,
    MiniFrame, Node, NodeConfig, Secret, Transmit,
};
use core::net::{IpAddr, Ipv4Addr, SocketAddr};
use proptest::prelude::*;

const KEY: TokenKey = TokenKey::new([9; 32]);

/// Test-only policy that alternates between accepting and challenging.
struct Mixed;
impl Auth for Mixed {
    fn decide(&self, call: &InboundCall<'_>) -> AuthDecision {
        if call.username.len() % 2 == 0 {
            AuthDecision::Accept {
                role: LegRole::Transceive,
                kind: LegKind::Client,
            }
        } else {
            AuthDecision::Md5 {
                secret: Secret::new(b"example".to_vec()),
                role: LegRole::MonitorOnly,
                kind: LegKind::Client,
                then_external: call.username.len() == 3,
            }
        }
    }
}

#[derive(Default)]
struct Rec {
    calls: Vec<(SocketAddr, u16, u16)>,
    sent: usize,
}
impl Transmit for Rec {
    fn send(&mut self, to: SocketAddr, d: &[u8]) {
        self.sent += 1;
        if let Ok(Frame::Full(f)) = Frame::parse(d) {
            if f.src_call != 0 && !self.calls.contains(&(to, f.src_call, f.dst_call)) {
                self.calls.push((to, f.src_call, f.dst_call));
                if self.calls.len() > 64 {
                    self.calls.remove(0);
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
enum Op {
    Raw(u8, Vec<u8>),
    New {
        peer: u8,
        src: u16,
        user_len: u8,
        token: u8,
    },
    ToCall {
        pick: u8,
        ft: u8,
        sub: u8,
        oseq: u8,
        iseq: u8,
        ts: u32,
        payload: Vec<u8>,
    },
    Mini {
        pick: u8,
        ts: u16,
        len: u8,
    },
    Advance(u16),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (any::<u8>(), proptest::collection::vec(any::<u8>(), 0..200))
            .prop_map(|(p, d)| Op::Raw(p, d)),
        (any::<u8>(), 1u16..20, 0u8..6, 0u8..4).prop_map(|(peer, src, user_len, token)| {
            Op::New {
                peer,
                src,
                user_len,
                token,
            }
        }),
        (
            any::<u8>(),
            prop_oneof![
                Just(6u8),
                Just(4),
                Just(2),
                Just(1),
                Just(7),
                Just(0x0c),
                any::<u8>()
            ],
            prop_oneof![0u8..0x2a, Just(0x82), any::<u8>()],
            any::<u8>(),
            any::<u8>(),
            any::<u32>(),
            proptest::collection::vec(any::<u8>(), 0..170),
        )
            .prop_map(|(pick, ft, sub, oseq, iseq, ts, payload)| Op::ToCall {
                pick,
                ft,
                sub,
                oseq,
                iseq,
                ts,
                payload,
            }),
        (any::<u8>(), any::<u16>(), any::<u8>()).prop_map(|(pick, ts, len)| Op::Mini {
            pick,
            ts,
            len
        }),
        (0u16..3000).prop_map(Op::Advance),
    ]
}

fn peer_addr(p: u8) -> SocketAddr {
    // 12 IPs, 2 ports each: enough collisions to exercise limits.
    SocketAddr::new(
        IpAddr::V4(Ipv4Addr::new(203, 0, 113, p % 12)),
        4569 + u16::from(p % 2),
    )
}

fn run<A: Auth>(node: &mut Node<A>, ops: &[Op], deny: bool) -> Result<(), TestCaseError> {
    let mut now = 50_000u64;
    let mut rec = Rec::default();
    let cfg = node.config().clone();
    for op in ops {
        match op {
            Op::Raw(p, d) => node.handle_datagram(now, peer_addr(*p), d, &mut rec),
            Op::New {
                peer,
                src,
                user_len,
                token,
            } => {
                let from = peer_addr(*peer);
                let t = token::issue(&KEY, from, now / 1000);
                let tok: Option<&[u8]> = match token {
                    0 => None,
                    1 => Some(&[]),
                    2 => Some(b"bogus"),
                    _ => Some(t.as_bytes()),
                };
                let user = &"abcde"[..usize::from(*user_len).min(5)];
                let mut ies = vec![Ie::Username(user), Ie::Capability(format::ULAW)];
                if let Some(t) = tok {
                    ies.push(Ie::CallToken(t));
                }
                let payload = ie::encode_to_vec(&ies).unwrap();
                let f = FullFrame {
                    src_call: *src,
                    dst_call: 0,
                    retransmit: false,
                    timestamp: 0,
                    oseqno: 0,
                    iseqno: 0,
                    kind: FrameKind::Iax(IaxSubclass::New),
                    payload: &payload,
                };
                let d = Frame::Full(f).to_vec().unwrap();
                node.handle_datagram(now, from, &d, &mut rec);
            }
            Op::ToCall {
                pick,
                ft,
                sub,
                oseq,
                iseq,
                ts,
                payload,
            } => {
                let Some(&(to, ours, theirs)) =
                    rec.calls.get(usize::from(*pick) % rec.calls.len().max(1))
                else {
                    continue;
                };
                let kind = FrameKind::from_parts(
                    FrameType::from_u8(*ft),
                    asterism_core::frame::decode_subclass(*sub).unwrap_or(0),
                );
                let f = FullFrame {
                    src_call: theirs,
                    dst_call: ours,
                    retransmit: false,
                    timestamp: *ts,
                    oseqno: *oseq,
                    iseqno: *iseq,
                    kind,
                    payload,
                };
                if let Ok(d) = Frame::Full(f).to_vec() {
                    node.handle_datagram(now, to, &d, &mut rec);
                }
            }
            Op::Mini { pick, ts, len } => {
                let Some(&(to, _, theirs)) =
                    rec.calls.get(usize::from(*pick) % rec.calls.len().max(1))
                else {
                    continue;
                };
                if theirs == 0 {
                    continue;
                }
                let payload = vec![0xff; usize::from(*len)];
                let m = MiniFrame {
                    src_call: theirs,
                    timestamp: *ts,
                    payload: &payload,
                };
                let d = Frame::Mini(m).to_vec().unwrap();
                node.handle_datagram(now, to, &d, &mut rec);
            }
            Op::Advance(ms) => {
                now += u64::from(*ms);
                node.tick(now, &mut rec);
            }
        }
        let s = node.snapshot();
        prop_assert!(
            s.calls <= cfg.max_legs + cfg.max_pending,
            "calls {}",
            s.calls
        );
        prop_assert!(s.legs.len() <= MAX_LEGS);
        prop_assert!(s.max_retransmit_queue <= RETRANSMIT_QUEUE_CAP);
        prop_assert!(s.queued_events <= cfg.event_queue_cap);
        if deny {
            prop_assert_eq!(s.calls, 0);
        }
    }
    // Drain events; everything eventually times out.
    while node.poll_event().is_some() {}
    for _ in 0..4000 {
        now += 20;
        node.tick(now, &mut rec);
    }
    prop_assert_eq!(node.snapshot().calls, 0);
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn node_never_panics_and_stays_bounded(ops in proptest::collection::vec(op(), 0..300)) {
        let cfg = NodeConfig { max_legs: 3, max_pending: 4, event_queue_cap: 16, ..NodeConfig::default() };
        let mut node = Node::new(cfg, Mixed, KEY, 1);
        run(&mut node, &ops, false)?;
    }

    #[test]
    fn deny_all_never_admits(ops in proptest::collection::vec(op(), 0..200)) {
        let mut node = Node::new(NodeConfig::default(), DenyAll, KEY, 2);
        run(&mut node, &ops, true)?;
    }
}
