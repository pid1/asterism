//! # asterism-ble-onboard
//!
//! Everything about Bluetooth LE onboarding that does not need a Bluetooth
//! stack, so it runs and is tested on a desktop:
//!
//! - [`uuid`]: the GATT service and characteristic UUIDs;
//! - [`field`]: the settings a client may write, their NVS keys and
//!   types, and every provisioning key (for validation);
//! - [`validate`]: the same rules as `firmware/tools/provision.py`;
//! - [`staging`]: settings written over Bluetooth are staged in RAM and
//!   turned into one ordered list of NVS writes only on "apply", after the
//!   whole merged configuration has passed validation;
//! - [`wire`]: the byte formats of every characteristic (TLV records,
//!   setting writes, control commands, ATT error codes);
//! - [`machine`]: the onboarding window and pairing state machine;
//! - [`button`]: short and long presses from button samples.
//!
//! The profile itself is documented in `docs/ble-onboarding.md`. The
//! NimBLE glue lives in `firmware/asterism-plugin-ble-onboard`.
//!
//! Nothing here formats a secret: [`field::Settings`], [`staging::Plan`]
//! and [`machine::Passkey`] print key names only, and problems name keys,
//! never values.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

pub mod button;
pub mod field;
pub mod machine;
pub mod staging;
pub mod uuid;
pub mod validate;
pub mod wire;

pub use field::{BoardCaps, Field, Settings};
pub use machine::{Action, Onboarding, Pairing, Passkey, Policy};
pub use staging::{Plan, Write};
pub use validate::{Code, Problem};

/// The profile version in the Info characteristic. It changes only for an
/// incompatible change; new fields and records are added without one.
pub const PROFILE_VERSION: u8 = 1;
