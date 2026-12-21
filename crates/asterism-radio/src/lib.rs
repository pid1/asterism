//! # asterism-radio: a radio port on the bridge
//!
//! Turns a radio interface ([`AudioPort`], from `asterism-core`) into a leg
//! of the node's bridge (issues #33 to #37, #39). Sans-IO, `no_std` +
//! `alloc`, no `unsafe`, integer arithmetic only: the platform calls
//! [`Radio::tick`] right after [`Node::tick`] every 20 ms and the radio
//! polls the port.
//!
//! ## Receive
//!
//! Every receive frame goes, in order, through:
//!
//! 1. the **DTMF decoder** (`asterism-dsp-dtmf`). Decoded digits go to the
//!    node's command handler for the radio's leg ([`Node::local_dtmf`]),
//!    the same collector IAX2 DTMF feeds. **Commands from RF are off by
//!    default** ([`RadioConfig::rf_commands`]): anyone in range can send
//!    DTMF, so digits are only reported until the owner turns commands on.
//!    With the port's squelch line closed the decoder is reset and fed
//!    nothing.
//! 2. **DTMF muting** ([`RadioConfig::mute_dtmf`], on by default): one frame
//!    (20 ms) of delay, and frames with a tone are replaced by silence, so
//!    no DTMF reaches the links.
//! 3. the **software squelch** (`asterism-dsp-cos`), gated by the port's
//!    squelch line when it has one. Frames it releases are pushed to the
//!    radio's local leg, which keys the bridge.
//!
//! ## Transmit
//!
//! What the bridge sends the radio's leg (other legs talking,
//! announcements for it) is *traffic* for the [`tx::Transmitter`]: PTT with
//! a hang time, the timeout timer, station ID in CW
//! (`asterism-plugin-id-cw`) and the callsign gate. See [`tx`] for the
//! rules. **Nothing is transmitted until a callsign is set**
//! ([`RadioConfig::callsign`]), and PTT is off from the first call.
//!
//! The receive path keeps running while PTT is on (a simplex radio hears
//! nothing then). By default the port is half duplex: it never keys up while
//! the receiver hears someone ([`RadioConfig::half_duplex`]).
//!
//! ## Use
//!
//! ```
//! use asterism_core::{DenyAll, Node, NodeConfig, Transmit};
//! use asterism_core::jitter::Pcm;
//! use asterism_core::radio::AudioPort;
//! use asterism_core::token::TokenKey;
//! use asterism_radio::{Radio, RadioConfig};
//!
//! struct Port; // a board's codec and PTT line
//! impl AudioPort for Port {
//!     fn receive(&mut self) -> Option<Pcm> { None }
//!     fn set_ptt(&mut self, _on: bool) {}
//!     fn transmit(&mut self, _frame: &Pcm) {}
//! }
//! struct Udp;
//! impl Transmit for Udp {
//!     fn send(&mut self, _to: core::net::SocketAddr, _d: &[u8]) {}
//! }
//!
//! let mut node = Node::new(NodeConfig::default(), DenyAll, TokenKey::new([1; 32]), 1);
//! let cfg = RadioConfig { callsign: Some("N0CALL".into()), ..RadioConfig::default() };
//! let mut radio = Radio::new(&mut node, &cfg).expect("valid settings, room on the bridge");
//! let (mut port, mut udp) = (Port, Udp);
//! for now_ms in (0..1_000).step_by(20) {
//!     node.tick(now_ms, &mut udp);
//!     radio.tick(&mut node, &mut port, now_ms, &mut udp);
//!     while let Some(_event) = radio.poll_event() {}
//! }
//! ```

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

pub mod tone;
pub mod tx;

use alloc::collections::VecDeque;
use alloc::string::String;

use asterism_core::jitter::{Pcm, FRAME_MS};
use asterism_core::node::MAX_CATCH_UP_FRAMES;
pub use asterism_core::radio::AudioPort;
use asterism_core::{Auth, LegId, Node, Transmit};
use asterism_dsp_cos::{Cos, Gates, Output};
use asterism_dsp_dtmf::{Decoder, FrameReport, LinkMute};
use asterism_plugin_id_cw::{valid_callsign, CwId};

