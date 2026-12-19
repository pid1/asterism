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

/// What the registration thread knows of the network, set by the main
/// loop after each Wi-Fi check: whether there is an address, and a count
/// bumped each time one is (re)gained or changes.
#[derive(Default)]
pub struct NetSignal {
    up: std::sync::atomic::AtomicBool,
    generation: std::sync::atomic::AtomicU32,
    /// The station's address and its gateway while connected.
    link: Mutex<Option<(std::net::Ipv4Addr, std::net::Ipv4Addr)>>,
}

impl NetSignal {
    /// A signal for a network that is `up` now.
    pub fn new(up: bool) -> Self {
        let s = NetSignal::default();
        s.up.store(up, std::sync::atomic::Ordering::Relaxed);
        s
    }

    /// The address went from `old` to `new` (either may be none).
    pub fn update(&self, old: Option<std::net::Ipv4Addr>, new: Option<std::net::Ipv4Addr>) {
        use std::sync::atomic::Ordering::Relaxed;
        self.up.store(new.is_some(), Relaxed);
        if new.is_some() && new != old {
            self.generation.fetch_add(1, Relaxed);
        }
    }

    pub(crate) fn up(&self) -> bool {
        self.up.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Changes each time an address is (re)gained or changes.
    pub fn generation(&self) -> u32 {
        self.generation.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Records the station's address and gateway (`None` while there is no
    /// network), for the port mapping thread.
    pub fn set_link(&self, link: Option<(std::net::Ipv4Addr, std::net::Ipv4Addr)>) {
        if let Ok(mut l) = self.link.lock() {
            *l = link;
        }
    }

    /// The station's address and gateway, if connected.
    pub fn link(&self) -> Option<(std::net::Ipv4Addr, std::net::Ipv4Addr)> {
        self.link.lock().ok().and_then(|l| *l)
    }
}

/// Starts the registration thread. Each successful registration stores
/// the server-perceived address in `own_public` (for the `asl-node`
/// plugin's same-NAT rule); a failure keeps the last one. Each reply's
/// `Date` sets `clock` (statpost's wall clock).
pub fn spawn_thread(
    reg: Registration,
    own_public: Arc<OwnPublicIp>,
    net: Arc<NetSignal>,
    clock: crate::statpost::Clock,
) -> anyhow::Result<Shared> {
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
        move || run(reg, out, own_public, net, clock),
    )?;
    Ok(shared)
}

fn run(
    reg: Registration,
    shared: Shared,
    own_public: Arc<OwnPublicIp>,
    net: Arc<NetSignal>,
    clock: crate::statpost::Clock,
) {
    crate::sys::share_cpu_with_idle();
    let mut sched = Scheduler::new();
    let mut seen_generation = net.generation();
    let mut last_shape: Option<String> = None;
    info!(
        "registration: node {} port {} to {REGISTER_URL} every refresh (default 60 s)",
        reg.node(),
        reg.port()
    );
    loop {
        let now = now_ms();
        // Back on the network (or a new address): register now, with the
        // retry delay reset. Off it: do not try, so the outage does not
        // pile up backoff.
        let generation = net.generation();
        if generation != seen_generation {
            seen_generation = generation;
            if sched.attempts() > 0 {
                info!("registration: network back; registering now");
                sched.network_back(now);
            }
        }
        if !net.up() {
            std::thread::sleep(Duration::from_millis(1_000));
            continue;
        }
        if !sched.is_due(now) {
            let wait = (sched.next_attempt_ms() - now).min(1_000);
            std::thread::sleep(Duration::from_millis(wait));
            continue;
        }
        let body = reg.body();
        let result = https::post_json(REGISTER_URL, body.as_bytes(), DEADLINE, MAX_BODY);
        // The reply's `Date`: statpost's clock, set once the state is
        // published (so its first report finds the node registered).
        let mut date = None;
        drop(body);
        let outcome = match result {
            Ok(rep) => {
                date = rep.date.clone();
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
        crate::statpost::set_clock(&clock, now, date.as_deref());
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
