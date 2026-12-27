//! The node: inbound IAX2 calls, admission control and the bridge.
//!
//! [`Node`] owns every call and the bridge. It is sans-IO: the platform feeds
//! it datagrams ([`Node::handle_datagram`]) and a 20 ms tick ([`Node::tick`]),
//! passes a [`Transmit`] for output, and drains [`Event`]s.
//!
//! # Inbound NEW, in order
//!
//! 1. Parse; any parse or IE error drops the datagram silently. A NEW from a
//!    peer address and source call that already has a call is a
//!    retransmission and goes to that call (re-ACKed).
//! 2. Sources over the failed-auth limit (per IPv4 address or IPv6 /64)
//!    are dropped silently.
//! 3. Call token: a NEW with no CALLTOKEN IE gets one stateless REJECT with
//!    no IEs. An empty CALLTOKEN IE gets a stateless CALLTOKEN reply (source
//!    call [`STATELESS_SRC_CALL`] = 1, destination = the caller's source
//!    call, timestamp 0, oseqno 0, iseqno 1, as ASL3 does; ASL3 as a caller
//!    ignores a CALLTOKEN from source call 0). Every stateless reply uses
//!    source call 1, and call number 1 is never allocated. Neither allocates anything. A non-empty token
//!    that fails [`token::verify`] gets no reply. The re-sent NEW may restart
//!    its clock and sequence numbers or not; neither is checked.
//! 4. Per-source-IP rate limit and the cap on calls not yet Up: dropped
//!    silently when exceeded.
//! 5. Codec: CAPABILITY, FORMAT, CAPABILITY2 or FORMAT2 must include μ-law,
//!    else a stateless REJECT.
//! 6. [`Auth::decide`]. Reject: stateless REJECT. Otherwise a call is created,
//!    the NEW is ACKed, and the call proceeds (AUTHREQ for MD5, or waits for
//!    [`Node::resolve_auth`]).
//! 7. MD5 with `then_external`: after a good AUTHREP, [`Event::AuthExternal`]
//!    and wait for [`Node::resolve_auth`] (setup timeout applies again).
//! 8. On success: if the bridge is full, REJECT; else ACCEPT (FORMAT and
//!    FORMAT2 μ-law), then CONTROL ANSWER (the leg is Up), then TEXT
//!    "!NEWKEY1!", then the link-list TEXT to every Up leg (also every 30 s).
//!
//!
//! # Outbound node links
//!
//! [`Node::connect`] places a link the way ASL3 does (see
//! `reference/asl3/FINDINGS.md`): NEW with username `radio`, an empty
//! CALLTOKEN IE, and after the CALLTOKEN reply the same NEW again with the
//! token (same source call number, oseqno 0). NEW is retransmitted with
//! back-off until the setup timeout ([`LINK_SETUP_TIMEOUT_MS`]). ACCEPT,
//! then optional RINGING, then ANSWER bring the leg Up; AUTHREQ, REJECT or
//! HANGUP fail it with [`Event::LegDown`]. [`Node::disconnect`] sends
//! `!!DISCONNECT!!` and HANGUP [`DISCONNECT_HANGUP_DELAY_MS`] later.
//!
//! Each leg has a [`LegMode`]: whether we send it audio and whether its
//! audio is mixed into the bridge. Inbound transceive legs do both; inbound
//! monitor-only clients only receive; a link we open as monitor (`*2`) only
//! sends us audio (we send it none, as ASL3 does).
//!
//! [`Node::set_startup_link`] keeps one such link: placed shortly after the
//! node starts and again when it is lost, until a command disconnects it.
//!
//! # Link text and DTMF commands
//!
//! Link-list and telemetry TEXT strings are built in [`crate::text`]. DTMF
//! from legs allowed to command (see [`Node::set_may_command`]) runs the
//! app_rpt command set: `*1<node>` disconnect, `*2<node>` monitor,
//! `*3<node>` transceive, `*70` status, `*76` disconnect all.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::net::{IpAddr, SocketAddr};

use crate::bridge::{self, KeyState, LocalLeg, TxAction, TxState};
use crate::call::{is_unsequenced, Call, CallState, DownReason, Rx, Transmit};
use crate::frame::{ControlSubclass, FrameKind, FullFrame, IaxSubclass, MiniFrame, Unsupported};
use crate::ie::{self, Ie, IeIter};
use crate::jitter::{JitterBuffer, JitterStats, Pcm, FRAME_SAMPLES};
use crate::lookup::{LookupResult, NodeLookup, StaticLookup};
use crate::text;
use crate::token::{self, TokenKey};
use crate::{auth, format, frame, ulaw, Frame};

mod announce;
mod dtmf;
mod links;
mod startup;

pub use dtmf::{DtmfCommand, DIGIT_TIMEOUT_MS, NODE_PAUSE_MS};
pub use links::{
    ConnectError, LinkTarget, DISCONNECT_HANGUP_DELAY_MS, LINK_SETUP_TIMEOUT_MS, LINK_USERNAME,
};
pub use startup::StartupLinkStatus;

// ---------------------------------------------------------------------------
// Auth policy types
// ---------------------------------------------------------------------------

/// What a caller asked for in its NEW.
#[derive(Debug, Clone, Copy)]
pub struct InboundCall<'a> {
    /// Source address of the NEW.
    pub from: SocketAddr,
    /// USERNAME IE ("" if absent).
    pub username: &'a str,
    /// CALLED NUMBER IE ("" if absent).
    pub called_number: &'a str,
    /// CALLING NUMBER IE ("" if absent).
    pub calling_number: &'a str,
    /// CALLING NAME IE ("" if absent).
    pub calling_name: &'a str,
}

/// Whether a leg may talk or only listen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegRole {
    /// Heard by the other legs and hears them.
    Transceive,
    /// Hears the other legs; never summed into the mix.
    MonitorOnly,
}

/// Audio direction of a leg: whether the bridge sends it audio and whether
/// its audio is mixed into the bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LegMode {
    /// We send this leg the mix of the other legs.
    pub send: bool,
    /// Its audio is mixed into what the other legs hear.
    pub receive: bool,
}

impl LegMode {
    /// Both directions (transceive).
    pub const TRANSCEIVE: LegMode = LegMode {
        send: true,
        receive: true,
    };
    /// The leg listens; it is never summed (an inbound monitor-only client).
    pub const LISTEN_ONLY: LegMode = LegMode {
        send: true,
        receive: false,
    };
    /// We only listen to the leg and send it nothing (a link we opened as
    /// monitor, `*2`).
    pub const MONITOR: LegMode = LegMode {
        send: false,
        receive: true,
    };

    /// The mode of an inbound leg with `role`.
    pub fn inbound(role: LegRole) -> LegMode {
        match role {
            LegRole::Transceive => LegMode::TRANSCEIVE,
            LegRole::MonitorOnly => LegMode::LISTEN_ONLY,
        }
    }

    /// The mode of a link we open with `role`.
    pub fn outbound(role: LegRole) -> LegMode {
        match role {
            LegRole::Transceive => LegMode::TRANSCEIVE,
            LegRole::MonitorOnly => LegMode::MONITOR,
        }
    }
}

/// What is on the other end of a leg.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegKind {
    /// An IAX client (phone app, DVSwitch, softphone).
    Client,
    /// Another node.
    Node,
}

/// A shared secret. Its `Debug` output never shows the bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Vec<u8>);

impl Secret {
    /// Wraps secret bytes.
    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        Secret(bytes.into())
    }

    /// The secret bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl core::fmt::Debug for Secret {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// Opaque handle for an asynchronous auth decision, chosen by the plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AuthTicket(pub u64);

/// An [`Auth`] plugin's answer.
#[derive(Debug, Clone)]
pub enum AuthDecision {
    /// Refuse with a CAUSE text and Q.850 CAUSECODE.
    Reject {
        /// Human-readable cause.
        cause: &'static str,
        /// Q.850 cause code.
        code: u8,
    },
    /// Accept without a password (e.g. a node whose source IP was checked).
    Accept {
        /// Transceive or monitor.
        role: LegRole,
        /// Client or node.
        kind: LegKind,
    },
    /// Challenge with MD5 against `secret`. If the reply matches: accept, or
    /// with `then_external`, emit [`Event::AuthExternal`] and wait for
    /// [`Node::resolve_auth`] (the platform's second check).
    Md5 {
        /// The shared secret.
        secret: Secret,
        /// Role once authenticated.
        role: LegRole,
        /// Kind once authenticated.
        kind: LegKind,
        /// After a good MD5 reply, ask the platform before accepting.
        then_external: bool,
    },
    /// Decision will come later through [`Node::resolve_auth`].
    Pending(AuthTicket),
}

/// Decides inbound calls. The default, [`DenyAll`], rejects everything.
pub trait Auth {
    /// Called once per NEW that passed the call-token, rate and codec checks.
    fn decide(&self, call: &InboundCall<'_>) -> AuthDecision;

    /// Whether this plugin recognises the call (normally by username). Used
    /// by [`AuthChain`]; plugins that decide every call (catch-alls such as
    /// [`DenyAll`] or a client list that challenges unknown usernames) keep
    /// the default `true`.
    fn handles(&self, _call: &InboundCall<'_>) -> bool {
        true
    }
}

impl<T: Auth + ?Sized> Auth for alloc::boxed::Box<T> {
    fn decide(&self, call: &InboundCall<'_>) -> AuthDecision {
        (**self).decide(call)
    }
    fn handles(&self, call: &InboundCall<'_>) -> bool {
        (**self).handles(call)
    }
}

/// Runs several Auth plugins: the first whose [`Auth::handles`] is true
/// decides; if none does, the call is rejected. Put catch-all plugins last.
#[derive(Default)]
pub struct AuthChain(pub Vec<alloc::boxed::Box<dyn Auth + Send>>);

impl core::fmt::Debug for AuthChain {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "AuthChain({} plugins)", self.0.len())
    }
}

