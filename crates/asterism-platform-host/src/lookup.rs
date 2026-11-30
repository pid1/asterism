//! Node lookup for the host: the `[nodes]` table, optionally backed by DNS
//! under `nodes.allstarlink.org` on a helper thread.
//!
//! The DNS query runs `dig +noall +answer TXT <node>.<domain>` (the TXT
//! record carries address and port, see `asterism-plugin-lookup-asl-dns`).
//! If `dig` is not installed it falls back to the system resolver's A
//! record (`getaddrinfo`) with port 4569 and a 60 s lifetime. Lookups from
//! the UDP loop never block: a miss answers Pending and queues a query.

use std::net::{SocketAddr, ToSocketAddrs};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use asterism_core::lookup::{LookupResult, NodeLookup, StaticLookup, IAX_DEFAULT_PORT};
use asterism_plugin_lookup_asl_dns::{self as asl_dns, DnsCache, RecordError};

/// Queries waiting for the resolver thread; more are dropped (and retried
/// after the cache's query timeout).
const MAX_QUEUED_QUERIES: usize = 16;
/// Lifetime of an answer from the A-record fallback.
const FALLBACK_TTL_SECS: u32 = 60;

/// The host's [`NodeLookup`]: the static table first (like ASL3's
/// `[nodes]` stanza), then DNS if enabled.
#[derive(Debug)]
pub struct HostLookup {
    table: StaticLookup,
    dns: Option<Dns>,
}

#[derive(Debug)]
struct Dns {
    domain: String,
    cache: Mutex<DnsCache>,
    start: Instant,
    queries: SyncSender<String>,
}

impl HostLookup {
    /// Static table only.
    pub fn new_static(table: StaticLookup) -> Arc<Self> {
        Arc::new(HostLookup { table, dns: None })
    }

    /// Static table, then DNS under `domain`. Spawns the resolver thread;
    /// each finished query's node number is sent on the returned channel.
    pub fn new_dns(
        table: StaticLookup,
        domain: &str,
    ) -> std::io::Result<(Arc<Self>, Receiver<String>)> {
        let (q_tx, q_rx) = mpsc::sync_channel::<String>(MAX_QUEUED_QUERIES);
        let (done_tx, done_rx) = mpsc::channel::<String>();
        let lookup = Arc::new(HostLookup {
            table,
            dns: Some(Dns {
                domain: domain.into(),
                cache: Mutex::new(DnsCache::default()),
                start: Instant::now(),
                queries: q_tx,
            }),
        });
        let weak = Arc::downgrade(&lookup);
        let domain = domain.to_string();
        std::thread::Builder::new()
            .name("asl-dns".into())
            .spawn(move || {
                for node in q_rx {
                    let answer = resolve(&node, &domain);
                    let Some(l) = weak.upgrade() else { break };
                    if let Some(d) = &l.dns {
                        let now = d.start.elapsed().as_millis() as u64;
                        if let Ok(mut c) = d.cache.lock() {
                            c.insert(now, &node, answer);
                        }
                    }
                    if done_tx.send(node).is_err() {
                        break;
                    }
                }
            })?;
        Ok((lookup, done_rx))
    }

    /// The static table.
    pub fn table(&self) -> &StaticLookup {
        &self.table
    }

    /// The DNS domain, if DNS is enabled.
    pub fn domain(&self) -> Option<&str> {
        self.dns.as_ref().map(|d| d.domain.as_str())
    }
}

impl NodeLookup for HostLookup {
    fn lookup(&self, node: &str) -> LookupResult {
        if let r @ LookupResult::Found(_) = self.table.lookup(node) {
            return r;
        }
        let Some(d) = &self.dns else {
            return LookupResult::NotFound;
        };
        let now = d.start.elapsed().as_millis() as u64;
        let Ok(mut cache) = d.cache.lock() else {
            return LookupResult::NotFound;
        };
        let a = cache.lookup(now, node);
        if a.start_query {
            match d.queries.try_send(node.to_string()) {
                Ok(()) | Err(TrySendError::Full(_)) => {}
                Err(TrySendError::Disconnected(_)) => return LookupResult::NotFound,
            }
        }
        a.result
    }
}

/// Resolves one node (blocking; resolver thread only).
pub fn resolve(node: &str, domain: &str) -> Result<(SocketAddr, u32), RecordError> {
    let Some(name) = asl_dns::record_name(node, domain) else {
        return Err(RecordError::NoRecord);
    };
    let out = Command::new("dig")
        .args(["+noall", "+answer", "+time=2", "+tries=2", "TXT", &name])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let text = String::from_utf8_lossy(&o.stdout);
            asl_dns::parse_dig_answer(node, domain, &text).map(|(r, ttl)| (r.addr, ttl))
        }
        // dig ran but the query failed (timeout, SERVFAIL).
        Ok(_) => Err(RecordError::BadIp),
        // No dig: the system resolver's A record.
        Err(_) => match (name.as_str(), IAX_DEFAULT_PORT).to_socket_addrs() {
            Ok(mut addrs) => addrs
                .find(SocketAddr::is_ipv4)
                .map(|a| (a, FALLBACK_TTL_SECS))
                .ok_or(RecordError::NoRecord),
            Err(_) => Err(RecordError::NoRecord),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_first_and_no_dns() {
        let mut t = StaticLookup::new();
        t.insert("1998", "127.0.0.1:4569".parse().unwrap());
        let l = HostLookup::new_static(t);
        assert!(matches!(l.lookup("1998"), LookupResult::Found(_)));
        assert_eq!(l.lookup("1999"), LookupResult::NotFound);
        assert_eq!(l.domain(), None);
    }

    #[test]
    fn dns_miss_is_pending_and_never_blocks() {
        // A domain that cannot resolve (RFC 6761 .invalid): the miss is
        // Pending at once, then NotFound once the thread has answered.
        let (l, done) = HostLookup::new_dns(StaticLookup::new(), "nodes.invalid").unwrap();
        let t = Instant::now();
        assert_eq!(l.lookup("123456"), LookupResult::Pending);
        assert!(t.elapsed().as_millis() < 100);
        let node = done
            .recv_timeout(std::time::Duration::from_secs(20))
            .unwrap();
        assert_eq!(node, "123456");
        assert_eq!(l.lookup("123456"), LookupResult::NotFound);
    }
}
