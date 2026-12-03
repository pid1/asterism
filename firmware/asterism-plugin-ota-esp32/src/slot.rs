//! The inactive app slot, written through ESP-IDF's OTA API.
//!
//! The slot is opened lazily, on the first image byte, so a refused
//! manifest erases nothing. `OTA_WITH_SEQUENTIAL_WRITES` erases one 4 KB
//! sector at a time as the image arrives, instead of the whole 3 MB slot
//! up front (several seconds with the other core stalled). Dropping a slot
//! that was not finished aborts the update; the slot is then simply not
//! bootable.
//!
//! Flash writes disable the cache, so they must run on a task whose stack
//! is in internal RAM (ESP-IDF asserts it); the update thread's is.

use asterism_plugin_ota::slots::{self, OtaEntry};
use esp_idf_svc::sys;

/// Bytes between the two `otadata` entries (one flash sector each).
const OTADATA_SECTOR: usize = 4096;

/// The next app slot (the one not running).
pub struct Slot {
    part: *const sys::esp_partition_t,
    handle: Option<sys::esp_ota_handle_t>,
}

impl Slot {
    /// The slot an update would go to. Fails if the partition table has no
    /// second app slot.
    pub fn next() -> anyhow::Result<Slot> {
        // SAFETY: plain query; partition descriptors are static.
        let part = unsafe { sys::esp_ota_get_next_update_partition(core::ptr::null()) };
        if part.is_null() {
            anyhow::bail!("no update slot in the partition table");
        }
        Ok(Slot { part, handle: None })
    }

    /// The slot's size in bytes.
    pub fn size(&self) -> u32 {
        // SAFETY: `part` is a valid static descriptor.
        unsafe { (*self.part).size }
    }

