//! Decoding, validation, precedence and revocation tests. Every secret here
//! is made up; node numbers are the documentation example 123456 and its
//! neighbours.

use super::*;
use alloc::collections::BTreeMap;
use alloc::vec;
use asterism_core::{Auth, AuthDecision, InboundCall};
use asterism_plugin_auth_asl_node::Refusal;
use core::net::{IpAddr, Ipv4Addr, SocketAddr};

/// An in-memory store.
#[derive(Default)]
struct Map(BTreeMap<String, NvsValue>);

impl Store for Map {
    type Error = &'static str;
    fn get_str(&self, key: &str) -> Result<Option<String>, Self::Error> {
        match self.0.get(key) {
            None => Ok(None),
            Some(NvsValue::Str(s)) => Ok(Some(s.clone())),
            Some(NvsValue::U8(_)) => Err("type mismatch"),
        }
    }
    fn get_u8(&self, key: &str) -> Result<Option<u8>, Self::Error> {
        match self.0.get(key) {
            None => Ok(None),
            Some(NvsValue::U8(v)) => Ok(Some(*v)),
            Some(NvsValue::Str(_)) => Err("type mismatch"),
        }
    }
}

impl Map {
    fn with(mut self, k: &str, v: &str) -> Self {
        self.0.insert(k.into(), NvsValue::Str(v.into()));
        self
    }
    fn with_u8(mut self, k: &str, v: u8) -> Self {
        self.0.insert(k.into(), NvsValue::U8(v));
        self
    }
    fn from_entries(e: Vec<(String, NvsValue)>) -> Self {
        Map(e.into_iter().collect())
    }
}

fn read(m: &Map) -> Result<AccessConfig, AccessProblem> {
    AccessConfig::read(m).expect("store error")
}

fn account(u: &str, s: &str, cmd: bool) -> ClientAccount {
    ClientAccount {
        username: u.into(),
        secret: Secret::new(s.as_bytes().to_vec()),
        may_command: cmd,
    }
}

const SECRET_A: &str = "example-a-secret-not-real-0001";
const SECRET_B: &str = "example-b-secret-not-real-0002";
const SECRET_C: &str = "example-c-secret-not-real-0003";

fn three_clients() -> AccessConfig {
    AccessConfig {
        link_allowlist: None,
        inbound_allow: Some(vec!["123456".into(), "123457".into()]),
        inbound_deny: vec!["123458".into()],
        clients: vec![
            account("example-a", SECRET_A, true),
            account("example-b", SECRET_B, false),
            account("example-c", SECRET_C, false),
        ],
        ..AccessConfig::default()
    }
}

fn call(username: &str) -> InboundCall<'_> {
    InboundCall {
        from: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 4569),
        username,
        called_number: "123456",
        calling_number: "",
        calling_name: "",
    }
}

fn table() -> asterism_core::StaticLookup {
    let mut t = asterism_core::StaticLookup::new();
    for n in ["123457", "123458", "123459"] {
        t.insert(n, "192.0.2.10:4569".parse().unwrap());
    }
    t
}

fn node_call<'a>(from: &str, calling: &'a str) -> InboundCall<'a> {
    InboundCall {
        from: from.parse().unwrap(),
        username: "radio",
        called_number: "123456",
        calling_number: calling,
        calling_name: "",
    }
}

fn accepted_node(d: AuthDecision) -> bool {
    matches!(d, AuthDecision::Accept { .. })
}

fn md5_secret(chain: &AuthChain, u: &str) -> Secret {
    match chain.decide(&call(u)) {
        AuthDecision::Md5 { secret, .. } => secret,
        other => panic!("clients are always challenged, got {other:?}"),
    }
}

fn challenged_secret(a: &IaxClientAuth, u: &str) -> Secret {
    match a.decide(&call(u)) {
        AuthDecision::Md5 { secret, .. } => secret,
        other => panic!("iaxclient must always challenge, got {other:?}"),
    }
}

#[test]
fn nothing_provisioned_means_no_lists_and_no_clients() {
    let c = read(&Map::default()).unwrap();
    assert_eq!(c, AccessConfig::default());
    assert!(c.iaxclient_auth(1).unwrap().is_none());
    let n = c.asl_node_config("123456", true);
    assert_eq!((n.link_allowlist, n.allow), (None, None));
    assert!(n.deny.is_empty());
}

