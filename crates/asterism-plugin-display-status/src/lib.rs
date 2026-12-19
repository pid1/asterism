//! # asterism-plugin-display-status
//!
//! The node's status screen for a small 1-bit panel, kept apart from any
//! panel driver so the same code renders on the device and on a desktop:
//!
//! - [`render`] draws a [`Status`] (this node, its network state and its
//!   legs, built from the core's [`StatusSnapshot`] and a few platform
//!   facts) into a 296 x 128 [`Framebuffer`];
//! - [`RefreshPolicy`] decides when an e-ink panel should refresh, and
//!   whether partially or fully;
//! - [`StatusDisplay`] puts the two together and remembers which leg was
//!   last heard: give it `(now, status)` as often as you like and it
//!   answers with nothing to do, or a refresh and the frame to show.
//!
//! It does no I/O; the platform owns the panel (on the Heltec Vision
//! Master E290, `firmware/asterism-plugin-display-e290`).
//!
//! The screen shows state, not age: who was last heard, never how long
//! ago. Status is never shown by shade alone: each state has a word and a
//! symbol.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

pub mod framebuffer;
pub mod policy;
mod render;
pub mod scene;

use alloc::string::String;
use alloc::vec::Vec;

use asterism_core::{LegKind, LegRole, StatusSnapshot};

pub use framebuffer::Framebuffer;
pub use policy::{RefreshKind, RefreshPolicy, Urgency};
pub use render::render;

/// How the node stands with AllStarLink's registration server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Registration {
    /// The server accepted the last registration.
    Registered,
    /// Not (yet) registered: no node password, the first attempt is still
    /// running, or the server refused it.
    NotRegistered,
    /// The registration server could not be reached.
    NoNetwork,
}

/// A leg's audio mode, as in AllStarLink link lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// `T`: transceive.
    Transceive,
    /// `R`: receive only (monitor).
    Monitor,
}

/// One connected leg.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leg {
    /// Node number or client name.
    pub name: String,
    /// Transceive or monitor.
    pub mode: Mode,
    /// The leg is talking.
    pub rx_keyed: bool,
    /// We are sending it audio.
    pub tx_keyed: bool,
}

impl Leg {
    /// The up legs of a core snapshot, sorted by name so the screen does
    /// not change when only their order does. Legs still connecting are
    /// left out.
    pub fn from_snapshot(snapshot: &StatusSnapshot) -> Vec<Leg> {
        let mut legs: Vec<Leg> = snapshot
            .legs
            .iter()
            .map(|l| Leg {
                name: match l.kind {
                    Some(LegKind::Node | LegKind::Client) => l.id.clone(),
                    None => String::from("local"),
                },
                mode: match l.role {
                    LegRole::Transceive => Mode::Transceive,
                    LegRole::MonitorOnly => Mode::Monitor,
                },
                rx_keyed: l.rx_keyed,
                tx_keyed: l.tx_keyed,
            })
            .collect();
        legs.sort_by(|a, b| a.name.cmp(&b.name));
        legs
    }
}

/// What the node is doing, as far as the screen is concerned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// No Wi-Fi or node settings: the node cannot start.
    NotProvisioned,
    /// Booting and joining Wi-Fi.
    Starting,
    /// Not connected to Wi-Fi.
    NoWifi,
    /// Bluetooth pairing: the passkey to type into the client, in the
    /// largest type that fits, with one line of instruction.
    Passkey(Passkey),
    /// Settings sent over Bluetooth are being saved; the board restarts
    /// with them in a moment.
    Saved,
    /// A Bluetooth setup window is open: what the board advertises as,
    /// for the person to find it in the setup page or client.
    Bluetooth {
        /// The advertised name, e.g. `Asterism-1A2B`.
        name: String,
    },
    /// On the network.
    Online {
        /// Registration state.
        registration: Registration,
        /// This node's address on the local network, as text.
        address: String,
        /// The web UI is running: the screen shows a QR code of its
        /// address (`HTTP://` and `address`).
        web_ui: bool,
        /// Connected legs.
        legs: Vec<Leg>,
    },
}

/// A Bluetooth pairing passkey: six digits. Its `Debug` output hides
/// them and [`scene::describe`] leaves them out, so a passkey never
/// reaches a log line.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Passkey([u8; 6]);

