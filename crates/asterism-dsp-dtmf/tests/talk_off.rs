//! False detections ("talk-off"): none may come from speech-like or
//! codec-shaped audio that is not DTMF.
//!
//! The repository holds no recorded speech (and DTM-01's redistributable
//! speech corpus is #39), so the corpus here is:
//!
//! - the ASL3 capture vectors (`conformance/captures/asl3/asl3-gsm-1998-1999.vectors.txt`
//!   and `asl3-adpcm-1998-1999.vectors.txt`): the test signals regenerated
//!   exactly as `reference/asl3/*-vectors.py` makes them, then decoded with
//!   this repository's codecs, and the decoded audio checked bit for bit
//!   against the FNV-1a hashes ASL3 recorded. 1000 random GSM frames make
//!   20 s of vocoder output (random LPC filters over random excitation:
//!   formant-like resonances that move every 20 ms);
//! - the two-tone signal from the link captures (440 + 1330 Hz: 1330 Hz is
//!   within 0.5 % of the 1336 Hz column), raw and through both codecs;
//! - synthetic voiced speech: a glottal-like harmonic series (every
//!   harmonic to 4 kHz) with gliding pitch through three gliding formants,
//!   syllabic amplitude and noisy consonants, raw and through GSM;
//! - harmonic-rich glides: sawtooth and pulse sweeps whose harmonics cross
//!   every DTMF frequency, many at once.
//!
//! Every block that matched (a frame [`FrameReport::tone`] would mute) is
//! counted and printed (`cargo test -- --nocapture`); the test requires no
//! digit at all, and fewer than 1 in 200 frames flagged.
//!
//! [`FrameReport::tone`]: asterism_dsp_dtmf::FrameReport::tone

mod common;

use std::f64::consts::PI;

use asterism_core::jitter::FRAME_SAMPLES;
use asterism_plugin_codec_adpcm as adpcm;
use asterism_plugin_codec_gsm::{Decoder as GsmDecoder, Encoder as GsmEncoder, FRAME_BYTES};
use common::{ms, run, Rng, Sig, SR};

fn fnv1a64(samples: &[i16]) -> u64 {
    samples
        .iter()
        .flat_map(|s| s.to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
        })
}

/// Runs `pcm` through the decoder and checks it found nothing.
fn assert_quiet(name: &str, pcm: &[i16]) {
    let r = run(pcm);
    let flagged = r.tone.iter().filter(|&&t| t).count();
    println!(
        "{name}: {:.1} s, {flagged} of {} frames flagged, digits {:?}",
        pcm.len() as f64 / SR,
        r.tone.len(),
        r.digits()
    );
    assert_eq!(r.digits(), "", "{name}: false digits");
    assert!(
        flagged * 200 < r.tone.len(),
        "{name}: {flagged} frames flagged"
    );
}

// --- The ASL3 vector signals (as reference/asl3/*-vectors.py make them) ---

fn s16(v: u32) -> i16 {
    v as u16 as i16
}

const TONE: [i16; 8] = [0, 5657, 8000, 5657, 0, -5657, -8000, -5657];

fn tone1k(n: usize) -> Vec<i16> {
    (0..n).map(|i| TONE[i % 8]).collect()
}

/// Silence, full-scale noise, a full-scale square wave, a triangle sweep,
/// low-level noise, then +32767, -32768 and 0 held.
fn rich() -> Vec<i16> {
    let mut rng = Rng(0x1234_5678);
    let mut out = vec![0i16; 2000];
    out.extend((0..8000).map(|_| s16(rng.next() >> 16)));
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
    out.extend((0..4000).map(|_| s16(rng.next() >> 16) >> 9));
    out.extend(std::iter::repeat(32767).take(2000));
    out.extend(std::iter::repeat(-32768).take(2000));
    out.extend(std::iter::repeat(0).take(2000));
    out
}

/// Noise plus a 1 kHz tone at 16 levels.
fn levels() -> Vec<i16> {
    let mut rng = Rng(0x00c0_ffee);
    let mut out = Vec::new();
    for k in 0..16 {
        for i in 0..1000 {
            let v = i32::from(s16(rng.next() >> 16) >> 1) + i32::from(TONE[i % 8]) * 2;
            out.push((v.clamp(-32768, 32767) as i16) >> (15 - k));
        }
    }
    out
}

fn gsm_rand_frames() -> Vec<u8> {
    let mut rng = Rng(0x0bad_c0de);
    let mut out = Vec::new();
    for _ in 0..1000 {
        let mut f: Vec<u8> = (0..FRAME_BYTES).map(|_| (rng.next() >> 24) as u8).collect();
        f[0] = 0xd0 | (f[0] & 0x0f);
        out.extend(f);
    }
    out
}

fn adpcm_rand_bytes() -> Vec<u8> {
    let mut rng = Rng(0x0bad_c0de);
    (0..16000).map(|_| (rng.next() >> 24) as u8).collect()
}

