//! # asterism-platform-esp32
//!
//! Runs the Asterism node core on an ESP32 with ESP-IDF (std):
//!
//! - **node thread** (core 1, or core 0 on a single-core chip; priority 20, task watchdog): owns the
//!   [`asterism_core::Node`], receives on the UDP socket, ticks the node
//!   every 20 ms from `esp_timer`, never blocks on HTTPS or on sending;
//! - **udp-send** (core 0, priority 12): sends what the node thread queued
//!   ([`sender`]);
//! - **asl-validate** (TLS core: 1, or 0 on a single-core chip; low priority): HTTPS token checks for
//!   `allstar-public` logins, over bounded channels;
//! - **asl-register** (TLS core, low priority): HTTPS registration with
//!   register.allstarlink.org when a node password is configured;
//! - **statpost** (TLS core, low priority): status reports to the
//!   AllStarLink stats service, only when the `statpost` setting is on
//!   ([`statpost`]);
//! - **port-map** (TLS core, low priority): the router port mapping, only with
//!   the `port-mapping` feature and setting;
//! - **mesh-rx** and **mesh-say**: the mesh listener ([`mesh`]), only with
//!   the `mesh` feature and setting;
//! - **asl-dns** (core 0, low priority): AllStarLink DNS node lookups (TXT
//!   over UDP) for inbound node links and DTMF link commands
//!   ([`lookup`]);
//! - **the caller's task** (core 0): logs node events one line each, a status
//!   and heap line every 60 s, and keeps Wi-Fi up ([`Running::service`]).
//!
//! Configuration comes from NVS ([`config`]); the image holds no
//! credentials.

pub mod announce;
pub mod arp;
pub mod codec;
pub mod config;
pub mod control;
pub mod events;
pub mod https;
pub mod lookup;
pub mod maintenance;
#[cfg(feature = "mesh")]
pub mod mesh;
pub mod node;
#[cfg(feature = "port-mapping")]
pub mod portmap;
pub mod registration;
pub mod sender;
pub mod setup_trace;
pub mod statpost;
pub mod sys;
pub mod usbcon;
pub mod validator;
pub mod wifi;

use std::net::Ipv4Addr;
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use asterism_core::{AuthChain, NodeConfig, StatusSnapshot};
use asterism_plugin_auth_asl_node::{AslNodeAuth, OwnPublicIp};
use asterism_plugin_auth_iaxclient::CommandPolicy;
use asterism_plugin_lookup_asl_dns as asl_dns;
use asterism_plugin_reg_asl_http::{NodePassword, RegState, Registration};
use log::{error, info, warn};

use crate::config::DeviceConfig;
use crate::lookup::DeviceLookup;
use crate::node::{LogMsg, NodeSetup, NodeStats};

/// Log lines queued from the node thread before they are dropped.
const LOG_QUEUE: usize = 64;
/// Status and heap line interval.
const STATUS_EVERY: Duration = Duration::from_secs(60);

/// No network for this long: restart once, as a last resort (the radio
/// and the driver start from scratch). `Station::keep_up` has been
/// reconnecting all along; this is for a driver that stopped making
/// progress.
const NO_NETWORK_RESTART: Duration = Duration::from_secs(60 * 60);
/// After such a restart, how long without a network before the next one:
/// at most one every six hours, never a loop.
const NO_NETWORK_RESTART_AGAIN: Duration = Duration::from_secs(6 * 60 * 60);
/// Survives a software restart (RTC memory is not cleared): set just
/// before a no-network restart, so the next boot knows it came from one.
#[link_section = ".rtc_noinit"]
static mut NET_RESTART_MARK: u32 = 0;
const NET_RESTART_MAGIC: u32 = 0x4e45_5452; // "NETR"

