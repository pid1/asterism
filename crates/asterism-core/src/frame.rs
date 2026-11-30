//! IAX2 frame parsing and encoding (RFC 5456 section 8.1).
//!
//! A datagram is one of:
//! - a **full frame** (section 8.1.1): 12-octet header, 'F' bit set;
//! - a **mini frame** (section 8.1.2): 4-octet header, 'F' bit clear and a
//!   non-zero source call number; implicitly a voice frame;
//! - a **meta frame** (section 8.1.3): first 16 bits zero. Meta video and meta
//!   trunk frames are recognised and returned as [`Frame::Unsupported`].
//!
//! Full video frames (frame type 3) are also returned as
//! [`Frame::Unsupported`], carrying the parsed header so the caller can still
//! acknowledge or reject them.
//!
//! Encrypted frames (section 8.1.4) cannot be told apart from plain frames on
//! the wire; this crate never negotiates encryption, so they are not handled.

use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use crate::error::EncodeError;
use crate::ie::IeIter;

/// Length of a full frame header (RFC 5456 section 8.1.1).
pub const FULL_HEADER_LEN: usize = 12;
/// Length of a mini frame header (RFC 5456 section 8.1.2).
pub const MINI_HEADER_LEN: usize = 4;
/// Largest call number: call numbers are 15 bits (RFC 5456 section 8.1.1).
pub const MAX_CALL_NUMBER: u16 = 0x7fff;

const F_BIT: u16 = 0x8000;
const R_BIT: u16 = 0x8000;
const C_BIT: u8 = 0x80;

/// Why a datagram could not be parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// The datagram is shorter than the header its first bits announce.
    Truncated {
        /// Header bytes needed.
        needed: usize,
        /// Bytes available.
        got: usize,
    },
    /// Formerly: a 'C'-bit subclass with exponent 32 or more. No longer
    /// produced (such octets are kept as raw values); kept for API stability.
    SubclassOutOfRange(u8),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::Truncated { needed, got } => {
                write!(f, "truncated frame: need {needed} header bytes, got {got}")
            }
            ParseError::SubclassOutOfRange(b) => {
                write!(f, "compressed subclass {b:#04x} out of range")
            }
        }
    }
}

/// Declares a `u32`-coded enum with an `Unknown(u32)` escape so that every
/// value round-trips.
macro_rules! code_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident = $value:expr, )*
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name {
            $( $(#[$vmeta])* $variant, )*
            /// A value this crate does not name. Kept as-is so it round-trips.
            Unknown(u32),
        }

        impl $name {
            /// Maps a wire value to the enum; unnamed values become `Unknown`.
            pub const fn from_value(v: u32) -> Self {
                match v {
                    $( $value => $name::$variant, )*
                    other => $name::Unknown(other),
                }
            }

            /// The wire value.
            pub const fn value(self) -> u32 {
                match self {
                    $( $name::$variant => $value, )*
                    $name::Unknown(v) => v,
                }
            }
        }

        impl From<u32> for $name {
            fn from(v: u32) -> Self {
                Self::from_value(v)
            }
        }

        impl From<$name> for u32 {
            fn from(v: $name) -> u32 {
                v.value()
            }
        }
    };
}

/// Frame type octet of a full frame (RFC 5456 section 8.2; IANA "IAX Frame
/// Types").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrameType {
    /// 0x01: DTMF (section 8.2.1). Sent at the end of a digit, so also known
    /// as DTMF_END. Subclass is the digit as ASCII.
    DtmfEnd,
    /// 0x02: voice (section 8.2.2). Subclass is a media format (section 8.7).
    Voice,
    /// 0x03: video (section 8.2.3). Not supported by this crate.
    Video,
    /// 0x04: control (section 8.2.4). Subclass is a [`ControlSubclass`].
    Control,
    /// 0x05: null (section 8.2.5). Must not be transmitted.
    Null,
    /// 0x06: IAX control (section 8.2.6). Subclass is an [`IaxSubclass`];
    /// payload is information elements.
    Iax,
    /// 0x07: text (section 8.2.7), UTF-8, subclass 0.
    Text,
    /// 0x08: image (section 8.2.8).
    Image,
    /// 0x09: HTML (section 8.2.9).
    Html,
    /// 0x0a: comfort noise (section 8.2.10). Subclass is the level in -dBov.
    Cng,
    /// 0x0b: modem / T.38 primary IFP frame (IANA registry, not in RFC 5456).
    Modem,
    /// 0x0c: DTMF begin. **Not in RFC 5456 or the IANA registry** (0x0c is
    /// unassigned there); included because AllStarLink clients send DTMF begin
    /// and end events. Confirm against ASL3 packet captures.
    DtmfBegin,
    /// Any other frame type octet.
    Unknown(u8),
}

