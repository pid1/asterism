//! # asterism-device-config
//!
//! Who may connect to a board, as stored in its NVS partition: the inbound
//! node lists and the MD5 client accounts. `firmware/tools/provision.py`
//! writes these keys; the firmware reads them through a [`Store`] and turns
//! them into the settings of the same auth plugins `asterism-host` uses
//! (`asl-node` and `iaxclient`), so the device has no second implementation
//! of either. This crate is `no_std` and host-buildable, so the decoding and
//! validation are unit-tested on the host.
//!
//! ## Keys
//!
//! | NVS key | Type | What |
//! |---|---|---|
//! | `link_allow` | string | `link_allowlist`: the testing rail, comma-separated node numbers; limits outbound links too, and is checked before the inbound lists |
//! | `in_allow` | string | Inbound allow list: if set, only these nodes may link in |
//! | `in_deny` | string | Inbound deny list: these nodes may never link in (checked before `in_allow`) |
//! | `cl<N>_user` | string | Client account N (0 to 7): its USERNAME |
//! | `cl<N>_secret` | string | Its MD5 secret: 24 to 128 printable ASCII characters, no spaces |
//! | `cl<N>_cmd` | u8 | 1 if it may run DTMF commands; default 0 |
//! | `test_user`, `test_secret`, `test_may_cmd` | string, string, u8 | The single test client of earlier provisioning; still read, as one more account |
//!
//! A slot with a username and no secret (or the reverse), an invalid
//! username or secret, a username used twice, or a list that is not node
//! numbers is an [`AccessProblem`]; the firmware refuses to start with one
//! rather than run with a weaker setting. Problems never contain a secret.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use asterism_core::lookup::is_node_number;
use asterism_core::{LegRole, Secret};
use asterism_plugin_auth_asl_node::AslNodeConfig;
use asterism_plugin_auth_iaxclient::{ClientEntry, ConfigError, IaxClientAuth};

/// Client account slots (`cl0_*` to `cl7_*`).
pub const MAX_CLIENTS: usize = 8;
/// Shortest client secret accepted.
pub const MIN_SECRET_LEN: usize = 24;
/// Longest client secret accepted.
pub const MAX_SECRET_LEN: usize = 128;
/// Longest client username accepted.
pub const MAX_USERNAME_LEN: usize = 32;
/// Usernames other plugins own: node links and web-transceiver logins.
pub const RESERVED_USERNAMES: [&str; 2] = ["radio", "allstar-public"];

/// NVS key names (at most 15 characters each).
pub mod key {
    use alloc::format;
    use alloc::string::String;

    /// `link_allowlist`.
    pub const LINK_ALLOWLIST: &str = "link_allow";
    /// Inbound allow list.
    pub const INBOUND_ALLOW: &str = "in_allow";
    /// Inbound deny list.
    pub const INBOUND_DENY: &str = "in_deny";
    /// Earlier single test client: username.
    pub const LEGACY_TEST_USER: &str = "test_user";
    /// Earlier single test client: secret.
    pub const LEGACY_TEST_SECRET: &str = "test_secret";
    /// Earlier single test client: may command (u8).
    pub const LEGACY_TEST_MAY_CMD: &str = "test_may_cmd";

    /// Username of client slot `slot`.
    pub fn client_user(slot: usize) -> String {
        format!("cl{slot}_user")
    }
    /// Secret of client slot `slot`.
    pub fn client_secret(slot: usize) -> String {
        format!("cl{slot}_secret")
    }
    /// May-command flag (u8) of client slot `slot`.
    pub fn client_cmd(slot: usize) -> String {
        format!("cl{slot}_cmd")
    }
}

/// Where the settings are read from (NVS on the board, a map in tests).
pub trait Store {
    /// The store's read error (not a missing key: that is `Ok(None)`).
    type Error;
    /// A string value.
    fn get_str(&self, key: &str) -> Result<Option<String>, Self::Error>;
    /// A u8 value.
    fn get_u8(&self, key: &str) -> Result<Option<u8>, Self::Error>;
}

/// A value to write ([`AccessConfig::to_nvs`]).
#[derive(Clone, PartialEq, Eq)]
pub enum NvsValue {
    /// NVS string.
    Str(String),
    /// NVS u8.
    U8(u8),
}

