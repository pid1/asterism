//! # asterism-plugin-auth-asl-node
//!
//! An [`Auth`] plugin for inbound AllStarLink node links. ASL3 places node
//! links as IAX2 user `radio` with no secret (the `[radio]` user in its
//! shipped iax.conf, context `radio-secure`); a node's real credential is
//! its registration, which the node lookup reflects. This plugin handles
//! only username `radio` and accepts a call when:
//!
//! 1. CALLED NUMBER is this node's number;
//! 2. CALLING NUMBER is a node number; in `link_allowlist` if that is set
//!    (a device's testing rail, which limits outbound links too); not on
//!    the deny list; and on the allow list if one is configured. The lists
//!    are checked in that order, so `link_allowlist` wins over both and
//!    deny wins over allow ([`AslNodeConfig::list_check`]);
//! 3. with `enforce_source_ip` (the default), CALLING NUMBER resolves
//!    through the [`NodeLookup`] to the IP address the NEW came from, or
//!    the same-NAT rule below applies. [`LookupResult::NotFound`] or a
//!    different IP rejects; [`LookupResult::Pending`] returns
//!    [`AuthDecision::Pending`] and the platform finishes the decision with
//!    [`AslNodeAuth::check`] again once the lookup has an answer (see
//!    `Node::resolve_auth`).
//!
//! Accepted links are transceive node legs.
//!
//! ## Same NAT
//!
//! Two nodes behind one router share its public address: AllStarLink DNS
//! gives the caller's node that address, but a router without NAT loopback
//! source rewriting delivers the caller's NEW from its LAN address. With
//! `allow_same_nat` (the default), when the caller's looked-up address is
//! *this node's own* public address as the registration server saw it
//! ([`OwnPublicIp`], set by the platform from the registration reply), a
//! NEW from a private (RFC 1918) or link-local address is accepted too.
//! Everything else keeps the strict equality check ([`source_check`]).
//!
//! The trade-off: any host on this node's own LAN can then claim to be any
//! node registered at this node's public address. Turn `allow_same_nat`
//! off where the LAN is not trusted (and use a static node table entry
//! with the other node's LAN address instead).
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
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::Cell;
use core::net::{IpAddr, Ipv4Addr};
use core::sync::atomic::{AtomicU32, Ordering};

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
    /// Accept a private or link-local source for a caller whose looked-up
    /// address is this node's own public address (default true; see the
    /// crate docs). Has no effect until the platform knows that address
    /// ([`AslNodeAuth::with_own_public_ip`]).
    pub allow_same_nat: bool,
    /// If set, the only node numbers that may link at all, checked before
    /// `deny` and `allow` (a device's `link_allowlist`, which also limits
    /// outbound links; the host has no such setting).
    pub link_allowlist: Option<Vec<String>>,
    /// If set, only these node numbers may link.
    pub allow: Option<Vec<String>>,
    /// These node numbers may never link (checked before `allow`).
    pub deny: Vec<String>,
}

impl AslNodeConfig {
    /// Defaults for `node_number`: source IP enforced, same-NAT rule on, no
    /// lists.
    pub fn new(node_number: impl Into<String>) -> Self {
        AslNodeConfig {
            node_number: node_number.into(),
            enforce_source_ip: true,
            allow_same_nat: true,
            link_allowlist: None,
            allow: None,
            deny: Vec::new(),
        }
    }

    /// The node-number lists alone, in their order: `link_allowlist`, then
    /// `deny`, then `allow`. `Ok` means the lists let `caller` through
    /// (the other checks still apply).
    pub fn list_check(&self, caller: &str) -> Result<(), Refusal> {
        if let Some(rail) = &self.link_allowlist {
            if !rail.iter().any(|a| a == caller) {
                return Err(Refusal::NotInLinkAllowlist);
            }
        }
        if self.deny.iter().any(|d| d == caller) {
            return Err(Refusal::Denied);
        }
        if let Some(allow) = &self.allow {
            if !allow.iter().any(|a| a == caller) {
                return Err(Refusal::NotAllowed);
            }
        }
        Ok(())
    }
}

