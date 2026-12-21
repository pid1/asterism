//! `[radio]`: a simulated radio port, for tests and the conformance harness
//! (TOT-01, ID-01, DTM-01). No host build drives a real radio.
//!
//! [`SimPort`] is an [`AudioPort`] with no hardware: receive audio comes
//! from files and tone generators the control interface queues, one 20 ms
//! frame per tick (silence when nothing is queued, like an idle receiver);
//! every PTT edge is recorded with the node's time, and so is every
//! transmitted frame (up to [`TX_RECORD_FRAMES`]). The port logic itself
//! (squelch, DTMF, timeout timer, station ID) is `asterism-radio`, the same
//! crate a board will use.
//!
//! With `asterism-host --sim-clock` the node's clock stands still until the
//! control command `advance <ms>` moves it, 20 ms per tick, as fast as the
//! machine runs: a 25-minute ID test takes seconds. See [`crate::control`]
//! for the `radio` commands and `talk`.

use std::collections::VecDeque;
use std::f64::consts::PI;
use std::io::Write;
use std::path::Path;

use asterism_core::jitter::{Pcm, FRAME_SAMPLES};
use asterism_core::radio::AudioPort;
use asterism_radio::{IdKind, RadioConfig, RadioEvent, RadioStatus, TxConfig, TxEvent};
use serde::Deserialize;

/// Transmitted frames kept for `radio dump-tx` (40 minutes).
pub const TX_RECORD_FRAMES: usize = 120_000;
/// Receive samples that may be queued (30 minutes).
pub const RX_QUEUE_SAMPLES: usize = 8_000 * 1_800;

/// Which port `[radio]` uses. The host has only the simulated one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PortKind {
    /// [`SimPort`].
    #[default]
    Sim,
}

/// `[radio]` settings (host only). Defaults are the firmware's planned
/// defaults: no callsign (no transmitting), RF commands off, DTMF muted.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RadioSettings {
    /// `"sim"` (the only one).
    #[serde(default)]
    pub port: PortKind,
    /// The station's callsign for the CW ID; transmitting is refused
    /// without one.
    #[serde(default)]
    pub callsign: Option<String>,
    /// Timeout timer, ms (180 000; ASL3 `totime`).
    #[serde(default = "default_timeout")]
    pub timeout_ms: u32,
    /// PTT hang time after the last audio, ms (500).
    #[serde(default = "default_hang")]
    pub hang_ms: u32,
    /// Longest time from transmit activity to the next ID, ms (540 000;
    /// ASL3 `idtime`).
    #[serde(default = "default_id_interval")]
    pub id_interval_ms: u32,
    /// Polite ID window, ms (30 000; ASL3 `politeid`).
    #[serde(default = "default_polite")]
    pub polite_id_ms: u32,
    /// Decoded DTMF may run link commands (false).
    #[serde(default)]
    pub rf_commands: bool,
    /// Keep DTMF off the links (true).
    #[serde(default = "crate::default_true")]
    pub mute_dtmf: bool,
    /// Never key up while the receiver hears someone (true).
    #[serde(default = "crate::default_true")]
    pub half_duplex: bool,
}

fn default_timeout() -> u32 {
    TxConfig::default().tot_ms
}
fn default_hang() -> u32 {
    TxConfig::default().hang_ms
}
fn default_id_interval() -> u32 {
    TxConfig::default().id_interval_ms
}
fn default_polite() -> u32 {
    TxConfig::default().polite_id_ms
}

impl RadioSettings {
    /// The port's settings, checked.
    pub fn radio_config(&self) -> Result<RadioConfig, String> {
        let c = RadioConfig {
            callsign: self.callsign.clone(),
            tx: TxConfig {
                tot_ms: self.timeout_ms,
                hang_ms: self.hang_ms,
                id_interval_ms: self.id_interval_ms,
                polite_id_ms: self.polite_id_ms,
            },
            rf_commands: self.rf_commands,
            mute_dtmf: self.mute_dtmf,
            half_duplex: self.half_duplex,
            ..RadioConfig::default()
        };
        c.check().map_err(|e| format!("[radio] {e}"))?;
        Ok(c)
    }
}