impl fmt::Debug for NvsValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Secrets are strings too: never show string values.
        match self {
            NvsValue::Str(_) => f.write_str("Str(..)"),
            NvsValue::U8(v) => write!(f, "U8({v})"),
        }
    }
}

/// One MD5 client account. `Debug` shows the username only.
#[derive(Clone, PartialEq, Eq)]
pub struct ClientAccount {
    /// USERNAME the client sends.
    pub username: String,
    /// Its own secret.
    pub secret: Secret,
    /// May run DTMF commands (default false).
    pub may_command: bool,
}

impl fmt::Debug for ClientAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientAccount")
            .field("username", &self.username)
            .field("may_command", &self.may_command)
            .finish_non_exhaustive()
    }
}

/// Which client a [`ClientProblem`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientSlot {
    /// `cl<N>_*`.
    Slot(usize),
    /// `test_user` / `test_secret` from earlier provisioning.
    LegacyTestClient,
}

impl fmt::Display for ClientSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClientSlot::Slot(n) => write!(f, "client account cl{n}"),
            ClientSlot::LegacyTestClient => f.write_str("test client (test_user, test_secret)"),
        }
    }
}

/// What is wrong with one client account. Never holds a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientProblem {
    /// A username without a secret, or a secret without a username.
    Incomplete,
    /// The username is empty, longer than [`MAX_USERNAME_LEN`], or has a
    /// character other than letters, digits, `.`, `_` and `-`.
    BadUsername,
    /// The username is `radio` or `allstar-public`.
    ReservedUsername,
    /// The secret is shorter than [`MIN_SECRET_LEN`] or longer than
    /// [`MAX_SECRET_LEN`].
    SecretLength,
    /// The secret has a space, a control character or non-ASCII.
    SecretCharacters,
    /// Another account already has this username.
    DuplicateUsername,
}

impl fmt::Display for ClientProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ClientProblem::Incomplete => "has a username without a secret or the reverse",
            ClientProblem::BadUsername => {
                "username must be 1 to 32 letters, digits, `.`, `_` or `-`"
            }
            ClientProblem::ReservedUsername => "username must not be `radio` or `allstar-public`",
            ClientProblem::SecretLength => "secret must be 24 to 128 characters",
            ClientProblem::SecretCharacters => "secret must be printable ASCII without spaces",
            ClientProblem::DuplicateUsername => "username is used by another account",
        })
    }
}

/// Why the access settings cannot be used. Never holds a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessProblem {
    /// `link_allow`, `in_allow` or `in_deny` (the NVS key) is set but is
    /// not a non-empty list of node numbers.
    BadNodeList(&'static str),
    /// A client account is unusable.
    Client(ClientSlot, ClientProblem),
}

impl fmt::Display for AccessProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AccessProblem::BadNodeList(k) => write!(
                f,
                "{} must be comma-separated node numbers; run `provision`",
                setting_name(k)
            ),
            AccessProblem::Client(slot, p) => write!(f, "{slot}: {p}; run `provision`"),
        }
    }
}

/// The `secrets.toml` name of an NVS list key, for messages.
fn setting_name(nvs_key: &str) -> &'static str {
    match nvs_key {
        key::LINK_ALLOWLIST => "link_allowlist",
        key::INBOUND_ALLOW => "inbound_allow",
        key::INBOUND_DENY => "inbound_deny",
        _ => "a node list",
    }
}

/// Inbound node lists and client accounts of a board.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccessConfig {
    /// `link_allowlist`: if set, the only nodes that may be linked, out or
    /// in. Checked before the inbound lists.
    pub link_allowlist: Option<Vec<String>>,
    /// `inbound_allow`: if set, only these nodes may link in.
    pub inbound_allow: Option<Vec<String>>,
    /// `inbound_deny`: these nodes may never link in.
    pub inbound_deny: Vec<String>,
    /// MD5 client accounts, at most [`MAX_CLIENTS`] plus the earlier test
    /// client.
    pub clients: Vec<ClientAccount>,
}

