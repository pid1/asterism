//! Staged settings and the plan that commits them.
//!
//! Setting writes only change [`Staging`], in RAM. Nothing reaches flash
//! until a client sends "apply": then the staged changes are merged with
//! the stored configuration, the result is validated as a whole
//! ([`crate::validate`]), and [`Staging::plan`] returns the NVS writes as
//! one ordered [`Plan`]. A dropped connection discards the staging, so it
//! can never leave half a configuration.
//!
//! NVS has no multi-key transactions, so the plan is ordered to fail safe:
//! it first erases `wifi_ssid` and writes it back last. If power is lost
//! part-way, the board finds no `wifi_ssid` at the next boot, reports
//! itself not provisioned and opens an onboarding window, rather than run
//! with a mix of old and new settings.
//!
//! The web UI's admin password is the one field never stored as written:
//! the plan carries it as [`Write::AdminPassword`], and the platform stores
//! [`admin_record`] of it (the web UI's salted PBKDF2-HMAC-SHA256 record,
//! with a fresh random salt) under the web UI's NVS key.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use asterism_plugin_webui::password::{self, Kdf, NewPasswordProblem, SALT_LEN};

use crate::field::{BoardCaps, Field, Kind, Settings};
use crate::validate::{parse_bool, split_list, validate, Code, Problem, MAX_VALUE};
use crate::wire::{Op, SettingWrite};

/// Most bytes staged at once, all fields together.
pub const MAX_STAGED: usize = 4096;

/// A staged change to one field.
#[derive(Clone, PartialEq, Eq)]
pub enum Change {
    /// Set to this text.
    Set(String),
    /// Remove the key: back to the default.
    Clear,
}

/// Changes received but not applied.
#[derive(Clone, Default)]
pub struct Staging {
    changes: BTreeMap<Field, Change>,
}

impl fmt::Debug for Staging {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set()
            .entries(self.changes.keys().map(|k| k.name()))
            .finish()
    }
}

/// One NVS operation, namespace `asterism`.
#[derive(Clone, PartialEq, Eq)]
pub enum Write {
    /// `nvs_set_str`.
    Str(&'static str, String),
    /// `nvs_set_u16`.
    U16(&'static str, u16),
    /// `nvs_set_u8`.
    U8(&'static str, u8),
    /// `nvs_erase_key` (absent is fine).
    Remove(&'static str),
    /// The web UI's admin password, already checked against its policy.
    /// The platform stores `admin_record(value, salt)` with a fresh random
    /// salt under [`password::NVS_KEY`]; the text itself is never stored.
    AdminPassword(String),
}

impl Write {
    /// The NVS key.
    pub fn key(&self) -> &'static str {
        match self {
            Write::Str(k, _) | Write::U16(k, _) | Write::U8(k, _) | Write::Remove(k) => k,
            Write::AdminPassword(_) => password::NVS_KEY,
        }
    }
}

impl fmt::Debug for Write {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Write::Str(k, _) => write!(f, "set {k}"),
            Write::U16(k, _) | Write::U8(k, _) => write!(f, "set {k}"),
            Write::Remove(k) => write!(f, "erase {k}"),
            Write::AdminPassword(_) => write!(f, "set {} (salted hash)", password::NVS_KEY),
        }
    }
}

/// The writes that commit a staging, in order. `Debug` shows keys only.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Plan {
    /// In order: erase `wifi_ssid`, the changes, write `wifi_ssid`.
    pub writes: Vec<Write>,
    /// The fields that change.
    pub fields: Vec<Field>,
}

impl Staging {
    /// Nothing staged.
    pub fn new() -> Self {
        Self::default()
    }

    /// True when nothing is staged.
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// Drops every staged change.
    pub fn clear(&mut self) {
        self.changes.clear();
    }

