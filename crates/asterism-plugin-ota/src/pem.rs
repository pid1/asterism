//! Ed25519 keys in the PEM files OpenSSL writes:
//!
//! ```sh
//! openssl genpkey -algorithm ed25519 -out key.pem      # private (PKCS#8)
//! openssl pkey -in key.pem -pubout -out key.pub.pem    # public (SPKI)
//! ```
//!
//! An Ed25519 key's DER encoding is a fixed prefix and the 32 key bytes
//! (RFC 8410), so no general ASN.1 parser is needed.

use alloc::string::String;
use alloc::vec::Vec;

/// DER prefix of an Ed25519 SubjectPublicKeyInfo.
const SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];
/// DER prefix of an Ed25519 PKCS#8 v1 private key.
#[cfg(any(test, feature = "sign"))]
const PKCS8_PREFIX: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];

/// Why a key file was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PemError {
    /// No `-----BEGIN <label>-----` / `-----END <label>-----` block.
    NoBlock,
    /// Bad base64.
    Base64,
    /// Not an Ed25519 key of the expected kind.
    NotEd25519,
}

impl core::fmt::Display for PemError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            PemError::NoBlock => "no PEM block of the expected kind",
            PemError::Base64 => "bad base64 in the PEM block",
            PemError::NotEd25519 => "not an Ed25519 key",
        })
    }
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn decode_char(c: u8) -> Option<u8> {
    ALPHABET.iter().position(|&a| a == c).map(|p| p as u8)
}

/// Standard base64 with padding; whitespace is skipped.
pub fn base64_decode(text: &str) -> Result<Vec<u8>, PemError> {
    let chars: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if chars.len() % 4 != 0 {
        return Err(PemError::Base64);
    }
    let mut out = Vec::with_capacity(chars.len() / 4 * 3);
    for (i, quad) in chars.chunks(4).enumerate() {
        let last = i == chars.len() / 4 - 1;
        let pad = quad.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 || (pad > 0 && !last) || quad[..4 - pad].contains(&b'=') {
            return Err(PemError::Base64);
        }
        let mut n: u32 = 0;
        for &c in &quad[..4 - pad] {
            n = (n << 6) | u32::from(decode_char(c).ok_or(PemError::Base64)?);
        }
        n <<= 6 * pad as u32;
        let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        out.extend_from_slice(&bytes[..3 - pad]);
    }
    Ok(out)
}

/// Standard base64 with padding.
pub fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let mut b = [0u8; 3];
        b[..chunk.len()].copy_from_slice(chunk);
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The base64 text of the first `label` block.
fn block<'a>(pem: &'a str, label: &str) -> Result<&'a str, PemError> {
    let begin = alloc::format!("-----BEGIN {label}-----");
    let end = alloc::format!("-----END {label}-----");
    let start = pem.find(&begin).ok_or(PemError::NoBlock)? + begin.len();
    let len = pem[start..].find(&end).ok_or(PemError::NoBlock)?;
    Ok(&pem[start..start + len])
}

fn wrap(label: &str, der: &[u8]) -> String {
    let b64 = base64_encode(der);
    let mut s = alloc::format!("-----BEGIN {label}-----\n");
    for line in b64.as_bytes().chunks(64) {
        s.push_str(core::str::from_utf8(line).unwrap_or(""));
        s.push('\n');
    }
    s.push_str(&alloc::format!("-----END {label}-----\n"));
    s
}

/// The 32-byte Ed25519 public key in a `PUBLIC KEY` PEM block.
pub fn parse_public_key(pem: &str) -> Result<[u8; 32], PemError> {
    let der = base64_decode(block(pem, "PUBLIC KEY")?)?;
    if der.len() != SPKI_PREFIX.len() + 32 || der[..SPKI_PREFIX.len()] != SPKI_PREFIX {
        return Err(PemError::NotEd25519);
    }
    let mut k = [0u8; 32];
    k.copy_from_slice(&der[SPKI_PREFIX.len()..]);
    Ok(k)
}

/// A `PUBLIC KEY` PEM block for a 32-byte Ed25519 public key.
pub fn public_key_pem(key: &[u8; 32]) -> String {
    let mut der = Vec::from(SPKI_PREFIX);
    der.extend_from_slice(key);
    wrap("PUBLIC KEY", &der)
}

/// The 32-byte Ed25519 seed in a `PRIVATE KEY` (PKCS#8 v1) PEM block.
#[cfg(any(test, feature = "sign"))]
pub fn parse_private_key(pem: &str) -> Result<[u8; 32], PemError> {
    let der = base64_decode(block(pem, "PRIVATE KEY")?)?;
    if der.len() != PKCS8_PREFIX.len() + 32 || der[..PKCS8_PREFIX.len()] != PKCS8_PREFIX {
        return Err(PemError::NotEd25519);
    }
    let mut k = [0u8; 32];
    k.copy_from_slice(&der[PKCS8_PREFIX.len()..]);
    Ok(k)
}

/// A `PRIVATE KEY` (PKCS#8 v1) PEM block for an Ed25519 seed.
#[cfg(any(test, feature = "sign"))]
pub fn private_key_pem(seed: &[u8; 32]) -> String {
    let mut der = Vec::from(PKCS8_PREFIX);
    der.extend_from_slice(seed);
    wrap("PRIVATE KEY", &der)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trip() {
        for n in 0..40 {
            let data: Vec<u8> = (0..n as u8).map(|i| i.wrapping_mul(37)).collect();
            assert_eq!(base64_decode(&base64_encode(&data)).unwrap(), data);
        }
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_decode("Zm8=").unwrap(), b"fo");
        for bad in ["Zm8", "Z=8=", "Zm==Zm9v", "Zm9v!A==", "===="] {
            assert!(base64_decode(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn openssl_keys() {
        // `openssl genpkey -algorithm ed25519` output for RFC 8032 test 1's
        // key, and its public half.
        let private = "-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEIJ1hsZ3v/VpguoRK9JLsLMREScVpezJpGXA7rAMcrn9g\n-----END PRIVATE KEY-----\n";
        let public = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo=\n-----END PUBLIC KEY-----\n";
        let seed = parse_private_key(private).unwrap();
        assert_eq!(seed[..2], [0x9d, 0x61]);
        let pk = parse_public_key(public).unwrap();
        assert_eq!(pk, crate::manifest::public_key_for(&seed));
        assert_eq!(public_key_pem(&pk), public);
        assert_eq!(private_key_pem(&seed), private);
        assert_eq!(parse_public_key(private), Err(PemError::NoBlock));
        assert_eq!(parse_private_key(public), Err(PemError::NoBlock));
    }

    #[test]
    fn refuses_other_key_types() {
        // An EC P-256 public key.
        let ec = "-----BEGIN PUBLIC KEY-----\nMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==\n-----END PUBLIC KEY-----\n";
        assert_eq!(parse_public_key(ec), Err(PemError::NotEd25519));
    }
}
