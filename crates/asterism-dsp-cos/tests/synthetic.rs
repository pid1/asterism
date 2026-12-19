//! The detector on synthetic signals: tones, speech-like audio, receiver
//! noise (squelch tails, an open squelch), kerchunks and idle channels.
//! Default timing: open 3 frames, close 25, pre-roll 10, minimum burst 15.

mod common;

use asterism_dsp_cos::{
    dbfs_of_sum, frames, sum_at_dbfs, Config, Cos, Gates, Phase, Release, DEFAULT_RING_FRAMES,
    FRAME_SAMPLES,
};
use common::*;

/// Idle-channel floor under everything: white noise at -70 dBFS.
fn floor(n: usize, seed: u32) -> Vec<f64> {
    white(-70.0, n, seed)
}

/// `x` plus the idle floor.
fn on_floor(x: Vec<f64>, seed: u32) -> Vec<f64> {
    let f = floor(x.len(), seed);
    x.iter().zip(&f).map(|(a, b)| a + b).collect()
}

fn tone_burst(lead_ms: usize, burst_ms: usize, tail_ms: usize) -> Vec<i16> {
    let x = cat(&[
        silence(ms(lead_ms)),
        tone(1000.0, -20.0, ms(burst_ms)),
        silence(ms(tail_ms)),
    ]);
    to_pcm(&on_floor(x, 11), 1)
}

fn cos() -> Cos {
    Cos::default()
}

fn with(config: Config) -> Cos<128> {
    Cos::new(config).unwrap()
}

#[test]
fn tone_opens_after_the_minimum_burst_and_closes_after_the_hang() {
    // Tone in frames 50..150.
    let pcm = tone_burst(1000, 2000, 1500);
    let t = run(&mut cos(), &pcm, none);
    assert_eq!(t.opened(), vec![50 + 15 - 1]);
    assert_eq!(t.closed(), vec![149 + 25]);
    assert!(t.rejected().is_empty());
    // Pre-roll from frame 40, every tone frame, nothing of the hang.
    assert_eq!(t.released(), (40..150).collect::<Vec<_>>());
}

#[test]
fn without_the_kerchunk_filter_it_opens_after_open_ms() {
    let pcm = tone_burst(1000, 2000, 1500);
    let mut c = with(Config {
        min_burst_ms: 0,
        ..Config::default()
    });
    let t = run(&mut c, &pcm, none);
    assert_eq!(t.opened(), vec![52]);
    assert_eq!(t.closed(), vec![174]);
    assert_released(&t, 40..150);
}

/// `want` released in full and in order, then only quiet hang frames (in
/// paced mode the hang plays out once the backlog is gone).
fn assert_released(t: &Trace, want: std::ops::Range<usize>) {
    let released = t.released();
    let n = want.len();
    assert_eq!(released[..n], want.clone().collect::<Vec<_>>()[..]);
    let quiet = sum_at_dbfs(Config::default().close_dbfs);
    for &f in &released[n..] {
        assert!(f >= want.end && t.measures[f].energy < quiet, "frame {f}");
    }
}

#[test]
fn timing_follows_the_config_to_the_frame() {
    for (open, close, pre, min) in [
        (40, 300, 100, 200),
        (100, 1000, 400, 500),
        (20, 20, 0, 0),
        (60, 500, 200, 300),
        (70, 510, 210, 310),  // rounded up to whole frames
        (200, 400, 300, 100), // minimum burst shorter than open
    ] {
        let config = Config {
            open_ms: open,
            close_ms: close,
            preroll_ms: pre,
            min_burst_ms: min,
            ..Config::default()
        };
        let pcm = tone_burst(2000, 3000, 2000);
        let t = run(&mut with(config), &pcm, none);
        let (start, end) = (100usize, 250usize);
        let open_f = frames(open).max(1) as usize;
        let min_f = frames(min) as usize;
        let want_open = start + open_f.max(min_f) - 1;
        let want_close = end - 1 + frames(close).max(1) as usize;
        let ctx = format!("config {open}/{close}/{pre}/{min}");
        assert_eq!(t.opened(), vec![want_open], "{ctx}");
        assert_eq!(t.closed(), vec![want_close], "{ctx}");
        let first = start - frames(pre) as usize;
        assert_released(&t, first..end);
    }
}

