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

/// Why a static node table in text form was refused (see
/// [`parse_node_table`]). Carries no addresses, only the entry's position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableError {
    /// Entry `n` (counting from 1) is not `node=address`.
    NotAnEntry(usize),
    /// Entry `n`'s node is not a node number.
    BadNode(usize),
    /// Entry `n`'s address is not an IP address with an optional port
    /// (host names are not accepted: nothing resolves them).
    BadAddress(usize),
    /// Entry `n` repeats a node listed before it.
    Duplicate(usize),
    /// More entries than the limit.
    TooMany {
        /// The limit.
        max: usize,
    },
}

impl core::fmt::Display for TableError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            TableError::NotAnEntry(n) => write!(f, "entry {n} is not node=address"),
            TableError::BadNode(n) => write!(f, "entry {n}: not a node number"),
            TableError::BadAddress(n) => write!(
                f,
                "entry {n}: not an IP address with an optional port (no host names)"
            ),
            TableError::Duplicate(n) => write!(f, "entry {n}: node listed twice"),
            TableError::TooMany { max } => write!(f, "more than {max} entries"),
        }
    }
}

/// Parses an IP address with an optional port (`192.0.2.10:4570`,
/// `192.0.2.10` for port 4569, `[2001:db8::1]:4569`, `2001:db8::1`). Port 0
/// is refused.
pub fn parse_ip_port(s: &str) -> Option<SocketAddr> {
    let s = s.trim();
    let a = match s.parse::<SocketAddr>() {
        Ok(a) => a,
        Err(_) => SocketAddr::new(s.parse::<IpAddr>().ok()?, IAX_DEFAULT_PORT),
    };
    (a.port() != 0).then_some(a)
}

/// Parses a static node table written as text, for settings that hold a
/// single string (a device's NVS): `node=address` entries separated by
/// commas or whitespace, where `address` is an IP address with an optional
/// port ([`parse_ip_port`]). An empty string is an empty table. At most
/// `max` entries; a repeated node is an error rather than a silent
/// override.
///
/// ```
/// # use asterism_core::lookup::{parse_node_table, LookupResult, NodeLookup};
/// let t = parse_node_table("1998=192.0.2.10:4569, 1999=192.0.2.11", 8).unwrap();
/// assert_eq!(t.len(), 2);
/// assert_eq!(t.lookup("1999"), LookupResult::Found("192.0.2.11:4569".parse().unwrap()));
/// ```
pub fn parse_node_table(s: &str, max: usize) -> Result<StaticLookup, TableError> {
    let mut t = StaticLookup::new();
    let entries = s
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|e| !e.is_empty());
    for (i, entry) in entries.enumerate() {
        let n = i + 1;
        if n > max {
            return Err(TableError::TooMany { max });
        }
        let (node, addr) = entry.split_once('=').ok_or(TableError::NotAnEntry(n))?;
        if !is_node_number(node) {
            return Err(TableError::BadNode(n));
        }
        let addr = parse_ip_port(addr).ok_or(TableError::BadAddress(n))?;
        if t.lookup(node) != LookupResult::NotFound {
            return Err(TableError::Duplicate(n));
        }
        t.insert(node, addr);
    }
    Ok(t)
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
    fn node_table_text() {
        let t = parse_node_table(
            " 1998=192.0.2.10:4570,1999=192.0.2.11\n1996=[2001:db8::1]:4569 ",
            8,
        )
        .unwrap();
        assert_eq!(t.len(), 3);
        assert_eq!(
            t.lookup("1998"),
            LookupResult::Found("192.0.2.10:4570".parse().unwrap())
        );
        assert_eq!(
            t.lookup("1999"),
            LookupResult::Found("192.0.2.11:4569".parse().unwrap())
        );
        assert_eq!(
            t.lookup("1996"),
            LookupResult::Found("[2001:db8::1]:4569".parse().unwrap())
        );
        assert!(parse_node_table("", 8).unwrap().is_empty());
        assert!(parse_node_table(" , ", 8).unwrap().is_empty());
        assert_eq!(parse_node_table("1998", 8), Err(TableError::NotAnEntry(1)));
        assert_eq!(
            parse_node_table("1998=192.0.2.1,19x9=192.0.2.2", 8),
            Err(TableError::BadNode(2))
        );
        assert_eq!(
            parse_node_table("1998=node.example.org:4569", 8),
            Err(TableError::BadAddress(1))
        );
        assert_eq!(
            parse_node_table("1998=192.0.2.1:0", 8),
            Err(TableError::BadAddress(1))
        );
        assert_eq!(
            parse_node_table("1998=192.0.2.1:70000", 8),
            Err(TableError::BadAddress(1))
        );
        assert_eq!(
            parse_node_table("1998=192.0.2.1,1998=192.0.2.2", 8),
            Err(TableError::Duplicate(2))
        );
        assert_eq!(
            parse_node_table("1=192.0.2.1,2=192.0.2.2,3=192.0.2.3", 2),
            Err(TableError::TooMany { max: 2 })
        );
        assert_eq!(
            parse_node_table("1=192.0.2.1,2=192.0.2.2", 2)
                .unwrap()
                .len(),
            2
        );
        // Errors never echo the address.
        let msg = alloc::format!("{}", TableError::BadAddress(3));
        assert!(!msg.contains("192.0.2"));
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
