//! Registration with a **local mock** of the AllStarLink registration
//! service, for the conformance harness (scenarios REG-01 and REG-02).
//!
//! The host never registers with the real service: it has no HTTPS client
//! for it, and `[registration_mock]` accepts only `http://` to a loopback
//! address with an explicit `insecure_plain_http = true`, and logs a warning
//! at start. Firmware registers with
//! [`asterism_plugin_reg_asl_http::REGISTER_URL`] over HTTPS with ESP-IDF's
//! CA bundle and has no override (this module is not linked into firmware;
//! `asterism-plugin-reg-asl-http/tests/firmware_endpoint.rs` checks it).
//!
//! The request body, reply parsing and retry timing come from
//! `asterism-plugin-reg-asl-http`, as on the board. The password and the
//! request body are never logged.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use asterism_plugin_reg_asl_http::{
    parse_response, response_shape, FailReason, NodePassword, RegState, Registration, Scheduler,
    BACKOFF_INITIAL_MS, BACKOFF_MAX_MS, CONTENT_TYPE,
};
use serde::Deserialize;

/// Largest reply body read (as on the board).
pub const MAX_BODY: usize = 4096;
/// Default whole-exchange deadline (as on the board).
pub const DEFAULT_TIMEOUT_MS: u64 = 15_000;

fn default_timeout_ms() -> u64 {
    DEFAULT_TIMEOUT_MS
}

/// `[registration_mock]`: register with a local mock of the registration
/// service over plain HTTP. Host only, for tests.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistrationMockSettings {
    /// `http://<loopback IP>:<port>/<path>` of the mock.
    pub url: String,
    /// The node password sent to the mock (never logged). Use an obviously
    /// fake one.
    pub password: String,
    /// Must be `true`: acknowledges that the password goes over plain HTTP
    /// to a mock, never to the real service.
    #[serde(default)]
    pub insecure_plain_http: bool,
    /// Whole-exchange deadline per attempt (default 15000 ms, as on the
    /// board).
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    /// First retry delay after a failure (default the board's 5000 ms).
    #[serde(default)]
    pub backoff_initial_ms: Option<u64>,
    /// Longest retry delay (default the board's 300000 ms).
    #[serde(default)]
    pub backoff_max_ms: Option<u64>,
}

impl std::fmt::Debug for RegistrationMockSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegistrationMockSettings")
            .field("url", &self.url)
            .field("insecure_plain_http", &self.insecure_plain_http)
            .field("timeout_ms", &self.timeout_ms)
            .field("backoff_initial_ms", &self.backoff_initial_ms)
            .field("backoff_max_ms", &self.backoff_max_ms)
            .finish_non_exhaustive()
    }
}

/// Where the mock listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockEndpoint {
    /// Loopback address and port.
    pub addr: SocketAddr,
    /// Request path (starts with `/`).
    pub path: String,
}

/// Parses `http://<loopback IP>:<port>[/path]`. Anything else (https, a
/// host name, a non-loopback address, user info, no port) is refused: the
/// host only ever talks to a mock on this machine.
pub fn parse_mock_url(url: &str) -> Result<MockEndpoint, String> {
    let rest = url.strip_prefix("http://").ok_or_else(|| {
        format!("[registration_mock] url {url:?} must start with http:// (a local mock; the host never registers with the real service)")
    })?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.contains('@') {
        return Err("[registration_mock] url must not contain user info".into());
    }
    let addr: SocketAddr = authority.parse().map_err(|_| {
        format!("[registration_mock] url {url:?} needs a literal IP address and port, e.g. http://127.0.0.1:8080/")
    })?;
    if !addr.ip().is_loopback() || addr.port() == 0 {
        return Err(format!(
            "[registration_mock] url {url:?} must be a loopback address with a port: the mock runs on this machine"
        ));
    }
    if path.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return Err("[registration_mock] url path has spaces or control characters".into());
    }
    Ok(MockEndpoint {
        addr,
        path: path.to_string(),
    })
}

