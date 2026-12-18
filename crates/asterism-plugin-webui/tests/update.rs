//! The firmware page and the streaming upload route, with a fake update
//! service: CSRF before the first byte, the default-password gate, never
//! while logged out, size limits, aborts, progress and the confirmations.

use std::cell::RefCell;
use std::net::IpAddr;
use std::rc::Rc;

use asterism_plugin_webui::settings::{Settings, Value, Write};
use asterism_plugin_webui::status::StatusView;
use asterism_plugin_webui::update::{
    run_upload, Gate, Needs, Options, UpdateError, UpdatePhase, UpdateStatus, Updater, UploadGrant,
    UploadSink,
};
use asterism_plugin_webui::{
    is_upload, Backend, Method, Request, Response, StoreError, UiConfig, WebUi, LOGIN_COOKIE,
    SESSION_COOKIE,
};

const HOST: &str = "192.168.1.20";
const MAX: u64 = 64 * 1024;
const NEW_ADMIN: &str = "example-admin-pass-42";

#[derive(Default)]
struct Log {
    began: Vec<(Gate, Options)>,
    written: u64,
    aborted: u32,
    finished: u32,
    auto: bool,
    fetches: u32,
    restarts: u32,
    /// Fail the upload once this many bytes arrived.
    fail_at: Option<u64>,
    /// What finish says.
    finish_err: Option<UpdateError>,
    progress: Vec<u64>,
    hardening: asterism_plugin_webui::update::Hardening,
}

struct FakeUpdater(Rc<RefCell<Log>>);

struct FakeSink(Rc<RefCell<Log>>);

impl UploadSink for FakeSink {
    fn write(&mut self, chunk: &[u8]) -> Result<(), UpdateError> {
        let mut l = self.0.borrow_mut();
        l.written += chunk.len() as u64;
        let w = l.written;
        l.progress.push(w);
        if l.fail_at.is_some_and(|n| w >= n) {
            return Err(UpdateError::new("writing the update slot failed"));
        }
        Ok(())
    }
    fn finish(self: Box<Self>) -> Result<Option<String>, UpdateError> {
        let mut l = self.0.borrow_mut();
        l.finished += 1;
        match l.finish_err.clone() {
            Some(e) => Err(e),
            None => Ok(Some("0.2.0".into())),
        }
    }
    fn abort(self: Box<Self>) {
        self.0.borrow_mut().aborted += 1;
    }
}

fn refuse_gate(gate: Gate) -> Result<(), UpdateError> {
    asterism_plugin_ota::authorize_settings(gate).map_err(|r| UpdateError::new(r.to_string()))
}

impl Updater for FakeUpdater {
    fn status(&self) -> UpdateStatus {
        let l = self.0.borrow();
        UpdateStatus {
            running_version: "0.1.0".into(),
            slot: Some("ota_0".into()),
            board: "esp32s3-generic".into(),
            key_id: "0123456789abcdef".into(),
            development_key: false,
            hardening: l.hardening,
            unconfirmed: false,
            phase: if l.written > 0 && l.finished == 0 && l.aborted == 0 {
                UpdatePhase::Receiving {
                    received: l.written,
                    total: None,
                }
            } else {
                UpdatePhase::Idle
            },
            last_result: None,
            auto_update: l.auto,
            max_upload: MAX,
            can_fetch: true,
        }
    }
    fn check(
        &self,
        gate: Gate,
        _options: Options,
        _prefix: &[u8],
        _size: u64,
    ) -> Result<Option<String>, UpdateError> {
        refuse_gate(gate)?;
        Ok(Some("0.2.0".into()))
    }
    fn begin_upload(
        &self,
        gate: Gate,
        options: Options,
    ) -> Result<Box<dyn UploadSink>, UpdateError> {
        asterism_plugin_ota::authorize(asterism_plugin_ota::Source::Upload, gate, options)
            .map_err(|r| UpdateError::new(r.to_string()))?;
        self.0.borrow_mut().began.push((gate, options));
        Ok(Box::new(FakeSink(self.0.clone())))
    }
    fn fetch_latest(&self, gate: Gate, _options: Options) -> Result<(), UpdateError> {
        refuse_gate(gate)?;
        self.0.borrow_mut().fetches += 1;
        Ok(())
    }
    fn set_auto_update(&self, gate: Gate, on: bool) -> Result<(), UpdateError> {
        refuse_gate(gate)?;
        self.0.borrow_mut().auto = on;
        Ok(())
    }
    fn restart(&self, gate: Gate) -> Result<(), UpdateError> {
        refuse_gate(gate)?;
        self.0.borrow_mut().restarts += 1;
        Ok(())
    }
}

