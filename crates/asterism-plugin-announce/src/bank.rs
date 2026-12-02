//! The phrase bank: a versioned container of μ-law clips indexed by phrase
//! id, with a checksum.
//!
//! The same bytes are read from a raw flash partition on a board (memory
//! mapped, so the clips never occupy RAM) and from a file on a host. All
//! integers are little-endian.
//!
//! | Offset | Size | Field |
//! |---|---|---|
//! | 0 | 4 | Magic `ASPB` |
//! | 4 | 2 | Format version, 1 |
//! | 6 | 1 | Encoding: 1 = G.711 μ-law, 8 000 Hz, mono |
//! | 7 | 1 | Reserved, 0 |
//! | 8 | 2 | Number of clips, n (at most [`MAX_CLIPS`]) |
//! | 10 | 2 | Reserved, 0 |
//! | 12 | 4 | Length of the clip data, d |
//! | 16 | 4 | CRC-32 (IEEE 802.3) of the index and the clip data |
//! | 20 | 12 n | Index: per clip, id (2), reserved (2, 0), offset into the clip data (4), length (4); ids strictly ascending |
//! | 20 + 12 n | d | Clip data |
//!
//! The container is `20 + 12 n + d` bytes; anything after it is ignored
//! (the rest of an erased flash partition). A reader that finds any field
//! wrong rejects the whole bank, and the node falls back to tones and CW.
//! Ids the reader does not know are allowed (a newer word list).

use alloc::vec::Vec;
use core::fmt;

use crate::phrase::Phrase;

/// First four bytes of a bank.
pub const MAGIC: [u8; 4] = *b"ASPB";
/// The format version this crate reads and writes.
pub const VERSION: u16 = 1;
/// Encoding byte for 8 kHz mono G.711 μ-law.
pub const ENCODING_ULAW_8K: u8 = 1;
/// Header length.
pub const HEADER_LEN: usize = 20;
/// Index entry length.
pub const ENTRY_LEN: usize = 12;
/// Most clips in one bank.
pub const MAX_CLIPS: usize = 1024;

/// Why a bank was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BankError {
    /// Shorter than the header.
    TooShort,
    /// Not `ASPB` (an erased partition reads `FF FF FF FF`).
    BadMagic,
    /// A version this reader does not know.
    UnsupportedVersion(u16),
    /// An encoding this reader does not know.
    UnsupportedEncoding(u8),
    /// The header claims more bytes than there are.
    Truncated,
    /// The CRC does not match.
    BadChecksum,
    /// Ids not strictly ascending, or a clip outside the data.
    BadIndex,
    /// More than [`MAX_CLIPS`] clips.
    TooManyClips,
    /// Two clips with the same id (when building).
    DuplicateId(u16),
}

impl fmt::Display for BankError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BankError::TooShort => f.write_str("shorter than a bank header"),
            BankError::BadMagic => f.write_str("no phrase bank here (bad magic)"),
            BankError::UnsupportedVersion(v) => write!(f, "unsupported bank version {v}"),
            BankError::UnsupportedEncoding(e) => write!(f, "unsupported encoding {e}"),
            BankError::Truncated => f.write_str("truncated"),
            BankError::BadChecksum => f.write_str("checksum mismatch"),
            BankError::BadIndex => f.write_str("bad index"),
            BankError::TooManyClips => write!(f, "more than {MAX_CLIPS} clips"),
            BankError::DuplicateId(id) => write!(f, "clip id {id} given twice"),
        }
    }
}

/// CRC-32 (IEEE 802.3, reflected, as zlib's `crc32`), four bits at a time.
pub fn crc32(data: &[u8]) -> u32 {
    const T: [u32; 16] = {
        let mut t = [0u32; 16];
        let mut i = 0;
        while i < 16 {
            let mut c = i as u32;
            let mut k = 0;
            while k < 4 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
                k += 1;
            }
            t[i] = c;
            i += 1;
        }
        t
    };
    let mut c = !0u32;
    for &b in data {
        c = T[((c ^ u32::from(b)) & 0xF) as usize] ^ (c >> 4);
        c = T[((c ^ (u32::from(b) >> 4)) & 0xF) as usize] ^ (c >> 4);
    }
    !c
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// A checked phrase bank over any byte buffer (`Vec<u8>` from a file,
/// `&'static [u8]` from a memory-mapped partition). Lookups do not allocate.
#[derive(Clone)]
pub struct PhraseBank<B> {
    buf: B,
    count: usize,
    data_start: usize,
    data_len: usize,
}

impl<B> fmt::Debug for PhraseBank<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PhraseBank")
            .field("clips", &self.count)
            .field("data_len", &self.data_len)
            .finish()
    }
}

