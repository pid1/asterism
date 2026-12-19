//! The post-boot self-test of a newly installed image.
//!
//! ESP-IDF boots a new image once in "pending verify". Unless the app marks
//! it valid, the bootloader reverts to the previous image on the next
//! reset. The platform feeds [`SelfTest::observe`] about once a second;
//! it passes when, within [`SelfTestConfig::deadline_ms`] of boot:
//!
//! - the network is up (the station has an address);
//! - registration has succeeded, when a node password is configured;
//! - the node's 20 ms tick is running ([`SelfTestConfig::min_ticks`] ticks
//!   counted since the first observation).
//!
//! At the deadline it fails, naming what was missing, and the platform
//! marks the image invalid and restarts into the previous one. A crash,
//! a watchdog reset or a hang (the platform also arms a timer) has the same
//! effect, because the image is still unconfirmed.

/// Self-test limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelfTestConfig {
    /// Milliseconds since boot by which every check must have passed.
    pub deadline_ms: u64,
    /// Node ticks that must be seen running (250 = 5 s of 20 ms ticks).
    pub min_ticks: u64,
}

impl Default for SelfTestConfig {
    fn default() -> Self {
        SelfTestConfig {
            // Registration retries back off from 5 s; five minutes covers
            // a slow access point and several attempts.
            deadline_ms: 5 * 60 * 1000,
            min_ticks: 250,
        }
    }
}

/// One look at the node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observation {
    /// Milliseconds since boot.
    pub now_ms: u64,
    /// The station has an IP address.
    pub network_up: bool,
    /// `None` when no node password is configured (registration not
    /// required); otherwise whether a registration has succeeded.
    pub registered: Option<bool>,
    /// The node thread's tick counter; `None` before the node runs.
    pub ticks: Option<u64>,
    /// The network is simply not there (the access point not found, or
    /// gone): not the image's fault, so this time is not counted towards
    /// the deadline. A router outage during an update does not roll back
    /// a good image.
    pub network_absent: bool,
}

/// What failed, for the log and the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Missing {
    /// No network.
    pub network: bool,
    /// Configured but not registered.
    pub registration: bool,
    /// The tick did not run.
    pub tick: bool,
}

impl core::fmt::Display for Missing {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut sep = "";
        for (bad, what) in [
            (self.network, "network not up"),
            (self.registration, "not registered"),
            (self.tick, "node tick not running"),
        ] {
            if bad {
                write!(f, "{sep}{what}")?;
                sep = ", ";
            }
        }
        Ok(())
    }
}

/// The verdict so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Still waiting.
    Pending,
    /// Every check passed: mark the image valid.
    Pass,
    /// The deadline passed: mark the image invalid and restart.
    Fail(Missing),
}

/// The self-test state.
#[derive(Debug, Clone)]
pub struct SelfTest {
    cfg: SelfTestConfig,
    first_ticks: Option<u64>,
    network_seen: bool,
    registered_seen: bool,
    done: Option<Verdict>,
    /// Time counted towards the deadline, and the last observation's time.
    counted_ms: u64,
    last_ms: Option<u64>,
}

impl SelfTest {
    /// A new self-test.
    pub fn new(cfg: SelfTestConfig) -> SelfTest {
        SelfTest {
            cfg,
            first_ticks: None,
            network_seen: false,
            registered_seen: false,
            done: None,
            counted_ms: 0,
            last_ms: None,
        }
    }

