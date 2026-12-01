//! Wi-Fi station: join, power save off, reconnect. The SSID and passphrase
//! are never logged.

use std::net::Ipv4Addr;

use anyhow::{anyhow, Context};
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sys;
use esp_idf_svc::wifi::{AuthMethod, BlockingWifi, ClientConfiguration, Configuration, EspWifi};
use log::{info, warn};

/// The station.
pub struct Station {
    wifi: BlockingWifi<EspWifi<'static>>,
}

impl Station {
    /// Joins the network and waits for a DHCP lease.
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

        let mut wifi =
            BlockingWifi::wrap(EspWifi::new(modem, sys_loop.clone(), Some(nvs))?, sys_loop)?;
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

        info!("Wi-Fi: starting (credentials from NVS)");
        wifi.start()?;
        if force_power_save_off() {
            info!("Wi-Fi: power save off (WIFI_PS_NONE)");
        }
        let mut st = Station { wifi };
        st.connect()?;
        Ok(st)
    }

    fn connect(&mut self) -> anyhow::Result<()> {
        self.wifi.connect().context("Wi-Fi association failed")?;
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

    /// The station's IPv4 address while it is connected.
    pub fn connected_ip(&self) -> Option<Ipv4Addr> {
        if self.wifi.is_connected().unwrap_or(false) {
            self.ip()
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
        if self.wifi.is_connected().unwrap_or(false) {
            return;
        }
        warn!("Wi-Fi: link down, reconnecting");
        if let Err(e) = self.connect() {
            warn!("Wi-Fi: reconnect failed: {e:#}");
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