#[test]
fn nvs_round_trip() {
    let mut c = three_clients();
    c.link_allowlist = Some(vec!["123456".into()]);
    let entries = c.to_nvs();
    let keys: Vec<&str> = entries.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        keys,
        [
            "link_allow",
            "in_allow",
            "in_deny",
            "cl0_user",
            "cl0_secret",
            "cl0_cmd",
            "cl1_user",
            "cl1_secret",
            "cl1_cmd",
            "cl2_user",
            "cl2_secret",
            "cl2_cmd",
        ]
    );
    // NVS keys are at most 15 characters.
    assert!(keys.iter().all(|k| k.len() <= 15));
    assert!(key::client_secret(MAX_CLIENTS - 1).len() <= 15);
    assert_eq!(read(&Map::from_entries(entries)).unwrap(), c);
    // Empty config round-trips to nothing.
    assert!(AccessConfig::default().to_nvs().is_empty());
}

#[test]
fn may_command_defaults_to_false_and_slots_may_have_gaps() {
    let m = Map::default()
        .with("cl0_user", "example-a")
        .with("cl0_secret", SECRET_A)
        .with("cl5_user", "example-c")
        .with("cl5_secret", SECRET_C)
        .with_u8("cl5_cmd", 1);
    let c = read(&m).unwrap();
    assert_eq!(
        c.clients,
        vec![
            account("example-a", SECRET_A, false),
            account("example-c", SECRET_C, true)
        ]
    );
}

#[test]
fn earlier_test_client_keys_still_work() {
    // A board provisioned before client accounts existed.
    let m = Map::default()
        .with("test_user", "example-client")
        .with("test_secret", "example-secret-not-real-0123456789")
        .with_u8("test_may_cmd", 1);
    let c = read(&m).unwrap();
    assert_eq!(
        c.clients,
        vec![account(
            "example-client",
            "example-secret-not-real-0123456789",
            true
        )]
    );
    // With accounts too: the test client comes first.
    let m = m.with("cl0_user", "example-a").with("cl0_secret", SECRET_A);
    let c = read(&m).unwrap();
    assert_eq!(c.clients.len(), 2);
    assert_eq!(c.clients[0].username, "example-client");
    // Re-encoding moves it to slot 0 and drops the old keys.
    let e = c.to_nvs();
    assert!(e.iter().all(|(k, _)| !k.starts_with("test_")));
    assert_eq!(read(&Map::from_entries(e)).unwrap(), c);
    // Same username as an account: both are disabled, nothing else.
    let dup = Map::default()
        .with("test_user", "example-a")
        .with("test_secret", SECRET_B)
        .with("cl0_user", "example-a")
        .with("cl0_secret", SECRET_A)
        .with("cl1_user", "example-c")
        .with("cl1_secret", SECRET_C);
    let c = read(&dup).unwrap();
    assert_eq!(c.clients, vec![account("example-c", SECRET_C, false)]);
    assert_eq!(
        c.problems,
        vec![
            AccessProblem::Client(
                ClientSlot::LegacyTestClient,
                ClientProblem::DuplicateUsername
            ),
            AccessProblem::Client(ClientSlot::Slot(0), ClientProblem::DuplicateUsername),
        ]
    );
    // A short test-client secret (only a warning before accounts existed)
    // disables that client, with a message saying how to fix it; the node
    // and the other accounts carry on.
    let short = Map::default()
        .with("test_user", "example-client")
        .with("test_secret", "short-but-not-real")
        .with("cl0_user", "example-a")
        .with("cl0_secret", SECRET_A);
    let c = read(&short).unwrap();
    assert_eq!(c.clients, vec![account("example-a", SECRET_A, false)]);
    assert_eq!(
        c.problems,
        vec![AccessProblem::Client(
            ClientSlot::LegacyTestClient,
            ClientProblem::SecretLength
        )]
    );
    assert_eq!(
        alloc::format!("{}", c.problems[0]),
        "test client (test_user, test_secret) is disabled: its secret is not 24 to 128 \
         characters long; re-run `provision` with a secret of at least 24 characters"
    );
}

