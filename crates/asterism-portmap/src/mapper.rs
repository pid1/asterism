//! The orchestrator: one mapping of the node's IAX2 UDP port, tried over
//! PCP, then NAT-PMP, then UPnP IGD, renewed at half its lifetime and
//! deleted on [`PortMapper::stop`]. See the crate documentation for the
//! driving loop.

use core::fmt;
use core::net::{Ipv4Addr, SocketAddrV4};

use crate::epoch::{Epoch, Rule};
use crate::upnp::{self, Action, Endpoint, ServiceType, SoapError, SoapOk};
use crate::{natpmp, pcp};

/// Default lease: 2 hours.
pub const DEFAULT_LEASE_SECS: u32 = 7_200;
/// Shortest lease accepted in a [`Config`] (2 minutes).
pub const MIN_LEASE_SECS: u32 = 120;
/// Longest lease accepted in a [`Config`] (7 days, the UPnP IGD:2 limit).
pub const MAX_LEASE_SECS: u32 = 604_800;
/// Shortest wait before a renewal, whatever lifetime the router grants,
/// so a router granting seconds cannot make the node send continuously.
/// With a granted lifetime under a minute the mapping can lapse before the
/// renewal; [`Mapping::expires_at_ms`] still says when it was due to end.
pub const MIN_RENEW_MS: u64 = 30_000;
/// Size of the [`PortMapper`]'s output buffer: the longest message it
/// sends (a SOAP `AddPortMapping` with a [`upnp::MAX_PATH`] path) fits.
pub const OUT_LEN: usize = 1_280;

/// A retransmission schedule: `tries` sends, waiting `initial_ms` after the
/// first and doubling after each one; the attempt has failed when the wait
/// after the last send ends without an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retry {
    /// The wait after the first send, in ms.
    pub initial_ms: u32,
    /// Sends in all (at least 1).
    pub tries: u8,
}

impl Retry {
    /// RFC 6886 section 3.1: 250 ms doubling, 9 tries (127.75 s in all).
    pub const NATPMP: Retry = Retry {
        initial_ms: natpmp::RETRY_INITIAL_MS,
        tries: natpmp::RETRY_TRIES,
    };
    /// RFC 6887 section 8.1.1's initial 3 s, doubling, stopped after 3
    /// tries (21 s in all) so a router without PCP does not hold up the
    /// fallback.
    pub const PCP: Retry = Retry {
        initial_ms: pcp::RETRY_INITIAL_MS,
        tries: 3,
    };
    /// SSDP: 1 s doubling, 3 tries (7 s; the search's MX is 2 s).
    pub const SSDP: Retry = Retry {
        initial_ms: 1_000,
        tries: 3,
    };
    /// Deleting on shutdown: 250 ms doubling, 2 tries (750 ms).
    pub const DELETE: Retry = Retry {
        initial_ms: 250,
        tries: 2,
    };

    /// The wait after send number `sent` (1-based).
    fn wait_after(self, sent: u8) -> u64 {
        u64::from(self.initial_ms) << u32::from(sent.saturating_sub(1)).min(20)
    }

    /// The whole schedule, from the first send to giving up, in ms.
    pub fn total_ms(self) -> u64 {
        (1..=self.tries).map(|n| self.wait_after(n)).sum()
    }
}

/// What the mapper needs from the caller. The feature itself is opt-in:
/// the caller keeps its own on/off setting (off by default, because it
/// changes the router's configuration) and creates a [`PortMapper`] only
/// when it is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// The default gateway (from DHCP). Every request goes to it, and
    /// answers are accepted only from it.
    pub gateway: Ipv4Addr,
    /// The node's own LAN address: the only internal client ever mapped.
    pub lan_addr: Ipv4Addr,
    /// The node's IAX2 UDP port: the only port ever mapped, and the
    /// external port asked for (inbound links need the same port outside).
    pub port: u16,
    /// Lease asked for, in seconds; default [`DEFAULT_LEASE_SECS`]. Must be
    /// within [`MIN_LEASE_SECS`]..=[`MAX_LEASE_SECS`]: never 0, which
    /// means permanent in UPnP.
    pub lease_secs: u32,
    /// The PCP MAP nonce. Must be random (the platform's RNG); this crate
    /// has none.
    pub pcp_nonce: [u8; pcp::NONCE_LEN],
    /// PCP retransmissions.
    pub pcp_retry: Retry,
    /// NAT-PMP retransmissions.
    pub natpmp_retry: Retry,
    /// SSDP search retransmissions.
    pub ssdp_retry: Retry,
    /// Retransmissions of a delete on [`PortMapper::stop`] (PCP, NAT-PMP).
    pub delete_retry: Retry,
    /// How long one HTTP exchange may take before it counts as failed, ms.
    pub http_timeout_ms: u32,
    /// After [`Status::Failed`] or [`Status::NoRouterSupport`], how long to
    /// wait before trying again from the start, ms.
    pub retry_after_failure_ms: u64,
}

