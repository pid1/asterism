//! # asterism-plugin-webui
//!
//! The node's web UI on the local network, without the HTTP server: the
//! platform parses a request into a [`Request`], calls [`WebUi::handle`],
//! and writes the [`Response`] back. Everything else is here, so it is
//! tested on a laptop and identical on every platform:
//!
//! - **LAN only** ([`lan`]): requests from anything but a private or
//!   link-local address are refused before anything else is looked at, and
//!   the `Host` header must name the device the way only a local network
//!   can (DNS rebinding). Plain HTTP; HTTPS is a future option for boards
//!   with the resources for it.
//! - **Open status page** (`/`): registration, the address AllStarLink saw,
//!   links and their modes, counters. No secrets. It polls quietly
//!   (`/status/live`); there is no refresh button.
//! - **Admin pages** behind the admin password ([`password`], hashed with
//!   PBKDF2-HMAC-SHA256 and a random salt): settings ([`settings`]), the
//!   password itself, firmware (a placeholder that shows the
//!   default-password gate), config export and import (JSON, no secrets),
//!   restart.
//! - **Sessions** ([`session`]): a random token in an `HttpOnly`,
//!   `SameSite=Strict` cookie, a CSRF token in every form (login included,
//!   double-submit), constant-time comparisons, four sessions at most,
//!   wrong passwords limited per source and overall.
//! - **Secrets are write-only**: the UI never holds a stored secret's value
//!   and no response contains one; forms show "set" or "not set".
//! - **The default password** (`asterism`) works, and every page carries a
//!   warning until it is changed. While it is the default, firmware update
//!   and any unsigned-image override are unavailable ([`WebUi::gate`], shared with the update service).
//!
//! Client accounts (issue #27) are not part of this crate yet: look for
//! "EXTENSION POINT" in [`html`] and here.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

pub mod accounts;
pub mod assets;
pub mod form;
pub mod html;
pub mod lan;
pub mod links;
pub mod password;
pub mod session;
pub mod settings;
pub mod status;
pub mod update;

use alloc::string::String;
use alloc::vec::Vec;
use core::net::IpAddr;

use crate::accounts::{AccountError, Accounts, NewSecret, Slot};
use crate::form::{cookie, split_target, Form};
use crate::html::{AccountsNotice, Chrome, Nav, PasswordNotice, SettingsNotice};
use crate::password::{ct_eq, PasswordRecord, SALT_LEN};
use crate::session::{csrf_ok, token_hex, LoginLimiter, SessionRef, Sessions, Token, TOKEN_BYTES};
use crate::settings::{Settings, Write, ADMIN_NVS_KEY};
use crate::status::StatusView;
use crate::update::{Gate, Options, UpdateError, Updater, UploadGrant, UploadOutcome};

pub use crate::settings::Write as StoreWrite;

/// Largest request body read (forms and imports are far smaller).
pub const MAX_BODY: usize = 8 * 1024;
/// Session cookie.
pub const SESSION_COOKIE: &str = "session";
/// Login form's CSRF cookie (sent to `/login` only).
pub const LOGIN_COOKIE: &str = "login_csrf";

/// Content-Security-Policy of every response: nothing from anywhere but
/// this device, no inline script or style, no framing.
pub const CSP: &str =
    "default-src 'none'; style-src 'self'; script-src 'self'; connect-src 'self'; \
img-src 'self' data:; form-action 'self'; frame-ancestors 'none'; base-uri 'none'";

/// HTTP method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// GET.
    Get,
    /// POST.
    Post,
    /// Anything else (refused).
    Other,
}

/// A request, as the platform's HTTP server parsed it.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    /// Method.
    pub method: Method,
    /// Path and query.
    pub target: &'a str,
    /// The TCP peer's address.
    pub source: IpAddr,
    /// `Host` header.
    pub host: Option<&'a str>,
    /// `Cookie` header.
    pub cookie: Option<&'a str>,
    /// `Origin` header.
    pub origin: Option<&'a str>,
    /// Body (at most [`MAX_BODY`] bytes; the platform answers 413 for
    /// more).
    pub body: &'a [u8],
}

/// A response body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// Bytes in flash (gzipped assets).
    Static(&'static [u8]),
    /// Generated text.
    Text(String),
}

/// A response for the platform to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    /// Status code.
    pub status: u16,
    /// `Content-Type`.
    pub content_type: &'static str,
    /// Other headers, security headers included.
    pub headers: Vec<(&'static str, String)>,
    /// Body.
    pub body: Body,
}

impl Response {
    /// The body's bytes.
    pub fn body(&self) -> &[u8] {
        match &self.body {
            Body::Static(b) => b,
            Body::Text(t) => t.as_bytes(),
        }
    }

    /// The first header called `name` (ASCII case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Every `Set-Cookie` value.
    pub fn set_cookies(&self) -> impl Iterator<Item = &str> {
        self.headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("Set-Cookie"))
            .map(|(_, v)| v.as_str())
    }

    /// The reason phrase for the status line.
    pub fn reason(&self) -> &'static str {
        reason(self.status)
    }
}

/// Reason phrase for a status code this crate uses.
pub fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        303 => "See Other",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Content Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        _ => "",
    }
}

/// Why storing settings failed (nothing about values).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreError {
    /// Writing to flash failed.
    Failed,
    /// Not tried: other maintenance is running (on a board, a firmware
    /// update or a Bluetooth onboarding window holds the maintenance
    /// lock). The text says which, for the page: "a firmware update is in
    /// progress; try again when it ends".
    Busy(&'static str),
}

