//! The node thread: pinned to core 1 at high priority, owns the UDP socket
//! and the [`Node`], ticks it every 20 ms from the monotonic clock, and
//! never blocks on anything but the socket's short receive timeout.
//!
//! It does no logging of its own in steady state: event lines go to the
//! logger (the main task, core 0) over a bounded channel, and counters are
//! published to a shared [`NodeStats`] once a second with `try_lock`.

use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use asterism_core::frame::IaxSubclass;
use asterism_core::ie;
use asterism_core::jitter::Pcm;
use asterism_core::lookup::{LookupResult, NodeLookup};
use asterism_core::node::{CAUSE_NO_AUTHORITY, Q850_NOT_SUBSCRIBED};
use asterism_core::token::TokenKey;
use asterism_core::{
    Auth, AuthChain, AuthDecision, AuthTicket, Event, InboundCall, LegId, LegKind, LegRole, Node,
    NodeConfig, StatusSnapshot, Transmit,
};
use asterism_core::{Frame, FrameKind};
use asterism_plugin_auth_asl_node::{
    self as asl_node, AslNodeAuth, OwnPublicIp, SourceMatch, Verdict,
};
use asterism_plugin_auth_asl_public as asl_public;
use asterism_plugin_auth_iaxclient::CommandPolicy;
use esp_idf_svc::hal::cpu::Core;

use crate::events::describe;
use crate::lookup::DeviceLookup;
use crate::sys::{self, spawn, StackIn, ThreadSpec};
use crate::validator::{self, Validator};

/// Tick period.
pub const TICK_US: u64 = 20_000;
/// A tick later than this counts as late.
pub const LATE_US: u64 = 5_000;
/// FreeRTOS priority of the node thread (Wi-Fi runs at 23 on core 0, lwIP's
/// tcpip task at 18).
pub const PRIORITY: u8 = 20;

/// Counters published by the node thread.
#[derive(Debug, Clone, Default)]
pub struct NodeStats {
    /// Ticks run.
    pub ticks: u64,
    /// Ticks that started more than [`LATE_US`] after their due time.
    pub late_ticks: u64,
    /// Worst tick lateness, µs.
    pub max_late_us: u64,
    /// Worst tick lateness in the last complete minute (3000 ticks), µs.
    pub max_late_minute_us: u64,
    /// Worst tick lateness in the minute in progress, µs.
    pub max_late_window_us: u64,
    /// Ticks skipped because the thread fell a whole period behind.
    pub skipped_ticks: u64,
    /// Datagrams received.
    pub rx: u64,
    /// Datagrams sent.
    pub tx: u64,
    /// Full frames we retransmitted (R bit set on send).
    pub tx_retransmits: u64,
    /// Full frames peers retransmitted to us (R bit set on receive).
    pub rx_retransmits: u64,
    /// Send errors.
    pub send_errors: u64,
    /// Log lines dropped because the logger fell behind.
    pub log_dropped: u64,
    /// External validations rejected by the 5 s deadline.
    pub validation_timeouts: u64,
    /// Latest core snapshot.
    pub snapshot: Option<StatusSnapshot>,
}

/// What the node thread needs.
pub struct NodeSetup {
    /// NodeConfig for the core.
    pub config: NodeConfig,
    /// UDP port to bind on all interfaces.
    pub port: u16,
    /// Auth plugins.
    pub auth: AuthChain,
    /// Add an echo test leg.
    pub echo: bool,
    /// Validator for `allstar-public` logins, if that plugin is enabled.
    pub validator: Option<Validator>,
    /// Log lines to the logger.
    pub log: SyncSender<String>,
    /// Published counters.
    pub stats: Arc<Mutex<NodeStats>>,
    /// Node lookup (DNS), shared with the `asl-node` plugin in `auth`.
    pub lookup: Arc<DeviceLookup>,
    /// A second `asl-node` instance to finish links whose lookup was
    /// pending; `None` if inbound node links are off.
    pub node_auth: Option<AslNodeAuth<Arc<DeviceLookup>>>,
    /// Which client accounts may run DTMF commands (from the `iaxclient`
    /// plugin); every other client leg may not.
    pub command_policy: CommandPolicy,
    /// Unusable access settings found at start (logged already), for the
    /// status snapshot.
    pub config_problems: u32,
    /// This node's public address as the registration server saw it (for
    /// noting same-NAT links in the log).
    pub own_public: Arc<OwnPublicIp>,
    /// Audio announcements, if on ([`crate::announce::setup`]).
    pub announcer: Option<crate::announce::Announcer>,
}

