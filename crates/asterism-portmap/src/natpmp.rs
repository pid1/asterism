//! NAT-PMP ([RFC 6886]) messages: the external address request, UDP
//! mapping requests (create, renew, delete) and the gateway's responses.
//!
//! Requests go to the default gateway, UDP port [`SERVER_PORT`] (5351), and
//! the answer comes back to the port they were sent from. The gateway also
//! multicasts unsolicited external-address announcements to
//! [`ANNOUNCE_GROUP`]:[`CLIENT_PORT`] (224.0.0.1:5350) when it starts and
//! when its external address changes; they parse with the same
//! [`parse_response`].
//!
//! The RFC gives the formats as diagrams, not byte vectors; the tests build
//! their vectors from those diagrams by hand.
//!
//! Only UDP mappings are encoded: the node maps nothing but its own IAX2
//! UDP port. Every function takes any bytes without panicking.
//!
//! [RFC 6886]: https://www.rfc-editor.org/rfc/rfc6886

use core::fmt;
use core::net::Ipv4Addr;

/// The gateway's NAT-PMP (and PCP) port.
pub const SERVER_PORT: u16 = 5351;
/// The port unsolicited announcements are multicast to.
pub const CLIENT_PORT: u16 = 5350;
/// The group unsolicited announcements are multicast to (all hosts).
pub const ANNOUNCE_GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 1);
/// The only NAT-PMP version.
pub const VERSION: u8 = 0;
/// Opcode: external address request.
pub const OP_EXTERNAL_ADDRESS: u8 = 0;
/// Opcode: map a UDP port.
pub const OP_MAP_UDP: u8 = 1;
/// Added to the request's opcode in a response.
pub const RESPONSE_BIT: u8 = 0x80;
/// Length of a UDP mapping request.
pub const MAP_REQUEST_LEN: usize = 12;
/// Retransmission: first wait after the first request (RFC 6886 section
/// 3.1), doubling after each retry.
pub const RETRY_INITIAL_MS: u32 = 250;
/// Retransmission: requests sent before the client concludes the gateway
/// does not speak NAT-PMP (the ninth is followed by a 64 s wait).
pub const RETRY_TRIES: u8 = 9;

/// A NAT-PMP result code (RFC 6886 section 3.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultCode {
    /// 0: success.
    Success,
    /// 1: unsupported version.
    UnsupportedVersion,
    /// 2: not authorized or refused (mapping turned off on the gateway).
    NotAuthorized,
    /// 3: network failure (the gateway has no external address yet).
    NetworkFailure,
    /// 4: out of resources.
    OutOfResources,
    /// 5: unsupported opcode.
    UnsupportedOpcode,
    /// Any other value.
    Other(u16),
}

impl ResultCode {
    /// The code for `v`.
    pub fn from_u16(v: u16) -> Self {
        match v {
            0 => ResultCode::Success,
            1 => ResultCode::UnsupportedVersion,
            2 => ResultCode::NotAuthorized,
            3 => ResultCode::NetworkFailure,
            4 => ResultCode::OutOfResources,
            5 => ResultCode::UnsupportedOpcode,
            v => ResultCode::Other(v),
        }
    }

    /// The code's value on the wire.
    pub fn to_u16(self) -> u16 {
        match self {
            ResultCode::Success => 0,
            ResultCode::UnsupportedVersion => 1,
            ResultCode::NotAuthorized => 2,
            ResultCode::NetworkFailure => 3,
            ResultCode::OutOfResources => 4,
            ResultCode::UnsupportedOpcode => 5,
            ResultCode::Other(v) => v,
        }
    }
}

impl fmt::Display for ResultCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResultCode::Success => f.write_str("success"),
            ResultCode::UnsupportedVersion => f.write_str("unsupported version"),
            ResultCode::NotAuthorized => f.write_str("not authorized"),
            ResultCode::NetworkFailure => f.write_str("network failure"),
            ResultCode::OutOfResources => f.write_str("out of resources"),
            ResultCode::UnsupportedOpcode => f.write_str("unsupported opcode"),
            ResultCode::Other(v) => write!(f, "result code {v}"),
        }
    }
}

/// The external address request: version 0, opcode 0.
pub fn encode_external_address_request() -> [u8; 2] {
    [VERSION, OP_EXTERNAL_ADDRESS]
}