    /// The staged fields, in id order.
    pub fn fields(&self) -> impl Iterator<Item = Field> + '_ {
        self.changes.keys().copied()
    }

    fn staged_bytes(&self) -> usize {
        self.changes
            .values()
            .map(|c| match c {
                Change::Set(s) => s.len(),
                Change::Clear => 0,
            })
            .sum()
    }

    /// Takes one Setting write. Checks what can be checked on its own
    /// (known field, this board, length, one line, UTF-8); the value
    /// itself is checked with the whole configuration on apply, since a
    /// long value arrives in several appends.
    pub fn write(&mut self, w: SettingWrite<'_>, caps: BoardCaps) -> Result<(), Problem> {
        let field = w.field;
        let name = field.name();
        if field == Field::WebAdminPassword && w.op == Op::Clear {
            // Back to the default would reopen the web UI with the
            // well-known password; that takes `provision
            // --reset-admin-password` over USB.
            return Err(Problem::new(
                name,
                Code::Required,
                "web_admin_password cannot be cleared over Bluetooth; set a new one",
            ));
        }
        if !field.supported(caps) {
            return Err(Problem::new(
                name,
                Code::NotOnThisBoard,
                format!("{name} is not used on this board"),
            ));
        }
        let text = core::str::from_utf8(w.value)
            .map_err(|_| Problem::new(name, Code::Malformed, format!("{name} is not UTF-8")))?;
        if text.contains(['\n', '\r']) {
            return Err(Problem::new(
                name,
                Code::MultiLine,
                format!("{name} must be a single line"),
            ));
        }
        let new = match (w.op, self.changes.get(&field)) {
            (Op::Clear, _) => {
                if field.required() {
                    return Err(Problem::new(
                        name,
                        Code::Required,
                        format!("{name} is required and cannot be cleared"),
                    ));
                }
                Change::Clear
            }
            (Op::Set, _) => Change::Set(text.to_string()),
            (Op::Append, Some(Change::Set(prev))) => {
                let mut s = prev.clone();
                s.push_str(text);
                Change::Set(s)
            }
            (Op::Append, _) => {
                return Err(Problem::new(
                    name,
                    Code::Malformed,
                    format!("append to {name} without a set first"),
                ))
            }
        };
        let len = match &new {
            Change::Set(s) => s.len(),
            Change::Clear => 0,
        };
        let limit = match field.key().kind {
            Kind::Str => MAX_VALUE,
            Kind::U16 | Kind::U8 | Kind::Bool => 8,
        };
        if len > limit {
            return Err(Problem::new(
                name,
                Code::TooLong,
                format!("{name} is too long"),
            ));
        }
        let others = self.staged_bytes()
            - match self.changes.get(&field) {
                Some(Change::Set(s)) => s.len(),
                _ => 0,
            };
        if others + len > MAX_STAGED {
            return Err(Problem::general(
                Code::TooLong,
                format!("more than {MAX_STAGED} bytes staged; apply first"),
            ));
        }
        self.changes.insert(field, new);
        Ok(())
    }

    /// The configuration that applying would give: `stored` with the
    /// staged changes on top.
    pub fn merged(&self, stored: &Settings) -> Settings {
        let mut s = stored.clone();
        for (f, c) in &self.changes {
            match c {
                Change::Set(v) => s.set(f.name(), v.clone()),
                Change::Clear => s.remove(f.name()),
            }
        }
        s
    }

    /// Validates the merged configuration and returns the writes that
    /// commit it, or the first problem (in key order).
    pub fn plan(&self, stored: &Settings) -> Result<Plan, Problem> {
        if self.changes.is_empty() {
            return Err(Problem::general(
                Code::NothingToApply,
                "nothing to apply: no settings were written",
            ));
        }
        let merged = self.merged(stored);
        if let Some(p) = validate(&merged).into_iter().next() {
            return Err(p);
        }
        // The admin password is not part of the merged settings (it is
        // never read back); its policy is the web UI's.
        if let Some(Change::Set(pw)) = self.changes.get(&Field::WebAdminPassword) {
            password::check_policy(pw).map_err(admin_problem)?;
        }
        let ssid = merged.get("wifi_ssid").unwrap_or_default().to_string();
        let mut writes = vec_with(Write::Remove(Field::WifiSsid.key().nvs));
        for (f, c) in &self.changes {
            if *f == Field::WifiSsid {
                continue;
            }
            let k = f.key();
            writes.push(match c {
                Change::Clear => Write::Remove(k.nvs),
                Change::Set(v) if *f == Field::WebAdminPassword => Write::AdminPassword(v.clone()),
                Change::Set(v) => encode(k.nvs, k.kind, f, v)?,
            });
        }
        writes.push(Write::Str(Field::WifiSsid.key().nvs, ssid));
        Ok(Plan {
            writes,
            fields: self.changes.keys().copied().collect(),
        })
    }
}

