//! The device settings: one schema for the settings page, validation and
//! config export and import.
//!
//! The keys, NVS keys and NVS types are those `firmware/tools/provision.py`
//! writes (a test compares them with its `KEYS` table), so a setting saved
//! here is stored exactly as provisioning would store it, and the firmware
//! reads both the same way at boot. Values are checked with the same rules
//! as `provision` and the firmware's `DeviceConfig::check`.
//!
//! Secrets (`wifi_pass`, `node_password`) are
//! write-only: this module holds only whether each is set, never its value,
//! and neither the pages nor an export ever contain one.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use asterism_core::lookup::{is_node_number, parse_node_table};
use asterism_plugin_reg_asl_http::json;

use crate::form::Form;

/// Default IAX2 port.
pub const DEFAULT_IAX_PORT: u16 = 4569;
/// Most entries in the `nodes` table (the firmware's `MAX_NODE_TABLE`).
pub const MAX_NODE_TABLE: usize = 16;
/// Longest text value stored (as `provision` allows).
pub const MAX_TEXT: usize = 1000;
/// GPIOs the generic build accepts for `status_led_gpio`.
pub const LED_GPIOS: [u8; 25] = [
    1, 2, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 21, 38, 39, 40, 41, 42, 47, 48,
];
/// Export format name.
pub const EXPORT_FORMAT: &str = "asterism-config";
/// Export schema version. Raise it when a key changes meaning; import
/// refuses any other version.
pub const EXPORT_VERSION: u64 = 1;
/// NVS key of the admin password record ([`crate::password::NVS_KEY`]).
pub const ADMIN_NVS_KEY: &str = crate::password::NVS_KEY;

/// What kind of value a setting holds, and how it is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// NVS string.
    Text,
    /// NVS string, write-only in the UI.
    Secret,
    /// NVS u16, 1 to 65535.
    Port,
    /// NVS u8, 1 or 0.
    Flag {
        /// Value when not stored.
        default: bool,
    },
    /// NVS u8, one of [`LED_GPIOS`].
    Gpio,
    /// NVS string, one of these values.
    Choice(&'static [&'static str]),
    /// The update service's daily automatic update ([`AUTO_UPDATE`]): not
    /// an NVS key of this namespace; set through the update service, with
    /// its gate, and applied at once.
    AutoUpdate,
}

/// Name of the automatic-update setting in forms and exports.
pub const AUTO_UPDATE: &str = "ota_auto_update";

impl Kind {
    /// The NVS type `provision.py` uses for it.
    pub fn nvs_type(self) -> &'static str {
        match self {
            Kind::Text | Kind::Secret | Kind::Choice(_) => "string",
            Kind::Port => "u16",
            Kind::Flag { .. } | Kind::Gpio => "u8",
            Kind::AutoUpdate => "",
        }
    }
}

/// Groups on the settings page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// Wi-Fi.
    WiFi,
    /// Node identity and registration.
    Node,
    /// Links and lookups.
    Links,
    /// Audio announcements.
    Announcements,
    /// The mesh listener and its voice; only on a board that has one
    /// ([`Settings::has_mesh`]).
    Mesh,
    /// Board and web UI.
    Device,
}

impl Section {
    /// Every section, in page order.
    pub const ALL: [Section; 6] = [
        Section::WiFi,
        Section::Node,
        Section::Links,
        Section::Announcements,
        Section::Mesh,
        Section::Device,
    ];

    /// Heading.
    pub fn title(self) -> &'static str {
        match self {
            Section::WiFi => "Wi-Fi",
            Section::Node => "Node",
            Section::Links => "Links",
            Section::Announcements => "Announcements",
            Section::Mesh => "Mesh messages",
            Section::Device => "Device",
        }
    }
}

/// One setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field {
    /// Name in `secrets.toml`, forms and exports.
    pub name: &'static str,
    /// Key in NVS (at most 15 characters).
    pub nvs: &'static str,
    /// Kind of value.
    pub kind: Kind,
    /// Must be set for the node to start.
    pub required: bool,
    /// Label on the page.
    pub label: &'static str,
    /// One line of help.
    pub help: &'static str,
    /// Group.
    pub section: Section,
}

macro_rules! field {
    ($name:literal, $nvs:literal, $kind:expr, $req:literal, $sec:ident, $label:literal, $help:literal) => {
        Field {
            name: $name,
            nvs: $nvs,
            kind: $kind,
            required: $req,
            label: $label,
            help: $help,
            section: Section::$sec,
        }
    };
}

