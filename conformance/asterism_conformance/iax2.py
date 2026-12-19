"""IAX2 wire format: frames, information elements, constants, G.711 mu-law, MD5 auth.

Sources (clean room, no implementation code read):

* RFC 5456 "IAX: Inter-Asterisk eXchange Version 2" (section numbers below
  refer to it).
* IANA "Inter-Asterisk eXchange (IAX) Parameters" registry
  (https://www.iana.org/assignments/iax-parameters), which also carries the
  post-RFC values for CALLTOKEN and RFC Errata 2871 (OSPTOKEN moved to 0x35).
* Digium, "IAX2 Security", document version 1.0, 2009-09-03
  (https://downloads.asterisk.org/pub/security/IAX2-security.pdf), section 3.2:
  "Frame Type: CALLTOKEN 0x28 (40)" (an IAX subclass) and "IE: CALLTOKEN 0x36".
* ITU-T G.711 for mu-law.
* Dialogic's published description of its ADPCM algorithm for the ADPCM
  format (0x20), with the details ASL3 uses observed on the reference VM
  (see crates/asterism-plugin-codec-adpcm and reference/asl3/FINDINGS.md).

One exception to the clean room: the GSM 06.10 decoder (format 0x2) is
ported from crates/asterism-plugin-codec-gsm, itself a port of libgsm (the
codec ASL3 uses); libgsm's notice is kept with it below.

Everything here is pure functions and dataclasses; no I/O.
"""

from __future__ import annotations

import hashlib
import math
import struct
from dataclasses import dataclass, field
from enum import IntEnum
from typing import Iterable, Iterator

IAX_DEFAULT_PORT = 4569
IAX_PROTOCOL_VERSION = 2

FULL_HEADER_LEN = 12  # RFC 5456 8.1.1
MINI_HEADER_LEN = 4  # RFC 5456 8.1.2
MAX_CALLNO = 0x7FFF  # 15-bit call numbers


class FrameError(ValueError):
    """Raised for a datagram that cannot be decoded."""


# --------------------------------------------------------------------------
# Constants
# --------------------------------------------------------------------------


class FrameType(IntEnum):
    """Full-frame 'Frame Type' octet (RFC 5456 8.2, table after 8.2.10)."""

    DTMF = 0x01  # RFC: single DTMF digit. ASL3 also uses it as "DTMF end" (see DTMF_BEGIN).
    VOICE = 0x02
    VIDEO = 0x03
    CONTROL = 0x04
    NULL = 0x05  # MUST NOT be transmitted (8.2.5)
    IAX = 0x06
    TEXT = 0x07
    IMAGE = 0x08
    HTML = 0x09
    CNG = 0x0A
    T38 = 0x0B  # IANA registry (Kevin_P._Fleming)
    # NOT in RFC 5456 nor in the IANA registry (0x0C-0xFF "Unassigned").
    # Observed in the ASL3 reference capture conformance/captures/asl3/
    # asl3-client-md5-1998.pcap: a digit is sent as frame type 0x0C (begin)
    # and then 0x01 (end), subclass = ASCII digit. Overridable via CallOptions.
    DTMF_BEGIN = 0x0C


DTMF_END = FrameType.DTMF  # see note on DTMF_BEGIN


class IaxSubclass(IntEnum):
    """Subclass values for FrameType.IAX (RFC 5456 8.4; IANA for >= 0x26)."""

    NEW = 0x01
    PING = 0x02
    PONG = 0x03
    ACK = 0x04
    HANGUP = 0x05
    REJECT = 0x06
    ACCEPT = 0x07
    AUTHREQ = 0x08
    AUTHREP = 0x09
    INVAL = 0x0A
    LAGRQ = 0x0B
    LAGRP = 0x0C
    REGREQ = 0x0D
    REGAUTH = 0x0E
    REGACK = 0x0F
    REGREJ = 0x10
    REGREL = 0x11
    VNAK = 0x12
    DPREQ = 0x13
    DPREP = 0x14
    DIAL = 0x15
    TXREQ = 0x16
    TXCNT = 0x17
    TXACC = 0x18
    TXREADY = 0x19
    TXREL = 0x1A
    TXREJ = 0x1B
    QUELCH = 0x1C
    UNQUELCH = 0x1D
    POKE = 0x1E
    MWI = 0x20
    UNSUPPORT = 0x21
    TRANSFER = 0x22
    TXMEDIA = 0x26  # IANA
    RTKEY = 0x27  # IANA
    CALLTOKEN = 0x28  # IANA; Digium "IAX2 Security" 3.2


