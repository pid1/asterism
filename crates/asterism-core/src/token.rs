//! Stateless call tokens (IAX subclass CALLTOKEN 0x28, IE CALLTOKEN 0x36).
//!
//! Call tokens are not in RFC 5456. Values are from the IANA "Inter-Asterisk
//! eXchange (IAX) Parameters" registry; the exchange is described in the
//! Asterisk "IAX2 Security" document
//! (<https://docs.asterisk.org/Configuration/Channel-Drivers/Inter-Asterisk-eXchange-protocol-version-2-IAX2/IAX2-Security/>):
//!
//! 1. A caller announces support by sending its first request (NEW) with an
//!    empty CALLTOKEN IE.
//! 2. The server answers with a CALLTOKEN frame, source call number 0,
//!    carrying a CALLTOKEN IE whose value is opaque to the client.
//! 3. The client resends the request with the CALLTOKEN IE set to that value.
//! 4. The server validates the token without having stored state; on failure
//!    it drops the request silently.
//!
//! The token here is opaque to peers and specific to Asterism:
//! 16 hex digits of the issue time (seconds, big-endian u64) followed by 32
//! hex digits of HMAC-SHA256(key, context || address || issue time),
//! truncated to 128 bits. It is always exactly [`TOKEN_LEN`] ASCII bytes, well
//! under the 255-octet IE limit. IPv4-mapped IPv6 addresses are treated as
//! the IPv4 address so a dual-stack socket does not change the result.

use core::net::{IpAddr, SocketAddr};

use hmac::digest::KeyInit;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

/// Length of an encoded token in ASCII bytes.
pub const TOKEN_LEN: usize = 48;
const TS_HEX_LEN: usize = 16;
const MAC_BYTES: usize = 16;
const CONTEXT: &[u8] = b"asterism-calltoken-v1";

/// Secret key for issuing and checking tokens. Generate 32 random bytes at
/// first boot and keep them in protected storage.
#[derive(Clone)]
pub struct TokenKey([u8; 32]);

impl TokenKey {
    /// Wraps 32 secret bytes.
    pub const fn new(bytes: [u8; 32]) -> Self {
        TokenKey(bytes)
    }
}

impl core::fmt::Debug for TokenKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("TokenKey(..)")
    }
}

/// An issued call token: [`TOKEN_LEN`] lowercase hex ASCII bytes, ready to
/// place in a CALLTOKEN IE.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct CallToken([u8; TOKEN_LEN]);

impl CallToken {
    /// The token bytes.
    pub fn as_bytes(&self) -> &[u8; TOKEN_LEN] {
        &self.0
    }

    /// The token as a string (always ASCII).
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.0).unwrap_or("")
    }
}

impl core::fmt::Debug for CallToken {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_tuple("CallToken").field(&self.as_str()).finish()
    }
}

fn mac_hex(key: &TokenKey, peer: SocketAddr, issued: u64) -> [u8; MAC_BYTES * 2] {
    // HMAC accepts keys of any length, so this branch is unreachable; it is
    // handled without panicking by keying with zeros, which then never
    // matches a token issued under the real key.
    let mut mac = <HmacSha256 as KeyInit>::new_from_slice(&key.0)
        .unwrap_or_else(|_| <HmacSha256 as KeyInit>::new(&Default::default()));
    mac.update(CONTEXT);
    let ip = match peer.ip() {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(v6)),
        v4 => v4,
    };
    match ip {
        IpAddr::V4(v4) => {
            mac.update(&[4]);
            mac.update(&v4.octets());
        }
        IpAddr::V6(v6) => {
            mac.update(&[6]);
            mac.update(&v6.octets());
        }
    }
    mac.update(&peer.port().to_be_bytes());
    mac.update(&issued.to_be_bytes());
    let full = mac.finalize().into_bytes();
    let mut out = [0u8; MAC_BYTES * 2];
    crate::hex_encode_into(&full[..MAC_BYTES], &mut out);
    out
}

/// Issues a token for `peer` at time `now_secs` (any monotonic or wall-clock
/// seconds count, as long as [`verify`] is given the same clock).
pub fn issue(key: &TokenKey, peer: SocketAddr, now_secs: u64) -> CallToken {
    let mut out = [0u8; TOKEN_LEN];
    let (ts, mac) = out.split_at_mut(TS_HEX_LEN);
    crate::hex_encode_into(&now_secs.to_be_bytes(), ts);
    mac.copy_from_slice(&mac_hex(key, peer, now_secs));
    CallToken(out)
}

