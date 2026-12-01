//! What the open status page shows. Nothing here is a secret: the
//! registration state and the address the registration server saw, the
//! node's links with their modes, and the node's counters.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use asterism_core::node::NodeCounters;
use asterism_core::{LegKind, LegRole, StatusSnapshot};
use asterism_plugin_reg_asl_http::RegState;

/// Registration with AllStarLink, as the page shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Registration {
    /// No node password: the node runs unregistered.
    NoPassword,
    /// This build does not register (`asterism-host`).
    NotSupported,
    /// The first attempt has not finished.
    Pending,
    /// Registered; the address and port the server saw, if it said.
    Registered {
        /// `ip` or `ip:port`.
        address: Option<String>,
    },
    /// The last attempt failed.
    Failed {
        /// Why (the platform's description; never holds secrets).
        reason: String,
    },
}

impl Registration {
    /// From the registration thread's state; `None` when no node password
    /// is configured.
    pub fn from_state(state: Option<&RegState>) -> Self {
        match state {
            None => Registration::NoPassword,
            Some(RegState::Unregistered) => Registration::Pending,
            Some(RegState::Registered(p)) => Registration::Registered {
                address: Some(match p.port {
                    Some(port) => match p.ip {
                        core::net::IpAddr::V6(v6) => alloc::format!("[{v6}]:{port}"),
                        ip => alloc::format!("{ip}:{port}"),
                    },
                    None => p.ip.to_string(),
                }),
            },
            Some(RegState::Failed(reason)) => Registration::Failed {
                reason: reason.to_string(),
            },
        }
    }
}

/// What kind of leg a link is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    /// A node link we placed.
    NodeOut,
    /// A node link that came in.
    NodeIn,
    /// An IAX client (test client or web login).
    Client,
    /// A local leg (echo test).
    Local,
}

/// One link on the status page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// Node number or client name.
    pub name: String,
    /// Kind.
    pub kind: LinkKind,
    /// Transceive (`true`) or monitor only.
    pub transceive: bool,
    /// The link is talking to us.
    pub receiving: bool,
    /// We are sending it audio.
    pub sending: bool,
    /// Its jitter buffer (`None` for a local leg).
    pub jitter: Option<Jitter>,
}

/// A link's jitter buffer, as the status page shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Jitter {
    /// Current target playout delay, milliseconds.
    pub target_ms: u32,
    /// Frames that arrived too late (or duplicated, or overflowed).
    pub late: u32,
    /// Frames lost.
    pub lost: u32,
    /// Frames of concealment audio played.
    pub concealed: u32,
    /// Frames dropped to shorten the delay.
    pub dropped: u32,
}

/// Everything on the status page.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StatusView {
    /// This node's number.
    pub node_number: Option<String>,
    /// The owner's callsign.
    pub callsign: Option<String>,
    /// Registration; `None` before the node has started.
    pub registration: Option<Registration>,
    /// The node's address on this network.
    pub lan_address: Option<String>,
    /// IAX2 port.
    pub iax_port: u16,
    /// Up links, sorted by name.
    pub links: Vec<Link>,
    /// Node numbers of links still being set up.
    pub connecting: Vec<String>,
    /// The node's counters; `None` until it has published a snapshot.
    pub counters: Option<NodeCounters>,
    /// Settings the node could not use at start (disabled accounts,
    /// refused node lists).
    pub config_problems: u32,
    /// The node refuses new calls and links (maintenance).
    pub refusing_new: bool,
    /// What holds the maintenance lock ("a firmware update"), when known.
    pub maintenance: Option<String>,
}

impl StatusView {
    /// Fills links, connecting links and counters from the core's
    /// snapshot.
    pub fn with_snapshot(mut self, snapshot: &StatusSnapshot) -> Self {
        let mut links: Vec<Link> = snapshot
            .legs
            .iter()
            .map(|l| Link {
                name: match l.kind {
                    Some(_) => l.id.clone(),
                    None => String::from("local"),
                },
                kind: match (l.kind, l.outbound) {
                    (Some(LegKind::Node), true) => LinkKind::NodeOut,
                    (Some(LegKind::Node), false) => LinkKind::NodeIn,
                    (Some(LegKind::Client), _) => LinkKind::Client,
                    (None, _) => LinkKind::Local,
                },
                transceive: l.role == LegRole::Transceive,
                receiving: l.rx_keyed,
                sending: l.tx_keyed,
                jitter: l.kind.map(|_| Jitter {
                    target_ms: l.jitter.target_ms,
                    late: l.jitter.late,
                    lost: l.jitter.lost,
                    concealed: l.jitter.concealed,
                    dropped: l.jitter.dropped,
                }),
            })
            .collect();
        links.sort_by(|a, b| a.name.cmp(&b.name));
        self.links = links;
        self.connecting = snapshot.connecting.iter().map(|(_, n)| n.clone()).collect();
        self.counters = Some(snapshot.counters);
        self.config_problems = self
            .config_problems
            .saturating_add(snapshot.config_problems);
        self.refusing_new = snapshot.refusing_new;
        if self.node_number.is_none() {
            self.node_number = Some(snapshot.node_number.clone());
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use asterism_plugin_reg_asl_http::{FailReason, Perceived};

    #[test]
    fn registration_states() {
        assert_eq!(Registration::from_state(None), Registration::NoPassword);
        assert_eq!(
            Registration::from_state(Some(&RegState::Unregistered)),
            Registration::Pending
        );
        let r = RegState::Registered(Perceived {
            ip: "203.0.113.5".parse().unwrap(),
            port: Some(4569),
            refresh_secs: None,
        });
        assert_eq!(
            Registration::from_state(Some(&r)),
            Registration::Registered {
                address: Some("203.0.113.5:4569".into())
            }
        );
        let f = RegState::Failed(FailReason::Transport("timed out".into()));
        assert!(
            matches!(Registration::from_state(Some(&f)), Registration::Failed { reason } if reason.contains("timed out"))
        );
    }

    #[test]
    fn an_idle_node_has_no_links() {
        let node = asterism_core::Node::new(
            asterism_core::NodeConfig {
                node_number: "123456".into(),
                ..asterism_core::NodeConfig::default()
            },
            asterism_core::DenyAll,
            asterism_core::token::TokenKey::new([7; 32]),
            1,
        );
        let v = StatusView::default().with_snapshot(&node.snapshot());
        assert!(v.links.is_empty());
        assert_eq!(v.node_number.as_deref(), Some("123456"));
        assert_eq!(v.counters.unwrap().datagrams, 0);
    }
}