/// Why a link was refused (for logs and tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// CALLED NUMBER is not this node.
    WrongCalledNumber,
    /// CALLING NUMBER is not a node number.
    BadCallingNumber,
    /// Not in `link_allowlist` (checked first).
    NotInLinkAllowlist,
    /// On the deny list (checked before the allow list).
    Denied,
    /// An allow list is set and the caller is not on it.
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

/// How a NEW's source address relates to the caller's looked-up address
/// ([`source_check`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceMatch {
    /// The same IP address (ports are not compared).
    Exact,
    /// The caller resolves to this node's own public address and the NEW
    /// came from a private or link-local address: both nodes are behind
    /// the same NAT.
    SameNat,
    /// Neither.
    Mismatch,
}

/// True for RFC 1918 private IPv4 addresses (10/8, 172.16/12, 192.168/16),
/// IPv4 link-local (169.254/16) and IPv6 link-local (fe80::/10), with
/// IPv4-mapped IPv6 treated as IPv4. Loopback, CGNAT (100.64/10), unique
/// local IPv6 and public addresses are not.
pub fn is_lan_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_lan_address(IpAddr::V4(v4)),
            None => v6.segments()[0] & 0xffc0 == 0xfe80,
        },
    }
}

/// The source-address rule, as a pure function. `source` is where the NEW
/// came from, `looked_up` the caller's address from the node lookup, and
/// `own_public` this node's address as the registration server saw it
/// (`None` if not registered or not known yet).
///
/// [`SourceMatch::SameNat`] needs all of: `own_public` known and public
/// (not itself a LAN address), `looked_up` equal to it, and `source` a LAN
/// address ([`is_lan_address`]). Whether `SameNat` is accepted is the
/// caller's choice (`allow_same_nat`).
pub fn source_check(source: IpAddr, looked_up: IpAddr, own_public: Option<IpAddr>) -> SourceMatch {
    if same_ip(source, looked_up) {
        return SourceMatch::Exact;
    }
    match own_public {
        Some(own) if !is_lan_address(own) && same_ip(looked_up, own) && is_lan_address(source) => {
            SourceMatch::SameNat
        }
        _ => SourceMatch::Mismatch,
    }
}

/// This node's public IPv4 address as the registration server saw it,
/// shared between the registration code (which sets it) and the plugin
/// (which reads it). Lock-free, so it can be read from the node thread.
/// Only IPv4: AllStarLink registration reports an IPv4 address.
#[derive(Debug, Default)]
pub struct OwnPublicIp(AtomicU32);

impl OwnPublicIp {
    /// Unknown.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records the address (`None`, an IPv6 address that is not
    /// IPv4-mapped, or 0.0.0.0: unknown).
    pub fn set(&self, ip: Option<IpAddr>) {
        let v4 = match ip {
            Some(IpAddr::V4(v4)) => Some(v4),
            Some(IpAddr::V6(v6)) => v6.to_ipv4_mapped(),
            None => None,
        };
        self.0.store(v4.map_or(0, u32::from), Ordering::Relaxed);
    }

    /// The address, if known.
    pub fn get(&self) -> Option<IpAddr> {
        match self.0.load(Ordering::Relaxed) {
            0 => None,
            v => Some(IpAddr::V4(Ipv4Addr::from(v))),
        }
    }
}

/// Outcome of [`AslNodeAuth::check`] when the call is not refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Accept. `None`: the source address was not checked
    /// (`enforce_source_ip` off).
    Accept(Option<SourceMatch>),
    /// The lookup has no answer yet; check again later.
    Pending,
}

/// The plugin. `L` is the node lookup (often shared with the node through
/// an `Arc`).
#[derive(Debug)]
pub struct AslNodeAuth<L: NodeLookup> {
    config: AslNodeConfig,
    lookup: L,
    own_public: Option<Arc<OwnPublicIp>>,
    next_ticket: Cell<u64>,
}

impl<L: NodeLookup> AslNodeAuth<L> {
    /// Builds the plugin.
    pub fn new(config: AslNodeConfig, lookup: L) -> Self {
        AslNodeAuth {
            config,
            lookup,
            own_public: None,
            next_ticket: Cell::new(1),
        }
    }