pub use tx::{IdKind, Transmitter, TxConfig, TxEvent};

/// Events queued before the oldest is dropped.
const EVENT_CAP: usize = 64;

/// Radio port settings. [`RadioConfig::default`] is the conservative
/// default: no callsign (so no transmitting), RF commands off, DTMF muted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RadioConfig {
    /// The station's callsign, sent as the CW ID. `None`: transmitting is
    /// refused.
    pub callsign: Option<String>,
    /// PTT, timeout timer and ID timing.
    pub tx: TxConfig,
    /// Decoded DTMF may run link commands (false).
    pub rf_commands: bool,
    /// Keep DTMF off the links (true).
    pub mute_dtmf: bool,
    /// Software squelch settings.
    pub cos: asterism_dsp_cos::Config,
    /// Half duplex (true): never key up while the receiver hears someone
    /// (the squelch line, or the software squelch with a burst pending or
    /// open). Link audio that arrives meanwhile is dropped. False: transmit
    /// whenever there is link audio, for a full-duplex (repeater) port.
    pub half_duplex: bool,
}

impl Default for RadioConfig {
    fn default() -> Self {
        RadioConfig {
            callsign: None,
            tx: TxConfig::default(),
            rf_commands: false,
            mute_dtmf: true,
            cos: asterism_dsp_cos::Config::default(),
            half_duplex: true,
        }
    }
}

/// Limits [`RadioConfig::check`] enforces, ms.
pub mod limits {
    /// Timeout timer: 10 s to 30 minutes.
    pub const TOT_MS: core::ops::RangeInclusive<u32> = 10_000..=1_800_000;
    /// Hang time: up to 10 s.
    pub const HANG_MS: core::ops::RangeInclusive<u32> = 0..=10_000;
    /// ID interval: 60 s to 600 s (US rules ask for an ID at least every
    /// ten minutes).
    pub const ID_INTERVAL_MS: core::ops::RangeInclusive<u32> = 60_000..=600_000;
}

/// Why [`RadioConfig::check`] refused a setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    /// Not letters, digits and `/` with a letter and a digit, 3 to 16 long.
    Callsign,
    /// `tx.tot_ms` outside [`limits::TOT_MS`].
    Timeout,
    /// `tx.hang_ms` outside [`limits::HANG_MS`].
    Hang,
    /// `tx.id_interval_ms` outside [`limits::ID_INTERVAL_MS`].
    IdInterval,
    /// `tx.polite_id_ms` not below the ID interval.
    PoliteId,
    /// The squelch settings.
    Cos(asterism_dsp_cos::ConfigError),
    /// The bridge has no room for the radio's leg.
    BridgeFull,
}

impl core::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ConfigError::Callsign => {
                f.write_str("callsign must be 3 to 16 letters, digits and /, with a digit")
            }
            ConfigError::Timeout => f.write_str("timeout timer must be 10 to 1800 s"),
            ConfigError::Hang => f.write_str("hang time must be 0 to 10000 ms"),
            ConfigError::IdInterval => f.write_str("ID interval must be 60 to 600 s"),
            ConfigError::PoliteId => f.write_str("polite ID window must be below the ID interval"),
            ConfigError::Cos(e) => write!(f, "squelch settings: {e:?}"),
            ConfigError::BridgeFull => f.write_str("no room on the bridge for the radio"),
        }
    }
}

impl RadioConfig {
    /// Checks every setting.
    pub fn check(&self) -> Result<(), ConfigError> {
        if self.callsign.as_deref().is_some_and(|c| !valid_callsign(c)) {
            return Err(ConfigError::Callsign);
        }
        let t = &self.tx;
        if !limits::TOT_MS.contains(&t.tot_ms) {
            return Err(ConfigError::Timeout);
        }
        if !limits::HANG_MS.contains(&t.hang_ms) {
            return Err(ConfigError::Hang);
        }
        if !limits::ID_INTERVAL_MS.contains(&t.id_interval_ms) {
            return Err(ConfigError::IdInterval);
        }
        if t.polite_id_ms >= t.id_interval_ms {
            return Err(ConfigError::PoliteId);
        }
        Cos::<{ asterism_dsp_cos::DEFAULT_RING_FRAMES }>::new(self.cos)
            .map(|_| ())
            .map_err(ConfigError::Cos)
    }
}

