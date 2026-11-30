//! Information elements (RFC 5456 section 8.6).
//!
//! An IE is one octet of identifier, one octet of data length, then that many
//! octets of data. IAX frames carry zero or more IEs back to back.
//!
//! [`IeIter`] walks raw IEs without allocating; [`Ie`] gives typed access to
//! the elements this crate uses; [`IeBuilder`] writes IEs into a caller buffer.

use alloc::vec::Vec;
use core::fmt;

use crate::error::EncodeError;

/// IE identifiers (RFC 5456 Table 1; IANA "IAX Information Elements").
pub mod id {
    /// 0x01 CALLED NUMBER (section 8.6.1), UTF-8.
    pub const CALLED_NUMBER: u8 = 0x01;
    /// 0x02 CALLING NUMBER (section 8.6.2), UTF-8.
    pub const CALLING_NUMBER: u8 = 0x02;
    /// 0x03 CALLING ANI (section 8.6.3), UTF-8.
    pub const CALLING_ANI: u8 = 0x03;
    /// 0x04 CALLING NAME (section 8.6.4), UTF-8.
    pub const CALLING_NAME: u8 = 0x04;
    /// 0x05 CALLED CONTEXT (section 8.6.5), UTF-8.
    pub const CALLED_CONTEXT: u8 = 0x05;
    /// 0x06 USERNAME (section 8.6.6), UTF-8.
    pub const USERNAME: u8 = 0x06;
    /// 0x07 PASSWORD (Table 1), UTF-8.
    pub const PASSWORD: u8 = 0x07;
    /// 0x08 CAPABILITY (section 8.6.7), 4-octet format bitmask.
    pub const CAPABILITY: u8 = 0x08;
    /// 0x09 FORMAT (section 8.6.8), 4-octet single format.
    pub const FORMAT: u8 = 0x09;
    /// 0x0a LANGUAGE (section 8.6.9), UTF-8.
    pub const LANGUAGE: u8 = 0x0a;
    /// 0x0b VERSION (section 8.6.10), 2 octets, always 2.
    pub const VERSION: u8 = 0x0b;
    /// 0x0c ADSICPE (section 8.6.11), 2 octets.
    pub const ADSICPE: u8 = 0x0c;
    /// 0x0d DNID (section 8.6.12), UTF-8.
    pub const DNID: u8 = 0x0d;
    /// 0x0e AUTHMETHODS (section 8.6.13), 2-octet bitmask.
    pub const AUTHMETHODS: u8 = 0x0e;
    /// 0x0f CHALLENGE (section 8.6.14), UTF-8.
    pub const CHALLENGE: u8 = 0x0f;
    /// 0x10 MD5 RESULT (section 8.6.15), UTF-8.
    pub const MD5_RESULT: u8 = 0x10;
    /// 0x11 RSA RESULT (section 8.6.16).
    pub const RSA_RESULT: u8 = 0x11;
    /// 0x12 APPARENT ADDR (section 8.6.17).
    pub const APPARENT_ADDR: u8 = 0x12;
    /// 0x13 REFRESH (section 8.6.18), 2 octets, seconds.
    pub const REFRESH: u8 = 0x13;
    /// 0x14 DPSTATUS (section 8.6.19).
    pub const DPSTATUS: u8 = 0x14;
    /// 0x15 CALLNO (section 8.6.20), 2 octets.
    pub const CALLNO: u8 = 0x15;
    /// 0x16 CAUSE (section 8.6.21), UTF-8.
    pub const CAUSE: u8 = 0x16;
    /// 0x17 IAX UNKNOWN (section 8.6.22), 1 octet.
    pub const IAX_UNKNOWN: u8 = 0x17;
    /// 0x18 MSGCOUNT (section 8.6.23).
    pub const MSGCOUNT: u8 = 0x18;
    /// 0x19 AUTOANSWER (section 8.6.24).
    pub const AUTOANSWER: u8 = 0x19;
    /// 0x1a MUSICONHOLD (section 8.6.25).
    pub const MUSICONHOLD: u8 = 0x1a;
    /// 0x1b TRANSFERID (section 8.6.26).
    pub const TRANSFERID: u8 = 0x1b;
    /// 0x1c RDNIS (section 8.6.27).
    pub const RDNIS: u8 = 0x1c;
    /// 0x1f DATETIME (section 8.6.28), 4 octets.
    pub const DATETIME: u8 = 0x1f;
    /// 0x26 CALLINGPRES (section 8.6.29).
    pub const CALLINGPRES: u8 = 0x26;
    /// 0x27 CALLINGTON (section 8.6.30).
    pub const CALLINGTON: u8 = 0x27;
    /// 0x28 CALLINGTNS (section 8.6.31).
    pub const CALLINGTNS: u8 = 0x28;
    /// 0x29 SAMPLINGRATE (section 8.6.32).
    pub const SAMPLINGRATE: u8 = 0x29;
    /// 0x2a CAUSECODE (section 8.6.33), 1 octet (Q.931 cause).
    pub const CAUSECODE: u8 = 0x2a;
    /// 0x2b ENCRYPTION (section 8.6.34).
    pub const ENCRYPTION: u8 = 0x2b;
    /// 0x2d CODEC PREFS (section 8.6.35).
    pub const CODEC_PREFS: u8 = 0x2d;
    /// 0x34 VARIABLE (IANA, per RFC Errata 2871; RFC 5456 Table 1 wrongly
    /// lists OSPTOKEN at 0x34).
    pub const VARIABLE: u8 = 0x34;
    /// 0x35 OSPTOKEN (IANA, per RFC Errata 2871).
    pub const OSPTOKEN: u8 = 0x35;
    /// 0x36 CALLTOKEN (IANA; not in RFC 5456). Opaque token bytes; empty in a
    /// NEW that only announces call-token support.
    pub const CALLTOKEN: u8 = 0x36;
    /// 0x37 CAPABILITY2 (not in RFC 5456; to be confirmed against ASL3
    /// captures): one version octet (0) then
    /// a 64-bit format bitmask, big-endian.
    pub const CAPABILITY2: u8 = 0x37;
    /// 0x38 FORMAT2 (not in RFC 5456; to be confirmed against ASL3
    /// captures): one version octet (0) then a
    /// 64-bit format value, big-endian.
    pub const FORMAT2: u8 = 0x38;
}