/// Inbound node links waiting for their lookup, at most.
const MAX_PENDING_NODE_AUTH: usize = 8;
/// Give up on a pending inbound link after this (the core's setup timeout
/// is 10 s and rejects it itself).
const PENDING_NODE_AUTH_MS: u64 = 11_000;

/// An inbound node link waiting for a lookup.
struct PendingNodeAuth {
    ticket: AuthTicket,
    from: SocketAddr,
    called_number: String,
    calling_number: String,
    until_ms: u64,
}

/// Starts the node thread on core 1. Binds the socket first so a bind error
/// is returned here.
pub fn spawn_thread(setup: NodeSetup) -> anyhow::Result<()> {
    let socket = UdpSocket::bind(("0.0.0.0", setup.port))?;
    log::info!(
        "node {}: UDP bound on {}",
        setup.config.node_number,
        socket.local_addr()?
    );
    spawn(
        ThreadSpec {
            name: c"node",
            core: Core::Core1,
            priority: PRIORITY,
            // Measured on the E290: 7.3 KB used at most (a node link, two
            // clients and DTMF commands over three 10-minute soaks); 10 KB
            // keeps about 1.4x of that. Stays in internal RAM: this is the
            // audio thread.
            stack: 10 * 1024,
            stack_in: StackIn::Internal,
        },
        move || {
            if let Err(e) = run(setup, socket) {
                log::error!("node thread stopped: {e}");
            }
        },
    )?;
    Ok(())
}

fn is_retransmit(d: &[u8]) -> bool {
    // Full frame (F bit) with the R bit set on the destination call number.
    d.len() >= 12 && d[0] & 0x80 != 0 && d[2] & 0x80 != 0
}

/// Call-setup frames traced per minute at most; the rest are counted.
const SETUP_TRACE_PER_MIN: u32 = 60;

/// Call-setup trace (issue #58): one log line for every call-setup frame the
/// node thread receives or sends (NEW, CALLTOKEN, AUTHREQ, AUTHREP, ACCEPT,
/// REJECT, INVAL), with the node thread's millisecond clock, so the board's
/// side of a failing call can be lined up with a client capture. Logs call
/// numbers, sequence numbers and the CALLTOKEN's length; never token, challenge
/// or MD5 values. Rate-limited.
#[derive(Default)]
struct SetupTrace {
    lines: Vec<String>,
    window_start_ms: u64,
    in_window: u32,
    suppressed: u32,
}

impl SetupTrace {
    fn note(&mut self, now_ms: u64, dir: &str, peer: SocketAddr, datagram: &[u8]) {
        let Ok(Frame::Full(f)) = Frame::parse(datagram) else {
            return;
        };
        let FrameKind::Iax(sub) = f.kind else { return };
        if !matches!(
            sub,
            IaxSubclass::New
                | IaxSubclass::CallToken
                | IaxSubclass::AuthReq
                | IaxSubclass::AuthRep
                | IaxSubclass::Accept
                | IaxSubclass::Reject
                | IaxSubclass::Inval
        ) {
            return;
        }
        if now_ms.saturating_sub(self.window_start_ms) >= 60_000 {
            if self.suppressed > 0 {
                self.lines.push(format!(
                    "setup: {} setup frames not traced in the last minute (rate limit)",
                    self.suppressed
                ));
            }
            self.window_start_ms = now_ms;
            self.in_window = 0;
            self.suppressed = 0;
        }
        if self.in_window >= SETUP_TRACE_PER_MIN {
            self.suppressed += 1;
            return;
        }
        self.in_window += 1;
        let token = match sub {
            IaxSubclass::New | IaxSubclass::CallToken => {
                match ie::find(f.payload, ie::id::CALLTOKEN) {
                    Some(t) => format!(" token {} bytes", t.data.len()),
                    None => " no token".to_string(),
                }
            }
            _ => String::new(),
        };
        self.lines.push(format!(
            "setup: {dir} {sub:?} {} {peer} src call {} dst call {} oseq {} iseq {}{token} at {now_ms} ms",
            if dir == "rx" { "from" } else { "to" },
            f.src_call,
            f.dst_call,
            f.oseqno,
            f.iseqno,
        ) + if f.retransmit { " (retransmit)" } else { "" });
    }
}