impl Auth for AuthChain {
    fn decide(&self, call: &InboundCall<'_>) -> AuthDecision {
        match self.0.iter().find(|a| a.handles(call)) {
            Some(a) => a.decide(call),
            None => DenyAll.decide(call),
        }
    }
    fn handles(&self, call: &InboundCall<'_>) -> bool {
        self.0.iter().any(|a| a.handles(call))
    }
}

/// Rejects every inbound call. The core's fail-closed default.
#[derive(Debug, Clone, Copy, Default)]
pub struct DenyAll;

impl Auth for DenyAll {
    fn decide(&self, _call: &InboundCall<'_>) -> AuthDecision {
        AuthDecision::Reject {
            cause: CAUSE_NO_AUTHORITY,
            code: Q850_NOT_SUBSCRIBED,
        }
    }
}

/// Q.850 cause 16, normal call clearing.
pub const Q850_NORMAL_CLEARING: u8 = 16;
/// Q.850 cause 21, call rejected (asynchronous auth that never resolved).
pub const Q850_CALL_REJECTED: u8 = 21;
/// Q.850 cause 50, requested facility not subscribed: what ASL3 sends with
/// "No authority found" for failed authentication. Used for every auth
/// failure.
pub const Q850_NOT_SUBSCRIBED: u8 = 50;
/// CAUSE text for authentication failures (as observed from ASL3).
pub const CAUSE_NO_AUTHORITY: &str = "No authority found";
/// Q.850 cause 41, temporary failure: the node refuses new calls for
/// maintenance ([`Node::set_refuse_new`]).
pub const Q850_TEMPORARY_FAILURE: u8 = 41;
/// The cause text sent with that REJECT.
pub const CAUSE_MAINTENANCE: &str = "Maintenance in progress, try again later";
/// Q.850 cause 34, no circuit/channel available (bridge full).
pub const Q850_NO_CIRCUIT: u8 = 34;
/// Q.850 cause 58, bearer capability not presently available (no μ-law,
/// and no installed codec the caller offers).
pub const Q850_BEARER_UNAVAILABLE: u8 = 58;

// ---------------------------------------------------------------------------
// Config, events, status
// ---------------------------------------------------------------------------

/// Node settings. [`NodeConfig::default`] gives the documented defaults.
#[derive(Debug, Clone)]
pub struct NodeConfig {
    /// This node's number (shown in status).
    pub node_number: String,
    /// Bridge legs (calls plus local legs); clamped to 1..=8.
    pub max_legs: usize,
    /// Calls not yet Up at once (default 10).
    pub max_pending: usize,
    /// Jitter buffer starting target playout delay in ms (default 60); it
    /// then adapts within 40..=300 ms.
    pub jitter_target_ms: u32,
    /// Largest accepted call-token age in seconds (default 10).
    pub token_max_age_secs: u64,
    /// NEWs per source IP per window that pass the token check (default 5).
    pub new_rate_burst: u32,
    /// Window for `new_rate_burst` in ms (default 10 000).
    pub new_rate_window_ms: u64,
    /// Failed authentications per source IPv4 address or IPv6 /64 per
    /// window before NEWs from it are dropped for one window (default 5).
    pub auth_fail_limit: u32,
    /// Window for `auth_fail_limit` in ms (default 60 000).
    pub auth_fail_window_ms: u64,
    /// Time allowed from NEW to a completed authentication (default 10 000).
    pub setup_timeout_ms: u64,
    /// Events held before the oldest is dropped (default 64).
    pub event_queue_cap: usize,
}

impl Default for NodeConfig {
    fn default() -> Self {
        NodeConfig {
            node_number: String::new(),
            max_legs: bridge::MAX_LEGS,
            max_pending: 10,
            jitter_target_ms: crate::jitter::DEFAULT_TARGET_MS,
            token_max_age_secs: 10,
            new_rate_burst: 5,
            new_rate_window_ms: 10_000,
            auth_fail_limit: 5,
            auth_fail_window_ms: 60_000,
            setup_timeout_ms: 10_000,
            event_queue_cap: 64,
        }
    }
}

/// Identifies a bridge leg (our call number for IAX2 legs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LegId(pub u16);

impl core::fmt::Display for LegId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "leg{}", self.0)
    }
}

/// Why authentication failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthFailure {
    /// The Auth plugin rejected the call.
    Denied,
    /// MD5 RESULT missing or wrong.
    BadPassword,
    /// No AUTHREP (or async decision) within the setup timeout.
    Timeout,
}

/// Why an authenticated (or unauthenticated) call was refused for a reason
/// other than authentication.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallRejectReason {
    /// The bridge already has `max_legs` legs.
    LegLimit,
    /// The caller offers neither μ-law nor an installed codec plugin.
    Codec,
    /// The node is refusing new calls and links for maintenance (a
    /// firmware update or a Bluetooth onboarding window):
    /// [`Node::set_refuse_new`].
    Maintenance,
}

/// Something the platform may want to log or act on.
///
/// New variants may be added; match with a wildcard arm.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// A leg joined the bridge.
    LegUp {
        /// The leg.
        leg: LegId,
        /// Client or node.
        kind: LegKind,
        /// Transceive or monitor.
        role: LegRole,
        /// Peer address.
        peer: SocketAddr,
        /// USERNAME from the NEW.
        username: String,
        /// CALLING NUMBER from the NEW.
        calling_number: String,
        /// CALLING NAME from the NEW.
        calling_name: String,
    },
    /// A leg left the bridge.
    LegDown {
        /// The leg.
        leg: LegId,
        /// Why.
        reason: DownReason,
    },
    /// A DTMF digit: a DTMF_END frame, or a digit a local leg decoded
    /// ([`Node::local_dtmf`]).
    Dtmf {
        /// The leg.
        leg: LegId,
        /// The digit.
        digit: char,
    },
    /// A TEXT frame, trailing NULs removed.
    Text {
        /// The leg.
        leg: LegId,
        /// The text (lossy UTF-8).
        text: String,
    },
    /// A transceiving leg started or stopped talking.
    Keyed {
        /// The leg.
        leg: LegId,
        /// True when keyed.
        keyed: bool,
    },
    /// MD5 succeeded for a plugin that asked for a second, external check
    /// (`then_external`). The platform must answer with
    /// [`Node::resolve_auth`] within the setup timeout, or the call is
    /// rejected. `calling_name` may carry a credential (e.g. an ASL web
    /// token): do not log it. The node keeps no copy of it: call
    /// [`Node::identify_caller`] with the name the check confirmed before
    /// accepting, or the caller has none.
    AuthExternal {
        /// Pass back to [`Node::resolve_auth`].
        ticket: AuthTicket,
        /// Source address.
        from: SocketAddr,
        /// USERNAME from the NEW.
        username: String,
        /// CALLED NUMBER from the NEW.
        called_number: String,
        /// CALLING NUMBER from the NEW.
        calling_number: String,
        /// CALLING NAME from the NEW.
        calling_name: String,
    },
    /// A caller failed authentication.
    AuthRejected {
        /// Source address.
        from: SocketAddr,
        /// USERNAME it gave.
        username: String,
        /// Why.
        reason: AuthFailure,
    },
    /// A call was refused for another reason.
    CallRejected {
        /// Source address.
        from: SocketAddr,
        /// Why.
        reason: CallRejectReason,
    },
    /// [`Auth::decide`] returned [`AuthDecision::Pending`]. The platform
    /// must finish the decision (for example after a node lookup) and call
    /// [`Node::resolve_auth`] within the setup timeout, or the call is
    /// rejected. `calling_name` may carry a credential: do not log it.
    AuthPending {
        /// Pass back to [`Node::resolve_auth`].
        ticket: AuthTicket,
        /// Source address.
        from: SocketAddr,
        /// USERNAME from the NEW.
        username: String,
        /// CALLED NUMBER from the NEW.
        called_number: String,
        /// CALLING NUMBER from the NEW.
        calling_number: String,
        /// CALLING NAME from the NEW.
        calling_name: String,
    },
    /// An outbound link was started ([`Node::connect`]).
    LinkConnecting {
        /// The new leg.
        leg: LegId,
        /// Target node number.
        node: String,
        /// Target address.
        peer: SocketAddr,
        /// Transceive or monitor.
        role: LegRole,
    },
    /// An attempt at the startup link ([`Node::set_startup_link`]) could not
    /// place a call. One that did is [`Event::LinkConnecting`], then
    /// [`Event::LegUp`] or [`Event::LegDown`].
    StartupLinkFailed {
        /// The node it links to.
        node: String,
        /// Why.
        reason: String,
        /// Time until the next attempt.
        retry_ms: u64,
    },
    /// A DTMF command was recognised (or refused).
    DtmfCommand {
        /// Leg that sent the digits.
        leg: LegId,
        /// The digits, e.g. `*31998`.
        digits: String,
        /// What was done, or why not.
        result: Result<String, String>,
    },
    /// Status text for `*70` (the platform may speak or display it).
    Status {
        /// Leg that asked.
        leg: LegId,
        /// One line, e.g. `node 123456: T1998,R1999`.
        text: String,
    },
}

