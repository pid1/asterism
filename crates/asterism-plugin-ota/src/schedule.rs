//! When the opt-in daily auto-update check runs.
//!
//! Off by default. When the owner turns it on, the first check comes 15 to
//! 75 minutes after boot (never right at boot, so a board that keeps
//! restarting does not keep fetching), then about every 24 hours with up to
//! an hour of random jitter either way, so boards do not all ask GitHub at
//! the same moment. A check that finds a call up is put off by 10 to 20
//! minutes; one that fails is retried after 1 to 2 hours.
//!
//! The platform calls [`AutoSchedule::due`] about once a second and must
//! also check, right before it starts and while it runs, that no call is
//! up ([`may_start_unattended`]).

/// Milliseconds in a minute.
const MIN: u64 = 60 * 1000;
/// Milliseconds in an hour.
const HOUR: u64 = 60 * MIN;
/// The check interval.
pub const DAY_MS: u64 = 24 * HOUR;

/// `lo + (random % span)`.
fn jitter(lo: u64, span: u64, random: u32) -> u64 {
    lo + u64::from(random) % span.max(1)
}

/// The auto-update timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoSchedule {
    next_ms: u64,
}

impl AutoSchedule {
    /// The first check, 15 to 75 minutes after `now_ms`.
    pub fn new(now_ms: u64, random: u32) -> AutoSchedule {
        AutoSchedule {
            next_ms: now_ms + jitter(15 * MIN, HOUR, random),
        }
    }

    /// When the next check is due (ms since boot).
    pub fn next_ms(&self) -> u64 {
        self.next_ms
    }

    /// True once the check is due.
    pub fn due(&self, now_ms: u64) -> bool {
        now_ms >= self.next_ms
    }

    /// A check ran (whatever it found): the next one in 23 to 25 hours.
    pub fn checked(&mut self, now_ms: u64, random: u32) {
        self.next_ms = now_ms + jitter(DAY_MS - HOUR, 2 * HOUR, random);
    }

    /// A call was up: try again in 10 to 20 minutes.
    pub fn busy(&mut self, now_ms: u64, random: u32) {
        self.next_ms = now_ms + jitter(10 * MIN, 10 * MIN, random);
    }

    /// The check failed (network, server): try again in 1 to 2 hours.
    pub fn failed(&mut self, now_ms: u64, random: u32) {
        self.next_ms = now_ms + jitter(HOUR, HOUR, random);
    }
}

/// Whether an unattended check may start (and, during it, continue): the
/// owner turned it on, it is due, no update is running, and no call, link
/// or call setup is in progress.
pub fn may_start_unattended(enabled: bool, due: bool, busy: bool, calls_up: bool) -> bool {
    enabled && due && !busy && !calls_up
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_check_is_15_to_75_minutes_after_boot() {
        for r in [0u32, 1, 12345, u32::MAX] {
            let s = AutoSchedule::new(1000, r);
            assert!(s.next_ms() >= 1000 + 15 * MIN);
            assert!(s.next_ms() < 1000 + 75 * MIN);
            assert!(!s.due(1000));
        }
    }

    #[test]
    fn daily_with_jitter() {
        for r in [0u32, 7, 99_999, u32::MAX] {
            let mut s = AutoSchedule::new(0, r);
            s.checked(10 * HOUR, r);
            let d = s.next_ms() - 10 * HOUR;
            assert!((23 * HOUR..25 * HOUR).contains(&d), "{d}");
        }
    }

    #[test]
    fn busy_and_failed_back_off() {
        let mut s = AutoSchedule::new(0, 0);
        s.busy(HOUR, 3);
        assert!((HOUR + 10 * MIN..HOUR + 20 * MIN).contains(&s.next_ms()));
        s.failed(HOUR, 3);
        assert!((2 * HOUR..3 * HOUR).contains(&s.next_ms()));
    }

    #[test]
    fn never_while_a_call_is_up_or_when_off() {
        assert!(may_start_unattended(true, true, false, false));
        assert!(!may_start_unattended(false, true, false, false));
        assert!(!may_start_unattended(true, false, false, false));
        assert!(!may_start_unattended(true, true, true, false));
        assert!(!may_start_unattended(true, true, false, true));
    }
}
