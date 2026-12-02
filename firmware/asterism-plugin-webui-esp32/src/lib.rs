//! # asterism-plugin-webui-esp32
//!
//! The LAN web UI on an ESP32-S3: ESP-IDF's `esp_http_server` (through
//! esp-idf-svc) on port 80, answering every request with
//! [`asterism_plugin_webui::WebUi`], which holds all the logic (LAN-only
//! check, sessions, CSRF, password hashing, pages).
//!
//! What this crate adds, and why:
//!
//! - **Its own low-priority task**: the HTTP server task runs at priority 5
//!   on core 0, while the node thread runs at priority 20 on core 1, so
//!   serving a page cannot delay the 20 ms audio tick. The node publishes
//!   its status with `try_lock`; this side only reads it.
//! - **Stack and buffers in PSRAM**: the server task's 10 KiB stack is
//!   allocated from PSRAM, and pages and request bodies are built in
//!   buffers larger than `CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL` (16 KiB),
//!   which ESP-IDF's `malloc` places in PSRAM ([`PSRAM_ALLOC`]); a buffer
//!   of exactly 16 KiB would still come from internal RAM.
//!   Internal RAM holds only the server's own small structures and the
//!   session table.
//! - **NVS on an internal stack**: flash operations disable the cache and
//!   must not run on a PSRAM stack, so settings are read once at start (on
//!   the caller's task), and every write runs on a short-lived thread with
//!   an internal-RAM stack that ends when the write does.
//! - **Same storage as provisioning**: settings go to NVS namespace
//!   `asterism` under the keys and types `provision` uses, and the firmware
//!   reads them at the next boot. The admin password record is stored under
//!   `webui_admin` in the same namespace; `provision` sets it from
//!   `web_admin_password` or reads it back and keeps it.

mod kdf;
mod update;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use asterism_platform_esp32::config::{DeviceConfig, NAMESPACE};
use asterism_platform_esp32::maintenance::{self, Activity, Busy};
use asterism_platform_esp32::sys::{self, StackIn, ThreadSpec};
use asterism_platform_esp32::StatusFeed;
use asterism_plugin_ota_esp32::Ota;
use asterism_plugin_webui::accounts::{Account, Accounts, SecretStatus, Slot};
use asterism_plugin_webui::settings::{
    Kind, SecretState, Settings, Value, Write, ADMIN_NVS_KEY, FIELDS,
};
use asterism_plugin_webui::status::{Registration, StatusView};
use asterism_plugin_webui::update::{run_upload, Updater};
use asterism_plugin_webui::{
    is_upload, Backend, Method, Request, StoreError, UiConfig, WebUi, MAX_BODY,
};

use esp_idf_svc::hal::cpu::Core;
use esp_idf_svc::handle::RawHandle;
use esp_idf_svc::http::server::{Configuration, EspHttpConnection, EspHttpServer};
use esp_idf_svc::http::Method as HttpMethod;
use esp_idf_svc::io::Write as _;
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use log::{info, warn};
pub use update::OtaUpdater;

/// Stack of the HTTP server task (in PSRAM). Rendering builds pages on the
/// heap; the stack holds the parser, one PBKDF2 state and locals.
const SERVER_STACK: usize = 10 * 1024;
/// Stack of the short-lived NVS writer and restart threads (internal RAM).
const HELPER_STACK: usize = 4 * 1024;
/// Capacity of the page and request-body buffers: just over
/// `CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL`. ESP-IDF's `malloc` serves a
/// request of *up to and including* that size from internal RAM first and
/// only a larger one from PSRAM, so a buffer of exactly 16 KiB (as before)
/// cost 16 KiB of internal heap per page, and a POST twice that (the body
/// and the page at once). Growing such a buffer (`realloc`) stays above the
/// limit, so it stays in PSRAM.
const PSRAM_ALLOC: usize = esp_idf_svc::sys::CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL as usize + 1;
const _: () = assert!(PSRAM_ALLOC >= 16 * 1024);
/// Open client connections at once. With `lru_purge_enable`, a new
/// connection closes the least recently used one. Kept small: lwIP has 10
/// sockets in all, and the node, DNS, registration and validation need
/// theirs.
const MAX_CONNECTIONS: usize = 3;

/// The running web UI. Dropping it stops the server.
pub struct WebUiServer {
    _server: EspHttpServer<'static>,
}

struct State {
    ui: WebUi,
    backend: FirmwareBackend,
}

