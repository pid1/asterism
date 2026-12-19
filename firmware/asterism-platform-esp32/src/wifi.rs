//! Wi-Fi station: join, power save off, reconnect. The SSID and passphrase
//! are never logged.

use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context};
use esp_idf_svc::eventloop::{EspSubscription, EspSystemEventLoop, System};
use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sys;
use esp_idf_svc::wifi::{
    AuthMethod, BlockingWifi, ClientConfiguration, Configuration, EspWifi, WifiEvent,
};
use log::{info, warn};

/// The station.
pub struct Station {
    wifi: BlockingWifi<EspWifi<'static>>,
    _sub: EspSubscription<'static, System>,
    /// Reconnect attempts since the network was last up, the next one's
    /// earliest time, when the network went, and the last summary line.
    failures: u32,
    next_try: Option<Instant>,
    down_since: Option<Instant>,
    last_summary: Option<Instant>,
}

/// Reconnect backoff: the first retries 10 s apart, doubling to 5 min.
const RETRY_FIRST: Duration = Duration::from_secs(10);
const RETRY_MAX: Duration = Duration::from_secs(5 * 60);
/// Each failure is logged for the first few; after that one summary line
/// every 10 minutes, so an outage does not fill the log.
const LOG_EACH_FIRST: u32 = 3;
const SUMMARY_EVERY: Duration = Duration::from_secs(10 * 60);

/// The reason code of the last disconnect, 0 while associated (or before
/// any attempt), from the driver's events; the driver's own log is kept to
/// errors. One station per board, so one value.
static LAST_REASON: AtomicU16 = AtomicU16::new(0);

/// Whether the network is simply not there: the access point was not found,
/// or stopped answering. Not a wrong passphrase or a DHCP problem, which a
/// broken image could cause. The update self-test does not count this time.
pub fn network_absent() -> bool {
    matches!(LAST_REASON.load(Ordering::Relaxed), 4 | 200 | 201)
}

/// A Wi-Fi disconnect reason code (IEEE 802.11 and ESP-IDF's own), in
/// words for the log. Never includes the SSID.
pub fn reason_text(code: u16) -> &'static str {
    match code {
        // 2 (AUTH_EXPIRE) is also what a station sees when its access point
        // disappears, as a phone hotspot does when it is switched off.
        2 => "the access point stopped answering (authentication expired)",
        15 | 204 => "the passphrase was rejected (or the handshake timed out)",
        3 | 8 => "the access point ended the connection",
        4 | 200 => "the access point stopped answering (beacon timeout)",
        6 | 7 => "the access point does not know this station",
        201 => "the network was not found",
        202 => "authentication failed",
        203 => "association failed",
        205 => "the connection failed",
        _ => "other",
    }
}

impl Station {
    /// Starts the station and tries to join the network once, waiting for a
    /// DHCP lease. Not joining is not an error (the board starts anyway and
    /// [`Station::keep_up`] retries); only a driver failure is.
    pub fn join(
        modem: Modem<'static>,
        sys_loop: EspSystemEventLoop,
        nvs: EspDefaultNvsPartition,
        ssid: &str,
        pass: &str,
    ) -> anyhow::Result<Self> {
        // ESP-IDF's Wi-Fi driver logs the SSID at INFO and the passphrase
        // length in a WARN, so keep its tag to errors.
        // SAFETY: a static NUL-terminated tag and a valid level.
        unsafe { sys::esp_log_level_set(c"wifi".as_ptr(), sys::esp_log_level_t_ESP_LOG_ERROR) };

        let mut wifi = BlockingWifi::wrap(
            EspWifi::new(modem, sys_loop.clone(), Some(nvs))?,
            sys_loop.clone(),
        )?;
        let auth_method = if pass.is_empty() {
            AuthMethod::None
        } else {
            AuthMethod::WPA2Personal // the minimum accepted; WPA3 networks also match
        };
        wifi.set_configuration(&Configuration::Client(ClientConfiguration {
            ssid: ssid
                .try_into()
                .map_err(|_| anyhow!("SSID longer than 32 bytes"))?,
            password: pass
                .try_into()
                .map_err(|_| anyhow!("passphrase longer than 64 bytes"))?,
            auth_method,
            ..Default::default()
        }))?;

        // The reason for each disconnect, for the log (the SSID in the event
        // is never read).
        let sub = sys_loop.subscribe::<WifiEvent, _>(move |e| match e {
            WifiEvent::StaDisconnected(d) => LAST_REASON.store(d.reason(), Ordering::Relaxed),
            WifiEvent::StaConnected(_) => LAST_REASON.store(0, Ordering::Relaxed),
            _ => {}
        })?;
        info!("Wi-Fi: starting (credentials from NVS)");
        wifi.start()?;
        if force_power_save_off() {
            info!("Wi-Fi: power save off (WIFI_PS_NONE)");
        }
        let mut st = Station {
            wifi,
            _sub: sub,
            failures: 0,
            next_try: None,
            down_since: None,
            last_summary: None,
        };
        // A board that cannot join now (router off, wrong passphrase) still
        // starts, and `keep_up` keeps trying: no restart loop.
        if let Err(e) = st.connect() {
            warn!("Wi-Fi: not connected at start ({e:#}); retrying in the background");
        }
        Ok(st)
    }

    /// The last disconnect reason, as "code (words)", or "none".
    pub fn last_reason(&self) -> String {
        match LAST_REASON.load(Ordering::Relaxed) {
            0 => "none".into(),
            c => format!("{c} ({})", reason_text(c)),
        }
    }