impl Config {
    /// The defaults: 2 h lease, the RFC retry schedules, 10 s HTTP timeout,
    /// a fresh try 30 minutes after a failure.
    pub fn new(gateway: Ipv4Addr, lan_addr: Ipv4Addr, port: u16, pcp_nonce: [u8; 12]) -> Self {
        Config {
            gateway,
            lan_addr,
            port,
            lease_secs: DEFAULT_LEASE_SECS,
            pcp_nonce,
            pcp_retry: Retry::PCP,
            natpmp_retry: Retry::NATPMP,
            ssdp_retry: Retry::SSDP,
            delete_retry: Retry::DELETE,
            http_timeout_ms: 10_000,
            retry_after_failure_ms: 30 * 60 * 1000,
        }
    }

    /// Checks the settings.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let unusable = |a: Ipv4Addr| {
            a.is_unspecified() || a.is_broadcast() || a.is_multicast() || a.is_loopback()
        };
        if self.port == 0 {
            return Err(ConfigError::ZeroPort);
        }
        if unusable(self.lan_addr) {
            return Err(ConfigError::BadLanAddr);
        }
        if unusable(self.gateway) {
            return Err(ConfigError::BadGateway);
        }
        if self.gateway == self.lan_addr {
            return Err(ConfigError::GatewayIsSelf);
        }
        if !(MIN_LEASE_SECS..=MAX_LEASE_SECS).contains(&self.lease_secs) {
            return Err(ConfigError::BadLease);
        }
        let retries = [
            self.pcp_retry,
            self.natpmp_retry,
            self.ssdp_retry,
            self.delete_retry,
        ];
        if retries.iter().any(|r| r.tries == 0 || r.initial_ms == 0) || self.http_timeout_ms == 0 {
            return Err(ConfigError::BadRetry);
        }
        Ok(())
    }
}

/// A [`Config`] that cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    /// Port 0.
    ZeroPort,
    /// The LAN address is unspecified, broadcast, multicast or loopback.
    BadLanAddr,
    /// The gateway is unspecified, broadcast, multicast or loopback.
    BadGateway,
    /// The gateway is the node itself.
    GatewayIsSelf,
    /// The lease is outside [`MIN_LEASE_SECS`]..=[`MAX_LEASE_SECS`].
    BadLease,
    /// A retry schedule with no tries or no wait, or a zero HTTP timeout.
    BadRetry,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ConfigError::ZeroPort => "port mapping: port is 0",
            ConfigError::BadLanAddr => "port mapping: unusable LAN address",
            ConfigError::BadGateway => "port mapping: unusable gateway address",
            ConfigError::GatewayIsSelf => "port mapping: gateway is the node itself",
            ConfigError::BadLease => "port mapping: lease out of range",
            ConfigError::BadRetry => "port mapping: empty retry schedule",
        })
    }
}

/// A port mapping protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// Port Control Protocol (RFC 6887).
    Pcp,
    /// NAT Port Mapping Protocol (RFC 6886).
    NatPmp,
    /// UPnP Internet Gateway Device.
    Upnp,
}

impl fmt::Display for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Protocol::Pcp => "PCP",
            Protocol::NatPmp => "NAT-PMP",
            Protocol::Upnp => "UPnP",
        })
    }
}

/// A mapping in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mapping {
    /// How it was made.
    pub protocol: Protocol,
    /// The router's external address, if it told us (UPnP routers whose WAN
    /// link is down answer with none).
    pub external_addr: Option<Ipv4Addr>,
    /// The external port: always the node's own port (a mapping to another
    /// port is deleted and reported as [`FailReason::PortTaken`]).
    pub external_port: u16,
    /// When the router drops it unless renewed, on the caller's clock (ms).
    /// The mapper renews it at half its lifetime.
    pub expires_at_ms: u64,
}

impl Mapping {
    /// The external address is itself private (RFC 1918), shared
    /// (100.64.0.0/10, carrier-grade NAT), link-local or loopback: the
    /// router sits behind another NAT, and the mapping alone will not make
    /// the node reachable from the internet.
    pub fn behind_another_nat(&self) -> bool {
        self.external_addr.is_some_and(|a| {
            let o = a.octets();
            a.is_private()
                || a.is_link_local()
                || a.is_loopback()
                || a.is_unspecified()
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
        })
    }
}

