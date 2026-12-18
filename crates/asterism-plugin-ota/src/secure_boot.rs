//! Secure Boot v2 signature sectors, checked the way ESP-IDF v5.5.5 checks
//! an update on a board with Secure Boot on (feature `secure-boot`).
//!
//! A board hardened with Secure Boot (`harden build --secure-boot`, board
//! id `<board>-hardened-sb`) boots only images signed with its owner's
//! Secure Boot key, so an update for it is signed twice: the app image
//! carries a Secure Boot v2 signature sector (`espsecure sign_data
//! --version 2`), and the update package's manifest is signed with the
//! Ed25519 update key over that signed image's SHA-256. On the board,
//! `esp_ota_end` makes this check (`esp_secure_boot_verify_signature` in
//! `bootloader_support/src/secure_boot_v2/secure_boot_signatures_app.c`)
//! after the image is written and before the slot can be selected. This
//! module is the same check for the host tools (`asterism-ota-tool sign`
//! and `verify`), so a package that a Secure Boot board would refuse is
//! refused on the computer, before it is ever uploaded.
//!
//! Scheme: RSA-3072 with RSASSA-PSS (SHA-256, MGF1-SHA-256, 32-byte salt),
//! the only Secure Boot v2 scheme the ESP32-S3 and ESP32-S2 ROMs support.
//! A key is trusted when the SHA-256 of its public key fields in the
//! signature block (`n`, `e`, `rinv`, `m'`, 776 bytes, little-endian as the
//! chip's RSA peripheral reads them) equals a digest the board has in eFuse
//! (`espsecure digest_sbv2_public_key`, what `espefuse burn_key_digest`
//! burns). The public key's validity comes only from that digest; the
//! signature itself is then checked with it.
//!
//! The firmware does not use this module: on the board ESP-IDF makes the
//! check, against the digest in its eFuses.

use num_bigint::BigUint;
use sha2::{Digest, Sha256};

/// A flash sector; the signature sector starts on one, after the image.
pub const SECTOR: usize = 4096;
/// An MMU page. ESP-IDF pads a Secure Boot app (`elf2image
/// --secure-pad-v2`) so the signed part ends on one: everything the app
/// maps from flash is then covered by the signature.
pub const MMU_PAGE: usize = 0x1_0000;
/// One signature block (`ets_secure_boot_sig_block_t`).
pub const BLOCK_LEN: usize = 1216;
/// Signature blocks a sector can hold (and keys a chip can trust).
pub const BLOCKS: usize = 3;
/// `ETS_SECURE_BOOT_V2_SIGNATURE_MAGIC`.
pub const MAGIC: u8 = 0xE7;
/// Scheme byte for RSA-3072 (`SIG_BLOCK_VERSION_RSA`).
pub const VERSION_RSA: u8 = 0x02;
/// A public key digest, as burned into eFuse.
pub type KeyDigest = [u8; 32];

const IMAGE_DIGEST: core::ops::Range<usize> = 4..36;
const KEY: core::ops::Range<usize> = 36..812;
const N: core::ops::Range<usize> = 36..420;
const E: core::ops::Range<usize> = 420..424;
const SIGNATURE: core::ops::Range<usize> = 812..1196;
const CRC: core::ops::Range<usize> = 1196..1200;
const RSA_LEN: usize = 384;

/// Why a signed image is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Not a whole number of sectors, or nothing before the signature
    /// sector: not an image signed with `espsecure sign_data --version 2`.
    Length(usize),
    /// No valid signature block (magic, CRC, RSA scheme): the image is not
    /// signed for Secure Boot v2.
    Unsigned,
    /// Signed, but by no key this board trusts.
    UntrustedKey,
    /// Signed with a trusted key, but the signature does not match the
    /// image (the image was changed after signing, or the block is forged).
    BadSignature,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::Length(n) => write!(
                f,
                "the image is {n} bytes, not an image followed by a 4096-byte Secure Boot signature sector"
            ),
            Error::Unsigned => f.write_str(
                "the image has no Secure Boot v2 signature (sign it with this board's Secure Boot key)",
            ),
            Error::UntrustedKey => {
                f.write_str("the image is signed with a Secure Boot key this board does not trust")
            }
            Error::BadSignature => f.write_str(
                "the image's Secure Boot signature does not match the image (changed after signing?)",
            ),
        }
    }
}

/// The CRC-32 (IEEE, as zlib and `esp_rom_crc32_le`) of `data`.
fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

/// A block is valid when its magic, CRC and scheme are right
/// (`validate_signature_block`).
fn valid_block(block: &[u8]) -> bool {
    block[0] == MAGIC
        && block[1] == VERSION_RSA
        && block[CRC] == crc32(&block[..CRC.start]).to_le_bytes()
}

/// The digest of the public key in a signature block.
pub fn block_key_digest(block: &[u8]) -> KeyDigest {
    Sha256::digest(&block[KEY]).into()
}

/// MGF1 with SHA-256, XORed into `out`.
fn mgf1_xor(seed: &[u8], out: &mut [u8]) {
    for (counter, chunk) in out.chunks_mut(32).enumerate() {
        let mut h = Sha256::new();
        h.update(seed);
        h.update((counter as u32).to_be_bytes());
        for (o, m) in chunk.iter_mut().zip(h.finalize()) {
            *o ^= m;
        }
    }
}