/// Data length of CAPABILITY2 and FORMAT2: version octet plus 8 octets.
pub const FORMAT2_LEN: usize = 9;

/// AUTHMETHODS bit values (RFC 5456 section 8.6.13).
pub mod auth_method {
    /// 0x0001: reserved (was plaintext). Never accept.
    pub const PLAINTEXT: u16 = 0x0001;
    /// 0x0002: MD5 challenge/response.
    pub const MD5: u16 = 0x0002;
    /// 0x0004: RSA.
    pub const RSA: u16 = 0x0004;
}

/// Maximum IE data length: the length field is one octet (section 8.6).
pub const MAX_IE_DATA_LEN: usize = 255;
/// IE header length (identifier and length octets).
pub const IE_HEADER_LEN: usize = 2;

/// Why an IE could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IeError {
    /// One stray octet at the end: not enough for an IE header.
    TruncatedHeader,
    /// The declared data length runs past the end of the payload.
    Overrun {
        /// IE identifier.
        id: u8,
        /// Declared data length.
        declared: u8,
        /// Octets actually remaining after the header.
        available: usize,
    },
    /// A fixed-length IE has the wrong data length.
    BadLength {
        /// IE identifier.
        id: u8,
        /// Data length found.
        len: usize,
    },
    /// A text IE is not valid UTF-8.
    InvalidUtf8 {
        /// IE identifier.
        id: u8,
    },
}

impl fmt::Display for IeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IeError::TruncatedHeader => f.write_str("truncated information element header"),
            IeError::Overrun {
                id,
                declared,
                available,
            } => write!(
                f,
                "information element {id:#04x} declares {declared} bytes, {available} available"
            ),
            IeError::BadLength { id, len } => {
                write!(f, "information element {id:#04x} has bad length {len}")
            }
            IeError::InvalidUtf8 { id } => {
                write!(f, "information element {id:#04x} is not valid UTF-8")
            }
        }
    }
}