/// Running totals.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NodeCounters {
    /// Datagrams handed to the node.
    pub datagrams: u64,
    /// Datagrams that failed to parse (or carried malformed IEs in a NEW).
    pub parse_errors: u64,
    /// Stateless CALLTOKEN replies sent.
    pub tokens_issued: u64,
    /// NEWs dropped for a bad or stale token.
    pub bad_tokens: u64,
    /// NEWs dropped by the per-IP rate limit.
    pub rate_limited: u64,
    /// NEWs dropped because too many calls were not yet Up.
    pub pending_full: u64,
    /// NEWs dropped because their source is blocked after failed logins
    /// (each re-sent NEW counts, so one blocked client usually adds several).
    pub blocked: u64,
    /// Times a source (an IPv4 address or an IPv6 /64) was blocked after
    /// failed logins.
    pub sources_blocked: u64,
    /// Failed authentications.
    pub auth_failures: u64,
    /// Events dropped because the queue was full.
    pub events_dropped: u64,
    /// NEWs (a call's first frame; one asking for a call token counts too,
    /// a retransmit for a call already held does not) that arrived from an
    /// internet address ([`is_internet_address`]), before any check. One is proof that the internet can reach this node: its
    /// port is forwarded, or it has a public address.
    pub inbound_from_internet: u64,
}

/// True for an address on the internet: not private (RFC 1918, IPv6 unique
/// local), shared (RFC 6598 carrier-grade NAT), loopback, link-local,
/// unspecified, multicast or broadcast. IPv4-mapped IPv6 is judged as IPv4.
pub fn is_internet_address(ip: core::net::IpAddr) -> bool {
    use core::net::IpAddr;
    match norm_ip(ip) {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64))
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00
                || (s[0] & 0xffc0) == 0xfe80)
        }
    }
}

/// One leg in a [`StatusSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LegStatus {
    /// The leg.
    pub leg: LegId,
    /// `None` for a local (platform) leg.
    pub peer: Option<SocketAddr>,
    /// Client or node (`None` for a local leg).
    pub kind: Option<LegKind>,
    /// Transceive or monitor.
    pub role: LegRole,
    /// Identifier used in link lists.
    pub id: String,
    /// The leg is talking.
    pub rx_keyed: bool,
    /// We are sending it audio.
    pub tx_keyed: bool,
    /// Jitter buffer counters (zero for local legs).
    pub jitter: JitterStats,
    /// Audio directions.
    pub mode: LegMode,
    /// True for a link we placed.
    pub outbound: bool,
    /// The leg may run DTMF commands.
    pub may_command: bool,
    /// The remote node's own link list (entries such as `T1999`) from its
    /// last `L` TEXT; empty if none was received.
    pub remote_links: Vec<String>,
}

/// A point-in-time view for displays, web UI and tests.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StatusSnapshot {
    /// This node's number.
    pub node_number: String,
    /// Up legs, then local legs.
    pub legs: Vec<LegStatus>,
    /// All IAX2 calls held, in any state.
    pub calls: usize,
    /// Calls not yet Up.
    pub pending: usize,
    /// Largest retransmit queue over all calls.
    pub max_retransmit_queue: usize,
    /// Events waiting in the queue.
    pub queued_events: usize,
    /// Running totals.
    pub counters: NodeCounters,
    /// Outbound links still being set up: (leg, node number).
    pub connecting: Vec<(LegId, String)>,
    /// Settings problems the platform reported ([`Node::set_config_problems`]),
    /// for a display to say "configuration problem". 0 when all is well.
    pub config_problems: u32,
    /// New calls and links are refused for maintenance
    /// ([`Node::set_refuse_new`]).
    pub refusing_new: bool,
    /// The startup link ([`Node::set_startup_link`]), if there is one.
    pub startup_link: Option<StartupLinkStatus>,
}

// ---------------------------------------------------------------------------
// Helpers: RNG and per-IP limiters
// ---------------------------------------------------------------------------

/// SplitMix64: small, seedable, good enough for call numbers and challenges
/// (the seed comes from the platform's RNG).
#[derive(Debug, Clone)]
struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

/// Entries kept per limiter table; the least recently seen is evicted.
pub const LIMITER_TABLE_CAP: usize = 64;

fn norm_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 => v4,
    }
}

/// The failed-login limiter's key: the IPv4 address, or the IPv6 /64 (one
/// subscriber usually holds a whole /64, so per-address IPv6 limits would
/// be no limit).
fn fail_key(ip: IpAddr) -> IpAddr {
    match norm_ip(ip) {
        IpAddr::V6(v6) => {
            let mut seg = v6.segments();
            seg[4..].fill(0);
            IpAddr::V6(core::net::Ipv6Addr::from(seg))
        }
        v4 => v4,
    }
}

#[derive(Debug, Clone)]
struct LimitEntry {
    ip: IpAddr,
    last_seen: u64,
    /// Token bucket level (1 token = window_ms units), or failure count.
    level: u64,
    /// Start of the failure window, or last refill time.
    since: u64,
    blocked_until: u64,
}

#[derive(Debug, Clone, Default)]
struct LimitTable(Vec<LimitEntry>);

impl LimitTable {
    fn get(&self, ip: IpAddr) -> Option<&LimitEntry> {
        self.0.iter().find(|e| e.ip == ip)
    }

    /// The entry for `ip`, made if missing. When the table is full, the
    /// least recently seen entry that is not blocked goes first, so other
    /// addresses cannot flush a block; only when every entry is blocked
    /// does the least recently seen blocked one go.
    fn entry(&mut self, ip: IpAddr, now: u64, init_level: u64) -> &mut LimitEntry {
        let idx = match self.0.iter().position(|e| e.ip == ip) {
            Some(i) => i,
            None => {
                if self.0.len() >= LIMITER_TABLE_CAP {
                    let victim = self
                        .0
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, e)| (now < e.blocked_until, e.last_seen))
                        .map(|(i, _)| i);
                    if let Some(i) = victim {
                        self.0.swap_remove(i);
                    }
                }
                self.0.push(LimitEntry {
                    ip,
                    last_seen: now,
                    level: init_level,
                    since: now,
                    blocked_until: 0,
                });
                self.0.len() - 1
            }
        };
        let e = &mut self.0[idx];
        e.last_seen = now;
        e
    }
}

// ---------------------------------------------------------------------------
// Legs
// ---------------------------------------------------------------------------

const CHALLENGE_LEN: usize = 9;
const MAX_TEXT_EVENT_LEN: usize = 1024;

#[derive(Debug)]
struct Leg {
    call: Call,
    username: String,
    called_number: String,
    calling_number: String,
    calling_name: String,
    then_external: bool,
    role: LegRole,
    kind: LegKind,
    challenge: [u8; CHALLENGE_LEN],
    secret: Option<Secret>,
    ticket: Option<AuthTicket>,
    /// Setup must complete (be Up) by this time.
    deadline_ms: u64,
    was_up: bool,
    key: KeyState,
    rx_keyed_reported: bool,
    jitter: JitterBuffer,
    tx: TxState,
    mode: LegMode,
    /// Set for links we placed.
    outbound: Option<links::Outbound>,
    /// Negotiated voice format and codec state.
    media: crate::codec::Media,
    may_command: bool,
    dtmf: dtmf::Collector,
    remote_links: Vec<String>,
    /// We sent `!!DISCONNECT!!`; HANGUP goes out at this time.
    disconnect_at: Option<u64>,
    /// The leg is going away by our own action (no REMDISC telemetry, not
    /// listed in link lists).
    closing: bool,
}

impl Leg {
    fn new_inbound(call: Call, n: &NewIes<'_>, deadline_ms: u64, jitter_target_ms: u32) -> Leg {
        Leg {
            call,
            username: n.username.into(),
            called_number: n.called_number.into(),
            calling_number: n.calling_number.into(),
            calling_name: n.calling_name.into(),
            then_external: false,
            role: LegRole::MonitorOnly,
            kind: LegKind::Client,
            challenge: [b'0'; CHALLENGE_LEN],
            secret: None,
            ticket: None,
            deadline_ms,
            was_up: false,
            key: KeyState::default(),
            rx_keyed_reported: false,
            jitter: JitterBuffer::new(jitter_target_ms),
            tx: TxState::default(),
            mode: LegMode::LISTEN_ONLY,
            outbound: None,
            media: crate::codec::Media::ulaw(),
            may_command: false,
            dtmf: dtmf::Collector::default(),
            remote_links: Vec::new(),
            disconnect_at: None,
            closing: false,
        }
    }

    /// Listed in link lists and counted as a link.
    fn is_listed(&self) -> bool {
        self.is_up() && !self.closing
    }

    /// A node link we send audio (and so telemetry) to.
    fn gets_telemetry(&self) -> bool {
        self.is_listed() && self.kind == LegKind::Node && self.mode.send
    }
    fn is_up(&self) -> bool {
        self.call.state == CallState::Up
    }

    /// Identifier of this leg in link lists. Nodes: CALLING NUMBER.
    /// Clients: the callsign from CALLING NAME (text after the last '/', so
    /// a "TOKEN/CALLSIGN" name never leaks its token) plus "-P", as ASL3
    /// lists phone-mode clients; else CALLING NUMBER if not empty or "0";
    /// else USERNAME.
    fn link_id(&self) -> String {
        let mut s = String::new();
        self.push_link_id(&mut s);
        s
    }

    /// Appends [`Leg::link_id`] to `out` without allocating its own string.
    fn push_link_id(&self, out: &mut String) {
        if self.kind == LegKind::Node {
            out.push_str(&self.calling_number);
            return;
        }
        let callsign = self.calling_name.rsplit('/').next().unwrap_or("");
        if !callsign.is_empty() {
            out.push_str(callsign);
            out.push_str("-P");
        } else if !self.calling_number.is_empty() && self.calling_number != "0" {
            out.push_str(&self.calling_number);
        } else {
            out.push_str(&self.username);
        }
    }