/// What the platform provides.
pub trait Backend {
    /// The status page's facts, as the running node sees them.
    fn status(&mut self) -> StatusView;
    /// Milliseconds on a monotonic clock.
    fn now_ms(&mut self) -> u64;
    /// Fills `buf` from a cryptographically secure RNG.
    fn fill_random(&mut self, buf: &mut [u8]);
    /// Stores `writes` in order the way provisioning stores settings (on the
    /// board: NVS namespace `asterism`). All or nothing is not required, but
    /// an error must be reported.
    fn store(&mut self, writes: &[Write]) -> Result<(), StoreError>;
    /// Schedules a restart shortly after the response is sent. Only called
    /// when [`UiConfig::can_restart`] is set.
    fn restart(&mut self);
    /// Runs a link command on the node and waits (a few seconds at most) for
    /// what it says. `Ok` means the node accepted it: a new link is then
    /// being set up, and the status shows when it is up. Only called for an
    /// admin session, with the admin password changed from the default.
    fn link_command(
        &mut self,
        _command: asterism_core::node::DtmfCommand,
    ) -> Result<String, links::LinkError> {
        Err(links::LinkError::Unsupported)
    }
    /// How this platform computes PBKDF2 (the board: the SHA accelerator,
    /// in short slices that let other tasks run).
    fn kdf(&self) -> &dyn password::Kdf {
        &password::SoftKdf
    }

    /// The firmware update service, if this platform has one.
    fn updater(&mut self) -> Option<&dyn Updater> {
        None
    }
}

/// Fixed facts about the platform.
#[derive(Debug, Clone)]
pub struct UiConfig {
    /// Also serve loopback sources (`asterism-host` on a laptop). Never on
    /// a board.
    pub allow_loopback: bool,
    /// The platform can restart itself ([`Backend::restart`]).
    pub can_restart: bool,
    /// Board name for the footer.
    pub board: &'static str,
    /// Firmware version.
    pub version: &'static str,
    /// Initial capacity of each generated page. On the ESP32-S3, an
    /// allocation larger than `CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL`
    /// (16 KiB) comes from PSRAM rather than internal RAM, so the firmware
    /// sets just over that. Every page fits (`tests/budget.rs`), so a page
    /// is one allocation that never grows.
    pub page_capacity: usize,
}

/// The stored admin password.
#[derive(Debug, Clone)]
enum Admin {
    /// Nothing stored: the default password.
    Default,
    /// A stored record.
    Set(PasswordRecord),
    /// Something unreadable is stored: no login until `provision` resets it.
    Unreadable,
}

/// Counters for the platform's status line (no addresses, no values).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UiStats {
    /// Requests refused for their source address.
    pub refused_source: u32,
    /// Requests refused for their `Host` header.
    pub refused_host: u32,
    /// Successful logins.
    pub logins: u32,
    /// Wrong passwords.
    pub wrong_passwords: u32,
    /// Login attempts refused by the rate limit.
    pub logins_paused: u32,
    /// POSTs refused for a missing or wrong CSRF token or Origin.
    pub csrf_refused: u32,
}

/// The web UI's state: settings as stored (secrets as set or not set), the
/// admin password record, sessions and the login limit.
pub struct WebUi {
    cfg: UiConfig,
    settings: Settings,
    accounts: Accounts,
    admin: Admin,
    sessions: Sessions,
    limiter: LoginLimiter,
    restart_needed: bool,
    stats: UiStats,
}

impl WebUi {
    /// Starts with the stored settings and the stored admin record
    /// (`None`: not stored, so the default password applies).
    pub fn new(cfg: UiConfig, settings: Settings, admin_record: Option<&str>) -> Self {
        let admin = match admin_record {
            None | Some("") => Admin::Default,
            Some(r) => match PasswordRecord::decode(r) {
                Some(rec) => Admin::Set(rec),
                None => Admin::Unreadable,
            },
        };
        WebUi {
            cfg,
            settings,
            accounts: Accounts::new(),
            admin,
            sessions: Sessions::new(),
            limiter: LoginLimiter::new(),
            restart_needed: false,
            stats: UiStats::default(),
        }
    }

    /// True while the admin password is the default.
    pub fn is_default_password(&self) -> bool {
        matches!(self.admin, Admin::Default)
    }

    /// The one gate for firmware update, the unsigned-image override and
    /// the auto-update setting, as the update service expects it
    /// ([`asterism_plugin_ota::authorize`]): `logged_in` is whether the
    /// request has an admin session; an unreadable stored password counts
    /// as the default (the gate stays closed).
    pub fn gate(&self, logged_in: bool) -> Gate {
        Gate {
            admin_logged_in: logged_in,
            admin_password_is_default: !matches!(self.admin, Admin::Set(_)),
        }
    }

    /// True when firmware updates are unlocked for a logged-in admin (the
    /// admin password has been changed).
    pub fn updates_unlocked(&self) -> bool {
        asterism_plugin_ota::authorize_settings(self.gate(true)).is_ok()
    }

    /// Starts with the stored client accounts (secrets as set or not set).
    pub fn with_accounts(mut self, accounts: Accounts) -> Self {
        self.accounts = accounts;
        self
    }

    /// The client accounts as stored.
    pub fn accounts(&self) -> &Accounts {
        &self.accounts
    }

    /// The settings as stored.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Counters.
    pub fn stats(&self) -> UiStats {
        self.stats
    }

    /// Sessions held (for tests and the status line).
    pub fn sessions(&self) -> usize {
        self.sessions.len()
    }

