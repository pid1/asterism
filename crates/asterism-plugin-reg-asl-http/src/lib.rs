//! # asterism-plugin-reg-asl-http
//!
//! AllStarLink HTTPS node registration, without the I/O: builds the request
//! body, reads the server's reply, and decides when to try next. The platform
//! does the HTTPS POST (with certificate validation) and the clock.
//!
//! ## The contract
//!
//! `POST https://register.allstarlink.org/` with `Content-Type:
//! application/json` and the body
//!
//! ```json
//! {"port": 4569, "data": {"nodes": {"123456": {"node": "123456", "passwd": "...", "remote": 0}}}}
//! ```
//!
//! where `port` is the node's IAX2 UDP port. The reply is JSON carrying the
//! address and port the server saw (`ipaddr`, `port`) and `refresh`, the
//! seconds until the next registration. ASL's public documentation does not
//! pin the reply's layout, so [`parse_response`] looks for those members
//! anywhere in the document, accepts numbers written as strings, and treats a
//! reply without `ipaddr` (or with an explicit `false` success flag) as a
//! failure. [`response_shape`] describes a reply's layout (member names and
//! value types, never values) for a first-contact log line.
//!
//! ## Scheduling
//!
//! [`Scheduler`] registers at once, then every `refresh` seconds (default
//! [`DEFAULT_REFRESH_SECS`], clamped to [`MIN_REFRESH_SECS`] ..=
//! [`MAX_REFRESH_SECS`]). After a failure it retries after
//! [`BACKOFF_INITIAL_MS`], doubling to [`BACKOFF_MAX_MS`]; a success resets
//! the backoff. [`Scheduler::with_backoff`] shortens those two for tests
//! (the host's conformance mock); firmware uses [`Scheduler::new`].
//!
//! There is deliberately no way to pass another URL to this crate: the
//! endpoint is [`REGISTER_URL`], and firmware posts only there (checked by
//! `tests/firmware_endpoint.rs`).
//!
//! The node password is a [`NodePassword`], whose `Debug` never shows it and
//! which has no `Display`. The body built from it is a secret too: never log
//! it.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

pub mod json;

use alloc::string::String;
use core::fmt;
use core::net::IpAddr;

/// Where registrations go.
pub const REGISTER_URL: &str = "https://register.allstarlink.org/";
/// The request's content type.
pub const CONTENT_TYPE: &str = "application/json";
/// Seconds between registrations when the reply carries no `refresh`.
pub const DEFAULT_REFRESH_SECS: u32 = 60;
/// Shortest interval honoured from `refresh`.
pub const MIN_REFRESH_SECS: u32 = 15;
/// Longest interval honoured from `refresh`. ASL3's shipped
/// `rpt_http_registrations.conf` registers every 180 s; never go longer.
pub const MAX_REFRESH_SECS: u32 = 180;
/// First retry delay after a failure.
pub const BACKOFF_INITIAL_MS: u64 = 5_000;
/// Longest retry delay.
pub const BACKOFF_MAX_MS: u64 = 300_000;
/// Longest node number accepted, in digits.
pub const MAX_NODE_DIGITS: usize = 10;

/// A node password. Its `Debug` output never shows the value, and it has no
/// `Display`.
#[derive(Clone, PartialEq, Eq)]
pub struct NodePassword(String);

impl NodePassword {
    /// Wraps a password.
    pub fn new(p: impl Into<String>) -> Self {
        NodePassword(p.into())
    }

    /// The password, for building the request.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for NodePassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NodePassword(..)")
    }
}

/// Why a [`Registration`] could not be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    /// The node number is empty, too long or not all digits.
    NodeNumber,
    /// The password is empty.
    EmptyPassword,
    /// The IAX2 port is 0.
    Port,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ConfigError::NodeNumber => "node number must be 1 to 10 digits",
            ConfigError::EmptyPassword => "node password is empty",
            ConfigError::Port => "IAX2 port must not be 0",
        })
    }
}

/// One node's registration settings.
#[derive(Clone, PartialEq, Eq)]
pub struct Registration {
    node: String,
    password: NodePassword,
    port: u16,
}

