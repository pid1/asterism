//! Known-answer vectors from ASL3's own GSM codec (the reference VM; its
//! codec_gsm links Debian's libgsm 1.0.22). Produced by
//! `reference/asl3/capture gsm`, which runs `reference/asl3/gsm-vectors.py`
//! in the VM (libgsm called directly, checked equal to ASL3's `file
//! convert`) and records its output in
//! `conformance/captures/asl3/asl3-gsm-1998-1999.vectors.txt`; the signals
//! below are generated exactly as that script generates them. ASL3 3.19.0 /
//! Asterisk 22.10.1+asl3-3.10.9 (arm64), 2026-12-18.

use asterism_core::codec::Codec;
use asterism_core::jitter::FRAME_SAMPLES;
use asterism_plugin_codec_gsm::{Decoder, Encoder, Gsm, FRAME_BYTES};

/// round(8000 sin(2 pi n / 8)): a 1 kHz sine at 8 kHz, peak 8000.
const TONE: [i16; 8] = [0, 5657, 8000, 5657, 0, -5657, -8000, -5657];

/// libgsm's first two frames for that tone (also the start of
/// `file convert`).
const ASL3_TONE_FRAMES: [&str; 2] = [
    "d47ce3e9625033f0f8b468ea5a0880b355badbaa05427b593a9bec43f8333d88de",
    "d47ec3215ab0e20cd6329cdd90a117868797cde0a117858797cdf120ab0ea71785",
];

/// libgsm's decoding of the tone's frames, samples 160 to 175.
const ASL3_TONE_DECODED: [i16; 16] = [
    -784, 3896, 6320, 4872, 504, -4224, -6424, -4880, -552, 4032, 6296, 4848, 512, -4152, -6400,
    -4824,
];

/// libgsm's decoding of the first random frame, first 16 samples.
const ASL3_RAND_DECODED: [i16; 16] = [
    0, 0, 576, 576, 448, 1824, 1856, 1600, 624, 672, 856, 760, 696, 120, 1432, 1680,
];

/// FNV-1a 64 of libgsm's outputs (`gsm-vectors.py`).
const FNV_TONE_ENC: u64 = 0x4d4a_0a99_f95a_c0d2; // 150 frames
const FNV_TONE_DEC: u64 = 0xa43d_a6c1_26aa_46d5; // 24000 samples, little-endian
const FNV_RICH_ENC: u64 = 0xc908_d9b7_4aa3_bc87; // 200 frames
const FNV_RICH_DEC: u64 = 0x1628_065c_549d_1152;
const FNV_LEVELS_ENC: u64 = 0x91be_4481_807d_e910; // 100 frames
const FNV_LEVELS_DEC: u64 = 0x4561_5e31_89bc_ae4c;
const FNV_RAND_DEC: u64 = 0x771e_c022_f1ae_eca4; // 1000 frames -> 160000 samples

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

fn s16(v: u32) -> i16 {
    v as u16 as i16
}

fn tone(n: usize) -> Vec<i16> {
    (0..n).map(|i| TONE[i % 8]).collect()
}

/// Silence, full-scale noise, a full-scale square wave, a triangle sweep,
/// low-level noise, then +32767, -32768 and 0 held.
fn rich() -> Vec<i16> {
    let mut rng = XorShift32(0x1234_5678);
    let mut out = vec![0i16; 2000];
    out.extend((0..8000).map(|_| s16(rng.next().unwrap() >> 16)));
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
    out.extend((0..4000).map(|_| s16(rng.next().unwrap() >> 16) >> 9));
    out.extend(std::iter::repeat(32767).take(2000));
    out.extend(std::iter::repeat(-32768).take(2000));
    out.extend(std::iter::repeat(0).take(2000));
    out
}

/// Noise plus a 1 kHz tone at 16 levels, 1000 samples each.
fn levels() -> Vec<i16> {
    let mut rng = XorShift32(0x00c0_ffee);
    let mut out = Vec::new();
    for k in 0..16 {
        for i in 0..1000 {
            let v = i32::from(s16(rng.next().unwrap() >> 16) >> 1) + i32::from(TONE[i % 8]) * 2;
            out.push((v.clamp(-32768, 32767) as i16) >> (15 - k));
        }
    }
    out
}