/// Why mapping failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailReason {
    /// The external port is held by another mapping (UPnP 718), or the
    /// router would only give a different external port (which the node
    /// cannot use, so it was deleted at once).
    PortTaken(Protocol),
    /// The UPnP router only supports permanent mappings (725). The node
    /// only makes mappings that expire, so it reports this instead of
    /// retrying with lease 0.
    PermanentLeaseOnly,
    /// A PCP error result.
    Pcp(pcp::ResultCode),
    /// A NAT-PMP error result.
    NatPmp(natpmp::ResultCode),
    /// A UPnP SOAP fault or HTTP error.
    Upnp(SoapError),
    /// The UPnP device description has no WAN connection service.
    UpnpNoWanService,
    /// A UPnP `LOCATION`, `URLBase` or `controlURL` was not an `http://`
    /// URL on the gateway's own address.
    UpnpNotOnGateway,
    /// A UPnP HTTP exchange failed (connection, timeout, unreadable reply).
    UpnpHttp,
    /// A success answer that cannot be right (zero lifetime, no IPv4
    /// external address, another port than asked for internally).
    BadReply(Protocol),
}

impl fmt::Display for FailReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FailReason::PortTaken(p) => write!(f, "{p}: external port taken by another mapping"),
            FailReason::PermanentLeaseOnly => {
                f.write_str("UPnP: router only allows permanent mappings (refused)")
            }
            FailReason::Pcp(c) => write!(f, "PCP: {c}"),
            FailReason::NatPmp(c) => write!(f, "NAT-PMP: {c}"),
            FailReason::Upnp(e) => write!(f, "UPnP: {e}"),
            FailReason::UpnpNoWanService => f.write_str("UPnP: no WAN connection service"),
            FailReason::UpnpNotOnGateway => f.write_str("UPnP: device URL not on the gateway"),
            FailReason::UpnpHttp => f.write_str("UPnP: HTTP exchange failed"),
            FailReason::BadReply(p) => write!(f, "{p}: unusable answer"),
        }
    }
}

/// What the mapper is doing, for status output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Not started, or stopped.
    Off,
    /// Looking for a router that will map the port, with this protocol.
    Trying(Protocol),
    /// The port is mapped.
    Mapped(Mapping),
    /// A router answered but would not map the port. The mapper tries
    /// again after [`Config::retry_after_failure_ms`].
    Failed(FailReason),
    /// Nothing answered PCP, NAT-PMP or UPnP. The mapper tries again after
    /// [`Config::retry_after_failure_ms`].
    NoRouterSupport,
    /// [`PortMapper::stop`] was called and the mapping is being deleted;
    /// [`Status::Off`] once that is done or given up.
    Stopping,
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Status::Off => f.write_str("port mapping off"),
            Status::Trying(p) => write!(f, "port mapping: trying {p}"),
            Status::Mapped(m) => {
                write!(f, "port mapping: {} ", m.protocol)?;
                match m.external_addr {
                    Some(a) => write!(f, "{a}:{}", m.external_port)?,
                    None => write!(f, "(external address unknown):{}", m.external_port)?,
                }
                if m.behind_another_nat() {
                    f.write_str(" (router is behind another NAT)")?;
                }
                Ok(())
            }
            Status::Failed(r) => write!(f, "port mapping failed: {r}"),
            Status::NoRouterSupport => {
                f.write_str("port mapping: router supports none of PCP, NAT-PMP, UPnP")
            }
            Status::Stopping => f.write_str("port mapping: deleting"),
        }
    }
}

