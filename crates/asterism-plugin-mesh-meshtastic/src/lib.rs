//! # asterism-plugin-mesh-meshtastic
//!
//! Receives [Meshtastic](https://meshtastic.org) channel messages: parses a
//! LoRa packet, decrypts it for the one configured [`Channel`], and returns
//! its text. It cannot make a packet, and nothing in Asterism transmits on
//! LoRa.
//!
//! Meshtastic's firmware and protocol definitions are GPL-3.0, so none of
//! them was read or copied. This is written from the published documentation
//! (meshtastic.org: "Mesh Broadcast Algorithm", "Security Implementation",
//! "Radio Settings", "Channel Configuration"). Two things those pages do not
//! give, the 16 bytes behind the published default key and the numbers of the
//! message's fields, are common knowledge and were checked against packets
//! received from a Meshtastic node.
//!
//! ## What is on the air
//!
//! ```text
//! header:  to (4), from (4), packet id (4), flags, channel hash, next hop, relay
//! payload: a protobuf `Data` message, encrypted with AES-CTR
//! ```
//!
//! Numbers are little endian. The counter block is the packet id (8 bytes),
//! the sender (4) and a big-endian block count (4). The channel hash is the
//! XOR of every byte of the name and the key.
//!
//! ## What it does not prove
//!
//! AES-CTR has no integrity check, and the channel hash is one byte, so
//! about one foreign packet in 256 is decrypted to noise. Only a well-formed
//! `Data` message whose text is valid UTF-8 is returned. As on any shared
//! channel, **anyone with the key can write anything, under any name**, and
//! the default key is public. Packet signatures (firmware 2.8) are not
//! checked.
//!
//! ## Names
//!
//! A text carries only its sender's node number. Nodes broadcast their names
//! now and then, on their primary channel, which for most is the default
//! public one. [`Names`] remembers those heard on the configured channel and
//! on that public one, from which nothing else is read.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::string::String;
use core::fmt;

use aes::cipher::{BlockCipherEncrypt, KeyInit};
use asterism_mesh_text::key::parse_key;
pub use asterism_mesh_text::Message;

/// The published key of the default channel (`AQ==` in the apps).
const DEFAULT_KEY: [u8; 16] = [
    0xd4, 0xf1, 0xbb, 0x3a, 0x20, 0x29, 0x07, 0x59, 0xf0, 0xbc, 0xff, 0xab, 0xcf, 0x4e, 0x69, 0x01,
];
/// The setting that means the default public channel.
pub const PUBLIC_NAME: &str = "Public";
/// Longest channel name (Meshtastic allows 11 bytes).
pub const MAX_NAME: usize = 11;
/// Names remembered.
pub const MAX_NAMES: usize = 64;
/// Longest name kept, in bytes.
const MAX_NAME_LEN: usize = 40;

const HEADER: usize = 16;
const EVERYONE: u32 = u32::MAX;
const MAX_PAYLOAD: usize = 239;
const VIA_MQTT: u8 = 1 << 4;
const PORT_TEXT: u64 = 1;
const PORT_NODE_INFO: u64 = 4;

/// Why a channel setting cannot be used. Never holds a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelError {
    /// No name.
    NoName,
    /// Longer than [`MAX_NAME`] bytes, or with control characters.
    BadName,
    /// A named channel without a key.
    NoKey,
    /// A key given for `Public`, whose key is known.
    KeyNotUsed,
    /// Not a key of 1, 16 or 32 bytes.
    BadKey,
    /// `Public` on radio settings that are not one of the presets, whose
    /// names the default channel takes.
    NoPreset,
}

impl fmt::Display for ChannelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ChannelError::NoName => "no channel name",
            ChannelError::BadName => {
                "a Meshtastic channel name must be 1 to 11 bytes of printable characters"
            }
            ChannelError::NoKey => {
                "a named Meshtastic channel needs its key (`AQ==` is the default key)"
            }
            ChannelError::KeyNotUsed => "`Public` takes no key: leave it empty",
            ChannelError::BadKey => {
                "the channel key must be base64 or hex of 1, 16 or 32 bytes, and not all zeroes"
            }
            ChannelError::NoPreset => {
                "`Public` needs the radio settings of a Meshtastic preset; use the channel's name and key instead"
            }
        })
    }
}

/// The name of the preset with these radio settings, which the default
/// channel is called when it has no name of its own: bandwidth in Hz,
/// spreading factor and coding rate denominator.
pub fn preset(bw_hz: u32, sf: u8, cr: u8) -> Option<&'static str> {
    Some(match (bw_hz / 1_000, sf, cr) {
        (500, 7, 5) => "ShortTurbo",
        (250, 7, 5) => "ShortFast",
        (250, 8, 5) => "ShortSlow",
        (500, 9, 5) => "MediumTurbo",
        (250, 9, 5) => "MediumFast",
        (250, 10, 5) => "MediumSlow",
        (500, 11, 8) => "LongTurbo",
        (250, 11, 5) => "LongFast",
        (125, 11, 8) => "LongMod",
        _ => return None,
    })
}