#[test]
fn client_problems_disable_only_that_client() {
    // Slot 3 holds the entry under test; slots 0 and 5 are good accounts
    // that must keep working whatever slot 3 holds.
    let one = |u: Option<&str>, s: Option<&str>| {
        let mut m = Map::default()
            .with("cl0_user", "example-a")
            .with("cl0_secret", SECRET_A)
            .with("cl5_user", "example-c")
            .with("cl5_secret", SECRET_C);
        if let Some(u) = u {
            m = m.with("cl3_user", u);
        }
        if let Some(s) = s {
            m = m.with("cl3_secret", s);
        }
        let c = read(&m).expect("client problems never stop the node");
        assert!(c.clients.iter().any(|a| a.username == "example-a"));
        assert!(c.clients.iter().any(|a| a.username == "example-c"));
        assert!(!c.inbound_refused);
        match c.problems.as_slice() {
            [] => Ok(c.clients.len()),
            [AccessProblem::Client(ClientSlot::Slot(3), p)] => {
                assert_eq!(c.clients.len(), 2, "the bad entry is left out");
                Err(*p)
            }
            other => panic!("unexpected problems {other:?}"),
        }
    };
    use ClientProblem::*;
    assert_eq!(one(Some("example-b"), None), Err(Incomplete));
    assert_eq!(one(None, Some(SECRET_B)), Err(Incomplete));
    // Empty counts as unset (as it did for test_user), so not a username.
    assert_eq!(one(Some(""), Some(SECRET_B)), Err(Incomplete));
    assert_eq!(one(Some(""), Some("")), Ok(2));
    for bad in ["has space", "a,b", "ünïcode", &"x".repeat(33)] {
        assert_eq!(one(Some(bad), Some(SECRET_B)), Err(BadUsername), "{bad:?}");
    }
    for reserved in RESERVED_USERNAMES {
        assert_eq!(one(Some(reserved), Some(SECRET_B)), Err(ReservedUsername));
    }
    assert_eq!(one(Some("a.b_c-9"), Some(SECRET_B)), Ok(3));
    assert_eq!(one(Some(&"x".repeat(32)), Some(SECRET_B)), Ok(3));
    // Secret length: 24 to 128.
    assert_eq!(
        one(Some("example-b"), Some(&"s".repeat(23))),
        Err(SecretLength)
    );
    assert_eq!(one(Some("example-b"), Some(&"s".repeat(24))), Ok(3));
    assert_eq!(one(Some("example-b"), Some(&"s".repeat(128))), Ok(3));
    assert_eq!(
        one(Some("example-b"), Some(&"s".repeat(129))),
        Err(SecretLength)
    );
    for bad in [
        "example secret not real 0001",
        "example-secret-not-real-0001\t",
        "example-secret-not-real-é001",
    ] {
        assert_eq!(one(Some("example-b"), Some(bad)), Err(SecretCharacters));
    }
}

/// The coordinator's case: one bad client among three. The other two are
/// challenged with their own secrets and keep their command rights; the
/// bad one is challenged like an unknown username, so its secret opens
/// nothing; node links are unaffected.
#[test]
fn one_bad_client_among_three_leaves_the_other_two_working() {
    let m = Map::default()
        .with("cl0_user", "example-a")
        .with("cl0_secret", SECRET_A)
        .with_u8("cl0_cmd", 1)
        .with("cl1_user", "example-b")
        .with("cl1_secret", "example-short-not-real")
        .with("cl2_user", "example-c")
        .with("cl2_secret", SECRET_C);
    let c = read(&m).unwrap();
    assert_eq!(c.problems.len(), 1);
    assert!(!c.inbound_refused);
    let (chain, policy) = c
        .auth_chain("123456", true, table(), Arc::new(OwnPublicIp::new()), 7)
        .unwrap();
    assert_eq!(
        md5_secret(&chain, "example-a").as_bytes(),
        SECRET_A.as_bytes()
    );
    assert_eq!(
        md5_secret(&chain, "example-c").as_bytes(),
        SECRET_C.as_bytes()
    );
    assert_ne!(
        md5_secret(&chain, "example-b").as_bytes(),
        b"example-short-not-real"
    );
    assert!(policy.allows("example-a"));
    assert!(!policy.allows("example-b") && !policy.allows("example-c"));
    assert!(accepted_node(
        chain.decide(&node_call("192.0.2.10:4569", "123457"))
    ));
    assert!(c.summary().ends_with("1 configuration problem(s)"));
}

