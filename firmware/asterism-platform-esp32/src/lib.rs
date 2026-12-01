//! # asterism-platform-esp32
//!
//! Runs the Asterism node core on an ESP32 with ESP-IDF (std):
//!
//! - **node thread** (core 1, priority 20, task watchdog): owns the UDP
//!   socket and the [`asterism_core::Node`], ticks it every 20 ms from
//!   `esp_timer`, never blocks on HTTPS;
//! - **asl-validate** (core 0, low priority): HTTPS token checks for
//!   `allstar-public` logins, over bounded channels;
//! - **asl-register** (core 0, low priority): HTTPS registration with
//!   register.allstarlink.org when a node password is configured;
//! - **asl-dns** (core 0, low priority): AllStarLink DNS node lookups (TXT
//!   over UDP) for inbound node links and DTMF link commands
//!   ([`lookup`]);
//! - **the caller's task** (core 0): logs node events one line each, a status
//!   and heap line every 60 s, and keeps Wi-Fi up ([`Running::service`]).
//!
//! Configuration comes from NVS ([`config`]); the image holds no
//! credentials.

pub mod config;
pub mod events;
pub mod https;
pub mod lookup;
pub mod node;
pub mod registration;
pub mod sys;
pub mod validator;
pub mod wifi;

use std::net::Ipv4Addr;
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use asterism_core::{AuthChain, DenyAll, LegRole, NodeConfig, Secret, StatusSnapshot};
use asterism_plugin_auth_asl_node::{AslNodeAuth, AslNodeConfig, OwnPublicIp};
use asterism_plugin_auth_asl_public::AslPublicAuth;
use asterism_plugin_auth_iaxclient::{ClientEntry, IaxClientAuth};
use asterism_plugin_lookup_asl_dns as asl_dns;
use asterism_plugin_reg_asl_http::{NodePassword, RegState, Registration};
use log::{info, warn};

use crate::config::DeviceConfig;
use crate::lookup::DeviceLookup;
use crate::node::{NodeSetup, NodeStats};

/// Log lines queued from the node thread before they are dropped.
const LOG_QUEUE: usize = 64;
/// Status and heap line interval.
const STATUS_EVERY: Duration = Duration::from_secs(60);
/// Shortest test-client secret accepted without a warning.
const MIN_SECRET_LEN: usize = 24;

/// The running node, serviced by the caller's task.
pub struct Running {
    log: Receiver<String>,
    stats: Arc<Mutex<NodeStats>>,
    registration: Option<registration::Shared>,
    station: wifi::Station,
    lookup: Arc<DeviceLookup>,
    ip: Arc<Mutex<Option<Ipv4Addr>>>,
}

/// Read-only handles on the running node's state, for a status display.
/// Cheap to clone; every read takes a lock for a moment.
#[derive(Clone)]
pub struct StatusFeed {
    stats: Arc<Mutex<NodeStats>>,
    registration: Option<registration::Shared>,
    ip: Arc<Mutex<Option<Ipv4Addr>>>,
}

impl StatusFeed {
    /// The core's latest snapshot (published once a second).
    pub fn snapshot(&self) -> Option<StatusSnapshot> {
        self.stats.lock().ok().and_then(|s| s.snapshot.clone())
    }

    /// The registration state; `None` when no node password is set.
    pub fn registration(&self) -> Option<RegState> {
        self.registration
            .as_ref()
            .and_then(|r| r.lock().ok().map(|s| s.clone()))
    }

    /// The station's address while Wi-Fi is connected (checked every
    /// 10 s); `None` while it is not.
    pub fn ip(&self) -> Option<Ipv4Addr> {
        self.ip.lock().ok().and_then(|ip| *ip)
    }
}

/// The `asl-node` plugin: inbound links as user `radio`, the caller's
/// source IP checked against the node table or its DNS record (with the
/// same-NAT rule when `allow_same_nat` is on and the node is registered),
/// limited to `link_allowlist`.
fn asl_node_auth(
    cfg: &DeviceConfig,
    node_number: &str,
    lookup: &Arc<DeviceLookup>,
    own_public: &Arc<OwnPublicIp>,
) -> AslNodeAuth<Arc<DeviceLookup>> {
    let mut c = AslNodeConfig::new(node_number);
    c.allow = cfg.link_allowlist.clone();
    c.allow_same_nat = cfg.allow_same_nat;
    AslNodeAuth::new(c, lookup.clone()).with_own_public_ip(own_public.clone())
}