/// Every setting, in page order. Client accounts (issue #27) are not here:
/// they get a page of their own.
pub const FIELDS: &[Field] = &[
    field!("wifi_ssid", "wifi_ssid", Kind::Text, true, WiFi, "Network name (SSID)",
        "The 2.4 GHz network the node joins, at most 32 bytes."),
    field!("wifi_pass", "wifi_pass", Kind::Secret, false, WiFi, "Passphrase",
        "8 to 64 characters. Tick \u{201c}Open network\u{201d} for a network without one."),
    field!("node_number", "node_number", Kind::Text, true, Node, "Node number",
        "Your AllStarLink node number, 1 to 10 digits."),
    field!("node_password", "node_password", Kind::Secret, false, Node, "Node password",
        "From the AllStarLink portal. Without it the node runs unregistered, reachable on this network only."),
    field!("iax_port", "iax_port", Kind::Port, false, Node, "IAX2 port",
        "UDP port, 4569 when empty. Must match the port on the node's server record in the portal."),
    field!("callsign", "callsign", Kind::Text, false, Node, "Callsign",
        "Shown on the status screen of boards that have one."),
    field!("statpost", "statpost", Kind::Flag { default: false }, false, Node, "Report status to AllStarLink stats",
        "Send this node's links, uptime and totals to the AllStarLink stats service (the public node pages) every interval while the node is registered, as ASL3's statpost does. Off: nothing is sent."),
    field!("statpost_url", "statpost_url", Kind::Text, false, Node, "Stats URL",
        "Where reports go when stats reporting is on. Empty: http://stats.allstarlink.org/uhandler, ASL3's."),
    field!("statpost_interval", "statpost_int", Kind::Text, false, Node, "Stats interval",
        "Seconds between reports, 30 to 600. Empty: 60, ASL3's."),
    field!("link_allowlist", "link_allow", Kind::Text, false, Links, "Link allowlist",
        "Comma-separated node numbers. When set, only these nodes may link, in either direction. Empty: any node."),
    field!("startup_link", "startup_link", Kind::Text, false, Links, "Startup link",
        "One node number. The node links to it after it starts, and again whenever that link is lost. Disconnecting it stops that until the next restart. Empty: none."),
    field!("startup_link_mode", "startup_mode", Kind::Choice(&["monitor", "transceive"]), false, Links, "Startup link mode",
        "Monitor: listen only. Transceive: callers here are heard there. Empty: monitor."),
    field!("inbound_allow", "in_allow", Kind::Text, false, Links, "Inbound allow list",
        "Comma-separated node numbers. When set, only these nodes may link in. Empty: any node that passes the other checks."),
    field!("inbound_deny", "in_deny", Kind::Text, false, Links, "Inbound deny list",
        "Comma-separated node numbers that may never link in. Checked before the allow list."),
    field!("nodes", "nodes", Kind::Text, false, Links, "Static node table",
        "Comma-separated node=ip:port entries for your own nodes on this network, at most 16. Consulted before DNS."),
    field!("dns_domain", "dns_domain", Kind::Text, false, Links, "DNS zone for node records",
        "Empty: nodes.allstarlink.org."),
    field!("allow_same_nat", "same_nat", Kind::Flag { default: true }, false, Links, "Same-NAT rule",
        "Accept a link from this network for a node registered at this node's own public address. Any device here could then claim to be such a node."),
    field!("port_mapping", "port_map", Kind::Flag { default: false }, false, Links, "Automatic port forwarding",
        "Ask the router to forward the IAX2 port to this board (PCP, NAT-PMP or UPnP). Changes the router's settings; every forward expires unless renewed. Off: forward the port by hand, or run outbound only."),
    field!("announce", "announce", Kind::Flag { default: true }, false, Announcements, "Announcements",
        "Spoken (or tones and CW) status for *70 and link changes."),
    field!("announce_mode", "announce_mode", Kind::Choice(&["local", "all"]), false, Announcements, "Who hears them",
        "Local: only clients on this node. All: every link too. Empty: local."),
    #[cfg(feature = "mesh")]
    field!("mesh", "mesh", Kind::Flag { default: false }, false, Mesh, "Read mesh messages aloud",
        "Listen to one MeshCore or Meshtastic channel on the LoRa radio (it never transmits) and read its messages to the clients on this node. Linked nodes never hear them. The text of each message is sent to ElevenLabs, on your account."),
    #[cfg(feature = "mesh")]
    field!("mesh_network", "mesh_net", Kind::Choice(&["meshcore", "meshtastic"]), false, Mesh, "Mesh network",
        "The radio hears one at a time. Empty: meshcore."),
    #[cfg(feature = "mesh")]
    field!("mesh_channel", "mesh_chan", Kind::Text, false, Mesh, "Channel",
        "Public (the network's default channel), a MeshCore #name channel, or the name of a channel you have the key of. Anyone can write on Public and #name channels, under any name."),
    #[cfg(feature = "mesh")]
    field!("mesh_key", "mesh_key", Kind::Secret, false, Mesh, "Channel key",
        "Named channels only: the key as the mesh's app shows it, in hex or base64."),
    #[cfg(feature = "mesh")]
    field!("mesh_radio", "mesh_radio", Kind::Text, false, Mesh, "Radio settings",
        "MHz, kHz, spreading factor, coding rate. Empty: what the network uses in the USA and Canada, 910.525,62.5,7,5 for MeshCore and 906.875,250,11,5 (LongFast) for Meshtastic."),
    #[cfg(feature = "mesh")]
    field!("tts_key", "tts_key", Kind::Secret, false, Mesh, "ElevenLabs API key",
        "From your ElevenLabs account; it needs only the Text to Speech permission."),
    #[cfg(feature = "mesh")]
    field!("tts_voice", "tts_voice", Kind::Text, false, Mesh, "ElevenLabs voice ID",
        "Empty: Bill, one of their standard voices."),
    field!("echo_test", "echo_test", Kind::Flag { default: false }, false, Device, "Echo test leg",
        "Testing only: a single caller hears itself 1 s after it stops talking."),
    field!("status_led_gpio", "status_led_gpio", Kind::Gpio, false, Device, "Status LED GPIO",
        "Generic build only: the GPIO of a plain status LED. Empty: no LED and no pin touched."),
    field!("ota_auto_update", "", Kind::AutoUpdate, false, Device, "Automatic updates",
        "When on, the board asks GitHub (github.com) once a day for a newer release and installs it while no call is up. When off, it never contacts GitHub on its own. Takes effect at once."),
    field!("webui", "webui", Kind::Flag { default: true }, false, Device, "Web UI",
        "This page. Turned off, it stays off until it is turned on again with provision over USB."),
];

/// The field named `name`.
pub fn field(name: &str) -> Option<&'static Field> {
    FIELDS.iter().find(|f| f.name == name)
}

/// Whether a secret is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretState {
    /// Not stored.
    NotSet,
    /// Stored, and empty (an open Wi-Fi network).
    Empty,
    /// Stored, not empty.
    Set,
}

/// A stored value as the UI knows it. Secrets carry only their state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// Text.
    Text(String),
    /// A secret's state.
    Secret(SecretState),
    /// A port.
    Port(u16),
    /// A flag.
    Flag(bool),
    /// A GPIO number.
    Gpio(u8),
}

/// The settings as stored: a field is absent when it is not stored.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    values: BTreeMap<&'static str, Value>,
    mesh: bool,
}

