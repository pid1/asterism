//! Which app slot boots next, and what became of an installed update,
//! without the I/O.
//!
//! ESP-IDF's `otadata` partition holds two entries; the bootloader follows
//! the valid one with the higher sequence number, and that entry names the
//! app slot to boot (`(seq - 1) % slots`). Installing an update writes a new
//! entry pointing at the update's slot ("pending": it boots on the next
//! restart).
//!
//! Two rules keep a pending update from being lost or misreported:
//!
//! - **Replacing a pending update** ([`entry_to_clear`]): before the first
//!   byte of a new image is written into the slot a pending update occupies,
//!   the entry pointing at that slot is erased, so the bootloader goes back
//!   to the running slot's entry. A half-written slot is then never the one
//!   that boots.
//! - **Reporting what happened** ([`pending_outcome`]): after a restart, an
//!   update recorded as pending either runs now, or ran and was reverted
//!   (it booted but did not pass its self-test), or never ran at all (its
//!   slot no longer holds a valid image: it was replaced or the write was
//!   interrupted). Only the second is a rollback.

/// One `otadata` entry, as far as choosing a slot goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OtaEntry {
    /// The sequence number (`0xFFFF_FFFF` when erased).
    pub seq: u32,
    /// The entry's CRC matches and it is not erased.
    pub valid: bool,
}

/// The entry the bootloader follows: the valid one with the higher
/// sequence number (index 0 or 1), or `None` if neither is valid (it then
/// boots the first app slot).
pub fn active_entry(entries: [OtaEntry; 2]) -> Option<usize> {
    let ok = |e: &OtaEntry| e.valid && e.seq != u32::MAX && e.seq != 0;
    match (ok(&entries[0]), ok(&entries[1])) {
        (true, true) => Some(if entries[0].seq >= entries[1].seq {
            0
        } else {
            1
        }),
        (true, false) => Some(0),
        (false, true) => Some(1),
        (false, false) => None,
    }
}

/// The app slot (0 for `ota_0`) an entry with sequence number `seq` boots.
pub fn entry_slot(seq: u32, slot_count: u32) -> u32 {
    seq.wrapping_sub(1) % slot_count.max(1)
}

/// Before an update writes into slot `target`: the index of the entry to
/// erase, when the active entry points at `target` (a pending update lives
/// there). `None` when nothing points at `target`.
pub fn entry_to_clear(entries: [OtaEntry; 2], slot_count: u32, target: u32) -> Option<usize> {
    let a = active_entry(entries)?;
    (entry_slot(entries[a].seq, slot_count) == target).then_some(a)
}

/// What to do to `otadata` before marking slot `target` bootable, so that a
/// new image that fails sends the bootloader back to `running`.
///
/// ESP-IDF's `esp_ota_set_boot_partition` writes the new entry into the
/// sector that is *not* the active entry's. That is the right one only when
/// the active entry is the running slot's. After the board has fallen back
/// to `running` because the slot the active entry names would not load (an
/// interrupted overwrite), the active entry names `target`, and the new
/// entry would overwrite the running slot's own entry. Then, when the new
/// image fails, the bootloader marks it aborted, finds no valid entry, and
/// boots the first slot, which is the bad image again, on every restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Prepare {
    /// Erase this entry first: it is active and names `target`.
    pub erase: Option<usize>,
    /// Then, if no valid entry names `running`, make one for it (set it as
    /// the boot partition and mark it valid) before installing `target`.
    pub adopt_running: bool,
}

/// See [`Prepare`].
pub fn prepare_activation(
    entries: [OtaEntry; 2],
    slot_count: u32,
    running: u32,
    target: u32,
) -> Prepare {
    let mut e = entries;
    let mut p = Prepare::default();
    if let Some(a) = active_entry(e) {
        if entry_slot(e[a].seq, slot_count) == target && target != running {
            p.erase = Some(a);
            e[a] = OtaEntry {
                seq: u32::MAX,
                valid: false,
            };
        }
    }
    p.adopt_running = match active_entry(e) {
        Some(a) => entry_slot(e[a].seq, slot_count) != running,
        None => true,
    };
    p
}

/// The invariant checked after every new boot entry: some valid entry still
/// names the running (confirmed) slot, so if the new image fails, the
/// bootloader aborts it and boots `running` again.
pub fn fallback_intact(entries: [OtaEntry; 2], slot_count: u32, running: u32) -> bool {
    entries
        .iter()
        .any(|e| e.valid && e.seq != u32::MAX && entry_slot(e.seq, slot_count) == running)
}

/// What became of an update that was installed and waiting for a restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingOutcome {
    /// It is the firmware running now.
    Running,
    /// It booted and was reverted: it crashed, hung or restarted, or
    /// failed its self-test. `reached_startup` is false when it never got
    /// as far as recording its own start (an early crash).
    RolledBack {
        /// The image recorded that it had started.
        reached_startup: bool,
    },
    /// It never ran: its slot no longer holds a valid image (it was
    /// replaced, or the write that replaced it was interrupted).
    NeverBooted,
}

