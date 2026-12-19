//! PCP ([RFC 6887]) messages: the MAP opcode for UDP (create, renew,
//! delete), ANNOUNCE, and the server's responses, including the
//! unsupported-version answer that sends the client back to NAT-PMP.
//!
//! Requests go to the default gateway, UDP port [`SERVER_PORT`] (5351,
//! shared with NAT-PMP). A server that restarts multicasts an unsolicited
//! ANNOUNCE response to [`crate::natpmp::ANNOUNCE_GROUP`]:[`CLIENT_PORT`];
//! a client that hears one re-sends its MAP requests (section 14.1.3).
//!
//! Addresses are 16 bytes on the wire; IPv4 ones are IPv4-mapped IPv6
//! (`::ffff:a.b.c.d`). This crate sends no options, and skips any option a
//! response carries. The RFC gives the formats as diagrams, not byte
//! vectors; the tests build their vectors from those diagrams by hand.
//!
//! **Version negotiation** (section 9): a server that does not speak
//! version 2 answers with result UNSUPP_VERSION in its own format. A
//! NAT-PMP-only gateway (RFC 6886 section 3.5) answers version 0, opcode
//! `0x80 | 1`, result 1. [`parse_response`] reports both as
//! [`Response::UnsupportedVersion`], and the client falls back to NAT-PMP.
//!
//! [RFC 6887]: https://www.rfc-editor.org/rfc/rfc6887

use core::fmt;
use core::net::{Ipv4Addr, Ipv6Addr};

pub use crate::natpmp::{CLIENT_PORT, SERVER_PORT};

/// The PCP version this crate speaks.
pub const VERSION: u8 = 2;
/// Opcode ANNOUNCE.
pub const OPCODE_ANNOUNCE: u8 = 0;
/// Opcode MAP.
pub const OPCODE_MAP: u8 = 1;
/// The R bit: set in responses.
pub const RESPONSE_BIT: u8 = 0x80;
/// IANA protocol number for UDP.
pub const PROTOCOL_UDP: u8 = 17;
/// Common header length (requests and responses).
pub const HEADER_LEN: usize = 24;
/// MAP opcode-specific data length.
pub const MAP_DATA_LEN: usize = 36;
/// A MAP request with no options.
pub const MAP_REQUEST_LEN: usize = HEADER_LEN + MAP_DATA_LEN;
/// Largest PCP message (section 7).
pub const MAX_MESSAGE: usize = 1100;
/// Length of a MAP nonce.
pub const NONCE_LEN: usize = 12;
/// Retransmission: initial wait (IRT, section 8.1.1), doubling after each
/// retry.
pub const RETRY_INITIAL_MS: u32 = 3_000;

/// A PCP result code (section 7.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultCode {
    /// 0: success.
    Success,
    /// 1: UNSUPP_VERSION.
    UnsupportedVersion,
    /// 2: NOT_AUTHORIZED (mapping refused by policy).
    NotAuthorized,
    /// 3: MALFORMED_REQUEST.
    MalformedRequest,
    /// 4: UNSUPP_OPCODE.
    UnsupportedOpcode,
    /// 5: UNSUPP_OPTION.
    UnsupportedOption,
    /// 6: MALFORMED_OPTION.
    MalformedOption,
    /// 7: NETWORK_FAILURE.
    NetworkFailure,
    /// 8: NO_RESOURCES.
    NoResources,
    /// 9: UNSUPP_PROTOCOL.
    UnsupportedProtocol,
    /// 10: USER_EX_QUOTA (this host has too many mappings).
    UserExceededQuota,
    /// 11: CANNOT_PROVIDE_EXTERNAL.
    CannotProvideExternal,
    /// 12: ADDRESS_MISMATCH (the client address in the request is not the
    /// packet's source: wrong LAN address configured, or another NAT
    /// between node and gateway).
    AddressMismatch,
    /// 13: EXCESSIVE_REMOTE_PEERS.
    ExcessiveRemotePeers,
    /// Any other value.
    Other(u8),
}

impl ResultCode {
    /// The code for `v`.
    pub fn from_u8(v: u8) -> Self {
        use ResultCode::*;
        match v {
            0 => Success,
            1 => UnsupportedVersion,
            2 => NotAuthorized,
            3 => MalformedRequest,
            4 => UnsupportedOpcode,
            5 => UnsupportedOption,
            6 => MalformedOption,
            7 => NetworkFailure,
            8 => NoResources,
            9 => UnsupportedProtocol,
            10 => UserExceededQuota,
            11 => CannotProvideExternal,
            12 => AddressMismatch,
            13 => ExcessiveRemotePeers,
            v => Other(v),
        }
    }

