//! The packets below were made by a separate encoder (Python, with OpenSSL
//! for AES) from MeshCore's documentation, not by this crate.

extern crate std;

use alloc::format;
use alloc::string::ToString;
use alloc::vec::Vec;

use super::*;

const PUBLIC: &str = "150011e6d6a3c302646a98fa8589bbec24be5d935a7413e1aefa5a33d6c1d43beaaff7a8b5";
const PUBLIC_3HOPS: &str =
    "150301020311e6d6a3c302646a98fa8589bbec24be5d935a7413e1aefa5a33d6c1d43beaaff7a8b5";
const PUBLIC_2BYTE_PATH: &str =
    "154300010203040511e6d6a3c302646a98fa8589bbec24be5d935a7413e1aefa5a33d6c1d43beaaff7a8b5";
const PUBLIC_TRANSPORT: &str =
    "14112233440011e6d6a3c302646a98fa8589bbec24be5d935a7413e1aefa5a33d6c1d43beaaff7a8b5";
const HASHTAG: &str = "1500d95c7874a195d5c4740674b2efd4c4f30b4a2c52c74fecf7d8a33064a6c60930a7e973";
const KEY32: &str = "1500ae314dce6547d25c524507167a5f64ee663bd4ed1c06d63d14bc8577a9b882fb98406e";
const CLI_FLAG: &str = "15001193d7a4b53a3fb84940e8e97651c9ad2d48d0";
const BAD_UTF8: &str = "150011fc0b0682899d35ece251f3efac7ff46d1d74";

fn hex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

fn public() -> Channel {
    Channel::from_settings("public", "").unwrap()
}

#[test]
fn reads_a_public_channel_message() {
    let m = receive(&hex(PUBLIC), &public()).unwrap();
    assert_eq!(m.sender.as_deref(), Some("KA1ABC"));
    assert_eq!(m.text, "Net starts at 8");
    assert_eq!((m.sent_at, m.hops), (Some(1_766_300_000), 0));
}

#[test]
fn the_same_message_by_other_routes_has_the_same_id() {
    let id = receive(&hex(PUBLIC), &public()).unwrap().id;
    for (raw, hops) in [
        (PUBLIC_3HOPS, 3),
        (PUBLIC_2BYTE_PATH, 3),
        (PUBLIC_TRANSPORT, 0),
    ] {
        let m = receive(&hex(raw), &public()).unwrap();
        assert_eq!((m.id, m.hops), (id, hops));
    }
}

#[test]
fn hashtag_key_is_the_documented_one() {
    // docs/companion_protocol.md: `#test` has this key.
    let c = Channel::from_settings("#test", "").unwrap();
    assert_eq!(c.key[..16], hex("9cd8fcf22a47333b591d96a2b848b73f"));
    let m = receive(&hex(HASHTAG), &c).unwrap();
    assert_eq!(m.sender.as_deref(), Some("Zo\u{eb}"));
    assert_eq!(m.text, "hello 73 \u{1f600}");
}

#[test]
fn private_keys_in_hex_and_base64() {
    let k = "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20";
    let b64 = "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA=";
    let a = Channel::from_settings("club", k).unwrap();
    assert_eq!(a, Channel::from_settings("club", b64).unwrap());
    let m = receive(&hex(KEY32), &a).unwrap();
    assert_eq!((m.sender, m.text.as_str()), (None, "no name here"));
    // The FAQ gives the public key in both forms.
    let p = Channel::from_settings("x", "izOH6cXN6mrJ5e26oRXNcg==").unwrap();
    assert_eq!(p.key, public().key);
    assert_eq!(p.hash, 0x11);
}

#[test]
fn bad_settings_are_refused() {
    use ChannelError::*;
    let zero = "0".repeat(32);
    for (name, key, want) in [
        ("", "", NoName),
        ("#", "", BadName),
        ("a name that is far too long for it", "", BadName),
        ("bad\u{7}", "", BadName),
        ("club", "", NoKey),
        ("Public", "8b3387e9c5cdea6ac9e5edbaa115cd72", KeyNotUsed),
        ("#test", "AAAA", KeyNotUsed),
        ("club", "8b3387", BadKey),
        ("club", "izOH6cXN6mrJ5e26oRXNc!==", BadKey),
        ("club", "izOH6cXN6mrJ5e26oRXNch==", BadKey), // stray bits
        ("club", zero.as_str(), ZeroKey),
    ] {
        assert_eq!(Channel::from_settings(name, key), Err(want), "{name}");
    }
}

#[test]
fn debug_hides_the_key() {
    let c = Channel::from_settings("club", "00112233445566778899aabbccddeeff").unwrap();
    let s = format!("{c:?}");
    assert!(
        s.contains("club") && !s.contains("17") && !s.contains("key"),
        "{s}"
    );
    assert!(!ChannelError::BadKey.to_string().contains("0011"));
}

#[test]
fn other_traffic_is_skipped() {
    let test = Channel::from_settings("#test", "").unwrap();
    assert_eq!(receive(&hex(PUBLIC), &test), Err(Skip::OtherChannel));
    let mut raw = hex(PUBLIC);
    raw[0] = 0x11; // an advert
    assert_eq!(receive(&raw, &public()), Err(Skip::OtherType));
    raw[0] = 0x55; // version 2
    assert_eq!(receive(&raw, &public()), Err(Skip::Malformed));
    assert_eq!(receive(&hex(CLI_FLAG), &public()), Err(Skip::NotText));
    assert_eq!(receive(&hex(BAD_UTF8), &public()), Err(Skip::NotText));
}

#[test]
fn a_changed_bit_is_not_read() {
    // Everything from the channel hash on is covered.
    let good = hex(PUBLIC);
    for i in 2..good.len() {
        for bit in 0..8 {
            let mut raw = good.clone();
            raw[i] ^= 1 << bit;
            assert_eq!(
                receive(&raw, &public()),
                Err(Skip::OtherChannel),
                "{i}.{bit}"
            );
        }
    }
}

#[test]
fn any_bytes_are_safe() {
    let good = hex(PUBLIC_2BYTE_PATH);
    for n in 0..good.len() {
        assert!(receive(&good[..n], &public()).is_err());
    }
    let mut x = 1u32;
    for n in 0..20_000usize {
        let raw: Vec<u8> = (0..n % 256)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (x >> 24) as u8
            })
            .collect();
        let _ = receive(&raw, &public());
    }
}
