//! # asterism-platform-host
//!
//! Runs the Asterism node core on a desktop or server OS: one thread, one
//! `std::net::UdpSocket`, a read timeout that wakes for the next 20 ms tick,
//! and a monotonic clock (`Instant`) turned into `now_ms` for the core.
//!
//! Configuration is a TOML file (see `example.toml`). The call-token key and
//! the core's seed come from the OS RNG at start. Events are logged one line
//! each to stderr; secrets and tokens are never logged.
//!
//! With `auth` including `"asl-public"`, web-transceiver tokens are checked
//! by a [`Validator`] on a helper thread so the UDP loop never blocks.
//!
//! Node links: `[nodes]` is a static node table and `lookup = "dns"` adds
//! AllStarLink DNS on a helper thread ([`lookup::HostLookup`]); `auth`
//! including `"asl-node"` accepts inbound links from nodes whose source IP
//! matches the lookup. With `--control`, one-line commands on stdin
//! (`connect 1998 transceive`, `disconnect 1998`, `status`, ...) drive the
//! node for tests; see [`control`].
//!
//! The host never registers with the AllStarLink registration service.
//! For the conformance harness only, `[registration_mock]` registers with a
//! local mock of it over plain HTTP (see [`registration`]).
//!
//! For the conformance harness only, `[statpost]` sends status reports
//! (as ASL3's statpost) to a local receiver while the node is registered
//! with the mock (see [`statpost`]).
//!
//! `[webui] enable = true` serves the LAN web UI (the board's pages, from
//! `asterism-plugin-webui`) on a TCP port of its own; see [`webui`].
//!
//! `[radio]` puts a simulated radio port on the bridge (`asterism-radio`
//! driving [`radio::SimPort`]), and `--sim-clock` replaces the clock by one
//! the control command `advance` moves: for the radio conformance
//! scenarios. See [`radio`].

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use asterism_core::jitter::Pcm;
use asterism_core::lookup::{is_node_number, StaticLookup, IAX_DEFAULT_PORT};
use asterism_core::node::{AuthFailure, CallRejectReason, CAUSE_NO_AUTHORITY, Q850_NOT_SUBSCRIBED};
use asterism_core::token::TokenKey;
use asterism_core::{
    Auth, AuthChain, AuthDecision, AuthTicket, DenyAll, Event, InboundCall, LegId, LegKind,
    LegRole, Node, NodeConfig, Secret, Transmit,
};
use asterism_device_config::StartupLink;
use asterism_plugin_auth_asl_node::{AslNodeAuth, AslNodeConfig, OwnPublicIp, Verdict};
use asterism_plugin_auth_asl_public::{self as asl_public, AslPublicAuth};
use asterism_plugin_auth_iaxclient::{ClientEntry, IaxClientAuth};
use serde::Deserialize;

pub mod announce;
pub mod control;
pub mod lookup;
pub mod pcap;
pub mod radio;
pub mod registration;
pub mod statpost;
pub mod webui;
pub mod webui_ota;

use lookup::HostLookup;

/// Secrets shorter than this get a startup warning (secrets should be at
/// least 24 random characters).
pub const MIN_SECRET_LEN: usize = 24;

/// One Auth plugin to enable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuthMode {
    /// [`DenyAll`]: every inbound call is rejected. Cannot be combined.
    None,
    /// Named MD5 clients from `[[client]]`.
    Iaxclient,
    /// AllStarLink web-transceiver logins (`allstar-public`), validated
    /// with ASL's service.
    AslPublic,
    /// Inbound node links (user `radio`), source IP checked against the
    /// node lookup.
    AslNode,
}

/// `auth = "iaxclient"` or `auth = ["asl-public", "iaxclient"]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum AuthSetting {
    /// One plugin.
    One(AuthMode),
    /// Several plugins, combined with [`AuthChain`].
    Many(Vec<AuthMode>),
}

impl Default for AuthSetting {
    fn default() -> Self {
        AuthSetting::One(AuthMode::None)
    }
}

impl AuthSetting {
    /// The enabled modes.
    pub fn modes(&self) -> Vec<AuthMode> {
        match self {
            AuthSetting::One(m) => vec![*m],
            AuthSetting::Many(v) => v.clone(),
        }
    }

    /// True if `m` is enabled.
    pub fn has(&self, m: AuthMode) -> bool {
        self.modes().contains(&m)
    }
}

/// Role of a configured client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RoleConfig {
    /// Talk and listen.
    #[default]
    Transceive,
    /// Listen only.
    Monitor,
}

/// One `[[client]]` entry.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientConfig {
    /// USERNAME the client sends.
    pub username: String,
    /// Shared secret (never logged).
    pub secret: String,
    /// `"transceive"` (default) or `"monitor"`.
    #[serde(default)]
    pub role: RoleConfig,
    /// May run DTMF commands such as `*3<node>` (default true).
    #[serde(default = "default_true")]
    pub may_command: bool,
}

pub(crate) fn default_true() -> bool {
    true
}

/// How node numbers are resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum LookupMode {
    /// `[nodes]` only (default).
    #[default]
    Static,
    /// `[nodes]` first, then AllStarLink DNS.
    Dns,
}

/// `[asl_node]`: settings of the `"asl-node"` auth plugin.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AslNodeSettings {
    /// Reject links whose source IP differs from the lookup (default true;
    /// ASL3 itself does not check this with a static table).
    #[serde(default = "default_true")]
    pub enforce_source_ip: bool,
    /// Accept a LAN source for a node whose address is `public_ip` (both
    /// behind the same NAT; default true). Needs `public_ip`.
    #[serde(default = "default_true")]
    pub allow_same_nat: bool,
    /// This node's public address as the AllStarLink registration server
    /// would see it (the host does not register with the real service, so it
    /// is a setting). Unset:
    /// the same-NAT rule never applies.
    #[serde(default)]
    pub public_ip: Option<IpAddr>,
    /// If set, only these nodes may link in.
    #[serde(default)]
    pub allow: Option<Vec<String>>,
    /// These nodes may never link in.
    #[serde(default)]
    pub deny: Vec<String>,
}

impl Default for AslNodeSettings {
    fn default() -> Self {
        AslNodeSettings {
            enforce_source_ip: true,
            allow_same_nat: true,
            public_ip: None,
            allow: None,
            deny: Vec::new(),
        }
    }
}

/// Parses a `[nodes]` value: `"host:port"` or `"host"` (port 4569). Host
/// names are resolved once, at start.
pub fn parse_node_addr(v: &str) -> Result<SocketAddr, String> {
    if let Ok(a) = v.parse::<SocketAddr>() {
        return Ok(a);
    }
    if let Ok(ip) = v.parse::<std::net::IpAddr>() {
        return Ok(SocketAddr::new(ip, IAX_DEFAULT_PORT));
    }
    let with_port = if v.contains(':') {
        v.to_string()
    } else {
        format!("{v}:{IAX_DEFAULT_PORT}")
    };
    with_port
        .to_socket_addrs()
        .map_err(|e| format!("{v:?}: {e}"))?
        .next()
        .ok_or_else(|| format!("{v:?}: no address"))
}

impl std::fmt::Debug for ClientConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientConfig")
            .field("username", &self.username)
            .field("role", &self.role)
            .finish_non_exhaustive()
    }
}