struct FirmwareBackend {
    nvs: EspDefaultNvsPartition,
    feed: StatusFeed,
    node_number: Option<String>,
    callsign: Option<String>,
    iax_port: u16,
    kdf: kdf::BoardKdf,
    updater: Option<OtaUpdater>,
}

impl Backend for FirmwareBackend {
    fn status(&mut self) -> StatusView {
        let view = StatusView {
            node_number: self.node_number.clone(),
            callsign: self.callsign.clone(),
            registration: Some(Registration::from_state(self.feed.registration().as_ref())),
            lan_address: self.feed.ip().map(|ip| ip.to_string()),
            iax_port: self.iax_port,
            maintenance: asterism_platform_esp32::maintenance::current()
                .map(|a| a.describe().to_string()),
            ..StatusView::default()
        };
        match self.feed.snapshot() {
            Some(s) => view.with_snapshot(&s),
            None => view,
        }
    }

    fn kdf(&self) -> &dyn asterism_plugin_webui::password::Kdf {
        &self.kdf
    }

    fn now_ms(&mut self) -> u64 {
        sys::now_ms()
    }

    fn updater(&mut self) -> Option<&dyn Updater> {
        self.updater.as_ref().map(|u| u as &dyn Updater)
    }

    fn fill_random(&mut self, buf: &mut [u8]) {
        // The hardware RNG is true random while Wi-Fi runs, which it does
        // whenever the web UI does.
        sys::random(buf);
    }

    fn store(&mut self, writes: &[Write]) -> Result<(), StoreError> {
        // One maintenance activity at a time: no save during a firmware
        // update or a Bluetooth onboarding window.
        let _guard = maintenance::begin(Activity::SettingsSave).map_err(|b| {
            StoreError::Busy(match b {
                Busy::Other(Activity::Update) => {
                    "a firmware update is in progress; try again when it ends"
                }
                Busy::Other(Activity::Onboarding) => {
                    "a Bluetooth onboarding window is open; try again when it closes"
                }
                Busy::Other(Activity::SettingsSave) => {
                    "another save is in progress; try again in a moment"
                }
                Busy::CallUp | Busy::NodeNotResponding => "the node is busy; try again",
            })
        })?;
        // Saving writes flash, which stalls the audio tick: never during a
        // call. The node thread's report is at most one tick old.
        if maintenance::LOCK.calls_up() {
            info!("webui: save refused: a call or link is up");
            return Err(StoreError::Busy("a call is up; save when the node is idle"));
        }
        let nvs = self.nvs.clone();
        let writes = writes.to_vec();
        let keys: Vec<&str> = writes.iter().map(|w| w.key()).collect();
        let result = on_internal_stack(move || -> Result<(), esp_idf_svc::sys::EspError> {
            let store = EspNvs::<NvsDefault>::new(nvs, NAMESPACE, true)?;
            for w in &writes {
                match w {
                    Write::Str(k, v) => store.set_str(k, v)?,
                    Write::U16(k, v) => store.set_u16(k, *v)?,
                    Write::U8(k, v) => store.set_u8(k, *v)?,
                    Write::Erase(k) => {
                        store.remove(k)?;
                    }
                }
            }
            Ok(())
        });
        match result {
            Some(Ok(())) => {
                // Key names only: values may be secrets.
                info!("webui: stored {}", keys.join(", "));
                Ok(())
            }
            Some(Err(e)) => {
                warn!("webui: storing {} failed: {e}", keys.join(", "));
                Err(StoreError::Failed)
            }
            None => {
                warn!("webui: could not start the NVS writer");
                Err(StoreError::Failed)
            }
        }
    }

    fn restart(&mut self) {
        info!("webui: restart requested");
        let spawned = sys::spawn(
            ThreadSpec {
                name: c"webui-restart",
                core: Core::Core0,
                priority: 5,
                stack: HELPER_STACK,
                stack_in: StackIn::Internal,
            },
            || {
                // Let the "Restarting" page reach the browser first.
                std::thread::sleep(Duration::from_secs(1));
                esp_idf_svc::hal::reset::restart();
            },
        );
        if let Err(e) = spawned {
            warn!("webui: restart thread: {e}");
        }
    }
}

/// Runs `f` on a new thread whose stack is in internal RAM (required for
/// flash operations) and waits for it. `None` if the thread could not run.
pub(crate) fn on_internal_stack<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    sys::spawn(
        ThreadSpec {
            name: c"webui-nvs",
            core: Core::Core0,
            priority: 5,
            stack: HELPER_STACK,
            stack_in: StackIn::Internal,
        },
        f,
    )
    .ok()?
    .join()
    .ok()
}