/// The checked settings, ready to start.
#[derive(Debug, Clone)]
pub struct MockRegistration {
    /// The node's registration (body builder).
    pub registration: Registration,
    /// Where to post.
    pub endpoint: MockEndpoint,
    /// Deadline per attempt.
    pub timeout: Duration,
    /// First retry delay.
    pub backoff_initial_ms: u64,
    /// Longest retry delay.
    pub backoff_max_ms: u64,
}

impl RegistrationMockSettings {
    /// Checks the settings for node `node` announcing IAX2 port `port`.
    pub fn check(&self, node: u64, port: u16) -> Result<MockRegistration, String> {
        if !self.insecure_plain_http {
            return Err("[registration_mock] needs insecure_plain_http = true: it sends the node password over plain HTTP to a local mock (tests only)".into());
        }
        let endpoint = parse_mock_url(&self.url)?;
        let registration = Registration::new(
            node.to_string(),
            NodePassword::new(self.password.clone()),
            port,
        )
        .map_err(|e| format!("[registration_mock] {e}"))?;
        if !(100..=60_000).contains(&self.timeout_ms) {
            return Err("[registration_mock] timeout_ms must be 100 to 60000".into());
        }
        let initial = self.backoff_initial_ms.unwrap_or(BACKOFF_INITIAL_MS);
        let max = self.backoff_max_ms.unwrap_or(BACKOFF_MAX_MS);
        if initial < 50 || max < initial || max > BACKOFF_MAX_MS {
            return Err(format!(
                "[registration_mock] need 50 <= backoff_initial_ms <= backoff_max_ms <= {BACKOFF_MAX_MS}"
            ));
        }
        Ok(MockRegistration {
            registration,
            endpoint,
            timeout: Duration::from_millis(self.timeout_ms),
            backoff_initial_ms: initial,
            backoff_max_ms: max,
        })
    }
}

/// A reply from the mock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpReply {
    /// Status code.
    pub status: u16,
    /// Body, at most [`MAX_BODY`] bytes.
    pub body: Vec<u8>,
}

/// POSTs `body` as JSON to `ep` over plain HTTP/1.1 (`Connection: close`).
/// `timeout` bounds the whole exchange. Errors never contain the body.
pub fn post_json(ep: &MockEndpoint, body: &[u8], timeout: Duration) -> Result<HttpReply, String> {
    let deadline = Instant::now() + timeout;
    let left = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| "timed out".to_string())
    };
    let io_err = |what: &str, e: io::Error| match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => format!("{what}: timed out"),
        _ => format!("{what}: {e}"),
    };
    let mut s = TcpStream::connect_timeout(&ep.addr, left()?).map_err(|e| io_err("connect", e))?;
    let _ = s.set_nodelay(true);
    let head = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: asterism-host\r\nContent-Type: {CONTENT_TYPE}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        ep.path,
        ep.addr,
        body.len()
    );
    s.set_write_timeout(Some(left()?))
        .map_err(|e| io_err("send", e))?;
    s.write_all(head.as_bytes())
        .and_then(|()| s.write_all(body))
        .and_then(|()| s.flush())
        .map_err(|e| io_err("send", e))?;
    // Headers plus at most MAX_BODY bytes of body.
    let cap = MAX_BODY + 8 * 1024;
    let mut raw = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        s.set_read_timeout(Some(left()?))
            .map_err(|e| io_err("receive", e))?;
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.len() >= cap || reply_complete(&raw) {
                    break;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(io_err("receive", e)),
        }
    }
    parse_http_reply(&raw)
}

fn header_end(raw: &[u8]) -> Option<usize> {
    raw.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

fn content_length(head: &str) -> Option<usize> {
    head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("content-length")
            .then(|| v.trim().parse().ok())
            .flatten()
    })
}

fn reply_complete(raw: &[u8]) -> bool {
    let Some(end) = header_end(raw) else {
        return false;
    };
    let head = String::from_utf8_lossy(&raw[..end]);
    content_length(&head).is_some_and(|n| raw.len() >= end + n)
}

