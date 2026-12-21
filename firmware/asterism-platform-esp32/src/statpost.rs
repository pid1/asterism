//! Statpost (issue #21) on a low-priority thread: the node's status reports
//! to the AllStarLink stats service, built and scheduled by
//! `asterism-plugin-statpost` exactly as ASL3's app_rpt does, sent with an
//! HTTP GET (HTTPS when the URL says so, certificates checked with the CA
//! bundle).
//!
//! Started only when the owner turned the `statpost` setting on (off by
//! default: nothing is sent anywhere otherwise). As ASL3 does (app_rpt
//! 3.11.0 and later), a report goes out only while the node is registered;
//! one due while it is not is dropped. The `time` in a report comes from the
//! `Date` of the registration server's replies (the board has no other wall
//! clock), so the first report waits for the first registration reply.
//!
//! The node's links come from the node thread's once-a-second snapshot, so a
//! new link is reported within about a second (ASL3: 0.2 s).
//!
//! Logs the first report sent, the first failure of a run of them (with the
//! HTTP status or the transport error, as app_rpt logs only the first) and
//! the recovery. Reports hold no secret; the log names only the URL without
//! its query.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use asterism_plugin_reg_asl_http::RegState;
use asterism_plugin_statpost::{links, parse_http_date, Config, Statpost, WallClock};
use log::{info, warn};

use crate::https;
use crate::node::NodeStats;
use crate::registration::{NetSignal, Shared as RegShared};
use crate::sys::{now_ms, spawn, StackIn, ThreadSpec};

/// Whole-exchange deadline for one report.
const DEADLINE: Duration = Duration::from_secs(15);
/// Largest reply read (the reply is ignored but its status).
const MAX_BODY: usize = 512;
/// How often the thread looks at the schedule.
const POLL: Duration = Duration::from_millis(200);

/// The board's wall clock, set from HTTP `Date` headers.
pub type Clock = Arc<Mutex<WallClock>>;

/// Sets `clock` from a reply's `Date` header, read at `now_ms`.
pub fn set_clock(clock: &Clock, now_ms: u64, date: Option<&str>) {
    if let Some(t) = date.and_then(parse_http_date) {
        if let Ok(mut c) = clock.lock() {
            c.set(now_ms, t);
        }
    }
}

/// What the thread reads.
pub struct Inputs {
    /// The node thread's published stats (snapshot and statpost totals).
    pub stats: Arc<Mutex<NodeStats>>,
    /// Registration state; `None` when no node password is set (then
    /// nothing is ever sent).
    pub registration: Option<RegShared>,
    /// The wall clock.
    pub clock: Clock,
    /// Whether the network is up.
    pub net: Arc<NetSignal>,
}

/// Starts the statpost thread.
pub fn spawn_thread(cfg: Config, inputs: Inputs) -> anyhow::Result<()> {
    spawn(
        ThreadSpec {
            name: c"statpost",
            core: crate::sys::tls_core(),
            priority: 3,
            // In PSRAM, as registration's: an https:// URL needs a TLS
            // handshake on this stack.
            stack: 12 * 1024,
            stack_in: StackIn::Psram,
        },
        move || run(cfg, inputs),
    )?;
    Ok(())
}

fn registered(r: &Option<RegShared>) -> bool {
    r.as_ref()
        .and_then(|r| r.lock().ok().map(|s| matches!(*s, RegState::Registered(_))))
        .unwrap_or(false)
}

fn run(cfg: Config, inputs: Inputs) {
    crate::sys::share_cpu_with_idle();
    let url = cfg.url().to_string();
    info!(
        "statpost: on; node {} reports its status to {url} every {} s while registered{}",
        cfg.node(),
        cfg.interval_secs(),
        if inputs.registration.is_none() {
            " (no node_password: the node never registers, so nothing will be sent)"
        } else {
            ""
        }
    );
    // Uptime counts from here (the node starts just before); the first
    // report goes out once there is a time and the node is registered.
    let mut sched = Statpost::new(cfg, now_ms());
    let mut sent = 0u64;
    let mut failing = false;
    let mut waiting_logged = false;
    let mut logged_stack = false;
    loop {
        std::thread::sleep(POLL);
        if !inputs.net.up() {
            continue;
        }
        let now = now_ms();
        let Some(unix) = inputs.clock.lock().ok().and_then(|c| c.unix_secs(now)) else {
            // No time yet: wait for the first registration reply.
            continue;
        };
        let (snapshot, counters) = match inputs.stats.lock() {
            Ok(s) => (s.snapshot.clone(), s.statpost),
            Err(_) => continue,
        };
        let Some(snapshot) = snapshot else {
            continue;
        };
        let now_links = links(&snapshot);
        while let Some(p) = sched.poll(now, unix, &now_links, &counters) {
            if !registered(&inputs.registration) {
                if !waiting_logged {
                    info!(
                        "statpost: report {} not sent: the node is not registered (reports wait for registration, as ASL3's do)",
                        p.seqno
                    );
                    waiting_logged = true;
                }
                continue;
            }
            waiting_logged = false;
            match https::get(&p.url, DEADLINE, MAX_BODY) {
                Ok(rep) => {
                    set_clock(&inputs.clock, now_ms(), rep.date.as_deref());
                    if (200..300).contains(&rep.status) {
                        sent += 1;
                        if sent == 1 {
                            info!("statpost: first report sent to {url} (HTTP {})", rep.status);
                        } else if failing {
                            info!("statpost: reports go through again (HTTP {})", rep.status);
                        }
                        failing = false;
                    } else {
                        if !failing {
                            warn!(
                                "statpost: report {} to {url} failed: HTTP {}; logged once until one goes through",
                                p.seqno, rep.status
                            );
                        }
                        failing = true;
                    }
                }
                Err(e) => {
                    if !failing {
                        warn!(
                            "statpost: report {} to {url} failed: {e:#}; logged once until one goes through",
                            p.seqno
                        );
                    }
                    failing = true;
                }
            }
            if !logged_stack {
                logged_stack = true;
                info!(
                    "statpost: least free stack after the first report: {} bytes",
                    crate::sys::stack_free_now()
                );
            }
        }
    }
}
