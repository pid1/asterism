//! Encoder and decoder end to end, on the host.
//!
//! Signals are generated here (tones, noise, hum, synthetic speech) or
//! taken from ASL3's own ADPCM codec: the known-answer vectors in
//! `conformance/captures/asl3/asl3-adpcm-1998-1999.vectors.txt`,
//! regenerated exactly as `crates/asterism-plugin-codec-adpcm/tests/
//! asl3_vectors.rs` does and checked against ASL3's FNV-1a hashes before
//! use, so the audio is what ASL3 itself produced.

use std::f64::consts::PI;

use asterism_core::jitter::{Pcm, FRAME_SAMPLES};
use asterism_dsp_ctcss::{
    Decoder, DecoderConfig, Encoder, EncoderConfig, Tone, MAX_WINDOW_MS, TONES_TENTHS,
};
use asterism_plugin_codec_adpcm::{decode, encode, State};

const RATE: f64 = 8000.0;
const FRAME_MS: usize = 20;

// ---------------------------------------------------------------- helpers

fn frames(signal: &[i16]) -> impl Iterator<Item = Pcm> + '_ {
    signal
        .chunks_exact(FRAME_SAMPLES)
        .map(|c| c.try_into().unwrap())
}

/// Runs the encoder over `voice` with `keyed(frame index)`.
fn encode_with(config: EncoderConfig, voice: &[i16], keyed: impl Fn(usize) -> bool) -> Vec<i16> {
    let mut enc = Encoder::new(config);
    let mut out = Vec::with_capacity(voice.len());
    for (i, f) in frames(voice).enumerate() {
        let mut o = [0i16; FRAME_SAMPLES];
        enc.process(keyed(i), &f, &mut o);
        out.extend_from_slice(&o);
    }
    out
}

/// The tone alone, keyed throughout, for `ms` milliseconds.
fn tone_only(tone: Tone, ms: usize) -> Vec<i16> {
    encode_with(EncoderConfig::new(tone), &silence(ms), |_| true)
}

/// The decoder's `present` after each frame.
fn decode_frames(config: DecoderConfig, signal: &[i16]) -> Vec<bool> {
    let mut dec = Decoder::new(config);
    frames(signal).map(|f| dec.process(&f).present).collect()
}

fn silence(ms: usize) -> Vec<i16> {
    vec![0; ms * 8]
}

fn sine(freq: f64, peak: f64, ms: usize) -> Vec<i16> {
    (0..ms * 8)
        .map(|n| (peak * (2.0 * PI * freq * n as f64 / RATE).sin()).round() as i16)
        .collect()
}

fn mix(a: &[i16], b: &[i16]) -> Vec<i16> {
    a.iter()
        .zip(b)
        .map(|(&x, &y)| (i32::from(x) + i32::from(y)).clamp(-32768, 32767) as i16)
        .collect()
}

struct XorShift32(u32);

impl XorShift32 {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }
    /// Uniform in [-1, 1).
    fn uniform(&mut self) -> f64 {
        f64::from(self.next()) / 2_147_483_648.0 - 1.0
    }
    /// Approximately Gaussian, unit variance.
    fn gauss(&mut self) -> f64 {
        (0..12).map(|_| (self.uniform() + 1.0) / 2.0).sum::<f64>() - 6.0
    }
}

/// White Gaussian noise of the given RMS.
fn noise(rms: f64, ms: usize, seed: u32) -> Vec<i16> {
    let mut rng = XorShift32(seed);
    (0..ms * 8)
        .map(|_| (rms * rng.gauss()).round().clamp(-32768.0, 32767.0) as i16)
        .collect()
}