/// Whether the running image is a new update still waiting for its
/// self-test: restarting it would roll it back, so the last-resort restart
/// waits (the self-test does not count time with the network absent).
fn running_image_unconfirmed() -> bool {
    use esp_idf_svc::sys;
    // SAFETY: plain ESP-IDF queries on the running partition.
    unsafe {
        let p = sys::esp_ota_get_running_partition();
        let mut st: sys::esp_ota_img_states_t = 0;
        !p.is_null()
            && sys::esp_ota_get_state_partition(p, &mut st) == sys::ESP_OK
            && st == sys::esp_ota_img_states_t_ESP_OTA_IMG_PENDING_VERIFY
    }
}

/// Whether this boot followed a no-network restart (and clears the mark).
fn after_network_restart() -> bool {
    // SAFETY: read and written only from the main task, once at start and
    // once just before a restart.
    unsafe {
        let p = core::ptr::addr_of_mut!(NET_RESTART_MARK);
        let was = p.read_volatile() == NET_RESTART_MAGIC;
        p.write_volatile(0);
        was
    }
}

/// Optional board hardware for [`Running::start_with`].
#[derive(Default)]
pub struct Extras {
    /// A loudspeaker: the node adds a receive-only local leg and offers
    /// each mixed 20 ms frame (8 kHz linear PCM) here. Linked audio and
    /// announcements for local legs (connect, disconnect) both arrive this
    /// way. The receiver should drain it promptly; full means dropped.
    pub speaker: Option<std::sync::mpsc::SyncSender<asterism_core::jitter::Pcm>>,
    /// A LoRa radio for the mesh listener.
    #[cfg(feature = "mesh")]
    pub lora: Option<mesh::Port>,
}

/// The port mapping thread's shared status (nothing without the feature).
#[cfg(feature = "port-mapping")]
type PortMapShared = portmap::Shared;
#[cfg(not(feature = "port-mapping"))]
#[derive(Clone)]
struct PortMapShared;

/// The mesh listener's shared status (nothing without the feature).
#[cfg(feature = "mesh")]
type MeshShared = mesh::Shared;
#[cfg(not(feature = "mesh"))]
#[derive(Clone)]
struct MeshShared;

/// The running node, serviced by the caller's task.
pub struct Running {
    usb: Arc<Mutex<Option<String>>>,
    mesh: Option<MeshShared>,
    has_mesh: bool,
    port_mapping: Option<PortMapShared>,
    log: Receiver<LogMsg>,
    stats: Arc<Mutex<NodeStats>>,
    registration: Option<registration::Shared>,
    station: wifi::Station,
    lookup: Arc<DeviceLookup>,
    ip: Arc<Mutex<Option<Ipv4Addr>>>,
    net: Arc<registration::NetSignal>,
    control: control::LinkControl,
}

/// Read-only handles on the running node's state, for a status display.
/// Cheap to clone; every read takes a lock for a moment.
#[derive(Clone)]
pub struct StatusFeed {
    usb: Arc<Mutex<Option<String>>>,
    mesh: Option<MeshShared>,
    port_mapping: Option<PortMapShared>,
    stats: Arc<Mutex<NodeStats>>,
    registration: Option<registration::Shared>,
    ip: Arc<Mutex<Option<Ipv4Addr>>>,
}

