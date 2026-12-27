//! Node tests: call setup driven by hand-built client frames through a
//! recording [`Transmit`].

use super::*;
use crate::call::tests::Rec;
use crate::frame::FULL_HEADER_LEN;
use alloc::string::ToString;
use alloc::vec;
use core::cell::Cell;
use core::net::Ipv4Addr;

const KEY: TokenKey = TokenKey::new([3; 32]);
const T0: u64 = 1_000_000;
const SECRET: &[u8] = b"example-secret-not-real-0123";

fn addr(last: u8, port: u16) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, last)), port)
}

/// Test policy: chosen per test. Test-only; never built into a firmware.
#[derive(Default)]
struct TestAuth {
    // 0 = md5, 1 = accept transceive, 2 = accept monitor, 3 = pending,
    // 4 = md5 then external
    mode: Cell<u8>,
}

impl Auth for TestAuth {
    fn decide(&self, call: &InboundCall<'_>) -> AuthDecision {
        match self.mode.get() {
            0 | 4 => AuthDecision::Md5 {
                secret: Secret::new(SECRET),
                role: LegRole::Transceive,
                kind: LegKind::Client,
                then_external: self.mode.get() == 4,
            },
            1 | 2 => AuthDecision::Accept {
                role: if self.mode.get() == 1 {
                    LegRole::Transceive
                } else {
                    LegRole::MonitorOnly
                },
                kind: if call.username == "radio" {
                    LegKind::Node
                } else {
                    LegKind::Client
                },
            },
            _ => AuthDecision::Pending(AuthTicket(42)),
        }
    }
}

fn node<A: Auth>(auth: A) -> Node<A> {
    let cfg = NodeConfig {
        node_number: "123456".to_string(),
        ..NodeConfig::default()
    };
    Node::new(cfg, auth, KEY, 7)
}

/// A scripted client.
struct Client {
    addr: SocketAddr,
    src: u16,
    dst: u16,
    oseq: u8,
    iseq: u8,
    username: &'static str,
    calling: &'static str,
    name: &'static str,
}

impl Client {
    fn new(addr: SocketAddr, src: u16) -> Self {
        Client {
            addr,
            src,
            dst: 0,
            oseq: 0,
            iseq: 0,
            username: "example-client",
            calling: "",
            name: "",
        }
    }

    fn full(&mut self, kind: FrameKind, ts: u32, payload: &[u8]) -> Vec<u8> {
        let f = FullFrame {
            src_call: self.src,
            dst_call: self.dst,
            retransmit: false,
            timestamp: ts,
            oseqno: self.oseq,
            iseqno: self.iseq,
            kind,
            payload,
        };
        if !is_unsequenced(&kind) {
            self.oseq = self.oseq.wrapping_add(1);
        }
        Frame::Full(f).to_vec().unwrap()
    }

    fn new_frame(&mut self, token: Option<&[u8]>, formats: u32) -> Vec<u8> {
        let mut ies = vec![
            Ie::Version(2),
            Ie::CalledNumber("123456"),
            Ie::Username(self.username),
            Ie::Capability(formats),
            Ie::Format(formats & format::ULAW),
        ];
        if !self.calling.is_empty() {
            ies.push(Ie::CallingNumber(self.calling));
        }
        if !self.name.is_empty() {
            ies.push(Ie::CallingName(self.name));
        }
        if let Some(t) = token {
            ies.push(Ie::CallToken(t));
        }
        let payload = ie::encode_to_vec(&ies).unwrap();
        self.oseq = 0;
        self.iseq = 0;
        self.dst = 0;
        self.full(FrameKind::Iax(IaxSubclass::New), 3, &payload)
    }

    /// Updates iseq/dst from frames the node sent to us and returns them.
    fn take<'r>(&mut self, rec: &'r Rec, from: usize) -> Vec<FullFrame<'r>> {
        let mut v = Vec::new();
        for (to, d) in &rec.0[from..] {
            if *to != self.addr {
                continue;
            }
            if let Ok(Frame::Full(f)) = Frame::parse(d) {
                if f.dst_call != self.src {
                    continue;
                }
                // Stateless replies come from STATELESS_SRC_CALL (never a
                // real call number).
                let stateless = f.src_call == 0 || f.src_call == STATELESS_SRC_CALL;
                if !stateless {
                    self.dst = f.src_call;
                }
                if !is_unsequenced(&f.kind) && f.oseqno == self.iseq && !stateless {
                    self.iseq = self.iseq.wrapping_add(1);
                }
                v.push(f);
            }
        }
        v
    }
}

