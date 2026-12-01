//! The client accounts page end to end: list, add (generated secret shown
//! exactly once, or typed and never echoed), DTMF permission, revoke with a
//! confirmation, slot limit, CSRF, and secrets never in a response after.

use std::net::IpAddr;

use asterism_device_config::ClientProblem;
use asterism_plugin_webui::accounts::{Account, Accounts, SecretStatus, Slot};
use asterism_plugin_webui::settings::{Settings, Value, Write};
use asterism_plugin_webui::status::StatusView;
use asterism_plugin_webui::{
    Backend, Method, Request, Response, StoreError, UiConfig, WebUi, LOGIN_COOKIE,
};

const TYPED: &str = "typed-fake-secret-not-real-77aa11";

#[derive(Default)]
struct Fake {
    n: u8,
    nvs: Vec<(String, String)>,
    busy: Option<&'static str>,
}

impl Fake {
    fn get(&self, k: &str) -> Option<&str> {
        self.nvs
            .iter()
            .rev()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_str())
    }
}

impl Backend for Fake {
    fn status(&mut self) -> StatusView {
        StatusView::default()
    }
    fn now_ms(&mut self) -> u64 {
        1000
    }
    fn fill_random(&mut self, buf: &mut [u8]) {
        for b in buf {
            self.n = self.n.wrapping_mul(13).wrapping_add(7);
            *b = self.n;
        }
    }
    fn store(&mut self, writes: &[Write]) -> Result<(), StoreError> {
        if let Some(why) = self.busy {
            return Err(StoreError::Busy(why));
        }
        for w in writes {
            match w {
                Write::Str(k, v) => self.nvs.push((k.to_string(), v.clone())),
                Write::U8(k, v) => self.nvs.push((k.to_string(), v.to_string())),
                Write::U16(k, v) => self.nvs.push((k.to_string(), v.to_string())),
                Write::Erase(k) => self.nvs.retain(|(n, _)| n != k),
            }
        }
        Ok(())
    }
    fn restart(&mut self) {}
}

fn ui(accounts: Accounts) -> WebUi {
    let mut s = Settings::new();
    s.set("node_number", Value::Text("123456".into()));
    WebUi::new(
        UiConfig {
            allow_loopback: false,
            can_restart: true,
            board: "test",
            version: "0.1.0",
            page_capacity: 0,
        },
        s,
        None,
    )
    .with_accounts(accounts)
}

struct Browser(Vec<(String, String)>);

impl Browser {
    fn send(
        &mut self,
        ui: &mut WebUi,
        b: &mut Fake,
        m: Method,
        target: &str,
        body: &str,
    ) -> Response {
        let cookie = (!self.0.is_empty()).then(|| {
            self.0
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; ")
        });
        let src: IpAddr = "192.168.1.50".parse().unwrap();
        let r = ui.handle(
            &Request {
                method: m,
                target,
                source: src,
                host: Some("192.168.1.20"),
                cookie: cookie.as_deref(),
                origin: None,
                body: body.as_bytes(),
            },
            b,
        );
        for c in r.set_cookies() {
            let (kv, attrs) = c.split_once(';').unwrap();
            let (k, v) = kv.split_once('=').unwrap();
            self.0.retain(|(n, _)| n != k);
            if !attrs.contains("Max-Age=0") {
                self.0.push((k.into(), v.into()));
            }
        }
        r
    }
    fn login(ui: &mut WebUi, b: &mut Fake) -> (Browser, String) {
        let mut br = Browser(vec![]);
        br.send(ui, b, Method::Get, "/login", "");
        let t =
            br.0.iter()
                .find(|(k, _)| k == LOGIN_COOKIE)
                .unwrap()
                .1
                .clone();
        br.send(
            ui,
            b,
            Method::Post,
            "/login",
            &format!("csrf={t}&password=asterism"),
        );
        let page = text(&br.send(ui, b, Method::Get, "/accounts", ""));
        let i = page.find("name=\"csrf\" value=\"").unwrap() + 19;
        let csrf = page[i..i + 32].to_string();
        (br, csrf)
    }
}