impl Passkey {
    /// From a value 0 to 999999 (higher values are reduced modulo 10^6).
    pub fn new(value: u32) -> Passkey {
        let mut d = [0u8; 6];
        let mut v = value % 1_000_000;
        for x in d.iter_mut().rev() {
            *x = (v % 10) as u8;
            v /= 10;
        }
        Passkey(d)
    }

    /// The six digits as text.
    pub fn text(&self) -> String {
        self.0.iter().map(|d| char::from(b'0' + d)).collect()
    }
}

impl core::fmt::Debug for Passkey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Passkey(******)")
    }
}

/// Everything the screen shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// The owner's callsign, if configured.
    pub callsign: Option<String>,
    /// This node's number, if configured.
    pub node_number: Option<String>,
    /// What the node is doing.
    pub state: State,
}

impl Status {
    /// True while any leg is keyed in either direction.
    pub fn keyed(&self) -> bool {
        match &self.state {
            State::Online { legs, .. } => legs.iter().any(|l| l.rx_keyed || l.tx_keyed),
            _ => false,
        }
    }
}

/// The status screen of one panel: tracks the last heard leg, renders, and
/// applies the [`RefreshPolicy`].
#[derive(Debug, Clone, Default)]
pub struct StatusDisplay {
    policy: RefreshPolicy,
    last_heard: Option<String>,
    /// The kind of screen last refreshed (starting, online, passkey...).
    shown_kind: Option<core::mem::Discriminant<State>>,
}

impl StatusDisplay {
    /// A panel whose contents are unknown; nobody heard yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// The same, with partial refreshes between full ones
    /// ([`RefreshPolicy::with_partial`]): only for a panel whose partial
    /// refresh has been seen to change the glass.
    pub fn with_partial() -> Self {
        StatusDisplay {
            policy: RefreshPolicy::with_partial(),
            ..Self::default()
        }
    }

    /// The name of the leg most recently seen talking.
    pub fn last_heard(&self) -> Option<&str> {
        self.last_heard.as_deref()
    }