struct Udp<'a> {
    socket: &'a UdpSocket,
    stats: &'a mut NodeStats,
    setup: &'a mut SetupTrace,
}

impl Transmit for Udp<'_> {
    fn send(&mut self, to: SocketAddr, datagram: &[u8]) {
        self.setup.note(sys::now_ms(), "tx", to, datagram);
        if is_retransmit(datagram) {
            self.stats.tx_retransmits += 1;
        }
        match self.socket.send_to(datagram, to) {
            Ok(_) => self.stats.tx += 1,
            Err(_) => self.stats.send_errors += 1,
        }
    }
}

fn reject() -> AuthDecision {
    AuthDecision::Reject {
        cause: CAUSE_NO_AUTHORITY,
        code: Q850_NOT_SUBSCRIBED,
    }
}

/// Frames recorded by the echo leg (60 s).
const ECHO_MAX_FRAMES: usize = 3_000;
/// Silence from the bridge after which the talker is considered unkeyed.
const ECHO_UNKEY_MS: u64 = 60;
/// Delay before playback.
const ECHO_DELAY_MS: u64 = 1_000;

enum EchoState {
    Idle,
    Recording { last_ms: u64 },
    Playing { pos: usize },
}

/// Test echo leg on the core's local-leg API: records what the bridge sends
/// it and plays it back 1 s after the talker stops. Same behaviour as the
/// host's `--echo`.
struct Echo {
    leg: LegId,
    frames: Vec<Pcm>,
    state: EchoState,
}

impl Echo {
    fn step<A: Auth>(&mut self, node: &mut Node<A>, now_ms: u64) {
        while let Some(f) = node.local_pull(self.leg) {
            if matches!(self.state, EchoState::Playing { .. }) {
                continue;
            }
            if self.frames.len() < ECHO_MAX_FRAMES {
                self.frames.push(f);
            }
            self.state = EchoState::Recording { last_ms: now_ms };
        }
        match self.state {
            EchoState::Idle => {}
            EchoState::Recording { last_ms } => {
                if now_ms.saturating_sub(last_ms) >= ECHO_DELAY_MS + ECHO_UNKEY_MS {
                    self.state = EchoState::Playing { pos: 0 };
                }
            }
            EchoState::Playing { pos } => match self.frames.get(pos) {
                Some(f) => {
                    if node.local_push(self.leg, *f) {
                        self.state = EchoState::Playing { pos: pos + 1 };
                    }
                }
                None => {
                    self.frames.clear();
                    self.state = EchoState::Idle;
                }
            },
        }
    }
}

struct Runner {
    socket: UdpSocket,
    node: Node<AuthChain>,
    echo: Option<Echo>,
    validator: Option<Validator>,
    /// Outstanding external checks and their deadlines (ms).
    pending: Vec<(AuthTicket, u64)>,
    log: SyncSender<String>,
    stats: NodeStats,
    setup: SetupTrace,
    lookup: Arc<DeviceLookup>,
    node_auth: Option<AslNodeAuth<Arc<DeviceLookup>>>,
    pending_node_auth: Vec<PendingNodeAuth>,
    command_policy: CommandPolicy,
    own_public: Arc<OwnPublicIp>,
}

