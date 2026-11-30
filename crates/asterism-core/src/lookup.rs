//! Node number to address resolution ([`NodeLookup`]).
//!
//! The node uses a lookup to place outbound links from DTMF commands, and
//! the `auth-asl-node` plugin uses one to check that an inbound node link
//! comes from the address its node number resolves to (as app_rpt does).
//!
//! The core ships [`StaticLookup`], a table from configuration (like the
//! `[nodes]` stanza of ASL3's rpt.conf). DNS resolution under
//! `nodes.allstarlink.org` is a plugin (`asterism-plugin-lookup-asl-dns`)
//! plus platform code, because the query itself is I/O.
//!
//! Lookups never block. An implementation that needs to ask the network
//! returns [`LookupResult::Pending`], starts the query on the platform side,
//! and answers from its cache when asked again.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::net::{IpAddr, SocketAddr};

/// The IAX2 port assumed when a record or table entry gives none.
pub const IAX_DEFAULT_PORT: u16 = 4569;

/// Answer of a [`NodeLookup`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookupResult {
    /// The node's IAX2 address.
    Found(SocketAddr),
    /// The node does not exist (or has no address).
    NotFound,
    /// Not known yet; ask again later (the platform is resolving it).
    Pending,
}

/// Resolves AllStarLink node numbers to IAX2 addresses. Must not block.
pub trait NodeLookup {
    /// Looks up `node` (decimal digits).
    fn lookup(&self, node: &str) -> LookupResult;
}

impl<T: NodeLookup + ?Sized> NodeLookup for Box<T> {
    fn lookup(&self, node: &str) -> LookupResult {
        (**self).lookup(node)
    }
}

impl<T: NodeLookup + ?Sized> NodeLookup for Arc<T> {
    fn lookup(&self, node: &str) -> LookupResult {
        (**self).lookup(node)
    }
}

impl<T: NodeLookup + ?Sized> NodeLookup for &T {
    fn lookup(&self, node: &str) -> LookupResult {
        (**self).lookup(node)
    }
}

/// True if `s` looks like a node number: 1 to 10 ASCII digits.
pub fn is_node_number(s: &str) -> bool {
    (1..=10).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

/// Compares two IP addresses, treating IPv4-mapped IPv6 as IPv4.
pub fn same_ip(a: IpAddr, b: IpAddr) -> bool {
    fn norm(ip: IpAddr) -> IpAddr {
        match ip {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
            v4 => v4,
        }
    }
    norm(a) == norm(b)
}

/// A fixed table of node numbers and addresses (the core's default lookup).
/// Unknown nodes are [`LookupResult::NotFound`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StaticLookup {
    entries: Vec<(String, SocketAddr)>,
}

impl StaticLookup {
    /// An empty table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds or replaces an entry. Returns false (and adds nothing) if
    /// `node` is not a node number.
    pub fn insert(&mut self, node: &str, addr: SocketAddr) -> bool {
        if !is_node_number(node) {
            return false;
        }
        match self.entries.iter_mut().find(|(n, _)| n == node) {
            Some(e) => e.1 = addr,
            None => self.entries.push((node.into(), addr)),
        }
        true
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True if the table is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The entries, in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, SocketAddr)> {
        self.entries.iter().map(|(n, a)| (n.as_str(), *a))
    }
}

impl NodeLookup for StaticLookup {
    fn lookup(&self, node: &str) -> LookupResult {
        self.entries
            .iter()
            .find(|(n, _)| n == node)
            .map_or(LookupResult::NotFound, |(_, a)| LookupResult::Found(*a))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::net::Ipv4Addr;

    #[test]
    fn static_table() {
        let a: SocketAddr = "127.0.0.1:4569".parse().unwrap();
        let mut t = StaticLookup::new();
        assert!(t.insert("1998", a));
        assert!(!t.insert("19x8", a));
        assert!(!t.insert("", a));
        assert_eq!(t.lookup("1998"), LookupResult::Found(a));
        assert_eq!(t.lookup("1999"), LookupResult::NotFound);
        let b: SocketAddr = "127.0.0.1:4570".parse().unwrap();
        t.insert("1998", b);
        assert_eq!(t.len(), 1);
        assert_eq!(NodeLookup::lookup(&&t, "1998"), LookupResult::Found(b));
        let boxed: Box<dyn NodeLookup> = Box::new(t);
        assert_eq!(boxed.lookup("1998"), LookupResult::Found(b));
    }

    #[test]
    fn ip_comparison_ignores_v4_mapping() {
        let v4 = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));
        let mapped = IpAddr::V6(Ipv4Addr::new(192, 0, 2, 1).to_ipv6_mapped());
        assert!(same_ip(v4, mapped));
        assert!(!same_ip(v4, IpAddr::V4(Ipv4Addr::new(192, 0, 2, 2))));
        assert!(is_node_number("123456"));
        assert!(!is_node_number("12345678901"));
    }
}
