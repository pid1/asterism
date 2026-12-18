//! The e-ink status screen, when built with the `display` feature; without
//! it every call here does nothing. A display that fails to start is
//! logged and left off: the node runs without it.
//!
//! While Bluetooth pairing is in progress the screen shows the passkey
//! instead of the status ([`Screen::passkey_sink`]); afterwards the status
//! comes back.

use asterism_platform_esp32::config::DeviceConfig;
use asterism_platform_esp32::StatusFeed;

#[cfg(feature = "display")]
mod imp {
    use std::sync::{Arc, Mutex};

    use asterism_plugin_display_e290::{status, status_without_node, Display, State, Status};
    use asterism_plugin_display_status::Passkey;
    use log::warn;

    use super::{DeviceConfig, StatusFeed};

    #[derive(Default)]
    struct Shown {
        /// The passkey being shown, if pairing.
        passkey: Option<Passkey>,
        /// The last status, to show again after pairing.
        last: Option<Status>,
    }

    pub struct Screen {
        display: Option<Arc<Display>>,
        shown: Arc<Mutex<Shown>>,
    }

    fn passkey_status(p: Passkey) -> Status {
        Status {
            callsign: None,
            node_number: None,
            state: State::Passkey(p),
        }
    }

    impl Screen {
        pub fn start(pins: asterism_plugin_display_e290::Pins) -> Screen {
            let display = match Display::start(pins) {
                Ok(d) => Some(Arc::new(d)),
                Err(e) => {
                    warn!("display: could not start ({e:#}); running without it");
                    None
                }
            };
            Screen {
                display,
                shown: Arc::default(),
            }
        }

        /// Shows `status`, unless a passkey is on screen (then it is kept
        /// for afterwards).
        fn show(&self, status: Status) {
            let Some(d) = &self.display else { return };
            let mut s = self.shown.lock().unwrap_or_else(|e| e.into_inner());
            match s.passkey {
                Some(p) => d.show(passkey_status(p)),
                None => d.show(status.clone()),
            }
            s.last = Some(status);
        }

        /// What the onboarding plugin calls to show or clear a passkey;
        /// `None` without a working display (the board then pairs by
        /// button press).
        pub fn passkey_sink(&self) -> Option<asterism_plugin_ble_onboard::PasskeySink> {
            let d = self.display.clone()?;
            let shown = self.shown.clone();
            Some(Box::new(move |p: Option<u32>| {
                let mut s = shown.lock().unwrap_or_else(|e| e.into_inner());
                s.passkey = p.map(Passkey::new);
                match (s.passkey, &s.last) {
                    (Some(p), _) => d.show(passkey_status(p)),
                    (None, Some(last)) => d.show(last.clone()),
                    (None, None) => {}
                }
            }))
        }

        fn show_without_node(&self, cfg: &DeviceConfig, state: State) {
            self.show(status_without_node(
                cfg.callsign.as_deref(),
                cfg.node_number.as_deref(),
                state,
            ));
        }

        pub fn starting(&self, cfg: &DeviceConfig) {
            self.show_without_node(cfg, State::Starting);
        }

        pub fn not_provisioned(&self, cfg: &DeviceConfig) {
            self.show_without_node(cfg, State::NotProvisioned);
        }

        pub fn no_wifi(&self, cfg: &DeviceConfig) {
            self.show_without_node(cfg, State::NoWifi);
        }

        /// What to call once a second while the node runs; `web_ui`: the
        /// web UI is running (the screen shows its QR code).
        pub fn each_second(
            self,
            cfg: &DeviceConfig,
            feed: StatusFeed,
            web_ui: bool,
        ) -> impl FnMut() {
            let callsign = cfg.callsign.clone();
            let node = cfg.node_number.clone().unwrap_or_default();
            move || self.show(status(callsign.as_deref(), &node, &feed, web_ui))
        }
    }
}

#[cfg(not(feature = "display"))]
mod imp {
    use super::{DeviceConfig, StatusFeed};

    pub struct Screen;

    impl Screen {
        /// No display: the board pairs by button press.
        pub fn passkey_sink(&self) -> Option<asterism_plugin_ble_onboard::PasskeySink> {
            None
        }
        pub fn starting(&self, _: &DeviceConfig) {}
        pub fn not_provisioned(&self, _: &DeviceConfig) {}
        pub fn no_wifi(&self, _: &DeviceConfig) {}
        pub fn each_second(self, _: &DeviceConfig, _: StatusFeed, _: bool) -> impl FnMut() {
            || {}
        }
    }
}

pub use imp::Screen;
