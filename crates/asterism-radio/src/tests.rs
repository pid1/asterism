//! The radio on a real node: a mock port, a second local leg as the far
//! talker.

extern crate std;

use super::*;
use alloc::vec::Vec;
use asterism_core::jitter::FRAME_SAMPLES;
use asterism_core::token::TokenKey;
use asterism_core::{DenyAll, Event, NodeConfig};
use std::f64::consts::PI;

#[derive(Default)]
struct MockPort {
    /// Audio still to come, one frame per tick.
    rx: VecDeque<Pcm>,
    ready: Option<Pcm>,
    calls: Vec<&'static str>,
    ptt: bool,
    tx_frames: usize,
    tx_while_off: usize,
}

impl AudioPort for MockPort {
    fn receive(&mut self) -> Option<Pcm> {
        self.ready.take()
    }
    fn set_ptt(&mut self, on: bool) {
        self.calls.push(if on { "ptt on" } else { "ptt off" });
        self.ptt = on;
    }
    fn transmit(&mut self, _frame: &Pcm) {
        self.tx_frames += 1;
        if !self.ptt {
            self.tx_while_off += 1;
        }
    }
}

struct Null;
impl Transmit for Null {
    fn send(&mut self, _to: core::net::SocketAddr, _d: &[u8]) {}
}

struct Bench {
    node: Node<DenyAll>,
    radio: Radio,
    port: MockPort,
    talker: LegId,
    t: u64,
    heard: Vec<Pcm>,
    events: Vec<Event>,
    radio_events: Vec<RadioEvent>,
}

impl Bench {
    fn new(cfg: RadioConfig) -> Bench {
        let mut node = Node::new(NodeConfig::default(), DenyAll, TokenKey::new([1; 32]), 1);
        let radio = Radio::new(&mut node, &cfg).unwrap();
        let talker = node.add_local_leg().unwrap();
        Bench {
            node,
            radio,
            port: MockPort::default(),
            talker,
            t: 1_000,
            heard: Vec::new(),
            events: Vec::new(),
            radio_events: Vec::new(),
        }
    }

    /// Runs `ms`; the talker sends a 1 kHz tone while `talk`.
    fn run(&mut self, ms: u64, talk: bool) {
        for _ in 0..ms / 20 {
            if talk {
                let f: Pcm = core::array::from_fn(|i| {
                    (8000.0 * (2.0 * PI * 1000.0 * i as f64 / 8000.0).sin()) as i16
                });
                self.node.local_push(self.talker, f);
            }
            // A real port delivers a frame every 20 ms: silence when idle.
            self.port.ready = Some(self.port.rx.pop_front().unwrap_or([0; FRAME_SAMPLES]));
            self.node.tick(self.t, &mut Null);
            self.radio
                .tick(&mut self.node, &mut self.port, self.t, &mut Null);
            while let Some(f) = self.node.local_pull(self.talker) {
                self.heard.push(f);
            }
            while let Some(e) = self.node.poll_event() {
                self.events.push(e);
            }
            while let Some(e) = self.radio.poll_event() {
                self.radio_events.push(e);
            }
            self.t += 20;
        }
    }

    fn digits(&self) -> std::string::String {
        let leg = self.radio.leg();
        self.events
            .iter()
            .filter_map(|e| match e {
                Event::Dtmf { leg: l, digit } if *l == leg => Some(*digit),
                _ => None,
            })
            .collect()
    }
}

fn callsign() -> RadioConfig {
    RadioConfig {
        callsign: Some("N0CALL".into()),
        ..RadioConfig::default()
    }
}

/// DTMF for `digits`: `on` ms of tone at −10 dBFS per tone, `off` ms gaps.
fn dtmf(digits: &str, on: usize, off: usize) -> Vec<Pcm> {
    let rows = [697.0, 770.0, 852.0, 941.0];
    let cols = [1209.0, 1336.0, 1477.0, 1633.0];
    let keys = ["123A", "456B", "789C", "*0#D"];
    let mut x: Vec<i16> = std::vec![0; 1600];
    for d in digits.chars() {
        let r = keys.iter().position(|k| k.contains(d)).unwrap();
        let c = keys[r].find(d).unwrap();
        let a = 32767.0 * 10f64.powf(-10.0 / 20.0);
        for i in 0..on * 8 {
            let t = i as f64 / 8000.0;
            x.push((a * ((2.0 * PI * rows[r] * t).sin() + (2.0 * PI * cols[c] * t).sin())) as i16);
        }
        x.extend(std::iter::repeat(0).take(off * 8));
    }
    x.extend(std::iter::repeat(0).take(4000));
    x.chunks(FRAME_SAMPLES)
        .map(|c| core::array::from_fn(|i| c.get(i).copied().unwrap_or(0)))
        .collect()
}