/// The simulated radio. See the module docs.
#[derive(Debug, Default)]
pub struct SimPort {
    rx: VecDeque<i16>,
    ready: bool,
    now_ms: u64,
    ptt: bool,
    /// (time, on) for every [`AudioPort::set_ptt`] call that changed PTT.
    pub edges: Vec<(u64, bool)>,
    tx: Vec<(u64, Pcm)>,
    tx_frames: u64,
    tx_while_off: u64,
}

impl SimPort {
    /// Marks the start of a 20 ms tick at `now_ms`: one receive frame is
    /// due.
    pub fn begin_tick(&mut self, now_ms: u64) {
        self.now_ms = now_ms;
        self.ready = true;
    }

    /// Queues receive audio. False (nothing queued) past
    /// [`RX_QUEUE_SAMPLES`].
    pub fn queue_rx(&mut self, samples: &[i16]) -> bool {
        if self.rx.len() + samples.len() > RX_QUEUE_SAMPLES {
            return false;
        }
        self.rx.extend(samples);
        true
    }

    /// Queues a raw file of 16-bit little-endian 8 kHz mono samples.
    pub fn queue_rx_file(&mut self, path: &Path) -> Result<usize, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let samples: Vec<i16> = bytes
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect();
        if !self.queue_rx(&samples) {
            return Err("receive queue full".into());
        }
        Ok(samples.len())
    }

    /// Queues `ms` of one tone or the sum of two (a DTMF pair), each at
    /// `dbfs` (peak, relative to full scale).
    pub fn queue_rx_tone(&mut self, freqs: &[u32], ms: u32, dbfs: i32) -> Result<usize, String> {
        if freqs.is_empty() || freqs.len() > 2 || freqs.iter().any(|f| !(1..4_000).contains(f)) {
            return Err("one or two frequencies, 1 to 3999 Hz".into());
        }
        if !(-90..=0).contains(&dbfs) || ms > 600_000 {
            return Err("level -90 to 0 dBFS, at most 600000 ms".into());
        }
        let a = 32_767.0 * 10f64.powf(f64::from(dbfs) / 20.0);
        let n = ms as usize * 8;
        let x: Vec<i16> = (0..n)
            .map(|i| {
                let t = i as f64 / 8_000.0;
                let v: f64 = freqs
                    .iter()
                    .map(|f| a * (2.0 * PI * f64::from(*f) * t).sin())
                    .sum();
                v.clamp(-32_768.0, 32_767.0) as i16
            })
            .collect();
        if !self.queue_rx(&x) {
            return Err("receive queue full".into());
        }
        Ok(n)
    }

    /// Samples still queued.
    pub fn rx_queued(&self) -> usize {
        self.rx.len()
    }

    /// PTT now.
    pub fn ptt(&self) -> bool {
        self.ptt
    }

    /// Frames transmitted in all, and how many of them came with PTT off
    /// (always 0: the driver never does that).
    pub fn tx_counts(&self) -> (u64, u64) {
        (self.tx_frames, self.tx_while_off)
    }

    /// Forgets the recorded transmit audio.
    pub fn clear_tx(&mut self) {
        self.tx.clear();
    }

    /// Writes the recorded transmit audio to `path` (16-bit little-endian
    /// 8 kHz) and `path` + `.json`: `[[start_ms, frames], ...]`, one entry
    /// per run of consecutive frames. Returns the frame count.
    pub fn dump_tx(&self, path: &Path) -> Result<usize, String> {
        let err = |e: std::io::Error| format!("{}: {e}", path.display());
        let mut f = std::io::BufWriter::new(std::fs::File::create(path).map_err(err)?);
        let mut runs: Vec<(u64, u64)> = Vec::new();
        for (t, frame) in &self.tx {
            for s in frame {
                f.write_all(&s.to_le_bytes()).map_err(err)?;
            }
            match runs.last_mut() {
                Some((start, n)) if *start + *n * 20 == *t => *n += 1,
                _ => runs.push((*t, 1)),
            }
        }
        f.flush().map_err(err)?;
        let index: Vec<String> = runs.iter().map(|(s, n)| format!("[{s},{n}]")).collect();
        let mut j = path.as_os_str().to_owned();
        j.push(".json");
        std::fs::write(&j, format!("[{}]\n", index.join(","))).map_err(err)?;
        Ok(self.tx.len())
    }
}