    /// Answers one request.
    pub fn handle(&mut self, req: &Request<'_>, backend: &mut dyn Backend) -> Response {
        if req.method == Method::Post && split_target(req.target).0 == "/firmware/check" {
            return self.check_upload(req, backend);
        }
        if !lan::source_allowed(req.source, self.cfg.allow_loopback) {
            self.stats.refused_source = self.stats.refused_source.saturating_add(1);
            return plain(
                403,
                "Forbidden: this node's web UI answers only on its local network.\n",
            );
        }
        if !lan::host_allowed(req.host) {
            self.stats.refused_host = self.stats.refused_host.saturating_add(1);
            return plain(
                400,
                "Bad request: open the web UI by the node's IP address or its local name.\n",
            );
        }
        if req.body.len() > MAX_BODY {
            return plain(413, "Content too large.\n");
        }
        let (path, _query) = split_target(req.target);
        let now = backend.now_ms();
        let session = cookie(req.cookie, SESSION_COOKIE).and_then(|c| self.sessions.find(c, now));
        if req.method == Method::Post && !lan::origin_allowed(req.origin, req.host) {
            self.stats.csrf_refused = self.stats.csrf_refused.saturating_add(1);
            return self.message(
                403,
                session.as_ref(),
                "Not allowed",
                "This form was sent from another site, so it was ignored.",
                None,
            );
        }
        let mut resp = match (req.method, path) {
            (Method::Get, "/app.css") => asset(assets::APP_CSS_GZ, "text/css; charset=utf-8"),
            (Method::Get, "/app.js") => asset(assets::APP_JS_GZ, "text/javascript; charset=utf-8"),
            (Method::Get, "/") => {
                let view = backend.status();
                let mut out = self.buffer();
                let csrf = session.as_ref().map(|s| token_hex(&s.csrf));
                let mut c = self.chrome("Status", Nav::Status);
                c.csrf = csrf.as_deref();
                html::status_page(&mut out, &c, &view, None);
                html_response(200, out)
            }
            (Method::Get, "/status.json") => {
                let view = backend.status();
                json_response(
                    200,
                    view.to_json(
                        self.cfg.board,
                        self.cfg.version,
                        self.is_default_password(),
                        self.restart_needed,
                    ),
                )
            }
            (Method::Get, "/status/live") => {
                let view = backend.status();
                let mut out = self.buffer();
                html::status_fragment(&mut out, &view);
                html_response(200, out)
            }
            (Method::Get, "/login") => match session {
                Some(_) => redirect("/settings"),
                None => self.login_form(200, None, backend),
            },
            (Method::Post, "/login") => self.login(req, backend, now),
            (
                _,
                "/settings" | "/password" | "/firmware" | "/firmware/live" | "/firmware/fetch"
                | "/firmware/auto" | "/firmware/restart" | "/firmware/upload" | "/config.json"
                | "/config/import" | "/restart" | "/logout" | "/accounts" | "/accounts/add"
                | "/accounts/command" | "/accounts/revoke" | "/links",
            ) => self.route_admin(req, path, session, backend, now),
            (Method::Post, "/links.json") => self.links_json(req, session, backend),
            (Method::Get, _) => self.message(
                404,
                session.as_ref(),
                "Not found",
                "There is no page here.",
                Some(("/", "Go to the status page")),
            ),
            (Method::Post, _) => plain(404, "Not found.\n"),
            (Method::Other, _) => {
                let mut r = plain(405, "Method not allowed.\n");
                r.headers.push(("Allow", String::from("GET, POST")));
                r
            }
        };
        secure(&mut resp);
        resp
    }

    fn buffer(&self) -> String {
        String::with_capacity(self.cfg.page_capacity)
    }

    /// The page frame; the caller sets `csrf` when a session is open.
    fn chrome<'a>(&'a self, title: &'a str, nav: Nav) -> Chrome<'a> {
        Chrome {
            title,
            node: self.settings.text("node_number"),
            nav,
            csrf: None,
            default_password: self.is_default_password(),
            version: self.cfg.version,
            board: self.cfg.board,
        }
    }

    fn message(
        &self,
        status: u16,
        session: Option<&SessionRef>,
        heading: &str,
        text: &str,
        link: Option<(&str, &str)>,
    ) -> Response {
        let mut out = self.buffer();
        let csrf = session.map(|s| token_hex(&s.csrf));
        let mut c = self.chrome(heading, Nav::None);
        c.csrf = csrf.as_deref();
        html::message_page(&mut out, &c, heading, text, link);
        html_response(status, out)
    }

    fn random_token(backend: &mut dyn Backend) -> Token {
        let mut t = [0u8; TOKEN_BYTES];
        backend.fill_random(&mut t);
        t
    }

    fn login_form(&self, status: u16, error: Option<&str>, backend: &mut dyn Backend) -> Response {
        let token = token_hex(&Self::random_token(backend));
        let mut out = self.buffer();
        html::login_page(&mut out, &self.chrome("Log in", Nav::Login), &token, error);
        let mut r = html_response(status, out);
        r.headers
            .push(("Set-Cookie", cookie_value(LOGIN_COOKIE, &token, "/login")));
        r
    }

