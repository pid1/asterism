//! # asterism-plugin-auth-iaxclient
//!
//! An [`Auth`] plugin for IAX2 clients (phone apps, DVSwitch, softphones),
//! like ASL's `[iaxclient]` stanza: each client has a username and its own
//! secret, and every call is challenged with MD5 (RFC 5456 sections 6.2.6,
//! 6.2.7). This plugin never accepts a call without MD5.
//!
//! Unknown usernames are challenged too, against a random dummy secret that
//! no reply can match, so a caller cannot tell an unknown username from a
//! wrong password. Lookup scans every entry without stopping early.
//!
//! Revoking a client is removing its entry: its username is then unknown
//! and challenged against the dummy, and no other entry changes. Whether a
//! client may run DTMF commands is per entry ([`ClientEntry::may_command`]);
//! the platform asks [`IaxClientAuth::command_policy`] when a client leg
//! comes up.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use asterism_core::{Auth, AuthDecision, InboundCall, LegKind, LegRole, Secret};

/// One configured client.
#[derive(Debug, Clone)]
pub struct ClientEntry {
    /// USERNAME the client sends.
    pub username: String,
    /// Shared secret.
    pub secret: Secret,
    /// Transceive or monitor-only.
    pub role: LegRole,
    /// May run DTMF commands such as `*3<node>`.
    pub may_command: bool,
}

/// Why the client list was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    /// A username is empty.
    EmptyUsername,
    /// The named client has an empty secret.
    EmptySecret(String),
    /// The named username appears twice.
    DuplicateUsername(String),
}

impl core::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ConfigError::EmptyUsername => f.write_str("client with an empty username"),
            ConfigError::EmptySecret(u) => write!(f, "client {u:?} has an empty secret"),
            ConfigError::DuplicateUsername(u) => write!(f, "client {u:?} is listed twice"),
        }
    }
}

/// MD5 auth for a fixed list of named clients.
#[derive(Debug, Clone)]
pub struct IaxClientAuth {
    clients: Vec<ClientEntry>,
    dummy: Secret,
}

/// Length of the dummy secret used for unknown usernames.
const DUMMY_LEN: usize = 32;

impl IaxClientAuth {
    /// Builds the plugin. `seed` must come from the platform's RNG; it makes
    /// the dummy secret for unknown usernames.
    pub fn new(clients: Vec<ClientEntry>, seed: u64) -> Result<Self, ConfigError> {
        for (i, c) in clients.iter().enumerate() {
            if c.username.is_empty() {
                return Err(ConfigError::EmptyUsername);
            }
            if c.secret.as_bytes().is_empty() {
                return Err(ConfigError::EmptySecret(c.username.clone()));
            }
            if clients[..i].iter().any(|o| o.username == c.username) {
                return Err(ConfigError::DuplicateUsername(c.username.clone()));
            }
        }
        // SplitMix64 expansion of the seed into printable bytes.
        let mut x = seed;
        let mut dummy = Vec::with_capacity(DUMMY_LEN);
        while dummy.len() < DUMMY_LEN {
            x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = x;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^= z >> 31;
            for b in z.to_le_bytes() {
                if dummy.len() < DUMMY_LEN {
                    dummy.push(b'!' + b % 94);
                }
            }
        }
        Ok(IaxClientAuth {
            clients,
            dummy: Secret::new(dummy),
        })
    }

    /// Number of configured clients.
    pub fn len(&self) -> usize {
        self.clients.len()
    }

    /// True if no clients are configured (every call will fail MD5).
    pub fn is_empty(&self) -> bool {
        self.clients.is_empty()
    }

    /// The configured usernames, in order (never the secrets).
    pub fn usernames(&self) -> impl Iterator<Item = &str> {
        self.clients.iter().map(|c| c.username.as_str())
    }

    /// Which usernames may run DTMF commands, without the secrets.
    pub fn command_policy(&self) -> CommandPolicy {
        CommandPolicy(
            self.clients
                .iter()
                .filter(|c| c.may_command)
                .map(|c| c.username.clone())
                .collect(),
        )
    }
}

/// The usernames whose client legs may run DTMF commands
/// ([`IaxClientAuth::command_policy`]). Anything not listed may not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandPolicy(Vec<String>);

impl CommandPolicy {
    /// True if a client leg authenticated as `username` may command.
    pub fn allows(&self, username: &str) -> bool {
        self.0.iter().any(|u| u == username)
    }
}