impl StatusFeed {
    /// The core's latest snapshot (published once a second).
    pub fn snapshot(&self) -> Option<StatusSnapshot> {
        self.stats
            .lock()
            .ok()
            .and_then(|s| s.snapshot.as_deref().cloned())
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

    /// The router port mapping, in words; `None` when the `port_mapping`
    /// setting is off (or the build has no port mapping).
    pub fn port_mapping(&self) -> Option<String> {
        #[cfg(feature = "port-mapping")]
        {
            self.port_mapping
                .as_ref()
                .and_then(|s| s.lock().ok().map(|s| s.to_string()))
        }
        #[cfg(not(feature = "port-mapping"))]
        {
            let _ = &self.port_mapping;
            None
        }
    }

    /// The mesh listener, in words; `None` when it is off (or not built in).
    pub fn mesh(&self) -> Option<String> {
        #[cfg(feature = "mesh")]
        {
            self.mesh
                .as_ref()
                .and_then(|s| s.lock().ok().map(|s| s.to_string()))
        }
        #[cfg(not(feature = "mesh"))]
        {
            let _ = &self.mesh;
            None
        }
    }

    /// The USB console port's state in words (ESP32-S3 boards), for
    /// `status.json`: whether a host polls it and whether console output
    /// is being taken.
    pub fn usb_console(&self) -> Option<String> {
        self.usb.lock().ok().and_then(|u| u.clone())
    }

    /// 20 ms ticks the node thread has run (published once a second).
    pub fn ticks(&self) -> u64 {
        self.stats.lock().map(|s| s.ticks).unwrap_or(0)
    }
}

/// Starts the port mapping thread when the `port_mapping` setting is on.
fn start_port_mapping(
    cfg: &DeviceConfig,
    net: &Arc<registration::NetSignal>,
) -> Option<PortMapShared> {
    if !cfg.port_mapping {
        return None;
    }
    #[cfg(feature = "port-mapping")]
    {
        match portmap::spawn_thread(cfg.iax_port, net.clone()) {
            Ok(s) => Some(s),
            Err(e) => {
                warn!("port mapping: thread not started: {e}");
                None
            }
        }
    }
    #[cfg(not(feature = "port-mapping"))]
    {
        let _ = net;
        warn!("port mapping: `port_mapping` is on but this build has no port mapping (feature `port-mapping`)");
        None
    }
}

/// Unusable mesh settings, for the count of configuration problems.
fn mesh_problems(cfg: &DeviceConfig) -> u32 {
    #[cfg(feature = "mesh")]
    return u32::from(cfg.mesh_problem.is_some());
    #[cfg(not(feature = "mesh"))]
    {
        let _ = cfg;
        0
    }
}

/// Starts the mesh listener when the `mesh` setting is on and the board has
/// a radio for it.
#[cfg(feature = "mesh")]
fn start_mesh(
    cfg: &DeviceConfig,
    port: Option<mesh::Port>,
    inputs: mesh::Inputs,
) -> Option<MeshShared> {
    if let Some(p) = cfg.mesh_problem {
        warn!("mesh: off: {p}; fix it in the web UI or with `provision`");
        return Some(mesh::off(p.to_string()));
    }
    let (mesh, port) = (cfg.mesh.clone()?, port?);
    match mesh::spawn_threads(mesh, port, inputs) {
        Ok(s) => Some(s),
        Err(e) => {
            warn!("mesh: not started: {e:#}");
            Some(mesh::off(format!("{e:#}")))
        }
    }
}

/// Starts the statpost thread when the `statpost` setting is on (off by
/// default). An unusable `statpost_url` or `statpost_interval` keeps it off,
/// with a warning.
fn start_statpost(cfg: &DeviceConfig, node_number: &str, inputs: statpost::Inputs) {
    if !cfg.statpost {
        return;
    }
    if let Some(p) = cfg.statpost_problem {
        warn!("statpost: off: {p}; fix it and re-run `provision` or the web UI");
        return;
    }
    let url = cfg
        .statpost_url
        .as_deref()
        .unwrap_or(asterism_plugin_statpost::DEFAULT_URL);
    let config = match asterism_plugin_statpost::Config::new(
        node_number,
        url,
        cfg.statpost_interval,
        env!("CARGO_PKG_VERSION"),
    ) {
        Ok(c) => c,
        Err(e) => {
            warn!("statpost: off: {e}");
            return;
        }
    };
    if let Err(e) = statpost::spawn_thread(config, inputs) {
        warn!("statpost: thread not started: {e}");
    }
}

/// The `asl-node` plugin: inbound links as user `radio`, the caller's
/// source IP checked against the node table or its DNS record (with the
/// same-NAT rule when `allow_same_nat` is on and the node is registered),
/// limited by `link_allowlist`, then `inbound_deny`, then `inbound_allow`.
fn asl_node_auth(
    cfg: &DeviceConfig,
    node_number: &str,
    lookup: &Arc<DeviceLookup>,
    own_public: &Arc<OwnPublicIp>,
) -> AslNodeAuth<Arc<DeviceLookup>> {
    let c = cfg.access.asl_node_config(node_number, cfg.allow_same_nat);
    AslNodeAuth::new(c, lookup.clone()).with_own_public_ip(own_public.clone())
}

/// Builds the auth chain (`asterism_device_config::AccessConfig::auth_chain`:
/// `asl-public`, `asl-node` with the inbound lists, `iaxclient` with the
/// usable accounts, `DenyAll`) and logs it, then each unusable access
/// setting once, at warn level and without values. Also returns which
/// clients may run DTMF commands.
fn build_auth(
    cfg: &DeviceConfig,
    node_number: &str,
    lookup: &Arc<DeviceLookup>,
    own_public: &Arc<OwnPublicIp>,
) -> anyhow::Result<(AuthChain, CommandPolicy)> {
    #[cfg(feature = "no-auth")]
    {
        let _ = (cfg, node_number, lookup, own_public);
        warn!("auth: none (a no-auth build): DenyAll only, every inbound call and link is refused");
        Ok((
            AuthChain(vec![Box::new(asterism_core::DenyAll)]),
            CommandPolicy::default(),
        ))
    }
    #[cfg(not(feature = "no-auth"))]
    build_auth_chain(cfg, node_number, lookup, own_public)
}

#[cfg(not(feature = "no-auth"))]
fn build_auth_chain(
    cfg: &DeviceConfig,
    node_number: &str,
    lookup: &Arc<DeviceLookup>,
    own_public: &Arc<OwnPublicIp>,
) -> anyhow::Result<(AuthChain, CommandPolicy)> {
    // Usernames and node numbers only, never secrets.
    info!(
        "auth: asl-public + asl-node (radio, source IP checked, same-NAT rule {}){}; {}",
        if cfg.allow_same_nat { "on" } else { "off" },
        if cfg.access.clients.is_empty() {
            ""
        } else {
            " + iaxclient"
        },
        cfg.access.summary()
    );
    for p in &cfg.access.problems {
        warn!("config: {p}");
    }
    cfg.access
        .auth_chain(
            node_number,
            cfg.allow_same_nat,
            lookup.clone(),
            own_public.clone(),
            sys::random_u64(),
        )
        .map_err(|e| anyhow::anyhow!("client accounts: {e}"))
}

impl Running {
    /// Starts everything after Wi-Fi is up. `cfg` must have passed
    /// [`DeviceConfig::check`].
    pub fn start(cfg: &DeviceConfig, station: wifi::Station) -> anyhow::Result<Running> {
        Running::start_with(cfg, station, Extras::default())
    }