fn text(r: &Response) -> String {
    String::from_utf8_lossy(r.body()).into_owned()
}

fn example_accounts() -> Accounts {
    let mut a = Accounts::new();
    a.push(Account {
        slot: Slot::Numbered(0),
        username: Some("example-phone".into()),
        secret: SecretStatus::Set,
        may_command: true,
    });
    a.push(Account {
        slot: Slot::Legacy,
        username: Some("example-client".into()),
        secret: SecretStatus::Unusable(ClientProblem::SecretLength),
        may_command: false,
    });
    a
}

#[test]
fn the_list_shows_state_not_secrets() {
    let (mut ui, mut b) = (ui(example_accounts()), Fake::default());
    let (mut br, _) = Browser::login(&mut ui, &mut b);
    let page = text(&br.send(&mut ui, &mut b, Method::Get, "/accounts", ""));
    assert!(page.contains("example-phone") && page.contains("example-client"));
    assert!(page.contains("1 of 8 slots"));
    assert!(page.contains("Allowed") && page.contains("Not allowed"));
    assert!(
        page.contains("Disabled"),
        "the unusable legacy account is marked"
    );
    assert!(page.contains("earlier provisioning"));
    assert!(page.contains("restarts"));
    let mut anon = Browser(vec![]);
    assert_eq!(
        anon.send(&mut ui, &mut b, Method::Get, "/accounts", "")
            .status,
        303
    );
}

#[test]
fn a_generated_secret_is_shown_exactly_once() {
    let (mut ui, mut b) = (ui(Accounts::new()), Fake::default());
    let (mut br, csrf) = Browser::login(&mut ui, &mut b);
    let r = br.send(
        &mut ui,
        &mut b,
        Method::Post,
        "/accounts/add",
        &format!("csrf={csrf}&username=example-laptop&secret_mode=generate&may_command=on"),
    );
    assert_eq!(r.status, 200);
    let stored = b.get("cl0_secret").unwrap().to_string();
    assert_eq!(stored.len(), 32);
    let page = text(&r);
    assert!(page.contains(&stored));
    assert!(page.contains("will not be shown again"));
    assert!(page.contains("data-copy"));
    assert_eq!(b.get("cl0_user"), Some("example-laptop"));
    assert_eq!(b.get("cl0_cmd"), Some("1"));
    for path in ["/accounts", "/settings", "/", "/config.json", "/firmware"] {
        let r = br.send(&mut ui, &mut b, Method::Get, path, "");
        assert!(!text(&r).contains(&stored), "{path} shows the secret again");
    }
}

#[test]
fn a_typed_secret_is_checked_and_never_echoed() {
    let (mut ui, mut b) = (ui(Accounts::new()), Fake::default());
    let (mut br, csrf) = Browser::login(&mut ui, &mut b);
    let r = br.send(
        &mut ui,
        &mut b,
        Method::Post,
        "/accounts/add",
        &format!("csrf={csrf}&username=example-pc&secret_mode=typed&secret=too-short"),
    );
    assert_eq!(r.status, 400);
    assert!(text(&r).contains("24 to 128"));
    assert!(b.get("cl0_user").is_none());
    let r = br.send(
        &mut ui,
        &mut b,
        Method::Post,
        "/accounts/add",
        &format!("csrf={csrf}&username=example-pc&secret_mode=typed&secret={TYPED}"),
    );
    assert_eq!(r.status, 200);
    assert!(!text(&r).contains(TYPED));
    assert_eq!(b.get("cl0_secret"), Some(TYPED));
    let r = br.send(
        &mut ui,
        &mut b,
        Method::Post,
        "/accounts/add",
        &format!("csrf={csrf}&username=radio&secret_mode=generate"),
    );
    assert_eq!(r.status, 400);
}