impl FrameType {
    /// Maps the wire octet to a frame type.
    pub const fn from_u8(v: u8) -> Self {
        match v {
            0x01 => FrameType::DtmfEnd,
            0x02 => FrameType::Voice,
            0x03 => FrameType::Video,
            0x04 => FrameType::Control,
            0x05 => FrameType::Null,
            0x06 => FrameType::Iax,
            0x07 => FrameType::Text,
            0x08 => FrameType::Image,
            0x09 => FrameType::Html,
            0x0a => FrameType::Cng,
            0x0b => FrameType::Modem,
            0x0c => FrameType::DtmfBegin,
            other => FrameType::Unknown(other),
        }
    }

    /// The wire octet.
    pub const fn to_u8(self) -> u8 {
        match self {
            FrameType::DtmfEnd => 0x01,
            FrameType::Voice => 0x02,
            FrameType::Video => 0x03,
            FrameType::Control => 0x04,
            FrameType::Null => 0x05,
            FrameType::Iax => 0x06,
            FrameType::Text => 0x07,
            FrameType::Image => 0x08,
            FrameType::Html => 0x09,
            FrameType::Cng => 0x0a,
            FrameType::Modem => 0x0b,
            FrameType::DtmfBegin => 0x0c,
            FrameType::Unknown(v) => v,
        }
    }
}

impl From<u8> for FrameType {
    fn from(v: u8) -> Self {
        Self::from_u8(v)
    }
}

impl From<FrameType> for u8 {
    fn from(v: FrameType) -> u8 {
        v.to_u8()
    }
}

code_enum! {
    /// Subclass of a control frame (RFC 5456 section 8.3; IANA "IAX Control
    /// Frame Subclass").
    pub enum ControlSubclass {
        /// 0x01: the call has been hung up at the remote end.
        Hangup = 0x01,
        /// 0x03: remote end is ringing.
        Ringing = 0x03,
        /// 0x04: remote end has answered.
        Answer = 0x04,
        /// 0x05: remote end is busy.
        Busy = 0x05,
        /// 0x08: the call is congested.
        Congestion = 0x08,
        /// 0x09: flash hook.
        FlashHook = 0x09,
        /// 0x0b: device-specific options.
        Option = 0x0b,
        /// 0x0c: key radio (PTT on). Used by AllStarLink links.
        Key = 0x0c,
        /// 0x0d: unkey radio (PTT off).
        Unkey = 0x0d,
        /// 0x0e: call progress.
        Progress = 0x0e,
        /// 0x0f: call proceeding.
        Proceeding = 0x0f,
        /// 0x10: hold.
        Hold = 0x10,
        /// 0x11: unhold.
        Unhold = 0x11,
    }
}

code_enum! {
    /// Subclass of an IAX frame (RFC 5456 section 8.4; IANA "IAX Control
    /// Frames"). Values 0x26 to 0x28 are IANA registrations not in RFC 5456.
    pub enum IaxSubclass {
        /// 0x01: initiate a new call (section 6.2.2).
        New = 0x01,
        /// 0x02: ping request (section 6.7.2).
        Ping = 0x02,
        /// 0x03: ping or poke reply (section 6.7.3).
        Pong = 0x03,
        /// 0x04: explicit acknowledgment (section 6.9.1).
        Ack = 0x04,
        /// 0x05: initiate call tear-down (section 6.2.5).
        Hangup = 0x05,
        /// 0x06: reject a call (section 6.2.4).
        Reject = 0x06,
        /// 0x07: accept a call (section 6.2.3).
        Accept = 0x07,
        /// 0x08: authentication request (section 6.2.7).
        AuthReq = 0x08,
        /// 0x09: authentication reply (section 6.2.6).
        AuthRep = 0x09,
        /// 0x0a: invalid message (section 6.9.2).
        Inval = 0x0a,
        /// 0x0b: lag request (section 6.7.4).
        LagRq = 0x0b,
        /// 0x0c: lag reply (section 6.7.5).
        LagRp = 0x0c,
        /// 0x0d: registration request.
        RegReq = 0x0d,
        /// 0x0e: registration authentication.
        RegAuth = 0x0e,
        /// 0x0f: registration acknowledgement.
        RegAck = 0x0f,
        /// 0x10: registration reject.
        RegRej = 0x10,
        /// 0x11: registration release.
        RegRel = 0x11,
        /// 0x12: video/voice retransmit request (section 6.9.3).
        Vnak = 0x12,
        /// 0x13: dialplan request.
        DpReq = 0x13,
        /// 0x14: dialplan reply.
        DpRep = 0x14,
        /// 0x15: dial.
        Dial = 0x15,
        /// 0x16: transfer request.
        TxReq = 0x16,
        /// 0x17: transfer connect.
        TxCnt = 0x17,
        /// 0x18: transfer accept.
        TxAcc = 0x18,
        /// 0x19: transfer ready.
        TxReady = 0x19,
        /// 0x1a: transfer release.
        TxRel = 0x1a,
        /// 0x1b: transfer reject.
        TxRej = 0x1b,
        /// 0x1c: halt media transmission.
        Quelch = 0x1c,
        /// 0x1d: resume media transmission.
        Unquelch = 0x1d,
        /// 0x1e: poke request (section 6.7.1).
        Poke = 0x1e,
        /// 0x20: message waiting indication.
        Mwi = 0x20,
        /// 0x21: unsupported message (section 6.9.5).
        Unsupport = 0x21,
        /// 0x22: remote transfer request.
        Transfer = 0x22,
        /// 0x26: media-only transfer (IANA).
        TxMedia = 0x26,
        /// 0x27: encryption key rotation (IANA).
        RtKey = 0x27,
        /// 0x28: call token for the call-setup handshake (IANA; flow described
        /// in the Asterisk "IAX2 Security" document).
        CallToken = 0x28,
    }
}

