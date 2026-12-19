//! The orchestrator against in-process fake routers: a PCP, NAT-PMP and
//! UPnP IGD responder whose behaviour each test picks. Nothing leaves the
//! process; the clock is simulated.

mod common;

use asterism_portmap::upnp::SoapError;
use asterism_portmap::{
    natpmp, pcp, Config, ConfigError, FailReason, Mapping, PortMapper, Protocol, Status, Transmit,
};
use common::*;
use core::net::{Ipv4Addr, SocketAddrV4};

const GW: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 1);
const LAN: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 20);
const EXT: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 7);
const PORT: u16 = 4569;
const NONCE: [u8; 12] = [0x5a; 12];
const SVC: &str = "urn:schemas-upnp-org:service:WANIPConnection:1";
const H: u64 = 3_600_000;

#[derive(Clone, Copy, Debug, PartialEq)]
enum PcpMode {
    Silent,
    Ok,
    /// A NAT-PMP-only gateway's answer to a version-2 request.
    NatPmpOnly,
    Error(u8),
    OtherPort,
    Lifetime(u32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum NatMode {
    Silent,
    Ok,
    Error(u16),
    OtherPort,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum UpnpMode {
    Silent,
    Ok,
    /// Chunked description and SOAP replies.
    OkChunked,
    AddFault(u16),
    DescribeFails,
    /// Accepts the connection and never answers.
    Hangs,
    LocationElsewhere,
    ControlElsewhere,
    NoWanService,
    ExternalEmpty,
}

#[derive(Debug, Clone, PartialEq)]
enum Seen {
    PcpMap {
        lifetime: u32,
        nonce: [u8; 12],
        port: u16,
        suggested: u16,
        client: Ipv4Addr,
    },
    NatExt,
    NatMap {
        internal: u16,
        suggested: u16,
        lifetime: u32,
    },
    Ssdp,
    Get(String),
    Soap {
        action: String,
        body: String,
    },
}

enum Reply {
    Udp(SocketAddrV4, Vec<u8>),
    Http(u32, Option<Vec<u8>>),
}

struct Router {
    pcp: PcpMode,
    nat: NatMode,
    upnp: UpnpMode,
    /// When the router (re)started, ms; epochs count from here.
    boot_ms: u64,
    seen: Vec<(u64, Seen)>,
    /// Ports mapped (by any protocol): (protocol, external port).
    table: Vec<(Protocol, u16)>,
}

impl Router {
    fn new(pcp: PcpMode, nat: NatMode, upnp: UpnpMode) -> Self {
        Router {
            pcp,
            nat,
            upnp,
            boot_ms: 0,
            seen: Vec::new(),
            table: Vec::new(),
        }
    }

    fn epoch(&self, now: u64) -> u32 {
        ((now - self.boot_ms) / 1000) as u32
    }

    fn server() -> SocketAddrV4 {
        SocketAddrV4::new(GW, 5351)
    }

    fn set(&mut self, p: Protocol, port: u16, on: bool) {
        self.table.retain(|&(q, x)| !(q == p && x == port));
        if on {
            self.table.push((p, port));
        }
    }

    fn handle(&mut self, now: u64, t: &Transmit<'_>) -> Vec<Reply> {
        match *t {
            Transmit::Udp { to, data } if to == Self::server() => self.udp(now, data),
            Transmit::Udp { to, data } if to == asterism_portmap::upnp::SSDP_ADDR => {
                assert_eq!(data, asterism_portmap::upnp::MSEARCH.as_bytes());
                self.seen.push((now, Seen::Ssdp));
                let loc = match self.upnp {
                    UpnpMode::Silent => return vec![],
                    UpnpMode::LocationElsewhere => "http://192.168.1.99:5000/rootDesc.xml",
                    _ => "http://192.168.1.1:5000/rootDesc.xml",
                };
                // Another device on the LAN answers too; it must be ignored.
                let stranger = ssdp_reply("http://192.168.1.50:80/desc.xml");
                vec![
                    Reply::Udp(
                        SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 50), 1900),
                        stranger.into_bytes(),
                    ),
                    Reply::Udp(SocketAddrV4::new(GW, 1900), ssdp_reply(loc).into_bytes()),
                ]
            }
            Transmit::Udp { to, .. } => panic!("datagram to {to}: only the gateway or SSDP"),
            Transmit::Http { id, to, request } => {
                assert_eq!(*to.ip(), GW, "HTTP only to the gateway");
                let req = String::from_utf8(request.to_vec()).unwrap();
                self.http(now, id, &req)
            }
        }
    }

    fn udp(&mut self, now: u64, d: &[u8]) -> Vec<Reply> {
        let epoch = self.epoch(now);
        match d[0] {
            2 => {
                assert_eq!(d.len(), 60);
                assert_eq!(d[1], 1, "only MAP");
                let lifetime = u32::from_be_bytes(d[4..8].try_into().unwrap());
                let client = Ipv4Addr::new(d[20], d[21], d[22], d[23]);
                let nonce: [u8; 12] = d[24..36].try_into().unwrap();
                assert_eq!(d[36], 17, "UDP only");
                let port = u16::from_be_bytes([d[40], d[41]]);
                let suggested = u16::from_be_bytes([d[42], d[43]]);
                self.seen.push((
                    now,
                    Seen::PcpMap {
                        lifetime,
                        nonce,
                        port,
                        suggested,
                        client,
                    },
                ));
                let (result, ext_port, granted) = match self.pcp {
                    PcpMode::Silent => return vec![],
                    PcpMode::NatPmpOnly => {
                        let mut r = vec![0, 0x81, 0, 1];
                        r.extend_from_slice(&epoch.to_be_bytes());
                        return vec![Reply::Udp(Self::server(), r)];
                    }
                    PcpMode::Ok => (0, port, lifetime),
                    PcpMode::Lifetime(l) => (0, port, if lifetime == 0 { 0 } else { l }),
                    PcpMode::OtherPort => (0, port + 1, lifetime),
                    PcpMode::Error(c) => (c, 0, 30),
                };
                if result == 0 {
                    self.set(Protocol::Pcp, ext_port, granted > 0);
                }
                let mut r = vec![2, 0x81, 0, result];
                r.extend_from_slice(&granted.to_be_bytes());
                r.extend_from_slice(&epoch.to_be_bytes());
                r.extend_from_slice(&[0; 12]);
                r.extend_from_slice(&nonce);
                r.extend_from_slice(&[17, 0, 0, 0]);
                r.extend_from_slice(&port.to_be_bytes());
                r.extend_from_slice(&ext_port.to_be_bytes());
                r.extend_from_slice(&EXT.to_ipv6_mapped().octets());
                vec![Reply::Udp(Self::server(), r)]
            }
            0 => {
                let mut r = vec![0, 0x80 | d[1]];
                match (d[1], self.nat) {
                    (_, NatMode::Silent) => {
                        self.seen.push((
                            now,
                            if d[1] == 0 {
                                Seen::NatExt
                            } else {
                                Seen::NatMap {
                                    internal: 0,
                                    suggested: 0,
                                    lifetime: 0,
                                }
                            },
                        ));
                        return vec![];
                    }
                    (0, _) => {
                        self.seen.push((now, Seen::NatExt));
                        r.extend_from_slice(&0u16.to_be_bytes());
                        r.extend_from_slice(&epoch.to_be_bytes());
                        r.extend_from_slice(&EXT.octets());
                    }
                    (1, mode) => {
                        assert_eq!(d.len(), 12);
                        let internal = u16::from_be_bytes([d[4], d[5]]);
                        let suggested = u16::from_be_bytes([d[6], d[7]]);
                        let lifetime = u32::from_be_bytes(d[8..12].try_into().unwrap());
                        self.seen.push((
                            now,
                            Seen::NatMap {
                                internal,
                                suggested,
                                lifetime,
                            },
                        ));
                        if let NatMode::Error(c) = mode {
                            r.extend_from_slice(&c.to_be_bytes());
                            r.extend_from_slice(&epoch.to_be_bytes());
                            return vec![Reply::Udp(Self::server(), r)];
                        }
                        let ext = if mode == NatMode::OtherPort {
                            internal + 1
                        } else {
                            internal
                        };
                        self.set(Protocol::NatPmp, ext, lifetime > 0);
                        r.extend_from_slice(&0u16.to_be_bytes());
                        r.extend_from_slice(&epoch.to_be_bytes());
                        r.extend_from_slice(&internal.to_be_bytes());
                        r.extend_from_slice(&(if lifetime == 0 { 0 } else { ext }).to_be_bytes());
                        r.extend_from_slice(&lifetime.to_be_bytes());
                    }
                    _ => panic!("unexpected NAT-PMP opcode"),
                }
                vec![Reply::Udp(Self::server(), r)]
            }
            v => panic!("unexpected version {v}"),
        }
    }

    fn http(&mut self, now: u64, id: u32, req: &str) -> Vec<Reply> {
        let chunked = self.upnp == UpnpMode::OkChunked;
        let resp = |status: &str, body: &str| {
            if chunked {
                http_chunked(status, body, 17)
            } else {
                http(status, body)
            }
        };
        if let Some(rest) = req.strip_prefix("GET ") {
            let path = rest.split(' ').next().unwrap().to_string();
            assert!(req.contains("\r\nHost: 192.168.1.1:5000\r\n"));
            self.seen.push((now, Seen::Get(path)));
            let desc = match self.upnp {
                UpnpMode::DescribeFails => return vec![Reply::Http(id, None)],
                UpnpMode::Hangs => return vec![],
                UpnpMode::ControlElsewhere => {
                    DESCRIPTION.replace("/ctl/IPConn", "http://192.0.2.1:5000/ctl/IPConn")
                }
                UpnpMode::NoWanService => {
                    DESCRIPTION.replace("WANIPConnection:1", "WANIPConnection:9")
                }
                _ => DESCRIPTION.to_string(),
            };
            return vec![Reply::Http(id, Some(resp("200 OK", &desc)))];
        }
        assert!(req.starts_with("POST /ctl/IPConn HTTP/1.1\r\n"), "{req}");
        let action = req
            .lines()
            .find_map(|l| l.strip_prefix("SOAPAction: \""))
            .and_then(|a| a.split('#').nth(1))
            .unwrap()
            .trim_end_matches('"')
            .to_string();
        let body = req.split_once("\r\n\r\n").unwrap().1.to_string();
        self.seen.push((
            now,
            Seen::Soap {
                action: action.clone(),
                body: body.clone(),
            },
        ));
        let reply = match (action.as_str(), self.upnp) {
            ("AddPortMapping", UpnpMode::AddFault(c)) => {
                resp("500 Internal Server Error", &soap_fault(c, "Error"))
            }
            ("AddPortMapping", _) => {
                self.set(Protocol::Upnp, PORT, true);
                resp("200 OK", &soap_ok("AddPortMapping", SVC, ""))
            }
            ("DeletePortMapping", _) => {
                self.set(Protocol::Upnp, PORT, false);
                resp("200 OK", &soap_ok("DeletePortMapping", SVC, ""))
            }
            ("GetExternalIPAddress", m) => {
                let a = if m == UpnpMode::ExternalEmpty {
                    String::new()
                } else {
                    EXT.to_string()
                };
                resp(
                    "200 OK",
                    &soap_ok(
                        "GetExternalIPAddress",
                        SVC,
                        &format!("<NewExternalIPAddress>{a}</NewExternalIPAddress>"),
                    ),
                )
            }
            (a, _) => panic!("unexpected action {a}"),
        };
        vec![Reply::Http(id, Some(reply))]
    }

    fn count(&self, f: impl Fn(&Seen) -> bool) -> usize {
        self.seen.iter().filter(|(_, s)| f(s)).count()
    }
}

struct Sim {
    pm: PortMapper,
    r: Router,
    now: u64,
}

impl Sim {
    fn new(r: Router) -> Self {
        Self::with(r, |_| {})
    }