/// One information element as found on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RawIe<'a> {
    /// Identifier octet.
    pub id: u8,
    /// Data octets (at most 255).
    pub data: &'a [u8],
}

/// Iterator over the IEs in a payload (RFC 5456 section 8.6).
///
/// Yields `Err` once if the payload is malformed (a trailing single octet or
/// a length that overruns the payload) and then stops. Never panics and
/// never allocates.
#[derive(Debug, Clone)]
pub struct IeIter<'a> {
    rest: &'a [u8],
    done: bool,
}

impl<'a> IeIter<'a> {
    /// Starts iterating `payload`.
    pub const fn new(payload: &'a [u8]) -> Self {
        IeIter {
            rest: payload,
            done: false,
        }
    }

    /// Converts into an iterator of typed IEs.
    pub fn typed(self) -> impl Iterator<Item = Result<Ie<'a>, IeError>> {
        self.map(|r| r.and_then(Ie::decode))
    }
}

impl<'a> Iterator for IeIter<'a> {
    type Item = Result<RawIe<'a>, IeError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done || self.rest.is_empty() {
            return None;
        }
        let Some((&[id, declared], after)) = self.rest.split_first_chunk::<IE_HEADER_LEN>() else {
            self.done = true;
            return Some(Err(IeError::TruncatedHeader));
        };
        let Some((data, rest)) = after.split_at_checked(usize::from(declared)) else {
            self.done = true;
            return Some(Err(IeError::Overrun {
                id,
                declared,
                available: after.len(),
            }));
        };
        self.rest = rest;
        Some(Ok(RawIe { id, data }))
    }
}

/// Checks that `payload` is a well-formed sequence of IEs (structure only).
pub fn validate(payload: &[u8]) -> Result<(), IeError> {
    IeIter::new(payload).try_for_each(|r| r.map(|_| ()))
}

/// Returns the first IE with identifier `id`, stopping at the first
/// structural error.
pub fn find(payload: &[u8], id: u8) -> Option<RawIe<'_>> {
    IeIter::new(payload)
        .map_while(Result::ok)
        .find(|ie| ie.id == id)
}

/// DATETIME value (RFC 5456 section 8.6.28), kept as its raw 32 bits.
///
/// Layout from most to least significant: year since 2000 (7 bits), month
/// 1-12 (4), day (5), hours (5), minutes (6), seconds field (5).
///
/// The RFC gives the seconds field only 5 bits, which cannot hold 0-59. The
/// RFC does not say how seconds are scaled, so this type exposes the raw
/// field ([`DateTime::seconds_field`]) and does not guess. (A 2-second unit,
/// as in FAT timestamps, is the obvious reading; confirm against captures.)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DateTime(pub u32);

impl DateTime {
    /// Packs fields; `None` if any field exceeds its bit width or month/day
    /// is zero or month exceeds 12.
    pub const fn from_fields(
        year_since_2000: u8,
        month: u8,
        day: u8,
        hours: u8,
        minutes: u8,
        seconds_field: u8,
    ) -> Option<Self> {
        if year_since_2000 > 0x7f
            || month == 0
            || month > 12
            || day == 0
            || day > 31
            || hours > 23
            || minutes > 59
            || seconds_field > 0x1f
        {
            return None;
        }
        Some(DateTime(
            (year_since_2000 as u32) << 25
                | (month as u32) << 21
                | (day as u32) << 16
                | (hours as u32) << 11
                | (minutes as u32) << 5
                | seconds_field as u32,
        ))
    }