/// Frame type and decoded subclass of a full frame.
///
/// The subclass is the *decoded* value: a 'C'-bit subclass octet 0x80|n is
/// stored as `1 << n` (RFC 5456 section 8.1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrameKind {
    /// DTMF end / DTMF (type 0x01); subclass is the ASCII digit.
    DtmfEnd(u32),
    /// Voice (type 0x02); subclass is one media format bit ([`crate::format`]).
    Voice(u32),
    /// Video (type 0x03); never produced by [`Frame::parse`] as a full frame
    /// kind except inside [`Unsupported::Video`], and refused by encode.
    Video(u32),
    /// Control (type 0x04).
    Control(ControlSubclass),
    /// Null (type 0x05).
    Null(u32),
    /// IAX (type 0x06); payload is information elements.
    Iax(IaxSubclass),
    /// Text (type 0x07).
    Text(u32),
    /// Image (type 0x08); subclass is an image format.
    Image(u32),
    /// HTML (type 0x09).
    Html(u32),
    /// Comfort noise (type 0x0a); subclass is the level in -dBov.
    Cng(u32),
    /// Modem / T.38 (type 0x0b).
    Modem(u32),
    /// DTMF begin (type 0x0c, see [`FrameType::DtmfBegin`]).
    DtmfBegin(u32),
    /// Any other frame type.
    Other {
        /// Frame type octet. Should not be one of the named types; if it is,
        /// a parse of the encoding yields the named variant instead.
        frame_type: u8,
        /// Decoded subclass.
        subclass: u32,
    },
}

impl FrameKind {
    /// Builds the kind from a frame type and decoded subclass.
    pub const fn from_parts(frame_type: FrameType, subclass: u32) -> Self {
        match frame_type {
            FrameType::DtmfEnd => FrameKind::DtmfEnd(subclass),
            FrameType::Voice => FrameKind::Voice(subclass),
            FrameType::Video => FrameKind::Video(subclass),
            FrameType::Control => FrameKind::Control(ControlSubclass::from_value(subclass)),
            FrameType::Null => FrameKind::Null(subclass),
            FrameType::Iax => FrameKind::Iax(IaxSubclass::from_value(subclass)),
            FrameType::Text => FrameKind::Text(subclass),
            FrameType::Image => FrameKind::Image(subclass),
            FrameType::Html => FrameKind::Html(subclass),
            FrameType::Cng => FrameKind::Cng(subclass),
            FrameType::Modem => FrameKind::Modem(subclass),
            FrameType::DtmfBegin => FrameKind::DtmfBegin(subclass),
            FrameType::Unknown(t) => FrameKind::Other {
                frame_type: t,
                subclass,
            },
        }
    }

    /// The frame type.
    pub const fn frame_type(&self) -> FrameType {
        match self {
            FrameKind::DtmfEnd(_) => FrameType::DtmfEnd,
            FrameKind::Voice(_) => FrameType::Voice,
            FrameKind::Video(_) => FrameType::Video,
            FrameKind::Control(_) => FrameType::Control,
            FrameKind::Null(_) => FrameType::Null,
            FrameKind::Iax(_) => FrameType::Iax,
            FrameKind::Text(_) => FrameType::Text,
            FrameKind::Image(_) => FrameType::Image,
            FrameKind::Html(_) => FrameType::Html,
            FrameKind::Cng(_) => FrameType::Cng,
            FrameKind::Modem(_) => FrameType::Modem,
            FrameKind::DtmfBegin(_) => FrameType::DtmfBegin,
            FrameKind::Other { frame_type, .. } => FrameType::Unknown(*frame_type),
        }
    }