    fn with(r: Router, f: impl FnOnce(&mut Config)) -> Self {
        let mut cfg = Config::new(GW, LAN, PORT, NONCE);
        f(&mut cfg);
        let mut pm = PortMapper::new(cfg).unwrap();
        pm.start(0);
        let mut s = Sim { pm, r, now: 0 };
        s.pump();
        s
    }

    /// Sends what the mapper has and delivers the router's replies, until
    /// quiet.
    fn pump(&mut self) {
        for _ in 0..1000 {
            let mut replies = Vec::new();
            while let Some(t) = self.pm.poll(self.now) {
                replies.extend(self.r.handle(self.now, &t));
            }
            if replies.is_empty() {
                return;
            }
            for rep in replies {
                match rep {
                    Reply::Udp(from, d) => self.pm.handle_udp(self.now, from, &d),
                    Reply::Http(id, mut d) => self.pm.handle_http(self.now, id, d.as_deref_mut()),
                }
            }
        }
        panic!("mapper never went quiet");
    }

    /// Runs timers up to `t`.
    fn run_to(&mut self, t: u64) {
        while let Some(next) = self.pm.next_timeout() {
            if next > t {
                break;
            }
            self.now = self.now.max(next);
            self.pump();
        }
        self.now = t;
        self.pump();
    }