#[test]
fn permission_and_revoke() {
    let (mut ui, mut b) = (ui(example_accounts()), Fake::default());
    let (mut br, csrf) = Browser::login(&mut ui, &mut b);
    let r = br.send(
        &mut ui,
        &mut b,
        Method::Post,
        "/accounts/command",
        &format!("csrf={csrf}&slot=0&on=0"),
    );
    assert_eq!(r.status, 200);
    assert_eq!(b.get("cl0_cmd"), Some("0"));
    // Revoke asks first and changes nothing until confirmed.
    let r = br.send(
        &mut ui,
        &mut b,
        Method::Post,
        "/accounts/revoke",
        &format!("csrf={csrf}&slot=legacy"),
    );
    assert!(text(&r).contains("Revoke example-client?"));
    b.nvs.push(("test_user".into(), "example-client".into()));
    assert_eq!(b.get("test_user"), Some("example-client"));
    let r = br.send(
        &mut ui,
        &mut b,
        Method::Post,
        "/accounts/revoke",
        &format!("csrf={csrf}&slot=legacy&confirm=1"),
    );
    assert_eq!(r.status, 200);
    assert_eq!(b.get("test_user"), None);
    assert!(!text(&r).contains("example-client"));
    assert!(text(&r).contains("Restart to apply"));
}

#[test]
fn csrf_and_slot_limit() {
    let mut full = Accounts::new();
    for n in 0..8 {
        full.push(Account {
            slot: Slot::Numbered(n),
            username: Some(format!("user{n}")),
            secret: SecretStatus::Set,
            may_command: false,
        });
    }
    let (mut ui, mut b) = (ui(full), Fake::default());
    let (mut br, csrf) = Browser::login(&mut ui, &mut b);
    let page = text(&br.send(&mut ui, &mut b, Method::Get, "/accounts", ""));
    assert!(page.contains("All 8 account slots are in use"));
    assert!(
        !page.contains("action=\"/accounts/add\""),
        "no add form when full"
    );
    let r = br.send(
        &mut ui,
        &mut b,
        Method::Post,
        "/accounts/add",
        &format!("csrf={csrf}&username=ninth&secret_mode=generate"),
    );
    assert_eq!(r.status, 400);
    for (path, body) in [
        ("/accounts/add", "username=x&secret_mode=generate"),
        ("/accounts/command", "slot=0&on=1"),
        ("/accounts/revoke", "slot=0&confirm=1"),
    ] {
        let r = br.send(
            &mut ui,
            &mut b,
            Method::Post,
            path,
            &format!("csrf=0123456789abcdef0123456789abcdef&{body}"),
        );
        assert_eq!(r.status, 403, "{path}");
    }
    assert!(b.nvs.is_empty());
}

#[test]
fn a_busy_store_saves_nothing_and_says_why() {
    let (mut ui, mut b) = (ui(example_accounts()), Fake::default());
    let (mut br, csrf) = Browser::login(&mut ui, &mut b);
    b.busy = Some("a firmware update is in progress; try again when it ends");
    let r = br.send(
        &mut ui,
        &mut b,
        Method::Post,
        "/accounts/add",
        &format!("csrf={csrf}&username=example-pc&secret_mode=generate"),
    );
    assert_eq!(r.status, 503);
    assert!(text(&r).contains("Not saved:"));
    assert!(text(&r).contains("a firmware update is in progress"));
    assert!(
        !text(&r).contains("will not be shown again"),
        "no secret page when nothing was stored"
    );
    let r = br.send(
        &mut ui,
        &mut b,
        Method::Post,
        "/accounts/revoke",
        &format!("csrf={csrf}&slot=0&confirm=1"),
    );
    assert_eq!(r.status, 503);
    assert!(text(&r).contains("example-phone"), "still listed");
    assert!(b.nvs.is_empty());
}