fn gsm_decode(frames: &[u8]) -> Vec<i16> {
    let mut d = GsmDecoder::new();
    let mut out = Vec::new();
    for f in frames.chunks_exact(FRAME_BYTES) {
        let mut pcm = [0i16; FRAME_SAMPLES];
        assert!(d.decode(f.try_into().unwrap(), &mut pcm));
        out.extend_from_slice(&pcm);
    }
    out
}

fn gsm_round_trip(pcm: &[i16]) -> Vec<i16> {
    let mut e = GsmEncoder::new();
    let frames: Vec<u8> = pcm
        .chunks_exact(FRAME_SAMPLES)
        .flat_map(|f| e.encode(f.try_into().unwrap()))
        .collect();
    gsm_decode(&frames)
}

fn adpcm_decode(codes: &[u8]) -> Vec<i16> {
    let mut out = vec![0i16; codes.len() * 2];
    adpcm::decode(&mut adpcm::State::new(), codes, &mut out);
    out
}

fn adpcm_round_trip(pcm: &[i16]) -> Vec<i16> {
    let mut codes = vec![0u8; pcm.len() / 2];
    adpcm::encode(&mut adpcm::State::new(), pcm, &mut codes);
    adpcm_decode(&codes)
}

#[test]
fn asl3_gsm_vectors() {
    let rand = gsm_decode(&gsm_rand_frames());
    assert_eq!(
        fnv1a64(&rand),
        0x771e_c022_f1ae_eca4,
        "rand-dec differs from ASL3"
    );
    assert_quiet("gsm rand-dec (1000 random frames)", &rand);

    let rich = gsm_round_trip(&rich());
    assert_eq!(
        fnv1a64(&rich),
        0x1628_065c_549d_1152,
        "rich-dec differs from ASL3"
    );
    assert_quiet("gsm rich-dec", &rich);

    let levels = gsm_round_trip(&levels());
    assert_eq!(
        fnv1a64(&levels),
        0x4561_5e31_89bc_ae4c,
        "levels-dec differs from ASL3"
    );
    assert_quiet("gsm levels-dec", &levels);

    let tone = gsm_round_trip(&tone1k(24000));
    assert_eq!(
        fnv1a64(&tone),
        0xa43d_a6c1_26aa_46d5,
        "tone1k-dec differs from ASL3"
    );
    assert_quiet("gsm tone1k-dec", &tone);
}

#[test]
fn asl3_adpcm_vectors() {
    let rand = adpcm_decode(&adpcm_rand_bytes());
    assert_eq!(
        fnv1a64(&rand),
        0xbc3e_b93e_b1c6_cb6e,
        "rand-dec differs from ASL3"
    );
    assert_quiet("adpcm rand-dec", &rand);

    let tone = adpcm_round_trip(&tone1k(24000));
    assert_eq!(
        fnv1a64(&tone),
        0x2ee5_24c5_5820_1c6f,
        "tone1k-dec differs from ASL3"
    );
    assert_quiet("adpcm tone1k-dec", &tone);

    assert_quiet("rich (raw)", &rich());
    assert_quiet("adpcm rich round trip", &adpcm_round_trip(&rich()));
    assert_quiet("levels (raw)", &levels());
}

#[test]
fn two_tone_from_the_link_captures() {
    // asl3ref-twotone: 440 + 1330 Hz, peak 5000 each, 3 s.
    let pcm = Sig::default()
        .pair(440.0, -16.3, 1330.0, -16.3, 24000)
        .pcm();
    assert_quiet("twotone (raw)", &pcm);
    assert_quiet("twotone gsm", &gsm_round_trip(&pcm));
    assert_quiet("twotone adpcm", &adpcm_round_trip(&pcm));
}

// --- Synthetic speech ---

/// Gain of a resonance at `f` (centre `fc`, bandwidth `bw`), 1 at `fc`.
fn resonance(f: f64, fc: f64, bw: f64) -> f64 {
    let x = (fc * fc - f * f).powi(2) + (f * bw).powi(2);
    (fc * bw) / x.sqrt()
}

/// A random value in `[lo, hi)`.
fn between(rng: &mut Rng, lo: f64, hi: f64) -> f64 {
    lo + (hi - lo) * (rng.uniform() + 1.0) / 2.0
}