    /// Runs until `pred` holds; returns the time it did.
    fn run_until(&mut self, limit: u64, pred: impl Fn(Status) -> bool) -> u64 {
        loop {
            self.pump();
            if pred(self.pm.status()) {
                return self.now;
            }
            match self.pm.next_timeout() {
                Some(t) if t <= limit => self.now = self.now.max(t),
                _ => panic!("status {:?} at {} ms", self.pm.status(), self.now),
            }
        }
    }

    fn mapping(&self) -> Mapping {
        match self.pm.status() {
            Status::Mapped(m) => m,
            s => panic!("not mapped: {s:?}"),
        }
    }

    fn stop(&mut self) {
        self.pm.stop(self.now);
        self.pump();
        self.run_until(self.now + 60_000, |s| s == Status::Off);
        assert_eq!(self.pm.next_timeout(), None);
    }
}

fn is_mapped(s: Status) -> bool {
    matches!(s, Status::Mapped(_))
}

// ------------------------------------------------------------ fallback --

#[test]
fn pcp_maps_at_once() {
    let mut s = Sim::new(Router::new(PcpMode::Ok, NatMode::Ok, UpnpMode::Ok));
    let m = s.mapping();
    assert_eq!(m.protocol, Protocol::Pcp);
    assert_eq!(m.external_addr, Some(EXT));
    assert_eq!(m.external_port, PORT);
    assert_eq!(m.expires_at_ms, 7200 * 1000);
    assert!(!m.behind_another_nat());
    assert_eq!(
        s.r.seen,
        vec![(
            0,
            Seen::PcpMap {
                lifetime: 7200,
                nonce: NONCE,
                port: PORT,
                suggested: PORT,
                client: LAN
            }
        )]
    );
    assert_eq!(s.r.table, vec![(Protocol::Pcp, PORT)]);
    assert_eq!(
        s.pm.status().to_string(),
        "port mapping: PCP 203.0.113.7:4569"
    );
    s.stop();
}

#[test]
fn pcp_unsupported_version_falls_back_to_natpmp_at_once() {
    let mut s = Sim::new(Router::new(PcpMode::NatPmpOnly, NatMode::Ok, UpnpMode::Ok));
    let m = s.mapping();
    assert_eq!(s.now, 0, "no waiting for PCP retries");
    assert_eq!(m.protocol, Protocol::NatPmp);
    assert_eq!(m.external_addr, Some(EXT));
    assert_eq!(m.expires_at_ms, 7200 * 1000);
    assert_eq!(s.r.count(|x| matches!(x, Seen::PcpMap { .. })), 1);
    assert!(s.r.seen.contains(&(
        0,
        Seen::NatMap {
            internal: PORT,
            suggested: PORT,
            lifetime: 7200
        }
    )));
    s.stop();
}

#[test]
fn silent_pcp_then_natpmp() {
    let mut s = Sim::new(Router::new(PcpMode::Silent, NatMode::Ok, UpnpMode::Ok));
    assert_eq!(s.pm.status(), Status::Trying(Protocol::Pcp));
    let t = s.run_until(60_000, is_mapped);
    // PCP: sends at 0, 3 s, 9 s; gives up at 21 s.
    assert_eq!(t, 21_000);
    let pcp_times: Vec<u64> =
        s.r.seen
            .iter()
            .filter(|(_, x)| matches!(x, Seen::PcpMap { .. }))
            .map(|(t, _)| *t)
            .collect();
    assert_eq!(pcp_times, vec![0, 3_000, 9_000]);
    assert_eq!(s.mapping().protocol, Protocol::NatPmp);
}

#[test]
fn natpmp_retry_schedule() {
    let mut s = Sim::new(Router::new(
        PcpMode::NatPmpOnly,
        NatMode::Silent,
        UpnpMode::Ok,
    ));
    let t = s.run_until(10 * 60_000, is_mapped);
    let times: Vec<u64> =
        s.r.seen
            .iter()
            .filter(|(_, x)| *x == Seen::NatExt)
            .map(|(t, _)| *t)
            .collect();
    // RFC 6886 3.1: 250 ms doubling, nine tries, then 64 s.
    assert_eq!(
        times,
        vec![0, 250, 750, 1_750, 3_750, 7_750, 15_750, 31_750, 63_750]
    );
    assert_eq!(t, 127_750);
    assert_eq!(s.mapping().protocol, Protocol::Upnp);
}

#[test]
fn upnp_after_silent_pcp_and_natpmp() {
    let mut s = Sim::new(Router::new(PcpMode::Silent, NatMode::Silent, UpnpMode::Ok));
    let t = s.run_until(10 * 60_000, is_mapped);
    assert_eq!(t, 21_000 + 127_750);
    let m = s.mapping();
    assert_eq!(m.protocol, Protocol::Upnp);
    assert_eq!(m.external_addr, Some(EXT));
    assert_eq!(m.expires_at_ms, t + 7_200_000);
    let soap: Vec<&Seen> =
        s.r.seen
            .iter()
            .map(|(_, x)| x)
            .filter(|x| matches!(x, Seen::Soap { .. }))
            .collect();
    let Seen::Soap { action, body } = soap[0] else {
        unreachable!()
    };
    assert_eq!(action, "AddPortMapping");
    assert!(body.contains("<NewInternalClient>192.168.1.20</NewInternalClient>"));
    assert!(body.contains("<NewLeaseDuration>7200</NewLeaseDuration>"));
    assert!(
        body.contains("<NewPortMappingDescription>Asterism node 4569</NewPortMappingDescription>")
    );
    assert!(matches!(soap[1], Seen::Soap { action, .. } if action == "GetExternalIPAddress"));
    assert!(s
        .r
        .seen
        .iter()
        .any(|(_, x)| *x == Seen::Get("/rootDesc.xml".into())));
    s.stop();
    assert!(s.r.table.is_empty());
}

#[test]
fn upnp_chunked_replies() {
    let mut s = Sim::with(
        Router::new(PcpMode::NatPmpOnly, NatMode::Silent, UpnpMode::OkChunked),
        |c| {
            c.natpmp_retry.tries = 1;
        },
    );
    s.run_until(60_000, is_mapped);
    assert_eq!(s.mapping().external_addr, Some(EXT));
}

#[test]
fn no_router_support_then_retry_later() {
    let mut s = Sim::new(Router::new(
        PcpMode::Silent,
        NatMode::Silent,
        UpnpMode::Silent,
    ));
    let t = s.run_until(10 * 60_000, |s| s == Status::NoRouterSupport);
    // PCP 21 s + NAT-PMP 127.75 s + SSDP 1 + 2 + 4 s.
    assert_eq!(t, 21_000 + 127_750 + 7_000);
    assert_eq!(s.r.count(|x| *x == Seen::Ssdp), 3);
    assert_eq!(s.pm.next_timeout(), Some(t + 30 * 60_000));
    // The router learns PCP meanwhile; the next round maps.
    s.r.pcp = PcpMode::Ok;
    s.run_to(t + 30 * 60_000);
    assert_eq!(s.mapping().protocol, Protocol::Pcp);
}

#[test]
fn errors_fall_through_and_last_is_reported() {
    // PCP refuses, NAT-PMP refuses, no UPnP: the last refusal is the status.
    let mut s = Sim::new(Router::new(
        PcpMode::Error(2),
        NatMode::Error(2),
        UpnpMode::Silent,
    ));
    let t = s.run_until(60_000, |s| matches!(s, Status::Failed(_)));
    assert_eq!(
        s.pm.status(),
        Status::Failed(FailReason::NatPmp(natpmp::ResultCode::NotAuthorized))
    );
    assert_eq!(t, 7_000, "only SSDP waited");
    // PCP refuses, UPnP maps.
    let mut s = Sim::new(Router::new(
        PcpMode::Error(12),
        NatMode::Silent,
        UpnpMode::Ok,
    ));
    s.run_until(10 * 60_000, is_mapped);
    assert_eq!(s.mapping().protocol, Protocol::Upnp);
    // PCP refuses and nothing else answers.
    let mut s = Sim::new(Router::new(
        PcpMode::Error(8),
        NatMode::Silent,
        UpnpMode::Silent,
    ));
    s.run_until(10 * 60_000, |s| matches!(s, Status::Failed(_)));
    assert_eq!(
        s.pm.status(),
        Status::Failed(FailReason::Pcp(pcp::ResultCode::NoResources))
    );
}

// ------------------------------------------------------------ conflict --

#[test]
fn pcp_other_port_is_deleted_and_reported() {
    let mut s = Sim::new(Router::new(PcpMode::OtherPort, NatMode::Ok, UpnpMode::Ok));
    let t = s.run_until(60_000, |s| matches!(s, Status::Failed(_)));
    assert_eq!(t, 0);
    assert_eq!(
        s.pm.status(),
        Status::Failed(FailReason::PortTaken(Protocol::Pcp))
    );
    let maps: Vec<u32> =
        s.r.seen
            .iter()
            .filter_map(|(_, x)| match x {
                Seen::PcpMap { lifetime, .. } => Some(*lifetime),
                _ => None,
            })
            .collect();
    assert_eq!(maps, vec![7200, 0], "mapped, then deleted");
    assert!(s.r.table.is_empty());
    assert_eq!(
        s.r.count(|x| matches!(x, Seen::NatMap { .. } | Seen::Ssdp)),
        0,
        "no other protocol tried"
    );
}

#[test]
fn natpmp_other_port_is_deleted_and_reported() {
    let mut s = Sim::new(Router::new(
        PcpMode::NatPmpOnly,
        NatMode::OtherPort,
        UpnpMode::Ok,
    ));
    s.run_until(60_000, |s| matches!(s, Status::Failed(_)));
    assert_eq!(
        s.pm.status(),
        Status::Failed(FailReason::PortTaken(Protocol::NatPmp))
    );
    assert!(s.r.seen.iter().any(|(_, x)| *x
        == Seen::NatMap {
            internal: PORT,
            suggested: 0,
            lifetime: 0
        }));
    assert!(s.r.table.is_empty());
}

#[test]
fn upnp_conflict_718() {
    let mut s = Sim::new(Router::new(
        PcpMode::NatPmpOnly,
        NatMode::Silent,
        UpnpMode::AddFault(718),
    ));
    s.run_until(10 * 60_000, |s| matches!(s, Status::Failed(_)));
    assert_eq!(
        s.pm.status(),
        Status::Failed(FailReason::PortTaken(Protocol::Upnp))
    );
}

#[test]
fn upnp_permanent_only_725_is_reported_not_retried_with_lease_0() {
    let mut s = Sim::new(Router::new(
        PcpMode::NatPmpOnly,
        NatMode::Silent,
        UpnpMode::AddFault(725),
    ));
    let t = s.run_until(10 * 60_000, |s| matches!(s, Status::Failed(_)));
    assert_eq!(
        s.pm.status(),
        Status::Failed(FailReason::PermanentLeaseOnly)
    );
    // Even across later rounds: never a lease of 0.
    s.run_to(t + 3 * H);
    let adds: Vec<&String> =
        s.r.seen
            .iter()
            .filter_map(|(_, x)| match x {
                Seen::Soap { action, body } if action == "AddPortMapping" => Some(body),
                _ => None,
            })
            .collect();
    assert!(adds.len() >= 2);
    assert!(adds
        .iter()
        .all(|b| b.contains("<NewLeaseDuration>7200</NewLeaseDuration>")));
}

#[test]
fn upnp_other_fault() {
    let mut s = Sim::new(Router::new(
        PcpMode::NatPmpOnly,
        NatMode::Silent,
        UpnpMode::AddFault(501),
    ));
    s.run_until(10 * 60_000, |s| matches!(s, Status::Failed(_)));
    assert_eq!(
        s.pm.status(),
        Status::Failed(FailReason::Upnp(SoapError::Fault { code: Some(501) }))
    );
}

// ------------------------------------------------- UPnP failure modes --

fn upnp_only(mode: UpnpMode) -> Sim {
    Sim::with(
        Router::new(PcpMode::NatPmpOnly, NatMode::Silent, mode),
        |c| c.natpmp_retry.tries = 1,
    )
}

#[test]
fn upnp_description_fetch_fails() {
    let mut s = upnp_only(UpnpMode::DescribeFails);
    s.run_until(60_000, |s| matches!(s, Status::Failed(_)));
    assert_eq!(s.pm.status(), Status::Failed(FailReason::UpnpHttp));
}

#[test]
fn upnp_http_timeout() {
    let mut s = upnp_only(UpnpMode::Hangs);
    s.run_until(60_000, |s| matches!(s, Status::Failed(_)));
    assert_eq!(s.pm.status(), Status::Failed(FailReason::UpnpHttp));
    let sent =
        s.r.seen
            .iter()
            .find(|(_, x)| matches!(x, Seen::Get(_)))
            .unwrap()
            .0;
    assert_eq!(s.now, sent + 10_000);
}

#[test]
fn upnp_location_off_gateway_refused() {
    let mut s = upnp_only(UpnpMode::LocationElsewhere);
    s.run_until(60_000, |s| matches!(s, Status::Failed(_)));
    assert_eq!(s.pm.status(), Status::Failed(FailReason::UpnpNotOnGateway));
    assert_eq!(s.r.count(|x| matches!(x, Seen::Get(_))), 0, "never fetched");
}

#[test]
fn upnp_control_url_off_gateway_refused() {
    let mut s = upnp_only(UpnpMode::ControlElsewhere);
    s.run_until(60_000, |s| matches!(s, Status::Failed(_)));
    assert_eq!(s.pm.status(), Status::Failed(FailReason::UpnpNotOnGateway));
    assert_eq!(s.r.count(|x| matches!(x, Seen::Soap { .. })), 0);
}

#[test]
fn upnp_no_wan_service() {
    let mut s = upnp_only(UpnpMode::NoWanService);
    s.run_until(60_000, |s| matches!(s, Status::Failed(_)));
    assert_eq!(s.pm.status(), Status::Failed(FailReason::UpnpNoWanService));
}

#[test]
fn upnp_external_address_empty() {
    let mut s = upnp_only(UpnpMode::ExternalEmpty);
    s.run_until(60_000, is_mapped);
    assert_eq!(s.mapping().external_addr, None);
    assert!(s
        .pm
        .status()
        .to_string()
        .contains("external address unknown"));
}

// ------------------------------------------------------------- renewal --

#[test]
fn pcp_renews_at_half_lifetime() {
    let mut s = Sim::new(Router::new(PcpMode::Ok, NatMode::Ok, UpnpMode::Ok));
    assert_eq!(s.pm.next_timeout(), Some(H));
    s.run_to(H - 1);
    assert_eq!(s.r.seen.len(), 1);
    s.run_to(H);
    assert_eq!(s.r.seen.len(), 2);
    let (
        t,
        Seen::PcpMap {
            lifetime, nonce, ..
        },
    ) = s.r.seen[1].clone()
    else {
        panic!()
    };
    assert_eq!(
        (t, lifetime, nonce),
        (H, 7200, NONCE),
        "same nonce on renewal"
    );
    assert_eq!(s.mapping().expires_at_ms, H + 7_200_000);
    s.run_to(10 * H);
    assert_eq!(s.r.seen.len(), 11);
}

#[test]
fn natpmp_renewal_refreshes_external_address() {
    let mut s = Sim::new(Router::new(PcpMode::NatPmpOnly, NatMode::Ok, UpnpMode::Ok));
    s.run_to(H);
    let tail: Vec<Seen> =
        s.r.seen
            .iter()
            .filter(|(t, _)| *t == H)
            .map(|(_, x)| x.clone())
            .collect();
    assert_eq!(
        tail,
        vec![
            Seen::NatExt,
            Seen::NatMap {
                internal: PORT,
                suggested: PORT,
                lifetime: 7200
            }
        ]
    );
    assert_eq!(s.mapping().protocol, Protocol::NatPmp);
}

#[test]
fn upnp_renewal_skips_discovery() {
    let mut s = upnp_only(UpnpMode::Ok);
    let t = s.run_until(60_000, is_mapped);
    let before = s.r.seen.len();
    s.run_to(t + H);
    let after: Vec<&Seen> = s.r.seen[before..].iter().map(|(_, x)| x).collect();
    assert_eq!(after.len(), 2);
    assert!(matches!(after[0], Seen::Soap { action, .. } if action == "AddPortMapping"));
    assert!(matches!(after[1], Seen::Soap { action, .. } if action == "GetExternalIPAddress"));
    assert!(is_mapped(s.pm.status()));
}

#[test]
fn short_granted_lifetime_renews_no_faster_than_floor() {
    let s = Sim::new(Router::new(
        PcpMode::Lifetime(10),
        NatMode::Ok,
        UpnpMode::Ok,
    ));
    assert_eq!(s.mapping().expires_at_ms, 10_000);
    assert_eq!(s.pm.next_timeout(), Some(30_000));
}

#[test]
fn longer_granted_lifetime_renews_at_half_of_ours() {
    let mut s = Sim::new(Router::new(
        PcpMode::Lifetime(86_400),
        NatMode::Ok,
        UpnpMode::Ok,
    ));
    assert_eq!(s.mapping().expires_at_ms, 86_400_000);
    assert_eq!(s.pm.next_timeout(), Some(H));
    s.stop();
}

#[test]
fn zero_lifetime_success_is_not_a_mapping() {
    let mut s = Sim::with(
        Router::new(PcpMode::Lifetime(0), NatMode::Silent, UpnpMode::Silent),
        |c| {
            c.natpmp_retry.tries = 1;
        },
    );
    s.run_until(60_000, |s| matches!(s, Status::Failed(_)));
    assert_eq!(
        s.pm.status(),
        Status::Failed(FailReason::BadReply(Protocol::Pcp))
    );
}

#[test]
fn renewal_failure_starts_over() {
    let mut s = Sim::new(Router::new(PcpMode::Ok, NatMode::Ok, UpnpMode::Ok));
    s.r.pcp = PcpMode::Silent;
    s.r.nat = NatMode::Silent;
    s.run_to(H);
    // Renewing quietly: status still Mapped.
    assert!(is_mapped(s.pm.status()));
    s.run_to(H + 21_000);
    assert_eq!(s.pm.status(), Status::Trying(Protocol::Pcp));
    // The router comes back: mapped again over PCP.
    s.r.pcp = PcpMode::Ok;
    s.run_until(H + 60_000, is_mapped);
    assert_eq!(s.mapping().protocol, Protocol::Pcp);
}

// -------------------------------------------------- restarts and noise --

#[test]
fn pcp_announce_triggers_immediate_renewal() {
    let mut s = Sim::new(Router::new(PcpMode::Ok, NatMode::Ok, UpnpMode::Ok));
    s.run_to(600_000);
    s.r.boot_ms = 600_000;
    let mut a = vec![2, 0x80, 0, 0, 0, 0, 0, 0];
    a.extend_from_slice(&0u32.to_be_bytes());
    a.extend_from_slice(&[0; 12]);
    s.pm.handle_udp(s.now, SocketAddrV4::new(GW, 5351), &a);
    s.pump();
    assert_eq!(s.r.seen.last().unwrap().0, 600_000);
    assert_eq!(s.r.count(|x| matches!(x, Seen::PcpMap { .. })), 2);
    assert_eq!(s.pm.next_timeout(), Some(600_000 + H));
}

#[test]
fn natpmp_announcement_updates_address_and_detects_restart() {
    let mut s = Sim::new(Router::new(PcpMode::NatPmpOnly, NatMode::Ok, UpnpMode::Ok));
    s.run_to(600_000);
    let maps = |s: &Sim| s.r.count(|x| matches!(x, Seen::NatMap { .. }));
    assert_eq!(maps(&s), 1);
    // Address change, no restart (epoch 600).
    let new = Ipv4Addr::new(198, 51, 100, 9);
    let mut a = vec![0, 128, 0, 0];
    a.extend_from_slice(&600u32.to_be_bytes());
    a.extend_from_slice(&new.octets());
    s.pm.handle_udp(s.now, SocketAddrV4::new(GW, 5351), &a);
    s.pump();
    assert_eq!(s.mapping().external_addr, Some(new));
    assert_eq!(maps(&s), 1);
    // Ten minutes on, epoch 3: the gateway restarted; map again at once.
    s.run_to(1_200_000);
    s.r.boot_ms = 1_197_000;
    a[4..8].copy_from_slice(&3u32.to_be_bytes());
    s.pm.handle_udp(s.now, SocketAddrV4::new(GW, 5351), &a);
    s.pump();
    assert_eq!(maps(&s), 2);
    assert!(is_mapped(s.pm.status()));
}

#[test]
fn answers_from_others_are_ignored() {
    let mut s = Sim::new(Router::new(
        PcpMode::Silent,
        NatMode::Silent,
        UpnpMode::Silent,
    ));
    // A perfect PCP success, but from the wrong address, then wrong port,
    // then with the wrong nonce.
    let mut r = vec![2, 0x81, 0, 0, 0, 0, 0x1c, 0x20, 0, 0, 0, 1];
    r.extend_from_slice(&[0; 12]);
    r.extend_from_slice(&NONCE);
    r.extend_from_slice(&[17, 0, 0, 0]);
    r.extend_from_slice(&PORT.to_be_bytes());
    r.extend_from_slice(&PORT.to_be_bytes());
    r.extend_from_slice(&EXT.to_ipv6_mapped().octets());
    s.pm.handle_udp(
        0,
        SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 66), 5351),
        &r,
    );
    s.pm.handle_udp(0, SocketAddrV4::new(GW, 5350), &r);
    let mut bad = r.clone();
    bad[24] ^= 1;
    s.pm.handle_udp(0, SocketAddrV4::new(GW, 5351), &bad);
    assert_eq!(s.pm.status(), Status::Trying(Protocol::Pcp));
    // The real one.
    s.pm.handle_udp(0, SocketAddrV4::new(GW, 5351), &r);
    assert!(is_mapped(s.pm.status()));
}