impl Runner {
    fn say(&mut self, line: String) {
        match self.log.try_send(line) {
            Ok(()) => {}
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                self.stats.log_dropped += 1
            }
        }
    }

    fn resolve(&mut self, ticket: AuthTicket, decision: AuthDecision) {
        let now = sys::now_ms();
        let mut out = Udp {
            socket: &self.socket,
            stats: &mut self.stats,
            setup: &mut self.setup,
        };
        self.node.resolve_auth(now, ticket, decision, &mut out);
    }

    fn drain_events(&mut self) {
        for line in std::mem::take(&mut self.setup.lines) {
            self.say(line);
        }
        while let Some(e) = self.node.poll_event() {
            let mut line = describe(&e);
            if let Event::LegDown { leg, .. } = &e {
                // The leg is gone from the core; its counters as of the last
                // once-a-second snapshot.
                let j = self
                    .stats
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.legs.iter().find(|l| l.leg == *leg))
                    .map(|l| l.jitter);
                if let Some(j) = j {
                    line.push_str(&format!(
                        " (jitter <=1 s before: received {} late {} lost {} concealed {}; node tx retransmits so far {})",
                        j.received, j.late, j.lost, j.concealed, self.stats.tx_retransmits
                    ));
                }
            }
            if let Event::LegUp {
                kind: LegKind::Node,
                peer,
                calling_number,
                ..
            } = &e
            {
                // Note links let in by the same-NAT rule (the lookup answers
                // from its table or cache here; it never blocks).
                if let LookupResult::Found(a) = self.lookup.lookup(calling_number) {
                    if asl_node::source_check(peer.ip(), a.ip(), self.own_public.get())
                        == SourceMatch::SameNat
                    {
                        line.push_str(
                            " (same NAT: the lookup gives this node's own public address)",
                        );
                    }
                }
            }
            if let Event::DtmfCommand {
                result: Err(msg), ..
            } = &e
            {
                // The allowlist answers NotFound for other nodes.
                let node = msg
                    .strip_prefix("node ")
                    .and_then(|m| m.strip_suffix(" not found"));
                if node.is_some_and(|n| !self.lookup.allowed(n)) {
                    line.push_str(" (not in link_allowlist)");
                }
            }
            self.say(line);
            match e {
                Event::AuthExternal {
                    ticket,
                    username,
                    calling_name,
                    ..
                } => self.start_check(ticket, &username, &calling_name),
                Event::AuthPending {
                    ticket,
                    from,
                    username,
                    called_number,
                    calling_number,
                    ..
                } => {
                    if self.node_auth.is_some()
                        && username == asl_node::USERNAME
                        && self.pending_node_auth.len() < MAX_PENDING_NODE_AUTH
                    {
                        self.pending_node_auth.push(PendingNodeAuth {
                            ticket,
                            from,
                            called_number,
                            calling_number,
                            until_ms: sys::now_ms() + PENDING_NODE_AUTH_MS,
                        });
                    } else {
                        self.say(
                            "pending auth not tracked (unknown plugin or queue full): rejected"
                                .into(),
                        );
                        self.resolve(ticket, reject());
                    }
                }
                Event::LegUp {
                    leg,
                    kind: LegKind::Client,
                    username,
                    ..
                } if !self.command_policy.allows(&username) => {
                    self.node.set_may_command(leg, false);
                }
                _ => {}
            }
        }
    }

    /// Finishes inbound node links whose lookup has answered; drops those
    /// past their deadline (the core rejects them).
    fn retry_node_auth(&mut self, now_ms: u64) {
        let Some(auth) = &self.node_auth else {
            return;
        };
        let mut done = Vec::new();
        self.pending_node_auth.retain(|p| {
            if now_ms >= p.until_ms {
                return false;
            }
            let call = InboundCall {
                from: p.from,
                username: asl_node::USERNAME,
                called_number: &p.called_number,
                calling_number: &p.calling_number,
                calling_name: "",
            };
            match auth.check(&call) {
                Ok(Verdict::Pending) => true,
                Ok(Verdict::Accept(how)) => {
                    let how = match how {
                        Some(SourceMatch::SameNat) => {
                            "lookup gives this node's own public address and the source is on the LAN (same NAT)"
                        }
                        _ => "lookup matches",
                    };
                    done.push((
                        p.ticket,
                        AuthDecision::Accept {
                            role: LegRole::Transceive,
                            kind: LegKind::Node,
                        },
                        format!(
                            "node {} link from {}: {how}, accepted",
                            p.calling_number, p.from
                        ),
                    ));
                    false
                }
                Err(r) => {
                    done.push((
                        p.ticket,
                        r.decision(),
                        format!(
                            "node {} link from {}: refused ({r:?})",
                            p.calling_number, p.from
                        ),
                    ));
                    false
                }
            }
        });
        for (t, d, line) in done {
            self.say(line);
            self.resolve(t, d);
        }
    }

    fn start_check(&mut self, ticket: AuthTicket, username: &str, calling_name: &str) {
        let queued = match (
            &self.validator,
            asl_public::split_calling_name(calling_name),
        ) {
            (Some(v), Some((token, callsign))) if username == asl_public::USERNAME => {
                v.try_submit(validator::Request {
                    ticket,
                    token: token.into(),
                    callsign: callsign.into(),
                })
            }
            _ => false,
        };
        if queued {
            let deadline = sys::now_ms() + validator::DEADLINE.as_millis() as u64;
            self.pending.push((ticket, deadline));
        } else {
            self.say("external check not started (no validator or queue full): rejected".into());
            self.resolve(ticket, reject());
        }
    }

    fn poll_validations(&mut self, now_ms: u64) {
        let mut results = Vec::new();
        if let Some(v) = &self.validator {
            while let Some(r) = v.try_result() {
                results.push(r);
            }
        }
        for r in results {
            // A result after its deadline was already rejected.
            let Some(i) = self.pending.iter().position(|(t, _)| *t == r.ticket) else {
                continue;
            };
            self.pending.swap_remove(i);
            let decision = match &r.reply {
                Ok(body) => match asl_public::check_validate_response(body, &r.callsign) {
                    Ok(cs) => {
                        self.say(format!("callsign {:?} validated", cs.0));
                        AuthDecision::Accept {
                            role: LegRole::Transceive,
                            kind: LegKind::Client,
                        }
                    }
                    Err(reason) => {
                        self.say(format!("web login refused: {reason}"));
                        reject()
                    }
                },
                Err(e) => {
                    self.say(format!("token validation failed: {e}"));
                    reject()
                }
            };
            self.resolve(r.ticket, decision);
        }
        let expired: Vec<AuthTicket> = self
            .pending
            .iter()
            .filter(|(_, d)| now_ms >= *d)
            .map(|(t, _)| *t)
            .collect();
        for t in expired {
            self.pending.retain(|(p, _)| *p != t);
            self.stats.validation_timeouts += 1;
            self.say("token validation timed out (5 s): rejected".into());
            self.resolve(t, reject());
        }
    }
}

