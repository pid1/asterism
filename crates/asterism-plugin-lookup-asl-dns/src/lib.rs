//! # asterism-plugin-lookup-asl-dns
//!
//! AllStarLink node records in DNS, without doing any I/O: a parser for the
//! record and a small cache with TTLs. The platform sends the query (a
//! system resolver, `dig`, or its own UDP client) and feeds the answer in.
//!
//! ## The record
//!
//! Observed on 2026-11-30 for a registered node (node number and address
//! replaced here by the example number 123456 and a documentation address):
//!
//! ```text
//! 123456.nodes.allstarlink.org.            300 IN TXT "NN=123456" "IP=203.0.113.7" "PT=4569"
//! 123456.nodes.allstarlink.org.            300 IN A   203.0.113.7
//! _iax._udp.123456.nodes.allstarlink.org.  300 IN SRV 10 10 4569 123456.nodes.allstarlink.org.
//! ```
//!
//! The TXT record is the one that carries everything: `NN` (node number),
//! `IP` (IPv4 address) and `PT` (IAX2 port), each as its own
//! character-string. A and SRV give the same address and port. A node
//! number with no record answers NOERROR with no data (not NXDOMAIN), with
//! the zone's SOA (negative TTL 900 s). No AAAA record was published.
//!
//! The public ASL3 "node resolution" page names the domain
//! (`nodes.allstarlink.org`, overridable) and the lookup order (static
//! `[nodes]`, then DNS and/or the external file) but not the record format;
//! the format above is from live queries only.
//!
//! [`parse_txt`] reads the character-strings, [`parse_dig_answer`] reads
//! `dig +noall +answer TXT` output, [`wire`] encodes the DNS query and
//! decodes the reply for platforms that send it over UDP themselves, and
//! [`DnsCache`] holds answers with their TTL (clamped to
//! [`MIN_TTL_SECS`]..=[`MAX_TTL_SECS`]).

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::net::{IpAddr, SocketAddr};

use asterism_core::lookup::{is_node_number, LookupResult, IAX_DEFAULT_PORT};

pub mod wire;

/// The AllStarLink node zone.
pub const DOMAIN: &str = "nodes.allstarlink.org";
/// Shortest TTL honoured for a positive answer.
pub const MIN_TTL_SECS: u32 = 30;
/// Longest TTL honoured.
pub const MAX_TTL_SECS: u32 = 3_600;
/// How long "no such node" is remembered.
pub const NEGATIVE_TTL_SECS: u32 = 60;
/// How long a failed query (timeout, resolver error) is remembered.
pub const FAILURE_TTL_SECS: u32 = 10;
/// How long after its last confirmation a good answer is still served
/// while queries fail (the DNS server unreachable, Wi-Fi up but no
/// Internet): a known node stays reachable through an outage this long.
pub const STALE_MAX_SECS: u32 = 3_600;
/// A query that has not answered after this long may be started again.
pub const QUERY_TIMEOUT_MS: u64 = 5_000;
/// Default cache size.
pub const DEFAULT_CACHE_ENTRIES: usize = 64;

/// True if `domain` can be used as the zone for node records: a DNS name
/// of letters, digits and hyphens in dot-separated labels of 1 to 63
/// characters, no label starting or ending with a hyphen, at most 253
/// characters (one trailing dot allowed), with at least two labels.
pub fn valid_domain(domain: &str) -> bool {
    let d = domain.strip_suffix('.').unwrap_or(domain);
    if d.is_empty() || d.len() > 253 || !d.contains('.') {
        return false;
    }
    d.split('.').all(|label| {
        (1..=63).contains(&label.len())
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    })
}

/// The DNS name of a node's record, or `None` if `node` is not a node
/// number or the domain is empty.
pub fn record_name(node: &str, domain: &str) -> Option<String> {
    let domain = domain.trim_end_matches('.');
    if !is_node_number(node) || domain.is_empty() {
        return None;
    }
    Some(alloc::format!("{node}.{domain}"))
}

/// A node's address from its record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeRecord {
    /// Node number (`NN`).
    pub node: String,
    /// IAX2 address (`IP`, `PT`).
    pub addr: SocketAddr,
}

/// Why a record was not usable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordError {
    /// No TXT record in the answer (the node does not exist).
    NoRecord,
    /// No `IP=` field, or not an address.
    BadIp,
    /// `PT=` is not a port number.
    BadPort,
    /// `NN=` names another node.
    WrongNode(String),
    /// The query failed (timeout, server error, unusable reply).
    QueryFailed,
}

