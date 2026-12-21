//! The packets below were made by a separate encoder (Python, with OpenSSL
//! for AES) from Meshtastic's documentation, not by this crate.

extern crate std;

use alloc::format;
use alloc::vec::Vec;

use super::*;

const HELLO: &str = "ffffffff0d0c0b0a443322116308000d839a7ca26d937a2ccf692074";
const LONG: &str = "ffffffff0d0c0b0a443322116308000d839a7cff779e6b2cc078746cfbf76db7dc53e03e5da6ca77c6c3b225b161a831b2b4258b789e12d8f338e40b2dd1175f317df07aebbec2ca931fc7dc12e8368ecafd31685326a0d4ba620352cab35fa36c2c20984150ca1c33e2a0";
const INFO: &str = "ffffffff0d0c0b0a443322116308000d839f7cb129ff2f3ccf2d627cfba867d1a766e3dd85f2e56ccbc9c606825dcd";
const PRIVATE: &str = "ffffffff0d0c0b0a443322116338000dbe4c962ff6c8d4ea092f1fe6f9ec262c2e";
const DIRECT: &str = "040302010d0c0b0a443322116308000d839a7cad45997c2cd77275";
const MQTT: &str = "ffffffff0d0c0b0a443322117308000d839a7ca3458461618e7c662dea";
const REACTION: &str = "ffffffff0d0c0b0a443322116308000d839a7caed3699f81931c004c98dd02c3ae3c";
const POSITION: &str = "ffffffff0d0c0b0a443322116308000d83987caf2ef70c0faa";
const SIGNED: &str = "ffffffff0d0c0b0a443322116308000d839a7cac509f6962cb79520c989803c3ae3c8c1e2ed2ab03afacdc05d8128852dad54bec11f075f88757c47f45b4373d501e9b0f9b9eb0afe37aa6a8779a16efbedd59093f4080a4db117772";
const SIMPLE2: &str = "ffffffff0d0c0b0a44332211630b000dca03a500318caddc485986";

fn hex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

fn public() -> Channel {
    Channel::from_settings("public", "", Some("LongFast")).unwrap()
}

fn read(raw: &str, c: &Channel) -> Result<Message, Skip> {
    receive(&hex(raw), c, &mut Names::default())
}

#[test]
fn reads_the_default_channel() {
    let m = read(HELLO, &public()).unwrap();
    assert_eq!(m.text, "Net at 8");
    assert_eq!((m.sender, m.sent_at, m.hops), (None, None, 0));
    assert_eq!(m.id, 0x0a0b_0c0d_1122_3344);
    // More than one cipher block, and a field after the text.
    assert!(read(LONG, &public())
        .unwrap()
        .text
        .ends_with("eight tonight"));
    assert_eq!(read(SIGNED, &public()).unwrap().text, "signed");
    // The apps' names for the same key.
    for key in ["AQ==", "0x01", "1PG7OiApB1nwvP+rz05pAQ=="] {
        let c = Channel::from_settings("LongFast", key, None).unwrap();
        assert_eq!(c, public());
        assert!(c.is_public());
    }
}

#[test]
fn relayed_copies_have_the_same_id_and_count_hops() {
    let mut raw = hex(HELLO);
    raw[12] = 3 << 5 | 1; // started with 3 hops, 1 left
    raw[15] = 0x99; // another relay
    let m = receive(&raw, &public(), &mut Names::default()).unwrap();
    assert_eq!((m.id, m.hops), (0x0a0b_0c0d_1122_3344, 2));
}

#[test]
fn names_are_learned_from_the_channel() {
    let mut names = Names::default();
    let c = public();
    assert_eq!(receive(&hex(INFO), &c, &mut names), Err(Skip::Name));
    let m = receive(&hex(HELLO), &c, &mut names).unwrap();
    assert_eq!(m.sender.as_deref(), Some("Zo\u{eb} Node"));
    for n in 0..200 {
        names.learn(n, "x");
    }
    assert_eq!(names.len(), MAX_NAMES);
    assert!(names.get(0).is_none() && names.get(199).is_some());
}

