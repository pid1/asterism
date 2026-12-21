//! # asterism-plugin-mesh-meshcore
//!
//! Receives [MeshCore](https://github.com/meshcore-dev/MeshCore) channel
//! messages: parses a LoRa packet, checks and decrypts a group text message
//! for the one configured [`Channel`], and returns its text. It cannot make
//! a packet, and nothing in Asterism transmits on LoRa.
//!
//! Written from MeshCore's published documentation (`docs/packet_format.md`,
//! `docs/payloads.md`, `docs/companion_protocol.md`) with the cipher and MAC
//! details read from its MIT-licensed source; no code was copied.
//!
//! ## What is on the air
//!
//! ```text
//! packet:  header, [transport codes: 4], path length, path, payload
//! payload: channel hash (1), MAC (2), ciphertext (n * 16)
//! text:    time (4, little endian), flags (1), "<sender>: <message>", zeroes
//! ```
//!
//! The key is 16 bytes (or 32, of which the cipher uses the first 16).
//! Channel hash: first byte of SHA-256 of the key. MAC: first two bytes of
//! HMAC-SHA256 of the ciphertext, keyed with the key padded to 32 bytes.
//! Cipher: AES-128 in ECB mode.
//!
//! ## What it does not prove
//!
//! A channel key is shared, and the public channel's and every `#name`
//! channel's key is known to anyone. The sender's name is text inside the
//! message: **anyone with the key can use any name**. The MAC is two bytes,
//! so about one in 65 536 random packets passes it; text that is not valid
//! UTF-8 is refused.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

use alloc::string::String;
use core::fmt;

use asterism_mesh_text::{key::parse_key, Message};

use aes::cipher::{BlockCipherDecrypt, KeyInit};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

/// Largest payload MeshCore sends.
pub const MAX_PAYLOAD: usize = 184;
/// Largest path in a packet.
pub const MAX_PATH: usize = 64;
/// Longest channel name accepted (MeshCore's field is 32 bytes with a NUL).
pub const MAX_NAME: usize = 31;
/// The key of MeshCore's default public channel, published in its FAQ.
pub const PUBLIC_KEY: [u8; 16] = [
    0x8b, 0x33, 0x87, 0xe9, 0xc5, 0xcd, 0xea, 0x6a, 0xc9, 0xe5, 0xed, 0xba, 0xa1, 0x15, 0xcd, 0x72,
];
/// The name that means the default public channel.
pub const PUBLIC_NAME: &str = "Public";

const TYPE_GROUP_TEXT: u8 = 0x05;
const BLOCK: usize = 16;

/// Why a channel setting cannot be used. Never holds a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelError {
    /// No name.
    NoName,
    /// Longer than [`MAX_NAME`] bytes, or with control characters.
    BadName,
    /// A private channel without a key.
    NoKey,
    /// A key given for `Public` or a `#name` channel, whose key is known.
    KeyNotUsed,
    /// Not 32 or 64 hex digits, nor the base64 of 16 or 32 bytes.
    BadKey,
    /// All zeroes: not a private key, any node can read it.
    ZeroKey,
}

impl fmt::Display for ChannelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ChannelError::NoName => "no channel name",
            ChannelError::BadName => "the channel name must be 1 to 31 printable characters",
            ChannelError::NoKey => {
                "a private channel needs its key (`Public` and `#name` channels do not)"
            }
            ChannelError::KeyNotUsed => "`Public` and `#name` channels take no key: leave it empty",
            ChannelError::BadKey => {
                "the channel key must be 32 or 64 hex digits, or base64 of 16 or 32 bytes"
            }
            ChannelError::ZeroKey => "an all-zero channel key is not private",
        })
    }
}

/// A channel to listen to. `Debug` never shows the key.
#[derive(Clone, PartialEq, Eq)]
pub struct Channel {
    name: String,
    /// Padded with zeroes, as MeshCore does for the MAC.
    key: [u8; 32],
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
    /// The channel for the settings: `Public` (any case), `#name` (its key
    /// comes from the name) or a private channel's name with its key, in hex
    /// or base64 as MeshCore's apps show it.
    pub fn from_settings(name: &str, key: &str) -> Result<Channel, ChannelError> {
        let (name, key) = (name.trim(), key.trim());
        if name.is_empty() {
            return Err(ChannelError::NoName);
        }
        if name.len() > MAX_NAME || name.chars().any(char::is_control) || name == "#" {
            return Err(ChannelError::BadName);
        }
        let public = name.eq_ignore_ascii_case(PUBLIC_NAME);
        if (public || name.starts_with('#')) && !key.is_empty() {
            return Err(ChannelError::KeyNotUsed);
        }
        if public {
            return Ok(Channel::new(PUBLIC_NAME, &PUBLIC_KEY));
        }
        if name.starts_with('#') {
            let h = Sha256::digest(name.as_bytes());
            return Ok(Channel::new(name, &h[..16]));
        }
        if key.is_empty() {
            return Err(ChannelError::NoKey);
        }
        let mut buf = [0u8; 32];
        let n = parse_key(key, &mut buf)
            .filter(|n| matches!(n, 16 | 32))
            .ok_or(ChannelError::BadKey)?;
        if buf == [0; 32] {
            return Err(ChannelError::ZeroKey);
        }
        Ok(Channel::new(name, &buf[..n]))
    }

