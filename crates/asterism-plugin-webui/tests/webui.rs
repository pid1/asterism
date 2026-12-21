//! End-to-end tests of the web UI through `WebUi::handle` with a fake
//! platform: authentication, CSRF, the LAN-only rule, the default-password
//! gate, sessions, and that no response ever carries a secret.

use std::net::IpAddr;

use asterism_plugin_webui::links::LinkError;
use asterism_plugin_webui::password::{Kdf, SoftKdf};
use asterism_plugin_webui::session::{IDLE_MS, MAX_SESSIONS};
use asterism_plugin_webui::settings::{SecretState, Settings, Value, Write};
use asterism_plugin_webui::status::{
    Jitter, Link, LinkKind, Registration, StartupLink, StatusView,
};
use asterism_plugin_webui::{
    Backend, Method, Request, Response, StoreError, UiConfig, WebUi, LOGIN_COOKIE, SESSION_COOKIE,
};

/// Known fake secrets, planted in the store; no response may contain them.
const FAKE_WIFI_PASS: &str = "fake-wifi-passphrase-7f3a";
const FAKE_NODE_PASSWORD: &str = "fake-node-password-91c2";
const FAKE_TEST_SECRET: &str = "fake-test-client-secret-0d5e88";
const NEW_ADMIN: &str = "example-admin-pass-42";

const LAN: &str = "192.168.1.50";
const HOST: &str = "192.168.1.20";

struct Fake {
    now: u64,
    counter: u8,
    /// Everything stored, as (NVS key, value) text.
    nvs: Vec<(String, String)>,
    fail_store: bool,
    busy: Option<&'static str>,
    restarts: u32,
    /// Link commands run, as their DTMF digits.
    links: Vec<String>,
    /// PBKDF2 runs (counted through the Kdf).
    hashes: std::cell::Cell<u32>,
}

impl Kdf for Fake {
    fn pbkdf2(&self, password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
        self.hashes.set(self.hashes.get() + 1);
        SoftKdf.pbkdf2(password, salt, iterations)
    }
}

