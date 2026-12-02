//! The firmware upload route, off the HTTP server's task.
//!
//! `esp_http_server` runs every handler on its one task, one request at a
//! time. A 30-second upload streamed inside a handler kept that task busy:
//! the status page waited, and a second upload's connection sat unaccepted
//! (or unread) until the first ended and was then never answered. So the
//! upload route is its own raw handler (registered before the pages'
//! wildcard): it takes the request's headers, hands the request to ESP-IDF's
//! async API (`httpd_req_async_handler_begin`) and returns at once. A worker
//! thread then checks, streams, answers and closes the connection, while the
//! server task goes on serving pages and answering a second upload with
//! 409 "an update is already being uploaded" (before reading its body).
//!
//! The request is checked on the server task first (session, CSRF, the
//! password gate, size, another update running or pending: none of it
//! needs the body). A refused request is answered there and its connection
//! is shut for reading and closed, so nothing is left for the server to
//! read. That matters: when a handler returns with body bytes unread,
//! ESP-IDF's `httpd_req_delete` reads and discards them on the server task,
//! 32 bytes per `recv` (`CONFIG_HTTPD_PURGE_BUF_LEN`), until the declared
//! length has arrived. A refused 1.8 MB upload from a fast LAN client kept
//! the server task (priority 5, CPU 0) busy long enough to starve IDLE0 and
//! trip the task watchdog; an unauthenticated client could do it.
//!
//! Only an accepted upload goes to the worker: at most [`MAX_WORKERS`] (one)
//! at a time, more are answered 503 on the spot. The worker has a PSRAM
//! stack (it never touches flash: the `ota` thread writes the slot), so the
//! internal RAM it costs is its task control block (about 350 B) and the
//! async copy of the request (about 1 KB), freed when it ends. When the
//! upload stops early (refused manifest, failure), the worker answers, then
//! reads at most [`DRAIN_BYTES`] more or for [`DRAIN_TIME`] (blocking
//! reads, each with the server's 5 s timeout), then shuts the connection for
//! reading and closes it. That is enough for the data already in flight
//! from a browser, so the answer arrives before the connection closes; a
//! client that keeps sending past it sees the connection reset after the
//! answer.

use std::ffi::{CStr, CString};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use asterism_platform_esp32::sys::{self as psys, StackIn, ThreadSpec};
use asterism_plugin_webui::update::{run_upload, UpdateError, UploadOutcome};
use asterism_plugin_webui::{Method, Request, Response};
use esp_idf_svc::hal::cpu::Core;
use esp_idf_svc::sys;
use log::{info, warn};

use crate::State;

/// Upload workers at once: one accepted upload.
pub const MAX_WORKERS: usize = 1;
/// A worker's stack (PSRAM): the request checks, JSON and the read loop.
const WORKER_STACK: usize = 10 * 1024;
/// Most body bytes a worker reads and discards after answering an upload
/// that stopped early: about one TCP window, what a client already has in
/// flight when the answer goes out.
pub const DRAIN_BYTES: usize = 64 * 1024;
/// Longest a worker spends on that.
pub const DRAIN_TIME: Duration = Duration::from_secs(2);

static WORKERS: AtomicUsize = AtomicUsize::new(0);

/// The path the raw handler is registered for.
pub const PATH: &CStr = c"/firmware/upload";

/// An async request copy, owned by one worker until it calls
/// `httpd_req_async_handler_complete`.
struct AsyncReq(*mut sys::httpd_req_t);
// SAFETY: ESP-IDF's async request API exists to hand a request to another
// task; only the one worker uses it until it completes it.
unsafe impl Send for AsyncReq {}

/// What the worker needs from the request line and headers.
struct Head {
    target: String,
    source: IpAddr,
    host: Option<String>,
    cookie: Option<String>,
    origin: Option<String>,
    csrf: Option<String>,
    length: usize,
}

fn header(req: *mut sys::httpd_req_t, name: &CStr) -> Option<String> {
    // SAFETY: `req` is live for this call; ESP-IDF copies into `buf`.
    unsafe {
        let len = sys::httpd_req_get_hdr_value_len(req, name.as_ptr());
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u8; len + 1];
        let r = sys::httpd_req_get_hdr_value_str(
            req,
            name.as_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
        );
        if r != sys::ESP_OK {
            return None;
        }
        buf.truncate(len);
        String::from_utf8(buf).ok()
    }
}

/// The client's address (as the pages' handler reads it).
fn peer(req: *mut sys::httpd_req_t) -> Option<IpAddr> {
    // SAFETY: the request is live; lwIP writes at most `len` bytes.
    unsafe {
        let fd = sys::httpd_req_to_sockfd(req);
        if fd < 0 {
            return None;
        }
        let mut ss = [0u32; 8];
        let mut len = core::mem::size_of_val(&ss) as sys::socklen_t;
        if sys::lwip_getpeername(fd, ss.as_mut_ptr().cast(), &mut len) != 0 {
            return None;
        }
        let mut b = [0u8; 32];
        for (chunk, w) in b.chunks_mut(4).zip(ss.iter()) {
            chunk.copy_from_slice(&w.to_ne_bytes());
        }
        match b[1] {
            2 => Some(IpAddr::V4(Ipv4Addr::new(b[4], b[5], b[6], b[7]))),
            10 => {
                let mut a = [0u8; 16];
                a.copy_from_slice(&b[8..24]);
                let v6 = Ipv6Addr::from(a);
                Some(v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4))
            }
            _ => None,
        }
    }
}

