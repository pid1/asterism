//! Client accounts (issue #27): the MD5 IAX client accounts of
//! `asterism-device-config`, as the web UI shows and edits them.
//!
//! Each account lives in a slot `cl0` to `cl7` (`cl<N>_user`,
//! `cl<N>_secret`, `cl<N>_cmd` in NVS), plus the single test client of
//! earlier provisioning (`test_user`, `test_secret`, `test_may_cmd`), which
//! is shown and can be changed or revoked but never added to. Usernames and
//! secrets are checked with the device's own rules
//! ([`asterism_device_config::username_problem`],
//! [`asterism_device_config::secret_problem`]).
//!
//! Secrets are write-only: this module never holds a stored secret, only
//! whether it is set and usable. A secret generated here is returned once,
//! to be shown on the response page, and not kept.
//!
//! Changes are stored at once and take effect when the node restarts (the
//! auth chain is built at boot).

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use asterism_device_config::{secret_problem, username_problem, ClientProblem, MAX_CLIENTS};

use crate::settings::Write;

/// NVS keys of the slots (the device-config `key::client_*` names).
const USER_KEYS: [&str; MAX_CLIENTS] = [
    "cl0_user", "cl1_user", "cl2_user", "cl3_user", "cl4_user", "cl5_user", "cl6_user", "cl7_user",
];
const SECRET_KEYS: [&str; MAX_CLIENTS] = [
    "cl0_secret",
    "cl1_secret",
    "cl2_secret",
    "cl3_secret",
    "cl4_secret",
    "cl5_secret",
    "cl6_secret",
    "cl7_secret",
];
const CMD_KEYS: [&str; MAX_CLIENTS] = [
    "cl0_cmd", "cl1_cmd", "cl2_cmd", "cl3_cmd", "cl4_cmd", "cl5_cmd", "cl6_cmd", "cl7_cmd",
];
/// Most accounts (numbered slots).
pub const MAX_ACCOUNTS: usize = MAX_CLIENTS;
/// Length of a generated secret.
pub const GENERATED_LEN: usize = 32;

/// Where an account is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    /// `cl<N>_*`.
    Numbered(usize),
    /// `test_user` / `test_secret` / `test_may_cmd` from earlier
    /// provisioning.
    Legacy,
}

impl Slot {
    /// Every slot, numbered first, then the earlier test client.
    pub fn all() -> impl Iterator<Item = Slot> {
        (0..MAX_CLIENTS)
            .map(Slot::Numbered)
            .chain(core::iter::once(Slot::Legacy))
    }

    /// The form value naming the slot.
    pub fn id(self) -> String {
        match self {
            Slot::Numbered(n) => n.to_string(),
            Slot::Legacy => String::from("legacy"),
        }
    }

    /// Parses [`Slot::id`].
    pub fn parse(s: &str) -> Option<Slot> {
        match s {
            "legacy" => Some(Slot::Legacy),
            _ => s
                .parse::<usize>()
                .ok()
                .filter(|n| *n < MAX_CLIENTS)
                .map(Slot::Numbered),
        }
    }

    /// Its NVS keys: username, secret, may-command flag.
    pub fn keys(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Slot::Numbered(n) => (USER_KEYS[n], SECRET_KEYS[n], CMD_KEYS[n]),
            Slot::Legacy => ("test_user", "test_secret", "test_may_cmd"),
        }
    }
}

/// A stored secret, as the web UI may know it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretStatus {
    /// None stored.
    NotSet,
    /// Stored and usable.
    Set,
    /// Stored but unusable (length or characters).
    Unusable(ClientProblem),
}

/// One stored account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// Where it is stored.
    pub slot: Slot,
    /// Its username, if stored.
    pub username: Option<String>,
    /// Its secret's state.
    pub secret: SecretStatus,
    /// May run DTMF commands.
    pub may_command: bool,
}

/// How a new account gets its secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewSecret {
    /// The device makes one (shown once).
    Generate,
    /// The owner typed one.
    Typed(String),
}

/// The stored accounts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Accounts {
    list: Vec<Account>,
}

/// A change ready to store.
#[derive(Clone)]
pub struct AccountChange {
    /// NVS writes.
    pub writes: Vec<Write>,
    /// The accounts after them.
    pub next: Accounts,
    /// A generated secret, to show once (never stored by the web UI).
    pub shown_once: Option<String>,
}

