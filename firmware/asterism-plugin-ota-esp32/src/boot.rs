//! The running image's state at boot, and the backstop that rolls a new
//! image back if its self-test never gets to run.
//!
//! With `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`, a slot written by an update
//! boots once in "pending verify". [`BootCheck::start`] (first thing in
//! `main`) notes that and arms a one-shot timer: if nothing has confirmed
//! the image by [`BACKSTOP_MS`] (the node never started, the board sat
//! unprovisioned, `main` hung), the timer marks it invalid and restarts
//! into the previous image. A crash or watchdog reset before confirmation
//! has the same effect through the bootloader.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use esp_idf_svc::sys;
use esp_idf_svc::timer::{EspTaskTimerService, EspTimer};
use log::{error, info, warn};

use asterism_plugin_ota::selftest::SelfTestConfig;

/// The self-test's limits on the board (the defaults: 5 minutes, 250 ticks).
pub fn selftest_config() -> SelfTestConfig {
    SelfTestConfig::default()
}

/// The backstop fires this long after boot: one minute after the
/// self-test's own 5-minute deadline.
pub const BACKSTOP_MS: u64 = 6 * 60 * 1000;

/// What the bootloader left us.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunningState {
    /// A new image, booted once, waiting for its self-test.
    PendingVerify,
    /// Written by an update but the bootloader did not move it to pending
    /// verify: the bootloader on this board was built without rollback
    /// support (flashed before OTA existed). Reflash over USB once.
    NewWithoutRollback,
    /// Confirmed, or flashed over USB.
    Normal,
    /// The bootloader gave up on this image (ABORTED or INVALID) but booted
    /// it anyway, because no valid entry was left: see [`BootCheck::start`].
    Abandoned,
}

/// Held by the platform until the self-test decides.
pub struct BootCheck {
    pub(crate) state: RunningState,
    confirmed: Arc<AtomicBool>,
    // In a mutex only to make the check shareable between threads.
    _timer: Mutex<Option<EspTimer<'static>>>,
}

fn running_state() -> RunningState {
    // SAFETY: plain queries; the running partition pointer is static.
    unsafe {
        let p = sys::esp_ota_get_running_partition();
        if p.is_null() {
            return RunningState::Normal;
        }
        let mut st: sys::esp_ota_img_states_t = 0;
        if sys::esp_ota_get_state_partition(p, &mut st) != sys::ESP_OK {
            return RunningState::Normal;
        }
        #[allow(non_upper_case_globals)]
        match st {
            sys::esp_ota_img_states_t_ESP_OTA_IMG_PENDING_VERIFY => RunningState::PendingVerify,
            sys::esp_ota_img_states_t_ESP_OTA_IMG_NEW => RunningState::NewWithoutRollback,
            sys::esp_ota_img_states_t_ESP_OTA_IMG_ABORTED
            | sys::esp_ota_img_states_t_ESP_OTA_IMG_INVALID => RunningState::Abandoned,
            _ => RunningState::Normal,
        }
    }
}

/// Defence in depth, first thing at boot: the running image is one the
/// bootloader had already given up on (it crashed or failed its self-test,
/// so its entry is ABORTED or INVALID), booted only because no valid
/// `otadata` entry was left. If the other slot holds a complete, valid
/// image, make it the boot partition and restart into it; it then runs its
/// own self-test. Runs before anything that could crash again.
fn recover_abandoned() {
    // SAFETY: plain queries; static descriptors.
    let other = unsafe { sys::esp_ota_get_next_update_partition(core::ptr::null()) };
    if other.is_null() {
        return;
    }
    // SAFETY: `other` is a valid static descriptor.
    let label = unsafe { core::ffi::CStr::from_ptr((*other).label.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    if !crate::slot::slot_image_valid(&label) {
        error!("update: this image was rolled back but runs again (no valid boot entry left), and {label} holds no valid image; staying");
        return;
    }
    error!("update: this image was rolled back but runs again (no valid boot entry left); switching to {label} and restarting");
    // SAFETY: valid partition holding a verified image.
    let e = unsafe { sys::esp_ota_set_boot_partition(other) };
    if e == sys::ESP_OK {
        esp_idf_svc::hal::reset::restart();
    }
    error!("update: could not switch to {label} (error {e})");
}

/// Marks the running image invalid and restarts into the previous one.
/// Returns only if that is impossible (no other valid image).
pub(crate) fn roll_back() {
    // SAFETY: restarts on success.
    let e = unsafe { sys::esp_ota_mark_app_invalid_rollback_and_reboot() };
    error!("update: rollback impossible (error {e}): no other valid image");
}

/// Confirms the running image.
pub(crate) fn mark_valid() -> bool {
    // SAFETY: plain call; harmless when the image is not pending.
    unsafe { sys::esp_ota_mark_app_valid_cancel_rollback() == sys::ESP_OK }
}

impl BootCheck {
    /// Reads the running image's state and, for a pending image, arms the
    /// backstop timer. Call first thing in `main`.
    pub fn start() -> BootCheck {
        let state = running_state();
        if state == RunningState::Abandoned {
            recover_abandoned();
        }
        let confirmed = Arc::new(AtomicBool::new(false));
        let mut timer = None;
        match state {
            RunningState::PendingVerify => {
                info!(
                    "update: this image is new and unconfirmed; self-test running (rolls back unless it passes within {} s)",
                    BACKSTOP_MS / 1000
                );
                let c = confirmed.clone();
                let t = EspTaskTimerService::new().and_then(|svc| {
                    svc.timer(move || {
                        if !c.load(Ordering::Acquire) {
                            error!("update: self-test never confirmed this image; rolling back");
                            roll_back();
                        }
                    })
                });
                match t {
                    Ok(t) => {
                        if let Err(e) = t.after(Duration::from_millis(BACKSTOP_MS)) {
                            warn!("update: backstop timer not armed ({e})");
                        }
                        timer = Some(t);
                    }
                    Err(e) => warn!("update: backstop timer not created ({e})"),
                }
            }
            RunningState::NewWithoutRollback => warn!(
                "update: this image was installed by an update, but the bootloader has no rollback support: a bad update would not be reverted. Flash the merged image over USB once to get the current bootloader."
            ),
            RunningState::Normal | RunningState::Abandoned => {}
        }
        BootCheck {
            state,
            confirmed,
            _timer: Mutex::new(timer),
        }
    }

    /// The self-test passed: disarm the backstop.
    pub(crate) fn confirm(&self) {
        self.confirmed.store(true, Ordering::Release);
    }

    /// Whether the running image still awaits its self-test.
    pub fn pending(&self) -> bool {
        self.state == RunningState::PendingVerify && !self.confirmed.load(Ordering::Acquire)
    }
}
