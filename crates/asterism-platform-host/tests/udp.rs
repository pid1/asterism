//! End-to-end over real UDP sockets: the host runs on an ephemeral port and
//! scripted clients go through call token, MD5, ACCEPT/ANSWER, voice both
//! ways and HANGUP.

use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use asterism_core::frame::{ControlSubclass, IaxSubclass};
use asterism_core::ie::{self, Ie};
use asterism_core::{auth, format, ulaw, Frame, FrameKind, FullFrame, MiniFrame};
use asterism_platform_host::{Host, HostConfig, HostOptions, StaticValidator};

struct Running {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn start(toml: &str, validator: Option<StaticValidator>) -> Running {
    let cfg = HostConfig::from_toml(toml).unwrap();
    let opts = HostOptions::default();
    let mut host = match validator {
        Some(v) => Host::with_validator(&cfg, opts, Box::new(v)).unwrap(),
        None => Host::new(&cfg, opts).unwrap(),
    };
    let addr = host.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    let thread = std::thread::spawn(move || host.run(&s).unwrap());
    Running {
        addr,
        stop,
        thread: Some(thread),
    }
}

/// An owned copy of a received frame.
#[derive(Debug, Clone)]
enum Rx {
    Full {
        kind: FrameKind,
        ts: u32,
        retransmit: bool,
        payload: Vec<u8>,
    },
    Mini {
        payload: Vec<u8>,
    },
}

struct Client {
    sock: UdpSocket,
    node: SocketAddr,
    src: u16,
    dst: u16,
    oseq: u8,
    iseq: u8,
    start: Instant,
}

impl Client {
    fn new(node: SocketAddr, src: u16) -> Self {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        Client {
            sock,
            node,
            src,
            dst: 0,
            oseq: 0,
            iseq: 0,
            start: Instant::now(),
        }
    }

    fn ts(&self) -> u32 {
        self.start.elapsed().as_millis() as u32
    }

    fn send_full(&mut self, kind: FrameKind, ts: u32, payload: &[u8]) {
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
        if kind != FrameKind::Iax(IaxSubclass::Ack) {
            self.oseq = self.oseq.wrapping_add(1);
        }
        self.sock
            .send_to(&Frame::Full(f).to_vec().unwrap(), self.node)
            .unwrap();
    }

    fn send_mini(&mut self, ts: u16, payload: &[u8]) {
        let m = MiniFrame {
            src_call: self.src,
            timestamp: ts,
            payload,
        };
        self.sock
            .send_to(&Frame::Mini(m).to_vec().unwrap(), self.node)
            .unwrap();
    }

    /// Receives for `ms`, ACKing every in-order sequenced full frame.
    fn recv_for(&mut self, ms: u64) -> Vec<Rx> {
        let end = Instant::now() + Duration::from_millis(ms);
        let mut got = Vec::new();
        let mut buf = [0u8; 2048];
        while Instant::now() < end {
            let Ok((n, _)) = self.sock.recv_from(&mut buf) else {
                continue;
            };
            match Frame::parse(&buf[..n]) {
                Ok(Frame::Full(f)) => {
                    let unsequenced = matches!(
                        f.kind,
                        FrameKind::Iax(IaxSubclass::Ack | IaxSubclass::Inval | IaxSubclass::Vnak)
                    );
                    if f.src_call != 0 {
                        self.dst = f.src_call;
                        if !unsequenced && f.oseqno == self.iseq {
                            self.iseq = self.iseq.wrapping_add(1);
                            let reply_free = matches!(
                                f.kind,
                                FrameKind::Iax(
                                    IaxSubclass::Ping | IaxSubclass::LagRq | IaxSubclass::AuthReq
                                )
                            );
                            if !reply_free {
                                self.send_full(FrameKind::Iax(IaxSubclass::Ack), f.timestamp, &[]);
                            } else if f.kind == FrameKind::Iax(IaxSubclass::Ping) {
                                self.send_full(FrameKind::Iax(IaxSubclass::Pong), f.timestamp, &[]);
                            } else if f.kind == FrameKind::Iax(IaxSubclass::LagRq) {
                                self.send_full(
                                    FrameKind::Iax(IaxSubclass::LagRp),
                                    f.timestamp,
                                    &[],
                                );
                            }
                        }
                    }
                    got.push(Rx::Full {
                        kind: f.kind,
                        ts: f.timestamp,
                        retransmit: f.retransmit,
                        payload: f.payload.to_vec(),
                    });
                }
                Ok(Frame::Mini(m)) => got.push(Rx::Mini {
                    payload: m.payload.to_vec(),
                }),
                _ => {}
            }
        }
        got
    }

