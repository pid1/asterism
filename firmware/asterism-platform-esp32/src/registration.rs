//! AllStarLink HTTPS registration on a low-priority thread on core 0. The
//! request body, reply parsing and retry timing come from
//! `asterism-plugin-reg-asl-http`; this module does the POST and logs.
//!
//! Logs one line per state change (with the server-perceived address), and
//! the layout of the server's reply (member names and types, never values)
//! on first contact and whenever it changes. The password and request body
//! are never logged.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use asterism_plugin_auth_asl_node::OwnPublicIp;
use asterism_plugin_reg_asl_http::{
    parse_response, response_shape, FailReason, RegState, Registration, Scheduler, REGISTER_URL,
};
use log::{info, warn};

use crate::https;
use crate::sys::{self, now_ms, spawn, StackIn, ThreadSpec};

/// Whole-exchange deadline for one registration.
// 30 s: under heavy call audio the Wi-Fi link is busy and the reply can take
// a while (#101); a refresh is due only every few minutes.
const DEADLINE: Duration = Duration::from_secs(30);
/// Largest reply read.
const MAX_BODY: usize = 4096;

/// Shared view of the registration state, for status lines.
pub type Shared = Arc<Mutex<RegState>>;

/// Starts the registration thread. Each successful registration stores
/// the server-perceived address in `own_public` (for the `asl-node`
/// plugin's same-NAT rule); a failure keeps the last one.
pub fn spawn_thread(reg: Registration, own_public: Arc<OwnPublicIp>) -> anyhow::Result<Shared> {
    let shared: Shared = Arc::new(Mutex::new(RegState::Unregistered));
    let out = shared.clone();
    spawn(
        ThreadSpec {
            name: c"asl-register",
            core: crate::sys::tls_core(),
            priority: 4,
            // In PSRAM; about 4.3 KB used of 12 KB (TLS handshake included).
            stack: 12 * 1024,
            stack_in: StackIn::Psram,
        },
        move || run(reg, out, own_public),
    )?;
    Ok(shared)
}

fn run(reg: Registration, shared: Shared, own_public: Arc<OwnPublicIp>) {
    crate::sys::share_cpu_with_idle();
    let mut sched = Scheduler::new();
    let mut last_shape: Option<String> = None;
    info!(
        "registration: node {} port {} to {REGISTER_URL} every refresh (default 60 s)",
        reg.node(),
        reg.port()
    );
    loop {
        let now = now_ms();
        if !sched.is_due(now) {
            let wait = (sched.next_attempt_ms() - now).min(1_000);
            std::thread::sleep(Duration::from_millis(wait));
            continue;
        }
        let body = reg.body();
        let result = https::post_json(REGISTER_URL, body.as_bytes(), DEADLINE, MAX_BODY);
        drop(body);
        let outcome = match result {
            Ok(rep) => {
                let shape = response_shape(&rep.body);
                if last_shape.as_deref() != Some(shape.as_str()) {
                    info!(
                        "registration: server reply HTTP {}, {} bytes{}, layout {shape}",
                        rep.status,
                        rep.body.len(),
                        if rep.truncated { " (truncated)" } else { "" }
                    );
                    last_shape = Some(shape);
                }
                parse_response(rep.status, &rep.body).map_err(FailReason::Response)
            }
            Err(e) => Err(FailReason::Transport(format!("{e:#}"))),
        };
        let now = now_ms();
        let changed = sched.record(now, outcome);
        let next_in = sched.next_attempt_ms().saturating_sub(now) / 1000;
        match sched.state() {
            RegState::Registered(p) if changed => info!(
                "registration: registered node {}; server sees {}:{} refresh {} (next in {next_in} s)",
                reg.node(),
                p.ip,
                p.port.map_or_else(|| "?".to_string(), |v| v.to_string()),
                p.refresh_secs
                    .map_or_else(|| "absent".to_string(), |v| format!("{v} s")),
            ),
            RegState::Failed(r) => warn!(
                "registration: failed ({r}); {} failure(s) in a row, retry in {next_in} s",
                sched.consecutive_failures()
            ),
            _ => {}
        }
        if let RegState::Registered(p) = sched.state() {
            own_public.set(Some(p.ip));
        }
        if let Ok(mut s) = shared.lock() {
            *s = sched.state().clone();
        }
        sys::record_stack_high_water(sys::StackSlot::Register);
    }
}

/// One short description of a state, for status lines.
pub fn describe(state: &RegState) -> String {
    match state {
        RegState::Unregistered => "not yet registered".into(),
        RegState::Registered(p) => format!(
            "registered, server sees {}:{}",
            p.ip,
            p.port.map_or_else(|| "?".to_string(), |v| v.to_string())
        ),
        RegState::Failed(r) => format!("failed ({r})"),
    }
}