    /// The decoded subclass value.
    pub const fn subclass(&self) -> u32 {
        match self {
            FrameKind::DtmfEnd(v)
            | FrameKind::Voice(v)
            | FrameKind::Video(v)
            | FrameKind::Null(v)
            | FrameKind::Text(v)
            | FrameKind::Image(v)
            | FrameKind::Html(v)
            | FrameKind::Cng(v)
            | FrameKind::Modem(v)
            | FrameKind::DtmfBegin(v) => *v,
            FrameKind::Control(c) => c.value(),
            FrameKind::Iax(i) => i.value(),
            FrameKind::Other { subclass, .. } => *subclass,
        }
    }
}

/// Decodes a subclass octet (RFC 5456 section 8.1.1, 'C' bit).
///
/// With the 'C' bit clear the low 7 bits are the value. With it set they are
/// an exponent: the value is `2^n`. Octets 0xa0-0xff would be exponents of 32
/// or more, which do not fit 32 bits; ASL3 sends one of them (CONTROL 0xff,
/// shown by Wireshark as "stop sounds"), so they are kept as the plain octet
/// value. None of 0xa0-0xff is a power of two, so the mapping stays
/// unambiguous and [`encode_subclass`] reverses it. Non-canonical encodings
/// such as 0x82 (= 4) are accepted.
///
/// Never fails; the `Result` is kept for API stability.
pub const fn decode_subclass(octet: u8) -> Result<u32, ParseError> {
    if octet & C_BIT == 0 {
        Ok(octet as u32)
    } else {
        let exp = octet & !C_BIT;
        if exp >= 32 {
            Ok(octet as u32)
        } else {
            Ok(1u32 << exp)
        }
    }
}

/// Encodes a subclass value into its octet (RFC 5456 section 8.1.1).
///
/// Values below 0x80 are sent plainly; larger powers of two use the 'C' bit;
/// 0xa0-0xff (not powers of two) are sent as the plain octet (see
/// [`decode_subclass`]). Anything else cannot be represented.
pub const fn encode_subclass(value: u32) -> Result<u8, EncodeError> {
    if value < 0x80 {
        Ok(value as u8)
    } else if value.is_power_of_two() {
        Ok(C_BIT | value.trailing_zeros() as u8)
    } else if value >= 0xa0 && value <= 0xff {
        Ok(value as u8)
    } else {
        Err(EncodeError::SubclassNotRepresentable(value))
    }
}

/// A full frame (RFC 5456 section 8.1.1), borrowing its payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FullFrame<'a> {
    /// Source call number (15 bits).
    pub src_call: u16,
    /// Destination call number (15 bits).
    pub dst_call: u16,
    /// 'R' bit: the frame is a retransmission.
    pub retransmit: bool,
    /// 32-bit timestamp, milliseconds since the call's first transmission.
    pub timestamp: u32,
    /// Outbound sequence number.
    pub oseqno: u8,
    /// Inbound sequence number (next expected).
    pub iseqno: u8,
    /// Frame type and subclass.
    pub kind: FrameKind,
    /// Data following the 12-octet header.
    pub payload: &'a [u8],
}

impl<'a> FullFrame<'a> {
    /// Iterates the information elements in the payload (section 8.6).
    ///
    /// Meaningful for IAX frames; for other kinds the payload is media.
    pub fn ies(&self) -> IeIter<'a> {
        IeIter::new(self.payload)
    }

    /// Encoded length in bytes.
    pub fn encoded_len(&self) -> usize {
        FULL_HEADER_LEN.saturating_add(self.payload.len())
    }

    /// Encodes into `out`, returning the number of bytes written.
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, EncodeError> {
        if matches!(self.kind, FrameKind::Video(_)) {
            return Err(EncodeError::Unsupported);
        }
        let src = check_call(self.src_call)?;
        let dst = check_call(self.dst_call)?;
        let subclass = encode_subclass(self.kind.subclass())?;
        let needed = self.encoded_len();
        let Some(out) = out.get_mut(..needed) else {
            return Err(EncodeError::BufferTooSmall { needed });
        };
        let (header, body) = out.split_at_mut(FULL_HEADER_LEN);
        let dst_field = if self.retransmit { dst | R_BIT } else { dst };
        header[0..2].copy_from_slice(&(src | F_BIT).to_be_bytes());
        header[2..4].copy_from_slice(&dst_field.to_be_bytes());
        header[4..8].copy_from_slice(&self.timestamp.to_be_bytes());
        header[8] = self.oseqno;
        header[9] = self.iseqno;
        header[10] = self.kind.frame_type().to_u8();
        header[11] = subclass;
        body.copy_from_slice(self.payload);
        Ok(needed)
    }
}

/// A mini frame (RFC 5456 section 8.1.2): voice in the call's current format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MiniFrame<'a> {
    /// Source call number (15 bits, non-zero).
    pub src_call: u16,
    /// Low 16 bits of the sender's 32-bit timestamp.
    pub timestamp: u16,
    /// Media data.
    pub payload: &'a [u8],
}