impl fmt::Debug for Registration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Registration")
            .field("node", &self.node)
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl Registration {
    /// Checks and stores the settings.
    pub fn new(
        node: impl Into<String>,
        password: NodePassword,
        port: u16,
    ) -> Result<Self, ConfigError> {
        let node = node.into();
        if node.is_empty()
            || node.len() > MAX_NODE_DIGITS
            || !node.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(ConfigError::NodeNumber);
        }
        if password.0.is_empty() {
            return Err(ConfigError::EmptyPassword);
        }
        if port == 0 {
            return Err(ConfigError::Port);
        }
        Ok(Registration {
            node,
            password,
            port,
        })
    }

    /// The node number.
    pub fn node(&self) -> &str {
        &self.node
    }

    /// The IAX2 port announced.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The JSON request body. Contains the password: never log it.
    pub fn body(&self) -> String {
        let mut s = String::with_capacity(96 + self.password.0.len());
        s.push_str("{\"port\":");
        push_u64(&mut s, u64::from(self.port));
        s.push_str(",\"data\":{\"nodes\":{");
        json::write_string(&mut s, &self.node);
        s.push_str(":{\"node\":");
        json::write_string(&mut s, &self.node);
        s.push_str(",\"passwd\":");
        json::write_string(&mut s, self.password.expose());
        s.push_str(",\"remote\":0}}}}");
        s
    }
}

fn push_u64(s: &mut String, mut v: u64) {
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    for &b in &buf[i..] {
        s.push(char::from(b));
    }
}

/// What the server reported for a successful registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Perceived {
    /// The address the server saw the request come from.
    pub ip: IpAddr,
    /// The port the server will tell peers, if it said.
    pub port: Option<u16>,
    /// `refresh` from the reply, if any (seconds, as sent).
    pub refresh_secs: Option<u32>,
}

impl Perceived {
    /// Seconds until the next registration: `refresh` clamped to
    /// [`MIN_REFRESH_SECS`]..=[`MAX_REFRESH_SECS`], or
    /// [`DEFAULT_REFRESH_SECS`].
    pub fn interval_secs(&self) -> u32 {
        match self.refresh_secs {
            Some(r) if r > 0 => r.clamp(MIN_REFRESH_SECS, MAX_REFRESH_SECS),
            _ => DEFAULT_REFRESH_SECS,
        }
    }
}

/// Why a reply does not show a registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseError {
    /// The HTTP status was not 2xx.
    HttpStatus(u16),
    /// The body is not JSON.
    NotJson,
    /// JSON without an `ipaddr` member (or one that is not an address).
    NoAddress,
    /// The reply said no (a `success`, `ok` or `registered` member that is
    /// `false`).
    Refused,
}

impl fmt::Display for ResponseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResponseError::HttpStatus(s) => write!(f, "HTTP status {s}"),
            ResponseError::NotJson => f.write_str("reply is not JSON"),
            ResponseError::NoAddress => f.write_str("reply has no ipaddr"),
            ResponseError::Refused => f.write_str("server refused the registration"),
        }
    }
}

/// Member names read as an explicit success flag.
const FLAG_KEYS: [&str; 3] = ["success", "ok", "registered"];
/// Member names read as the perceived address.
const ADDR_KEYS: [&str; 2] = ["ipaddr", "ip"];