/// A UDP mapping request: map `internal_port` (on the sender's own
/// address, which NAT-PMP takes from the packet) for `lifetime_secs`,
/// preferring `suggested_external_port`.
///
/// A lifetime of 0 deletes the mapping; use [`encode_delete_udp`] for that,
/// which also zeroes the suggested port as the RFC asks.
pub fn encode_map_udp(
    internal_port: u16,
    suggested_external_port: u16,
    lifetime_secs: u32,
) -> [u8; MAP_REQUEST_LEN] {
    let mut m = [0u8; MAP_REQUEST_LEN];
    m[0] = VERSION;
    m[1] = OP_MAP_UDP;
    // m[2..4] reserved, zero.
    m[4..6].copy_from_slice(&internal_port.to_be_bytes());
    m[6..8].copy_from_slice(&suggested_external_port.to_be_bytes());
    m[8..12].copy_from_slice(&lifetime_secs.to_be_bytes());
    m
}

/// Deletes the UDP mapping of `internal_port` (RFC 6886 section 3.4:
/// lifetime 0 and suggested external port 0).
pub fn encode_delete_udp(internal_port: u16) -> [u8; MAP_REQUEST_LEN] {
    encode_map_udp(internal_port, 0, 0)
}

/// What a response carries besides its header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Body {
    /// A successful external address response.
    ExternalAddress(Ipv4Addr),
    /// A successful UDP mapping response.
    MapUdp {
        /// The internal port the mapping is for.
        internal_port: u16,
        /// The external port the gateway assigned (may differ from the one
        /// suggested).
        external_port: u16,
        /// Seconds the mapping lasts (may differ from the one requested).
        lifetime_secs: u32,
    },
    /// An error response (or a success for an opcode this crate does not
    /// use): the header only.
    None,
}

/// A parsed NAT-PMP response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Response {
    /// The request opcode it answers (the response bit removed).
    pub op: u8,
    /// The result.
    pub result: ResultCode,
    /// Seconds since the gateway's mapping table was (re)initialised; absent
    /// only in an error response cut short after the result code.
    pub epoch: Option<u32>,
    /// The opcode-specific fields.
    pub body: Body,
}

/// Why bytes are not a usable NAT-PMP response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// Shorter than its opcode's response.
    TooShort,
    /// Version is not 0 (perhaps a PCP message).
    WrongVersion(u8),
    /// The response bit is clear: a request, not a response.
    NotAResponse,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::TooShort => f.write_str("NAT-PMP response too short"),
            ParseError::WrongVersion(v) => write!(f, "not NAT-PMP (version {v})"),
            ParseError::NotAResponse => f.write_str("NAT-PMP request, not a response"),
        }
    }
}

fn be16(d: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_be_bytes(d.get(i..i + 2)?.try_into().ok()?))
}

fn be32(d: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(i..i + 4)?.try_into().ok()?))
}

/// Parses a NAT-PMP response (from the gateway's port 5351, or an
/// announcement multicast to 224.0.0.1:5350).
///
/// A success must carry its opcode's full body; an error needs only the
/// version, opcode and result code (an older gateway answering a PCP
/// request sends little more). Bytes past the body are ignored.
pub fn parse_response(d: &[u8]) -> Result<Response, ParseError> {
    let version = *d.first().ok_or(ParseError::TooShort)?;
    if version != VERSION {
        return Err(ParseError::WrongVersion(version));
    }
    let op = *d.get(1).ok_or(ParseError::TooShort)?;
    if op & RESPONSE_BIT == 0 {
        return Err(ParseError::NotAResponse);
    }
    let op = op & !RESPONSE_BIT;
    let result = ResultCode::from_u16(be16(d, 2).ok_or(ParseError::TooShort)?);
    let epoch = be32(d, 4);
    let body = match (result, op) {
        (ResultCode::Success, OP_EXTERNAL_ADDRESS) => {
            let a = d.get(8..12).ok_or(ParseError::TooShort)?;
            Body::ExternalAddress(Ipv4Addr::new(a[0], a[1], a[2], a[3]))
        }
        (ResultCode::Success, OP_MAP_UDP) => Body::MapUdp {
            internal_port: be16(d, 8).ok_or(ParseError::TooShort)?,
            external_port: be16(d, 10).ok_or(ParseError::TooShort)?,
            lifetime_secs: be32(d, 12).ok_or(ParseError::TooShort)?,
        },
        _ => Body::None,
    };
    if result == ResultCode::Success && epoch.is_none() {
        return Err(ParseError::TooShort);
    }
    Ok(Response {
        op,
        result,
        epoch,
        body,
    })
}
