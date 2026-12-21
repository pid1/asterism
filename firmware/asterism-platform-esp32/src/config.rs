//! Device configuration, read at boot from NVS (namespace [`NAMESPACE`]).
//!
//! The firmware image holds no credentials: `firmware/tools/provision.py`
//! writes them into the `nvs` partition at flash time. NVS is not encrypted
//! yet, so anyone with the board can read them back.
//!
//! Secrets (`wifi_pass`, `node_password`, client secrets) never appear in
//! `Debug` output or logs. Who may connect (`link_allowlist`, the inbound
//! node lists and the client accounts) is read and checked by
//! [`asterism_device_config`], which is unit-tested on the host.

use core::fmt;

use asterism_core::announce::Audience;
use asterism_core::lookup::{parse_node_table, StaticLookup, TableError};
#[cfg(feature = "mesh")]
use asterism_device_config::mesh::{MeshConfig, MeshProblem};
use asterism_device_config::{AccessConfig, AccessProblem, StartupLink, StartupLinkProblem, Store};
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
    /// Owner's callsign (optional; shown on boards with a status screen).
    pub callsign: Option<String>,
    /// `link_allowlist`, the inbound node lists and the MD5 client
    /// accounts. Its `Debug` shows usernames, never secrets.
    pub access: AccessConfig,
    /// An unusable `link_allowlist` ([`DeviceConfig::check`] refuses to
    /// start with it). Never holds a value. Other unusable access settings
    /// are in `access.problems`, and the node runs without them.
    pub access_error: Option<AccessProblem>,
    /// The node to link to by itself, if set and usable.
    pub startup_link: Option<StartupLink>,
    /// An unusable startup link: the node runs without one.
    pub startup_problem: Option<StartupLinkProblem>,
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
    /// `port_mapping`: ask the router to forward the IAX2 port with PCP,
    /// NAT-PMP or UPnP (default false: it changes the router's settings).
    pub port_mapping: bool,
    /// `statpost`: report the node's status to the AllStarLink stats
    /// service (default false: nothing is sent unless the owner turns it
    /// on).
    pub statpost: bool,
    /// `statpost_url`: where reports go; `None` (unset or empty): ASL3's
    /// [`asterism_plugin_statpost::DEFAULT_URL`].
    pub statpost_url: Option<String>,
    /// `statpost_interval`: seconds between reports, 30 to 600 (default
    /// 60).
    pub statpost_interval: u32,
    /// `statpost_url` or `statpost_interval` is set but unusable: statpost
    /// stays off (with a warning). Never holds a value.
    pub statpost_problem: Option<&'static str>,
    /// The mesh listener's settings (`mesh`, off by default), if usable.
    #[cfg(feature = "mesh")]
    pub mesh: Option<MeshConfig>,
    /// `mesh` is on but its settings are unusable: the listener stays off.
    #[cfg(feature = "mesh")]
    pub mesh_problem: Option<MeshProblem>,
    /// `announce`: audio announcements on (default true).
    pub announce: bool,
    /// `announce_mode`: who hears them, `local` (default) or `all`.
    pub announce_audience: Audience,
    /// `announce_mode` was set to something else ([`DeviceConfig::check`]
    /// refuses it).
    pub announce_mode_bad: bool,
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
            .field("access", &self.access)
            .field("startup_link", &self.startup_link)
            .field("echo_test", &self.echo_test)
            .field(
                "nodes",
                &self.nodes.iter().map(|(n, _)| n).collect::<Vec<_>>(),
            )
            .field("dns_domain", &self.dns_domain)
            .field("allow_same_nat", &self.allow_same_nat)
            .field("port_mapping", &self.port_mapping)
            .field("statpost", &self.statpost)
            .field("statpost_url", &self.statpost_url)
            .field("statpost_interval", &self.statpost_interval)
            .field("announce", &self.announce)
            .field("announce_mode", &self.announce_audience.as_str())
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
    /// `link_allowlist` is set but unusable. The node refuses to start
    /// rather than run unrestricted. (Unusable client accounts and inbound
    /// lists do not stop the node: they fail closed one by one, see
    /// [`AccessConfig::problems`].)
    Access(AccessProblem),
    /// `nodes` is not a valid static node table.
    BadNodeTable(TableError),
    /// `dns_domain` is not a DNS name.
    BadDnsDomain,
    /// `announce_mode` is not `local` or `all`.
    BadAnnounceMode,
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
            ConfigProblem::Access(p) => return write!(f, "{p}"),
            ConfigProblem::BadNodeTable(e) => {
                return write!(
                    f,
                    "nodes: {e} (node=ip:port entries, at most {MAX_NODE_TABLE}); run `provision`"
                )
            }
            ConfigProblem::BadDnsDomain => "dns_domain is not a DNS name; run `provision`",
            ConfigProblem::BadAnnounceMode => {
                "announce_mode must be `local` or `all`; run `provision`"
            }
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
                    statpost_interval: asterism_plugin_statpost::DEFAULT_INTERVAL_SECS,
                    allow_same_nat: true,
                    announce: true,
                    ..Default::default()
                })
            }
            Err(e) => return Err(e),
        };
        let s = |key: &str| read_str(&nvs, key);
        let (access, access_error) = match AccessConfig::read(&NvsStore(&nvs))? {
            Ok(a) => (a, None),
            Err(p) => (AccessConfig::default(), Some(p)),
        };
        let (nodes, nodes_error) = match s("nodes")? {
            Some(v) => match parse_node_table(&v, MAX_NODE_TABLE) {
                Ok(t) => (t, None),
                Err(e) => (StaticLookup::new(), Some(e)),
            },
            None => (StaticLookup::new(), None),
        };
        let node_number = s("node_number")?.filter(|v| !v.is_empty());
        let (startup_link, startup_problem) = match StartupLink::read(
            &NvsStore(&nvs),
            node_number.as_deref(),
            access.link_allowlist.as_deref(),
        )? {
            Ok(l) => (l, None),
            Err(p) => (None, Some(p)),
        };
        let statpost_url = s("statpost_url")?
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let interval = s("statpost_int")?.filter(|v| !v.trim().is_empty());
        let statpost_problem = if statpost_url
            .as_deref()
            .is_some_and(|u| asterism_plugin_statpost::check_url(u).is_err())
        {
            Some(
                "statpost_url is not a web address (http or https scheme, a host, no user@, ? or #)",
            )
        } else if interval
            .as_deref()
            .is_some_and(|v| asterism_plugin_statpost::parse_interval(v).is_none())
        {
            Some("statpost_interval must be 30 to 600 seconds")
        } else {
            None
        };
        #[cfg(feature = "mesh")]
        let (mesh, mesh_problem) = match MeshConfig::read(&NvsStore(&nvs))? {
            Ok(m) => (m, None),
            Err(p) => (None, Some(p)),
        };
        let mode = s("announce_mode")?.filter(|v| !v.is_empty());
        let audience = mode.as_deref().map(Audience::parse);
        Ok(DeviceConfig {
            wifi_ssid: s("wifi_ssid")?.filter(|v| !v.is_empty()),
            wifi_pass: s("wifi_pass")?,
            node_number,
            node_password: s("node_password")?.filter(|v| !v.is_empty()),
            iax_port: nvs.get_u16("iax_port")?.unwrap_or(DEFAULT_IAX_PORT),
            callsign: s("callsign")?.filter(|v| !v.is_empty()),
            access,
            access_error,
            startup_link,
            startup_problem,
            echo_test: nvs.get_u8("echo_test")?.unwrap_or(0) != 0,
            nodes,
            nodes_error,
            dns_domain: s("dns_domain")?.filter(|v| !v.is_empty()),
            allow_same_nat: nvs.get_u8("same_nat")?.unwrap_or(1) != 0,
            port_mapping: nvs.get_u8("port_map")?.unwrap_or(0) != 0,
            statpost: nvs.get_u8("statpost")?.unwrap_or(0) != 0,
            statpost_url,
            statpost_interval: interval
                .as_deref()
                .and_then(asterism_plugin_statpost::parse_interval)
                .unwrap_or(asterism_plugin_statpost::DEFAULT_INTERVAL_SECS),
            statpost_problem,
            #[cfg(feature = "mesh")]
            mesh,
            #[cfg(feature = "mesh")]
            mesh_problem,
            announce: nvs.get_u8("announce")?.unwrap_or(1) != 0,
            announce_audience: audience.flatten().unwrap_or_default(),
            announce_mode_bad: audience.is_some_and(|a| a.is_none()),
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
        if let Some(p) = self.access_error {
            return Err(ConfigProblem::Access(p));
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
        if self.announce_mode_bad {
            return Err(ConfigProblem::BadAnnounceMode);
        }
        Ok(())
    }
}

/// The NVS namespace as an [`asterism_device_config::Store`].
struct NvsStore<'a>(&'a EspNvs<NvsDefault>);

impl Store for NvsStore<'_> {
    type Error = EspError;
    fn get_str(&self, key: &str) -> Result<Option<String>, EspError> {
        read_str(self.0, key)
    }
    fn get_u8(&self, key: &str) -> Result<Option<u8>, EspError> {
        self.0.get_u8(key)
    }
}

fn read_str(nvs: &EspNvs<NvsDefault>, key: &str) -> Result<Option<String>, EspError> {
    // NVS strings are at most 4000 bytes; `provision` keeps ours to 1000.
    let mut buf = vec![0u8; 1024];
    Ok(nvs.get_str(key, &mut buf)?.map(str::to_owned))
}
