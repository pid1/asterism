//! # asterism-plugin-auth-asl-node
//!
//! An [`Auth`] plugin for inbound AllStarLink node links. ASL3 places node
//! links as IAX2 user `radio` with no secret (the `[radio]` user in its
//! shipped iax.conf, context `radio-secure`); a node's real credential is
//! its registration, which the node lookup reflects. This plugin handles
//! only username `radio` and accepts a call when:
//!
//! 1. CALLED NUMBER is this node's number;
//! 2. CALLING NUMBER is a node number, not on the deny list, and on the
//!    allow list if one is configured;
//! 3. with `enforce_source_ip` (the default), CALLING NUMBER resolves
//!    through the [`NodeLookup`] to the IP address the NEW came from.
//!    [`LookupResult::NotFound`] or a different IP rejects;
//!    [`LookupResult::Pending`] returns [`AuthDecision::Pending`] and the
//!    platform finishes the decision with [`AslNodeAuth::decide`] again
//!    once the lookup has an answer (see `Node::resolve_auth`).
//!
//! Accepted links are transceive node legs.
//!
//! ## Difference from ASL3
//!
//! ASL3 3.10.9 with a static (`file`) node table accepted a link whose
//! source IP did not match the table, without even a warning
//! (`reference/asl3/FINDINGS.md`, "Source-IP check"); its shipped dialplan
//! also accepts any link from 127.0.0.1. This plugin is deliberately
//! stricter: a mismatch is rejected, loopback included. Set
//! `enforce_source_ip = false` to match ASL3's observed behaviour.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use asterism_core::lookup::{is_node_number, same_ip, LookupResult, NodeLookup};
use asterism_core::node::{CAUSE_NO_AUTHORITY, Q850_NOT_SUBSCRIBED};
use asterism_core::{Auth, AuthDecision, AuthTicket, InboundCall, LegKind, LegRole};

/// USERNAME of node links.
pub const USERNAME: &str = "radio";

/// Q.850 cause 1, unallocated number: wrong CALLED NUMBER.
pub const Q850_UNALLOCATED: u8 = 1;

/// Settings of the plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AslNodeConfig {
    /// This node's number; CALLED NUMBER must equal it.
    pub node_number: String,
    /// Check the caller's source IP against the lookup (default true).
    pub enforce_source_ip: bool,
    /// If set, only these node numbers may link.
    pub allow: Option<Vec<String>>,
    /// These node numbers may never link (checked first).
    pub deny: Vec<String>,
}

impl AslNodeConfig {
    /// Defaults for `node_number`: source IP enforced, no lists.
    pub fn new(node_number: impl Into<String>) -> Self {
        AslNodeConfig {
            node_number: node_number.into(),
            enforce_source_ip: true,
            allow: None,
            deny: Vec::new(),
        }
    }
}

/// Why a link was refused (for logs and tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// CALLED NUMBER is not this node.
    WrongCalledNumber,
    /// CALLING NUMBER is not a node number.
    BadCallingNumber,
    /// On the deny list, or missing from the allow list.
    NotAllowed,
    /// The lookup does not know the caller's node.
    UnknownNode,
    /// The caller's source IP is not its node's address.
    SourceMismatch,
}

impl Refusal {
    /// The REJECT the node sends.
    pub fn decision(self) -> AuthDecision {
        match self {
            Refusal::WrongCalledNumber => AuthDecision::Reject {
                cause: "No such node",
                code: Q850_UNALLOCATED,
            },
            _ => AuthDecision::Reject {
                cause: CAUSE_NO_AUTHORITY,
                code: Q850_NOT_SUBSCRIBED,
            },
        }
    }
}

/// The plugin. `L` is the node lookup (often shared with the node through
/// an `Arc`).
#[derive(Debug)]
pub struct AslNodeAuth<L: NodeLookup> {
    config: AslNodeConfig,
    lookup: L,
    next_ticket: Cell<u64>,
}

impl<L: NodeLookup> AslNodeAuth<L> {
    /// Builds the plugin.
    pub fn new(config: AslNodeConfig, lookup: L) -> Self {
        AslNodeAuth {
            config,
            lookup,
            next_ticket: Cell::new(1),
        }
    }

    /// The settings.
    pub fn config(&self) -> &AslNodeConfig {
        &self.config
    }

    /// The decision as a result: `Ok(None)` accept, `Ok(Some(()))` pending,
    /// `Err` refused.
    pub fn check(&self, call: &InboundCall<'_>) -> Result<Option<()>, Refusal> {
        let c = &self.config;
        if call.called_number != c.node_number {
            return Err(Refusal::WrongCalledNumber);
        }
        let caller = call.calling_number;
        if !is_node_number(caller) {
            return Err(Refusal::BadCallingNumber);
        }
        if c.deny.iter().any(|d| d == caller) {
            return Err(Refusal::NotAllowed);
        }
        if let Some(allow) = &c.allow {
            if !allow.iter().any(|a| a == caller) {
                return Err(Refusal::NotAllowed);
            }
        }
        if !c.enforce_source_ip {
            return Ok(None);
        }
        match self.lookup.lookup(caller) {
            LookupResult::Found(addr) if same_ip(addr.ip(), call.from.ip()) => Ok(None),
            LookupResult::Found(_) => Err(Refusal::SourceMismatch),
            LookupResult::NotFound => Err(Refusal::UnknownNode),
            LookupResult::Pending => Ok(Some(())),
        }
    }
}