#[test]
fn every_dtmf_digit_opens() {
    // DTMF commands come over the radio: all 16 digits, 400 ms each at
    // -23 dBFS per tone, must pass the hiss check and open.
    let rows = [697.0, 770.0, 852.0, 941.0];
    let cols = [1209.0, 1336.0, 1477.0, 1633.0];
    for r in rows {
        for c in cols {
            let a = tone(r, -23.0, ms(400));
            let b = tone(c, -23.0, ms(400));
            let pair: Vec<f64> = a.iter().zip(&b).map(|(x, y)| x + y).collect();
            let x = cat(&[silence(ms(1000)), pair, silence(ms(1000))]);
            let t = run(&mut cos(), &to_pcm(&on_floor(x, 13), 13), none);
            assert_eq!(t.opened(), vec![64], "{r} + {c} Hz");
            assert!(t.measures[50..70].iter().all(|m| !m.hiss), "{r} + {c} Hz");
        }
    }
}

#[test]
fn short_bursts_are_rejected_and_never_released() {
    for burst_ms in [80, 100, 200, 280] {
        let pcm = tone_burst(1000, burst_ms, 1500);
        let t = run(&mut cos(), &pcm, none);
        assert!(t.opened().is_empty(), "{burst_ms} ms opened");
        assert!(t.released().is_empty(), "{burst_ms} ms released audio");
        // Rejected once the hang runs out after the burst.
        assert_eq!(
            t.rejected(),
            vec![50 + fr(burst_ms) - 1 + 25],
            "{burst_ms} ms"
        );
    }
    // Under open_ms it never even starts a burst.
    let t = run(&mut cos(), &tone_burst(1000, 40, 1500), none);
    assert!(t.events.is_empty());
    // At the minimum it opens.
    let t = run(&mut cos(), &tone_burst(1000, 300, 1500), none);
    assert_eq!(t.opened(), vec![64]);
    assert_eq!(t.released(), (40..65).collect::<Vec<_>>());
}

#[test]
fn key_up_click_and_unkey_tail_do_not_add_up() {
    // A kerchunk on a quiet carrier: a 60 ms click at key-up, 400 ms of
    // carrier (quiet), a 160 ms burst at unkey. Loud for 220 ms in all,
    // 620 ms from first to last: still a kerchunk.
    let x = cat(&[
        silence(ms(1000)),
        tone(700.0, -15.0, ms(60)),
        silence(ms(400)),
        tone(700.0, -15.0, ms(160)),
        silence(ms(1500)),
    ]);
    let t = run(&mut cos(), &to_pcm(&on_floor(x, 3), 3), none);
    assert!(t.opened().is_empty());
    assert_eq!(t.rejected().len(), 1);
}

#[test]
fn squelch_tails_never_open() {
    // Receiver noise bursts of 100-400 ms at loud levels, as a squelch
    // closes, one after another with a second between.
    for (lo, hi) in [(300.0, 3000.0), (300.0, 2500.0), (0.0, 4000.0)] {
        let mut parts = vec![silence(ms(1000))];
        for (k, len) in [100, 150, 200, 250, 400].into_iter().enumerate() {
            let x = if lo == 0.0 {
                white(-10.0, ms(len), 40 + k as u32)
            } else {
                band_noise(lo, hi, -10.0, ms(len), 40 + k as u32)
            };
            parts.push(x);
            parts.push(silence(ms(1000)));
        }
        let pcm = to_pcm(&on_floor(cat(&parts), 5), 5);
        let t = run(&mut cos(), &pcm, none);
        assert!(t.events.is_empty(), "{lo}-{hi} Hz: {:?}", t.events);
    }
}

#[test]
fn a_squelch_tail_does_not_extend_a_transmission() {
    // Speech, then a 300 ms squelch tail at -10 dBFS, then idle.
    let talk = speech(-20.0, ms(3000), 21);
    let x = cat(&[
        silence(ms(1000)),
        talk,
        band_noise(300.0, 3000.0, -10.0, ms(300), 22),
        silence(ms(2000)),
    ]);
    let pcm = to_pcm(&on_floor(x, 6), 6);
    let t = run(&mut cos(), &pcm, none);
    assert_eq!(t.opened().len(), 1);
    let last_present = (0..200).rev().find(|&i| t.measures[i].present).unwrap();
    assert!(last_present < 200, "speech ends at frame 200");
    assert_eq!(t.closed(), vec![last_present + 25]);
}

#[test]
fn an_open_squelch_never_opens() {
    // A radio left with its squelch open: a minute of receiver noise.
    for level in [-30.0, -20.0, -10.0, -3.0] {
        let x = band_noise(300.0, 3000.0, level, ms(60_000), 31);
        let t = run(&mut cos(), &to_pcm(&x, 7), none);
        assert!(t.events.is_empty(), "{level} dBFS: {:?}", &t.events[..1]);
    }
    // It is the hiss check that holds it: without it the same noise opens.
    let x = band_noise(300.0, 3000.0, -20.0, ms(5000), 31);
    let mut c = with(Config {
        hiss_residual_q8: None,
        ..Config::default()
    });
    let t = run(&mut c, &to_pcm(&x, 7), none);
    assert_eq!(t.opened(), vec![14]);
}