/// A channel to listen to. `Debug` never shows the key.
#[derive(Clone, PartialEq, Eq)]
pub struct Channel {
    name: String,
    public: bool,
    key: [u8; 32],
    key_len: usize,
    hash: u8,
}

impl fmt::Debug for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Channel")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl Channel {
    /// The channel for the settings: `Public` (any case), the default channel
    /// of `preset`, or a channel's name with its key as the app shows it. A
    /// one-byte key is Meshtastic's shorthand for the default key or a
    /// variant of it.
    pub fn from_settings(
        name: &str,
        key: &str,
        preset: Option<&str>,
    ) -> Result<Channel, ChannelError> {
        let (name, key) = (name.trim(), key.trim());
        if name.is_empty() {
            return Err(ChannelError::NoName);
        }
        if name.eq_ignore_ascii_case(PUBLIC_NAME) {
            if !key.is_empty() {
                return Err(ChannelError::KeyNotUsed);
            }
            let name = preset.ok_or(ChannelError::NoPreset)?;
            return Ok(Channel::new(name, &DEFAULT_KEY));
        }
        if name.len() > MAX_NAME || name.chars().any(char::is_control) {
            return Err(ChannelError::BadName);
        }
        if key.is_empty() {
            return Err(ChannelError::NoKey);
        }
        let mut buf = [0u8; 32];
        let n = parse_key(key, &mut buf).ok_or(ChannelError::BadKey)?;
        if buf == [0; 32] {
            return Err(ChannelError::BadKey);
        }
        if n == 1 {
            let mut k = DEFAULT_KEY;
            k[15] = k[15].wrapping_add(buf[0] - 1);
            return Ok(Channel::new(name, &k));
        }
        Ok(Channel::new(name, &buf[..n]))
    }

    fn new(name: &str, secret: &[u8]) -> Channel {
        let mut key = [0u8; 32];
        key[..secret.len()].copy_from_slice(secret);
        Channel {
            name: name.into(),
            // The default key and its 255 variants are known to everyone.
            public: secret.len() == 16 && secret[..15] == DEFAULT_KEY[..15],
            key,
            key_len: secret.len(),
            hash: name
                .bytes()
                .chain(secret.iter().copied())
                .fold(0, |h, b| h ^ b),
        }
    }

    /// The channel's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether its key is one everybody knows.
    pub fn is_public(&self) -> bool {
        self.public
    }
}

/// Names heard, newest last; the oldest gives way.
#[derive(Debug, Default)]
pub struct Names {
    known: VecDeque<(u32, String)>,
    /// The default public channel, where most nodes say their names.
    public: Option<Channel>,
}

impl Names {
    /// None yet, to be learned also from the public channel of `preset`.
    pub fn new(preset: Option<&str>) -> Names {
        Names {
            public: preset.map(|p| Channel::new(p, &DEFAULT_KEY)),
            ..Names::default()
        }
    }

    fn get(&self, node: u32) -> Option<&str> {
        let hit = self.known.iter().find(|(n, _)| *n == node);
        hit.map(|(_, s)| &**s)
    }

    fn learn(&mut self, node: u32, name: &str) {
        self.known.retain(|(n, _)| *n != node);
        if self.known.len() == MAX_NAMES {
            self.known.pop_front();
        }
        self.known.push_back((node, name.into()));
    }

    /// How many are known.
    pub fn len(&self) -> usize {
        self.known.len()
    }

    /// None known.
    pub fn is_empty(&self) -> bool {
        self.known.is_empty()
    }
}

/// Why a packet gave no message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// Too short or too long for a Meshtastic packet.
    Malformed,
    /// For another channel, or not readable with this one's key.
    OtherChannel,
    /// Something else on this channel (a position, a direct message, ...).
    OtherType,
    /// It came from the internet by MQTT, not from someone on the air.
    ViaMqtt,
    /// A node's name, now remembered.
    Name,
}

/// Reads one received LoRa packet for `channel`, learning names on the way.
pub fn receive(raw: &[u8], channel: &Channel, names: &mut Names) -> Result<Message, Skip> {
    let got = read(raw, channel, names);
    if got == Err(Skip::OtherChannel) {
        // Perhaps a name on the public channel. Its texts are not read.
        if let Some(public) = names.public.clone() {
            if read(raw, &public, names) == Err(Skip::Name) {
                return Err(Skip::Name);
            }
        }
    }
    got
}

