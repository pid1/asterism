//! The configuration in NVS (namespace `asterism`, the same storage the
//! firmware reads at boot and `provision` writes): read as text for
//! validation, and the commit of a [`Plan`]. Values are never logged; key
//! names are.

use asterism_ble_onboard::field::{Kind, KEYS};
use asterism_ble_onboard::{Plan, Settings, Write};
use asterism_platform_esp32::config::NAMESPACE;
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use esp_idf_svc::sys::{EspError, ESP_ERR_NVS_NOT_FOUND};
use log::info;

/// u8 flag: the last restart followed an apply, so open a window to show
/// the result. Cleared when read.
const AFTER_APPLY: &str = "ble_applied";
/// u8: open a window after every power-on.
const BOOT_WINDOW: &str = "ble_boot_window";

fn open(nvs: &EspDefaultNvsPartition, write: bool) -> Result<Option<EspNvs<NvsDefault>>, EspError> {
    match EspNvs::<NvsDefault>::new(nvs.clone(), NAMESPACE, write) {
        Ok(n) => Ok(Some(n)),
        Err(e) if e.code() == ESP_ERR_NVS_NOT_FOUND => Ok(None),
        Err(e) => Err(e),
    }
}

/// Every provisioning key that is set, as text (`secrets.toml` form).
pub fn read(nvs: &EspDefaultNvsPartition) -> Result<Settings, EspError> {
    let mut s = Settings::new();
    let Some(n) = open(nvs, false)? else {
        return Ok(s);
    };
    let mut buf = vec![0u8; 1024];
    for k in KEYS {
        let v = match k.kind {
            Kind::Str => n.get_str(k.nvs, &mut buf)?.map(str::to_owned),
            Kind::U16 => n.get_u16(k.nvs)?.map(|v| v.to_string()),
            Kind::U8 => n.get_u8(k.nvs)?.map(|v| v.to_string()),
            Kind::Bool => n
                .get_u8(k.nvs)?
                .map(|v| if v != 0 { "true" } else { "false" }.to_string()),
        };
        if let Some(v) = v {
            s.set(k.name, v);
        }
    }
    buf.fill(0);
    Ok(s)
}

/// Writes the plan in its order, then sets the after-apply flag.
pub fn commit(nvs: &EspDefaultNvsPartition, plan: &Plan) -> Result<(), EspError> {
    let n = EspNvs::<NvsDefault>::new(nvs.clone(), NAMESPACE, true)?;
    for w in &plan.writes {
        match w {
            Write::Str(k, v) => n.set_str(k, v)?,
            Write::U16(k, v) => n.set_u16(k, *v)?,
            Write::U8(k, v) => n.set_u8(k, *v)?,
            Write::Remove(k) => {
                n.remove(k)?;
            }
            Write::AdminPassword(pw) => {
                // The web UI's salted record, never the text. The plan
                // already checked the policy, so this cannot fail; if it
                // did, nothing would be stored for it.
                let mut salt = [0u8; 16];
                // SAFETY: fills `salt`, a valid buffer of its length, from
                // the hardware RNG (true random while a radio is on, as
                // during onboarding).
                unsafe { esp_idf_svc::sys::esp_fill_random(salt.as_mut_ptr().cast(), salt.len()) };
                // The web UI's accelerated, sliced PBKDF2: it self-checks
                // against the shared vector first (a fraction of a second,
                // once per apply) and never holds the CPU long enough to
                // trip the task watchdog.
                let kdf = asterism_plugin_webui_esp32::kdf::BoardKdf::start();
                if let Ok(record) = asterism_ble_onboard::staging::admin_record(pw, salt, &kdf) {
                    n.set_str(w.key(), &record)?;
                }
            }
        }
    }
    n.set_u8(AFTER_APPLY, 1)?;
    info!(
        "onboard: stored {} ({:?})",
        plan.fields
            .iter()
            .map(|f| f.name())
            .collect::<Vec<_>>()
            .join(", "),
        plan.writes
    );
    Ok(())
}

/// Whether the last restart followed an apply; clears the flag.
pub fn take_after_apply(nvs: &EspDefaultNvsPartition) -> bool {
    let Ok(Some(n)) = open(nvs, true) else {
        return false;
    };
    let set = n.get_u8(AFTER_APPLY).ok().flatten().unwrap_or(0) != 0;
    if set {
        let _ = n.remove(AFTER_APPLY);
    }
    set
}

/// `ble_boot_window`.
pub fn boot_window(nvs: &EspDefaultNvsPartition) -> bool {
    matches!(open(nvs, false), Ok(Some(n)) if n.get_u8(BOOT_WINDOW).ok().flatten().unwrap_or(0) != 0)
}