fn parse_hex_u64(hex: &[u8]) -> Option<u64> {
    if hex.len() != TS_HEX_LEN {
        return None;
    }
    let mut v: u64 = 0;
    for &c in hex {
        let d = match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            _ => return None,
        };
        v = (v << 4) | u64::from(d);
    }
    Some(v)
}

/// Checks a token received from `peer` at `now_secs`.
///
/// Fails if the token is malformed, was issued for another address or port,
/// was issued in the future, or is older than `max_age_secs`. The MAC is
/// compared in constant time.
pub fn verify(
    key: &TokenKey,
    peer: SocketAddr,
    now_secs: u64,
    max_age_secs: u64,
    token: &[u8],
) -> bool {
    if token.len() != TOKEN_LEN {
        return false;
    }
    let (ts_hex, mac) = token.split_at(TS_HEX_LEN);
    let Some(issued) = parse_hex_u64(ts_hex) else {
        return false;
    };
    let Some(age) = now_secs.checked_sub(issued) else {
        return false;
    };
    if age > max_age_secs {
        return false;
    }
    mac_hex(key, peer, issued).ct_eq(mac).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::net::{Ipv4Addr, Ipv6Addr, SocketAddrV6};

    const KEY: TokenKey = TokenKey::new([7; 32]);

    fn v4(a: u8, port: u16) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, a)), port)
    }

    #[test]
    fn issue_and_verify() {
        let peer = v4(1, 4569);
        let t = issue(&KEY, peer, 1_000);
        assert_eq!(t.as_bytes().len(), TOKEN_LEN);
        assert!(t
            .as_bytes()
            .iter()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_eq!(&t.as_str()[..16], "00000000000003e8");
        assert!(verify(&KEY, peer, 1_000, 10, t.as_bytes()));
        assert!(verify(&KEY, peer, 1_010, 10, t.as_bytes()));
        // Too old, from the future, other address, other port, other key.
        assert!(!verify(&KEY, peer, 1_011, 10, t.as_bytes()));
        assert!(!verify(&KEY, peer, 999, 10, t.as_bytes()));
        assert!(!verify(&KEY, v4(2, 4569), 1_000, 10, t.as_bytes()));
        assert!(!verify(&KEY, v4(1, 4570), 1_000, 10, t.as_bytes()));
        assert!(!verify(
            &TokenKey::new([8; 32]),
            peer,
            1_000,
            10,
            t.as_bytes()
        ));
    }

    #[test]
    fn tampering_fails() {
        let peer = v4(1, 4569);
        let t = issue(&KEY, peer, 5_000);
        for i in 0..TOKEN_LEN {
            let mut b = *t.as_bytes();
            b[i] = if b[i] == b'0' { b'1' } else { b'0' };
            assert!(!verify(&KEY, peer, 5_000, 1_000_000, &b), "byte {i}");
        }
        // Uppercase hex is not accepted (tokens are issued lowercase).
        let mut b = *t.as_bytes();
        b.make_ascii_uppercase();
        if b != *t.as_bytes() {
            assert!(!verify(&KEY, peer, 5_000, 10, &b));
        }
        assert!(!verify(&KEY, peer, 5_000, 10, &t.as_bytes()[..47]));
        assert!(!verify(&KEY, peer, 5_000, 10, b""));
        assert!(!verify(&KEY, peer, 5_000, 10, &[0xff; 48]));
    }

    #[test]
    fn extremes() {
        let peer = v4(1, 1);
        let t = issue(&KEY, peer, u64::MAX);
        assert!(verify(&KEY, peer, u64::MAX, 0, t.as_bytes()));
        let t = issue(&KEY, peer, 0);
        assert!(verify(&KEY, peer, u64::MAX, u64::MAX, t.as_bytes()));
        assert!(!verify(&KEY, peer, u64::MAX, u64::MAX - 1, t.as_bytes()));
    }

    #[test]
    fn ipv6_and_mapped() {
        let mapped = SocketAddr::V6(SocketAddrV6::new(
            Ipv4Addr::new(192, 0, 2, 1).to_ipv6_mapped(),
            4569,
            0,
            0,
        ));
        let t = issue(&KEY, v4(1, 4569), 42);
        assert!(verify(&KEY, mapped, 42, 10, t.as_bytes()));
        let v6 = SocketAddr::new(
            IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1)),
            4569,
        );
        let t6 = issue(&KEY, v6, 42);
        assert!(verify(&KEY, v6, 42, 10, t6.as_bytes()));
        assert!(!verify(&KEY, v4(1, 4569), 42, 10, t6.as_bytes()));
    }

    #[test]
    fn debug_hides_key() {
        assert_eq!(alloc::format!("{KEY:?}"), "TokenKey(..)");
    }
}