    /// The code's value on the wire.
    pub fn to_u8(self) -> u8 {
        use ResultCode::*;
        match self {
            Success => 0,
            UnsupportedVersion => 1,
            NotAuthorized => 2,
            MalformedRequest => 3,
            UnsupportedOpcode => 4,
            UnsupportedOption => 5,
            MalformedOption => 6,
            NetworkFailure => 7,
            NoResources => 8,
            UnsupportedProtocol => 9,
            UserExceededQuota => 10,
            CannotProvideExternal => 11,
            AddressMismatch => 12,
            ExcessiveRemotePeers => 13,
            Other(v) => v,
        }
    }
}

impl fmt::Display for ResultCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use ResultCode::*;
        let s = match self {
            Success => "SUCCESS",
            UnsupportedVersion => "UNSUPP_VERSION",
            NotAuthorized => "NOT_AUTHORIZED",
            MalformedRequest => "MALFORMED_REQUEST",
            UnsupportedOpcode => "UNSUPP_OPCODE",
            UnsupportedOption => "UNSUPP_OPTION",
            MalformedOption => "MALFORMED_OPTION",
            NetworkFailure => "NETWORK_FAILURE",
            NoResources => "NO_RESOURCES",
            UnsupportedProtocol => "UNSUPP_PROTOCOL",
            UserExceededQuota => "USER_EX_QUOTA",
            CannotProvideExternal => "CANNOT_PROVIDE_EXTERNAL",
            AddressMismatch => "ADDRESS_MISMATCH",
            ExcessiveRemotePeers => "EXCESSIVE_REMOTE_PEERS",
            Other(v) => return write!(f, "PCP result {v}"),
        };
        f.write_str(s)
    }
}

/// A MAP request for one UDP port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapRequest {
    /// The client's own address (the packet's source address); the server
    /// answers ADDRESS_MISMATCH if they differ.
    pub client_addr: Ipv4Addr,
    /// Random, chosen once per mapping and repeated in renewals and the
    /// delete (section 11.1). The caller supplies it: this crate has no
    /// random source.
    pub nonce: [u8; NONCE_LEN],
    /// The internal UDP port.
    pub internal_port: u16,
    /// The external port asked for (a hint; 0 for none).
    pub suggested_external_port: u16,
    /// The external address asked for; `0.0.0.0` for none.
    pub suggested_external_addr: Ipv4Addr,
    /// Seconds asked for; 0 deletes the mapping.
    pub lifetime_secs: u32,
}

/// Encodes a MAP request (no options).
pub fn encode_map(req: &MapRequest) -> [u8; MAP_REQUEST_LEN] {
    let mut m = [0u8; MAP_REQUEST_LEN];
    encode_header(&mut m, OPCODE_MAP, req.lifetime_secs, req.client_addr);
    let d = &mut m[HEADER_LEN..];
    d[..NONCE_LEN].copy_from_slice(&req.nonce);
    d[12] = PROTOCOL_UDP;
    // d[13..16] reserved, zero.
    d[16..18].copy_from_slice(&req.internal_port.to_be_bytes());
    d[18..20].copy_from_slice(&req.suggested_external_port.to_be_bytes());
    d[20..36].copy_from_slice(&req.suggested_external_addr.to_ipv6_mapped().octets());
    m
}

/// Encodes an ANNOUNCE request (section 14.1). The node does not need to
/// send one; it is here for completeness and tests.
pub fn encode_announce(client_addr: Ipv4Addr) -> [u8; HEADER_LEN] {
    let mut m = [0u8; HEADER_LEN];
    encode_header(&mut m, OPCODE_ANNOUNCE, 0, client_addr);
    m
}

fn encode_header(m: &mut [u8], opcode: u8, lifetime: u32, client: Ipv4Addr) {
    m[0] = VERSION;
    m[1] = opcode & !RESPONSE_BIT;
    // m[2..4] reserved, zero.
    m[4..8].copy_from_slice(&lifetime.to_be_bytes());
    m[8..24].copy_from_slice(&client.to_ipv6_mapped().octets());
}

/// The MAP-specific fields of a response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapResponse {
    /// The nonce, as sent in the request.
    pub nonce: [u8; NONCE_LEN],
    /// The protocol, as sent (17 for UDP).
    pub protocol: u8,
    /// The internal port, as sent.
    pub internal_port: u16,
    /// The external port assigned.
    pub external_port: u16,
    /// The external address assigned (16 bytes on the wire).
    pub external_addr: Ipv6Addr,
}