struct Fake {
    now: u64,
    n: u8,
    updater: FakeUpdater,
}

impl Backend for Fake {
    fn status(&mut self) -> StatusView {
        StatusView::default()
    }
    fn now_ms(&mut self) -> u64 {
        self.now
    }
    fn fill_random(&mut self, buf: &mut [u8]) {
        for b in buf {
            self.n = self.n.wrapping_add(41);
            *b = self.n;
        }
    }
    fn store(&mut self, _w: &[Write]) -> Result<(), StoreError> {
        Ok(())
    }
    fn restart(&mut self) {}
    fn updater(&mut self) -> Option<&dyn Updater> {
        Some(&self.updater)
    }
}

fn setup() -> (WebUi, Fake, Rc<RefCell<Log>>) {
    let log = Rc::new(RefCell::new(Log::default()));
    let mut s = Settings::new();
    s.set("node_number", Value::Text("123456".into()));
    let ui = WebUi::new(
        UiConfig {
            allow_loopback: false,
            can_restart: true,
            board: "test",
            version: "0.1.0",
            page_capacity: 0,
        },
        s,
        None,
    );
    let b = Fake {
        now: 1000,
        n: 0,
        updater: FakeUpdater(log.clone()),
    };
    (ui, b, log)
}

struct Browser {
    cookies: Vec<(String, String)>,
    source: IpAddr,
}