class ControlSubclass(IntEnum):
    """Subclass values for FrameType.CONTROL (RFC 5456 8.3)."""

    HANGUP = 0x01
    RINGING = 0x03
    ANSWER = 0x04
    BUSY = 0x05
    CONGESTION = 0x08
    FLASH = 0x09
    OPTION = 0x0B
    KEY = 0x0C
    UNKEY = 0x0D
    PROGRESS = 0x0E
    PROCEEDING = 0x0F
    HOLD = 0x10
    UNHOLD = 0x11


class IE(IntEnum):
    """Information element identifiers (RFC 5456 table 1, IANA registry)."""

    CALLED_NUMBER = 0x01
    CALLING_NUMBER = 0x02
    CALLING_ANI = 0x03
    CALLING_NAME = 0x04
    CALLED_CONTEXT = 0x05
    USERNAME = 0x06
    PASSWORD = 0x07
    CAPABILITY = 0x08
    FORMAT = 0x09
    LANGUAGE = 0x0A
    VERSION = 0x0B
    ADSICPE = 0x0C
    DNID = 0x0D
    AUTHMETHODS = 0x0E
    CHALLENGE = 0x0F
    MD5_RESULT = 0x10
    RSA_RESULT = 0x11
    APPARENT_ADDR = 0x12
    REFRESH = 0x13
    DPSTATUS = 0x14
    CALLNO = 0x15
    CAUSE = 0x16
    IAX_UNKNOWN = 0x17
    MSGCOUNT = 0x18
    AUTOANSWER = 0x19
    MUSICONHOLD = 0x1A
    TRANSFERID = 0x1B
    RDNIS = 0x1C
    DATETIME = 0x1F
    CALLINGPRES = 0x26
    CALLINGTON = 0x27
    CALLINGTNS = 0x28
    SAMPLINGRATE = 0x29
    CAUSECODE = 0x2A
    ENCRYPTION = 0x2B
    ENCKEY = 0x2C
    CODEC_PREFS = 0x2D
    RR_JITTER = 0x2E
    RR_LOSS = 0x2F
    RR_PKTS = 0x30
    RR_DELAY = 0x31
    RR_DROPPED = 0x32
    RR_OOO = 0x33
    # RFC 5456 table 1 lists OSPTOKEN as 0x34; RFC Errata 2871 / IANA put
    # VARIABLE at 0x34 and OSPTOKEN at 0x35. We follow IANA.
    VARIABLE = 0x34
    OSPTOKEN = 0x35
    CALLTOKEN = 0x36  # IANA; Digium "IAX2 Security" 3.2
    CAPABILITY2 = 0x37  # IANA
    FORMAT2 = 0x38  # IANA


class AuthMethod(IntEnum):
    """AUTHMETHODS bitmask values (RFC 5456 8.6.13)."""

    PLAINTEXT = 0x0001  # reserved, never use
    MD5 = 0x0002
    RSA = 0x0004


class MediaFormat(IntEnum):
    """Media format bitmask (RFC 5456 8.7). Only the audio ones we care about."""

    G723_1 = 0x00000001
    GSM = 0x00000002
    ULAW = 0x00000004
    ALAW = 0x00000008
    G726 = 0x00000010
    ADPCM = 0x00000020
    SLIN = 0x00000040
    LPC10 = 0x00000080
    G729 = 0x00000100
    SPEEX = 0x00000200
    ILBC = 0x00000400
    G726_AAL2 = 0x00000800
    G722 = 0x00001000
    AMR = 0x00002000


class CauseCode(IntEnum):
    """A few Q.931-derived CAUSECODE values (RFC 5456 8.6.33)."""

    UNALLOCATED = 1
    NO_ROUTE_DESTINATION = 3
    NORMAL_CLEARING = 16
    USER_BUSY = 17
    CALL_REJECTED = 21
    BEARER_CAPABILITY_NOT_AVAILABLE = 58
    INCOMPATIBLE_DESTINATION = 88
    FACILITY_REJECTED = 29


