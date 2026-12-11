//! Passes ESP-IDF's build settings to rustc.
//!
//! The firmware reads all of its configuration (Wi-Fi, node number, node
//! password, test clients) from NVS at boot, written there by
//! `firmware/tools/provision.py` at flash time. This build script reads no
//! secrets file and no credential variables, so the image is the same for
//! everyone and safe to share.

fn main() {
    embuild::espidf::sysenv::output();
}