impl<B: AsRef<[u8]>> PhraseBank<B> {
    /// Checks `buf` and wraps it. Bytes after the container are ignored.
    pub fn parse(buf: B) -> Result<Self, BankError> {
        let b = buf.as_ref();
        if b.len() < HEADER_LEN {
            return Err(BankError::TooShort);
        }
        if b[..4] != MAGIC {
            return Err(BankError::BadMagic);
        }
        let version = u16_at(b, 4);
        if version != VERSION {
            return Err(BankError::UnsupportedVersion(version));
        }
        if b[6] != ENCODING_ULAW_8K {
            return Err(BankError::UnsupportedEncoding(b[6]));
        }
        let count = usize::from(u16_at(b, 8));
        if count > MAX_CLIPS {
            return Err(BankError::TooManyClips);
        }
        let data_len = u32_at(b, 12) as usize;
        let data_start = HEADER_LEN + count * ENTRY_LEN;
        let total = data_start
            .checked_add(data_len)
            .ok_or(BankError::Truncated)?;
        if total > b.len() {
            return Err(BankError::Truncated);
        }
        if crc32(&b[HEADER_LEN..total]) != u32_at(b, 16) {
            return Err(BankError::BadChecksum);
        }
        let mut prev: Option<u16> = None;
        for i in 0..count {
            let e = HEADER_LEN + i * ENTRY_LEN;
            let id = u16_at(b, e);
            let off = u32_at(b, e + 4) as usize;
            let len = u32_at(b, e + 8) as usize;
            let past_end = off.checked_add(len).map_or(true, |end| end > data_len);
            if prev.is_some_and(|p| id <= p) || past_end {
                return Err(BankError::BadIndex);
            }
            prev = Some(id);
        }
        Ok(PhraseBank {
            buf,
            count,
            data_start,
            data_len,
        })
    }

    /// Clips in the bank.
    pub fn len(&self) -> usize {
        self.count
    }

    /// True when the bank holds no clips.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Bytes the container occupies (header, index and clips).
    pub fn byte_len(&self) -> usize {
        self.data_start + self.data_len
    }

    fn entry(&self, i: usize) -> (u16, usize, usize) {
        let b = self.buf.as_ref();
        let e = HEADER_LEN + i * ENTRY_LEN;
        (
            u16_at(b, e),
            u32_at(b, e + 4) as usize,
            u32_at(b, e + 8) as usize,
        )
    }

    /// Ids in the bank, ascending.
    pub fn ids(&self) -> impl Iterator<Item = u16> + '_ {
        (0..self.count).map(|i| self.entry(i).0)
    }

    /// The whole buffer the bank was parsed from.
    pub fn bytes(&self) -> &[u8] {
        self.buf.as_ref()
    }

    /// Where the clip stored under `id` is in [`PhraseBank::bytes`].
    pub fn clip_range(&self, id: u16) -> Option<core::ops::Range<usize>> {
        let (mut lo, mut hi) = (0, self.count);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let (mid_id, off, len) = self.entry(mid);
            match mid_id.cmp(&id) {
                core::cmp::Ordering::Less => lo = mid + 1,
                core::cmp::Ordering::Greater => hi = mid,
                core::cmp::Ordering::Equal => {
                    let start = self.data_start + off;
                    return Some(start..start + len);
                }
            }
        }
        None
    }

    /// The μ-law samples stored under `id`.
    pub fn clip(&self, id: u16) -> Option<&[u8]> {
        self.clip_range(id).and_then(|r| self.buf.as_ref().get(r))
    }

    /// The clip for `p`, if present and not empty.
    pub fn phrase(&self, p: Phrase) -> Option<&[u8]> {
        self.clip(p.id()).filter(|c| !c.is_empty())
    }
}

/// Builds a bank from (id, μ-law clip) pairs, in any order.
pub fn build(clips: &[(u16, &[u8])]) -> Result<Vec<u8>, BankError> {
    if clips.len() > MAX_CLIPS {
        return Err(BankError::TooManyClips);
    }
    let mut sorted: Vec<(u16, &[u8])> = clips.to_vec();
    sorted.sort_by_key(|(id, _)| *id);
    for w in sorted.windows(2) {
        if w[0].0 == w[1].0 {
            return Err(BankError::DuplicateId(w[0].0));
        }
    }
    let data_len: usize = sorted.iter().map(|(_, c)| c.len()).sum();
    let data_len32 = u32::try_from(data_len).map_err(|_| BankError::Truncated)?;
    let mut out = Vec::with_capacity(HEADER_LEN + sorted.len() * ENTRY_LEN + data_len);
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.push(ENCODING_ULAW_8K);
    out.push(0);
    out.extend_from_slice(&(sorted.len() as u16).to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&data_len32.to_le_bytes());
    out.extend_from_slice(&[0; 4]); // CRC, filled in below
    let mut off = 0u32;
    for (id, c) in &sorted {
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&off.to_le_bytes());
        out.extend_from_slice(&(c.len() as u32).to_le_bytes());
        off += c.len() as u32;
    }
    for (_, c) in &sorted {
        out.extend_from_slice(c);
    }
    let crc = crc32(&out[HEADER_LEN..]);
    out[16..20].copy_from_slice(&crc.to_le_bytes());
    Ok(out)
}

