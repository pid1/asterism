//! The board's one maintenance lock (`asterism-maintenance`): a firmware
//! update, a Bluetooth onboarding window or a web UI settings save, one at
//! a time. An update or a window also needs the node idle and makes it
//! refuse new calls and links until it ends; the node thread applies that
//! every tick ([`LOCK`]'s `node_sync`).
//!
//! Use [`begin`] from any thread but the node thread, and keep the
//! [`Guard`] for as long as the activity runs.

use std::time::Duration;

pub use asterism_maintenance::{Activity, Busy, Guard, Lock};
use log::info;

/// The lock. The node thread syncs with it once per tick.
pub static LOCK: Lock = Lock::new();

/// How long [`begin`] waits for the node thread to confirm (it ticks every
/// 20 ms): 200 waits of 5 ms.
const WAIT: Duration = Duration::from_millis(5);
const MAX_WAITS: u32 = 200;

/// Starts `what`, or says why it cannot start now. Logs either way.
pub fn begin(what: Activity) -> Result<Guard<'static>, Busy> {
    let r = LOCK.try_begin(what, || std::thread::sleep(WAIT), MAX_WAITS);
    match &r {
        Ok(_) if what.refuses_calls() => info!(
            "maintenance: {} started; new calls and links are refused until it ends",
            what.describe()
        ),
        Ok(_) => {}
        Err(b) => info!("maintenance: {} not started: {b}", what.describe()),
    }
    r
}

/// What holds the lock now.
pub fn current() -> Option<Activity> {
    LOCK.current()
}