/// One NVS write.
#[derive(Clone, PartialEq, Eq)]
pub enum Write {
    /// Store a string.
    Str(&'static str, String),
    /// Store a u16.
    U16(&'static str, u16),
    /// Store a u8.
    U8(&'static str, u8),
    /// Remove the key.
    Erase(&'static str),
}

impl core::fmt::Debug for Write {
    /// Key names only: a write may carry a secret.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Write::Str(k, _) => write!(f, "Str({k}, ..)"),
            Write::U16(k, v) => write!(f, "U16({k}, {v})"),
            Write::U8(k, v) => write!(f, "U8({k}, {v})"),
            Write::Erase(k) => write!(f, "Erase({k})"),
        }
    }
}

impl Write {
    /// The NVS key written.
    pub fn key(&self) -> &'static str {
        match self {
            Write::Str(k, _) | Write::U16(k, _) | Write::U8(k, _) | Write::Erase(k) => k,
        }
    }
}

/// A problem with a setting. Messages never contain values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// The field, or `""` for the whole form.
    pub field: &'static str,
    /// What is wrong.
    pub message: String,
}

fn problem(field: &'static str, message: &str) -> Problem {
    Problem {
        field,
        message: message.to_string(),
    }
}

impl Settings {
    /// No settings stored.
    pub fn new() -> Self {
        Self::default()
    }

    /// Says that this board has a mesh listener: its settings are shown,
    /// exported and accepted.
    #[cfg(feature = "mesh")]
    pub fn with_mesh(mut self) -> Self {
        self.mesh = true;
        self
    }

    /// Whether this board has a mesh listener.
    pub fn has_mesh(&self) -> bool {
        self.mesh
    }

    /// The settings this board has.
    pub fn fields(&self) -> impl Iterator<Item = &'static Field> {
        let mesh = self.mesh;
        FIELDS
            .iter()
            .filter(move |f| mesh || f.section != Section::Mesh)
    }

    /// Records a stored value (used by the platform when loading).
    pub fn set(&mut self, name: &str, v: Value) {
        if let Some(f) = field(name) {
            self.values.insert(f.name, v);
        }
    }

    /// Forgets a value (not stored).
    pub fn unset(&mut self, name: &str) {
        self.values.remove(name);
    }

    /// The stored value of `name`.
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.values.get(name)
    }

    /// Text value, if stored and not empty.
    pub fn text(&self, name: &str) -> Option<&str> {
        match self.values.get(name) {
            Some(Value::Text(t)) if !t.is_empty() => Some(t),
            _ => None,
        }
    }

    /// A flag's value, or its default.
    pub fn flag(&self, name: &str) -> bool {
        match (self.values.get(name), field(name).map(|f| f.kind)) {
            (Some(Value::Flag(b)), _) => *b,
            (_, Some(Kind::AutoUpdate)) => false,
            (_, Some(Kind::Flag { default })) => default,
            _ => false,
        }
    }

    /// The IAX2 port.
    pub fn iax_port(&self) -> u16 {
        match self.values.get("iax_port") {
            Some(Value::Port(p)) => *p,
            _ => DEFAULT_IAX_PORT,
        }
    }

    /// A secret's state.
    pub fn secret(&self, name: &str) -> SecretState {
        match self.values.get(name) {
            Some(Value::Secret(s)) => *s,
            _ => SecretState::NotSet,
        }
    }

    /// A GPIO setting.
    pub fn gpio(&self, name: &str) -> Option<u8> {
        match self.values.get(name) {
            Some(Value::Gpio(g)) => Some(*g),
            _ => None,
        }
    }

    /// The writes that turn `self` into `next` (secrets are written by the
    /// caller, which alone has their new values).
    fn diff(&self, next: &Settings) -> Vec<Write> {
        let mut out = Vec::new();
        for f in FIELDS {
            if matches!(f.kind, Kind::Secret | Kind::AutoUpdate) {
                continue;
            }
            let (a, b) = (self.values.get(f.name), next.values.get(f.name));
            if a == b {
                continue;
            }
            out.push(match b {
                None => Write::Erase(f.nvs),
                Some(Value::Text(t)) => Write::Str(f.nvs, t.clone()),
                Some(Value::Port(p)) => Write::U16(f.nvs, *p),
                Some(Value::Flag(v)) => Write::U8(f.nvs, u8::from(*v)),
                Some(Value::Gpio(g)) => Write::U8(f.nvs, *g),
                Some(Value::Secret(_)) => continue,
            });
        }
        out
    }
}

/// Splits a list on commas and whitespace (as `provision` does).
fn split_list(v: &str) -> Vec<&str> {
    v.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|e| !e.is_empty())
        .collect()
}

fn normalise(name: &str, v: &str) -> String {
    match name {
        "link_allowlist" | "inbound_allow" | "inbound_deny" | "nodes" => split_list(v).join(","),
        _ => v.trim().to_string(),
    }
}

/// The `statpost_interval` setting's value in seconds, if it is a whole
/// number from 30 to 600 (ASL3's limits); the firmware reads it the same
/// way ([`asterism_plugin_statpost::parse_interval`]).
pub fn statpost_interval(v: &str) -> Option<u32> {
    asterism_plugin_statpost::parse_interval(v)
}

/// A device-config problem as a sentence.
#[cfg(feature = "mesh")]
fn sentence(p: &dyn core::fmt::Display) -> String {
    let s = p.to_string();
    let mut c = s.chars();
    let mut out: String = c.next().into_iter().flat_map(char::to_uppercase).collect();
    out.push_str(c.as_str());
    out.push('.');
    out
}

