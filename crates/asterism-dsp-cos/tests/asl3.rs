//! The detector on audio from ASL3's own codec path.
//!
//! The repository holds no recorded speech (the project ships no voice
//! audio). What it holds from ASL3 is the ADPCM known-answer set in
//! `conformance/captures/asl3/asl3-adpcm-1998-1999.vectors.txt`: ASL3's
//! encoding and decoding of a 3 s 1 kHz tone, as FNV-1a hashes. The ADPCM
//! plugin reproduces both bit for bit, so the first test rebuilds ASL3's
//! decoded tone exactly (checked against the hashes) and feeds it through
//! the detector. The others pass the synthetic speech and receiver noise
//! through the same ASL3-exact codec, as a link would carry them, to show
//! the codec's quantisation noise does not change the decisions.

mod common;

use asterism_dsp_cos::{Config, Cos, FRAME_SAMPLES};
use asterism_plugin_codec_adpcm::{decode, encode, State};
use common::*;

const VECTORS: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../conformance/captures/asl3/asl3-adpcm-1998-1999.vectors.txt"
));

/// round(8000 sin(2 pi n / 8)): the 1 kHz tone ASL3 encoded.
const TONE: [i16; 8] = [0, 5657, 8000, 5657, 0, -5657, -8000, -5657];

fn fnv1a64(data: impl IntoIterator<Item = u8>) -> u64 {
    data.into_iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// The `fnv1a64=0x…` value on the line starting with `name`.
fn vector(name: &str) -> u64 {
    let line = VECTORS
        .lines()
        .find(|l| l.starts_with(name))
        .unwrap_or_else(|| panic!("{name} not in the vectors file"));
    let hex = line.split("fnv1a64=0x").nth(1).unwrap().trim();
    u64::from_str_radix(hex, 16).unwrap()
}

/// Through the ADPCM codec and back, as one call would carry it.
fn via_adpcm(pcm: &[i16]) -> Vec<i16> {
    let mut wire = vec![0u8; pcm.len() / 2];
    encode(&mut State::new(), pcm, &mut wire);
    let mut back = vec![0i16; pcm.len()];
    decode(&mut State::new(), &wire, &mut back);
    back
}

/// ASL3's decoding of its own encoding of the 3 s tone.
fn asl3_tone() -> Vec<i16> {
    let pcm: Vec<i16> = (0..24000).map(|i| TONE[i % 8]).collect();
    let mut wire = vec![0u8; 12000];
    encode(&mut State::new(), &pcm, &mut wire);
    assert_eq!(fnv1a64(wire.iter().copied()), vector("tone1k-enc"));
    let mut back = vec![0i16; 24000];
    decode(&mut State::new(), &wire, &mut back);
    let bytes = back.iter().flat_map(|s| s.to_le_bytes());
    assert_eq!(fnv1a64(bytes), vector("tone1k-dec"));
    back
}

/// Frames of `pcm` made unique by ±1 LSB (the harness maps frames back by
/// content, and ASL3's tone repeats exactly).
fn dither(pcm: &[i16], seed: u32) -> Vec<i16> {
    let mut rng = Rng::new(seed);
    pcm.iter()
        .map(|&s| s.saturating_add((rng.next_u32() % 3) as i16 - 1))
        .collect()
}

fn idle(ms_: usize, seed: u32) -> Vec<i16> {
    to_pcm(&white(-70.0, ms(ms_), seed), seed)
}

#[test]
fn asl3_decoded_tone_opens_holds_and_closes() {
    let tone = asl3_tone();
    let pcm = [idle(1000, 1), dither(&tone, 2), idle(2000, 3)].concat();
    let mut cos: Cos = Cos::default();
    let t = run(&mut cos, &pcm, none);
    // Tone in frames 50..200.
    assert_eq!(t.opened(), vec![50 + 14]);
    assert_eq!(t.closed(), vec![199 + 25]);
    let released = t.released();
    assert_eq!(released[..160], (40..200).collect::<Vec<_>>()[..]);
}

#[test]
fn speech_through_the_asl3_codec_opens_once() {
    for (level, seed) in [(-20.0, 11), (-30.0, 12)] {
        let x = cat(&[
            silence(ms(1000)),
            speech(level, ms(5000), seed),
            silence(ms(2000)),
        ]);
        let floor = white(-65.0, x.len(), seed);
        let x: Vec<f64> = x.iter().zip(&floor).map(|(a, b)| a + b).collect();
        let pcm = dither(&via_adpcm(&to_pcm(&x, seed)), seed);
        let mut cos: Cos = Cos::default();
        let t = run(&mut cos, &pcm, none);
        assert_eq!(t.opened().len(), 1, "{level} dBFS: {:?}", t.events);
        assert_eq!(t.closed().len(), 1, "{level} dBFS: {:?}", t.events);
        assert!(t.rejected().is_empty());
        assert!(t.opened()[0] < 50 + 35);
        assert!(t.released()[0] >= 40);
    }
}

#[test]
fn receiver_noise_through_the_asl3_codec_never_opens() {
    let mut parts = vec![silence(ms(1000))];
    for (k, len) in [100, 200, 300, 2000, 10_000].into_iter().enumerate() {
        parts.push(band_noise(300.0, 3000.0, -12.0, ms(len), 20 + k as u32));
        parts.push(silence(ms(1000)));
    }
    let x = cat(&parts);
    let pcm = dither(&via_adpcm(&to_pcm(&x, 21)), 21);
    let mut cos: Cos = Cos::default();
    let t = run(&mut cos, &pcm, none);
    assert!(t.events.is_empty(), "{:?}", t.events);
}

#[test]
fn a_kerchunk_through_the_asl3_codec_is_rejected() {
    let x = cat(&[
        silence(ms(1000)),
        speech(-20.0, ms(200), 31),
        silence(ms(1500)),
    ]);
    let pcm = dither(&via_adpcm(&to_pcm(&x, 31)), 31);
    let mut cos = Cos::<48>::new(Config::default()).unwrap();
    let t = run(&mut cos, &pcm, none);
    assert!(t.opened().is_empty(), "{:?}", t.events);
    assert!(t.released().is_empty());
    assert_eq!(pcm.len() % FRAME_SAMPLES, 0);
}