    fn fulls(rx: &[Rx]) -> Vec<FrameKind> {
        rx.iter()
            .filter_map(|r| match r {
                Rx::Full {
                    kind,
                    retransmit: false,
                    ..
                } => Some(*kind),
                _ => None,
            })
            .collect()
    }

    fn new_ies(
        &self,
        user: &str,
        called: &str,
        calling: &str,
        name: &str,
        token: &[u8],
    ) -> Vec<u8> {
        let mut v = vec![
            Ie::Version(2),
            Ie::CalledNumber(called),
            Ie::Username(user),
            Ie::Capability(format::ULAW),
            Ie::Format(format::ULAW),
        ];
        if !calling.is_empty() {
            v.push(Ie::CallingNumber(calling));
        }
        if !name.is_empty() {
            v.push(Ie::CallingName(name));
        }
        v.push(Ie::CallToken(token));
        ie::encode_to_vec(&v).unwrap()
    }

    /// Token dance, then NEW with the token, then AUTHREP. Returns what the
    /// node sent after the AUTHREP.
    fn login(
        &mut self,
        user: &str,
        secret: &str,
        called: &str,
        calling: &str,
        name: &str,
        wait_ms: u64,
    ) -> Vec<Rx> {
        let p = self.new_ies(user, called, calling, name, &[]);
        self.oseq = 0;
        self.send_full(FrameKind::Iax(IaxSubclass::New), 0, &p);
        let rx = self.recv_for(200);
        let token = rx
            .iter()
            .find_map(|r| match r {
                Rx::Full {
                    kind: FrameKind::Iax(IaxSubclass::CallToken),
                    payload,
                    ..
                } => Some(ie::find(payload, ie::id::CALLTOKEN).unwrap().data.to_vec()),
                _ => None,
            })
            .expect("CALLTOKEN reply");
        // Most clients restart sequence numbers and clock for the re-sent NEW.
        self.oseq = 0;
        self.iseq = 0;
        self.dst = 0;
        self.start = Instant::now();
        let p = self.new_ies(user, called, calling, name, &token);
        self.send_full(FrameKind::Iax(IaxSubclass::New), 0, &p);
        let rx = self.recv_for(200);
        assert_eq!(
            Self::fulls(&rx),
            vec![
                FrameKind::Iax(IaxSubclass::Ack),
                FrameKind::Iax(IaxSubclass::AuthReq)
            ]
        );
        let challenge = rx
            .iter()
            .find_map(|r| match r {
                Rx::Full {
                    kind: FrameKind::Iax(IaxSubclass::AuthReq),
                    payload,
                    ..
                } => Some(ie::find(payload, ie::id::CHALLENGE).unwrap().data.to_vec()),
                _ => None,
            })
            .unwrap();
        let r = auth::md5_response(&challenge, secret.as_bytes());
        let p = ie::encode_to_vec(&[Ie::Md5Result(r.as_str())]).unwrap();
        let ts = self.ts();
        self.send_full(FrameKind::Iax(IaxSubclass::AuthRep), ts, &p);
        self.recv_for(wait_ms)
    }