/// A crude talker: syllables of voiced sound (a glottal pulse train with
/// harmonics to 3.4 kHz through two formant resonators) and some unvoiced
/// noise, pauses between syllables, peak near −3 dBFS. The pitch moves as
/// in speech: each syllable rises then falls (or falls then rises) by 8 to
/// 25 % around `f0` Hz, drifting down through the syllable, with 1 %
/// cycle-to-cycle jitter. Synthetic: the repository holds no recorded
/// speech (and must not hold AllStar sound files).
fn speech(f0: f64, ms: usize, seed: u32) -> Vec<i16> {
    let mut rng = XorShift32(seed);
    let n = ms * 8;
    let mut out = vec![0f64; n];
    let mut i = 0;
    let mut phase = 0f64;
    while i < n {
        let syl = (960.0 + 1600.0 * (rng.uniform() + 1.0) / 2.0) as usize; // 120..320 ms
        let gap = (240.0 + 720.0 * (rng.uniform() + 1.0) / 2.0) as usize; // 30..120 ms
        let voiced = rng.uniform() > -0.6;
        let f1 = 450.0 + 300.0 * rng.uniform();
        let f2 = 1500.0 + 600.0 * rng.uniform();
        let accent = (0.165 + 0.085 * rng.uniform()) * rng.uniform().signum();
        let (mut y1, mut y2, mut z1, mut z2) = (0f64, 0f64, 0f64, 0f64);
        let res = |f: f64, bw: f64| {
            let r = (-PI * bw / RATE).exp();
            (2.0 * r * (2.0 * PI * f / RATE).cos(), -r * r)
        };
        let (a1, a2) = res(f1, 90.0);
        let (b1, b2) = res(f2, 120.0);
        let mut jitter = 1.0;
        for k in 0..syl.min(n - i) {
            let u = k as f64 / syl as f64;
            let env = (PI * u).sin().powf(0.5);
            let excitation = if voiced {
                let f = f0 * (1.0 + accent * (PI * u).sin() - 0.08 * u) * jitter;
                let before = phase;
                phase += 2.0 * PI * f / RATE;
                if (phase / (2.0 * PI)).floor() > (before / (2.0 * PI)).floor() {
                    jitter = 1.0 + 0.01 * rng.uniform(); // new glottal cycle
                }
                let harmonics = (3400.0 / f) as usize;
                (1..=harmonics)
                    .map(|h| (h as f64 * phase).sin() / h as f64)
                    .sum::<f64>()
            } else {
                rng.gauss() * 0.5
            };
            let y = excitation + a1 * y1 + a2 * y2;
            y2 = y1;
            y1 = y;
            let z = y + b1 * z1 + b2 * z2;
            z2 = z1;
            z1 = z;
            out[i + k] = env * (0.6 * y * 0.02 + 0.4 * z * 0.01);
        }
        i += syl + gap;
    }
    let peak = out.iter().fold(0f64, |m, v| m.max(v.abs()));
    out.iter()
        .map(|v| (v / peak * 23_000.0).round() as i16)
        .collect()
}

/// Speech as another station's radio puts it on the air: through a
/// 4th-order Butterworth high-pass at 300 Hz (24 dB per octave), the kind
/// of sub-audible filter a transmitter with tone squelch uses so receivers'
/// decoders do not false on voice. That is the receive audio a decoder
/// sees. (Unfiltered speech whose pitch holds steady on a tone frequency
/// for a quarter second is, to any decoder, that tone.)
fn on_air(x: &[i16]) -> Vec<i16> {
    let k = (PI * 300.0 / RATE).tan();
    let mut v: Vec<f64> = x.iter().map(|&s| f64::from(s)).collect();
    for q in [0.541_196_100_146_197, 1.306_562_964_876_376_6] {
        let norm = 1.0 / (1.0 + k / q + k * k);
        let (b0, b1, b2) = (norm, -2.0 * norm, norm);
        let a1 = 2.0 * (k * k - 1.0) * norm;
        let a2 = (1.0 - k / q + k * k) * norm;
        let (mut x1, mut x2, mut y1, mut y2) = (0f64, 0f64, 0f64, 0f64);
        for s in v.iter_mut() {
            let y = b0 * *s + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
            (x2, x1, y2, y1) = (x1, *s, y1, y);
            *s = y;
        }
    }
    v.iter()
        .map(|y| y.round().clamp(-32768.0, 32767.0) as i16)
        .collect()
}