#[test]
fn stale_http_reply_ignored() {
    let mut s = upnp_only(UpnpMode::Hangs);
    s.run_until(60_000, |s| s == Status::Trying(Protocol::Upnp));
    assert_eq!(s.r.count(|x| matches!(x, Seen::Get(_))), 1);
    let mut reply = http("200 OK", DESCRIPTION);
    s.pm.handle_http(s.now, 9999, Some(&mut reply));
    assert_eq!(s.pm.status(), Status::Trying(Protocol::Upnp));
}

// ---------------------------------------------------------------- stop --

#[test]
fn stop_deletes_pcp() {
    let mut s = Sim::new(Router::new(PcpMode::Ok, NatMode::Ok, UpnpMode::Ok));
    s.pm.stop(s.now);
    assert_eq!(s.pm.status(), Status::Stopping);
    s.pump();
    assert_eq!(s.pm.status(), Status::Off);
    assert!(matches!(
        s.r.seen.last().unwrap().1,
        Seen::PcpMap {
            lifetime: 0,
            nonce: NONCE,
            ..
        }
    ));
    assert!(s.r.table.is_empty());
    assert_eq!(s.pm.next_timeout(), None);
}

#[test]
fn stop_deletes_natpmp() {
    let mut s = Sim::new(Router::new(PcpMode::NatPmpOnly, NatMode::Ok, UpnpMode::Ok));
    s.stop();
    assert_eq!(
        s.r.seen.last().unwrap().1,
        Seen::NatMap {
            internal: PORT,
            suggested: 0,
            lifetime: 0
        }
    );
    assert!(s.r.table.is_empty());
}