impl Browser {
    fn new() -> Self {
        Browser {
            cookies: vec![],
            source: "192.168.1.50".parse().unwrap(),
        }
    }
    fn cookie_header(&self) -> Option<String> {
        (!self.cookies.is_empty()).then(|| {
            self.cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; ")
        })
    }
    fn send(
        &mut self,
        ui: &mut WebUi,
        b: &mut Fake,
        m: Method,
        target: &str,
        body: &str,
    ) -> Response {
        let cookie = self.cookie_header();
        let r = ui.handle(
            &Request {
                method: m,
                target,
                source: self.source,
                host: Some(HOST),
                cookie: cookie.as_deref(),
                origin: None,
                body: body.as_bytes(),
            },
            b,
        );
        for c in r.set_cookies() {
            let (kv, attrs) = c.split_once(';').unwrap();
            let (k, v) = kv.split_once('=').unwrap();
            self.cookies.retain(|(n, _)| n != k);
            if !attrs.contains("Max-Age=0") {
                self.cookies.push((k.into(), v.into()));
            }
        }
        r
    }
    fn login(&mut self, ui: &mut WebUi, b: &mut Fake, pw: &str) {
        self.send(ui, b, Method::Get, "/login", "");
        let t = self
            .cookies
            .iter()
            .find(|(k, _)| k == LOGIN_COOKIE)
            .unwrap()
            .1
            .clone();
        let r = self.send(
            ui,
            b,
            Method::Post,
            "/login",
            &format!("csrf={t}&password={pw}"),
        );
        assert_eq!(r.status, 303);
    }
    fn csrf(&mut self, ui: &mut WebUi, b: &mut Fake) -> String {
        let r = self.send(ui, b, Method::Get, "/firmware", "");
        let t = String::from_utf8_lossy(r.body()).into_owned();
        let i = t.find("name=\"csrf\" value=\"").unwrap() + 19;
        t[i..i + 32].to_string()
    }
    fn change_password(&mut self, ui: &mut WebUi, b: &mut Fake) {
        let csrf = self.csrf(ui, b);
        let r = self.send(
            ui,
            b,
            Method::Post,
            "/password",
            &format!("csrf={csrf}&current=asterism&new={NEW_ADMIN}&confirm={NEW_ADMIN}"),
        );
        assert_eq!(r.status, 200);
    }
    /// The upload route as a platform drives it: authorize before reading,
    /// then stream `body` in 1 KiB reads.
    #[allow(clippy::too_many_arguments)]
    fn upload(
        &mut self,
        ui: &mut WebUi,
        b: &mut Fake,
        query: &str,
        csrf_header: Option<&str>,
        body: &[u8],
        declared: Option<u64>,
        stop_after: Option<usize>,
    ) -> (Response, bool) {
        let target = format!("/firmware/upload{query}");
        assert!(is_upload(Method::Post, &target));
        let cookie = self.cookie_header();
        let req = Request {
            method: Method::Post,
            target: &target,
            source: self.source,
            host: Some(HOST),
            cookie: cookie.as_deref(),
            origin: None,
            body: b"",
        };
        let grant: UploadGrant = match ui.authorize_upload(&req, csrf_header, declared, b) {
            Ok(g) => g,
            Err(r) => return (r, false),
        };
        let mut pos = 0usize;
        let limit = stop_after.unwrap_or(body.len());
        let mut read = |buf: &mut [u8]| -> Option<usize> {
            let n = buf.len().min(1024).min(limit - pos);
            buf[..n].copy_from_slice(&body[pos..pos + n]);
            pos += n;
            Some(n)
        };
        let mut buf = vec![0u8; 4096];
        let outcome = run_upload(&b.updater, &grant, &mut buf, &mut read);
        (ui.upload_response(&outcome), true)
    }
}

fn text(r: &Response) -> String {
    String::from_utf8_lossy(r.body()).into_owned()
}

#[test]
fn never_while_logged_out() {
    let (mut ui, mut b, log) = setup();
    let mut br = Browser::new();
    let (r, read) = br.upload(
        &mut ui,
        &mut b,
        "?csrf=00000000000000000000000000000000",
        None,
        &[1; 2000],
        Some(2000),
        None,
    );
    assert_eq!(r.status, 403);
    assert!(!read, "the body must not be read");
    assert!(log.borrow().began.is_empty());
    assert_eq!(
        br.send(&mut ui, &mut b, Method::Get, "/firmware", "")
            .status,
        303
    );
    assert_eq!(
        br.send(&mut ui, &mut b, Method::Post, "/firmware/fetch", "csrf=x")
            .status,
        403
    );
    assert_eq!(log.borrow().fetches, 0);
}

#[test]
fn the_default_password_gate_holds_server_side() {
    let (mut ui, mut b, log) = setup();
    let mut br = Browser::new();
    br.login(&mut ui, &mut b, "asterism");
    let csrf = br.csrf(&mut ui, &mut b);
    let page = text(&br.send(&mut ui, &mut b, Method::Get, "/firmware", ""));
    assert!(page.contains("need the admin password changed first"));
    assert!(
        !page.contains("data-upload"),
        "no upload control while locked"
    );
    let (r, read) = br.upload(
        &mut ui,
        &mut b,
        &format!("?csrf={csrf}"),
        None,
        &[1; 2000],
        Some(2000),
        None,
    );
    assert_eq!(r.status, 403);
    assert!(!read);
    assert!(text(&r).contains("admin password is the default"));
    for (path, body) in [
        ("/firmware/fetch", format!("csrf={csrf}")),
        ("/firmware/auto", format!("csrf={csrf}&auto_update=on")),
        ("/firmware/restart", format!("csrf={csrf}")),
    ] {
        let r = br.send(&mut ui, &mut b, Method::Post, path, &body);
        assert_eq!(r.status, 409, "{path}");
    }
    let l = log.borrow();
    assert!(l.began.is_empty() && l.fetches == 0 && !l.auto && l.restarts == 0);
}

