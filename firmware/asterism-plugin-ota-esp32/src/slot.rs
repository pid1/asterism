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

use esp_idf_svc::sys;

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
        // SAFETY: valid partition holding a validated image.
        let e = unsafe { sys::esp_ota_set_boot_partition(self.part) };
        if e == sys::ESP_OK {
            Ok(())
        } else {
            Err(e)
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