    /// [`Running::start`] with a board's optional hardware ([`Extras`]).
    pub fn start_with(
        cfg: &DeviceConfig,
        station: wifi::Station,
        extras: Extras,
    ) -> anyhow::Result<Running> {
        let node_number = cfg
            .node_number
            .clone()
            .ok_or_else(|| anyhow::anyhow!("no node number"))?;
        let domain = cfg.dns_domain.as_deref().unwrap_or(asl_dns::DOMAIN);
        let lookup =
            DeviceLookup::spawn(cfg.access.link_allowlist.clone(), cfg.nodes.clone(), domain)?;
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
        match &cfg.access.link_allowlist {
            Some(a) => info!(
                "links: {table}, then DNS under {domain}; link_allowlist {} (outbound and inbound)",
                a.join(",")
            ),
            None => info!("links: {table}, then DNS under {domain}; no link_allowlist"),
        }
        if let Some(s) = &cfg.startup_link {
            info!(
                "links: startup link to node {}, {}",
                s.node,
                if s.role == asterism_core::LegRole::Transceive {
                    "transceive"
                } else {
                    "monitor only"
                }
            );
        }
        if let Some(p) = cfg.startup_problem {
            warn!("config: no startup link: {p}; fix it and re-run `provision`");
        }
        // This node's public address as the registration server sees it,
        // for the same-NAT rule; set by the registration thread.
        let own_public = Arc::new(OwnPublicIp::new());
        let (auth, command_policy) = build_auth(cfg, &node_number, &lookup, &own_public)?;
        let validator = Some(validator::Validator::spawn()?);
        let (log_tx, log_rx) = sync_channel(LOG_QUEUE);
        let stats = Arc::new(Mutex::new(NodeStats::default()));
        if cfg.echo_test {
            info!("echo test leg: on (a single caller hears itself 1 s after it unkeys)");
        }
        let (announcer, announce_line) = announce::setup(cfg);
        info!("{announce_line}");
        let (control, commands) = control::LinkControl::new();
        // Without the mesh listener nothing is ever sent here.
        let (speech_tx, speech) = sync_channel(1);
        let net = Arc::new(registration::NetSignal::new(
            station.connected_ip().is_some(),
        ));
        net.set_link(station.connected_link());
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
            node_auth: if cfg!(feature = "no-auth") {
                None
            } else {
                Some(asl_node_auth(cfg, &node_number, &lookup, &own_public))
            },
            command_policy,
            config_problems: cfg.access.problems.len() as u32
                + u32::from(cfg.startup_problem.is_some())
                + mesh_problems(cfg),
            startup_link: cfg.startup_link.clone(),
            own_public: own_public.clone(),
            announcer,
            speaker: extras.speaker,
            commands,
            speech,
            net: net.clone(),
        })?;

