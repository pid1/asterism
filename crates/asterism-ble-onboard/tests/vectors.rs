//! Runs tests/validation-vectors.txt through [`validate`]. The same file is
//! run through `firmware/tools/provision.py` by the conformance self-tests,
//! so the firmware's Bluetooth validation and provisioning over USB agree.

use asterism_ble_onboard::validate::validate;
use asterism_ble_onboard::Settings;

fn base() -> Settings {
    let mut s = Settings::new();
    s.set("wifi_ssid", "example-network");
    s.set("wifi_pass", "example-passphrase");
    s.set("node_number", "123456");
    s
}

#[test]
fn shared_validation_vectors() {
    let text = include_str!("validation-vectors.txt");
    let mut name = String::new();
    let mut s = base();
    let mut cases = 0;
    for line in text.lines() {
        let line = line.trim_end();
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        let (cmd, rest) = line.split_once(' ').unwrap_or((line, ""));
        match cmd {
            "case" => {
                name = rest.to_string();
                s = base();
            }
            "set" => {
                let (k, v) = rest.split_once(' ').unwrap_or((rest, ""));
                s.set(k, v);
            }
            "unset" => s.remove(rest),
            "expect" => {
                cases += 1;
                let problems = validate(&s);
                if rest == "ok" {
                    assert!(problems.is_empty(), "{name}: {problems:?}");
                } else {
                    assert_eq!(
                        problems.first().and_then(|p| p.key),
                        Some(rest),
                        "{name}: {problems:?}"
                    );
                }
            }
            _ => panic!("bad line: {line}"),
        }
    }
    assert!(cases > 20);
}