#[test]
fn stop_gives_up_when_router_is_gone() {
    let mut s = Sim::new(Router::new(PcpMode::Ok, NatMode::Ok, UpnpMode::Ok));
    s.r.pcp = PcpMode::Silent;
    let t0 = s.now;
    s.stop();
    assert_eq!(s.now, t0 + 750);
    assert_eq!(
        s.r.count(|x| matches!(x, Seen::PcpMap { lifetime: 0, .. })),
        2
    );
}

#[test]
fn stop_while_trying_deletes_what_may_exist() {
    let mut s = Sim::new(Router::new(
        PcpMode::Silent,
        NatMode::Silent,
        UpnpMode::Silent,
    ));
    s.run_to(1_000);
    s.stop();
    assert_eq!(
        s.r.count(|x| matches!(x, Seen::PcpMap { lifetime: 0, .. })),
        2
    );
}

#[test]
fn stop_when_nothing_was_sent_is_immediate() {
    let mut pm = PortMapper::new(Config::new(GW, LAN, PORT, NONCE)).unwrap();
    pm.stop(0);
    assert_eq!(pm.status(), Status::Off);
    pm.start(0);
    // Stopped before the first poll: nothing went out.
    pm.stop(0);
    assert_eq!(pm.status(), Status::Off);
    assert!(pm.poll(0).is_none());
    assert_eq!(pm.next_timeout(), None);
}

