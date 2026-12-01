//! Byte formats of the onboarding characteristics (see
//! `docs/ble-onboarding.md` for the same thing written for client
//! authors).
//!
//! - **Info** and **Status** are lists of TLV records: one byte tag, one
//!   byte length, that many bytes of value. Clients skip tags they do not
//!   know; new records get new tags.
//! - **Setting** writes are `[field id][op][value...]`.
//! - **Control** writes are one command byte.
//! - Refused writes return an ATT application error `0x80 + code`
//!   ([`crate::Code`]); the Status error record says which field and why.

use alloc::vec::Vec;
use core::net::{IpAddr, Ipv4Addr};

use crate::field::Field;
use crate::validate::{Code, Problem};

/// Info record tags.
pub mod info_tag {
    /// u8: [`crate::PROFILE_VERSION`].
    pub const PROFILE_VERSION: u8 = 0x01;
    /// UTF-8: firmware version.
    pub const FIRMWARE: u8 = 0x02;
    /// UTF-8: board name.
    pub const BOARD: u8 = 0x03;
    /// u8: pairing method, 1 passkey on the board's display, 2 button.
    pub const PAIRING: u8 = 0x04;
    /// u8: 1 if the board has a working configuration.
    pub const PROVISIONED: u8 = 0x05;
    /// Field ids this board accepts, one byte each.
    pub const FIELDS: u8 = 0x06;
}

/// Status record tags.
pub mod status_tag {
    /// u8: session state ([`super::Session`]).
    pub const SESSION: u8 = 0x10;
    /// `[code, field id or 0]`: the last refused write or apply.
    pub const ERROR: u8 = 0x11;
    /// UTF-8: that error for people (names keys, never values).
    pub const ERROR_TEXT: u8 = 0x12;
    /// Field ids staged and not yet applied.
    pub const STAGED: u8 = 0x13;
    /// Field ids the stored configuration has (secrets included: only
    /// that they are set).
    pub const CONFIGURED: u8 = 0x14;
    /// u16 LE: seconds until the window closes; 0xFFFF while the board is
    /// not provisioned (the window stays open until it is).
    pub const WINDOW: u8 = 0x15;
    /// u8: Wi-Fi ([`super::Wifi`]).
    pub const WIFI: u8 = 0x20;
    /// u16 LE: ESP-IDF's reason for the last failed join.
    pub const WIFI_REASON: u8 = 0x21;
    /// 4 bytes: the board's IPv4 address on the LAN.
    pub const WIFI_ADDRESS: u8 = 0x22;
    /// u8: registration ([`super::Registration`]).
    pub const REGISTRATION: u8 = 0x30;
    /// u8: why registration failed, 1 network, 2 refused by the server.
    pub const REGISTRATION_FAILURE: u8 = 0x31;
    /// 4 or 16 bytes: the address the registration server saw.
    pub const PUBLIC_ADDRESS: u8 = 0x32;
    /// u16 LE: the port the registration server saw.
    pub const PUBLIC_PORT: u8 = 0x33;
}

/// What a Setting write does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// 0: replace the staged value.
    Set,
    /// 1: add to the staged value (for values longer than one write).
    Append,
    /// 2: remove the key on apply (back to its default).
    Clear,
}

/// A parsed Setting write. Its value may be a secret: never format it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SettingWrite<'a> {
    /// Which field.
    pub field: Field,
    /// What to do.
    pub op: Op,
    /// The value bytes (empty for [`Op::Clear`]).
    pub value: &'a [u8],
}

impl core::fmt::Debug for SettingWrite<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "SettingWrite({} {:?}, {} bytes)",
            self.field.name(),
            self.op,
            self.value.len()
        )
    }
}

/// Parses a Setting write.
pub fn parse_setting(data: &[u8]) -> Result<SettingWrite<'_>, Problem> {
    let [id, op, value @ ..] = data else {
        return Err(Problem::general(
            Code::Malformed,
            "a setting write is [field id][op][value]",
        ));
    };
    let field = Field::from_id(*id).ok_or_else(|| {
        Problem::general(Code::UnknownField, "unknown field id for this firmware")
    })?;
    let op = match op {
        0 => Op::Set,
        1 => Op::Append,
        2 if value.is_empty() => Op::Clear,
        _ => {
            return Err(Problem::general(
                Code::Malformed,
                "op must be 0 set, 1 append or 2 clear (with no value)",
            ))
        }
    };
    Ok(SettingWrite { field, op, value })
}

/// A Control command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// 1: validate and store the staged settings, then restart.
    Apply,
    /// 2: drop the staged settings.
    Discard,
    /// 3: end the session; Bluetooth turns off (on a provisioned board).
    Close,
}