impl core::fmt::Debug for AccountChange {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AccountChange")
            .field("writes", &self.writes)
            .finish_non_exhaustive()
    }
}

/// Why an account change was refused (never contains a value).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountError {
    /// The username is not usable.
    Username(ClientProblem),
    /// Another account has that username.
    Duplicate,
    /// The typed secret is not usable.
    Secret(ClientProblem),
    /// All slots are in use.
    Full,
    /// No such account.
    NotFound,
}

impl AccountError {
    /// Words for the page.
    pub fn message(self) -> &'static str {
        match self {
            AccountError::Username(ClientProblem::ReservedUsername) => {
                "That username belongs to node links or web logins: choose another."
            }
            AccountError::Username(_) => {
                "The username must be 1 to 32 letters, digits, dots, underscores or dashes."
            }
            AccountError::Duplicate => "Another account already has that username.",
            AccountError::Secret(ClientProblem::SecretCharacters) => {
                "The secret must be printable characters without spaces."
            }
            AccountError::Secret(_) => "The secret must be 24 to 128 characters.",
            AccountError::Full => "All 8 account slots are in use: revoke one first.",
            AccountError::NotFound => "That account no longer exists.",
        }
    }
}

/// A random secret of [`GENERATED_LEN`] letters and digits (about 190
/// bits), from `random` (the platform's CSPRNG). Rejection sampling keeps
/// every character equally likely.
pub fn generate_secret(random: &mut dyn FnMut(&mut [u8])) -> String {
    const ALPHABET: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut out = String::with_capacity(GENERATED_LEN);
    let mut buf = [0u8; 64];
    while out.len() < GENERATED_LEN {
        random(&mut buf);
        for &b in &buf {
            // 248 = 4 * 62: values at or above it would bias the result.
            if b < 248 && out.len() < GENERATED_LEN {
                out.push(char::from(ALPHABET[usize::from(b % 62)]));
            }
        }
    }
    out
}

impl Accounts {
    /// No accounts.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a stored account (the platform, when loading).
    pub fn push(&mut self, a: Account) {
        if a.username.is_some() || a.secret != SecretStatus::NotSet {
            self.list.push(a);
        }
    }

    /// The accounts, numbered slots in order, then the earlier test client.
    pub fn list(&self) -> impl Iterator<Item = &Account> {
        let numbered = self
            .list
            .iter()
            .filter(|a| matches!(a.slot, Slot::Numbered(_)));
        let legacy = self.list.iter().filter(|a| a.slot == Slot::Legacy);
        numbered.chain(legacy)
    }

    /// Accounts in numbered slots.
    pub fn used_slots(&self) -> usize {
        self.list
            .iter()
            .filter(|a| matches!(a.slot, Slot::Numbered(_)))
            .count()
    }

    /// Why the device disables `a`, if it does (the same rules as
    /// `AccessConfig::read`).
    pub fn problem(&self, a: &Account) -> Option<ClientProblem> {
        let user = match (&a.username, a.secret) {
            (Some(u), SecretStatus::Set | SecretStatus::Unusable(_)) => u,
            _ => return Some(ClientProblem::Incomplete),
        };
        if let Some(p) = username_problem(user) {
            return Some(p);
        }
        if let SecretStatus::Unusable(p) = a.secret {
            return Some(p);
        }
        let same = self
            .list
            .iter()
            .filter(|o| o.username.as_deref() == Some(user.as_str()))
            .count();
        (same > 1).then_some(ClientProblem::DuplicateUsername)
    }

    /// Number of accounts the device disables.
    pub fn problems(&self) -> usize {
        self.list
            .iter()
            .filter(|a| self.problem(a).is_some())
            .count()
    }

    fn find(&self, slot: Slot) -> Option<&Account> {
        self.list.iter().find(|a| a.slot == slot)
    }