fn default_bind() -> String {
    "127.0.0.1".into()
}
fn default_port() -> u16 {
    4570
}
fn default_max_legs() -> usize {
    asterism_core::bridge::MAX_LEGS
}

/// The host's TOML configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostConfig {
    /// Address to bind (default `127.0.0.1`).
    #[serde(default = "default_bind")]
    pub bind: String,
    /// UDP port (default 4570).
    #[serde(default = "default_port")]
    pub port: u16,
    /// This node's number.
    pub node: u64,
    /// Bridge legs, 1 to 8 (default 8).
    #[serde(default = "default_max_legs")]
    pub max_legs: usize,
    /// `"none"` (default), `"iaxclient"`, `"asl-public"`, or a list.
    #[serde(default)]
    pub auth: AuthSetting,
    /// Clients for `"iaxclient"`.
    #[serde(default, rename = "client")]
    pub clients: Vec<ClientConfig>,
    /// `"static"` (default) or `"dns"`.
    #[serde(default)]
    pub lookup: LookupMode,
    /// DNS zone for `lookup = "dns"` (default `nodes.allstarlink.org`).
    #[serde(default)]
    pub dns_domain: Option<String>,
    /// Static node table: node number to `"host:port"`.
    #[serde(default)]
    pub nodes: BTreeMap<String, String>,
    /// Node this one links to by itself (as the board's `startup_link`).
    #[serde(default)]
    pub startup_link: Option<String>,
    /// `"monitor"` (default) or `"transceive"`.
    #[serde(default)]
    pub startup_link_mode: Option<String>,
    /// Settings for `auth` `"asl-node"`.
    #[serde(default)]
    pub asl_node: AslNodeSettings,
    /// Register with a local mock of the registration service (tests only;
    /// see [`registration`]).
    #[serde(default)]
    pub registration_mock: Option<registration::RegistrationMockSettings>,
    /// Report the node's status to a local receiver (tests only; see
    /// [`statpost`]).
    #[serde(default)]
    pub statpost: Option<statpost::StatpostSettings>,
    /// `[announce]`: audio announcements.
    #[serde(default)]
    pub announce: announce::AnnounceSettings,
    /// The LAN web UI (off by default on the host).
    #[serde(default)]
    pub webui: webui::WebUiSettings,
    /// A simulated radio port (tests only; see [`radio`]).
    #[serde(default)]
    pub radio: Option<radio::RadioSettings>,
}

impl HostConfig {
    /// Parses TOML text.
    pub fn from_toml(text: &str) -> Result<Self, String> {
        let cfg: HostConfig = toml::from_str(text).map_err(|e| e.to_string())?;
        if !(1..=asterism_core::bridge::MAX_LEGS).contains(&cfg.max_legs) {
            return Err(format!("max_legs must be 1 to 8, got {}", cfg.max_legs));
        }
        let modes = cfg.auth.modes();
        if modes.is_empty() {
            return Err("auth list is empty; use auth = \"none\"".into());
        }
        if modes.contains(&AuthMode::None) && modes.len() > 1 {
            return Err("auth = \"none\" cannot be combined with other plugins".into());
        }
        if !cfg.auth.has(AuthMode::Iaxclient) && !cfg.clients.is_empty() {
            return Err("[[client]] entries need auth to include \"iaxclient\"".into());
        }
        cfg.node_table()?;
        cfg.startup()?;
        for n in cfg
            .asl_node
            .deny
            .iter()
            .chain(cfg.asl_node.allow.iter().flatten())
        {
            if !is_node_number(n) {
                return Err(format!("[asl_node] list entry {n:?} is not a node number"));
            }
        }
        if let Some(r) = &cfg.registration_mock {
            // Port 0 (any) is resolved at bind time; check with a stand-in.
            r.check(cfg.node, cfg.port.max(1))?;
        }
        if let Some(s) = &cfg.statpost {
            s.check(cfg.node)?;
        }
        if let Some(r) = &cfg.radio {
            r.radio_config()?;
        }
        Ok(cfg)
    }

    /// The startup link, checked as the board checks it.
    pub fn startup(&self) -> Result<Option<StartupLink>, String> {
        StartupLink::check(
            self.startup_link.as_deref(),
            self.startup_link_mode.as_deref(),
            Some(&self.node.to_string()),
            None,
        )
        .map_err(|p| p.to_string())
    }

    /// The `[nodes]` table as a [`StaticLookup`].
    pub fn node_table(&self) -> Result<StaticLookup, String> {
        let mut t = StaticLookup::new();
        for (k, v) in &self.nodes {
            let a = parse_node_addr(v).map_err(|e| format!("[nodes] {k}: {e}"))?;
            if !t.insert(k, a) {
                return Err(format!("[nodes] {k:?} is not a node number"));
            }
        }
        Ok(t)
    }

    /// The client entry for `username`, if any.
    pub fn client(&self, username: &str) -> Option<&ClientConfig> {
        self.clients.iter().find(|c| c.username == username)
    }