/// What the web UI needs from NVS at start.
struct Stored {
    settings: Settings,
    accounts: Accounts,
    admin: Option<String>,
    enabled: bool,
}

/// Reads the settings (secrets as set or not set only) and the admin
/// record. Call on a task with an internal-RAM stack (the main task).
fn load(nvs: &EspDefaultNvsPartition) -> anyhow::Result<Stored> {
    let mut settings = Settings::new();
    let store = match EspNvs::<NvsDefault>::new(nvs.clone(), NAMESPACE, false) {
        Ok(s) => s,
        Err(e) if e.code() == esp_idf_svc::sys::ESP_ERR_NVS_NOT_FOUND => {
            return Ok(Stored {
                settings,
                accounts: Accounts::new(),
                admin: None,
                enabled: true,
            })
        }
        Err(e) => return Err(e.into()),
    };
    let mut buf = vec![0u8; 1024];
    for f in FIELDS {
        let v = match f.kind {
            Kind::AutoUpdate => None,
            Kind::Text | Kind::Choice(_) => store
                .get_str(f.nvs, &mut buf)?
                .filter(|s| !s.is_empty())
                .map(|s| Value::Text(s.to_owned())),
            // The length only (it counts the terminating NUL); the value
            // is never read here.
            Kind::Secret => store.str_len(f.nvs)?.map(|n| {
                Value::Secret(if n <= 1 {
                    SecretState::Empty
                } else {
                    SecretState::Set
                })
            }),
            Kind::Port => store.get_u16(f.nvs)?.map(Value::Port),
            Kind::Flag { .. } => store.get_u8(f.nvs)?.map(|b| Value::Flag(b != 0)),
            Kind::Gpio => store.get_u8(f.nvs)?.map(Value::Gpio),
        };
        if let Some(v) = v {
            // An empty optional secret reads as not set, as the firmware
            // treats it.
            if v == Value::Secret(SecretState::Empty) && f.name != "wifi_pass" {
                continue;
            }
            settings.set(f.name, v);
        }
    }
    let admin = store.get_str(ADMIN_NVS_KEY, &mut buf)?.map(str::to_owned);
    let enabled = settings.flag("webui");
    // Client accounts: the secret is read only to check it with the
    // device's rule, then the buffer is wiped; only "set" or "unusable"
    // is kept.
    let mut accounts = Accounts::new();
    for slot in Slot::all() {
        let (uk, sk, ck) = slot.keys();
        let username = store
            .get_str(uk, &mut buf)?
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let secret = match store.get_str(sk, &mut buf)? {
            None | Some("") => SecretStatus::NotSet,
            Some(v) => match asterism_device_config::secret_problem(v.as_bytes()) {
                None => SecretStatus::Set,
                Some(p) => SecretStatus::Unusable(p),
            },
        };
        buf.fill(0);
        let may_command = store.get_u8(ck)?.unwrap_or(0) != 0;
        accounts.push(Account {
            slot,
            username,
            secret,
            may_command,
        });
    }
    Ok(Stored {
        settings,
        accounts,
        admin,
        enabled,
    })
}

/// Ends a connection whose request body will not be read: the socket is
/// shut for reading and the session closed. Left alone, ESP-IDF would
/// discard the unread body on the server task a few bytes per call, which
/// a fast sender can keep busy long enough to starve other work on that
/// core.
fn end_unread(raw: *mut esp_idf_svc::sys::httpd_req_t) {
    // SAFETY: `raw` is the live request of the current handler call; the
    // close is queued to the server task, which runs it after we return.
    unsafe {
        let fd = esp_idf_svc::sys::httpd_req_to_sockfd(raw);
        if fd >= 0 {
            esp_idf_svc::sys::lwip_shutdown(fd, esp_idf_svc::sys::SHUT_RD as i32);
            esp_idf_svc::sys::httpd_sess_trigger_close((*raw).handle, fd);
        }
    }
}

