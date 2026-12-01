//! Validation of a whole configuration, with the rules of `validate()` in
//! `firmware/tools/provision.py` (and the firmware's own checks in
//! `asterism-platform-esp32::config`), plus the keys this profile added.
//!
//! Problems name the key, never the value.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use asterism_core::lookup::{is_node_number, parse_node_table};
use asterism_plugin_lookup_asl_dns::valid_domain;

use crate::field::{key_named, Kind, Settings, KEYS};

/// Most entries in `nodes` (`MAX_NODE_TABLE` in the firmware).
pub const MAX_NODE_TABLE: usize = 16;
/// Longest string value, bytes (as `provision.py`).
pub const MAX_VALUE: usize = 1000;
/// Shortest and longest `web_admin_password`, bytes.
pub const ADMIN_PASSWORD_LEN: (usize, usize) = (12, 128);

/// Why a value or configuration was refused. On the wire it is the low
/// five bits of an ATT application error (`0x80 + code`) and the first
/// byte of the Status error record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Code {
    /// A required key is missing.
    Missing = 1,
    /// Longer than allowed.
    TooLong = 2,
    /// A length outside the allowed range (passphrase, password).
    BadLength = 3,
    /// Not in the expected form (node number, list, table, domain).
    BadFormat = 4,
    /// A number outside its range, or a GPIO that is not allowed.
    OutOfRange = 5,
    /// Two keys that only work together; one is missing.
    Together = 6,
    /// A reserved name.
    Reserved = 7,
    /// Contains a line break.
    MultiLine = 8,
    /// This board does not take this field.
    NotOnThisBoard = 9,
    /// A required field cannot be cleared.
    Required = 10,
    /// The field id is unknown to this firmware.
    UnknownField = 11,
    /// Two keys clash (the button and the LED on one GPIO).
    Conflict = 12,
    /// Writing the configuration to flash failed.
    StorageFailed = 13,
    /// A write that does not follow the profile's format.
    Malformed = 14,
    /// Apply with nothing staged.
    NothingToApply = 15,
    /// The link is not allowed to change settings (not paired with a
    /// passkey, or no button press admitted it).
    NotAdmitted = 16,
    /// An apply is in progress or done; the board is about to restart.
    Busy = 17,
}

impl Code {
    /// The code with value `v`.
    pub fn from_u8(v: u8) -> Option<Code> {
        use Code::*;
        [
            Missing,
            TooLong,
            BadLength,
            BadFormat,
            OutOfRange,
            Together,
            Reserved,
            MultiLine,
            NotOnThisBoard,
            Required,
            UnknownField,
            Conflict,
            StorageFailed,
            Malformed,
            NothingToApply,
            NotAdmitted,
            Busy,
        ]
        .into_iter()
        .find(|c| *c as u8 == v)
    }
}

/// One refusal: the key (if any), a code and a message that names the key
/// but never contains its value.
#[derive(Clone, PartialEq, Eq)]
pub struct Problem {
    /// The `secrets.toml` key name, or `None` for the whole write.
    pub key: Option<&'static str>,
    /// Why.
    pub code: Code,
    /// For people: `wifi_pass must be empty or 8 to 64 bytes`.
    pub message: String,
}

impl Problem {
    /// A problem with `key`.
    pub fn new(key: &'static str, code: Code, message: impl Into<String>) -> Self {
        Problem {
            key: Some(key),
            code,
            message: message.into(),
        }
    }

    /// A problem with the write as a whole.
    pub fn general(code: Code, message: impl Into<String>) -> Self {
        Problem {
            key: None,
            code,
            message: message.into(),
        }
    }
}

impl fmt::Debug for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Problem({:?}: {})", self.code, self.message)
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// GPIOs the generic build accepts for a status LED (as `LED_GPIOS` in
/// `provision.py` and `led_gpio_allowed` in the generic board crate).
pub fn led_gpio_allowed(gpio: u8) -> bool {
    matches!(gpio, 1 | 2 | 4..=18 | 21 | 38..=42 | 47 | 48)
}

/// GPIOs the generic build accepts for a button: the LED's, plus GPIO0
/// (the BOOT button on most boards; a strapping pin only while the chip
/// resets, so reading it afterwards is safe).
pub fn button_gpio_allowed(gpio: u8) -> bool {
    gpio == 0 || led_gpio_allowed(gpio)
}

