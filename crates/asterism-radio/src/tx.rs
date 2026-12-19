//! The transmit side: PTT, hang time, the timeout timer, station ID and the
//! callsign gate. Pure logic on 20 ms frames; [`crate::Radio`] drives it.
//!
//! Every frame, [`Transmitter::step`] gets the bridge audio for the radio
//! (`Some` while another leg talks or an announcement plays for it, `None`
//! otherwise: *traffic*) and returns whether PTT is on and what to send.
//!
//! - **PTT** is off at start. It comes on with traffic and stays on for
//!   [`TxConfig::hang_ms`] after the last traffic frame (silence is sent),
//!   and while an ID or the timeout tone plays.
//! - **Callsign gate.** Without a callsign nothing is ever transmitted:
//!   traffic is dropped and [`TxEvent::Refused`] is reported once per
//!   stretch of traffic.
//! - **Timeout timer.** PTT that has been on continuously for
//!   [`TxConfig::tot_ms`] (default 180 s, IDs included) drops at once
//!   ([`TxEvent::TimedOut`]) and stays down, whatever arrives, until
//!   traffic has stopped for the hang time. Then the timer rearms
//!   ([`TxEvent::Rearmed`]) and the transmitter sends the timeout tone,
//!   followed by an ID if one is owed.
//! - **Station ID** (ASL3's `idtime` and `politeid`): the first traffic
//!   after an ID starts a cycle of [`TxConfig::id_interval_ms`] (540 s).
//!   When the cycle ends an ID is sent: mixed under the traffic if some is
//!   going out, or on its own (keying up for it) if the channel is idle, so
//!   the last traffic is always followed by an ID. When traffic ends within
//!   [`TxConfig::polite_id_ms`] (30 s) of the cycle's end, the ID is sent
//!   right then, at the tail of the transmission, instead. Every moment of
//!   traffic is therefore followed by an ID within the interval, and the
//!   ID's own transmission starts no new cycle: an idle node does not keep
//!   identifying.
//!
//! While timed out the transmitter cannot send anything, not even an ID:
//! the ID owed is sent after the timeout tone, once the timer rearms.

use alloc::collections::VecDeque;

use asterism_core::bridge::soft_limit;
use asterism_core::jitter::{Pcm, FRAME_MS, FRAME_SAMPLES};
use asterism_plugin_id_cw::CwId;

use crate::tone::TimeoutTone;

/// Events queued before the oldest is dropped.
const EVENT_CAP: usize = 32;

/// Transmit settings. [`TxConfig::default`] gives the documented defaults;
/// [`crate::RadioConfig::check`] validates them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TxConfig {
    /// Continuous PTT before the timeout timer drops it, ms (180 000).
    pub tot_ms: u32,
    /// PTT held after the last traffic frame, ms (500).
    pub hang_ms: u32,
    /// Longest time from traffic to the next ID, ms (540 000).
    pub id_interval_ms: u32,
    /// Window before the ID is due in which the end of a transmission
    /// triggers it, ms (30 000).
    pub polite_id_ms: u32,
}

impl Default for TxConfig {
    fn default() -> Self {
        TxConfig {
            tot_ms: 180_000,
            hang_ms: 500,
            id_interval_ms: 540_000,
            polite_id_ms: 30_000,
        }
    }
}

/// Why an ID was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdKind {
    /// The cycle ended while traffic was going out: mixed under it.
    OverTraffic,
    /// The cycle ended with the channel idle: keyed up for the ID alone.
    Idle,
    /// Traffic ended within the polite window: at its tail.
    Polite,
    /// After the timeout tone.
    AfterTimeout,
}

/// What the transmitter did, with the frame time it happened at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxEvent {
    /// PTT changed.
    Ptt {
        /// The new state.
        on: bool,
        /// Frame time, ms.
        at_ms: u64,
    },
    /// An ID started.
    IdStart {
        /// Why.
        kind: IdKind,
        /// Frame time, ms.
        at_ms: u64,
    },
    /// The ID finished.
    IdEnd {
        /// Frame time, ms.
        at_ms: u64,
    },
    /// The timeout timer dropped PTT.
    TimedOut {
        /// Frame time, ms.
        at_ms: u64,
    },
    /// Traffic stopped after a time-out: the timer is rearmed and the
    /// timeout tone is sent.
    Rearmed {
        /// Frame time, ms.
        at_ms: u64,
    },
    /// Traffic arrived but no callsign is set: nothing is transmitted.
    Refused {
        /// Frame time, ms.
        at_ms: u64,
    },
}

#[derive(Debug, Clone)]
enum Playing {
    None,
    Id,
    Tone(TimeoutTone),
}

