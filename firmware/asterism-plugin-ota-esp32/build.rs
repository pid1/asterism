//! Compiles in the public key that update packages must be signed with.
//!
//! `ASTERISM_OTA_PUBKEY_FILE` names an Ed25519 public key in PEM (an
//! absolute path, or relative to the repository root). Unset, the build
//! uses the development key in `firmware/keys/ota-dev-DO-NOT-USE.pub.pem`,
//! whose private half is in the repository: such a board accepts images
//! anyone can sign, and says so at boot. Release builds set the variable
//! to `firmware/keys/ota-release.pub.pem`, and the release workflow checks
//! the image holds that key and not the development one.
//!
//! `ASTERISM_HARDENED=1` (set by `harden build`) marks a build with flash
//! encryption and encrypted settings: its board id ends in `-hardened`.
//! `ASTERISM_SECURE_BOOT=1` as well (`harden build --secure-boot`) marks one
//! that also has Secure Boot v2: its board id ends in `-hardened-sb`.

use std::path::PathBuf;

fn read_key(p: &PathBuf) -> [u8; 32] {
    let text = std::fs::read_to_string(p)
        .unwrap_or_else(|e| panic!("update public key {}: {e}", p.display()));
    asterism_plugin_ota::pem::parse_public_key(&text)
        .unwrap_or_else(|e| panic!("update public key {}: {e}", p.display()))
}

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest_dir.join("../..");
    let dev = root.join("firmware/keys/ota-dev-DO-NOT-USE.pub.pem");
    println!("cargo::rerun-if-env-changed=ASTERISM_OTA_PUBKEY_FILE");
    println!("cargo::rerun-if-env-changed=ASTERISM_HARDENED");
    println!("cargo::rerun-if-env-changed=ASTERISM_SECURE_BOOT");
    println!("cargo::rerun-if-changed={}", dev.display());
    let path = match std::env::var_os("ASTERISM_OTA_PUBKEY_FILE") {
        Some(p) if !p.is_empty() => {
            let p = PathBuf::from(p);
            if p.is_absolute() {
                p
            } else {
                root.join(p)
            }
        }
        _ => dev.clone(),
    };
    println!("cargo::rerun-if-changed={}", path.display());
    let key = read_key(&path);
    let is_dev = key == read_key(&dev);
    let hardened = std::env::var("ASTERISM_HARDENED").is_ok_and(|v| v == "1");
    let secure_boot = std::env::var("ASTERISM_SECURE_BOOT").is_ok_and(|v| v == "1");
    assert!(
        hardened || !secure_boot,
        "ASTERISM_SECURE_BOOT=1 needs ASTERISM_HARDENED=1: Secure Boot comes only with `harden build`"
    );
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("ota_key.rs");
    std::fs::write(
        &out,
        format!(
            "/// The Ed25519 public key updates must be signed with.\n\
             pub const PUBLIC_KEY: [u8; 32] = {key:?};\n\
             /// True if that is the development key (anyone can sign with it).\n\
             pub const DEV_KEY: bool = {is_dev};\n\
             /// Built with flash encryption and encrypted settings.\n\
             pub const HARDENED: bool = {hardened};\n\
             /// Built with Secure Boot v2 as well.\n\
             pub const SECURE_BOOT: bool = {secure_boot};\n"
        ),
    )
    .unwrap();
}