impl Fake {
    fn new() -> Self {
        let mut f = Fake {
            now: 1_000,
            counter: 0,
            nvs: Vec::new(),
            fail_store: false,
            busy: None,
            restarts: 0,
            links: Vec::new(),
            hashes: std::cell::Cell::new(0),
        };
        // What provisioning stored, secrets included.
        for (k, v) in [
            ("wifi_ssid", "example-network"),
            ("wifi_pass", FAKE_WIFI_PASS),
            ("node_number", "123456"),
            ("node_password", FAKE_NODE_PASSWORD),
            ("test_user", "example-client"),
            ("test_secret", FAKE_TEST_SECRET),
        ] {
            f.nvs.push((k.into(), v.into()));
        }
        f
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.nvs
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

impl Backend for Fake {
    fn status(&mut self) -> StatusView {
        StatusView {
            node_number: Some("123456".into()),
            callsign: None,
            registration: Some(Registration::Registered {
                address: Some("203.0.113.5:4569".into()),
            }),
            lan_address: Some(HOST.into()),
            port_mapping: None,
            usb_console: None,
            mesh: None,
            iax_port: 4569,
            links: vec![Link {
                name: "654321".into(),
                kind: LinkKind::NodeOut,
                transceive: true,
                receiving: true,
                sending: false,
                jitter: Some(Jitter {
                    target_ms: 60,
                    late: 1,
                    lost: 2,
                    concealed: 3,
                    dropped: 0,
                }),
            }],
            connecting: vec![],
            startup_link: Some(StartupLink {
                node: "654321".into(),
                transceive: false,
                stopped: true,
            }),
            counters: Some(Default::default()),
            config_problems: 2,
            refusing_new: true,
            maintenance: Some("a firmware update".into()),
        }
    }
    fn now_ms(&mut self) -> u64 {
        self.now
    }
    fn fill_random(&mut self, buf: &mut [u8]) {
        for b in buf {
            self.counter = self.counter.wrapping_add(37);
            *b = self.counter;
        }
    }
    fn store(&mut self, writes: &[Write]) -> Result<(), StoreError> {
        if self.fail_store {
            return Err(StoreError::Failed);
        }
        if let Some(why) = self.busy {
            return Err(StoreError::Busy(why));
        }
        for w in writes {
            match w {
                Write::Str(k, v) => self.nvs.push((k.to_string(), v.clone())),
                Write::U16(k, v) => self.nvs.push((k.to_string(), v.to_string())),
                Write::U8(k, v) => self.nvs.push((k.to_string(), v.to_string())),
                Write::Erase(k) => self.nvs.retain(|(n, _)| n != k),
            }
        }
        Ok(())
    }
    fn restart(&mut self) {
        self.restarts += 1;
    }
    fn link_command(
        &mut self,
        command: asterism_core::node::DtmfCommand,
    ) -> Result<String, LinkError> {
        let digits = command.digits();
        if digits.ends_with("999999") {
            return Err(LinkError::Refused("node 999999 not found".into()));
        }
        self.links.push(digits);
        Ok("connecting <654321>".into())
    }
    fn kdf(&self) -> &dyn Kdf {
        self
    }
}

fn settings() -> Settings {
    let mut s = Settings::new();
    s.set("wifi_ssid", Value::Text("example-network".into()));
    s.set("wifi_pass", Value::Secret(SecretState::Set));
    s.set("node_number", Value::Text("123456".into()));
    s.set("node_password", Value::Secret(SecretState::Set));
    s.set("test_client_user", Value::Text("example-client".into()));
    s.set("test_client_secret", Value::Secret(SecretState::Set));
    s
}

fn ui(admin: Option<&str>) -> WebUi {
    WebUi::new(
        UiConfig {
            allow_loopback: false,
            can_restart: true,
            board: "test board",
            version: "0.0.0-test",
            page_capacity: 1024,
        },
        settings(),
        admin,
    )
}

/// A browser on the LAN: keeps cookies, sends Host.
struct Browser {
    source: IpAddr,
    cookies: Vec<(String, String)>,
}

impl Browser {
    fn new() -> Self {
        Browser {
            source: LAN.parse().unwrap(),
            cookies: Vec::new(),
        }
    }

    fn cookie_header(&self) -> Option<String> {
        if self.cookies.is_empty() {
            return None;
        }
        Some(
            self.cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }

    fn cookie(&self, name: &str) -> Option<&str> {
        self.cookies
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    fn send(
        &mut self,
        ui: &mut WebUi,
        b: &mut Fake,
        method: Method,
        target: &str,
        body: &str,
    ) -> Response {
        let cookie = self.cookie_header();
        let req = Request {
            method,
            target,
            source: self.source,
            host: Some(HOST),
            cookie: cookie.as_deref(),
            origin: None,
            body: body.as_bytes(),
        };
        let r = ui.handle(&req, b);
        assert_no_secrets(&r);
        for c in r.set_cookies() {
            let (kv, attrs) = c.split_once(';').unwrap();
            assert!(
                attrs.contains("HttpOnly") && attrs.contains("SameSite=Strict"),
                "{c}"
            );
            let (k, v) = kv.split_once('=').unwrap();
            self.cookies.retain(|(n, _)| n != k);
            if !attrs.contains("Max-Age=0") {
                self.cookies.push((k.into(), v.into()));
            }
        }
        r
    }

    fn get(&mut self, ui: &mut WebUi, b: &mut Fake, target: &str) -> Response {
        self.send(ui, b, Method::Get, target, "")
    }

    fn post(&mut self, ui: &mut WebUi, b: &mut Fake, target: &str, body: &str) -> Response {
        self.send(ui, b, Method::Post, target, body)
    }

    fn login(&mut self, ui: &mut WebUi, b: &mut Fake, password: &str) -> Response {
        self.get(ui, b, "/login");
        let token = self.cookie(LOGIN_COOKIE).expect("login cookie").to_string();
        self.post(
            ui,
            b,
            "/login",
            &format!("csrf={token}&password={}", enc(password)),
        )
    }
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|c| match c {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (c as char).to_string(),
            _ => format!("%{c:02X}"),
        })
        .collect()
}

fn text(r: &Response) -> &str {
    std::str::from_utf8(r.body()).unwrap_or("")
}

/// The CSRF token of the first form on a page.
fn csrf_of(r: &Response) -> String {
    let t = text(r);
    let i = t.find("name=\"csrf\" value=\"").expect("csrf field") + 19;
    t[i..i + 32].to_string()
}

fn assert_no_secrets(r: &Response) {
    let body = String::from_utf8_lossy(r.body());
    for s in [
        FAKE_WIFI_PASS,
        FAKE_NODE_PASSWORD,
        FAKE_TEST_SECRET,
        NEW_ADMIN,
    ] {
        assert!(
            !body.contains(s),
            "a secret leaked into a {} response",
            r.status
        );
        for (_, v) in &r.headers {
            assert!(!v.contains(s), "a secret leaked into a header");
        }
    }
}

#[test]
fn status_page_is_open_and_shows_state_with_words() {
    let (mut ui, mut b, mut br) = (ui(None), Fake::new(), Browser::new());
    let r = br.get(&mut ui, &mut b, "/");
    assert_eq!(r.status, 200);
    let t = text(&r);
    assert!(t.contains("Registered"));
    assert!(t.contains("203.0.113.5:4569"));
    assert!(t.contains("654321"));
    assert!(t.contains("Receiving"));
    assert!(t.contains("Jitter buffer 60 ms \u{00b7} late 1 \u{00b7} lost 2 \u{00b7} concealed 3 \u{00b7} dropped 0"));
    assert!(t.contains("2 settings not in use"));
    assert!(t.contains("Not taking new calls or links:</strong> a firmware update is in progress."));
    assert!(t.contains("href=\"/settings\""));
    assert!(t.contains("transceive"));
    assert!(t.contains("Startup link: 654321, monitor only. Stopped until the next restart."));
    assert!(t.contains("Log in"));
    assert!(t.contains("/app.js"));
    let live = br.get(&mut ui, &mut b, "/status/live");
    assert_eq!(live.status, 200);
    assert!(text(&live).contains("654321"));
    assert!(!text(&live).contains("<html"));
}

#[test]
fn every_page_warns_while_the_password_is_the_default() {
    let (mut ui, mut b, mut br) = (ui(None), Fake::new(), Browser::new());
    assert!(text(&br.get(&mut ui, &mut b, "/")).contains("still the default"));
    assert!(text(&br.get(&mut ui, &mut b, "/login")).contains("still the default"));
    assert_eq!(br.login(&mut ui, &mut b, "asterism").status, 303);
    for page in ["/", "/settings", "/password", "/firmware"] {
        let r = br.get(&mut ui, &mut b, page);
        assert_eq!(r.status, 200, "{page}");
        assert!(text(&r).contains("still the default"), "{page}");
    }
}

#[test]
fn login_with_the_default_then_change_the_password() {
    let (mut ui, mut b, mut br) = (ui(None), Fake::new(), Browser::new());
    assert!(ui.is_default_password());
    assert!(ui.gate(true).admin_password_is_default);
    let r = br.login(&mut ui, &mut b, "asterism");
    assert_eq!(r.status, 303);
    assert_eq!(r.header("Location"), Some("/settings"));
    assert!(br.cookie(SESSION_COOKIE).is_some());
    assert!(br.cookie(LOGIN_COOKIE).is_none());

    let page = br.get(&mut ui, &mut b, "/password");
    let csrf = csrf_of(&page);
    let r = br.post(
        &mut ui,
        &mut b,
        "/password",
        &format!("csrf={csrf}&current=asterism&new={NEW_ADMIN}&confirm={NEW_ADMIN}"),
    );
    assert_eq!(r.status, 200, "{}", text(&r));
    assert!(text(&r).contains("Password changed"));
    assert!(!text(&r).contains("still the default"));
    assert!(!ui.is_default_password());
    assert!(!ui.gate(true).admin_password_is_default);
    assert!(ui.updates_unlocked());
    // Stored hashed, never as text.
    let stored = b.get("webui_admin").unwrap().to_string();
    assert!(stored.starts_with("pbkdf2-sha256$"));
    assert!(!stored.contains(NEW_ADMIN));
    // The session continues under a new token.
    assert_eq!(br.get(&mut ui, &mut b, "/settings").status, 200);

    // A fresh WebUi from the stored record: the old default no longer works.
    let mut ui2 = WebUi::new(
        UiConfig {
            allow_loopback: false,
            can_restart: true,
            board: "b",
            version: "v",
            page_capacity: 0,
        },
        settings(),
        Some(&stored),
    );
    let mut br2 = Browser::new();
    assert_eq!(br2.login(&mut ui2, &mut b, "asterism").status, 403);
    assert_eq!(br2.login(&mut ui2, &mut b, NEW_ADMIN).status, 303);
    assert!(!text(&br2.get(&mut ui2, &mut b, "/")).contains("still the default"));
}

#[test]
fn changing_the_password_ends_other_sessions() {
    let (mut ui, mut b) = (ui(None), Fake::new());
    let (mut a, mut other) = (Browser::new(), Browser::new());
    a.login(&mut ui, &mut b, "asterism");
    other.login(&mut ui, &mut b, "asterism");
    assert_eq!(other.get(&mut ui, &mut b, "/settings").status, 200);
    let csrf = csrf_of(&a.get(&mut ui, &mut b, "/password"));
    a.post(
        &mut ui,
        &mut b,
        "/password",
        &format!("csrf={csrf}&current=asterism&new={NEW_ADMIN}&confirm={NEW_ADMIN}"),
    );
    assert_eq!(other.get(&mut ui, &mut b, "/settings").status, 303);
    assert_eq!(a.get(&mut ui, &mut b, "/settings").status, 200);
}

#[test]
fn password_change_refusals() {
    let (mut ui, mut b, mut br) = (ui(None), Fake::new(), Browser::new());
    br.login(&mut ui, &mut b, "asterism");
    let csrf = csrf_of(&br.get(&mut ui, &mut b, "/password"));
    for (body, why) in [
        (
            format!("csrf={csrf}&current=wrong-one&new={NEW_ADMIN}&confirm={NEW_ADMIN}"),
            "current password is wrong",
        ),
        (
            format!("csrf={csrf}&current=asterism&new=short&confirm=short"),
            "at least 8",
        ),
        (
            format!("csrf={csrf}&current=asterism&new={NEW_ADMIN}&confirm=other-value-1"),
            "not the same",
        ),
        (
            format!("csrf={csrf}&current=asterism&new=asterism&confirm=asterism"),
            "default",
        ),
    ] {
        let r = br.post(&mut ui, &mut b, "/password", &body);
        assert_ne!(r.status, 200, "{why}");
        assert!(text(&r).contains(why), "{why}: {}", text(&r));
        assert!(ui.is_default_password());
    }
    b.busy = Some("a Bluetooth onboarding window is in progress; try again when it ends");
    let r = br.post(
        &mut ui,
        &mut b,
        "/password",
        &format!("csrf={csrf}&current=asterism&new={NEW_ADMIN}&confirm={NEW_ADMIN}"),
    );
    assert_eq!(r.status, 503);
    assert!(text(&r).contains("Bluetooth onboarding window is in progress"));
    assert!(ui.is_default_password());
    b.busy = None;
    b.fail_store = true;
    let r = br.post(
        &mut ui,
        &mut b,
        "/password",
        &format!("csrf={csrf}&current=asterism&new={NEW_ADMIN}&confirm={NEW_ADMIN}"),
    );
    assert_eq!(r.status, 500);
    assert!(ui.is_default_password());
}

#[test]
fn wrong_passwords_are_refused_and_rate_limited_per_source() {
    let (mut ui, mut b, mut br) = (ui(None), Fake::new(), Browser::new());
    for _ in 0..5 {
        let r = br.login(&mut ui, &mut b, "not-the-password");
        assert_eq!(r.status, 403);
        assert!(text(&r).contains("Wrong password"));
        assert!(br.cookie(SESSION_COOKIE).is_none());
    }
    // Now even the right password is not checked.
    let r = br.login(&mut ui, &mut b, "asterism");
    assert_eq!(r.status, 429);
    assert!(br.cookie(SESSION_COOKIE).is_none());
    // Another device on the LAN is not affected.
    let mut other = Browser::new();
    other.source = "192.168.1.51".parse().unwrap();
    assert_eq!(other.login(&mut ui, &mut b, "asterism").status, 303);
    // The pause ends.
    b.now += 10 * 60 * 1000;
    assert_eq!(br.login(&mut ui, &mut b, "asterism").status, 303);
}

#[test]
fn login_needs_its_csrf_token() {
    let (mut ui, mut b, mut br) = (ui(None), Fake::new(), Browser::new());
    // No form token and no cookie.
    let r = br.post(&mut ui, &mut b, "/login", "password=asterism");
    assert_eq!(r.status, 403);
    assert!(br.cookie(SESSION_COOKIE).is_none());
    // A token that does not match the cookie.
    br.get(&mut ui, &mut b, "/login");
    let r = br.post(
        &mut ui,
        &mut b,
        "/login",
        "csrf=00000000000000000000000000000000&password=asterism",
    );
    assert_eq!(r.status, 403);
    assert!(br.cookie(SESSION_COOKIE).is_none());
    // A cross-site Origin.
    let tok = br.cookie(LOGIN_COOKIE).unwrap().to_string();
    let cookie = br.cookie_header();
    let body = format!("csrf={tok}&password=asterism");
    let r = ui.handle(
        &Request {
            method: Method::Post,
            target: "/login",
            source: br.source,
            host: Some(HOST),
            cookie: cookie.as_deref(),
            origin: Some("http://evil.example.com"),
            body: body.as_bytes(),
        },
        &mut b,
    );
    assert_eq!(r.status, 403);
    assert!(r.set_cookies().all(|c| !c.starts_with("session=")));
}

#[test]
fn every_admin_post_needs_the_session_csrf_token() {
    let (mut ui, mut b, mut br) = (ui(None), Fake::new(), Browser::new());
    br.login(&mut ui, &mut b, "asterism");
    let good = csrf_of(&br.get(&mut ui, &mut b, "/settings"));
    let form = "wifi_ssid=example-network&node_number=654321&allow_same_nat=on&webui=on&announce=on&test_client_user=example-client";
    for path in [
        "/settings",
        "/password",
        "/config/import",
        "/restart",
        "/logout",
    ] {
        for bad in ["", "csrf=", "csrf=0123456789abcdef0123456789abcdef"] {
            let r = br.post(&mut ui, &mut b, path, &format!("{bad}&{form}"));
            assert_eq!(r.status, 403, "{path} {bad:?}");
        }
    }
    assert!(b.get("node_number") == Some("123456"));
    assert_eq!(b.restarts, 0);
    assert!(ui.stats().csrf_refused >= 15);
    // Another session's token does not work either.
    let mut other = Browser::new();
    other.login(&mut ui, &mut b, "asterism");
    let theirs = csrf_of(&other.get(&mut ui, &mut b, "/settings"));
    assert_ne!(theirs, good);
    let r = br.post(
        &mut ui,
        &mut b,
        "/settings",
        &format!("csrf={theirs}&{form}"),
    );
    assert_eq!(r.status, 403);
    // The right one does.
    let r = br.post(&mut ui, &mut b, "/settings", &format!("csrf={good}&{form}"));
    assert_eq!(r.status, 200, "{}", text(&r));
    assert_eq!(b.get("node_number"), Some("654321"));
}

#[test]
fn admin_pages_need_a_session() {
    let (mut ui, mut b, mut br) = (ui(None), Fake::new(), Browser::new());
    for page in ["/settings", "/password", "/firmware", "/config.json"] {
        let r = br.get(&mut ui, &mut b, page);
        assert_eq!(r.status, 303, "{page}");
        assert_eq!(r.header("Location"), Some("/login"));
    }
    for page in [
        "/settings",
        "/password",
        "/config/import",
        "/restart",
        "/logout",
    ] {
        assert_eq!(
            br.post(&mut ui, &mut b, page, "csrf=x").status,
            403,
            "{page}"
        );
    }
    // A made-up session cookie is no session.
    br.cookies.push((
        SESSION_COOKIE.into(),
        "0123456789abcdef0123456789abcdef".into(),
    ));
    assert_eq!(br.get(&mut ui, &mut b, "/settings").status, 303);
}

#[test]
fn lan_only_refuses_public_and_cgnat_sources() {
    let (mut ui, mut b) = (ui(None), Fake::new());
    for src in [
        "203.0.113.5",
        "8.8.8.8",
        "100.64.0.1",
        "100.100.10.10",
        "2001:db8::1",
        "127.0.0.1",
        "::1",
        "fd12::1",
    ] {
        for (m, path) in [
            (Method::Get, "/"),
            (Method::Get, "/login"),
            (Method::Post, "/login"),
            (Method::Get, "/app.css"),
        ] {
            let r = ui.handle(
                &Request {
                    method: m,
                    target: path,
                    source: src.parse().unwrap(),
                    host: Some(HOST),
                    cookie: None,
                    origin: None,
                    body: b"password=asterism",
                },
                &mut b,
            );
            assert_eq!(r.status, 403, "{src} {path}");
            assert!(
                !text(&r).contains("<html"),
                "{src}: nothing but the refusal"
            );
            assert!(r.set_cookies().next().is_none());
        }
    }
    assert_eq!(ui.stats().refused_source, 32);
    // Loopback only where the platform allows it (asterism-host).
    let mut host_ui = WebUi::new(
        UiConfig {
            allow_loopback: true,
            can_restart: false,
            board: "host",
            version: "v",
            page_capacity: 0,
        },
        settings(),
        None,
    );
    let mut br = Browser::new();
    br.source = "127.0.0.1".parse().unwrap();
    assert_eq!(br.get(&mut host_ui, &mut b, "/").status, 200);
    br.source = "100.64.0.1".parse().unwrap();
    assert_eq!(br.get(&mut host_ui, &mut b, "/").status, 403);
}

#[test]
fn dns_rebinding_hosts_are_refused() {
    let (mut ui, mut b) = (ui(None), Fake::new());
    for host in [
        Some("evil.example.com"),
        Some("rebind.example.net:80"),
        None,
    ] {
        let r = ui.handle(
            &Request {
                method: Method::Get,
                target: "/",
                source: LAN.parse().unwrap(),
                host,
                cookie: None,
                origin: None,
                body: b"",
            },
            &mut b,
        );
        assert_eq!(r.status, 400, "{host:?}");
    }
    for host in ["asterism.local", "asterism", "192.168.1.20:80"] {
        let r = ui.handle(
            &Request {
                method: Method::Get,
                target: "/",
                source: LAN.parse().unwrap(),
                host: Some(host),
                cookie: None,
                origin: None,
                body: b"",
            },
            &mut b,
        );
        assert_eq!(r.status, 200, "{host}");
    }
}

#[test]
fn firmware_page_without_an_update_service() {
    // The gate itself is tested in tests/update.rs with an update service.
    let (mut ui, mut b, mut br) = (ui(None), Fake::new(), Browser::new());
    br.login(&mut ui, &mut b, "asterism");
    let r = br.get(&mut ui, &mut b, "/firmware");
    assert!(text(&r).contains("cannot update itself"));
    assert!(!text(&r).contains("type=\"file\""));
    let csrf = csrf_of(&br.get(&mut ui, &mut b, "/password"));
    br.post(
        &mut ui,
        &mut b,
        "/password",
        &format!("csrf={csrf}&current=asterism&new={NEW_ADMIN}&confirm={NEW_ADMIN}"),
    );
    let r = br.get(&mut ui, &mut b, "/firmware");
    assert!(!text(&r).contains("need the admin password changed first"));
    assert!(text(&r).contains("cannot update itself"));
}

#[test]
fn an_unreadable_record_locks_logins_and_keeps_the_gate_closed() {
    let (mut ui, mut b, mut br) = (ui(Some("garbage")), Fake::new(), Browser::new());
    assert!(ui.gate(true).admin_password_is_default);
    assert!(!ui.is_default_password());
    let r = br.login(&mut ui, &mut b, "asterism");
    assert_eq!(r.status, 403);
    assert!(text(&r).contains("cannot be read"));
}

#[test]
fn settings_pages_never_show_secrets() {
    let (mut ui, mut b, mut br) = (ui(None), Fake::new(), Browser::new());
    br.login(&mut ui, &mut b, "asterism");
    let page = br.get(&mut ui, &mut b, "/settings");
    let t = text(&page);
    assert!(t.contains("example-network"));
    assert!(t.contains("> Set</span>"));
    assert!(t.contains("type=\"password\""));
    // A save with new secrets: stored, not echoed.
    let csrf = csrf_of(&page);
    let body = format!(
        "csrf={csrf}&wifi_ssid=example-network&node_number=123456&allow_same_nat=on&webui=on&announce=on\
&test_client_user=example-client&node_password=new-fake-node-password-1"
    );
    let r = br.post(&mut ui, &mut b, "/settings", &body);
    assert_eq!(r.status, 200);
    assert!(!text(&r).contains("new-fake-node-password-1"));
    assert_eq!(b.get("node_password"), Some("new-fake-node-password-1"));
    // A refused save with a secret in it: not stored, not echoed.
    let body =
        format!("csrf={csrf}&wifi_ssid=&node_number=123456&wifi_pass=another-fake-pass-9&webui=on");
    let r = br.post(&mut ui, &mut b, "/settings", &body);
    assert_eq!(r.status, 400);
    assert!(!text(&r).contains("another-fake-pass-9"));
    assert_eq!(b.get("wifi_pass"), Some(FAKE_WIFI_PASS));
}

#[test]
fn saving_needs_a_restart_and_offers_one() {
    let (mut ui, mut b, mut br) = (ui(None), Fake::new(), Browser::new());
    br.login(&mut ui, &mut b, "asterism");
    let csrf = csrf_of(&br.get(&mut ui, &mut b, "/settings"));
    let base = "wifi_ssid=example-network&node_number=123456&allow_same_nat=on&webui=on&announce=on&test_client_user=example-client";
    // Unchanged: nothing written, no restart needed.
    let r = br.post(&mut ui, &mut b, "/settings", &format!("csrf={csrf}&{base}"));
    assert!(text(&r).contains("Saved"));
    assert!(!text(&r).contains("Restart to apply"));
    let r = br.post(
        &mut ui,
        &mut b,
        "/settings",
        &format!("csrf={csrf}&{base}&iax_port=4570"),
    );
    assert!(text(&r).contains("Restart to apply"));
    assert_eq!(b.get("iax_port"), Some("4570"));
    let r = br.post(&mut ui, &mut b, "/restart", &format!("csrf={csrf}"));
    assert_eq!(r.status, 200);
    assert!(text(&r).contains("id=\"restarting\""));
    assert_eq!(b.restarts, 1);
    // Other maintenance running (on a board: an update or a Bluetooth
    // window holds the maintenance lock): refused with the reason, nothing
    // stored.
    b.busy = Some("a firmware update is in progress; try again when it ends");
    let r = br.post(
        &mut ui,
        &mut b,
        "/settings",
        &format!("csrf={csrf}&{base}&iax_port=4572"),
    );
    assert_eq!(r.status, 503);
    assert!(text(&r).contains("Not saved:"), "{}", text(&r));
    assert!(text(&r).contains("a firmware update is in progress"));
    assert_eq!(ui.settings().iax_port(), 4570);
    assert_eq!(b.get("iax_port"), Some("4570"));
    // A call up (the board refuses saves during calls).
    b.busy = Some("a call is up; save when the node is idle");
    let r = br.post(
        &mut ui,
        &mut b,
        "/settings",
        &format!("csrf={csrf}&{base}&iax_port=4572"),
    );
    assert_eq!(r.status, 503);
    assert!(text(&r).contains("Not saved:</strong> a call is up; save when the node is idle"));
    assert_eq!(b.get("iax_port"), Some("4570"));
    b.busy = None;
    // A failing store changes nothing.
    b.fail_store = true;
    let r = br.post(
        &mut ui,
        &mut b,
        "/settings",
        &format!("csrf={csrf}&{base}&iax_port=4571"),
    );
    assert_eq!(r.status, 500);
    assert_eq!(ui.settings().iax_port(), 4570);
}

#[test]
fn export_has_no_secrets_and_import_round_trips() {
    let (mut ui, mut b, mut br) = (ui(None), Fake::new(), Browser::new());
    br.login(&mut ui, &mut b, "asterism");
    let r = br.get(&mut ui, &mut b, "/config.json");
    assert_eq!(r.status, 200);
    assert_eq!(r.content_type, "application/json");
    assert!(r
        .header("Content-Disposition")
        .unwrap()
        .contains("attachment"));
    let json = text(&r).to_string();
    for key in [
        "wifi_pass",
        "node_password",
        "test_client_secret",
        "webui_admin",
    ] {
        assert!(!json.contains(key), "{key} in export");
    }
    assert!(json.contains("\"version\": 1"));
    let csrf = csrf_of(&br.get(&mut ui, &mut b, "/settings"));
    let changed = json.replace("example-network", "example-network-2");
    let r = br.post(
        &mut ui,
        &mut b,
        "/config/import",
        &format!("csrf={csrf}&json={}", enc(&changed)),
    );
    assert_eq!(r.status, 200, "{}", text(&r));
    assert_eq!(b.get("wifi_ssid"), Some("example-network-2"));
    assert_eq!(b.get("wifi_pass"), Some(FAKE_WIFI_PASS));
    let r = br.post(
        &mut ui,
        &mut b,
        "/config/import",
        &format!("csrf={csrf}&json=%7B%7D"),
    );
    assert_eq!(r.status, 400);
}

#[test]
fn sessions_expire_and_the_table_is_bounded() {
    let (mut ui, mut b) = (ui(None), Fake::new());
    let mut first = Browser::new();
    first.login(&mut ui, &mut b, "asterism");
    assert_eq!(first.get(&mut ui, &mut b, "/settings").status, 200);
    b.now += IDLE_MS;
    assert_eq!(first.get(&mut ui, &mut b, "/settings").status, 303);

    let mut browsers: Vec<Browser> = (0..MAX_SESSIONS + 3).map(|_| Browser::new()).collect();
    for br in &mut browsers {
        b.now += 1;
        assert_eq!(br.login(&mut ui, &mut b, "asterism").status, 303);
        assert!(ui.sessions() <= MAX_SESSIONS);
    }
    // The oldest made way; the newest still work.
    assert_eq!(browsers[0].get(&mut ui, &mut b, "/settings").status, 303);
    assert_eq!(
        browsers
            .last_mut()
            .unwrap()
            .get(&mut ui, &mut b, "/settings")
            .status,
        200
    );
}

#[test]
fn logout_ends_the_session() {
    let (mut ui, mut b, mut br) = (ui(None), Fake::new(), Browser::new());
    br.login(&mut ui, &mut b, "asterism");
    let old = br.cookie(SESSION_COOKIE).unwrap().to_string();
    let csrf = csrf_of(&br.get(&mut ui, &mut b, "/settings"));
    let r = br.post(&mut ui, &mut b, "/logout", &format!("csrf={csrf}"));
    assert_eq!(r.status, 303);
    assert!(br.cookie(SESSION_COOKIE).is_none());
    br.cookies.push((SESSION_COOKIE.into(), old));
    assert_eq!(br.get(&mut ui, &mut b, "/settings").status, 303);
}

#[test]
fn responses_carry_security_headers_and_assets_are_gzipped() {
    let (mut ui, mut b, mut br) = (ui(None), Fake::new(), Browser::new());
    let r = br.get(&mut ui, &mut b, "/");
    assert!(r
        .header("Content-Security-Policy")
        .unwrap()
        .contains("default-src 'none'"));
    assert_eq!(r.header("X-Content-Type-Options"), Some("nosniff"));
    // `no-referrer` would make browsers send `Origin: null` on our own forms.
    assert_eq!(r.header("Referrer-Policy"), Some("same-origin"));
    assert_eq!(r.header("Cache-Control"), Some("no-store"));
    for path in ["/app.css", "/app.js"] {
        let r = br.get(&mut ui, &mut b, path);
        assert_eq!(r.status, 200);
        assert_eq!(r.header("Content-Encoding"), Some("gzip"));
        assert_eq!(&r.body()[..2], &[0x1f, 0x8b]);
    }
    assert_eq!(br.get(&mut ui, &mut b, "/nope").status, 404);
    assert_eq!(br.send(&mut ui, &mut b, Method::Other, "/", "").status, 405);
    // No external resources anywhere.
    for page in ["/", "/login"] {
        let t = text(&br.get(&mut ui, &mut b, page)).to_string();
        assert!(!t.contains("http://") && !t.contains("https://"), "{page}");
    }
}

#[test]
fn oversized_bodies_are_refused() {
    let (mut ui, mut b) = (ui(None), Fake::new());
    let big = vec![b'a'; asterism_plugin_webui::MAX_BODY + 1];
    let r = ui.handle(
        &Request {
            method: Method::Post,
            target: "/login",
            source: LAN.parse().unwrap(),
            host: Some(HOST),
            cookie: None,
            origin: None,
            body: &big,
        },
        &mut b,
    );
    assert_eq!(r.status, 413);
}

/// A login hashes at most once (never while the password is the default),
/// and a password change at most twice: check the current password, hash
/// the new one. More would starve the board (each hash takes a visible
/// fraction of a second there).
#[test]
fn logins_and_password_changes_are_bounded_in_hashes() {
    let (mut ui, mut b, mut br) = (ui(None), Fake::new(), Browser::new());
    br.login(&mut ui, &mut b, "asterism");
    assert_eq!(
        b.hashes.get(),
        0,
        "the default password is compared, not hashed"
    );
    Browser::new().login(&mut ui, &mut b, "not-the-default");
    assert_eq!(
        b.hashes.get(),
        0,
        "a wrong guess at the default is not hashed either"
    );
    let csrf = csrf_of(&br.get(&mut ui, &mut b, "/password"));
    br.post(
        &mut ui,
        &mut b,
        "/password",
        &format!("csrf={csrf}&current=asterism&new={NEW_ADMIN}&confirm={NEW_ADMIN}"),
    );
    assert_eq!(
        b.hashes.get(),
        1,
        "from the default: only the new password is hashed"
    );
    // From a stored password: check it, hash the new one.
    b.hashes.set(0);
    let csrf = csrf_of(&br.get(&mut ui, &mut b, "/password"));
    let r = br.post(
        &mut ui,
        &mut b,
        "/password",
        &format!(
            "csrf={csrf}&current={NEW_ADMIN}&new=another-admin-pass-9&confirm=another-admin-pass-9"
        ),
    );
    assert_eq!(r.status, 200);
    assert_eq!(b.hashes.get(), 2);
    // Refused for the policy: only the current password was checked.
    b.hashes.set(0);
    let csrf = csrf_of(&br.get(&mut ui, &mut b, "/password"));
    br.post(
        &mut ui,
        &mut b,
        "/password",
        &format!("csrf={csrf}&current=another-admin-pass-9&new=asterism&confirm=asterism"),
    );
    assert_eq!(b.hashes.get(), 1);
    // A login against a stored record: one hash.
    b.hashes.set(0);
    let mut other = Browser::new();
    other.login(&mut ui, &mut b, "another-admin-pass-9");
    assert_eq!(b.hashes.get(), 1);
}

/// A session with the admin password changed, and its CSRF token.
fn admin_session() -> (WebUi, Fake, Browser, String) {
    let (mut ui, mut b, mut br) = (ui(None), Fake::new(), Browser::new());
    br.login(&mut ui, &mut b, "asterism");
    let csrf = csrf_of(&br.get(&mut ui, &mut b, "/password"));
    let r = br.post(
        &mut ui,
        &mut b,
        "/password",
        &format!("csrf={csrf}&current=asterism&new={NEW_ADMIN}&confirm={NEW_ADMIN}"),
    );
    assert_eq!(r.status, 200);
    let csrf = csrf_of(&br.get(&mut ui, &mut b, "/"));
    (ui, b, br, csrf)
}

#[test]
fn links_need_a_login_a_token_and_a_changed_password() {
    let cmd = "action=monitor&node=654321";
    let (mut ui, mut b, mut br) = (ui(None), Fake::new(), Browser::new());
    // Not logged in.
    for path in ["/links", "/links.json"] {
        assert_eq!(br.post(&mut ui, &mut b, path, cmd).status, 403, "{path}");
    }
    // Logged in with the default password: locked, and no form is offered.
    br.login(&mut ui, &mut b, "asterism");
    let page = br.get(&mut ui, &mut b, "/");
    assert!(!text(&page).contains("action=\"/links\""));
    let csrf = csrf_of(&page);
    for path in ["/links", "/links.json"] {
        let r = br.post(&mut ui, &mut b, path, &format!("csrf={csrf}&{cmd}"));
        assert_eq!(r.status, 403, "{path}");
        assert!(text(&r).contains("change the admin password first"));
    }
    // Password changed, but no token, or a wrong one.
    let (mut ui, mut b2, mut br, _) = admin_session();
    for path in ["/links", "/links.json"] {
        for body in [
            cmd.to_string(),
            format!("csrf=00112233445566778899aabbccddeeff&{cmd}"),
        ] {
            assert_eq!(br.post(&mut ui, &mut b2, path, &body).status, 403, "{path}");
        }
    }
    assert!(b.links.is_empty() && b2.links.is_empty());
}

#[test]
fn an_admin_links_and_unlinks() {
    let (mut ui, mut b, mut br, csrf) = admin_session();
    assert!(text(&br.get(&mut ui, &mut b, "/")).contains("action=\"/links\""));
    for (body, digits) in [
        ("action=monitor&node=654321", "*2654321"),
        ("action=transceive&node=654321", "*3654321"),
        ("action=disconnect&node=654321", "*1654321"),
        ("action=disconnect-all", "*76"),
    ] {
        for path in ["/links", "/links.json"] {
            let r = br.post(&mut ui, &mut b, path, &format!("csrf={csrf}&{body}"));
            assert_eq!(r.status, 200, "{path} {body}");
            assert_eq!(b.links.pop().as_deref(), Some(digits));
            if path == "/links" {
                assert!(text(&r).contains("connecting &lt;654321&gt;"));
            } else {
                assert_eq!(r.content_type, "application/json");
                assert_eq!(
                    text(&r),
                    "{\"ok\":true,\"message\":\"connecting <654321>\"}\n"
                );
            }
        }
    }
    // Refused by the node, and refused before it is asked.
    let r = br.post(
        &mut ui,
        &mut b,
        "/links.json",
        &format!("csrf={csrf}&action=monitor&node=999999"),
    );
    assert_eq!(r.status, 409);
    assert_eq!(
        text(&r),
        "{\"ok\":false,\"message\":\"node 999999 not found\"}\n"
    );
    let r = br.post(
        &mut ui,
        &mut b,
        "/links.json",
        &format!("csrf={csrf}&node=654321"),
    );
    assert_eq!(r.status, 400);
    assert!(b.links.is_empty());
    // Not by GET.
    assert_eq!(br.get(&mut ui, &mut b, "/links.json").status, 404);
}

#[test]
fn status_json_is_open_and_has_no_secrets() {
    let (mut ui, mut b, mut br) = (ui(None), Fake::new(), Browser::new());
    let r = br.get(&mut ui, &mut b, "/status.json");
    assert_eq!((r.status, r.content_type), (200, "application/json"));
    let t = text(&r);
    for part in [
        "\"node\":\"123456\"",
        "\"registration\":\"registered\"",
        "\"default_password\":true",
        "\"links\":[{\"name\":\"654321\",\"kind\":\"node-out\",\"mode\":\"transceive\",\"receiving\":true,\"sending\":false}]",
        "\"connecting\":[]",
    ] {
        assert!(t.contains(part), "{part} in {t}");
    }
    // The LAN rule applies here too.
    br.source = "203.0.113.9".parse().unwrap();
    assert_eq!(br.get(&mut ui, &mut b, "/status.json").status, 403);
}