#[test]
fn csrf_is_checked_before_the_first_byte() {
    let (mut ui, mut b, log) = setup();
    let mut br = Browser::new();
    br.login(&mut ui, &mut b, "asterism");
    br.change_password(&mut ui, &mut b);
    for (q, h) in [
        ("", None),
        ("?csrf=0123456789abcdef0123456789abcdef", None),
        ("", Some("0123456789abcdef0123456789abcdef")),
    ] {
        let (r, read) = br.upload(&mut ui, &mut b, q, h, &[1; 2000], Some(2000), None);
        assert_eq!(r.status, 403, "{q} {h:?}");
        assert!(!read);
    }
    assert!(log.borrow().began.is_empty());
}

#[test]
fn an_upload_streams_with_progress_and_installs() {
    let (mut ui, mut b, log) = setup();
    let mut br = Browser::new();
    br.login(&mut ui, &mut b, "asterism");
    br.change_password(&mut ui, &mut b);
    let csrf = br.csrf(&mut ui, &mut b);
    let page = text(&br.send(&mut ui, &mut b, Method::Get, "/firmware", ""));
    assert!(page.contains("data-upload=\"/firmware/upload\""));
    assert!(page.contains("ota_0"));
    let body = vec![7u8; 10_000];
    // Header token works as well as the query.
    let (r, read) = br.upload(&mut ui, &mut b, "", Some(&csrf), &body, Some(10_000), None);
    assert!(read);
    assert_eq!(r.status, 200, "{}", text(&r));
    assert!(text(&r).contains("\"ok\":true") && text(&r).contains("0.2.0"));
    let l = log.borrow();
    assert_eq!(l.written, 10_000);
    assert_eq!(l.finished, 1);
    // Small pieces, never the whole image at once.
    assert!(l.progress.len() >= 10);
    assert!(l.progress.windows(2).all(|w| w[1] - w[0] <= 1024));
    assert_eq!(l.began[0].1, Options::default());
}

#[test]
fn oversize_and_missing_length_are_refused_unread() {
    let (mut ui, mut b, log) = setup();
    let mut br = Browser::new();
    br.login(&mut ui, &mut b, "asterism");
    br.change_password(&mut ui, &mut b);
    let csrf = br.csrf(&mut ui, &mut b);
    let (r, read) = br.upload(
        &mut ui,
        &mut b,
        &format!("?csrf={csrf}"),
        None,
        &[0; 10],
        Some(MAX + 1),
        None,
    );
    assert_eq!(r.status, 413);
    assert!(!read);
    let (r, read) = br.upload(
        &mut ui,
        &mut b,
        &format!("?csrf={csrf}"),
        None,
        &[0; 10],
        None,
        None,
    );
    assert_eq!(r.status, 411);
    assert!(!read);
    assert!(log.borrow().began.is_empty());
}

#[test]
fn a_short_body_or_a_failure_aborts() {
    let (mut ui, mut b, log) = setup();
    let mut br = Browser::new();
    br.login(&mut ui, &mut b, "asterism");
    br.change_password(&mut ui, &mut b);
    let csrf = br.csrf(&mut ui, &mut b);
    let body = vec![1u8; 8000];
    // The browser goes away mid-upload.
    let (r, _) = br.upload(
        &mut ui,
        &mut b,
        &format!("?csrf={csrf}"),
        None,
        &body,
        Some(8000),
        Some(3000),
    );
    assert_eq!(r.status, 400);
    assert_eq!(log.borrow().aborted, 1);
    assert_eq!(log.borrow().finished, 0);
    // The slot fails mid-upload.
    log.borrow_mut().fail_at = Some(5000);
    let (r, _) = br.upload(
        &mut ui,
        &mut b,
        &format!("?csrf={csrf}"),
        None,
        &body,
        Some(8000),
        None,
    );
    assert_eq!(r.status, 409);
    assert!(text(&r).contains("slot failed"));
    assert_eq!(log.borrow().aborted, 2);
}

