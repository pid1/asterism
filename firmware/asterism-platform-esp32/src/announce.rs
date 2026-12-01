//! Audio announcements on the board (`announce` feature, on in both board
//! builds): `*70` status and link changes, played by the core's announcer
//! with `asterism-plugin-announce` as the voice.
//!
//! Sound: speech from a phrase bank in a raw flash partition labelled
//! `phrases` (256 KiB at 0x620000 in `firmware/partitions.csv`, written with
//! `flash-phrases`), memory-mapped so the clips stay in flash and never
//! occupy RAM; tones and CW when the partition is erased or does not hold a
//! valid bank (see docs/configuration.md, "Announcements").
//!
//! Provisioning keys: `announce` (default true) and `announce_mode`
//! (`local`, the default, or `all`).

use asterism_core::announce::{AnnounceConfig, Voice};

use crate::config::DeviceConfig;

/// Label of the flash partition a phrase bank is read from.
pub const PARTITION_LABEL: &str = "phrases";

/// What [`setup`] decided, for the node thread.
pub type Announcer = (AnnounceConfig, Box<dyn Voice + Send>);

/// The announcer for `cfg`, or `None` when announcements are off (or not
/// built in), with a line for the log.
#[cfg(feature = "announce")]
pub fn setup(cfg: &DeviceConfig) -> (Option<Announcer>, String) {
    use asterism_plugin_announce::AnnounceVoice;
    if !cfg.announce {
        return (None, "announcements: off (announce = false)".into());
    }
    let config = AnnounceConfig {
        audience: cfg.announce_audience,
        ..AnnounceConfig::default()
    };
    let mode = cfg.announce_audience.as_str();
    match phrase_bank() {
        Ok(bank) => {
            let line = format!(
                "announcements: on, audience {mode}, phrase bank in flash partition `{PARTITION_LABEL}`: version {}, {} clips, {} bytes, CRC ok; tones and CW as fallback",
                asterism_plugin_announce::bank::VERSION,
                bank.len(),
                bank.byte_len()
            );
            (
                Some((config, Box::new(AnnounceVoice::new(Some(bank))))),
                line,
            )
        }
        Err(why) => (
            Some((config, Box::new(AnnounceVoice::tones_and_cw()))),
            format!("announcements: on, audience {mode}, tones and CW ({why})"),
        ),
    }
}

/// Without the `announce` feature: nothing.
#[cfg(not(feature = "announce"))]
pub fn setup(cfg: &DeviceConfig) -> (Option<Announcer>, String) {
    let line = if cfg.announce {
        "announcements: not built in (feature `announce` off)"
    } else {
        "announcements: off"
    };
    (None, line.into())
}

/// Maps the `phrases` partition and checks the bank in it. The mapping is
/// kept for the life of the program (the bank borrows it).
#[cfg(feature = "announce")]
fn phrase_bank() -> Result<asterism_plugin_announce::PhraseBank<&'static [u8]>, String> {
    use esp_idf_svc::sys;
    // SAFETY: the label is a NUL-terminated C string; the call only reads
    // the partition table.
    let part = unsafe {
        sys::esp_partition_find_first(
            sys::esp_partition_type_t_ESP_PARTITION_TYPE_DATA,
            sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_ANY,
            c"phrases".as_ptr(),
        )
    };
    if part.is_null() {
        return Err(format!("no `{PARTITION_LABEL}` partition"));
    }
    // SAFETY: `part` is a non-null pointer into the partition table, valid
    // for the life of the program.
    let size = unsafe { (*part).size } as usize;
    let mut ptr: *const core::ffi::c_void = core::ptr::null();
    let mut handle: sys::esp_partition_mmap_handle_t = 0;
    // SAFETY: maps `size` bytes of the partition read-only into the data
    // address space; `ptr` and `handle` are valid out-pointers.
    let err = unsafe {
        sys::esp_partition_mmap(
            part,
            0,
            size,
            sys::esp_partition_mmap_memory_t_ESP_PARTITION_MMAP_DATA,
            &mut ptr,
            &mut handle,
        )
    };
    if err != sys::ESP_OK || ptr.is_null() {
        return Err(format!("could not map `{PARTITION_LABEL}` (error {err})"));
    }
    // SAFETY: the mapping covers `size` bytes, is never unmapped (the handle
    // is not released) and flash is not written while the node runs.
    let bytes: &'static [u8] = unsafe { core::slice::from_raw_parts(ptr.cast::<u8>(), size) };
    asterism_plugin_announce::PhraseBank::parse(bytes)
        .map_err(|e| format!("`{PARTITION_LABEL}` holds no valid phrase bank: {e}"))
}