/// The record stored for admin password `plaintext` with `salt` (16 random
/// bytes): the web UI's `set_admin_password(plaintext, salt, kdf).encode()`,
/// policy included. On the board `kdf` is the web UI's accelerated, sliced
/// PBKDF2 (a pure-software hash would hold the CPU for seconds).
pub fn admin_record(
    plaintext: &str,
    salt: [u8; SALT_LEN],
    kdf: &dyn Kdf,
) -> Result<String, Problem> {
    password::set_admin_password(plaintext, salt, kdf)
        .map(|r| r.encode())
        .map_err(admin_problem)
}

/// The web UI's policy refusal as a validation problem, worded as
/// `provision` words it; never contains the password.
fn admin_problem(p: NewPasswordProblem) -> Problem {
    let name = Field::WebAdminPassword.name();
    let (code, message) = match p {
        NewPasswordProblem::TooShort => (
            Code::BadLength,
            format!("{name} must be at least {} characters", password::MIN_LEN),
        ),
        NewPasswordProblem::TooLong => (
            Code::BadLength,
            format!("{name} must be at most {} characters", password::MAX_LEN),
        ),
        NewPasswordProblem::IsDefault => (
            Code::Reserved,
            format!("{name} must not be the default password"),
        ),
        NewPasswordProblem::NotOneLine | NewPasswordProblem::Mismatch => {
            (Code::MultiLine, format!("{name} must be a single line"))
        }
    };
    Problem::new(name, code, message)
}

fn vec_with(w: Write) -> Vec<Write> {
    let mut v = Vec::with_capacity(8);
    v.push(w);
    v
}