    /// Reads and parses a TOML file.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::from_toml(&text).map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// Checks an ASL web-transceiver token. Called on a helper thread; may
/// block. Returns the service's reply body.
pub trait Validator: Send {
    /// Asks the service about `token` for `callsign`.
    fn validate(&self, token: &str, callsign: &str) -> Result<String, String>;
}

/// The real validator: HTTPS GET of [`asl_public::validate_url`] through the
/// system `curl` (no TLS stack linked into the host). The URL, which holds
/// the token, is passed on curl's stdin (`--config -`), not its command
/// line, so it does not show up in process listings.
///
/// Never used by tests: the endpoint is ASL's production service.
#[derive(Debug, Clone, Default)]
pub struct CurlValidator;

impl Validator for CurlValidator {
    fn validate(&self, token: &str, callsign: &str) -> Result<String, String> {
        let url = asl_public::validate_url(token, callsign);
        let mut child = Command::new("curl")
            .args([
                "--silent",
                "--show-error",
                "--fail",
                "--max-time",
                "8",
                "--proto",
                "=https",
                "--config",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot run curl: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            // The URL is percent-encoded, so it contains no quote characters.
            writeln!(stdin, "url = \"{url}\"").map_err(|e| e.to_string())?;
        }
        let mut body = String::new();
        if let Some(stdout) = child.stdout.take() {
            stdout
                .take(4096)
                .read_to_string(&mut body)
                .map_err(|e| e.to_string())?;
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        if status.success() {
            Ok(body)
        } else {
            Err(format!("curl exited with {status}"))
        }
    }
}

/// A validator with a fixed answer, for tests.
#[derive(Debug, Clone)]
pub struct StaticValidator(pub Result<String, String>);

impl Validator for StaticValidator {
    fn validate(&self, _token: &str, _callsign: &str) -> Result<String, String> {
        self.0.clone()
    }
}

struct ValidationRequest {
    ticket: AuthTicket,
    token: String,
    callsign: String,
}

struct ValidationResult {
    ticket: AuthTicket,
    outcome: Result<String, String>,
    callsign: String,
}

/// Outstanding validations; more are rejected at once.
const MAX_PENDING_VALIDATIONS: usize = 8;

struct ValidatorThread {
    requests: SyncSender<ValidationRequest>,
    results: Receiver<ValidationResult>,
}

impl ValidatorThread {
    fn spawn(v: Box<dyn Validator>) -> io::Result<Self> {
        let (req_tx, req_rx) = mpsc::sync_channel::<ValidationRequest>(MAX_PENDING_VALIDATIONS);
        let (res_tx, res_rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("asl-validate".into())
            .spawn(move || {
                for r in req_rx {
                    let outcome = v.validate(&r.token, &r.callsign);
                    let msg = ValidationResult {
                        ticket: r.ticket,
                        outcome,
                        callsign: r.callsign,
                    };
                    if res_tx.send(msg).is_err() {
                        break;
                    }
                }
            })?;
        Ok(ValidatorThread {
            requests: req_tx,
            results: res_rx,
        })
    }
}

/// Fills `buf` from the OS RNG.
pub fn os_random(buf: &mut [u8]) -> io::Result<()> {
    getrandom::fill(buf).map_err(|e| io::Error::other(e.to_string()))
}

/// The `"asl-node"` plugin for `cfg`, using `lookup`.
pub fn asl_node_auth(cfg: &HostConfig, lookup: Arc<HostLookup>) -> AslNodeAuth<Arc<HostLookup>> {
    let mut c = AslNodeConfig::new(cfg.node.to_string());
    c.enforce_source_ip = cfg.asl_node.enforce_source_ip;
    c.allow_same_nat = cfg.asl_node.allow_same_nat;
    c.allow = cfg.asl_node.allow.clone();
    c.deny = cfg.asl_node.deny.clone();
    let own = Arc::new(OwnPublicIp::new());
    own.set(cfg.asl_node.public_ip);
    AslNodeAuth::new(c, lookup).with_own_public_ip(own)
}

/// Builds the Auth plugin(s) the config asks for (`"asl-node"` with the
/// static `[nodes]` table only; [`Host`] passes its own lookup).
pub fn build_auth(cfg: &HostConfig, seed: u64) -> io::Result<AuthChain> {
    let table = cfg
        .node_table()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    build_auth_with(cfg, seed, HostLookup::new_static(table))
}

/// Like [`build_auth`] with the node lookup used by `"asl-node"`.
pub fn build_auth_with(
    cfg: &HostConfig,
    seed: u64,
    lookup: Arc<HostLookup>,
) -> io::Result<AuthChain> {
    let mut chain: Vec<Box<dyn Auth + Send>> = Vec::new();
    // Plugins that recognise a specific username go first; the client list
    // (which challenges every username) and DenyAll are catch-alls.
    if cfg.auth.has(AuthMode::AslPublic) {
        chain.push(Box::new(AslPublicAuth::new(cfg.node.to_string())));
    }
    if cfg.auth.has(AuthMode::AslNode) {
        chain.push(Box::new(asl_node_auth(cfg, lookup)));
    }
    if cfg.auth.has(AuthMode::Iaxclient) {
        let clients = cfg
            .clients
            .iter()
            .map(|c| ClientEntry {
                username: c.username.clone(),
                secret: Secret::new(c.secret.as_bytes().to_vec()),
                role: match c.role {
                    RoleConfig::Transceive => LegRole::Transceive,
                    RoleConfig::Monitor => LegRole::MonitorOnly,
                },
                may_command: c.may_command,
            })
            .collect();
        let a = IaxClientAuth::new(clients, seed)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
        chain.push(Box::new(a));
    }
    if chain.is_empty() {
        chain.push(Box::new(DenyAll));
    }
    Ok(AuthChain(chain))
}

/// Runtime options not in the config file.
#[derive(Debug, Clone, Copy, Default)]
pub struct HostOptions {
    /// Add a test echo leg: a single client hears its own audio back 1 s
    /// after it stops talking.
    pub echo: bool,
    /// Log events to stderr.
    pub log: bool,
    /// Read control commands from stdin and answer on stdout.
    pub control: bool,
    /// The node's clock moves only on the control command `advance` (for
    /// tests; IAX2 peers see a node whose time stands still otherwise).
    pub sim_clock: bool,
}

struct Udp<'a> {
    socket: &'a UdpSocket,
    log: bool,
    pcap: Option<&'a mut pcap::PcapWriter>,
}

impl Transmit for Udp<'_> {
    fn send(&mut self, to: SocketAddr, datagram: &[u8]) {
        if let Some(p) = self.pcap.as_deref_mut() {
            if let Ok(me) = self.socket.local_addr() {
                let _ = p.record(me, to, datagram);
            }
        }
        if let Err(e) = self.socket.send_to(datagram, to) {
            if self.log {
                eprintln!("asterism-host: send to {to} failed: {e}");
            }
        }
    }
}

/// Frames recorded by the echo leg (60 s).
const ECHO_MAX_FRAMES: usize = 3_000;
/// Silence from the bridge after which the talker is considered unkeyed.
const ECHO_UNKEY_MS: u64 = 60;
/// Delay before playback.
const ECHO_DELAY_MS: u64 = 1_000;

#[derive(Debug)]
enum EchoState {
    Idle,
    Recording { last_ms: u64 },
    Playing { pos: usize },
}

/// Platform-side echo leg built on the core's local-leg hook.
#[derive(Debug)]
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

/// The part of a CALLING NAME that is safe to log: for `TOKEN/CALLSIGN`
/// only the callsign.
pub fn loggable_name(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or("")
}

/// One line describing an event. Never contains secrets or tokens.
pub fn describe(e: &Event) -> String {
    match e {
        Event::LegUp {
            leg,
            kind,
            role,
            peer,
            username,
            calling_number,
            calling_name,
        } => format!(
            "leg up {leg} from {peer} kind={kind:?} role={role:?} user={username:?} calling={calling_number:?} name={:?}",
            loggable_name(calling_name)
        ),
        Event::LegDown { leg, reason } => format!("leg down {leg}: {reason}"),
        Event::Dtmf { leg, digit } => format!("dtmf {leg} {digit}"),
        Event::Text { leg, text } => format!("text {leg} {text:?}"),
        Event::Keyed { leg, keyed } => {
            format!("{} {leg}", if *keyed { "keyed" } else { "unkeyed" })
        }
        Event::AuthExternal {
            from,
            username,
            calling_name,
            ..
        } => format!(
            "external auth check from {from} user={username:?} callsign={:?}",
            // Without a '/', all of it is the token.
            calling_name.split_once('/').map_or("", |(_, callsign)| callsign)
        ),
        Event::AuthRejected {
            from,
            username,
            reason,
        } => {
            let why = match reason {
                AuthFailure::Denied => "denied",
                AuthFailure::BadPassword => "bad password or unknown user",
                AuthFailure::Timeout => "timeout",
            };
            format!("auth rejected from {from} user={username:?}: {why}")
        }
        Event::CallRejected { from, reason } => {
            let why = match reason {
                CallRejectReason::LegLimit => "bridge full",
                CallRejectReason::Codec => "no common codec",
                CallRejectReason::Maintenance => "maintenance",
            };
            format!("call rejected from {from}: {why}")
        }
        Event::AuthPending {
            from,
            username,
            calling_number,
            ..
        } => format!("auth pending from {from} user={username:?} calling={calling_number:?}"),
        Event::LinkConnecting {
            leg,
            node,
            peer,
            role,
        } => format!("link {leg} to node {node} at {peer} role={role:?}: connecting"),
        Event::StartupLinkFailed {
            node,
            reason,
            retry_ms,
        } => format!(
            "startup link to node {node}: {reason}; trying again in {} s",
            retry_ms / 1000
        ),
        Event::DtmfCommand {
            leg,
            digits,
            result,
        } => match result {
            Ok(m) => format!("command {digits} from {leg}: {m}"),
            Err(e) => format!("command {digits} from {leg} refused: {e}"),
        },
        Event::Status { leg, text } => format!("status for {leg}: {text}"),
        other => format!("{other:?}"),
    }
}

fn reject() -> AuthDecision {
    AuthDecision::Reject {
        cause: CAUSE_NO_AUTHORITY,
        code: Q850_NOT_SUBSCRIBED,
    }
}

/// An inbound call waiting for an asynchronous node lookup.
#[derive(Debug, Clone)]
struct PendingNodeAuth {
    ticket: AuthTicket,
    from: SocketAddr,
    called_number: String,
    calling_number: String,
}

/// The pseudo-leg control commands run as.
const CONTROL_LEG: LegId = LegId(0);

/// A simulated radio and its port.
struct SimRadio {
    radio: asterism_radio::Radio,
    port: radio::SimPort,
}

/// Statpost on the host: the schedule, the counters and the sender.
struct StatpostRun {
    sched: asterism_plugin_statpost::Statpost,
    activity: asterism_plugin_statpost::Activity,
    sender: statpost::Sender,
    /// The last report was dropped because the node was not registered
    /// (logged once per run of them).
    unregistered: bool,
}

/// The running host: socket, clock and node.
pub struct Host {
    socket: UdpSocket,
    node: Node<AuthChain>,
    start: Instant,
    /// `Some(now_ms)` with `--sim-clock`.
    sim_now: Option<u64>,
    radio: Option<SimRadio>,
    talker: Option<radio::Talker>,
    next_tick_ms: u64,
    echo: Option<Echo>,
    validator: Option<ValidatorThread>,
    log: bool,
    cfg: HostConfig,
    lookup: Arc<HostLookup>,
    dns_done: Option<Receiver<String>>,
    node_auth: Option<AslNodeAuth<Arc<HostLookup>>>,
    pending_node_auth: Vec<PendingNodeAuth>,
    control: Option<Receiver<String>>,
    pcap: Option<pcap::PcapWriter>,
    quit: bool,
    registration: Option<registration::RegistrationThread>,
    statpost: Option<StatpostRun>,
    webui: Option<(webui::SharedSnapshot, SocketAddr)>,
    /// Link commands from the web UI, and the one being answered (its
    /// digits).
    web_links: Option<Receiver<webui::LinkRequest>>,
    web_answer: Option<(String, SyncSender<webui::LinkAnswer>)>,
    last_snapshot_ms: u64,
}

impl std::fmt::Debug for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Host")
            .field("local_addr", &self.socket.local_addr().ok())
            .finish_non_exhaustive()
    }
}