impl MapResponse {
    /// The assigned external address if it is IPv4 (IPv4-mapped).
    pub fn external_ipv4(&self) -> Option<Ipv4Addr> {
        self.external_addr.to_ipv4_mapped()
    }
}

/// A parsed PCP response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Response {
    /// A version-2 response.
    V2 {
        /// The opcode it answers.
        opcode: u8,
        /// The result.
        result: ResultCode,
        /// On success, the mapping's lifetime; on error, how long the error
        /// is expected to last.
        lifetime_secs: u32,
        /// Seconds since the server's state was (re)initialised.
        epoch: u32,
        /// The MAP fields when `opcode` is MAP and the data is present.
        map: Option<MapResponse>,
    },
    /// The server does not speak version 2. `version` is the version of
    /// its answer: 0 for a NAT-PMP gateway, 1 for a pre-RFC PCP server.
    UnsupportedVersion {
        /// The answer's version byte.
        version: u8,
    },
}

/// Why bytes are not a usable PCP response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// Shorter than a header, or a MAP success shorter than its data.
    TooShort,
    /// Longer than 1100 bytes.
    TooLong,
    /// Length not a multiple of 4.
    BadLength,
    /// The R bit is clear: a request, not a response.
    NotAResponse,
    /// Not version 2, and not an unsupported-version answer either.
    WrongVersion(u8),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::TooShort => f.write_str("PCP response too short"),
            ParseError::TooLong => f.write_str("PCP response over 1100 bytes"),
            ParseError::BadLength => f.write_str("PCP response length not a multiple of 4"),
            ParseError::NotAResponse => f.write_str("PCP request, not a response"),
            ParseError::WrongVersion(v) => write!(f, "not PCP version 2 (version {v})"),
        }
    }
}

fn be32(d: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(i..i + 4)?.try_into().ok()?))
}

fn be16(d: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_be_bytes(d.get(i..i + 2)?.try_into().ok()?))
}

/// Parses a PCP response, applying the checks of section 8.3 that depend
/// on the bytes alone (length, R bit, version). Matching it to a request
/// (source address and port, opcode, nonce) is the caller's job.
pub fn parse_response(d: &[u8]) -> Result<Response, ParseError> {
    let version = *d.first().ok_or(ParseError::TooShort)?;
    let op = *d.get(1).ok_or(ParseError::TooShort)?;
    if version != VERSION {
        // UNSUPP_VERSION in the sender's own format: result 1 is the
        // low byte at offset 3 both in NAT-PMP (16-bit result at 2..4)
        // and in PCP (8-bit result at 3).
        let unsupported = op & RESPONSE_BIT != 0
            && d.get(3) == Some(&1)
            && (version != 0 || d.get(2) == Some(&0));
        return if unsupported {
            Ok(Response::UnsupportedVersion { version })
        } else {
            Err(ParseError::WrongVersion(version))
        };
    }
    if d.len() > MAX_MESSAGE {
        return Err(ParseError::TooLong);
    }
    if d.len() < HEADER_LEN {
        return Err(ParseError::TooShort);
    }
    if d.len() % 4 != 0 {
        return Err(ParseError::BadLength);
    }
    if op & RESPONSE_BIT == 0 {
        return Err(ParseError::NotAResponse);
    }
    let opcode = op & !RESPONSE_BIT;
    let result = ResultCode::from_u8(d[3]);
    let lifetime_secs = be32(d, 4).ok_or(ParseError::TooShort)?;
    let epoch = be32(d, 8).ok_or(ParseError::TooShort)?;
    let map = if opcode == OPCODE_MAP {
        match d.get(HEADER_LEN..HEADER_LEN + MAP_DATA_LEN) {
            Some(m) => {
                let mut nonce = [0u8; NONCE_LEN];
                nonce.copy_from_slice(&m[..NONCE_LEN]);
                let mut addr = [0u8; 16];
                addr.copy_from_slice(&m[20..36]);
                Some(MapResponse {
                    nonce,
                    protocol: m[12],
                    internal_port: be16(m, 16).ok_or(ParseError::TooShort)?,
                    external_port: be16(m, 18).ok_or(ParseError::TooShort)?,
                    external_addr: Ipv6Addr::from(addr),
                })
            }
            None if result == ResultCode::Success => return Err(ParseError::TooShort),
            None => None,
        }
    } else {
        None
    };
    Ok(Response::V2 {
        opcode,
        result,
        lifetime_secs,
        epoch,
        map,
    })
}