    fn rx_active(&self, now_ms: u64) -> bool {
        self.mode.receive && (self.key.is_keyed(now_ms) || self.jitter.is_active())
    }
}

#[derive(Debug)]
struct Local {
    id: LegId,
    leg: LocalLeg,
    /// May run DTMF commands ([`Node::local_dtmf`]); false until the
    /// platform allows it with [`Node::set_may_command`].
    may_command: bool,
    dtmf: dtmf::Collector,
}

/// Builds the link-list TEXT payload sent to a leg: `"L "` then
/// comma-separated entries of a mode letter (`T` transceive, `R` monitor)
/// immediately followed by the other leg's identifier, NUL-terminated. An
/// empty list is `"L "` and NUL.
///
/// Matches ASL3 captures (see [`text::link_list`]).
pub fn link_list_text<'a>(entries: impl IntoIterator<Item = (LegRole, &'a str)>) -> Vec<u8> {
    let s = text::link_list(entries.into_iter().map(|(role, id)| {
        (
            match role {
                LegRole::Transceive => text::LinkMode::Transceive,
                LegRole::MonitorOnly => text::LinkMode::Monitor,
            },
            id,
        )
    }));
    text::wire(&s)
}

/// Fields of a NEW the node cares about.
#[derive(Default)]
struct NewIes<'a> {
    username: &'a str,
    called_number: &'a str,
    calling_number: &'a str,
    calling_name: &'a str,
    formats: u64,
    token: Option<&'a [u8]>,
}

fn parse_new(payload: &[u8]) -> Option<NewIes<'_>> {
    let mut n = NewIes::default();
    for ie in IeIter::new(payload).typed() {
        match ie.ok()? {
            Ie::Username(s) => n.username = s,
            Ie::CalledNumber(s) => n.called_number = s,
            Ie::CallingNumber(s) => n.calling_number = s,
            Ie::CallingName(s) => n.calling_name = s,
            Ie::Capability(v) | Ie::Format(v) => n.formats |= u64::from(v),
            Ie::Capability2(v) | Ie::Format2(v) => n.formats |= v,
            Ie::CallToken(t) => n.token = Some(t),
            _ => {}
        }
    }
    Some(n)
}

#[allow(clippy::too_many_arguments)]
fn send_stateless(
    out: &mut dyn Transmit,
    to: SocketAddr,
    src_call: u16,
    dst_call: u16,
    timestamp: u32,
    oseqno: u8,
    iseqno: u8,
    kind: FrameKind,
    payload: &[u8],
) {
    let f = FullFrame {
        src_call,
        dst_call,
        retransmit: false,
        timestamp,
        oseqno,
        iseqno,
        kind,
        payload,
    };
    if let Ok(bytes) = Frame::Full(f).to_vec() {
        out.send(to, &bytes);
    }
}

fn reject_ies(cause: &str, code: u8) -> Vec<u8> {
    ie::encode_to_vec(&[Ie::Cause(cause), Ie::CauseCode(code)]).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Node
// ---------------------------------------------------------------------------

/// Source call number of the stateless CALLTOKEN reply. Digium's "IAX2
/// Security" document says 0, but ASL3 (Asterisk 22 chan_iax2 as a caller)
/// silently ignores a CALLTOKEN from source call 0 and keeps re-sending its
/// NEW without a token; ASL3 itself sends 1 (FINDINGS, link pcap frame 2).
pub const STATELESS_SRC_CALL: u16 = 1;

/// Link lists are re-sent to every Up leg this often (ASL3: 30 s), as well
/// as whenever the set of legs changes.
pub const LINK_LIST_INTERVAL_MS: u64 = 30_000;

/// Most bridge frames mixed in one tick when the platform is late.
pub const MAX_CATCH_UP_FRAMES: u32 = 3;

/// An Asterism node. See the module docs.
pub struct Node<A: Auth> {
    config: NodeConfig,
    auth: A,
    token_key: TokenKey,
    rng: SplitMix64,
    legs: Vec<Leg>,
    locals: Vec<Local>,
    events: VecDeque<Event>,
    rate: LimitTable,
    fails: LimitTable,
    next_frame_ms: Option<u64>,
    counters: NodeCounters,
    links_dirty: bool,
    last_links_ms: u64,
    mix_in: Vec<Option<Pcm>>,
    mix_out: Vec<Pcm>,
    mix_active: Vec<bool>,
    lookup: alloc::boxed::Box<dyn NodeLookup + Send>,
    pending_cmds: Vec<dtmf::PendingCommand>,
    config_problems: u32,
    announcer: Option<crate::announce::Announcer>,
    refuse_new: bool,
    startup: Option<startup::StartupLink>,
    codecs: Vec<alloc::boxed::Box<dyn crate::codec::Codec>>,
}

impl<A: Auth> core::fmt::Debug for Node<A> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Node")
            .field("node_number", &self.config.node_number)
            .field("calls", &self.legs.len())
            .field("locals", &self.locals.len())
            .finish_non_exhaustive()
    }
}

impl<A: Auth> Node<A> {
    /// Creates a node. `seed` must come from the platform's RNG; it drives
    /// call numbers and MD5 challenges.
    pub fn new(mut config: NodeConfig, auth: A, token_key: TokenKey, seed: u64) -> Self {
        config.max_legs = config.max_legs.clamp(1, bridge::MAX_LEGS);
        config.max_pending = config.max_pending.max(1);
        config.event_queue_cap = config.event_queue_cap.max(1);
        Node {
            config,
            auth,
            token_key,
            rng: SplitMix64(seed),
            legs: Vec::new(),
            locals: Vec::new(),
            events: VecDeque::new(),
            rate: LimitTable::default(),
            fails: LimitTable::default(),
            next_frame_ms: None,
            counters: NodeCounters::default(),
            links_dirty: false,
            last_links_ms: 0,
            mix_in: Vec::new(),
            mix_out: Vec::new(),
            mix_active: Vec::new(),
            lookup: alloc::boxed::Box::new(StaticLookup::new()),
            pending_cmds: Vec::new(),
            config_problems: 0,
            announcer: None,
            refuse_new: false,
            startup: None,
            codecs: Vec::new(),
        }
    }

    /// Installs a voice codec plugin (see [`crate::codec`]): it is offered
    /// after μ-law and used only with peers that cannot do μ-law. Codecs
    /// are tried in the order installed. Returns false, and installs
    /// nothing, for a codec whose format is not one 8 kHz audio bit other
    /// than μ-law, whose frame size is out of range, or whose format is
    /// already installed.
    pub fn add_codec(&mut self, codec: alloc::boxed::Box<dyn crate::codec::Codec>) -> bool {
        if !crate::codec::acceptable(codec.as_ref())
            || self.codecs.iter().any(|c| c.format() == codec.format())
        {
            return false;
        }
        self.codecs.push(codec);
        true
    }

    /// The formats this node offers: μ-law plus every installed codec.
    pub fn capability(&self) -> u32 {
        self.codecs
            .iter()
            .fold(format::ULAW, |acc, c| acc | c.format())
    }

    /// The format to answer a NEW offering `offered` with: μ-law if offered,
    /// else the first installed codec offered.
    fn pick_format(&self, offered: u64) -> Option<u32> {
        if offered & u64::from(format::ULAW) != 0 {
            return Some(format::ULAW);
        }
        self.codecs
            .iter()
            .map(|c| c.format())
            .find(|f| offered & u64::from(*f) != 0)
    }

    /// Switches leg `i` to `fmt` (μ-law or an installed codec). Returns
    /// false if `fmt` is neither.
    fn set_leg_format(&mut self, i: usize, fmt: u32) -> bool {
        let media = if fmt == format::ULAW {
            crate::codec::Media::ulaw()
        } else if let Some(c) = self.codecs.iter().find(|c| c.format() == fmt) {
            crate::codec::Media::with(c.as_ref())
        } else {
            return false;
        };
        let leg = &mut self.legs[i];
        leg.call.voice_format = fmt;
        leg.media = media;
        true
    }

    /// Sets the node lookup used by DTMF link commands (default: an empty
    /// [`StaticLookup`]).
    pub fn set_lookup(&mut self, lookup: alloc::boxed::Box<dyn NodeLookup + Send>) {
        self.lookup = lookup;
    }

    /// Looks a node number up with the configured lookup.
    pub fn lookup(&self, node: &str) -> LookupResult {
        self.lookup.lookup(node)
    }

    /// Records how many settings problems the platform found (for example
    /// client accounts it disabled), shown in [`StatusSnapshot::config_problems`].
    pub fn set_config_problems(&mut self, n: u32) {
        self.config_problems = n;
    }

    /// Allows or forbids DTMF commands from a leg. Defaults: true for
    /// clients authenticated by MD5 alone, false for every other leg
    /// (accepted without a password, external checks, node links, local
    /// legs such as a radio port). Returns false if there is no such leg.
    pub fn set_may_command(&mut self, leg: LegId, allowed: bool) -> bool {
        if let Some(l) = self.legs.iter_mut().find(|l| l.call.local_call == leg.0) {
            l.may_command = allowed;
            if !allowed {
                l.dtmf = dtmf::Collector::default();
            }
            return true;
        }
        match self.locals.iter_mut().find(|l| l.id == leg) {
            Some(l) => {
                l.may_command = allowed;
                if !allowed {
                    l.dtmf = dtmf::Collector::default();
                }
                true
            }
            None => false,
        }
    }

