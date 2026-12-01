//! Settings: what a Bluetooth client may write ([`Field`]), and every
//! provisioning key with its NVS name and type ([`KEYS`], the same table
//! as `KEYS` in `firmware/tools/provision.py`), so a write can be checked
//! against the whole configuration.
//!
//! Values travel as UTF-8 text exactly as they are written in
//! `firmware/secrets.toml`: `"4569"` for a port, `"true"`/`"false"` for a
//! switch, `"1999,2000"` for a list.

use alloc::collections::BTreeMap;
use alloc::string::String;
use core::fmt;

/// How a key is stored in NVS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A string.
    Str,
    /// A u16 (the IAX2 port).
    U16,
    /// A u8 number (a GPIO).
    U8,
    /// A u8 that is 0 or 1, written as `true`/`false`.
    Bool,
}

/// One provisioning key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    /// Its name in `secrets.toml` (and in validation messages).
    pub name: &'static str,
    /// Its NVS key (at most 15 characters), namespace `asterism`.
    pub nvs: &'static str,
    /// Its NVS type.
    pub kind: Kind,
    /// Never read back, logged or shown.
    pub secret: bool,
}

const fn key(name: &'static str, nvs: &'static str, kind: Kind, secret: bool) -> Key {
    Key {
        name,
        nvs,
        kind,
        secret,
    }
}

/// Every provisioning key, in `provision.py`'s order, then the keys this
/// profile added (`button_gpio`, `ble_boot_window`).
pub const KEYS: &[Key] = &[
    key("wifi_ssid", "wifi_ssid", Kind::Str, false),
    key("wifi_pass", "wifi_pass", Kind::Str, true),
    key("node_number", "node_number", Kind::Str, false),
    key("node_password", "node_password", Kind::Str, true),
    key("iax_port", "iax_port", Kind::U16, false),
    key("callsign", "callsign", Kind::Str, false),
    key("test_client_user", "test_user", Kind::Str, false),
    key("test_client_secret", "test_secret", Kind::Str, true),
    key("test_may_command", "test_may_cmd", Kind::Bool, false),
    key("link_allowlist", "link_allow", Kind::Str, false),
    key("echo_test", "echo_test", Kind::Bool, false),
    key("status_led_gpio", "status_led_gpio", Kind::U8, false),
    key("nodes", "nodes", Kind::Str, false),
    key("dns_domain", "dns_domain", Kind::Str, false),
    key("allow_same_nat", "same_nat", Kind::Bool, false),
    key("button_gpio", "button_gpio", Kind::U8, false),
    key("ble_boot_window", "ble_boot_window", Kind::Bool, false),
];

/// The web UI's admin password (`web_admin_password`, write-only). Its
/// stored form, NVS key and policy belong to the web UI
/// (`asterism_plugin_webui::password`): the board stores only the salted
/// PBKDF2-HMAC-SHA256 record that `set_admin_password` makes, under
/// [`asterism_plugin_webui::password::NVS_KEY`], never the text. It is not
/// in [`KEYS`], so the stored record is never read back as a setting; a
/// commit writes it with [`crate::staging::Write::AdminPassword`].
pub const ADMIN_PASSWORD: Key = key(
    "web_admin_password",
    asterism_plugin_webui::password::NVS_KEY,
    Kind::Str,
    true,
);

/// The key named `name` in `secrets.toml`.
pub fn key_named(name: &str) -> Option<&'static Key> {
    KEYS.iter().find(|k| k.name == name)
}

/// A setting a client may write, with its one-byte id on the wire. Ids
/// are never reused; a client that meets an id it does not know in the
/// Info characteristic ignores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Field {
    /// `wifi_ssid`. Required.
    WifiSsid = 0x01,
    /// `wifi_pass`. Required (`""` for an open network). Secret.
    WifiPass = 0x02,
    /// `node_number`. Required.
    NodeNumber = 0x03,
    /// `node_password`. Secret.
    NodePassword = 0x04,
    /// `iax_port`.
    IaxPort = 0x05,
    /// `callsign`.
    Callsign = 0x06,
    /// `web_admin_password`: the LAN web page's admin password. Secret.
    /// Stored only as the web UI's salted record ([`ADMIN_PASSWORD`]).
    WebAdminPassword = 0x07,
    /// `link_allowlist`.
    LinkAllowlist = 0x10,
    /// `nodes`.
    Nodes = 0x11,
    /// `dns_domain`.
    DnsDomain = 0x12,
    /// `allow_same_nat`.
    AllowSameNat = 0x13,
    /// `status_led_gpio`. Generic build only.
    StatusLedGpio = 0x20,
    /// `button_gpio`. Generic build only.
    ButtonGpio = 0x21,
    /// `ble_boot_window`: open a 5-minute onboarding window after every
    /// power-on.
    BleBootWindow = 0x22,
}

/// Every field, in id order.
pub const FIELDS: [Field; 14] = [
    Field::WifiSsid,
    Field::WifiPass,
    Field::NodeNumber,
    Field::NodePassword,
    Field::IaxPort,
    Field::Callsign,
    Field::WebAdminPassword,
    Field::LinkAllowlist,
    Field::Nodes,
    Field::DnsDomain,
    Field::AllowSameNat,
    Field::StatusLedGpio,
    Field::ButtonGpio,
    Field::BleBootWindow,
];