fn kinds(fs: &[FullFrame<'_>]) -> Vec<FrameKind> {
    fs.iter().map(|f| f.kind).collect()
}

fn iax(s: IaxSubclass) -> FrameKind {
    FrameKind::Iax(s)
}

fn ctl(c: ControlSubclass) -> FrameKind {
    FrameKind::Control(c)
}

/// Runs the token dance and returns the token.
fn get_token<A: Auth>(n: &mut Node<A>, c: &mut Client, rec: &mut Rec, now: u64) -> Vec<u8> {
    let start = rec.0.len();
    let d = c.new_frame(Some(&[]), format::ULAW);
    n.handle_datagram(now, c.addr, &d, rec);
    let fs = c.take(rec, start);
    assert_eq!(kinds(&fs), vec![iax(IaxSubclass::CallToken)]);
    let f = fs[0];
    assert_eq!(
        (f.src_call, f.dst_call, f.timestamp),
        (STATELESS_SRC_CALL, c.src, 0)
    );
    assert_eq!((f.oseqno, f.iseqno), (0, 1));
    let t = ie::find(f.payload, ie::id::CALLTOKEN)
        .unwrap()
        .data
        .to_vec();
    assert_eq!(t.len(), token::TOKEN_LEN);
    // Real clients ACK the CALLTOKEN frame to call 0: ignored statelessly.
    let before = rec.0.len();
    c.dst = 0;
    let ack = c.full(iax(IaxSubclass::Ack), 0, &[]);
    n.handle_datagram(now, c.addr, &ack, rec);
    assert_eq!(rec.0.len(), before);
    t
}

/// Brings a client Up through token and (depending on auth) MD5.
fn connect<A: Auth>(n: &mut Node<A>, c: &mut Client, rec: &mut Rec, now: u64) -> LegId {
    let t = get_token(n, c, rec, now);
    let start = rec.0.len();
    let d = c.new_frame(Some(&t), format::ULAW | format::GSM);
    n.handle_datagram(now, c.addr, &d, rec);
    let fs = c.take(rec, start);
    assert_eq!(fs[0].kind, iax(IaxSubclass::Ack), "NEW is ACKed first");
    if fs.get(1).map(|f| f.kind) == Some(iax(IaxSubclass::AuthReq)) {
        let ch = ie::find(fs[1].payload, ie::id::CHALLENGE)
            .unwrap()
            .data
            .to_vec();
        let r = auth::md5_response(&ch, SECRET);
        let p = ie::encode_to_vec(&[Ie::Md5Result(r.as_str())]).unwrap();
        let start = rec.0.len();
        let d = c.full(iax(IaxSubclass::AuthRep), 10, &p);
        n.handle_datagram(now, c.addr, &d, rec);
        let fs = c.take(rec, start);
        assert_eq!(
            kinds(&fs)[..4],
            [
                iax(IaxSubclass::Ack),
                iax(IaxSubclass::Accept),
                ctl(ControlSubclass::Answer),
                FrameKind::Text(0)
            ]
        );
    } else {
        assert_eq!(
            kinds(&fs)[1..4],
            [
                iax(IaxSubclass::Accept),
                ctl(ControlSubclass::Answer),
                FrameKind::Text(0)
            ]
        );
    }
    LegId(c.dst)
}

fn drain<A: Auth>(n: &mut Node<A>) -> Vec<Event> {
    core::iter::from_fn(|| n.poll_event()).collect()
}

#[test]
fn token_dance_and_md5_success() {
    let mut n = node(TestAuth::default());
    let mut rec = Rec::default();
    let mut c = Client::new(addr(1, 4569), 0x1234);
    let t = get_token(&mut n, &mut c, &mut rec, T0);
    // Nothing allocated by the token reply.
    assert_eq!(n.snapshot().calls, 0);

    let start = rec.0.len();
    let d = c.new_frame(Some(&t), format::ULAW);
    n.handle_datagram(T0 + 500, c.addr, &d, &mut rec);
    let fs = c.take(&rec, start);
    assert_eq!(
        kinds(&fs),
        vec![iax(IaxSubclass::Ack), iax(IaxSubclass::AuthReq)]
    );
    assert_eq!(fs[0].timestamp, 3, "ACK echoes the NEW timestamp");
    let areq = fs[1];
    assert_eq!((areq.oseqno, areq.iseqno), (0, 1));
    let ies: Vec<Ie> = areq.ies().typed().map(|r| r.unwrap()).collect();
    assert_eq!(ies[0], Ie::AuthMethods(ie::auth_method::MD5));
    let Ie::Challenge(ch) = ies[1] else { panic!() };
    let ch = ch.to_string();
    assert_eq!(ch.len(), 9);
    assert!(ch.bytes().all(|b| b.is_ascii_digit()));
    assert_eq!(ies[2], Ie::Username("example-client"));
    assert_eq!(n.snapshot().pending, 1);

    // A retransmitted NEW is a duplicate: re-ACKed, no new call.
    let mut dup = d.clone();
    dup[2] |= 0x80;
    let start = rec.0.len();
    n.handle_datagram(T0 + 600, c.addr, &dup, &mut rec);
    assert_eq!(kinds(&c.take(&rec, start)), vec![iax(IaxSubclass::Ack)]);
    assert_eq!(n.snapshot().calls, 1);

    let r = auth::md5_response(ch.as_bytes(), SECRET);
    let p = ie::encode_to_vec(&[Ie::Md5Result(r.as_str())]).unwrap();
    let start = rec.0.len();
    let d = c.full(iax(IaxSubclass::AuthRep), 20, &p);
    n.handle_datagram(T0 + 700, c.addr, &d, &mut rec);
    let fs = c.take(&rec, start);
    assert_eq!(
        kinds(&fs),
        vec![
            iax(IaxSubclass::Ack),
            iax(IaxSubclass::Accept),
            ctl(ControlSubclass::Answer),
            FrameKind::Text(0),
            FrameKind::Text(0)
        ]
    );
    let acc: Vec<Ie> = fs[1].ies().typed().map(|r| r.unwrap()).collect();
    assert_eq!(
        acc,
        vec![
            Ie::Format(format::ULAW),
            Ie::Format2(u64::from(format::ULAW))
        ]
    );
    assert_eq!((fs[1].oseqno, fs[2].oseqno, fs[3].oseqno), (1, 2, 3));
    assert_eq!(fs[3].payload, b"!NEWKEY1!\0");
    assert_eq!(fs[4].payload, b"L \0");
    let ev = drain(&mut n);
    assert!(matches!(
        &ev[..],
        [Event::LegUp { kind: LegKind::Client, role: LegRole::Transceive, username, .. }]
            if username == "example-client"
    ));
    let s = n.snapshot();
    assert_eq!((s.calls, s.pending, s.legs.len()), (1, 0, 1));
    assert_eq!(s.legs[0].id, "example-client");
}

#[test]
fn token_absent_forged_stale_and_wrong_address() {
    let mut n = node(TestAuth::default());
    let mut rec = Rec::default();
    let mut c = Client::new(addr(1, 4569), 0x10);

    // No CALLTOKEN IE: one stateless REJECT with no IEs.
    let d = c.new_frame(None, format::ULAW);
    n.handle_datagram(T0, c.addr, &d, &mut rec);
    let fs = c.take(&rec, 0);
    assert_eq!(kinds(&fs), vec![iax(IaxSubclass::Reject)]);
    assert!(fs[0].payload.is_empty());
    assert_eq!((fs[0].src_call, fs[0].dst_call), (STATELESS_SRC_CALL, 0x10));

    let mut silent = |n: &mut Node<TestAuth>, c: &mut Client, tok: &[u8], now: u64| {
        let before = rec.0.len();
        let d = c.new_frame(Some(tok), format::ULAW);
        n.handle_datagram(now, c.addr, &d, &mut rec);
        assert_eq!(rec.0.len(), before, "no reply");
        assert_eq!(n.snapshot().calls, 0);
    };
    // Forged.
    silent(&mut n, &mut c, &[b'0'; token::TOKEN_LEN], T0);
    silent(&mut n, &mut c, b"garbage", T0);
    // Stale (older than 10 s).
    let t = token::issue(&KEY, c.addr, T0 / 1000);
    silent(&mut n, &mut c, t.as_bytes(), T0 + 11_000);
    // Issued for another address (other port).
    let t = token::issue(&KEY, addr(1, 4570), T0 / 1000);
    silent(&mut n, &mut c, t.as_bytes(), T0);
    assert_eq!(n.snapshot().counters.bad_tokens, 5);
}

#[test]
fn new_with_running_clock_and_sequence_is_accepted() {
    // ASL3 as a client re-sends NEW with its clock still running.
    let mut n = node(TestAuth::default());
    n.auth.mode.set(1);
    let mut rec = Rec::default();
    let mut c = Client::new(addr(1, 4569), 0x99);
    let t = get_token(&mut n, &mut c, &mut rec, T0);
    let payload = ie::encode_to_vec(&[Ie::Capability(format::ULAW), Ie::CallToken(&t)]).unwrap();
    let f = FullFrame {
        src_call: 0x99,
        dst_call: 0,
        retransmit: false,
        timestamp: 5_000,
        oseqno: 0,
        iseqno: 0,
        kind: iax(IaxSubclass::New),
        payload: &payload,
    };
    n.handle_datagram(T0 + 5, c.addr, &Frame::Full(f).to_vec().unwrap(), &mut rec);
    assert_eq!(n.snapshot().legs.len(), 1);
}

#[test]
fn md5_failure_rejects_and_limits() {
    let mut n = node(TestAuth::default());
    let mut rec = Rec::default();
    let a = addr(9, 4569);
    for i in 0..5u16 {
        let mut c = Client::new(SocketAddr::new(a.ip(), 5000 + i), 0x200 + i);
        let now = T0 + u64::from(i) * 2_100;
        let t = get_token(&mut n, &mut c, &mut rec, now);
        let start = rec.0.len();
        let d = c.new_frame(Some(&t), format::ULAW);
        n.handle_datagram(now, c.addr, &d, &mut rec);
        c.take(&rec, start);
        let p = ie::encode_to_vec(&[Ie::Md5Result("00000000000000000000000000000000")]).unwrap();
        let start = rec.0.len();
        let d = c.full(iax(IaxSubclass::AuthRep), 20, &p);
        n.handle_datagram(now, c.addr, &d, &mut rec);
        let fs = c.take(&rec, start);
        assert_eq!(
            kinds(&fs),
            vec![iax(IaxSubclass::Ack), iax(IaxSubclass::Reject)]
        );
        let ies: Vec<Ie> = fs[1].ies().typed().map(|r| r.unwrap()).collect();
        assert_eq!(
            ies,
            vec![Ie::Cause("No authority found"), Ie::CauseCode(50)]
        );
        // Client ACKs the REJECT; the call is gone.
        let ack = c.full(iax(IaxSubclass::Ack), fs[1].timestamp, &[]);
        n.handle_datagram(now, c.addr, &ack, &mut rec);
        n.tick(now + 1, &mut rec);
        assert_eq!(n.snapshot().calls, 0);
        assert!(drain(&mut n).iter().any(|e| matches!(
            e,
            Event::AuthRejected {
                reason: AuthFailure::BadPassword,
                ..
            }
        )));
    }
    // Blocked for 60 s: even the token request gets no reply.
    let now = T0 + 20_000;
    let mut c = Client::new(SocketAddr::new(a.ip(), 6000), 0x300);
    let before = rec.0.len();
    let d = c.new_frame(Some(&[]), format::ULAW);
    n.handle_datagram(now, c.addr, &d, &mut rec);
    assert_eq!(rec.0.len(), before);
    assert_eq!(n.snapshot().counters.blocked, 1);
    assert_eq!(n.snapshot().counters.sources_blocked, 1);
    // Another IP is unaffected; the blocked one recovers after the window.
    let mut other = Client::new(addr(10, 4569), 1);
    get_token(&mut n, &mut other, &mut rec, now);
    get_token(&mut n, &mut c, &mut rec, T0 + 8_400 + 60_000);
}

/// Issue #27: are repeated wrong-secret MD5 attempts from one address
/// bounded? An attacker at one IP address tries every 100 ms for 10
/// minutes, with a new source port, call number and username each time
/// (so neither a per-call nor a per-username limit would apply), and does
/// everything a real client must: the token round trip, NEW, a wrong
/// AUTHREP, ACK of the REJECT. Each AUTHREQ it gets is one guess. The
/// failed-auth limit (5 per 60 s, then 60 s of silence) bounds it to 5
/// guesses per minute; the NEW rate limit alone would allow 30.
#[test]
fn md5_guesses_from_one_address_are_bounded() {
    let mut n = node(TestAuth::default());
    let mut rec = Rec::default();
    let ip = addr(77, 4569).ip();
    let users = ["example-a", "example-b", "nobody", "admin", "radio-ish"];
    let wrong = ie::encode_to_vec(&[Ie::Md5Result("00000000000000000000000000000000")]).unwrap();
    let minutes = 10u64;
    let (mut guesses, mut no_token, mut silent_new) = (0u64, 0u64, 0u64);
    let mut per_minute = vec![0u64; minutes as usize];
    let mut attempt: u32 = 0;
    let mut now = T0;
    while now < T0 + minutes * 60_000 {
        attempt += 1;
        let port = 10_000 + (attempt % 50_000) as u16;
        let mut c = Client::new(SocketAddr::new(ip, port), 0x100 + (attempt % 0x7000) as u16);
        c.username = users[attempt as usize % users.len()];
        // Token round trip; nothing back means the address is blocked.
        let start = rec.0.len();
        let d = c.new_frame(Some(&[]), format::ULAW);
        n.handle_datagram(now, c.addr, &d, &mut rec);
        let fs = c.take(&rec, start);
        let Some(t) = fs
            .iter()
            .find(|f| f.kind == iax(IaxSubclass::CallToken))
            .and_then(|f| ie::find(f.payload, ie::id::CALLTOKEN))
            .map(|i| i.data.to_vec())
        else {
            no_token += 1;
            now += 100;
            n.tick(now, &mut rec);
            continue;
        };
        let start = rec.0.len();
        let d = c.new_frame(Some(&t), format::ULAW);
        n.handle_datagram(now, c.addr, &d, &mut rec);
        let fs = c.take(&rec, start);
        if !fs.iter().any(|f| f.kind == iax(IaxSubclass::AuthReq)) {
            // Rate limited (or blocked): dropped silently.
            silent_new += 1;
            now += 100;
            n.tick(now, &mut rec);
            continue;
        }
        guesses += 1;
        per_minute[((now - T0) / 60_000) as usize] += 1;
        let start = rec.0.len();
        let d = c.full(iax(IaxSubclass::AuthRep), 20, &wrong);
        n.handle_datagram(now, c.addr, &d, &mut rec);
        let fs = c.take(&rec, start);
        let rej = fs
            .iter()
            .find(|f| f.kind == iax(IaxSubclass::Reject))
            .expect("a wrong secret is REJECTed");
        let ack = c.full(iax(IaxSubclass::Ack), rej.timestamp, &[]);
        n.handle_datagram(now, c.addr, &ack, &mut rec);
        now += 100;
        n.tick(now, &mut rec);
        drain(&mut n);
    }
    let s = n.snapshot();
    // Every failed guess was counted, the address was blocked repeatedly,
    // and no call was left behind.
    assert_eq!(s.counters.auth_failures, guesses);
    assert!(s.counters.blocked > 0 && no_token > 0, "{s:?}");
    assert_eq!(s.calls, 0);
    // 5 guesses, then a minute of silence (not even a CALLTOKEN): 5 in
    // each minute, 50 in 10 minutes, out of 6000 tries; the NEW rate limit
    // alone would have allowed 30 a minute.
    assert!(per_minute.iter().all(|&g| g <= 5), "{per_minute:?}");
    assert_eq!(
        guesses,
        minutes * 5,
        "{per_minute:?}; silent NEWs {silent_new}, no token {no_token}"
    );
    assert_eq!(u64::from(attempt), guesses + no_token + silent_new);
    // A client at another address is not affected.
    let mut other = Client::new(addr(78, 4569), 0x7777);
    let t = get_token(&mut n, &mut other, &mut rec, now);
    let start = rec.0.len();
    let d = other.new_frame(Some(&t), format::ULAW);
    n.handle_datagram(now, other.addr, &d, &mut rec);
    assert!(other
        .take(&rec, start)
        .iter()
        .any(|f| f.kind == iax(IaxSubclass::AuthReq)));
}

fn block(n: &mut Node<TestAuth>, ip: IpAddr, now: u64) {
    for _ in 0..n.config.auth_fail_limit {
        n.record_auth_failure(SocketAddr::new(ip, 4569), now);
    }
}

fn is_blocked(n: &Node<TestAuth>, ip: IpAddr, now: u64) -> bool {
    n.fails
        .get(fail_key(ip))
        .is_some_and(|e| now < e.blocked_until)
}

/// 64 other addresses failing once each (filling the table) must not flush
/// an existing block: unblocked entries are evicted first.
#[test]
fn other_addresses_cannot_flush_a_block() {
    let mut n = node(TestAuth::default());
    let attacker = addr(9, 4569).ip();
    block(&mut n, attacker, T0);
    assert!(is_blocked(&n, attacker, T0));
    for i in 0..(LIMITER_TABLE_CAP as u32 + 100) {
        let ip = IpAddr::V4(Ipv4Addr::from(0x0a00_0000 + i));
        n.record_auth_failure(SocketAddr::new(ip, 1), T0 + 1 + u64::from(i));
    }
    assert_eq!(n.fails.0.len(), LIMITER_TABLE_CAP);
    assert!(is_blocked(&n, attacker, T0 + 1_000));
    // End to end: the attacker still gets no reply, not even a CALLTOKEN.
    let mut rec = Rec::default();
    let mut c = Client::new(SocketAddr::new(attacker, 7000), 0x99);
    let d = c.new_frame(Some(&[]), format::ULAW);
    n.handle_datagram(T0 + 1_000, c.addr, &d, &mut rec);
    assert!(rec.0.is_empty());
    // Once the block has expired the entry is ordinary again.
    let later = T0 + n.config.auth_fail_window_ms + 1;
    assert!(!is_blocked(&n, attacker, later));
}

/// When every entry is blocked, the least recently seen blocked one goes.
#[test]
fn a_full_table_of_blocks_evicts_the_oldest_block() {
    let mut n = node(TestAuth::default());
    let ips: Vec<IpAddr> = (0..=LIMITER_TABLE_CAP as u32)
        .map(|i| IpAddr::V4(Ipv4Addr::from(0x0a00_0000 + i)))
        .collect();
    for (i, ip) in ips.iter().enumerate() {
        block(&mut n, *ip, T0 + i as u64);
    }
    let now = T0 + 100;
    assert_eq!(n.fails.0.len(), LIMITER_TABLE_CAP);
    assert!(!is_blocked(&n, ips[0], now), "oldest block evicted");
    assert!(ips[1..].iter().all(|ip| is_blocked(&n, *ip, now)));
}

/// IPv6 sources are limited per /64: failures from different addresses in
/// one /64 add up, and the block covers the whole /64 but not the next one.
#[test]
fn ipv6_failures_are_grouped_by_64() {
    let mut n = node(TestAuth::default());
    let v6 = |s: &str| -> IpAddr { s.parse().unwrap() };
    for i in 0..n.config.auth_fail_limit {
        let ip = v6(&alloc::format!("2001:db8:1:2::{:x}", i + 1));
        assert!(!is_blocked(&n, ip, T0));
        n.record_auth_failure(SocketAddr::new(ip, 4569), T0);
    }
    assert!(is_blocked(&n, v6("2001:db8:1:2:ffff:1:2:3"), T0 + 1));
    assert!(!is_blocked(&n, v6("2001:db8:1:3::1"), T0 + 1));
    assert_eq!(n.fails.0.len(), 1);
    // IPv4 (and IPv4-mapped IPv6) stay per address.
    block(&mut n, addr(5, 1).ip(), T0);
    assert!(is_blocked(&n, v6("::ffff:198.51.100.5"), T0 + 1));
    assert!(!is_blocked(&n, addr(6, 1).ip(), T0 + 1));
    // End to end from another address in the blocked /64.
    let mut rec = Rec::default();
    let mut c = Client::new(SocketAddr::new(v6("2001:db8:1:2::abcd"), 5000), 0x42);
    let d = c.new_frame(Some(&[]), format::ULAW);
    n.handle_datagram(T0 + 1, c.addr, &d, &mut rec);
    assert!(rec.0.is_empty());
}

#[test]
fn config_problems_are_in_the_snapshot() {
    let mut n = node(TestAuth::default());
    assert_eq!(n.snapshot().config_problems, 0);
    n.set_config_problems(2);
    assert_eq!(n.snapshot().config_problems, 2);
}

#[test]
fn deny_all_rejects_after_token() {
    let mut n = node(DenyAll);
    let mut rec = Rec::default();
    let mut c = Client::new(addr(1, 4569), 0x55);
    let t = get_token(&mut n, &mut c, &mut rec, T0);
    let start = rec.0.len();
    let d = c.new_frame(Some(&t), format::ULAW);
    n.handle_datagram(T0, c.addr, &d, &mut rec);
    let fs = c.take(&rec, start);
    assert_eq!(kinds(&fs), vec![iax(IaxSubclass::Reject)]);
    assert_eq!(
        (fs[0].src_call, fs[0].oseqno, fs[0].iseqno),
        (STATELESS_SRC_CALL, 0, 1)
    );
    assert_eq!(
        ie::find(fs[0].payload, ie::id::CAUSECODE).unwrap().data,
        &[Q850_NOT_SUBSCRIBED]
    );
    assert_eq!(n.snapshot().calls, 0);
    // The client's ACK of the REJECT (to call 0) is ignored.
    let before = rec.0.len();
    c.dst = 0;
    let ack = c.full(iax(IaxSubclass::Ack), 0, &[]);
    n.handle_datagram(T0, c.addr, &ack, &mut rec);
    assert_eq!(rec.0.len(), before);
}

#[test]
fn codec_without_ulaw_is_rejected() {
    let mut n = node(TestAuth::default());
    let mut rec = Rec::default();
    let mut c = Client::new(addr(1, 4569), 0x56);
    let t = get_token(&mut n, &mut c, &mut rec, T0);
    let start = rec.0.len();
    let d = c.new_frame(Some(&t), format::GSM);
    n.handle_datagram(T0, c.addr, &d, &mut rec);
    let fs = c.take(&rec, start);
    assert_eq!(kinds(&fs), vec![iax(IaxSubclass::Reject)]);
    assert_eq!(
        ie::find(fs[0].payload, ie::id::CAUSECODE).unwrap().data,
        &[Q850_BEARER_UNAVAILABLE]
    );
    // CAPABILITY2 alone is enough.
    let mut c = Client::new(addr(2, 4569), 0x57);
    let t = get_token(&mut n, &mut c, &mut rec, T0);
    let p = ie::encode_to_vec(&[
        Ie::Username("u"),
        Ie::Capability2(u64::from(format::ULAW)),
        Ie::CallToken(&t),
    ])
    .unwrap();
    let start = rec.0.len();
    let d = c.full(iax(IaxSubclass::New), 3, &p);
    n.handle_datagram(T0, c.addr, &d, &mut rec);
    assert_eq!(c.take(&rec, start)[1].kind, iax(IaxSubclass::AuthReq));
}

#[test]
fn ninth_leg_rejected_after_auth() {
    let mut n = node(TestAuth::default());
    n.auth.mode.set(1);
    let mut rec = Rec::default();
    for i in 0..8u8 {
        let mut c = Client::new(addr(i + 1, 4569), 100 + u16::from(i));
        connect(&mut n, &mut c, &mut rec, T0);
    }
    assert_eq!(n.snapshot().legs.len(), 8);
    let mut c = Client::new(addr(50, 4569), 999);
    let t = get_token(&mut n, &mut c, &mut rec, T0);
    let start = rec.0.len();
    let d = c.new_frame(Some(&t), format::ULAW);
    n.handle_datagram(T0, c.addr, &d, &mut rec);
    let fs = c.take(&rec, start);
    assert_eq!(
        kinds(&fs),
        vec![iax(IaxSubclass::Ack), iax(IaxSubclass::Reject)]
    );
    assert_eq!(
        ie::find(fs[1].payload, ie::id::CAUSECODE).unwrap().data,
        &[Q850_NO_CIRCUIT]
    );
    assert_eq!(n.snapshot().legs.len(), 8);
    assert!(drain(&mut n).contains(&Event::CallRejected {
        from: c.addr,
        reason: CallRejectReason::LegLimit
    }));
}

#[test]
fn rate_limit_per_ip_and_pending_cap() {
    let mut n = node(TestAuth::default()); // MD5: calls stay pending
    let mut rec = Rec::default();
    // Six NEWs with valid tokens from one IP within 10 s: the sixth is dropped.
    for i in 0..6u16 {
        let mut c = Client::new(SocketAddr::new(addr(1, 0).ip(), 7000 + i), 10 + i);
        let t = get_token(&mut n, &mut c, &mut rec, T0);
        let start = rec.0.len();
        let d = c.new_frame(Some(&t), format::ULAW);
        n.handle_datagram(T0, c.addr, &d, &mut rec);
        let got = c.take(&rec, start).len();
        assert_eq!(got, if i < 5 { 2 } else { 0 }, "NEW {i}");
    }
    assert_eq!(n.snapshot().counters.rate_limited, 1);
    // 2 s later one more token has accrued.
    let mut c = Client::new(SocketAddr::new(addr(1, 0).ip(), 7100), 99);
    let t = get_token(&mut n, &mut c, &mut rec, T0 + 2_000);
    let d = c.new_frame(Some(&t), format::ULAW);
    n.handle_datagram(T0 + 2_000, c.addr, &d, &mut rec);
    assert_eq!(n.snapshot().pending, 6);
    // Pending cap (10) across other IPs.
    for i in 0..6u8 {
        let mut c = Client::new(addr(20 + i, 4569), 500);
        let t = get_token(&mut n, &mut c, &mut rec, T0 + 2_000);
        let d = c.new_frame(Some(&t), format::ULAW);
        n.handle_datagram(T0 + 2_000, c.addr, &d, &mut rec);
    }
    let s = n.snapshot();
    assert_eq!((s.pending, s.counters.pending_full), (10, 2));
    // Unanswered AUTHREQs time out after 10 s: REJECT, then gone once ACKed
    // or retries exhaust.
    for t in (T0 + 2_000..T0 + 40_000).step_by(20) {
        n.tick(t, &mut rec);
    }
    assert_eq!(n.snapshot().calls, 0);
}

#[test]
fn rate_table_is_bounded() {
    let mut n = node(TestAuth::default());
    for i in 0..200u32 {
        let ip = IpAddr::V4(Ipv4Addr::from(0x0a00_0000 + i));
        n.rate_allow(ip, T0);
        n.record_auth_failure(SocketAddr::new(ip, 1), T0);
    }
    assert_eq!(n.rate.0.len(), LIMITER_TABLE_CAP);
    assert_eq!(n.fails.0.len(), LIMITER_TABLE_CAP);
}

#[test]
fn async_auth_resolves() {
    let mut n = node(TestAuth::default());
    n.auth.mode.set(3);
    let mut rec = Rec::default();
    let mut c = Client::new(addr(1, 4569), 0x77);
    let t = get_token(&mut n, &mut c, &mut rec, T0);
    let start = rec.0.len();
    let d = c.new_frame(Some(&t), format::ULAW);
    n.handle_datagram(T0, c.addr, &d, &mut rec);
    assert_eq!(kinds(&c.take(&rec, start)), vec![iax(IaxSubclass::Ack)]);
    n.resolve_auth(
        T0 + 100,
        AuthTicket(41),
        AuthDecision::Accept {
            role: LegRole::Transceive,
            kind: LegKind::Node,
        },
        &mut rec,
    );
    assert_eq!(n.snapshot().legs.len(), 0, "wrong ticket ignored");
    let start = rec.0.len();
    n.resolve_auth(
        T0 + 100,
        AuthTicket(42),
        AuthDecision::Accept {
            role: LegRole::Transceive,
            kind: LegKind::Node,
        },
        &mut rec,
    );
    assert_eq!(
        kinds(&c.take(&rec, start)),
        vec![
            iax(IaxSubclass::Accept),
            ctl(ControlSubclass::Answer),
            FrameKind::Text(0),
            FrameKind::Text(0)
        ]
    );
}

#[test]
fn link_list_strings() {
    assert_eq!(link_list_text([]), b"L \0");
    assert_eq!(
        link_list_text([
            (LegRole::Transceive, "2001"),
            (LegRole::MonitorOnly, "alice")
        ]),
        b"L T2001,Ralice\0"
    );

    // Through the node: a node leg identified by calling number, a client
    // by username, a client with a calling number by that number.
    let mut n = node(TestAuth::default());
    n.auth.mode.set(1);
    let mut rec = Rec::default();
    let mut a = Client::new(addr(1, 4569), 1);
    a.username = "radio";
    a.calling = "2001";
    connect(&mut n, &mut a, &mut rec, T0);
    let mut b = Client::new(addr(2, 4569), 2);
    connect(&mut n, &mut b, &mut rec, T0);
    n.auth.mode.set(2);
    let start = rec.0.len();
    let mut c = Client::new(addr(3, 4569), 3);
    c.calling = "5550100";
    connect(&mut n, &mut c, &mut rec, T0);
    let text_to = |cl: &mut Client| -> Vec<u8> {
        cl.take(&rec, start)
            .iter()
            .filter(|f| f.kind == FrameKind::Text(0))
            .map(|f| f.payload.to_vec())
            .next_back()
            .unwrap()
    };
    assert_eq!(text_to(&mut a), b"L Texample-client,R5550100\0");
    assert_eq!(text_to(&mut b), b"L T2001,R5550100\0");
    assert_eq!(text_to(&mut c), b"L T2001,Texample-client\0");

    // A client with a CALLING NAME is listed as its callsign plus "-P"; a
    // "TOKEN/CALLSIGN" name never leaks the token.
    n.auth.mode.set(1);
    let start = rec.0.len();
    let mut d = Client::new(addr(4, 4569), 4);
    d.calling = "0";
    d.name = "abc123token/N0CALL";
    connect(&mut n, &mut d, &mut rec, T0);
    let last = a
        .take(&rec, start)
        .iter()
        .filter(|f| f.kind == FrameKind::Text(0))
        .map(|f| f.payload.to_vec())
        .next_back()
        .unwrap();
    assert_eq!(last, b"L Texample-client,R5550100,TN0CALL-P\0");

    // Re-sent to every Up leg every 30 s.
    let start = rec.0.len();
    n.tick(T0 + 29_000, &mut rec);
    assert!(b
        .take(&rec, start)
        .iter()
        .all(|f| f.kind != FrameKind::Text(0) || f.retransmit));
    let start = rec.0.len();
    n.tick(T0 + 30_000, &mut rec);
    for cl in [&mut a, &mut b, &mut c, &mut d] {
        assert_eq!(
            cl.take(&rec, start)
                .iter()
                .filter(|f| f.kind == FrameKind::Text(0) && !f.retransmit)
                .count(),
            1
        );
    }
}

/// Sends `frames` 20 ms voice frames of a constant level from a client:
/// one full frame then minis.
fn talk<A: Auth>(
    n: &mut Node<A>,
    c: &mut Client,
    rec: &mut Rec,
    start_ms: u64,
    ts0: u32,
    frames: u32,
    level: i16,
) {
    let payload = [ulaw::encode(level); FRAME_SAMPLES];
    for i in 0..frames {
        let ts = ts0 + i * 20;
        let now = start_ms + u64::from(i) * 20;
        let d = if i == 0 {
            c.full(FrameKind::Voice(format::ULAW), ts, &payload)
        } else {
            let m = MiniFrame {
                src_call: c.src,
                timestamp: ts as u16,
                payload: &payload,
            };
            Frame::Mini(m).to_vec().unwrap()
        };
        n.handle_datagram(now, c.addr, &d, rec);
        n.tick(now, rec);
    }
}

/// Decoded level of the voice frames (full or mini) sent to `to`.
fn heard(rec: &Rec, from: usize, to: SocketAddr) -> Vec<i16> {
    rec.0[from..]
        .iter()
        .filter(|(a, _)| *a == to)
        .filter_map(|(_, d)| match Frame::parse(d) {
            Ok(Frame::Full(f)) if matches!(f.kind, FrameKind::Voice(_)) && !f.retransmit => {
                Some(f.payload[0])
            }
            Ok(Frame::Mini(m)) => Some(m.payload[0]),
            _ => None,
        })
        .map(ulaw::decode)
        .collect()
}

fn controls(rec: &Rec, from: usize, to: SocketAddr) -> Vec<ControlSubclass> {
    rec.0[from..]
        .iter()
        .filter(|(a, _)| *a == to)
        .filter_map(|(_, d)| match Frame::parse(d) {
            Ok(Frame::Full(FullFrame {
                kind: FrameKind::Control(c),
                retransmit: false,
                ..
            })) => Some(c),
            _ => None,
        })
        .collect()
}

#[test]
fn bridge_three_legs_and_monitor() {
    let mut n = node(TestAuth::default());
    n.auth.mode.set(1);
    let mut rec = Rec::default();
    let mut a = Client::new(addr(1, 4569), 1);
    let mut b = Client::new(addr(2, 4569), 2);
    let mut c = Client::new(addr(3, 4569), 3);
    for cl in [&mut a, &mut b, &mut c] {
        connect(&mut n, cl, &mut rec, T0);
    }
    n.auth.mode.set(2);
    let mut m = Client::new(addr(4, 4569), 4);
    connect(&mut n, &mut m, &mut rec, T0);
    n.tick(T0, &mut rec);
    drain(&mut n);

    // A, B and the monitor M talk at the same time (interleaved per frame).
    let start = rec.0.len();
    let la = ulaw::decode(ulaw::encode(1000));
    let lb = ulaw::decode(ulaw::encode(2000));
    let pa = [ulaw::encode(1000); FRAME_SAMPLES];
    let pb = [ulaw::encode(2000); FRAME_SAMPLES];
    let pm = [ulaw::encode(8000); FRAME_SAMPLES];
    for i in 0..20u32 {
        let now = T0 + 20 + u64::from(i) * 20;
        let ts = 100 + i * 20;
        for (cl, p) in [(&mut a, &pa), (&mut b, &pb), (&mut m, &pm)] {
            let d = if i == 0 {
                cl.full(FrameKind::Voice(format::ULAW), ts, p)
            } else {
                Frame::Mini(MiniFrame {
                    src_call: cl.src,
                    timestamp: ts as u16,
                    payload: p,
                })
                .to_vec()
                .unwrap()
            };
            n.handle_datagram(now, cl.addr, &d, &mut rec);
        }
        n.tick(now, &mut rec);
    }
    let ha = heard(&rec, start, a.addr);
    let hb = heard(&rec, start, b.addr);
    let hc = heard(&rec, start, c.addr);
    let hm = heard(&rec, start, m.addr);
    // Steady state (after jitter buffering): each hears the others only.
    let near = |v: &[i16], x: i16| v.iter().rev().take(5).all(|s| (s - x).abs() <= x / 16 + 8);
    assert!(near(&ha, lb), "A hears B: {ha:?}");
    assert!(near(&hb, la), "B hears A: {hb:?}");
    assert!(near(&hc, la + lb), "C hears A+B: {hc:?}");
    assert!(near(&hm, la + lb), "M hears A+B, not itself: {hm:?}");
    // Keying is implicit: no CONTROL KEY, voice starts with a full frame.
    for cl in [&a, &b, &c, &m] {
        assert!(controls(&rec, start, cl.addr).is_empty());
        let first_voice = rec.0[start..]
            .iter()
            .filter(|(to, _)| *to == cl.addr)
            .find_map(|(_, d)| match Frame::parse(d) {
                Ok(Frame::Full(f)) if matches!(f.kind, FrameKind::Voice(_)) => Some(true),
                Ok(Frame::Mini(_)) => Some(false),
                _ => None,
            });
        assert_eq!(first_voice, Some(true));
    }
    let ev = drain(&mut n);
    assert!(ev.contains(&Event::Keyed {
        leg: LegId(a.dst),
        keyed: true
    }));
    assert!(!ev
        .iter()
        .any(|e| matches!(e, Event::Keyed { leg, .. } if *leg == LegId(m.dst))));

    // Everyone stops: within 200 ms + buffer drain, UNKEY and no more voice.
    let stop = rec.0.len();
    let mut t = T0 + 20 + 20 * 20;
    for _ in 0..40 {
        t += 20;
        n.tick(t, &mut rec);
    }
    for cl in [&a, &b, &c, &m] {
        assert_eq!(controls(&rec, stop, cl.addr), vec![ControlSubclass::Unkey]);
        // UNKEY is immediately followed by an empty CNG frame.
        let after: Vec<FrameKind> = rec.0[stop..]
            .iter()
            .filter(|(to, _)| *to == cl.addr)
            .filter_map(|(_, d)| match Frame::parse(d) {
                Ok(Frame::Full(f)) if !f.retransmit => Some(f.kind),
                _ => None,
            })
            .skip_while(|k| *k != ctl(ControlSubclass::Unkey))
            .take(2)
            .collect();
        assert_eq!(after, vec![ctl(ControlSubclass::Unkey), FrameKind::Cng(0)]);
    }
    let idle = rec.0.len();
    for _ in 0..20 {
        t += 20;
        n.tick(t, &mut rec);
    }
    assert!(heard(&rec, idle, c.addr).is_empty(), "no frames while idle");
    let _ = &mut c;
}

#[test]
fn inbound_key_optional_unkey_immediate() {
    let mut n = node(TestAuth::default());
    n.auth.mode.set(1);
    let mut rec = Rec::default();
    let mut a = Client::new(addr(1, 4569), 1);
    let mut b = Client::new(addr(2, 4569), 2);
    let la = connect(&mut n, &mut a, &mut rec, T0);
    connect(&mut n, &mut b, &mut rec, T0);
    drain(&mut n);
    // An optional CONTROL KEY keys the leg even without voice: B hears
    // (silent) audio, starting with a full voice frame, and no KEY.
    let start = rec.0.len();
    let d = a.full(ctl(ControlSubclass::Key), 50, &[]);
    n.handle_datagram(T0 + 20, a.addr, &d, &mut rec);
    for i in 1..10 {
        n.tick(T0 + 20 * i, &mut rec);
    }
    assert!(controls(&rec, start, b.addr).is_empty());
    assert!(!heard(&rec, start, b.addr).is_empty());
    assert!(
        heard(&rec, start, a.addr).is_empty(),
        "A does not hear itself"
    );
    // CONTROL UNKEY unkeys at once (no 200 ms hold).
    let d = a.full(ctl(ControlSubclass::Unkey), 300, &[]);
    n.handle_datagram(T0 + 200, a.addr, &d, &mut rec);
    n.tick(T0 + 220, &mut rec);
    assert_eq!(controls(&rec, start, b.addr), vec![ControlSubclass::Unkey]);
    assert_eq!(
        drain(&mut n),
        vec![
            Event::Keyed {
                leg: la,
                keyed: true
            },
            Event::Keyed {
                leg: la,
                keyed: false
            }
        ]
    );
    // Voice without KEY keys; 200 ms after the last frame it unkeys.
    let start = rec.0.len();
    talk(&mut n, &mut b, &mut rec, T0 + 1_000, 1_000, 3, 500);
    assert!(!heard(&rec, start, a.addr).is_empty());
    for i in 0..30 {
        n.tick(T0 + 1_060 + i * 20, &mut rec);
    }
    assert_eq!(controls(&rec, start, a.addr), vec![ControlSubclass::Unkey]);
}

#[test]
fn unhandled_control_and_cng_are_acked_not_unsupported() {
    let mut n = node(TestAuth::default());
    n.auth.mode.set(1);
    let mut rec = Rec::default();
    let mut a = Client::new(addr(1, 4569), 1);
    connect(&mut n, &mut a, &mut rec, T0);
    for kind in [
        ctl(ControlSubclass::Unknown(0xff)),
        ctl(ControlSubclass::Option),
        FrameKind::Cng(0),
    ] {
        let start = rec.0.len();
        let d = a.full(kind, 77, &[0, 1, 1]);
        n.handle_datagram(T0 + 10, a.addr, &d, &mut rec);
        assert_eq!(
            kinds(&a.take(&rec, start)),
            vec![iax(IaxSubclass::Ack)],
            "{kind:?}"
        );
    }
}

#[test]
fn asl3_new_ies_parse() {
    // IEs in the order ASL3 sends them in a node-link NEW (FINDINGS.md).
    let mut n = node(TestAuth::default());
    n.auth.mode.set(1);
    let mut rec = Rec::default();
    let mut c = Client::new(addr(1, 4569), 1261);
    let t = get_token(&mut n, &mut c, &mut rec, T0);
    let dt = ie::DateTime::from_fields(26, 11, 30, 12, 0, 0).unwrap();
    let raw = |id, data| Ie::Other(ie::RawIe { id, data });
    let p = ie::encode_to_vec(&[
        Ie::Version(2),
        Ie::CalledNumber("123456"),
        raw(ie::id::CODEC_PREFS, b"DGC"),
        Ie::CallingNumber("2001"),
        raw(ie::id::CALLINGPRES, &[0]),
        raw(ie::id::CALLINGTON, &[0]),
        raw(ie::id::CALLINGTNS, &[0, 0]),
        raw(57, &[0, 0, 0, 0]),
        raw(ie::id::LANGUAGE, b"en"),
        Ie::Username("radio"),
        Ie::Format(format::ULAW),
        Ie::Format2(u64::from(format::ULAW)),
        Ie::Capability(0x26),
        Ie::Capability2(0x26),
        raw(ie::id::ADSICPE, &[0, 2]),
        Ie::DateTime(dt),
        Ie::CallToken(&t),
    ])
    .unwrap();
    let start = rec.0.len();
    let d = c.full(iax(IaxSubclass::New), 6, &p);
    n.handle_datagram(T0, c.addr, &d, &mut rec);
    assert_eq!(
        kinds(&c.take(&rec, start))[..3],
        [
            iax(IaxSubclass::Ack),
            iax(IaxSubclass::Accept),
            ctl(ControlSubclass::Answer)
        ]
    );
    let s = n.snapshot();
    assert_eq!(s.legs[0].kind, Some(LegKind::Node));
    assert_eq!(s.legs[0].id, "2001");
}

#[test]
fn md5_then_external_check() {
    let mut n = node(TestAuth::default());
    n.auth.mode.set(4);
    let mut rec = Rec::default();
    let mut c = Client::new(addr(1, 4569), 0x31);
    c.calling = "123456";
    c.name = "tok/N0CALL";
    let t = get_token(&mut n, &mut c, &mut rec, T0);
    let start = rec.0.len();
    let d = c.new_frame(Some(&t), format::ULAW);
    n.handle_datagram(T0, c.addr, &d, &mut rec);
    let fs = c.take(&rec, start);
    let ch = ie::find(fs[1].payload, ie::id::CHALLENGE)
        .unwrap()
        .data
        .to_vec();
    let r = auth::md5_response(&ch, SECRET);
    let p = ie::encode_to_vec(&[Ie::Md5Result(r.as_str())]).unwrap();
    let start = rec.0.len();
    let d = c.full(iax(IaxSubclass::AuthRep), 20, &p);
    n.handle_datagram(T0 + 100, c.addr, &d, &mut rec);
    assert_eq!(kinds(&c.take(&rec, start)), vec![iax(IaxSubclass::Ack)]);
    let ev = drain(&mut n);
    let [Event::AuthExternal {
        ticket,
        calling_name,
        calling_number,
        ..
    }] = &ev[..]
    else {
        panic!("{ev:?}")
    };
    assert_eq!(
        (calling_name.as_str(), calling_number.as_str()),
        ("tok/N0CALL", "123456")
    );
    assert_eq!(n.snapshot().pending, 1);
    let start = rec.0.len();
    // The token went out with the event; the leg is named by the check.
    n.identify_caller(AuthTicket(ticket.0 ^ 1), "N1CALL");
    n.identify_caller(*ticket, "N0CALL");
    n.resolve_auth(
        T0 + 200,
        *ticket,
        AuthDecision::Accept {
            role: LegRole::Transceive,
            kind: LegKind::Client,
        },
        &mut rec,
    );
    assert_eq!(
        kinds(&c.take(&rec, start))[..2],
        [iax(IaxSubclass::Accept), ctl(ControlSubclass::Answer)]
    );
    assert_eq!(n.snapshot().legs[0].id, "N0CALL-P");
    let ev = drain(&mut n);
    assert!(
        matches!(&ev[..], [Event::LegUp { calling_name, .. }] if calling_name == "N0CALL"),
        "{ev:?}"
    );

    // Without an answer within 10 s: REJECT, causecode 50.
    let mut c = Client::new(addr(2, 4569), 0x32);
    let t = get_token(&mut n, &mut c, &mut rec, T0);
    let start = rec.0.len();
    let d = c.new_frame(Some(&t), format::ULAW);
    n.handle_datagram(T0, c.addr, &d, &mut rec);
    let fs = c.take(&rec, start);
    let ch = ie::find(fs[1].payload, ie::id::CHALLENGE)
        .unwrap()
        .data
        .to_vec();
    let r = auth::md5_response(&ch, SECRET);
    let p = ie::encode_to_vec(&[Ie::Md5Result(r.as_str())]).unwrap();
    let d = c.full(iax(IaxSubclass::AuthRep), 20, &p);
    n.handle_datagram(T0 + 5_000, c.addr, &d, &mut rec);
    let start = rec.0.len();
    n.tick(T0 + 14_999, &mut rec);
    assert!(c
        .take(&rec, start)
        .iter()
        .all(|f| f.kind != iax(IaxSubclass::Reject)));
    n.tick(T0 + 15_000, &mut rec);
    let fs = c.take(&rec, start);
    let rej = fs
        .iter()
        .find(|f| f.kind == iax(IaxSubclass::Reject))
        .unwrap();
    assert_eq!(
        ie::find(rej.payload, ie::id::CAUSECODE).unwrap().data,
        &[50]
    );
}

#[test]
fn auth_chain_first_recogniser_decides() {
    struct Only(&'static str, LegRole);
    impl Auth for Only {
        fn decide(&self, _: &InboundCall<'_>) -> AuthDecision {
            AuthDecision::Accept {
                role: self.1,
                kind: LegKind::Client,
            }
        }
        fn handles(&self, call: &InboundCall<'_>) -> bool {
            call.username == self.0
        }
    }
    let chain = AuthChain(vec![
        alloc::boxed::Box::new(Only("a", LegRole::Transceive)),
        alloc::boxed::Box::new(Only("b", LegRole::MonitorOnly)),
    ]);
    let call = |u| InboundCall {
        from: addr(1, 1),
        username: u,
        called_number: "",
        calling_number: "",
        calling_name: "",
    };
    assert!(matches!(
        chain.decide(&call("b")),
        AuthDecision::Accept {
            role: LegRole::MonitorOnly,
            ..
        }
    ));
    assert!(matches!(
        chain.decide(&call("a")),
        AuthDecision::Accept {
            role: LegRole::Transceive,
            ..
        }
    ));
    assert!(matches!(
        chain.decide(&call("z")),
        AuthDecision::Reject { code: 50, .. }
    ));
    assert!(!chain.handles(&call("z")));
}

#[test]
fn local_leg_echo_hook() {
    let mut n = node(TestAuth::default());
    n.auth.mode.set(1);
    let mut rec = Rec::default();
    let mut a = Client::new(addr(1, 4569), 1);
    connect(&mut n, &mut a, &mut rec, T0);
    let local = n.add_local_leg().unwrap();
    // The client talks: the local leg receives it.
    talk(&mut n, &mut a, &mut rec, T0 + 20, 20, 10, 3000);
    let mut got = 0;
    while let Some(f) = n.local_pull(local) {
        got += 1;
        assert!(f[0] == 0 || (f[0] - 3000).abs() < 200);
    }
    assert!(got > 3);
    // The local leg talks: the client hears it.
    let start = rec.0.len();
    for i in 0..5 {
        assert!(n.local_push(local, [1500; FRAME_SAMPLES]));
        n.tick(T0 + 2_000 + i * 20, &mut rec);
    }
    let h = heard(&rec, start, a.addr);
    assert!(h.iter().any(|s| (s - 1500).abs() < 100), "{h:?}");
    // Local legs count towards max_legs.
    assert_eq!(n.snapshot().legs.len(), 2);
}

#[test]
fn ping_lagrq_unsupported_text_dtmf() {
    let mut n = node(TestAuth::default());
    n.auth.mode.set(1);
    let mut rec = Rec::default();
    let mut a = Client::new(addr(1, 4569), 1);
    let leg = connect(&mut n, &mut a, &mut rec, T0);
    drain(&mut n);

    let mut one = |n: &mut Node<TestAuth>, a: &mut Client, kind, ts, p: &[u8]| {
        let start = rec.0.len();
        let d = a.full(kind, ts, p);
        n.handle_datagram(T0 + 100, a.addr, &d, &mut rec);
        a.take(&rec, start)
            .iter()
            .map(|f| (f.kind, f.timestamp, f.payload.to_vec()))
            .collect::<Vec<_>>()
    };
    let r = one(&mut n, &mut a, iax(IaxSubclass::Ping), 1234, &[]);
    assert_eq!(r, vec![(iax(IaxSubclass::Pong), 1234, vec![])]);
    let r = one(&mut n, &mut a, iax(IaxSubclass::LagRq), 2345, &[]);
    assert_eq!(r, vec![(iax(IaxSubclass::LagRp), 2345, vec![])]);
    let r = one(&mut n, &mut a, iax(IaxSubclass::Dial), 3000, &[]);
    assert_eq!(r[0].0, iax(IaxSubclass::Unsupport));
    assert_eq!(r[0].2, vec![ie::id::IAX_UNKNOWN, 1, 0x15]);
    let r = one(&mut n, &mut a, FrameKind::Text(0), 3100, b"!NEWKEY!\0\0");
    assert_eq!(r[0].0, iax(IaxSubclass::Ack));
    let r = one(
        &mut n,
        &mut a,
        FrameKind::DtmfBegin(u32::from(b'5')),
        3200,
        &[],
    );
    assert_eq!(r[0].0, iax(IaxSubclass::Ack));
    let r = one(
        &mut n,
        &mut a,
        FrameKind::DtmfEnd(u32::from(b'5')),
        3300,
        &[],
    );
    assert_eq!(r[0].0, iax(IaxSubclass::Ack));
    let r = one(
        &mut n,
        &mut a,
        FrameKind::Voice(format::ULAW),
        3400,
        &[0xff; 160],
    );
    assert_eq!(r[0].0, iax(IaxSubclass::Ack));
    assert_eq!(
        drain(&mut n)
            .into_iter()
            .filter(|e| !matches!(e, Event::Keyed { .. }))
            .collect::<Vec<_>>(),
        vec![
            Event::Text {
                leg,
                text: "!NEWKEY!".into()
            },
            Event::Dtmf { leg, digit: '5' }
        ]
    );
}

#[test]
fn mini_before_full_voice_gets_vnak() {
    let mut n = node(TestAuth::default());
    n.auth.mode.set(1);
    let mut rec = Rec::default();
    let mut a = Client::new(addr(1, 4569), 1);
    connect(&mut n, &mut a, &mut rec, T0);
    let start = rec.0.len();
    let m = MiniFrame {
        src_call: 1,
        timestamp: 40,
        payload: &[0xff; 160],
    };
    n.handle_datagram(T0 + 40, a.addr, &Frame::Mini(m).to_vec().unwrap(), &mut rec);
    assert_eq!(kinds(&a.take(&rec, start)), vec![iax(IaxSubclass::Vnak)]);
}

#[test]
fn hangup_then_inval_and_unknown_calls() {
    let mut n = node(TestAuth::default());
    n.auth.mode.set(1);
    let mut rec = Rec::default();
    let mut a = Client::new(addr(1, 4569), 1);
    let leg = connect(&mut n, &mut a, &mut rec, T0);
    drain(&mut n);
    let start = rec.0.len();
    let d = a.full(iax(IaxSubclass::Hangup), 500, &[]);
    n.handle_datagram(T0 + 500, a.addr, &d, &mut rec);
    assert_eq!(kinds(&a.take(&rec, start)), vec![iax(IaxSubclass::Ack)]);
    assert_eq!(
        drain(&mut n),
        vec![Event::LegDown {
            leg,
            reason: DownReason::PeerHangup
        }]
    );
    assert_eq!(n.snapshot().calls, 0);
    // Later frames on that call: INVAL. ACKs to it: nothing.
    let start = rec.0.len();
    let d = a.full(ctl(ControlSubclass::Key), 600, &[]);
    n.handle_datagram(T0 + 600, a.addr, &d, &mut rec);
    assert_eq!(kinds(&a.take(&rec, start)), vec![iax(IaxSubclass::Inval)]);
    let d = a.full(iax(IaxSubclass::Ack), 600, &[]);
    n.handle_datagram(T0 + 600, a.addr, &d, &mut rec);
    assert_eq!(rec.0.len(), start + 1);
}

#[test]
fn local_hangup_waits_for_ack() {
    let mut n = node(TestAuth::default());
    n.auth.mode.set(1);
    let mut rec = Rec::default();
    let mut a = Client::new(addr(1, 4569), 1);
    let leg = connect(&mut n, &mut a, &mut rec, T0);
    let start = rec.0.len();
    assert!(n.hangup(T0 + 10, leg, &mut rec));
    let fs = a.take(&rec, start);
    assert_eq!(fs[0].kind, iax(IaxSubclass::Hangup));
    assert_eq!(n.snapshot().calls, 1, "closing until ACKed");
    let d = a.full(iax(IaxSubclass::Ack), fs[0].timestamp, &[]);
    n.handle_datagram(T0 + 20, a.addr, &d, &mut rec);
    n.tick(T0 + 40, &mut rec);
    assert_eq!(n.snapshot().calls, 0);
    assert!(drain(&mut n).contains(&Event::LegDown {
        leg,
        reason: DownReason::Local
    }));
}

#[test]
fn garbage_is_dropped_silently() {
    let mut n = node(DenyAll);
    let mut rec = Rec::default();
    for d in [
        &[][..],
        &[1, 2, 3],
        &[0x80, 1, 0, 0, 0, 0, 0, 0, 0, 0, 6, 0xff],
    ] {
        n.handle_datagram(T0, addr(1, 1), d, &mut rec);
    }
    // A NEW with a malformed IE (length overrun).
    let mut d = vec![0x80, 1, 0, 0, 0, 0, 0, 0, 0, 0, 6, 1];
    d.extend_from_slice(&[0x36, 5, 1]);
    assert_eq!(d.len(), FULL_HEADER_LEN + 3);
    n.handle_datagram(T0, addr(1, 1), &d, &mut rec);
    assert!(rec.0.is_empty());
}

// ---------------------------------------------------------------------------
// Outbound links, link text, DTMF commands
// ---------------------------------------------------------------------------

fn texts(fs: &[FullFrame<'_>]) -> Vec<String> {
    fs.iter()
        .filter(|f| f.kind == FrameKind::Text(0) && !f.retransmit)
        .map(|f| {
            assert_eq!(f.payload.last(), Some(&0), "TEXT is NUL-terminated");
            String::from_utf8_lossy(&f.payload[..f.payload.len() - 1]).into_owned()
        })
        .collect()
}

/// Frames the node sent to `to` from `from` on, without retransmissions.
fn sent_to<'r>(rec: &'r Rec, from: usize, to: SocketAddr) -> Vec<FullFrame<'r>> {
    rec.0[from..]
        .iter()
        .filter(|(a, _)| *a == to)
        .filter_map(|(_, d)| match Frame::parse(d) {
            Ok(Frame::Full(f)) if !f.retransmit => Some(f),
            _ => None,
        })
        .collect()
}

/// The far end of a link we place: answers like ASL3 (CALLTOKEN from source
/// call 1, then ACK, ACCEPT, ANSWER, "stop sounds" from its own call
/// number).
struct Far {
    peer: Client,
}

impl Far {
    fn new(addr: SocketAddr, src: u16) -> Self {
        Far {
            peer: Client::new(addr, src),
        }
    }

    /// Answers the NEW the node just sent with CALLTOKEN; returns the
    /// node's call number.
    fn calltoken<A: Auth>(&mut self, n: &mut Node<A>, rec: &mut Rec, now: u64, local: u16) {
        let ies = ie::encode_to_vec(&[Ie::CallToken(b"1796039129?0123456789abcdef")]).unwrap();
        let f = FullFrame {
            src_call: 1,
            dst_call: local,
            retransmit: false,
            timestamp: 0,
            oseqno: 0,
            iseqno: 1,
            kind: iax(IaxSubclass::CallToken),
            payload: &ies,
        };
        n.handle_datagram(now, self.peer.addr, &Frame::Full(f).to_vec().unwrap(), rec);
    }

    fn send<A: Auth>(
        &mut self,
        n: &mut Node<A>,
        rec: &mut Rec,
        now: u64,
        kind: FrameKind,
        p: &[u8],
    ) {
        let d = self.peer.full(kind, (now % 100_000) as u32, p);
        n.handle_datagram(now, self.peer.addr, &d, rec);
    }

    /// ACKs everything the node sent on `leg`.
    fn ack_all<A: Auth>(&mut self, n: &mut Node<A>, rec: &mut Rec, now: u64, leg: LegId) {
        let next = n
            .legs
            .iter()
            .find(|l| l.call.local_call == leg.0)
            .map(|l| l.call.oseqno())
            .unwrap();
        self.peer.iseq = next;
        let ack = self.peer.full(iax(IaxSubclass::Ack), 0, &[]);
        n.handle_datagram(now, self.peer.addr, &ack, rec);
    }

    /// ACK + ACCEPT + ANSWER + CONTROL 255, as ASL3 sends them.
    fn answer<A: Auth>(&mut self, n: &mut Node<A>, rec: &mut Rec, now: u64, local: u16) {
        self.peer.dst = local;
        self.peer.oseq = 0;
        self.peer.iseq = 1;
        let ack = self.peer.full(iax(IaxSubclass::Ack), 3, &[]);
        n.handle_datagram(now, self.peer.addr, &ack, rec);
        let acc = ie::encode_to_vec(&[Ie::Format(format::ULAW), Ie::Format2(4)]).unwrap();
        self.send(n, rec, now, iax(IaxSubclass::Accept), &acc);
        self.send(n, rec, now, ctl(ControlSubclass::Answer), &[]);
        self.send(n, rec, now, ctl(ControlSubclass::Unknown(0xff)), &[]);
    }
}

fn new_ies_of(f: &FullFrame<'_>) -> Vec<Ie<'static>> {
    // Leak the payload for 'static Ie values in assertions (tests only).
    let p: &'static [u8] = alloc::boxed::Box::leak(f.payload.to_vec().into_boxed_slice());
    IeIter::new(p).typed().map(|r| r.unwrap()).collect()
}

fn link_node() -> Node<TestAuth> {
    let cfg = NodeConfig {
        node_number: "1997".to_string(),
        ..NodeConfig::default()
    };
    Node::new(cfg, TestAuth::default(), KEY, 7)
}

#[test]
fn outbound_link_setup_text_and_disconnect() {
    let mut n = link_node();
    let mut rec = Rec::default();
    let far_addr = addr(98, 4569);
    let target = LinkTarget {
        node: "1998",
        addr: far_addr,
    };
    let leg = n
        .connect(T0, target, LegRole::Transceive, &mut rec)
        .unwrap();
    // NEW: ASL3's IEs (FINDINGS "NEW IEs in wire order") minus the optional
    // ones, with an empty CALLTOKEN.
    let fs = sent_to(&rec, 0, far_addr);
    assert_eq!(kinds(&fs), vec![iax(IaxSubclass::New)]);
    assert_eq!(
        (fs[0].src_call, fs[0].dst_call, fs[0].oseqno),
        (leg.0, 0, 0)
    );
    assert_eq!(
        new_ies_of(&fs[0]),
        vec![
            Ie::Version(2),
            Ie::CalledNumber("1998"),
            Ie::CallingNumber("1997"),
            Ie::Username("radio"),
            Ie::Format(format::ULAW),
            Ie::Format2(4),
            Ie::Capability(format::ULAW),
            Ie::Capability2(4),
            Ie::CallToken(b""),
        ]
    );
    // Duplicate link refused.
    assert_eq!(
        n.connect(T0, target, LegRole::Transceive, &mut rec),
        Err(ConnectError::AlreadyLinked(leg))
    );
    // CALLTOKEN (from source call 1): NEW again with the token, same source
    // call number, oseqno 0.
    let mut far = Far::new(far_addr, 13114);
    let start = rec.0.len();
    far.calltoken(&mut n, &mut rec, T0 + 1, leg.0);
    let fs = sent_to(&rec, start, far_addr);
    assert_eq!(kinds(&fs), vec![iax(IaxSubclass::New)]);
    assert_eq!(
        (fs[0].src_call, fs[0].dst_call, fs[0].oseqno, fs[0].iseqno),
        (leg.0, 0, 0, 0)
    );
    assert_eq!(
        ie::find(fs[0].payload, ie::id::CALLTOKEN).unwrap().data,
        b"1796039129?0123456789abcdef"
    );
    drain(&mut n);
    // ACCEPT, ANSWER: Up. Text as the commanding side (link pcap 11-15).
    let start = rec.0.len();
    far.answer(&mut n, &mut rec, T0 + 2, leg.0);
    let ev = drain(&mut n);
    assert!(
        matches!(&ev[0], Event::LegUp { leg: l, kind: LegKind::Node, role: LegRole::Transceive, calling_number, .. } if *l == leg && calling_number == "1998"),
        "{ev:?}"
    );
    let fs = sent_to(&rec, start, far_addr);
    assert_eq!(
        texts(&fs),
        vec![
            "!NEWKEY1!",
            "T 1997 COMPLETE",
            "L ",
            "T 1997 CONNECTED,1997,1998"
        ]
    );
    assert!(fs.iter().all(|f| f.dst_call == 13114));
    // Its link list lands in the snapshot.
    far.send(
        &mut n,
        &mut rec,
        T0 + 3,
        FrameKind::Text(0),
        b"L T1999,RN0CALL-P\0",
    );
    let snap = n.snapshot();
    assert_eq!(snap.legs[0].remote_links, vec!["T1999", "RN0CALL-P"]);
    assert_eq!(snap.legs[0].mode, LegMode::TRANSCEIVE);
    assert!(snap.legs[0].outbound);
    // Disconnect: !!DISCONNECT!!, T COMPLETE, then HANGUP (CAUSECODE 0 only)
    // 400 ms later.
    let start = rec.0.len();
    assert!(n.disconnect(T0 + 1_000, leg, &mut rec));
    assert_eq!(
        texts(&sent_to(&rec, start, far_addr)),
        vec!["!!DISCONNECT!!", "T 1997 COMPLETE"]
    );
    n.tick(T0 + 1_399, &mut rec);
    assert!(!kinds(&sent_to(&rec, start, far_addr)).contains(&iax(IaxSubclass::Hangup)));
    n.tick(T0 + 1_400, &mut rec);
    // Hanging up: neither up nor connecting (statpost would report it as
    // a new link still connecting).
    let snap = n.snapshot();
    assert!(
        snap.legs.is_empty() && snap.connecting.is_empty(),
        "{snap:?}"
    );
    let fs = sent_to(&rec, start, far_addr);
    let h = fs
        .iter()
        .find(|f| f.kind == iax(IaxSubclass::Hangup))
        .unwrap();
    assert_eq!(h.payload, &[ie::id::CAUSECODE, 1, 0]);
    // The far end ACKs: LegDown.
    far.ack_all(&mut n, &mut rec, T0 + 1_401, leg);
    n.tick(T0 + 1_420, &mut rec);
    let ev = drain(&mut n);
    assert!(
        ev.contains(&Event::LegDown {
            leg,
            reason: DownReason::Local
        }),
        "{ev:?}"
    );
    assert!(n.snapshot().legs.is_empty());
}

#[test]
fn outbound_link_failures() {
    // REJECT before ANSWER.
    let mut n = link_node();
    let mut rec = Rec::default();
    let a = addr(98, 4569);
    let leg = n
        .connect(
            T0,
            LinkTarget {
                node: "1998",
                addr: a,
            },
            LegRole::Transceive,
            &mut rec,
        )
        .unwrap();
    let mut far = Far::new(a, 500);
    far.peer.dst = leg.0;
    far.peer.iseq = 1;
    let rej = ie::encode_to_vec(&[Ie::Cause("No authority found"), Ie::CauseCode(50)]).unwrap();
    far.send(&mut n, &mut rec, T0 + 5, iax(IaxSubclass::Reject), &rej);
    let ev = drain(&mut n);
    assert!(
        ev.contains(&Event::LegDown {
            leg,
            reason: DownReason::Rejected { code: 50 }
        }),
        "{ev:?}"
    );

    // AUTHREQ: HANGUP and fail.
    let leg = n
        .connect(
            T0,
            LinkTarget {
                node: "1998",
                addr: a,
            },
            LegRole::Transceive,
            &mut rec,
        )
        .unwrap();
    let mut far = Far::new(a, 501);
    far.peer.dst = leg.0;
    far.peer.iseq = 1;
    let start = rec.0.len();
    let ar = ie::encode_to_vec(&[Ie::AuthMethods(2), Ie::Challenge("123")]).unwrap();
    far.send(&mut n, &mut rec, T0 + 5, iax(IaxSubclass::AuthReq), &ar);
    assert!(kinds(&sent_to(&rec, start, a)).contains(&iax(IaxSubclass::Hangup)));
    far.ack_all(&mut n, &mut rec, T0 + 6, leg);
    n.tick(T0 + 20, &mut rec);
    let ev = drain(&mut n);
    assert!(
        ev.contains(&Event::LegDown {
            leg,
            reason: DownReason::AuthRequested
        }),
        "{ev:?}"
    );

    // Nobody answers: NEW retransmitted with back-off, then 30 s timeout.
    let leg = n
        .connect(
            T0,
            LinkTarget {
                node: "1998",
                addr: a,
            },
            LegRole::Transceive,
            &mut rec,
        )
        .unwrap();
    let start = rec.0.len();
    let mut t = T0;
    while t < T0 + LINK_SETUP_TIMEOUT_MS + 100 {
        t += 20;
        n.tick(t, &mut rec);
    }
    let news = rec.0[start..]
        .iter()
        .filter(|(to, d)| *to == a && matches!(Frame::parse(d), Ok(Frame::Full(f)) if f.kind == iax(IaxSubclass::New) && f.retransmit))
        .count();
    assert!((6..=12).contains(&news), "{news} NEW retransmissions");
    let ev = drain(&mut n);
    assert!(
        ev.contains(&Event::LegDown {
            leg,
            reason: DownReason::SetupTimeout
        }),
        "{ev:?}"
    );
    assert_eq!(n.snapshot().calls, 0);
    // Bad targets.
    assert_eq!(
        n.connect(
            T0,
            LinkTarget {
                node: "1997",
                addr: a
            },
            LegRole::Transceive,
            &mut rec
        ),
        Err(ConnectError::InvalidNode)
    );
    assert_eq!(
        n.connect(
            T0,
            LinkTarget {
                node: "19x8",
                addr: a
            },
            LegRole::Transceive,
            &mut rec
        ),
        Err(ConnectError::InvalidNode)
    );
}

/// Brings an outbound link to `node` Up and returns (leg, far end).
fn link_up(
    n: &mut Node<TestAuth>,
    rec: &mut Rec,
    now: u64,
    node: &'static str,
    last: u8,
    role: LegRole,
) -> (LegId, Far) {
    let a = addr(last, 4569);
    let leg = n
        .connect(now, LinkTarget { node, addr: a }, role, rec)
        .unwrap();
    let mut far = Far::new(a, 9000 + u16::from(last));
    far.calltoken(n, rec, now, leg.0);
    far.answer(n, rec, now, leg.0);
    (leg, far)
}

#[test]
fn monitor_link_gets_no_audio_but_is_heard() {
    let mut n = link_node();
    n.auth.mode.set(1);
    let mut rec = Rec::default();
    let (mleg, mut mfar) = link_up(&mut n, &mut rec, T0, "1998", 98, LegRole::MonitorOnly);
    let mut c = Client::new(addr(1, 4569), 1);
    connect(&mut n, &mut c, &mut rec, T0);
    // No telemetry to the monitored node (link pcap 485-493).
    let t = texts(&sent_to(&rec, 0, mfar.peer.addr));
    assert_eq!(t[0], "!NEWKEY1!");
    assert!(t.iter().all(|s| !s.starts_with("T ")), "{t:?}");
    // The client talks: nothing reaches the monitored node.
    let start = rec.0.len();
    talk(&mut n, &mut c, &mut rec, T0 + 20, 20, 20, 3000);
    assert!(heard(&rec, start, mfar.peer.addr).is_empty());
    assert!(controls(&rec, start, mfar.peer.addr).is_empty());
    // The monitored node talks: the client hears it.
    let start = rec.0.len();
    for i in 0..20u32 {
        let now = T0 + 2_000 + u64::from(i) * 20;
        let p = [ulaw::encode(2000); FRAME_SAMPLES];
        let d = if i == 0 {
            mfar.peer.full(FrameKind::Voice(format::ULAW), 5_000, &p)
        } else {
            Frame::Mini(MiniFrame {
                src_call: mfar.peer.src,
                timestamp: (5_000 + i * 20) as u16,
                payload: &p,
            })
            .to_vec()
            .unwrap()
        };
        n.handle_datagram(now, mfar.peer.addr, &d, &mut rec);
        n.tick(now, &mut rec);
    }
    assert!(heard(&rec, start, c.addr)
        .iter()
        .any(|s| (s - 2000).abs() < 200));
    let snap = n.snapshot();
    let l = snap.legs.iter().find(|l| l.leg == mleg).unwrap();
    assert_eq!(l.mode, LegMode::MONITOR);
    assert_eq!(l.role, LegRole::MonitorOnly);
    // The client's link list shows the monitor link with R.
    let cl = texts(&sent_to(&rec, 0, c.addr));
    assert!(cl.contains(&"L R1998".to_string()), "{cl:?}");
}

#[test]
fn remote_hangup_sends_remdisc_to_other_links() {
    let mut n = link_node();
    let mut rec = Rec::default();
    let (_a, mut fa) = link_up(&mut n, &mut rec, T0, "1998", 98, LegRole::Transceive);
    let (b, mut fb) = link_up(&mut n, &mut rec, T0, "1999", 99, LegRole::Transceive);
    let t = texts(&sent_to(&rec, 0, fa.peer.addr));
    // 1998 saw the second link come up: COMPLETE, list, CONNECTED.
    assert!(
        t.contains(&"T 1997 CONNECTED,1997,1999".to_string()),
        "{t:?}"
    );
    assert!(t.contains(&"L T1999".to_string()), "{t:?}");
    drain(&mut n);
    let start = rec.0.len();
    fb.send(
        &mut n,
        &mut rec,
        T0 + 100,
        iax(IaxSubclass::Hangup),
        &[ie::id::CAUSECODE, 1, 0],
    );
    let ev = drain(&mut n);
    assert!(ev.contains(&Event::LegDown {
        leg: b,
        reason: DownReason::PeerHangup
    }));
    let t = texts(&sent_to(&rec, start, fa.peer.addr));
    assert_eq!(t, vec!["T 1997 REMDISC,1999", "L "]);
    let _ = &mut fa;
}

#[test]
fn dtmf_commands_from_a_client() {
    let mut n = link_node();
    let mut table = StaticLookup::new();
    table.insert("1998", addr(98, 4569));
    n.set_lookup(alloc::boxed::Box::new(table));
    let mut rec = Rec::default();
    let mut c = Client::new(addr(1, 4569), 1);
    let cl = connect(&mut n, &mut c, &mut rec, T0); // MD5 client: may command
    drain(&mut n);
    let dial = |n: &mut Node<TestAuth>, c: &mut Client, rec: &mut Rec, t: u64, s: &str| {
        for (i, d) in s.chars().enumerate() {
            let f = c.full(FrameKind::DtmfEnd(d as u32), 100 + i as u32, &[]);
            n.handle_datagram(t + i as u64 * 200, c.addr, &f, rec);
        }
    };
    // *3 1998 then a 1.5 s pause.
    dial(&mut n, &mut c, &mut rec, T0 + 100, "*31998");
    assert_eq!(n.snapshot().connecting, vec![]);
    n.tick(T0 + 1_100 + NODE_PAUSE_MS, &mut rec);
    let snap = n.snapshot();
    assert_eq!(snap.connecting.len(), 1);
    assert_eq!(snap.connecting[0].1, "1998");
    let ev = drain(&mut n);
    assert!(ev.iter().any(|e| matches!(e, Event::DtmfCommand { leg, digits, result: Ok(_) } if *leg == cl && digits == "*31998")), "{ev:?}");
    // No DTMF goes anywhere but the node.
    assert!(rec.0.iter().all(|(_, d)| !matches!(Frame::parse(d), Ok(Frame::Full(f)) if matches!(f.kind, FrameKind::DtmfEnd(_)))));
    // *70: status event.
    dial(&mut n, &mut c, &mut rec, T0 + 5_000, "*70");
    let ev = drain(&mut n);
    assert!(
        ev.iter()
            .any(|e| matches!(e, Event::Status { text, .. } if text.starts_with("node 1997: "))),
        "{ev:?}"
    );
    // Unknown node.
    dial(&mut n, &mut c, &mut rec, T0 + 6_000, "*3555555");
    let ev = drain(&mut n);
    assert!(
        ev.iter().any(
            |e| matches!(e, Event::DtmfCommand { result: Err(r), .. } if r.contains("not found"))
        ),
        "{ev:?}"
    );
    // *1 1998 disconnects the pending link.
    dial(&mut n, &mut c, &mut rec, T0 + 7_000, "*11998");
    n.tick(T0 + 9_600, &mut rec);
    assert!(n.snapshot().connecting.is_empty());
    drain(&mut n);
    // Forbidden: no commands.
    assert!(n.set_may_command(cl, false));
    dial(&mut n, &mut c, &mut rec, T0 + 10_000, "*31998");
    n.tick(T0 + 13_000, &mut rec);
    let ev = drain(&mut n);
    assert!(
        !ev.iter().any(|e| matches!(e, Event::DtmfCommand { .. })),
        "{ev:?}"
    );
    assert!(n.snapshot().connecting.is_empty());
}

#[test]
fn accepted_legs_cannot_command_and_pending_auth_is_announced() {
    let mut n = link_node();
    n.auth.mode.set(1); // Accept without password
    let mut table = StaticLookup::new();
    table.insert("1998", addr(98, 4569));
    n.set_lookup(alloc::boxed::Box::new(table));
    let mut rec = Rec::default();
    let mut c = Client::new(addr(1, 4569), 1);
    connect(&mut n, &mut c, &mut rec, T0);
    for (i, d) in "*31998".chars().enumerate() {
        let f = c.full(FrameKind::DtmfEnd(d as u32), 100 + i as u32, &[]);
        n.handle_datagram(T0 + 10, c.addr, &f, &mut rec);
    }
    n.tick(T0 + 5_000, &mut rec);
    assert!(n.snapshot().connecting.is_empty());
    assert!(!n.snapshot().legs[0].may_command);
    // Pending decisions are announced.
    n.auth.mode.set(3);
    let mut p = Client::new(addr(2, 4569), 2);
    let t = get_token(&mut n, &mut p, &mut rec, T0);
    let d = p.new_frame(Some(&t), format::ULAW);
    drain(&mut n);
    n.handle_datagram(T0, p.addr, &d, &mut rec);
    let ev = drain(&mut n);
    assert!(
        matches!(&ev[..], [Event::AuthPending { ticket: AuthTicket(42), username, .. }] if username == "example-client"),
        "{ev:?}"
    );
}

/// Regression: when a talker unkeyed, its jitter buffer went idle inside
/// the same mix frame, so the talker was sent one frame of "the others"
/// (silence) and then UNKEY + CNG, about 1 s before an echo leg's real
/// playback. A lone talker must hear nothing at all.
#[test]
fn talker_gets_no_stray_frame_when_it_unkeys() {
    let mut n = node(TestAuth::default());
    n.auth.mode.set(1);
    let mut rec = Rec::default();
    let mut a = Client::new(addr(1, 4569), 1);
    connect(&mut n, &mut a, &mut rec, T0);
    let local = n.add_local_leg().unwrap();
    let start = rec.0.len();
    talk(&mut n, &mut a, &mut rec, T0 + 20, 20, 25, 3000);
    let unkey = a.full(ctl(ControlSubclass::Unkey), 600, &[]);
    n.handle_datagram(T0 + 520, a.addr, &unkey, &mut rec);
    for i in 0..60 {
        n.tick(T0 + 540 + i * 20, &mut rec);
        while n.local_pull(local).is_some() {}
    }
    assert!(
        heard(&rec, start, a.addr).is_empty(),
        "stray voice to the talker"
    );
    assert!(
        controls(&rec, start, a.addr).is_empty(),
        "stray UNKEY to the talker"
    );
}

/// CONTROL UNKEY ends the talker's jitter buffer without concealment: an
/// intended end of transmission is neither concealed nor lost. A spurt
/// that just stops (no UNKEY) is concealed and decays.
#[test]
fn unkey_ends_the_jitter_buffer_without_concealment() {
    for unkey in [true, false] {
        let mut n = node(TestAuth::default());
        n.auth.mode.set(1);
        let mut rec = Rec::default();
        let mut a = Client::new(addr(1, 4569), 1);
        connect(&mut n, &mut a, &mut rec, T0);
        talk(&mut n, &mut a, &mut rec, T0 + 20, 20, 25, 3000);
        if unkey {
            let d = a.full(ctl(ControlSubclass::Unkey), 520, &[]);
            n.handle_datagram(T0 + 520, a.addr, &d, &mut rec);
        }
        for i in 0..60 {
            n.tick(T0 + 540 + i * 20, &mut rec);
        }
        let snap = n.snapshot();
        let leg = snap.legs.iter().find(|l| l.peer == Some(a.addr)).unwrap();
        let j = leg.jitter;
        assert_eq!((j.received, j.lost, j.late), (25, 0, 0), "{j:?}");
        assert_eq!(
            j.concealed,
            if unkey { 0 } else { 3 },
            "unkey={unkey}: {j:?}"
        );
        assert!(!leg.rx_keyed);
    }
}
mod announce;
mod codec;
mod startup;
/// Maintenance (a firmware update, a Bluetooth window): new calls and links
/// are refused with a REJECT the caller can show; calls already up stay up;
/// lifting it lets calls in again.
#[test]
fn refuse_new_rejects_new_calls_and_links_but_keeps_existing_ones() {
    let mut n = link_node();
    n.auth.mode.set(1);
    let mut rec = Rec::default();
    assert_eq!(n.active_calls(), 0);
    let mut a = Client::new(addr(1, 4569), 1);
    connect(&mut n, &mut a, &mut rec, T0);
    assert_eq!(n.active_calls(), 1);

    n.set_refuse_new(true);
    assert!(n.refusing_new());
    assert!(n.snapshot().refusing_new);
    // A new caller, with a valid token: a stateless REJECT "maintenance".
    let mut b = Client::new(addr(2, 4569), 2);
    let t = get_token(&mut n, &mut b, &mut rec, T0 + 100);
    let start = rec.0.len();
    let d = b.new_frame(Some(&t), format::ULAW);
    n.handle_datagram(T0 + 100, b.addr, &d, &mut rec);
    let fs = b.take(&rec, start);
    assert_eq!(kinds(&fs), vec![iax(IaxSubclass::Reject)]);
    assert_eq!(
        ie::find(fs[0].payload, ie::id::CAUSECODE).unwrap().data,
        &[Q850_TEMPORARY_FAILURE]
    );
    assert_eq!(
        ie::find(fs[0].payload, ie::id::CAUSE).unwrap().data,
        CAUSE_MAINTENANCE.as_bytes()
    );
    assert!(drain(&mut n).contains(&Event::CallRejected {
        from: b.addr,
        reason: CallRejectReason::Maintenance
    }));
    // No outbound link either.
    let target = LinkTarget {
        node: "1998",
        addr: addr(98, 4569),
    };
    assert_eq!(
        n.connect(T0 + 200, target, LegRole::Transceive, &mut rec),
        Err(ConnectError::Maintenance)
    );
    // The call that was up is still up, and counts as active.
    assert_eq!(n.snapshot().legs.len(), 1);
    assert_eq!(n.active_calls(), 1);

    n.set_refuse_new(false);
    assert!(!n.snapshot().refusing_new);
    let mut c = Client::new(addr(3, 4569), 3);
    connect(&mut n, &mut c, &mut rec, T0 + 300);
    assert_eq!(n.snapshot().legs.len(), 2);
    assert!(n
        .connect(T0 + 400, target, LegRole::Transceive, &mut rec)
        .is_ok());
    assert_eq!(n.active_calls(), 3, "a link being set up counts");
}

#[test]
fn news_from_the_internet_are_counted_and_lan_ones_are_not() {
    let mut n = node(TestAuth::default());
    let mut rec = Rec::default();
    let mut lan = Client::new(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 5)), 4569),
        0x1111,
    );
    let d = lan.new_frame(None, format::ULAW);
    n.handle_datagram(T0, lan.addr, &d, &mut rec);
    assert_eq!(n.snapshot().counters.inbound_from_internet, 0);
    let mut c = Client::new(addr(7, 4569), 0x2222);
    let d = c.new_frame(None, format::ULAW);
    n.handle_datagram(T0 + 10, c.addr, &d, &mut rec);
    assert_eq!(n.snapshot().counters.inbound_from_internet, 1);
}