/// The coordinator's case: a bad deny list refuses every inbound node link,
/// including nodes on the allow list, while clients still connect.
#[test]
fn a_bad_inbound_list_refuses_every_inbound_link_but_not_clients() {
    for (k, v) in [("in_deny", "123458,not-a-node"), ("in_allow", "")] {
        let m = Map::default()
            .with("in_allow", "123457")
            .with(k, v)
            .with("cl0_user", "example-a")
            .with("cl0_secret", SECRET_A);
        let c = read(&m).unwrap();
        assert!(c.inbound_refused, "{k}");
        assert_eq!(c.problems, vec![AccessProblem::BadNodeList(k)]);
        let (chain, _) = c
            .auth_chain("123456", true, table(), Arc::new(OwnPublicIp::new()), 7)
            .unwrap();
        // 123457 is on the allow list and resolves to the address it calls
        // from: still refused.
        for caller in ["123457", "123458", "123459"] {
            assert!(
                matches!(
                    chain.decide(&node_call("192.0.2.10:4569", caller)),
                    AuthDecision::Reject { .. }
                ),
                "{k}: {caller}"
            );
        }
        assert_eq!(
            md5_secret(&chain, "example-a").as_bytes(),
            SECRET_A.as_bytes()
        );
        assert!(c.summary().contains("ALL REFUSED"));
        // Re-encoding keeps it refused.
        assert!(
            read(&Map::from_entries(c.to_nvs()))
                .unwrap()
                .inbound_refused
        );
    }
    // The same lists, valid: 123457 links in.
    let m = Map::default()
        .with("in_allow", "123457")
        .with("in_deny", "123458");
    let (chain, _) = read(&m)
        .unwrap()
        .auth_chain("123456", true, table(), Arc::new(OwnPublicIp::new()), 7)
        .unwrap();
    assert!(accepted_node(
        chain.decide(&node_call("192.0.2.10:4569", "123457"))
    ));
}

#[test]
fn problems_never_show_values() {
    let short = "example-short-not-real";
    let m = Map::default()
        .with("cl0_user", "example-a")
        .with("cl0_secret", short);
    let c = read(&m).unwrap();
    let p = c.problems[0];
    let shown = alloc::format!("{p} {p:?} {c:?} {}", c.summary());
    assert!(!shown.contains(short), "{shown}");
    assert!(shown.contains("cl0"));
    // Debug of a config and of the values to write hides the secrets.
    let c = three_clients();
    let dbg = alloc::format!("{c:?} {:?} {}", c.to_nvs(), c.summary());
    for s in [SECRET_A, SECRET_B, SECRET_C] {
        assert!(!dbg.contains(s), "{dbg}");
    }
    assert!(dbg.contains("example-b"));
}

#[test]
fn node_lists_must_be_node_numbers() {
    for (k, name) in [
        ("link_allow", "link_allowlist"),
        ("in_allow", "inbound_allow"),
        ("in_deny", "inbound_deny"),
    ] {
        for bad in ["", " , ", "12345a", "123456,x", "12345678901"] {
            let p = match read(&Map::default().with(k, bad)) {
                // link_allowlist keeps its behaviour: the node does not start.
                Err(p) => {
                    assert_eq!(k, "link_allow");
                    p
                }
                Ok(c) => {
                    assert!(c.inbound_refused, "{k}={bad:?}");
                    assert_eq!(c.problems.len(), 1);
                    c.problems[0]
                }
            };
            assert_eq!(p, AccessProblem::BadNodeList(k), "{k}={bad:?}");
            assert!(alloc::format!("{p}").starts_with(name));
        }
        let c = read(&Map::default().with(k, "123456, 123457 123458")).unwrap();
        let want = vec![
            "123456".to_string(),
            "123457".to_string(),
            "123458".to_string(),
        ];
        match k {
            "link_allow" => assert_eq!(c.link_allowlist, Some(want)),
            "in_allow" => assert_eq!(c.inbound_allow, Some(want)),
            _ => assert_eq!(c.inbound_deny, want),
        }
    }
}

#[test]
fn store_errors_are_passed_on() {
    let m = Map::default().with_u8("in_allow", 1);
    assert_eq!(AccessConfig::read(&m), Err("type mismatch"));
}