/// Checks a whole set of settings, as the firmware will at boot. Problems
/// name fields, never values.
pub fn validate(s: &Settings) -> Vec<Problem> {
    let mut out = Vec::new();
    match s.text("wifi_ssid") {
        None => out.push(problem("wifi_ssid", "The network name is required.")),
        Some(v) if v.len() > 32 => out.push(problem(
            "wifi_ssid",
            "The network name is longer than 32 bytes.",
        )),
        _ => {}
    }
    match s.text("node_number") {
        Some(n) if is_node_number(n) => {}
        _ => out.push(problem(
            "node_number",
            "The node number must be 1 to 10 digits.",
        )),
    }
    if let Some(Value::Port(0)) = s.get("iax_port") {
        out.push(problem("iax_port", "The port must be 1 to 65535."));
    }
    // The device's own rules (asterism-device-config, as AccessConfig::read
    // and the firmware's DeviceConfig::check apply them).
    for (name, what) in [
        ("link_allowlist", "The allowlist"),
        ("inbound_allow", "The inbound allow list"),
        ("inbound_deny", "The inbound deny list"),
    ] {
        if let Some(v) = s.text(name) {
            if !asterism_device_config::valid_node_list(&asterism_device_config::parse_node_list(v))
            {
                let f = field(name).map_or("", |f| f.name);
                let mut m = String::from(what);
                m.push_str(" must be comma-separated node numbers.");
                out.push(Problem {
                    field: f,
                    message: m,
                });
            }
        }
    }
    let allowlist = s
        .text("link_allowlist")
        .map(asterism_device_config::parse_node_list);
    if let Err(p) = asterism_device_config::StartupLink::check(
        s.text("startup_link"),
        s.text("startup_link_mode"),
        s.text("node_number"),
        allowlist.as_deref(),
    ) {
        use asterism_device_config::StartupLinkProblem as P;
        out.push(problem(
            p.setting(),
            match p {
                P::BadNode => "The startup link must be one node number.",
                P::OwnNode => "The startup link is this node's own number.",
                P::NotAllowed => "The startup link is not on the link allowlist.",
                P::BadMode => "The startup link mode must be monitor or transceive.",
            },
        ));
    }
    if let Some(m) = s.text("announce_mode") {
        if asterism_core::announce::Audience::parse(m).is_none() {
            out.push(problem(
                "announce_mode",
                "Who hears announcements must be local or all.",
            ));
        }
    }
    if let Some(v) = s.text("nodes") {
        if let Err(e) = parse_node_table(v, MAX_NODE_TABLE) {
            let mut m = String::from("The static node table is not valid: ");
            m.push_str(&e.to_string());
            m.push('.');
            out.push(Problem {
                field: "nodes",
                message: m,
            });
        }
    }
    if let Some(u) = s.text("statpost_url") {
        if asterism_plugin_statpost::check_url(u).is_err() {
            out.push(problem(
                "statpost_url",
                "The stats URL must be http:// or https:// with a host, and no user@, ? or #.",
            ));
        }
    }
    if let Some(v) = s.text("statpost_interval") {
        if statpost_interval(v).is_none() {
            out.push(problem(
                "statpost_interval",
                "The stats interval must be 30 to 600 seconds.",
            ));
        }
    }
    #[cfg(feature = "mesh")]
    if s.has_mesh() && s.flag("mesh") {
        let set = |n| s.secret(n) == SecretState::Set;
        if let Err(p) = asterism_device_config::mesh::check_visible(
            s.text("mesh_network"),
            s.text("mesh_channel"),
            set("mesh_key"),
            s.text("mesh_radio"),
            set("tts_key"),
            s.text("tts_voice"),
        ) {
            out.push(problem(p.setting(), &sentence(&p)));
        }
    }
    if let Some(d) = s.text("dns_domain") {
        if !asterism_plugin_lookup_asl_dns::valid_domain(d) {
            out.push(problem("dns_domain", "The DNS zone is not a DNS name."));
        }
    }
    if let Some(g) = s.gpio("status_led_gpio") {
        if !LED_GPIOS.contains(&g) {
            out.push(problem("status_led_gpio", "That GPIO is not available for the LED: use 1, 2, 4 to 18, 21, 38 to 42, 47 or 48."));
        }
    }
    for f in FIELDS {
        if let Some(Value::Text(t)) = s.get(f.name) {
            if t.len() > MAX_TEXT {
                out.push(problem(f.name, "Too long."));
            }
            if t.contains(['\n', '\r']) {
                out.push(problem(f.name, "Must be a single line."));
            }
        }
    }
    out
}

/// A change ready to store.
#[derive(Debug, Clone)]
pub struct Update {
    /// NVS writes, in order.
    pub writes: Vec<Write>,
    /// The settings after them.
    pub next: Settings,
    /// The automatic update to turn on (`Some(true)`) or off, through the
    /// update service, when it changes.
    pub auto_update: Option<bool>,
}

fn auto_change(current: &Settings, next: &Settings) -> Option<bool> {
    let (a, b) = (current.get(AUTO_UPDATE), next.get(AUTO_UPDATE));
    match b {
        Some(Value::Flag(on)) if a != b => Some(*on),
        _ => None,
    }
}

/// Why a submitted settings form was not stored: its problems, and the
/// non-secret values as entered, to show the form again.
#[derive(Debug, Clone)]
pub struct Rejected {
    /// What is wrong.
    pub problems: Vec<Problem>,
    /// The form's non-secret values as entered (secrets dropped).
    pub entered: Settings,
}