#[test]
fn settings_are_checked() {
    assert_eq!(RadioConfig::default().check(), Ok(()));
    let bad = |f: fn(&mut RadioConfig)| {
        let mut c = callsign();
        f(&mut c);
        c.check().unwrap_err()
    };
    assert_eq!(
        bad(|c| c.callsign = Some("NOCALL".into())),
        ConfigError::Callsign
    );
    assert_eq!(bad(|c| c.tx.tot_ms = 0), ConfigError::Timeout);
    assert_eq!(bad(|c| c.tx.hang_ms = 60_000), ConfigError::Hang);
    assert_eq!(
        bad(|c| c.tx.id_interval_ms = 700_000),
        ConfigError::IdInterval
    );
    assert_eq!(bad(|c| c.tx.polite_id_ms = 540_000), ConfigError::PoliteId);
    assert!(matches!(bad(|c| c.cos.open_dbfs = 5), ConfigError::Cos(_)));
    // A full bridge has no room.
    let mut node = Node::new(
        NodeConfig {
            max_legs: 1,
            ..NodeConfig::default()
        },
        DenyAll,
        TokenKey::new([1; 32]),
        1,
    );
    node.add_local_leg().unwrap();
    assert_eq!(
        Radio::new(&mut node, &callsign()).unwrap_err(),
        ConfigError::BridgeFull
    );
}

#[test]
fn ptt_off_first_then_follows_the_bridge() {
    let mut b = Bench::new(callsign());
    b.run(1_000, false);
    assert_eq!(b.port.calls, ["ptt off"]);
    b.run(2_000, true);
    assert!(b.port.ptt);
    b.run(2_000, false);
    assert_eq!(b.port.calls, ["ptt off", "ptt on", "ptt off"]);
    // ~2 s of traffic plus the 500 ms hang, every frame sent with PTT on.
    assert!(
        (120..=135).contains(&b.port.tx_frames),
        "{}",
        b.port.tx_frames
    );
    assert_eq!(b.port.tx_while_off, 0);
    assert!(b.radio.status().id_due_ms.is_some());
}

#[test]
fn no_callsign_no_transmission() {
    let mut b = Bench::new(RadioConfig::default());
    b.run(5_000, true);
    b.run(1_000, false);
    assert_eq!(b.port.calls, ["ptt off"]);
    assert_eq!(b.port.tx_frames, 0);
    assert!(!b.radio.status().can_transmit);
    assert!(b
        .radio_events
        .iter()
        .any(|e| matches!(e, RadioEvent::Tx(TxEvent::Refused { .. }))));
}

#[test]
fn rf_dtmf_is_decoded_and_muted_but_commands_are_off() {
    let mut b = Bench::new(callsign());
    b.port.rx.extend(dtmf("123A456B789C*0#D", 100, 100));
    b.run(6_000, false);
    assert_eq!(b.digits(), "123A456B789C*0#D");
    assert!(!b
        .events
        .iter()
        .any(|e| matches!(e, Event::DtmfCommand { .. } | Event::Status { .. })));
    // Muted: nothing loud reached the other leg.
    let peak = b.heard.iter().flatten().map(|v| v.unsigned_abs()).max();
    assert!(peak.unwrap_or(0) < 100, "{peak:?}");
    // *70 does nothing either.
    b.port.rx.extend(dtmf("*70", 100, 100));
    b.run(3_000, false);
    assert!(!b.events.iter().any(|e| matches!(e, Event::Status { .. })));
}

#[test]
fn rf_commands_when_allowed() {
    let mut b = Bench::new(RadioConfig {
        rf_commands: true,
        ..callsign()
    });
    assert!(b.radio.status().rf_commands);
    b.port.rx.extend(dtmf("*70", 100, 100));
    b.run(3_000, false);
    let leg = b.radio.leg();
    assert!(
        b.events
            .iter()
            .any(|e| matches!(e, Event::Status { leg: l, .. } if *l == leg)),
        "{:?}",
        b.events
    );
}