impl Host {
    /// Binds the socket and builds the node. `"asl-public"` uses
    /// [`CurlValidator`].
    pub fn new(cfg: &HostConfig, opts: HostOptions) -> io::Result<Host> {
        Self::with_validator(cfg, opts, Box::new(CurlValidator))
    }

    /// Like [`Host::new`] with a chosen [`Validator`] (used only when `auth`
    /// includes `"asl-public"`).
    pub fn with_validator(
        cfg: &HostConfig,
        opts: HostOptions,
        validator: Box<dyn Validator>,
    ) -> io::Result<Host> {
        let mut key = [0u8; 32];
        os_random(&mut key)?;
        let mut seed = [0u8; 16];
        os_random(&mut seed)?;
        let node_seed = u64::from_le_bytes(seed[..8].try_into().unwrap_or_default());
        let plugin_seed = u64::from_le_bytes(seed[8..].try_into().unwrap_or_default());
        let table = cfg
            .node_table()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let (lookup, dns_done) = match cfg.lookup {
            LookupMode::Static => (HostLookup::new_static(table), None),
            LookupMode::Dns => {
                let domain = cfg
                    .dns_domain
                    .as_deref()
                    .unwrap_or(asterism_plugin_lookup_asl_dns::DOMAIN);
                let (l, rx) = HostLookup::new_dns(table, domain)?;
                (l, Some(rx))
            }
        };
        let auth = build_auth_with(cfg, plugin_seed, lookup.clone())?;
        let node_auth = cfg
            .auth
            .has(AuthMode::AslNode)
            .then(|| asl_node_auth(cfg, lookup.clone()));
        if opts.log {
            for c in &cfg.clients {
                if c.secret.len() < MIN_SECRET_LEN {
                    eprintln!(
                        "asterism-host: warning: secret for user {:?} is shorter than {MIN_SECRET_LEN} characters",
                        c.username
                    );
                }
            }
        }
        let validator = if cfg.auth.has(AuthMode::AslPublic) {
            Some(ValidatorThread::spawn(validator)?)
        } else {
            None
        };
        let node_cfg = NodeConfig {
            node_number: cfg.node.to_string(),
            max_legs: cfg.max_legs,
            ..NodeConfig::default()
        };
        let mut node = Node::new(node_cfg, auth, TokenKey::new(key), node_seed);
        node.set_lookup(Box::new(lookup.clone()));
        announce::install(&mut node, &cfg.announce, opts.log);
        install_codecs(&mut node);
        if let Some(s) = cfg
            .startup()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?
        {
            node.set_startup_link(&s.node, s.role);
        }
        let sim_radio = match &cfg.radio {
            Some(r) => {
                let rc = r
                    .radio_config()
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
                let radio = asterism_radio::Radio::new(&mut node, &rc).map_err(|e| {
                    io::Error::new(io::ErrorKind::InvalidInput, format!("[radio] {e}"))
                })?;
                if opts.log {
                    eprintln!(
                        "asterism-host: simulated radio on {} (callsign {}, timeout {} ms, ID every {} ms, RF commands {})",
                        radio.leg(),
                        if rc.callsign.is_some() { "set" } else { "NOT set: transmitting is refused" },
                        rc.tx.tot_ms,
                        rc.tx.id_interval_ms,
                        if rc.rf_commands { "on" } else { "off" }
                    );
                }
                Some(SimRadio {
                    radio,
                    port: radio::SimPort::default(),
                })
            }
            None => None,
        };
        let echo = if opts.echo {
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
        let socket = UdpSocket::bind((cfg.bind.as_str(), cfg.port))?;
        if opts.log {
            eprintln!(
                "asterism-host: node {} listening on {} (auth {:?}, {} client(s), max_legs {}, lookup {:?} with {} static node(s){})",
                cfg.node,
                socket.local_addr()?,
                cfg.auth.modes(),
                cfg.clients.len(),
                cfg.max_legs,
                cfg.lookup,
                lookup.table().len(),
                if opts.echo { ", echo leg" } else { "" }
            );
        }
        let control = if opts.control {
            let (tx, rx) = mpsc::channel();
            std::thread::Builder::new()
                .name("control".into())
                .spawn(move || {
                    let stdin = io::stdin();
                    let mut line = String::new();
                    loop {
                        line.clear();
                        match stdin.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                if tx.send(line.trim().to_string()).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                })?;
            Some(rx)
        } else {
            None
        };
        let start = Instant::now();
        let registration = match &cfg.registration_mock {
            Some(r) => {
                let m = r
                    .check(cfg.node, socket.local_addr()?.port())
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
                if opts.log {
                    eprintln!(
                        "asterism-host: WARNING: registering node {} with a MOCK registration service at http://{}{} over plain HTTP ([registration_mock] insecure_plain_http = true); for tests only, never the real service",
                        cfg.node, m.endpoint.addr, m.endpoint.path
                    );
                }
                Some(registration::RegistrationThread::spawn(m, start, opts.log)?)
            }
            None => None,
        };
        let statpost = match &cfg.statpost {
            Some(s) => {
                let h = s
                    .check(cfg.node)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
                let ep = h.config.endpoint();
                let host_header = match ep.port {
                    Some(p) => format!("{}:{p}", ep.host),
                    None => ep.host.to_string(),
                };
                if opts.log {
                    eprintln!(
                        "asterism-host: statpost: node {} reports to a LOCAL receiver at {} every {} s while registered ([statpost]; tests only, never the real stats service){}",
                        cfg.node,
                        h.config.url(),
                        h.config.interval_secs(),
                        if registration.is_none() {
                            "; no [registration_mock], so nothing will be sent"
                        } else {
                            ""
                        }
                    );
                }
                let sender = statpost::Sender::spawn(h.addr, host_header, opts.log)?;
                Some(StatpostRun {
                    sched: asterism_plugin_statpost::Statpost::new(h.config, 0),
                    activity: asterism_plugin_statpost::Activity::new(),
                    sender,
                    unregistered: false,
                })
            }
            None => None,
        };
        let mut web_links = None;
        let webui = if cfg.webui.enable {
            let (links, rx) = mpsc::sync_channel(1);
            web_links = Some(rx);
            let shared: webui::SharedSnapshot =
                Arc::new(std::sync::Mutex::new(Some(node.snapshot())));
            let addr = webui::spawn(
                &cfg.webui,
                cfg.node,
                socket.local_addr()?.port(),
                shared.clone(),
                links,
                opts.log,
                webui::accounts_from(&cfg.clients),
            )?;
            if opts.log {
                eprintln!("asterism-host: web UI on http://{addr}/");
            }
            Some((shared, addr))
        } else {
            None
        };
        if opts.sim_clock && opts.log {
            eprintln!("asterism-host: simulated clock: time moves only on `advance` (tests only)");
        }
        Ok(Host {
            socket,
            node,
            start,
            sim_now: opts.sim_clock.then_some(0),
            radio: sim_radio,
            talker: None,
            next_tick_ms: 0,
            echo,
            validator,
            log: opts.log,
            cfg: cfg.clone(),
            lookup,
            dns_done,
            node_auth,
            pending_node_auth: Vec::new(),
            control,
            pcap: None,
            quit: false,
            registration,
            statpost,
            webui,
            web_links,
            web_answer: None,
            last_snapshot_ms: 0,
        })
    }

    /// A channel for control lines (the same commands as `--control` on
    /// stdin), for embedding and tests. Replaces any stdin reader.
    pub fn control_channel(&mut self) -> mpsc::Sender<String> {
        let (tx, rx) = mpsc::channel();
        self.control = Some(rx);
        tx
    }

    /// Records every datagram sent and received to a pcap file.
    pub fn set_pcap(&mut self, path: &Path) -> io::Result<()> {
        self.pcap = Some(pcap::PcapWriter::create(path)?);
        Ok(())
    }

    /// The node lookup.
    pub fn lookup(&self) -> &Arc<HostLookup> {
        &self.lookup
    }

    /// The node, mutably (to connect links from code).
    pub fn node_mut(&mut self) -> &mut Node<AuthChain> {
        &mut self.node
    }

    /// Milliseconds on the node's clock.
    pub fn now(&self) -> u64 {
        self.now_ms()
    }

    /// True once a `quit` control command was received.
    pub fn quit_requested(&self) -> bool {
        self.quit
    }

    /// Runs `f` with the node and a transmitter (for code that drives the
    /// node directly, e.g. `connect`).
    pub fn with_node<R>(
        &mut self,
        f: impl FnOnce(&mut Node<AuthChain>, u64, &mut dyn Transmit) -> R,
    ) -> R {
        let now = self.now_ms();
        let mut out = Udp {
            socket: &self.socket,
            log: self.log,
            pcap: self.pcap.as_mut(),
        };
        let r = f(&mut self.node, now, &mut out);
        self.drain_events();
        r
    }

    /// Where the web UI listens, when `[webui] enable` is set.
    pub fn webui_addr(&self) -> Option<SocketAddr> {
        self.webui.as_ref().map(|(_, a)| *a)
    }

    /// The bound address.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    /// The node (for status).
    pub fn node(&self) -> &Node<AuthChain> {
        &self.node
    }

    fn now_ms(&self) -> u64 {
        match self.sim_now {
            Some(t) => t,
            None => self.start.elapsed().as_millis() as u64,
        }
    }

    /// The radio's status (`None` without `[radio]`).
    pub fn radio_status(&self) -> Option<asterism_radio::RadioStatus> {
        self.radio.as_ref().map(|r| r.radio.status())
    }

    /// The simulated radio port (`None` without `[radio]`).
    pub fn radio_port(&mut self) -> Option<&mut radio::SimPort> {
        self.radio.as_mut().map(|r| &mut r.port)
    }

    /// Moves the simulated clock on by `ms`, ticking every 20 ms. False
    /// (nothing done) without `--sim-clock`.
    pub fn advance(&mut self, ms: u64) -> bool {
        let Some(mut t) = self.sim_now else {
            return false;
        };
        let end = t + ms;
        while t < end {
            t += 20;
            self.sim_now = Some(t);
            self.tick_at(t);
        }
        true
    }

    /// One 20 ms tick at `now`: the node, then the local legs (echo, test
    /// talker, radio), then helpers and events.
    fn tick_at(&mut self, now: u64) {
        if let Some(t) = self.talker.as_mut() {
            if let Some(f) = t.frame(now) {
                self.node.local_push(t.leg, f);
            }
        }
        let mut out = Udp {
            socket: &self.socket,
            log: self.log,
            pcap: self.pcap.as_mut(),
        };
        self.node.tick(now, &mut out);
        if let Some(echo) = &mut self.echo {
            echo.step(&mut self.node, now);
        }
        if let Some(t) = self.talker.as_ref() {
            // The test leg only talks; what it hears is dropped.
            while self.node.local_pull(t.leg).is_some() {}
        }
        if let Some(r) = self.radio.as_mut() {
            r.port.begin_tick(now);
            r.radio.tick(&mut self.node, &mut r.port, now, &mut out);
        }
        self.poll_validations();
        if let Some(rx) = &self.dns_done {
            if rx.try_iter().count() > 0 {
                self.retry_node_auth();
            }
        }
        self.drain_events();
        self.poll_statpost(now);
    }

    /// Sends the statpost reports due (while registered).
    fn poll_statpost(&mut self, now: u64) {
        let Some(sp) = self.statpost.as_mut() else {
            return;
        };
        let links = asterism_plugin_statpost::links(&self.node.snapshot());
        let counters = sp.activity.counters(now);
        let registered = self.registration.as_ref().is_some_and(|r| {
            r.status.lock().is_ok_and(|s| {
                matches!(
                    s.state,
                    asterism_plugin_reg_asl_http::RegState::Registered(_)
                )
            })
        });
        while let Some(p) = sp.sched.poll(now, statpost::unix_now(), &links, &counters) {
            if !registered {
                if !sp.unregistered && self.log {
                    eprintln!(
                        "asterism-host: statpost: report {} not sent: the node is not registered (reports wait for registration, as ASL3's do)",
                        p.seqno
                    );
                }
                sp.unregistered = true;
                continue;
            }
            sp.unregistered = false;
            let seqno = p.seqno;
            if !sp.sender.send(p) && self.log {
                eprintln!("asterism-host: statpost: report {seqno} dropped: the sender is behind");
            }
        }
    }

    fn drain_events(&mut self) {
        let now = self.now_ms();
        if let Some(r) = self.radio.as_mut() {
            while let Some(e) = r.radio.poll_event() {
                if let Some(sp) = self.statpost.as_mut() {
                    match &e {
                        asterism_radio::RadioEvent::RxOpen { .. } => sp.sched.rx_keyed(now, true),
                        asterism_radio::RadioEvent::RxClosed { .. } => {
                            sp.sched.rx_keyed(now, false)
                        }
                        asterism_radio::RadioEvent::Tx(asterism_radio::TxEvent::TimedOut {
                            ..
                        }) => sp.activity.timeout(),
                        _ => {}
                    }
                }
                let line = radio::describe(&e);
                if self.log {
                    eprintln!("asterism-host: {line}");
                }
                if self.control.is_some() {
                    println!("event {line}");
                }
            }
        }
        while let Some(e) = self.node.poll_event() {
            if self.log {
                eprintln!("asterism-host: {}", describe(&e));
            }
            if let Some(sp) = self.statpost.as_mut() {
                sp.activity.on_event(now, &e);
            }
            if let Event::DtmfCommand {
                leg: CONTROL_LEG,
                digits,
                result,
            } = &e
            {
                if self.web_answer.as_ref().is_some_and(|(d, _)| d == digits) {
                    if let Some((_, answer)) = self.web_answer.take() {
                        let _ = answer.try_send(result.clone());
                    }
                }
            }
            if self.control.is_some() {
                match &e {
                    Event::DtmfCommand {
                        leg,
                        digits,
                        result,
                    } if *leg == CONTROL_LEG => match result {
                        Ok(m) => println!("ok {digits} {m}"),
                        Err(m) => println!("error {digits} {m}"),
                    },
                    _ => println!("event {}", describe(&e)),
                }
            }
            match e {
                Event::AuthExternal {
                    ticket,
                    username,
                    calling_name,
                    ..
                } => self.start_external_check(ticket, &username, &calling_name),
                Event::AuthPending {
                    ticket,
                    from,
                    username,
                    called_number,
                    calling_number,
                    ..
                } => {
                    if self.node_auth.is_some()
                        && username == asterism_plugin_auth_asl_node::USERNAME
                    {
                        self.pending_node_auth.push(PendingNodeAuth {
                            ticket,
                            from,
                            called_number,
                            calling_number,
                        });
                    } else {
                        let now = self.now_ms();
                        let mut out = Udp {
                            socket: &self.socket,
                            log: self.log,
                            pcap: self.pcap.as_mut(),
                        };
                        self.node.resolve_auth(now, ticket, reject(), &mut out);
                    }
                }
                Event::LegUp {
                    leg,
                    kind: LegKind::Client,
                    username,
                    ..
                } => {
                    if let Some(c) = self.cfg.client(&username) {
                        if !c.may_command {
                            self.node.set_may_command(leg, false);
                        }
                    }
                }
                _ => {}
            }
        }
        if !self.pending_node_auth.is_empty() {
            self.retry_node_auth();
        }
    }

    /// Finishes inbound node links whose lookup was pending.
    fn retry_node_auth(&mut self) {
        let Some(auth) = &self.node_auth else {
            return;
        };
        let mut done = Vec::new();
        self.pending_node_auth.retain(|p| {
            let call = InboundCall {
                from: p.from,
                username: asterism_plugin_auth_asl_node::USERNAME,
                called_number: &p.called_number,
                calling_number: &p.calling_number,
                calling_name: "",
            };
            match auth.check(&call) {
                Ok(Verdict::Pending) => true,
                Ok(Verdict::Accept(_)) => {
                    done.push((
                        p.ticket,
                        AuthDecision::Accept {
                            role: LegRole::Transceive,
                            kind: LegKind::Node,
                        },
                    ));
                    false
                }
                Err(r) => {
                    done.push((p.ticket, r.decision()));
                    false
                }
            }
        });
        // Give up on tickets the node already timed out (bounded list).
        if self.pending_node_auth.len() > 64 {
            self.pending_node_auth
                .drain(..self.pending_node_auth.len() - 64);
        }
        if done.is_empty() {
            return;
        }
        let now = self.now_ms();
        let mut out = Udp {
            socket: &self.socket,
            log: self.log,
            pcap: self.pcap.as_mut(),
        };
        for (t, d) in done {
            self.node.resolve_auth(now, t, d, &mut out);
        }
        self.drain_events();
    }

    /// Runs the web UI's link command, if one waits.
    fn poll_web_links(&mut self) {
        let Some((cmd, answer)) = self.web_links.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return;
        };
        self.web_answer = Some((cmd.digits(), answer));
        self.with_node(|n, now, out| n.run_command(now, CONTROL_LEG, cmd, out));
    }

    fn poll_control(&mut self) {
        let Some(rx) = &self.control else {
            return;
        };
        let lines: Vec<String> = rx.try_iter().collect();
        for line in lines {
            match control::parse(&line) {
                Ok(None) => {}
                Ok(Some(control::ControlCommand::Status)) => {
                    let mut s = control::status_json(&self.node.snapshot());
                    if let Some(r) = &self.registration {
                        s.pop();
                        s.push_str(",\"registration\":");
                        s.push_str(&r.status_json());
                        s.push('}');
                    }
                    if let Some(r) = &self.radio {
                        s.pop();
                        s.push_str(",\"radio\":");
                        s.push_str(&radio::status_json(
                            &r.radio.status(),
                            &r.port,
                            self.now_ms(),
                        ));
                        s.push('}');
                    }
                    println!("status {s}");
                }
                Ok(Some(control::ControlCommand::Quit)) => {
                    println!("ok quit");
                    self.quit = true;
                }
                Ok(Some(control::ControlCommand::Advance(ms))) => {
                    if self.advance(ms) {
                        println!("ok advance {}", self.now_ms());
                    } else {
                        println!("error advance: the host was not started with --sim-clock");
                    }
                }
                Ok(Some(control::ControlCommand::Talk(ms))) => self.talk(ms),
                Ok(Some(control::ControlCommand::Radio(c))) => self.radio_command(c),
                Ok(Some(control::ControlCommand::Run(cmd))) => {
                    self.with_node(|n, now, out| n.run_command(now, CONTROL_LEG, cmd, out));
                }
                Err(e) => println!("error {line:?}: {e}"),
            }
        }
        let _ = io::stdout().flush();
    }

    fn talk(&mut self, ms: u64) {
        let now = self.now_ms();
        if self.talker.is_none() {
            match self.node.add_local_leg() {
                Some(leg) => self.talker = Some(radio::Talker::new(leg)),
                None => {
                    println!("error talk: no room on the bridge");
                    return;
                }
            }
        }
        if let Some(t) = self.talker.as_mut() {
            t.talk(now, ms);
            println!("ok talk {}", t.leg);
        }
    }

    fn radio_command(&mut self, c: control::RadioCommand) {
        use control::RadioCommand;
        let now = self.now_ms();
        let Some(r) = self.radio.as_mut() else {
            println!("error radio: no [radio] section in the configuration");
            return;
        };
        match c {
            RadioCommand::Status => {
                println!(
                    "radio {}",
                    radio::status_json(&r.radio.status(), &r.port, now)
                );
            }
            RadioCommand::RxFile(p) => match r.port.queue_rx_file(&p) {
                Ok(n) => println!("ok rx-file {n}"),
                Err(e) => println!("error rx-file: {e}"),
            },
            RadioCommand::RxTone { freqs, ms, dbfs } => {
                match r.port.queue_rx_tone(&freqs, ms, dbfs) {
                    Ok(n) => println!("ok rx-tone {n}"),
                    Err(e) => println!("error rx-tone: {e}"),
                }
            }
            RadioCommand::DumpTx(p) => match r.port.dump_tx(&p) {
                Ok(n) => println!("ok dump-tx {n}"),
                Err(e) => println!("error dump-tx: {e}"),
            },
            RadioCommand::ClearTx => {
                r.port.clear_tx();
                println!("ok clear-tx");
            }
        }
    }

    fn start_external_check(&mut self, ticket: AuthTicket, username: &str, calling_name: &str) {
        let parts = asl_public::split_calling_name(calling_name);
        let queued = match (&self.validator, parts) {
            (Some(v), Some((token, callsign))) if username == asl_public::USERNAME => {
                let req = ValidationRequest {
                    ticket,
                    token: token.into(),
                    callsign: callsign.into(),
                };
                match v.requests.try_send(req) {
                    Ok(()) => true,
                    Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => false,
                }
            }
            _ => false,
        };
        if !queued {
            let now = self.now_ms();
            let mut out = Udp {
                socket: &self.socket,
                log: self.log,
                pcap: self.pcap.as_mut(),
            };
            self.node.resolve_auth(now, ticket, reject(), &mut out);
        }
    }

    fn poll_validations(&mut self) {
        let Some(v) = &self.validator else {
            return;
        };
        let results: Vec<ValidationResult> = v.results.try_iter().collect();
        for r in results {
            let decision = match &r.outcome {
                Ok(body) => match asl_public::check_validate_response(body, &r.callsign) {
                    Ok(cs) => {
                        if self.log {
                            eprintln!("asterism-host: callsign {:?} validated", cs.0);
                        }
                        self.node.identify_caller(r.ticket, &cs.0);
                        AuthDecision::Accept {
                            role: LegRole::Transceive,
                            kind: LegKind::Client,
                        }
                    }
                    Err(reason) => {
                        if self.log {
                            eprintln!("asterism-host: web login refused: {reason}");
                        }
                        reject()
                    }
                },
                Err(e) => {
                    if self.log {
                        eprintln!("asterism-host: token validation failed: {e}");
                    }
                    reject()
                }
            };
            let now = self.now_ms();
            let mut out = Udp {
                socket: &self.socket,
                log: self.log,
                pcap: self.pcap.as_mut(),
            };
            self.node.resolve_auth(now, r.ticket, decision, &mut out);
        }
    }

    /// Runs one loop iteration: waits for a datagram until the next tick is
    /// due, handles it, and ticks if due.
    pub fn step(&mut self, buf: &mut [u8]) -> io::Result<()> {
        let now = self.now_ms();
        if self.sim_now.is_some() {
            // Ticks come from `advance`; keep answering control lines.
            self.poll_control();
            self.poll_web_links();
        } else if now >= self.next_tick_ms {
            self.tick_at(now);
            self.next_tick_ms += 20;
            if self.next_tick_ms <= now {
                self.next_tick_ms = now + 20;
            }
            self.poll_control();
            self.poll_web_links();
            if let Some((shared, _)) = &self.webui {
                if now.saturating_sub(self.last_snapshot_ms) >= 1000 {
                    self.last_snapshot_ms = now;
                    if let Ok(mut s) = shared.try_lock() {
                        *s = Some(self.node.snapshot());
                    }
                }
            }
        }
        let wait = if self.sim_now.is_some() {
            20
        } else {
            self.next_tick_ms.saturating_sub(self.now_ms()).max(1)
        };
        self.socket
            .set_read_timeout(Some(Duration::from_millis(wait)))?;
        match self.socket.recv_from(buf) {
            Ok((n, from)) => {
                if let Some(p) = self.pcap.as_mut() {
                    if let Ok(me) = self.socket.local_addr() {
                        let _ = p.record(from, me, &buf[..n]);
                    }
                }
                let now = self.now_ms();
                let mut out = Udp {
                    socket: &self.socket,
                    log: self.log,
                    pcap: self.pcap.as_mut(),
                };
                self.node.handle_datagram(now, from, &buf[..n], &mut out);
                self.drain_events();
                Ok(())
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                Ok(())
            }
            // ICMP port unreachable surfaces as ConnectionReset on some OSes.
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Runs until `stop` is set.
    pub fn run(&mut self, stop: &AtomicBool) -> io::Result<()> {
        let mut buf = vec![0u8; 65_536];
        let mut last_flush = 0u64;
        while !stop.load(Ordering::Relaxed) && !self.quit {
            if let Err(e) = self.step(&mut buf) {
                if self.log {
                    eprintln!("asterism-host: receive error: {e}");
                }
            }
            // Wall time: the simulated clock may stand still.
            let now = self.start.elapsed().as_millis() as u64;
            if now.saturating_sub(last_flush) >= 500 {
                last_flush = now;
                if let Some(p) = self.pcap.as_mut() {
                    let _ = p.flush();
                }
            }
        }
        if let Some(p) = self.pcap.as_mut() {
            let _ = p.flush();
        }
        Ok(())
    }
}

/// Installs the codec plugins built in (cargo features): offered after
/// μ-law, used only with peers that cannot do μ-law. ADPCM comes before
/// GSM: better audio for less CPU, where a peer offers both.
fn install_codecs<A: asterism_core::Auth>(node: &mut Node<A>) {
    #[cfg(feature = "codec-adpcm")]
    node.add_codec(Box::new(asterism_plugin_codec_adpcm::Adpcm));
    #[cfg(feature = "codec-gsm")]
    node.add_codec(Box::new(asterism_plugin_codec_gsm::Gsm));
    #[cfg(not(any(feature = "codec-adpcm", feature = "codec-gsm")))]
    let _ = node;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_config_parses() {
        let text = include_str!("../example.toml");
        let cfg = HostConfig::from_toml(text).unwrap();
        assert_eq!(cfg.node, 123456);
        assert_eq!(cfg.port, 4570);
        assert_eq!(cfg.bind, "127.0.0.1");
        assert_eq!(cfg.auth, AuthSetting::One(AuthMode::Iaxclient));
        assert_eq!(cfg.clients[0].username, "example-client");
        // Debug never shows the secret.
        assert!(!format!("{cfg:?}").contains(&cfg.clients[0].secret));
    }

    #[test]
    fn defaults_and_errors() {
        let cfg = HostConfig::from_toml("node = 123456").unwrap();
        assert_eq!(
            (cfg.bind.as_str(), cfg.port, cfg.max_legs, cfg.auth.modes()),
            ("127.0.0.1", 4570, 8, vec![AuthMode::None])
        );
        let cfg =
            HostConfig::from_toml("node = 1\nauth = [\"asl-public\", \"iaxclient\"]").unwrap();
        assert!(cfg.auth.has(AuthMode::AslPublic) && cfg.auth.has(AuthMode::Iaxclient));
        assert!(HostConfig::from_toml("node = 1\nmax_legs = 9").is_err());
        assert!(HostConfig::from_toml("node = 1\nbogus = 1").is_err());
        assert!(
            HostConfig::from_toml("node = 1\n[[client]]\nusername = \"a\"\nsecret = \"b\"")
                .is_err()
        );
        assert!(HostConfig::from_toml("node = 1\nauth = \"open\"").is_err());
        assert!(HostConfig::from_toml("node = 1\nauth = [\"none\", \"iaxclient\"]").is_err());
        assert!(HostConfig::from_toml("node = 1\nauth = []").is_err());
    }

    #[test]
    fn node_link_settings() {
        let cfg = HostConfig::from_toml(
            "node = 1997\nauth = [\"asl-node\", \"iaxclient\"]\nlookup = \"dns\"\n\
             [nodes]\n1998 = \"127.0.0.1:4569\"\n1999 = \"127.0.0.1\"\n\
             [asl_node]\nenforce_source_ip = false\ndeny = [\"1995\"]\n\
             [[client]]\nusername = \"a\"\nsecret = \"b\"\nmay_command = false\n",
        )
        .unwrap();
        assert_eq!(cfg.lookup, LookupMode::Dns);
        assert!(cfg.auth.has(AuthMode::AslNode));
        let t = cfg.node_table().unwrap();
        let got: Vec<(String, SocketAddr)> = t.iter().map(|(n, a)| (n.to_string(), a)).collect();
        assert_eq!(
            got,
            vec![
                ("1998".to_string(), "127.0.0.1:4569".parse().unwrap()),
                ("1999".to_string(), "127.0.0.1:4569".parse().unwrap())
            ]
        );
        assert!(!cfg.asl_node.enforce_source_ip);
        assert!(cfg.asl_node.allow_same_nat);
        assert_eq!(cfg.asl_node.public_ip, None);
        assert!(!cfg.client("a").unwrap().may_command);
        let cfg = HostConfig::from_toml(
            "node = 1997\nauth = \"asl-node\"\n[asl_node]\nallow_same_nat = false\npublic_ip = \"203.0.113.5\"\n",
        )
        .unwrap();
        assert!(!cfg.asl_node.allow_same_nat);
        assert_eq!(cfg.asl_node.public_ip, Some("203.0.113.5".parse().unwrap()));
        assert!(HostConfig::from_toml("node = 1\n[asl_node]\npublic_ip = \"not-an-ip\"").is_err());
        // Defaults.
        let cfg = HostConfig::from_toml(
            "node = 1\n[[client]]\nusername = \"a\"\nsecret = \"b\"\nauth = \"iaxclient\"",
        )
        .err();
        assert!(cfg.is_some(), "auth after a table belongs to the table");
        let cfg = HostConfig::from_toml(
            "node = 1\nauth = \"iaxclient\"\n[[client]]\nusername = \"a\"\nsecret = \"b\"",
        )
        .unwrap();
        assert!(cfg.clients[0].may_command);
        assert_eq!(cfg.lookup, LookupMode::Static);
        assert!(cfg.asl_node.enforce_source_ip);
        // Errors.
        assert!(HostConfig::from_toml("node = 1\n[nodes]\nabc = \"127.0.0.1\"").is_err());
        assert!(HostConfig::from_toml("node = 1\n[nodes]\n1998 = \"not an address:\"").is_err());
        assert!(HostConfig::from_toml("node = 1\n[asl_node]\ndeny = [\"x\"]").is_err());
        assert!(HostConfig::from_toml("node = 1\nlookup = \"carrier-pigeon\"").is_err());
    }

    #[test]
    fn registration_mock_settings() {
        let base = "node = 123456\n[registration_mock]\nurl = \"http://127.0.0.1:8080/\"\npassword = \"not-a-real-node-password\"\n";
        let e = HostConfig::from_toml(base).unwrap_err();
        assert!(e.contains("insecure_plain_http = true"), "{e}");
        let cfg = HostConfig::from_toml(&format!("{base}insecure_plain_http = true\n")).unwrap();
        assert!(cfg.registration_mock.is_some());
        assert!(!format!("{cfg:?}").contains("not-a-real-node-password"));
        assert!(HostConfig::from_toml("node = 123456")
            .unwrap()
            .registration_mock
            .is_none());
        let real = "node = 123456\n[registration_mock]\nurl = \"https://register.allstarlink.org/\"\npassword = \"x\"\ninsecure_plain_http = true\n";
        assert!(HostConfig::from_toml(real).is_err());
    }

    #[test]
    fn simulated_radio_on_a_simulated_clock() {
        assert!(HostConfig::from_toml("node = 1\n[radio]\ncallsign = \"N0 CALL\"").is_err());
        assert!(HostConfig::from_toml("node = 1\n[radio]\nid_interval_ms = 900000").is_err());
        let cfg = HostConfig::from_toml(
            "node = 1997\nport = 0\n[announce]\nenabled = false\n[radio]\ncallsign = \"N0CALL\"",
        )
        .unwrap();
        let opts = HostOptions {
            sim_clock: true,
            ..HostOptions::default()
        };
        let mut host = Host::new(&cfg, opts).unwrap();
        assert_eq!(host.now(), 0);
        assert!(host.advance(1_000));
        assert_eq!(host.now(), 1_000);
        let st = host.radio_status().unwrap();
        assert!(st.can_transmit && !st.ptt);
        // PTT off at the first tick, and nothing else.
        assert_eq!(host.radio_port().unwrap().edges, [(20, false)]);
        // Receive audio: a DTMF digit is decoded on the radio's leg.
        let port = host.radio_port().unwrap();
        port.queue_rx_tone(&[697, 1209], 100, -10).unwrap();
        assert!(host.advance(1_000));
        assert_eq!(host.radio_port().unwrap().rx_queued(), 0);
        // Without --sim-clock, advance does nothing.
        let cfg = HostConfig::from_toml("node = 1997\nport = 0").unwrap();
        let mut host = Host::new(&cfg, HostOptions::default()).unwrap();
        assert!(!host.advance(20));
        assert!(host.radio_status().is_none());
    }

    #[test]
    fn names_are_logged_without_tokens() {
        assert_eq!(loggable_name("secrettoken/N0CALL"), "N0CALL");
        assert_eq!(loggable_name("N0CALL"), "N0CALL");
        let e = Event::AuthExternal {
            ticket: AuthTicket(1),
            from: "192.0.2.1:4569".parse().unwrap(),
            username: "allstar-public".into(),
            called_number: "s".into(),
            calling_number: "123456".into(),
            calling_name: "secrettoken/N0CALL".into(),
        };
        assert!(!describe(&e).contains("secrettoken"));
        let Event::AuthExternal {
            ticket,
            from,
            username,
            called_number,
            calling_number,
            ..
        } = e
        else {
            unreachable!()
        };
        let e = Event::AuthExternal {
            ticket,
            from,
            username,
            called_number,
            calling_number,
            calling_name: "secrettoken".into(),
        };
        assert!(!describe(&e).contains("secrettoken"));
    }
}