impl MiniFrame<'_> {
    /// Encoded length in bytes.
    pub fn encoded_len(&self) -> usize {
        MINI_HEADER_LEN.saturating_add(self.payload.len())
    }

    /// Encodes into `out`, returning the number of bytes written.
    ///
    /// Source call number 0 is refused: on the wire it would read as a meta
    /// frame (section 8.1.3).
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, EncodeError> {
        let src = check_call(self.src_call)?;
        if src == 0 {
            return Err(EncodeError::CallNumberOutOfRange(0));
        }
        let needed = self.encoded_len();
        let Some(out) = out.get_mut(..needed) else {
            return Err(EncodeError::BufferTooSmall { needed });
        };
        let (header, body) = out.split_at_mut(MINI_HEADER_LEN);
        header[0..2].copy_from_slice(&src.to_be_bytes());
        header[2..4].copy_from_slice(&self.timestamp.to_be_bytes());
        body.copy_from_slice(self.payload);
        Ok(needed)
    }
}

/// A recognised frame this crate does not handle. The caller should reject or
/// drop it: transfers, video and the other features listed here are not
/// implemented, and such frames are rejected cleanly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Unsupported<'a> {
    /// Meta video frame (section 8.1.3.1, 'V' bit set).
    MetaVideo {
        /// Source call number from the meta video header.
        src_call: u16,
    },
    /// Meta trunk frame (section 8.1.3.2, meta command 1).
    MetaTrunk,
    /// Meta frame with another meta command (IANA "IAX Meta Commands", e.g.
    /// 0x02 T.38).
    MetaOther {
        /// The 7-bit meta command.
        command: u8,
    },
    /// Full frame of type video (section 8.2.3). The header is parsed so the
    /// caller can ACK, send UNSUPPORT, or hang up.
    Video(FullFrame<'a>),
}