    /// The effective configuration (after clamping).
    pub fn config(&self) -> &NodeConfig {
        &self.config
    }

    /// The Auth plugin.
    pub fn auth(&self) -> &A {
        &self.auth
    }

    /// While `on`, every new inbound call and node link is refused (a
    /// stateless REJECT, cause "maintenance", [`CallRejectReason::Maintenance`])
    /// and no outbound link is placed ([`ConnectError::Maintenance`]). Calls
    /// and links already up are not touched. For maintenance that must not
    /// run while anyone is connected (a firmware update, a Bluetooth
    /// onboarding window).
    pub fn set_refuse_new(&mut self, on: bool) {
        self.refuse_new = on;
    }

    /// Whether new calls and links are being refused.
    pub fn refusing_new(&self) -> bool {
        self.refuse_new
    }

    /// Calls, links and call setups in progress (any state but dead), plus
    /// link commands waiting for a node lookup. Zero means the node is idle.
    pub fn active_calls(&self) -> usize {
        self.legs.iter().filter(|l| !l.call.is_dead()).count() + self.pending_cmds.len()
    }

    /// Takes the oldest pending event.
    pub fn poll_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    fn emit(&mut self, e: Event) {
        if self.events.len() >= self.config.event_queue_cap {
            self.events.pop_front();
            self.counters.events_dropped += 1;
        }
        self.events.push_back(e);
    }

    fn up_count(&self) -> usize {
        self.legs.iter().filter(|l| l.is_up()).count() + self.locals.len()
    }

    fn alloc_call_number(&mut self) -> u16 {
        loop {
            let n = (self.rng.next() % u64::from(frame::MAX_CALL_NUMBER)) as u16 + 1;
            let used = n == STATELESS_SRC_CALL
                || self.legs.iter().any(|l| l.call.local_call == n)
                || self.locals.iter().any(|l| l.id.0 == n);
            if !used {
                return n;
            }
        }
    }

    // ---- Datagrams ----

    /// Handles one received UDP datagram.
    pub fn handle_datagram(
        &mut self,
        now_ms: u64,
        from: SocketAddr,
        data: &[u8],
        out: &mut dyn Transmit,
    ) {
        self.counters.datagrams += 1;
        match Frame::parse(data) {
            Ok(Frame::Full(f)) => self.on_full(now_ms, from, &f, out),
            Ok(Frame::Mini(m)) => self.on_mini(now_ms, from, &m, out),
            Ok(Frame::Unsupported(Unsupported::Video(f))) => {
                if let Some(i) = self.find_leg(from, f.src_call, f.dst_call) {
                    let call = &mut self.legs[i].call;
                    if call.receive(now_ms, &f, out) == Rx::Deliver {
                        call.send_ack(f.timestamp, out);
                    }
                }
            }
            Ok(Frame::Unsupported(_)) => {}
            Err(_) => self.counters.parse_errors += 1,
        }
        self.reap(now_ms, out);
    }

    fn find_leg(&self, from: SocketAddr, src_call: u16, dst_call: u16) -> Option<usize> {
        self.legs.iter().position(|l| {
            l.call.local_call == dst_call && l.call.remote_call == src_call && l.call.peer == from
        })
    }

    fn on_mini(
        &mut self,
        now_ms: u64,
        from: SocketAddr,
        m: &MiniFrame<'_>,
        out: &mut dyn Transmit,
    ) {
        let Some(leg) = self
            .legs
            .iter_mut()
            .find(|l| l.call.remote_call == m.src_call && l.call.peer == from)
        else {
            return;
        };
        leg.call.touch(now_ms);
        if !leg.is_up() {
            return;
        }
        let Some(ts) = leg.call.mini_timestamp(m.timestamp) else {
            // Mini frame before any full voice frame (RFC 5456 section 6.9.3).
            leg.call.send_vnak(now_ms, out);
            return;
        };
        if leg.mode.receive {
            leg.key.last_voice_ms = Some(now_ms);
            leg.media.push_rx(&mut leg.jitter, ts, m.payload);
        }
    }

    fn on_full(
        &mut self,
        now_ms: u64,
        from: SocketAddr,
        f: &FullFrame<'_>,
        out: &mut dyn Transmit,
    ) {
        if f.dst_call == 0 {
            if f.kind == FrameKind::Iax(IaxSubclass::New) {
                self.on_new(now_ms, from, f, out);
            }
            // Anything else to call 0 (including the ACK a client sends for
            // our CALLTOKEN or stateless REJECT) is ignored statelessly.
            return;
        }
        let found = self
            .find_leg(from, f.src_call, f.dst_call)
            .or_else(|| self.find_outgoing(from, f));
        let Some(i) = found else {
            // No such call (RFC 5456 section 6.9.2): INVAL, but never in
            // reply to a frame that does not take a sequence number.
            if !is_unsequenced(&f.kind) {
                send_stateless(
                    out,
                    from,
                    f.dst_call,
                    f.src_call,
                    f.timestamp,
                    f.iseqno,
                    f.oseqno.wrapping_add(1),
                    FrameKind::Iax(IaxSubclass::Inval),
                    &[],
                );
            }
            return;
        };
        if f.kind == FrameKind::Iax(IaxSubclass::CallToken) {
            // Stateless: never part of the sequence space.
            if self.legs[i].outbound.is_some() {
                self.on_link_calltoken(now_ms, i, f, out);
            }
            return;
        }
        let call = &mut self.legs[i].call;
        if call.remote_call == 0 && f.src_call != 0 {
            call.remote_call = f.src_call;
        }
        if self.legs[i].call.receive(now_ms, f, out) == Rx::Deliver {
            self.process(now_ms, i, f, out);
        }
    }

    /// Handles an in-order frame on leg `i`.
    fn process(&mut self, now_ms: u64, i: usize, f: &FullFrame<'_>, out: &mut dyn Transmit) {
        let leg = &mut self.legs[i];
        let id = LegId(leg.call.local_call);
        let ts = f.timestamp;
        match f.kind {
            FrameKind::Iax(IaxSubclass::Ping) => {
                leg.call.send_echo_reply(now_ms, IaxSubclass::Pong, ts, out)
            }
            FrameKind::Iax(IaxSubclass::LagRq) => {
                leg.call
                    .send_echo_reply(now_ms, IaxSubclass::LagRp, ts, out)
            }
            FrameKind::Iax(IaxSubclass::Hangup | IaxSubclass::Reject)
            | FrameKind::Control(ControlSubclass::Hangup) => {
                leg.call.send_ack(ts, out);
                if leg.outbound.is_some() && !leg.was_up {
                    let code = ie::find(f.payload, ie::id::CAUSECODE)
                        .and_then(|r| r.data.first().copied())
                        .unwrap_or(0);
                    leg.call.kill(DownReason::Rejected { code });
                } else {
                    leg.call.kill(DownReason::PeerHangup);
                }
            }
            FrameKind::Iax(IaxSubclass::Accept | IaxSubclass::AuthReq)
            | FrameKind::Control(ControlSubclass::Answer)
                if leg.outbound.is_some() =>
            {
                leg.call.send_ack(ts, out);
                self.on_outbound_progress(now_ms, i, f, out);
            }
            FrameKind::Iax(IaxSubclass::AuthRep) => {
                leg.call.send_ack(ts, out);
                self.on_authrep(now_ms, i, f, out);
            }
            FrameKind::Iax(
                IaxSubclass::New
                | IaxSubclass::Pong
                | IaxSubclass::LagRp
                | IaxSubclass::Accept
                | IaxSubclass::AuthReq
                | IaxSubclass::Quelch
                | IaxSubclass::Unquelch
                | IaxSubclass::Unsupport
                | IaxSubclass::CallToken,
            ) => leg.call.send_ack(ts, out),
            FrameKind::Iax(other) => {
                // RFC 5456 section 6.9.5: UNSUPPORT with IAX UNKNOWN.
                let sub = frame::encode_subclass(other.value()).unwrap_or(0);
                let ies = ie::encode_to_vec(&[Ie::IaxUnknown(sub)]).unwrap_or_default();
                leg.call
                    .send_reliable(now_ms, FrameKind::Iax(IaxSubclass::Unsupport), &ies, out);
            }
            FrameKind::Control(c) => {
                leg.call.send_ack(ts, out);
                match c {
                    ControlSubclass::Key => leg.key.keyed_by_control = true,
                    ControlSubclass::Unkey => {
                        leg.key.keyed_by_control = false;
                        leg.key.last_voice_ms = None;
                        // An intended end of transmission: no concealment.
                        leg.jitter.end_spurt(ts);
                    }
                    _ => {}
                }
            }
            FrameKind::Voice(fmt) => {
                leg.call.send_ack(ts, out);
                if leg.is_up() && fmt == leg.media.format {
                    leg.call.note_full_voice(ts);
                    if leg.mode.receive {
                        leg.key.last_voice_ms = Some(now_ms);
                        leg.media.push_rx(&mut leg.jitter, ts, f.payload);
                    }
                }
            }
            FrameKind::DtmfEnd(d) => {
                leg.call.send_ack(ts, out);
                let up = leg.is_up();
                if let Some(digit) = u8::try_from(d).ok().filter(u8::is_ascii_graphic) {
                    if up {
                        self.emit(Event::Dtmf {
                            leg: id,
                            digit: char::from(digit),
                        });
                        self.on_dtmf(now_ms, i, char::from(digit), out);
                    }
                }
            }
            FrameKind::Text(_) => {
                leg.call.send_ack(ts, out);
                if leg.is_up() {
                    let mut t = f.payload;
                    while let [rest @ .., 0] = t {
                        t = rest;
                    }
                    let t = &t[..t.len().min(MAX_TEXT_EVENT_LEN)];
                    let text = String::from_utf8_lossy(t).into_owned();
                    if let Some(list) = text::parse_link_list(&text) {
                        if leg.remote_links != list {
                            leg.remote_links = list;
                        }
                    }
                    self.emit(Event::Text { leg: id, text });
                }
            }
            _ => leg.call.send_ack(ts, out),
        }
    }