/// Builds the auth chain: `asl-public` and `asl-node` (each handles only its
/// own username), then the test client when both its username and secret
/// are configured. Anything else is rejected ([`DenyAll`]).
fn build_auth(
    cfg: &DeviceConfig,
    node_number: &str,
    lookup: &Arc<DeviceLookup>,
    own_public: &Arc<OwnPublicIp>,
) -> anyhow::Result<AuthChain> {
    let mut chain: Vec<Box<dyn asterism_core::Auth + Send>> = vec![
        Box::new(AslPublicAuth::new(node_number)),
        Box::new(asl_node_auth(cfg, node_number, lookup, own_public)),
    ];
    let links = format!(
        "{}, same-NAT rule {}",
        match &cfg.link_allowlist {
            Some(a) => format!("only from {}", a.join(",")),
            None => "from any node".into(),
        },
        if cfg.allow_same_nat { "on" } else { "off" }
    );
    match cfg.test_client() {
        Some((user, secret)) => {
            if secret.len() < MIN_SECRET_LEN {
                warn!("auth: test client secret is shorter than {MIN_SECRET_LEN} characters");
            }
            let a = IaxClientAuth::new(
                vec![ClientEntry {
                    username: user.into(),
                    secret: Secret::new(secret.as_bytes().to_vec()),
                    role: LegRole::Transceive,
                }],
                sys::random_u64(),
            )
            .map_err(|e| anyhow::anyhow!("test client: {e}"))?;
            info!(
                "auth: asl-public + asl-node (radio, source IP checked, {links}) + iaxclient (test client {user:?}, DTMF commands {})",
                if cfg.test_may_command { "allowed" } else { "not allowed" }
            );
            chain.push(Box::new(a));
        }
        None => {
            info!("auth: asl-public + asl-node (radio, source IP checked, {links}); no test client")
        }
    }
    chain.push(Box::new(DenyAll));
    Ok(AuthChain(chain))
}

impl Running {
    /// Starts everything after Wi-Fi is up. `cfg` must have passed
    /// [`DeviceConfig::check`].
    pub fn start(cfg: &DeviceConfig, station: wifi::Station) -> anyhow::Result<Running> {
        let node_number = cfg
            .node_number
            .clone()
            .ok_or_else(|| anyhow::anyhow!("no node number"))?;
        let domain = cfg.dns_domain.as_deref().unwrap_or(asl_dns::DOMAIN);
        let lookup = DeviceLookup::spawn(cfg.link_allowlist.clone(), cfg.nodes.clone(), domain)?;
        let table = if cfg.nodes.is_empty() {
            "no static node table".to_string()
        } else {
            // Node numbers only: the addresses stay out of the log.
            format!(
                "static node table ({} {}: {}) first",
                cfg.nodes.len(),
                if cfg.nodes.len() == 1 {
                    "entry"
                } else {
                    "entries"
                },
                cfg.nodes
                    .iter()
                    .map(|(n, _)| n)
                    .collect::<Vec<_>>()
                    .join(",")
            )
        };
        match &cfg.link_allowlist {
            Some(a) => info!(
                "links: {table}, then DNS under {domain}; link_allowlist {} (outbound and inbound)",
                a.join(",")
            ),
            None => info!("links: {table}, then DNS under {domain}; no link_allowlist"),
        }
        // This node's public address as the registration server sees it,
        // for the same-NAT rule; set by the registration thread.
        let own_public = Arc::new(OwnPublicIp::new());
        let auth = build_auth(cfg, &node_number, &lookup, &own_public)?;
        let validator = Some(validator::Validator::spawn()?);
        let (log_tx, log_rx) = sync_channel(LOG_QUEUE);
        let stats = Arc::new(Mutex::new(NodeStats::default()));
        if cfg.echo_test {
            info!("echo test leg: on (a single caller hears itself 1 s after it unkeys)");
        }
        node::spawn_thread(NodeSetup {
            config: NodeConfig {
                node_number: node_number.clone(),
                ..NodeConfig::default()
            },
            port: cfg.iax_port,
            auth,
            echo: cfg.echo_test,
            validator,
            log: log_tx,
            stats: stats.clone(),
            lookup: lookup.clone(),
            node_auth: Some(asl_node_auth(cfg, &node_number, &lookup, &own_public)),
            test_user: cfg.test_client_user.clone(),
            test_may_command: cfg.test_may_command,
            own_public: own_public.clone(),
        })?;

        let registration = match cfg.node_password.as_deref() {
            Some(p) => {
                let reg = Registration::new(&node_number, NodePassword::new(p), cfg.iax_port)
                    .map_err(|e| anyhow::anyhow!("registration: {e}"))?;
                Some(registration::spawn_thread(reg, own_public)?)
            }
            None => {
                warn!(
                    "registration: no node_password in NVS; node {node_number} runs UNREGISTERED (reachable on the LAN only). Add it with `provision`."
                );
                None
            }
        };
        let ip = Arc::new(Mutex::new(station.connected_ip()));
        Ok(Running {
            log: log_rx,
            stats,
            registration,
            station,
            lookup,
            ip,
        })
    }