#[test]
fn list_precedence_on_the_device() {
    // inbound_deny before inbound_allow, link_allowlist before both.
    let mut c = three_clients();
    let n = c.asl_node_config("123456", true);
    assert_eq!(n.list_check("123456"), Ok(()));
    assert_eq!(n.list_check("123458"), Err(Refusal::Denied));
    assert_eq!(n.list_check("123459"), Err(Refusal::NotAllowed));
    c.inbound_deny.push("123457".into());
    let n = c.asl_node_config("123456", true);
    assert_eq!(n.list_check("123457"), Err(Refusal::Denied));
    c.link_allowlist = Some(vec!["123459".into(), "123457".into()]);
    let n = c.asl_node_config("123456", false);
    assert!(!n.allow_same_nat && n.enforce_source_ip);
    // In the allow list but outside the rail: refused by the rail.
    assert_eq!(n.list_check("123456"), Err(Refusal::NotInLinkAllowlist));
    // In the rail but denied: refused.
    assert_eq!(n.list_check("123457"), Err(Refusal::Denied));
    // In the rail, not denied, but not on the allow list: refused.
    assert_eq!(n.list_check("123459"), Err(Refusal::NotAllowed));
    // Read from NVS the same way.
    let m = Map::default()
        .with("link_allow", "123456")
        .with("in_allow", "123457")
        .with("in_deny", "123456");
    let n = read(&m).unwrap().asl_node_config("1", true);
    assert_eq!(n.list_check("123456"), Err(Refusal::Denied));
    assert_eq!(n.list_check("123457"), Err(Refusal::NotInLinkAllowlist));
}

#[test]
fn every_client_has_its_own_secret_and_command_right() {
    let c = three_clients();
    let a = c.iaxclient_auth(9).unwrap().unwrap();
    assert_eq!(a.len(), 3);
    for (u, s) in [
        ("example-a", SECRET_A),
        ("example-b", SECRET_B),
        ("example-c", SECRET_C),
    ] {
        assert_eq!(challenged_secret(&a, u).as_bytes(), s.as_bytes());
    }
    let p = a.command_policy();
    assert!(p.allows("example-a"));
    assert!(!p.allows("example-b") && !p.allows("example-c"));
    // Unknown usernames are challenged against something no client knows.
    let unknown = challenged_secret(&a, "example-d");
    for s in [SECRET_A, SECRET_B, SECRET_C] {
        assert_ne!(unknown.as_bytes(), s.as_bytes());
    }
}

#[test]
fn revoking_one_client_through_nvs() {
    let before = three_clients();
    let mut after = before.clone();
    after.clients.retain(|c| c.username != "example-b");
    // What provision writes for the new list, read back by the firmware.
    let read_back = read(&Map::from_entries(after.to_nvs())).unwrap();
    assert_eq!(read_back, after);
    let a0 = before.iaxclient_auth(3).unwrap().unwrap();
    let a1 = read_back.iaxclient_auth(3).unwrap().unwrap();
    // The revoked client's secret no longer opens anything...
    assert_eq!(
        challenged_secret(&a0, "example-b").as_bytes(),
        SECRET_B.as_bytes()
    );
    assert_ne!(
        challenged_secret(&a1, "example-b").as_bytes(),
        SECRET_B.as_bytes()
    );
    // ...and the others are unchanged.
    for u in ["example-a", "example-c"] {
        assert_eq!(challenged_secret(&a0, u), challenged_secret(&a1, u));
        assert_eq!(a0.command_policy().allows(u), a1.command_policy().allows(u));
    }
    // Revoking every client leaves no iaxclient plugin at all (the node's
    // chain then ends in DenyAll for client usernames).
    let none = AccessConfig {
        clients: vec![],
        ..before
    };
    let empty = read(&Map::from_entries(none.to_nvs())).unwrap();
    assert!(empty.iaxclient_auth(3).unwrap().is_none());
}