#[test]
fn restart_after_stop() {
    let mut s = Sim::new(Router::new(PcpMode::Ok, NatMode::Ok, UpnpMode::Ok));
    s.stop();
    s.pm.start(s.now);
    s.pump();
    assert!(is_mapped(s.pm.status()));
}

#[test]
fn off_until_started() {
    let mut pm = PortMapper::new(Config::new(GW, LAN, PORT, NONCE)).unwrap();
    assert_eq!(pm.status(), Status::Off);
    assert!(pm.poll(1_000_000).is_none());
    assert_eq!(pm.next_timeout(), None);
}

// -------------------------------------------------------------- config --

#[test]
fn config_validation() {
    let ok = Config::new(GW, LAN, PORT, NONCE);
    assert_eq!(ok.lease_secs, 7200);
    assert!(ok.validate().is_ok());
    let bad = |f: fn(&mut Config)| {
        let mut c = ok;
        f(&mut c);
        PortMapper::new(c).err()
    };
    assert_eq!(bad(|c| c.port = 0), Some(ConfigError::ZeroPort));
    assert_eq!(bad(|c| c.lease_secs = 0), Some(ConfigError::BadLease));
    assert_eq!(bad(|c| c.lease_secs = 60), Some(ConfigError::BadLease));
    assert_eq!(bad(|c| c.lease_secs = 604_801), Some(ConfigError::BadLease));
    assert_eq!(
        bad(|c| c.lan_addr = Ipv4Addr::UNSPECIFIED),
        Some(ConfigError::BadLanAddr)
    );
    assert_eq!(
        bad(|c| c.lan_addr = Ipv4Addr::LOCALHOST),
        Some(ConfigError::BadLanAddr)
    );
    assert_eq!(
        bad(|c| c.gateway = Ipv4Addr::BROADCAST),
        Some(ConfigError::BadGateway)
    );
    assert_eq!(bad(|c| c.gateway = LAN), Some(ConfigError::GatewayIsSelf));
    assert_eq!(
        bad(|c| c.natpmp_retry.tries = 0),
        Some(ConfigError::BadRetry)
    );
    assert_eq!(bad(|c| c.http_timeout_ms = 0), Some(ConfigError::BadRetry));
}

