//! Detection and rejection on synthetic tones: levels, twist, frequency
//! tolerance, durations, gaps, frame alignment, noise and muting.

mod common;

use asterism_core::jitter::FRAME_SAMPLES;
use asterism_dsp_dtmf::{Config, Decoder, LinkMute};
use common::{freqs, ms, run, run_with, Sig, ALL_DIGITS};

/// 100 ms silence, the digit for `len` samples, 100 ms silence.
fn lone(d: char, db: f64, len: usize) -> Vec<i16> {
    Sig::default()
        .silence(ms(100))
        .digit(d, db, len)
        .silence(ms(100))
        .pcm()
}

#[test]
fn every_digit_at_every_level() {
    for db in [-7.0, -12.0, -20.0, -28.0, -32.0] {
        for d in ALL_DIGITS {
            let r = run(&lone(d, db, ms(60)));
            assert_eq!(r.digits(), d.to_string(), "{d} at {db} dBFS");
        }
    }
}

#[test]
fn too_weak_is_ignored() {
    for d in ALL_DIGITS {
        assert_eq!(run(&lone(d, -40.0, ms(100))).digits(), "", "{d}");
    }
}

#[test]
fn twist_within_limits_is_accepted() {
    // Normal twist (row louder) up to 8 dB, reverse (column louder) up to
    // 6 dB; test 1 dB inside each, at two levels.
    for base in [-10.0, -22.0] {
        for d in ALL_DIGITS {
            let (r, c) = freqs(d);
            for (dr, dc) in [(0.0, -7.0), (-5.0, 0.0)] {
                let pcm = Sig::default()
                    .silence(ms(100))
                    .pair(r, base + dr, c, base + dc, ms(60))
                    .pcm();
                assert_eq!(run(&pcm).digits(), d.to_string(), "{d} {dr}/{dc} at {base}");
            }
        }
    }
}

#[test]
fn twist_beyond_limits_is_rejected() {
    for d in ALL_DIGITS {
        let (r, c) = freqs(d);
        for (dr, dc) in [(0.0, -10.0), (-8.0, 0.0)] {
            let pcm = Sig::default()
                .silence(ms(100))
                .pair(r, -10.0 + dr, c, -10.0 + dc, ms(100))
                .pcm();
            assert_eq!(run(&pcm).digits(), "", "{d} {dr}/{dc}");
        }
    }
}

#[test]
fn single_tones_are_rejected() {
    for d in ALL_DIGITS {
        let (r, c) = freqs(d);
        for f in [r, c] {
            let pcm = Sig::default().pair(f, -10.0, 1.0, -200.0, ms(200)).pcm();
            assert_eq!(run(&pcm).digits(), "", "{f} Hz");
        }
    }
}

#[test]
fn frequency_within_1_5_percent_is_accepted() {
    for db in [-10.0, -25.0] {
        for d in ALL_DIGITS {
            let (r, c) = freqs(d);
            for (sr, sc) in [(1.0, 1.0), (1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)] {
                let (fr, fc) = (r * (1.0 + 0.015 * sr), c * (1.0 + 0.015 * sc));
                let pcm = Sig::default()
                    .silence(ms(100))
                    .pair(fr, db, fc, db, ms(60))
                    .pcm();
                assert_eq!(run(&pcm).digits(), d.to_string(), "{d}: {fr:.1} + {fc:.1}");
            }
        }
    }
}

#[test]
fn frequency_off_by_3_5_percent_is_rejected() {
    for db in [-7.0, -20.0] {
        for d in ALL_DIGITS {
            let (r, c) = freqs(d);
            for s in [1.035, 0.965] {
                for (fr, fc) in [(r * s, c), (r, c * s)] {
                    let pcm = Sig::default()
                        .silence(ms(100))
                        .pair(fr, db, fc, db, ms(200))
                        .pcm();
                    assert_eq!(run(&pcm).digits(), "", "{d}: {fr:.1} + {fc:.1} at {db}");
                }
            }
        }
    }
}

