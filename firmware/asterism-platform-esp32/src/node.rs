//! The node thread: pinned to core 1 (core 0 on the single-core ESP32-S2) at high priority, owns the UDP socket
//! and the [`Node`], ticks it every 20 ms from the monotonic clock, and
//! never blocks on anything but the socket's short receive timeout.
//!
//! It does no logging of its own in steady state: events and call-setup
//! trace records go to the logger (the main task, core 0) over a bounded
//! channel and are formatted there, and counters are published to a shared
//! [`NodeStats`] once a second with `try_lock`. It never calls `send_to`:
//! outgoing datagrams go to the sender thread through a ring
//! ([`crate::sender`]).

use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use asterism_core::announce::{Announcement, Target};
use asterism_core::jitter::Pcm;
use asterism_core::lookup::{LookupResult, NodeLookup};
use asterism_core::node::{CAUSE_NO_AUTHORITY, Q850_NOT_SUBSCRIBED};
use asterism_core::token::TokenKey;
use asterism_core::{
    Auth, AuthChain, AuthDecision, AuthTicket, Event, InboundCall, LegId, LegKind, LegRole, Node,
    NodeConfig, StatusSnapshot, Transmit,
};
use asterism_plugin_auth_asl_node::{
    self as asl_node, AslNodeAuth, OwnPublicIp, SourceMatch, Verdict,
};
use asterism_plugin_auth_asl_public as asl_public;
use asterism_plugin_auth_iaxclient::CommandPolicy;
use esp_idf_svc::hal::cpu::Core;

use crate::control::{Answer, Command, CONTROL_LEG};
use crate::events::describe;
use crate::lookup::DeviceLookup;
use crate::sender::{self as udp_sender, Sender};
use crate::setup_trace::{SetupLine, SetupTrace};
use crate::sys::{self, spawn, StackIn, ThreadSpec};
use crate::validator::{self, Validator};

/// Tick period.
pub const TICK_US: u64 = 20_000;
/// A tick later than this counts as late.
pub const LATE_US: u64 = 5_000;
/// FreeRTOS priority of the node thread (Wi-Fi runs at 23 on core 0, lwIP's
/// tcpip task at 18).
pub const PRIORITY: u8 = 20;
/// The node thread's core: core 1 on the dual-core ESP32-S3, away from
/// Wi-Fi and the network threads on core 0; the single-core ESP32-S2 has
/// only core 0, where the thread's priority keeps it ahead of the rest.
fn node_core() -> Core {
    if esp_idf_svc::hal::cpu::CORES > 1 {
        Core::from(1) // Core::Core1 exists on dual-core chips only
    } else {
        Core::Core0
    }
}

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
    /// Datagrams sent (by the sender thread).
    pub tx: u64,
    /// Datagrams the node thread could not queue for the sender thread
    /// (ring full: the sender fell behind).
    pub tx_queue_dropped: u64,
    /// Most bytes ever waiting in the send ring.
    pub tx_queue_max: usize,
    /// The send ring's size in bytes.
    pub tx_queue_capacity: usize,
    /// Full frames we retransmitted (R bit set on send).
    pub tx_retransmits: u64,
    /// Full frames peers retransmitted to us (R bit set on receive).
    pub rx_retransmits: u64,
    /// Send errors (`send_to` failed in the sender thread).
    pub send_errors: u64,
    /// Log lines dropped because the logger fell behind.
    pub log_dropped: u64,
    /// External validations rejected by the 5 s deadline.
    pub validation_timeouts: u64,
    /// Latest core snapshot (shared, so publishing it copies nothing).
    pub snapshot: Option<Arc<StatusSnapshot>>,
    /// Statpost's totals (keyups, transmit time, commands) as of the
    /// snapshot, counted from every event.
    pub statpost: asterism_plugin_statpost::Counters,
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
    /// Log messages to the logger.
    pub log: SyncSender<LogMsg>,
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
    /// The node to link to by itself.
    pub startup_link: Option<asterism_device_config::StartupLink>,
    /// This node's public address as the registration server saw it (for
    /// noting same-NAT links in the log).
    pub own_public: Arc<OwnPublicIp>,
    /// Audio announcements, if on ([`crate::announce::setup`]).
    pub announcer: Option<crate::announce::Announcer>,
    /// A board's loudspeaker, if it has one ([`crate::Extras::speaker`]):
    /// a receive-only local leg whose mixed frames (linked audio and
    /// announcements) are offered here, never waiting.
    pub speaker: Option<SyncSender<Pcm>>,
    /// Link commands from the web UI ([`crate::control`]).
    pub commands: Receiver<Command>,
    /// Speech to play to this node's own clients (the mesh listener).
    pub speech: Receiver<Arc<[u8]>>,
    /// Tells when the network is back.
    pub net: Arc<crate::registration::NetSignal>,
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

