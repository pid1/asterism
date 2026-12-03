//! # asterism-maintenance
//!
//! One maintenance activity at a time: a firmware update, a Bluetooth
//! onboarding window or a settings save. Each writes flash and needs a
//! stack in internal RAM; together they would not fit the node's RAM
//! budget, and none of them should run while someone is talking.
//!
//! - [`Lock::try_begin`] takes the lock for an [`Activity`], or says why
//!   not ([`Busy`]). The [`Guard`] it returns releases the lock when
//!   dropped.
//! - An update or an onboarding window ([`Activity::refuses_calls`]) also
//!   needs the node to be idle: no call, link or call setup. The lock asks
//!   the node thread to refuse new inbound calls and outbound links, waits
//!   until the node thread has done so, and only then checks that nothing
//!   is up. So no call can slip in between the check and the activity; if
//!   something is up, the refusal is lifted again and the caller gets
//!   [`Busy::CallUp`].
//! - A settings save only excludes the other two; it may run during a call
//!   (it pauses the node for a moment, as before).
//! - The node thread calls [`Lock::node_sync`] once per tick.
//!
//! No allocation, no blocking primitive of its own: the caller passes how
//! to wait (a short sleep on a board). `no_std`, so it is tested on the
//! host with real threads.

#![no_std]

use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};

/// What holds the lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Activity {
    /// A firmware update (upload, fetch, unattended or `ota_url`).
    Update = 1,
    /// A Bluetooth onboarding window, from opening to closing (an apply
    /// included).
    Onboarding = 2,
    /// A web UI settings or admin-password save.
    SettingsSave = 3,
}

impl Activity {
    fn from_u8(v: u8) -> Option<Activity> {
        match v {
            1 => Some(Activity::Update),
            2 => Some(Activity::Onboarding),
            3 => Some(Activity::SettingsSave),
            _ => None,
        }
    }

    /// True if the node must be idle to start it, and refuses new calls
    /// and links while it runs.
    pub fn refuses_calls(self) -> bool {
        matches!(self, Activity::Update | Activity::Onboarding)
    }

    /// In words, for messages: "a firmware update".
    pub fn describe(self) -> &'static str {
        match self {
            Activity::Update => "a firmware update",
            Activity::Onboarding => "a Bluetooth onboarding window",
            Activity::SettingsSave => "a settings save",
        }
    }
}

/// Why [`Lock::try_begin`] refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Busy {
    /// Another activity holds the lock.
    Other(Activity),
    /// A call, link or call setup is up.
    CallUp,
    /// The node thread did not confirm in time that it refuses new calls.
    NodeNotResponding,
}

impl fmt::Display for Busy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Busy::Other(a) => write!(f, "{} is in progress; try again when it ends", a.describe()),
            Busy::CallUp => f.write_str("a call or link is up; try again when the node is idle"),
            Busy::NodeNotResponding => f.write_str("the node did not respond; try again"),
        }
    }
}

/// The lock. One per board, normally a `static`.
pub struct Lock {
    held: AtomicU8,
    refuse: AtomicBool,
    request: AtomicU32,
    ack: AtomicU32,
    active: AtomicU32,
    node_running: AtomicBool,
}

impl Default for Lock {
    fn default() -> Self {
        Self::new()
    }
}

/// Held while an activity runs; dropping it ends the activity (and lifts
/// the refusal of new calls).
#[must_use = "the activity ends when the guard is dropped"]
pub struct Guard<'a> {
    lock: &'a Lock,
    what: Activity,
}

impl Guard<'_> {
    /// The activity this guard holds.
    pub fn activity(&self) -> Activity {
        self.what
    }
}

impl fmt::Debug for Guard<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Guard").field(&self.what).finish()
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        self.lock.release(self.what);
    }
}

impl Lock {
    /// A free lock.
    pub const fn new() -> Lock {
        Lock {
            held: AtomicU8::new(0),
            refuse: AtomicBool::new(false),
            request: AtomicU32::new(0),
            ack: AtomicU32::new(0),
            active: AtomicU32::new(0),
            node_running: AtomicBool::new(false),
        }
    }

    /// Takes the lock for `what`. For an update or onboarding window it
    /// first has the node refuse new calls and links, calling `wait`
    /// between checks (at most `max_waits` times) until the node thread
    /// confirms, then requires that no call, link or call setup is up.
    /// Before the node thread has run (a board that is not set up), the
    /// node counts as idle.
    pub fn try_begin(
        &self,
        what: Activity,
        mut wait: impl FnMut(),
        max_waits: u32,
    ) -> Result<Guard<'_>, Busy> {
        if let Err(other) =
            self.held
                .compare_exchange(0, what as u8, Ordering::AcqRel, Ordering::Acquire)
        {
            return Err(Busy::Other(
                Activity::from_u8(other).unwrap_or(Activity::Update),
            ));
        }
        let guard = Guard { lock: self, what };
        if !what.refuses_calls() {
            return Ok(guard);
        }
        self.refuse.store(true, Ordering::Release);
        let wanted = self.request.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        if self.node_running.load(Ordering::Acquire) {
            let mut waits = 0;
            while self.ack.load(Ordering::Acquire).wrapping_sub(wanted) > u32::MAX / 2 {
                if waits >= max_waits {
                    return Err(Busy::NodeNotResponding); // the guard lifts it
                }
                wait();
                waits += 1;
            }
            if self.active.load(Ordering::Acquire) > 0 {
                return Err(Busy::CallUp);
            }
        }
        Ok(guard)
    }

    /// What holds the lock now.
    pub fn current(&self) -> Option<Activity> {
        Activity::from_u8(self.held.load(Ordering::Acquire))
    }

    /// True while new calls and links are being refused.
    pub fn refusing_calls(&self) -> bool {
        self.refuse.load(Ordering::Acquire)
    }

    /// True if the node thread's last report (at most one tick old) had a
    /// call, link or call setup up. False before the node thread runs.
    pub fn calls_up(&self) -> bool {
        self.node_running.load(Ordering::Acquire) && self.active.load(Ordering::Acquire) > 0
    }

    /// For the node thread, once per tick: `apply` gets whether the node
    /// must refuse new calls and links, applies it, and returns how many
    /// calls, links and call setups are up after that.
    pub fn node_sync(&self, apply: impl FnOnce(bool) -> u32) {
        self.node_running.store(true, Ordering::Release);
        let request = self.request.load(Ordering::Acquire);
        let refuse = self.refuse.load(Ordering::Acquire);
        let active = apply(refuse);
        self.active.store(active, Ordering::Release);
        self.ack.store(request, Ordering::Release);
    }

    /// For the node thread when it stops: the node counts as idle again.
    pub fn node_stopped(&self) {
        self.node_running.store(false, Ordering::Release);
    }

    fn release(&self, what: Activity) {
        if what.refuses_calls() {
            self.refuse.store(false, Ordering::Release);
        }
        let _ = self
            .held
            .compare_exchange(what as u8, 0, Ordering::AcqRel, Ordering::Acquire);
    }
}

#[cfg(test)]
mod tests;