    fn talk(&mut self, frames: u32, level: i16, peer: &mut Client) -> Vec<Rx> {
        let payload = [ulaw::encode(level); 160];
        let ts0 = (self.ts() / 20 + 1) * 20;
        let mut heard = Vec::new();
        for i in 0..frames {
            let ts = ts0 + i * 20;
            if i == 0 {
                self.send_full(FrameKind::Voice(format::ULAW), ts, &payload);
            } else {
                self.send_mini(ts as u16, &payload);
            }
            heard.extend(peer.recv_for(20));
        }
        heard.extend(peer.recv_for(400));
        heard
    }
}

const CONFIG: &str = r#"
bind = "127.0.0.1"
port = 0
node = 123456
auth = "iaxclient"

[[client]]
username = "alpha"
secret = "alpha-secret-not-real-0123456789"

[[client]]
username = "bravo"
secret = "bravo-secret-not-real-0123456789"
"#;

fn voice_levels(rx: &[Rx]) -> Vec<i16> {
    rx.iter()
        .filter_map(|r| match r {
            Rx::Full {
                kind: FrameKind::Voice(_),
                retransmit: false,
                payload,
                ..
            }
            | Rx::Mini { payload } => payload.first().map(|b| ulaw::decode(*b)),
            _ => None,
        })
        .collect()
}

#[test]
fn two_clients_talk_over_udp() {
    let host = start(CONFIG, None);
    let mut a = Client::new(host.addr, 0x101);
    let rx = a.login(
        "alpha",
        "alpha-secret-not-real-0123456789",
        "123456",
        "",
        "",
        300,
    );
    let k = Client::fulls(&rx);
    assert_eq!(
        k[..5],
        [
            FrameKind::Iax(IaxSubclass::Ack),
            FrameKind::Iax(IaxSubclass::Accept),
            FrameKind::Control(ControlSubclass::Answer),
            FrameKind::Text(0),
            FrameKind::Text(0)
        ],
        "{k:?}"
    );
    let mut b = Client::new(host.addr, 0x202);
    let rx = b.login(
        "bravo",
        "bravo-secret-not-real-0123456789",
        "123456",
        "",
        "",
        300,
    );
    assert!(Client::fulls(&rx).contains(&FrameKind::Control(ControlSubclass::Answer)));
    // A gets the updated link list.
    let rx = a.recv_for(200);
    assert!(rx.iter().any(|r| matches!(
        r,
        Rx::Full { kind: FrameKind::Text(0), payload, .. } if payload == b"L Tbravo\0"
    )));

    // A talks, B hears: a full voice frame, then minis, at A's level; then
    // UNKEY and CNG.
    let heard = a.talk(25, 4000, &mut b);
    let levels = voice_levels(&heard);
    assert!(levels.len() >= 15, "{} frames", levels.len());
    assert!(matches!(
        heard.iter().find(|r| matches!(
            r,
            Rx::Full {
                kind: FrameKind::Voice(_),
                ..
            } | Rx::Mini { .. }
        )),
        Some(Rx::Full { .. })
    ));
    let loud = levels.iter().filter(|l| (**l - 4000).abs() < 300).count();
    assert!(loud >= 15, "{levels:?}");
    let k = Client::fulls(&heard);
    let unkey = k
        .iter()
        .position(|k| *k == FrameKind::Control(ControlSubclass::Unkey))
        .expect("UNKEY");
    assert_eq!(k.get(unkey + 1), Some(&FrameKind::Cng(0)));
    assert!(!k.contains(&FrameKind::Control(ControlSubclass::Key)));

    // B talks, A hears.
    let heard = b.talk(25, -6000, &mut a);
    let loud = voice_levels(&heard)
        .iter()
        .filter(|l| (**l + 6000).abs() < 400)
        .count();
    assert!(loud >= 15);

    // A hangs up: ACKed.
    let ts = a.ts();
    a.send_full(FrameKind::Iax(IaxSubclass::Hangup), ts, &[]);
    let rx = a.recv_for(200);
    assert!(rx.iter().any(|r| matches!(
        r,
        Rx::Full { kind: FrameKind::Iax(IaxSubclass::Ack), ts: t, .. } if *t == ts
    )));
    // B's link list no longer shows A.
    let rx = b.recv_for(200);
    assert!(rx.iter().any(|r| matches!(
        r,
        Rx::Full { kind: FrameKind::Text(0), payload, .. } if payload == b"L \0"
    )));
}

#[test]
fn wrong_password_is_rejected_over_udp() {
    let host = start(CONFIG, None);
    let mut a = Client::new(host.addr, 0x303);
    let rx = a.login("alpha", "wrong", "123456", "", "", 300);
    assert_eq!(
        Client::fulls(&rx),
        vec![
            FrameKind::Iax(IaxSubclass::Ack),
            FrameKind::Iax(IaxSubclass::Reject)
        ]
    );
    let mut u = Client::new(host.addr, 0x304);
    let rx = u.login("nobody", "whatever", "123456", "", "", 300);
    assert_eq!(
        Client::fulls(&rx),
        vec![
            FrameKind::Iax(IaxSubclass::Ack),
            FrameKind::Iax(IaxSubclass::Reject)
        ]
    );
}

const ASL_PUBLIC: &str = r#"
port = 0
node = 123456
auth = ["asl-public", "iaxclient"]

[[client]]
username = "alpha"
secret = "alpha-secret-not-real-0123456789"
"#;

#[test]
fn asl_public_login_uses_the_validator() {
    // Static validator only: tests never contact ASL's service.
    let host = start(ASL_PUBLIC, Some(StaticValidator(Ok("OHYESN0CALL".into()))));
    let mut w = Client::new(host.addr, 0x401);
    let rx = w.login(
        "allstar-public",
        "allstar",
        "s",
        "123456",
        "faketoken/N0CALL",
        400,
    );
    let k = Client::fulls(&rx);
    assert_eq!(
        k[..3],
        [
            FrameKind::Iax(IaxSubclass::Ack),
            FrameKind::Iax(IaxSubclass::Accept),
            FrameKind::Control(ControlSubclass::Answer)
        ],
        "{k:?}"
    );
    // The web client is listed by callsign, never by token.
    let mut a = Client::new(host.addr, 0x402);
    let rx = a.login(
        "alpha",
        "alpha-secret-not-real-0123456789",
        "123456",
        "",
        "",
        300,
    );
    assert!(
        rx.iter().any(|r| matches!(
            r,
            Rx::Full { kind: FrameKind::Text(0), payload, .. } if payload == b"L TN0CALL-P\0"
        )),
        "{rx:?}"
    );
}

#[test]
fn asl_public_refused_by_validator_or_mismatch() {
    for (answer, name) in [
        (Ok("OHNO".to_string()), "faketoken/N0CALL"),
        (Ok("OHYESN1CALL".to_string()), "faketoken/N0CALL"),
        (Err("offline".to_string()), "faketoken/N0CALL"),
    ] {
        let host = start(ASL_PUBLIC, Some(StaticValidator(answer)));
        let mut w = Client::new(host.addr, 0x501);
        let rx = w.login("allstar-public", "allstar", "s", "123456", name, 400);
        assert_eq!(
            Client::fulls(&rx),
            vec![
                FrameKind::Iax(IaxSubclass::Ack),
                FrameKind::Iax(IaxSubclass::Reject)
            ]
        );
    }
    // Wrong target node: rejected before any challenge.
    let host = start(ASL_PUBLIC, Some(StaticValidator(Ok("OHYESN0CALL".into()))));
    let mut w = Client::new(host.addr, 0x502);
    let p = w.new_ies("allstar-public", "s", "654321", "t/N0CALL", &[]);
    w.send_full(FrameKind::Iax(IaxSubclass::New), 0, &p);
    let rx = w.recv_for(200);
    let Some(Rx::Full { payload, .. }) = rx.first() else {
        panic!()
    };
    let token = ie::find(payload, ie::id::CALLTOKEN).unwrap().data.to_vec();
    w.oseq = 0;
    w.iseq = 0;
    w.dst = 0;
    let p = w.new_ies("allstar-public", "s", "654321", "t/N0CALL", &token);
    w.send_full(FrameKind::Iax(IaxSubclass::New), 0, &p);
    assert_eq!(
        Client::fulls(&w.recv_for(200)),
        vec![FrameKind::Iax(IaxSubclass::Reject)]
    );
}

// ---------------------------------------------------------------------------
// Node links between two hosts
// ---------------------------------------------------------------------------

fn free_port() -> u16 {
    UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct Linked {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<Host>,
}

fn start_host(toml: &str) -> (Linked, std::sync::mpsc::Sender<String>) {
    let cfg = HostConfig::from_toml(toml).unwrap();
    let mut host = Host::new(&cfg, HostOptions::default()).unwrap();
    let ctl = host.control_channel();
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    let thread = std::thread::spawn(move || {
        host.run(&s).unwrap();
        host
    });
    (Linked { stop, thread }, ctl)
}

fn finish(l: Linked) -> asterism_core::node::StatusSnapshot {
    l.stop.store(true, Ordering::Relaxed);
    l.thread.join().unwrap().node().snapshot()
}

/// Node 1997 links to node 1998 (asl-node auth, source IP checked) over
/// real sockets; both sides list each other and exchange link lists.
#[test]
fn two_hosts_link_with_asl_node_auth() {
    let (pa, pb) = (free_port(), free_port());
    let (a, ctl_a) = start_host(&format!(
        "node = 1997\nport = {pa}\nauth = \"asl-node\"\n[nodes]\n1998 = \"127.0.0.1:{pb}\"\n"
    ));
    let (b, _ctl_b) = start_host(&format!(
        "node = 1998\nport = {pb}\nauth = \"asl-node\"\n[nodes]\n1997 = \"127.0.0.1:{pa}\"\n"
    ));
    ctl_a.send("connect 1998 transceive".into()).unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    let sa = finish(a);
    let sb = finish(b);
    assert_eq!(sa.legs.len(), 1, "{sa:?}");
    assert_eq!(sa.legs[0].id, "1998");
    assert!(sa.legs[0].outbound);
    assert_eq!(sb.legs.len(), 1, "{sb:?}");
    assert_eq!(sb.legs[0].id, "1997");
    assert!(!sb.legs[0].outbound);
    // Each side got the other's (empty) link list.
    assert!(sa.legs[0].remote_links.is_empty());
}

/// The startup link over real sockets: placed without a command, listen
/// only by default, and placed again after the other node restarts.
#[test]
fn the_startup_link_comes_back_after_the_other_node_restarts() {
    let (pa, pb) = (free_port(), free_port());
    let a_toml = format!(
        "node = 1997\nport = {pa}\nstartup_link = \"1998\"\n[nodes]\n1998 = \"127.0.0.1:{pb}\"\n"
    );
    let b_toml = format!(
        "node = 1998\nport = {pb}\nauth = \"asl-node\"\n[nodes]\n1997 = \"127.0.0.1:{pa}\"\n"
    );
    let (a, _ctl_a) = start_host(&a_toml);
    let (b, ctl_b) = start_host(&b_toml);
    std::thread::sleep(Duration::from_secs(7));
    // The other side drops it, then is a new node at the same address.
    ctl_b.send("disconnect-all".into()).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let sb = finish(b);
    assert!(sb.legs.is_empty(), "it was up and was dropped: {sb:?}");
    assert!(sb.counters.tokens_issued >= 1, "{sb:?}");
    let (b, _ctl_b) = start_host(&b_toml);
    std::thread::sleep(Duration::from_secs(17));
    let (sa, sb) = (finish(a), finish(b));
    assert_eq!(sb.legs.len(), 1, "{sb:?}");
    assert_eq!(sb.legs[0].id, "1997");
    assert_eq!(sa.legs.len(), 1, "{sa:?}");
    assert!(sa.legs[0].outbound && !sa.legs[0].mode.send, "{sa:?}");
}

/// The target's table says 1997 lives elsewhere: the link is refused.
#[test]
fn source_ip_mismatch_is_refused() {
    let (pa, pb) = (free_port(), free_port());
    let (a, ctl_a) = start_host(&format!(
        "node = 1997\nport = {pa}\n[nodes]\n1998 = \"127.0.0.1:{pb}\"\n"
    ));
    let (b, _ctl_b) = start_host(&format!(
        "node = 1998\nport = {pb}\nauth = \"asl-node\"\n[nodes]\n1997 = \"192.0.2.7:4569\"\n"
    ));
    ctl_a.send("connect 1998".into()).unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    let sa = finish(a);
    let sb = finish(b);
    assert!(sa.legs.is_empty() && sa.connecting.is_empty(), "{sa:?}");
    assert!(sb.legs.is_empty(), "{sb:?}");
    assert!(sb.counters.auth_failures >= 1);
}

/// This machine's own private (RFC 1918) IPv4 address, if it has one: the
/// source address of a UDP socket connected towards a documentation
/// address (connecting a UDP socket sends nothing).
fn own_lan_ipv4() -> Option<std::net::Ipv4Addr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    match s.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(v4) if v4.is_private() => Some(v4),
        _ => None,
    }
}