/// Something for the caller to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transmit<'a> {
    /// A UDP datagram, from the mapper's UDP socket (bound to the node's
    /// LAN address, any port; not the IAX2 socket). To the gateway's port
    /// 5351, or to the SSDP multicast group.
    Udp {
        /// Destination.
        to: SocketAddrV4,
        /// Payload.
        data: &'a [u8],
    },
    /// One HTTP exchange: connect over TCP to `to`, write `request`, read
    /// until the server closes (or the caller's buffer is full), then call
    /// [`PortMapper::handle_http`] with `id` and the bytes, or with `None`
    /// if connecting, writing or reading failed. `to` is always the
    /// gateway.
    Http {
        /// Pass back to [`PortMapper::handle_http`].
        id: u32,
        /// Destination.
        to: SocketAddrV4,
        /// The whole request.
        request: &'a [u8],
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Off,
    Idle { until: u64 },
    Pcp,
    NatPmpExternal,
    NatPmpMap,
    Ssdp,
    Describe,
    UpnpAdd,
    UpnpExternal,
    Mapped { renew_at: u64 },
    Delete(Protocol),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Out {
    None,
    Udp(SocketAddrV4),
    Http(SocketAddrV4),
}

/// The port mapping state machine. Sans-IO: the caller passes datagrams,
/// HTTP replies and the time in, and sends what [`PortMapper::poll`]
/// returns.
#[derive(Debug, Clone)]
pub struct PortMapper {
    cfg: Config,
    step: Step,
    status: Status,
    /// Sends so far in this step, and when to send again or give up.
    sent: u8,
    next_at: u64,
    renewing: bool,
    /// The failure to report if no later protocol succeeds this round.
    last_failure: Option<FailReason>,
    /// A map request went out with this protocol and no delete since.
    maybe_mapped: Option<Protocol>,
    /// The status to settle on when a delete finishes.
    after_delete: Status,
    mapping: Option<Mapping>,
    natpmp_external: Option<Ipv4Addr>,
    upnp_location: Option<Endpoint>,
    upnp_control: Option<(Endpoint, ServiceType)>,
    pcp_epoch: Epoch,
    natpmp_epoch: Epoch,
    http_id: u32,
    out: Out,
    out_len: usize,
    buf: [u8; OUT_LEN],
}

impl PortMapper {
    /// A mapper for `cfg`, [`Status::Off`] until [`PortMapper::start`].
    pub fn new(cfg: Config) -> Result<Self, ConfigError> {
        cfg.validate()?;
        Ok(PortMapper {
            cfg,
            step: Step::Off,
            status: Status::Off,
            sent: 0,
            next_at: 0,
            renewing: false,
            last_failure: None,
            maybe_mapped: None,
            after_delete: Status::Off,
            mapping: None,
            natpmp_external: None,
            upnp_location: None,
            upnp_control: None,
            pcp_epoch: Epoch::new(),
            natpmp_epoch: Epoch::new(),
            http_id: 0,
            out: Out::None,
            out_len: 0,
            buf: [0; OUT_LEN],
        })
    }

    /// The configuration.
    pub fn config(&self) -> &Config {
        &self.cfg
    }

    /// The current status.
    pub fn status(&self) -> Status {
        self.status
    }

    /// Starts mapping (PCP first). Does nothing unless the mapper is
    /// [`Status::Off`].
    pub fn start(&mut self, now_ms: u64) {
        if self.step == Step::Off {
            self.begin(now_ms);
        }
    }

    /// Stops: deletes the mapping if one was made or may have been made,
    /// then settles on [`Status::Off`]. Keep calling [`PortMapper::poll`]
    /// until [`PortMapper::next_timeout`] is `None` to send the delete;
    /// it gives up after [`Config::delete_retry`] (PCP, NAT-PMP) or
    /// [`Config::http_timeout_ms`] (UPnP).
    pub fn stop(&mut self, now_ms: u64) {
        match self.step {
            Step::Off => return,
            Step::Delete(_) => {
                // Already deleting (a wrong-port mapping): end Off.
                self.after_delete = Status::Off;
                self.status = Status::Stopping;
                return;
            }
            _ => {}
        }
        self.renewing = false;
        self.mapping = None;
        match self.maybe_mapped {
            Some(p) if p != Protocol::Upnp || self.upnp_control.is_some() => {
                self.after_delete = Status::Off;
                self.enter(Step::Delete(p), now_ms);
            }
            _ => self.go_off(),
        }
    }

    /// When [`PortMapper::poll`] next needs calling (caller's clock, ms),
    /// unless a datagram or HTTP reply comes first; `None` when off.
    pub fn next_timeout(&self) -> Option<u64> {
        match self.step {
            Step::Off => None,
            Step::Idle { until } => Some(until),
            Step::Mapped { renew_at } => Some(renew_at),
            _ => Some(self.next_at),
        }
    }

    /// Runs timers and returns the next thing to send, if any. Call it
    /// after every other call and at [`PortMapper::next_timeout`], until it
    /// returns `None`.
    pub fn poll(&mut self, now_ms: u64) -> Option<Transmit<'_>> {
        if self.out == Out::None {
            self.advance(now_ms);
        }
        let out = core::mem::replace(&mut self.out, Out::None);
        let data = &self.buf[..self.out_len];
        match out {
            Out::None => None,
            Out::Udp(to) => Some(Transmit::Udp { to, data }),
            Out::Http(to) => Some(Transmit::Http {
                id: self.http_id,
                to,
                request: data,
            }),
        }
    }

    /// A datagram arrived on the mapper's UDP socket (or on a socket
    /// listening for announcements on 224.0.0.1:5350). Anything not from
    /// the gateway is ignored.
    pub fn handle_udp(&mut self, now_ms: u64, from: SocketAddrV4, data: &[u8]) {
        if *from.ip() != self.cfg.gateway {
            return;
        }
        if from.port() == natpmp::SERVER_PORT {
            match data.first() {
                Some(&pcp::VERSION) => self.on_pcp(now_ms, data),
                Some(&natpmp::VERSION) if self.step == Step::Pcp => self.on_pcp(now_ms, data),
                Some(&natpmp::VERSION) => self.on_natpmp(now_ms, data),
                Some(_) if self.step == Step::Pcp => self.on_pcp(now_ms, data),
                _ => {}
            }
        } else if self.step == Step::Ssdp {
            self.on_ssdp(now_ms, data);
        }
    }

    /// The reply to [`Transmit::Http`] number `id`: the bytes read
    /// (changed in place while decoding), or `None` if the exchange
    /// failed. Stale ids are ignored.
    pub fn handle_http(&mut self, now_ms: u64, id: u32, response: Option<&mut [u8]>) {
        let in_http = matches!(
            self.step,
            Step::Describe | Step::UpnpAdd | Step::UpnpExternal | Step::Delete(Protocol::Upnp)
        );
        if id != self.http_id || !in_http || self.sent == 0 {
            return;
        }
        let parsed = response.and_then(|b| upnp::parse_http_response(b).ok());
        let Some(resp) = parsed else {
            self.http_failed(now_ms);
            return;
        };
        match self.step {
            Step::Describe => {
                let Some(loc) = self.upnp_location else {
                    return self.http_failed(now_ms);
                };
                let url = upnp::HttpUrl {
                    host: loc.host,
                    port: loc.port,
                    path: loc.path.as_str(),
                };
                let Some(svc) = upnp::find_wan_service(resp.body) else {
                    return self.fail(now_ms, FailReason::UpnpNoWanService);
                };
                match upnp::resolve_control_url(&url, &svc) {
                    Ok(ep) if ep.host == self.cfg.gateway => {
                        self.upnp_control = Some((ep, svc.service));
                        self.enter(Step::UpnpAdd, now_ms);
                    }
                    _ => self.fail(now_ms, FailReason::UpnpNotOnGateway),
                }
            }
            Step::UpnpAdd => match upnp::parse_soap_response(&resp, &self.add_action()) {
                Ok(_) => self.enter(Step::UpnpExternal, now_ms),
                Err(SoapError::Fault {
                    code: Some(upnp::ERR_CONFLICT_IN_MAPPING_ENTRY),
                }) => {
                    self.maybe_mapped = None;
                    self.fail_now(now_ms, FailReason::PortTaken(Protocol::Upnp));
                }
                Err(SoapError::Fault {
                    code: Some(upnp::ERR_ONLY_PERMANENT_LEASES),
                }) => {
                    self.maybe_mapped = None;
                    self.fail_now(now_ms, FailReason::PermanentLeaseOnly);
                }
                Err(e) => {
                    self.maybe_mapped = None;
                    self.fail(now_ms, FailReason::Upnp(e));
                }
            },
            Step::UpnpExternal => {
                let addr = match upnp::parse_soap_response(&resp, &Action::GetExternalIpAddress) {
                    Ok(SoapOk::ExternalAddress(a)) => a,
                    _ => None,
                };
                self.mapped(
                    now_ms,
                    Protocol::Upnp,
                    addr,
                    self.cfg.port,
                    self.cfg.lease_secs,
                );
            }
            Step::Delete(_) => self.delete_done(now_ms),
            _ => {}
        }
    }

    // ------------------------------------------------------------------

    fn begin(&mut self, now_ms: u64) {
        self.renewing = false;
        self.mapping = None;
        self.last_failure = None;
        self.natpmp_external = None;
        self.upnp_location = None;
        self.upnp_control = None;
        self.enter(Step::Pcp, now_ms);
    }

    fn go_off(&mut self) {
        self.step = Step::Off;
        self.status = Status::Off;
        self.out = Out::None;
        self.renewing = false;
        self.mapping = None;
    }

    fn enter(&mut self, step: Step, now_ms: u64) {
        self.step = step;
        self.sent = 0;
        self.next_at = now_ms;
        self.out = Out::None;
        let trying = match step {
            Step::Pcp => Some(Protocol::Pcp),
            Step::NatPmpExternal | Step::NatPmpMap => Some(Protocol::NatPmp),
            Step::Ssdp | Step::Describe | Step::UpnpAdd | Step::UpnpExternal => {
                Some(Protocol::Upnp)
            }
            _ => None,
        };
        if let Some(p) = trying {
            if !self.renewing {
                self.status = Status::Trying(p);
            }
        }
        if let Step::Delete(_) = step {
            self.status = Status::Stopping;
        }
    }

    fn retry(&self) -> Retry {
        match self.step {
            Step::Pcp => self.cfg.pcp_retry,
            Step::NatPmpExternal | Step::NatPmpMap => self.cfg.natpmp_retry,
            Step::Ssdp => self.cfg.ssdp_retry,
            Step::Delete(Protocol::Pcp | Protocol::NatPmp) => self.cfg.delete_retry,
            // One HTTP exchange per step, bounded by the HTTP timeout.
            _ => Retry {
                initial_ms: self.cfg.http_timeout_ms,
                tries: 1,
            },
        }
    }

    fn advance(&mut self, now: u64) {
        match self.step {
            Step::Off => {}
            Step::Idle { until } => {
                if now >= until {
                    self.begin(now);
                    self.advance(now);
                }
            }
            Step::Mapped { renew_at } => {
                if now >= renew_at {
                    self.renew(now);
                    self.advance(now);
                }
            }
            _ => {
                if now < self.next_at {
                    return;
                }
                let r = self.retry();
                if self.sent >= r.tries {
                    self.timed_out(now);
                    // The next step may send at once.
                    if self.out == Out::None {
                        self.advance(now);
                    }
                    return;
                }
                self.sent += 1;
                self.next_at = now + r.wait_after(self.sent);
                self.build();
            }
        }
    }

    fn gw(&self, port: u16) -> SocketAddrV4 {
        SocketAddrV4::new(self.cfg.gateway, port)
    }

    fn pcp_request(&self, lifetime_secs: u32) -> [u8; pcp::MAP_REQUEST_LEN] {
        pcp::encode_map(&pcp::MapRequest {
            client_addr: self.cfg.lan_addr,
            nonce: self.cfg.pcp_nonce,
            internal_port: self.cfg.port,
            suggested_external_port: self.cfg.port,
            suggested_external_addr: Ipv4Addr::UNSPECIFIED,
            lifetime_secs,
        })
    }

    fn add_action(&self) -> Action {
        Action::AddPortMapping {
            external_port: self.cfg.port,
            internal_port: self.cfg.port,
            internal_client: self.cfg.lan_addr,
            lease_secs: self.cfg.lease_secs,
        }
    }

    fn put_udp(&mut self, to: SocketAddrV4, data: &[u8]) {
        self.buf[..data.len()].copy_from_slice(data);
        self.out_len = data.len();
        self.out = Out::Udp(to);
    }

    fn put_http(&mut self, action: Option<Action>) {
        let built = match (action, self.upnp_control) {
            (None, _) => self.upnp_location.and_then(|loc| {
                upnp::encode_get(&mut self.buf, &loc)
                    .ok()
                    .map(|n| (n, loc.addr()))
            }),
            (Some(a), Some((ep, svc))) => upnp::encode_soap(&mut self.buf, &ep, svc, &a)
                .ok()
                .map(|n| (n, ep.addr())),
            (Some(_), None) => None,
        };
        match built {
            Some((n, to)) => {
                self.http_id = self.http_id.wrapping_add(1);
                self.out_len = n;
                self.out = Out::Http(to);
            }
            // Cannot happen with a parsed endpoint (OUT_LEN covers the
            // longest request); treat as a failed exchange at the timeout.
            None => self.out = Out::None,
        }
    }

    fn build(&mut self) {
        let server = self.gw(natpmp::SERVER_PORT);
        match self.step {
            Step::Pcp => {
                self.maybe_mapped = Some(Protocol::Pcp);
                let m = self.pcp_request(self.cfg.lease_secs);
                self.put_udp(server, &m);
            }
            Step::NatPmpExternal => {
                self.put_udp(server, &natpmp::encode_external_address_request());
            }
            Step::NatPmpMap => {
                self.maybe_mapped = Some(Protocol::NatPmp);
                let m = natpmp::encode_map_udp(self.cfg.port, self.cfg.port, self.cfg.lease_secs);
                self.put_udp(server, &m);
            }
            Step::Ssdp => self.put_udp(upnp::SSDP_ADDR, upnp::MSEARCH.as_bytes()),
            Step::Describe => self.put_http(None),
            Step::UpnpAdd => {
                self.maybe_mapped = Some(Protocol::Upnp);
                self.put_http(Some(self.add_action()));
            }
            Step::UpnpExternal => self.put_http(Some(Action::GetExternalIpAddress)),
            Step::Delete(Protocol::Pcp) => {
                let m = self.pcp_request(0);
                self.put_udp(server, &m);
            }
            Step::Delete(Protocol::NatPmp) => {
                self.put_udp(server, &natpmp::encode_delete_udp(self.cfg.port));
            }
            Step::Delete(Protocol::Upnp) => self.put_http(Some(Action::DeletePortMapping {
                external_port: self.cfg.port,
            })),
            Step::Off | Step::Idle { .. } | Step::Mapped { .. } => {}
        }
    }

    fn timed_out(&mut self, now: u64) {
        match self.step {
            Step::Delete(_) => self.delete_done(now),
            Step::UpnpExternal => self.mapped(
                now,
                Protocol::Upnp,
                None,
                self.cfg.port,
                self.cfg.lease_secs,
            ),
            Step::Describe | Step::UpnpAdd => self.http_failed(now),
            _ if self.renewing => self.begin(now),
            Step::Pcp => self.enter(Step::NatPmpExternal, now),
            Step::NatPmpExternal | Step::NatPmpMap => self.enter(Step::Ssdp, now),
            _ => self.finish_round(now),
        }
    }

    fn http_failed(&mut self, now: u64) {
        match self.step {
            Step::Delete(_) => self.delete_done(now),
            Step::UpnpExternal => self.mapped(
                now,
                Protocol::Upnp,
                None,
                self.cfg.port,
                self.cfg.lease_secs,
            ),
            _ if self.renewing => self.begin(now),
            _ => self.fail(now, FailReason::UpnpHttp),
        }
    }

    /// Records `reason` and moves on to the next protocol (or ends the
    /// round after UPnP).
    fn fail(&mut self, now: u64, reason: FailReason) {
        self.last_failure = Some(reason);
        self.renewing = false;
        self.mapping = None;
        match self.step {
            Step::Pcp => self.enter(Step::NatPmpExternal, now),
            Step::NatPmpExternal | Step::NatPmpMap => self.enter(Step::Ssdp, now),
            _ => self.finish_round(now),
        }
    }

    /// Ends the round with `reason`: no other protocol would do better.
    fn fail_now(&mut self, now: u64, reason: FailReason) {
        self.last_failure = Some(reason);
        self.finish_round(now);
    }

    fn finish_round(&mut self, now: u64) {
        self.renewing = false;
        self.mapping = None;
        self.status = match self.last_failure {
            Some(r) => Status::Failed(r),
            None => Status::NoRouterSupport,
        };
        self.out = Out::None;
        self.step = Step::Idle {
            until: now.saturating_add(self.cfg.retry_after_failure_ms),
        };
    }

    fn delete_done(&mut self, now: u64) {
        self.maybe_mapped = None;
        self.mapping = None;
        self.out = Out::None;
        match self.after_delete {
            Status::Off => self.go_off(),
            s => {
                self.status = s;
                self.step = Step::Idle {
                    until: now.saturating_add(self.cfg.retry_after_failure_ms),
                };
            }
        }
    }

    fn renew(&mut self, now: u64) {
        let Some(m) = self.mapping else {
            return self.begin(now);
        };
        self.renewing = true;
        let step = match m.protocol {
            Protocol::Pcp => Step::Pcp,
            Protocol::NatPmp => Step::NatPmpExternal,
            Protocol::Upnp if self.upnp_control.is_some() => Step::UpnpAdd,
            Protocol::Upnp => return self.begin(now),
        };
        self.enter(step, now);
    }

    fn mapped(
        &mut self,
        now: u64,
        protocol: Protocol,
        external_addr: Option<Ipv4Addr>,
        port: u16,
        granted: u32,
    ) {
        let renew_secs = granted.min(self.cfg.lease_secs) / 2;
        let renew_ms = (u64::from(renew_secs) * 1000).max(MIN_RENEW_MS);
        let m = Mapping {
            protocol,
            external_addr,
            external_port: port,
            expires_at_ms: now.saturating_add(u64::from(granted) * 1000),
        };
        self.mapping = Some(m);
        self.maybe_mapped = Some(protocol);
        self.renewing = false;
        self.last_failure = None;
        self.status = Status::Mapped(m);
        self.out = Out::None;
        self.step = Step::Mapped {
            renew_at: now.saturating_add(renew_ms),
        };
    }

    /// A mapping on the wrong external port: delete it, then report.
    fn wrong_port(&mut self, now: u64, protocol: Protocol) {
        self.renewing = false;
        self.mapping = None;
        self.last_failure = Some(FailReason::PortTaken(protocol));
        self.after_delete = Status::Failed(FailReason::PortTaken(protocol));
        self.enter(Step::Delete(protocol), now);
        self.status = Status::Failed(FailReason::PortTaken(protocol));
    }

    fn on_pcp(&mut self, now: u64, data: &[u8]) {
        let Ok(resp) = pcp::parse_response(data) else {
            return;
        };
        match resp {
            pcp::Response::UnsupportedVersion { .. } => {
                if self.step == Step::Pcp {
                    // Version negotiation (RFC 6887 section 9): this
                    // gateway speaks NAT-PMP at most. Nothing was mapped.
                    self.maybe_mapped = None;
                    self.renewing = false;
                    self.enter(Step::NatPmpExternal, now);
                }
            }
            pcp::Response::V2 {
                opcode: pcp::OPCODE_ANNOUNCE,
                epoch,
                ..
            } => {
                self.pcp_epoch.observe(Rule::Pcp, epoch, now);
                // Section 14.1.3: the server restarted; re-create at once.
                if matches!(
                    self.mapping,
                    Some(Mapping {
                        protocol: Protocol::Pcp,
                        ..
                    })
                ) && matches!(self.step, Step::Mapped { .. })
                {
                    self.renew(now);
                }
            }
            pcp::Response::V2 {
                opcode: pcp::OPCODE_MAP,
                result,
                lifetime_secs,
                epoch,
                map,
            } => {
                let ours = |m: &pcp::MapResponse| {
                    m.nonce == self.cfg.pcp_nonce
                        && m.protocol == pcp::PROTOCOL_UDP
                        && m.internal_port == self.cfg.port
                };
                if map.as_ref().is_some_and(|m| !ours(m)) {
                    return;
                }
                match self.step {
                    Step::Pcp => {}
                    Step::Delete(Protocol::Pcp) => return self.delete_done(now),
                    _ => return,
                }
                self.pcp_epoch.observe(Rule::Pcp, epoch, now);
                if result != pcp::ResultCode::Success {
                    self.maybe_mapped = None;
                    return self.fail(now, FailReason::Pcp(result));
                }
                let Some(m) = map else {
                    return;
                };
                let Some(ext) = m.external_ipv4().filter(|_| lifetime_secs > 0) else {
                    return self.fail(now, FailReason::BadReply(Protocol::Pcp));
                };
                if m.external_port != self.cfg.port {
                    return self.wrong_port(now, Protocol::Pcp);
                }
                self.mapped(
                    now,
                    Protocol::Pcp,
                    Some(ext),
                    m.external_port,
                    lifetime_secs,
                );
            }
            pcp::Response::V2 { .. } => {}
        }
    }

    fn on_natpmp(&mut self, now: u64, data: &[u8]) {
        let Ok(resp) = natpmp::parse_response(data) else {
            return;
        };
        if let Some(e) = resp.epoch {
            let lost = self.natpmp_epoch.observe(Rule::NatPmp, e, now);
            let mapped_here = matches!(self.step, Step::Mapped { .. })
                && matches!(
                    self.mapping,
                    Some(Mapping {
                        protocol: Protocol::NatPmp,
                        ..
                    })
                );
            if mapped_here {
                // An unsolicited announcement: the external address may
                // have changed, and a restarted gateway forgot the mapping.
                if let (natpmp::Body::ExternalAddress(a), Some(m)) =
                    (resp.body, self.mapping.as_mut())
                {
                    m.external_addr = Some(a);
                    self.status = Status::Mapped(*m);
                }
                if lost {
                    self.renew(now);
                }
                return;
            }
        }
        match (self.step, resp.op) {
            (Step::NatPmpExternal, natpmp::OP_EXTERNAL_ADDRESS) => match resp.body {
                natpmp::Body::ExternalAddress(a) => {
                    self.natpmp_external = Some(a);
                    self.enter(Step::NatPmpMap, now);
                }
                _ => self.fail(now, FailReason::NatPmp(resp.result)),
            },
            (Step::NatPmpMap, natpmp::OP_MAP_UDP) => match resp.body {
                natpmp::Body::MapUdp {
                    internal_port,
                    external_port,
                    lifetime_secs,
                } => {
                    if internal_port != self.cfg.port {
                        return; // not ours
                    }
                    if lifetime_secs == 0 {
                        return self.fail(now, FailReason::BadReply(Protocol::NatPmp));
                    }
                    if external_port != self.cfg.port {
                        return self.wrong_port(now, Protocol::NatPmp);
                    }
                    let ext = self.natpmp_external;
                    self.mapped(now, Protocol::NatPmp, ext, external_port, lifetime_secs);
                }
                _ => {
                    self.maybe_mapped = None;
                    self.fail(now, FailReason::NatPmp(resp.result));
                }
            },
            (Step::Delete(Protocol::NatPmp), natpmp::OP_MAP_UDP) => self.delete_done(now),
            _ => {}
        }
    }

    fn on_ssdp(&mut self, now: u64, data: &[u8]) {
        match upnp::parse_ssdp_response(data) {
            Ok(url) if url.host == self.cfg.gateway => {
                self.upnp_location = Some(Endpoint::from(url));
                self.enter(Step::Describe, now);
            }
            Ok(_) | Err(upnp::SsdpError::BadLocation(_)) => {
                self.last_failure = Some(FailReason::UpnpNotOnGateway);
            }
            Err(_) => {}
        }
    }
}