    /// Handles for a status display.
    pub fn status_feed(&self) -> StatusFeed {
        StatusFeed {
            stats: self.stats.clone(),
            registration: self.registration.clone(),
            ip: self.ip.clone(),
        }
    }

    /// Services the node forever: prints event lines, a status and heap line
    /// every 60 s, keeps Wi-Fi up, and calls `each_second` about once a
    /// second (for an LED).
    pub fn service(mut self, mut each_second: impl FnMut()) -> ! {
        let mut last_status = std::time::Instant::now();
        let mut last_second = std::time::Instant::now();
        let mut seconds: u64 = 0;
        loop {
            match self.log.recv_timeout(Duration::from_millis(250)) {
                Ok(line) => info!("{line}"),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    warn!("node thread has stopped");
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
            if last_second.elapsed() >= Duration::from_secs(1) {
                last_second += Duration::from_secs(1);
                seconds += 1;
                each_second();
                if seconds.is_multiple_of(10) {
                    self.station.keep_up();
                    if let Ok(mut ip) = self.ip.lock() {
                        *ip = self.station.connected_ip();
                    }
                }
            }
            if last_status.elapsed() >= STATUS_EVERY {
                last_status += STATUS_EVERY;
                self.log_status();
            }
        }
    }

    fn log_status(&self) {
        let st = self.stats.lock().map(|s| s.clone()).unwrap_or_default();
        let reg = match &self.registration {
            Some(r) => r
                .lock()
                .map(|s| registration::describe(&s))
                .unwrap_or_default(),
            None => registration::describe(&RegState::Unregistered) + " (no password)",
        };
        info!(
            "status: up {} s, ticks {} late>5ms {} max late {} us (last minute {} us) skipped {}, rx {} tx {} retransmits tx {} rx {}, send errors {}, log dropped {}, validation timeouts {}; registration {reg}; Wi-Fi power save {}",
            sys::now_ms() / 1000,
            st.ticks,
            st.late_ticks,
            st.max_late_us,
            st.max_late_minute_us,
            st.skipped_ticks,
            st.rx,
            st.tx,
            st.tx_retransmits,
            st.rx_retransmits,
            st.send_errors,
            st.log_dropped,
            st.validation_timeouts,
            wifi::power_save_status(),
        );
        if let Some(snap) = &st.snapshot {
            let c = &snap.counters;
            info!(
                "status: {} legs up, {} calls ({} pending), max retransmit queue {}; datagrams {} parse errors {} tokens {} bad tokens {} rate limited {} auth failures {}",
                snap.legs.len(),
                snap.calls,
                snap.pending,
                snap.max_retransmit_queue,
                c.datagrams,
                c.parse_errors,
                c.tokens_issued,
                c.bad_tokens,
                c.rate_limited,
                c.auth_failures,
            );
            for (leg, node) in &snap.connecting {
                info!("status: {leg} link to node {node}: connecting");
            }
            for l in &snap.legs {
                let kind = match (l.kind, l.outbound) {
                    (Some(asterism_core::LegKind::Node), true) => "node link out",
                    (Some(asterism_core::LegKind::Node), false) => "node link in",
                    (Some(asterism_core::LegKind::Client), _) => "client",
                    _ => "local",
                };
                info!(
                    "status: {} {} {kind} id={} {:?} may_command={} remote links [{}] rx_keyed={} tx_keyed={} jitter received {} late {} lost {} concealed {} depth {} target {} ms dropped {}",
                    l.leg,
                    l.peer.map_or_else(|| "local".to_string(), |p| p.to_string()),
                    l.id,
                    l.role,
                    l.may_command,
                    l.remote_links.join(","),
                    l.rx_keyed,
                    l.tx_keyed,
                    l.jitter.received,
                    l.jitter.late,
                    l.jitter.lost,
                    l.jitter.concealed,
                    l.jitter.depth,
                    l.jitter.target_ms,
                    l.jitter.dropped,
                );
            }
        }
        let d = &self.lookup.stats;
        let ld = |a: &std::sync::atomic::AtomicU32| a.load(std::sync::atomic::Ordering::Relaxed);
        sys::record_stack_high_water(sys::StackSlot::Main);
        let stack = sys::stack_free_min()
            .iter()
            .zip(["node", "validate", "register", "dns", "main"])
            .map(|(v, n)| match v {
                Some(b) => format!("{n} {b}"),
                None => format!("{n} -"),
            })
            .collect::<Vec<_>>()
            .join(", ");
        info!(
            "status: dns found {} not found {} failed {} dropped {}; least free stack (bytes): {stack}",
            ld(&d.found),
            ld(&d.not_found),
            ld(&d.failed),
            ld(&d.dropped),
        );
        info!(
            "status: ESP-IDF task stacks, least free (bytes): {}",
            sys::system_task_stacks()
        );
        sys::log_heap("status");
    }
}
