//! The A/B slot state machine on a laptop: a model of how ESP-IDF v5.5.5
//! keeps `otadata` (app side: `esp_ota_begin`, `esp_ota_set_boot_partition`,
//! `esp_ota_mark_app_valid_cancel_rollback`; bootloader side:
//! `bootloader_utility_get_selected_boot_partition` with
//! `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`, and its fallback to other slots
//! when the selected image does not load), driven through whole update
//! histories. The model follows the documented rules:
//!
//! - an entry is valid if its sequence number is set, its CRC matches and
//!   its state is neither INVALID nor ABORTED; the active entry is the valid
//!   one with the higher sequence number, and it names slot
//!   `(seq - 1) % slots`;
//! - `set_boot_partition` writes the new entry (state NEW) into the sector
//!   that is not the active one (sector 0 when none is active);
//! - `esp_ota_begin` erases the inactive entry when it names a slot other
//!   than the running one;
//! - the bootloader first turns every PENDING_VERIFY entry into ABORTED,
//!   then boots the active entry's slot (NEW becomes PENDING_VERIFY), or
//!   slot 0 when no entry is valid; if that image does not load it tries
//!   the other slots without changing `otadata`;
//! - marking the app valid marks the *active* entry VALID.
//!
//! The regression it pins down: a board that fell back to its old slot
//! after an interrupted overwrite, then installed an image that crashes,
//! restarted into the crashing image forever.

use asterism_plugin_ota::slots::{prepare_activation, OtaEntry};

const SLOTS: u32 = 2;
const BLANK: u32 = u32::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum St {
    New,
    Pending,
    Valid,
    Invalid,
    Aborted,
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    seq: u32,
    st: St,
}

const ERASED: Entry = Entry {
    seq: BLANK,
    st: St::Valid,
};

#[derive(Debug, Clone)]
struct Board {
    otadata: [Entry; 2],
    /// Whether each slot holds an image that loads, and whether it crashes
    /// before confirming itself.
    loads: [bool; 2],
    crashes: [bool; 2],
    running: u32,
}

fn valid(e: &Entry) -> bool {
    e.seq != BLANK && !matches!(e.st, St::Invalid | St::Aborted)
}

fn slot_of(e: &Entry) -> u32 {
    e.seq.wrapping_sub(1) % SLOTS
}

impl Board {
    fn active(&self) -> Option<usize> {
        let v = [valid(&self.otadata[0]), valid(&self.otadata[1])];
        match v {
            [true, true] => Some(if self.otadata[0].seq >= self.otadata[1].seq {
                0
            } else {
                1
            }),
            [true, false] => Some(0),
            [false, true] => Some(1),
            _ => None,
        }
    }

    fn entries(&self) -> [OtaEntry; 2] {
        self.otadata.map(|e| OtaEntry {
            seq: e.seq,
            valid: valid(&e),
        })
    }

    /// `esp_ota_set_boot_partition(slot)`.
    fn set_boot(&mut self, slot: u32) {
        match self.active() {
            Some(a) => {
                let seq = self.otadata[a].seq;
                let mut i = 0;
                while seq > (slot + 1) % SLOTS + i * SLOTS {
                    i += 1;
                }
                self.otadata[1 - a] = Entry {
                    seq: (slot + 1) % SLOTS + i * SLOTS,
                    st: St::New,
                };
            }
            None => {
                self.otadata[0] = Entry {
                    seq: slot + 1,
                    st: St::New,
                }
            }
        }
    }

    /// `esp_ota_begin` on the next slot (the invalidation it does with
    /// rollback enabled).
    fn begin(&mut self) {
        let Some(a) = self.active() else { return };
        let i = 1 - a;
        let e = self.otadata[i];
        if e.seq == BLANK {
            return;
        }
        if slot_of(&e) != self.running {
            self.otadata[i] = ERASED;
        }
    }

    /// `esp_ota_mark_app_valid_cancel_rollback`.
    fn mark_valid(&mut self) {
        if let Some(a) = self.active() {
            self.otadata[a].st = St::Valid;
        }
    }

    /// `esp_ota_mark_app_invalid_rollback_and_reboot` (the self-test
    /// failed): the active entry becomes INVALID, then a restart.
    fn fail_self_test(&mut self) -> u32 {
        if let Some(a) = self.active() {
            self.otadata[a].st = St::Invalid;
        }
        self.restart()
    }

    /// Installs `image` (loads, crashes) into the other slot the way the
    /// firmware does, with or without the preparation step.
    fn install(&mut self, crashes: bool, prepare: bool) {
        let target = 1 - self.running;
        self.begin();
        self.loads[target as usize] = true;
        self.crashes[target as usize] = crashes;
        if prepare {
            let p = prepare_activation(self.entries(), SLOTS, self.running, target);
            if let Some(i) = p.erase {
                self.otadata[i] = ERASED;
            }
            if p.adopt_running {
                self.set_boot(self.running);
                self.mark_valid();
            }
        }
        self.set_boot(target);
    }