#: Frames that do not advance the sender's oseqno (RFC 5456 section 7).
NON_INCREMENTING_IAX = frozenset(
    {IaxSubclass.ACK, IaxSubclass.INVAL, IaxSubclass.TXCNT, IaxSubclass.TXACC, IaxSubclass.VNAK}
)

#: IAX messages that MUST be explicitly ACKed (RFC 5456 6.9.1).
MUST_ACK_IAX = frozenset(
    {
        IaxSubclass.NEW,
        IaxSubclass.HANGUP,
        IaxSubclass.REJECT,
        IaxSubclass.ACCEPT,
        IaxSubclass.PONG,
        IaxSubclass.AUTHREP,
        IaxSubclass.REGREL,
        IaxSubclass.REGACK,
        IaxSubclass.REGREJ,
        IaxSubclass.TXREL,
    }
)

# IE value kinds, for decoding and pretty-printing.
_STR_IES = {
    IE.CALLED_NUMBER, IE.CALLING_NUMBER, IE.CALLING_ANI, IE.CALLING_NAME,
    IE.CALLED_CONTEXT, IE.USERNAME, IE.PASSWORD, IE.LANGUAGE, IE.DNID,
    IE.CHALLENGE, IE.MD5_RESULT, IE.RSA_RESULT, IE.CAUSE, IE.RDNIS,
    IE.CODEC_PREFS, IE.MUSICONHOLD,
}
_U8_IES = {IE.IAX_UNKNOWN, IE.CALLINGPRES, IE.CALLINGTON, IE.CAUSECODE}
_U16_IES = {
    IE.VERSION, IE.ADSICPE, IE.AUTHMETHODS, IE.REFRESH, IE.DPSTATUS,
    IE.CALLNO, IE.MSGCOUNT, IE.SAMPLINGRATE, IE.ENCRYPTION, IE.CALLINGTNS,
}
_U32_IES = {
    IE.CAPABILITY, IE.FORMAT, IE.TRANSFERID, IE.DATETIME, IE.RR_JITTER,
    IE.RR_LOSS, IE.RR_PKTS, IE.RR_DROPPED, IE.RR_OOO,
}


def _enum_name(enum_cls, value: int) -> str:
    try:
        return enum_cls(value).name
    except ValueError:
        return f"0x{value:02x}"


# --------------------------------------------------------------------------
# Subclass coding (the 'C' bit)
# --------------------------------------------------------------------------


def encode_subclass(value: int) -> int:
    """Encode a subclass value into the 8-bit field (RFC 5456 8.1.1, 'C' bit).

    Ambiguity: the RFC defines the C bit (value is a power of two) but not when
    a sender must use it. We send values < 0x80 as plain 7-bit integers
    (C=0) and use C=1 only for larger powers of two. Decoding accepts both.
    """
    if value < 0:
        raise ValueError("subclass must be non-negative")
    if value < 0x80:
        return value
    if value & (value - 1) == 0:
        return 0x80 | (value.bit_length() - 1)
    raise ValueError(f"subclass {value:#x} >= 0x80 is not a power of two")


def decode_subclass(octet: int) -> int:
    if octet & 0x80:
        return 1 << (octet & 0x7F)
    return octet


# --------------------------------------------------------------------------
# Information elements
# --------------------------------------------------------------------------


