//! Chip, flash, PSRAM and heap reporting.

use esp_idf_svc::sys;
use log::info;

const MIB: usize = 1024 * 1024;

/// `esp_chip_info.h` is not in esp-idf-sys's bindings, so its one function and
/// struct are declared here, matching ESP-IDF v5.
mod chip_info {
    #[repr(C)]
    #[derive(Default)]
    pub struct EspChipInfo {
        pub model: u32, // esp_chip_model_t
        pub features: u32,
        pub revision: u16, // MXX: major M, minor XX
        pub cores: u8,
    }

    pub const CHIP_ESP32S3: u32 = 9;
    pub const FEATURE_WIFI_BGN: u32 = 1 << 1;
    pub const FEATURE_BLE: u32 = 1 << 4;

    extern "C" {
        pub fn esp_chip_info(out_info: *mut EspChipInfo);
    }
}

pub fn log_boot_report() {
    use chip_info::*;

    // SAFETY: esp_get_idf_version returns a static NUL-terminated string.
    let idf = unsafe { core::ffi::CStr::from_ptr(sys::esp_get_idf_version()) };
    info!("ESP-IDF {}", idf.to_str().unwrap_or("(unreadable)"));

    let mut chip = EspChipInfo::default();
    // SAFETY: esp_chip_info fills the struct it is given, whose layout matches.
    unsafe { esp_chip_info(&mut chip) };
    let model = match chip.model {
        CHIP_ESP32S3 => "ESP32-S3",
        _ => "unexpected chip",
    };
    let features = chip.features;
    // No CHIP_FEATURE_EMB_PSRAM here: it reads "no" on the ESP32-S3R8, whose
    // PSRAM is in the package. The PSRAM line below is the real test.
    info!(
        "Chip: {model} rev v{}.{}, {} cores, Wi-Fi: {}, BLE: {}",
        chip.revision / 100,
        chip.revision % 100,
        chip.cores,
        yes_no(features & FEATURE_WIFI_BGN != 0),
        yes_no(features & FEATURE_BLE != 0),
    );

    let mut flash_size: u32 = 0;
    // SAFETY: a null chip means the main flash chip; the size is written out.
    let err = unsafe { sys::esp_flash_get_size(core::ptr::null_mut(), &mut flash_size) };
    if err == sys::ESP_OK {
        info!("Flash: {} MB", flash_size as usize / MIB);
    } else {
        info!("Flash: size unknown (error {err})");
    }

    // SAFETY: plain queries with no arguments.
    let (psram_ok, psram_size) =
        unsafe { (sys::esp_psram_is_initialized(), sys::esp_psram_get_size()) };
    if psram_ok {
        info!("PSRAM: {} MB initialised", psram_size / MIB);
    } else {
        info!("PSRAM: not initialised");
    }

    // SAFETY: plain query.
    let reason = unsafe { sys::esp_reset_reason() };
    info!("Reset reason: {}", reset_reason(reason));

    asterism_platform_esp32::sys::log_heap("at boot");
}

fn yes_no(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        "no"
    }
}

fn reset_reason(r: sys::esp_reset_reason_t) -> &'static str {
    match r {
        sys::esp_reset_reason_t_ESP_RST_POWERON => "power-on",
        sys::esp_reset_reason_t_ESP_RST_SW => "software restart",
        sys::esp_reset_reason_t_ESP_RST_PANIC => "panic",
        sys::esp_reset_reason_t_ESP_RST_INT_WDT => "interrupt watchdog",
        sys::esp_reset_reason_t_ESP_RST_TASK_WDT => "task watchdog",
        sys::esp_reset_reason_t_ESP_RST_WDT => "other watchdog",
        sys::esp_reset_reason_t_ESP_RST_DEEPSLEEP => "deep sleep wake",
        sys::esp_reset_reason_t_ESP_RST_BROWNOUT => "brownout",
        sys::esp_reset_reason_t_ESP_RST_USB => "USB reset",
        sys::esp_reset_reason_t_ESP_RST_JTAG => "JTAG reset",
        _ => "other",
    }
}
