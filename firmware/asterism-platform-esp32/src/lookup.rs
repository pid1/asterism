//! Node lookup on the device: AllStarLink DNS (`<node>.nodes.allstarlink.org`
//! TXT, which carries address and port) with a bounded TTL cache, resolved
//! on a low-priority thread on core 0. lwIP's resolver only asks for A and
//! AAAA, so the TXT query is sent over UDP to the resolver lwIP was given by
//! DHCP; the message codec is `asterism_plugin_lookup_asl_dns::wire`.
//!
//! The node thread never waits: a miss answers `Pending` and queues the
//! node number on a bounded channel; when the answer is in the cache the
//! worker sends the node number back so pending inbound links can be
//! decided ([`DeviceLookup::take_done`]). Outbound links started by DTMF
//! are retried by the core on each tick.
//!
//! The static node table (`nodes`) is consulted first, as ASL3 consults
//! its own `[nodes]`: a node in it is answered at once, with no query.
//!
//! With a `link_allowlist`, nodes outside it are `NotFound` without a
//! query (and without consulting the table), so no link can be placed to
//! them.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use asterism_core::lookup::{LookupResult, NodeLookup, StaticLookup};
use asterism_plugin_lookup_asl_dns::{self as asl_dns, wire, DnsCache, RecordError};
use esp_idf_svc::hal::cpu::Core;

use crate::sys::{self, spawn, StackIn, ThreadSpec};

/// Nodes held in the cache.
pub const CACHE_ENTRIES: usize = 32;
/// Queries waiting for the worker; more are dropped (and retried after the
/// cache's query timeout).
pub const QUERY_QUEUE: usize = 4;
/// Finished-query notices waiting for the node thread.
const DONE_QUEUE: usize = 8;
/// Wait for one reply.
const REPLY_TIMEOUT: Duration = Duration::from_millis(1_500);
/// Attempts per query.
const TRIES: usize = 2;
/// Worker stack (measured high-water mark is reported in the status line).
pub const STACK: usize = 6 * 1024;

/// What a lookup sees of the outcome of the last query, for logs.
#[derive(Debug, Default)]
pub struct DnsStats {
    /// Queries answered with an address.
    pub found: AtomicU32,
    /// Queries answered "no such node".
    pub not_found: AtomicU32,
    /// Queries that failed (timeout, server error, bad reply).
    pub failed: AtomicU32,
    /// Queries dropped because the queue was full.
    pub dropped: AtomicU32,
}

/// The device's [`NodeLookup`].
pub struct DeviceLookup {
    domain: String,
    table: StaticLookup,
    allow: Option<Vec<String>>,
    cache: Mutex<DnsCache>,
    queries: SyncSender<String>,
    done: Mutex<Receiver<String>>,
    /// Counters for the status line.
    pub stats: Arc<DnsStats>,
}

impl DeviceLookup {
    /// Starts the worker thread and returns the lookup. `allow`: the only
    /// nodes that resolve (`link_allowlist`), or `None` for all; `table`:
    /// the static node table, consulted before DNS; `domain`: the zone for
    /// DNS queries.
    pub fn spawn(
        allow: Option<Vec<String>>,
        table: StaticLookup,
        domain: &str,
    ) -> anyhow::Result<Arc<Self>> {
        let (q_tx, q_rx) = sync_channel::<String>(QUERY_QUEUE);
        let (done_tx, done_rx) = sync_channel::<String>(DONE_QUEUE);
        let lookup = Arc::new(DeviceLookup {
            domain: domain.into(),
            table,
            allow,
            cache: Mutex::new(DnsCache::new(CACHE_ENTRIES)),
            queries: q_tx,
            done: Mutex::new(done_rx),
            stats: Arc::new(DnsStats::default()),
        });
        let weak = Arc::downgrade(&lookup);
        let domain = lookup.domain.clone();
        let stats = lookup.stats.clone();
        spawn(
            ThreadSpec {
                name: c"asl-dns",
                core: Core::Core0,
                priority: 4,
                stack: STACK,
                stack_in: StackIn::Psram,
            },
            move || {
                for node in q_rx {
                    let answer = resolve(&node, &domain);
                    let counter = match &answer {
                        Ok(_) => &stats.found,
                        Err(RecordError::NoRecord) => &stats.not_found,
                        Err(_) => &stats.failed,
                    };
                    counter.fetch_add(1, Ordering::Relaxed);
                    let Some(l) = weak.upgrade() else { break };
                    if let Ok(mut c) = l.cache.lock() {
                        c.insert(sys::now_ms(), &node, answer);
                    }
                    drop(l);
                    sys::record_stack_high_water(sys::StackSlot::Dns);
                    // Full: the node thread is behind and retries anyway.
                    let _ = done_tx.try_send(node);
                }
            },
        )?;
        Ok(lookup)
    }