        let clock: statpost::Clock = Arc::default();
        let registration = match cfg.node_password.as_deref() {
            Some(p) => {
                let reg = Registration::new(&node_number, NodePassword::new(p), cfg.iax_port)
                    .map_err(|e| anyhow::anyhow!("registration: {e}"))?;
                Some(registration::spawn_thread(
                    reg,
                    own_public,
                    net.clone(),
                    clock.clone(),
                )?)
            }
            None => {
                warn!(
                    "registration: no node_password in NVS; node {node_number} runs UNREGISTERED (reachable on the LAN only). Add it with `provision`."
                );
                None
            }
        };
        let port_mapping = start_port_mapping(cfg, &net);
        #[cfg(feature = "mesh")]
        let (has_mesh, mesh) = (
            extras.lora.is_some(),
            start_mesh(
                cfg,
                extras.lora,
                mesh::Inputs {
                    stats: stats.clone(),
                    clock: clock.clone(),
                    net: net.clone(),
                    speech: speech_tx,
                    announce: cfg.announce,
                },
            ),
        );
        #[cfg(not(feature = "mesh"))]
        let (has_mesh, mesh) = {
            drop::<std::sync::mpsc::SyncSender<Arc<[u8]>>>(speech_tx);
            (false, None)
        };
        start_statpost(
            cfg,
            &node_number,
            statpost::Inputs {
                stats: stats.clone(),
                registration: registration.clone(),
                clock,
                net: net.clone(),
            },
        );
        let ip = Arc::new(Mutex::new(station.connected_ip()));
        Ok(Running {
            usb: Arc::new(Mutex::new(None)),
            mesh,
            has_mesh,
            port_mapping,
            log: log_rx,
            stats,
            registration,
            station,
            lookup,
            ip,
            net,
            control,
        })
    }

    /// Runs link commands on the node (for the web UI).
    pub fn link_control(&self) -> control::LinkControl {
        self.control.clone()
    }

    /// Whether this board has a mesh listener (on or off).
    pub fn has_mesh(&self) -> bool {
        self.has_mesh
    }

    /// Handles for a status display.
    pub fn status_feed(&self) -> StatusFeed {
        StatusFeed {
            usb: self.usb.clone(),
            mesh: self.mesh.clone(),
            port_mapping: self.port_mapping.clone(),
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
        // The last-resort restart: how long without a network allows it.
        let restart_after = if after_network_restart() {
            info!("Wi-Fi: this start followed a no-network restart; the next one waits 6 h");
            NO_NETWORK_RESTART_AGAIN
        } else {
            NO_NETWORK_RESTART
        };
        let mut no_network_since =
            (self.station.connected_ip().is_none()).then(std::time::Instant::now);
        let mut last_second = std::time::Instant::now();
        let mut seconds: u64 = 0;
        let mut usb = usbcon::Watch::default();
        loop {
            match self.log.recv_timeout(Duration::from_millis(250)) {
                Ok(msg) => info!("{}", msg.render()),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    warn!("node thread has stopped");
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
            if last_second.elapsed() >= Duration::from_secs(1) {
                last_second += Duration::from_secs(1);
                seconds += 1;
                usb.tick();
                if let Ok(mut u) = self.usb.lock() {
                    *u = usb.describe();
                }
                each_second();
                if seconds.is_multiple_of(10) {
                    self.station.keep_up();
                    let new = self.station.connected_ip();
                    if let Ok(mut ip) = self.ip.lock() {
                        let old = *ip;
                        match (old, new) {
                            (Some(a), Some(b)) if a != b => {
                                warn!("Wi-Fi: address changed {a} -> {b} (a port forward to the old address no longer reaches this node)")
                            }
                            (Some(_), None) => warn!(
                                "Wi-Fi: network lost (reason {})",
                                self.station.last_reason()
                            ),
                            (None, Some(b)) => info!("Wi-Fi: network back, IP {b}"),
                            _ => {}
                        }
                        self.net.update(old, new);
                        self.net.set_link(self.station.connected_link());
                        *ip = new;
                    }
                    match (new, no_network_since) {
                        (Some(_), _) => no_network_since = None,
                        (None, None) => no_network_since = Some(std::time::Instant::now()),
                        (None, Some(t))
                            if t.elapsed() >= restart_after && !running_image_unconfirmed() =>
                        {
                            error!(
                                "Wi-Fi: no network for {} min (reason {}); restarting as a last resort",
                                t.elapsed().as_secs() / 60,
                                self.station.last_reason()
                            );
                            // SAFETY: see after_network_restart.
                            unsafe {
                                core::ptr::addr_of_mut!(NET_RESTART_MARK)
                                    .write_volatile(NET_RESTART_MAGIC)
                            };
                            std::thread::sleep(Duration::from_millis(200));
                            esp_idf_svc::hal::reset::restart();
                        }
                        _ => {}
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
            "status: up {} s, ticks {} late>5ms {} max late {} us (last minute {} us) skipped {}, rx {} tx {} retransmits tx {} rx {}, send errors {}, tx queue dropped {} max {} of {} B, log dropped {}, validation timeouts {}; registration {reg}; Wi-Fi power save {}",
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
            st.tx_queue_dropped,
            st.tx_queue_max,
            st.tx_queue_capacity,
            st.log_dropped,
            st.validation_timeouts,
            wifi::power_save_status(),
        );
        if let Some(snap) = &st.snapshot {
            let c = &snap.counters;
            info!(
                "status: {} legs up, {} calls ({} pending), max retransmit queue {}; datagrams {} parse errors {} tokens {} bad tokens {} rate limited {} auth failures {} sources blocked {} (NEWs dropped {}); config problems {}",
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
                c.sources_blocked,
                c.blocked,
                snap.config_problems,
            );
            if let Some(what) = maintenance::current() {
                info!(
                    "status: maintenance: {} in progress{}",
                    what.describe(),
                    if snap.refusing_new {
                        "; new calls and links refused"
                    } else {
                        ""
                    }
                );
            }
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
            .zip(["node", "validate", "register", "dns", "main", "send", "ota"])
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
        info!("status: {}", arp::status());
        sys::log_heap("status");
    }
}