impl core::fmt::Display for RecordError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            RecordError::NoRecord => f.write_str("no node record"),
            RecordError::BadIp => f.write_str("record has no valid IP"),
            RecordError::BadPort => f.write_str("record has an invalid PT"),
            RecordError::WrongNode(n) => write!(f, "record is for node {n}"),
            RecordError::QueryFailed => f.write_str("DNS query failed"),
        }
    }
}

/// Parses the character-strings of a node's TXT record (`NN=...`,
/// `IP=...`, `PT=...`, in any order; unknown keys ignored). `PT` defaults
/// to 4569; `NN`, if present, must equal `node`.
pub fn parse_txt<'a>(
    node: &str,
    strings: impl IntoIterator<Item = &'a str>,
) -> Result<NodeRecord, RecordError> {
    let mut ip: Option<IpAddr> = None;
    let mut port = IAX_DEFAULT_PORT;
    let mut seen = false;
    for s in strings {
        seen = true;
        let Some((k, v)) = s.split_once('=') else {
            continue;
        };
        match k.trim() {
            "NN" if v.trim() != node => return Err(RecordError::WrongNode(v.trim().into())),
            "IP" => ip = Some(v.trim().parse().map_err(|_| RecordError::BadIp)?),
            "PT" => {
                port = v.trim().parse().map_err(|_| RecordError::BadPort)?;
                if port == 0 {
                    return Err(RecordError::BadPort);
                }
            }
            _ => {}
        }
    }
    if !seen {
        return Err(RecordError::NoRecord);
    }
    let ip = ip.ok_or(RecordError::BadIp)?;
    Ok(NodeRecord {
        node: node.into(),
        addr: SocketAddr::new(ip, port),
    })
}

/// Splits TXT rdata in presentation form (`"NN=1" "IP=..." "PT=4569"`)
/// into its character-strings. Handles `\"` and `\\` escapes; text
/// outside quotes is split on whitespace.
pub fn split_txt_rdata(rdata: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = rdata.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        let mut s = String::new();
        if c == '"' {
            chars.next();
            while let Some(c) = chars.next() {
                match c {
                    '\\' => {
                        if let Some(e) = chars.next() {
                            s.push(e);
                        }
                    }
                    '"' => break,
                    c => s.push(c),
                }
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                s.push(c);
                chars.next();
            }
        }
        out.push(s);
    }
    out
}

/// Reads `dig +noall +answer TXT <name>` output: finds the TXT record for
/// `node` under `domain` and returns it with its TTL in seconds.
pub fn parse_dig_answer(
    node: &str,
    domain: &str,
    output: &str,
) -> Result<(NodeRecord, u32), RecordError> {
    let want = record_name(node, domain).ok_or(RecordError::NoRecord)?;
    for line in output.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        let mut f = line.split_whitespace();
        let (Some(name), Some(ttl), Some(class), Some(rtype)) =
            (f.next(), f.next(), f.next(), f.next())
        else {
            continue;
        };
        if !name.trim_end_matches('.').eq_ignore_ascii_case(&want)
            || !class.eq_ignore_ascii_case("IN")
            || !rtype.eq_ignore_ascii_case("TXT")
        {
            continue;
        }
        let Ok(ttl) = ttl.parse::<u32>() else {
            continue;
        };
        // rdata is the rest of the line after the type.
        let rdata = line
            .find(rtype)
            .map(|i| &line[i + rtype.len()..])
            .unwrap_or("");
        let strings = split_txt_rdata(rdata);
        let rec = parse_txt(node, strings.iter().map(String::as_str))?;
        return Ok((rec, ttl));
    }
    Err(RecordError::NoRecord)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Found(SocketAddr),
    NotFound,
    Querying,
}

#[derive(Debug, Clone)]
struct Entry {
    node: String,
    state: State,
    /// Answer valid until (or, while querying, query given up at).
    until_ms: u64,
    last_used_ms: u64,
    /// The last good answer and until when it may stand in for a failed
    /// query ([`STALE_MAX_SECS`] after it was last confirmed).
    last_good: Option<(SocketAddr, u64)>,
}

/// What [`DnsCache::lookup`] wants the platform to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheAnswer {
    /// The answer for the node now.
    pub result: LookupResult,
    /// True if the platform should start a query (the entry was missing or
    /// stale and has been marked as being queried).
    pub start_query: bool,
}

