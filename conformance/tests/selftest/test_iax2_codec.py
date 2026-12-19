"""Unit tests for iax2.py (wire format, mu-law, MD5) and the pcap writer."""

from __future__ import annotations

import pytest

from asterism_conformance import iax2
from asterism_conformance.iax2 import (
    IE,
    FrameError,
    FrameType,
    FullFrame,
    IaxSubclass,
    InfoElements,
    MediaFormat,
    MetaFrame,
    MiniFrame,
    decode_frame,
)
from asterism_conformance.trace import PcapWriter, read_pcap


def test_full_frame_header_layout():
    # RFC 5456 figure 5: F|src(15) R|dst(15) ts(32) oseq iseq type C|subclass
    f = FullFrame(src_call=0x1234, dst_call=0x0567, timestamp=0x01020304, oseqno=5, iseqno=6,
                  frametype=FrameType.IAX, subclass=IaxSubclass.NEW, payload=b"\xaa")
    assert f.encode() == bytes.fromhex("9234 0567 01020304 05 06 06 01 aa")
    f.retransmit = True
    assert f.encode()[2:4] == bytes.fromhex("8567")
    back = decode_frame(f.encode())
    assert isinstance(back, FullFrame) and back == f


def test_mini_and_meta_frames():
    m = MiniFrame(src_call=0x0102, timestamp=0xFFFE, payload=b"\x01\x02")
    assert m.encode() == bytes.fromhex("0102 fffe 0102")
    assert decode_frame(m.encode()) == m
    assert isinstance(decode_frame(bytes(8)), MetaFrame)  # first 16 bits zero
    with pytest.raises(ValueError):
        MiniFrame(src_call=0, timestamp=0).encode()  # would read as a meta frame


@pytest.mark.parametrize("data", [b"", b"\x80", b"\x80\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00"])
def test_short_datagrams_rejected(data):
    with pytest.raises(FrameError):
        decode_frame(data)


def test_subclass_c_bit():
    assert iax2.encode_subclass(MediaFormat.ULAW) == 0x04  # < 0x80 sent plain
    assert iax2.encode_subclass(0x100) == 0x88  # 2**8 with C bit
    assert iax2.decode_subclass(0x88) == 0x100
    assert iax2.decode_subclass(0x82) == 0x04  # C-bit form of mu-law also accepted
    with pytest.raises(ValueError):
        iax2.encode_subclass(0x180)


def test_information_elements_roundtrip_and_layout():
    ies = InfoElements().add_u16(IE.VERSION, 2).add_str(IE.CALLED_NUMBER, "123456").add(IE.CALLTOKEN, b"")
    raw = ies.encode()
    assert raw[:4] == bytes.fromhex("0b 02 0002")  # RFC 8.6.10
    assert raw[-2:] == bytes([IE.CALLTOKEN, 0])  # empty CALLTOKEN IE (Digium doc 3.2)
    back = InfoElements.decode(raw)
    assert back.get_int(IE.VERSION) == 2
    assert back.get_str(IE.CALLED_NUMBER) == "123456"
    assert back.get(IE.CALLTOKEN) == b""
    assert IE.CALLTOKEN in back and IE.USERNAME not in back


@pytest.mark.parametrize("raw", [b"\x01", b"\x01\x05abc"])
def test_truncated_ies_rejected(raw):
    with pytest.raises(FrameError):
        InfoElements.decode(raw)


def test_registry_values():
    # Spot checks against RFC 5456 / IANA registry
    assert IaxSubclass.CALLTOKEN == 0x28 and IE.CALLTOKEN == 0x36
    assert IE.OSPTOKEN == 0x35  # RFC Errata 2871
    assert IaxSubclass.LAGRP == 0x0C and IaxSubclass.POKE == 0x1E
    assert MediaFormat.ULAW == 0x04


def test_ulaw_known_values():
    assert iax2.ulaw_encode([0]) == b"\xff"
    assert iax2.ulaw_decode(b"\x00") == [-32124]
    assert iax2.ulaw_decode(b"\x80") == [32124]
    assert iax2.ulaw_encode([32767, -32768]) == b"\x80\x00"  # clipped


def test_ulaw_roundtrip_all_codes():
    for u in range(256):
        lin = iax2.ulaw_decode(bytes([u]))[0]
        expect = 0xFF if u == 0x7F else u  # 0x7F is "negative zero"
        assert iax2.ulaw_encode([lin]) == bytes([expect]), u