/// Parses a raw HTTP/1.x reply: status line, headers, body (by
/// Content-Length, else up to the end).
pub fn parse_http_reply(raw: &[u8]) -> Result<HttpReply, String> {
    let end = header_end(raw).ok_or_else(|| {
        if raw.is_empty() {
            "connection closed without a reply".to_string()
        } else {
            format!("malformed HTTP reply ({} bytes)", raw.len())
        }
    })?;
    let head = String::from_utf8_lossy(&raw[..end]);
    let status_line = head.lines().next().unwrap_or("");
    let mut parts = status_line.split_whitespace();
    let status = match (parts.next(), parts.next()) {
        (Some(v), Some(code)) if v.starts_with("HTTP/1.") => {
            code.parse::<u16>().ok().filter(|c| (100..1000).contains(c))
        }
        _ => None,
    }
    .ok_or_else(|| "malformed HTTP status line".to_string())?;
    let mut body = raw[end..].to_vec();
    if let Some(n) = content_length(&head) {
        body.truncate(n);
    }
    body.truncate(MAX_BODY);
    Ok(HttpReply { status, body })
}

/// Registration state shared with the UDP loop (for `status`).
#[derive(Debug, Clone)]
pub struct RegStatus {
    /// The scheduler's state.
    pub state: RegState,
    /// Attempts so far.
    pub attempts: u32,
    /// Failures since the last success.
    pub failures: u32,
}

/// The running registration thread.
#[derive(Debug)]
pub struct RegistrationThread {
    /// Shared state.
    pub status: Arc<Mutex<RegStatus>>,
    stop: Arc<AtomicBool>,
}