    /// The slot's label (`ota_0` or `ota_1`).
    pub fn label(&self) -> String {
        // SAFETY: `label` is a NUL-terminated array in a static descriptor.
        unsafe { core::ffi::CStr::from_ptr((*self.part).label.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    }

    /// True once the first image byte was written (the slot is open).
    pub fn is_open(&self) -> bool {
        self.handle.is_some()
    }

    /// This slot's index (0 for `ota_0`).
    fn index(&self) -> u32 {
        // SAFETY: `part` is a valid static descriptor.
        unsafe {
            (*self.part)
                .subtype
                .wrapping_sub(sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_APP_OTA_MIN)
        }
    }

    /// Before the first write: if `otadata` points at this slot (an update
    /// installed here waits for a restart), erases that entry so the
    /// bootloader goes back to the running slot's, and a half-written slot
    /// is never booted as the pending update. Returns whether an entry was
    /// erased.
    pub fn clear_pending_entry(&self) -> Result<bool, i32> {
        let Some(od) = Otadata::find() else {
            return Ok(false);
        };
        let entries = od.read()?;
        match slots::entry_to_clear(entries, app_count(), self.index()) {
            None => Ok(false),
            Some(i) => od.erase(i).map(|()| true),
        }
    }

    /// Before this slot is set as the boot partition: erases an active
    /// entry that names this slot and, if no valid entry then names the
    /// running slot, makes one for it (boot partition, marked valid). See
    /// [`slots::prepare_activation`] for why.
    fn prepare_otadata(&self) -> Result<(), i32> {
        let Some(od) = Otadata::find() else {
            return Ok(());
        };
        let Some(running) = running_index() else {
            return Ok(());
        };
        let entries = od.read()?;
        let p = slots::prepare_activation(entries, app_count(), running, self.index());
        if let Some(i) = p.erase {
            log::warn!(
                "update: otadata entry {i} still named {} although ota_{running} is running; erased so ota_{running} stays the fallback",
                self.label()
            );
            od.erase(i)?;
        }
        if p.adopt_running {
            log::warn!("update: no valid otadata entry names the running slot ota_{running}; writing one first");
            // SAFETY: the running partition is a valid static descriptor.
            let e =
                unsafe { sys::esp_ota_set_boot_partition(sys::esp_ota_get_running_partition()) };
            if e != sys::ESP_OK {
                return Err(e);
            }
            // SAFETY: plain call; marks the (now active) running entry valid.
            let e = unsafe { sys::esp_ota_mark_app_valid_cancel_rollback() };
            if e != sys::ESP_OK {
                return Err(e);
            }
        }
        Ok(())
    }

    /// Writes the next bytes of the image (opening the slot first if
    /// needed). Returns the ESP-IDF error code on failure.
    pub fn write(&mut self, data: &[u8]) -> Result<(), i32> {
        let h = match self.handle {
            Some(h) => h,
            None => {
                let mut h: sys::esp_ota_handle_t = 0;
                // SAFETY: valid partition; `h` receives the handle.
                let e = unsafe {
                    sys::esp_ota_begin(self.part, sys::OTA_WITH_SEQUENTIAL_WRITES as usize, &mut h)
                };
                if e != sys::ESP_OK {
                    return Err(e);
                }
                self.handle = Some(h);
                h
            }
        };
        // SAFETY: valid handle; reads exactly data.len() bytes.
        let e = unsafe { sys::esp_ota_write(h, data.as_ptr().cast(), data.len()) };
        if e == sys::ESP_OK {
            Ok(())
        } else {
            Err(e)
        }
    }

    /// Ends the write (ESP-IDF checks the whole image: segments, checksum
    /// and appended SHA-256) and makes the slot the one that boots next.
    /// Call only after the update session verified the image.
    pub fn activate(mut self) -> Result<(), i32> {
        let Some(h) = self.handle.take() else {
            return Err(sys::ESP_ERR_INVALID_STATE);
        };
        // SAFETY: valid handle, consumed here.
        let e = unsafe { sys::esp_ota_end(h) };
        if e != sys::ESP_OK {
            return Err(e);
        }
        // Make sure an entry for the running slot survives, so a new image
        // that fails is rolled back to it (slots::prepare_activation).
        self.prepare_otadata()?;
        // SAFETY: valid partition holding a validated image.
        let e = unsafe { sys::esp_ota_set_boot_partition(self.part) };
        if e != sys::ESP_OK {
            return Err(e);
        }
        // The invariant: a valid entry still names the running slot, so a
        // failing new image is rolled back to it. If not, undo the switch
        // rather than leave a board that could only boot the new image.
        if let (Some(od), Some(running)) = (Otadata::find(), running_index()) {
            let entries = od.read()?;
            if !slots::fallback_intact(entries, app_count(), running) {
                log::error!(
                    "update: after selecting {}, no otadata entry names the running ota_{running}; switching back and refusing the install",
                    self.label()
                );
                // SAFETY: as in prepare_otadata.
                unsafe {
                    sys::esp_ota_set_boot_partition(sys::esp_ota_get_running_partition());
                    sys::esp_ota_mark_app_valid_cancel_rollback();
                }
                return Err(sys::ESP_ERR_INVALID_STATE);
            }
        }
        Ok(())
    }
}

/// True if the app slot labelled `label` holds a complete image that
/// passes ESP-IDF's checks (segments, checksum, appended SHA-256).
pub fn slot_image_valid(label: &str) -> bool {
    let Ok(c) = std::ffi::CString::new(label) else {
        return false;
    };
    // SAFETY: plain query and a read-only verification into local structs.
    unsafe {
        let p = sys::esp_partition_find_first(
            sys::esp_partition_type_t_ESP_PARTITION_TYPE_APP,
            sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_ANY,
            c.as_ptr(),
        );
        if p.is_null() {
            return false;
        }
        let pos = sys::esp_partition_pos_t {
            offset: (*p).address,
            size: (*p).size,
        };
        let mut data: sys::esp_image_metadata_t = core::mem::zeroed();
        sys::esp_image_verify(
            sys::esp_image_load_mode_t_ESP_IMAGE_VERIFY_SILENT,
            &pos,
            &mut data,
        ) == sys::ESP_OK
    }
}

/// The label of the running app slot.
pub fn running_label() -> Option<String> {
    // SAFETY: plain query; the label is a NUL-terminated array in a static
    // descriptor.
    unsafe {
        let p = sys::esp_ota_get_running_partition();
        (!p.is_null()).then(|| {
            core::ffi::CStr::from_ptr((*p).label.as_ptr())
                .to_string_lossy()
                .into_owned()
        })
    }
}

/// The number of OTA app slots.
fn app_count() -> u32 {
    // SAFETY: plain query.
    u32::from(unsafe { sys::esp_ota_get_app_partition_count() })
}

/// The running slot's index (0 for `ota_0`), if it is an OTA slot.
fn running_index() -> Option<u32> {
    // SAFETY: plain query; static descriptor.
    unsafe {
        let p = sys::esp_ota_get_running_partition();
        if p.is_null() {
            return None;
        }
        let i = (*p)
            .subtype
            .wrapping_sub(sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_APP_OTA_MIN);
        (i < 16).then_some(i)
    }
}

/// The `otadata` partition: two entries, one flash sector each.
struct Otadata(*const sys::esp_partition_t);

impl Otadata {
    fn find() -> Option<Otadata> {
        // SAFETY: plain query; descriptors are static.
        let od = unsafe {
            sys::esp_partition_find_first(
                sys::esp_partition_type_t_ESP_PARTITION_TYPE_DATA,
                sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_DATA_OTA,
                core::ptr::null(),
            )
        };
        (!od.is_null()).then_some(Otadata(od))
    }

    /// Both entries, with ESP-IDF's own validity check (sequence set, CRC,
    /// state neither invalid nor aborted).
    fn read(&self) -> Result<[OtaEntry; 2], i32> {
        // SAFETY: reads into local, correctly sized buffers.
        unsafe {
            let mut raw: [sys::esp_ota_select_entry_t; 2] = core::mem::zeroed();
            for (i, e) in raw.iter_mut().enumerate() {
                let r = sys::esp_partition_read(
                    self.0,
                    i * OTADATA_SECTOR,
                    (e as *mut sys::esp_ota_select_entry_t).cast(),
                    core::mem::size_of::<sys::esp_ota_select_entry_t>(),
                );
                if r != sys::ESP_OK {
                    return Err(r);
                }
            }
            Ok([0, 1].map(|i| OtaEntry {
                seq: raw[i].ota_seq,
                valid: sys::bootloader_common_ota_select_valid(&raw[i]),
            }))
        }
    }

    fn erase(&self, i: usize) -> Result<(), i32> {
        // SAFETY: erases one sector inside the otadata partition.
        let r =
            unsafe { sys::esp_partition_erase_range(self.0, i * OTADATA_SECTOR, OTADATA_SECTOR) };
        if r == sys::ESP_OK {
            Ok(())
        } else {
            Err(r)
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            // SAFETY: valid handle, released here.
            unsafe { sys::esp_ota_abort(h) };
        }
    }
}