    /// Feeds one observation. Once it returns `Pass` or `Fail` it keeps
    /// returning that.
    pub fn observe(&mut self, o: Observation) -> Verdict {
        if let Some(v) = self.done {
            return v;
        }
        // The clock runs from boot, except while the network is absent.
        let since = o.now_ms.saturating_sub(self.last_ms.unwrap_or(0));
        self.last_ms = Some(o.now_ms);
        if !o.network_absent {
            self.counted_ms = self.counted_ms.saturating_add(since);
        }
        // Network and registration need only have been seen once: a
        // flap after that is not the image's fault.
        self.network_seen |= o.network_up;
        let registration_ok = match o.registered {
            None => true,
            Some(r) => {
                self.registered_seen |= r;
                self.registered_seen
            }
        };
        let tick_ok = match (o.ticks, self.first_ticks) {
            (Some(t), None) => {
                self.first_ticks = Some(t);
                false
            }
            (Some(t), Some(f)) => t.saturating_sub(f) >= self.cfg.min_ticks,
            (None, _) => false,
        };
        if self.network_seen && registration_ok && tick_ok {
            self.done = Some(Verdict::Pass);
            return Verdict::Pass;
        }
        if self.counted_ms >= self.cfg.deadline_ms {
            let v = Verdict::Fail(Missing {
                network: !self.network_seen,
                registration: !registration_ok,
                tick: !tick_ok,
            });
            self.done = Some(v);
            return v;
        }
        Verdict::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(now_ms: u64, net: bool, reg: Option<bool>, ticks: Option<u64>) -> Observation {
        Observation {
            now_ms,
            network_up: net,
            registered: reg,
            ticks,
            network_absent: false,
        }
    }

    #[test]
    fn passes_when_everything_runs() {
        let mut t = SelfTest::new(SelfTestConfig::default());
        assert_eq!(
            t.observe(obs(1000, false, Some(false), None)),
            Verdict::Pending
        );
        assert_eq!(
            t.observe(obs(2000, true, Some(false), Some(10))),
            Verdict::Pending
        );
        assert_eq!(
            t.observe(obs(8000, true, Some(true), Some(300))),
            Verdict::Pass
        );
        // Sticky.
        assert_eq!(
            t.observe(obs(400_000, false, Some(false), None)),
            Verdict::Pass
        );
    }

    #[test]
    fn registration_not_needed_without_a_password() {
        let mut t = SelfTest::new(SelfTestConfig::default());
        t.observe(obs(1000, true, None, Some(0)));
        assert_eq!(t.observe(obs(7000, true, None, Some(260))), Verdict::Pass);
    }

    #[test]
    fn fails_at_the_deadline_naming_what_is_missing() {
        let mut t = SelfTest::new(SelfTestConfig::default());
        t.observe(obs(1000, true, Some(false), Some(0)));
        assert_eq!(
            t.observe(obs(299_999, true, Some(false), Some(10_000))),
            Verdict::Pending
        );
        let v = t.observe(obs(300_000, true, Some(false), Some(10_050)));
        assert_eq!(
            v,
            Verdict::Fail(Missing {
                network: false,
                registration: true,
                tick: false
            })
        );
        if let Verdict::Fail(m) = v {
            assert_eq!(alloc::format!("{m}"), "not registered");
        }
    }

    #[test]
    fn a_stalled_tick_fails() {
        let mut t = SelfTest::new(SelfTestConfig::default());
        t.observe(obs(1000, true, None, Some(5)));
        let v = t.observe(obs(300_000, true, None, Some(5)));
        assert_eq!(
            v,
            Verdict::Fail(Missing {
                network: false,
                registration: false,
                tick: true
            })
        );
    }

    #[test]
    fn no_network_fails() {
        let mut t = SelfTest::new(SelfTestConfig::default());
        let v = t.observe(obs(300_000, false, Some(false), None));
        assert_eq!(
            v,
            Verdict::Fail(Missing {
                network: true,
                registration: true,
                tick: true
            })
        );
    }

    #[test]
    fn time_with_the_network_absent_is_not_counted() {
        let mut t = SelfTest::new(SelfTestConfig::default());
        let d = SelfTestConfig::default().deadline_ms;
        let absent = |now_ms| Observation {
            now_ms,
            network_up: false,
            registered: Some(false),
            ticks: Some(now_ms / 20),
            network_absent: true,
        };
        // A router outage three deadlines long: still pending.
        for s in 1..=(3 * d / 1000) {
            assert_eq!(t.observe(absent(s * 1000)), Verdict::Pending);
        }
        // The network back and registered: passes.
        let back = 3 * d + 1000;
        assert_eq!(
            t.observe(obs(back, true, Some(true), Some(back / 20))),
            Verdict::Pass
        );
    }

    #[test]
    fn a_present_network_that_never_connects_still_fails() {
        let mut t = SelfTest::new(SelfTestConfig::default());
        let d = SelfTestConfig::default().deadline_ms;
        // Not absent (for example a passphrase the new image gets wrong).
        assert!(matches!(
            t.observe(obs(d, false, Some(false), Some(1))),
            Verdict::Fail(_)
        ));
    }
}
