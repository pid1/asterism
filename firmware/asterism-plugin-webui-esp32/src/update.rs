//! The web UI's [`Updater`] on the board: `asterism-plugin-ota-esp32::Ota`.
//!
//! `Ota` writes NVS from `set_auto_update`, so that call runs on a
//! short-lived internal-stack thread (the server task's stack is in PSRAM,
//! and flash operations must not run on it). Upload bytes go through
//! `Upload::write`, which only hands them to the `ota` thread (internal
//! stack) that writes the slot.

use std::ffi::CStr;
use std::time::Duration;

use asterism_platform_esp32::sys::{self, StackIn, ThreadSpec};
use asterism_plugin_ota_esp32::{Ota, OtaError, Phase, Upload};
use asterism_plugin_webui::update::{
    needs_of, Gate, Hardening, Options, UpdateError, UpdatePhase, UpdateStatus, Updater, UploadSink,
};
use esp_idf_svc::hal::cpu::Core;
use log::warn;

/// The board's update service, as the web UI sees it.
#[derive(Clone)]
pub struct OtaUpdater {
    pub(crate) ota: Ota,
}

fn map_err(e: OtaError) -> UpdateError {
    let needs = match &e {
        OtaError::Update(err) => needs_of(err),
        OtaError::Refused(asterism_plugin_ota::Refusal::PendingInstall) => {
            Some(asterism_plugin_webui::update::Needs::ReplacePending)
        }
        _ => None,
    };
    UpdateError {
        message: e.to_string(),
        needs,
    }
}

/// The label of the running app partition (`ota_0`, `ota_1`).
fn running_slot() -> Option<String> {
    // SAFETY: returns a pointer into ESP-IDF's static partition table, or
    // null; the label is a NUL-terminated array inside it.
    unsafe {
        let p = esp_idf_svc::sys::esp_ota_get_running_partition();
        if p.is_null() {
            return None;
        }
        let label = CStr::from_ptr((*p).label.as_ptr());
        label.to_str().ok().map(str::to_string)
    }
}

/// The size of the slot an update goes to, plus the manifest.
fn max_upload() -> u64 {
    // SAFETY: as above; a null argument means "after the running one".
    let size = unsafe {
        let p = esp_idf_svc::sys::esp_ota_get_next_update_partition(core::ptr::null());
        if p.is_null() {
            0
        } else {
            u64::from((*p).size)
        }
    };
    size + asterism_plugin_ota::manifest::LEN as u64
}

struct OtaUpload(Option<Upload>);

impl UploadSink for OtaUpload {
    fn write(&mut self, chunk: &[u8]) -> Result<(), UpdateError> {
        match self.0.as_mut() {
            Some(u) => u.write(chunk).map_err(map_err),
            None => Err(UpdateError::new("the update already ended")),
        }
    }

    fn finish(mut self: Box<Self>) -> Result<Option<String>, UpdateError> {
        match self.0.take() {
            Some(u) => u.finish().map_err(map_err),
            None => Err(UpdateError::new("the update already ended")),
        }
    }

    fn abort(mut self: Box<Self>) {
        if let Some(u) = self.0.take() {
            u.abort();
        }
    }
}

impl Updater for OtaUpdater {
    fn status(&self) -> UpdateStatus {
        let s = self.ota.status();
        UpdateStatus {
            running_version: s.running_version.to_string(),
            slot: running_slot(),
            board: s.board,
            key_id: s.key_id,
            development_key: s.development_key,
            hardening: if s.secure_boot {
                Hardening::SecureBoot
            } else if s.hardened {
                Hardening::FlashEncryption
            } else {
                Hardening::Off
            },
            unconfirmed: s.unconfirmed,
            phase: match s.phase {
                Phase::Idle => UpdatePhase::Idle,
                Phase::Checking => UpdatePhase::Checking,
                Phase::Receiving { received, total } => UpdatePhase::Receiving { received, total },
                Phase::Installed { version } => UpdatePhase::Installed { version },
                Phase::Failed { error } => UpdatePhase::Failed { error },
            },
            last_result: s.last_result,
            auto_update: s.auto_update,
            max_upload: max_upload(),
            can_fetch: true,
        }
    }

    fn begin_upload(
        &self,
        gate: Gate,
        options: Options,
    ) -> Result<Box<dyn UploadSink>, UpdateError> {
        self.ota
            .begin_upload(gate, options)
            .map(|u| Box::new(OtaUpload(Some(u))) as Box<dyn UploadSink>)
            .map_err(map_err)
    }

    fn check(
        &self,
        gate: Gate,
        options: Options,
        prefix: &[u8],
        size: u64,
    ) -> Result<Option<String>, UpdateError> {
        self.ota.check(gate, options, prefix, size).map_err(map_err)
    }

    fn fetch_latest(&self, gate: Gate, options: Options) -> Result<(), UpdateError> {
        self.ota.fetch_latest(gate, options).map_err(map_err)
    }

    fn set_auto_update(&self, gate: Gate, on: bool) -> Result<(), UpdateError> {
        let ota = self.ota.clone();
        match crate::on_internal_stack(move || ota.set_auto_update(gate, on)) {
            Some(r) => r.map_err(map_err),
            None => Err(UpdateError::new("could not start the settings writer")),
        }
    }

    fn restart(&self, gate: Gate) -> Result<(), UpdateError> {
        // Check the gate here so a refusal reaches the page; the restart
        // itself waits a second so the "Restarting" page is sent first.
        asterism_plugin_ota::authorize_settings(gate)
            .map_err(|r| UpdateError::new(r.to_string()))?;
        let ota = self.ota.clone();
        let spawned = sys::spawn(
            ThreadSpec {
                name: c"webui-ota-rst",
                core: Core::Core0,
                priority: 5,
                stack: 4 * 1024,
                stack_in: StackIn::Internal,
            },
            move || {
                std::thread::sleep(Duration::from_secs(1));
                if let Err(e) = ota.restart(gate) {
                    warn!("webui: restart into the update refused: {e}");
                }
            },
        );
        spawned
            .map(|_| ())
            .map_err(|e| UpdateError::new(format!("could not restart: {e}")))
    }
}