/// The transmit state machine. See the module docs.
#[derive(Debug, Clone)]
pub struct Transmitter {
    cfg: TxConfig,
    id: Option<CwId>,
    ptt: bool,
    /// Half duplex: the receiver hears someone, so do not key up.
    busy: bool,
    last_traffic_ms: Option<u64>,
    key_start_ms: Option<u64>,
    timed_out: bool,
    id_deadline_ms: Option<u64>,
    must_id: bool,
    id_after_tone: bool,
    playing: Playing,
    refused: bool,
    events: VecDeque<TxEvent>,
}

impl Transmitter {
    /// A transmitter, PTT off. `id` is the station ID; `None` (no callsign)
    /// refuses every transmission.
    pub fn new(cfg: TxConfig, id: Option<CwId>) -> Transmitter {
        Transmitter {
            cfg,
            id,
            ptt: false,
            busy: false,
            last_traffic_ms: None,
            key_start_ms: None,
            timed_out: false,
            id_deadline_ms: None,
            must_id: false,
            id_after_tone: false,
            playing: Playing::None,
            refused: false,
            events: VecDeque::new(),
        }
    }

    /// The settings.
    pub fn config(&self) -> &TxConfig {
        &self.cfg
    }

    /// PTT as of the last frame.
    pub fn ptt(&self) -> bool {
        self.ptt
    }

    /// True while the timeout timer holds PTT down.
    pub fn timed_out(&self) -> bool {
        self.timed_out
    }

    /// True when a callsign is set (transmitting is possible at all).
    pub fn can_transmit(&self) -> bool {
        self.id.is_some()
    }

    /// True while the ID plays.
    pub fn sending_id(&self) -> bool {
        matches!(self.playing, Playing::Id)
    }

    /// When the next ID is due, if one is owed.
    pub fn id_due_ms(&self) -> Option<u64> {
        self.id_deadline_ms
    }

    /// The oldest event, if any.
    pub fn poll_event(&mut self) -> Option<TxEvent> {
        self.events.pop_front()
    }

    fn emit(&mut self, e: TxEvent) {
        if self.events.len() >= EVENT_CAP {
            self.events.pop_front();
        }
        self.events.push_back(e);
    }

    fn set_ptt(&mut self, on: bool, at_ms: u64) {
        if self.ptt != on {
            self.ptt = on;
            self.emit(TxEvent::Ptt { on, at_ms });
        }
    }

    fn start_id(&mut self, kind: IdKind, at_ms: u64) {
        if let Some(id) = self.id.as_mut() {
            id.rewind();
            self.playing = Playing::Id;
            self.id_deadline_ms = None;
            self.must_id = false;
            self.emit(TxEvent::IdStart { kind, at_ms });
        }
    }

    /// Half duplex: tells the transmitter whether the receiver hears
    /// someone. While it does, an unkeyed transmitter stays unkeyed: link
    /// audio for those frames is dropped (a simplex radio could not send it
    /// without talking over the person on the channel) and an ID or the
    /// timeout tone waits for the channel to clear. A transmission already
    /// keyed finishes as usual.
    pub fn set_channel_busy(&mut self, busy: bool) {
        self.busy = busy;
    }