/// Reads a registration reply. See the crate docs for the tolerance rules.
pub fn parse_response(status: u16, body: &[u8]) -> Result<Perceived, ResponseError> {
    if !(200..300).contains(&status) {
        return Err(ResponseError::HttpStatus(status));
    }
    let v = json::parse(body).map_err(|_| ResponseError::NotJson)?;
    for k in FLAG_KEYS {
        if let Some(json::Value::Bool(false)) = v.find(k) {
            return Err(ResponseError::Refused);
        }
    }
    let ip = ADDR_KEYS
        .iter()
        .find_map(|k| match v.find(k) {
            Some(json::Value::Str(s)) => s.trim().parse::<IpAddr>().ok(),
            _ => None,
        })
        .ok_or(ResponseError::NoAddress)?;
    let port = v
        .find("port")
        .and_then(json::Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .filter(|&p| p != 0);
    let refresh_secs = v
        .find("refresh")
        .and_then(json::Value::as_u64)
        .map(|r| u32::try_from(r).unwrap_or(u32::MAX));
    Ok(Perceived {
        ip,
        port,
        refresh_secs,
    })
}

/// The layout of a reply (member names and value types, never values), or
/// `not JSON (<n> bytes)`. Safe to log.
pub fn response_shape(body: &[u8]) -> String {
    match json::parse(body) {
        Ok(v) => {
            let mut s = String::new();
            json::shape(&v, &mut s);
            s
        }
        Err(_) => {
            let mut s = String::from("not JSON (");
            push_u64(&mut s, body.len() as u64);
            s.push_str(" bytes)");
            s
        }
    }
}

/// Why an attempt failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailReason {
    /// No reply: DNS, TCP, TLS or timeout. The text is the platform's and
    /// must hold no secrets.
    Transport(String),
    /// A reply that is not a registration.
    Response(ResponseError),
}

impl fmt::Display for FailReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FailReason::Transport(t) => write!(f, "transport: {t}"),
            FailReason::Response(r) => write!(f, "{r}"),
        }
    }
}

/// Registration state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegState {
    /// Not tried yet.
    Unregistered,
    /// The last attempt succeeded.
    Registered(Perceived),
    /// The last attempt failed.
    Failed(FailReason),
}

/// When to register next. Sans-IO: the platform passes `now_ms` from a
/// monotonic clock.
#[derive(Debug, Clone)]
pub struct Scheduler {
    state: RegState,
    next_ms: u64,
    backoff_ms: u64,
    backoff_initial_ms: u64,
    backoff_max_ms: u64,
    attempts: u32,
    consecutive_failures: u32,
}

impl Default for Scheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl Scheduler {
    /// A scheduler whose first attempt is due at once.
    pub fn new() -> Self {
        Self::with_backoff(BACKOFF_INITIAL_MS, BACKOFF_MAX_MS)
    }

    /// Like [`Scheduler::new`] with other retry delays: the first retry
    /// after `initial_ms` (at least 1), doubling to `max_ms` (at least
    /// `initial_ms`). For tests; firmware uses the defaults.
    pub fn with_backoff(initial_ms: u64, max_ms: u64) -> Self {
        let initial = initial_ms.max(1);
        Scheduler {
            state: RegState::Unregistered,
            next_ms: 0,
            backoff_ms: initial,
            backoff_initial_ms: initial,
            backoff_max_ms: max_ms.max(initial),
            attempts: 0,
            consecutive_failures: 0,
        }
    }

    /// The delay the next failure will schedule.
    pub fn backoff_ms(&self) -> u64 {
        self.backoff_ms
    }

    /// The current state.
    pub fn state(&self) -> &RegState {
        &self.state
    }

    /// When the next attempt is due.
    pub fn next_attempt_ms(&self) -> u64 {
        self.next_ms
    }

    /// Whether an attempt is due.
    pub fn is_due(&self, now_ms: u64) -> bool {
        now_ms >= self.next_ms
    }

    /// Attempts recorded so far.
    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    /// Failures since the last success.
    pub fn consecutive_failures(&self) -> u32 {
        self.consecutive_failures
    }

    /// The network is back (Wi-Fi reconnected, or a new address): the next
    /// attempt is due now and the retry delay starts over, so an outage
    /// does not leave the node waiting out a long backoff afterwards.
    pub fn network_back(&mut self, now_ms: u64) {
        self.next_ms = now_ms;
        self.backoff_ms = self.backoff_initial_ms;
    }