/// Splits a node list on commas and whitespace. Entries that are not node
/// numbers are kept, so [`valid_node_list`] refuses the list.
pub fn parse_node_list(v: &str) -> Vec<String> {
    v.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|n| !n.is_empty())
        .map(String::from)
        .collect()
}

/// A usable node list: at least one entry, all node numbers.
pub fn valid_node_list(list: &[String]) -> bool {
    !list.is_empty() && list.iter().all(|n| is_node_number(n))
}

/// Checks a client username: 1 to [`MAX_USERNAME_LEN`] ASCII letters,
/// digits, `.`, `_` or `-`, and not a reserved username.
pub fn username_problem(u: &str) -> Option<ClientProblem> {
    let ok_char = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-');
    if u.is_empty() || u.len() > MAX_USERNAME_LEN || !u.bytes().all(ok_char) {
        return Some(ClientProblem::BadUsername);
    }
    if RESERVED_USERNAMES.contains(&u) {
        return Some(ClientProblem::ReservedUsername);
    }
    None
}

/// Checks a client secret: [`MIN_SECRET_LEN`] to [`MAX_SECRET_LEN`] bytes
/// of printable ASCII without spaces (`!` to `~`).
pub fn secret_problem(s: &[u8]) -> Option<ClientProblem> {
    if !(MIN_SECRET_LEN..=MAX_SECRET_LEN).contains(&s.len()) {
        return Some(ClientProblem::SecretLength);
    }
    if !s.iter().all(|b| (b'!'..=b'~').contains(b)) {
        return Some(ClientProblem::SecretCharacters);
    }
    None
}

fn read_list<S: Store>(
    s: &S,
    k: &'static str,
) -> Result<Result<Option<Vec<String>>, AccessProblem>, S::Error> {
    Ok(match s.get_str(k)? {
        None => Ok(None),
        Some(v) => {
            let list = parse_node_list(&v);
            if valid_node_list(&list) {
                Ok(Some(list))
            } else {
                Err(AccessProblem::BadNodeList(k))
            }
        }
    })
}

fn read_client<S: Store>(
    s: &S,
    which: ClientSlot,
    user_key: &str,
    secret_key: &str,
    cmd_key: &str,
) -> Result<Result<Option<ClientAccount>, AccessProblem>, S::Error> {
    // An empty string counts as unset, as it always has for the earlier
    // test-client keys.
    let user = s.get_str(user_key)?.filter(|v| !v.is_empty());
    let secret = s.get_str(secret_key)?.filter(|v| !v.is_empty());
    let cmd = s.get_u8(cmd_key)?;
    let bad = |p| Ok(Err(AccessProblem::Client(which, p)));
    let (user, secret) = match (user, secret) {
        (None, None) => return Ok(Ok(None)),
        (Some(u), Some(s)) => (u, s),
        _ => return bad(ClientProblem::Incomplete),
    };
    if let Some(p) = username_problem(&user) {
        return bad(p);
    }
    if let Some(p) = secret_problem(secret.as_bytes()) {
        return bad(p);
    }
    Ok(Ok(Some(ClientAccount {
        username: user,
        secret: Secret::new(secret.into_bytes()),
        may_command: cmd.unwrap_or(0) != 0,
    })))
}

impl AccessConfig {
    /// Reads and checks the settings. The outer `Err` is a store error;
    /// the inner one a setting the node must not run with.
    pub fn read<S: Store>(s: &S) -> Result<Result<AccessConfig, AccessProblem>, S::Error> {
        let mut c = AccessConfig::default();
        macro_rules! take {
            ($e:expr) => {
                match $e? {
                    Ok(v) => v,
                    Err(p) => return Ok(Err(p)),
                }
            };
        }
        c.link_allowlist = take!(read_list(s, key::LINK_ALLOWLIST));
        c.inbound_allow = take!(read_list(s, key::INBOUND_ALLOW));
        c.inbound_deny = take!(read_list(s, key::INBOUND_DENY)).unwrap_or_default();
        let mut found: Vec<(ClientSlot, ClientAccount)> = Vec::new();
        if let Some(a) = take!(read_client(
            s,
            ClientSlot::LegacyTestClient,
            key::LEGACY_TEST_USER,
            key::LEGACY_TEST_SECRET,
            key::LEGACY_TEST_MAY_CMD,
        )) {
            found.push((ClientSlot::LegacyTestClient, a));
        }
        for n in 0..MAX_CLIENTS {
            let slot = ClientSlot::Slot(n);
            let (u, sec, cmd) = (
                key::client_user(n),
                key::client_secret(n),
                key::client_cmd(n),
            );
            if let Some(a) = take!(read_client(s, slot, &u, &sec, &cmd)) {
                found.push((slot, a));
            }
        }
        for (i, (slot, a)) in found.iter().enumerate() {
            if found[..i].iter().any(|(_, o)| o.username == a.username) {
                return Ok(Err(AccessProblem::Client(
                    *slot,
                    ClientProblem::DuplicateUsername,
                )));
            }
        }
        c.clients = found.into_iter().map(|(_, a)| a).collect();
        Ok(Ok(c))
    }