impl<L: NodeLookup> Auth for AslNodeAuth<L> {
    fn decide(&self, call: &InboundCall<'_>) -> AuthDecision {
        match self.check(call) {
            Ok(None) => AuthDecision::Accept {
                role: LegRole::Transceive,
                kind: LegKind::Node,
            },
            Ok(Some(())) => {
                let t = self.next_ticket.get();
                self.next_ticket.set(t.wrapping_add(1));
                // High bit set so tickets never collide with other plugins'
                // small counters.
                AuthDecision::Pending(AuthTicket(t | 1 << 63))
            }
            Err(r) => r.decision(),
        }
    }

    fn handles(&self, call: &InboundCall<'_>) -> bool {
        call.username == USERNAME
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use asterism_core::StaticLookup;
    use core::net::SocketAddr;

    struct Fixed(LookupResult);
    impl NodeLookup for Fixed {
        fn lookup(&self, _: &str) -> LookupResult {
            self.0
        }
    }

    fn call<'a>(from: &str, called: &'a str, calling: &'a str) -> InboundCall<'a> {
        InboundCall {
            from: from.parse().unwrap(),
            username: USERNAME,
            called_number: called,
            calling_number: calling,
            calling_name: "",
        }
    }

    fn table() -> StaticLookup {
        let mut t = StaticLookup::new();
        t.insert("1998", "127.0.0.1:4569".parse().unwrap());
        t.insert("1996", "192.0.2.1:4569".parse().unwrap());
        t
    }

    fn accepted(d: AuthDecision) -> bool {
        matches!(
            d,
            AuthDecision::Accept {
                role: LegRole::Transceive,
                kind: LegKind::Node
            }
        )
    }

    #[test]
    fn source_ip_must_match_the_lookup() {
        let a = AslNodeAuth::new(AslNodeConfig::new("1997"), table());
        // Port is not compared: QEMU's NAT gives the VM's calls another one.
        assert!(accepted(a.decide(&call("127.0.0.1:50123", "1997", "1998"))));
        assert_eq!(
            a.check(&call("192.0.2.1:4569", "1997", "1998")),
            Err(Refusal::SourceMismatch)
        );
        // Unknown node.
        assert_eq!(
            a.check(&call("127.0.0.1:4569", "1997", "1995")),
            Err(Refusal::UnknownNode)
        );
        // Wrong called number, bad calling number.
        assert_eq!(
            a.check(&call("127.0.0.1:4569", "1999", "1998")),
            Err(Refusal::WrongCalledNumber)
        );
        assert_eq!(
            a.check(&call("127.0.0.1:4569", "1997", "")),
            Err(Refusal::BadCallingNumber)
        );
        assert!(matches!(
            a.decide(&call("127.0.0.1:4569", "1997", "")),
            AuthDecision::Reject { code: 50, .. }
        ));
        // IPv4-mapped source.
        assert!(accepted(a.decide(&call(
            "[::ffff:192.0.2.1]:4569",
            "1997",
            "1996"
        ))));
    }

    #[test]
    fn lenient_mode_and_lists() {
        let mut cfg = AslNodeConfig::new("1997");
        cfg.enforce_source_ip = false;
        let a = AslNodeAuth::new(cfg.clone(), table());
        // Like ASL3 with a static table: mismatch and unknown accepted.
        assert!(accepted(a.decide(&call("192.0.2.9:4569", "1997", "1998"))));
        assert!(accepted(a.decide(&call("192.0.2.9:4569", "1997", "1995"))));
        cfg.deny = vec!["1995".into()];
        cfg.allow = Some(vec!["1998".into(), "1995".into()]);
        let a = AslNodeAuth::new(cfg, table());
        assert_eq!(
            a.check(&call("192.0.2.9:4569", "1997", "1995")),
            Err(Refusal::NotAllowed)
        );
        assert_eq!(
            a.check(&call("192.0.2.9:4569", "1997", "1996")),
            Err(Refusal::NotAllowed)
        );
        assert!(accepted(a.decide(&call("192.0.2.9:4569", "1997", "1998"))));
    }

    #[test]
    fn pending_lookup_and_only_radio() {
        let a = AslNodeAuth::new(AslNodeConfig::new("1997"), Fixed(LookupResult::Pending));
        let d1 = a.decide(&call("192.0.2.1:4569", "1997", "1998"));
        let d2 = a.decide(&call("192.0.2.1:4569", "1997", "1998"));
        match (d1, d2) {
            (AuthDecision::Pending(t1), AuthDecision::Pending(t2)) => assert_ne!(t1, t2),
            other => panic!("{other:?}"),
        }
        let mut c = call("192.0.2.1:4569", "1997", "1998");
        assert!(a.handles(&c));
        c.username = "example-client";
        assert!(!a.handles(&c));
        let found: SocketAddr = "192.0.2.1:4569".parse().unwrap();
        let a = AslNodeAuth::new(
            AslNodeConfig::new("1997"),
            Fixed(LookupResult::Found(found)),
        );
        assert!(accepted(a.decide(&call("192.0.2.1:4569", "1997", "1998"))));
    }
}