/// Parses a Control write.
pub fn parse_command(data: &[u8]) -> Result<Command, Problem> {
    match data {
        [1] => Ok(Command::Apply),
        [2] => Ok(Command::Discard),
        [3] => Ok(Command::Close),
        _ => Err(Problem::general(
            Code::Malformed,
            "a control write is one byte: 1 apply, 2 discard, 3 close",
        )),
    }
}

/// The ATT application error for a refusal: `0x80 + code`.
pub fn att_error(code: Code) -> u8 {
    0x80 + code as u8
}

/// The session's state, Status record 0x10.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Session {
    /// 0: paired, but a button press on the board must admit this client
    /// before it may change settings (boards without a display).
    WaitingForButton = 0,
    /// 1: settings may be written.
    Ready = 1,
    /// 2: writing to flash.
    Applying = 2,
    /// 3: stored; the board restarts in a moment.
    Applied = 3,
}

/// Wi-Fi as Status reports it, record 0x20.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wifi {
    /// 0: no Wi-Fi settings stored.
    NotConfigured,
    /// 1: joining.
    Joining,
    /// 2: joined, with this address.
    Connected(Ipv4Addr),
    /// 3: the last join failed, for this ESP-IDF reason
    /// (`wifi_err_reason_t`: 15 or 204 usually a wrong passphrase, 201 no
    /// such network).
    Failed {
        /// ESP-IDF's reason code.
        reason: u16,
    },
}

/// Registration as Status reports it, record 0x30.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Registration {
    /// 0: no node password, so no registration.
    Off,
    /// 1: not yet answered.
    Pending,
    /// 2: registered; the server sees this address and port.
    Registered {
        /// The address the server saw.
        address: IpAddr,
        /// The port it saw, if it said.
        port: Option<u16>,
    },
    /// 3: failed; `network` is true if the server could not be reached,
    /// false if it refused.
    Failed {
        /// Unreachable rather than refused.
        network: bool,
    },
}

/// What the running node tells Status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeFacts {
    /// Wi-Fi.
    pub wifi: Wifi,
    /// Registration.
    pub registration: Registration,
}

/// Builds a TLV list.
#[derive(Debug, Default)]
pub struct Tlv(Vec<u8>);

impl Tlv {
    /// An empty list.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a record; values over 255 bytes are cut to 255.
    pub fn put(&mut self, tag: u8, value: &[u8]) -> &mut Self {
        let v = &value[..value.len().min(255)];
        self.0.push(tag);
        self.0.push(v.len() as u8);
        self.0.extend_from_slice(v);
        self
    }

    /// Adds a one-byte record.
    pub fn put_u8(&mut self, tag: u8, v: u8) -> &mut Self {
        self.put(tag, &[v])
    }

    /// Adds a two-byte little-endian record.
    pub fn put_u16(&mut self, tag: u8, v: u16) -> &mut Self {
        self.put(tag, &v.to_le_bytes())
    }

    /// The bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }
}

/// Reads a TLV list: `(tag, value)` pairs. Stops at a record that runs
/// past the end (a notification cut short by the ATT MTU).
pub fn records(data: &[u8]) -> Records<'_> {
    Records(data)
}

/// The records of a TLV list ([`records`]).
#[derive(Debug, Clone)]
pub struct Records<'a>(&'a [u8]);

impl<'a> Iterator for Records<'a> {
    type Item = (u8, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let [tag, len, tail @ ..] = self.0 else {
            return None;
        };
        let len = *len as usize;
        if tail.len() < len {
            self.0 = &[];
            return None;
        }
        let (v, next) = tail.split_at(len);
        self.0 = next;
        Some((*tag, v))
    }
}

/// Adds the node's records (Wi-Fi, registration) to a Status list.
pub fn put_node(t: &mut Tlv, node: &NodeFacts) {
    use status_tag::*;
    match node.wifi {
        Wifi::NotConfigured => {
            t.put_u8(WIFI, 0);
        }
        Wifi::Joining => {
            t.put_u8(WIFI, 1);
        }
        Wifi::Connected(ip) => {
            t.put_u8(WIFI, 2).put(WIFI_ADDRESS, &ip.octets());
        }
        Wifi::Failed { reason } => {
            t.put_u8(WIFI, 3).put_u16(WIFI_REASON, reason);
        }
    }
    match node.registration {
        Registration::Off => {
            t.put_u8(REGISTRATION, 0);
        }
        Registration::Pending => {
            t.put_u8(REGISTRATION, 1);
        }
        Registration::Registered { address, port } => {
            t.put_u8(REGISTRATION, 2);
            match address {
                IpAddr::V4(a) => t.put(PUBLIC_ADDRESS, &a.octets()),
                IpAddr::V6(a) => t.put(PUBLIC_ADDRESS, &a.octets()),
            };
            if let Some(p) = port {
                t.put_u16(PUBLIC_PORT, p);
            }
        }
        Registration::Failed { network } => {
            t.put_u8(REGISTRATION, 3)
                .put_u8(REGISTRATION_FAILURE, if network { 1 } else { 2 });
        }
    }
}