/// The NVS form of a validated value (as `build_image` in `provision.py`:
/// switches as 1 or 0, lists joined with commas).
fn encode(nvs: &'static str, kind: Kind, f: &Field, v: &str) -> Result<Write, Problem> {
    let bad = || {
        Problem::new(
            f.name(),
            Code::BadFormat,
            format!("{} is not valid", f.name()),
        )
    };
    Ok(match kind {
        Kind::Str => match f {
            Field::LinkAllowlist | Field::Nodes => Write::Str(nvs, split_list(v).join(",")),
            _ => Write::Str(nvs, v.to_string()),
        },
        Kind::U16 => Write::U16(nvs, v.trim().parse().map_err(|_| bad())?),
        Kind::U8 => Write::U8(nvs, v.trim().parse().map_err(|_| bad())?),
        Kind::Bool => Write::U8(nvs, u8::from(parse_bool(v).ok_or_else(bad)?)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const GENERIC: BoardCaps = BoardCaps {
        gpio_settings: true,
    };
    const FIXED: BoardCaps = BoardCaps {
        gpio_settings: false,
    };

    fn set(field: Field, v: &str) -> SettingWrite<'_> {
        SettingWrite {
            field,
            op: Op::Set,
            value: v.as_bytes(),
        }
    }

    fn stored() -> Settings {
        let mut s = Settings::new();
        s.set("wifi_ssid", "example-network");
        s.set("wifi_pass", "example-passphrase");
        s.set("node_number", "123456");
        s.set("iax_port", "4569");
        s
    }

    #[test]
    fn a_fresh_board_needs_the_required_fields() {
        let mut st = Staging::new();
        st.write(set(Field::WifiSsid, "example-network"), FIXED)
            .unwrap();
        let p = st.plan(&Settings::new()).unwrap_err();
        assert_eq!((p.key, p.code), (Some("wifi_pass"), Code::Missing));
        st.write(set(Field::WifiPass, "example-passphrase"), FIXED)
            .unwrap();
        st.write(set(Field::NodeNumber, "123456"), FIXED).unwrap();
        let plan = st.plan(&Settings::new()).unwrap();
        assert_eq!(
            plan.writes,
            vec![
                Write::Remove("wifi_ssid"),
                Write::Str("wifi_pass", "example-passphrase".into()),
                Write::Str("node_number", "123456".into()),
                Write::Str("wifi_ssid", "example-network".into()),
            ]
        );
        assert_eq!(
            plan.fields,
            [Field::WifiSsid, Field::WifiPass, Field::NodeNumber]
        );
    }

    #[test]
    fn a_change_keeps_the_rest_and_still_rewrites_the_ssid_last() {
        let mut st = Staging::new();
        st.write(set(Field::IaxPort, "4570"), FIXED).unwrap();
        st.write(set(Field::AllowSameNat, "false"), FIXED).unwrap();
        st.write(set(Field::LinkAllowlist, "1999 2000"), FIXED)
            .unwrap();
        let plan = st.plan(&stored()).unwrap();
        assert_eq!(
            plan.writes,
            vec![
                Write::Remove("wifi_ssid"),
                Write::U16("iax_port", 4570),
                Write::Str("link_allow", "1999,2000".into()),
                Write::U8("same_nat", 0),
                Write::Str("wifi_ssid", "example-network".into()),
            ]
        );
    }

    #[test]
    fn nothing_is_written_when_the_merged_configuration_is_invalid() {
        let mut st = Staging::new();
        st.write(set(Field::WifiPass, "short"), FIXED).unwrap();
        st.write(set(Field::Callsign, "N0CALL"), FIXED).unwrap();
        let p = st.plan(&stored()).unwrap_err();
        assert_eq!((p.key, p.code), (Some("wifi_pass"), Code::BadLength));
    }

    #[test]
    fn long_values_arrive_in_appends() {
        let mut st = Staging::new();
        let table = "654321=192.0.2.10:4569,654322=192.0.2.11:4569";
        let (a, b) = table.split_at(20);
        st.write(set(Field::Nodes, a), FIXED).unwrap();
        st.write(
            SettingWrite {
                field: Field::Nodes,
                op: Op::Append,
                value: b.as_bytes(),
            },
            FIXED,
        )
        .unwrap();
        assert_eq!(st.merged(&stored()).get("nodes"), Some(table));
        // A set starts the value again.
        st.write(set(Field::Nodes, "654321=192.0.2.10"), FIXED)
            .unwrap();
        assert_eq!(st.merged(&stored()).get("nodes"), Some("654321=192.0.2.10"));
        let p = Staging::new()
            .write(
                SettingWrite {
                    field: Field::Callsign,
                    op: Op::Append,
                    value: b"X",
                },
                FIXED,
            )
            .unwrap_err();
        assert_eq!(p.code, Code::Malformed);
    }

    #[test]
    fn clear_removes_optional_keys_only() {
        let mut st = Staging::new();
        let clear = |f| SettingWrite {
            field: f,
            op: Op::Clear,
            value: b"",
        };
        assert_eq!(
            st.write(clear(Field::WifiPass), FIXED).unwrap_err().code,
            Code::Required
        );
        st.write(clear(Field::IaxPort), FIXED).unwrap();
        let plan = st.plan(&stored()).unwrap();
        assert!(plan.writes.contains(&Write::Remove("iax_port")));
        assert!(!st.merged(&stored()).contains("iax_port"));
    }

    #[test]
    fn per_write_checks() {
        let mut st = Staging::new();
        assert_eq!(
            st.write(set(Field::ButtonGpio, "0"), FIXED)
                .unwrap_err()
                .code,
            Code::NotOnThisBoard
        );
        st.write(set(Field::ButtonGpio, "0"), GENERIC).unwrap();
        assert_eq!(
            st.write(set(Field::Callsign, "a\r"), FIXED)
                .unwrap_err()
                .code,
            Code::MultiLine
        );
        assert_eq!(
            st.write(
                SettingWrite {
                    field: Field::Callsign,
                    op: Op::Set,
                    value: &[0xff, 0xfe],
                },
                FIXED
            )
            .unwrap_err()
            .code,
            Code::Malformed
        );
        assert_eq!(
            st.write(set(Field::Nodes, &"1".repeat(1001)), FIXED)
                .unwrap_err()
                .code,
            Code::TooLong
        );
        assert_eq!(
            st.write(set(Field::IaxPort, "123456789"), FIXED)
                .unwrap_err()
                .code,
            Code::TooLong
        );
    }

    #[test]
    fn total_staged_bytes_are_bounded() {
        let mut st = Staging::new();
        let big = "x".repeat(1000);
        for f in [
            Field::Callsign,
            Field::Nodes,
            Field::DnsDomain,
            Field::LinkAllowlist,
        ] {
            st.write(set(f, &big), FIXED).unwrap();
        }
        // Replacing a value does not count it twice.
        st.write(set(Field::Nodes, &big), FIXED).unwrap();
        let p = st.write(set(Field::WifiSsid, &big), FIXED).unwrap_err();
        assert_eq!(p.code, Code::TooLong);
    }

    #[test]
    fn the_admin_password_is_committed_as_the_web_ui_record() {
        let mut st = Staging::new();
        st.write(set(Field::WebAdminPassword, "example-admin-pass-42"), FIXED)
            .unwrap();
        let plan = st.plan(&stored()).unwrap();
        assert_eq!(
            plan.writes,
            vec![
                Write::Remove("wifi_ssid"),
                Write::AdminPassword("example-admin-pass-42".into()),
                Write::Str("wifi_ssid", "example-network".into()),
            ]
        );
        assert_eq!(plan.writes[1].key(), "webui_admin");
        let dbg = format!("{plan:?}");
        assert!(!dbg.contains("example-admin-pass-42"), "{dbg}");
        assert!(dbg.contains("set webui_admin (salted hash)"), "{dbg}");
        // The shared test vector of the web UI and provision.py.
        let salt: [u8; 16] = core::array::from_fn(|i| i as u8);
        assert_eq!(
            admin_record("example-admin-pass-42", salt, &password::SoftKdf).unwrap(),
            "pbkdf2-sha256$20000$000102030405060708090a0b0c0d0e0f$1e98c01d6ccba00f41a37f8d7bd969feb2c8961f0bf43be174b9f51d3462886a"
        );
    }

    #[test]
    fn the_admin_password_follows_the_web_ui_policy() {
        for (pw, code) in [
            ("short", Code::BadLength),
            ("asterism", Code::Reserved),
            (&*"x".repeat(129), Code::BadLength),
        ] {
            let mut st = Staging::new();
            st.write(set(Field::WebAdminPassword, pw), GENERIC).unwrap();
            let p = st.plan(&stored()).unwrap_err();
            assert_eq!((p.key, p.code), (Some("web_admin_password"), code), "{pw}");
            assert!(!p.message.contains(pw), "{}", p.message);
            assert!(admin_record(pw, [0; 16], &password::SoftKdf).is_err());
        }
        // Clearing it (back to the well-known default) is refused.
        let mut st = Staging::new();
        let clear = SettingWrite {
            field: Field::WebAdminPassword,
            op: Op::Clear,
            value: b"",
        };
        assert_eq!(st.write(clear, GENERIC).unwrap_err().code, Code::Required);
        assert!(st.is_empty());
    }

    #[test]
    fn nothing_staged_is_refused() {
        assert_eq!(
            Staging::new().plan(&stored()).unwrap_err().code,
            Code::NothingToApply
        );
    }

    #[test]
    fn debug_output_has_no_values() {
        let mut st = Staging::new();
        st.write(set(Field::WifiPass, "example-passphrase"), FIXED)
            .unwrap();
        st.write(set(Field::NodeNumber, "123456"), FIXED).unwrap();
        st.write(set(Field::WifiSsid, "example-network"), FIXED)
            .unwrap();
        let s = alloc::format!("{st:?} {:?}", st.plan(&Settings::new()).unwrap());
        assert!(!s.contains("example-passphrase"), "{s}");
        assert!(!s.contains("example-network"), "{s}");
        assert!(s.contains("wifi_pass"), "{s}");
    }
}
