//! NAT-PMP and PCP wire formats. Neither RFC 6886 nor RFC 6887 gives byte
//! vectors, so these are built by hand from their packet diagrams (RFC 6886
//! sections 3.2 to 3.5, RFC 6887 sections 7.1, 7.2, 11.1 and 14.1).

use asterism_portmap::epoch::{Epoch, Rule};
use asterism_portmap::natpmp::{self, Body, ResultCode as NatResult};
use asterism_portmap::pcp::{self, ResultCode as PcpResult};
use core::net::{Ipv4Addr, Ipv6Addr};

// ------------------------------------------------------------- NAT-PMP --

#[test]
fn natpmp_external_address_request() {
    assert_eq!(natpmp::encode_external_address_request(), [0, 0]);
}

#[test]
fn natpmp_map_request_layout() {
    // RFC 6886 3.3: Vers=0, OP=1 (UDP), Reserved, Internal Port,
    // Suggested External Port, Requested Port Mapping Lifetime.
    let m = natpmp::encode_map_udp(4569, 4569, 7200);
    assert_eq!(
        m,
        [0, 1, 0, 0, 0x11, 0xd9, 0x11, 0xd9, 0x00, 0x00, 0x1c, 0x20]
    );
}

#[test]
fn natpmp_delete_zeroes_suggested_port_and_lifetime() {
    // RFC 6886 3.4: lifetime 0, suggested external port 0.
    let m = natpmp::encode_delete_udp(4569);
    assert_eq!(m, [0, 1, 0, 0, 0x11, 0xd9, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn natpmp_external_address_response() {
    // RFC 6886 3.2: Vers 0, OP 128, Result 0, epoch, external address.
    let r = [0, 128, 0, 0, 0, 0, 0x01, 0x2c, 203, 0, 113, 7];
    let p = natpmp::parse_response(&r).unwrap();
    assert_eq!(p.op, 0);
    assert_eq!(p.result, NatResult::Success);
    assert_eq!(p.epoch, Some(300));
    assert_eq!(p.body, Body::ExternalAddress(Ipv4Addr::new(203, 0, 113, 7)));
}

#[test]
fn natpmp_map_response() {
    // RFC 6886 3.3: Vers 0, OP 129, Result, epoch, internal, mapped
    // external, lifetime.
    let r = [
        0, 129, 0, 0, 0, 0, 0, 10, 0x11, 0xd9, 0x11, 0xda, 0, 0, 0x0e, 0x10,
    ];
    let p = natpmp::parse_response(&r).unwrap();
    assert_eq!(p.op, 1);
    assert_eq!(
        p.body,
        Body::MapUdp {
            internal_port: 4569,
            external_port: 4570,
            lifetime_secs: 3600
        }
    );
}

#[test]
fn natpmp_error_response_without_body() {
    // An error carries the header; an old gateway may stop after the result.
    let p = natpmp::parse_response(&[0, 129, 0, 2]).unwrap();
    assert_eq!(p.result, NatResult::NotAuthorized);
    assert_eq!(p.epoch, None);
    assert_eq!(p.body, Body::None);
    let p = natpmp::parse_response(&[0, 129, 0, 3, 0, 0, 0, 5]).unwrap();
    assert_eq!(p.result, NatResult::NetworkFailure);
    assert_eq!(p.epoch, Some(5));
}

#[test]
fn natpmp_rejects() {
    assert_eq!(
        natpmp::parse_response(&[]),
        Err(natpmp::ParseError::TooShort)
    );
    assert_eq!(
        natpmp::parse_response(&[2, 0x81, 0, 0]),
        Err(natpmp::ParseError::WrongVersion(2))
    );
    assert_eq!(
        natpmp::parse_response(&[0, 1, 0, 0]),
        Err(natpmp::ParseError::NotAResponse)
    );
    // A success cut short.
    assert_eq!(
        natpmp::parse_response(&[0, 128, 0, 0, 0, 0, 0, 1, 203]),
        Err(natpmp::ParseError::TooShort)
    );
    assert_eq!(
        natpmp::parse_response(&[0, 129, 0, 0, 0, 0, 0, 1, 0x11, 0xd9]),
        Err(natpmp::ParseError::TooShort)
    );
}

#[test]
fn natpmp_result_codes_round_trip() {
    for v in 0..=7u16 {
        assert_eq!(NatResult::from_u16(v).to_u16(), v);
    }
    assert_eq!(NatResult::from_u16(5), NatResult::UnsupportedOpcode);
    assert_eq!(NatResult::from_u16(99), NatResult::Other(99));
}

// ----------------------------------------------------------------- PCP --

const LAN: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 20);
const NONCE: [u8; 12] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];

fn mapped(a: Ipv4Addr) -> [u8; 16] {
    let o = a.octets();
    [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, o[0], o[1], o[2], o[3],
    ]
}

#[test]
fn pcp_map_request_layout() {
    let m = pcp::encode_map(&pcp::MapRequest {
        client_addr: LAN,
        nonce: NONCE,
        internal_port: 4569,
        suggested_external_port: 4569,
        suggested_external_addr: Ipv4Addr::UNSPECIFIED,
        lifetime_secs: 7200,
    });
    let mut want = Vec::new();
    // 7.1 common header: version 2, R=0 opcode MAP, reserved, lifetime,
    // client IP (IPv4-mapped).
    want.extend_from_slice(&[2, 1, 0, 0, 0, 0, 0x1c, 0x20]);
    want.extend_from_slice(&mapped(LAN));
    // 11.1 MAP: nonce, protocol 17, reserved x3, internal port, suggested
    // external port, suggested external address ::ffff:0.0.0.0.
    want.extend_from_slice(&NONCE);
    want.extend_from_slice(&[17, 0, 0, 0, 0x11, 0xd9, 0x11, 0xd9]);
    want.extend_from_slice(&mapped(Ipv4Addr::UNSPECIFIED));
    assert_eq!(m.len(), 60);
    assert_eq!(&m[..], &want[..]);
}

#[test]
fn pcp_announce_request_layout() {
    let m = pcp::encode_announce(LAN);
    let mut want = vec![2, 0, 0, 0, 0, 0, 0, 0];
    want.extend_from_slice(&mapped(LAN));
    assert_eq!(&m[..], &want[..]);
}

fn map_response(result: u8, lifetime: u32, epoch: u32, ext_port: u16, ext: Ipv4Addr) -> Vec<u8> {
    let mut r = vec![2, 0x81, 0, result];
    r.extend_from_slice(&lifetime.to_be_bytes());
    r.extend_from_slice(&epoch.to_be_bytes());
    r.extend_from_slice(&[0; 12]);
    r.extend_from_slice(&NONCE);
    r.extend_from_slice(&[17, 0, 0, 0]);
    r.extend_from_slice(&4569u16.to_be_bytes());
    r.extend_from_slice(&ext_port.to_be_bytes());
    r.extend_from_slice(&mapped(ext));
    r
}

#[test]
fn pcp_map_response() {
    let r = map_response(0, 7200, 42, 4569, Ipv4Addr::new(203, 0, 113, 7));
    let pcp::Response::V2 {
        opcode,
        result,
        lifetime_secs,
        epoch,
        map: Some(m),
    } = pcp::parse_response(&r).unwrap()
    else {
        panic!("not a MAP response")
    };
    assert_eq!(opcode, pcp::OPCODE_MAP);
    assert_eq!(result, PcpResult::Success);
    assert_eq!(lifetime_secs, 7200);
    assert_eq!(epoch, 42);
    assert_eq!(m.nonce, NONCE);
    assert_eq!(m.protocol, 17);
    assert_eq!(m.internal_port, 4569);
    assert_eq!(m.external_port, 4569);
    assert_eq!(m.external_ipv4(), Some(Ipv4Addr::new(203, 0, 113, 7)));
}

#[test]
fn pcp_map_response_ipv6_external_is_not_ipv4() {
    let mut r = map_response(0, 7200, 1, 4569, Ipv4Addr::UNSPECIFIED);
    let v6: Ipv6Addr = "2001:db8::1".parse().unwrap();
    r[44..60].copy_from_slice(&v6.octets());
    let pcp::Response::V2 { map: Some(m), .. } = pcp::parse_response(&r).unwrap() else {
        panic!()
    };
    assert_eq!(m.external_ipv4(), None);
}

#[test]
fn pcp_error_response_without_map_data() {
    let mut r = vec![2, 0x81, 0, 2];
    r.extend_from_slice(&30u32.to_be_bytes());
    r.extend_from_slice(&9u32.to_be_bytes());
    r.extend_from_slice(&[0; 12]);
    assert_eq!(
        pcp::parse_response(&r).unwrap(),
        pcp::Response::V2 {
            opcode: 1,
            result: PcpResult::NotAuthorized,
            lifetime_secs: 30,
            epoch: 9,
            map: None
        }
    );
    // A success needs the MAP data.
    r[3] = 0;
    assert_eq!(pcp::parse_response(&r), Err(pcp::ParseError::TooShort));
}

#[test]
fn pcp_announce_response() {
    let mut r = vec![2, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3];
    r.extend_from_slice(&[0; 12]);
    assert_eq!(
        pcp::parse_response(&r).unwrap(),
        pcp::Response::V2 {
            opcode: pcp::OPCODE_ANNOUNCE,
            result: PcpResult::Success,
            lifetime_secs: 0,
            epoch: 3,
            map: None
        }
    );
}

#[test]
fn pcp_unsupported_version_from_natpmp_gateway() {
    // RFC 6886 3.5 / RFC 6887 9: a NAT-PMP gateway answers a version-2
    // request with version 0, opcode 128 + 1, result 1, epoch.
    let r = [0, 0x81, 0, 1, 0, 0, 0, 77];
    assert_eq!(
        pcp::parse_response(&r),
        Ok(pcp::Response::UnsupportedVersion { version: 0 })
    );
    // Some send only the first four bytes.
    assert_eq!(
        pcp::parse_response(&r[..4]),
        Ok(pcp::Response::UnsupportedVersion { version: 0 })
    );
}

#[test]
fn pcp_unsupported_version_from_v1_server() {
    let mut r = vec![1, 0x81, 0, 1];
    r.extend_from_slice(&[0; 20]);
    assert_eq!(
        pcp::parse_response(&r),
        Ok(pcp::Response::UnsupportedVersion { version: 1 })
    );
}

#[test]
fn pcp_rejects() {
    let good = map_response(0, 7200, 1, 4569, Ipv4Addr::new(203, 0, 113, 7));
    assert_eq!(pcp::parse_response(&[]), Err(pcp::ParseError::TooShort));
    assert_eq!(
        pcp::parse_response(&good[..20]),
        Err(pcp::ParseError::TooShort)
    );
    assert_eq!(
        pcp::parse_response(&good[..59]),
        Err(pcp::ParseError::BadLength)
    );
    let mut long = good.clone();
    long.resize(1104, 0);
    assert_eq!(pcp::parse_response(&long), Err(pcp::ParseError::TooLong));
    let mut req = good.clone();
    req[1] = 1;
    assert_eq!(
        pcp::parse_response(&req),
        Err(pcp::ParseError::NotAResponse)
    );
    // NAT-PMP success messages are not version negotiation.
    assert_eq!(
        pcp::parse_response(&[0, 128, 0, 0, 0, 0, 0, 1, 1, 2, 3, 4]),
        Err(pcp::ParseError::WrongVersion(0))
    );
    // Trailing options are skipped.
    let mut opt = good.clone();
    opt.extend_from_slice(&[0x80, 0, 0, 0]);
    assert!(pcp::parse_response(&opt).is_ok());
}

#[test]
fn pcp_result_codes_round_trip() {
    for v in 0..=20u8 {
        assert_eq!(PcpResult::from_u8(v).to_u8(), v);
    }
    assert_eq!(PcpResult::from_u8(12), PcpResult::AddressMismatch);
    assert_eq!(PcpResult::UnsupportedVersion.to_string(), "UNSUPP_VERSION");
}

// --------------------------------------------------------------- epoch --

#[test]
fn epoch_natpmp_rule() {
    let mut e = Epoch::new();
    assert!(!e.observe(Rule::NatPmp, 1000, 0));
    // 100 s later, epoch advanced 100 s: fine.
    assert!(!e.observe(Rule::NatPmp, 1100, 100_000));
    // 100 s later, epoch advanced only 80: still within 7/8 - 2 s.
    assert!(!e.observe(Rule::NatPmp, 1190, 200_000));
    // 100 s later, the epoch is 5: the gateway restarted.
    assert!(e.observe(Rule::NatPmp, 5, 300_000));
}

#[test]
fn epoch_pcp_rule() {
    let mut e = Epoch::new();
    assert!(!e.observe(Rule::Pcp, 500, 0));
    assert!(!e.observe(Rule::Pcp, 600, 100_000));
    // Went back more than 1 s.
    assert!(e.observe(Rule::Pcp, 590, 100_000));
    // Our clock moved 1000 s, theirs 10 s.
    assert!(e.observe(Rule::Pcp, 600, 1_100_000));
    // Theirs moved 1000 s, ours 10 s.
    assert!(e.observe(Rule::Pcp, 1600, 1_110_000));
    e.reset();
    assert!(!e.observe(Rule::Pcp, 0, 0));
}
