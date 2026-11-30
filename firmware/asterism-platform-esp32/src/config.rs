//! Device configuration, read at boot from NVS (namespace [`NAMESPACE`]).
//!
//! The firmware image holds no credentials: `firmware/tools/provision.py`
//! writes them into the `nvs` partition at flash time. NVS is not encrypted
//! yet, so anyone with the board can read them back.
//!
//! Secrets (`wifi_pass`, `node_password`, `test_client_secret`) never appear
//! in `Debug` output or logs.

use core::fmt;

use asterism_core::lookup::{parse_node_table, StaticLookup, TableError};
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use esp_idf_svc::sys::{EspError, ESP_ERR_NVS_NOT_FOUND};

/// NVS namespace holding the configuration.
pub const NAMESPACE: &str = "asterism";
/// IAX2 port when `iax_port` is not set.
pub const DEFAULT_IAX_PORT: u16 = 4569;
/// Most entries in the `nodes` table (the owner's own nodes, not a
/// directory).
pub const MAX_NODE_TABLE: usize = 16;

/// What the board needs to run as a node.
#[derive(Clone, Default)]
pub struct DeviceConfig {
    /// Wi-Fi network name.
    pub wifi_ssid: Option<String>,
    /// Wi-Fi passphrase; empty for an open network. Secret.
    pub wifi_pass: Option<String>,
    /// This node's number.
    pub node_number: Option<String>,
    /// Node password for registration. Secret. `None`: run unregistered.
    pub node_password: Option<String>,
    /// IAX2 UDP port.
    pub iax_port: u16,
    /// Owner's callsign (optional, not used yet).
    pub callsign: Option<String>,
    /// Username of a LAN test client (`iaxclient` auth).
    pub test_client_user: Option<String>,
    /// That client's secret. Secret.
    pub test_client_secret: Option<String>,
    /// The test client may run DTMF commands (default false).
    pub test_may_command: bool,
    /// `link_allowlist`: if set, the only node numbers that may be linked,
    /// outbound or inbound. `None`: no restriction.
    pub link_allowlist: Option<Vec<String>>,
    /// Add a local echo leg (test only).
    pub echo_test: bool,
    /// `nodes`: static node table, consulted before DNS (owner's own nodes
    /// on the LAN). Empty when unset.
    pub nodes: StaticLookup,
    /// `nodes` as read, when it could not be parsed ([`DeviceConfig::check`]
    /// refuses to start with it). Never logged: only the error is.
    pub nodes_error: Option<TableError>,
    /// `dns_domain`: zone for node records (default
    /// `nodes.allstarlink.org`).
    pub dns_domain: Option<String>,
    /// `allow_same_nat`: accept a LAN source for a node registered at this
    /// node's own public address (default true).
    pub allow_same_nat: bool,
}

impl fmt::Debug for DeviceConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let set = |o: &Option<String>| if o.is_some() { "set" } else { "unset" };
        f.debug_struct("DeviceConfig")
            .field("wifi_ssid", &set(&self.wifi_ssid))
            .field("wifi_pass", &set(&self.wifi_pass))
            .field("node_number", &self.node_number)
            .field("node_password", &set(&self.node_password))
            .field("iax_port", &self.iax_port)
            .field("callsign", &set(&self.callsign))
            .field("test_client_user", &self.test_client_user)
            .field("test_client_secret", &set(&self.test_client_secret))
            .field("test_may_command", &self.test_may_command)
            .field("link_allowlist", &self.link_allowlist)
            .field("echo_test", &self.echo_test)
            .field(
                "nodes",
                &self.nodes.iter().map(|(n, _)| n).collect::<Vec<_>>(),
            )
            .field("dns_domain", &self.dns_domain)
            .field("allow_same_nat", &self.allow_same_nat)
            .finish()
    }
}

/// Why the configuration cannot be used. Never contains values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigProblem {
    /// No `asterism` namespace, or no `wifi_ssid`.
    NotProvisioned,
    /// `wifi_ssid` longer than 32 bytes.
    SsidTooLong,
    /// `wifi_pass` not empty and not 8 to 64 bytes.
    BadPassphrase,
    /// `node_number` missing, or not 1 to 10 digits.
    BadNodeNumber,
    /// `iax_port` is 0.
    BadPort,
    /// `link_allowlist` is set but is not a comma-separated list of node
    /// numbers. The node refuses to start rather than run unrestricted.
    BadAllowlist,
    /// `test_client_user` is a username another plugin owns (`radio`,
    /// `allstar-public`).
    ReservedTestUser,
    /// `nodes` is not a valid static node table.
    BadNodeTable(TableError),
    /// `dns_domain` is not a DNS name.
    BadDnsDomain,
}

