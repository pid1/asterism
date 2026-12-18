//! The flash budget for the web UI's pages: gzipped assets plus the text
//! of every page, rendered with example data, must stay within
//! `ASSET_BUDGET` (about 150 KB). CI runs this with the other tests.

use asterism_plugin_webui::assets::{assets_gz_len, ASSET_BUDGET};
use asterism_plugin_webui::html::{self, Chrome, Nav, PasswordNotice, SettingsNotice};
use asterism_plugin_webui::settings::{SecretState, Settings, Value};
use asterism_plugin_webui::status::StatusView;
use asterism_plugin_webui::update::{UpdatePhase, UpdateStatus};

fn chrome(csrf: Option<&str>) -> Chrome<'_> {
    Chrome {
        title: "Example",
        node: Some("123456"),
        nav: Nav::None,
        csrf,
        default_password: true,
        version: "0.1.0",
        board: "generic ESP32-S3",
    }
}

#[test]
fn assets_and_pages_fit_the_budget() {
    let csrf = "0123456789abcdef0123456789abcdef";
    let mut s = Settings::new();
    s.set("wifi_ssid", Value::Text("example-network".into()));
    s.set("wifi_pass", Value::Secret(SecretState::Set));
    s.set("node_number", Value::Text("123456".into()));
    let mut pages = Vec::new();
    let mut p = String::new();
    html::status_page(&mut p, &chrome(None), &StatusView::default(), None);
    pages.push(("status", p.len()));
    let mut p = String::new();
    html::login_page(&mut p, &chrome(None), csrf, None);
    pages.push(("login", p.len()));
    let mut p = String::new();
    html::settings_page(
        &mut p,
        &chrome(Some(csrf)),
        &s,
        SettingsNotice::None,
        true,
        true,
        true,
    );
    pages.push(("settings", p.len()));
    let mut p = String::new();
    html::password_page(&mut p, &chrome(Some(csrf)), PasswordNotice::None);
    pages.push(("password", p.len()));
    let mut p = String::new();
    let st = UpdateStatus {
        running_version: "0.1.0".into(),
        slot: Some("ota_0".into()),
        board: "esp32s3-generic".into(),
        key_id: "0123456789abcdef".into(),
        development_key: true,
        hardening: asterism_plugin_webui::update::Hardening::SecureBoot,
        unconfirmed: false,
        phase: UpdatePhase::Installed {
            version: Some("0.2.0".into()),
        },
        last_result: Some("updated to 0.1.0; self-test passed".into()),
        auto_update: false,
        max_upload: 3 * 1024 * 1024,
        can_fetch: true,
    };
    html::firmware_page(&mut p, &chrome(Some(csrf)), true, Some(&st), None);
    pages.push(("firmware", p.len()));

    let assets = assets_gz_len();
    let page_total: usize = pages.iter().map(|(_, n)| n).sum();
    println!(
        "web UI: gzipped assets {assets} B; pages {pages:?}; total {} B of {ASSET_BUDGET} B",
        assets + page_total
    );
    assert!(
        assets + page_total <= ASSET_BUDGET,
        "web UI over budget: {} bytes",
        assets + page_total
    );
    // Each page also fits the capacity the firmware allocates for it, so
    // pages are built without reallocation.
    for (name, n) in pages {
        assert!(n < 16 * 1024, "{name} page is {n} bytes");
    }
}