/// Parses the CSV that `provision.py` feeds ESP-IDF's NVS partition
/// generator (`key,type,encoding,value`; values quoted when they contain a
/// comma) into a store.
fn parse_nvs_csv(text: &str) -> Map {
    let mut m = Map::default();
    for line in text.lines().skip(1) {
        let mut cols = Vec::new();
        let mut cur = String::new();
        let mut quoted = false;
        let mut chars = line.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '"' if quoted && chars.peek() == Some(&'"') => {
                    cur.push('"');
                    chars.next();
                }
                '"' => quoted = !quoted,
                ',' if !quoted => cols.push(core::mem::take(&mut cur)),
                _ => cur.push(ch),
            }
        }
        cols.push(cur);
        let [k, kind, enc, v] = <[String; 4]>::try_from(cols).expect("4 columns");
        if kind == "namespace" {
            assert_eq!(k, "asterism");
            continue;
        }
        match enc.as_str() {
            "string" => m = m.with(&k, &v),
            "u8" => m = m.with_u8(&k, v.parse().unwrap()),
            // Other settings (u16 port, ...) are not this crate's.
            _ => {}
        }
    }
    m
}

/// The NVS rows `provision.py` builds from
/// `tests/fixtures/access-secrets.toml` (checked against the script by
/// conformance/tests/selftest/test_provision_access.py), read back here.
#[test]
fn reads_what_provision_writes() {
    let m = parse_nvs_csv(include_str!("../tests/fixtures/access-nvs.csv"));
    let c = read(&m).unwrap();
    assert_eq!(c.link_allowlist, Some(vec!["123456".to_string()]));
    assert_eq!(
        c.inbound_allow,
        Some(vec!["123456".to_string(), "123457".to_string()])
    );
    assert_eq!(c.inbound_deny, vec!["123458".to_string()]);
    let got: Vec<(&str, bool)> = c
        .clients
        .iter()
        .map(|a| (a.username.as_str(), a.may_command))
        .collect();
    assert_eq!(
        got,
        [
            ("example-client", true),
            ("example-phone", false),
            ("example-hotspot", true)
        ]
    );
    assert_eq!(
        c.clients[1].secret.as_bytes(),
        b"example-phone-secret-not-real-0002"
    );
    // The earlier single test client went to slot 0, not to test_user.
    assert!(m.get_str("test_user").unwrap().is_none());
    // And encoding it again gives the same rows provision wrote.
    let again = Map::from_entries(c.to_nvs());
    for (k, v) in &again.0 {
        assert_eq!(m.0.get(k), Some(v), "{k}");
    }
}

#[test]
fn startup_link_is_listen_only_unless_asked() {
    let read = |m: &Map, allow: Option<&[String]>| {
        StartupLink::read(m, Some("123456"), allow).expect("store error")
    };
    let link = |role| {
        Ok(Some(StartupLink {
            node: "654321".into(),
            role,
        }))
    };
    let set = |mode: &str| {
        Map::default()
            .with("startup_link", "654321")
            .with("startup_mode", mode)
    };
    assert_eq!(read(&Map::default(), None), Ok(None));
    assert_eq!(
        read(&Map::default().with("startup_mode", "monitor"), None),
        Ok(None)
    );
    assert_eq!(
        read(&Map::default().with("startup_link", ""), None),
        Ok(None)
    );
    assert_eq!(
        read(&Map::default().with("startup_link", "654321"), None),
        link(LegRole::MonitorOnly)
    );
    assert_eq!(read(&set(""), None), link(LegRole::MonitorOnly));
    assert_eq!(read(&set("monitor"), None), link(LegRole::MonitorOnly));
    assert_eq!(read(&set("transceive"), None), link(LegRole::Transceive));
    let allow = ["1999".into(), "654321".into()];
    assert_eq!(
        read(&set("monitor"), Some(&allow)),
        link(LegRole::MonitorOnly)
    );
}

#[test]
fn unusable_startup_links_are_refused() {
    let allow = ["1999".into()];
    for (node, mode, allowlist, problem) in [
        ("12x", "", None, StartupLinkProblem::BadNode),
        ("654321,1999", "", None, StartupLinkProblem::BadNode),
        ("123456", "", None, StartupLinkProblem::OwnNode),
        (
            "654321",
            "",
            Some(&allow[..]),
            StartupLinkProblem::NotAllowed,
        ),
        ("654321", "two-way", None, StartupLinkProblem::BadMode),
    ] {
        let r = StartupLink::check(Some(node), Some(mode), Some("123456"), allowlist);
        assert_eq!(r, Err(problem), "{node} {mode}");
    }
}