/// The words a switch may be written as.
pub fn parse_bool(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// Splits a list on commas and whitespace, as `split_list` in
/// `provision.py`.
pub fn split_list(v: &str) -> Vec<&str> {
    v.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|e| !e.is_empty())
        .collect()
}

fn digits(v: &str) -> bool {
    !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())
}

fn gpio_list(allowed: fn(u8) -> bool) -> String {
    let mut out = String::new();
    let mut g = 0u8;
    while g < 49 {
        if allowed(g) {
            let start = g;
            while g < 48 && allowed(g + 1) {
                g += 1;
            }
            if !out.is_empty() {
                out.push_str(", ");
            }
            if g == start {
                out.push_str(&start.to_string());
            } else if g == start + 1 {
                out.push_str(&format!("{start}, {g}"));
            } else {
                out.push_str(&format!("{start} to {g}"));
            }
        }
        g += 1;
    }
    out
}

/// Every problem with `values`, in [`KEYS`] order, then general ones.
/// Empty when the configuration may be written.
pub fn validate(values: &Settings) -> Vec<Problem> {
    let mut errs = Vec::new();
    let get = |k: &str| values.get(k);

    match get("wifi_ssid") {
        None | Some("") => errs.push(Problem::new(
            "wifi_ssid",
            Code::Missing,
            "wifi_ssid is missing",
        )),
        Some(s) if s.len() > 32 => errs.push(Problem::new(
            "wifi_ssid",
            Code::TooLong,
            "wifi_ssid is longer than 32 bytes",
        )),
        _ => {}
    }
    match get("wifi_pass") {
        None => errs.push(Problem::new(
            "wifi_pass",
            Code::Missing,
            "wifi_pass is missing (set it to \"\" for an open network)",
        )),
        Some(p) if !p.is_empty() && !(8..=64).contains(&p.len()) => errs.push(Problem::new(
            "wifi_pass",
            Code::BadLength,
            "wifi_pass must be empty or 8 to 64 bytes",
        )),
        _ => {}
    }
    if !get("node_number").is_some_and(is_node_number) {
        errs.push(Problem::new(
            "node_number",
            Code::BadFormat,
            "node_number is missing or not 1 to 10 digits",
        ));
    }
    if let Some(p) = get("iax_port") {
        if !(digits(p) && (1..=65535).contains(&p.parse::<u64>().unwrap_or(0))) {
            errs.push(Problem::new(
                "iax_port",
                Code::OutOfRange,
                "iax_port must be 1 to 65535",
            ));
        }
    }
    if values.contains("test_client_user") != values.contains("test_client_secret") {
        errs.push(Problem::new(
            "test_client_user",
            Code::Together,
            "test_client_user and test_client_secret go together",
        ));
    }
    if matches!(get("test_client_user"), Some("radio" | "allstar-public")) {
        errs.push(Problem::new(
            "test_client_user",
            Code::Reserved,
            "test_client_user must not be radio or allstar-public",
        ));
    }
    if let Some(v) = get("nodes") {
        if let Err(e) = parse_node_table(v, MAX_NODE_TABLE) {
            errs.push(Problem::new(
                "nodes",
                Code::BadFormat,
                format!("nodes {e} (node=ip:port entries, at most {MAX_NODE_TABLE})"),
            ));
        }
    }
    if get("dns_domain").is_some_and(|d| !valid_domain(d)) {
        errs.push(Problem::new(
            "dns_domain",
            Code::BadFormat,
            "dns_domain is not a DNS name",
        ));
    }
    if let Some(v) = get("link_allowlist") {
        let nodes = split_list(v);
        if nodes.is_empty() || !nodes.iter().all(|n| is_node_number(n)) {
            errs.push(Problem::new(
                "link_allowlist",
                Code::BadFormat,
                "link_allowlist must be comma-separated node numbers",
            ));
        }
    }
    let gpio = |name: &'static str, allowed: fn(u8) -> bool, errs: &mut Vec<Problem>| {
        let v = get(name)?;
        let g = v.trim();
        let n = digits(g)
            .then(|| g.parse::<u64>().ok())
            .flatten()
            .and_then(|n| u8::try_from(n).ok())
            .filter(|n| allowed(*n));
        if n.is_none() {
            errs.push(Problem::new(
                name,
                Code::OutOfRange,
                format!("{name} must be one of {}", gpio_list(allowed)),
            ));
        }
        n
    };
    let led = gpio("status_led_gpio", led_gpio_allowed, &mut errs);
    let button = gpio("button_gpio", button_gpio_allowed, &mut errs);
    if led.is_some() && led == button {
        errs.push(Problem::new(
            "button_gpio",
            Code::Conflict,
            "button_gpio and status_led_gpio must be different GPIOs",
        ));
    }
    if let Some(p) = get("web_admin_password") {
        let (min, max) = ADMIN_PASSWORD_LEN;
        if !(min..=max).contains(&p.len()) {
            errs.push(Problem::new(
                "web_admin_password",
                Code::BadLength,
                format!("web_admin_password must be {min} to {max} bytes"),
            ));
        }
    }
    for k in KEYS.iter().filter(|k| k.kind == Kind::Bool) {
        if get(k.name).is_some_and(|v| parse_bool(v).is_none()) {
            errs.push(Problem::new(
                k.name,
                Code::BadFormat,
                format!("{} must be true or false", k.name),
            ));
        }
    }
    for (name, v) in values.iter() {
        let kind = key_named(name).map_or(Kind::Str, |k| k.kind);
        if kind == Kind::Str && v.len() > MAX_VALUE {
            errs.push(Problem::new(
                name,
                Code::TooLong,
                format!("{name} is too long"),
            ));
        }
        if v.contains(['\n', '\r']) {
            errs.push(Problem::new(
                name,
                Code::MultiLine,
                format!("{name} must be a single line"),
            ));
        }
    }
    errs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Settings {
        let mut s = Settings::new();
        s.set("wifi_ssid", "example-network");
        s.set("wifi_pass", "example-passphrase");
        s.set("node_number", "123456");
        s
    }

    fn problems(s: &Settings) -> Vec<(&'static str, Code)> {
        validate(s)
            .into_iter()
            .map(|p| (p.key.unwrap_or("-"), p.code))
            .collect()
    }

    fn with(k: &str, v: &str) -> Vec<(&'static str, Code)> {
        let mut s = base();
        s.set(k, v);
        problems(&s)
    }

    #[test]
    fn a_minimal_configuration_passes() {
        assert!(validate(&base()).is_empty());
        let mut s = base();
        s.set("wifi_pass", "");
        assert!(validate(&s).is_empty(), "open network");
    }

    #[test]
    fn required_keys() {
        let empty = problems(&Settings::new());
        assert_eq!(
            empty,
            [
                ("wifi_ssid", Code::Missing),
                ("wifi_pass", Code::Missing),
                ("node_number", Code::BadFormat)
            ]
        );
    }

    #[test]
    fn wifi_rules_match_provision() {
        assert_eq!(
            with("wifi_ssid", &"x".repeat(33)),
            [("wifi_ssid", Code::TooLong)]
        );
        assert!(with("wifi_ssid", &"x".repeat(32)).is_empty());
        // 32 bytes of UTF-8, fewer characters.
        assert!(with("wifi_ssid", &"é".repeat(16)).is_empty());
        assert_eq!(with("wifi_pass", "short"), [("wifi_pass", Code::BadLength)]);
        assert!(with("wifi_pass", &"x".repeat(8)).is_empty());
        assert!(with("wifi_pass", &"x".repeat(64)).is_empty());
        assert_eq!(
            with("wifi_pass", &"x".repeat(65)),
            [("wifi_pass", Code::BadLength)]
        );
    }

    #[test]
    fn node_number_and_port() {
        for bad in ["", "12a", "12345678901", "-1", "١٢٣"] {
            assert_eq!(
                with("node_number", bad),
                [("node_number", Code::BadFormat)],
                "{bad}"
            );
        }
        assert!(with("node_number", "1234567890").is_empty());
        for bad in ["0", "65536", "", "45 69", "+4569", "999999"] {
            assert_eq!(
                with("iax_port", bad),
                [("iax_port", Code::OutOfRange)],
                "{bad:?}"
            );
        }
        assert!(with("iax_port", "65535").is_empty());
        assert!(with("iax_port", "1").is_empty());
    }

    #[test]
    fn lists_tables_and_domains() {
        assert!(with("link_allowlist", "1999, 2000").is_empty());
        assert_eq!(
            with("link_allowlist", ""),
            [("link_allowlist", Code::BadFormat)]
        );
        assert_eq!(
            with("link_allowlist", "1999,abc"),
            [("link_allowlist", Code::BadFormat)]
        );
        assert!(with("nodes", "654321=192.0.2.10:4569, 654322=[2001:db8::1]:4570").is_empty());
        assert_eq!(
            with("nodes", "654321=example.org"),
            [("nodes", Code::BadFormat)]
        );
        assert_eq!(
            with("nodes", "1=192.0.2.1,1=192.0.2.2"),
            [("nodes", Code::BadFormat)]
        );
        let seventeen: Vec<String> = (1..=17).map(|n| format!("{n}=192.0.2.1")).collect();
        assert_eq!(
            with("nodes", &seventeen.join(",")),
            [("nodes", Code::BadFormat)]
        );
        assert!(with("dns_domain", "nodes.example.org").is_empty());
        assert_eq!(
            with("dns_domain", "localhost"),
            [("dns_domain", Code::BadFormat)]
        );
    }

    #[test]
    fn nodes_problem_names_the_entry_not_the_address() {
        let p = validate(&{
            let mut s = base();
            s.set("nodes", "654321=203.0.113.99:0");
            s
        });
        assert_eq!(p.len(), 1);
        assert!(p[0].message.contains("entry 1"), "{}", p[0].message);
        assert!(!p[0].message.contains("203.0.113.99"));
    }

    #[test]
    fn switches_and_gpios() {
        for ok in ["true", "FALSE", "1", "0", "yes", "off"] {
            assert!(with("allow_same_nat", ok).is_empty(), "{ok}");
            assert!(with("ble_boot_window", ok).is_empty(), "{ok}");
        }
        assert_eq!(
            with("allow_same_nat", "maybe"),
            [("allow_same_nat", Code::BadFormat)]
        );
        assert!(with("status_led_gpio", "48").is_empty());
        assert_eq!(
            with("status_led_gpio", "0"),
            [("status_led_gpio", Code::OutOfRange)]
        );
        assert_eq!(
            with("status_led_gpio", "19"),
            [("status_led_gpio", Code::OutOfRange)]
        );
        assert!(with("button_gpio", "0").is_empty());
        assert_eq!(
            with("button_gpio", "45"),
            [("button_gpio", Code::OutOfRange)]
        );
        let mut s = base();
        s.set("status_led_gpio", "21");
        s.set("button_gpio", "21");
        assert_eq!(problems(&s), [("button_gpio", Code::Conflict)]);
    }

    #[test]
    fn gpio_message_lists_ranges_like_the_docs() {
        let p = with("status_led_gpio", "99");
        assert_eq!(p.len(), 1);
        let msg = &validate(&{
            let mut s = base();
            s.set("status_led_gpio", "99");
            s
        })[0]
            .message;
        assert_eq!(
            msg,
            "status_led_gpio must be one of 1, 2, 4 to 18, 21, 38 to 42, 47, 48"
        );
    }

    #[test]
    fn test_client_pair_and_reserved_names() {
        assert_eq!(
            with("test_client_user", "example-client"),
            [("test_client_user", Code::Together)]
        );
        let mut s = base();
        s.set("test_client_user", "radio");
        s.set("test_client_secret", "x");
        assert_eq!(problems(&s), [("test_client_user", Code::Reserved)]);
    }

    #[test]
    fn admin_password_length_and_single_lines() {
        assert_eq!(
            with("web_admin_password", "short"),
            [("web_admin_password", Code::BadLength)]
        );
        assert!(with("web_admin_password", "a long enough password").is_empty());
        assert_eq!(
            with("callsign", "N0CALL\nX"),
            [("callsign", Code::MultiLine)]
        );
        assert_eq!(
            with("callsign", &"x".repeat(1001)),
            [("callsign", Code::TooLong)]
        );
    }

    #[test]
    fn messages_never_contain_values() {
        let mut s = Settings::new();
        let secret = "example-secret-value\n";
        for k in KEYS {
            s.set(k.name, secret);
        }
        for p in validate(&s) {
            assert!(!p.message.contains("example-secret"), "{}", p.message);
        }
    }

    #[test]
    fn codes_round_trip() {
        for v in 0..=32u8 {
            if let Some(c) = Code::from_u8(v) {
                assert_eq!(c as u8, v);
            }
        }
        assert_eq!(Code::from_u8(17), Some(Code::Busy));
        assert_eq!(Code::from_u8(18), None);
    }
}
