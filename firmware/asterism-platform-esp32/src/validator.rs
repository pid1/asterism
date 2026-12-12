//! The second check for `allstar-public` (web-transceiver style) logins:
//! HTTPS GET of ASL's validation endpoint on a low-priority thread on core 0.
//! The node thread sends requests and polls results over bounded channels
//! and never waits.
//!
//! The token is in the URL, so neither is ever logged.

use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::time::Duration;

use asterism_core::AuthTicket;
use asterism_plugin_auth_asl_public as asl_public;

use crate::https;
use crate::sys::{self, spawn, StackIn, ThreadSpec};

/// Whole-exchange deadline for one validation.
pub const DEADLINE: Duration = Duration::from_secs(5);
/// Requests queued at once; more are rejected immediately.
pub const QUEUE: usize = 4;
/// Largest reply read.
const MAX_BODY: usize = 1024;

/// One check to make.
pub struct Request {
    /// Ticket to resolve.
    pub ticket: AuthTicket,
    /// The caller's token (secret).
    pub token: String,
    /// The callsign the caller claimed.
    pub callsign: String,
}

/// A finished check.
pub struct Outcome {
    /// Ticket to resolve.
    pub ticket: AuthTicket,
    /// The callsign the caller claimed.
    pub callsign: String,
    /// The service's reply body, or why there is none (no secrets).
    pub reply: Result<String, String>,
}

/// Channels to the validator thread.
pub struct Validator {
    requests: SyncSender<Request>,
    results: Receiver<Outcome>,
}

impl Validator {
    /// Starts the thread.
    pub fn spawn() -> anyhow::Result<Self> {
        let (req_tx, req_rx) = sync_channel::<Request>(QUEUE);
        let (res_tx, res_rx) = sync_channel::<Outcome>(QUEUE);
        spawn(
            ThreadSpec {
                name: c"asl-validate",
                core: crate::sys::tls_core(),
                priority: 5,
                stack: 12 * 1024,
                stack_in: StackIn::Psram,
            },
            move || {
                crate::sys::share_cpu_with_idle();
                for r in req_rx {
                    let url = asl_public::validate_url(&r.token, &r.callsign);
                    let reply = match https::get(&url, DEADLINE, MAX_BODY) {
                        Ok(rep) if (200..300).contains(&rep.status) => {
                            Ok(String::from_utf8_lossy(&rep.body).into_owned())
                        }
                        Ok(rep) => Err(format!("HTTP status {}", rep.status)),
                        Err(e) => Err(format!("{e:#}")),
                    };
                    drop(url);
                    sys::record_stack_high_water(sys::StackSlot::Validate);
                    let out = Outcome {
                        ticket: r.ticket,
                        callsign: r.callsign,
                        reply,
                    };
                    if res_tx.send(out).is_err() {
                        break;
                    }
                }
            },
        )?;
        Ok(Validator {
            requests: req_tx,
            results: res_rx,
        })
    }

    /// Queues a check; false if the queue is full (reject the caller).
    pub fn try_submit(&self, r: Request) -> bool {
        match self.requests.try_send(r) {
            Ok(()) => true,
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => false,
        }
    }

    /// A finished check, if any.
    pub fn try_result(&self) -> Option<Outcome> {
        self.results.try_recv().ok()
    }
}