    /// Runs one 20 ms frame at `now_ms` with the bridge's audio for the
    /// radio (`None`: no traffic). Writes what to transmit into `out` and
    /// returns whether PTT is on for this frame.
    pub fn step(&mut self, now_ms: u64, traffic: Option<&Pcm>, out: &mut Pcm) -> bool {
        *out = [0; FRAME_SAMPLES];
        let has = traffic.is_some();
        if self.id.is_none() {
            // No callsign: never transmit (PTT was never turned on).
            if has && !self.refused {
                self.emit(TxEvent::Refused { at_ms: now_ms });
            }
            self.refused = has;
            return false;
        }
        if self.busy && !self.ptt {
            // Half duplex, someone on the channel: nothing keys up.
            return false;
        }
        if has {
            self.last_traffic_ms = Some(now_ms);
        }
        let hang = u64::from(self.cfg.hang_ms);
        let active = has
            || self
                .last_traffic_ms
                .is_some_and(|t| now_ms.saturating_sub(t) < hang);

        if self.timed_out {
            if active {
                return false;
            }
            self.timed_out = false;
            self.emit(TxEvent::Rearmed { at_ms: now_ms });
            self.playing = Playing::Tone(TimeoutTone::default());
            self.id_after_tone = self.must_id;
        }

        if has {
            self.must_id = true;
            if self.id_deadline_ms.is_none() {
                self.id_deadline_ms = Some(now_ms + u64::from(self.cfg.id_interval_ms));
            }
        }
        if matches!(self.playing, Playing::None) {
            if let Some(due) = self.id_deadline_ms {
                if now_ms >= due {
                    let kind = if active {
                        IdKind::OverTraffic
                    } else {
                        IdKind::Idle
                    };
                    self.start_id(kind, now_ms);
                } else if !active && self.ptt && due - now_ms <= u64::from(self.cfg.polite_id_ms) {
                    self.start_id(IdKind::Polite, now_ms);
                }
            }
        }

        let want = active || !matches!(self.playing, Playing::None);
        if want {
            let start = *self.key_start_ms.get_or_insert(now_ms);
            if now_ms.saturating_sub(start) >= u64::from(self.cfg.tot_ms) {
                self.timed_out = true;
                self.key_start_ms = None;
                if matches!(self.playing, Playing::Id) {
                    self.emit(TxEvent::IdEnd { at_ms: now_ms });
                }
                self.playing = Playing::None;
                self.emit(TxEvent::TimedOut { at_ms: now_ms });
                self.set_ptt(false, now_ms);
                return false;
            }
        } else {
            self.key_start_ms = None;
        }

        if let Some(t) = traffic {
            *out = *t;
        }
        let mut extra = [0i16; FRAME_SAMPLES];
        let finished = match &mut self.playing {
            Playing::None => false,
            Playing::Id => match self.id.as_mut() {
                Some(id) => {
                    id.fill(&mut extra);
                    id.is_done()
                }
                None => true,
            },
            Playing::Tone(t) => {
                t.fill(&mut extra);
                t.is_done()
            }
        };
        if !matches!(self.playing, Playing::None) {
            for (o, e) in out.iter_mut().zip(extra) {
                *o = soft_limit(i32::from(*o) + i32::from(e));
            }
        }
        if finished {
            match core::mem::replace(&mut self.playing, Playing::None) {
                Playing::Id => self.emit(TxEvent::IdEnd { at_ms: now_ms }),
                Playing::Tone(_) if self.id_after_tone => {
                    self.id_after_tone = false;
                    // Continues straight from the tone, PTT still on.
                    let at = now_ms + u64::from(FRAME_MS);
                    self.start_id(IdKind::AfterTimeout, at);
                }
                _ => {}
            }
        }
        self.set_ptt(want, now_ms);
        want
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    const F: u64 = FRAME_MS as u64;
    const VOICE: Pcm = [1000; FRAME_SAMPLES];

    struct Run {
        tx: Transmitter,
        t: u64,
        ev: Vec<TxEvent>,
        on_frames: u64,
    }

    impl Run {
        fn new(cfg: TxConfig, call: Option<&str>) -> Run {
            Run {
                tx: Transmitter::new(cfg, call.and_then(CwId::new)),
                t: 0,
                ev: Vec::new(),
                on_frames: 0,
            }
        }
        /// `ms` of traffic (or silence), one frame at a time.
        fn run(&mut self, ms: u64, traffic: bool) {
            let mut out = [0; FRAME_SAMPLES];
            for _ in 0..ms / F {
                let on = self.tx.step(self.t, traffic.then_some(&VOICE), &mut out);
                assert!(on || out == [0; FRAME_SAMPLES]);
                self.on_frames += u64::from(on);
                while let Some(e) = self.tx.poll_event() {
                    self.ev.push(e);
                }
                self.t += F;
            }
        }
        fn ptt(&self) -> Vec<(bool, u64)> {
            self.ev
                .iter()
                .filter_map(|e| match e {
                    TxEvent::Ptt { on, at_ms } => Some((*on, *at_ms)),
                    _ => None,
                })
                .collect()
        }
        fn ids(&self) -> Vec<(IdKind, u64)> {
            self.ev
                .iter()
                .filter_map(|e| match e {
                    TxEvent::IdStart { kind, at_ms } => Some((*kind, *at_ms)),
                    _ => None,
                })
                .collect()
        }
    }

    fn id_ms() -> u64 {
        u64::from(CwId::new("N0CALL").unwrap().frames()) * F
    }

    #[test]
    fn no_callsign_never_keys() {
        let mut r = Run::new(TxConfig::default(), None);
        assert!(!r.tx.can_transmit());
        r.run(10_000, true);
        r.run(1_000, false);
        r.run(1_000, true);
        assert_eq!(r.on_frames, 0);
        assert!(r.ptt().is_empty());
        let refused =
            r.ev.iter()
                .filter(|e| matches!(e, TxEvent::Refused { .. }))
                .count();
        assert_eq!(refused, 2, "once per stretch of traffic: {:?}", r.ev);
    }

    #[test]
    fn ptt_follows_traffic_with_hang_time() {
        let mut r = Run::new(TxConfig::default(), Some("N0CALL"));
        r.run(1_000, false);
        assert!(r.ptt().is_empty(), "PTT off at start");
        r.run(2_000, true);
        r.run(2_000, false);
        // On with the first traffic frame, off 500 ms after the last one.
        assert_eq!(r.ptt(), [(true, 1_000), (false, 3_000 - F + 500)]);
    }

    #[test]
    fn timeout_drops_at_180_s_and_rearms_on_unkey() {
        let mut r = Run::new(TxConfig::default(), Some("N0CALL"));
        r.run(1_000, false);
        r.run(250_000, true);
        let p = r.ptt();
        assert_eq!(p, [(true, 1_000), (false, 181_000)], "{:?}", r.ev);
        assert!(r.tx.timed_out());
        assert!(r.ev.contains(&TxEvent::TimedOut { at_ms: 181_000 }));
        // Still held down after a gap shorter than the hang time.
        r.run(200, false);
        r.run(10_000, true);
        assert_eq!(r.ptt().len(), 2);
        // Traffic stops: the timer rearms after the hang time, then the
        // timeout tone and the ID owed go out in one transmission.
        let rearm = r.t - F + 500;
        r.run(30_000, false);
        let p = r.ptt();
        assert_eq!(p.len(), 4, "{p:?}");
        assert_eq!(p[2], (true, rearm));
        assert!(r.ev.contains(&TxEvent::Rearmed { at_ms: rearm }));
        let tone = u64::from(TimeoutTone::total_samples()).div_ceil(160) * F;
        assert_eq!(r.ids(), [(IdKind::AfterTimeout, rearm + tone)]);
        assert_eq!(p[3], (false, rearm + tone + id_ms()));
        assert!(!r.tx.timed_out());
        // Rearmed: new traffic keys again.
        let t = r.t;
        r.run(1_000, true);
        assert_eq!(r.ptt()[4], (true, t));
    }

    #[test]
    fn short_overs_get_an_idle_id_after_the_interval() {
        let mut r = Run::new(TxConfig::default(), Some("N0CALL"));
        r.run(10_000, true);
        r.run(600_000, false);
        // ID 540 s after the first traffic, keyed up on its own.
        assert_eq!(r.ids(), [(IdKind::Idle, 540_000)]);
        // Nothing else: an idle node does not keep identifying.
        r.run(1_200_000, false);
        assert_eq!(r.ids().len(), 1);
        assert_eq!(r.ptt().len(), 4);
    }

    #[test]
    fn polite_id_at_the_tail() {
        let mut r = Run::new(TxConfig::default(), Some("N0CALL"));
        r.run(10_000, true);
        r.run(500_000, false);
        // This over ends 520 s into the cycle, inside the 30 s polite window.
        r.run(10_000, true);
        r.run(60_000, false);
        let ids = r.ids();
        let tail = 520_000 - F + 500;
        assert_eq!(ids, [(IdKind::Polite, tail)], "{:?}", r.ev);
        // Seamless: PTT stayed on from the over into the ID.
        let p = r.ptt();
        assert_eq!(p[2], (true, 510_000));
        assert_eq!(p[3], (false, tail + id_ms()));
    }

    #[test]
    fn long_traffic_is_identified_over_the_top() {
        let cfg = TxConfig {
            tot_ms: 3_600_000,
            ..TxConfig::default()
        };
        let mut r = Run::new(cfg, Some("N0CALL"));
        r.run(1_500_000, true);
        let ids: Vec<u64> = r.ids().iter().map(|i| i.1).collect();
        assert_eq!(ids, [540_000, 1_080_000 + F]);
        assert!(r.ids().iter().all(|i| i.0 == IdKind::OverTraffic));
        // The ID is mixed in: louder than the traffic alone somewhere.
        let mut out = [0; FRAME_SAMPLES];
        let mut t = Transmitter::new(
            TxConfig {
                id_interval_ms: 60_000,
                ..TxConfig::default()
            },
            CwId::new("N0CALL"),
        );
        let mut mixed = false;
        for i in 0..4_000u64 {
            t.step(i * F, Some(&VOICE), &mut out);
            mixed |= out.iter().any(|&v| v != 1000);
        }
        assert!(mixed);
        // Then the traffic ends: one more ID at most 540 s later.
        r.run(600_000, false);
        let last = r.ids().last().unwrap().1;
        assert!(last > 1_500_000 && last <= 1_500_000 + 540_000, "{last}");
    }
}