/// ESP-IDF's own answers for a request no handler takes (an unknown
/// method, a target that is not a path): answered with `Connection: close`
/// and ended with [`end_unread`], instead of the server reading the body
/// away first.
unsafe extern "C" fn unhandled(
    req: *mut esp_idf_svc::sys::httpd_req_t,
    err: esp_idf_svc::sys::httpd_err_code_t,
) -> esp_idf_svc::sys::esp_err_t {
    use esp_idf_svc::sys;
    let status = if err == sys::httpd_err_code_t_HTTPD_405_METHOD_NOT_ALLOWED {
        c"405 Method Not Allowed"
    } else {
        c"404 Not Found"
    };
    // SAFETY: `req` is the live request ESP-IDF passes to its error
    // handler; the strings are NUL-terminated statics.
    unsafe {
        sys::httpd_resp_set_status(req, status.as_ptr());
        sys::httpd_resp_set_hdr(req, c"Connection".as_ptr(), c"close".as_ptr());
        sys::httpd_resp_send(req, core::ptr::null(), 0);
    }
    end_unread(req);
    // A failure closes the session at once.
    sys::ESP_FAIL
}

/// The TCP peer's address of a request.
fn peer(conn: &mut EspHttpConnection<'_>) -> Option<IpAddr> {
    let raw = conn.raw_connection().ok()?;
    // SAFETY: the request handle is live for this handler call.
    let fd = unsafe { esp_idf_svc::sys::httpd_req_to_sockfd(raw.handle()) };
    if fd < 0 {
        return None;
    }
    // lwIP's sockaddr_storage is 28 bytes; u32s keep it aligned.
    let mut ss = [0u32; 8];
    let mut len = core::mem::size_of_val(&ss) as esp_idf_svc::sys::socklen_t;
    // SAFETY: `ss` is writable for `len` bytes; lwIP writes at most `len`.
    let rc = unsafe { esp_idf_svc::sys::lwip_getpeername(fd, ss.as_mut_ptr().cast(), &mut len) };
    if rc != 0 {
        return None;
    }
    let mut b = [0u8; 32];
    for (chunk, w) in b.chunks_mut(4).zip(ss.iter()) {
        chunk.copy_from_slice(&w.to_ne_bytes());
    }
    // lwIP layout: len, family, port (2), then the address: IPv4 at 4,
    // IPv6 at 8 (after flowinfo). AF_INET is 2, AF_INET6 10.
    match b[1] {
        2 => Some(IpAddr::V4(Ipv4Addr::new(b[4], b[5], b[6], b[7]))),
        10 => {
            let mut a = [0u8; 16];
            a.copy_from_slice(&b[8..24]);
            let v6 = Ipv6Addr::from(a);
            Some(match v6.to_ipv4_mapped() {
                Some(v4) => IpAddr::V4(v4),
                None => IpAddr::V6(v6),
            })
        }
        _ => None,
    }
}

fn handle(
    state: &Mutex<State>,
    mut req: esp_idf_svc::http::server::Request<&mut EspHttpConnection<'_>>,
) -> anyhow::Result<()> {
    let raw = req.connection().raw_connection()?.handle();
    // The body length as the server itself parsed it (it is what it would
    // discard if we left the body unread).
    // SAFETY: the request is live for this handler call.
    let length = unsafe { (*raw).content_len };
    let Some(source) = peer(req.connection()) else {
        req.into_response(400, None, &[("Connection", "close")])?;
        if length > 0 {
            end_unread(raw);
        }
        return Ok(());
    };
    let method = match req.method() {
        HttpMethod::Get => Method::Get,
        HttpMethod::Post => Method::Post,
        _ => Method::Other,
    };
    let target = req.uri().to_owned();
    let host = req.header("Host").map(str::to_owned);
    let cookie = req.header("Cookie").map(str::to_owned);
    let origin = req.header("Origin").map(str::to_owned);
    let length = req
        .header("Content-Length")
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    if is_upload(method, &target) {
        return stream_upload(
            state, req, method, target, source, host, cookie, origin, length,
        );
    }
    if length > MAX_BODY {
        req.into_response(
            413,
            Some("Content Too Large"),
            &[("Content-Type", "text/plain"), ("Connection", "close")],
        )?
        .write_all(b"Content too large.\n")?;
        // Not read: closed instead (see `end_unread`).
        end_unread(raw);
        return Ok(());
    }
    let mut body = Vec::with_capacity(if length > 0 { PSRAM_ALLOC } else { 0 });
    body.resize(length, 0);
    let mut got = 0;
    while got < length {
        let n = match req.read(&mut body[got..]) {
            Ok(n) => n,
            Err(e) => {
                end_unread(raw);
                return Err(e.into());
            }
        };
        if n == 0 {
            break;
        }
        got += n;
    }
    body.truncate(got);
    let resp = {
        let mut guard = state
            .lock()
            .map_err(|_| anyhow::anyhow!("web UI state poisoned"))?;
        let State { ui, backend } = &mut *guard;
        ui.handle(
            &Request {
                method,
                target: &target,
                source,
                host: host.as_deref(),
                cookie: cookie.as_deref(),
                origin: origin.as_deref(),
                body: &body,
            },
            backend,
        )
    };
    let mut headers: Vec<(&str, &str)> = Vec::with_capacity(resp.headers.len() + 1);
    headers.push(("Content-Type", resp.content_type));
    for (k, v) in &resp.headers {
        headers.push((k, v.as_str()));
    }
    let mut out = req.into_response(resp.status, Some(resp.reason()), &headers)?;
    out.write_all(resp.body())?;
    Ok(())
}