    /// One restart: the bootloader chooses, the app runs (and confirms
    /// itself when it does not crash). Returns the slot that ran.
    fn restart(&mut self) -> u32 {
        for e in &mut self.otadata {
            if e.seq != BLANK && e.st == St::Pending {
                e.st = St::Aborted;
            }
        }
        let mut slot = 0;
        if let Some(a) = self.active() {
            slot = slot_of(&self.otadata[a]);
            if self.otadata[a].st == St::New {
                self.otadata[a].st = St::Pending;
            }
        }
        if !self.loads[slot as usize] {
            // Falls back to another slot; otadata is not changed.
            slot = 1 - slot;
            assert!(self.loads[slot as usize], "nothing bootable");
        }
        self.running = slot;
        if !self.crashes[slot as usize] {
            // The self-test passes.
            let state = self
                .otadata
                .iter()
                .find(|e| e.seq != BLANK && slot_of(e) == slot)
                .map(|e| e.st);
            if state == Some(St::Pending) {
                self.mark_valid();
            }
        }
        slot
    }
}

/// A board flashed over USB (otadata blank, slot 0), then updated once to
/// a good image in slot 1 and confirmed.
fn board_on_slot_1() -> Board {
    let mut b = Board {
        otadata: [ERASED, ERASED],
        loads: [true, false],
        crashes: [false, false],
        running: 0,
    };
    b.install(false, true);
    assert_eq!(b.restart(), 1);
    assert_eq!(b.otadata[b.active().unwrap()].st, St::Valid);
    b
}

#[test]
fn new_pending_verify_then_valid() {
    let mut b = board_on_slot_1();
    b.install(false, true);
    let a = b.active().unwrap();
    assert_eq!(b.otadata[a].st, St::New);
    assert_eq!(b.restart(), 0);
    assert_eq!(b.otadata[b.active().unwrap()].st, St::Valid);
    assert_eq!(b.restart(), 0, "stays on the confirmed new image");
}

#[test]
fn a_crashing_image_is_aborted_and_the_old_one_boots() {
    let mut b = board_on_slot_1();
    b.install(true, true);
    assert_eq!(b.restart(), 0, "the new image runs once (pending verify)");
    for _ in 0..5 {
        assert_eq!(b.restart(), 1, "then the confirmed image, every time");
    }
}

#[test]
fn a_crashing_first_update_after_a_usb_flash_goes_back_to_slot_0() {
    let mut b = Board {
        otadata: [ERASED, ERASED],
        loads: [true, false],
        crashes: [false, false],
        running: 0,
    };
    b.install(true, true);
    assert_eq!(b.restart(), 1);
    for _ in 0..3 {
        assert_eq!(b.restart(), 0);
    }
}

/// The history seen on hardware: an update waits in slot 0, a second upload
/// overwrites slot 0 and is interrupted, the board falls back to slot 1
/// without otadata changing, and the next update (a crashing image) is
/// installed before any further restart.
fn after_an_interrupted_overwrite() -> Board {
    let mut b = board_on_slot_1();
    b.install(false, true); // pending in slot 0
    b.loads[0] = false; // overwritten and interrupted
    assert_eq!(
        b.restart(),
        1,
        "fell back to slot 1 because slot 0 does not load"
    );
    let a = b.active().unwrap();
    assert_eq!(
        slot_of(&b.otadata[a]),
        0,
        "the active entry still names slot 0"
    );
    b
}

#[test]
fn without_the_preparation_the_crashing_image_boots_forever() {
    // What the firmware did before: the running slot's own entry is
    // overwritten, so after the abort no entry is valid and the bootloader
    // boots slot 0, the crashing image, on every restart.
    let mut b = after_an_interrupted_overwrite();
    b.install(true, false);
    assert!(
        b.otadata.iter().all(|e| e.seq == BLANK || slot_of(e) == 0),
        "no entry names the good slot any more: {:?}",
        b.otadata
    );
    for _ in 0..5 {
        assert_eq!(b.restart(), 0, "boot loop on the crashing image");
    }
}

#[test]
fn with_the_preparation_the_crashing_image_is_rolled_back() {
    let mut b = after_an_interrupted_overwrite();
    b.install(true, true);
    assert_eq!(b.restart(), 0);
    for _ in 0..5 {
        assert_eq!(b.restart(), 1);
    }
}

