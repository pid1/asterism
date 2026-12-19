//! The LAN web UI on the host (`[webui]` in the config), for a browser and
//! the conformance harness on a laptop. Pages, sessions and checks are
//! those of the board (`asterism-plugin-webui`); this module adds a small
//! blocking HTTP/1.1 server on its own thread and a backend that keeps the
//! settings in memory.
//!
//! The settings page edits the device settings (Wi-Fi, node number, ...),
//! which `asterism-host` does not use: they are kept in memory and never
//! applied, so the pages can be exercised without a board. The admin
//! password starts as the default at every start.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use asterism_core::node::DtmfCommand;
use asterism_core::StatusSnapshot;
use asterism_plugin_webui::links::LinkError;
use asterism_plugin_webui::settings::{self, Settings, Value, Write as StoreWrite};
use asterism_plugin_webui::status::{Registration, StatusView};
use asterism_plugin_webui::{
    Backend, Method, Request, Response, StoreError, UiConfig, WebUi, MAX_BODY,
};
use serde::Deserialize;

/// Longest request head (request line and headers) read.
const MAX_HEAD: usize = 8 * 1024;

fn default_bind() -> String {
    "127.0.0.1".into()
}
fn default_port() -> u16 {
    8080
}
fn default_true() -> bool {
    true
}

/// `[webui]`: the web UI on the host. Off unless `enable = true`.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WebUiSettings {
    /// Serve the web UI (default false).
    #[serde(default)]
    pub enable: bool,
    /// Address to listen on (default `127.0.0.1`).
    #[serde(default = "default_bind")]
    pub bind: String,
    /// TCP port (default 8080; 0 picks a free one).
    #[serde(default = "default_port")]
    pub port: u16,
    /// Serve requests from loopback as well as from private and link-local
    /// addresses (default true; a board never allows loopback).
    #[serde(default = "default_true")]
    pub allow_loopback: bool,
    /// A config export (JSON) to start the in-memory settings from.
    #[serde(default)]
    pub import: Option<String>,
    /// The Ed25519 public key (64 hex digits) the firmware page's update
    /// stand-in accepts packages from (board id `asterism-host`). Unset: a
    /// key nobody holds, so only the unsigned-image override verifies.
    #[serde(default)]
    pub ota_public_key: Option<String>,
}

impl Default for WebUiSettings {
    fn default() -> Self {
        WebUiSettings {
            enable: false,
            bind: default_bind(),
            port: default_port(),
            allow_loopback: true,
            import: None,
            ota_public_key: None,
        }
    }
}

/// The node's latest snapshot, published by the UDP loop about once a
/// second.
pub type SharedSnapshot = Arc<Mutex<Option<StatusSnapshot>>>;

/// What the node did with a link command, or why not.
pub type LinkAnswer = Result<String, String>;

/// A link command from the web UI and where its answer goes.
pub type LinkRequest = (DtmfCommand, SyncSender<LinkAnswer>);

/// How long the web UI waits for the node's answer (a lookup takes up to
/// 5 s).
const LINK_WAIT: Duration = Duration::from_secs(7);

struct HostBackend {
    start: Instant,
    snapshot: SharedSnapshot,
    links: SyncSender<LinkRequest>,
    node: String,
    port: u16,
    lan_address: String,
    log: bool,
    updater: crate::webui_ota::HostUpdater,
    /// Seeded accounts the board would disable: on a board they are in
    /// the node's own count; the host's node does not read accounts.
    account_problems: u32,
}

impl Backend for HostBackend {
    fn status(&mut self) -> StatusView {
        let base = StatusView {
            node_number: Some(self.node.clone()),
            callsign: None,
            registration: Some(Registration::NotSupported),
            lan_address: Some(self.lan_address.clone()),
            port_mapping: None,
            usb_console: None,
            iax_port: self.port,
            config_problems: self.account_problems,
            ..StatusView::default()
        };
        let snap = self.snapshot.lock().ok().and_then(|s| s.clone());
        match snap {
            Some(s) => base.with_snapshot(&s),
            None => base,
        }
    }

    fn link_command(&mut self, command: DtmfCommand) -> Result<String, LinkError> {
        let (answer, rx) = sync_channel(1);
        self.links
            .try_send((command, answer))
            .map_err(|_| LinkError::NoAnswer)?;
        match rx.recv_timeout(LINK_WAIT) {
            Ok(Ok(m)) => Ok(m),
            Ok(Err(m)) => Err(LinkError::Refused(m)),
            Err(_) => Err(LinkError::NoAnswer),
        }
    }