    fn new(name: &str, secret: &[u8]) -> Channel {
        let mut key = [0u8; 32];
        key[..secret.len()].copy_from_slice(secret);
        // MeshCore takes a 32-byte key whose second half is zero for a
        // 16-byte one.
        let len = if key[16..] == [0; 16] { 16 } else { 32 };
        Channel {
            name: name.into(),
            key,
            hash: Sha256::digest(&key[..len])[0],
        }
    }

    /// The channel's name.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Why a packet gave no message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// Not a well-formed MeshCore v1 packet.
    Malformed,
    /// Another kind of packet (advert, direct message, ...).
    OtherType,
    /// A group text for another channel (or its hash matched by chance and
    /// the MAC did not).
    OtherChannel,
    /// The MAC matched but the content is not plain text.
    NotText,
}

struct Packet<'a> {
    kind: u8,
    hops: u8,
    payload: &'a [u8],
}

fn parse(raw: &[u8]) -> Option<Packet<'_>> {
    let (&header, mut rest) = raw.split_first()?;
    if header >> 6 != 0 {
        return None; // a future version
    }
    if matches!(header & 0x03, 0 | 3) {
        rest = rest.get(4..)?; // transport codes
    }
    let (&path_len, rest) = rest.split_first()?;
    let (hops, size) = (path_len & 63, usize::from(path_len >> 6) + 1);
    let path = usize::from(hops) * size;
    if size == 4 || path > MAX_PATH {
        return None;
    }
    let payload = rest.get(path..)?;
    if payload.is_empty() || payload.len() > MAX_PAYLOAD {
        return None;
    }
    Some(Packet {
        kind: header >> 2 & 0x0f,
        hops,
        payload,
    })
}

/// Reads one received LoRa packet for `channel`.
pub fn receive(raw: &[u8], channel: &Channel) -> Result<Message, Skip> {
    let p = parse(raw).ok_or(Skip::Malformed)?;
    if p.kind != TYPE_GROUP_TEXT {
        return Err(Skip::OtherType);
    }
    let (Some(&hash), Some(mac), Some(cipher)) =
        (p.payload.first(), p.payload.get(1..3), p.payload.get(3..))
    else {
        return Err(Skip::Malformed);
    };
    if cipher.is_empty() || cipher.len() % BLOCK != 0 {
        return Err(Skip::Malformed);
    }
    if hash != channel.hash {
        return Err(Skip::OtherChannel);
    }
    let mut h =
        <Hmac<Sha256> as KeyInit>::new_from_slice(&channel.key).map_err(|_| Skip::Malformed)?;
    h.update(cipher);
    if h.finalize().into_bytes()[..2] != *mac {
        return Err(Skip::OtherChannel);
    }

    let mut plain = [0u8; MAX_PAYLOAD];
    let plain = &mut plain[..cipher.len()];
    plain.copy_from_slice(cipher);
    let aes = aes::Aes128::new_from_slice(&channel.key[..16]).map_err(|_| Skip::Malformed)?;
    for b in plain.chunks_exact_mut(BLOCK) {
        if let Ok(b) = b.try_into() {
            aes.decrypt_block(b);
        }
    }

    // At least one block, so the 5 bytes before the text are there.
    let sent_at = u32::from_le_bytes([plain[0], plain[1], plain[2], plain[3]]);
    if plain[4] >> 2 != 0 {
        return Err(Skip::NotText);
    }
    let body = plain[5..].split(|b| *b == 0).next().unwrap_or(&[]);
    let body = core::str::from_utf8(body)
        .map_err(|_| Skip::NotText)?
        .trim();
    if body.is_empty() {
        return Err(Skip::NotText);
    }
    let (sender, text) = match body.split_once(": ") {
        Some((s, t)) if !s.trim().is_empty() && !t.trim().is_empty() => {
            (Some(String::from(s.trim())), t.trim())
        }
        _ => (None, body),
    };

    let mut h = Sha256::new();
    h.update([p.kind]);
    h.update(p.payload);
    let d = h.finalize();
    let mut id = [0u8; 8];
    id.copy_from_slice(&d[..8]);
    Ok(Message {
        sender,
        text: text.into(),
        sent_at: Some(sent_at),
        id: u64::from_be_bytes(id),
        hops: p.hops,
    })
}

#[cfg(test)]
mod tests;