    /// Years since 2000 (7 bits).
    pub const fn year_since_2000(self) -> u8 {
        (self.0 >> 25) as u8 & 0x7f
    }
    /// Month, 1-based (4 bits; not range-checked on parse).
    pub const fn month(self) -> u8 {
        (self.0 >> 21) as u8 & 0x0f
    }
    /// Day of month (5 bits).
    pub const fn day(self) -> u8 {
        (self.0 >> 16) as u8 & 0x1f
    }
    /// Hours, UTC (5 bits).
    pub const fn hours(self) -> u8 {
        (self.0 >> 11) as u8 & 0x1f
    }
    /// Minutes (6 bits).
    pub const fn minutes(self) -> u8 {
        (self.0 >> 5) as u8 & 0x3f
    }
    /// Raw 5-bit seconds field; see the type docs for the ambiguity.
    pub const fn seconds_field(self) -> u8 {
        self.0 as u8 & 0x1f
    }
}

/// A typed information element.
///
/// Text IEs borrow `&str` and must be valid UTF-8 (the RFC requires UTF-8);
/// use [`RawIe`] for byte-level access to a non-conforming peer's data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ie<'a> {
    /// CALLED NUMBER (section 8.6.1).
    CalledNumber(&'a str),
    /// CALLING NUMBER (section 8.6.2).
    CallingNumber(&'a str),
    /// CALLING NAME (section 8.6.4).
    CallingName(&'a str),
    /// CALLED CONTEXT (section 8.6.5).
    CalledContext(&'a str),
    /// USERNAME (section 8.6.6).
    Username(&'a str),
    /// PASSWORD (Table 1). Plaintext; never send it.
    Password(&'a str),
    /// CAPABILITY (section 8.6.7): OR of [`crate::format`] bits.
    Capability(u32),
    /// FORMAT (section 8.6.8): one [`crate::format`] bit.
    Format(u32),
    /// VERSION (section 8.6.10): must be 2 and the first IE of a NEW.
    Version(u16),
    /// AUTHMETHODS (section 8.6.13): OR of [`auth_method`] bits.
    AuthMethods(u16),
    /// CHALLENGE (section 8.6.14).
    Challenge(&'a str),
    /// MD5 RESULT (section 8.6.15).
    Md5Result(&'a str),
    /// REFRESH (section 8.6.18), seconds.
    Refresh(u16),
    /// CALLNO (section 8.6.20).
    CallNo(u16),
    /// CAUSE (section 8.6.21), human-readable text.
    Cause(&'a str),
    /// IAX UNKNOWN (section 8.6.22): the unrecognised subclass.
    IaxUnknown(u8),
    /// DATETIME (section 8.6.28).
    DateTime(DateTime),
    /// CAUSECODE (section 8.6.33): Q.931 cause value.
    CauseCode(u8),
    /// CALLTOKEN (IE 0x36, IANA): opaque, 0-255 octets.
    CallToken(&'a [u8]),
    /// CAPABILITY2 (IE 0x37): 64-bit format bitmask, version 0. Other
    /// versions decode as [`Ie::Other`].
    Capability2(u64),
    /// FORMAT2 (IE 0x38): 64-bit single format, version 0. Other
    /// versions decode as [`Ie::Other`].
    Format2(u64),
    /// Any other IE, unparsed.
    Other(RawIe<'a>),
}

fn text(raw: RawIe<'_>) -> Result<&str, IeError> {
    core::str::from_utf8(raw.data).map_err(|_| IeError::InvalidUtf8 { id: raw.id })
}

fn fixed<const N: usize>(raw: RawIe<'_>) -> Result<[u8; N], IeError> {
    raw.data.try_into().map_err(|_| IeError::BadLength {
        id: raw.id,
        len: raw.data.len(),
    })
}

impl<'a> Ie<'a> {
    /// Decodes a raw IE. Unknown identifiers become [`Ie::Other`]; known ones
    /// with the wrong length or bad UTF-8 are errors.
    pub fn decode(raw: RawIe<'a>) -> Result<Ie<'a>, IeError> {
        Ok(match raw.id {
            id::CALLED_NUMBER => Ie::CalledNumber(text(raw)?),
            id::CALLING_NUMBER => Ie::CallingNumber(text(raw)?),
            id::CALLING_NAME => Ie::CallingName(text(raw)?),
            id::CALLED_CONTEXT => Ie::CalledContext(text(raw)?),
            id::USERNAME => Ie::Username(text(raw)?),
            id::PASSWORD => Ie::Password(text(raw)?),
            id::CAPABILITY => Ie::Capability(u32::from_be_bytes(fixed(raw)?)),
            id::FORMAT => Ie::Format(u32::from_be_bytes(fixed(raw)?)),
            id::VERSION => Ie::Version(u16::from_be_bytes(fixed(raw)?)),
            id::AUTHMETHODS => Ie::AuthMethods(u16::from_be_bytes(fixed(raw)?)),
            id::CHALLENGE => Ie::Challenge(text(raw)?),
            id::MD5_RESULT => Ie::Md5Result(text(raw)?),
            id::REFRESH => Ie::Refresh(u16::from_be_bytes(fixed(raw)?)),
            id::CALLNO => Ie::CallNo(u16::from_be_bytes(fixed(raw)?)),
            id::CAUSE => Ie::Cause(text(raw)?),
            id::IAX_UNKNOWN => Ie::IaxUnknown(u8::from_be_bytes(fixed(raw)?)),
            id::DATETIME => Ie::DateTime(DateTime(u32::from_be_bytes(fixed(raw)?))),
            id::CAUSECODE => Ie::CauseCode(u8::from_be_bytes(fixed(raw)?)),
            id::CALLTOKEN => Ie::CallToken(raw.data),
            id::CAPABILITY2 | id::FORMAT2 => {
                let [version, rest @ ..] = fixed::<FORMAT2_LEN>(raw)?;
                if version != 0 {
                    return Ok(Ie::Other(raw));
                }
                let v = u64::from_be_bytes(rest);
                if raw.id == id::CAPABILITY2 {
                    Ie::Capability2(v)
                } else {
                    Ie::Format2(v)
                }
            }
            _ => Ie::Other(raw),
        })
    }

    /// The identifier octet.
    pub fn id(&self) -> u8 {
        match self {
            Ie::CalledNumber(_) => id::CALLED_NUMBER,
            Ie::CallingNumber(_) => id::CALLING_NUMBER,
            Ie::CallingName(_) => id::CALLING_NAME,
            Ie::CalledContext(_) => id::CALLED_CONTEXT,
            Ie::Username(_) => id::USERNAME,
            Ie::Password(_) => id::PASSWORD,
            Ie::Capability(_) => id::CAPABILITY,
            Ie::Format(_) => id::FORMAT,
            Ie::Version(_) => id::VERSION,
            Ie::AuthMethods(_) => id::AUTHMETHODS,
            Ie::Challenge(_) => id::CHALLENGE,
            Ie::Md5Result(_) => id::MD5_RESULT,
            Ie::Refresh(_) => id::REFRESH,
            Ie::CallNo(_) => id::CALLNO,
            Ie::Cause(_) => id::CAUSE,
            Ie::IaxUnknown(_) => id::IAX_UNKNOWN,
            Ie::DateTime(_) => id::DATETIME,
            Ie::CauseCode(_) => id::CAUSECODE,
            Ie::CallToken(_) => id::CALLTOKEN,
            Ie::Capability2(_) => id::CAPABILITY2,
            Ie::Format2(_) => id::FORMAT2,
            Ie::Other(raw) => raw.id,
        }
    }

    /// Writes the data octets (without header) via `f`; returns the length.
    fn with_data<R>(&self, f: impl FnOnce(&[u8]) -> R) -> R {
        match self {
            Ie::CalledNumber(s)
            | Ie::CallingNumber(s)
            | Ie::CallingName(s)
            | Ie::CalledContext(s)
            | Ie::Username(s)
            | Ie::Password(s)
            | Ie::Challenge(s)
            | Ie::Md5Result(s)
            | Ie::Cause(s) => f(s.as_bytes()),
            Ie::Capability(v) | Ie::Format(v) => f(&v.to_be_bytes()),
            Ie::DateTime(d) => f(&d.0.to_be_bytes()),
            Ie::Version(v) | Ie::AuthMethods(v) | Ie::Refresh(v) | Ie::CallNo(v) => {
                f(&v.to_be_bytes())
            }
            Ie::IaxUnknown(v) | Ie::CauseCode(v) => f(&[*v]),
            Ie::CallToken(b) => f(b),
            Ie::Capability2(v) | Ie::Format2(v) => {
                let mut d = [0u8; FORMAT2_LEN];
                d[1..].copy_from_slice(&v.to_be_bytes());
                f(&d)
            }
            Ie::Other(raw) => f(raw.data),
        }
    }

    /// Encoded length including the 2-octet header.
    pub fn encoded_len(&self) -> usize {
        self.with_data(|d| IE_HEADER_LEN.saturating_add(d.len()))
    }

    /// Encodes into `out`, returning bytes written.
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, EncodeError> {
        let id = self.id();
        self.with_data(|d| encode_raw(id, d, out))
    }
}

/// Encodes one IE from raw parts into `out`, returning bytes written.
pub fn encode_raw(id: u8, data: &[u8], out: &mut [u8]) -> Result<usize, EncodeError> {
    let Ok(len) = u8::try_from(data.len()) else {
        return Err(EncodeError::IeTooLong {
            id,
            len: data.len(),
        });
    };
    let needed = IE_HEADER_LEN + data.len();
    let Some(out) = out.get_mut(..needed) else {
        return Err(EncodeError::BufferTooSmall { needed });
    };
    let (header, body) = out.split_at_mut(IE_HEADER_LEN);
    header.copy_from_slice(&[id, len]);
    body.copy_from_slice(data);
    Ok(needed)
}

/// Appends IEs to a caller-supplied buffer.
///
/// On error nothing is written for that IE and the builder stays usable.
#[derive(Debug)]
pub struct IeBuilder<'b> {
    buf: &'b mut [u8],
    len: usize,
}

impl<'b> IeBuilder<'b> {
    /// Starts writing at the beginning of `buf`.
    pub fn new(buf: &'b mut [u8]) -> Self {
        IeBuilder { buf, len: 0 }
    }

    /// Appends a typed IE.
    pub fn push(&mut self, ie: &Ie<'_>) -> Result<&mut Self, EncodeError> {
        let id = ie.id();
        ie.with_data(|d| self.push_raw(id, d).map(|_| ()))?;
        Ok(self)
    }

    /// Appends a raw IE.
    pub fn push_raw(&mut self, id: u8, data: &[u8]) -> Result<&mut Self, EncodeError> {
        let start = self.len;
        let Some(tail) = self.buf.get_mut(start..) else {
            return Err(EncodeError::BufferTooSmall {
                needed: start.saturating_add(IE_HEADER_LEN + data.len()),
            });
        };
        let n = encode_raw(id, data, tail).map_err(|e| match e {
            EncodeError::BufferTooSmall { needed } => EncodeError::BufferTooSmall {
                needed: start.saturating_add(needed),
            },
            other => other,
        })?;
        self.len = start + n;
        Ok(self)
    }

    /// Bytes written so far.
    pub fn len(&self) -> usize {
        self.len
    }

    /// True if nothing has been written.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Finishes, returning the number of bytes written.
    pub fn finish(self) -> usize {
        self.len
    }
}

/// Encodes a list of IEs into a new `Vec`.
pub fn encode_to_vec(ies: &[Ie<'_>]) -> Result<Vec<u8>, EncodeError> {
    let mut out = Vec::new();
    for ie in ies {
        let id = ie.id();
        ie.with_data(|d| {
            let len =
                u8::try_from(d.len()).map_err(|_| EncodeError::IeTooLong { id, len: d.len() })?;
            out.extend_from_slice(&[id, len]);
            out.extend_from_slice(d);
            Ok::<(), EncodeError>(())
        })?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format;
    use alloc::vec;

    #[test]
    fn hand_built_new_ies() {
        // VERSION 2, CALLED NUMBER "123456" (example node), CAPABILITY ulaw|gsm, FORMAT ulaw,
        // USERNAME "radio", empty CALLTOKEN; layouts from sections 8.6.x.
        let bytes = [
            0x0b, 0x02, 0x00, 0x02, // VERSION
            0x01, 0x06, b'1', b'2', b'3', b'4', b'5', b'6', // CALLED NUMBER
            0x08, 0x04, 0x00, 0x00, 0x00, 0x06, // CAPABILITY
            0x09, 0x04, 0x00, 0x00, 0x00, 0x04, // FORMAT
            0x06, 0x05, b'r', b'a', b'd', b'i', b'o', // USERNAME
            0x36, 0x00, // CALLTOKEN (empty)
        ];
        let ies: Vec<Ie> = IeIter::new(&bytes).typed().map(|r| r.unwrap()).collect();
        assert_eq!(
            ies,
            vec![
                Ie::Version(2),
                Ie::CalledNumber("123456"),
                Ie::Capability(format::ULAW | format::GSM),
                Ie::Format(format::ULAW),
                Ie::Username("radio"),
                Ie::CallToken(&[]),
            ]
        );
        assert_eq!(encode_to_vec(&ies).unwrap(), bytes);

        let mut buf = [0u8; 64];
        let mut b = IeBuilder::new(&mut buf);
        for ie in &ies {
            b.push(ie).unwrap();
        }
        let n = b.finish();
        assert_eq!(&buf[..n], &bytes);
        assert_eq!(find(&bytes, id::USERNAME).unwrap().data, b"radio");
        assert_eq!(find(&bytes, id::CAUSE), None);
    }

    #[test]
    fn auth_and_hangup_ies() {
        let ies = [
            Ie::AuthMethods(auth_method::MD5),
            Ie::Challenge("123456789"),
            Ie::Md5Result("0123456789abcdef0123456789abcdef"),
            Ie::Cause("Busy"),
            Ie::CauseCode(17),
            Ie::IaxUnknown(0x29),
            Ie::Refresh(60),
            Ie::CallNo(0x7fff),
            Ie::CallingNumber("0"),
            Ie::CallingName("Test"),
            Ie::CalledContext("radio-secure"),
            Ie::Password("pw"),
            Ie::DateTime(DateTime::from_fields(26, 11, 30, 23, 59, 29).unwrap()),
            Ie::CallToken(b"1234abcd"),
            Ie::Other(RawIe {
                id: 0x99,
                data: &[1, 2, 3],
            }),
        ];
        let v = encode_to_vec(&ies).unwrap();
        assert_eq!(&v[0..4], &[0x0e, 0x02, 0x00, 0x02]);
        let back: Vec<Ie> = IeIter::new(&v).typed().map(|r| r.unwrap()).collect();
        assert_eq!(back, ies);
        assert_eq!(ies.iter().map(Ie::encoded_len).sum::<usize>(), v.len());
    }

    #[test]
    fn format2_ies() {
        let ies = [
            Ie::Capability2(format::ULAW as u64 | 1 << 40),
            Ie::Format2(format::ULAW as u64),
        ];
        let v = encode_to_vec(&ies).unwrap();
        assert_eq!(
            v,
            [
                0x37, 9, 0, 0, 0, 1, 0, 0, 0, 0, 4, //
                0x38, 9, 0, 0, 0, 0, 0, 0, 0, 0, 4
            ]
        );
        let back: Vec<Ie> = IeIter::new(&v).typed().map(|r| r.unwrap()).collect();
        assert_eq!(back, ies);
        // Unknown version: kept raw. Wrong length: error.
        let raw = RawIe {
            id: id::FORMAT2,
            data: &[1, 0, 0, 0, 0, 0, 0, 0, 4],
        };
        assert_eq!(Ie::decode(raw), Ok(Ie::Other(raw)));
        assert_eq!(
            Ie::decode(RawIe {
                id: id::CAPABILITY2,
                data: &[0; 8]
            }),
            Err(IeError::BadLength {
                id: id::CAPABILITY2,
                len: 8
            })
        );
    }

    #[test]
    fn datetime_layout() {
        // 2026-11-30 23:59, seconds field 29: check each bit field by hand.
        let d = DateTime::from_fields(26, 11, 30, 23, 59, 29).unwrap();
        let expect = (26u32 << 25) | (11 << 21) | (30 << 16) | (23 << 11) | (59 << 5) | 29;
        assert_eq!(d.0, expect);
        assert_eq!(
            (
                d.year_since_2000(),
                d.month(),
                d.day(),
                d.hours(),
                d.minutes(),
                d.seconds_field()
            ),
            (26, 11, 30, 23, 59, 29)
        );
        assert_eq!(DateTime(u32::MAX).year_since_2000(), 127);
        assert_eq!(DateTime(u32::MAX).seconds_field(), 31);
        assert!(DateTime::from_fields(128, 1, 1, 0, 0, 0).is_none());
        assert!(DateTime::from_fields(0, 13, 1, 0, 0, 0).is_none());
        assert!(DateTime::from_fields(0, 1, 1, 0, 0, 32).is_none());
    }

    #[test]
    fn length_overrun_and_truncation() {
        // Declares 5 bytes, has 3.
        let mut it = IeIter::new(&[0x01, 0x05, b'a', b'b', b'c']);
        assert_eq!(
            it.next(),
            Some(Err(IeError::Overrun {
                id: 1,
                declared: 5,
                available: 3
            }))
        );
        assert_eq!(it.next(), None);
        // A valid IE then one stray octet.
        let mut it = IeIter::new(&[0x0b, 0x02, 0x00, 0x02, 0x01]);
        assert!(matches!(it.next(), Some(Ok(_))));
        assert_eq!(it.next(), Some(Err(IeError::TruncatedHeader)));
        assert_eq!(it.next(), None);
        // Max-length IE exactly fits.
        let mut big = vec![0x99, 0xff];
        big.extend_from_slice(&[7; 255]);
        assert!(validate(&big).is_ok());
        big.pop();
        assert!(validate(&big).is_err());
        // Empty payload has no IEs.
        assert_eq!(IeIter::new(&[]).count(), 0);
        // Zero-length IE.
        assert_eq!(
            IeIter::new(&[0x36, 0x00]).next(),
            Some(Ok(RawIe {
                id: 0x36,
                data: &[]
            }))
        );
    }

    #[test]
    fn bad_fixed_lengths_and_utf8() {
        for (id, len) in [
            (id::CAPABILITY, 3usize),
            (id::FORMAT, 5),
            (id::VERSION, 1),
            (id::AUTHMETHODS, 0),
            (id::REFRESH, 4),
            (id::IAX_UNKNOWN, 2),
            (id::DATETIME, 2),
            (id::CAUSECODE, 0),
            (id::CALLNO, 3),
        ] {
            let data = vec![0u8; len];
            assert_eq!(
                Ie::decode(RawIe { id, data: &data }),
                Err(IeError::BadLength { id, len })
            );
        }
        assert_eq!(
            Ie::decode(RawIe {
                id: id::USERNAME,
                data: &[0xff, 0xfe]
            }),
            Err(IeError::InvalidUtf8 { id: id::USERNAME })
        );
    }

    #[test]
    fn encode_limits() {
        let long = [b'x'; 256];
        let s = core::str::from_utf8(&long).unwrap();
        assert_eq!(
            Ie::CalledNumber(s).encode(&mut [0; 300]),
            Err(EncodeError::IeTooLong { id: 1, len: 256 })
        );
        assert_eq!(
            encode_to_vec(&[Ie::Cause(s)]),
            Err(EncodeError::IeTooLong {
                id: id::CAUSE,
                len: 256
            })
        );
        assert_eq!(Ie::CalledNumber(&s[..255]).encode(&mut [0; 257]), Ok(257));

        let mut buf = [0u8; 7];
        let mut b = IeBuilder::new(&mut buf);
        b.push(&Ie::Version(2)).unwrap();
        assert_eq!(
            b.push(&Ie::Format(4)).err(),
            Some(EncodeError::BufferTooSmall { needed: 10 })
        );
        // The failed push left the builder intact.
        assert_eq!(b.len(), 4);
        b.push(&Ie::CauseCode(16)).unwrap();
        assert_eq!(b.finish(), 7);
        assert_eq!(buf, [0x0b, 2, 0, 2, 0x2a, 1, 16]);
    }
}