@dataclass
class InfoElements:
    """Ordered list of (ie_id, raw bytes). Duplicates are preserved."""

    items: list[tuple[int, bytes]] = field(default_factory=list)

    # construction -------------------------------------------------------
    def add(self, ie: int, value: bytes = b"") -> "InfoElements":
        if len(value) > 255:
            raise ValueError(f"IE {ie:#x} value longer than 255 octets")
        self.items.append((int(ie), bytes(value)))
        return self

    def add_str(self, ie: int, value: str) -> "InfoElements":
        return self.add(ie, value.encode("utf-8"))

    def add_u8(self, ie: int, value: int) -> "InfoElements":
        return self.add(ie, struct.pack("!B", value))

    def add_u16(self, ie: int, value: int) -> "InfoElements":
        return self.add(ie, struct.pack("!H", value))

    def add_u32(self, ie: int, value: int) -> "InfoElements":
        return self.add(ie, struct.pack("!I", value))

    # access -------------------------------------------------------------
    def __contains__(self, ie: int) -> bool:
        return any(i == ie for i, _ in self.items)

    def __iter__(self) -> Iterator[tuple[int, bytes]]:
        return iter(self.items)

    def __len__(self) -> int:
        return len(self.items)

    def get(self, ie: int) -> bytes | None:
        for i, v in self.items:
            if i == ie:
                return v
        return None

    def get_str(self, ie: int) -> str | None:
        v = self.get(ie)
        return None if v is None else v.decode("utf-8", errors="replace")

    def get_int(self, ie: int) -> int | None:
        v = self.get(ie)
        if v is None or len(v) == 0:
            return None
        return int.from_bytes(v, "big")

    def encode(self) -> bytes:
        out = bytearray()
        for ie, value in self.items:
            out += struct.pack("!BB", ie, len(value)) + value
        return bytes(out)

    @classmethod
    def decode(cls, data: bytes) -> "InfoElements":
        """Decode an IE block (RFC 5456 8.6). Raises FrameError if truncated."""
        items: list[tuple[int, bytes]] = []
        i = 0
        n = len(data)
        while i < n:
            if i + 2 > n:
                raise FrameError(f"truncated IE header at offset {i}")
            ie, length = data[i], data[i + 1]
            if i + 2 + length > n:
                raise FrameError(f"IE {ie:#x} length {length} overruns frame at offset {i}")
            items.append((ie, bytes(data[i + 2 : i + 2 + length])))
            i += 2 + length
        return cls(items)

    def describe(self) -> list[dict]:
        """JSON-friendly rendering for traces."""
        out = []
        for ie, v in self.items:
            d: dict = {"ie": ie, "name": _enum_name(IE, ie), "len": len(v)}
            if ie in _STR_IES:
                d["value"] = v.decode("utf-8", errors="replace")
            elif ie in _U8_IES | _U16_IES | _U32_IES and v:
                d["value"] = int.from_bytes(v, "big")
            elif ie == IE.CALLTOKEN:
                d["value"] = v.decode("ascii", errors="replace") if v.isascii() else v.hex()
            else:
                d["hex"] = v.hex()
            out.append(d)
        return out


# --------------------------------------------------------------------------
# Frames
# --------------------------------------------------------------------------


@dataclass
class FullFrame:
    """RFC 5456 8.1.1, figure 5."""

    src_call: int
    dst_call: int
    timestamp: int
    oseqno: int
    iseqno: int
    frametype: int
    subclass: int
    payload: bytes = b""
    retransmit: bool = False

    def encode(self) -> bytes:
        if not 0 <= self.src_call <= MAX_CALLNO or not 0 <= self.dst_call <= MAX_CALLNO:
            raise ValueError("call numbers are 15-bit")
        w1 = 0x8000 | self.src_call
        w2 = (0x8000 if self.retransmit else 0) | self.dst_call
        return (
            struct.pack(
                "!HHIBBBB",
                w1,
                w2,
                self.timestamp & 0xFFFFFFFF,
                self.oseqno & 0xFF,
                self.iseqno & 0xFF,
                self.frametype & 0xFF,
                encode_subclass(self.subclass),
            )
            + self.payload
        )

    @property
    def ies(self) -> InfoElements:
        """IEs carried by IAX-type frames (raises FrameError if malformed)."""
        if self.frametype != FrameType.IAX:
            return InfoElements()
        return InfoElements.decode(self.payload)

    def is_iax(self, *subclasses: int) -> bool:
        return self.frametype == FrameType.IAX and (not subclasses or self.subclass in subclasses)

    def is_control(self, *subclasses: int) -> bool:
        return self.frametype == FrameType.CONTROL and (not subclasses or self.subclass in subclasses)

    @property
    def name(self) -> str:
        if self.frametype == FrameType.IAX:
            return _enum_name(IaxSubclass, self.subclass)
        if self.frametype == FrameType.CONTROL:
            return "CONTROL_" + _enum_name(ControlSubclass, self.subclass)
        if self.frametype == FrameType.VOICE:
            return "VOICE_" + _enum_name(MediaFormat, self.subclass)
        if self.frametype in (FrameType.DTMF, FrameType.DTMF_BEGIN):
            digit = chr(self.subclass) if 32 <= self.subclass < 127 else f"0x{self.subclass:02x}"
            return f"{_enum_name(FrameType, self.frametype)}_{digit}"
        return _enum_name(FrameType, self.frametype)

    def describe(self) -> dict:
        d = {
            "kind": "full",
            "src": self.src_call,
            "dst": self.dst_call,
            "r": self.retransmit,
            "ts": self.timestamp,
            "oseq": self.oseqno,
            "iseq": self.iseqno,
            "type": _enum_name(FrameType, self.frametype),
            "subclass": self.subclass,
            "name": self.name,
            "len": len(self.payload),
        }
        if self.frametype == FrameType.IAX:
            try:
                d["ies"] = self.ies.describe()
            except FrameError as e:
                d["ie_error"] = str(e)
                d["hex"] = self.payload.hex()
        elif self.frametype == FrameType.TEXT:
            d["text"] = self.payload.decode("utf-8", errors="replace")
        return d


