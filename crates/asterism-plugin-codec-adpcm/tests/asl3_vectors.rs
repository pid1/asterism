//! Known-answer vectors from ASL3's own ADPCM codec (the reference VM, used
//! as a black box; see the crate docs). Produced by
//! `reference/asl3/capture adpcm`, which runs `reference/asl3/adpcm-vectors.py`
//! in the VM and records its output in
//! `conformance/captures/asl3/asl3-adpcm-1998-1999.vectors.txt`; the signals
//! below are generated exactly as that script generates them. ASL3 3.19.0 /
//! Asterisk 22.10.1+asl3-3.10.9 (arm64), 2026-12-17.

use asterism_core::codec::Codec;
use asterism_core::jitter::FRAME_SAMPLES;
use asterism_plugin_codec_adpcm::{decode, encode, Adpcm, State};

/// round(8000 sin(2 pi n / 8)): a 1 kHz sine at 8 kHz, peak 8000.
const TONE: [i16; 8] = [0, 5657, 8000, 5657, 0, -5657, -8000, -5657];

/// The first ADPCM payload ASL3 sent for that tone in a call (capture
/// `asl3-adpcm-1998-1999`, playback on an IAX2 channel limited to ADPCM;
/// also the first 80 bytes of `file convert` of the tone).
const ASL3_TONE_FRAME: &str = "0777de914319cc914309bc914319db924319db915219bd914219bc91432adb92\
4319db915219bd914219bc91432adb924319db915219bd914309bc914319db92\
4319db915219bd914219bc91432adb92";

/// ASL3's decoding of that frame, first 16 samples.
const ASL3_TONE_DECODED: [i16; 16] = [
    32, 512, 1520, 3712, 272, -5696, -8144, -5936, 128, 5840, 8048, 6032, 512, -6160, -8848, -6400,
];

/// ASL3's decoding of the first 32 random bytes (below), 64 samples: the
/// clamp at ±2047 (±32752 out) shows here.
const ASL3_RAND_DECODED: [i16; 64] = [
    -288, 112, 384, 736, 1040, 1072, 1408, 1888, 1280, 48, 576, -1184, -3296, -4128, -6976, -11904,
    -3136, 14784, 32720, 32752, 32752, 32752, 32752, 32752, 4560, -4752, -32752, -29648, -26832,
    -32752, -32752, -7360, 32752, 32752, 32752, 17232, 14416, -13776, -32752, -17232, -3120, 25072,
    -21488, -32752, -32752, -24304, -26864, -19888, -816, -8496, -32752, -4816, 4496, 12944, 32752,
    32752, 29648, 32752, 32752, 29648, 21200, 3264, -27040, -32752,
];

/// FNV-1a 64 of ASL3's outputs (`adpcm-vectors.py`).
const FNV_TONE_ENC: u64 = 0x11f8_9481_7672_327e; // 12000 bytes
const FNV_TONE_DEC: u64 = 0x2ee5_24c5_5820_1c6f; // 24000 samples, little-endian
const FNV_RICH_ENC: u64 = 0x28af_68ab_5cdb_924a; // 16000 bytes
const FNV_RAND_DEC: u64 = 0xbc3e_b93e_b1c6_cb6e; // 32000 samples, little-endian

fn fnv1a64(data: impl IntoIterator<Item = u8>) -> u64 {
    data.into_iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

fn le(samples: &[i16]) -> impl Iterator<Item = u8> + '_ {
    samples.iter().flat_map(|s| s.to_le_bytes())
}

struct XorShift32(u32);

impl Iterator for XorShift32 {
    type Item = u32;
    fn next(&mut self) -> Option<u32> {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        Some(self.0)
    }
}

fn tone(n: usize) -> Vec<i16> {
    (0..n).map(|i| TONE[i % 8]).collect()
}

/// Silence, full-scale noise, a full-scale square wave, a triangle sweep,
/// low-level noise, then +32767, -32768 and 0 held.
fn rich() -> Vec<i16> {
    let mut rng = XorShift32(0x1234_5678);
    let mut out = vec![0i16; 2000];
    out.extend((0..8000).map(|_| (rng.next().unwrap() >> 16) as u16 as i16));
    out.extend((0..4000).map(|i| if (i / 20) % 2 == 1 { 32767 } else { -32768 }));
    let mut phase: u16 = 0;
    for i in 0..8000u32 {
        phase = phase.wrapping_add((50 + i / 4) as u16);
        let tri = if phase < 0x8000 {
            phase
        } else {
            0xffff - phase
        };
        out.push(tri as i16 - 16384);
    }
    out.extend((0..4000).map(|_| ((rng.next().unwrap() >> 16) as u16 as i16) >> 9));
    out.extend(std::iter::repeat(32767).take(2000));
    out.extend(std::iter::repeat(-32768).take(2000));
    out.extend(std::iter::repeat(0).take(2000));
    out
}