/// `secs` of voiced, speech-like sound: syllables of 120 to 400 ms, each
/// with a pitch glide (male to child voices, 70 to 400 Hz), three formant
/// glides across the vowel space, a rise-and-fall envelope and sometimes a
/// noisy consonant; then the whole at `db` dBFS peak.
fn speech(secs: f64, seed: u32, db: f64) -> Vec<i16> {
    let mut rng = Rng(seed);
    let total = (secs * SR) as usize;
    let mut out: Vec<f64> = Vec::with_capacity(total);
    let mut phase = 0.0f64;
    while out.len() < total {
        let len = (between(&mut rng, 0.12, 0.4) * SR) as usize;
        let base = between(&mut rng, 70.0, 300.0);
        let (p0, p1) = (base, base * between(&mut rng, 0.7, 1.4));
        let f1 = (
            between(&mut rng, 250.0, 850.0),
            between(&mut rng, 250.0, 850.0),
        );
        let f2 = (
            between(&mut rng, 800.0, 2400.0),
            between(&mut rng, 800.0, 2400.0),
        );
        let f3 = (
            between(&mut rng, 2300.0, 3300.0),
            between(&mut rng, 2300.0, 3300.0),
        );
        let tilt = between(&mut rng, 1.0, 2.0); // harmonic k at k^-tilt
        let consonant = rng.next() % 3 == 0;
        for i in 0..len {
            let u = i as f64 / len as f64;
            let lerp = |(a, b): (f64, f64)| a + (b - a) * u;
            let pitch = lerp((p0, p1));
            phase += 2.0 * PI * pitch / SR;
            let (fa, fb, fc) = (lerp(f1), lerp(f2), lerp(f3));
            let mut v = 0.0;
            let mut k = 1.0;
            while k * pitch < 3900.0 {
                let f = k * pitch;
                let g = k.powf(-tilt)
                    * (resonance(f, fa, 90.0)
                        + resonance(f, fb, 120.0)
                        + 0.5 * resonance(f, fc, 180.0));
                v += g * (k * phase).sin();
                k += 1.0;
            }
            let env = (PI * u).sin();
            let mut s = v * env;
            if consonant && u < 0.25 {
                s += 0.6 * rng.uniform();
            }
            out.push(s);
        }
        // Pauses between words now and then.
        if rng.next() % 4 == 0 {
            let gap = (between(&mut rng, 0.05, 0.3) * SR) as usize;
            out.extend(std::iter::repeat(0.0).take(gap));
        }
    }
    out.truncate(total);
    let peak = out.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    let a = common::amp(db) / peak;
    Sig(out.into_iter().map(|v| v * a).collect()).pcm()
}

#[test]
fn synthetic_speech() {
    for (seed, db) in [(1, -1.0), (2, -6.0), (3, -12.0), (4, -20.0), (5, -30.0)] {
        let pcm = speech(30.0, seed, db);
        assert_quiet(&format!("speech seed {seed} at {db} dBFS peak"), &pcm);
    }
}

#[test]
fn synthetic_speech_through_gsm() {
    for seed in [11, 12] {
        let pcm = speech(30.0, seed, -6.0);
        assert_quiet(&format!("speech seed {seed}, gsm"), &gsm_round_trip(&pcm));
    }
}

/// A sweep from `f0` to `f1` Hz over `secs`, with harmonics `k^-tilt` up
/// to 4 kHz (tilt 1: a sawtooth; 0: a pulse train).
fn harmonic_glide(f0: f64, f1: f64, secs: f64, tilt: f64) -> Vec<i16> {
    let n = (secs * SR) as usize;
    let mut phase = 0.0f64;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        // Exponential sweep.
        let f = f0 * (f1 / f0).powf(i as f64 / n as f64);
        phase += 2.0 * PI * f / SR;
        let mut v = 0.0;
        let mut k = 1.0;
        while k * f < 3900.0 {
            v += k.powf(-tilt) * (k * phase).sin();
            k += 1.0;
        }
        out.push(v);
    }
    let peak = out.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    Sig(out
        .into_iter()
        .map(|v| v * common::amp(-6.0) / peak)
        .collect())
    .pcm()
}

#[test]
fn harmonic_rich_glides() {
    for (f0, f1, secs) in [
        (60.0, 1000.0, 20.0),
        (1000.0, 60.0, 20.0),
        (90.0, 400.0, 40.0),
    ] {
        for tilt in [0.0, 1.0, 2.0] {
            assert_quiet(
                &format!("glide {f0}->{f1} Hz over {secs} s, tilt {tilt}"),
                &harmonic_glide(f0, f1, secs, tilt),
            );
        }
    }
}

#[test]
fn digits_survive_both_codecs() {
    // Not talk-off, but the other half of the same question: DTMF that came
    // over a link (and is played to a radio port's own receive path in a
    // loopback test) must still decode after GSM or ADPCM.
    let mut s = Sig::default().silence(ms(100));
    for d in common::ALL_DIGITS {
        s = s.digit(d, -10.0, ms(80)).silence(ms(80));
    }
    let pcm = s.pcm();
    let want: String = common::ALL_DIGITS.iter().collect();
    assert_eq!(run(&pcm).digits(), want);
    assert_eq!(run(&adpcm_round_trip(&pcm)).digits(), want, "adpcm");
    assert_eq!(run(&gsm_round_trip(&pcm)).digits(), want, "gsm");
}