    fn now_ms(&mut self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    fn fill_random(&mut self, buf: &mut [u8]) {
        if crate::os_random(buf).is_err() {
            // No OS randomness: refuse to hand out predictable tokens.
            panic!("asterism-host: the OS random number generator failed");
        }
    }

    fn store(&mut self, writes: &[StoreWrite]) -> Result<(), StoreError> {
        if self.log {
            let keys: Vec<&str> = writes.iter().map(|w| w.key()).collect();
            eprintln!(
                "asterism-host: web UI stored {} (kept in memory; asterism-host does not apply device settings)",
                keys.join(", ")
            );
        }
        Ok(())
    }

    fn restart(&mut self) {}

    fn updater(&mut self) -> Option<&dyn asterism_plugin_webui::update::Updater> {
        Some(&self.updater)
    }
}

/// The settings the host's web UI starts with: node number and port from
/// the host config, then `import` if given.
fn initial_settings(node: u64, port: u16, w: &WebUiSettings) -> io::Result<Settings> {
    let mut s = Settings::new();
    s.set("node_number", Value::Text(node.to_string()));
    s.set("iax_port", Value::Port(port));
    if let Some(path) = &w.import {
        let text = std::fs::read_to_string(path)
            .map_err(|e| io::Error::new(e.kind(), format!("[webui] import {path}: {e}")))?;
        match settings::import(&s, &text) {
            Ok(u) => s = u.next,
            Err(p) => {
                let msgs: Vec<String> = p
                    .iter()
                    .map(|p| format!("{} {}", p.field, p.message))
                    .collect();
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("[webui] import {path}: {}", msgs.join("; ")),
                ));
            }
        }
    }
    Ok(s)
}

fn ota_key(w: &WebUiSettings) -> io::Result<[u8; 32]> {
    match &w.ota_public_key {
        None => Ok([0u8; 32]),
        Some(hex) => {
            let bad = || {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "[webui] ota_public_key must be 64 hex digits",
                )
            };
            let b = hex.trim().as_bytes();
            if b.len() != 64 {
                return Err(bad());
            }
            let mut k = [0u8; 32];
            for (i, o) in k.iter_mut().enumerate() {
                let s = std::str::from_utf8(&b[2 * i..2 * i + 2]).map_err(|_| bad())?;
                *o = u8::from_str_radix(s, 16).map_err(|_| bad())?;
            }
            Ok(k)
        }
    }
}

/// The host's `[[client]]` entries as web UI accounts (in memory; the
/// web UI's changes are not applied to the running host).
pub fn accounts_from(clients: &[crate::ClientConfig]) -> asterism_plugin_webui::accounts::Accounts {
    use asterism_plugin_webui::accounts::{Account, Accounts, SecretStatus, Slot};
    let mut a = Accounts::new();
    for (n, c) in clients
        .iter()
        .take(asterism_plugin_webui::accounts::MAX_ACCOUNTS)
        .enumerate()
    {
        a.push(Account {
            slot: Slot::Numbered(n),
            username: Some(c.username.clone()),
            secret: match asterism_device_config::secret_problem(c.secret.as_bytes()) {
                None => SecretStatus::Set,
                Some(p) => SecretStatus::Unusable(p),
            },
            may_command: c.may_command,
        });
    }
    a
}

/// Starts the web UI thread. Returns the address it listens on.
pub fn spawn(
    w: &WebUiSettings,
    node: u64,
    iax_port: u16,
    snapshot: SharedSnapshot,
    links: SyncSender<LinkRequest>,
    log: bool,
    accounts: asterism_plugin_webui::accounts::Accounts,
) -> io::Result<SocketAddr> {
    let listener = TcpListener::bind((w.bind.as_str(), w.port))?;
    let addr = listener.local_addr()?;
    let account_problems = accounts.problems() as u32;
    let ui = WebUi::new(
        UiConfig {
            allow_loopback: w.allow_loopback,
            can_restart: false,
            board: "asterism-host",
            version: env!("CARGO_PKG_VERSION"),
            page_capacity: 16 * 1024,
        },
        initial_settings(node, iax_port, w)?,
        None,
    )
    .with_accounts(accounts);
    let mut backend = HostBackend {
        start: Instant::now(),
        snapshot,
        links,
        node: node.to_string(),
        port: iax_port,
        lan_address: addr.ip().to_string(),
        log,
        account_problems,
        updater: crate::webui_ota::HostUpdater::new(ota_key(w)?),
    };
    let ui = Mutex::new(ui);
    std::thread::Builder::new()
        .name("webui".into())
        .spawn(move || {
            for conn in listener.incoming() {
                let Ok(stream) = conn else { continue };
                let Ok(mut ui) = ui.lock() else { return };
                if let Err(e) = serve(stream, &mut ui, &mut backend) {
                    if log && e.kind() != io::ErrorKind::WouldBlock {
                        eprintln!("asterism-host: web UI connection: {e}");
                    }
                }
            }
        })?;
    Ok(addr)
}