impl RegistrationThread {
    /// Starts registering. Times in log lines are milliseconds since `epoch`
    /// (the host's node clock).
    pub fn spawn(m: MockRegistration, epoch: Instant, log: bool) -> io::Result<Self> {
        let status = Arc::new(Mutex::new(RegStatus {
            state: RegState::Unregistered,
            attempts: 0,
            failures: 0,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (st, sp) = (status.clone(), stop.clone());
        std::thread::Builder::new()
            .name("asl-register".into())
            .spawn(move || run(m, epoch, log, st, sp))?;
        Ok(RegistrationThread { status, stop })
    }

    /// `{"state":"registered","attempts":3,"failures":0,"detail":"..."}`
    /// (never holds the password).
    pub fn status_json(&self) -> String {
        let s = match self.status.lock() {
            Ok(s) => s.clone(),
            Err(p) => p.into_inner().clone(),
        };
        let (state, detail) = match &s.state {
            RegState::Unregistered => ("unregistered", String::new()),
            RegState::Registered(p) => ("registered", format!("server sees {}", p.ip)),
            RegState::Failed(r) => ("failed", r.to_string()),
        };
        format!(
            "{{\"state\":\"{state}\",\"attempts\":{},\"failures\":{},\"detail\":{}}}",
            s.attempts,
            s.failures,
            crate::control::json_str(&detail)
        )
    }
}

impl Drop for RegistrationThread {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn run(
    m: MockRegistration,
    epoch: Instant,
    log: bool,
    status: Arc<Mutex<RegStatus>>,
    stop: Arc<AtomicBool>,
) {
    let now = || epoch.elapsed().as_millis() as u64;
    let mut sched = Scheduler::with_backoff(m.backoff_initial_ms, m.backoff_max_ms);
    let mut last_shape: Option<String> = None;
    let node = m.registration.node().to_string();
    while !stop.load(Ordering::Relaxed) {
        let t = now();
        if !sched.is_due(t) {
            let wait = (sched.next_attempt_ms() - t).min(100);
            std::thread::sleep(Duration::from_millis(wait.max(1)));
            continue;
        }
        let started = now();
        let body = m.registration.body();
        let result = post_json(&m.endpoint, body.as_bytes(), m.timeout);
        drop(body);
        let outcome = match result {
            Ok(rep) => {
                let shape = response_shape(&rep.body);
                if log && last_shape.as_deref() != Some(shape.as_str()) {
                    eprintln!(
                        "asterism-host: registration: mock reply HTTP {}, {} bytes, layout {shape}",
                        rep.status,
                        rep.body.len()
                    );
                    last_shape = Some(shape);
                }
                parse_response(rep.status, &rep.body).map_err(FailReason::Response)
            }
            Err(e) => Err(FailReason::Transport(e)),
        };
        let done = now();
        sched.record(done, outcome);
        let next_in = sched.next_attempt_ms().saturating_sub(done);
        if log {
            let n = sched.attempts();
            let took = done.saturating_sub(started);
            match sched.state() {
                RegState::Registered(p) => eprintln!(
                    "asterism-host: registration: attempt {n} started at {started} ms, took {took} ms: registered node {node}; mock sees {}:{} refresh {}; next in {next_in} ms",
                    p.ip,
                    p.port.map_or_else(|| "?".to_string(), |v| v.to_string()),
                    p.refresh_secs
                        .map_or_else(|| "absent".to_string(), |v| format!("{v} s")),
                ),
                RegState::Failed(r) => eprintln!(
                    "asterism-host: registration: attempt {n} started at {started} ms, took {took} ms: failed ({r}); {} failure(s) in a row, retry in {next_in} ms",
                    sched.consecutive_failures()
                ),
                RegState::Unregistered => {}
            }
        }
        if let Ok(mut s) = status.lock() {
            *s = RegStatus {
                state: sched.state().clone(),
                attempts: sched.attempts(),
                failures: sched.consecutive_failures(),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn settings(extra: &str) -> Result<MockRegistration, String> {
        let text = format!(
            "url = \"http://127.0.0.1:8080/register\"\npassword = \"not-a-real-node-password\"\n{extra}"
        );
        let s: RegistrationMockSettings = toml::from_str(&text).map_err(|e| e.to_string())?;
        s.check(123456, 4570)
    }

    #[test]
    fn mock_needs_the_explicit_flag() {
        let e = settings("").unwrap_err();
        assert!(e.contains("insecure_plain_http = true"), "{e}");
        assert!(settings("insecure_plain_http = false").is_err());
        let m = settings("insecure_plain_http = true").unwrap();
        assert_eq!(m.endpoint.addr, "127.0.0.1:8080".parse().unwrap());
        assert_eq!(m.endpoint.path, "/register");
        assert_eq!(m.timeout, Duration::from_millis(DEFAULT_TIMEOUT_MS));
        assert_eq!(
            (m.backoff_initial_ms, m.backoff_max_ms),
            (BACKOFF_INITIAL_MS, BACKOFF_MAX_MS)
        );
        assert!(settings("insecure_plain_http = true\nbogus = 1").is_err());
    }

    #[test]
    fn mock_url_is_loopback_plain_http_only() {
        for bad in [
            "https://register.allstarlink.org/",
            "http://register.allstarlink.org/",
            "https://127.0.0.1:8080/",
            "http://localhost:8080/",
            "http://192.0.2.7:8080/",
            "http://0.0.0.0:8080/",
            "http://127.0.0.1/",
            "http://127.0.0.1:0/",
            "http://user:pw@127.0.0.1:8080/",
            "http://127.0.0.1:8080/a b",
            "ftp://127.0.0.1:8080/",
        ] {
            assert!(parse_mock_url(bad).is_err(), "{bad} accepted");
        }
        assert_eq!(
            parse_mock_url("http://127.0.0.1:9").unwrap().path,
            "/",
            "path defaults to /"
        );
        assert!(parse_mock_url("http://[::1]:8080/").is_ok());
    }

    #[test]
    fn settings_are_checked() {
        let ok = "insecure_plain_http = true\n";
        assert!(settings(&format!("{ok}timeout_ms = 50")).is_err());
        assert!(settings(&format!("{ok}backoff_initial_ms = 10")).is_err());
        assert!(settings(&format!(
            "{ok}backoff_initial_ms = 500\nbackoff_max_ms = 400"
        ))
        .is_err());
        assert!(settings(&format!("{ok}backoff_max_ms = 900000")).is_err());
        let m = settings(&format!(
            "{ok}timeout_ms = 1000\nbackoff_initial_ms = 300\nbackoff_max_ms = 1200"
        ))
        .unwrap();
        assert_eq!((m.backoff_initial_ms, m.backoff_max_ms), (300, 1200));
        let s: RegistrationMockSettings = toml::from_str(
            "url = \"http://127.0.0.1:8080/\"\npassword = \"\"\ninsecure_plain_http = true",
        )
        .unwrap();
        assert!(s.check(123456, 4570).is_err(), "empty password");
    }

    #[test]
    fn debug_hides_the_password() {
        let s: RegistrationMockSettings = toml::from_str(
            "url = \"http://127.0.0.1:8080/\"\npassword = \"not-a-real-node-password\"\ninsecure_plain_http = true",
        )
        .unwrap();
        let d = format!("{s:?} {:?}", s.check(123456, 4570).unwrap());
        assert!(!d.contains("not-a-real-node-password"), "{d}");
    }

    #[test]
    fn parses_replies() {
        let r = parse_http_reply(
            b"HTTP/1.0 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}extra",
        )
        .unwrap();
        assert_eq!((r.status, r.body.as_slice()), (200, &b"{}"[..]));
        let r = parse_http_reply(b"HTTP/1.1 503 Service Unavailable\r\n\r\nbusy").unwrap();
        assert_eq!((r.status, r.body.as_slice()), (503, &b"busy"[..]));
        assert!(parse_http_reply(b"").is_err());
        assert!(parse_http_reply(b"garbage").is_err());
        assert!(parse_http_reply(b"SIP/2.0 200 OK\r\n\r\n").is_err());
        assert!(parse_http_reply(b"HTTP/1.1 abc\r\n\r\n").is_err());
    }

    /// One exchange against a listener on this machine.
    #[test]
    fn posts_and_reads_a_reply() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 1024];
            while header_end(&req).map_or(true, |e| req.len() < e + 5) {
                let n = s.read(&mut buf).unwrap();
                req.extend_from_slice(&buf[..n]);
            }
            s.write_all(
                b"HTTP/1.0 200 OK\r\nContent-Length: 24\r\n\r\n{\"ipaddr\":\"127.0.0.1\"}  ",
            )
            .unwrap();
            String::from_utf8(req).unwrap()
        });
        let ep = MockEndpoint {
            addr,
            path: "/r".into(),
        };
        let rep = post_json(&ep, b"{\"a\":1}", Duration::from_secs(5)).unwrap();
        assert_eq!(rep.status, 200);
        assert!(parse_response(rep.status, &rep.body).is_ok());
        let req = server.join().unwrap();
        assert!(req.starts_with("POST /r HTTP/1.1\r\n"), "{req}");
        assert!(req.contains("Content-Type: application/json\r\n"));
        assert!(req.contains("Content-Length: 7\r\n"));
        assert!(req.ends_with("\r\n\r\n{\"a\":1}"));
    }

    #[test]
    fn transport_errors() {
        // Nothing listens: refused.
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        drop(l);
        let ep = MockEndpoint {
            addr,
            path: "/".into(),
        };
        let e = post_json(&ep, b"{}", Duration::from_secs(2)).unwrap_err();
        assert!(e.starts_with("connect:"), "{e}");
        // Accepts and never answers: times out at the deadline.
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let ep = MockEndpoint {
            addr: l.local_addr().unwrap(),
            path: "/".into(),
        };
        let t = Instant::now();
        let e = post_json(&ep, b"{}", Duration::from_millis(300)).unwrap_err();
        assert!(e.contains("timed out"), "{e}");
        assert!(t.elapsed() < Duration::from_secs(2));
        drop(l);
    }
}