    fn connect(&mut self) -> anyhow::Result<()> {
        if let Err(e) = self.wifi.connect() {
            return Err(e).context(format!(
                "Wi-Fi association failed, reason {}",
                self.last_reason()
            ));
        }
        self.wifi.wait_netif_up().context("no DHCP lease")?;
        let ip = self.wifi.wifi().sta_netif().get_ip_info()?;
        info!(
            "Wi-Fi: connected, IP {} gateway {}",
            ip.ip, ip.subnet.gateway
        );
        Ok(())
    }

    /// The station's IPv4 address.
    pub fn ip(&self) -> Option<Ipv4Addr> {
        self.wifi
            .wifi()
            .sta_netif()
            .get_ip_info()
            .ok()
            .map(|i| i.ip)
    }

    /// The station's address and its gateway while it is connected and has
    /// a lease.
    pub fn connected_link(&self) -> Option<(Ipv4Addr, Ipv4Addr)> {
        let ip = self.connected_ip()?;
        let gw = self
            .wifi
            .wifi()
            .sta_netif()
            .get_ip_info()
            .ok()?
            .subnet
            .gateway;
        (!gw.is_unspecified()).then_some((ip, gw))
    }

    /// The station's IPv4 address while it is connected and has a lease
    /// (associated with no address yet is `None`, not 0.0.0.0).
    pub fn connected_ip(&self) -> Option<Ipv4Addr> {
        if self.wifi.is_connected().unwrap_or(false) {
            self.ip().filter(|ip| !ip.is_unspecified())
        } else {
            None
        }
    }

    /// Reconnects if the link dropped. Call now and then from a thread that
    /// may block.
    pub fn keep_up(&mut self) {
        // The power-save rule is checked on every call, not trusted from
        // start-up: anything that switches it back on is put right and
        // logged.
        if power_save_off() != Some(true) && force_power_save_off() {
            warn!("Wi-Fi: power save had been switched on; switched off again");
        }
        let associated = self.wifi.is_connected().unwrap_or(false);
        if associated && self.connected_ip().is_some() {
            if let Some(t) = self.down_since.take() {
                info!(
                    "Wi-Fi: back after {} s and {} attempt(s)",
                    t.elapsed().as_secs(),
                    self.failures
                );
            }
            self.failures = 0;
            self.next_try = None;
            self.last_summary = None;
            return;
        }
        let now = Instant::now();
        self.down_since.get_or_insert(now);
        if self.next_try.is_some_and(|t| now < t) {
            return;
        }
        let loud = self.failures < LOG_EACH_FIRST;
        if associated {
            // Joined, but no address: the access point's DHCP is not
            // answering. Start over rather than wait on it forever.
            if loud {
                warn!("Wi-Fi: associated but no address; reconnecting");
            }
            let _ = self.wifi.disconnect();
        } else if loud {
            warn!(
                "Wi-Fi: link down (reason {}), reconnecting",
                self.last_reason()
            );
        }
        if let Err(e) = self.connect() {
            self.failures = self.failures.saturating_add(1);
            let wait = RETRY_FIRST
                .saturating_mul(1u32 << self.failures.saturating_sub(1).min(5))
                .min(RETRY_MAX);
            self.next_try = Some(Instant::now() + wait);
            if loud {
                warn!(
                    "Wi-Fi: reconnect failed: {e:#}; next try in {} s",
                    wait.as_secs()
                );
                if self.failures == LOG_EACH_FIRST {
                    info!("Wi-Fi: still trying; a summary every 10 min from now on");
                    self.last_summary = Some(Instant::now());
                }
            } else if self
                .last_summary
                .is_none_or(|t| t.elapsed() >= SUMMARY_EVERY)
            {
                self.last_summary = Some(Instant::now());
                let down = self.down_since.map_or(0, |t| t.elapsed().as_secs() / 60);
                warn!(
                    "Wi-Fi: still down after {down} min and {} attempts (last reason {}); next try in {} s",
                    self.failures,
                    self.last_reason(),
                    wait.as_secs()
                );
            }
        }
    }
}

/// Whether Wi-Fi power save is off, as the driver reports it: `Some(true)`
/// for `WIFI_PS_NONE`, `Some(false)` for any power-save mode, `None` if the
/// driver could not be asked (not started).
///
/// Power saving of any kind is off on Asterism boards (AGENTS.md): modem
/// sleep holds received frames at the access point for up to a DTIM period,
/// which delays call setup and would wreck 20 ms audio.
pub fn power_save_off() -> Option<bool> {
    let mut mode: sys::wifi_ps_type_t = 0;
    // SAFETY: plain query with a valid out-pointer.
    let r = unsafe { sys::esp_wifi_get_ps(&mut mode) };
    (r == sys::ESP_OK).then_some(mode == sys::wifi_ps_type_t_WIFI_PS_NONE)
}

/// Turns Wi-Fi power save off and checks that it took. Logs a warning, and
/// returns false, if it did not; the status line shows the state either way.
pub fn force_power_save_off() -> bool {
    // SAFETY: plain call; the driver is started before this is used.
    let r = unsafe { sys::esp_wifi_set_ps(sys::wifi_ps_type_t_WIFI_PS_NONE) };
    let off = power_save_off() == Some(true);
    if r != sys::ESP_OK || !off {
        warn!("Wi-Fi: could not turn power save off (error {r}); the board must run with it off");
    }
    r == sys::ESP_OK && off
}

/// The power-save state in words, for the status line.
pub fn power_save_status() -> &'static str {
    match power_save_off() {
        Some(true) => "off",
        Some(false) => "ON (must be off)",
        None => "unknown",
    }
}