@dataclass
class MiniFrame:
    """RFC 5456 8.1.2, figure 6. Implicitly a voice frame."""

    src_call: int
    timestamp: int  # 16 bits
    payload: bytes = b""

    def encode(self) -> bytes:
        if not 1 <= self.src_call <= MAX_CALLNO:
            raise ValueError("mini frame source call number must be 1..32767")
        return struct.pack("!HH", self.src_call, self.timestamp & 0xFFFF) + self.payload

    def describe(self) -> dict:
        return {"kind": "mini", "src": self.src_call, "ts": self.timestamp, "len": len(self.payload)}


@dataclass
class MetaFrame:
    """RFC 5456 8.1.3: first 16 bits zero. Decoded only far enough to log."""

    raw: bytes

    def describe(self) -> dict:
        d = {"kind": "meta", "len": len(self.raw)}
        if len(self.raw) >= 3:
            d["meta_cmd"] = self.raw[2]
        return d


Frame = FullFrame | MiniFrame | MetaFrame


def decode_frame(data: bytes) -> Frame:
    if len(data) < MINI_HEADER_LEN:
        raise FrameError(f"datagram too short ({len(data)} octets)")
    (w1,) = struct.unpack_from("!H", data, 0)
    if w1 & 0x8000:
        if len(data) < FULL_HEADER_LEN:
            raise FrameError(f"full frame too short ({len(data)} octets)")
        w1, w2, ts, oseq, iseq, ftype, sub = struct.unpack_from("!HHIBBBB", data, 0)
        return FullFrame(
            src_call=w1 & 0x7FFF,
            dst_call=w2 & 0x7FFF,
            retransmit=bool(w2 & 0x8000),
            timestamp=ts,
            oseqno=oseq,
            iseqno=iseq,
            frametype=ftype,
            subclass=decode_subclass(sub),
            payload=bytes(data[FULL_HEADER_LEN:]),
        )
    if w1 == 0:
        return MetaFrame(bytes(data))
    (ts16,) = struct.unpack_from("!H", data, 2)
    return MiniFrame(src_call=w1, timestamp=ts16, payload=bytes(data[MINI_HEADER_LEN:]))


def describe_datagram(data: bytes) -> dict:
    try:
        return decode_frame(data).describe()
    except FrameError as e:
        return {"kind": "malformed", "error": str(e), "hex": data[:64].hex()}


# --------------------------------------------------------------------------
# DATETIME IE (RFC 5456 8.6.28)
# --------------------------------------------------------------------------


def decode_datetime(value: int) -> dict:
    """Split a DATETIME IE into its bit fields.

    Ambiguity: the RFC gives seconds only 5 bits (0..31), which cannot hold
    0..59. We report the raw field and do not guess a scale; the harness never
    sends DATETIME (it is optional).
    """
    return {
        "year": 2000 + ((value >> 25) & 0x7F),
        "month": (value >> 21) & 0x0F,
        "day": (value >> 16) & 0x1F,
        "hour": (value >> 11) & 0x1F,
        "minute": (value >> 5) & 0x3F,
        "seconds_field": value & 0x1F,
    }


# --------------------------------------------------------------------------
# MD5 challenge/response (RFC 5456 8.6.15)
# --------------------------------------------------------------------------


def md5_response(challenge: str, secret: str) -> str:
    """MD5 RESULT: MD5 digest of the challenge string followed by the secret.

    Ambiguity: the RFC says the IE "carries the UTF-8-encoded challenge
    result" without saying how the 16-octet digest becomes text. We send it as
    32 lowercase hexadecimal characters and compare case-insensitively.
    """
    return hashlib.md5(challenge.encode("utf-8") + secret.encode("utf-8")).hexdigest()