fn run(setup: NodeSetup, socket: UdpSocket) -> io::Result<()> {
    let mut key = [0u8; 32];
    sys::random(&mut key);
    let node_number = setup.config.node_number.clone();
    let mut node = Node::new(
        setup.config,
        setup.auth,
        TokenKey::new(key),
        sys::random_u64(),
    );
    let echo = if setup.echo {
        let leg = node
            .add_local_leg()
            .ok_or_else(|| io::Error::other("no room for the echo leg"))?;
        Some(Echo {
            leg,
            frames: Vec::new(),
            state: EchoState::Idle,
        })
    } else {
        None
    };
    node.set_lookup(Box::new(setup.lookup.clone()));
    node.set_config_problems(setup.config_problems);
    if let Some((config, voice)) = setup.announcer {
        node.set_announcer(config, voice);
    }
    let shared = setup.stats;
    let mut r = Runner {
        socket,
        node,
        echo,
        validator: setup.validator,
        pending: Vec::new(),
        log: setup.log,
        stats: NodeStats::default(),
        setup: SetupTrace::default(),
        lookup: setup.lookup,
        node_auth: setup.node_auth,
        pending_node_auth: Vec::new(),
        command_policy: setup.command_policy,
        own_public: setup.own_public,
    };
    let wdt = sys::watchdog_subscribe();
    r.say(format!(
        "node {node_number}: node thread running on core 1, priority {PRIORITY}, 20 ms tick, task watchdog {}",
        if wdt { "on" } else { "NOT subscribed" }
    ));

    let mut buf = vec![0u8; 2048];
    let mut next_tick_us = sys::now_us();
    let mut timeout_ms = 0u64;
    loop {
        sys::watchdog_feed();
        let now_us = sys::now_us();
        if now_us >= next_tick_us {
            let late = now_us - next_tick_us;
            r.stats.ticks += 1;
            r.stats.max_late_us = r.stats.max_late_us.max(late);
            r.stats.max_late_window_us = r.stats.max_late_window_us.max(late);
            if r.stats.ticks.is_multiple_of(3_000) {
                r.stats.max_late_minute_us = r.stats.max_late_window_us;
                r.stats.max_late_window_us = 0;
            }
            if late > LATE_US {
                r.stats.late_ticks += 1;
            }
            let now_ms = now_us / 1000;
            {
                let mut out = Udp {
                    socket: &r.socket,
                    stats: &mut r.stats,
                    setup: &mut r.setup,
                };
                r.node.tick(now_ms, &mut out);
            }
            if let Some(echo) = &mut r.echo {
                echo.step(&mut r.node, now_ms);
            }
            next_tick_us += TICK_US;
            if next_tick_us <= now_us {
                r.stats.skipped_ticks += (now_us - next_tick_us) / TICK_US + 1;
                next_tick_us = now_us + TICK_US;
            }
            r.poll_validations(now_ms);
            // Maintenance (an update, a Bluetooth window): refuse new calls
            // and links while it asks, and report what is still up.
            crate::maintenance::LOCK.node_sync(|refuse| {
                if r.node.refusing_new() != refuse {
                    r.node.set_refuse_new(refuse);
                }
                u32::try_from(r.node.active_calls()).unwrap_or(u32::MAX)
            });
            r.drain_events();
            if r.lookup.take_done() > 0 || !r.pending_node_auth.is_empty() {
                r.retry_node_auth(now_ms);
                r.drain_events();
            }
            if r.stats.ticks.is_multiple_of(50) {
                sys::record_stack_high_water(sys::StackSlot::Node);
                r.stats.snapshot = Some(r.node.snapshot());
                if let Ok(mut s) = shared.try_lock() {
                    *s = r.stats.clone();
                }
            }
        }
        // Wait for a datagram until the next tick is due (1 ms resolution:
        // CONFIG_FREERTOS_HZ=1000).
        let wait_ms = next_tick_us
            .saturating_sub(sys::now_us())
            .div_ceil(1000)
            .max(1);
        if wait_ms != timeout_ms {
            r.socket
                .set_read_timeout(Some(Duration::from_millis(wait_ms)))?;
            timeout_ms = wait_ms;
        }
        match r.socket.recv_from(&mut buf) {
            Ok((n, from)) => {
                r.stats.rx += 1;
                if is_retransmit(&buf[..n]) {
                    r.stats.rx_retransmits += 1;
                }
                let now_ms = sys::now_ms();
                r.setup.note(now_ms, "rx", from, &buf[..n]);
                let mut out = Udp {
                    socket: &r.socket,
                    stats: &mut r.stats,
                    setup: &mut r.setup,
                };
                r.node.handle_datagram(now_ms, from, &buf[..n], &mut out);
                r.drain_events();
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
            Err(e) => {
                r.say(format!("receive error: {e}"));
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}