#[test]
fn confirmations_are_passed_and_offered() {
    let (mut ui, mut b, log) = setup();
    let mut br = Browser::new();
    br.login(&mut ui, &mut b, "asterism");
    br.change_password(&mut ui, &mut b);
    let csrf = br.csrf(&mut ui, &mut b);
    log.borrow_mut().finish_err = Some(UpdateError {
        message: "image 0.0.9 is older than the running 0.1.0".into(),
        needs: Some(Needs::Older),
    });
    let (r, _) = br.upload(
        &mut ui,
        &mut b,
        &format!("?csrf={csrf}"),
        None,
        &[1; 2000],
        Some(2000),
        None,
    );
    assert!(text(&r).contains("\"needs\":\"older\""));
    log.borrow_mut().finish_err = None;
    br.upload(
        &mut ui,
        &mut b,
        &format!("?csrf={csrf}&older=1"),
        None,
        &[1; 2000],
        Some(2000),
        None,
    );
    assert!(log.borrow().began.last().unwrap().1.allow_older);
    // The override needs its own confirmation.
    let (r, read) = br.upload(
        &mut ui,
        &mut b,
        &format!("?csrf={csrf}&unsigned=1"),
        None,
        &[1; 2000],
        Some(2000),
        None,
    );
    assert_eq!(r.status, 400);
    assert!(!read);
    br.upload(
        &mut ui,
        &mut b,
        &format!("?csrf={csrf}&unsigned=1&confirm_unsigned=1"),
        None,
        &[1; 2000],
        Some(2000),
        None,
    );
    assert!(log.borrow().began.last().unwrap().1.allow_unsigned);
}

#[test]
fn fetch_auto_update_and_restart_after_the_password_change() {
    let (mut ui, mut b, log) = setup();
    let mut br = Browser::new();
    br.login(&mut ui, &mut b, "asterism");
    br.change_password(&mut ui, &mut b);
    let csrf = br.csrf(&mut ui, &mut b);
    let page = text(&br.send(&mut ui, &mut b, Method::Get, "/firmware", ""));
    assert!(page.contains("github.com"), "say what auto-update contacts");
    assert!(page.contains("Off"));
    let r = br.send(
        &mut ui,
        &mut b,
        Method::Post,
        "/firmware/auto",
        &format!("csrf={csrf}&auto_update=on"),
    );
    assert_eq!(r.status, 200);
    assert!(log.borrow().auto);
    let r = br.send(
        &mut ui,
        &mut b,
        Method::Post,
        "/firmware/fetch",
        &format!("csrf={csrf}"),
    );
    assert_eq!(r.status, 200);
    assert_eq!(log.borrow().fetches, 1);
    let r = br.send(
        &mut ui,
        &mut b,
        Method::Post,
        "/firmware/restart",
        &format!("csrf={csrf}"),
    );
    assert_eq!(r.status, 200);
    assert_eq!(log.borrow().restarts, 1);
    // A wrong token changes nothing.
    let r = br.send(
        &mut ui,
        &mut b,
        Method::Post,
        "/firmware/auto",
        "csrf=0123456789abcdef0123456789abcdef",
    );
    assert_eq!(r.status, 403);
    assert!(log.borrow().auto);
    let live = br.send(&mut ui, &mut b, Method::Get, "/firmware/live", "");
    assert_eq!(live.status, 200);
    assert!(!text(&live).contains("<html"));
}