    /// Checks `password` against the stored record (or the default),
    /// counting failures against `source`. `Err` holds the message.
    fn check_password(
        &mut self,
        source: IpAddr,
        password: &str,
        now: u64,
        kdf: &dyn password::Kdf,
    ) -> Result<(), &'static str> {
        if !self.limiter.allowed(source, now) {
            self.stats.logins_paused = self.stats.logins_paused.saturating_add(1);
            return Err("Too many wrong passwords. Logging in is paused for 10 minutes.");
        }
        let ok = match &self.admin {
            Admin::Default => password::is_default(password),
            // No hashing while the password is the default.
            Admin::Set(r) => r.verify(password, kdf),
            Admin::Unreadable => {
                return Err("The stored admin password cannot be read. Reset it by provisioning the node over USB.")
            }
        };
        if ok {
            self.limiter.succeeded(source);
            Ok(())
        } else {
            self.limiter.failed(source, now);
            self.stats.wrong_passwords = self.stats.wrong_passwords.saturating_add(1);
            Err("Wrong password.")
        }
    }

    fn login(&mut self, req: &Request<'_>, backend: &mut dyn Backend, now: u64) -> Response {
        let form = Form::parse(req.body);
        let cookie_token = cookie(req.cookie, LOGIN_COOKIE);
        let token_ok = match (cookie_token, form.get("csrf")) {
            (Some(c), Some(f)) => c.len() == 2 * TOKEN_BYTES && ct_eq(c.as_bytes(), f.as_bytes()),
            _ => false,
        };
        if !token_ok {
            self.stats.csrf_refused = self.stats.csrf_refused.saturating_add(1);
            return self.login_form(
                403,
                Some("The login form had expired. Enter the password again."),
                backend,
            );
        }
        match self.check_password(
            req.source,
            form.get("password").unwrap_or(""),
            now,
            backend.kdf(),
        ) {
            Ok(()) => {
                self.stats.logins = self.stats.logins.saturating_add(1);
                let s = self.start_session(backend, now);
                let mut r = redirect("/settings");
                r.headers.push(("Set-Cookie", session_cookie(&s)));
                r.headers
                    .push(("Set-Cookie", clear_cookie(LOGIN_COOKIE, "/login")));
                r
            }
            Err(msg) => {
                let status = if msg.starts_with("Too many") {
                    429
                } else {
                    403
                };
                self.login_form(status, Some(msg), backend)
            }
        }
    }

    fn start_session(&mut self, backend: &mut dyn Backend, now: u64) -> SessionRef {
        let id = Self::random_token(backend);
        let csrf = Self::random_token(backend);
        self.sessions.create(now, id, csrf)
    }

    fn route_admin(
        &mut self,
        req: &Request<'_>,
        path: &str,
        session: Option<SessionRef>,
        backend: &mut dyn Backend,
        now: u64,
    ) -> Response {
        let Some(s) = session else {
            return match req.method {
                Method::Get => redirect("/login"),
                _ => self.message(
                    403,
                    None,
                    "Logged out",
                    "Your session has ended, so nothing was changed. Log in and try again.",
                    Some(("/login", "Log in")),
                ),
            };
        };
        let form = match req.method {
            Method::Post => {
                let form = Form::parse(req.body);
                if !csrf_ok(&s.csrf, form.get("csrf")) {
                    self.stats.csrf_refused = self.stats.csrf_refused.saturating_add(1);
                    return self.message(
                        403,
                        Some(&s),
                        "Form expired",
                        "This form is from an earlier session, so nothing was changed. Open the page again and retry.",
                        Some(("/settings", "Open the settings")),
                    );
                }
                Some(form)
            }
            _ => None,
        };
        let csrf = token_hex(&s.csrf);
        if matches!(path, "/settings" | "/config.json" | "/config/import") {
            self.sync_auto_update(backend);
        }
        match (req.method, path, form) {
            (Method::Get, "/settings", _) => {
                self.settings_response(200, &csrf, SettingsNotice::None, None)
            }
            (Method::Post, "/settings", Some(form)) => {
                match settings::from_form(&self.settings, &form) {
                    Ok(u) => self.store_settings(&csrf, u, backend),
                    Err(r) => self.settings_response(
                        400,
                        &csrf,
                        SettingsNotice::Problems(&r.problems),
                        Some(&r.entered),
                    ),
                }
            }
            (Method::Get, "/config.json", _) => {
                let mut r = Response {
                    status: 200,
                    content_type: "application/json",
                    headers: Vec::new(),
                    body: Body::Text(settings::export(&self.settings)),
                };
                r.headers.push((
                    "Content-Disposition",
                    String::from("attachment; filename=\"asterism-config.json\""),
                ));
                r
            }
            (Method::Post, "/config/import", Some(form)) => {
                match settings::import(&self.settings, form.get("json").unwrap_or("")) {
                    Ok(u) => self.store_settings(&csrf, u, backend),
                    Err(p) => {
                        self.settings_response(400, &csrf, SettingsNotice::Problems(&p), None)
                    }
                }
            }
            (Method::Get, "/password", _) => {
                self.password_response(200, &csrf, PasswordNotice::None)
            }
            (Method::Post, "/password", Some(form)) => {
                self.change_password(req.source, &s, &form, backend, now)
            }
            (Method::Get, "/firmware", _) => self.firmware_response(200, &csrf, backend, None),
            (Method::Get, "/firmware/live", _) => {
                let status = backend.updater().map(|u| u.status());
                let mut out = self.buffer();
                html::firmware_state(&mut out, &csrf, status.as_ref());
                html_response(200, out)
            }
            (Method::Post, "/firmware/fetch", Some(form)) => {
                let gate = self.gate(true);
                let options = Options {
                    allow_older: form.has("older"),
                    allow_unsigned: false,
                    replace_pending: false,
                };
                let r = match backend.updater() {
                    Some(u) => u.fetch_latest(gate, options),
                    None => Err(UpdateError::new("this build cannot update itself")),
                };
                let notice = match &r {
                    Ok(()) => Ok("Fetching the latest release. This page shows its progress."),
                    Err(e) => Err(e.message.as_str()),
                };
                let notice = notice.map_err(String::from);
                self.firmware_response(
                    if r.is_ok() { 200 } else { 409 },
                    &csrf,
                    backend,
                    Some(notice),
                )
            }
            (Method::Post, "/firmware/auto", Some(form)) => {
                let on = form.has("auto_update");
                let r = match backend.updater() {
                    Some(u) => u.set_auto_update(self.gate(true), on),
                    None => Err(UpdateError::new("this build cannot update itself")),
                };
                let notice = match r {
                    Ok(()) if on => Ok("Automatic updates are on."),
                    Ok(()) => Ok("Automatic updates are off."),
                    Err(e) => Err(e.message),
                };
                let status = if notice.is_ok() { 200 } else { 409 };
                self.firmware_response(status, &csrf, backend, Some(notice))
            }
            (Method::Post, "/firmware/restart", Some(_)) => {
                let r = match backend.updater() {
                    Some(u) => u.restart(self.gate(true)),
                    None => Err(UpdateError::new("this build cannot update itself")),
                };
                match r {
                    Ok(()) => {
                        let mut out = self.buffer();
                        html::restarting_page(&mut out, &self.chrome("Restarting", Nav::None));
                        html_response(200, out)
                    }
                    Err(e) => self.firmware_response(409, &csrf, backend, Some(Err(e.message))),
                }
            }
            (Method::Post, "/firmware/upload", _) => {
                // Platforms stream this route through `authorize_upload`;
                // a buffered body never reaches the update service.
                plain(400, "Upload with the firmware page.\n")
            }
            (Method::Post, "/restart", Some(_)) if self.cfg.can_restart => {
                let mut out = self.buffer();
                html::restarting_page(&mut out, &self.chrome("Restarting", Nav::None));
                backend.restart();
                self.restart_needed = false;
                html_response(200, out)
            }
            (Method::Post, "/links", Some(form)) => {
                let (status, notice) = self.run_link(&form, backend);
                let view = backend.status();
                let mut out = self.buffer();
                let mut c = self.chrome("Status", Nav::Status);
                c.csrf = Some(&csrf);
                let notice = notice.as_ref().map(String::as_str).map_err(String::as_str);
                html::status_page(&mut out, &c, &view, Some(notice));
                html_response(status, out)
            }
            (Method::Post, "/logout", Some(_)) => {
                self.sessions.remove(&s.id);
                let mut r = redirect("/");
                r.headers
                    .push(("Set-Cookie", clear_cookie(SESSION_COOKIE, "/")));
                r
            }
            (Method::Get, "/accounts", _) => {
                self.accounts_response(200, &csrf, AccountsNotice::None)
            }
            (Method::Post, "/accounts/add", Some(form)) => {
                let secret = match form.get("secret_mode") {
                    Some("typed") => NewSecret::Typed(form.get("secret").unwrap_or("").into()),
                    _ => NewSecret::Generate,
                };
                let mut random = |b: &mut [u8]| backend.fill_random(b);
                let r = self.accounts.add(
                    form.get("username").unwrap_or(""),
                    form.has("may_command"),
                    secret,
                    &mut random,
                );
                match r {
                    Err(e) => {
                        self.accounts_response(400, &csrf, AccountsNotice::Error(e.message()))
                    }
                    Ok(change) => {
                        if let Err(e) = backend.store(&change.writes) {
                            return self.store_failed(&csrf, e);
                        }
                        self.accounts = change.next;
                        self.restart_needed = true;
                        let user = form.get("username").unwrap_or("").trim();
                        match change.shown_once {
                            Some(secret) => {
                                let mut out = self.buffer();
                                let mut c = self.chrome("Account added", Nav::Accounts);
                                c.csrf = Some(&csrf);
                                html::account_created_page(&mut out, &c, user, &secret);
                                html_response(200, out)
                            }
                            None => self.accounts_response(
                                200,
                                &csrf,
                                AccountsNotice::Done(
                                    "Account added. It can log in after the node restarts.",
                                ),
                            ),
                        }
                    }
                }
            }
            (Method::Post, "/accounts/command", Some(form)) => {
                let slot = form.get("slot").and_then(Slot::parse);
                let r = slot.ok_or(AccountError::NotFound).and_then(|s| {
                    self.accounts
                        .set_may_command(s, form.get("on") == Some("1"))
                });
                self.store_account_change(
                    &csrf,
                    r,
                    "Saved. It applies after the node restarts.",
                    backend,
                )
            }
            (Method::Post, "/accounts/revoke", Some(form)) => {
                let Some(slot) = form.get("slot").and_then(Slot::parse) else {
                    return self.accounts_response(
                        400,
                        &csrf,
                        AccountsNotice::Error(AccountError::NotFound.message()),
                    );
                };
                if form.get("confirm") != Some("1") {
                    let Some(user) = self.accounts.username(slot).map(String::from) else {
                        return self.accounts_response(
                            404,
                            &csrf,
                            AccountsNotice::Error(AccountError::NotFound.message()),
                        );
                    };
                    let mut out = self.buffer();
                    let mut c = self.chrome("Revoke", Nav::Accounts);
                    c.csrf = Some(&csrf);
                    html::revoke_confirm_page(&mut out, &c, slot, &user);
                    return html_response(200, out);
                }
                let r = self.accounts.revoke(slot);
                self.store_account_change(
                    &csrf,
                    r,
                    "Revoked. The account stops working when the node restarts.",
                    backend,
                )
            }
            (Method::Other, ..) => {
                let mut r = plain(405, "Method not allowed.\n");
                r.headers.push(("Allow", String::from("GET, POST")));
                r
            }
            _ => self.message(
                404,
                Some(&s),
                "Not found",
                "There is no page here.",
                Some(("/", "Go to the status page")),
            ),
        }
    }

    /// Runs the link command in `form`: the HTTP status and what to say.
    /// Locked, like firmware updates, until the admin password is changed:
    /// the default is the same on every board, and a link can put someone
    /// on the air at the other end.
    fn run_link(
        &mut self,
        form: &Form,
        backend: &mut dyn Backend,
    ) -> (u16, Result<String, String>) {
        if !matches!(self.admin, Admin::Set(_)) {
            return (
                403,
                Err(
                    "change the admin password first; links stay locked while it is the default"
                        .into(),
                ),
            );
        }
        let command = match links::parse(form) {
            Ok(c) => c,
            Err(m) => return (400, Err(m.into())),
        };
        match backend.link_command(command) {
            Ok(m) => (200, Ok(m)),
            Err(e) => (e.status(), Err(e.message().into())),
        }
    }

    /// `POST /links.json`: the status page's link form for programs. The
    /// same session and CSRF token, answered in JSON (`ok`, `message`).
    fn links_json(
        &mut self,
        req: &Request<'_>,
        session: Option<SessionRef>,
        backend: &mut dyn Backend,
    ) -> Response {
        let Some(s) = session else {
            return result_json(403, Err("log in first"));
        };
        let form = Form::parse(req.body);
        if !csrf_ok(&s.csrf, form.get("csrf")) {
            self.stats.csrf_refused = self.stats.csrf_refused.saturating_add(1);
            return result_json(
                403,
                Err("the csrf token is missing or from another session"),
            );
        }
        let (status, r) = self.run_link(&form, backend);
        result_json(
            status,
            r.as_ref().map(String::as_str).map_err(String::as_str),
        )
    }

    fn settings_response(
        &self,
        status: u16,
        csrf: &str,
        notice: SettingsNotice<'_>,
        entered: Option<&Settings>,
    ) -> Response {
        let mut out = self.buffer();
        let mut c = self.chrome("Settings", Nav::Settings);
        c.csrf = Some(csrf);
        html::settings_page(
            &mut out,
            &c,
            entered.unwrap_or(&self.settings),
            notice,
            self.restart_needed,
            self.cfg.can_restart,
            self.updates_unlocked(),
        );
        html_response(status, out)
    }

    /// Reads the update service's automatic-update setting into the
    /// settings (absent when the platform has no update service).
    fn sync_auto_update(&mut self, backend: &mut dyn Backend) {
        match backend.updater().map(|u| u.status().auto_update) {
            Some(on) => self
                .settings
                .set(settings::AUTO_UPDATE, settings::Value::Flag(on)),
            None => self.settings.unset(settings::AUTO_UPDATE),
        }
    }

    fn store_settings(
        &mut self,
        csrf: &str,
        u: settings::Update,
        backend: &mut dyn Backend,
    ) -> Response {
        // The automatic update goes through the update service and its gate,
        // first: if it is refused, nothing is stored.
        if let Some(on) = u.auto_update {
            let r = match backend.updater() {
                Some(up) => up.set_auto_update(self.gate(true), on),
                None => Err(update::UpdateError::new("this build cannot update itself")),
            };
            if let Err(e) = r {
                let p = [settings::Problem {
                    field: settings::AUTO_UPDATE,
                    message: e.message,
                }];
                return self.settings_response(409, csrf, SettingsNotice::Problems(&p), None);
            }
            self.settings
                .set(settings::AUTO_UPDATE, settings::Value::Flag(on));
        }
        if u.writes.is_empty() {
            self.settings = u.next;
            return self.settings_response(200, csrf, SettingsNotice::Saved, None);
        }
        match backend.store(&u.writes) {
            Ok(()) => {
                self.settings = u.next;
                self.restart_needed = true;
                self.settings_response(200, csrf, SettingsNotice::Saved, None)
            }
            Err(StoreError::Failed) => {
                self.settings_response(500, csrf, SettingsNotice::StoreFailed, None)
            }
            Err(StoreError::Busy(why)) => {
                self.settings_response(503, csrf, SettingsNotice::Busy(why), None)
            }
        }
    }

    fn firmware_response(
        &self,
        status: u16,
        csrf: &str,
        backend: &mut dyn Backend,
        notice: Option<Result<&'static str, String>>,
    ) -> Response {
        let update = backend.updater().map(|u| u.status());
        let mut out = self.buffer();
        let mut c = self.chrome("Firmware", Nav::Firmware);
        c.csrf = Some(csrf);
        let notice = notice.as_ref().map(|n| match n {
            Ok(m) => Ok(*m),
            Err(e) => Err(e.as_str()),
        });
        html::firmware_page(
            &mut out,
            &c,
            self.updates_unlocked(),
            update.as_ref(),
            notice,
        );
        html_response(status, out)
    }

    /// Checks an upload to `/firmware/upload` before a byte of its body is
    /// read: LAN source and `Host`, `Origin`, an admin session, the CSRF
    /// token (in the query string as `csrf=` or in `X-CSRF-Token`, since
    /// the body is the image), the gate (admin password changed), the
    /// confirmations (`older=1`; `unsigned=1` with `confirm_unsigned=1`)
    /// and the size (`Content-Length`, at most the service's limit). `Err`
    /// is the response to send instead (JSON).
    pub fn authorize_upload(
        &mut self,
        req: &Request<'_>,
        csrf_header: Option<&str>,
        content_length: Option<u64>,
        backend: &mut dyn Backend,
    ) -> Result<UploadGrant, Response> {
        self.authorize_at(
            req,
            csrf_header,
            content_length,
            backend,
            "/firmware/upload",
        )
    }

    /// The firmware page's preflight (`POST /firmware/check?size=N&...`,
    /// body: the file's first bytes, CSRF token in the query): every check
    /// the upload makes before its body ([`WebUi::authorize_upload`]), then
    /// the update service's decision on those bytes. Answers exactly what the
    /// upload would (status, message, `needs`), so the page can show a
    /// refusal or ask for a confirmation before sending the file: a browser
    /// that is still sending cannot read the upload's own early refusal.
    /// Advisory: the upload checks everything again.
    pub fn check_upload(&mut self, req: &Request<'_>, backend: &mut dyn Backend) -> Response {
        let (_, query) = split_target(req.target);
        let size = Form::parse(query.as_bytes())
            .get("size")
            .and_then(|v| v.parse::<u64>().ok());
        let grant = match self.authorize_at(req, None, size, backend, "/firmware/check") {
            Ok(g) => g,
            Err(r) => return r,
        };
        let Some(u) = backend.updater() else {
            return upload_json(404, false, "This build cannot update itself.", None, None);
        };
        match u.check(grant.gate, grant.options, req.body, grant.length) {
            Ok(v) => {
                let msg = match &v {
                    Some(v) => alloc::format!("Ready to install Asterism {v}."),
                    None => String::from("Ready to install the image."),
                };
                upload_json(200, true, &msg, None, v.as_deref())
            }
            Err(e) => {
                let mut msg = String::from("Not installed: ");
                msg.push_str(&e.message);
                upload_json(409, false, &msg, e.needs, None)
            }
        }
    }

    fn authorize_at(
        &mut self,
        req: &Request<'_>,
        csrf_header: Option<&str>,
        content_length: Option<u64>,
        backend: &mut dyn Backend,
        route: &str,
    ) -> Result<UploadGrant, Response> {
        let refuse = |status: u16, msg: &str| Err(upload_json(status, false, msg, None, None));
        if !lan::source_allowed(req.source, self.cfg.allow_loopback) {
            self.stats.refused_source = self.stats.refused_source.saturating_add(1);
            let mut r = plain(
                403,
                "Forbidden: this node's web UI answers only on its local network.\n",
            );
            secure(&mut r);
            return Err(r);
        }
        if !lan::host_allowed(req.host) {
            self.stats.refused_host = self.stats.refused_host.saturating_add(1);
            return refuse(
                400,
                "Open the web UI by the node's IP address or its local name.",
            );
        }
        let (path, query) = split_target(req.target);
        if req.method != Method::Post || path != route {
            return refuse(404, "Not found.");
        }
        if !lan::origin_allowed(req.origin, req.host) {
            self.stats.csrf_refused = self.stats.csrf_refused.saturating_add(1);
            return refuse(
                403,
                "This upload was sent from another site, so it was ignored.",
            );
        }
        let now = backend.now_ms();
        let Some(s) = cookie(req.cookie, SESSION_COOKIE).and_then(|c| self.sessions.find(c, now))
        else {
            return refuse(403, "Your session has ended. Log in and try again.");
        };
        let q = Form::parse(query.as_bytes());
        let token = csrf_header.or(q.get("csrf"));
        if !csrf_ok(&s.csrf, token) {
            self.stats.csrf_refused = self.stats.csrf_refused.saturating_add(1);
            return refuse(
                403,
                "This page is from an earlier session. Open the firmware page again and retry.",
            );
        }
        let gate = self.gate(true);
        if let Err(r) = asterism_plugin_ota::authorize(
            asterism_plugin_ota::Source::Upload,
            gate,
            Options::default(),
        ) {
            return refuse(403, &alloc::format!("Not installed: {r}."));
        }
        let unsigned = q.get("unsigned") == Some("1");
        if unsigned && q.get("confirm_unsigned") != Some("1") {
            return refuse(
                400,
                "Installing an unsigned image needs its own confirmation.",
            );
        }
        let options = Options {
            allow_older: q.get("older") == Some("1"),
            allow_unsigned: unsigned,
            replace_pending: q.get("replace") == Some("1"),
        };
        let Some(status) = backend.updater().map(|u| u.status()) else {
            return refuse(404, "This build cannot update itself.");
        };
        let max = status.max_upload;
        // One update at a time: refused before the body is read while
        // another upload or a fetch is running.
        if matches!(
            status.phase,
            update::UpdatePhase::Receiving { .. } | update::UpdatePhase::Checking
        ) {
            return refuse(
                409,
                "Not installed: an update is already being uploaded or fetched. Wait for it to finish, then try again.",
            );
        }
        // Refused before the body is read: an installed update waiting for
        // a restart is replaced only on its own confirmation.
        if matches!(status.phase, update::UpdatePhase::Installed { .. }) && !options.replace_pending
        {
            return Err(upload_json(
                409,
                false,
                "Not installed: an update is already installed and waiting for a restart. Restart into it, or confirm that this file should replace it.",
                Some(update::Needs::ReplacePending),
                None,
            ));
        }
        let length = match content_length {
            Some(n) if n > 0 => n,
            _ => return refuse(411, "The upload has no length."),
        };
        if length > max {
            return refuse(
                413,
                &alloc::format!(
                    "The file is {length} bytes; at most {max} fit in the update slot."
                ),
            );
        }
        Ok(UploadGrant {
            gate,
            options,
            length,
        })
    }

    /// The response to a finished, refused or cancelled upload (JSON for the
    /// page's script).
    pub fn upload_response(&self, outcome: &UploadOutcome) -> Response {
        match outcome {
            UploadOutcome::Installed(v) => {
                let msg = match v {
                    Some(v) => alloc::format!("Installed Asterism {v}. It runs after a restart."),
                    None => String::from("Installed the image. It runs after a restart."),
                };
                upload_json(200, true, &msg, None, v.as_deref())
            }
            UploadOutcome::Failed(e) => {
                let mut msg = String::from("Not installed: ");
                msg.push_str(&e.message);
                upload_json(409, false, &msg, e.needs, None)
            }
            UploadOutcome::ClientGone => upload_json(
                400,
                false,
                "The upload stopped before the end; nothing was installed.",
                None,
                None,
            ),
        }
    }

    /// The accounts page after a refused or failed store.
    fn store_failed(&self, csrf: &str, e: StoreError) -> Response {
        match e {
            StoreError::Failed => self.accounts_response(
                500,
                csrf,
                AccountsNotice::Error(
                    "the change could not be written to flash. Nothing was changed.",
                ),
            ),
            StoreError::Busy(why) => self.accounts_response(503, csrf, AccountsNotice::Error(why)),
        }
    }

    fn accounts_response(&self, status: u16, csrf: &str, notice: AccountsNotice<'_>) -> Response {
        let mut out = self.buffer();
        let mut c = self.chrome("Client accounts", Nav::Accounts);
        c.csrf = Some(csrf);
        html::accounts_page(
            &mut out,
            &c,
            &self.accounts,
            notice,
            self.restart_needed,
            self.cfg.can_restart,
        );
        html_response(status, out)
    }

    fn store_account_change(
        &mut self,
        csrf: &str,
        change: Result<accounts::AccountChange, AccountError>,
        done: &'static str,
        backend: &mut dyn Backend,
    ) -> Response {
        match change {
            Err(e) => self.accounts_response(400, csrf, AccountsNotice::Error(e.message())),
            Ok(c) => {
                if let Err(e) = backend.store(&c.writes) {
                    return self.store_failed(csrf, e);
                }
                self.accounts = c.next;
                self.restart_needed = true;
                self.accounts_response(200, csrf, AccountsNotice::Done(done))
            }
        }
    }

    fn password_response(&self, status: u16, csrf: &str, notice: PasswordNotice<'_>) -> Response {
        let mut out = self.buffer();
        let mut c = self.chrome("Admin password", Nav::Password);
        c.csrf = Some(csrf);
        html::password_page(&mut out, &c, notice);
        html_response(status, out)
    }

    fn change_password(
        &mut self,
        source: IpAddr,
        s: &SessionRef,
        form: &Form,
        backend: &mut dyn Backend,
        now: u64,
    ) -> Response {
        let csrf = token_hex(&s.csrf);
        if let Err(msg) = self.check_password(
            source,
            form.get("current").unwrap_or(""),
            now,
            backend.kdf(),
        ) {
            let msg = if msg == "Wrong password." {
                "the current password is wrong."
            } else {
                msg
            };
            return self.password_response(403, &csrf, PasswordNotice::Error(msg));
        }
        let new = form.get("new").unwrap_or("");
        if let Err(p) = password::check_new(new, form.get("confirm").unwrap_or("")) {
            return self.password_response(400, &csrf, PasswordNotice::Error(p.message()));
        }
        let mut salt = [0u8; SALT_LEN];
        backend.fill_random(&mut salt);
        let rec = match password::set_admin_password(new, salt, backend.kdf()) {
            Ok(r) => r,
            Err(p) => {
                return self.password_response(400, &csrf, PasswordNotice::Error(p.message()))
            }
        };
        match backend.store(&[Write::Str(ADMIN_NVS_KEY, rec.encode())]) {
            Ok(()) => {}
            Err(StoreError::Failed) => {
                return self.password_response(
                    500,
                    &csrf,
                    PasswordNotice::Error(
                        "the new password could not be written to flash. The old one still applies.",
                    ),
                );
            }
            Err(StoreError::Busy(why)) => {
                return self.password_response(503, &csrf, PasswordNotice::Error(why));
            }
        }
        self.admin = Admin::Set(rec);
        // Every other session ends; this one continues under a new token.
        self.sessions.clear();
        let fresh = self.start_session(backend, now);
        let csrf = token_hex(&fresh.csrf);
        let mut r = self.password_response(200, &csrf, PasswordNotice::Changed);
        r.headers.push(("Set-Cookie", session_cookie(&fresh)));
        r
    }
}