fn rand_bytes() -> Vec<u8> {
    XorShift32(0x0bad_c0de)
        .take(16000)
        .map(|v| (v >> 24) as u8)
        .collect()
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn encode_all(pcm: &[i16]) -> Vec<u8> {
    let mut out = vec![0u8; pcm.len() / 2];
    let n = encode(&mut State::new(), pcm, &mut out);
    assert_eq!(n, out.len());
    out
}

fn decode_all(codes: &[u8]) -> Vec<i16> {
    let mut out = vec![0i16; codes.len() * 2];
    let n = decode(&mut State::new(), codes, &mut out);
    assert_eq!(n, out.len());
    out
}

#[test]
fn encodes_the_tone_frame_asl3_sent() {
    let frame = hex(ASL3_TONE_FRAME);
    assert_eq!(frame.len(), 80);
    assert_eq!(encode_all(&tone(FRAME_SAMPLES)), frame);
}

#[test]
fn decodes_the_tone_frame_as_asl3_does() {
    let pcm = decode_all(&hex(ASL3_TONE_FRAME));
    assert_eq!(pcm[..16], ASL3_TONE_DECODED);
}

#[test]
fn tone_both_ways_bit_exact_with_asl3() {
    let enc = encode_all(&tone(24000));
    assert_eq!(fnv1a64(enc.iter().copied()), FNV_TONE_ENC);
    let dec = decode_all(&enc);
    assert_eq!(fnv1a64(le(&dec)), FNV_TONE_DEC);
}

#[test]
fn rich_signal_encodes_bit_exact_with_asl3() {
    let pcm = rich();
    assert_eq!(pcm.len(), 32000);
    assert_eq!(fnv1a64(encode_all(&pcm)), FNV_RICH_ENC);
}

#[test]
fn random_codes_decode_bit_exact_with_asl3() {
    let codes = rand_bytes();
    assert_eq!(
        codes[..32],
        hex("c5233045cf1dc9de67312443d9f00f84674a8de225fca18149d4115584689be9")
    );
    let pcm = decode_all(&codes);
    assert_eq!(pcm[..64], ASL3_RAND_DECODED);
    assert_eq!(fnv1a64(le(&pcm)), FNV_RAND_DEC);
}

#[test]
fn frame_by_frame_sessions_carry_state() {
    // The node codes 20 ms at a time; the result must equal one long run.
    let pcm = tone(24000);
    let mut s = Adpcm.session();
    let mut wire = Vec::new();
    for f in pcm.chunks_exact(FRAME_SAMPLES) {
        let mut out = [0u8; 80];
        assert_eq!(s.encode(f.try_into().unwrap(), &mut out), 80);
        wire.extend_from_slice(&out);
    }
    assert_eq!(fnv1a64(wire.iter().copied()), FNV_TONE_ENC);
    let mut back = Vec::new();
    for f in wire.chunks_exact(80) {
        let mut p = [0i16; FRAME_SAMPLES];
        assert_eq!(s.decode(f, &mut p), FRAME_SAMPLES);
        back.extend_from_slice(&p);
    }
    assert_eq!(fnv1a64(le(&back)), FNV_TONE_DEC);
}

#[test]
fn round_trip_keeps_the_tone() {
    // Encode then decode a 1 kHz tone: after the first frame (adaptation)
    // the error stays at ADPCM's quantisation level, with no drift.
    let pcm = tone(8000);
    let back = decode_all(&encode_all(&pcm));
    let (mut sig, mut err) = (0f64, 0f64);
    for (a, b) in pcm.iter().zip(&back).skip(FRAME_SAMPLES) {
        sig += f64::from(*a).powi(2);
        err += (f64::from(*a) - f64::from(*b)).powi(2);
    }
    let snr = 10.0 * (sig / err).log10();
    assert!(snr > 20.0, "round-trip SNR {snr:.1} dB");
    let tail = &back[back.len() - 800..];
    let mean = tail.iter().map(|&v| i64::from(v)).sum::<i64>() / tail.len() as i64;
    // ASL3's own round trip of this tone sits at about -107 (the `>> 4` on
    // input floors); a decoder with the wrong rounding drifts by thousands.
    assert!(mean.abs() < 200, "DC drift {mean}");
}