#[test]
fn the_buffered_route_never_installs() {
    let (mut ui, mut b, log) = setup();
    let mut br = Browser::new();
    br.login(&mut ui, &mut b, "asterism");
    br.change_password(&mut ui, &mut b);
    let csrf = br.csrf(&mut ui, &mut b);
    let r = br.send(
        &mut ui,
        &mut b,
        Method::Post,
        "/firmware/upload",
        &format!("csrf={csrf}"),
    );
    assert_eq!(r.status, 400);
    assert!(log.borrow().began.is_empty());
    let _ = SESSION_COOKIE;
}

#[test]
fn the_settings_page_sets_automatic_updates_through_the_gate() {
    let (mut ui, mut b, log) = setup();
    let mut br = Browser::new();
    br.login(&mut ui, &mut b, "asterism");
    let csrf = br.csrf(&mut ui, &mut b);
    let page = text(&br.send(&mut ui, &mut b, Method::Get, "/settings", ""));
    assert!(
        page.contains("can be turned on once"),
        "locked while the password is the default"
    );
    let rest = "&wifi_ssid=example-network&node_number=123456&allow_same_nat=on&webui=on&announce=on&ota_auto_update=on";
    let r = br.send(
        &mut ui,
        &mut b,
        Method::Post,
        "/settings",
        &format!("csrf={csrf}{rest}"),
    );
    assert_eq!(r.status, 409);
    assert!(!log.borrow().auto);
    br.change_password(&mut ui, &mut b);
    let csrf = br.csrf(&mut ui, &mut b);
    let r = br.send(
        &mut ui,
        &mut b,
        Method::Post,
        "/settings",
        &format!("csrf={csrf}{rest}"),
    );
    assert_eq!(r.status, 200, "{}", text(&r));
    assert!(log.borrow().auto);
    let export = text(&br.send(&mut ui, &mut b, Method::Get, "/config.json", ""));
    assert!(export.contains("\"ota_auto_update\": true"));
}

#[test]
fn a_second_upload_while_one_streams_is_refused_unread() {
    let (mut ui, mut b, log) = setup();
    let mut br = Browser::new();
    br.login(&mut ui, &mut b, "asterism");
    br.change_password(&mut ui, &mut b);
    let csrf = br.csrf(&mut ui, &mut b);
    // An upload is part way through (the updater reports it receiving).
    log.borrow_mut().written = 3000;
    let before = log.borrow().began.len();
    let (r, streamed) = br.upload(
        &mut ui,
        &mut b,
        &format!("?csrf={csrf}"),
        None,
        &[1u8; 8000],
        Some(8000),
        None,
    );
    assert!(!streamed, "refused before the body is read");
    assert_eq!(r.status, 409);
    assert!(text(&r).contains("already being uploaded"), "{}", text(&r));
    assert_eq!(
        log.borrow().began.len(),
        before,
        "the updater was not asked"
    );
}

#[test]
fn the_firmware_page_says_what_hardening_is_on() {
    use asterism_plugin_webui::update::Hardening;
    let (mut ui, mut b, log) = setup();
    let mut br = Browser::new();
    br.login(&mut ui, &mut b, "asterism");
    br.change_password(&mut ui, &mut b);
    for (h, says, not) in [
        (
            Hardening::Off,
            "No flash encryption, no Secure Boot",
            "Secure Boot off",
        ),
        (
            Hardening::FlashEncryption,
            "Secure Boot off",
            "No flash encryption",
        ),
        (
            Hardening::SecureBoot,
            "Flash encryption and Secure Boot.",
            "Secure Boot off",
        ),
    ] {
        log.borrow_mut().hardening = h;
        let page = text(&br.send(&mut ui, &mut b, Method::Get, "/firmware", ""));
        assert!(page.contains("Hardening"), "{h:?}");
        assert!(page.contains(says), "{h:?}: {says}");
        assert!(!page.contains(not), "{h:?}: not {not}");
    }
}