/// 1000 random frames, each with the signature nibble.
fn rand_frames() -> Vec<u8> {
    let mut rng = XorShift32(0x0bad_c0de);
    let mut out = Vec::new();
    for _ in 0..1000 {
        let mut f: Vec<u8> = (0..FRAME_BYTES)
            .map(|_| (rng.next().unwrap() >> 24) as u8)
            .collect();
        f[0] = 0xd0 | (f[0] & 0x0f);
        out.extend(f);
    }
    out
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn encode_all(pcm: &[i16]) -> Vec<u8> {
    let mut e = Encoder::new();
    pcm.chunks_exact(FRAME_SAMPLES)
        .flat_map(|f| e.encode(f.try_into().unwrap()))
        .collect()
}

fn decode_all(frames: &[u8]) -> Vec<i16> {
    let mut d = Decoder::new();
    let mut out = Vec::new();
    for f in frames.chunks_exact(FRAME_BYTES) {
        let mut pcm = [0i16; FRAME_SAMPLES];
        assert!(d.decode(f.try_into().unwrap(), &mut pcm));
        out.extend_from_slice(&pcm);
    }
    out
}

#[test]
fn encodes_the_first_tone_frames_as_asl3_does() {
    let enc = encode_all(&tone(2 * FRAME_SAMPLES));
    assert_eq!(enc[..33], hex(ASL3_TONE_FRAMES[0]));
    assert_eq!(enc[33..], hex(ASL3_TONE_FRAMES[1]));
}

#[test]
fn tone_both_ways_bit_exact_with_asl3() {
    let enc = encode_all(&tone(24000));
    assert_eq!(enc.len(), 150 * 33);
    assert_eq!(fnv1a64(enc.iter().copied()), FNV_TONE_ENC);
    let dec = decode_all(&enc);
    assert_eq!(dec[160..176], ASL3_TONE_DECODED);
    assert_eq!(fnv1a64(le(&dec)), FNV_TONE_DEC);
}

#[test]
fn rich_signal_both_ways_bit_exact_with_asl3() {
    let pcm = rich();
    assert_eq!(pcm.len(), 32000);
    let enc = encode_all(&pcm);
    assert_eq!(fnv1a64(enc.iter().copied()), FNV_RICH_ENC);
    assert_eq!(fnv1a64(le(&decode_all(&enc))), FNV_RICH_DEC);
}

#[test]
fn every_level_both_ways_bit_exact_with_asl3() {
    let pcm = levels();
    assert_eq!(pcm.len(), 16000);
    let enc = encode_all(&pcm);
    assert_eq!(fnv1a64(enc.iter().copied()), FNV_LEVELS_ENC);
    assert_eq!(fnv1a64(le(&decode_all(&enc))), FNV_LEVELS_DEC);
}

#[test]
fn random_frames_decode_bit_exact_with_asl3() {
    let frames = rand_frames();
    assert_eq!(
        frames[..33],
        hex("d5233045cf1dc9de67312443d9f00f84674a8de225fca18149d4115584689be94a")
    );
    let pcm = decode_all(&frames);
    assert_eq!(pcm[..16], ASL3_RAND_DECODED);
    assert_eq!(fnv1a64(le(&pcm)), FNV_RAND_DEC);
}

#[test]
fn sessions_frame_by_frame_match_the_long_run() {
    let pcm = tone(24000);
    let mut s = Gsm.session();
    let mut wire = Vec::new();
    for f in pcm.chunks_exact(FRAME_SAMPLES) {
        let mut out = [0u8; 33];
        assert_eq!(s.encode(f.try_into().unwrap(), &mut out), 33);
        wire.extend_from_slice(&out);
    }
    assert_eq!(fnv1a64(wire.iter().copied()), FNV_TONE_ENC);
    let mut back = Vec::new();
    for f in wire.chunks_exact(33) {
        let mut p = [0i16; FRAME_SAMPLES];
        assert_eq!(s.decode(f, &mut p), FRAME_SAMPLES);
        back.extend_from_slice(&p);
    }
    assert_eq!(fnv1a64(le(&back)), FNV_TONE_DEC);
}

#[test]
fn round_trip_keeps_the_tone() {
    // GSM is not waveform-exact, but a 1 kHz tone must come back as 1 kHz
    // at about its level once the encoder has settled.
    let pcm = tone(8000);
    let back = decode_all(&encode_all(&pcm));
    let tail = &back[FRAME_SAMPLES * 5..];
    let rms =
        |x: &[i16]| (x.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / x.len() as f64).sqrt();
    let level = rms(tail) / rms(&pcm);
    assert!((0.7..1.3).contains(&level), "level {level:.2}");
    // Energy at 1 kHz (Goertzel) against the total.
    let w = 2.0 * std::f64::consts::PI * 1000.0 / 8000.0;
    let (mut s1, mut s2) = (0f64, 0f64);
    for &x in tail {
        let s0 = f64::from(x) + 2.0 * w.cos() * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    let p = s1 * s1 + s2 * s2 - 2.0 * w.cos() * s1 * s2;
    let total: f64 = tail.iter().map(|&v| f64::from(v).powi(2)).sum();
    let frac = 2.0 * p / (tail.len() as f64 * total);
    assert!(frac > 0.9, "1 kHz share {frac:.3}");
}
