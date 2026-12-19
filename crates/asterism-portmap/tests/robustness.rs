//! Property tests: no parser panics on any input, and the mapper, fed
//! arbitrary datagrams, HTTP replies, time jumps, starts and stops, never
//! panics and never sends anything but the node's own mapping to the
//! gateway (or the SSDP search to the multicast group).

mod common;

use asterism_portmap::upnp::{self, Action};
use asterism_portmap::{natpmp, pcp, Config, PortMapper, Status, Transmit};
use core::net::{Ipv4Addr, SocketAddrV4};
use proptest::prelude::*;

const GW: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 1);
const LAN: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 20);
const PORT: u16 = 4569;
const NONCE: [u8; 12] = [0x5a; 12];

/// Valid messages of every kind, for mutation.
fn templates() -> Vec<Vec<u8>> {
    let mut pcp_ok = vec![2, 0x81, 0, 0, 0, 0, 0x1c, 0x20, 0, 0, 0, 1];
    pcp_ok.extend_from_slice(&[0; 12]);
    pcp_ok.extend_from_slice(&NONCE);
    pcp_ok.extend_from_slice(&[17, 0, 0, 0, 0x11, 0xd9, 0x11, 0xd9]);
    pcp_ok.extend_from_slice(&Ipv4Addr::new(203, 0, 113, 7).to_ipv6_mapped().octets());
    let mut announce = vec![2, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    announce.extend_from_slice(&[0; 12]);
    let svc = "urn:schemas-upnp-org:service:WANIPConnection:1";
    vec![
        pcp_ok,
        announce,
        vec![0, 0x81, 0, 1, 0, 0, 0, 5],
        vec![0, 128, 0, 0, 0, 0, 0, 9, 203, 0, 113, 7],
        vec![
            0, 129, 0, 0, 0, 0, 0, 9, 0x11, 0xd9, 0x11, 0xd9, 0, 0, 0x1c, 0x20,
        ],
        common::ssdp_reply("http://192.168.1.1:5000/rootDesc.xml").into_bytes(),
        common::http("200 OK", common::DESCRIPTION),
        common::http_chunked("200 OK", common::DESCRIPTION, 50),
        common::http("200 OK", &common::soap_ok("AddPortMapping", svc, "")),
        common::http(
            "200 OK",
            &common::soap_ok(
                "GetExternalIPAddress",
                svc,
                "<NewExternalIPAddress>203.0.113.7</NewExternalIPAddress>",
            ),
        ),
        common::http("500 Internal Server Error", &common::soap_fault(718, "x")),
    ]
}

/// Arbitrary bytes, or a valid message with a few bytes changed and
/// perhaps cut short.
fn message() -> impl Strategy<Value = Vec<u8>> {
    let n = templates().len();
    prop_oneof![
        proptest::collection::vec(any::<u8>(), 0..1200),
        (
            0..n,
            proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..6),
            any::<prop::sample::Index>(),
            any::<bool>(),
        )
            .prop_map(|(i, edits, cut, do_cut)| {
                let mut m = templates()[i].clone();
                for (at, b) in edits {
                    let j = at.index(m.len());
                    m[j] = b;
                }
                if do_cut {
                    m.truncate(cut.index(m.len() + 1));
                }
                m
            }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    #[test]
    fn parsers_never_panic(d in message()) {
        let _ = natpmp::parse_response(&d);
        let _ = pcp::parse_response(&d);
        let _ = upnp::parse_ssdp_response(&d);
        if let Some(svc) = upnp::find_wan_service(&d) {
            let loc = upnp::parse_http_url("http://192.168.1.1:5000/d/root.xml").unwrap();
            let _ = upnp::resolve_control_url(&loc, &svc);
        }
        if let Ok(s) = core::str::from_utf8(&d) {
            let _ = upnp::parse_http_url(s);
        }
        let mut b = d.clone();
        if let Ok(r) = upnp::parse_http_response(&mut b) {
            prop_assert!(r.body.len() <= d.len());
            let _ = upnp::find_wan_service(r.body);
            let _ = upnp::parse_soap_response(&r, &Action::GetExternalIpAddress);
            let _ = upnp::parse_soap_response(&r, &Action::DeletePortMapping { external_port: 1 });
        }
    }

    #[test]
    fn control_urls_never_escape(ctl in "[ -~]{0,250}", base in proptest::option::of("[ -~]{0,80}")) {
        let mut d = String::from("<root>");
        if let Some(b) = &base {
            d += &format!("<URLBase>{b}</URLBase>");
        }
        d += &format!("<service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType><controlURL>{ctl}</controlURL></service></root>");
        let loc = upnp::parse_http_url("http://192.168.1.1:5000/root.xml").unwrap();
        if let Some(svc) = upnp::find_wan_service(d.as_bytes()) {
            if let Ok(ep) = upnp::resolve_control_url(&loc, &svc) {
                let p = ep.path.as_str();
                prop_assert!(p.starts_with('/'));
                prop_assert!(p.len() <= upnp::MAX_PATH);
                prop_assert!(p.bytes().all(|b| (0x21..=0x7e).contains(&b)));
            }
        }
    }
}

#[derive(Debug, Clone)]
enum Op {
    Udp {
        src: u8,
        data: Vec<u8>,
    },
    Http {
        stale: bool,
        fail: bool,
        data: Vec<u8>,
    },
    Wait(u32),
    Stop,
    Start,
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        6 => (0u8..4, message()).prop_map(|(src, data)| Op::Udp { src, data }),
        3 => (any::<bool>(), any::<bool>(), message()).prop_map(|(stale, fail, data)| Op::Http { stale, fail, data }),
        4 => prop_oneof![0u32..2_000, 0u32..200_000, 0u32..10_000_000].prop_map(Op::Wait),
        1 => Just(Op::Stop),
        1 => Just(Op::Start),
    ]
}

/// Checks one transmit against the mapper's promises.
fn check(t: &Transmit<'_>) -> Result<(), TestCaseError> {
    match *t {
        Transmit::Udp { to, data } if to == SocketAddrV4::new(GW, 5351) => match data[0] {
            2 => {
                prop_assert_eq!(data.len(), 60);
                prop_assert_eq!(&data[20..24], &LAN.octets()[..]);
                prop_assert_eq!(&data[24..36], &NONCE[..]);
                prop_assert_eq!(data[36], 17);
                prop_assert_eq!(&data[40..42], &PORT.to_be_bytes()[..]);
                let lifetime = u32::from_be_bytes(data[4..8].try_into().unwrap());
                prop_assert!(lifetime == 0 || lifetime == 7200);
            }
            0 if data.len() == 2 => prop_assert_eq!(data, &[0, 0][..]),
            0 => {
                prop_assert_eq!(data.len(), 12);
                prop_assert_eq!(&data[4..6], &PORT.to_be_bytes()[..]);
                let lifetime = u32::from_be_bytes(data[8..12].try_into().unwrap());
                prop_assert!(lifetime == 0 || lifetime == 7200);
            }
            v => prop_assert!(false, "version {}", v),
        },
        Transmit::Udp { to, data } => {
            prop_assert_eq!(to, upnp::SSDP_ADDR);
            prop_assert_eq!(data, upnp::MSEARCH.as_bytes());
        }
        Transmit::Http { to, request, .. } => {
            prop_assert_eq!(*to.ip(), GW);
            let r = core::str::from_utf8(request).unwrap();
            if r.contains("#AddPortMapping") {
                prop_assert!(r.contains("<NewLeaseDuration>7200</NewLeaseDuration>"));
                prop_assert!(r.contains("<NewInternalClient>192.168.1.20</NewInternalClient>"));
                prop_assert!(r.contains("<NewInternalPort>4569</NewInternalPort>"));
                prop_assert!(r.contains("<NewExternalPort>4569</NewExternalPort>"));
                prop_assert!(r.contains("<NewProtocol>UDP</NewProtocol>"));
            }
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))]

    #[test]
    fn mapper_survives_anything(ops in proptest::collection::vec(op(), 1..60)) {
        let mut pm = PortMapper::new(Config::new(GW, LAN, PORT, NONCE)).unwrap();
        let mut now = 0u64;
        let mut last_http = 0u32;
        pm.start(now);
        for op in ops {
            while let Some(t) = pm.poll(now) {
                check(&t)?;
                if let Transmit::Http { id, .. } = t {
                    last_http = id;
                }
            }
            match op {
                Op::Udp { src, data } => {
                    let from = match src {
                        0 | 1 => SocketAddrV4::new(GW, 5351),
                        2 => SocketAddrV4::new(GW, 1900),
                        _ => SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 77), 5351),
                    };
                    pm.handle_udp(now, from, &data);
                }
                Op::Http { stale, fail, mut data } => {
                    let id = if stale { last_http.wrapping_add(7) } else { last_http };
                    pm.handle_http(now, id, if fail { None } else { Some(&mut data) });
                }
                Op::Wait(ms) => now += u64::from(ms),
                Op::Stop => pm.stop(now),
                Op::Start => pm.start(now),
            }
            if let Status::Mapped(m) = pm.status() {
                prop_assert_eq!(m.external_port, PORT);
            }
        }
        // Whatever happened, stop always ends Off within the delete budget.
        pm.stop(now);
        for _ in 0..10 {
            while let Some(t) = pm.poll(now) {
                check(&t)?;
            }
            match pm.next_timeout() {
                Some(t) => now = now.max(t),
                None => break,
            }
        }
        prop_assert_eq!(pm.status(), Status::Off);
        prop_assert_eq!(pm.next_timeout(), None);
    }
}