/// Answers with TTLs, least recently used evicted. Times are the
/// platform's monotonic milliseconds.
#[derive(Debug, Clone)]
pub struct DnsCache {
    entries: Vec<Entry>,
    cap: usize,
}

impl Default for DnsCache {
    fn default() -> Self {
        Self::new(DEFAULT_CACHE_ENTRIES)
    }
}

impl DnsCache {
    /// A cache holding at most `cap` nodes (at least 1).
    pub fn new(cap: usize) -> Self {
        DnsCache {
            entries: Vec::new(),
            cap: cap.max(1),
        }
    }

    /// Nodes held (in any state).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True if empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Looks `node` up. A fresh answer is returned as is. A missing or
    /// expired one becomes [`LookupResult::Pending`] with `start_query`
    /// set (once per [`QUERY_TIMEOUT_MS`]); the platform then queries and
    /// calls [`DnsCache::insert`]. Invalid node numbers are `NotFound`.
    pub fn lookup(&mut self, now_ms: u64, node: &str) -> CacheAnswer {
        if !is_node_number(node) {
            return CacheAnswer {
                result: LookupResult::NotFound,
                start_query: false,
            };
        }
        if let Some(e) = self.entries.iter_mut().find(|e| e.node == node) {
            e.last_used_ms = now_ms;
            let fresh = now_ms < e.until_ms;
            match (e.state, fresh) {
                (State::Found(a), true) => {
                    return CacheAnswer {
                        result: LookupResult::Found(a),
                        start_query: false,
                    }
                }
                (State::NotFound, true) => {
                    return CacheAnswer {
                        result: LookupResult::NotFound,
                        start_query: false,
                    }
                }
                (State::Querying, true) => {
                    return CacheAnswer {
                        result: LookupResult::Pending,
                        start_query: false,
                    }
                }
                _ => {
                    e.state = State::Querying;
                    e.until_ms = now_ms.saturating_add(QUERY_TIMEOUT_MS);
                    return CacheAnswer {
                        result: LookupResult::Pending,
                        start_query: true,
                    };
                }
            }
        }
        self.make_room();
        self.entries.push(Entry {
            node: node.into(),
            state: State::Querying,
            until_ms: now_ms.saturating_add(QUERY_TIMEOUT_MS),
            last_used_ms: now_ms,
            last_good: None,
        });
        CacheAnswer {
            result: LookupResult::Pending,
            start_query: true,
        }
    }

    /// The answer held for `node` without starting anything (expired
    /// answers and queries in flight are `Pending`).
    pub fn peek(&self, now_ms: u64, node: &str) -> LookupResult {
        match self.entries.iter().find(|e| e.node == node) {
            Some(e) if now_ms < e.until_ms => match e.state {
                State::Found(a) => LookupResult::Found(a),
                State::NotFound => LookupResult::NotFound,
                State::Querying => LookupResult::Pending,
            },
            Some(_) => LookupResult::Pending,
            None => LookupResult::NotFound,
        }
    }

    /// Stores a query's outcome: `Ok((addr, ttl))`, `Err(NoRecord)` (no
    /// such node), or any other error (a failed query, kept briefly). A
    /// failed query does not forget a good answer: the last one confirmed
    /// within [`STALE_MAX_SECS`] is served instead, so an unreachable DNS
    /// server does not cut off nodes the node already knows.
    pub fn insert(
        &mut self,
        now_ms: u64,
        node: &str,
        answer: Result<(SocketAddr, u32), RecordError>,
    ) {
        // Only a query that got no usable reply falls back on the last
        // good answer; a reply that says something else replaces it.
        let failed = matches!(answer, Err(RecordError::QueryFailed));
        let (state, ttl) = match answer {
            Ok((a, ttl)) => (State::Found(a), ttl.clamp(MIN_TTL_SECS, MAX_TTL_SECS)),
            Err(RecordError::NoRecord) => (State::NotFound, NEGATIVE_TTL_SECS),
            Err(_) => (State::NotFound, FAILURE_TTL_SECS),
        };
        let until_ms = now_ms.saturating_add(u64::from(ttl) * 1000);
        let good_until = now_ms.saturating_add(u64::from(STALE_MAX_SECS) * 1000);
        if let Some(e) = self.entries.iter_mut().find(|e| e.node == node) {
            e.until_ms = until_ms;
            e.state = match (state, failed, e.last_good) {
                (State::Found(a), _, _) => {
                    e.last_good = Some((a, good_until));
                    State::Found(a)
                }
                (_, true, Some((a, keep))) if now_ms < keep => State::Found(a),
                (s, true, _) => s,
                (s, false, _) => {
                    // The zone answered otherwise: forget the old address.
                    e.last_good = None;
                    s
                }
            };
            return;
        }
        if !is_node_number(node) {
            return;
        }
        self.make_room();
        self.entries.push(Entry {
            node: node.into(),
            state,
            until_ms,
            last_used_ms: now_ms,
            last_good: match state {
                State::Found(a) => Some((a, good_until)),
                _ => None,
            },
        });
    }

