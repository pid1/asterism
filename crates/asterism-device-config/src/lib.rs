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
//! The startup link's keys are in [`StartupLink`], the mesh listener's in
//! `mesh` (with the `mesh` feature).
//!
//! ## Unusable settings fail closed, one item at a time
//!
//! A bad setting never takes the whole node offline, and never opens it:
//!
//! - a client account with a username and no secret (or the reverse), an
//!   invalid username or secret, or a username used twice is **disabled**
//!   (both accounts, for a duplicate); every other account keeps working;
//! - an `in_allow` or `in_deny` that is not a list of node numbers refuses
//!   **every** inbound node link (never "ignore the list");
//! - a bad `link_allow` is the exception: [`AccessConfig::read`] returns it
//!   as an error and the firmware does not start, as before.
//!
//! Each problem is an [`AccessProblem`] in [`AccessConfig::problems`] for
//! the platform to log once and count. Problems never contain a secret.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec;

use asterism_core::lookup::{is_node_number, NodeLookup};
use asterism_core::{Auth, AuthChain, DenyAll, LegRole, Secret};
use asterism_plugin_auth_asl_node::{AslNodeAuth, AslNodeConfig, OwnPublicIp};
use asterism_plugin_auth_asl_public::AslPublicAuth;
use asterism_plugin_auth_iaxclient::{ClientEntry, CommandPolicy, ConfigError, IaxClientAuth};

#[cfg(feature = "mesh")]
pub mod mesh;
mod startup;
pub use startup::{StartupLink, StartupLinkProblem};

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
    /// `startup_link`.
    pub const STARTUP_LINK: &str = "startup_link";
    /// `startup_link_mode`.
    pub const STARTUP_MODE: &str = "startup_mode";
    /// `mesh`: the mesh listener is on (u8).
    pub const MESH: &str = "mesh";
    /// `mesh_network`.
    pub const MESH_NETWORK: &str = "mesh_net";
    /// `mesh_channel`.
    pub const MESH_CHANNEL: &str = "mesh_chan";
    /// `mesh_key`.
    pub const MESH_KEY: &str = "mesh_key";
    /// `mesh_radio`.
    pub const MESH_RADIO: &str = "mesh_radio";
    /// `tts_key`.
    pub const TTS_KEY: &str = "tts_key";
    /// `tts_voice`.
    pub const TTS_VOICE: &str = "tts_voice";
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
            ClientProblem::SecretLength => "its secret is not 24 to 128 characters long",
            ClientProblem::SecretCharacters => "secret must be printable ASCII without spaces",
            ClientProblem::DuplicateUsername => "username is used by another account",
        })
    }
}

/// An unusable access setting and what was done about it. Never holds a
/// value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessProblem {
    /// `link_allow`, `in_allow` or `in_deny` (the NVS key) is set but is
    /// not a non-empty list of node numbers. For `in_allow` and `in_deny`
    /// every inbound node link is refused; for `link_allow` the node does
    /// not start.
    BadNodeList(&'static str),
    /// A client account is unusable and disabled.
    Client(ClientSlot, ClientProblem),
}