/// Streams a firmware upload: checked before its first byte, then read in
/// pieces of [`PSRAM_ALLOC`] bytes (one PSRAM buffer, just over the
/// internal-first limit) into the update service, never held
/// whole. The web UI's lock is not held while bytes flow.
#[allow(clippy::too_many_arguments)]
fn stream_upload(
    state: &Mutex<State>,
    mut req: esp_idf_svc::http::server::Request<&mut EspHttpConnection<'_>>,
    method: Method,
    target: String,
    source: IpAddr,
    host: Option<String>,
    cookie: Option<String>,
    origin: Option<String>,
    length: usize,
) -> anyhow::Result<()> {
    let csrf = req.header("X-CSRF-Token").map(str::to_owned);
    let declared = (length > 0).then_some(length as u64);
    let started = std::time::Instant::now();
    // Body bytes read so far (the rest is drained before the reply).
    let mut taken: usize = 0;
    let authorized = {
        let mut guard = state
            .lock()
            .map_err(|_| anyhow::anyhow!("web UI state poisoned"))?;
        let State { ui, backend } = &mut *guard;
        let r = Request {
            method,
            target: &target,
            source,
            host: host.as_deref(),
            cookie: cookie.as_deref(),
            origin: origin.as_deref(),
            body: &[],
        };
        ui.authorize_upload(&r, csrf.as_deref(), declared, backend)
            .map(|g| (g, backend.updater.clone()))
    };
    let resp = match authorized {
        Err(r) => r,
        Ok((grant, Some(updater))) => {
            let mut buf = vec![0u8; PSRAM_ALLOC];
            let mut read = |b: &mut [u8]| {
                let n = req.read(b).ok();
                taken += n.unwrap_or(0);
                n
            };
            let outcome = run_upload(&updater, &grant, &mut buf, &mut read);
            info!(
                "webui: firmware upload: {outcome:?} after {} ms, {taken} of {length} body bytes read",
                started.elapsed().as_millis()
            );
            let guard = state
                .lock()
                .map_err(|_| anyhow::anyhow!("web UI state poisoned"))?;
            guard.ui.upload_response(&outcome)
        }
        Ok((_, None)) => {
            let guard = state
                .lock()
                .map_err(|_| anyhow::anyhow!("web UI state poisoned"))?;
            guard
                .ui
                .upload_response(&asterism_plugin_webui::update::UploadOutcome::Failed(
                    asterism_plugin_webui::update::UpdateError::new(
                        "this build cannot update itself",
                    ),
                ))
        }
    };
    // A refused or failed upload leaves body bytes unread. Most clients
    // read the reply only after sending everything, so read (and discard)
    // what is left, within limits, then reply and close the connection
    // (the next "request" on it would be the rest of a file).
    drain_body(&mut req, length.saturating_sub(taken));
    let mut headers: Vec<(&str, &str)> = Vec::with_capacity(resp.headers.len() + 2);
    headers.push(("Content-Type", resp.content_type));
    headers.push(("Connection", "close"));
    for (k, v) in &resp.headers {
        headers.push((k, v.as_str()));
    }
    let mut out = req.into_response(resp.status, Some(resp.reason()), &headers)?;
    out.write_all(resp.body())?;
    close_after_reply(out.connection());
    info!(
        "webui: firmware upload answered {} after {} ms",
        resp.status,
        started.elapsed().as_millis()
    );
    Ok(())
}

/// Most body bytes discarded after a refusal: one full upload.
const DRAIN_MAX: usize = 4 * 1024 * 1024;
/// Longest spent discarding them.
const DRAIN_TIME: std::time::Duration = std::time::Duration::from_secs(60);

