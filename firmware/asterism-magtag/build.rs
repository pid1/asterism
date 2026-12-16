//! Passes ESP-IDF's build settings to rustc.
//!
//! The firmware reads all of its configuration (Wi-Fi, node number, node
//! password, test clients) from NVS at boot, written there by
//! `firmware/tools/provision.py` at flash time. This build script reads no
//! secrets file and no credential variables, so the image is the same for
//! everyone and safe to share.

fn main() {
    embuild::espidf::sysenv::output();
    // The startup recorder (idf/components/boot_recorder) sits in front of
    // these ESP-IDF calls; ESP-IDF has no hooks this early.
    for f in [
        "esp_rtc_init",
        "esp_mspi_pin_init",
        "esp_psram_chip_init",
        "esp_psram_init",
        "esp_psram_extram_test",
        "esp_brownout_init",
        "esp_usb_console_init",
        "esp_rom_software_reset_system",
        "esp_restart_noos",
        "esp_panic_handler",
    ] {
        println!("cargo:rustc-link-arg-bins=-Wl,--wrap={f}");
    }
}