    fn on_new(&mut self, now_ms: u64, from: SocketAddr, f: &FullFrame<'_>, out: &mut dyn Transmit) {
        // Retransmitted NEW for a call we already hold.
        if let Some(i) = self
            .legs
            .iter()
            .position(|l| l.call.peer == from && l.call.remote_call == f.src_call)
        {
            if self.legs[i].call.receive(now_ms, f, out) == Rx::Deliver {
                self.legs[i].call.send_ack(f.timestamp, out);
            }
            return;
        }
        if is_internet_address(from.ip()) {
            self.counters.inbound_from_internet += 1;
        }
        let ip = norm_ip(from.ip());
        if self
            .fails
            .get(fail_key(ip))
            .is_some_and(|e| now_ms < e.blocked_until)
        {
            self.counters.blocked += 1;
            return;
        }
        let Some(n) = parse_new(f.payload) else {
            self.counters.parse_errors += 1;
            return;
        };
        if f.src_call == 0 {
            self.counters.parse_errors += 1;
            return;
        }
        let now_secs = now_ms / 1000;
        match n.token {
            None => {
                // No CALLTOKEN IE at all: a caller without call-token support.
                // One stateless REJECT with no IEs; nothing is allocated.
                send_stateless(
                    out,
                    from,
                    STATELESS_SRC_CALL,
                    f.src_call,
                    0,
                    0,
                    1,
                    FrameKind::Iax(IaxSubclass::Reject),
                    &[],
                );
                self.counters.bad_tokens += 1;
                return;
            }
            Some([]) => {
                let t = token::issue(&self.token_key, from, now_secs);
                let ies = ie::encode_to_vec(&[Ie::CallToken(t.as_bytes())]).unwrap_or_default();
                send_stateless(
                    out,
                    from,
                    STATELESS_SRC_CALL,
                    f.src_call,
                    0,
                    0,
                    1,
                    FrameKind::Iax(IaxSubclass::CallToken),
                    &ies,
                );
                self.counters.tokens_issued += 1;
                return;
            }
            Some(t) => {
                if !token::verify(
                    &self.token_key,
                    from,
                    now_secs,
                    self.config.token_max_age_secs,
                    t,
                ) {
                    self.counters.bad_tokens += 1;
                    return;
                }
            }
        }
        if !self.rate_allow(ip, now_ms) {
            self.counters.rate_limited += 1;
            return;
        }
        let pending = self.legs.iter().filter(|l| !l.is_up()).count();
        if pending >= self.config.max_pending {
            self.counters.pending_full += 1;
            return;
        }
        let stateless_reject = |out: &mut dyn Transmit, cause: &str, code: u8| {
            send_stateless(
                out,
                from,
                STATELESS_SRC_CALL,
                f.src_call,
                f.timestamp,
                0,
                1,
                FrameKind::Iax(IaxSubclass::Reject),
                &reject_ies(cause, code),
            );
        };
        let Some(voice_format) = self.pick_format(n.formats) else {
            stateless_reject(out, "Unable to negotiate codec", Q850_BEARER_UNAVAILABLE);
            self.emit(Event::CallRejected {
                from,
                reason: CallRejectReason::Codec,
            });
            return;
        };
        if self.refuse_new {
            stateless_reject(out, CAUSE_MAINTENANCE, Q850_TEMPORARY_FAILURE);
            self.emit(Event::CallRejected {
                from,
                reason: CallRejectReason::Maintenance,
            });
            return;
        }
        let inbound = InboundCall {
            from,
            username: n.username,
            called_number: n.called_number,
            calling_number: n.calling_number,
            calling_name: n.calling_name,
        };
        let decision = self.auth.decide(&inbound);
        if let AuthDecision::Reject { cause, code } = decision {
            stateless_reject(out, cause, code);
            self.counters.auth_failures += 1;
            self.emit(Event::AuthRejected {
                from,
                username: n.username.into(),
                reason: AuthFailure::Denied,
            });
            return;
        }
        let local = self.alloc_call_number();
        let call = Call::new_inbound(now_ms, local, f.src_call, from);
        // RFC 5456 section 7 lists NEW among the frames that MUST be ACKed.
        call.send_ack(f.timestamp, out);
        self.legs.push(Leg::new_inbound(
            call,
            &n,
            now_ms.saturating_add(self.config.setup_timeout_ms),
            self.config.jitter_target_ms,
        ));
        let i = self.legs.len() - 1;
        self.set_leg_format(i, voice_format);
        self.apply_decision(now_ms, i, decision, out);
    }

    fn rate_allow(&mut self, ip: IpAddr, now_ms: u64) -> bool {
        let window = self.config.new_rate_window_ms.max(1);
        let burst = u64::from(self.config.new_rate_burst);
        let cap = burst.saturating_mul(window);
        let e = self.rate.entry(ip, now_ms, cap);
        let elapsed = now_ms.saturating_sub(e.since);
        e.since = now_ms;
        e.level = e
            .level
            .saturating_add(elapsed.saturating_mul(burst))
            .min(cap);
        if e.level >= window {
            e.level -= window;
            true
        } else {
            false
        }
    }

    fn record_auth_failure(&mut self, from: SocketAddr, now_ms: u64) {
        self.counters.auth_failures += 1;
        let window = self.config.auth_fail_window_ms;
        let limit = u64::from(self.config.auth_fail_limit.max(1));
        let e = self.fails.entry(fail_key(from.ip()), now_ms, 0);
        if now_ms.saturating_sub(e.since) >= window {
            e.since = now_ms;
            e.level = 0;
        }
        e.level += 1;
        if e.level >= limit {
            e.blocked_until = now_ms.saturating_add(window);
            self.counters.sources_blocked += 1;
            e.level = 0;
            e.since = now_ms;
        }
    }

    fn apply_decision(
        &mut self,
        now_ms: u64,
        i: usize,
        decision: AuthDecision,
        out: &mut dyn Transmit,
    ) {
        match decision {
            AuthDecision::Reject { cause, code } => {
                let leg = &mut self.legs[i];
                leg.call
                    .send_final(now_ms, IaxSubclass::Reject, &reject_ies(cause, code), out);
                let (from, username) = (leg.call.peer, leg.username.clone());
                self.counters.auth_failures += 1;
                self.emit(Event::AuthRejected {
                    from,
                    username,
                    reason: AuthFailure::Denied,
                });
            }
            AuthDecision::Accept { role, kind } => {
                let leg = &mut self.legs[i];
                leg.role = role;
                leg.kind = kind;
                leg.mode = LegMode::inbound(role);
                leg.may_command = false;
                self.admit(now_ms, i, out);
            }
            AuthDecision::Md5 {
                secret,
                role,
                kind,
                then_external,
            } => {
                let mut challenge = [b'0'; CHALLENGE_LEN];
                for c in &mut challenge {
                    *c = b'0' + (self.rng.next() % 10) as u8;
                }
                let leg = &mut self.legs[i];
                leg.role = role;
                leg.kind = kind;
                leg.mode = LegMode::inbound(role);
                leg.may_command = kind == LegKind::Client && !then_external;
                leg.challenge = challenge;
                leg.secret = Some(secret);
                leg.then_external = then_external;
                leg.call.state = CallState::AwaitingAuth;
                let ch = core::str::from_utf8(&challenge).unwrap_or("000000000");
                let mut ies =
                    alloc::vec![Ie::AuthMethods(ie::auth_method::MD5), Ie::Challenge(ch),];
                if !leg.username.is_empty() {
                    ies.push(Ie::Username(&leg.username));
                }
                let payload = ie::encode_to_vec(&ies).unwrap_or_default();
                leg.call
                    .send_reliable(now_ms, FrameKind::Iax(IaxSubclass::AuthReq), &payload, out);
            }
            AuthDecision::Pending(ticket) => {
                let leg = &mut self.legs[i];
                leg.ticket = Some(ticket);
                leg.call.state = CallState::AuthPendingExternal;
                let e = Event::AuthPending {
                    ticket,
                    from: leg.call.peer,
                    username: leg.username.clone(),
                    called_number: leg.called_number.clone(),
                    calling_number: leg.calling_number.clone(),
                    calling_name: leg.calling_name.clone(),
                };
                self.emit(e);
            }
        }
    }