    /// Adds an account in the first free slot.
    pub fn add(
        &self,
        username: &str,
        may_command: bool,
        secret: NewSecret,
        random: &mut dyn FnMut(&mut [u8]),
    ) -> Result<AccountChange, AccountError> {
        let username = username.trim();
        if let Some(p) = username_problem(username) {
            return Err(AccountError::Username(p));
        }
        if self
            .list
            .iter()
            .any(|a| a.username.as_deref() == Some(username))
        {
            return Err(AccountError::Duplicate);
        }
        let n = (0..MAX_CLIENTS)
            .find(|n| self.find(Slot::Numbered(*n)).is_none())
            .ok_or(AccountError::Full)?;
        let (secret, shown_once) = match secret {
            NewSecret::Typed(s) => {
                if let Some(p) = secret_problem(s.as_bytes()) {
                    return Err(AccountError::Secret(p));
                }
                (s, None)
            }
            NewSecret::Generate => {
                let s = generate_secret(random);
                (s.clone(), Some(s))
            }
        };
        let slot = Slot::Numbered(n);
        let (uk, sk, ck) = slot.keys();
        let writes = alloc::vec![
            Write::Str(uk, username.to_string()),
            Write::Str(sk, secret),
            Write::U8(ck, u8::from(may_command)),
        ];
        let mut next = self.clone();
        next.list.push(Account {
            slot,
            username: Some(username.to_string()),
            secret: SecretStatus::Set,
            may_command,
        });
        Ok(AccountChange {
            writes,
            next,
            shown_once,
        })
    }

    /// Lets an account run DTMF commands, or stops it.
    pub fn set_may_command(&self, slot: Slot, on: bool) -> Result<AccountChange, AccountError> {
        self.find(slot).ok_or(AccountError::NotFound)?;
        let (_, _, ck) = slot.keys();
        let mut next = self.clone();
        for a in next.list.iter_mut().filter(|a| a.slot == slot) {
            a.may_command = on;
        }
        Ok(AccountChange {
            writes: alloc::vec![Write::U8(ck, u8::from(on))],
            next,
            shown_once: None,
        })
    }

    /// Revokes an account: its keys are erased.
    pub fn revoke(&self, slot: Slot) -> Result<AccountChange, AccountError> {
        self.find(slot).ok_or(AccountError::NotFound)?;
        let (uk, sk, ck) = slot.keys();
        let mut next = self.clone();
        next.list.retain(|a| a.slot != slot);
        Ok(AccountChange {
            writes: alloc::vec![Write::Erase(uk), Write::Erase(sk), Write::Erase(ck)],
            next,
            shown_once: None,
        })
    }