impl AudioPort for SimPort {
    fn receive(&mut self) -> Option<Pcm> {
        if !std::mem::take(&mut self.ready) {
            return None;
        }
        let mut f = [0i16; FRAME_SAMPLES];
        for s in f.iter_mut() {
            match self.rx.pop_front() {
                Some(v) => *s = v,
                None => break,
            }
        }
        Some(f)
    }

    fn set_ptt(&mut self, on: bool) {
        if on != self.ptt || self.edges.is_empty() {
            self.edges.push((self.now_ms, on));
        }
        self.ptt = on;
    }

    fn transmit(&mut self, frame: &Pcm) {
        self.tx_frames += 1;
        if !self.ptt {
            self.tx_while_off += 1;
        }
        if self.tx.len() < TX_RECORD_FRAMES {
            self.tx.push((self.now_ms, *frame));
        }
    }
}

/// The `radio {json}` reply of `radio status`.
pub fn status_json(s: &RadioStatus, port: &SimPort, now_ms: u64) -> String {
    let edges: Vec<String> = port
        .edges
        .iter()
        .map(|(t, on)| format!("[{t},{}]", u8::from(*on)))
        .collect();
    let (frames, off) = port.tx_counts();
    format!(
        "{{\"now_ms\":{now_ms},\"leg\":{},\"ptt\":{},\"timed_out\":{},\"can_transmit\":{},\"sending_id\":{},\"id_due_ms\":{},\"rx_open\":{},\"rf_commands\":{},\"rx_queued\":{},\"tx_frames\":{frames},\"tx_frames_ptt_off\":{off},\"edges\":[{}]}}",
        s.leg.0,
        s.ptt,
        s.timed_out,
        s.can_transmit,
        s.sending_id,
        s.id_due_ms.map_or("null".into(), |t| t.to_string()),
        s.rx_open,
        s.rf_commands,
        port.rx_queued(),
        edges.join(",")
    )
}

/// One line for a radio event (`event radio ...` on the control output).
pub fn describe(e: &RadioEvent) -> String {
    match e {
        RadioEvent::Tx(t) => match t {
            TxEvent::Ptt { on, at_ms } => {
                format!("radio ptt {} at={at_ms}", if *on { "on" } else { "off" })
            }
            TxEvent::IdStart { kind, at_ms } => {
                let k = match kind {
                    IdKind::OverTraffic => "over-traffic",
                    IdKind::Idle => "idle",
                    IdKind::Polite => "polite",
                    IdKind::AfterTimeout => "after-timeout",
                };
                format!("radio id start kind={k} at={at_ms}")
            }
            TxEvent::IdEnd { at_ms } => format!("radio id end at={at_ms}"),
            TxEvent::TimedOut { at_ms } => format!("radio timeout at={at_ms}"),
            TxEvent::Rearmed { at_ms } => format!("radio rearmed at={at_ms}"),
            TxEvent::Refused { at_ms } => {
                format!("radio transmit refused (no callsign) at={at_ms}")
            }
        },
        RadioEvent::RxOpen { at_ms } => format!("radio rx open at={at_ms}"),
        RadioEvent::RxClosed { at_ms } => format!("radio rx closed at={at_ms}"),
        RadioEvent::RxRejected { at_ms } => format!("radio rx rejected at={at_ms}"),
        RadioEvent::Digit { digit, at_ms } => format!("radio dtmf {digit} at={at_ms}"),
    }
}