    /// Where to read this node's own public address for the same-NAT rule.
    pub fn with_own_public_ip(mut self, own: Arc<OwnPublicIp>) -> Self {
        self.own_public = Some(own);
        self
    }

    /// The settings.
    pub fn config(&self) -> &AslNodeConfig {
        &self.config
    }

    /// The decision as a result: [`Verdict::Accept`], [`Verdict::Pending`],
    /// or `Err` refused.
    pub fn check(&self, call: &InboundCall<'_>) -> Result<Verdict, Refusal> {
        let c = &self.config;
        if call.called_number != c.node_number {
            return Err(Refusal::WrongCalledNumber);
        }
        let caller = call.calling_number;
        if !is_node_number(caller) {
            return Err(Refusal::BadCallingNumber);
        }
        c.list_check(caller)?;
        if !c.enforce_source_ip {
            return Ok(Verdict::Accept(None));
        }
        match self.lookup.lookup(caller) {
            LookupResult::Found(addr) => {
                let own = self.own_public.as_ref().and_then(|o| o.get());
                match source_check(call.from.ip(), addr.ip(), own) {
                    SourceMatch::Exact => Ok(Verdict::Accept(Some(SourceMatch::Exact))),
                    SourceMatch::SameNat if c.allow_same_nat => {
                        Ok(Verdict::Accept(Some(SourceMatch::SameNat)))
                    }
                    SourceMatch::SameNat | SourceMatch::Mismatch => Err(Refusal::SourceMismatch),
                }
            }
            LookupResult::NotFound => Err(Refusal::UnknownNode),
            LookupResult::Pending => Ok(Verdict::Pending),
        }
    }
}

