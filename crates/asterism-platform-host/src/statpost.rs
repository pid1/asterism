//! Statpost to a **local receiver**, for the conformance harness (scenarios
//! STP-01 to STP-03).
//!
//! The host never posts to the real AllStarLink stats service: `[statpost]`
//! accepts only `http://` to a loopback address. Firmware posts where the
//! owner's `statpost_url` says (ASL3's public URL by default) and only when
//! the owner turned `statpost` on.
//!
//! The reports and their schedule come from `asterism-plugin-statpost`, as
//! on the board. As on the board (and in ASL3 from app_rpt 3.11.0), a
//! report is sent only while the node is registered, which on the host means
//! `[registration_mock]` reports success; a report due before that is
//! dropped (its `seqno` is used up). Statpost carries no secret.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use asterism_plugin_statpost::{check_url, Config, Post, PostKind, DEFAULT_INTERVAL_SECS};
use serde::Deserialize;

/// Whole-exchange deadline per report.
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// Reports waiting for the sender thread; more are dropped.
const QUEUE: usize = 8;

fn default_interval() -> u32 {
    DEFAULT_INTERVAL_SECS
}

/// `[statpost]`: report the node's status to a local receiver. Host only,
/// for tests.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatpostSettings {
    /// `http://<loopback IP>:<port>/<path>` of the receiver.
    pub url: String,
    /// Seconds between reports (default 60; 30 to 600, as ASL3 allows).
    #[serde(default = "default_interval")]
    pub interval_secs: u32,
}

/// The checked settings.
#[derive(Debug, Clone)]
pub struct HostStatpost {
    /// For the scheduler.
    pub config: Config,
    /// Where to connect.
    pub addr: SocketAddr,
}

impl StatpostSettings {
    /// Checks the settings for node `node`.
    pub fn check(&self, node: u64) -> Result<HostStatpost, String> {
        let ep = check_url(&self.url).map_err(|e| format!("[statpost] {e}"))?;
        if ep.https {
            return Err("[statpost] url must be http:// to a local receiver (the host never posts to the real stats service)".into());
        }
        let host = ep.host.trim_start_matches('[').trim_end_matches(']');
        let ip: std::net::IpAddr = host.parse().map_err(|_| {
            format!(
                "[statpost] url {:?} needs a literal loopback IP address and port, e.g. http://127.0.0.1:4680/uhandler",
                self.url
            )
        })?;
        let port = ep.port.filter(|_| ip.is_loopback()).ok_or_else(|| {
            format!(
                "[statpost] url {:?} must be a loopback address with a port: the receiver runs on this machine",
                self.url
            )
        })?;
        if !(asterism_plugin_statpost::MIN_INTERVAL_SECS
            ..=asterism_plugin_statpost::MAX_INTERVAL_SECS)
            .contains(&self.interval_secs)
        {
            return Err("[statpost] interval_secs must be 30 to 600 (ASL3's limits)".into());
        }
        let config = Config::new(
            node.to_string(),
            self.url.clone(),
            self.interval_secs,
            env!("CARGO_PKG_VERSION"),
        )
        .map_err(|e| format!("[statpost] {e}"))?;
        Ok(HostStatpost {
            config,
            addr: SocketAddr::new(ip, port),
        })
    }
}

/// Seconds since 1970 on the host's clock.
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// One GET of `target` (path and query) from `addr`, `Host` set to
/// `host_header`; returns the status code.
pub fn get(
    addr: SocketAddr,
    host_header: &str,
    target: &str,
    timeout: Duration,
) -> Result<u16, String> {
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
    let mut s = TcpStream::connect_timeout(&addr, left()?).map_err(|e| io_err("connect", e))?;
    let _ = s.set_nodelay(true);
    let head = format!(
        "GET {target} HTTP/1.1\r\nHost: {host_header}\r\nUser-Agent: {}\r\nAccept: */*\r\n\r\n",
        user_agent()
    );
    s.set_write_timeout(Some(left()?))
        .map_err(|e| io_err("send", e))?;
    s.write_all(head.as_bytes())
        .and_then(|()| s.flush())
        .map_err(|e| io_err("send", e))?;
    let mut raw = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        s.set_read_timeout(Some(left()?))
            .map_err(|e| io_err("receive", e))?;
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.windows(4).any(|w| w == b"\r\n\r\n") || raw.len() > 16 * 1024 {
                    break;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(io_err("receive", e)),
        }
    }
    crate::registration::parse_http_reply(&raw).map(|r| r.status)
}

