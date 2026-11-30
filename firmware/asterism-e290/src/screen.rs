//! The e-ink status screen, when built with the `display` feature; without
//! it every call here does nothing. A display that fails to start is
//! logged and left off: the node runs without it.

use asterism_platform_esp32::config::DeviceConfig;
use asterism_platform_esp32::StatusFeed;

#[cfg(feature = "display")]
mod imp {
    use asterism_plugin_display_e290::{status, status_without_node, Display, State};
    use log::warn;

    use super::{DeviceConfig, StatusFeed};

    pub struct Screen(Option<Display>);

    impl Screen {
        pub fn start(pins: asterism_plugin_display_e290::Pins) -> Screen {
            match Display::start(pins) {
                Ok(d) => Screen(Some(d)),
                Err(e) => {
                    warn!("display: could not start ({e:#}); running without it");
                    Screen(None)
                }
            }
        }

        fn show_without_node(&self, cfg: &DeviceConfig, state: State) {
            if let Some(d) = &self.0 {
                d.show(status_without_node(
                    cfg.callsign.as_deref(),
                    cfg.node_number.as_deref(),
                    state,
                ));
            }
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

        /// What to call once a second while the node runs.
        pub fn each_second(self, cfg: &DeviceConfig, feed: StatusFeed) -> impl FnMut() {
            let callsign = cfg.callsign.clone();
            let node = cfg.node_number.clone().unwrap_or_default();
            move || {
                if let Some(d) = &self.0 {
                    d.show(status(callsign.as_deref(), &node, &feed));
                }
            }
        }
    }
}

#[cfg(not(feature = "display"))]
mod imp {
    use super::{DeviceConfig, StatusFeed};

    pub struct Screen;

    impl Screen {
        pub fn starting(&self, _: &DeviceConfig) {}
        pub fn not_provisioned(&self, _: &DeviceConfig) {}
        pub fn no_wifi(&self, _: &DeviceConfig) {}
        pub fn each_second(self, _: &DeviceConfig, _: StatusFeed) -> impl FnMut() {
            || {}
        }
    }
}

pub use imp::Screen;
