//! Statpost is off unless the owner turns it on: the firmware reads the
//! `statpost` setting as false when it is not stored, starts the thread only
//! when it is true, and the web UI's setting defaults to off. These checks
//! read the firmware sources (a separate Cargo workspace built with another
//! toolchain), so a change that turns it on by default fails `tests` on the
//! host. (The host posts only with a `[statpost]` section, to a loopback
//! receiver: scenario STP-03.)

use std::fs;
use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("repository root")
        .to_path_buf()
}

fn read(rel: &str) -> String {
    let p = repo().join(rel);
    fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

#[test]
fn firmware_reads_statpost_as_off_when_unset() {
    let config = read("firmware/asterism-platform-esp32/src/config.rs");
    assert!(
        config.contains(r#"statpost: nvs.get_u8("statpost")?.unwrap_or(0) != 0,"#),
        "config.rs must read `statpost` as off when it is not stored"
    );
}

#[test]
fn firmware_starts_the_thread_only_when_on() {
    let lib = read("firmware/asterism-platform-esp32/src/lib.rs");
    let start = lib
        .find("fn start_statpost(")
        .expect("start_statpost in lib.rs");
    let body = &lib[start..];
    let gate = body.find("if !cfg.statpost {").expect("the setting's gate");
    let spawn = body
        .find("statpost::spawn_thread(")
        .expect("the thread's start");
    assert!(
        gate < spawn,
        "the thread must start only after the setting's check"
    );
    // Nothing else starts it.
    let files = [
        "firmware/asterism-platform-esp32/src/lib.rs",
        "firmware/asterism-platform-esp32/src/node.rs",
        "firmware/asterism-platform-esp32/src/registration.rs",
    ];
    let n: usize = files
        .iter()
        .map(|f| read(f).matches("statpost::spawn_thread(").count())
        .sum();
    assert_eq!(
        n, 1,
        "statpost::spawn_thread is called once, from start_statpost"
    );
}

#[test]
fn the_web_ui_setting_defaults_to_off() {
    let settings = read("crates/asterism-plugin-webui/src/settings.rs");
    assert!(settings.contains(r#"field!("statpost", "statpost", Kind::Flag { default: false }"#));
}
