//! The Secure Boot v2 check a board with Secure Boot makes on an update
//! (`asterism_plugin_ota::secure_boot`), against signature sectors made
//! by `espsecure sign_data --version 2` with throwaway RSA-3072 keys
//! (tests/data/secure-boot/make_fixtures.py; the keys were deleted).
//!
//! One way in: an image whose signature sector holds a valid block, by a
//! key whose digest the board trusts, that verifies over the image. Every
//! other case below is refused.

use asterism_plugin_ota::secure_boot::{self, Error, KeyDigest, BLOCK_LEN, SECTOR};

const KEY_A: &[u8] = include_bytes!("data/secure-boot/key-a.digest");
const KEY_B: &[u8] = include_bytes!("data/secure-boot/key-b.digest");
const SIG_A: &[u8] = include_bytes!("data/secure-boot/key-a.sig");
const SIG_B_A: &[u8] = include_bytes!("data/secure-boot/keys-b-a.sig");

/// The image the fixtures signed (make_fixtures.py's `image()`).
fn image() -> Vec<u8> {
    let mut b = vec![0u8; 0x10000];
    b[0] = 0xE9;
    b[1] = 1;
    b[12] = 9;
    b[32..36].copy_from_slice(&0xABCD_5432u32.to_le_bytes());
    b[48..53].copy_from_slice(b"1.2.3");
    for (i, x) in b.iter_mut().enumerate().skip(80) {
        *x = (i % 251) as u8;
    }
    b
}

fn signed(sector: &[u8]) -> Vec<u8> {
    let mut v = image();
    v.extend_from_slice(sector);
    v
}

fn digest(d: &[u8]) -> KeyDigest {
    d.try_into().unwrap()
}

/// Recomputes a block's CRC after a test changed it, so only the change
/// under test can make the check fail.
fn fix_crc(block: &mut [u8]) {
    let mut crc = !0u32;
    for &b in &block[..1196] {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    block[1196..1200].copy_from_slice(&(!crc).to_le_bytes());
}

#[test]
fn accepts_an_image_signed_with_a_trusted_key() {
    let s = signed(SIG_A);
    assert_eq!(secure_boot::verify(&s, &[digest(KEY_A)]), Ok(0));
    // Among several trusted digests (a chip holds up to three).
    assert_eq!(
        secure_boot::verify(&s, &[digest(KEY_B), digest(KEY_A)]),
        Ok(0)
    );
    assert!(secure_boot::padded(&s));
    assert_eq!(
        secure_boot::block_key_digest(&SIG_A[..BLOCK_LEN]),
        digest(KEY_A)
    );
}

#[test]
fn accepts_a_trusted_key_in_any_block() {
    let s = signed(SIG_B_A);
    assert_eq!(secure_boot::verify(&s, &[digest(KEY_A)]), Ok(1));
    assert_eq!(secure_boot::verify(&s, &[digest(KEY_B)]), Ok(0));
}

#[test]
fn refuses_an_untrusted_key() {
    assert_eq!(
        secure_boot::verify(&signed(SIG_A), &[digest(KEY_B)]),
        Err(Error::UntrustedKey)
    );
    assert_eq!(
        secure_boot::verify(&signed(SIG_A), &[]),
        Err(Error::UntrustedKey)
    );
}

#[test]
fn refuses_an_image_changed_after_signing() {
    for at in [0, 1, 12, 48, 0x8000, 0xFFFF] {
        let mut s = signed(SIG_A);
        s[at] ^= 1;
        assert_eq!(
            secure_boot::verify(&s, &[digest(KEY_A)]),
            Err(Error::BadSignature),
            "byte {at}"
        );
    }
}

#[test]
fn refuses_a_forged_signature() {
    // The trusted public key copied into a block with a wrong signature,
    // or with the right image digest field but a signature over another.
    for at in [812, 900, 1195] {
        let mut s = signed(SIG_A);
        let block = s.len() - SECTOR;
        s[block + at] ^= 0x40;
        fix_crc(&mut s[block..block + BLOCK_LEN]);
        assert_eq!(
            secure_boot::verify(&s, &[digest(KEY_A)]),
            Err(Error::BadSignature),
            "signature byte {at}"
        );
    }
    // The image digest field alone changed: the bootloader would refuse it.
    let mut s = signed(SIG_A);
    let block = s.len() - SECTOR;
    s[block + 4] ^= 1;
    fix_crc(&mut s[block..block + BLOCK_LEN]);
    assert_eq!(
        secure_boot::verify(&s, &[digest(KEY_A)]),
        Err(Error::BadSignature)
    );
}

#[test]
fn refuses_an_invalid_block() {
    let block = image().len();
    // Wrong CRC.
    let mut s = signed(SIG_A);
    s[block + 1196] ^= 1;
    assert_eq!(
        secure_boot::verify(&s, &[digest(KEY_A)]),
        Err(Error::Unsigned)
    );
    // Wrong magic.
    let mut s = signed(SIG_A);
    s[block] = 0xE8;
    fix_crc(&mut s[block..block + BLOCK_LEN]);
    assert_eq!(
        secure_boot::verify(&s, &[digest(KEY_A)]),
        Err(Error::Unsigned)
    );
    // Another scheme (ECDSA, 0x03): the S3 and S2 verify RSA only.
    let mut s = signed(SIG_A);
    s[block + 1] = 0x03;
    fix_crc(&mut s[block..block + BLOCK_LEN]);
    assert_eq!(
        secure_boot::verify(&s, &[digest(KEY_A)]),
        Err(Error::Unsigned)
    );
}

#[test]
fn refuses_an_unsigned_image() {
    // An image padded like a signed one, with an erased sector after it.
    let mut s = image();
    s.extend_from_slice(&[0xFF; SECTOR]);
    assert_eq!(
        secure_boot::verify(&s, &[digest(KEY_A)]),
        Err(Error::Unsigned)
    );
    // The bare image: its last sector is image, not a signature.
    assert_eq!(
        secure_boot::verify(&image(), &[digest(KEY_A)]),
        Err(Error::Unsigned)
    );
    // A signature sector that does not start on a sector boundary.
    let mut s = image();
    s.push(0);
    s.extend_from_slice(SIG_A);
    assert!(matches!(
        secure_boot::verify(&s, &[digest(KEY_A)]),
        Err(Error::Length(_))
    ));
}

#[test]
fn refuses_trailing_data_after_the_signature() {
    let mut s = signed(SIG_A);
    s.extend_from_slice(&[0xFF; SECTOR]);
    assert_eq!(
        secure_boot::verify(&s, &[digest(KEY_A)]),
        Err(Error::Unsigned)
    );
}
