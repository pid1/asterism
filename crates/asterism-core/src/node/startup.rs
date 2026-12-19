//! The startup link: one node this node links to by itself after it starts,
//! and again whenever that link is lost.
//!
//! It places the link through the same lookup and [`Node::connect`] as a
//! link command, so an allowlist in the lookup and maintenance apply. Waits
//! between attempts double from [`RETRY_MIN_MS`] to [`RETRY_MAX_MS`], and
//! start over once a link has stayed up for [`STABLE_MS`].
//!
//! A person's command wins. `*1` for that node, or `*76`, stops it until
//! the next restart; `*2` or `*3` for that node starts it again, in the mode
//! commanded, so a link turned to listen-only never comes back two-way.

use alloc::string::{String, ToString};

use super::{Auth, DtmfCommand, Event, LegRole, LinkTarget, Node};
use crate::call::Transmit;
use crate::lookup::{is_node_number, LookupResult};

/// First attempt, after the node's first tick.
pub const FIRST_ATTEMPT_MS: u64 = 5_000;
/// Shortest wait before another attempt.
pub const RETRY_MIN_MS: u64 = 15_000;
/// Longest wait before another attempt.
pub const RETRY_MAX_MS: u64 = 300_000;
/// A link up this long resets the wait to [`RETRY_MIN_MS`].
pub const STABLE_MS: u64 = 300_000;
/// How long one attempt waits for an asynchronous node lookup.
const LOOKUP_WAIT_MS: u64 = 5_000;

/// The startup link, as a status view shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupLinkStatus {
    /// The node it links to.
    pub node: String,
    /// The mode it links in.
    pub role: LegRole,
    /// A command stopped it; it starts again with the node.
    pub stopped: bool,
}

#[derive(Debug, Clone)]
pub(super) struct StartupLink {
    status: StartupLinkStatus,
    /// When the next attempt is due; `None` before the first tick.
    next_ms: Option<u64>,
    /// The wait after the next failure or loss.
    wait_ms: u64,
    /// An attempt was made since `wait_ms` was last reset.
    attempted: bool,
    /// When the attempt in progress asked for the address.
    lookup_since: Option<u64>,
    /// Since when the link has been up.
    up_since: Option<u64>,
}

impl StartupLink {
    /// Counts an attempt: the next wait is longer than the last.
    fn note_attempt(&mut self) {
        if self.attempted {
            self.wait_ms = (self.wait_ms * 2).min(RETRY_MAX_MS);
        }
        self.attempted = true;
        self.lookup_since = None;
    }

    fn reset_wait(&mut self) {
        self.wait_ms = RETRY_MIN_MS;
        self.attempted = false;
    }
}

impl<A: Auth> Node<A> {
    /// Keeps a link to `node` in mode `role`, starting shortly after the
    /// next tick (see `node/startup.rs`). Returns false, and keeps none, if
    /// `node` is not a node number or is this node.
    pub fn set_startup_link(&mut self, node: &str, role: LegRole) -> bool {
        if !is_node_number(node) || node == self.config.node_number {
            self.startup = None;
            return false;
        }
        self.startup = Some(StartupLink {
            status: StartupLinkStatus {
                node: node.into(),
                role,
                stopped: false,
            },
            next_ms: None,
            wait_ms: RETRY_MIN_MS,
            attempted: false,
            lookup_since: None,
            up_since: None,
        });
        true
    }

    /// The platform's network came back (or its address changed): the
    /// startup link is tried shortly, not after a wait that grew while
    /// nothing could be reached.
    pub fn network_back(&mut self, now_ms: u64) {
        if let Some(s) = &mut self.startup {
            s.reset_wait();
            s.lookup_since = None;
            s.next_ms = Some(now_ms.saturating_add(FIRST_ATTEMPT_MS));
        }
    }

    pub(super) fn startup_status(&self) -> Option<StartupLinkStatus> {
        self.startup.as_ref().map(|s| s.status.clone())
    }

    /// Takes note of a person's link command. Returns true if it stopped a
    /// startup link that was still wanted.
    pub(super) fn startup_command(&mut self, now_ms: u64, cmd: &DtmfCommand) -> bool {
        let Some(s) = &mut self.startup else {
            return false;
        };
        let role = match cmd {
            DtmfCommand::DisconnectAll => None,
            DtmfCommand::Disconnect(n) if *n == s.status.node => None,
            DtmfCommand::Monitor(n) if *n == s.status.node => Some(LegRole::MonitorOnly),
            DtmfCommand::Transceive(n) if *n == s.status.node => Some(LegRole::Transceive),
            _ => return false,
        };
        let was_wanted = !s.status.stopped;
        s.lookup_since = None;
        match role {
            None => s.status.stopped = true,
            Some(role) => {
                // The command itself is the first attempt.
                s.status.role = role;
                s.status.stopped = false;
                s.reset_wait();
                s.attempted = true;
                s.next_ms = Some(now_ms.saturating_add(RETRY_MIN_MS));
            }
        }
        role.is_none() && was_wanted
    }

    /// Places the startup link when one is due.
    pub(super) fn startup_timer(&mut self, now_ms: u64, out: &mut dyn Transmit) {
        // Out of `self` while the node works on it.
        let Some(mut s) = self.startup.take() else {
            return;
        };
        self.startup_step(now_ms, &mut s, out);
        self.startup = Some(s);
    }

    fn startup_step(&mut self, now_ms: u64, s: &mut StartupLink, out: &mut dyn Transmit) {
        if s.status.stopped {
            s.up_since = None;
            return;
        }
        let next = *s
            .next_ms
            .get_or_insert(now_ms.saturating_add(FIRST_ATTEMPT_MS));
        if let Some(up) = self.node_leg(&s.status.node).map(super::Leg::is_up) {
            // Linked, by us or by them, or being set up: the wait runs from
            // the moment that ends.
            s.lookup_since = None;
            if up {
                let since = *s.up_since.get_or_insert(now_ms);
                if now_ms.saturating_sub(since) >= STABLE_MS {
                    s.reset_wait();
                }
            }
            s.next_ms = Some(now_ms.saturating_add(s.wait_ms));
            return;
        }
        s.up_since = None;
        if self.refuse_new {
            s.lookup_since = None;
            return;
        }
        if now_ms < next {
            return;
        }
        let failed = match self.lookup.lookup(&s.status.node) {
            LookupResult::Pending => {
                let since = *s.lookup_since.get_or_insert(now_ms);
                if now_ms.saturating_sub(since) < LOOKUP_WAIT_MS {
                    return;
                }
                String::from("node lookup timed out")
            }
            LookupResult::NotFound => String::from("node not found"),
            LookupResult::Found(addr) => {
                let target = LinkTarget {
                    node: &s.status.node,
                    addr,
                };
                match self.connect(now_ms, target, s.status.role, out) {
                    Ok(leg) => {
                        self.mark_startup_leg(leg);
                        s.note_attempt();
                        s.next_ms = Some(now_ms.saturating_add(s.wait_ms));
                        return;
                    }
                    Err(e) => e.to_string(),
                }
            }
        };
        s.note_attempt();
        s.next_ms = Some(now_ms.saturating_add(s.wait_ms));
        self.emit(Event::StartupLinkFailed {
            node: s.status.node.clone(),
            reason: failed,
            retry_ms: s.wait_ms,
        });
    }
}
