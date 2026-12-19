//! Router port mapping (issue #28) on a low-priority thread: drives
//! `asterism-portmap` (PCP, then NAT-PMP, then UPnP IGD) with its own UDP
//! socket and a plain blocking HTTP client. Started only when the
//! `port_mapping` setting is on (off by default: it changes the router's
//! configuration).
//!
//! It asks only the default gateway, and only for the node's own UDP port
//! to the board's own address, with the same port outside. Every mapping
//! expires (2 h) and is renewed at half its lifetime. On a clean restart
//! (settings saved, an update, Bluetooth setup, the last-resort restart) an
//! ESP-IDF shutdown handler has the thread delete the mapping first, waiting
//! at most [`SHUTDOWN_WAIT`]; one left behind by a crash or by a board that
//! was unplugged lapses by itself. When the board's address or gateway
//! changes, the mapper starts again for the new one.
//!
//! Logs one line per status change. Never logs the router's replies.

use std::io::{Read, Write};
use std::net::{SocketAddr, SocketAddrV4, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use asterism_portmap::{Config, PortMapper, Status, Transmit};
use log::{info, warn};

use crate::registration::NetSignal;
use crate::sys::{now_ms, random, spawn, StackIn, ThreadSpec};

/// Largest HTTP reply read (a router's device description is usually
/// 2-8 KiB).
const MAX_HTTP: usize = 16 * 1024;
/// Longest wait between looks at the network.
const IDLE_MS: u64 = 1_000;

/// Longest a restart waits for the mapping to be deleted.
pub const SHUTDOWN_WAIT: Duration = Duration::from_secs(2);

/// Set by the shutdown handler: delete the mapping now.
static STOP: AtomicBool = AtomicBool::new(false);
/// Set by the thread once nothing is mapped (or the delete gave up).
static STOPPED: AtomicBool = AtomicBool::new(true);

/// Runs in `esp_restart` before the board restarts. ESP-IDF calls shutdown
/// handlers newest first with the scheduler still running, so this one runs
/// before Wi-Fi's (registered earlier) and the thread can still send.
extern "C" fn on_shutdown() {
    if STOPPED.load(Ordering::Acquire) {
        return;
    }
    STOP.store(true, Ordering::Release);
    let deadline = std::time::Instant::now() + SHUTDOWN_WAIT;
    while !STOPPED.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Shared view of the mapping, for status output.
pub type Shared = Arc<Mutex<Status>>;

/// Starts the port mapping thread for UDP `port`.
pub fn spawn_thread(port: u16, net: Arc<NetSignal>) -> anyhow::Result<Shared> {
    let shared: Shared = Arc::new(Mutex::new(Status::Off));
    let out = shared.clone();
    // SAFETY: registers a plain function; ESP-IDF calls it from esp_restart.
    let r = unsafe { esp_idf_svc::sys::esp_register_shutdown_handler(Some(on_shutdown)) };
    if r != 0 {
        warn!("port mapping: no shutdown handler ({r}); a restart leaves the mapping to expire");
    }
    spawn(
        ThreadSpec {
            name: c"port-map",
            core: crate::sys::tls_core(),
            priority: 3,
            // In PSRAM. The mapper itself lives on the heap (Box): with it
            // on an 8 KB stack the thread overflowed into the PSRAM heap.
            stack: 16 * 1024,
            stack_in: StackIn::Psram,
        },
        move || run(port, net, out),
    )?;
    Ok(shared)
}

fn run(port: u16, net: Arc<NetSignal>, shared: Shared) {
    crate::sys::share_cpu_with_idle();
    info!("port mapping: on; asks the gateway to forward UDP {port} to this board (PCP, NAT-PMP, UPnP)");
    let mut http_buf = vec![0u8; MAX_HTTP];
    let mut current: Option<Box<Active>> = None;
    let mut logged_stack = false;
    let mut last_status = Status::Off;
    loop {
        if STOP.load(Ordering::Acquire) {
            shut_down(current.as_deref_mut(), &mut http_buf);
            STOPPED.store(true, Ordering::Release);
            // The board is restarting.
            loop {
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        let link = net.link();
        let generation = net.generation();
        let stale = match &current {
            Some(a) => Some((a.lan, a.gateway)) != link || a.generation != generation,
            None => link.is_some(),
        };
        if stale {
            current = link
                .and_then(|(lan, gateway)| Active::new(lan, gateway, port, generation))
                .map(Box::new);
        }
        let Some(a) = current.as_mut() else {
            publish(&shared, &mut last_status, Status::Off);
            std::thread::sleep(Duration::from_millis(IDLE_MS));
            continue;
        };
        a.step(&mut http_buf);
        let status = a.mapper.status();
        STOPPED.store(matches!(status, Status::Off), Ordering::Release);
        if !logged_stack && !matches!(status, Status::Off | Status::Trying(_)) {
            logged_stack = true;
            info!(
                "port mapping: thread least free stack {} of 16384 bytes",
                crate::sys::stack_free_now()
            );
        }
        publish(&shared, &mut last_status, status);
    }
}

/// Deletes the mapping before a restart: sends the delete, then waits for
/// its answer until the mapper settles (it gives up by itself).
fn shut_down(active: Option<&mut Active>, http_buf: &mut [u8]) {
    let Some(a) = active else { return };
    if matches!(a.mapper.status(), Status::Off) {
        return;
    }
    a.mapper.stop(now_ms());
    let deadline = std::time::Instant::now() + SHUTDOWN_WAIT;
    while a.mapper.next_timeout().is_some() && std::time::Instant::now() < deadline {
        a.step(http_buf);
    }
    info!("port mapping: {} before restart", a.mapper.status());
}

fn publish(shared: &Shared, last: &mut Status, now: Status) {
    if now != *last {
        match now {
            Status::Failed(_) | Status::NoRouterSupport => warn!("{now}"),
            _ => info!("{now}"),
        }
        *last = now;
    }
    if let Ok(mut s) = shared.lock() {
        *s = now;
    }
}

/// A mapper for one address and gateway, and its socket.
struct Active {
    lan: std::net::Ipv4Addr,
    gateway: std::net::Ipv4Addr,
    generation: u32,
    socket: UdpSocket,
    mapper: PortMapper,
}

impl Active {
    fn new(
        lan: std::net::Ipv4Addr,
        gateway: std::net::Ipv4Addr,
        port: u16,
        generation: u32,
    ) -> Option<Self> {
        let mut nonce = [0u8; 12];
        random(&mut nonce);
        let mut mapper = match PortMapper::new(Config::new(gateway, lan, port, nonce)) {
            Ok(m) => m,
            Err(e) => {
                warn!("port mapping: not started: {e:?}");
                return None;
            }
        };
        let socket = match UdpSocket::bind(SocketAddrV4::new(lan, 0)) {
            Ok(s) => s,
            Err(e) => {
                warn!("port mapping: no UDP socket: {e}");
                return None;
            }
        };
        mapper.start(now_ms());
        Some(Active {
            lan,
            gateway,
            generation,
            socket,
            mapper,
        })
    }

    /// Sends what the mapper wants sent, then waits for a datagram until
    /// its next timer (at most a second).
    fn step(&mut self, http_buf: &mut [u8]) {
        loop {
            let now = now_ms();
            let http = match self.mapper.poll(now) {
                None => break,
                Some(Transmit::Udp { to, data }) => {
                    if let Err(e) = self.socket.send_to(data, to) {
                        warn!("port mapping: send to {to} failed: {e}");
                    }
                    None
                }
                Some(Transmit::Http { id, to, request }) => Some((id, to, request.to_vec())),
            };
            if let Some((id, to, request)) = http {
                let timeout =
                    Duration::from_millis(u64::from(self.mapper.config().http_timeout_ms));
                let n = http_exchange(to, &request, http_buf, timeout);
                self.mapper
                    .handle_http(now_ms(), id, n.map(|n| &mut http_buf[..n]));
            }
        }
        let now = now_ms();
        let wait = self
            .mapper
            .next_timeout()
            .map_or(IDLE_MS, |t| t.saturating_sub(now))
            .clamp(10, IDLE_MS);
        let _ = self
            .socket
            .set_read_timeout(Some(Duration::from_millis(wait)));
        let mut buf = [0u8; 1_100];
        if let Ok((n, SocketAddr::V4(from))) = self.socket.recv_from(&mut buf) {
            self.mapper.handle_udp(now_ms(), from, &buf[..n]);
        }
    }
}

/// One HTTP exchange: connect, write, read until the server closes or the
/// buffer is full. Returns the bytes read, `None` on any failure.
fn http_exchange(
    to: SocketAddrV4,
    request: &[u8],
    buf: &mut [u8],
    timeout: Duration,
) -> Option<usize> {
    let mut s = TcpStream::connect_timeout(&SocketAddr::V4(to), timeout).ok()?;
    s.set_read_timeout(Some(timeout)).ok()?;
    s.set_write_timeout(Some(timeout)).ok()?;
    s.write_all(request).ok()?;
    let mut n = 0;
    while n < buf.len() {
        match s.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(_) if n > 0 => break,
            Err(_) => return None,
        }
    }
    Some(n)
}