#[test]
fn preparation_cases() {
    let e = |seq: u32, valid: bool| OtaEntry { seq, valid };
    // Active names the running slot: nothing to do.
    let p = prepare_activation([e(2, true), e(1, true)], 2, 1, 0);
    assert_eq!((p.erase, p.adopt_running), (None, false));
    // Active names the target: erase it; the other names running.
    let p = prepare_activation([e(3, true), e(2, true)], 2, 1, 0);
    assert_eq!((p.erase, p.adopt_running), (Some(0), false));
    // Active names the target and nothing names running: erase and adopt.
    let p = prepare_activation([e(3, true), e(5, true)], 2, 1, 0);
    assert_eq!((p.erase, p.adopt_running), (Some(1), true));
    // Blank otadata: adopt the running slot first.
    let p = prepare_activation([e(u32::MAX, false), e(u32::MAX, false)], 2, 0, 1);
    assert_eq!((p.erase, p.adopt_running), (None, true));
}

impl Board {
    /// An upload into the other slot that is cut off mid-write (the device
    /// first erases an entry that names that slot, then writes).
    fn interrupted_write(&mut self, fixed: bool) {
        let target = 1 - self.running;
        self.begin();
        if fixed {
            if let Some(i) =
                asterism_plugin_ota::slots::entry_to_clear(self.entries(), SLOTS, target)
            {
                self.otadata[i] = ERASED;
            }
        }
        self.loads[target as usize] = false;
    }

    /// If every image but `confirmed`'s crashed from now on, where would the
    /// board end up after a few restarts?
    fn ends_on_after_failures(&self, confirmed: u32) -> u32 {
        let mut b = self.clone();
        for s in 0..SLOTS {
            if s != confirmed {
                b.crashes[s as usize] = true;
            }
        }
        let mut last = b.running;
        for _ in 0..4 {
            last = b.restart();
        }
        last
    }
}

/// What the hardware showed: several installs into ota_0 in a row without
/// a restart. The second set-boot finds the first one's entry active and
/// writes the same sequence number into the other copy, the one that named
/// the confirmed slot: both copies end as seq 3 (ota_0), and after the
/// crashing image is aborted twice, both are ABORTED.
#[test]
fn repeated_installs_without_a_restart_lost_the_fallback() {
    let mut b = board_on_slot_1();
    b.install(false, false);
    b.install(true, false);
    assert_eq!(b.otadata[0].seq, 3);
    assert_eq!(b.otadata[1].seq, 3);
    for _ in 0..5 {
        assert_eq!(b.restart(), 0, "boot loop on the crashing image");
    }
    assert!(
        b.otadata.iter().all(|e| e.seq == 3 && e.st == St::Aborted),
        "{:?}",
        b.otadata
    );
}

#[test]
fn repeated_installs_with_the_preparation_keep_the_fallback() {
    let mut b = board_on_slot_1();
    for _ in 0..6 {
        b.install(false, true);
    }
    b.install(true, true);
    assert!(asterism_plugin_ota::slots::fallback_intact(
        b.entries(),
        SLOTS,
        1
    ));
    assert_eq!(b.restart(), 0);
    for _ in 0..5 {
        assert_eq!(b.restart(), 1);
    }
}

use proptest::prelude::*;

#[derive(Debug, Clone, Copy)]
enum Op {
    Install { crashes: bool },
    Interrupted,
    Restart,
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        any::<bool>().prop_map(|crashes| Op::Install { crashes }),
        Just(Op::Interrupted),
        Just(Op::Restart),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3000))]

    /// After any sequence of installs (good or crashing), interrupted
    /// overwrites and restarts, the board can always get back to the last
    /// confirmed image: a valid entry names it, and if every newer image
    /// crashed, restarts end on it.
    #[test]
    fn the_last_confirmed_image_is_always_reachable(ops in proptest::collection::vec(op(), 1..25)) {
        let mut b = board_on_slot_1();
        let mut confirmed = 1u32;
        for o in ops {
            match o {
                Op::Install { crashes } => {
                    b.install(crashes, true);
                    prop_assert!(
                        asterism_plugin_ota::slots::fallback_intact(b.entries(), SLOTS, b.running),
                        "no entry names the running slot after an install: {:?}", b.otadata
                    );
                }
                Op::Interrupted => b.interrupted_write(true),
                Op::Restart => {
                    // A crashing image restarts again at once (it never gets
                    // to start an update); the board settles on an image
                    // that runs and confirms itself.
                    let mut ran = b.restart();
                    for _ in 0..4 {
                        if !b.crashes[ran as usize] {
                            break;
                        }
                        ran = b.restart();
                    }
                    prop_assert!(!b.crashes[ran as usize], "stuck on a crashing image: {:?}", b.otadata);
                    confirmed = ran;
                }
            }
            prop_assert_eq!(b.ends_on_after_failures(confirmed), confirmed, "{:?}", b.otadata);
        }
    }
}

#[test]
fn a_failed_self_test_marks_the_image_invalid_and_goes_back() {
    let mut b = board_on_slot_1();
    b.install(false, true);
    // The image runs but its self-test fails (no network, say): it never
    // confirms itself, so model it by not letting restart() confirm it.
    b.crashes[0] = true;
    assert_eq!(b.restart(), 0);
    assert_eq!(b.fail_self_test(), 1);
    assert_eq!(b.restart(), 1);
}