    fn on_authrep(&mut self, now_ms: u64, i: usize, f: &FullFrame<'_>, out: &mut dyn Transmit) {
        let leg = &mut self.legs[i];
        if leg.call.state != CallState::AwaitingAuth {
            return;
        }
        let result = ie::find(f.payload, ie::id::MD5_RESULT).map_or(&[][..], |r| r.data);
        let ok = leg
            .secret
            .as_ref()
            .is_some_and(|s| auth::verify_md5(&leg.challenge, s.as_bytes(), result));
        leg.secret = None;
        if ok && leg.then_external {
            let ticket = AuthTicket(self.rng.next());
            let leg = &mut self.legs[i];
            leg.may_command = false;
            leg.ticket = Some(ticket);
            leg.call.state = CallState::AuthPendingExternal;
            leg.deadline_ms = now_ms.saturating_add(self.config.setup_timeout_ms);
            let e = Event::AuthExternal {
                ticket,
                from: leg.call.peer,
                username: leg.username.clone(),
                called_number: leg.called_number.clone(),
                calling_number: leg.calling_number.clone(),
                // Taken, not copied: logs and link lists use the leg's name.
                calling_name: core::mem::take(&mut leg.calling_name),
            };
            self.emit(e);
        } else if ok {
            self.admit(now_ms, i, out);
        } else {
            leg.call.send_final(
                now_ms,
                IaxSubclass::Reject,
                &reject_ies(CAUSE_NO_AUTHORITY, Q850_NOT_SUBSCRIBED),
                out,
            );
            let (from, username) = (leg.call.peer, leg.username.clone());
            self.record_auth_failure(from, now_ms);
            self.emit(Event::AuthRejected {
                from,
                username,
                reason: AuthFailure::BadPassword,
            });
        }
    }

    /// Authenticated: join the bridge, or REJECT if it is full.
    fn admit(&mut self, now_ms: u64, i: usize, out: &mut dyn Transmit) {
        if self.up_count() >= self.config.max_legs {
            let leg = &mut self.legs[i];
            leg.call.send_final(
                now_ms,
                IaxSubclass::Reject,
                &reject_ies("Bridge full", Q850_NO_CIRCUIT),
                out,
            );
            let from = leg.call.peer;
            self.emit(Event::CallRejected {
                from,
                reason: CallRejectReason::LegLimit,
            });
            return;
        }
        let leg = &mut self.legs[i];
        let fmt = leg.media.format;
        let ies =
            ie::encode_to_vec(&[Ie::Format(fmt), Ie::Format2(u64::from(fmt))]).unwrap_or_default();
        leg.call
            .send_reliable(now_ms, FrameKind::Iax(IaxSubclass::Accept), &ies, out);
        leg.call.send_reliable(
            now_ms,
            FrameKind::Control(ControlSubclass::Answer),
            &[],
            out,
        );
        // ASL3 sends "!NEWKEY1!" as its first TEXT after ANSWER; the link
        // list follows (from reap, to every Up leg).
        leg.call
            .send_reliable(now_ms, FrameKind::Text(0), b"!NEWKEY1!\0", out);
        if leg.call.is_dead() {
            return;
        }
        leg.call.state = CallState::Up;
        leg.was_up = true;
        let e = Event::LegUp {
            leg: LegId(leg.call.local_call),
            kind: leg.kind,
            role: leg.role,
            peer: leg.call.peer,
            username: leg.username.clone(),
            calling_number: leg.calling_number.clone(),
            calling_name: leg.calling_name.clone(),
        };
        let (kind, local, id) = (leg.kind, leg.call.local_call, leg.link_id());
        self.emit(e);
        if kind == LegKind::Node {
            self.announce_link(now_ms, announce::connected, &id);
        }
        // A phone-mode client joining: ASL3 tells its node links
        // "T <me> CONNECTED,<me>,<client>" (client pcap frame 600).
        if kind == LegKind::Client {
            let me = self.config.node_number.clone();
            self.send_telemetry(
                now_ms,
                &text::telemetry_connected(&me, &id),
                Some(local),
                out,
            );
        }
        self.links_dirty = true;
    }

    /// Names the caller waiting on `ticket` (an [`Event::AuthExternal`]) as
    /// the external check confirmed it, for example its callsign. Call it
    /// before [`Node::resolve_auth`]. An unknown ticket is ignored.
    pub fn identify_caller(&mut self, ticket: AuthTicket, name: &str) {
        if let Some(leg) = self
            .legs
            .iter_mut()
            .find(|l| l.call.state == CallState::AuthPendingExternal && l.ticket == Some(ticket))
        {
            leg.calling_name = name.into();
        }
    }

    /// Delivers an asynchronous auth decision for a call whose
    /// [`Auth::decide`] returned [`AuthDecision::Pending`]. Unknown or stale
    /// tickets are ignored; a second `Pending` is treated as a rejection.
    pub fn resolve_auth(
        &mut self,
        now_ms: u64,
        ticket: AuthTicket,
        decision: AuthDecision,
        out: &mut dyn Transmit,
    ) {
        let Some(i) = self.legs.iter().position(|l| {
            l.call.state == CallState::AuthPendingExternal && l.ticket == Some(ticket)
        }) else {
            return;
        };
        self.legs[i].ticket = None;
        let decision = match decision {
            AuthDecision::Pending(_) => AuthDecision::Reject {
                cause: CAUSE_NO_AUTHORITY,
                code: Q850_NOT_SUBSCRIBED,
            },
            d => d,
        };
        self.apply_decision(now_ms, i, decision, out);
        self.reap(now_ms, out);
    }

    /// Hangs up an IAX2 leg (HANGUP, normal clearing). Returns false if no
    /// such leg is Up.
    pub fn hangup(&mut self, now_ms: u64, leg: LegId, out: &mut dyn Transmit) -> bool {
        let Some(l) = self
            .legs
            .iter_mut()
            .find(|l| l.call.local_call == leg.0 && l.is_up())
        else {
            return false;
        };
        l.closing = true;
        l.call.send_final(
            now_ms,
            IaxSubclass::Hangup,
            &reject_ies("Normal clearing", Q850_NORMAL_CLEARING),
            out,
        );
        self.links_dirty = true;
        self.reap(now_ms, out);
        true
    }

    // ---- Local legs ----

    /// Adds a platform-side leg (radio interface, test echo). Returns `None`
    /// if the bridge is full. It may not run DTMF commands until
    /// [`Node::set_may_command`] allows it.
    pub fn add_local_leg(&mut self) -> Option<LegId> {
        if self.up_count() >= self.config.max_legs {
            return None;
        }
        let id = LegId(self.alloc_call_number());
        self.locals.push(Local {
            id,
            leg: LocalLeg::default(),
            may_command: false,
            dtmf: dtmf::Collector::default(),
        });
        Some(id)
    }

    /// Removes a local leg.
    pub fn remove_local_leg(&mut self, leg: LegId) {
        self.locals.retain(|l| l.id != leg);
    }

    /// Queues one 20 ms input frame on a local leg. False if the leg does
    /// not exist or its queue is full.
    pub fn local_push(&mut self, leg: LegId, frame: Pcm) -> bool {
        self.locals
            .iter_mut()
            .find(|l| l.id == leg)
            .is_some_and(|l| l.leg.push(frame))
    }

    /// Takes one mixed 20 ms frame for a local leg, if any.
    pub fn local_pull(&mut self, leg: LegId) -> Option<Pcm> {
        self.locals
            .iter_mut()
            .find(|l| l.id == leg)
            .and_then(|l| l.leg.pull())
    }

    // ---- Timers and bridge ----

    /// Runs timers, retransmissions and the bridge. Call every 20 ms; late or
    /// early calls are fine (at most [`MAX_CATCH_UP_FRAMES`] frames are mixed
    /// per call; further backlog is skipped).
    pub fn tick(&mut self, now_ms: u64, out: &mut dyn Transmit) {
        let mut timed_out = Vec::new();
        for leg in &mut self.legs {
            leg.call.tick(now_ms, out);
            let waiting = matches!(
                leg.call.state,
                CallState::AwaitingAuth | CallState::AuthPendingExternal
            );
            if waiting && now_ms >= leg.deadline_ms {
                leg.secret = None;
                leg.call.send_final(
                    now_ms,
                    IaxSubclass::Reject,
                    &reject_ies(CAUSE_NO_AUTHORITY, Q850_NOT_SUBSCRIBED),
                    out,
                );
                timed_out.push((leg.call.peer, leg.username.clone()));
            }
        }
        for (from, username) in timed_out {
            self.counters.auth_failures += 1;
            self.emit(Event::AuthRejected {
                from,
                username,
                reason: AuthFailure::Timeout,
            });
        }
        self.link_timers(now_ms, out);
        self.dtmf_timers(now_ms, out);
        self.startup_timer(now_ms, out);
        if now_ms.saturating_sub(self.last_links_ms) >= LINK_LIST_INTERVAL_MS
            && self.legs.iter().any(Leg::is_up)
        {
            self.links_dirty = true;
        }
        self.reap(now_ms, out);

        let mut next = self.next_frame_ms.unwrap_or(now_ms);
        let mut n = 0;
        while now_ms >= next && n < MAX_CATCH_UP_FRAMES {
            self.mix_frame(now_ms, next, out);
            next += u64::from(crate::jitter::FRAME_MS);
            n += 1;
        }
        if now_ms >= next {
            next = now_ms + u64::from(crate::jitter::FRAME_MS);
        }
        self.next_frame_ms = Some(next);
        self.reap(now_ms, out);
    }