fn rms(x: &[i16]) -> f64 {
    (x.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
}

fn first_true(v: &[bool]) -> Option<usize> {
    v.iter().position(|&p| p)
}

// ------------------------------------------- ASL3 audio (ADPCM vectors)

const FNV_TONE_DEC: u64 = 0x2ee5_24c5_5820_1c6f;
const FNV_RICH_ENC: u64 = 0x28af_68ab_5cdb_924a;
const FNV_RAND_DEC: u64 = 0xbc3e_b93e_b1c6_cb6e;

fn fnv1a64(data: impl IntoIterator<Item = u8>) -> u64 {
    data.into_iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

fn le(samples: &[i16]) -> impl Iterator<Item = u8> + '_ {
    samples.iter().flat_map(|s| s.to_le_bytes())
}

fn adpcm_encode(pcm: &[i16]) -> Vec<u8> {
    let mut out = vec![0u8; pcm.len() / 2];
    encode(&mut State::new(), pcm, &mut out);
    out
}

fn adpcm_decode(codes: &[u8]) -> Vec<i16> {
    let mut out = vec![0i16; codes.len() * 2];
    decode(&mut State::new(), codes, &mut out);
    out
}

/// ASL3's decoding of its 1 kHz test tone (3 s).
fn asl3_tone1k() -> Vec<i16> {
    const TONE: [i16; 8] = [0, 5657, 8000, 5657, 0, -5657, -8000, -5657];
    let pcm: Vec<i16> = (0..24000).map(|i| TONE[i % 8]).collect();
    let dec = adpcm_decode(&adpcm_encode(&pcm));
    assert_eq!(fnv1a64(le(&dec)), FNV_TONE_DEC);
    dec
}

/// The "rich" test signal as ASL3 codes it (4 s): silence, full-scale
/// noise, a square wave, a sweep, low noise, rails, silence.
fn asl3_rich() -> Vec<i16> {
    let mut rng = XorShift32(0x1234_5678);
    let mut out = vec![0i16; 2000];
    out.extend((0..8000).map(|_| (rng.next() >> 16) as u16 as i16));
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
    out.extend((0..4000).map(|_| ((rng.next() >> 16) as u16 as i16) >> 9));
    out.extend(std::iter::repeat(32767).take(2000));
    out.extend(std::iter::repeat(-32768).take(2000));
    out.extend(std::iter::repeat(0).take(2000));
    let codes = adpcm_encode(&out);
    assert_eq!(fnv1a64(codes.iter().copied()), FNV_RICH_ENC);
    adpcm_decode(&codes)
}

/// ASL3's decoding of 16000 random code bytes (4 s of loud noise).
fn asl3_rand() -> Vec<i16> {
    let mut rng = XorShift32(0x0bad_c0de);
    let codes: Vec<u8> = (0..16000).map(|_| (rng.next() >> 24) as u8).collect();
    let dec = adpcm_decode(&codes);
    assert_eq!(fnv1a64(le(&dec)), FNV_RAND_DEC);
    dec
}

// ------------------------------------------------------------------ tests

#[test]
fn every_standard_tone_is_detected_within_the_window_and_held() {
    let mut worst = (0, Tone::from_index(0).unwrap());
    for tone in Tone::all() {
        let signal = tone_only(tone, 3000);
        let p = decode_frames(DecoderConfig::new(tone), &signal);
        let open = first_true(&p).unwrap_or_else(|| panic!("{tone} never detected"));
        let open_ms = (open + 1) * FRAME_MS;
        assert!(
            open_ms <= usize::from(MAX_WINDOW_MS),
            "{tone}: detected after {open_ms} ms"
        );
        assert!(p[open..].iter().all(|&x| x), "{tone} dropped out");
        if open_ms > worst.0 {
            worst = (open_ms, tone);
        }
    }
    println!("slowest detection: {} at {} ms", worst.1, worst.0);
}

#[test]
fn every_tone_rejects_its_neighbours_and_all_other_tones() {
    let signals: Vec<Vec<i16>> = Tone::all().map(|t| tone_only(t, 1500)).collect();
    for tone in Tone::all() {
        for (other, signal) in Tone::all().zip(&signals) {
            if other == tone {
                continue;
            }
            let p = decode_frames(DecoderConfig::new(tone), signal);
            assert!(!p.iter().any(|&x| x), "{tone} decoder opened on {other}");
        }
    }
}

#[test]
fn neighbours_are_rejected_at_full_scale_and_with_a_shorter_window() {
    for tone in Tone::all() {
        let (below, above) = tone.neighbours_tenths();
        for n in [below, above] {
            let Some(neighbour) = Tone::from_tenths(n) else {
                continue; // mirrored edge neighbour, not a table tone
            };
            let loud = encode_with(
                EncoderConfig {
                    level_db: 0,
                    ..EncoderConfig::new(neighbour)
                },
                &silence(1500),
                |_| true,
            );
            let mut short = DecoderConfig::new(tone);
            short.window_ms = 200;
            for cfg in [DecoderConfig::new(tone), short] {
                let p = decode_frames(cfg, &loud);
                assert!(!p.iter().any(|&x| x), "{tone} opened on {neighbour}");
            }
        }
    }
}

#[test]
fn tones_just_outside_the_table_do_not_pass_for_the_end_tones() {
    // 64.7 Hz below 67.0 and 257.9 Hz above 254.1 (the mirrored neighbours),
    // and the 150.0 Hz tone that is not in the table is not 151.4.
    for (freq, tenths) in [(64.7, 670), (257.9, 2541), (60.0, 670), (262.0, 2541)] {
        let tone = Tone::from_tenths(tenths).unwrap();
        let p = decode_frames(DecoderConfig::new(tone), &sine(freq, 4125.0, 1500));
        assert!(!p.iter().any(|&x| x), "{tone} opened on {freq} Hz");
    }
}

#[test]
fn shorter_window_still_detects_every_tone() {
    for tone in Tone::all() {
        let mut cfg = DecoderConfig::new(tone);
        cfg.window_ms = 200;
        let p = decode_frames(cfg, &tone_only(tone, 1500));
        let open = first_true(&p).unwrap_or_else(|| panic!("{tone} never detected"));
        // The closest pairs need the whole 200 ms plus the filters' delay.
        assert!(
            (open + 1) * FRAME_MS <= 240,
            "{tone}: {} ms",
            (open + 1) * 20
        );
        assert!(p[open..].iter().all(|&x| x), "{tone} dropped out");
    }
}

#[test]
fn release_latency_is_within_the_window() {
    let mut worst = 0;
    for tone in Tone::all() {
        // 1 s of tone (encoder fades out at the unkey), then 1 s of nothing.
        let signal = encode_with(EncoderConfig::new(tone), &silence(2000), |i| i < 50);
        let p = decode_frames(DecoderConfig::new(tone), &signal);
        assert!(p[49], "{tone} not present at the unkey");
        let close = p[50..].iter().position(|&x| !x).expect("never released");
        let close_ms = (close + 1) * FRAME_MS;
        assert!(close_ms <= 120, "{tone}: released after {close_ms} ms");
        assert!(!p[50 + close..].iter().any(|&x| x), "{tone} reopened");
        worst = worst.max(close_ms);
    }
    println!("slowest release: {worst} ms");
}

#[test]
fn release_is_quick_when_squelch_noise_replaces_the_tone() {
    // A carrier dropping: tone, then loud receiver noise (−15 dBFS RMS).
    let mut worst = 0;
    for tone in Tone::all() {
        let signal = [tone_only(tone, 1000), noise(6000.0, 1000, 7)].concat();
        let p = decode_frames(DecoderConfig::new(tone), &signal);
        assert!(p[49]);
        let close = p[50..].iter().position(|&x| !x).expect("never released");
        let close_ms = (close + 1) * FRAME_MS;
        assert!(close_ms <= 120, "{tone}: {close_ms} ms");
        assert!(!p[50 + close..].iter().any(|&x| x), "{tone} reopened");
        worst = worst.max(close_ms);
    }
    println!("slowest release into noise: {worst} ms");
}

#[test]
fn untoned_carrier_noise_and_speech_never_detect() {
    let hum = |f: f64| -> Vec<i16> {
        // Mains hum with harmonics plus a DC offset and low noise, as on
        // an untoned carrier through a real radio.
        let n = noise(100.0, 3000, 3);
        (0..24000)
            .map(|i| {
                let t = i as f64 / RATE;
                let v = 1500.0
                    + 2000.0 * (2.0 * PI * f * t).sin()
                    + 800.0 * (2.0 * PI * 2.0 * f * t).sin()
                    + 600.0 * (2.0 * PI * 3.0 * f * t).sin()
                    + 400.0 * (2.0 * PI * 4.0 * f * t).sin()
                    + f64::from(n[i]);
                v.round() as i16
            })
            .collect()
    };
    let signals: Vec<(&str, Vec<i16>)> = vec![
        ("silence", silence(2000)),
        ("noise -3 dBFS", noise(16000.0, 5000, 1)),
        ("noise -20 dBFS", noise(3300.0, 5000, 2)),
        ("noise -40 dBFS", noise(330.0, 5000, 4)),
        ("hum 50 Hz", hum(50.0)),
        ("hum 60 Hz", hum(60.0)),
        ("1 kHz test tone", sine(1000.0, 16000.0, 2000)),
        ("speech, low voice", on_air(&speech(105.0, 10_000, 11))),
        ("speech, mid voice", on_air(&speech(150.0, 10_000, 12))),
        ("speech, high voice", on_air(&speech(210.0, 10_000, 13))),
        ("ASL3 1 kHz tone", asl3_tone1k()),
        ("ASL3 random codes", asl3_rand()),
    ];
    for (name, signal) in &signals {
        for tone in Tone::all() {
            let p = decode_frames(DecoderConfig::new(tone), signal);
            if let Some(i) = first_true(&p) {
                panic!("{tone} opened on {name} at frame {i}");
            }
        }
    }
}

#[test]
fn asl3_rich_signal_opens_only_199_5_and_only_on_its_square_wave() {
    // The rich signal's third segment (samples 10000 to 14000, frames 62
    // to 87) is a full-scale square wave of period 40 samples: a 200.0 Hz
    // tone, 0.25 % from 199.5 Hz, which a decoder for 199.5 Hz should
    // accept (the tolerance test accepts 0.3 %). Nothing else in it (noise,
    // a sweep, rails, silence) may open any decoder.
    let rich = asl3_rich();
    for tone in Tone::all() {
        let p = decode_frames(DecoderConfig::new(tone), &rich);
        if tone.tenths() == 1995 {
            let open = first_true(&p).expect("199.5 Hz missed the 200 Hz square wave");
            assert!(open > 62, "opened before the square wave, frame {open}");
            let last = p.iter().rposition(|&x| x).unwrap();
            assert!(last <= 87 + 14, "still open at frame {last}");
        } else if let Some(i) = first_true(&p) {
            panic!("{tone} opened on the ASL3 rich signal at frame {i}");
        }
    }
}

#[test]
fn toned_speech_holds_the_tone() {
    // Speech through the encoder with the tone (as the node would send it),
    // then through ADPCM as ASL3 codes it, then the decoder: once open, it
    // never drops for the whole 6 s.
    for (i, tone) in Tone::all().enumerate() {
        let voice = speech([105.0, 150.0, 210.0][i % 3], 6000, 20 + i as u32);
        let tx = encode_with(EncoderConfig::new(tone), &voice, |_| true);
        for (path, rx) in [
            ("direct", tx.clone()),
            ("ADPCM", adpcm_decode(&adpcm_encode(&tx))),
        ] {
            let p = decode_frames(DecoderConfig::new(tone), &rx);
            let open = first_true(&p).unwrap_or_else(|| panic!("{tone} {path}: never"));
            assert!(
                (open + 1) * FRAME_MS <= 250,
                "{tone} {path}: {} ms",
                (open + 1) * 20
            );
            assert!(p[open..].iter().all(|&x| x), "{tone} {path}: dropped out");
        }
    }
}

#[test]
fn tone_with_asl3_audio_as_voice_holds() {
    // ASL3's decoded 1 kHz tone and its random-code noise as the voice:
    // loud, wideband programme material through the voice high-pass.
    let voices = [asl3_tone1k(), asl3_rand()];
    for tone in Tone::all() {
        for voice in &voices {
            let tx = encode_with(EncoderConfig::new(tone), voice, |_| true);
            let p = decode_frames(DecoderConfig::new(tone), &tx);
            let open = first_true(&p).unwrap_or_else(|| panic!("{tone}: never"));
            assert!(p[open..].iter().all(|&x| x), "{tone}: dropped out");
        }
    }
}

#[test]
fn tone_slightly_off_frequency_and_weak_tone_in_noise_are_detected() {
    for tone in Tone::all() {
        let f = f64::from(tone.tenths()) / 10.0;
        for off in [0.997, 1.003] {
            let p = decode_frames(DecoderConfig::new(tone), &sine(f * off, 4125.0, 1500));
            let open = first_true(&p).unwrap_or_else(|| panic!("{tone} x{off}: never"));
            assert!(p[open..].iter().all(|&x| x), "{tone} x{off}: dropped out");
        }
        // Tone at -30 dBFS peak (RMS 733) under white noise of RMS 2072
        // (2.8 times, -9 dB) over the whole 4 kHz band: about +3 dB SNR in
        // the detector's band.
        let weak = mix(&sine(f, 1036.0, 3000), &noise(2072.0, 3000, 9));
        let p = decode_frames(DecoderConfig::new(tone), &weak);
        let open = first_true(&p).unwrap_or_else(|| panic!("{tone} weak: never"));
        assert!(p[open..].iter().all(|&x| x), "{tone} weak: dropped out");
    }
}

#[test]
fn tone_below_the_floor_is_ignored() {
    let tone = Tone::from_tenths(1000).unwrap();
    // 45 dB below full scale, under the default 40 dB floor.
    let p = decode_frames(DecoderConfig::new(tone), &sine(100.0, 184.0, 1500));
    assert!(!p.iter().any(|&x| x));
    let mut cfg = DecoderConfig::new(tone);
    cfg.floor_db = 50;
    let p = decode_frames(cfg, &sine(100.0, 184.0, 1500));
    assert!(p.iter().any(|&x| x));
}

#[test]
fn decoder_reports_changes_and_resets() {
    let tone = Tone::from_tenths(1318).unwrap();
    let mut dec = Decoder::new(DecoderConfig::new(tone));
    let signal = tone_only(tone, 1000);
    let mut opens = 0;
    for f in frames(&signal) {
        let d = dec.process(&f);
        opens += usize::from(d.changed && d.present);
    }
    assert_eq!(opens, 1);
    assert!(dec.is_present());
    let m = dec.measurement();
    assert!(m.share_pct() >= 95, "share {}", m.share_pct());
    let amp = m.tone_amplitude();
    // 4125 through the anti-alias filter (within its 0.5 dB ripple).
    assert!((3890..=4380).contains(&amp), "amplitude {amp}");
    dec.reset();
    assert!(!dec.is_present());
    assert_eq!(dec.measurement().energy, 0);
}

#[test]
fn tone_level_is_18_db_below_peak_by_default_and_configurable() {
    let tone = Tone::from_tenths(1000).unwrap();
    for (db, want) in [(18u8, 4125.0), (10, 10362.0), (30, 1036.0)] {
        let cfg = EncoderConfig {
            level_db: db,
            ..EncoderConfig::new(tone)
        };
        let out = encode_with(cfg, &silence(1000), |_| true);
        let steady = &out[800..];
        let peak = steady.iter().map(|v| i32::from(*v).abs()).max().unwrap();
        assert!(
            (f64::from(peak) - want).abs() <= 2.0,
            "{db} dB: peak {peak}"
        );
        let r = rms(steady);
        assert!(
            (r / (want / 2f64.sqrt()) - 1.0).abs() < 0.002,
            "{db} dB: rms {r}"
        );
        assert_eq!(Encoder::new(cfg).amplitude(), want as i16);
    }
}

#[test]
fn tone_is_phase_continuous_and_on_frequency_across_frames() {
    // After the fade-in the output is one unbroken sine, frame after frame:
    // compare with the ideal tone sample by sample over 10 s.
    for tenths in [670u16, 1000, 1567, 2541] {
        let tone = Tone::from_tenths(tenths).unwrap();
        let out = tone_only(tone, 10_000);
        let f = f64::from(tenths) / 10.0;
        let worst = out
            .iter()
            .enumerate()
            .skip(80)
            .map(|(n, &v)| (f64::from(v) - 4125.0 * (2.0 * PI * f * n as f64 / RATE).sin()).abs())
            .fold(0f64, f64::max);
        assert!(worst <= 1.5, "{tone}: worst error {worst}");
    }
}

/// Largest |second difference| of a signal: a sine of peak A and angular
/// step w has at most A·w²; a click (step) has about the step's height.
fn max_second_difference(x: &[i16]) -> f64 {
    x.windows(3)
        .map(|w| (f64::from(w[0]) - 2.0 * f64::from(w[1]) + f64::from(w[2])).abs())
        .fold(0f64, f64::max)
}

#[test]
fn no_click_at_ptt_edges() {
    // Key and unkey in many patterns, including flicks shorter than the
    // fade; the output must stay as smooth as the steady tone (plus what
    // the 10 ms raised-cosine fade adds), and start and end at silence.
    let patterns: [&dyn Fn(usize) -> bool; 4] = [
        &|i| (5..30).contains(&i),
        &|i| (i / 7) % 2 == 1,
        &|i| i % 2 == 1, // keyed every other frame
        &|i| (3..4).contains(&i) || (10..12).contains(&i),
    ];
    for tenths in [670u16, 1000, 2541] {
        let tone = Tone::from_tenths(tenths).unwrap();
        let w = 2.0 * PI * f64::from(tenths) / 10.0 / RATE;
        let a = 4125.0;
        // Fade of R = 80 samples: envelope terms add about A·(π/2R)·2w.
        let bound = a * w * w + 2.0 * a * w * PI / 160.0 + a * (PI / 80.0).powi(2) + 3.0;
        for (k, keyed) in patterns.iter().enumerate() {
            // Always unkeyed for the last 10 frames, so the output ends silent.
            let out = encode_with(EncoderConfig::new(tone), &silence(1200), |i| {
                i < 50 && keyed(i)
            });
            let d2 = max_second_difference(&out);
            assert!(d2 <= bound, "{tone} pattern {k}: {d2:.1} > {bound:.1}");
            assert_eq!(out[0], 0);
            assert_eq!(*out.last().unwrap(), 0);
        }
        // A hard switch at the sine's peak would fail the bound tenfold.
        let mut step = silence(20);
        step.extend((0..160).map(|n| (a * (w * n as f64 + PI / 2.0).sin()) as i16));
        assert!(max_second_difference(&step) > 10.0 * bound);
    }
}

#[test]
fn fade_out_completes_within_one_frame_then_silence() {
    let tone = Tone::from_tenths(1000).unwrap();
    let mut enc = Encoder::new(EncoderConfig::new(tone));
    let zero = [0i16; FRAME_SAMPLES];
    let mut out = [0i16; FRAME_SAMPLES];
    assert!(!enc.tone_active());
    for _ in 0..10 {
        enc.process(true, &zero, &mut out);
    }
    assert!(enc.tone_active());
    enc.process(false, &zero, &mut out);
    assert!(!enc.tone_active(), "10 ms fade outlasted a 20 ms frame");
    assert!(out[80..].iter().all(|&v| v == 0));
    for _ in 0..5 {
        enc.process(false, &zero, &mut out);
        assert_eq!(out, zero);
    }
}

/// Gain of the encoder's voice path (tone off) at `freq`, dB.
fn voice_gain_db(freq: f64) -> f64 {
    let tone = Tone::from_tenths(1000).unwrap();
    let input = sine(freq, 16000.0, 2000);
    let out = encode_with(EncoderConfig::new(tone), &input, |_| false);
    20.0 * (rms(&out[8000..]) / rms(&input[8000..])).log10()
}

#[test]
fn voice_high_pass_keeps_the_tone_band_clear() {
    // At least 39.5 dB down at every standard tone and below the band
    // (designed for 40 dB; 16-bit rounding at -40 dB costs a little).
    for f in TONES_TENTHS
        .iter()
        .map(|&t| f64::from(t) / 10.0)
        .chain([30.0, 50.0, 60.0, 120.0, 256.0])
    {
        let g = voice_gain_db(f);
        assert!(g <= -39.5, "{f} Hz: {g:.1} dB");
    }
    // The −3 dB corner near 313 Hz, flat voice band.
    let g = voice_gain_db(313.0);
    assert!((-3.6..=-2.6).contains(&g), "313 Hz: {g:.2} dB");
    for f in [350.0, 400.0, 500.0, 1000.0, 2000.0, 3000.0, 3400.0] {
        let g = voice_gain_db(f);
        assert!(g.abs() <= 0.3, "{f} Hz: {g:.2} dB");
    }
}

#[test]
fn voice_path_returns_to_exact_silence() {
    // No limit cycles: after loud input, silence in gives zeros out.
    let tone = Tone::from_tenths(1000).unwrap();
    let voice = [noise(10000.0, 1000, 5), silence(2000)].concat();
    let out = encode_with(EncoderConfig::new(tone), &voice, |_| false);
    assert!(out[out.len() - 8000..].iter().all(|&v| v == 0));
}

#[test]
fn full_scale_voice_with_tone_never_wraps() {
    let tone = Tone::from_tenths(2541).unwrap();
    let square: Vec<i16> = (0..16000)
        .map(|i| if (i / 20) % 2 == 0 { 32767 } else { -32768 })
        .collect();
    let out = encode_with(EncoderConfig::new(tone), &square, |_| true);
    // A wrap would show as a full-scale jump between neighbouring samples.
    let jump = out
        .windows(2)
        .map(|w| (i32::from(w[1]) - i32::from(w[0])).abs())
        .max()
        .unwrap();
    assert!(jump < 65000, "jump {jump}");
}