/// RSASSA-PSS verification (RFC 8017 8.1.2 and 9.1.2) of `m_hash` with a
/// 3072-bit key, SHA-256, MGF1-SHA-256 and a 32-byte salt, as the ROM's
/// `ets_rsa_pss_verify` and ESP-IDF's mbedTLS check. Numbers are
/// little-endian, as in the signature block.
fn rsa_pss_verify(n_le: &[u8], e: u32, sig_le: &[u8], m_hash: &[u8; 32]) -> bool {
    let n = BigUint::from_bytes_le(n_le);
    if n.bits() != 8 * RSA_LEN as u64 || e < 3 || e % 2 == 0 {
        return false;
    }
    let s = BigUint::from_bytes_le(sig_le);
    if s >= n {
        return false;
    }
    let m = s.modpow(&BigUint::from(e), &n).to_bytes_be();
    if m.len() > RSA_LEN {
        return false;
    }
    // EM, left-padded to emLen = 384 (emBits = 3071).
    let mut em = [0u8; RSA_LEN];
    em[RSA_LEN - m.len()..].copy_from_slice(&m);
    const H_LEN: usize = 32;
    const S_LEN: usize = 32;
    const DB_LEN: usize = RSA_LEN - H_LEN - 1;
    if em[RSA_LEN - 1] != 0xBC || em[0] & 0x80 != 0 {
        return false;
    }
    let (masked_db, rest) = em.split_at_mut(DB_LEN);
    let h = &rest[..H_LEN];
    mgf1_xor(h, masked_db);
    let db = masked_db;
    db[0] &= 0x7F;
    let ps_len = DB_LEN - S_LEN - 1;
    if db[..ps_len].iter().any(|&b| b != 0) || db[ps_len] != 0x01 {
        return false;
    }
    let salt = &db[DB_LEN - S_LEN..];
    let mut hh = Sha256::new();
    hh.update([0u8; 8]);
    hh.update(m_hash);
    hh.update(salt);
    hh.finalize().as_slice() == h
}

/// Checks `signed` (an app image followed by its 4096-byte signature
/// sector, as `espsecure sign_data --version 2` writes it) against the key
/// digests a board trusts. Returns the index of the block that verified.
///
/// Like ESP-IDF on the board: every valid block whose key is trusted is
/// tried in turn, and the image is accepted when one of them verifies
/// over the SHA-256 of everything before the signature sector. A block
/// must also carry that SHA-256 (the bootloader checks it at every boot).
pub fn verify(signed: &[u8], trusted: &[KeyDigest]) -> Result<usize, Error> {
    let len = signed.len();
    if len < 2 * SECTOR || len % SECTOR != 0 {
        return Err(Error::Length(len));
    }
    let (image, sector) = signed.split_at(len - SECTOR);
    let digest: [u8; 32] = Sha256::digest(image).into();
    let mut any_valid = false;
    let mut any_trusted = false;
    for (i, block) in sector.chunks(BLOCK_LEN).take(BLOCKS).enumerate() {
        if !valid_block(block) {
            continue;
        }
        any_valid = true;
        if !trusted.contains(&block_key_digest(block)) {
            continue;
        }
        any_trusted = true;
        let e = u32::from_le_bytes([block[E][0], block[E][1], block[E][2], block[E][3]]);
        if block[IMAGE_DIGEST] == digest && rsa_pss_verify(&block[N], e, &block[SIGNATURE], &digest)
        {
            return Ok(i);
        }
    }
    Err(if any_trusted {
        Error::BadSignature
    } else if any_valid {
        Error::UntrustedKey
    } else {
        Error::Unsigned
    })
}

/// True if the signed part of `signed` ends on an MMU page, as an app
/// built for Secure Boot (`elf2image --secure-pad-v2`) does.
pub fn padded(signed: &[u8]) -> bool {
    signed.len() >= SECTOR && (signed.len() - SECTOR) % MMU_PAGE == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_zlib() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn lengths() {
        assert_eq!(verify(&[], &[]), Err(Error::Length(0)));
        assert_eq!(verify(&[0xFF; SECTOR], &[]), Err(Error::Length(SECTOR)));
        assert_eq!(
            verify(&[0xFF; 2 * SECTOR + 1], &[]),
            Err(Error::Length(2 * SECTOR + 1))
        );
        assert_eq!(verify(&[0xFF; 2 * SECTOR], &[]), Err(Error::Unsigned));
        assert!(padded(&[0u8; MMU_PAGE + SECTOR]));
        assert!(!padded(&[0u8; 2 * SECTOR]));
    }

    #[test]
    fn pss_rejects_garbage() {
        let mut n = [0xFFu8; RSA_LEN];
        n[0] = 0xFD;
        assert!(!rsa_pss_verify(&n, 65537, &[1u8; RSA_LEN], &[0u8; 32]));
        // A modulus that is not 3072 bits is refused outright.
        assert!(!rsa_pss_verify(
            &[0x01; RSA_LEN / 2],
            65537,
            &[1u8; RSA_LEN / 2],
            &[0u8; 32]
        ));
        // An even exponent is not RSA.
        assert!(!rsa_pss_verify(&n, 65536, &[1u8; RSA_LEN], &[0u8; 32]));
    }
}
