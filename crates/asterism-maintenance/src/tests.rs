extern crate std;

use super::*;
use std::sync::atomic::AtomicBool as StdBool;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

fn no_wait() {}

#[test]
fn one_activity_at_a_time() {
    let lock = Lock::new();
    let g = lock.try_begin(Activity::SettingsSave, no_wait, 0).unwrap();
    assert_eq!(lock.current(), Some(Activity::SettingsSave));
    for other in [
        Activity::Update,
        Activity::Onboarding,
        Activity::SettingsSave,
    ] {
        assert_eq!(
            lock.try_begin(other, no_wait, 0).unwrap_err(),
            Busy::Other(Activity::SettingsSave)
        );
    }
    drop(g);
    assert_eq!(lock.current(), None);
    let g = lock.try_begin(Activity::Update, no_wait, 0).unwrap();
    assert_eq!(
        lock.try_begin(Activity::Onboarding, no_wait, 0)
            .unwrap_err(),
        Busy::Other(Activity::Update)
    );
    assert_eq!(g.activity(), Activity::Update);
}

#[test]
fn before_the_node_runs_the_node_is_idle() {
    // A board that is not set up has no node thread: a first-time
    // onboarding window opens.
    let lock = Lock::new();
    let g = lock.try_begin(Activity::Onboarding, no_wait, 0).unwrap();
    assert!(lock.refusing_calls());
    drop(g);
    assert!(!lock.refusing_calls());
}

#[test]
fn calls_up_follows_the_node_report() {
    let lock = Lock::new();
    assert!(!lock.calls_up(), "no node thread yet: idle");
    lock.node_sync(|_| 1);
    assert!(lock.calls_up());
    lock.node_sync(|_| 0);
    assert!(!lock.calls_up());
    lock.node_sync(|_| 2);
    lock.node_stopped();
    assert!(!lock.calls_up());
}

#[test]
fn a_save_does_not_refuse_calls_or_need_an_idle_node() {
    let lock = Lock::new();
    lock.node_sync(|_| 2);
    let g = lock.try_begin(Activity::SettingsSave, no_wait, 0).unwrap();
    assert!(!lock.refusing_calls());
    drop(g);
}

/// A node thread stand-in: applies the refusal and reports `active`.
fn node(lock: &'static Lock, active: Arc<AtomicU32>, stop: Arc<StdBool>, refusing: Arc<StdBool>) {
    thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            lock.node_sync(|refuse| {
                refusing.store(refuse, Ordering::Relaxed);
                active.load(Ordering::Relaxed)
            });
            thread::sleep(Duration::from_millis(1));
        }
        lock.node_stopped();
    });
}

fn leak() -> &'static Lock {
    std::boxed::Box::leak(std::boxed::Box::new(Lock::new()))
}

#[test]
fn an_update_needs_an_idle_node_and_the_refusal_is_lifted_if_not() {
    let lock = leak();
    let active = Arc::new(AtomicU32::new(1));
    let stop = Arc::new(StdBool::new(false));
    let refusing = Arc::new(StdBool::new(false));
    node(lock, active.clone(), stop.clone(), refusing.clone());
    while !lock.node_running.load(Ordering::Acquire) {
        thread::sleep(Duration::from_millis(1));
    }
    let sleep = || thread::sleep(Duration::from_millis(1));
    assert_eq!(
        lock.try_begin(Activity::Update, sleep, 1000).unwrap_err(),
        Busy::CallUp
    );
    assert_eq!(lock.current(), None);
    assert!(!lock.refusing_calls());
    thread::sleep(Duration::from_millis(20));
    assert!(
        !refusing.load(Ordering::Relaxed),
        "refusal lifted on the node"
    );

    active.store(0, Ordering::Relaxed);
    let g = lock.try_begin(Activity::Update, sleep, 1000).unwrap();
    // The node confirmed before the check: it refuses from here on.
    assert!(refusing.load(Ordering::Relaxed));
    drop(g);
    thread::sleep(Duration::from_millis(20));
    assert!(!refusing.load(Ordering::Relaxed));
    stop.store(true, Ordering::Relaxed);
}

#[test]
fn the_check_waits_for_the_node_to_confirm() {
    // The node's last report (idle) predates the request; a call that came
    // up since must be seen, so the lock waits for a fresh report.
    let lock = leak();
    lock.node_sync(|_| 0);
    let mut waits = 0;
    let r = lock.try_begin(
        Activity::Onboarding,
        || {
            waits += 1;
            if waits == 3 {
                lock.node_sync(|refuse| {
                    assert!(refuse);
                    1 // a call came up just before the node applied it
                });
            }
        },
        10,
    );
    assert_eq!(r.unwrap_err(), Busy::CallUp);
    assert_eq!(waits, 3);
    assert!(!lock.refusing_calls());
}

#[test]
fn a_node_that_never_confirms_gives_up_and_lifts_the_refusal() {
    let lock = leak();
    lock.node_sync(|_| 0);
    let mut waits = 0;
    let r = lock.try_begin(Activity::Update, || waits += 1, 5);
    assert_eq!(r.unwrap_err(), Busy::NodeNotResponding);
    assert_eq!(waits, 5);
    assert_eq!(lock.current(), None);
    assert!(!lock.refusing_calls());
}

#[test]
fn messages() {
    use std::format;
    assert_eq!(
        format!("{}", Busy::Other(Activity::Onboarding)),
        "a Bluetooth onboarding window is in progress; try again when it ends"
    );
    assert!(format!("{}", Busy::CallUp).contains("call or link is up"));
}