/// One request per connection (`Connection: close`).
fn serve(stream: TcpStream, ui: &mut WebUi, backend: &mut HostBackend) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let source: IpAddr = stream.peer_addr()?.ip();
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut head = Vec::new();
    loop {
        let n = reader
            .by_ref()
            .take((MAX_HEAD - head.len()) as u64 + 1)
            .read_until(b'\n', &mut head)?;
        if n == 0 {
            return Ok(());
        }
        if head.len() > MAX_HEAD {
            return write_plain(stream, 431, "Request Header Fields Too Large");
        }
        if head.ends_with(b"\r\n\r\n") || head.ends_with(b"\n\n") {
            break;
        }
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or("/"));
    let header = |name: &str| -> Option<String> {
        head.lines()
            .skip(1)
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.trim().eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim().to_string())
    };
    let host = header("Host");
    let cookie = header("Cookie");
    let origin = header("Origin");
    let length: usize = header("Content-Length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let method = match method {
        "GET" => Method::Get,
        "POST" => Method::Post,
        _ => Method::Other,
    };
    if asterism_plugin_webui::is_upload(method, target) {
        // Streamed: checked before the first byte, never buffered whole.
        let req = Request {
            method,
            target,
            source,
            host: host.as_deref(),
            cookie: cookie.as_deref(),
            origin: origin.as_deref(),
            body: &[],
        };
        let declared = header("Content-Length").and_then(|v| v.parse().ok());
        let csrf = header("X-CSRF-Token");
        let mut consumed: u64 = 0;
        let resp = match ui.authorize_upload(&req, csrf.as_deref(), declared, backend) {
            Err(r) => r,
            Ok(grant) => {
                let mut buf = vec![0u8; 16 * 1024];
                let mut read = |b: &mut [u8]| {
                    let n = reader.read(b).ok()?;
                    consumed += n as u64;
                    Some(n)
                };
                let updater = backend.updater.clone();
                let outcome = asterism_plugin_webui::update::run_upload(
                    &updater, &grant, &mut buf, &mut read,
                );
                ui.upload_response(&outcome)
            }
        };
        // Read what the browser is still sending (up to the slot size) so it
        // gets the answer rather than a reset connection.
        if let Some(total) = declared.filter(|&n| n <= u64::from(crate::webui_ota::SLOT_SIZE) * 2) {
            let _ = std::io::copy(
                &mut reader.by_ref().take(total.saturating_sub(consumed)),
                &mut std::io::sink(),
            );
        }
        return write_response(stream, &resp);
    }
    if length > MAX_BODY {
        return write_plain(stream, 413, "Content Too Large");
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    let req = Request {
        method,
        target,
        source,
        host: host.as_deref(),
        cookie: cookie.as_deref(),
        origin: origin.as_deref(),
        body: &body,
    };
    let resp = ui.handle(&req, backend);
    write_response(stream, &resp)
}

fn write_response(mut stream: TcpStream, r: &Response) -> io::Result<()> {
    let mut out = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        r.status,
        r.reason(),
        r.content_type,
        r.body().len()
    );
    for (k, v) in &r.headers {
        out.push_str(k);
        out.push_str(": ");
        out.push_str(v);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    stream.write_all(out.as_bytes())?;
    stream.write_all(r.body())?;
    stream.flush()
}

fn write_plain(mut stream: TcpStream, status: u16, text: &str) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status} {text}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(addr: SocketAddr, path: &str) -> String {
        let mut s = TcpStream::connect(addr).unwrap();
        write!(s, "GET {path} HTTP/1.1\r\nHost: {addr}\r\n\r\n").unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        String::from_utf8_lossy(&out).into_owned()
    }

    #[test]
    fn serves_the_status_page_over_http() {
        let w = WebUiSettings {
            enable: true,
            port: 0,
            ..WebUiSettings::default()
        };
        let addr = spawn(
            &w,
            123456,
            4570,
            Arc::new(Mutex::new(None)),
            sync_channel(1).0,
            false,
            Default::default(),
        )
        .unwrap();
        let r = get(addr, "/");
        assert!(r.starts_with("HTTP/1.1 200 OK\r\n"), "{r}");
        assert!(r.contains("node 123456"));
        assert!(r.contains("This build does not register"));
        let r = get(addr, "/settings");
        assert!(r.starts_with("HTTP/1.1 303"), "{r}");
        let r = get(addr, "/app.css");
        assert!(r.contains("Content-Encoding: gzip"));
    }

    #[test]
    fn loopback_is_refused_unless_allowed() {
        let w = WebUiSettings {
            enable: true,
            port: 0,
            allow_loopback: false,
            ..WebUiSettings::default()
        };
        let addr = spawn(
            &w,
            123456,
            4570,
            Arc::new(Mutex::new(None)),
            sync_channel(1).0,
            false,
            Default::default(),
        )
        .unwrap();
        assert!(get(addr, "/").starts_with("HTTP/1.1 403"));
    }
}