impl fmt::Display for AccessProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AccessProblem::BadNodeList(k) if *k == key::LINK_ALLOWLIST => write!(
                f,
                "{} must be comma-separated node numbers; run `provision`",
                setting_name(k)
            ),
            AccessProblem::BadNodeList(k) => write!(
                f,
                "{} is not a list of node numbers: every inbound node link is refused until \
                 you fix it and re-run `provision`",
                setting_name(k)
            ),
            AccessProblem::Client(slot, ClientProblem::SecretLength) => write!(
                f,
                "{slot} is disabled: {}; re-run `provision` with a secret of at least \
                 {MIN_SECRET_LEN} characters",
                ClientProblem::SecretLength
            ),
            AccessProblem::Client(slot, p) => {
                write!(f, "{slot} is disabled: {p}; fix it and re-run `provision`")
            }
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
    /// The usable MD5 client accounts, at most [`MAX_CLIENTS`] plus the
    /// earlier test client. Disabled ones are not here.
    pub clients: Vec<ClientAccount>,
    /// `inbound_allow` or `inbound_deny` was unusable: every inbound node
    /// link is refused.
    pub inbound_refused: bool,
    /// What was unusable (each once), for the log and the status line.
    pub problems: Vec<AccessProblem>,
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
    /// Reads and checks the settings, failing closed item by item (see the
    /// crate docs): unusable accounts are left out, an unusable inbound
    /// list sets [`AccessConfig::inbound_refused`], and each is recorded in
    /// [`AccessConfig::problems`]. The outer `Err` is a store error; the
    /// inner one an unusable `link_allowlist`, which the node must not
    /// start with.
    pub fn read<S: Store>(s: &S) -> Result<Result<AccessConfig, AccessProblem>, S::Error> {
        let link_allowlist = match read_list(s, key::LINK_ALLOWLIST)? {
            Ok(l) => l,
            Err(p) => return Ok(Err(p)),
        };
        let mut c = AccessConfig {
            link_allowlist,
            ..AccessConfig::default()
        };
        match read_list(s, key::INBOUND_ALLOW)? {
            Ok(l) => c.inbound_allow = l,
            Err(p) => c.refuse_inbound(p),
        }
        match read_list(s, key::INBOUND_DENY)? {
            Ok(l) => c.inbound_deny = l.unwrap_or_default(),
            Err(p) => c.refuse_inbound(p),
        }
        let mut slots = vec![(
            ClientSlot::LegacyTestClient,
            String::from(key::LEGACY_TEST_USER),
            String::from(key::LEGACY_TEST_SECRET),
            String::from(key::LEGACY_TEST_MAY_CMD),
        )];
        for n in 0..MAX_CLIENTS {
            slots.push((
                ClientSlot::Slot(n),
                key::client_user(n),
                key::client_secret(n),
                key::client_cmd(n),
            ));
        }
        let mut found: Vec<(ClientSlot, ClientAccount)> = Vec::new();
        for (slot, u, sec, cmd) in &slots {
            match read_client(s, *slot, u, sec, cmd)? {
                Ok(Some(a)) => found.push((*slot, a)),
                Ok(None) => {}
                Err(p) => c.problems.push(p),
            }
        }
        // A username on two accounts: which secret was meant is unknown,
        // so both are disabled.
        let dup = |a: &ClientAccount| {
            found
                .iter()
                .filter(|(_, o)| o.username == a.username)
                .count()
                > 1
        };
        for (slot, a) in &found {
            if dup(a) {
                c.problems.push(AccessProblem::Client(
                    *slot,
                    ClientProblem::DuplicateUsername,
                ));
            }
        }
        c.clients = found
            .iter()
            .filter(|(_, a)| !dup(a))
            .map(|(_, a)| a.clone())
            .collect();
        Ok(Ok(c))
    }

    fn refuse_inbound(&mut self, p: AccessProblem) {
        self.inbound_refused = true;
        self.problems.push(p);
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
        if self.inbound_refused {
            // Reads back as unusable again: refusing stays refusing.
            v.push((key::INBOUND_ALLOW.to_string(), NvsValue::Str(String::new())));
        } else if let Some(l) = &self.inbound_allow {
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
    /// ([`AslNodeConfig::list_check`]), the source-IP check on. With
    /// [`AccessConfig::inbound_refused`] the allow list is empty, so every
    /// inbound node link is refused.
    pub fn asl_node_config(&self, node_number: &str, allow_same_nat: bool) -> AslNodeConfig {
        let mut c = AslNodeConfig::new(node_number);
        c.allow_same_nat = allow_same_nat;
        c.link_allowlist = self.link_allowlist.clone();
        c.allow = if self.inbound_refused {
            Some(Vec::new())
        } else {
            self.inbound_allow.clone()
        };
        c.deny = self.inbound_deny.clone();
        c
    }

    /// The device's whole auth chain: `asl-public`, `asl-node` with these
    /// lists (and `own_public` for the same-NAT rule), `iaxclient` with the
    /// usable accounts if there are any, then [`DenyAll`]. Also returns
    /// which accounts may run DTMF commands. `seed` must come from the
    /// platform's RNG.
    pub fn auth_chain<L: NodeLookup + Send + 'static>(
        &self,
        node_number: &str,
        allow_same_nat: bool,
        lookup: L,
        own_public: Arc<OwnPublicIp>,
        seed: u64,
    ) -> Result<(AuthChain, CommandPolicy), ConfigError> {
        let node = AslNodeAuth::new(self.asl_node_config(node_number, allow_same_nat), lookup)
            .with_own_public_ip(own_public);
        let mut chain: Vec<Box<dyn Auth + Send>> =
            vec![Box::new(AslPublicAuth::new(node_number)), Box::new(node)];
        let policy = match self.iaxclient_auth(seed)? {
            Some(a) => {
                let p = a.command_policy();
                chain.push(Box::new(a));
                p
            }
            None => CommandPolicy::default(),
        };
        chain.push(Box::new(DenyAll));
        Ok((AuthChain(chain), policy))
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
        let inbound = if self.inbound_refused {
            "ALL REFUSED (configuration problem)".to_string()
        } else {
            format!(
                "deny {}, allow {}",
                if self.inbound_deny.is_empty() {
                    "none".to_string()
                } else {
                    self.inbound_deny.join(",")
                },
                list(&self.inbound_allow, "any"),
            )
        };
        let problems = match self.problems.len() {
            0 => String::new(),
            n => format!("; {n} configuration problem(s)"),
        };
        format!(
            "inbound node links: link_allowlist {}, {inbound}; client accounts: {clients}{problems}",
            list(&self.link_allowlist, "unset"),
        )
    }
}

#[cfg(test)]
mod tests;