/// Classifies a pending update after a restart. `running_is_its_slot`: the
/// running firmware is in the update's slot; `slot_image_valid`: that slot
/// holds a complete, valid image; `started`: the update recorded its own
/// start.
pub fn pending_outcome(
    running_is_its_slot: bool,
    slot_image_valid: bool,
    started: bool,
) -> PendingOutcome {
    if running_is_its_slot {
        PendingOutcome::Running
    } else if started {
        PendingOutcome::RolledBack {
            reached_startup: true,
        }
    } else if !slot_image_valid {
        PendingOutcome::NeverBooted
    } else {
        PendingOutcome::RolledBack {
            reached_startup: false,
        }
    }
}

/// The last-result line for an outcome other than [`PendingOutcome::Running`].
pub fn describe_outcome(
    version: &str,
    slot: &str,
    outcome: PendingOutcome,
) -> Option<alloc::string::String> {
    use alloc::format;
    match outcome {
        PendingOutcome::Running => None,
        PendingOutcome::RolledBack { reached_startup: true } => Some(format!(
            "rolled back: {version} started but did not pass its self-test (it crashed, hung or restarted); the previous firmware is running"
        )),
        PendingOutcome::RolledBack { reached_startup: false } => Some(format!(
            "rolled back: {version} did not get through startup (it crashed or restarted early); the previous firmware is running"
        )),
        PendingOutcome::NeverBooted => Some(format!(
            "the installed update {version} never ran: {slot} no longer holds a valid image (it was replaced, or writing it was interrupted); the previous firmware is running"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(seq: u32, valid: bool) -> OtaEntry {
        OtaEntry { seq, valid }
    }

    #[test]
    fn active_is_the_higher_valid_sequence() {
        assert_eq!(active_entry([e(1, true), e(2, true)]), Some(1));
        assert_eq!(active_entry([e(3, true), e(2, true)]), Some(0));
        assert_eq!(active_entry([e(3, false), e(2, true)]), Some(1));
        assert_eq!(active_entry([e(u32::MAX, true), e(u32::MAX, true)]), None);
        assert_eq!(active_entry([e(u32::MAX, false), e(5, true)]), Some(1));
    }

    #[test]
    fn slots_from_sequence_numbers() {
        assert_eq!(entry_slot(1, 2), 0);
        assert_eq!(entry_slot(2, 2), 1);
        assert_eq!(entry_slot(3, 2), 0);
    }

    #[test]
    fn a_pending_update_in_the_target_slot_is_cleared() {
        // Running ota_1 (seq 2); update to ota_0 installed (seq 3, active).
        let entries = [e(3, true), e(2, true)];
        assert_eq!(entry_to_clear(entries, 2, 0), Some(0));
        // After clearing it, the running slot's entry is active again.
        let cleared = [e(u32::MAX, false), e(2, true)];
        assert_eq!(
            entry_slot(cleared[active_entry(cleared).unwrap()].seq, 2),
            1
        );
        assert_eq!(entry_to_clear(cleared, 2, 0), None);
    }

    #[test]
    fn nothing_is_cleared_when_no_update_is_pending() {
        // Running ota_1 (seq 2 active), the other entry older.
        assert_eq!(entry_to_clear([e(1, true), e(2, true)], 2, 0), None);
        // Fresh board flashed over USB: no otadata at all.
        assert_eq!(
            entry_to_clear([e(u32::MAX, false), e(u32::MAX, false)], 2, 1),
            None
        );
    }

    #[test]
    fn outcomes() {
        assert_eq!(pending_outcome(true, true, true), PendingOutcome::Running);
        assert_eq!(
            pending_outcome(false, true, true),
            PendingOutcome::RolledBack {
                reached_startup: true
            }
        );
        assert_eq!(
            pending_outcome(false, true, false),
            PendingOutcome::RolledBack {
                reached_startup: false
            }
        );
        // The reported case: a pending update whose slot was then
        // half-overwritten never ran, so it is not a rollback.
        assert_eq!(
            pending_outcome(false, false, false),
            PendingOutcome::NeverBooted
        );
        let text = describe_outcome("0.1.1", "ota_0", PendingOutcome::NeverBooted).unwrap();
        assert!(
            text.contains("never ran") && !text.contains("rolled back"),
            "{text}"
        );
        assert!(describe_outcome("0.1.1", "ota_0", PendingOutcome::Running).is_none());
        let text = describe_outcome(
            "0.1.1",
            "ota_0",
            PendingOutcome::RolledBack {
                reached_startup: true,
            },
        )
        .unwrap();
        assert!(text.starts_with("rolled back: 0.1.1"), "{text}");
    }
}
