//! The e-ink status screen, when built with the `display` feature; without
//! it every call here does nothing. A display that fails to start is
//! logged and left off: the node runs without it.
//!
//! While a Bluetooth setup window is open the screen says so, with the
//! name the board advertises ([`Screen::attach_window`]); while pairing is
//! in progress it shows the passkey instead ([`Screen::passkey_sink`]);
//! afterwards the status comes back.

use asterism_platform_esp32::config::DeviceConfig;
use asterism_platform_esp32::StatusFeed;

#[cfg(feature = "display")]
mod imp {
    use std::sync::atomic::{AtomicBool, Ordering};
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
        /// The onboarding window's "open" flag and the advertised name.
        window: Option<(Arc<AtomicBool>, String)>,
        /// Settings are being saved; the board restarts in a moment.
        saved: bool,
    }

    impl Shown {
        /// What goes on the glass for `status`: the passkey while pairing,
        /// else the setup screen while a window is open (a board that is not
        /// set up keeps its own screen, which says to set it up), else
        /// `status`.
        fn choose(&self, status: &Status) -> Status {
            if self.saved {
                return Status {
                    callsign: status.callsign.clone(),
                    node_number: status.node_number.clone(),
                    state: State::Saved,
                };
            }
            if let Some(p) = self.passkey {
                return passkey_status(p);
            }
            match &self.window {
                Some((open, name))
                    if open.load(Ordering::Relaxed) && status.state != State::NotProvisioned =>
                {
                    Status {
                        callsign: status.callsign.clone(),
                        node_number: status.node_number.clone(),
                        state: State::Bluetooth { name: name.clone() },
                    }
                }
                _ => status.clone(),
            }
        }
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

        /// Shows `status`, unless a passkey or the setup screen is up
        /// (then it is kept for afterwards).
        fn show(&self, status: Status) {
            let Some(d) = &self.display else { return };
            let mut s = self.shown.lock().unwrap_or_else(|e| e.into_inner());
            d.show(s.choose(&status));
            s.last = Some(status);
        }

        /// What the onboarding plugin calls when an apply starts saving
        /// settings: the screen says so until the restart.
        pub fn saved_sink(&self) -> Option<asterism_plugin_ble_onboard::SavedSink> {
            let d = self.display.clone()?;
            let shown = self.shown.clone();
            Some(Box::new(move || {
                let mut s = shown.lock().unwrap_or_else(|e| e.into_inner());
                s.saved = true;
                let base = s.last.clone().unwrap_or(Status {
                    callsign: None,
                    node_number: None,
                    state: State::Saved,
                });
                d.show(s.choose(&base));
            }))
        }

        /// Hands over the onboarding window's "open" flag and the name the
        /// board advertises, so an open window shows on the glass.
        pub fn attach_window(&self, open: Arc<AtomicBool>, name: String) {
            let mut s = self.shown.lock().unwrap_or_else(|e| e.into_inner());
            s.window = Some((open, name));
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
                if let Some(last) = &s.last {
                    d.show(s.choose(last));
                } else if let Some(p) = s.passkey {
                    d.show(passkey_status(p));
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
        pub fn attach_window(&self, _: std::sync::Arc<std::sync::atomic::AtomicBool>, _: String) {}
        pub fn saved_sink(&self) -> Option<asterism_plugin_ble_onboard::SavedSink> {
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