/// Turns a submitted settings form into NVS writes. For a secret field,
/// an empty input keeps the stored value; `<name>_clear` clears it (for
/// `wifi_pass`, stores an empty passphrase: an open network).
pub fn from_form(current: &Settings, form: &Form) -> Result<Update, Rejected> {
    let mut next = current.clone();
    let mut problems = Vec::new();
    let mut secret_writes = Vec::new();
    for f in current.fields() {
        let raw = form.get(f.name).unwrap_or("");
        match f.kind {
            Kind::Text => {
                let v = normalise(f.name, raw);
                if v.is_empty() {
                    next.unset(f.name);
                } else {
                    next.set(f.name, Value::Text(v));
                }
            }
            Kind::Port => match raw.trim() {
                "" => next.unset(f.name),
                p => match p.parse::<u16>() {
                    Ok(n) if n > 0 => next.set(f.name, Value::Port(n)),
                    _ => problems.push(problem(f.name, "The port must be 1 to 65535.")),
                },
            },
            Kind::Flag { .. } => next.set(f.name, Value::Flag(form.has(f.name))),
            Kind::Choice(_) => match raw.trim() {
                "" => next.unset(f.name),
                v => next.set(f.name, Value::Text(v.to_string())),
            },
            Kind::AutoUpdate => {
                // Only where the platform has an update service (the value
                // is present then).
                if current.get(f.name).is_some() {
                    next.set(f.name, Value::Flag(form.has(f.name)));
                }
            }
            Kind::Gpio => match raw.trim() {
                "" => next.unset(f.name),
                g => match g.parse::<u8>() {
                    Ok(n) => next.set(f.name, Value::Gpio(n)),
                    Err(_) => problems.push(problem(f.name, "The GPIO must be a number.")),
                },
            },
            Kind::Secret => {
                let mut clear = String::from(f.name);
                clear.push_str("_clear");
                if form.has(&clear) {
                    if f.name == "wifi_pass" {
                        secret_writes.push(Write::Str(f.nvs, String::new()));
                        next.set(f.name, Value::Secret(SecretState::Empty));
                    } else {
                        secret_writes.push(Write::Erase(f.nvs));
                        next.unset(f.name);
                    }
                } else if !raw.is_empty() {
                    if let Some(p) = secret_problem(f.name, raw) {
                        problems.push(p);
                    } else {
                        secret_writes.push(Write::Str(f.nvs, raw.to_string()));
                        next.set(f.name, Value::Secret(SecretState::Set));
                    }
                }
            }
        }
    }
    // Flags left at their default are not stored unless they already were,
    // as provisioning stores only what the secrets file sets.
    for f in FIELDS {
        if let Kind::Flag { default } = f.kind {
            if current.get(f.name).is_none() && next.flag(f.name) == default {
                next.unset(f.name);
            }
        }
    }
    problems.extend(validate(&next));
    if !problems.is_empty() {
        return Err(Rejected {
            problems,
            entered: next,
        });
    }
    let mut writes = current.diff(&next);
    writes.extend(secret_writes);
    let auto_update = auto_change(current, &next);
    Ok(Update {
        writes,
        next,
        auto_update,
    })
}

fn secret_problem(name: &'static str, v: &str) -> Option<Problem> {
    if v.contains(['\n', '\r']) {
        return Some(problem(name, "Must be a single line."));
    }
    if v.len() > MAX_TEXT {
        return Some(problem(name, "Too long."));
    }
    #[cfg(feature = "mesh")]
    if let Err(p) = asterism_device_config::mesh::check_secret(name, v) {
        return Some(problem(name, &sentence(&p)));
    }
    if name == "wifi_pass" && !(8..=64).contains(&v.len()) {
        return Some(problem(name, "The passphrase must be 8 to 64 characters."));
    }
    None
}

/// The settings as JSON for download: every non-secret setting that is
/// stored, and every flag. Secrets are left out entirely.
pub fn export(s: &Settings) -> String {
    let mut out = String::with_capacity(512);
    out.push_str("{\n  \"format\": ");
    json::write_string(&mut out, EXPORT_FORMAT);
    out.push_str(",\n  \"version\": 1,\n  \"settings\": {");
    let mut first = true;
    for f in s.fields() {
        let value = match (f.kind, s.get(f.name)) {
            (Kind::Secret, _) => continue,
            (Kind::AutoUpdate, Some(Value::Flag(b))) => Some(if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }),
            (Kind::AutoUpdate, _) => None,
            (Kind::Flag { .. }, _) => Some(if s.flag(f.name) {
                "true".to_string()
            } else {
                "false".to_string()
            }),
            (_, Some(Value::Text(t))) => {
                let mut q = String::new();
                json::write_string(&mut q, t);
                Some(q)
            }
            (_, Some(Value::Port(p))) => Some(p.to_string()),
            (_, Some(Value::Gpio(g))) => Some(g.to_string()),
            _ => None,
        };
        let Some(value) = value else { continue };
        out.push_str(if first { "\n    " } else { ",\n    " });
        first = false;
        json::write_string(&mut out, f.name);
        out.push_str(": ");
        out.push_str(&value);
    }
    out.push_str("\n  }\n}\n");
    out
}