#[test]
fn internet_addresses() {
    use crate::node::is_internet_address as inet;
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    for a in [
        "198.51.100.7",
        "8.8.8.8",
        "2001:db8::1",
        "::ffff:203.0.113.9",
    ] {
        assert!(inet(ip(a)), "{a}");
    }
    for a in [
        "10.0.0.1",
        "172.16.0.1",
        "192.168.0.1",
        "100.64.0.1",
        "100.127.255.254",
        "127.0.0.1",
        "169.254.1.1",
        "0.0.0.0",
        "224.0.0.1",
        "255.255.255.255",
        "::1",
        "::",
        "fd00::1",
        "fe80::1",
        "ff02::1",
        "::ffff:192.168.1.1",
    ] {
        assert!(!inet(ip(a)), "{a}");
    }
    assert!(inet(ip("100.128.0.1")) && inet(ip("100.63.255.255")));
}

#[test]
fn local_leg_dtmf_commands_are_off_until_allowed() {
    let mut n = node(TestAuth::default());
    let mut rec = Rec::default();
    let local = n.add_local_leg().unwrap();
    assert!(!n.snapshot().legs[0].may_command);
    // Digits are reported, but no command runs.
    for (i, d) in "*70".chars().enumerate() {
        assert!(n.local_dtmf(T0 + i as u64 * 200, local, d, &mut rec));
    }
    n.tick(T0 + 10_000, &mut rec);
    let ev = drain(&mut n);
    let digits: String = ev
        .iter()
        .filter_map(|e| match e {
            Event::Dtmf { leg, digit } if *leg == local => Some(*digit),
            _ => None,
        })
        .collect();
    assert_eq!(digits, "*70");
    assert!(
        !ev.iter()
            .any(|e| matches!(e, Event::DtmfCommand { .. } | Event::Status { .. })),
        "{ev:?}"
    );
    // Allowed: the same digits run *70.
    assert!(n.set_may_command(local, true));
    assert!(n.snapshot().legs[0].may_command);
    for (i, d) in "*70".chars().enumerate() {
        n.local_dtmf(T0 + 20_000 + i as u64 * 200, local, d, &mut rec);
    }
    let ev = drain(&mut n);
    assert!(
        ev.iter()
            .any(|e| matches!(e, Event::Status { leg, .. } if *leg == local)),
        "{ev:?}"
    );
    // A pause ends an unfinished node number on the local leg too.
    for (i, d) in "*31998".chars().enumerate() {
        n.local_dtmf(T0 + 30_000 + i as u64 * 200, local, d, &mut rec);
    }
    n.tick(T0 + 30_000 + 1_000 + NODE_PAUSE_MS, &mut rec);
    let ev = drain(&mut n);
    assert!(
        ev.iter().any(|e| matches!(
            e,
            Event::DtmfCommand { leg, digits, .. } if *leg == local && digits == "*31998"
        )),
        "{ev:?}"
    );
    // Forbidding again drops a half-entered command; unknown legs refuse.
    n.local_dtmf(T0 + 40_000, local, '*', &mut rec);
    assert!(n.set_may_command(local, false));
    n.tick(T0 + 50_000, &mut rec);
    assert!(!drain(&mut n)
        .iter()
        .any(|e| matches!(e, Event::DtmfCommand { .. })));
    assert!(!n.local_dtmf(T0, LegId(9_999), '1', &mut rec));
}