    /// True if `node` may be linked (in or out) under the allowlist.
    pub fn allowed(&self, node: &str) -> bool {
        self.allow
            .as_ref()
            .is_none_or(|a| a.iter().any(|n| n == node))
    }

    /// Node numbers whose query finished since the last call (non-blocking).
    pub fn take_done(&self) -> usize {
        match self.done.try_lock() {
            Ok(rx) => rx.try_iter().count(),
            Err(_) => 0,
        }
    }
}

impl NodeLookup for DeviceLookup {
    fn lookup(&self, node: &str) -> LookupResult {
        if !self.allowed(node) {
            return LookupResult::NotFound;
        }
        if let r @ LookupResult::Found(_) = self.table.lookup(node) {
            return r;
        }
        let Ok(mut cache) = self.cache.try_lock() else {
            // The worker is inserting; ask again on the next tick.
            return LookupResult::Pending;
        };
        let a = cache.lookup(sys::now_ms(), node);
        if a.start_query {
            match self.queries.try_send(node.to_string()) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    self.stats.dropped.fetch_add(1, Ordering::Relaxed);
                }
                Err(TrySendError::Disconnected(_)) => return LookupResult::NotFound,
            }
        }
        a.result
    }
}

/// The first DNS server lwIP has (from DHCP), if any.
fn dns_server() -> Option<Ipv4Addr> {
    // SAFETY: dns_getserver returns a pointer into lwIP's static server
    // table (never null for an index below DNS_MAX_SERVERS); we copy it.
    let ip = unsafe {
        let p = esp_idf_svc::sys::dns_getserver(0);
        if p.is_null() {
            return None;
        }
        *p
    };
    if u32::from(ip.type_) != esp_idf_svc::sys::lwip_ip_addr_type_IPADDR_TYPE_V4 {
        return None;
    }
    // SAFETY: type_ is IPv4, so the ip4 member is the one that was written.
    let raw = unsafe { ip.u_addr.ip4.addr };
    // lwIP keeps addresses in network byte order.
    let a = Ipv4Addr::from(raw.to_le_bytes());
    (!a.is_unspecified()).then_some(a)
}

/// Resolves one node over UDP (blocking; worker thread only).
fn resolve(node: &str, domain: &str) -> Result<(SocketAddr, u32), RecordError> {
    let name = asl_dns::record_name(node, domain).ok_or(RecordError::NoRecord)?;
    let server = SocketAddr::V4(SocketAddrV4::new(
        dns_server().ok_or(RecordError::QueryFailed)?,
        53,
    ));
    let socket = UdpSocket::bind(("0.0.0.0", 0)).map_err(|_| RecordError::QueryFailed)?;
    socket
        .set_read_timeout(Some(REPLY_TIMEOUT))
        .map_err(|_| RecordError::QueryFailed)?;
    let mut buf = [0u8; wire::MAX_UDP_MESSAGE];
    for _ in 0..TRIES {
        let id = sys::random_u64() as u16;
        let Some(q) = wire::encode_txt_query(id, &name) else {
            return Err(RecordError::NoRecord);
        };
        if socket.send_to(&q, server).is_err() {
            continue;
        }
        // Read until our reply or the timeout; ignore strays.
        loop {
            match socket.recv_from(&mut buf) {
                Ok((n, from)) if from == server => {
                    match wire::node_from_response(node, domain, id, &buf[..n]) {
                        Err(RecordError::QueryFailed)
                            if wire::parse_txt_response(id, &name, &buf[..n])
                                == Err(wire::WireError::NotOurReply) =>
                        {
                            continue
                        }
                        r => return r.map(|(rec, ttl)| (rec.addr, ttl)),
                    }
                }
                Ok(_) => continue,
                Err(_) => break,
            }
        }
    }
    Err(RecordError::QueryFailed)
}