def md5_matches(challenge: str, secret: str, result: str) -> bool:
    import hmac

    return hmac.compare_digest(md5_response(challenge, secret), result.strip().lower())


# --------------------------------------------------------------------------
# G.711 mu-law
# --------------------------------------------------------------------------

_ULAW_BIAS = 0x84
_ULAW_CLIP = 32635


def _ulaw_encode_one(sample: int) -> int:
    sign = 0
    if sample < 0:
        sign = 0x80
        sample = -sample
    if sample > _ULAW_CLIP:
        sample = _ULAW_CLIP
    sample += _ULAW_BIAS
    exponent = sample.bit_length() - 8  # sample in [0x84, 0x7FFF] -> 0..7
    mantissa = (sample >> (exponent + 3)) & 0x0F
    return ~(sign | (exponent << 4) | mantissa) & 0xFF


def _ulaw_decode_one(u: int) -> int:
    u = ~u & 0xFF
    sign = u & 0x80
    exponent = (u >> 4) & 0x07
    mantissa = u & 0x0F
    magnitude = (((mantissa << 3) + _ULAW_BIAS) << exponent) - _ULAW_BIAS
    return -magnitude if sign else magnitude


ULAW_DECODE_TABLE: tuple[int, ...] = tuple(_ulaw_decode_one(u) for u in range(256))
_ULAW_ENCODE_TABLE = bytes(_ulaw_encode_one(s) for s in range(-32768, 32768))


def ulaw_encode(samples: Iterable[int]) -> bytes:
    """Signed 16-bit linear samples -> mu-law octets."""
    t = _ULAW_ENCODE_TABLE
    return bytes(t[max(-32768, min(32767, int(s))) + 32768] for s in samples)


def ulaw_decode(data: bytes) -> list[int]:
    t = ULAW_DECODE_TABLE
    return [t[b] for b in data]


ULAW_SILENCE = 0xFF  # encodes linear 0


# --------------------------------------------------------------------------
# ADPCM (format 0x20), as ASL3 sends it: Dialogic ADPCM, 12-bit, 49 steps,
# two samples per octet with the earlier in the high nibble, state carried
# across frames from (0, 0) at the start of the call.
# --------------------------------------------------------------------------

ADPCM_STEPS: tuple[int, ...] = tuple(math.floor(16 * 1.1**n) for n in range(49))
_ADPCM_INDEX_ADJUST = (-1, -1, -1, -1, 2, 4, 6, 8)


class AdpcmState:
    """One direction's predictor (12-bit) and step index."""

    def __init__(self) -> None:
        self.pred = 0
        self.index = 0

    def _apply(self, code: int) -> int:
        step = ADPCM_STEPS[self.index]
        mag = code & 7
        d = step >> 3
        if mag & 4:
            d += step
        if mag & 2:
            d += (step + 1) >> 1  # ASL3 rounds the half step up
        if mag & 1:
            d += step >> 2
        self.pred = max(-2047, min(2047, self.pred - d if code & 8 else self.pred + d))
        self.index = max(0, min(48, self.index + _ADPCM_INDEX_ADJUST[mag]))
        return self.pred << 4

    def decode(self, data: bytes) -> list[int]:
        out: list[int] = []
        for b in data:
            out.append(self._apply(b >> 4))
            out.append(self._apply(b & 15))
        return out

    def _code(self, sample: int) -> int:
        step = ADPCM_STEPS[self.index]
        diff = (int(sample) >> 4) - self.pred
        code = 0
        if diff < 0:
            code, diff = 8, -diff
        if diff >= step:
            code |= 4
            diff -= step
        if diff >= step >> 1:
            code |= 2
            diff -= step >> 1
        if diff >= step >> 2:
            code |= 1
        self._apply(code)
        return code

    def encode(self, samples: Iterable[int]) -> bytes:
        s = [max(-32768, min(32767, int(v))) for v in samples]
        return bytes(self._code(s[i]) << 4 | self._code(s[i + 1]) for i in range(0, len(s) - 1, 2))