/// One parsed IAX2 datagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Frame<'a> {
    /// Full frame (section 8.1.1).
    Full(FullFrame<'a>),
    /// Mini frame (section 8.1.2).
    Mini(MiniFrame<'a>),
    /// Recognised but unsupported (meta frames, video).
    Unsupported(Unsupported<'a>),
}

impl<'a> Frame<'a> {
    /// Parses one UDP datagram (RFC 5456 section 8.1).
    ///
    /// Never panics. The returned frame borrows its payload from `datagram`.
    pub fn parse(datagram: &'a [u8]) -> Result<Frame<'a>, ParseError> {
        let got = datagram.len();
        let Some((first, rest)) = datagram.split_first_chunk::<MINI_HEADER_LEN>() else {
            return Err(ParseError::Truncated {
                needed: MINI_HEADER_LEN,
                got,
            });
        };
        let word0 = u16::from_be_bytes([first[0], first[1]]);
        let word1 = u16::from_be_bytes([first[2], first[3]]);

        if word0 & F_BIT != 0 {
            return Self::parse_full(datagram, word0, word1);
        }
        if word0 != 0 {
            return Ok(Frame::Mini(MiniFrame {
                src_call: word0,
                timestamp: word1,
                payload: rest,
            }));
        }
        // Meta frame: first 16 bits zero (section 8.1.3).
        if word1 & 0x8000 != 0 {
            Ok(Frame::Unsupported(Unsupported::MetaVideo {
                src_call: word1 & MAX_CALL_NUMBER,
            }))
        } else {
            let command = first[2] & 0x7f;
            if command == 1 {
                Ok(Frame::Unsupported(Unsupported::MetaTrunk))
            } else {
                Ok(Frame::Unsupported(Unsupported::MetaOther { command }))
            }
        }
    }

    fn parse_full(datagram: &'a [u8], word0: u16, word1: u16) -> Result<Frame<'a>, ParseError> {
        let Some((h, payload)) = datagram.split_first_chunk::<FULL_HEADER_LEN>() else {
            return Err(ParseError::Truncated {
                needed: FULL_HEADER_LEN,
                got: datagram.len(),
            });
        };
        let frame_type = FrameType::from_u8(h[10]);
        let subclass = decode_subclass(h[11])?;
        let full = FullFrame {
            src_call: word0 & MAX_CALL_NUMBER,
            dst_call: word1 & MAX_CALL_NUMBER,
            retransmit: word1 & R_BIT != 0,
            timestamp: u32::from_be_bytes([h[4], h[5], h[6], h[7]]),
            oseqno: h[8],
            iseqno: h[9],
            kind: FrameKind::from_parts(frame_type, subclass),
            payload,
        };
        if frame_type == FrameType::Video {
            Ok(Frame::Unsupported(Unsupported::Video(full)))
        } else {
            Ok(Frame::Full(full))
        }
    }

    /// Encoded length in bytes, or an error for frames that cannot be encoded.
    pub fn encoded_len(&self) -> Result<usize, EncodeError> {
        match self {
            Frame::Full(f) => Ok(f.encoded_len()),
            Frame::Mini(m) => Ok(m.encoded_len()),
            Frame::Unsupported(_) => Err(EncodeError::Unsupported),
        }
    }

    /// Encodes into `out`, returning the number of bytes written.
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, EncodeError> {
        match self {
            Frame::Full(f) => f.encode(out),
            Frame::Mini(m) => m.encode(out),
            Frame::Unsupported(_) => Err(EncodeError::Unsupported),
        }
    }

    /// Encodes into a new `Vec`.
    pub fn to_vec(&self) -> Result<Vec<u8>, EncodeError> {
        let mut buf = vec![0u8; self.encoded_len()?];
        let n = self.encode(&mut buf)?;
        buf.truncate(n);
        Ok(buf)
    }
}

fn check_call(n: u16) -> Result<u16, EncodeError> {
    if n > MAX_CALL_NUMBER {
        Err(EncodeError::CallNumberOutOfRange(n))
    } else {
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format;
    use crate::ie;

    /// A hand-built NEW from the field layout of RFC 5456 Figure 5:
    /// F=1, src=0x1234, R=0, dst=0, ts=3, oseq=0, iseq=0, type=6 (IAX),
    /// C=0, subclass=1 (NEW), then IE VERSION=2 (section 8.6.10).
    const NEW_BYTES: [u8; 16] = [
        0x92, 0x34, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x06, 0x01, 0x0b, 0x02, 0x00,
        0x02,
    ];

    #[test]
    fn parse_hand_built_new() {
        let Frame::Full(f) = Frame::parse(&NEW_BYTES).unwrap() else {
            panic!("expected full frame")
        };
        assert_eq!(f.src_call, 0x1234);
        assert_eq!(f.dst_call, 0);
        assert!(!f.retransmit);
        assert_eq!(f.timestamp, 3);
        assert_eq!(f.kind, FrameKind::Iax(IaxSubclass::New));
        let ies: Vec<_> = f.ies().map(|r| r.unwrap()).collect();
        assert_eq!(ies.len(), 1);
        assert_eq!(ies[0].id, ie::id::VERSION);
        assert_eq!(ies[0].data, &[0x00, 0x02]);
        assert_eq!(Frame::Full(f).to_vec().unwrap(), NEW_BYTES);
    }

    #[test]
    fn header_bits() {
        // F, max src, R, max dst, max timestamp, seqnos, voice, C-bit 2^6 = SLIN.
        let bytes = [
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x12, 0x34, 0x02, 0x86,
        ];
        let Frame::Full(f) = Frame::parse(&bytes).unwrap() else {
            panic!()
        };
        assert_eq!(f.src_call, MAX_CALL_NUMBER);
        assert_eq!(f.dst_call, MAX_CALL_NUMBER);
        assert!(f.retransmit);
        assert_eq!(f.timestamp, u32::MAX);
        assert_eq!((f.oseqno, f.iseqno), (0x12, 0x34));
        assert_eq!(f.kind, FrameKind::Voice(format::SLIN));
        assert!(f.payload.is_empty());
        // Canonical re-encoding uses the plain 7-bit form for 0x40.
        let out = Frame::Full(f).to_vec().unwrap();
        assert_eq!(out[11], 0x40);
        assert_eq!(Frame::parse(&out).unwrap(), Frame::Full(f));
    }

    #[test]
    fn timestamp_extremes() {
        for ts in [0u32, 1, 0xffff, 0x1_0000, u32::MAX - 1, u32::MAX] {
            let f = FullFrame {
                src_call: 1,
                dst_call: 2,
                retransmit: false,
                timestamp: ts,
                oseqno: 255,
                iseqno: 0,
                kind: FrameKind::Iax(IaxSubclass::Ping),
                payload: &[],
            };
            let v = Frame::Full(f).to_vec().unwrap();
            assert_eq!(Frame::parse(&v).unwrap(), Frame::Full(f));
        }
        for ts in [0u16, 1, 0x7fff, 0x8000, u16::MAX] {
            let m = MiniFrame {
                src_call: 5,
                timestamp: ts,
                payload: &[1, 2, 3],
            };
            let v = Frame::Mini(m).to_vec().unwrap();
            assert_eq!(v[2..4], ts.to_be_bytes());
            assert_eq!(Frame::parse(&v).unwrap(), Frame::Mini(m));
        }
    }

    #[test]
    fn mini_frame_hand_built() {
        // F=0, src=0x0102, ts=0xa0b0, 160 bytes of μ-law silence.
        let mut bytes = vec![0x01, 0x02, 0xa0, 0xb0];
        bytes.extend_from_slice(&[0xff; 160]);
        let Frame::Mini(m) = Frame::parse(&bytes).unwrap() else {
            panic!()
        };
        assert_eq!(m.src_call, 0x0102);
        assert_eq!(m.timestamp, 0xa0b0);
        assert_eq!(m.payload.len(), 160);
    }

    #[test]
    fn truncated_headers() {
        for len in 0..MINI_HEADER_LEN {
            assert_eq!(
                Frame::parse(&NEW_BYTES[..len]),
                Err(ParseError::Truncated {
                    needed: MINI_HEADER_LEN,
                    got: len
                })
            );
        }
        for len in MINI_HEADER_LEN..FULL_HEADER_LEN {
            assert_eq!(
                Frame::parse(&NEW_BYTES[..len]),
                Err(ParseError::Truncated {
                    needed: FULL_HEADER_LEN,
                    got: len
                })
            );
        }
        // Exactly a header is fine.
        assert!(matches!(
            Frame::parse(&NEW_BYTES[..FULL_HEADER_LEN]),
            Ok(Frame::Full(FullFrame { payload: &[], .. }))
        ));
        // A mini frame with no media is a valid 4-byte frame.
        assert!(matches!(
            Frame::parse(&[0x00, 0x01, 0x00, 0x00]),
            Ok(Frame::Mini(MiniFrame { payload: &[], .. }))
        ));
    }

    #[test]
    fn subclass_compression_edges() {
        assert_eq!(decode_subclass(0x00), Ok(0));
        assert_eq!(decode_subclass(0x7f), Ok(0x7f));
        assert_eq!(decode_subclass(0x80), Ok(1));
        assert_eq!(decode_subclass(0x87), Ok(0x80));
        assert_eq!(decode_subclass(0x9f), Ok(0x8000_0000));
        // Exponents >= 32 are kept as the raw octet (ASL3 CONTROL 0xff).
        assert_eq!(decode_subclass(0xa0), Ok(0xa0));
        assert_eq!(decode_subclass(0xff), Ok(0xff));
        assert_eq!(encode_subclass(0xff), Ok(0xff));
        assert_eq!(encode_subclass(0xa0), Ok(0xa0));
        assert_eq!(
            encode_subclass(0x9f),
            Err(EncodeError::SubclassNotRepresentable(0x9f))
        );

        assert_eq!(encode_subclass(0), Ok(0));
        assert_eq!(encode_subclass(0x7f), Ok(0x7f));
        assert_eq!(encode_subclass(0x80), Ok(0x87));
        assert_eq!(encode_subclass(0x100), Ok(0x88));
        assert_eq!(encode_subclass(0x8000_0000), Ok(0x9f));
        assert_eq!(
            encode_subclass(0x81),
            Err(EncodeError::SubclassNotRepresentable(0x81))
        );
        assert_eq!(
            encode_subclass(u32::MAX),
            Err(EncodeError::SubclassNotRepresentable(u32::MAX))
        );
        for b in 0..=u8::MAX {
            if let Ok(v) = decode_subclass(b) {
                // Re-encoding is canonical and decodes to the same value.
                assert_eq!(decode_subclass(encode_subclass(v).unwrap()), Ok(v));
            }
        }

        // CONTROL 0xff as sent by ASL3 parses and re-encodes unchanged.
        let mut bytes = NEW_BYTES;
        bytes[10] = 0x04;
        bytes[11] = 0xff;
        let Ok(Frame::Full(f)) = Frame::parse(&bytes) else {
            panic!()
        };
        assert_eq!(f.kind, FrameKind::Control(ControlSubclass::Unknown(0xff)));
        assert_eq!(Frame::Full(f).to_vec().unwrap(), bytes);
    }

    #[test]
    fn meta_frames_are_unsupported() {
        // Meta video: 16 zero bits, V=1, src=0x0005, then timestamp.
        assert_eq!(
            Frame::parse(&[0, 0, 0x80, 0x05, 0, 0]),
            Ok(Frame::Unsupported(Unsupported::MetaVideo { src_call: 5 }))
        );
        // Meta trunk: V=0, command 1, cmd data 0, 32-bit timestamp.
        assert_eq!(
            Frame::parse(&[0, 0, 0x01, 0x00, 0, 0, 0, 0]),
            Ok(Frame::Unsupported(Unsupported::MetaTrunk))
        );
        assert_eq!(
            Frame::parse(&[0, 0, 0x02, 0x00]),
            Ok(Frame::Unsupported(Unsupported::MetaOther { command: 2 }))
        );
        assert_eq!(
            Frame::parse(&[0, 0, 0, 0]),
            Ok(Frame::Unsupported(Unsupported::MetaOther { command: 0 }))
        );
    }

    #[test]
    fn video_full_frame_is_unsupported() {
        let mut bytes = NEW_BYTES;
        bytes[10] = 0x03;
        bytes[11] = 0x92; // 2^18 = H.261
        let Ok(Frame::Unsupported(Unsupported::Video(f))) = Frame::parse(&bytes) else {
            panic!()
        };
        assert_eq!(f.kind, FrameKind::Video(format::H261));
        assert_eq!(f.src_call, 0x1234);
        assert_eq!(
            Frame::Full(f).encode(&mut [0; 64]),
            Err(EncodeError::Unsupported)
        );
        assert_eq!(
            Frame::Unsupported(Unsupported::MetaTrunk).to_vec(),
            Err(EncodeError::Unsupported)
        );
    }

    #[test]
    fn unknown_values_round_trip() {
        for (t, s) in [
            (0x00u8, 0x00u32),
            (0x0d, 5),
            (0xff, 0x7f),
            (0x06, 0x29),
            (0x04, 0x7f),
        ] {
            let f = FullFrame {
                src_call: 9,
                dst_call: 10,
                retransmit: true,
                timestamp: 7,
                oseqno: 1,
                iseqno: 2,
                kind: FrameKind::from_parts(FrameType::from_u8(t), s),
                payload: b"x",
            };
            let v = Frame::Full(f).to_vec().unwrap();
            assert_eq!(v[10], t);
            assert_eq!(v[11], s as u8);
            assert_eq!(Frame::parse(&v).unwrap(), Frame::Full(f));
        }
        assert_eq!(IaxSubclass::from_value(0x29), IaxSubclass::Unknown(0x29));
        assert_eq!(
            ControlSubclass::from_value(0x02),
            ControlSubclass::Unknown(2)
        );
    }

    #[test]
    fn named_values() {
        assert_eq!(IaxSubclass::CallToken.value(), 0x28);
        assert_eq!(IaxSubclass::Poke.value(), 0x1e);
        assert_eq!(IaxSubclass::Unsupport.value(), 0x21);
        assert_eq!(IaxSubclass::Vnak.value(), 0x12);
        assert_eq!(ControlSubclass::Key.value(), 0x0c);
        assert_eq!(ControlSubclass::Unkey.value(), 0x0d);
        for v in 0..=0xffu8 {
            assert_eq!(FrameType::from_u8(v).to_u8(), v);
        }
        for v in 0..0x100u32 {
            assert_eq!(IaxSubclass::from_value(v).value(), v);
            assert_eq!(ControlSubclass::from_value(v).value(), v);
        }
    }

    #[test]
    fn encode_errors() {
        let mut f = FullFrame {
            src_call: 0x8000,
            dst_call: 0,
            retransmit: false,
            timestamp: 0,
            oseqno: 0,
            iseqno: 0,
            kind: FrameKind::Iax(IaxSubclass::Ack),
            payload: &[1, 2, 3],
        };
        assert_eq!(
            f.encode(&mut [0; 32]),
            Err(EncodeError::CallNumberOutOfRange(0x8000))
        );
        f.src_call = 1;
        f.dst_call = 0xffff;
        assert_eq!(
            f.encode(&mut [0; 32]),
            Err(EncodeError::CallNumberOutOfRange(0xffff))
        );
        f.dst_call = 1;
        assert_eq!(
            f.encode(&mut [0; 14]),
            Err(EncodeError::BufferTooSmall { needed: 15 })
        );
        assert_eq!(f.encode(&mut [0; 15]), Ok(15));
        // Two formats OR'ed: fine below 0x80 (plain 7-bit), but above it
        // only a single power of two can be coded.
        f.kind = FrameKind::Voice(format::LPC10 | format::ULAW);
        assert_eq!(
            f.encode(&mut [0; 32]),
            Err(EncodeError::SubclassNotRepresentable(0x84))
        );

        let m = MiniFrame {
            src_call: 0,
            timestamp: 0,
            payload: &[],
        };
        assert_eq!(
            m.encode(&mut [0; 8]),
            Err(EncodeError::CallNumberOutOfRange(0))
        );
        let m = MiniFrame {
            src_call: 1,
            timestamp: 0,
            payload: &[0; 4],
        };
        assert_eq!(
            m.encode(&mut [0; 7]),
            Err(EncodeError::BufferTooSmall { needed: 8 })
        );
    }

    #[test]
    fn encode_ignores_trailing_buffer() {
        let f = FullFrame {
            src_call: 1,
            dst_call: 2,
            retransmit: false,
            timestamp: 0,
            oseqno: 0,
            iseqno: 0,
            kind: FrameKind::Control(ControlSubclass::Key),
            payload: &[],
        };
        let mut buf = [0xaa; 20];
        assert_eq!(f.encode(&mut buf), Ok(12));
        assert_eq!(buf[12..], [0xaa; 8]);
        assert_eq!(buf[..12], [0x80, 1, 0, 2, 0, 0, 0, 0, 0, 0, 4, 0x0c]);
    }
}