#[test]
fn idle_channel_noise_does_not_open() {
    // A minute each: white noise and low-frequency rumble below the open
    // threshold, and receiver hiss above it.
    let mut cases: Vec<(String, Vec<f64>)> = Vec::new();
    for level in [-80.0, -70.0, -60.0, -50.0, -46.0] {
        cases.push((format!("white {level}"), white(level, ms(60_000), 51)));
        cases.push((format!("rumble {level}"), rumble(level, ms(60_000), 52)));
    }
    for level in [-40.0, -30.0, -20.0] {
        cases.push((format!("white {level}"), white(level, ms(60_000), 53)));
        cases.push((
            format!("hiss {level}"),
            band_noise(300.0, 2500.0, level, ms(60_000), 54),
        ));
    }
    for (name, x) in cases {
        let t = run(&mut cos(), &to_pcm(&x, 9), none);
        assert!(t.events.is_empty(), "{name}: {:?}", &t.events[..1]);
    }
}

/// Speech at `level` on the idle floor: frames 50..(50 + 5 s), then idle.
fn talk(level: f64, seed: u32) -> (Vec<i16>, std::ops::Range<usize>) {
    let x = cat(&[
        silence(ms(1000)),
        speech(level, ms(5000), seed),
        silence(ms(2000)),
    ]);
    (to_pcm(&on_floor(x, seed), seed), 50..300)
}

#[test]
fn speech_opens_once_and_holds_through_its_pauses() {
    for (level, seed) in [(-15.0, 61), (-20.0, 62), (-30.0, 63), (-35.0, 64)] {
        let (pcm, span) = talk(level, seed);
        let t = run(&mut cos(), &pcm, none);
        let ctx = format!("speech at {level} dBFS");
        assert_eq!(t.opened().len(), 1, "{ctx}: {:?}", t.events);
        assert_eq!(t.closed().len(), 1, "{ctx}: {:?}", t.events);
        assert!(t.rejected().is_empty(), "{ctx}");
        // Opens within 700 ms of the first syllable.
        assert!(t.opened()[0] < span.start + 35, "{ctx}: {:?}", t.opened());
        // Closes 500 ms after the last present frame.
        let last = (0..t.measures.len())
            .rev()
            .find(|&i| t.measures[i].present)
            .unwrap();
        assert!(last < span.end, "{ctx}");
        assert_eq!(t.closed(), vec![last + 25], "{ctx}");
        // Every frame that was not quiet, from the onset's pre-roll on,
        // reached the links.
        let quiet = sum_at_dbfs(Config::default().close_dbfs);
        let onset = (0..t.measures.len())
            .find(|&i| (i..i + 3).all(|k| t.measures[k].loud))
            .unwrap();
        let released = t.released();
        assert_eq!(released[0], onset - 10, "{ctx}: pre-roll");
        for (i, m) in t
            .measures
            .iter()
            .enumerate()
            .take(last + 1)
            .skip(onset - 10)
        {
            if m.energy >= quiet || i < onset {
                assert!(released.contains(&i), "{ctx}: frame {i} lost");
            }
        }
    }
}

#[test]
fn a_pause_longer_than_the_hang_closes_and_the_next_phrase_reopens() {
    let x = cat(&[
        silence(ms(1000)),
        speech(-20.0, ms(2000), 65),
        silence(ms(800)),
        speech(-20.0, ms(2000), 66),
        silence(ms(2000)),
    ]);
    let t = run(&mut cos(), &to_pcm(&on_floor(x, 65), 65), none);
    assert_eq!(t.opened().len(), 2, "{:?}", t.events);
    assert_eq!(t.closed().len(), 2, "{:?}", t.events);
    // The second phrase starts at frame 190; its pre-roll is released.
    let second = t
        .frames
        .iter()
        .find(|(p, _)| *p >= t.opened()[1])
        .unwrap()
        .1;
    assert!((175..190).contains(&second), "{second}");
}