# --------------------------------------------------------------------------
# GSM 06.10 full rate (format 0x2), decoder only: 33-byte frames (signature
# nibble 0xD, then 76 parameters most significant bit first) to 160 samples.
# Bit-exact with libgsm, which ASL3 uses. Ported from
# crates/asterism-plugin-codec-gsm, itself a port of libgsm, whose notice is
# kept as its licence requires:
#
#   Copyright 1992, 1993, 1994 by Jutta Degener and Carsten Bormann,
#   Technische Universitaet Berlin
#
#   Any use of this software is permitted provided that this notice is not
#   removed and that neither the authors nor the Technische Universitaet
#   Berlin are deemed to have made any representations as to the
#   suitability of this software for any purpose nor are held responsible
#   for any defects of this software.  THERE IS ABSOLUTELY NO WARRANTY FOR
#   THIS SOFTWARE.
# --------------------------------------------------------------------------

GSM_FRAME_BYTES = 33
_GSM_QLB = (3277, 11469, 21299, 32767)
_GSM_FAC = (18431, 20479, 22527, 24575, 26623, 28671, 30719, 32767)
_GSM_LAR_DEC = ((0, -32, 13107), (0, -32, 13107), (2048, -16, 13107), (-2560, -16, 13107),
                (94, -8, 19223), (-1792, -8, 17476), (-341, -4, 31454), (-1144, -4, 29708))
_GSM_SEGMENTS = ((0, 13), (13, 27), (27, 40), (40, 160))


def _w(v: int) -> int:
    """Truncates to a signed 16-bit word, as C does on assignment."""
    v &= 0xFFFF
    return v - 0x10000 if v & 0x8000 else v


def _sat(v: int) -> int:
    return -32768 if v < -32768 else 32767 if v > 32767 else v


def _mult_r(a: int, b: int) -> int:
    if a == -32768 and b == -32768:
        return 32767
    return _w((a * b + 16384) >> 15)


def _asr(a: int, n: int) -> int:
    if n >= 16:
        return -1 if a < 0 else 0
    if n <= -16:
        return 0
    return _w(a << -n) if n < 0 else a >> n


def _asl(a: int, n: int) -> int:
    if n >= 16:
        return 0
    if n <= -16:
        return -1 if a < 0 else 0
    return _asr(a, -n) if n < 0 else _w(a << n)


def gsm_unpack(frame: bytes) -> tuple | None:
    """(larc[8], [(nc, bc, mc, xmaxc, xmc[13])] * 4), or None without the
    0xD signature."""
    if len(frame) != GSM_FRAME_BYTES or frame[0] >> 4 != 0xD:
        return None
    bits = int.from_bytes(frame, "big")
    pos = 260  # bits left after the signature

    def take(n: int) -> int:
        nonlocal pos
        pos -= n
        return (bits >> pos) & ((1 << n) - 1)

    larc = [take(n) for n in (6, 6, 5, 5, 4, 4, 3, 3)]
    subs = [(take(7), take(2), take(2), take(6), [take(3) for _ in range(13)]) for _ in range(4)]
    return larc, subs