    fn make_room(&mut self) {
        while self.entries.len() >= self.cap {
            if let Some((i, _)) = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.last_used_ms)
            {
                self.entries.swap_remove(i);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn domain_names() {
        assert!(valid_domain(DOMAIN));
        assert!(valid_domain("nodes.example.org."));
        assert!(valid_domain("a-b.example"));
        assert!(!valid_domain(""));
        assert!(!valid_domain("localhost"));
        assert!(!valid_domain("nodes..example.org"));
        assert!(!valid_domain("-nodes.example.org"));
        assert!(!valid_domain("nodes-.example.org"));
        assert!(!valid_domain("nodes.example.org/x"));
        assert!(!valid_domain("nodes example.org"));
        let long_label = "a".repeat(64) + ".org";
        assert!(!valid_domain(&long_label));
        let long_name = "a.".repeat(127) + "org";
        assert!(!valid_domain(&long_name));
    }

    // Live answers for a registered node on 2026-11-30, with the node number
    // and address replaced by 123456 and a documentation address.
    const DIG_TXT: &str =
        "123456.nodes.allstarlink.org. 300 IN\tTXT\t\"NN=123456\" \"IP=203.0.113.7\" \"PT=4569\"\n";
    const DIG_A: &str = "123456.nodes.allstarlink.org. 300 IN\tA\t203.0.113.7\n";
    const DIG_SRV: &str =
        "_iax._udp.123456.nodes.allstarlink.org.\t300 IN SRV 10 10 4569 123456.nodes.allstarlink.org.\n";
    // A node number with no record: NOERROR, no answer lines.
    const DIG_NODATA: &str = "";

    fn addr() -> SocketAddr {
        "203.0.113.7:4569".parse().unwrap()
    }

    #[test]
    fn names() {
        assert_eq!(
            record_name("123456", DOMAIN).as_deref(),
            Some("123456.nodes.allstarlink.org")
        );
        assert_eq!(
            record_name("123456", "nodes.example.").as_deref(),
            Some("123456.nodes.example")
        );
        assert_eq!(record_name("12a", DOMAIN), None);
        assert_eq!(record_name("1", ""), None);
    }

    #[test]
    fn observed_txt_record() {
        let (rec, ttl) = parse_dig_answer("123456", DOMAIN, DIG_TXT).unwrap();
        assert_eq!(rec.addr, addr());
        assert_eq!(rec.node, "123456");
        assert_eq!(ttl, 300);
        // A and SRV lines are not TXT records.
        assert_eq!(
            parse_dig_answer("123456", DOMAIN, &alloc::format!("{DIG_A}{DIG_SRV}")),
            Err(RecordError::NoRecord)
        );
        assert_eq!(
            parse_dig_answer("123456", DOMAIN, DIG_NODATA),
            Err(RecordError::NoRecord)
        );
        // Another node's record in the output is ignored.
        assert_eq!(
            parse_dig_answer("654321", DOMAIN, DIG_TXT),
            Err(RecordError::NoRecord)
        );
    }

    #[test]
    fn txt_fields() {
        assert_eq!(
            parse_txt("123456", ["PT=4570", "IP=192.0.2.1", "NN=123456", "X=1"]),
            Ok(NodeRecord {
                node: "123456".into(),
                addr: "192.0.2.1:4570".parse().unwrap()
            })
        );
        // PT defaults to 4569.
        assert_eq!(parse_txt("1", ["IP=192.0.2.1"]).unwrap().addr.port(), 4569);
        assert_eq!(
            parse_txt("123456", ["NN=654321", "IP=192.0.2.1"]),
            Err(RecordError::WrongNode("654321".into()))
        );
        assert_eq!(parse_txt("1", ["IP=nope"]), Err(RecordError::BadIp));
        assert_eq!(parse_txt("1", ["NN=1"]), Err(RecordError::BadIp));
        assert_eq!(
            parse_txt("1", ["IP=192.0.2.1", "PT=70000"]),
            Err(RecordError::BadPort)
        );
        assert_eq!(
            parse_txt("1", ["IP=192.0.2.1", "PT=0"]),
            Err(RecordError::BadPort)
        );
        assert_eq!(parse_txt("1", []), Err(RecordError::NoRecord));
    }

    #[test]
    fn rdata_splitting() {
        assert_eq!(
            split_txt_rdata(r#""NN=1" "IP=192.0.2.1"  "PT=4569""#),
            vec!["NN=1", "IP=192.0.2.1", "PT=4569"]
        );
        assert_eq!(split_txt_rdata(r#""a\"b" c"#), vec!["a\"b", "c"]);
        assert!(split_txt_rdata("  ").is_empty());
    }

    #[test]
    fn cache_ttls_and_queries() {
        let mut c = DnsCache::new(2);
        // Miss: pending, query once.
        let a = c.lookup(0, "123456");
        assert_eq!(a.result, LookupResult::Pending);
        assert!(a.start_query);
        assert!(!c.lookup(10, "123456").start_query);
        // Answer with the record's TTL.
        c.insert(100, "123456", Ok((addr(), 300)));
        assert_eq!(c.lookup(200, "123456").result, LookupResult::Found(addr()));
        assert_eq!(c.peek(300_099, "123456"), LookupResult::Found(addr()));
        // Expired: pending again, new query.
        let a = c.lookup(300_100, "123456");
        assert_eq!((a.result, a.start_query), (LookupResult::Pending, true));
        // A query that never answers may be retried after the timeout.
        assert!(!c.lookup(300_200, "123456").start_query);
        assert!(c.lookup(300_100 + QUERY_TIMEOUT_MS, "123456").start_query);
        // No such node: negative answer for 60 s.
        c.insert(0, "1999", Err(RecordError::NoRecord));
        assert_eq!(c.lookup(59_999, "1999").result, LookupResult::NotFound);
        assert!(c.lookup(60_000, "1999").start_query);
        // TTLs are clamped.
        c.insert(0, "1999", Ok((addr(), 1)));
        assert_eq!(c.peek(29_999, "1999"), LookupResult::Found(addr()));
        // Capacity 2: the least recently used goes.
        // (see dns_outage_keeps_the_last_good_answer for failed queries)
        c.lookup(1_000_000, "2000");
        assert_eq!(c.len(), 2);
        assert_eq!(c.lookup(0, "x").result, LookupResult::NotFound);
    }

    #[test]
    fn dns_outage_keeps_the_last_good_answer() {
        let mut c = DnsCache::new(4);
        c.insert(0, "123456", Ok((addr(), 60)));
        // The answer expires; the refresh query fails (DNS unreachable).
        assert!(c.lookup(60_000, "123456").start_query);
        c.insert(60_000, "123456", Err(RecordError::QueryFailed));
        // The last good address is served, for FAILURE_TTL_SECS at a time.
        assert_eq!(
            c.lookup(60_001, "123456").result,
            LookupResult::Found(addr())
        );
        assert_eq!(c.peek(69_999, "123456"), LookupResult::Found(addr()));
        // ...until STALE_MAX_SECS after it was last confirmed.
        let late = u64::from(STALE_MAX_SECS) * 1000;
        assert!(c.lookup(late, "123456").start_query);
        c.insert(late, "123456", Err(RecordError::QueryFailed));
        assert_eq!(c.peek(late + 1, "123456"), LookupResult::NotFound);
        // A fresh answer renews it; "no such node" forgets it.
        c.insert(late + 2, "123456", Ok((addr(), 30)));
        c.insert(late + 40_000, "123456", Err(RecordError::NoRecord));
        c.insert(late + 40_001, "123456", Err(RecordError::QueryFailed));
        assert_eq!(c.peek(late + 40_002, "123456"), LookupResult::NotFound);
        // A node never found stays not found while queries fail.
        c.insert(0, "1999", Err(RecordError::QueryFailed));
        assert_eq!(c.peek(1, "1999"), LookupResult::NotFound);
    }
}