#[test]
fn tone_length_at_every_alignment() {
    // Start the tone at every 5-sample offset across two hops, so blocks
    // and frames cut it everywhere.
    for d in ['1', '5', '#', 'D'] {
        for off in (0..2 * 80).step_by(5) {
            let mk = |len| {
                Sig::default()
                    .silence(ms(100) + off)
                    .digit(d, -12.0, len)
                    .silence(ms(100))
                    .pcm()
            };
            assert_eq!(run(&mk(ms(40))).digits(), d.to_string(), "40 ms at +{off}");
            assert_eq!(run(&mk(ms(20))).digits(), "", "20 ms at +{off}");
        }
    }
}

#[test]
fn gaps_at_every_alignment() {
    for off in (0..2 * 80).step_by(5) {
        let mk = |gap| {
            Sig::default()
                .silence(ms(100) + off)
                .digit('7', -12.0, ms(60))
                .silence(gap)
                .digit('7', -12.0, ms(60))
                .pcm()
        };
        assert_eq!(run(&mk(ms(40))).digits(), "77", "40 ms gap at +{off}");
        // A short gap (a dropout, a fade) does not split one key press.
        assert_eq!(run(&mk(ms(20))).digits(), "7", "20 ms gap at +{off}");
        assert_eq!(run(&mk(ms(10))).digits(), "7", "10 ms gap at +{off}");
    }
}

#[test]
fn a_long_press_is_one_digit() {
    let r = run(&lone('9', -15.0, ms(3000)));
    assert_eq!(r.digits(), "9");
}

#[test]
fn a_command_at_the_minimum_timing() {
    // 40 ms tones with 40 ms gaps (the fastest a Q.24 sender may go), not
    // aligned to frames.
    let mut s = Sig::default().silence(37);
    for d in "*31999#0123456789ABCD".chars() {
        s = s.digit(d, -15.0, ms(40)).silence(ms(40));
    }
    assert_eq!(run(&s.pcm()).digits(), "*31999#0123456789ABCD");
}

#[test]
fn a_different_digit_without_a_gap_waits_for_release() {
    let pcm = Sig::default()
        .silence(ms(100))
        .digit('1', -12.0, ms(100))
        .digit('2', -12.0, ms(100))
        .pcm();
    assert_eq!(run(&pcm).digits(), "12");
}

#[test]
fn start_sample_is_just_before_the_tone() {
    for off in (0..2 * 80).step_by(7) {
        let t0 = ms(100) + off;
        let pcm = Sig::default().silence(t0).digit('0', -15.0, ms(60)).pcm();
        let r = run(&pcm);
        assert_eq!(r.events.len(), 1);
        let s = r.events[0].start_sample as i64;
        let lead = t0 as i64 - s;
        // The first matching block starts at most 10 ms before the tone
        // (and, for a block that falls wholly inside it, at most 1 ms after).
        assert!((-8..=80).contains(&lead), "+{off}: lead {lead}");
    }
}

#[test]
fn digits_in_noise() {
    // Each tone at -20 dBFS, white noise at -30 dBFS (10 dB below each
    // tone, 7 dB below the pair).
    for (i, d) in ALL_DIGITS.into_iter().enumerate() {
        let pcm = Sig::default()
            .silence(ms(100))
            .digit(d, -20.0, ms(60))
            .silence(ms(100))
            .noise(-30.0, 1 + i as u32)
            .pcm();
        assert_eq!(run(&pcm).digits(), d.to_string(), "{d}");
    }
}

#[test]
fn noise_alone_is_never_a_digit() {
    for (i, db) in [-3.0, -10.0, -20.0, -30.0, -40.0, -50.0]
        .into_iter()
        .enumerate()
    {
        let pcm = Sig::default()
            .silence(ms(10_000))
            .noise(db, 99 + i as u32)
            .pcm();
        let r = run(&pcm);
        assert_eq!(r.digits(), "", "{db} dBFS");
        assert!(
            !r.tone.iter().any(|&t| t),
            "tone flag in noise at {db} dBFS"
        );
    }
}