    /// The keys and values that [`AccessConfig::read`] reads back as this
    /// config (what `provision` writes). Clients go to slots `cl0` onwards
    /// in order; the earlier test-client keys are never written. Values
    /// include secrets: never log them.
    pub fn to_nvs(&self) -> Vec<(String, NvsValue)> {
        let mut v = Vec::new();
        let list = |l: &[String]| NvsValue::Str(l.join(","));
        if let Some(l) = &self.link_allowlist {
            v.push((key::LINK_ALLOWLIST.to_string(), list(l)));
        }
        if let Some(l) = &self.inbound_allow {
            v.push((key::INBOUND_ALLOW.to_string(), list(l)));
        }
        if !self.inbound_deny.is_empty() {
            v.push((key::INBOUND_DENY.to_string(), list(&self.inbound_deny)));
        }
        for (n, c) in self.clients.iter().enumerate() {
            let secret = String::from_utf8_lossy(c.secret.as_bytes()).into_owned();
            v.push((key::client_user(n), NvsValue::Str(c.username.clone())));
            v.push((key::client_secret(n), NvsValue::Str(secret)));
            v.push((key::client_cmd(n), NvsValue::U8(u8::from(c.may_command))));
        }
        v
    }

    /// Settings of the `asl-node` plugin for this node: `link_allowlist`
    /// first, then the deny list, then the allow list
    /// ([`AslNodeConfig::list_check`]), the source-IP check on.
    pub fn asl_node_config(&self, node_number: &str, allow_same_nat: bool) -> AslNodeConfig {
        let mut c = AslNodeConfig::new(node_number);
        c.allow_same_nat = allow_same_nat;
        c.link_allowlist = self.link_allowlist.clone();
        c.allow = self.inbound_allow.clone();
        c.deny = self.inbound_deny.clone();
        c
    }

    /// The `iaxclient` plugin with every account, transceive, each with
    /// its own `may_command`; `None` when there are no accounts. `seed`
    /// must come from the platform's RNG.
    pub fn iaxclient_auth(&self, seed: u64) -> Result<Option<IaxClientAuth>, ConfigError> {
        if self.clients.is_empty() {
            return Ok(None);
        }
        let entries = self
            .clients
            .iter()
            .map(|c| ClientEntry {
                username: c.username.clone(),
                secret: c.secret.clone(),
                role: LegRole::Transceive,
                may_command: c.may_command,
            })
            .collect();
        IaxClientAuth::new(entries, seed).map(Some)
    }

    /// One line for the log: the lists and the usernames, never secrets.
    pub fn summary(&self) -> String {
        let list = |l: &Option<Vec<String>>, none: &str| match l {
            Some(l) => l.join(","),
            None => none.to_string(),
        };
        let clients = if self.clients.is_empty() {
            "none".to_string()
        } else {
            self.clients
                .iter()
                .map(|c| {
                    if c.may_command {
                        format!("{} (commands)", c.username)
                    } else {
                        c.username.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        format!(
            "inbound node links: link_allowlist {}, deny {}, allow {}; client accounts: {clients}",
            list(&self.link_allowlist, "unset"),
            if self.inbound_deny.is_empty() {
                "none".to_string()
            } else {
                self.inbound_deny.join(",")
            },
            list(&self.inbound_allow, "any"),
        )
    }
}

#[cfg(test)]
mod tests;