/// Sends `resp` on `req` (with `Connection: close`). Strings passed to
/// ESP-IDF stay alive until the send.
fn send(req: *mut sys::httpd_req_t, resp: &Response) -> Result<(), i32> {
    let status = CString::new(format!("{} {}", resp.status, resp.reason())).unwrap_or_default();
    let ctype = CString::new(resp.content_type).unwrap_or_default();
    let mut owned: Vec<(CString, CString)> = vec![(c"Connection".into(), c"close".into())];
    for (k, v) in &resp.headers {
        if let (Ok(k), Ok(v)) = (CString::new(*k), CString::new(v.as_str())) {
            owned.push((k, v));
        }
    }
    let body = resp.body();
    // SAFETY: every pointer stays valid until httpd_resp_send returns.
    unsafe {
        sys::httpd_resp_set_status(req, status.as_ptr());
        sys::httpd_resp_set_type(req, ctype.as_ptr());
        for (k, v) in &owned {
            sys::httpd_resp_set_hdr(req, k.as_ptr(), v.as_ptr());
        }
        let r = sys::httpd_resp_send(req, body.as_ptr().cast(), body.len() as isize);
        if r == sys::ESP_OK {
            Ok(())
        } else {
            Err(r)
        }
    }
}

/// A short JSON reply for a request no worker takes.
fn busy_reply(req: *mut sys::httpd_req_t, status: &CStr, msg: &str) {
    let body = format!("{{\"ok\":false,\"message\":{msg:?},\"needs\":null,\"version\":null}}");
    // SAFETY: as in `send`.
    unsafe {
        sys::httpd_resp_set_status(req, status.as_ptr());
        sys::httpd_resp_set_type(req, c"application/json".as_ptr());
        sys::httpd_resp_set_hdr(req, c"Connection".as_ptr(), c"close".as_ptr());
        sys::httpd_resp_send(req, body.as_ptr().cast(), body.len() as isize);
        close(req);
    }
}

/// Ends the connection after the reply: shut for reading (lwIP then
/// discards whatever else arrives and `recv` returns 0, so ESP-IDF's
/// leftover-body purge stops at once instead of reading the rest 32 bytes at
/// a time), then the server closes it.
fn close(req: *mut sys::httpd_req_t) {
    // SAFETY: the request is live; the close is queued to the server task.
    unsafe {
        let fd = sys::httpd_req_to_sockfd(req);
        if fd >= 0 {
            sys::lwip_shutdown(fd, sys::SHUT_RD as i32);
            sys::httpd_sess_trigger_close((*req).handle, fd);
        }
    }
}

/// Ends a connection whose request body will not be read (for the pages'
/// handler too).
pub(crate) fn end_unread(req: *mut sys::httpd_req_t) {
    close(req);
}

/// Answers on the server task and ends the connection: nothing is read.
fn refuse_now(req: *mut sys::httpd_req_t, resp: &Response, started: Instant) {
    if let Err(e) = send(req, resp) {
        warn!("webui: firmware upload reply not sent (error {e})");
    }
    close(req);
    info!(
        "webui: firmware upload refused {} after {} ms, body not read",
        resp.status,
        started.elapsed().as_millis()
    );
}

/// Reads up to `buf.len()` body bytes; `None` on error, timeout or end.
fn recv(req: *mut sys::httpd_req_t, buf: &mut [u8]) -> Option<usize> {
    // SAFETY: writes at most buf.len() bytes into buf.
    let n = unsafe { sys::httpd_req_recv(req, buf.as_mut_ptr().cast(), buf.len()) };
    (n >= 0).then_some(n as usize)
}