/// The `talk` command's test source: a local leg that sends a 1 kHz tone
/// at −16 dBFS into the bridge until a given time, so the radio (and any
/// other leg) has bridge audio to transmit without an IAX2 peer, on the
/// simulated clock too.
#[derive(Debug)]
pub struct Talker {
    /// Its bridge leg.
    pub leg: asterism_core::LegId,
    until_ms: u64,
    phase: usize,
}

/// One cycle of 1 kHz at 8 kHz, peak 5 193 (−16 dBFS).
const TALK_CYCLE: [i16; 8] = [0, 3672, 5193, 3672, 0, -3672, -5193, -3672];

impl Talker {
    /// A talker on `leg`, silent.
    pub fn new(leg: asterism_core::LegId) -> Talker {
        Talker {
            leg,
            until_ms: 0,
            phase: 0,
        }
    }

    /// Talks from `now_ms` for `ms`.
    pub fn talk(&mut self, now_ms: u64, ms: u64) {
        self.until_ms = now_ms + ms;
    }

    /// The frame to push at `now_ms`, if talking.
    pub fn frame(&mut self, now_ms: u64) -> Option<Pcm> {
        if now_ms >= self.until_ms {
            return None;
        }
        let f = std::array::from_fn(|i| TALK_CYCLE[(self.phase + i) % 8]);
        self.phase = (self.phase + FRAME_SAMPLES) % 8;
        Some(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings() {
        let s: RadioSettings = toml::from_str("callsign = \"N0CALL\"").unwrap();
        let c = s.radio_config().unwrap();
        assert_eq!(c.tx, TxConfig::default());
        assert!(!c.rf_commands && c.mute_dtmf && c.half_duplex);
        let s: RadioSettings = toml::from_str("").unwrap();
        assert_eq!(s.radio_config().unwrap().callsign, None);
        let s: RadioSettings = toml::from_str("callsign = \"N0 CALL\"").unwrap();
        assert!(s.radio_config().is_err());
        let s: RadioSettings = toml::from_str("timeout_ms = 5").unwrap();
        assert!(s.radio_config().is_err());
        assert!(toml::from_str::<RadioSettings>("port = \"k1\"").is_err());
        assert!(toml::from_str::<RadioSettings>("bogus = 1").is_err());
    }

    #[test]
    fn sim_port_frames_edges_and_dump() {
        let mut p = SimPort::default();
        assert!(p.receive().is_none(), "nothing before the first tick");
        p.queue_rx_tone(&[1000], 30, -6).unwrap();
        assert_eq!(p.rx_queued(), 240);
        p.begin_tick(0);
        let f = p.receive().unwrap();
        assert!(f.iter().any(|v| v.unsigned_abs() > 10_000));
        assert!(p.receive().is_none(), "one frame per tick");
        p.begin_tick(20);
        let f = p.receive().unwrap();
        assert!(f[..80].iter().any(|&v| v != 0) && f[80..].iter().all(|&v| v == 0));
        p.set_ptt(false);
        p.set_ptt(true);
        p.transmit(&[1; FRAME_SAMPLES]);
        p.begin_tick(40);
        p.transmit(&[2; FRAME_SAMPLES]);
        p.begin_tick(100);
        p.transmit(&[3; FRAME_SAMPLES]);
        p.set_ptt(false);
        assert_eq!(p.edges, [(20, false), (20, true), (100, false)]);
        let dir = std::env::temp_dir().join(format!("asterism-sim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tx.raw");
        assert_eq!(p.dump_tx(&path).unwrap(), 3);
        assert_eq!(std::fs::read(&path).unwrap().len(), 3 * 320);
        let idx = std::fs::read_to_string(dir.join("tx.raw.json")).unwrap();
        assert_eq!(idx.trim(), "[[20,2],[100,1]]");
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(p.queue_rx_tone(&[], 10, -6).is_err());
        assert!(p.queue_rx_tone(&[1000], 10, 3).is_err());
    }

    #[test]
    fn talker() {
        let mut t = Talker::new(asterism_core::LegId(5));
        assert!(t.frame(0).is_none());
        t.talk(100, 40);
        assert!(t.frame(100).is_some() && t.frame(120).is_some());
        assert!(t.frame(140).is_none());
    }
}