#[test]
fn preroll_delivers_a_soft_onset() {
    // 160 ms at -50 dBFS (under both thresholds), then the tone at -20.
    let x = cat(&[
        silence(ms(1000)),
        tone(500.0, -50.0, ms(160)),
        tone(500.0, -20.0, ms(1000)),
        silence(ms(1000)),
    ]);
    let pcm = to_pcm(&on_floor(x, 71), 71);
    let t = run(&mut cos(), &pcm, none);
    // Loud from frame 58; pre-roll from 48 covers the soft frames 50..58.
    assert_eq!(t.opened(), vec![58 + 14]);
    let released = t.released();
    assert_eq!(released[0], 48);
    assert!((50..58).all(|f| released.contains(&f)));
}

#[test]
fn paced_release_catches_up_in_pauses_and_never_bursts() {
    let (pcm, _) = talk(-20.0, 81);
    let t = run(&mut cos(), &pcm, none);
    let open = t.opened()[0];
    let close = t.closed()[0];
    // At most one frame per push while open, except the close.
    for i in open..close {
        assert!(t.released_at(i) <= 1, "push {i}");
    }
    // The backlog starts near pre-roll + minimum burst and only shrinks.
    assert!(t.backlog[open] >= 24, "backlog {}", t.backlog[open]);
    for i in open + 1..close {
        assert!(t.backlog[i] <= t.backlog[i - 1], "push {i}");
    }
    // Speech pauses bring it live before the end.
    assert_eq!(t.backlog[close - 1], 0, "{:?}", &t.backlog[open..close]);
}

#[test]
fn a_talker_who_never_pauses_stays_behind() {
    // A continuous tone has no quiet frame to skip: the delay is constant.
    let pcm = tone_burst(1000, 4000, 1500);
    let t = run(&mut cos(), &pcm, none);
    for &(push, frame) in &t.frames {
        assert_eq!(push - frame, 24, "push {push}");
    }
}

#[test]
fn burst_release_sends_the_backlog_at_once_then_live() {
    let pcm = tone_burst(1000, 2000, 1500);
    let mut c = with(Config {
        release: Release::Burst,
        ..Config::default()
    });
    let t = run(&mut c, &pcm, none);
    assert_eq!(t.opened(), vec![64]);
    assert_eq!(t.released_at(64), 25);
    for &(push, frame) in t.frames.iter().filter(|(p, _)| *p > 64) {
        assert_eq!(push, frame);
    }
    // Live audio, so the hang's quiet frames go out as they come.
    assert_eq!(t.released(), (40..174).collect::<Vec<_>>());
    assert_eq!(t.closed(), vec![174]);
}

fn gates(squelch: Option<bool>, tone: Option<bool>) -> Gates {
    Gates { squelch, tone }
}

#[test]
fn a_closed_squelch_line_or_missing_tone_blocks_audio() {
    let pcm = tone_burst(1000, 2000, 1500);
    for g in [gates(Some(false), None), gates(None, Some(false))] {
        let t = run(&mut cos(), &pcm, |_| g);
        assert!(t.events.is_empty(), "{g:?}");
    }
    // An open squelch line or a present tone changes nothing by default.
    for g in [gates(Some(true), None), gates(None, Some(true))] {
        let t = run(&mut cos(), &pcm, |_| g);
        assert_eq!((t.opened(), t.closed()), (vec![64], vec![174]), "{g:?}");
    }
    // The squelch closing mid-transmission ends it after the hang.
    let t = run(&mut cos(), &pcm, |i| gates(Some(i < 100), None));
    assert_eq!(t.closed(), vec![99 + 25]);
    // A tone decoder that only confirms late delays the opening.
    let t = run(&mut cos(), &pcm, |i| gates(None, Some(i >= 70)));
    assert_eq!(t.opened(), vec![70 + 14]);
}

#[test]
fn a_trusted_squelch_line_opens_on_its_own() {
    let mut c = with(Config {
        trust_squelch: true,
        ..Config::default()
    });
    // A quiet carrier: silence, squelch open for frames 50..100.
    let pcm = to_pcm(&floor(ms(4000), 91), 91);
    let t = run(&mut c, &pcm, |i| gates(Some((50..100).contains(&i)), None));
    assert_eq!(t.opened(), vec![64]);
    assert_eq!(t.closed(), vec![99 + 25]);
    // Too short a squelch opening is still a kerchunk.
    let t = run(&mut c, &pcm, |i| gates(Some((50..60).contains(&i)), None));
    assert!(t.opened().is_empty());
    assert_eq!(t.rejected().len(), 1);
    // A missing tone still blocks.
    let t = run(&mut c, &pcm, |i| {
        gates(Some((50..100).contains(&i)), Some(false))
    });
    assert!(t.events.is_empty());
}