fn cookie_value(name: &str, value: &str, path: &str) -> String {
    let mut c = String::with_capacity(96);
    c.push_str(name);
    c.push('=');
    c.push_str(value);
    c.push_str("; Path=");
    c.push_str(path);
    c.push_str("; HttpOnly; SameSite=Strict");
    c
}

fn session_cookie(s: &SessionRef) -> String {
    cookie_value(SESSION_COOKIE, &token_hex(&s.id), "/")
}

fn clear_cookie(name: &str, path: &str) -> String {
    let mut c = cookie_value(name, "", path);
    c.push_str("; Max-Age=0");
    c
}

/// True for the route platforms must stream ([`WebUi::authorize_upload`])
/// instead of buffering its body.
pub fn is_upload(method: Method, target: &str) -> bool {
    method == Method::Post && split_target(target).0 == "/firmware/upload"
}

fn upload_json(
    status: u16,
    ok: bool,
    message: &str,
    needs: Option<update::Needs>,
    version: Option<&str>,
) -> Response {
    use asterism_plugin_reg_asl_http::json::write_string;
    let mut b = String::with_capacity(160);
    b.push_str(if ok {
        "{\"ok\":true,\"message\":"
    } else {
        "{\"ok\":false,\"message\":"
    });
    write_string(&mut b, message);
    b.push_str(",\"needs\":");
    b.push_str(match needs {
        Some(update::Needs::Older) => "\"older\"",
        Some(update::Needs::Unsigned) => "\"unsigned\"",
        Some(update::Needs::ReplacePending) => "\"replace\"",
        None => "null",
    });
    b.push_str(",\"version\":");
    match version {
        Some(v) => write_string(&mut b, v),
        None => b.push_str("null"),
    }
    b.push('}');
    let mut r = Response {
        status,
        content_type: "application/json",
        headers: Vec::new(),
        body: Body::Text(b),
    };
    secure(&mut r);
    r
}