#[test]
fn silence_and_full_scale_are_never_a_digit() {
    assert_eq!(run(&vec![0; 16_000]).digits(), "");
    assert_eq!(run(&vec![i16::MAX; 16_000]).digits(), "");
    assert_eq!(run(&vec![i16::MIN; 16_000]).digits(), "");
    let square: Vec<i16> = (0..16_000)
        .map(|i| if (i / 4) % 2 == 0 { i16::MAX } else { i16::MIN })
        .collect();
    assert_eq!(run(&square).digits(), "");
}

/// Non-zero samples in the part of `out` (link audio) that lies within the tone.
fn leaked(out: &[i16], t0: usize, t1: usize) -> usize {
    out[t0..t1].iter().filter(|&&v| v != 0).count()
}

#[test]
fn muting_with_link_mute_leaks_nothing() {
    for off in (0..FRAME_SAMPLES).step_by(9) {
        let t0 = ms(200) + off;
        let pcm = Sig::default()
            .silence(t0)
            .digit('3', -12.0, ms(80))
            .silence(ms(200))
            .pcm();
        let mut dec = Decoder::new();
        let mut mute = LinkMute::new();
        let mut out = Vec::new();
        for f in pcm.chunks_exact(FRAME_SAMPLES) {
            let f: &[i16; FRAME_SAMPLES] = f.try_into().unwrap();
            let r = dec.push(f);
            out.extend_from_slice(&mute.push(f, r.tone));
        }
        // LinkMute delays by one frame.
        let (a, b) = (t0 + FRAME_SAMPLES, t0 + ms(80) + FRAME_SAMPLES);
        assert_eq!(leaked(&out, a, b), 0, "+{off}");
    }
}

#[test]
fn muting_each_frame_on_its_own_flag_leaks_at_most_15_ms() {
    for off in 0..FRAME_SAMPLES {
        let t0 = ms(200) + off;
        let pcm = Sig::default()
            .silence(t0)
            .digit('3', -12.0, ms(80))
            .silence(ms(200))
            .pcm();
        let mut dec = Decoder::new();
        let mut out = Vec::new();
        for f in pcm.chunks_exact(FRAME_SAMPLES) {
            let f: &[i16; FRAME_SAMPLES] = f.try_into().unwrap();
            let r = dec.push(f);
            out.extend_from_slice(if r.tone { &[0; FRAME_SAMPLES] } else { f });
        }
        let n = leaked(&out, t0, t0 + ms(80));
        assert!(n <= ms(15), "+{off}: {n} samples leaked");
    }
}

#[test]
fn reset_forgets_a_tone_in_progress() {
    // 40 ms of tone from a frame boundary: two frames. Without a reset it
    // is a digit; a reset between its two frames leaves two 20 ms halves,
    // neither long enough.
    let pcm = Sig::default()
        .silence(ms(100))
        .digit('5', -12.0, ms(40))
        .silence(ms(200))
        .pcm();
    assert_eq!(run(&pcm).digits(), "5");
    let mut dec = Decoder::new();
    let mut got = String::new();
    for (i, f) in pcm.chunks_exact(FRAME_SAMPLES).enumerate() {
        if i == 6 {
            dec.reset();
            assert_eq!(dec.samples(), 0);
            assert!(!dec.tone_active());
        }
        got.extend(dec.push(f.try_into().unwrap()).digit.map(|d| d.digit));
    }
    assert_eq!(got, "");
}

#[test]
fn stricter_config_rejects_what_the_default_accepts() {
    let pcm = lone('8', -30.0, ms(60));
    assert_eq!(run(&pcm).digits(), "8");
    let strict = Config {
        min_level_db: 25,
        ..Config::DEFAULT
    };
    assert_eq!(
        run_with(&mut Decoder::with_config(strict), &pcm).digits(),
        ""
    );
    // Out-of-range values are clamped, not a panic.
    let wild = Config {
        min_level_db: 255,
        normal_twist_db: 255,
        reverse_twist_db: 255,
        relative_peak_db: 255,
        row_harmonic_db: 255,
        col_harmonic_db: 255,
        purity_db: 255,
    };
    run_with(&mut Decoder::with_config(wild), &pcm);
}