/// A synthetic clip for `p`, for tests and for trying the bank format
/// without any voice audio: 250 ms of a tone whose pitch is 300 Hz + 50 Hz
/// per id, at the announcement level. Not speech.
pub fn synthetic_clip(p: Phrase) -> Vec<u8> {
    let mut seg = Vec::new();
    crate::synth::push_tone(&mut seg, 300 + 50 * u32::from(p.id()), 250);
    let mut player = crate::render::Player::default();
    player.set(seg);
    let mut out = Vec::new();
    let mut frame = [0u8; asterism_core::jitter::FRAME_SAMPLES];
    while player.fill(&[], &mut frame) {
        out.extend_from_slice(&frame);
    }
    out.truncate(2_000);
    out
}

/// A bank of [`synthetic_clip`]s for every phrase.
pub fn synthetic_bank() -> Vec<u8> {
    let clips: Vec<(u16, Vec<u8>)> = crate::phrase::ALL
        .iter()
        .map(|p| (p.id(), synthetic_clip(*p)))
        .collect();
    let refs: Vec<(u16, &[u8])> = clips.iter().map(|(i, c)| (*i, c.as_slice())).collect();
    build(&refs).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn crc32_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn build_then_parse() {
        let a = [1u8, 2, 3];
        let b = [9u8; 10];
        let bank = build(&[(11, &b), (0, &a), (5, &[])]).unwrap();
        assert_eq!(bank.len(), HEADER_LEN + 3 * ENTRY_LEN + 13);
        let p = PhraseBank::parse(bank.as_slice()).unwrap();
        assert_eq!(p.len(), 3);
        assert_eq!(p.ids().collect::<Vec<_>>(), vec![0, 5, 11]);
        assert_eq!(p.clip(0), Some(&a[..]));
        assert_eq!(p.clip(11), Some(&b[..]));
        assert_eq!(p.clip(5), Some(&[][..]));
        assert_eq!(p.phrase(Phrase::Five), None, "empty clips count as absent");
        assert_eq!(p.clip(4), None);
        assert_eq!(p.byte_len(), bank.len());
        assert_eq!(build(&[(1, &a), (1, &b)]), Err(BankError::DuplicateId(1)));
    }

    #[test]
    fn erased_flash_after_the_bank_is_ignored() {
        let mut bank = build(&[(3, &[7u8; 5])]).unwrap();
        bank.extend_from_slice(&[0xFF; 4096]);
        let p = PhraseBank::parse(bank).unwrap();
        assert_eq!(p.clip(3), Some(&[7u8; 5][..]));
    }

    #[test]
    fn every_kind_of_damage_is_rejected() {
        let good = build(&[(0, &[1u8, 2, 3]), (1, &[4u8])]).unwrap();
        let parse = |b: &[u8]| PhraseBank::parse(b).map(|_| ());
        assert_eq!(parse(&good), Ok(()));
        assert_eq!(parse(&[0xFF; 64]), Err(BankError::BadMagic));
        assert_eq!(parse(&good[..10]), Err(BankError::TooShort));
        assert_eq!(parse(&good[..good.len() - 1]), Err(BankError::Truncated));
        let mut v = good.clone();
        v[4] = 2;
        assert_eq!(parse(&v), Err(BankError::UnsupportedVersion(2)));
        let mut v = good.clone();
        v[6] = 2;
        assert_eq!(parse(&v), Err(BankError::UnsupportedEncoding(2)));
        // One flipped bit anywhere after the header.
        for i in HEADER_LEN..good.len() {
            let mut v = good.clone();
            v[i] ^= 0x10;
            assert_eq!(parse(&v), Err(BankError::BadChecksum), "byte {i}");
        }
        // A consistent checksum over a bad index is still refused.
        let mut v = good.clone();
        v[HEADER_LEN + ENTRY_LEN] = 0; // second id = first id
        let crc = crc32(&v[HEADER_LEN..]);
        v[16..20].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(parse(&v), Err(BankError::BadIndex));
        let mut v = good.clone();
        v[HEADER_LEN + 8] = 200; // first clip runs past the data
        let crc = crc32(&v[HEADER_LEN..]);
        v[16..20].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(parse(&v), Err(BankError::BadIndex));
    }

    #[test]
    fn synthetic_bank_has_every_phrase() {
        let bank = synthetic_bank();
        let p = PhraseBank::parse(bank).unwrap();
        for ph in crate::phrase::ALL {
            assert_eq!(p.phrase(ph).map(<[u8]>::len), Some(2_000), "{ph:?}");
        }
    }
}