class GsmDecoder:
    """One direction's GSM 06.10 decoder state, from the reset state."""

    def __init__(self) -> None:
        self.drp = [0] * 160
        self.nrp = 40
        self.v = [0] * 9
        self.larpp = [[0] * 8, [0] * 8]
        self.j = 0
        self.msr = 0

    @staticmethod
    def _rpe(xmaxc: int, mc: int, xmc: list[int]) -> list[int]:
        exp = (xmaxc >> 3) - 1 if xmaxc > 15 else 0
        mant = xmaxc - (exp << 3)
        if mant == 0:
            exp, mant = -4, 7
        else:
            while mant <= 7:
                mant = mant << 1 | 1
                exp -= 1
            mant -= 8
        t1 = _GSM_FAC[mant]
        t2 = _sat(6 - exp)
        t3 = _asl(1, _sat(t2 - 1))
        ep = [0] * 40
        for i, c in enumerate(xmc):
            ep[mc + 3 * i] = _asr(_sat(_mult_r(t1, ((c << 1) - 7) << 12) + t3), t2)
        return ep

    @staticmethod
    def _rp(seg: int, prev: list[int], cur: list[int]) -> list[int]:
        out = []
        for p, c in zip(prev, cur):
            if seg == 0:
                v = _sat(_sat((p >> 2) + (c >> 2)) + (p >> 1))
            elif seg == 1:
                v = _sat((p >> 1) + (c >> 1))
            elif seg == 2:
                v = _sat(_sat((p >> 2) + (c >> 2)) + (c >> 1))
            else:
                v = c
            t = 32767 if v == -32768 else abs(v)
            r = t << 1 if t < 11059 else t + 11059 if t < 20070 else _sat((t >> 2) + 26112)
            out.append(-r if v < 0 else r)
        return out

    def decode_frame(self, frame: bytes) -> list[int]:
        """160 samples for one 33-byte frame ([] for a frame without the
        signature, which libgsm refuses too)."""
        u = gsm_unpack(frame)
        if u is None:
            return []
        larc, subs = u
        wt: list[int] = []
        drp = self.drp
        for nc, bc, mc, xmaxc, xmc in subs:
            erp = self._rpe(xmaxc, mc, xmc)
            nr = nc if 40 <= nc <= 120 else self.nrp
            self.nrp = nr
            brp = _GSM_QLB[bc]
            for i in range(40):
                drp[120 + i] = _sat(erp[i] + _mult_r(brp, drp[120 + i - nr]))
            wt += drp[120:160]
            drp[0:120] = drp[40:160]
        cur = self.j
        self.j ^= 1
        lar = self.larpp[cur]
        for i, (c, (b, mic, inva)) in enumerate(zip(larc, _GSM_LAR_DEC)):
            t = _w(_sat(c + mic) << 10)
            t = _mult_r(inva, _sat(t - (b << 1)))
            lar[i] = _sat(t + t)
        prev = self.larpp[self.j]
        out = [0] * 160
        v = self.v
        for seg, (a, b) in enumerate(_GSM_SEGMENTS):
            rp = self._rp(seg, prev, lar)
            for k in range(a, b):
                sri = wt[k]
                for i in range(7, -1, -1):
                    sri = _sat(sri - _mult_r(rp[i], v[i]))
                    v[i + 1] = _sat(v[i] + _mult_r(rp[i], sri))
                v[0] = sri
                out[k] = sri
        msr = self.msr
        for k in range(160):
            msr = _sat(out[k] + _mult_r(msr, 28180))
            out[k] = _sat(msr + msr) & ~7
        self.msr = msr
        return out

    def decode(self, data: bytes) -> list[int]:
        """Every whole 33-byte frame in ``data``, in order."""
        out: list[int] = []
        for i in range(0, len(data) - GSM_FRAME_BYTES + 1, GSM_FRAME_BYTES):
            out += self.decode_frame(data[i:i + GSM_FRAME_BYTES])
        return out


# --------------------------------------------------------------------------
# Audio helpers (tone generation and detection)
# --------------------------------------------------------------------------

SAMPLE_RATE = 8000
FRAME_MS = 20
SAMPLES_PER_FRAME = SAMPLE_RATE * FRAME_MS // 1000  # 160 octets of mu-law


def tone_samples(freq_hz: float, n: int, *, amplitude: int = 8000, start: int = 0) -> list[int]:
    w = 2.0 * math.pi * freq_hz / SAMPLE_RATE
    return [int(amplitude * math.sin(w * (start + i))) for i in range(n)]


def goertzel_power(samples: list[int], freq_hz: float, rate: int = SAMPLE_RATE) -> float:
    n = len(samples)
    if n == 0:
        return 0.0
    k = round(n * freq_hz / rate)
    w = 2.0 * math.pi * k / n
    coeff = 2.0 * math.cos(w)
    s1 = s2 = 0.0
    for x in samples:
        s0 = x + coeff * s1 - s2
        s2, s1 = s1, s0
    return s1 * s1 + s2 * s2 - coeff * s1 * s2


def tone_fraction(samples: list[int], freq_hz: float, rate: int = SAMPLE_RATE) -> float:
    """Fraction of signal energy at freq_hz (0..1). Parseval: |X_k|^2 * 2 / (N * sum x^2)."""
    n = len(samples)
    energy = sum(x * x for x in samples)
    if n == 0 or energy == 0:
        return 0.0
    return min(1.0, 2.0 * goertzel_power(samples, freq_hz, rate) / (n * energy))


def dominant_frequency(
    samples: list[int], rate: int = SAMPLE_RATE, lo: float = 100.0, hi: float = 3800.0, step: float = 10.0
) -> float:
    """Coarse spectral peak search with Goertzel (good enough for single tones)."""
    best_f, best_p = 0.0, -1.0
    f = lo
    while f <= hi:
        p = goertzel_power(samples, f, rate)
        if p > best_p:
            best_f, best_p = f, p
        f += step
    return best_f