#[test]
fn a_private_channel_takes_names_and_nothing_else_from_the_public_one() {
    let c = Channel::from_settings(
        "club",
        "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20",
        None,
    )
    .unwrap();
    let mut names = Names::new(Some("LongFast"));
    assert_eq!(
        receive(&hex(HELLO), &c, &mut names),
        Err(Skip::OtherChannel)
    );
    assert_eq!(receive(&hex(INFO), &c, &mut names), Err(Skip::Name));
    let m = receive(&hex(PRIVATE), &c, &mut names).unwrap();
    assert_eq!(m.sender.as_deref(), Some("Zo\u{eb} Node"));
    // Not without a preset, whose channel would be unknown.
    let mut none = Names::new(None);
    assert_eq!(receive(&hex(INFO), &c, &mut none), Err(Skip::OtherChannel));
}

#[test]
fn private_channels_and_key_variants() {
    let k = "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20";
    let c = Channel::from_settings("club", k, None).unwrap();
    assert!(!c.is_public());
    assert_eq!(read(PRIVATE, &c).unwrap().text, "private words");
    let two = Channel::from_settings("LongFast", "Ag==", None).unwrap();
    assert!(two.is_public());
    assert_eq!(read(SIMPLE2, &two).unwrap().text, "variant");
    assert_eq!(read(PRIVATE, &public()), Err(Skip::OtherChannel));
}

#[test]
fn only_channel_texts_from_the_air_are_read() {
    let c = public();
    assert_eq!(read(DIRECT, &c), Err(Skip::OtherType));
    assert_eq!(read(POSITION, &c), Err(Skip::OtherType));
    assert_eq!(read(REACTION, &c), Err(Skip::OtherType));
    assert_eq!(read(MQTT, &c), Err(Skip::ViaMqtt));
}

#[test]
fn a_wrong_key_with_the_right_hash_reads_as_nothing() {
    // The hash is one byte: make every other key collide with it.
    let raw = hex(HELLO);
    let mut read = 0;
    for i in 0..20_000u32 {
        let mut key = [0x5a; 16];
        key[..4].copy_from_slice(&i.to_le_bytes());
        let mut c = Channel::new("other", &key);
        c.hash = raw[13];
        read += u32::from(receive(&raw, &c, &mut Names::default()).is_ok());
    }
    assert_eq!(read, 0);
}

#[test]
fn any_bytes_are_safe() {
    let good = hex(LONG);
    for n in 0..good.len() {
        let _ = receive(&good[..n], &public(), &mut Names::default());
    }
    let mut x = 1u32;
    let mut names = Names::default();
    for n in 0..50_000usize {
        let mut raw: Vec<u8> = (0..n % 256)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (x >> 24) as u8
            })
            .collect();
        if let Some(h) = raw.get_mut(13) {
            *h = 0x08;
        }
        let _ = receive(&raw, &public(), &mut names);
        // And straight into the parser, past the cipher.
        let _ = Data::parse(&raw);
    }
}

#[test]
fn bad_settings_are_refused() {
    use ChannelError::*;
    let zero = "0".repeat(32);
    let long = Some("LongFast");
    for (name, key, preset, want) in [
        ("", "", long, NoName),
        ("twelve bytes", "AQ==", long, BadName),
        ("a\u{7}", "AQ==", long, BadName),
        ("club", "", long, NoKey),
        ("Public", "AQ==", long, KeyNotUsed),
        ("Public", "", None, NoPreset),
        ("club", "short", long, BadKey),
        ("club", "AA==", long, BadKey),
        ("club", zero.as_str(), long, BadKey),
    ] {
        assert_eq!(
            Channel::from_settings(name, key, preset),
            Err(want),
            "{name}"
        );
    }
}

#[test]
fn presets() {
    assert_eq!(preset(250_000, 11, 5), Some("LongFast"));
    assert_eq!(preset(125_000, 11, 8), Some("LongMod"));
    assert_eq!(preset(62_500, 7, 5), None);
    assert_eq!(public().hash, 0x08);
}

#[test]
fn debug_hides_the_key() {
    let c = Channel::from_settings("club", "00112233445566778899aabbccddeeff", None).unwrap();
    let s = format!("{c:?}");
    assert!(
        s.contains("club") && !s.contains("key") && !s.contains("17"),
        "{s}"
    );
}