/// Starts the node thread on [`node_core`]. Binds the socket first so a bind error
/// is returned here.
pub fn spawn_thread(setup: NodeSetup) -> anyhow::Result<()> {
    let socket = Arc::new(UdpSocket::bind(("0.0.0.0", setup.port))?);
    log::info!(
        "node {}: UDP bound on {}",
        setup.config.node_number,
        socket.local_addr()?
    );
    let sender = udp_sender::spawn_thread(socket.clone(), setup.log.clone())?;
    log::info!(
        "udp-send: sender thread on core 0, priority {}, {} B send ring",
        udp_sender::PRIORITY,
        sender.capacity()
    );
    spawn(
        ThreadSpec {
            name: c"node",
            core: node_core(),
            priority: PRIORITY,
            // Measured on the E290: 7.3 KB used at most (a node link, two
            // clients and DTMF commands over three 10-minute soaks); 10 KB
            // keeps about 1.4x of that. Stays in internal RAM: this is the
            // audio thread.
            stack: 10 * 1024,
            stack_in: StackIn::Internal,
        },
        move || {
            if let Err(e) = run(setup, socket, sender) {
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

/// A log message for the logger on the main task, which formats it: the
/// node thread does not format event lines on the audio path.
pub enum LogMsg {
    /// A finished line.
    Line(String),
    /// A node event, with a note to append (may be empty).
    Event(Box<(Event, String)>),
    /// A call-setup trace record.
    Setup(Box<SetupLine>),
}

impl LogMsg {
    /// The log line.
    pub fn render(&self) -> String {
        match self {
            LogMsg::Line(l) => l.clone(),
            LogMsg::Event(e) => describe(&e.0) + &e.1,
            LogMsg::Setup(s) => s.render(),
        }
    }
}

/// The core's transport on the node thread: counts retransmissions and
/// queues each datagram for the sender thread. Never blocks.
struct Queued<'a> {
    sender: &'a mut Sender,
    stats: &'a mut NodeStats,
}

impl Transmit for Queued<'_> {
    fn send(&mut self, to: SocketAddr, datagram: &[u8]) {
        if is_retransmit(datagram) {
            self.stats.tx_retransmits += 1;
        }
        self.sender.push(to, datagram);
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

/// Receive-only local leg for a loudspeaker: hands each mixed frame to the
/// board's audio thread without waiting (a full queue drops the frame). It
/// never pushes, so the bridge never sees it keyed.
struct Speaker {
    leg: LegId,
    out: SyncSender<Pcm>,
}

impl Speaker {
    fn step<A: Auth>(&mut self, node: &mut Node<A>) {
        while let Some(f) = node.local_pull(self.leg) {
            let _ = self.out.try_send(f);
        }
    }
}

struct Runner {
    socket: Arc<UdpSocket>,
    sender: Sender,
    node: Node<AuthChain>,
    echo: Option<Echo>,
    speaker: Option<Speaker>,
    validator: Option<Validator>,
    /// Outstanding external checks and their deadlines (ms).
    pending: Vec<(AuthTicket, u64)>,
    log: SyncSender<LogMsg>,
    stats: NodeStats,
    setup: SetupTrace,
    lookup: Arc<DeviceLookup>,
    node_auth: Option<AslNodeAuth<Arc<DeviceLookup>>>,
    pending_node_auth: Vec<PendingNodeAuth>,
    command_policy: CommandPolicy,
    own_public: Arc<OwnPublicIp>,
    commands: Receiver<Command>,
    /// Speech to play ([`NodeSetup::speech`]).
    speech: Receiver<Arc<[u8]>>,
    /// The web UI's command in progress: its digits and where its answer
    /// goes. A lookup can take a few seconds.
    answering: Option<(String, SyncSender<Answer>)>,
    /// Statpost's totals, counted from the events (cheap: a few integers).
    activity: asterism_plugin_statpost::Activity,
    /// Recent LAN callers, whose hardware addresses are kept (issue #62).
    lan_peers: asterism_lan_peers::Keeper,
}

impl Runner {
    /// Starts a waiting web UI command, if any. One per tick at most, and
    /// no cheaper or dearer than the same command sent as DTMF.
    fn poll_commands(&mut self, now_ms: u64) {
        let Ok(c) = self.commands.try_recv() else {
            return;
        };
        self.answering = Some((c.command.digits(), c.answer));
        let mut out = Queued {
            sender: &mut self.sender,
            stats: &mut self.stats,
        };
        self.node
            .run_command(now_ms, CONTROL_LEG, c.command, &mut out);
        self.sender.flush();
    }

    /// Queues waiting speech as an announcement for this node's own clients
    /// and speaker, never a linked node.
    fn poll_speech(&mut self, now_ms: u64) {
        if let Ok(ulaw) = self.speech.try_recv() {
            self.node
                .announce(now_ms, Announcement::Audio { ulaw }, Target::Here);
        }
    }

    fn say(&mut self, line: String) {
        self.log_msg(LogMsg::Line(line));
    }

    fn log_msg(&mut self, msg: LogMsg) {
        match self.log.try_send(msg) {
            Ok(()) => {}
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                self.stats.log_dropped += 1
            }
        }
    }

    fn resolve(&mut self, ticket: AuthTicket, decision: AuthDecision) {
        let now = sys::now_ms();
        let mut out = Queued {
            sender: &mut self.sender,
            stats: &mut self.stats,
        };
        self.node.resolve_auth(now, ticket, decision, &mut out);
        self.sender.flush();
    }

    fn drain_events(&mut self) {
        for line in self.setup.take() {
            self.log_msg(LogMsg::Setup(Box::new(line)));
        }
        while let Some(e) = self.node.poll_event() {
            self.activity.on_event(sys::now_ms(), &e);
            // A note for a few events; the line itself is formatted by
            // the logger.
            let mut line = String::new();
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
            if let Event::DtmfCommand {
                leg: CONTROL_LEG,
                digits,
                result,
            } = &e
            {
                if self.answering.as_ref().is_some_and(|(d, _)| d == digits) {
                    if let Some((_, answer)) = self.answering.take() {
                        // Nobody waits any more if the web UI timed out.
                        let _ = answer.try_send(match result {
                            Ok(m) => Ok(m.clone()),
                            Err(m) => Err(format!("{m}{line}")),
                        });
                    }
                }
            }
            match &e {
                Event::AuthExternal {
                    ticket,
                    username,
                    calling_name,
                    ..
                } => {
                    let (ticket, username, calling_name) =
                        (*ticket, username.clone(), calling_name.clone());
                    self.log_msg(LogMsg::Event(Box::new((e, line))));
                    self.start_check(ticket, &username, &calling_name);
                    continue;
                }
                Event::AuthPending {
                    ticket,
                    from,
                    username,
                    called_number,
                    calling_number,
                    ..
                } => {
                    let (ticket, from, username, called_number, calling_number) = (
                        *ticket,
                        *from,
                        username.clone(),
                        called_number.clone(),
                        calling_number.clone(),
                    );
                    self.log_msg(LogMsg::Event(Box::new((e, line))));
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
                } if !self.command_policy.allows(username) => {
                    let leg = *leg;
                    self.log_msg(LogMsg::Event(Box::new((e, line))));
                    self.node.set_may_command(leg, false);
                }
                _ => self.log_msg(LogMsg::Event(Box::new((e, line)))),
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
                        self.node.identify_caller(r.ticket, &cs.0);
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

fn run(setup: NodeSetup, socket: Arc<UdpSocket>, sender: Sender) -> io::Result<()> {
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
    let speaker = match setup.speaker {
        Some(out) => {
            let leg = node
                .add_local_leg()
                .ok_or_else(|| io::Error::other("no room for the speaker leg"))?;
            Some(Speaker { leg, out })
        }
        None => None,
    };
    crate::codec::install(&mut node);
    node.set_lookup(Box::new(setup.lookup.clone()));
    node.set_config_problems(setup.config_problems);
    if let Some(s) = setup.startup_link {
        node.set_startup_link(&s.node, s.role);
    }
    if let Some((config, voice)) = setup.announcer {
        node.set_announcer(config, voice);
    }
    let shared = setup.stats;
    let net = setup.net;
    let mut net_generation = net.generation();
    let mut r = Runner {
        socket,
        sender,
        node,
        echo,
        speaker,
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
        commands: setup.commands,
        speech: setup.speech,
        answering: None,
        activity: asterism_plugin_statpost::Activity::new(),
        lan_peers: asterism_lan_peers::Keeper::new(),
    };
    let wdt = sys::watchdog_subscribe();
    r.say(format!(
        "node {node_number}: node thread running on core {}, priority {PRIORITY}, 20 ms tick, task watchdog {}",
        esp_idf_svc::hal::cpu::core() as i32,
        if wdt { "on" } else { "NOT subscribed" }
    ));

    let mut buf = vec![0u8; 2048];
    let mut next_tick_us = sys::now_us();
    let mut timeout_ms = 0u64;
    let (mut last_sent, mut last_errors) = (0u32, 0u32);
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
                let mut out = Queued {
                    sender: &mut r.sender,
                    stats: &mut r.stats,
                };
                r.node.tick(now_ms, &mut out);
            }
            r.sender.flush();
            crate::arp::poll(&mut r.lan_peers, now_ms);
            if let Some(echo) = &mut r.echo {
                echo.step(&mut r.node, now_ms);
            }
            if let Some(speaker) = &mut r.speaker {
                speaker.step(&mut r.node);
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
            r.poll_commands(now_ms);
            r.poll_speech(now_ms);
            r.drain_events();
            if r.lookup.take_done() > 0 || !r.pending_node_auth.is_empty() {
                r.retry_node_auth(now_ms);
                r.drain_events();
            }
            if r.stats.ticks.is_multiple_of(50) {
                sys::record_stack_high_water(sys::StackSlot::Node);
                if net.generation() != net_generation {
                    net_generation = net.generation();
                    r.node.network_back(now_ms);
                }
                r.stats.snapshot = Some(Arc::new(r.node.snapshot()));
                r.stats.statpost = r.activity.counters(now_ms);
                // The sender's 32-bit counters, widened by their change
                // since the last read (they may wrap).
                let sent = r.sender.stats.sent.load(Ordering::Relaxed);
                let errors = r.sender.stats.errors.load(Ordering::Relaxed);
                r.stats.tx += u64::from(sent.wrapping_sub(last_sent));
                r.stats.send_errors += u64::from(errors.wrapping_sub(last_errors));
                (last_sent, last_errors) = (sent, errors);
                r.stats.tx_queue_dropped = r.sender.dropped;
                r.stats.tx_queue_max = r.sender.max_used();
                r.stats.tx_queue_capacity = r.sender.capacity();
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
                crate::arp::on_datagram(&mut r.lan_peers, now_ms, from, &buf[..n]);
                r.setup.note(now_ms, "rx", from, &buf[..n]);
                let mut out = Queued {
                    sender: &mut r.sender,
                    stats: &mut r.stats,
                };
                r.node.handle_datagram(now_ms, from, &buf[..n], &mut out);
                r.sender.flush();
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