fn read(raw: &[u8], channel: &Channel, names: &mut Names) -> Result<Message, Skip> {
    let (Some(head), Some(cipher)) = (raw.first_chunk::<HEADER>(), raw.get(HEADER..)) else {
        return Err(Skip::Malformed);
    };
    if cipher.is_empty() || cipher.len() > MAX_PAYLOAD {
        return Err(Skip::Malformed);
    }
    let word = |i: usize| u32::from_le_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
    let (to, from, id, flags) = (word(0), word(4), word(8), head[12]);
    if head[13] != channel.hash {
        return Err(Skip::OtherChannel);
    }
    let mut buf = [0u8; MAX_PAYLOAD];
    let plain = &mut buf[..cipher.len()];
    plain.copy_from_slice(cipher);
    decrypt(channel, from, id, plain);

    let data = Data::parse(plain).ok_or(Skip::OtherChannel)?;
    let node_info = data.port == PORT_NODE_INFO;
    if !node_info && (data.port != PORT_TEXT || to != EVERYONE || data.reaction) {
        return Err(Skip::OtherType);
    }
    if node_info {
        // `User`: field 2 is the long name.
        let name = fields(data.payload)
            .find_map(|f| match f {
                Some((2, Value::Bytes(b))) => core::str::from_utf8(b).ok(),
                _ => None,
            })
            .map(str::trim)
            .filter(|n| !n.is_empty() && n.len() <= MAX_NAME_LEN);
        names.learn(from, name.ok_or(Skip::OtherType)?);
        return Err(Skip::Name);
    }
    if flags & VIA_MQTT != 0 {
        return Err(Skip::ViaMqtt);
    }
    let text = core::str::from_utf8(data.payload)
        .map_err(|_| Skip::OtherChannel)?
        .trim();
    if text.is_empty() {
        return Err(Skip::OtherType);
    }
    let (left, started) = (flags & 7, flags >> 5);
    Ok(Message {
        id: u64::from(from) << 32 | u64::from(id),
        sender: names.get(from).map(String::from),
        text: text.into(),
        sent_at: None,
        hops: started.saturating_sub(left),
    })
}

/// AES-CTR, in place.
fn decrypt(c: &Channel, from: u32, id: u32, data: &mut [u8]) {
    let mut counter = [0u8; 16];
    counter[..4].copy_from_slice(&id.to_le_bytes());
    counter[8..12].copy_from_slice(&from.to_le_bytes());
    let key = &c.key[..c.key_len];
    // One of the two always fits: the key is 16 or 32 bytes.
    let small = aes::Aes128::new_from_slice(key).ok();
    let large = aes::Aes256::new_from_slice(key).ok();
    for (n, chunk) in (0u32..).zip(data.chunks_mut(16)) {
        counter[12..].copy_from_slice(&n.to_be_bytes());
        let mut block = counter.into();
        match (&small, &large) {
            (Some(k), _) => k.encrypt_block(&mut block),
            (_, Some(k)) => k.encrypt_block(&mut block),
            _ => {}
        }
        for (d, k) in chunk.iter_mut().zip(block.iter()) {
            *d ^= k;
        }
    }
}

/// The parts of a protobuf `Data` message used here.
struct Data<'a> {
    port: u64,
    payload: &'a [u8],
    /// An emoji reaction to another message, not a message.
    reaction: bool,
}

impl<'a> Data<'a> {
    /// `None` unless every byte belongs to a field with a known number: with
    /// no integrity check, that is what tells a message from noise.
    fn parse(b: &'a [u8]) -> Option<Data<'a>> {
        let (mut port, mut payload, mut reaction) = (None, None, false);
        for f in fields(b) {
            match f? {
                (1, Value::Number(n)) => port = Some(n),
                (2, Value::Bytes(p)) => payload = Some(p),
                (8, Value::Word(n)) => reaction = n != 0,
                (3..=15, _) => {}
                _ => return None,
            }
        }
        Some(Data {
            port: port?,
            payload: payload?,
            reaction,
        })
    }
}

enum Value<'a> {
    Number(u64),
    Word(u32),
    Bytes(&'a [u8]),
}

/// The fields of a protobuf message; a `None` item is a malformed one, and
/// the last.
fn fields(mut b: &[u8]) -> impl Iterator<Item = Option<(u64, Value<'_>)>> {
    core::iter::from_fn(move || {
        if b.is_empty() {
            return None;
        }
        let f = field(&mut b);
        if f.is_none() {
            b = &[];
        }
        Some(f)
    })
}

fn field<'a>(b: &mut &'a [u8]) -> Option<(u64, Value<'a>)> {
    let tag = varint(b)?;
    let v = match tag & 7 {
        0 => Value::Number(varint(b)?),
        2 => {
            let n = usize::try_from(varint(b)?).ok()?;
            let (v, rest) = b.split_at_checked(n)?;
            *b = rest;
            Value::Bytes(v)
        }
        5 => {
            let (v, rest) = b.split_first_chunk::<4>()?;
            *b = rest;
            Value::Word(u32::from_le_bytes(*v))
        }
        _ => return None,
    };
    Some((tag >> 3, v))
}

fn varint(b: &mut &[u8]) -> Option<u64> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let (&x, rest) = b.split_first()?;
        *b = rest;
        v |= u64::from(x & 0x7f) << shift;
        if x < 0x80 {
            return Some(v);
        }
    }
    None
}

#[cfg(test)]
mod tests;