    fn mix_frame(&mut self, now_ms: u64, frame_ms: u64, out: &mut dyn Transmit) {
        let mut inputs = core::mem::take(&mut self.mix_in);
        let mut outputs = core::mem::take(&mut self.mix_out);
        let mut active_flags = core::mem::take(&mut self.mix_active);
        inputs.clear();
        active_flags.clear();
        let mut keyed_count = 0usize;
        let mut events = Vec::new();
        // Up IAX2 legs first, then local legs, in a fixed order.
        for leg in self.legs.iter_mut().filter(|l| l.is_up()) {
            let active = leg.rx_active(now_ms);
            active_flags.push(active);
            if leg.mode.receive && active != leg.rx_keyed_reported {
                leg.rx_keyed_reported = active;
                events.push(Event::Keyed {
                    leg: LegId(leg.call.local_call),
                    keyed: active,
                });
            }
            keyed_count += usize::from(active);
            inputs.push(if active { leg.jitter.pop() } else { None });
        }
        for l in &mut self.locals {
            let active = l.leg.is_keyed();
            keyed_count += usize::from(active);
            inputs.push(if active { l.leg.take_input() } else { None });
        }
        bridge::mix(&inputs, &mut outputs);

        // An announcement plays only while nobody is keyed (see
        // crate::announce); `announcing` lists who hears this frame.
        let mut ann = [0u8; FRAME_SAMPLES];
        let ann_on = match self.announcer.as_mut() {
            Some(a) => {
                let (legs, locals) = (&self.legs, &self.locals);
                a.step(
                    frame_ms,
                    keyed_count > 0,
                    |t, aud| announce::resolve(legs, locals, t, aud),
                    &mut ann,
                )
            }
            None => false,
        };
        let announcing: &[LegId] = match (&self.announcer, ann_on) {
            (Some(a), true) => a.targets(),
            _ => &[],
        };

        let mut idx = 0;
        for leg in self.legs.iter_mut().filter(|l| l.is_up()) {
            // Whether this leg was counted above, not whether it is still
            // active now: popping its jitter buffer may have just ended its
            // burst, and re-checking here made the talker hear one frame of
            // "the others" (silence) followed by UNKEY right after it unkeyed.
            let own = usize::from(active_flags.get(idx).copied().unwrap_or(false));
            let hears_ann = announcing.contains(&LegId(leg.call.local_call));
            let others =
                leg.mode.send && !leg.closing && (keyed_count.saturating_sub(own) > 0 || hears_ann);
            let action = leg.tx.step(others);
            match action {
                TxAction::Idle => {}
                TxAction::Unkey => {
                    leg.call.send_reliable(
                        now_ms,
                        FrameKind::Control(ControlSubclass::Unkey),
                        &[],
                        out,
                    );
                    leg.call.send_reliable(now_ms, FrameKind::Cng(0), &[], out);
                    leg.call.end_voice_burst();
                }
                TxAction::Start | TxAction::Audio if hears_ann => {
                    if leg.media.format == format::ULAW {
                        leg.call.send_voice(now_ms, frame_ms, &ann, out);
                    } else {
                        let mut pcm = [0i16; FRAME_SAMPLES];
                        ulaw::decode_slice(&ann, &mut pcm);
                        let mut enc = [0u8; crate::codec::MAX_FRAME_BYTES];
                        let n = leg.media.encode_tx(&pcm, &mut enc);
                        leg.call.send_voice(now_ms, frame_ms, &enc[..n], out);
                    }
                }
                TxAction::Start | TxAction::Audio => {
                    let silence = [0i16; FRAME_SAMPLES];
                    let pcm = outputs.get(idx).unwrap_or(&silence);
                    let mut enc = [0u8; crate::codec::MAX_FRAME_BYTES];
                    let n = leg.media.encode_tx(pcm, &mut enc);
                    leg.call.send_voice(now_ms, frame_ms, &enc[..n], out);
                }
            }
            idx += 1;
        }
        for l in &mut self.locals {
            let own = usize::from(inputs.get(idx).is_some_and(Option::is_some));
            let hears_ann = announcing.contains(&l.id);
            let others = keyed_count.saturating_sub(own) > 0 || hears_ann;
            match l.leg.tx.step(others) {
                TxAction::Start | TxAction::Audio if hears_ann => {
                    let mut pcm = [0i16; FRAME_SAMPLES];
                    ulaw::decode_slice(&ann, &mut pcm);
                    l.leg.deliver(pcm);
                }
                TxAction::Start | TxAction::Audio => {
                    if let Some(pcm) = outputs.get(idx) {
                        l.leg.deliver(*pcm);
                    }
                }
                TxAction::Idle | TxAction::Unkey => {}
            }
            idx += 1;
        }
        self.mix_in = inputs;
        self.mix_out = outputs;
        self.mix_active = active_flags;
        for e in events {
            self.emit(e);
        }
    }

    /// Removes dead calls, emits LegDown, and re-sends link lists if the set
    /// of Up legs changed.
    fn reap(&mut self, now_ms: u64, out: &mut dyn Transmit) {
        let mut i = 0;
        let mut remdisc = Vec::new();
        while i < self.legs.len() {
            if self.legs[i].call.is_dead() {
                let leg = self.legs.swap_remove(i);
                if leg.was_up || leg.outbound.is_some() {
                    if leg.rx_keyed_reported {
                        self.emit(Event::Keyed {
                            leg: LegId(leg.call.local_call),
                            keyed: false,
                        });
                    }
                    self.emit(Event::LegDown {
                        leg: LegId(leg.call.local_call),
                        reason: leg.call.down_reason.unwrap_or(DownReason::Local),
                    });
                    if leg.was_up {
                        self.links_dirty = true;
                        if !leg.closing {
                            remdisc.push(leg.link_id());
                        }
                    }
                    if leg.kind == LegKind::Node {
                        if leg.was_up {
                            self.announce_link(now_ms, announce::disconnected, &leg.link_id());
                        } else if !leg.closing && !leg.is_startup_attempt() {
                            self.announce_link(now_ms, announce::failed, &leg.link_id());
                        }
                    }
                }
            } else {
                i += 1;
            }
        }
        // A link or client went away without our command: ASL3 tells its
        // remaining links "T <me> REMDISC,<other>" (srcip pcap 1990, client
        // pcap 2844).
        for id in remdisc {
            let me = self.config.node_number.clone();
            self.send_telemetry(now_ms, &text::telemetry_remdisc(&me, &id), None, out);
        }
        if self.links_dirty {
            self.links_dirty = false;
            self.send_link_lists(now_ms, out);
        }
    }

    /// Sends every listed leg the link list of the others (the same bytes
    /// as [`link_list_text`]). Each entry is built once, into one buffer,
    /// and each leg's payload in one reused buffer: a handful of
    /// allocations however many legs there are.
    fn send_link_lists(&mut self, now_ms: u64, out: &mut dyn Transmit) {
        self.last_links_ms = now_ms;
        // Entries ("T1998", "RASTTEST-P") back to back, and where each is.
        let mut entries = String::new();
        let mut spans: Vec<(u16, core::ops::Range<usize>)> = Vec::new();
        for l in self.legs.iter().filter(|l| l.is_listed()) {
            let start = entries.len();
            entries.push(
                match l.role {
                    LegRole::Transceive => text::LinkMode::Transceive,
                    LegRole::MonitorOnly => text::LinkMode::Monitor,
                }
                .letter(),
            );
            l.push_link_id(&mut entries);
            spans.push((l.call.local_call, start..entries.len()));
        }
        let mut payload: Vec<u8> = Vec::with_capacity(entries.len() + spans.len() + 3);
        for leg in self.legs.iter_mut().filter(|l| l.is_listed()) {
            let me = leg.call.local_call;
            payload.clear();
            payload.extend_from_slice(b"L ");
            let mut first = true;
            for (_, r) in spans.iter().filter(|(id, _)| *id != me) {
                if !first {
                    payload.push(b',');
                }
                first = false;
                payload.extend_from_slice(&entries.as_bytes()[r.clone()]);
            }
            payload.push(0);
            leg.call
                .send_reliable(now_ms, FrameKind::Text(0), &payload, out);
        }
    }

    // ---- Status ----

    /// A point-in-time status view.
    pub fn snapshot(&self) -> StatusSnapshot {
        let mut legs: Vec<LegStatus> = self
            .legs
            .iter()
            .filter(|l| l.is_up())
            .map(|l| LegStatus {
                leg: LegId(l.call.local_call),
                peer: Some(l.call.peer),
                kind: Some(l.kind),
                role: l.role,
                id: l.link_id(),
                rx_keyed: l.rx_keyed_reported,
                tx_keyed: l.tx.sending,
                jitter: l.jitter.stats(),
                mode: l.mode,
                outbound: l.outbound.is_some(),
                may_command: l.may_command,
                remote_links: l.remote_links.clone(),
            })
            .collect();
        legs.extend(self.locals.iter().map(|l| LegStatus {
            leg: l.id,
            peer: None,
            kind: None,
            role: LegRole::Transceive,
            id: String::from("local"),
            rx_keyed: l.leg.is_keyed(),
            tx_keyed: l.leg.tx.sending,
            jitter: JitterStats::default(),
            mode: LegMode::TRANSCEIVE,
            outbound: false,
            may_command: l.may_command,
            remote_links: Vec::new(),
        }));
        StatusSnapshot {
            node_number: self.config.node_number.clone(),
            legs,
            calls: self.legs.len(),
            pending: self.legs.iter().filter(|l| !l.is_up()).count(),
            max_retransmit_queue: self
                .legs
                .iter()
                .map(|l| l.call.queue_len())
                .max()
                .unwrap_or(0),
            queued_events: self.events.len(),
            counters: self.counters,
            config_problems: self.config_problems,
            connecting: self
                .legs
                .iter()
                // Not yet up: a leg being hung up (it was up, or was
                // refused) is not connecting.
                .filter(|l| !l.is_up() && !l.call.is_dead() && l.call.state != CallState::HangingUp)
                .filter_map(|l| {
                    l.outbound
                        .as_ref()
                        .map(|o| (LegId(l.call.local_call), o.node.clone()))
                })
                .collect(),
            refusing_new: self.refuse_new,
            startup_link: self.startup_status(),
        }
    }
}

#[cfg(test)]
mod tests;