/// Same NAT: node 1998's table entry on 1997 is 1997's own public address
/// (`public_ip`, a documentation address here), and 1998's NEW arrives from
/// this machine's LAN address. Accepted with `allow_same_nat` (the
/// default), refused with it off and when `public_ip` is unknown. Skips
/// (passes) on a machine with no private IPv4 address.
#[test]
fn same_nat_link_from_a_lan_address() {
    let Some(lan) = own_lan_ipv4() else {
        eprintln!("skipped: no private IPv4 address on this machine");
        return;
    };
    for (extra, expect_up) in [
        ("public_ip = \"203.0.113.5\"\n", true),
        (
            "public_ip = \"203.0.113.5\"\nallow_same_nat = false\n",
            false,
        ),
        ("", false),
    ] {
        let (pa, pb) = (free_port(), free_port());
        let (a, ctl_a) = start_host(&format!(
            "bind = \"{lan}\"\nnode = 1998\nport = {pa}\n[nodes]\n1997 = \"{lan}:{pb}\"\n"
        ));
        let (b, _ctl_b) = start_host(&format!(
            "bind = \"0.0.0.0\"\nnode = 1997\nport = {pb}\nauth = \"asl-node\"\n\
             [nodes]\n1998 = \"203.0.113.5:4569\"\n[asl_node]\n{extra}"
        ));
        ctl_a.send("connect 1997".into()).unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        let sa = finish(a);
        let sb = finish(b);
        if expect_up {
            assert_eq!(sb.legs.len(), 1, "{extra}: {sb:?}");
            assert_eq!(sb.legs[0].id, "1998");
            assert!(!sb.legs[0].outbound);
            assert_eq!(sa.legs.len(), 1, "{extra}: {sa:?}");
        } else {
            assert!(sb.legs.is_empty(), "{extra}: {sb:?}");
            assert!(sb.counters.auth_failures >= 1, "{extra}");
            assert!(sa.legs.is_empty(), "{extra}: {sa:?}");
        }
    }
}

/// With lookup = "dns", an inbound link from a node missing from [nodes]
/// waits for DNS (Event::AuthPending, resolved off the UDP thread) and is
/// refused when the record does not exist. `nodes.invalid` never resolves
/// (RFC 6761), so no real node record is queried.
#[test]
fn pending_dns_lookup_finishes_the_auth_decision() {
    let (pa, pb) = (free_port(), free_port());
    let (a, ctl_a) = start_host(&format!(
        "node = 1997\nport = {pa}\n[nodes]\n1998 = \"127.0.0.1:{pb}\"\n"
    ));
    let (b, _ctl_b) = start_host(&format!(
        "node = 1998\nport = {pb}\nauth = \"asl-node\"\nlookup = \"dns\"\ndns_domain = \"nodes.invalid\"\n"
    ));
    ctl_a.send("connect 1998".into()).unwrap();
    // dig answers NXDOMAIN at once, or gives up after 2 tries of 2 s.
    std::thread::sleep(Duration::from_secs(7));
    let sa = finish(a);
    let sb = finish(b);
    assert!(sb.legs.is_empty(), "{sb:?}");
    assert!(sb.counters.auth_failures >= 1, "{:?}", sb.counters);
    assert!(sa.legs.is_empty(), "{sa:?}");
}