    /// The username of `slot`, for the page.
    pub fn username(&self, slot: Slot) -> Option<&str> {
        self.find(slot).and_then(|a| a.username.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    fn rng() -> impl FnMut(&mut [u8]) {
        let mut x = 7u8;
        move |b: &mut [u8]| {
            for v in b {
                x = x.wrapping_mul(29).wrapping_add(11);
                *v = x;
            }
        }
    }

    fn acct(slot: Slot, user: &str) -> Account {
        Account {
            slot,
            username: Some(user.into()),
            secret: SecretStatus::Set,
            may_command: false,
        }
    }

    #[test]
    fn generated_secrets_pass_the_device_rules() {
        let mut r = rng();
        let s = generate_secret(&mut r);
        assert_eq!(s.len(), GENERATED_LEN);
        assert_eq!(secret_problem(s.as_bytes()), None);
        assert_ne!(generate_secret(&mut r), s);
        // A source that is mostly out of range still finishes.
        let mut hi = |b: &mut [u8]| b.fill(250);
        let mut n = 0u8;
        let mut mixed = |b: &mut [u8]| {
            n = n.wrapping_add(1);
            b.fill(if n % 2 == 0 { 3 } else { 255 });
        };
        let _ = &mut hi;
        assert_eq!(generate_secret(&mut mixed).len(), GENERATED_LEN);
    }

    #[test]
    fn add_uses_the_first_free_slot_and_shows_a_generated_secret_once() {
        let mut a = Accounts::new();
        a.push(acct(Slot::Numbered(0), "example-phone"));
        let c = a
            .add("example-laptop", true, NewSecret::Generate, &mut rng())
            .unwrap();
        let shown = c.shown_once.clone().unwrap();
        assert!(c
            .writes
            .contains(&Write::Str("cl1_user", "example-laptop".into())));
        assert!(c.writes.contains(&Write::Str("cl1_secret", shown.clone())));
        assert!(c.writes.contains(&Write::U8("cl1_cmd", 1)));
        assert!(!format!("{c:?}").contains(&shown));
        assert!(!format!("{:?}", c.next).contains(&shown));
    }

    #[test]
    fn add_refusals() {
        let mut a = Accounts::new();
        a.push(acct(Slot::Legacy, "example-client"));
        let typed = |s: &str| NewSecret::Typed(s.into());
        let ok = "example-secret-not-real-0123456789";
        assert_eq!(
            a.add("radio", false, typed(ok), &mut rng()).unwrap_err(),
            AccountError::Username(ClientProblem::ReservedUsername)
        );
        assert_eq!(
            a.add("has space", false, typed(ok), &mut rng())
                .unwrap_err(),
            AccountError::Username(ClientProblem::BadUsername)
        );
        assert_eq!(
            a.add("example-client", false, typed(ok), &mut rng())
                .unwrap_err(),
            AccountError::Duplicate
        );
        assert_eq!(
            a.add("x", false, typed("short"), &mut rng()).unwrap_err(),
            AccountError::Secret(ClientProblem::SecretLength)
        );
        assert_eq!(
            a.add(
                "x",
                false,
                typed("has a space in it, so no good at all"),
                &mut rng()
            )
            .unwrap_err(),
            AccountError::Secret(ClientProblem::SecretCharacters)
        );
        let mut full = Accounts::new();
        for n in 0..MAX_CLIENTS {
            full.push(acct(Slot::Numbered(n), &format!("u{n}")));
        }
        assert_eq!(
            full.add("new", false, NewSecret::Generate, &mut rng())
                .unwrap_err(),
            AccountError::Full
        );
    }

    #[test]
    fn revoke_and_may_command() {
        let mut a = Accounts::new();
        a.push(acct(Slot::Numbered(3), "example-phone"));
        a.push(acct(Slot::Legacy, "example-client"));
        let c = a.revoke(Slot::Legacy).unwrap();
        assert_eq!(
            c.writes,
            alloc::vec![
                Write::Erase("test_user"),
                Write::Erase("test_secret"),
                Write::Erase("test_may_cmd")
            ]
        );
        assert_eq!(c.next.list().count(), 1);
        let c = a.set_may_command(Slot::Numbered(3), true).unwrap();
        assert_eq!(c.writes, alloc::vec![Write::U8("cl3_cmd", 1)]);
        assert_eq!(
            a.revoke(Slot::Numbered(5)).unwrap_err(),
            AccountError::NotFound
        );
    }

    #[test]
    fn problems_follow_the_device_rules() {
        let mut a = Accounts::new();
        a.push(acct(Slot::Numbered(0), "dup"));
        a.push(acct(Slot::Numbered(1), "dup"));
        a.push(Account {
            slot: Slot::Numbered(2),
            username: Some("nosecret".into()),
            secret: SecretStatus::NotSet,
            may_command: false,
        });
        a.push(Account {
            slot: Slot::Numbered(3),
            username: Some("short".into()),
            secret: SecretStatus::Unusable(ClientProblem::SecretLength),
            may_command: false,
        });
        a.push(acct(Slot::Numbered(4), "fine"));
        let ps: alloc::vec::Vec<_> = a.list().map(|x| a.problem(x)).collect();
        assert_eq!(
            ps,
            alloc::vec![
                Some(ClientProblem::DuplicateUsername),
                Some(ClientProblem::DuplicateUsername),
                Some(ClientProblem::Incomplete),
                Some(ClientProblem::SecretLength),
                None
            ]
        );
        assert_eq!(a.problems(), 4);
    }

    #[test]
    fn slot_ids() {
        assert_eq!(Slot::parse("legacy"), Some(Slot::Legacy));
        assert_eq!(Slot::parse("7"), Some(Slot::Numbered(7)));
        assert_eq!(Slot::parse("8"), None);
        assert_eq!(Slot::parse("x"), None);
        assert_eq!(Slot::Numbered(2).id(), "2");
    }

    #[test]
    fn keys_match_device_config() {
        for n in 0..MAX_CLIENTS {
            assert_eq!(USER_KEYS[n], asterism_device_config::key::client_user(n));
            assert_eq!(
                SECRET_KEYS[n],
                asterism_device_config::key::client_secret(n)
            );
            assert_eq!(CMD_KEYS[n], asterism_device_config::key::client_cmd(n));
        }
        assert_eq!(
            Slot::Legacy.keys().0,
            asterism_device_config::key::LEGACY_TEST_USER
        );
        assert_eq!(
            Slot::Legacy.keys().1,
            asterism_device_config::key::LEGACY_TEST_SECRET
        );
        assert_eq!(
            Slot::Legacy.keys().2,
            asterism_device_config::key::LEGACY_TEST_MAY_CMD
        );
    }
}