/// Compares without stopping at the first difference.
fn eq_scan(a: &[u8], b: &[u8]) -> bool {
    let mut diff = u8::from(a.len() != b.len());
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

impl Auth for IaxClientAuth {
    fn decide(&self, call: &InboundCall<'_>) -> AuthDecision {
        let mut found: Option<&ClientEntry> = None;
        for c in &self.clients {
            if eq_scan(c.username.as_bytes(), call.username.as_bytes()) {
                found = Some(c);
            }
        }
        match found {
            Some(c) => AuthDecision::Md5 {
                secret: c.secret.clone(),
                role: c.role,
                kind: LegKind::Client,
                then_external: false,
            },
            None => AuthDecision::Md5 {
                secret: self.dummy.clone(),
                role: LegRole::MonitorOnly,
                kind: LegKind::Client,
                then_external: false,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;
    use core::net::{IpAddr, Ipv4Addr, SocketAddr};

    fn call(username: &str) -> InboundCall<'_> {
        InboundCall {
            from: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 4569),
            username,
            called_number: "123456",
            calling_number: "",
            calling_name: "",
        }
    }

    fn plugin() -> IaxClientAuth {
        IaxClientAuth::new(
            vec![
                ClientEntry {
                    username: "example-client".to_string(),
                    secret: Secret::new(b"example-secret-not-real".to_vec()),
                    role: LegRole::Transceive,
                    may_command: true,
                },
                ClientEntry {
                    username: "listener".to_string(),
                    secret: Secret::new(b"another-fake-secret".to_vec()),
                    role: LegRole::MonitorOnly,
                    may_command: false,
                },
            ],
            99,
        )
        .unwrap()
    }

    #[test]
    fn known_user_gets_md5_with_its_secret_and_role() {
        let p = plugin();
        let AuthDecision::Md5 {
            secret, role, kind, ..
        } = p.decide(&call("example-client"))
        else {
            panic!("must challenge")
        };
        assert_eq!(secret.as_bytes(), b"example-secret-not-real");
        assert_eq!((role, kind), (LegRole::Transceive, LegKind::Client));
        let AuthDecision::Md5 { role, .. } = p.decide(&call("listener")) else {
            panic!()
        };
        assert_eq!(role, LegRole::MonitorOnly);
    }

    #[test]
    fn unknown_user_is_challenged_against_a_dummy() {
        let p = plugin();
        for u in ["", "nobody", "example-clien", "example-client2"] {
            let AuthDecision::Md5 { secret, .. } = p.decide(&call(u)) else {
                panic!("unknown users are challenged, never rejected early")
            };
            assert_eq!(secret.as_bytes().len(), DUMMY_LEN);
            assert_ne!(secret.as_bytes(), b"example-secret-not-real");
        }
        // Different seeds give different dummies.
        let q = IaxClientAuth::new(vec![], 100).unwrap();
        assert_ne!(p.dummy, q.dummy);
        assert!(matches!(q.decide(&call("x")), AuthDecision::Md5 { .. }));
    }

    #[test]
    fn never_accepts_without_md5() {
        let p = plugin();
        for u in ["example-client", "listener", "radio", ""] {
            assert!(matches!(p.decide(&call(u)), AuthDecision::Md5 { .. }));
        }
    }

    #[test]
    fn config_errors() {
        let e = |u: &str, s: &[u8]| ClientEntry {
            username: u.to_string(),
            secret: Secret::new(s.to_vec()),
            role: LegRole::Transceive,
            may_command: false,
        };
        assert_eq!(
            IaxClientAuth::new(vec![e("", b"x")], 0).err(),
            Some(ConfigError::EmptyUsername)
        );
        assert_eq!(
            IaxClientAuth::new(vec![e("a", b"")], 0).err(),
            Some(ConfigError::EmptySecret("a".to_string()))
        );
        assert_eq!(
            IaxClientAuth::new(vec![e("a", b"x"), e("a", b"y")], 0).err(),
            Some(ConfigError::DuplicateUsername("a".to_string()))
        );
    }

    #[test]
    fn command_policy_is_per_client() {
        let p = plugin();
        let c = p.command_policy();
        assert!(c.allows("example-client"));
        assert!(!c.allows("listener"));
        assert!(!c.allows("nobody"));
        assert!(!c.allows(""));
        assert_eq!(
            p.usernames().collect::<alloc::vec::Vec<_>>(),
            ["example-client", "listener"]
        );
        assert!(!alloc::format!("{c:?}").contains("secret-not-real"));
    }

    #[test]
    fn revoking_one_client_leaves_the_others() {
        let entry = |u: &str, s: &[u8], cmd: bool| ClientEntry {
            username: u.to_string(),
            secret: Secret::new(s.to_vec()),
            role: LegRole::Transceive,
            may_command: cmd,
        };
        let all = vec![
            entry("example-a", b"example-a-secret-not-real-000001", true),
            entry("example-b", b"example-b-secret-not-real-000002", false),
            entry("example-c", b"example-c-secret-not-real-000003", true),
        ];
        let before = IaxClientAuth::new(all.clone(), 5).unwrap();
        let after = IaxClientAuth::new(
            all.into_iter()
                .filter(|c| c.username != "example-b")
                .collect(),
            5,
        )
        .unwrap();
        let secret_of = |p: &IaxClientAuth, u: &str| match p.decide(&call(u)) {
            AuthDecision::Md5 { secret, .. } => secret,
            _ => panic!("always MD5"),
        };
        // The revoked client is challenged against the dummy: its old
        // secret no longer matches anything.
        assert_eq!(
            secret_of(&before, "example-b").as_bytes(),
            b"example-b-secret-not-real-000002"
        );
        assert_eq!(secret_of(&after, "example-b"), after.dummy);
        assert!(!after.command_policy().allows("example-b"));
        // The others keep their secrets and their command rights.
        for u in ["example-a", "example-c"] {
            assert_eq!(secret_of(&before, u), secret_of(&after, u));
            assert!(after.command_policy().allows(u));
        }
        assert_eq!(after.len(), 2);
    }

    #[test]
    fn debug_hides_secrets() {
        let s = alloc::format!("{:?}", plugin());
        assert!(!s.contains("example-secret-not-real"));
    }
}