    /// Records an attempt's outcome and schedules the next one. Returns true
    /// if the state differs from before (worth a log line).
    pub fn record(&mut self, now_ms: u64, outcome: Result<Perceived, FailReason>) -> bool {
        self.attempts = self.attempts.saturating_add(1);
        let new = match outcome {
            Ok(p) => {
                self.consecutive_failures = 0;
                self.backoff_ms = self.backoff_initial_ms;
                self.next_ms = now_ms.saturating_add(u64::from(p.interval_secs()) * 1000);
                RegState::Registered(p)
            }
            Err(r) => {
                self.consecutive_failures = self.consecutive_failures.saturating_add(1);
                self.next_ms = now_ms.saturating_add(self.backoff_ms);
                self.backoff_ms = self.backoff_ms.saturating_mul(2).min(self.backoff_max_ms);
                RegState::Failed(r)
            }
        };
        let changed = new != self.state;
        self.state = new;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    fn reg() -> Registration {
        Registration::new("123456", NodePassword::new("not-a-real-pass"), 4570).unwrap()
    }

    #[test]
    fn body_matches_the_contract() {
        assert_eq!(
            reg().body(),
            r#"{"port":4570,"data":{"nodes":{"123456":{"node":"123456","passwd":"not-a-real-pass","remote":0}}}}"#
        );
        // The body is valid JSON with the documented layout.
        let v = json::parse(reg().body().as_bytes()).unwrap();
        let node = v.find("123456").unwrap();
        assert_eq!(node.find("node"), Some(&json::Value::Str("123456".into())));
        assert_eq!(node.find("remote").and_then(json::Value::as_u64), Some(0));
    }

    #[test]
    fn body_escapes_the_password() {
        let r = Registration::new("1", NodePassword::new("a\"b\\c"), 4569).unwrap();
        let v = json::parse(r.body().as_bytes()).unwrap();
        assert_eq!(v.find("passwd"), Some(&json::Value::Str("a\"b\\c".into())));
    }

    #[test]
    fn config_checks() {
        let p = || NodePassword::new("x");
        assert_eq!(Registration::new("", p(), 1), Err(ConfigError::NodeNumber));
        assert_eq!(
            Registration::new("12a", p(), 1),
            Err(ConfigError::NodeNumber)
        );
        assert_eq!(
            Registration::new("12345678901", p(), 1),
            Err(ConfigError::NodeNumber)
        );
        assert_eq!(
            Registration::new("1", NodePassword::new(""), 1),
            Err(ConfigError::EmptyPassword)
        );
        assert_eq!(Registration::new("1", p(), 0), Err(ConfigError::Port));
    }

    #[test]
    fn secrets_stay_out_of_debug() {
        let r = reg();
        let d = format!("{r:?} {:?}", NodePassword::new("not-a-real-pass"));
        assert!(!d.contains("not-a-real-pass"), "{d}");
        assert!(d.contains("123456"));
    }

    #[test]
    fn parses_flat_reply() {
        let p = parse_response(200, br#"{"ipaddr":"192.0.2.7","port":4570,"refresh":60}"#).unwrap();
        assert_eq!(
            p,
            Perceived {
                ip: "192.0.2.7".parse().unwrap(),
                port: Some(4570),
                refresh_secs: Some(60)
            }
        );
        assert_eq!(p.interval_secs(), 60);
    }

    #[test]
    fn parses_nested_and_stringly_reply() {
        let body = br#"{"data":{"nodes":{"123456":{"ok":true}}},"result":{"IPAddr":" 2001:db8::1 ","port":"4569","refresh":"179"}}"#;
        let p = parse_response(201, body).unwrap();
        assert_eq!(p.ip, "2001:db8::1".parse::<IpAddr>().unwrap());
        assert_eq!(p.port, Some(4569));
        assert_eq!(p.refresh_secs, Some(179));
        assert_eq!(p.interval_secs(), 179);
    }

    #[test]
    fn missing_or_odd_fields() {
        let p = parse_response(200, br#"{"ip":"198.51.100.2"}"#).unwrap();
        assert_eq!(
            (p.port, p.refresh_secs, p.interval_secs()),
            (None, None, 60)
        );
        let p = parse_response(200, br#"{"ipaddr":"198.51.100.2","port":0,"refresh":3}"#).unwrap();
        assert_eq!((p.port, p.interval_secs()), (None, MIN_REFRESH_SECS));
        let p = parse_response(200, br#"{"ipaddr":"198.51.100.2","refresh":99999}"#).unwrap();
        assert_eq!(p.interval_secs(), MAX_REFRESH_SECS);
    }

    #[test]
    fn failures() {
        assert_eq!(
            parse_response(500, br#"{"ipaddr":"192.0.2.7"}"#),
            Err(ResponseError::HttpStatus(500))
        );
        assert_eq!(
            parse_response(200, b"<html>nope</html>"),
            Err(ResponseError::NotJson)
        );
        assert_eq!(
            parse_response(200, br#"{"port":4569,"refresh":60}"#),
            Err(ResponseError::NoAddress)
        );
        assert_eq!(
            parse_response(200, br#"{"ipaddr":"not-an-ip"}"#),
            Err(ResponseError::NoAddress)
        );
        assert_eq!(
            parse_response(200, br#"{"ipaddr":"192.0.2.7","success":false}"#),
            Err(ResponseError::Refused)
        );
    }

    #[test]
    fn shape_for_logging() {
        assert_eq!(
            response_shape(br#"{"ipaddr":"192.0.2.7","port":4570,"refresh":60}"#),
            "{ipaddr:str,port:num,refresh:num}"
        );
        assert_eq!(response_shape(b"OK\n"), "not JSON (3 bytes)");
    }

    #[test]
    fn scheduler_refresh_and_backoff() {
        let mut s = Scheduler::new();
        assert_eq!(s.state(), &RegState::Unregistered);
        assert!(s.is_due(0));

        let ok = |refresh| {
            Ok(Perceived {
                ip: "192.0.2.7".parse().unwrap(),
                port: Some(4570),
                refresh_secs: refresh,
            })
        };
        assert!(s.record(1_000, ok(Some(60))));
        assert_eq!(s.next_attempt_ms(), 61_000);
        assert!(!s.is_due(60_999) && s.is_due(61_000));
        // Same answer again: no state change.
        assert!(!s.record(61_000, ok(Some(60))));
        assert_eq!(s.next_attempt_ms(), 121_000);

        // Failures back off 5 s, 10 s, 20 s ... up to 5 min.
        let fail = || Err(FailReason::Transport("timeout".into()));
        let mut now = 121_000;
        let mut delays = alloc::vec::Vec::new();
        for _ in 0..9 {
            s.record(now, fail());
            delays.push(s.next_attempt_ms() - now);
            now = s.next_attempt_ms();
        }
        assert_eq!(
            delays,
            [5_000, 10_000, 20_000, 40_000, 80_000, 160_000, 300_000, 300_000, 300_000]
        );
        assert_eq!(s.consecutive_failures(), 9);
        assert!(matches!(
            s.state(),
            RegState::Failed(FailReason::Transport(_))
        ));

        // A success resets the backoff; no refresh means 60 s.
        assert!(s.record(now, ok(None)));
        assert_eq!(s.next_attempt_ms(), now + 60_000);
        s.record(now, fail());
        assert_eq!(s.next_attempt_ms(), now + 5_000);
        assert_eq!(s.attempts(), 13);
    }

    #[test]
    fn scheduler_custom_backoff() {
        let mut s = Scheduler::with_backoff(300, 1_000);
        let mut now = 0;
        let mut delays = alloc::vec::Vec::new();
        for _ in 0..5 {
            s.record(now, Err(FailReason::Response(ResponseError::NotJson)));
            delays.push(s.next_attempt_ms() - now);
            now = s.next_attempt_ms();
        }
        assert_eq!(delays, [300, 600, 1_000, 1_000, 1_000]);
        // Degenerate values are made sane.
        let s = Scheduler::with_backoff(0, 0);
        assert_eq!(s.backoff_ms(), 1);
        assert_eq!(Scheduler::new().backoff_ms(), BACKOFF_INITIAL_MS);
    }

    #[test]
    fn network_back_registers_now_and_resets_the_backoff() {
        let mut s = Scheduler::with_backoff(5_000, 300_000);
        for i in 0..7 {
            s.record(i * 1_000, Err(FailReason::Transport("down".into())));
        }
        assert_eq!(s.backoff_ms(), 300_000);
        assert!(!s.is_due(10_000));
        s.network_back(10_000);
        assert!(s.is_due(10_000));
        assert_eq!(s.backoff_ms(), 5_000);
    }
}