    /// Takes the latest status at `now_ms` (a monotonic clock). Returns the
    /// refresh to perform and the frame to show, or `None` if the panel
    /// should be left alone. Call it about once a second: a keyup shorter
    /// than the interval between calls is not seen as last heard.
    pub fn update(&mut self, now_ms: u64, status: &Status) -> Option<(RefreshKind, &Framebuffer)> {
        if let State::Online { legs, .. } = &status.state {
            if let Some(talker) = legs.iter().find(|l| l.rx_keyed) {
                if self.last_heard.as_deref() != Some(talker.name.as_str()) {
                    self.last_heard = Some(talker.name.clone());
                }
            }
        }
        let frame = render(status, self.last_heard.as_deref());
        // The passkey or the Bluetooth setup screen appearing or going is
        // shown at once (pairing gives the person 30 s, and a full refresh
        // takes 3.3 of them); another
        // kind of screen (the node coming online, Wi-Fi lost) within 5 s;
        // changes within one wait for the rate limit (see `policy`).
        let screen = core::mem::discriminant(&status.state);
        let passkey = core::mem::discriminant(&State::Passkey(Passkey::new(0)));
        let bluetooth = core::mem::discriminant(&State::Bluetooth {
            name: String::new(),
        });
        let saved = core::mem::discriminant(&State::Saved);
        let urgent = |k| k == passkey || k == bluetooth || k == saved;
        let urgency = if urgent(screen) || self.shown_kind.is_some_and(urgent) {
            Urgency::Immediate
        } else if self.shown_kind != Some(screen) {
            Urgency::NewScreen
        } else {
            Urgency::Normal
        };
        let kind = self
            .policy
            .decide_with(now_ms, &frame, status.keyed(), urgency)?;
        self.shown_kind = Some(screen);
        self.policy.shown().map(|f| (kind, f))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;

    fn online(legs: Vec<Leg>) -> Status {
        Status {
            callsign: Some("N0CALL".into()),
            node_number: Some("123456".into()),
            state: State::Online {
                registration: Registration::Registered,
                address: "192.0.2.10".into(),
                web_ui: true,
                legs,
            },
        }
    }

    fn leg(name: &str, rx_keyed: bool) -> Leg {
        Leg {
            name: name.to_string(),
            mode: Mode::Transceive,
            rx_keyed,
            tx_keyed: false,
        }
    }

    #[test]
    fn last_heard_follows_the_talker_and_stays_after_unkey() {
        let mut d = StatusDisplay::new();
        assert_eq!(d.last_heard(), None);
        d.update(0, &online(vec![leg("1999", false), leg("1998", true)]));
        assert_eq!(d.last_heard(), Some("1998"));
        d.update(1_000, &online(vec![leg("1999", false)]));
        assert_eq!(d.last_heard(), Some("1998"));
        d.update(2_000, &online(vec![leg("1999", true)]));
        assert_eq!(d.last_heard(), Some("1999"));
    }

    #[test]
    fn update_holds_back_while_keyed_then_shows_the_last_heard_leg() {
        let mut d = StatusDisplay::new();
        let (kind, _) = d.update(0, &online(vec![leg("1999", false)])).unwrap();
        assert_eq!(kind, RefreshKind::Full);
        let first = render(&online(vec![leg("1999", false)]), None);
        assert!(d.update(10_000, &online(vec![leg("1999", true)])).is_none());
        // Same kind of screen: held for the full-refresh rate limit.
        assert!(d
            .update(11_000, &online(vec![leg("1999", false)]))
            .is_none());
        let (kind, frame) = d.update(30_000, &online(vec![leg("1999", false)])).unwrap();
        // Full: partial refreshes are off by default (policy module notes).
        assert_eq!(kind, RefreshKind::Full);
        assert_ne!(frame, &first);
        assert_eq!(
            frame,
            &render(&online(vec![leg("1999", false)]), Some("1999"))
        );
    }

    #[test]
    fn a_new_kind_of_screen_is_shown_within_five_seconds() {
        let mut d = StatusDisplay::new();
        let starting = Status {
            callsign: None,
            node_number: Some("123456".into()),
            state: State::Starting,
        };
        assert!(d.update(0, &starting).is_some());
        // The node comes online 5 s later: shown at once.
        assert!(d.update(5_000, &online(vec![])).is_some());
        // Wi-Fi lost 5 s after that: shown at once, and back 5 s later.
        let lost = Status {
            callsign: None,
            node_number: Some("123456".into()),
            state: State::NoWifi,
        };
        assert!(d.update(10_000, &lost).is_some());
        assert!(d.update(15_000, &online(vec![])).is_some());
        // A change within the online screen waits.
        assert!(d
            .update(20_000, &online(vec![leg("1999", false)]))
            .is_none());
    }

    #[test]
    fn the_passkey_appears_and_goes_at_once() {
        let mut d = StatusDisplay::new();
        assert!(d.update(0, &online(vec![])).is_some());
        // A passkey 5 s later: shown at once, and gone 5 s after that.
        let pairing = Status {
            callsign: None,
            node_number: None,
            state: State::Passkey(Passkey::new(123_456)),
        };
        assert!(d.update(5_000, &pairing).is_some());
        assert!(d.update(10_000, &online(vec![])).is_some());
        // The passkey waits for no interval: right after any refresh, and
        // going again right after.
        assert!(d.update(10_001, &pairing).is_some());
        assert!(d.update(10_002, &online(vec![])).is_some());
        // A change within the online screen still waits.
        assert!(d
            .update(15_000, &online(vec![leg("1999", false)]))
            .is_none());
    }

    #[test]
    fn status_keyed_counts_both_directions() {
        let mut l = leg("1999", false);
        assert!(!online(vec![l.clone()]).keyed());
        l.tx_keyed = true;
        assert!(online(vec![l]).keyed());
        let s = Status {
            callsign: None,
            node_number: None,
            state: State::NoWifi,
        };
        assert!(!s.keyed());
    }

    #[test]
    fn legs_from_an_idle_core_snapshot() {
        let node = asterism_core::Node::new(
            asterism_core::NodeConfig {
                node_number: "123456".into(),
                ..asterism_core::NodeConfig::default()
            },
            asterism_core::DenyAll,
            asterism_core::token::TokenKey::new([7; 32]),
            1,
        );
        assert!(Leg::from_snapshot(&node.snapshot()).is_empty());
    }
}