#[test]
fn levels_match_floating_point() {
    for db in 0..=90i16 {
        let want = 160.0 * 1_073_741_824.0 * 10f64.powf(-f64::from(db) / 10.0);
        let got = sum_at_dbfs(-db) as f64;
        let err = 10.0 * (got / want).log10();
        assert!(err.abs() < 0.05, "-{db} dB: {err}");
    }
    for db in 0..=95 {
        let x = tone(1000.0, -f64::from(db), FRAME_SAMPLES);
        let pcm: Vec<i16> = x.iter().map(|v| v.round() as i16).collect();
        let mut c = cos();
        let _ = c
            .push(&pcm[..].try_into().unwrap(), Gates::default())
            .count();
        let sum = c.measure().energy;
        let exact = 10.0 * (sum as f64 / (160.0 * 1_073_741_824.0)).log10();
        match dbfs_of_sum(sum) {
            Some(l) => assert!((f64::from(l) - exact).abs() <= 0.6, "-{db}: {l} vs {exact}"),
            None => assert_eq!(sum, 0),
        }
        assert_eq!(c.level_db(), dbfs_of_sum(sum));
    }
}

#[test]
fn reset_returns_to_idle() {
    let pcm = tone_burst(1000, 2000, 0);
    let mut c = cos();
    let t = run(&mut c, &pcm[..frames_to_samples(100)], none);
    assert_eq!(t.opened().len(), 1);
    assert_eq!(c.phase(), Phase::Open);
    c.reset();
    assert_eq!(c.phase(), Phase::Idle);
    assert_eq!(c.backlog_frames(), 0);
    // And it works again, from scratch.
    let t = run(&mut c, &tone_burst(1000, 2000, 1500), none);
    assert_eq!(t.opened(), vec![64]);
}

#[test]
fn undrained_outputs_are_discarded_not_replayed() {
    let pcm = tone_burst(1000, 2000, 1500);
    let mut c = cos();
    for (i, f) in pcm.chunks_exact(FRAME_SAMPLES).enumerate() {
        let outs = c.push(&f.try_into().unwrap(), Gates::default());
        if i != 64 {
            let _ = outs.count();
        }
        // Push 64 opened; its outputs were dropped unread.
    }
    assert_eq!(c.phase(), Phase::Idle);
}

#[test]
fn a_long_pending_burst_outgrowing_the_ring_keeps_working() {
    // 60 ms blips every 400 ms: 3 loud frames per 20, so the burst needs
    // about 100 frames to qualify, far more than a 26-frame ring.
    let mut parts = vec![silence(ms(1000))];
    for k in 0..12 {
        parts.push(tone(800.0, -20.0, ms(60)));
        parts.push(white(-60.0, ms(340), 100 + k));
    }
    parts.push(silence(ms(2000)));
    let pcm = to_pcm(&on_floor(cat(&parts), 101), 101);
    let mut c = Cos::<26>::new(Config::default()).unwrap();
    let t = run(&mut c, &pcm, none);
    assert_eq!(t.opened().len(), 1);
    let open = t.opened()[0];
    // What is released is the newest 26 frames at the open, then onwards.
    assert_eq!(t.released()[0], open + 1 - 26);
}

#[test]
fn random_input_keeps_the_rules() {
    // Ten minutes of random segments and gates; the harness checks the
    // ordering rules on every push.
    let mut rng = Rng::new(4242);
    let mut parts = Vec::new();
    for k in 0..400u32 {
        let len = ms(20 + (rng.unit() * 2500.0) as usize);
        let level = -80.0 + rng.unit() * 77.0;
        parts.push(match rng.next_u32() % 6 {
            0 => silence(len),
            1 => tone(200.0 + rng.unit() * 3000.0, level, len),
            2 => white(level, len, k),
            3 => band_noise(300.0, 3000.0, level, len, k),
            4 => speech(level, len, k),
            _ => rumble(level, len, k),
        });
    }
    let pcm = to_pcm(&cat(&parts), 4242);
    let gate_seq: Vec<Gates> = (0..pcm.len() / FRAME_SAMPLES)
        .map(|_| {
            let pick = |r: u32| match r % 4 {
                0 => Some(false),
                1 => Some(true),
                _ => None,
            };
            gates(pick(rng.next_u32()), pick(rng.next_u32()))
        })
        .collect();
    for config in [
        Config::default(),
        Config {
            release: Release::Burst,
            ..Config::default()
        },
        Config {
            trust_squelch: true,
            min_burst_ms: 0,
            ..Config::default()
        },
    ] {
        let mut c = Cos::<DEFAULT_RING_FRAMES>::new(config).unwrap();
        let t = run(&mut c, &pcm, |i| gate_seq[i]);
        assert!(!t.opened().is_empty());
    }
}