/// Something the platform may log or show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RadioEvent {
    /// From the transmitter.
    Tx(TxEvent),
    /// The squelch opened: receive audio is going to the links.
    RxOpen {
        /// Platform time, ms.
        at_ms: u64,
    },
    /// The squelch closed.
    RxClosed {
        /// Platform time, ms.
        at_ms: u64,
    },
    /// A burst too short to pass the kerchunk filter was dropped.
    RxRejected {
        /// Platform time, ms.
        at_ms: u64,
    },
    /// A DTMF digit decoded from receive audio (also reported by the node
    /// as `Event::Dtmf` on the radio's leg).
    Digit {
        /// The digit.
        digit: char,
        /// Platform time, ms.
        at_ms: u64,
    },
}

/// A point-in-time view for status pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RadioStatus {
    /// The radio's bridge leg.
    pub leg: LegId,
    /// PTT on.
    pub ptt: bool,
    /// The timeout timer holds PTT down.
    pub timed_out: bool,
    /// A callsign is set (transmitting is possible).
    pub can_transmit: bool,
    /// The ID is being sent.
    pub sending_id: bool,
    /// When the next ID is due, if one is owed.
    pub id_due_ms: Option<u64>,
    /// The squelch is open.
    pub rx_open: bool,
    /// Decoded DTMF may run commands.
    pub rf_commands: bool,
}

/// A radio port on the bridge. See the crate docs.
#[derive(Debug)]
pub struct Radio {
    leg: LegId,
    cos: Cos,
    dtmf: Decoder,
    mute: LinkMute,
    mute_dtmf: bool,
    rf_commands: bool,
    tx: Transmitter,
    half_duplex: bool,
    /// The port's squelch line at the last receive.
    squelch: Option<bool>,
    next_frame_ms: Option<u64>,
    port_ptt: Option<bool>,
    events: VecDeque<RadioEvent>,
}

impl Radio {
    /// Checks `cfg` and adds the radio's local leg to `node`, with DTMF
    /// commands allowed only if [`RadioConfig::rf_commands`] is set.
    pub fn new<A: Auth>(node: &mut Node<A>, cfg: &RadioConfig) -> Result<Radio, ConfigError> {
        cfg.check()?;
        let cos = Cos::new(cfg.cos).map_err(ConfigError::Cos)?;
        let id = cfg.callsign.as_deref().and_then(CwId::new);
        let leg = node.add_local_leg().ok_or(ConfigError::BridgeFull)?;
        node.set_may_command(leg, cfg.rf_commands);
        Ok(Radio {
            leg,
            cos,
            dtmf: Decoder::new(),
            mute: LinkMute::new(),
            mute_dtmf: cfg.mute_dtmf,
            rf_commands: cfg.rf_commands,
            tx: Transmitter::new(cfg.tx, id),
            half_duplex: cfg.half_duplex,
            squelch: None,
            next_frame_ms: None,
            port_ptt: None,
            events: VecDeque::new(),
        })
    }

    /// The radio's bridge leg.
    pub fn leg(&self) -> LegId {
        self.leg
    }

    /// The transmitter (for status).
    pub fn transmitter(&self) -> &Transmitter {
        &self.tx
    }

    /// A status view.
    pub fn status(&self) -> RadioStatus {
        RadioStatus {
            leg: self.leg,
            ptt: self.port_ptt == Some(true),
            timed_out: self.tx.timed_out(),
            can_transmit: self.tx.can_transmit(),
            sending_id: self.tx.sending_id(),
            id_due_ms: self.tx.id_due_ms(),
            rx_open: self.cos.is_open(),
            rf_commands: self.rf_commands,
        }
    }

    /// The oldest event, if any.
    pub fn poll_event(&mut self) -> Option<RadioEvent> {
        self.events.pop_front()
    }