/// Reads an export into new settings: every non-secret setting is replaced
/// by the file's (absent means not stored); secrets are kept as stored. The
/// result is validated as a whole.
pub fn import(current: &Settings, text: &str) -> Result<Update, Vec<Problem>> {
    let bad = |m: &str| alloc::vec![problem("", m)];
    let doc = json::parse(text.trim().as_bytes()).map_err(|_| bad("The file is not JSON."))?;
    let json::Value::Obj(top) = &doc else {
        return Err(bad("The file is not an Asterism configuration export."));
    };
    let get = |k: &str| top.iter().find(|(n, _)| n == k).map(|(_, v)| v);
    if get("format") != Some(&json::Value::Str(EXPORT_FORMAT.into())) {
        return Err(bad("The file is not an Asterism configuration export."));
    }
    if get("version").and_then(json::Value::as_u64) != Some(EXPORT_VERSION) {
        return Err(bad(
            "This export is from a different version of the settings and cannot be imported here.",
        ));
    }
    let Some(json::Value::Obj(members)) = get("settings") else {
        return Err(bad("The file has no settings."));
    };
    let mut next = Settings {
        mesh: current.mesh,
        ..Settings::new()
    };
    for f in FIELDS
        .iter()
        .filter(|f| f.kind == Kind::Secret || !current.fields().any(|c| c.name == f.name))
    {
        if let Some(v) = current.get(f.name) {
            next.set(f.name, v.clone());
        }
    }
    let mut problems = Vec::new();
    for (name, v) in members {
        let Some(f) = field(name).filter(|f| current.fields().any(|c| c.name == f.name)) else {
            problems.push(problem(
                "",
                "The file has a setting this firmware does not know.",
            ));
            continue;
        };
        let ok = match (f.kind, v) {
            (Kind::Secret, _) => {
                problems.push(problem(
                    f.name,
                    "Exports never contain secrets, so this file cannot be imported.",
                ));
                continue;
            }
            (Kind::Text, json::Value::Str(t)) => {
                let t = normalise(f.name, t);
                if !t.is_empty() {
                    next.set(f.name, Value::Text(t));
                }
                true
            }
            (Kind::Flag { .. } | Kind::AutoUpdate, json::Value::Bool(b)) => {
                next.set(f.name, Value::Flag(*b));
                true
            }
            (Kind::Choice(_), json::Value::Str(t)) => {
                if !t.trim().is_empty() {
                    next.set(f.name, Value::Text(t.trim().into()));
                }
                true
            }
            (Kind::Port, v) => match v.as_u64().and_then(|n| u16::try_from(n).ok()) {
                Some(p) => {
                    next.set(f.name, Value::Port(p));
                    true
                }
                None => false,
            },
            (Kind::Gpio, v) => match v.as_u64().and_then(|n| u8::try_from(n).ok()) {
                Some(g) => {
                    next.set(f.name, Value::Gpio(g));
                    true
                }
                None => false,
            },
            _ => false,
        };
        if !ok {
            problems.push(problem(f.name, "This setting has the wrong type."));
        }
    }
    // Flags equal to their default that were not stored stay unstored.
    for f in FIELDS {
        if let Kind::Flag { default } = f.kind {
            if current.get(f.name).is_none() && next.flag(f.name) == default {
                next.unset(f.name);
            }
        }
    }
    problems.extend(validate(&next));
    if !problems.is_empty() {
        return Err(problems);
    }
    // Where there is no update service, the setting is not imported.
    if current.get(AUTO_UPDATE).is_none() {
        next.unset(AUTO_UPDATE);
    }
    Ok(Update {
        writes: current.diff(&next),
        auto_update: auto_change(current, &next),
        next,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::vec;

    pub(crate) fn example() -> Settings {
        let mut s = Settings::new();
        s.set("wifi_ssid", Value::Text("example-network".into()));
        s.set("wifi_pass", Value::Secret(SecretState::Set));
        s.set("node_number", Value::Text("123456".into()));
        s.set("node_password", Value::Secret(SecretState::Set));
        s.set("iax_port", Value::Port(4569));
        s
    }

    fn form(pairs: &[(&str, &str)]) -> Form {
        Form(
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        )
    }

    fn base_form() -> Vec<(&'static str, &'static str)> {
        vec![
            ("wifi_ssid", "example-network"),
            ("node_number", "123456"),
            ("iax_port", "4569"),
            ("allow_same_nat", "on"),
            ("webui", "on"),
            ("announce", "on"),
        ]
    }

    #[test]
    fn nvs_keys_fit() {
        for f in FIELDS {
            assert!(f.nvs.len() <= 15, "{}", f.nvs);
            assert!(
                !f.nvs.is_empty() || f.kind == Kind::AutoUpdate,
                "{}",
                f.name
            );
        }
        assert!(ADMIN_NVS_KEY.len() <= 15);
        assert!(field(ADMIN_NVS_KEY).is_none());
    }

    #[test]
    fn an_unchanged_form_writes_nothing() {
        let u = from_form(&example(), &form(&base_form())).unwrap();
        assert!(u.writes.is_empty(), "{:?}", u.writes);
        assert_eq!(u.next, example());
    }

    #[test]
    fn blank_secrets_are_kept_and_new_ones_written() {
        let mut f = base_form();
        f.push(("node_password", "example-node-password"));
        let u = from_form(&example(), &form(&f)).unwrap();
        assert_eq!(u.writes.len(), 1);
        assert!(
            matches!(&u.writes[0], Write::Str("node_password", v) if v == "example-node-password")
        );
        assert!(!format!("{:?}", u.writes).contains("example-node-password"));
    }

    #[cfg(feature = "mesh")]
    #[test]
    fn mesh_settings_only_where_there_is_a_radio() {
        let mut f = base_form();
        f.extend([("mesh", "on"), ("mesh_channel", "#test")]);
        // Not on this board: ignored, not shown, not importable.
        let u = from_form(&example(), &form(&f)).unwrap();
        assert!(u.writes.is_empty(), "{:?}", u.writes);
        assert!(!export(&example()).contains("mesh"));
        let json = export(&example().with_mesh());
        assert!(json.contains("\"mesh\": false") && import(&example(), &json).is_err());

        let board = example().with_mesh();
        let e = from_form(&board, &form(&f)).unwrap_err();
        assert_eq!(e.problems.len(), 1);
        assert_eq!(e.problems[0].field, "tts_key");
        assert_eq!(e.problems[0].message, "No ElevenLabs API key.");
        f.push(("tts_key", "sk_00000000example0000"));
        let u = from_form(&board, &form(&f)).unwrap();
        assert!(u.writes.contains(&Write::U8("mesh", 1)));
        assert!(u.writes.contains(&Write::Str("mesh_chan", "#test".into())));
        assert!(u.next.has_mesh());
        let json = export(&u.next);
        assert!(json.contains("\"mesh\": true") && !json.contains("sk_"));
        assert!(import(&u.next, &json).unwrap().writes.is_empty());

        f.push(("mesh_key", "not a key"));
        let e = from_form(&board, &form(&f)).unwrap_err();
        assert!(e.problems.iter().any(|p| p.field == "mesh_key"));
        assert!(e.problems.iter().all(|p| !p.message.contains("not a key")));
    }

    #[test]
    fn clearing_secrets() {
        let mut f = base_form();
        f.push(("wifi_pass_clear", "on"));
        f.push(("node_password_clear", "on"));
        let u = from_form(&example(), &form(&f)).unwrap();
        assert!(u.writes.contains(&Write::Str("wifi_pass", String::new())));
        assert!(u.writes.contains(&Write::Erase("node_password")));
        assert_eq!(u.next.secret("wifi_pass"), SecretState::Empty);
        assert_eq!(u.next.secret("node_password"), SecretState::NotSet);
    }

    #[test]
    fn text_changes_and_normalisation() {
        let mut f = base_form();
        f.push(("link_allowlist", " 654321 ,654322  1999"));
        f.push(("nodes", "654321=192.0.2.10:4569 , 654322=192.0.2.11"));
        f.retain(|(k, _)| *k != "iax_port");
        f.push(("iax_port", "4570"));
        let u = from_form(&example(), &form(&f)).unwrap();
        assert!(u
            .writes
            .contains(&Write::Str("link_allow", "654321,654322,1999".into())));
        assert!(u.writes.contains(&Write::Str(
            "nodes",
            "654321=192.0.2.10:4569,654322=192.0.2.11".into()
        )));
        assert!(u.writes.contains(&Write::U16("iax_port", 4570)));
    }

    #[test]
    fn statpost_is_off_unless_turned_on() {
        let s = example();
        assert!(!s.flag("statpost"), "statpost must default to off");
        assert_eq!(
            field("statpost").map(|f| f.kind),
            Some(Kind::Flag { default: false })
        );
        // An unchanged form leaves it off and writes nothing for it.
        let u = from_form(&s, &form(&base_form())).unwrap();
        assert!(!u.next.flag("statpost"));
        assert!(u.writes.iter().all(|w| !w.key().starts_with("statpost")));
        let mut f = base_form();
        f.push(("statpost", "on"));
        f.push(("statpost_url", " https://stats.example.org/uhandler "));
        f.push(("statpost_interval", "120"));
        let u = from_form(&s, &form(&f)).unwrap();
        assert!(u.writes.contains(&Write::U8("statpost", 1)));
        assert!(u.writes.contains(&Write::Str(
            "statpost_url",
            "https://stats.example.org/uhandler".into()
        )));
        assert!(u.writes.contains(&Write::Str("statpost_int", "120".into())));
        assert_eq!(statpost_interval("30"), Some(30));
        assert_eq!(statpost_interval(" 600 "), Some(600));
        for bad in ["", "29", "601", "+60", "60s", "0600000"] {
            assert_eq!(statpost_interval(bad), None, "{bad}");
        }
    }

    #[test]
    fn flags_are_written_only_when_they_change() {
        let mut f = base_form();
        f.retain(|(k, _)| *k != "allow_same_nat");
        f.push(("echo_test", "on"));
        let u = from_form(&example(), &form(&f)).unwrap();
        assert!(u.writes.contains(&Write::U8("same_nat", 0)));
        assert!(u.writes.contains(&Write::U8("echo_test", 1)));
        assert_eq!(u.writes.len(), 2);
    }

    #[test]
    fn invalid_values_are_refused_by_name() {
        let cases: &[(&str, &str, &str)] = &[
            ("wifi_ssid", "", "wifi_ssid"),
            (
                "wifi_ssid",
                "a-network-name-that-is-far-too-long-for-wifi",
                "wifi_ssid",
            ),
            ("node_number", "12ab", "node_number"),
            ("iax_port", "0", "iax_port"),
            ("iax_port", "70000", "iax_port"),
            ("link_allowlist", "123456,abc", "link_allowlist"),
            ("nodes", "654321=not-an-ip", "nodes"),
            ("dns_domain", "not a domain", "dns_domain"),
            ("status_led_gpio", "3", "status_led_gpio"),
            ("status_led_gpio", "x", "status_led_gpio"),
            ("wifi_pass", "short", "wifi_pass"),
            ("statpost_url", "ftp://stats.example.org/", "statpost_url"),
            (
                "statpost_url",
                "http://stats.example.org/u?x=1",
                "statpost_url",
            ),
            ("statpost_interval", "29", "statpost_interval"),
            ("statpost_interval", "601", "statpost_interval"),
            ("statpost_interval", "sixty", "statpost_interval"),
        ];
        for (k, v, field) in cases {
            let mut f: Vec<(&str, &str)> =
                base_form().into_iter().filter(|(n, _)| n != k).collect();
            f.push((k, v));
            let r = from_form(&example(), &form(&f)).unwrap_err();
            assert!(
                r.problems.iter().any(|p| p.field == *field),
                "{k}={v}: {:?}",
                r.problems
            );
            for p in &r.problems {
                // Messages name fields, never echo what was typed.
                if v.len() >= 3 {
                    assert!(!p.message.contains(v), "{k}: {}", p.message);
                }
            }
        }
    }

    #[test]
    fn inbound_lists_and_announcements_use_the_device_rules() {
        let mut f = base_form();
        f.push(("inbound_allow", "654321 654322"));
        f.push(("inbound_deny", "1999"));
        f.push(("announce_mode", "all"));
        f.retain(|(k, _)| *k != "announce");
        let u = from_form(&example(), &form(&f)).unwrap();
        assert!(u
            .writes
            .contains(&Write::Str("in_allow", "654321,654322".into())));
        assert!(u.writes.contains(&Write::Str("in_deny", "1999".into())));
        assert!(u
            .writes
            .contains(&Write::Str("announce_mode", "all".into())));
        assert!(u.writes.contains(&Write::U8("announce", 0)));
        assert_eq!(u.auto_update, None);
        for (k, v) in [
            ("inbound_allow", "12x"),
            ("inbound_deny", "abc"),
            ("announce_mode", "everyone"),
        ] {
            let mut f = base_form();
            f.push((k, v));
            let r = from_form(&example(), &form(&f)).unwrap_err();
            assert!(r.problems.iter().any(|p| p.field == k), "{k}");
        }
        let text = export(&u.next);
        assert!(text.contains("\"inbound_allow\": \"654321,654322\""));
        assert!(text.contains("\"announce\": false"));
        assert!(text.contains("\"announce_mode\": \"all\""));
        assert!(!text.contains(AUTO_UPDATE), "no update service, no setting");
        assert_eq!(
            import(&u.next, &text).unwrap().writes,
            alloc::vec::Vec::new()
        );
    }

    #[test]
    fn the_startup_link_is_checked_like_the_device_does() {
        let with = |pairs: &[(&'static str, &'static str)]| {
            let mut f = base_form();
            f.extend_from_slice(pairs);
            from_form(&example(), &form(&f))
        };
        let u = with(&[
            ("startup_link", "654321"),
            ("startup_link_mode", "transceive"),
        ])
        .unwrap();
        assert!(u
            .writes
            .contains(&Write::Str("startup_link", "654321".into())));
        assert!(u
            .writes
            .contains(&Write::Str("startup_mode", "transceive".into())));
        for (pairs, field) in [
            (&[("startup_link", "65x")][..], "startup_link"),
            (&[("startup_link", "123456")], "startup_link"),
            (
                &[("startup_link", "654321"), ("link_allowlist", "1999")],
                "startup_link",
            ),
            (
                &[("startup_link", "654321"), ("startup_link_mode", "both")],
                "startup_link_mode",
            ),
        ] {
            let r = with(pairs).unwrap_err();
            assert!(r.problems.iter().any(|p| p.field == field), "{pairs:?}");
        }
    }

    #[test]
    fn automatic_updates_go_through_the_update_service() {
        let mut cur = example();
        cur.set(AUTO_UPDATE, Value::Flag(false));
        let mut f = base_form();
        f.push((AUTO_UPDATE, "on"));
        let u = from_form(&cur, &form(&f)).unwrap();
        assert_eq!(u.auto_update, Some(true));
        assert!(
            u.writes.is_empty(),
            "never an NVS write here: {:?}",
            u.writes
        );
        let text = export(&u.next);
        assert!(text.contains("\"ota_auto_update\": true"));
        let back = import(&cur, &text).unwrap();
        assert_eq!(back.auto_update, Some(true));
        // Without an update service the field is ignored.
        let u = from_form(&example(), &form(&f)).unwrap();
        assert_eq!(u.auto_update, None);
    }

    #[test]
    fn rejected_forms_never_keep_secrets() {
        let mut f = base_form();
        f.retain(|(k, _)| *k != "node_number");
        f.push(("node_number", "bad"));
        f.push(("node_password", "example-node-password"));
        let r = from_form(&example(), &form(&f)).unwrap_err();
        assert!(!format!("{:?}", r.entered).contains("example-node-password"));
    }

    #[test]
    fn export_has_no_secrets_and_round_trips() {
        let mut s = example();
        s.set("link_allowlist", Value::Text("654321".into()));
        s.set("status_led_gpio", Value::Gpio(48));
        let text = export(&s);
        assert!(text.contains("\"format\": \"asterism-config\""));
        assert!(text.contains("\"version\": 1"));
        assert!(text.contains("\"wifi_ssid\": \"example-network\""));
        assert!(text.contains("\"iax_port\": 4569"));
        assert!(text.contains("\"webui\": true"));
        for f in FIELDS.iter().filter(|f| f.kind == Kind::Secret) {
            assert!(!text.contains(f.name), "{}", f.name);
        }
        let u = import(&s, &text).unwrap();
        assert!(u.writes.is_empty(), "{:?}", u.writes);
        assert_eq!(u.next, s);
    }

    #[test]
    fn import_replaces_non_secrets_and_keeps_secrets() {
        let current = example();
        let text = r#"{"format":"asterism-config","version":1,"settings":{
            "wifi_ssid":"example-network-2","node_number":"654321","echo_test":true}}"#;
        let u = import(&current, text).unwrap();
        assert_eq!(u.next.text("wifi_ssid"), Some("example-network-2"));
        assert_eq!(u.next.secret("wifi_pass"), SecretState::Set);
        assert_eq!(u.next.secret("node_password"), SecretState::Set);
        assert!(u.writes.contains(&Write::Erase("iax_port")));
        assert!(u.writes.contains(&Write::U8("echo_test", 1)));
        assert!(u
            .writes
            .iter()
            .all(|w| !matches!(w.key(), "wifi_pass" | "node_password" | "test_secret")));
    }

    #[test]
    fn import_refusals() {
        let s = example();
        for (text, why) in [
            ("not json", "JSON"),
            ("[]", "not an Asterism"),
            (
                r#"{"format":"other","version":1,"settings":{}}"#,
                "not an Asterism",
            ),
            (
                r#"{"format":"asterism-config","version":2,"settings":{}}"#,
                "different version",
            ),
            (r#"{"format":"asterism-config","version":1}"#, "no settings"),
            (
                r#"{"format":"asterism-config","version":1,"settings":{"wifi_ssid":"x","node_number":"1","wifi_pass":"example-pass"}}"#,
                "never contain secrets",
            ),
            (
                r#"{"format":"asterism-config","version":1,"settings":{"wifi_ssid":"x","node_number":"1","bogus":1}}"#,
                "does not know",
            ),
            (
                r#"{"format":"asterism-config","version":1,"settings":{"wifi_ssid":"x","node_number":"1","iax_port":"x"}}"#,
                "wrong type",
            ),
            (
                r#"{"format":"asterism-config","version":1,"settings":{"node_number":"1"}}"#,
                "required",
            ),
        ] {
            let p = import(&s, text).unwrap_err();
            assert!(p.iter().any(|p| p.message.contains(why)), "{text}: {p:?}");
            assert!(!format!("{p:?}").contains("example-pass"));
        }
    }

    /// The schema matches the keys `provision` writes: same NVS key, type
    /// and secrecy for every field here.
    #[test]
    fn schema_matches_provision_py() {
        let text = include_str!("../../../firmware/tools/provision.py");
        let start = text.find("KEYS: dict").expect("KEYS table in provision.py");
        let table = &text[start
            ..text[start..]
                .find("\n}\n")
                .map(|e| start + e)
                .expect("end of KEYS")];
        for f in FIELDS.iter().filter(|f| f.kind != Kind::AutoUpdate) {
            let line = table
                .lines()
                .find(|l| l.trim_start().starts_with(&format!("\"{}\":", f.name)))
                .unwrap_or_else(|| panic!("{} missing from provision.py KEYS", f.name));
            let secret = if f.kind == Kind::Secret {
                "True"
            } else {
                "False"
            };
            let expected = format!("(\"{}\", \"{}\", {secret})", f.nvs, f.kind.nvs_type());
            assert!(line.contains(&expected), "{}: {line} vs {expected}", f.name);
        }
        let bools = text
            .lines()
            .find(|l| l.starts_with("BOOL_KEYS"))
            .expect("BOOL_KEYS");
        for f in FIELDS {
            if matches!(f.kind, Kind::Flag { .. }) {
                assert!(
                    bools.contains(&format!("\"{}\"", f.name)),
                    "{} not in BOOL_KEYS",
                    f.name
                );
            }
        }
    }
}
