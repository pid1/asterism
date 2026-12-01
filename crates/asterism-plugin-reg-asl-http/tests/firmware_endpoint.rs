//! Firmware registers only with the real service, over HTTPS with the CA
//! bundle, and has no way to be pointed elsewhere.
//!
//! The host (`asterism-platform-host`) can register with a local mock for
//! the conformance harness (`[registration_mock]`, plain HTTP to a loopback
//! address). That code lives only in the host crate, which firmware does not
//! link. These checks read the firmware sources (a separate Cargo workspace
//! built with another toolchain) so a change that adds an override fails
//! `tests` on the host.

use std::fs;
use std::path::{Path, PathBuf};

use asterism_plugin_reg_asl_http::REGISTER_URL;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("repository root")
        .to_path_buf()
}

/// Every `.rs` file under `dir`, with its text.
fn rust_sources(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).unwrap_or_else(|e| panic!("{}: {e}", d.display())) {
            let p = e.unwrap().path();
            if p.is_dir() {
                if p.file_name()
                    .is_some_and(|n| n == "target" || n == ".embuild")
                {
                    continue;
                }
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                let text = fs::read_to_string(&p).unwrap();
                out.push((p, text));
            }
        }
    }
    out
}

/// Every `Cargo.toml` under `dir`.
fn manifests(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                if p.file_name()
                    .is_some_and(|n| n == "target" || n == ".embuild")
                {
                    continue;
                }
                stack.push(p);
            } else if p.file_name().is_some_and(|n| n == "Cargo.toml") {
                out.push((p.clone(), fs::read_to_string(&p).unwrap()));
            }
        }
    }
    out
}

#[test]
fn the_endpoint_is_the_real_service_over_https() {
    assert_eq!(REGISTER_URL, "https://register.allstarlink.org/");
}

#[test]
fn firmware_posts_registrations_only_to_register_url() {
    let src = repo().join("firmware");
    let files = rust_sources(&src);
    assert!(
        files
            .iter()
            .any(|(p, _)| p.ends_with("asterism-platform-esp32/src/registration.rs")),
        "firmware registration module not found under {}",
        src.display()
    );
    let mut calls = 0;
    for (path, text) in &files {
        for (i, _) in text.match_indices("post_json(") {
            // The definition in https.rs takes `url: &str`.
            if text[..i].ends_with("fn ") {
                continue;
            }
            calls += 1;
            let args = text[i + "post_json(".len()..].trim_start();
            assert!(
                args.starts_with("REGISTER_URL"),
                "{}: post_json called with a URL other than REGISTER_URL",
                path.display()
            );
        }
    }
    assert!(calls >= 1, "firmware no longer posts registrations?");
}

#[test]
fn firmware_has_no_plain_http_or_mock_override() {
    for (path, text) in rust_sources(&repo().join("firmware")) {
        for needle in [
            "http://",
            "registration_mock",
            "insecure_plain_http",
            "with_backoff",
        ] {
            assert!(
                !text.contains(needle),
                "{} contains {needle:?}: firmware must register only with REGISTER_URL over HTTPS",
                path.display()
            );
        }
    }
    for (path, text) in manifests(&repo().join("firmware")) {
        assert!(
            !text.contains("asterism-platform-host"),
            "{} depends on the host platform crate (which has the registration mock)",
            path.display()
        );
    }
}

#[test]
fn firmware_https_checks_certificates_with_the_ca_bundle() {
    let https = repo().join("firmware/asterism-platform-esp32/src/https.rs");
    let text = fs::read_to_string(&https).unwrap();
    assert!(
        text.contains("crt_bundle_attach: Some(esp_idf_svc::sys::esp_crt_bundle_attach)"),
        "{}: the HTTP client must attach ESP-IDF's CA bundle",
        https.display()
    );
    for weak in ["skip_cert_common_name_check: true", "use_global_ca_store"] {
        assert!(!text.contains(weak), "{}: {weak}", https.display());
    }
}