/// Field ids as record bytes.
pub fn field_ids(fields: impl Iterator<Item = Field>) -> Vec<u8> {
    fields.map(Field::id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn setting_writes() {
        let w = parse_setting(&[0x01, 0, b'a', b'b']).unwrap();
        assert_eq!(
            (w.field, w.op, w.value),
            (Field::WifiSsid, Op::Set, &b"ab"[..])
        );
        assert_eq!(parse_setting(&[0x01, 0]).unwrap().value, b"");
        assert_eq!(parse_setting(&[0x05, 1, b'9']).unwrap().op, Op::Append);
        assert_eq!(parse_setting(&[0x05, 2]).unwrap().op, Op::Clear);
        assert_eq!(
            parse_setting(&[0x05, 2, b'x']).unwrap_err().code,
            Code::Malformed
        );
        assert_eq!(parse_setting(&[0x05, 3]).unwrap_err().code, Code::Malformed);
        assert_eq!(parse_setting(&[0x05]).unwrap_err().code, Code::Malformed);
        assert_eq!(parse_setting(&[]).unwrap_err().code, Code::Malformed);
        assert_eq!(
            parse_setting(&[0x7f, 0]).unwrap_err().code,
            Code::UnknownField
        );
    }

    #[test]
    fn setting_write_debug_hides_the_value() {
        let w = parse_setting(b"\x02\x00example-passphrase").unwrap();
        let s = alloc::format!("{w:?}");
        assert_eq!(s, "SettingWrite(wifi_pass Set, 18 bytes)");
    }

    #[test]
    fn commands() {
        assert_eq!(parse_command(&[1]).unwrap(), Command::Apply);
        assert_eq!(parse_command(&[2]).unwrap(), Command::Discard);
        assert_eq!(parse_command(&[3]).unwrap(), Command::Close);
        assert!(parse_command(&[1, 0]).is_err());
        assert!(parse_command(&[0]).is_err());
        assert!(parse_command(&[]).is_err());
        assert_eq!(att_error(Code::Malformed), 0x8e);
    }

    #[test]
    fn tlv_round_trip_skips_unknown_and_stops_at_a_cut() {
        let mut t = Tlv::new();
        t.put_u8(0x10, 1).put(0x7e, b"future").put_u16(0x15, 300);
        let bytes = t.into_bytes();
        let got: Vec<(u8, &[u8])> = records(&bytes).collect();
        assert_eq!(
            got,
            vec![
                (0x10, &[1u8][..]),
                (0x7e, &b"future"[..]),
                (0x15, &[44u8, 1][..])
            ]
        );
        // Cut in the middle of the second record, as an MTU-limited
        // notification would be.
        assert_eq!(records(&bytes[..5]).count(), 1);
        assert_eq!(records(&[]).count(), 0);
        let mut long = Tlv::new();
        long.put(1, &[0u8; 300]);
        assert_eq!(long.into_bytes().len(), 257);
    }

    #[test]
    fn node_records() {
        let mut t = Tlv::new();
        put_node(
            &mut t,
            &NodeFacts {
                wifi: Wifi::Connected(Ipv4Addr::new(192, 0, 2, 10)),
                registration: Registration::Registered {
                    address: IpAddr::V4(Ipv4Addr::new(198, 51, 100, 7)),
                    port: Some(4569),
                },
            },
        );
        let bytes = t.into_bytes();
        let got: Vec<(u8, &[u8])> = records(&bytes).collect();
        assert_eq!(
            got,
            vec![
                (status_tag::WIFI, &[2u8][..]),
                (status_tag::WIFI_ADDRESS, &[192, 0, 2, 10][..]),
                (status_tag::REGISTRATION, &[2][..]),
                (status_tag::PUBLIC_ADDRESS, &[198, 51, 100, 7][..]),
                (status_tag::PUBLIC_PORT, &[0xd9, 0x11][..]),
            ]
        );
        let mut t = Tlv::new();
        put_node(
            &mut t,
            &NodeFacts {
                wifi: Wifi::Failed { reason: 201 },
                registration: Registration::Failed { network: true },
            },
        );
        let bytes = t.into_bytes();
        let got: Vec<(u8, &[u8])> = records(&bytes).collect();
        assert_eq!(
            got,
            vec![
                (status_tag::WIFI, &[3u8][..]),
                (status_tag::WIFI_REASON, &[201, 0][..]),
                (status_tag::REGISTRATION, &[3][..]),
                (status_tag::REGISTRATION_FAILURE, &[1][..]),
            ]
        );
    }
}