#[test]
fn receive_audio_reaches_the_bridge() {
    let mut b = Bench::new(callsign());
    // Two seconds of a steady 440 Hz at about -12 dBFS: a transmission.
    let x: Vec<i16> = (0..16_000)
        .map(|i| (8000.0 * (2.0 * PI * 440.0 * i as f64 / 8000.0).sin()) as i16)
        .collect();
    b.port.rx.extend(
        x.chunks(FRAME_SAMPLES)
            .map(|c| -> Pcm { c.try_into().unwrap() }),
    );
    b.run(4_000, false);
    assert!(b
        .radio_events
        .iter()
        .any(|e| matches!(e, RadioEvent::RxOpen { .. })));
    assert!(b
        .radio_events
        .iter()
        .any(|e| matches!(e, RadioEvent::RxClosed { .. })));
    let loud = b
        .heard
        .iter()
        .filter(|f| f.iter().any(|v| v.unsigned_abs() > 4000))
        .count();
    assert!(loud > 80, "{loud}");
    // The radio's own audio is not transmitted back.
    assert_eq!(b.port.tx_frames, 0);
}

/// `ms` of a 600 Hz tone at −10 dBFS as receive audio: someone on the
/// channel (a tone passes the software squelch's hiss check).
fn on_channel(ms: usize) -> Vec<Pcm> {
    let a = 32767.0 * 10f64.powf(-10.0 / 20.0);
    (0..ms / 20)
        .map(|f| {
            core::array::from_fn(|i| {
                let n = (f * FRAME_SAMPLES + i) as f64;
                (a * (2.0 * PI * 600.0 * n / 8000.0).sin()) as i16
            })
        })
        .collect()
}

#[test]
fn half_duplex_holds_while_someone_is_on_the_channel() {
    let mut b = Bench::new(callsign());
    b.run(1_000, false);
    b.port.rx.extend(on_channel(3_000));
    // Someone is already on the channel when link audio arrives (link
    // audio and a signal starting in the same frame collide either way).
    b.run(200, false);
    b.run(2_800, true);
    assert!(!b.port.ptt, "keyed over the person on the channel");
    assert_eq!(b.port.calls, ["ptt off"]);
    assert_eq!(b.port.tx_frames, 0);
    // Channel clear (the squelch closes 500 ms after the audio stops).
    b.run(2_000, true);
    assert!(b.port.ptt, "did not key once the channel was clear");
    b.run(2_000, false);
    assert_eq!(b.port.calls, ["ptt off", "ptt on", "ptt off"]);
    assert_eq!(b.port.tx_while_off, 0);
}

#[test]
fn full_duplex_keys_while_receiving() {
    let mut b = Bench::new(RadioConfig {
        half_duplex: false,
        ..callsign()
    });
    b.run(1_000, false);
    b.port.rx.extend(on_channel(3_000));
    b.run(1_500, true);
    assert!(b.port.ptt, "full duplex should key with link audio");
}

#[test]
fn a_keyed_transmission_finishes_when_the_channel_gets_busy() {
    let mut b = Bench::new(callsign());
    b.run(1_000, false);
    b.run(1_000, true);
    assert!(b.port.ptt);
    b.port.rx.extend(on_channel(2_000));
    b.run(1_000, true);
    assert!(b.port.ptt, "an over in progress was cut off");
    b.run(3_000, false);
    assert!(!b.port.ptt);
}

#[test]
fn an_id_waits_for_the_channel_to_clear() {
    let mut b = Bench::new(callsign());
    b.run(1_000, false);
    b.run(1_000, true);
    b.run(1_000, false);
    let due = b.radio.status().id_due_ms.expect("an ID is owed");
    // Someone on the channel from before the ID is due until after it.
    while b.t + 2_000 < due {
        b.run(10_000.min(due - b.t - 2_000), false);
    }
    let ons_before = b.port.calls.iter().filter(|c| **c == "ptt on").count();
    b.port.rx.extend(on_channel(6_000));
    b.run(6_000, false);
    assert_eq!(
        b.port.calls.iter().filter(|c| **c == "ptt on").count(),
        ons_before,
        "keyed for the ID over the person on the channel"
    );
    b.run(5_000, false);
    assert!(
        b.port.calls.iter().filter(|c| **c == "ptt on").count() > ons_before,
        "the ID never went out once the channel was clear"
    );
}