/// The raw handler for POST [`PATH`]. `user_ctx` is a leaked
/// `Arc<Mutex<State>>` (the server lives as long as the firmware).
pub unsafe extern "C" fn entry(req: *mut sys::httpd_req_t) -> sys::esp_err_t {
    // SAFETY: user_ctx was set from Arc::into_raw at registration and is
    // never freed.
    let state: Arc<Mutex<State>> = unsafe {
        let p = (*req).user_ctx as *const Mutex<State>;
        Arc::increment_strong_count(p);
        Arc::from_raw(p)
    };
    let Some(source) = peer(req) else {
        busy_reply(
            req,
            c"400 Bad Request",
            "Could not read the client's address.",
        );
        return sys::ESP_OK;
    };
    // SAFETY: `uri` is a NUL-terminated array in the live request.
    let target = unsafe { CStr::from_ptr((*req).uri.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    let head = Head {
        target,
        source,
        host: header(req, c"Host"),
        cookie: header(req, c"Cookie"),
        origin: header(req, c"Origin"),
        csrf: header(req, c"X-CSRF-Token"),
        // SAFETY: plain field of the live request.
        length: unsafe { (*req).content_len },
    };
    let started = Instant::now();
    // Checked here, on the server task: none of it needs the body.
    let declared = (head.length > 0).then_some(head.length as u64);
    let authorized = match state.lock() {
        Ok(mut guard) => {
            let State { ui, backend } = &mut *guard;
            let r = Request {
                method: Method::Post,
                target: &head.target,
                source: head.source,
                host: head.host.as_deref(),
                cookie: head.cookie.as_deref(),
                origin: head.origin.as_deref(),
                body: &[],
            };
            ui.authorize_upload(&r, head.csrf.as_deref(), declared, backend)
                .map(|g| (g, backend.updater.clone()))
        }
        Err(_) => {
            busy_reply(
                req,
                c"500 Internal Server Error",
                "Not installed: the web UI failed.",
            );
            return sys::ESP_OK;
        }
    };
    let (grant, updater) = match authorized {
        Ok(ok) => ok,
        Err(resp) => {
            refuse_now(req, &resp, started);
            return sys::ESP_OK;
        }
    };
    if WORKERS.fetch_add(1, Ordering::AcqRel) >= MAX_WORKERS {
        WORKERS.fetch_sub(1, Ordering::AcqRel);
        warn!("webui: firmware upload refused: an upload is already being handled");
        busy_reply(
            req,
            c"409 Conflict",
            "Not installed: an update is already being uploaded. Wait for it to finish, then try again.",
        );
        return sys::ESP_OK;
    }
    let mut copy: *mut sys::httpd_req_t = core::ptr::null_mut();
    // SAFETY: `req` is live; ESP-IDF allocates the copy.
    if unsafe { sys::httpd_req_async_handler_begin(req, &mut copy) } != sys::ESP_OK {
        WORKERS.fetch_sub(1, Ordering::AcqRel);
        busy_reply(
            req,
            c"503 Service Unavailable",
            "Not installed: out of memory for the upload.",
        );
        return sys::ESP_OK;
    }
    let job = AsyncReq(copy);
    let spawned = psys::spawn(
        ThreadSpec {
            name: c"webui-upload",
            core: Core::Core0,
            priority: 5,
            stack: WORKER_STACK,
            stack_in: StackIn::Psram,
        },
        move || {
            let job = job;
            work(&state, job.0, head, grant, updater, started);
            // SAFETY: the worker owns the copy and is done with it.
            unsafe { sys::httpd_req_async_handler_complete(job.0) };
            WORKERS.fetch_sub(1, Ordering::AcqRel);
        },
    );
    if let Err(e) = spawned {
        warn!("webui: no upload worker ({e})");
        WORKERS.fetch_sub(1, Ordering::AcqRel);
        busy_reply(
            copy,
            c"503 Service Unavailable",
            "Not installed: the node could not start the upload.",
        );
        // SAFETY: the copy was never handed to a worker.
        unsafe { sys::httpd_req_async_handler_complete(copy) };
    }
    sys::ESP_OK
}

/// One accepted upload, on a worker: streamed into the update service,
/// answered as soon as the outcome is known; if it stopped early, a little of
/// the unread body is discarded (bounded) before the connection is ended.
fn work(
    state: &Mutex<State>,
    req: *mut sys::httpd_req_t,
    head: Head,
    grant: asterism_plugin_webui::update::UploadGrant,
    updater: Option<crate::OtaUpdater>,
    started: Instant,
) {
    let mut taken = 0usize;
    let outcome = match updater {
        Some(updater) => {
            let mut buf = vec![0u8; crate::PSRAM_ALLOC];
            let mut read = |b: &mut [u8]| {
                let n = recv(req, b);
                taken += n.unwrap_or(0);
                n
            };
            run_upload(&updater, &grant, &mut buf, &mut read)
        }
        None => UploadOutcome::Failed(UpdateError::new("this build cannot update itself")),
    };
    info!(
        "webui: firmware upload: {outcome:?} after {} ms, {taken} of {} body bytes read",
        started.elapsed().as_millis(),
        head.length
    );
    let resp = match state.lock() {
        Ok(guard) => guard.ui.upload_response(&outcome),
        Err(_) => {
            busy_reply(
                req,
                c"500 Internal Server Error",
                "Not installed: the web UI failed.",
            );
            return;
        }
    };
    // The answer first: a client that reads while it sends sees it at once.
    if let Err(e) = send(req, &resp) {
        warn!("webui: firmware upload reply not sent (error {e})");
    }
    // Then at most one window of what is still in flight, with blocking
    // reads, so the connection does not close under the answer.
    let mut left = head.length.saturating_sub(taken).min(DRAIN_BYTES);
    let until = Instant::now() + DRAIN_TIME;
    let mut buf = [0u8; 1024];
    while left > 0 && Instant::now() < until {
        match recv(req, &mut buf[..left.min(1024)]) {
            Some(n) if n > 0 => left -= n,
            _ => break,
        }
    }
    close(req);
    info!(
        "webui: firmware upload answered {} after {} ms",
        resp.status,
        started.elapsed().as_millis()
    );
}