impl fmt::Display for ConfigProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ConfigProblem::NotProvisioned => {
                "not provisioned (no Wi-Fi settings in NVS); run `flash` or `provision`"
            }
            ConfigProblem::SsidTooLong => "wifi_ssid is longer than 32 bytes",
            ConfigProblem::BadPassphrase => "wifi_pass must be empty or 8 to 64 bytes",
            ConfigProblem::BadNodeNumber => {
                "node_number is missing or not 1 to 10 digits; run `provision`"
            }
            ConfigProblem::BadPort => "iax_port must not be 0",
            ConfigProblem::BadAllowlist => {
                "link_allowlist must be comma-separated node numbers; run `provision`"
            }
            ConfigProblem::ReservedTestUser => {
                "test_client_user must not be `radio` or `allstar-public`; run `provision`"
            }
            ConfigProblem::BadNodeTable(e) => {
                return write!(
                    f,
                    "nodes: {e} (node=ip:port entries, at most {MAX_NODE_TABLE}); run `provision`"
                )
            }
            ConfigProblem::BadDnsDomain => "dns_domain is not a DNS name; run `provision`",
        })
    }
}

impl DeviceConfig {
    /// Reads the namespace. A missing namespace gives an empty config (which
    /// [`DeviceConfig::check`] reports as not provisioned).
    pub fn load(partition: EspDefaultNvsPartition) -> Result<Self, EspError> {
        let nvs = match EspNvs::<NvsDefault>::new(partition, NAMESPACE, false) {
            Ok(n) => n,
            Err(e) if e.code() == ESP_ERR_NVS_NOT_FOUND => {
                return Ok(DeviceConfig {
                    iax_port: DEFAULT_IAX_PORT,
                    allow_same_nat: true,
                    ..Default::default()
                })
            }
            Err(e) => return Err(e),
        };
        let s = |key: &str| read_str(&nvs, key);
        let (nodes, nodes_error) = match s("nodes")? {
            Some(v) => match parse_node_table(&v, MAX_NODE_TABLE) {
                Ok(t) => (t, None),
                Err(e) => (StaticLookup::new(), Some(e)),
            },
            None => (StaticLookup::new(), None),
        };
        Ok(DeviceConfig {
            wifi_ssid: s("wifi_ssid")?.filter(|v| !v.is_empty()),
            wifi_pass: s("wifi_pass")?,
            node_number: s("node_number")?.filter(|v| !v.is_empty()),
            node_password: s("node_password")?.filter(|v| !v.is_empty()),
            iax_port: nvs.get_u16("iax_port")?.unwrap_or(DEFAULT_IAX_PORT),
            callsign: s("callsign")?.filter(|v| !v.is_empty()),
            test_client_user: s("test_user")?.filter(|v| !v.is_empty()),
            test_client_secret: s("test_secret")?.filter(|v| !v.is_empty()),
            test_may_command: nvs.get_u8("test_may_cmd")?.unwrap_or(0) != 0,
            link_allowlist: s("link_allow")?.map(|v| parse_allowlist(&v)),
            echo_test: nvs.get_u8("echo_test")?.unwrap_or(0) != 0,
            nodes,
            nodes_error,
            dns_domain: s("dns_domain")?.filter(|v| !v.is_empty()),
            allow_same_nat: nvs.get_u8("same_nat")?.unwrap_or(1) != 0,
        })
    }

    /// Checks what the node needs. Wi-Fi first: without it nothing runs.
    pub fn check(&self) -> Result<(), ConfigProblem> {
        let ssid = self
            .wifi_ssid
            .as_deref()
            .ok_or(ConfigProblem::NotProvisioned)?;
        if ssid.len() > 32 {
            return Err(ConfigProblem::SsidTooLong);
        }
        let pass = self.wifi_pass.as_deref().unwrap_or("");
        if !pass.is_empty() && !(8..=64).contains(&pass.len()) {
            return Err(ConfigProblem::BadPassphrase);
        }
        match self.node_number.as_deref() {
            Some(n) if (1..=10).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()) => {}
            _ => return Err(ConfigProblem::BadNodeNumber),
        }
        if self.iax_port == 0 {
            return Err(ConfigProblem::BadPort);
        }
        if let Some(list) = &self.link_allowlist {
            let ok = !list.is_empty()
                && list
                    .iter()
                    .all(|n| asterism_core::lookup::is_node_number(n));
            if !ok {
                return Err(ConfigProblem::BadAllowlist);
            }
        }
        if matches!(
            self.test_client_user.as_deref(),
            Some("radio" | "allstar-public")
        ) {
            return Err(ConfigProblem::ReservedTestUser);
        }
        if let Some(e) = self.nodes_error {
            return Err(ConfigProblem::BadNodeTable(e));
        }
        if self
            .dns_domain
            .as_deref()
            .is_some_and(|d| !asterism_plugin_lookup_asl_dns::valid_domain(d))
        {
            return Err(ConfigProblem::BadDnsDomain);
        }
        Ok(())
    }

    /// The test client, when both its username and secret are set.
    pub fn test_client(&self) -> Option<(&str, &str)> {
        Some((
            self.test_client_user.as_deref()?,
            self.test_client_secret.as_deref()?,
        ))
    }
}

/// Splits `link_allowlist` on commas and whitespace. An entry that is not a
/// node number is kept, so [`DeviceConfig::check`] refuses the list.
pub fn parse_allowlist(v: &str) -> Vec<String> {
    v.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .collect()
}

fn read_str(nvs: &EspNvs<NvsDefault>, key: &str) -> Result<Option<String>, EspError> {
    // NVS strings are at most 4000 bytes; `provision` keeps ours to 1000.
    let mut buf = vec![0u8; 1024];
    Ok(nvs.get_str(key, &mut buf)?.map(str::to_owned))
}
