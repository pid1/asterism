//! # asterism-plugin-ota
//!
//! Over-the-air updates for Asterism boards, without the I/O. Everything an
//! update decides is here and tested on a laptop; the board's half
//! (`firmware/asterism-plugin-ota-esp32`) only moves bytes: from the web UI
//! or GitHub into the inactive app slot, and the slot's state to and from
//! ESP-IDF.
//!
//! - [`manifest`]: the 184-byte signed manifest that heads an update
//!   package, and Ed25519 verification against the key the running
//!   firmware was built with.
//! - [`version`]: release versions and their order (downgrades need
//!   confirmation).
//! - [`image`]: the ESP-IDF app image header check.
//! - [`session`]: one update, chunk by chunk, with the admin gate and the
//!   override; nothing is written before the manifest is accepted, and
//!   nothing may boot before the hash matches.
//! - [`selftest`]: the post-boot self-test that confirms a new image (or
//!   lets the bootloader revert it).
//! - [`schedule`]: the opt-in daily auto-update check.
//! - [`fetch`]: the release URL and the redirect rules.
//! - [`pem`]: Ed25519 keys in OpenSSL's PEM files.
//!
//! ## Why Ed25519 over a signed manifest
//!
//! Signature checking here is done by the application, before the new slot
//! is marked bootable. It is not Secure Boot and burns no eFuses. Ed25519
//! is cheap to verify once per update on an ESP32-S3 (one signature over
//! 120 bytes; the image itself is only hashed, with SHA-256, as it
//! streams), its keys and signatures are small (32 and 64 bytes), signing
//! is deterministic (no random nonce to get wrong in CI), and OpenSSL signs
//! and verifies it (`openssl pkeyutl -rawin`), so the release job needs no
//! project code to sign. `ed25519-dalek` is the most widely used Rust
//! implementation, audited, `no_std`, and BSD-3-Clause like this project. Ed25519 hashes the whole message
//! twice, so it signs the small manifest (which carries the image's
//! SHA-256), never the 1.5 MB image, and the board never holds the image in
//! RAM.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

pub mod fetch;
pub mod image;
pub mod manifest;
pub mod pem;
pub mod schedule;
pub mod selftest;
pub mod session;
pub mod slots;
pub mod version;

pub use manifest::Manifest;
pub use session::{
    authorize, authorize_settings, check_pending, preflight, Accepted, Error, Gate, Options,
    Policy, Refusal, Session, Signed, Sink, SinkError, Source, Verified,
};
pub use version::Version;

/// The board id an update must carry: the board's own id, with
/// `-hardened` for builds with flash encryption and encrypted settings
/// (their settings are unreadable to a normal build, so the two never
/// replace each other).
pub fn board_id(board: &str, hardened: bool) -> alloc::string::String {
    if hardened {
        alloc::format!("{board}-hardened")
    } else {
        board.into()
    }
}