/// The User-Agent statpost sends, as the board's HTTP client does
/// (`firmware/asterism-platform-esp32/src/https.rs`).
pub fn user_agent() -> String {
    "asterism".to_string()
}

/// The sender thread: takes reports and GETs them, one at a time.
#[derive(Debug)]
pub struct Sender {
    tx: SyncSender<Post>,
}

impl Sender {
    /// Starts the thread.
    pub fn spawn(addr: SocketAddr, host_header: String, log: bool) -> io::Result<Self> {
        let (tx, rx): (SyncSender<Post>, Receiver<Post>) = mpsc::sync_channel(QUEUE);
        std::thread::Builder::new()
            .name("statpost".into())
            .spawn(move || {
                for p in rx {
                    let r = get(addr, &host_header, p.target(), TIMEOUT);
                    if log {
                        let kind = match p.kind {
                            PostKind::Link => "link",
                            PostKind::Key => "key",
                        };
                        match r {
                            Ok(code) if (200..300).contains(&code) => eprintln!(
                                "asterism-host: statpost: report {} ({kind}): sent, HTTP {code}",
                                p.seqno
                            ),
                            Ok(code) => eprintln!(
                                "asterism-host: statpost: report {} ({kind}): failed, HTTP {code}",
                                p.seqno
                            ),
                            Err(e) => eprintln!(
                                "asterism-host: statpost: report {} ({kind}): failed ({e})",
                                p.seqno
                            ),
                        }
                    }
                }
            })?;
        Ok(Sender { tx })
    }

    /// Queues a report; false if the queue is full (it is dropped).
    pub fn send(&self, p: Post) -> bool {
        !matches!(
            self.tx.try_send(p),
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_))
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn settings(url: &str, extra: &str) -> Result<HostStatpost, String> {
        let s: StatpostSettings =
            toml::from_str(&format!("url = {url:?}\n{extra}")).map_err(|e| e.to_string())?;
        s.check(123456)
    }

    #[test]
    fn loopback_plain_http_only() {
        let h = settings("http://127.0.0.1:4680/uhandler", "").unwrap();
        assert_eq!(h.addr, "127.0.0.1:4680".parse().unwrap());
        assert_eq!(h.config.interval_secs(), 60);
        assert!(settings("http://[::1]:4680/uhandler", "").is_ok());
        for bad in [
            "http://stats.allstarlink.org/uhandler",
            "https://127.0.0.1:4680/uhandler",
            "http://localhost:4680/uhandler",
            "http://192.0.2.7:4680/uhandler",
            "http://127.0.0.1/uhandler",
            "http://127.0.0.1:4680/u?x=1",
            "http://user@127.0.0.1:4680/",
        ] {
            assert!(settings(bad, "").is_err(), "{bad} accepted");
        }
        assert!(settings("http://127.0.0.1:4680/", "interval_secs = 29").is_err());
        assert!(settings("http://127.0.0.1:4680/", "interval_secs = 601").is_err());
        assert_eq!(
            settings("http://127.0.0.1:4680/", "interval_secs = 30")
                .unwrap()
                .config
                .interval_secs(),
            30
        );
        assert!(settings("http://127.0.0.1:4680/", "bogus = 1").is_err());
    }

    #[test]
    fn gets_a_report() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 1024];
            while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = s.read(&mut buf).unwrap();
                req.extend_from_slice(&buf[..n]);
            }
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nOK\n")
                .unwrap();
            String::from_utf8(req).unwrap()
        });
        let code = get(
            addr,
            "127.0.0.1:9",
            "/uhandler?node=1",
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(code, 200);
        let req = server.join().unwrap();
        assert_eq!(
            req,
            "GET /uhandler?node=1 HTTP/1.1\r\nHost: 127.0.0.1:9\r\nUser-Agent: asterism\r\nAccept: */*\r\n\r\n"
        );
    }

    #[test]
    fn refused() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        drop(l);
        let e = get(addr, "x", "/", Duration::from_secs(2)).unwrap_err();
        assert!(e.starts_with("connect:"), "{e}");
    }
}