/// What a board's firmware can use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BoardCaps {
    /// The board takes `status_led_gpio` and `button_gpio` (the generic
    /// build; a board crate with fixed pins does not).
    pub gpio_settings: bool,
}

impl Field {
    /// The field with wire id `id`.
    pub fn from_id(id: u8) -> Option<Field> {
        FIELDS.iter().copied().find(|f| *f as u8 == id)
    }

    /// Its wire id.
    pub fn id(self) -> u8 {
        self as u8
    }

    /// Its provisioning key.
    pub fn key(self) -> &'static Key {
        if self == Field::WebAdminPassword {
            return &ADMIN_PASSWORD;
        }
        let name = match self {
            Field::WifiSsid => "wifi_ssid",
            Field::WifiPass => "wifi_pass",
            Field::NodeNumber => "node_number",
            Field::NodePassword => "node_password",
            Field::IaxPort => "iax_port",
            Field::Callsign => "callsign",
            Field::WebAdminPassword => "web_admin_password",
            Field::LinkAllowlist => "link_allowlist",
            Field::Nodes => "nodes",
            Field::DnsDomain => "dns_domain",
            Field::AllowSameNat => "allow_same_nat",
            Field::StatusLedGpio => "status_led_gpio",
            Field::ButtonGpio => "button_gpio",
            Field::BleBootWindow => "ble_boot_window",
        };
        // Every other field's key is in KEYS (tested).
        key_named(name).unwrap_or(&KEYS[0])
    }

    /// Its name in `secrets.toml`.
    pub fn name(self) -> &'static str {
        self.key().name
    }

    /// Write-only: never read back, logged or shown.
    pub fn secret(self) -> bool {
        self.key().secret
    }

    /// The node cannot run without it, so it cannot be cleared.
    pub fn required(self) -> bool {
        matches!(self, Field::WifiSsid | Field::WifiPass | Field::NodeNumber)
    }

    /// Whether this board takes it.
    pub fn supported(self, caps: BoardCaps) -> bool {
        match self {
            Field::StatusLedGpio | Field::ButtonGpio => caps.gpio_settings,
            _ => true,
        }
    }
}

/// A configuration as text, keyed by `secrets.toml` name: what NVS holds,
/// or that merged with staged changes. Its `Debug` output lists key names
/// only.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Settings(BTreeMap<&'static str, String>);

impl Settings {
    /// An empty configuration.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets a key; unknown names are ignored.
    pub fn set(&mut self, name: &str, value: impl Into<String>) {
        if let Some(k) = key_named(name) {
            self.0.insert(k.name, value.into());
        }
    }

    /// Removes a key.
    pub fn remove(&mut self, name: &str) {
        self.0.remove(name);
    }

    /// A key's value.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    /// Whether a key is set.
    pub fn contains(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    /// The keys that are set, with their values.
    pub fn iter(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.0.iter().map(|(k, v)| (*k, v.as_str()))
    }

    /// The fields that are set (secrets included: only that they are set).
    pub fn fields(&self) -> impl Iterator<Item = Field> + '_ {
        FIELDS.iter().copied().filter(|f| self.contains(f.name()))
    }
}

impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn every_field_has_a_key_and_ids_round_trip() {
        for f in FIELDS {
            assert_eq!(f.key().name, f.name());
            if f != Field::WebAdminPassword {
                assert!(key_named(f.name()).is_some(), "{f:?}");
            }
            assert_eq!(Field::from_id(f.id()), Some(f));
        }
        assert_eq!(Field::from_id(0x00), None);
        assert_eq!(Field::from_id(0xff), None);
    }

    #[test]
    fn nvs_keys_fit_in_15_characters_and_are_unique() {
        for (i, k) in KEYS.iter().enumerate() {
            assert!(k.nvs.len() <= 15, "{}", k.nvs);
            assert!(KEYS[i + 1..]
                .iter()
                .all(|o| o.nvs != k.nvs && o.name != k.name));
        }
    }

    #[test]
    fn secrets_are_the_password_keys() {
        let secret: alloc::vec::Vec<_> = KEYS.iter().filter(|k| k.secret).map(|k| k.name).collect();
        assert_eq!(secret, ["wifi_pass", "node_password", "test_client_secret"]);
        assert!(Field::WebAdminPassword.secret());
    }

    #[test]
    fn the_admin_password_uses_the_web_ui_store() {
        let all = BoardCaps {
            gpio_settings: true,
        };
        assert!(Field::WebAdminPassword.supported(all));
        assert!(Field::WebAdminPassword.supported(BoardCaps::default()));
        assert_eq!(Field::WebAdminPassword.key().nvs, "webui_admin");
        // Not a readable setting: the record is never read back as text,
        // and a merged configuration never holds the password.
        assert!(key_named("web_admin_password").is_none());
        assert!(KEYS.iter().all(|k| k.nvs != "webui_admin"));
        let mut s = Settings::new();
        s.set("web_admin_password", "example-admin-password");
        assert!(!s.contains("web_admin_password"));
    }

    #[test]
    fn settings_debug_shows_names_only() {
        let mut s = Settings::new();
        s.set("wifi_pass", "example-passphrase");
        s.set("not_a_key", "x");
        assert_eq!(format!("{s:?}"), "{\"wifi_pass\"}");
        assert_eq!(
            s.fields().collect::<alloc::vec::Vec<_>>(),
            [Field::WifiPass]
        );
    }
}