    fn emit(&mut self, e: RadioEvent) {
        if self.events.len() >= EVENT_CAP {
            self.events.pop_front();
        }
        self.events.push_back(e);
    }

    /// Runs the port: receive audio into the bridge, then the bridge's audio
    /// out with PTT. Call right after [`Node::tick`], every 20 ms.
    pub fn tick<A: Auth>(
        &mut self,
        node: &mut Node<A>,
        port: &mut dyn AudioPort,
        now_ms: u64,
        out: &mut dyn Transmit,
    ) {
        if self.port_ptt.is_none() {
            // PTT off before anything else.
            port.set_ptt(false);
            self.port_ptt = Some(false);
        }
        self.receive(node, port, now_ms, out);
        self.transmit(node, port, now_ms);
    }

    fn receive<A: Auth>(
        &mut self,
        node: &mut Node<A>,
        port: &mut dyn AudioPort,
        now_ms: u64,
        out: &mut dyn Transmit,
    ) {
        let squelch = port.squelch();
        self.squelch = squelch;
        let gates = Gates {
            squelch,
            tone: None,
        };
        while let Some(frame) = port.receive() {
            let report = if squelch == Some(false) {
                self.dtmf.reset();
                FrameReport::default()
            } else {
                self.dtmf.push(&frame)
            };
            if let Some(d) = report.digit {
                self.emit(RadioEvent::Digit {
                    digit: d.digit,
                    at_ms: now_ms,
                });
                node.local_dtmf(now_ms, self.leg, d.digit, out);
            }
            let to_links: Pcm = if self.mute_dtmf {
                self.mute.push(&frame, report.tone)
            } else {
                frame
            };
            let mut pending: [Option<RadioEvent>; 3] = [None; 3];
            let mut n = 0;
            for o in self.cos.push(&to_links, gates) {
                match o {
                    Output::Frame(pcm) => {
                        node.local_push(self.leg, pcm);
                    }
                    Output::Event(e) => {
                        let ev = match e {
                            asterism_dsp_cos::Event::Opened => RadioEvent::RxOpen { at_ms: now_ms },
                            asterism_dsp_cos::Event::Closed => {
                                RadioEvent::RxClosed { at_ms: now_ms }
                            }
                            asterism_dsp_cos::Event::Rejected => {
                                RadioEvent::RxRejected { at_ms: now_ms }
                            }
                        };
                        if let Some(slot) = pending.get_mut(n) {
                            *slot = Some(ev);
                            n += 1;
                        }
                    }
                }
            }
            for e in pending.into_iter().flatten() {
                self.emit(e);
            }
        }
    }

    /// Half duplex: the receiver hears someone (the squelch line says so,
    /// or the software squelch has a burst pending or open).
    fn channel_busy(&self) -> bool {
        self.half_duplex
            && (self.squelch == Some(true) || self.cos.phase() != asterism_dsp_cos::Phase::Idle)
    }

    fn transmit<A: Auth>(&mut self, node: &mut Node<A>, port: &mut dyn AudioPort, now_ms: u64) {
        let busy = self.channel_busy();
        self.tx.set_channel_busy(busy);
        let step = u64::from(FRAME_MS);
        let mut next = self.next_frame_ms.unwrap_or(now_ms);
        let mut n = 0;
        while now_ms >= next && n < MAX_CATCH_UP_FRAMES {
            let traffic = node.local_pull(self.leg);
            let mut frame = [0i16; asterism_core::jitter::FRAME_SAMPLES];
            let ptt = self.tx.step(next, traffic.as_ref(), &mut frame);
            if self.port_ptt != Some(ptt) {
                port.set_ptt(ptt);
                self.port_ptt = Some(ptt);
            }
            if ptt {
                port.transmit(&frame);
            }
            while let Some(e) = self.tx.poll_event() {
                self.emit(RadioEvent::Tx(e));
            }
            next += step;
            n += 1;
        }
        if now_ms >= next {
            next = now_ms + step;
        }
        self.next_frame_ms = Some(next);
    }
}

#[cfg(test)]
mod tests;