impl<L: NodeLookup> Auth for AslNodeAuth<L> {
    fn decide(&self, call: &InboundCall<'_>) -> AuthDecision {
        match self.check(call) {
            Ok(Verdict::Accept(_)) => AuthDecision::Accept {
                role: LegRole::Transceive,
                kind: LegKind::Node,
            },
            Ok(Verdict::Pending) => {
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

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn source_ip_must_match_the_lookup() {
        let a = AslNodeAuth::new(AslNodeConfig::new("1997"), table());
        // Port is not compared: QEMU's NAT gives the VM's calls another one.
        assert!(accepted(a.decide(&call("127.0.0.1:50123", "1997", "1998"))));
        assert_eq!(
            a.check(&call("127.0.0.1:50123", "1997", "1998")),
            Ok(Verdict::Accept(Some(SourceMatch::Exact)))
        );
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
        assert_eq!(
            a.check(&call("192.0.2.9:4569", "1997", "1995")),
            Ok(Verdict::Accept(None))
        );
        cfg.deny = vec!["1995".into()];
        cfg.allow = Some(vec!["1998".into(), "1995".into()]);
        let a = AslNodeAuth::new(cfg, table());
        assert_eq!(
            a.check(&call("192.0.2.9:4569", "1997", "1995")),
            Err(Refusal::Denied)
        );
        assert_eq!(
            a.check(&call("192.0.2.9:4569", "1997", "1996")),
            Err(Refusal::NotAllowed)
        );
        assert!(accepted(a.decide(&call("192.0.2.9:4569", "1997", "1998"))));
    }

    #[test]
    fn list_precedence_rail_then_deny_then_allow() {
        let mut c = AslNodeConfig::new("1997");
        // No lists: anyone passes the lists.
        assert_eq!(c.list_check("123456"), Ok(()));
        // Deny before allow: on both lists means refused.
        c.allow = Some(vec!["123456".into(), "123457".into()]);
        c.deny = vec!["123456".into()];
        assert_eq!(c.list_check("123456"), Err(Refusal::Denied));
        assert_eq!(c.list_check("123457"), Ok(()));
        assert_eq!(c.list_check("123458"), Err(Refusal::NotAllowed));
        // link_allowlist before both: a node on the allow list but not in
        // the rail is refused, and the rail never overrides deny.
        c.link_allowlist = Some(vec!["123456".into(), "123458".into()]);
        assert_eq!(c.list_check("123457"), Err(Refusal::NotInLinkAllowlist));
        assert_eq!(c.list_check("123456"), Err(Refusal::Denied));
        assert_eq!(c.list_check("123458"), Err(Refusal::NotAllowed));
        // Deny only: everyone else passes.
        let mut d = AslNodeConfig::new("1997");
        d.deny = vec!["123456".into()];
        assert_eq!(d.list_check("123456"), Err(Refusal::Denied));
        assert_eq!(d.list_check("123457"), Ok(()));
        // Through the plugin, with the source check on: refused by a list
        // before any lookup, and every refusal is a REJECT.
        let mut e = AslNodeConfig::new("1997");
        e.link_allowlist = Some(vec!["1998".into()]);
        e.deny = vec!["1996".into()];
        let a = AslNodeAuth::new(e, table());
        assert_eq!(
            a.check(&call("192.0.2.1:4569", "1997", "1996")),
            Err(Refusal::NotInLinkAllowlist)
        );
        assert!(matches!(
            a.decide(&call("192.0.2.1:4569", "1997", "1996")),
            AuthDecision::Reject { .. }
        ));
        assert!(accepted(a.decide(&call("127.0.0.1:4569", "1997", "1998"))));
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
        assert_eq!(
            a.check(&call("192.0.2.1:4569", "1997", "1998")),
            Ok(Verdict::Pending)
        );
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

    #[test]
    fn lan_addresses() {
        for lan in [
            "10.0.0.1",
            "10.255.255.255",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.1.20",
            "169.254.10.1",
            "fe80::1",
            "::ffff:192.168.1.20",
        ] {
            assert!(is_lan_address(ip(lan)), "{lan}");
        }
        for not_lan in [
            "127.0.0.1",
            "::1",
            "0.0.0.0",
            "172.15.255.255",
            "172.32.0.1",
            "100.64.0.1",
            "192.0.2.1",
            "198.51.100.7",
            "203.0.113.5",
            "fd00::1",
            "2001:db8::1",
            "::ffff:203.0.113.5",
        ] {
            assert!(!is_lan_address(ip(not_lan)), "{not_lan}");
        }
    }

    /// Every combination the rule distinguishes. 203.0.113.5 plays this
    /// node's public address, 198.51.100.7 another public address.
    #[test]
    fn source_check_rule() {
        let own = Some(ip("203.0.113.5"));
        // Exact match, with or without an own address, LAN or not.
        assert_eq!(
            source_check(ip("198.51.100.7"), ip("198.51.100.7"), own),
            SourceMatch::Exact
        );
        assert_eq!(
            source_check(ip("192.168.1.20"), ip("192.168.1.20"), None),
            SourceMatch::Exact
        );
        // Hairpinned through the router's public address: exact.
        assert_eq!(
            source_check(ip("203.0.113.5"), ip("203.0.113.5"), own),
            SourceMatch::Exact
        );
        // Same NAT: caller registered at our public address, NEW from the
        // LAN (the caller's own LAN address or the router's).
        for lan in [
            "192.168.1.20",
            "10.1.2.3",
            "172.20.0.9",
            "169.254.3.4",
            "::ffff:192.168.1.1",
        ] {
            assert_eq!(
                source_check(ip(lan), ip("203.0.113.5"), own),
                SourceMatch::SameNat,
                "{lan}"
            );
        }
        // Not same NAT: own address unknown.
        assert_eq!(
            source_check(ip("192.168.1.20"), ip("203.0.113.5"), None),
            SourceMatch::Mismatch
        );
        // Not same NAT: the caller resolves somewhere else.
        assert_eq!(
            source_check(ip("192.168.1.20"), ip("198.51.100.7"), own),
            SourceMatch::Mismatch
        );
        // Not same NAT: the source is not a LAN address (loopback, CGNAT,
        // another public address).
        for src in ["127.0.0.1", "100.64.0.1", "198.51.100.9", "fd00::1"] {
            assert_eq!(
                source_check(ip(src), ip("203.0.113.5"), own),
                SourceMatch::Mismatch,
                "{src}"
            );
        }
        // Own "public" address that is itself private (a double NAT, or a
        // misreport): no same-NAT rule.
        let private_own = Some(ip("10.0.0.2"));
        assert_eq!(
            source_check(ip("192.168.1.20"), ip("10.0.0.2"), private_own),
            SourceMatch::Mismatch
        );
        // IPv4-mapped forms compare equal.
        assert_eq!(
            source_check(ip("192.168.1.20"), ip("::ffff:203.0.113.5"), own),
            SourceMatch::SameNat
        );
    }

    #[test]
    fn same_nat_through_the_plugin() {
        let mut t = StaticLookup::new();
        // 1998 shares our public address (as DNS gives it); 1995 is elsewhere.
        t.insert("1998", "203.0.113.5:4569".parse().unwrap());
        t.insert("1995", "198.51.100.7:4569".parse().unwrap());
        let own = Arc::new(OwnPublicIp::new());
        let a = AslNodeAuth::new(AslNodeConfig::new("1997"), &t).with_own_public_ip(own.clone());
        let lan = call("192.168.1.20:4569", "1997", "1998");
        // Not registered yet: strict.
        assert_eq!(a.check(&lan), Err(Refusal::SourceMismatch));
        own.set(Some(ip("203.0.113.5")));
        assert_eq!(
            a.check(&lan),
            Ok(Verdict::Accept(Some(SourceMatch::SameNat)))
        );
        assert!(accepted(a.decide(&lan)));
        // Hairpin with the public source still matches exactly.
        assert_eq!(
            a.check(&call("203.0.113.5:61000", "1997", "1998")),
            Ok(Verdict::Accept(Some(SourceMatch::Exact)))
        );
        // A LAN host claiming a node registered elsewhere: refused.
        assert_eq!(
            a.check(&call("192.168.1.20:4569", "1997", "1995")),
            Err(Refusal::SourceMismatch)
        );
        // Loopback is not the LAN.
        assert_eq!(
            a.check(&call("127.0.0.1:4569", "1997", "1998")),
            Err(Refusal::SourceMismatch)
        );
        // Unknown node stays unknown.
        assert_eq!(
            a.check(&call("192.168.1.20:4569", "1997", "1994")),
            Err(Refusal::UnknownNode)
        );
        // Our public address changes: the rule follows it.
        own.set(Some(ip("198.51.100.7")));
        assert_eq!(a.check(&lan), Err(Refusal::SourceMismatch));
        assert_eq!(
            a.check(&call("192.168.1.20:4569", "1997", "1995")),
            Ok(Verdict::Accept(Some(SourceMatch::SameNat)))
        );
        own.set(None);
        assert_eq!(a.check(&lan), Err(Refusal::SourceMismatch));

        // allow_same_nat off: strict even when the address is known.
        let mut cfg = AslNodeConfig::new("1997");
        cfg.allow_same_nat = false;
        let own = Arc::new(OwnPublicIp::new());
        own.set(Some(ip("203.0.113.5")));
        let strict = AslNodeAuth::new(cfg, &t).with_own_public_ip(own);
        assert_eq!(strict.check(&lan), Err(Refusal::SourceMismatch));
        assert!(!accepted(strict.decide(&lan)));
        // The allow list still applies before the source rule.
        let mut cfg = AslNodeConfig::new("1997");
        cfg.allow = Some(vec!["1995".into()]);
        let own = Arc::new(OwnPublicIp::new());
        own.set(Some(ip("203.0.113.5")));
        let listed = AslNodeAuth::new(cfg, &t).with_own_public_ip(own);
        assert_eq!(listed.check(&lan), Err(Refusal::NotAllowed));
    }

    #[test]
    fn own_public_ip_cell() {
        let c = OwnPublicIp::new();
        assert_eq!(c.get(), None);
        c.set(Some(ip("203.0.113.5")));
        assert_eq!(c.get(), Some(ip("203.0.113.5")));
        c.set(Some(ip("::ffff:198.51.100.7")));
        assert_eq!(c.get(), Some(ip("198.51.100.7")));
        c.set(Some(ip("2001:db8::1")));
        assert_eq!(c.get(), None);
        c.set(Some(ip("0.0.0.0")));
        assert_eq!(c.get(), None);
    }
}