def test_ulaw_error_is_small():
    for s in range(-32000, 32000, 37):
        back = iax2.ulaw_decode(iax2.ulaw_encode([s]))[0]
        assert abs(back - s) <= max(4, abs(s) // 16)


def test_md5_response_against_rfc1321_vector():
    # RFC 1321 test suite: MD5("abc") = 900150983cd24fb0d6963f7d28e17f72.
    assert iax2.md5_response("a", "bc") == "900150983cd24fb0d6963f7d28e17f72"
    assert iax2.md5_matches("a", "bc", "900150983CD24FB0D6963F7D28E17F72")
    assert not iax2.md5_matches("a", "bd", "900150983cd24fb0d6963f7d28e17f72")


def test_tone_detection():
    s = iax2.tone_samples(1000, 1600)
    assert abs(iax2.dominant_frequency(s) - 1000) <= 10
    assert iax2.tone_fraction(s, 1000) > 0.9
    assert iax2.tone_fraction(s, 1400) < 0.05


# ADPCM vectors from ASL3's own codec (reference/asl3/adpcm-vectors.py; the
# same values as crates/asterism-plugin-codec-adpcm/tests/asl3_vectors.rs).
ASL3_ADPCM_TONE_FRAME = bytes.fromhex(
    "0777de914319cc914309bc914319db924319db915219bd914219bc91432adb92"
    "4319db915219bd914219bc91432adb924319db915219bd914309bc914319db92"
    "4319db915219bd914219bc91432adb92"
)
ASL3_ADPCM_TONE_DECODED = [32, 512, 1520, 3712, 272, -5696, -8144, -5936,
                           128, 5840, 8048, 6032, 512, -6160, -8848, -6400]


def test_adpcm_matches_asl3_vectors():
    tone = [0, 5657, 8000, 5657, 0, -5657, -8000, -5657]
    assert iax2.ADPCM_STEPS[0] == 16 and iax2.ADPCM_STEPS[-1] == 1552
    assert iax2.AdpcmState().encode(tone[i % 8] for i in range(160)) == ASL3_ADPCM_TONE_FRAME
    assert iax2.AdpcmState().decode(ASL3_ADPCM_TONE_FRAME)[:16] == ASL3_ADPCM_TONE_DECODED


def test_adpcm_round_trip_keeps_a_tone():
    s = iax2.tone_samples(1000, 3200)
    back = iax2.AdpcmState().decode(iax2.AdpcmState().encode(s))
    assert abs(iax2.dominant_frequency(back[800:]) - 1000) <= 10
    assert iax2.tone_fraction(back[800:], 1000) > 0.9


# GSM vectors from ASL3's libgsm (reference/asl3/gsm-vectors.py; the same
# values as crates/asterism-plugin-codec-gsm/tests/asl3_vectors.rs). The two
# tone frames are also the first two ASL3 sent on an IAX2 call playing the
# tone (capture asl3-gsm-1998-1999, wire check in its .vectors.txt).
ASL3_GSM_TONE_FRAMES = bytes.fromhex(
    "d47ce3e9625033f0f8b468ea5a0880b355badbaa05427b593a9bec43f8333d88de"
    "d47ec3215ab0e20cd6329cdd90a117868797cde0a117858797cdf120ab0ea71785"
)
ASL3_GSM_TONE_DECODED_160 = [-784, 3896, 6320, 4872, 504, -4224, -6424, -4880,
                             -552, 4032, 6296, 4848, 512, -4152, -6400, -4824]
ASL3_GSM_RAND_FRAME = bytes.fromhex(
    "d5233045cf1dc9de67312443d9f00f84674a8de225fca18149d4115584689be94a")
ASL3_GSM_RAND_DECODED = [0, 0, 576, 576, 448, 1824, 1856, 1600, 624, 672, 856, 760,
                         696, 120, 1432, 1680]


def test_gsm_decoder_matches_asl3_vectors():
    pcm = iax2.GsmDecoder().decode(ASL3_GSM_TONE_FRAMES)
    assert len(pcm) == 320
    assert pcm[160:176] == ASL3_GSM_TONE_DECODED_160
    assert iax2.GsmDecoder().decode_frame(ASL3_GSM_RAND_FRAME)[:16] == ASL3_GSM_RAND_DECODED


def test_gsm_decoder_refuses_frames_without_the_signature():
    d = iax2.GsmDecoder()
    assert d.decode_frame(b"\x0f" + ASL3_GSM_RAND_FRAME[1:]) == []
    assert d.decode_frame(ASL3_GSM_RAND_FRAME[:32]) == []
    assert iax2.gsm_unpack(ASL3_GSM_RAND_FRAME)[0][0] == 0x14  # 0x5 << 2 | 0b00


def test_pcap_roundtrip(tmp_path):
    p = tmp_path / "x.pcap"
    w = PcapWriter(p)
    payload = FullFrame(1, 0, 0, 0, 0, FrameType.IAX, IaxSubclass.NEW).encode()
    w.write(("127.0.0.1", 40000), ("127.0.0.1", 4569), payload)
    w.close()
    [(t, src, dst, data)] = read_pcap(p)
    assert src == ("127.0.0.1", 40000) and dst == ("127.0.0.1", 4569) and data == payload
    raw = p.read_bytes()
    ip = raw[24 + 16 + 14 : 24 + 16 + 34]
    # IPv4 header checksum must verify to zero
    from asterism_conformance.trace import _checksum
    assert _checksum(ip) == 0