fn json_response(status: u16, body: String) -> Response {
    Response {
        status,
        content_type: "application/json",
        headers: Vec::new(),
        body: Body::Text(body),
    }
}

fn result_json(status: u16, r: Result<&str, &str>) -> Response {
    use asterism_plugin_reg_asl_http::json::write_string;
    let (ok, message) = match r {
        Ok(m) => (true, m),
        Err(m) => (false, m),
    };
    let mut b = String::with_capacity(96);
    b.push_str(if ok { "{\"ok\":true" } else { "{\"ok\":false" });
    b.push_str(",\"message\":");
    write_string(&mut b, message);
    b.push_str("}\n");
    json_response(status, b)
}

fn plain(status: u16, text: &str) -> Response {
    Response {
        status,
        content_type: "text/plain; charset=utf-8",
        headers: Vec::new(),
        body: Body::Text(String::from(text)),
    }
}

fn html_response(status: u16, body: String) -> Response {
    Response {
        status,
        content_type: "text/html; charset=utf-8",
        headers: Vec::new(),
        body: Body::Text(body),
    }
}

fn redirect(to: &str) -> Response {
    let mut r = plain(303, "");
    r.headers.push(("Location", String::from(to)));
    r
}

fn asset(bytes: &'static [u8], content_type: &'static str) -> Response {
    let mut r = Response {
        status: 200,
        content_type,
        headers: Vec::new(),
        body: Body::Static(bytes),
    };
    r.headers.push(("Content-Encoding", String::from("gzip")));
    r.headers
        .push(("Cache-Control", String::from("max-age=3600")));
    r
}

/// Adds the security headers every response carries.
fn secure(r: &mut Response) {
    if r.header("Cache-Control").is_none() {
        r.headers.push(("Cache-Control", String::from("no-store")));
    }
    r.headers
        .push(("Content-Security-Policy", String::from(CSP)));
    r.headers
        .push(("X-Content-Type-Options", String::from("nosniff")));
    // Not `no-referrer`: with it, browsers send `Origin: null` on form
    // posts, which the Origin check (rightly) refuses.
    r.headers
        .push(("Referrer-Policy", String::from("same-origin")));
}