#[test]
fn custom_lease_is_used_everywhere() {
    let mut s = Sim::with(Router::new(PcpMode::Ok, NatMode::Ok, UpnpMode::Ok), |c| {
        c.lease_secs = 1800
    });
    assert!(matches!(s.r.seen[0].1, Seen::PcpMap { lifetime: 1800, .. }));
    assert_eq!(s.pm.next_timeout(), Some(900_000));
    s.stop();
}

#[test]
fn behind_another_nat() {
    let m = |a: [u8; 4]| Mapping {
        protocol: Protocol::Pcp,
        external_addr: Some(Ipv4Addr::from(a)),
        external_port: PORT,
        expires_at_ms: 0,
    };
    assert!(m([10, 1, 2, 3]).behind_another_nat());
    assert!(m([100, 64, 0, 1]).behind_another_nat());
    assert!(m([100, 127, 255, 1]).behind_another_nat());
    assert!(!m([100, 128, 0, 1]).behind_another_nat());
    assert!(m([192, 168, 0, 2]).behind_another_nat());
    assert!(!m([203, 0, 113, 7]).behind_another_nat());
    let s = Status::Mapped(m([100, 64, 0, 1])).to_string();
    assert!(s.ends_with("(router is behind another NAT)"), "{s}");
}

#[test]
fn retry_totals() {
    use asterism_portmap::Retry;
    assert_eq!(Retry::NATPMP.total_ms(), 127_750);
    assert_eq!(Retry::PCP.total_ms(), 21_000);
    assert_eq!(Retry::SSDP.total_ms(), 7_000);
}

#[test]
fn state_stays_small() {
    // One output buffer plus two URL paths and counters; the crate docs
    // promise under 2 KiB.
    let n = core::mem::size_of::<PortMapper>();
    assert!(n < 2048, "PortMapper is {n} bytes");
}