/// Reads and discards up to `left` body bytes (nothing if more than
/// [`DRAIN_MAX`] are left: the connection is closed instead), stopping at
/// [`DRAIN_TIME`] or when the client stops sending.
fn drain_body(
    req: &mut esp_idf_svc::http::server::Request<&mut EspHttpConnection<'_>>,
    left: usize,
) {
    if left == 0 || left > DRAIN_MAX {
        return;
    }
    let until = std::time::Instant::now() + DRAIN_TIME;
    let mut buf = [0u8; 1024];
    let mut left = left;
    while left > 0 && std::time::Instant::now() < until {
        match req.read(&mut buf[..left.min(1024)]) {
            Ok(n) if n > 0 => left -= n,
            _ => break,
        }
    }
}

/// Asks the server to close this connection once the reply is out.
fn close_after_reply(conn: &mut EspHttpConnection<'_>) {
    if let Ok(raw) = conn.raw_connection() {
        let req = raw.handle();
        // SAFETY: the request handle is live for this handler call; the
        // server closes the session after the handler returns.
        unsafe {
            let fd = esp_idf_svc::sys::httpd_req_to_sockfd(req);
            if fd >= 0 {
                esp_idf_svc::sys::httpd_sess_trigger_close((*req).handle, fd);
            }
        }
    }
}

/// Starts the web UI unless the `webui` setting is off. Call after Wi-Fi
/// and the node are up, from a task with an internal-RAM stack (the main
/// task): it reads NVS. `board` names the board in the page footer.
pub fn start(
    nvs: &EspDefaultNvsPartition,
    cfg: &DeviceConfig,
    feed: StatusFeed,
    board: &'static str,
    ota: Option<Ota>,
) -> anyhow::Result<Option<WebUiServer>> {
    let stored = load(nvs)?;
    if !stored.enabled {
        info!("webui: off (webui = false); turn it on with provision");
        return Ok(None);
    }
    let default_password = stored.admin.is_none();
    // Checks the accelerated password hash and measures it (about a
    // quarter of a second, sliced).
    let kdf = kdf::BoardKdf::start();
    let ui = WebUi::new(
        UiConfig {
            allow_loopback: false,
            can_restart: true,
            board,
            version: env!("CARGO_PKG_VERSION"),
            page_capacity: PSRAM_ALLOC,
        },
        stored.settings,
        stored.admin.as_deref(),
    )
    .with_accounts(stored.accounts);
    let state = Arc::new(Mutex::new(State {
        ui,
        backend: FirmwareBackend {
            nvs: nvs.clone(),
            feed,
            node_number: cfg.node_number.clone(),
            callsign: cfg.callsign.clone(),
            iax_port: cfg.iax_port,
            kdf,
            updater: ota.map(|ota| OtaUpdater { ota }),
        },
    }));
    let conf = Configuration {
        http_port: 80,
        core: Some(Core::Core0),
        task_caps: esp_idf_svc::sys::MALLOC_CAP_SPIRAM | esp_idf_svc::sys::MALLOC_CAP_8BIT,
        stack_size: SERVER_STACK,
        max_open_sockets: MAX_CONNECTIONS,
        max_uri_handlers: 3,
        max_resp_headers: 12,
        lru_purge_enable: true,
        uri_match_wildcard: true,
        ..Configuration::default()
    };
    let mut server = EspHttpServer::new(&conf)?;
    for method in [HttpMethod::Get, HttpMethod::Post, HttpMethod::Head] {
        let st = state.clone();
        server.fn_handler("/*", method, move |req| handle(&st, req))?;
    }
    for code in [
        esp_idf_svc::sys::httpd_err_code_t_HTTPD_404_NOT_FOUND,
        esp_idf_svc::sys::httpd_err_code_t_HTTPD_405_METHOD_NOT_ALLOWED,
    ] {
        // SAFETY: the server handle is live; `unhandled` is a plain
        // function that only touches the request it is given.
        esp_idf_svc::sys::esp!(unsafe {
            esp_idf_svc::sys::httpd_register_err_handler(server.handle(), code, Some(unhandled))
        })?;
    }
    info!(
        "webui: on, port 80, local network only{}",
        if default_password {
            "; WARNING: the admin password is the default, change it"
        } else {
            ""
        }
    );
    sys::log_heap("after web UI start");
    Ok(Some(WebUiServer { _server: server }))
}
