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

/// The link the node keeps by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupLink {
    /// Node number.
    pub node: String,
    /// Transceive (`true`) or monitor only.
    pub transceive: bool,
    /// A command stopped it until the next restart.
    pub stopped: bool,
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
    /// Router port mapping in words; `None` when it is off.
    pub port_mapping: Option<String>,
    /// IAX2 port.
    pub iax_port: u16,
    /// Up links, sorted by name.
    pub links: Vec<Link>,
    /// Node numbers of links still being set up.
    pub connecting: Vec<String>,
    /// The startup link, if one is set.
    pub startup_link: Option<StartupLink>,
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
        self.startup_link = snapshot.startup_link.as_ref().map(|s| StartupLink {
            node: s.node.clone(),
            transceive: s.role == LegRole::Transceive,
            stopped: s.stopped,
        });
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

impl StatusView {
    /// The status page's facts as JSON (`GET /status.json`), for programs.
    /// As open as the page: nothing here is a secret.
    pub fn to_json(
        &self,
        board: &str,
        version: &str,
        default_password: bool,
        restart_needed: bool,
    ) -> String {
        use asterism_plugin_reg_asl_http::json::write_string;
        use core::fmt::Write as _;
        fn text(out: &mut String, key: &str, v: Option<&str>) {
            let _ = write!(out, "\"{key}\":");
            match v {
                Some(v) => write_string(out, v),
                None => out.push_str("null"),
            }
            out.push(',');
        }
        fn mode(transceive: bool) -> &'static str {
            if transceive {
                "transceive"
            } else {
                "monitor"
            }
        }
        let mut o = String::with_capacity(1024);
        o.push('{');
        text(&mut o, "node", self.node_number.as_deref());
        text(&mut o, "callsign", self.callsign.as_deref());
        text(&mut o, "board", Some(board));
        text(&mut o, "version", Some(version));
        let (state, address, reason) = match &self.registration {
            None => ("starting", None, None),
            Some(Registration::NoPassword) => ("no-password", None, None),
            Some(Registration::NotSupported) => ("not-supported", None, None),
            Some(Registration::Pending) => ("pending", None, None),
            Some(Registration::Registered { address }) => ("registered", address.as_deref(), None),
            Some(Registration::Failed { reason }) => ("failed", None, Some(reason.as_str())),
        };
        text(&mut o, "registration", Some(state));
        text(&mut o, "registered_address", address);
        text(&mut o, "registration_error", reason);
        text(&mut o, "lan_address", self.lan_address.as_deref());
        text(&mut o, "maintenance", self.maintenance.as_deref());
        let _ = write!(
            o,
            "\"iax_port\":{},\"refusing_new\":{},\"config_problems\":{},\"default_password\":{default_password},\"restart_needed\":{restart_needed},\"links\":[",
            self.iax_port, self.refusing_new, self.config_problems
        );
        for (i, l) in self.links.iter().enumerate() {
            if i > 0 {
                o.push(',');
            }
            o.push('{');
            text(&mut o, "name", Some(&l.name));
            text(
                &mut o,
                "kind",
                Some(match l.kind {
                    LinkKind::NodeOut => "node-out",
                    LinkKind::NodeIn => "node-in",
                    LinkKind::Client => "client",
                    LinkKind::Local => "local",
                }),
            );
            text(&mut o, "mode", Some(mode(l.transceive)));
            let _ = write!(
                o,
                "\"receiving\":{},\"sending\":{}}}",
                l.receiving, l.sending
            );
        }
        o.push_str("],\"connecting\":[");
        for (i, n) in self.connecting.iter().enumerate() {
            if i > 0 {
                o.push(',');
            }
            write_string(&mut o, n);
        }
        o.push_str("],\"startup_link\":");
        match &self.startup_link {
            None => o.push_str("null"),
            Some(s) => {
                o.push('{');
                text(&mut o, "node", Some(&s.node));
                text(&mut o, "mode", Some(mode(s.transceive)));
                let _ = write!(o, "\"stopped\":{}}}", s.stopped);
            }
        }
        o.push_str("}\n");
        o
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
        let mut node = asterism_core::Node::new(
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
        let json = v.to_json("b", "v", false, false);
        assert!(json.ends_with("\"startup_link\":null}\n"), "{json}");
        assert!(node.set_startup_link("654321", LegRole::MonitorOnly));
        let v = StatusView::default().with_snapshot(&node.snapshot());
        let json = v.to_json("b", "v", false, false);
        assert!(
            json.contains(
                "\"startup_link\":{\"node\":\"654321\",\"mode\":\"monitor\",\"stopped\":false}}"
            ),
            "{json}"
        );
    }
}
