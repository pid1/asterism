//! A stand-in for the board's update service (`asterism-plugin-ota-esp32::Ota`)
//! so the web UI's firmware page and upload route can be exercised on a
//! laptop. It runs the real update session (`asterism-plugin-ota`: manifest,
//! signature, board, version, image header, size, SHA-256) against a key
//! from `[webui] ota_public_key`, and throws the image bytes away: nothing
//! is installed and nothing restarts. It cannot fetch releases.

use std::sync::{Arc, Mutex};

use asterism_plugin_ota::image::CHIP_ID_ESP32S3;
use asterism_plugin_ota::{Policy, Session, Sink, SinkError, Source, Version};
use asterism_plugin_webui::update::{
    needs_of, Gate, Options, UpdateError, UpdatePhase, UpdateStatus, Updater, UploadSink,
};

/// The board id the stand-in expects in update packages.
pub const BOARD: &str = "asterism-host";
/// The stand-in's "slot" (as on the boards: 3 MB).
pub const SLOT_SIZE: u32 = 3 * 1024 * 1024;

struct State {
    phase: UpdatePhase,
    busy: bool,
    auto: bool,
    last_result: Option<String>,
}

/// The stand-in update service. Cheap to clone.
#[derive(Clone)]
pub struct HostUpdater {
    key: [u8; 32],
    state: Arc<Mutex<State>>,
}

fn running() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION"))
        .unwrap_or_else(|_| Version::parse("0.0.0").expect("0.0.0"))
}

fn err(e: &asterism_plugin_ota::Error) -> UpdateError {
    UpdateError {
        message: e.to_string(),
        needs: needs_of(e),
    }
}

impl HostUpdater {
    /// A stand-in accepting packages signed with `key`.
    pub fn new(key: [u8; 32]) -> Self {
        HostUpdater {
            key,
            state: Arc::new(Mutex::new(State {
                phase: UpdatePhase::Idle,
                busy: false,
                auto: false,
                last_result: None,
            })),
        }
    }

    fn set(&self, f: impl FnOnce(&mut State)) {
        if let Ok(mut s) = self.state.lock() {
            f(&mut s);
        }
    }

    fn gate(gate: Gate) -> Result<(), UpdateError> {
        asterism_plugin_ota::authorize_settings(gate).map_err(|r| UpdateError::new(r.to_string()))
    }
}

/// Counts what would be written to the slot.
struct Discard;

impl Sink for Discard {
    fn write(&mut self, _data: &[u8]) -> Result<(), SinkError> {
        Ok(())
    }
}

struct HostUpload {
    session: Option<Session>,
    owner: HostUpdater,
}

impl UploadSink for HostUpload {
    fn write(&mut self, chunk: &[u8]) -> Result<(), UpdateError> {
        let Some(s) = self.session.as_mut() else {
            return Err(UpdateError::new("the update already ended"));
        };
        if let Err(e) = s.feed(chunk, &mut Discard) {
            let e = err(&e);
            self.session = None;
            let msg = e.message.clone();
            self.owner.set(|st| {
                st.busy = false;
                st.phase = UpdatePhase::Failed { error: msg };
            });
            return Err(e);
        }
        let (received, total) = (s.received(), s.expected_total());
        self.owner
            .set(|st| st.phase = UpdatePhase::Receiving { received, total });
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> Result<Option<String>, UpdateError> {
        let Some(s) = self.session.take() else {
            return Err(UpdateError::new("the update already ended"));
        };
        let r = s.finish();
        let out = match &r {
            Ok(v) => Ok(v.accepted.version.as_ref().map(|v| v.as_str().to_string())),
            Err(e) => Err(err(e)),
        };
        let phase = match &out {
            Ok(version) => UpdatePhase::Installed {
                version: version.clone(),
            },
            Err(e) => UpdatePhase::Failed {
                error: e.message.clone(),
            },
        };
        let last = match &out {
            Ok(Some(v)) => format!("stand-in: verified {v} (asterism-host installs nothing)"),
            Ok(None) => {
                "stand-in: verified an unsigned image (asterism-host installs nothing)".into()
            }
            Err(e) => format!("stand-in: refused: {}", e.message),
        };
        self.owner.set(|st| {
            st.busy = false;
            st.phase = phase;
            st.last_result = Some(last);
        });
        out
    }

    fn abort(mut self: Box<Self>) {
        self.session = None;
        self.owner.set(|st| {
            st.busy = false;
            st.phase = UpdatePhase::Failed {
                error: "the upload was cancelled; nothing changed".into(),
            };
        });
    }
}

impl Drop for HostUpload {
    fn drop(&mut self) {
        if self.session.take().is_some() {
            self.owner.set(|st| st.busy = false);
        }
    }
}

impl Updater for HostUpdater {
    fn status(&self) -> UpdateStatus {
        let (phase, auto, last) = match self.state.lock() {
            Ok(s) => (s.phase.clone(), s.auto, s.last_result.clone()),
            Err(_) => (UpdatePhase::Idle, false, None),
        };
        UpdateStatus {
            running_version: env!("CARGO_PKG_VERSION").into(),
            slot: Some("stand-in (asterism-host)".into()),
            board: BOARD.into(),
            key_id: asterism_plugin_ota::manifest::key_id(&self.key)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
            development_key: false,
            hardening: asterism_plugin_webui::update::Hardening::Off,
            unconfirmed: false,
            phase,
            last_result: last,
            auto_update: auto,
            max_upload: u64::from(SLOT_SIZE) + asterism_plugin_ota::manifest::LEN as u64,
            can_fetch: false,
        }
    }

    fn begin_upload(
        &self,
        gate: Gate,
        options: Options,
    ) -> Result<Box<dyn UploadSink>, UpdateError> {
        asterism_plugin_ota::authorize(Source::Upload, gate, options)
            .map_err(|r| UpdateError::new(r.to_string()))?;
        // As on the boards: an installed update waiting for a restart is
        // replaced only on its own confirmation.
        let pending = self
            .state
            .lock()
            .map(|s| matches!(s.phase, UpdatePhase::Installed { .. }))
            .unwrap_or(false);
        asterism_plugin_ota::check_pending(Source::Upload, pending, options).map_err(|r| {
            UpdateError {
                message: r.to_string(),
                needs: Some(asterism_plugin_webui::update::Needs::ReplacePending),
            }
        })?;
        let policy = Policy {
            board: BOARD.into(),
            chip_id: CHIP_ID_ESP32S3,
            running: running(),
            public_key: self.key,
            slot_size: SLOT_SIZE,
            source: Source::Upload,
            options,
        };
        let session = Session::new(policy, gate).map_err(|e| err(&e))?;
        let mut busy = false;
        self.set(|st| {
            busy = st.busy;
            if !st.busy {
                st.busy = true;
                st.phase = UpdatePhase::Receiving {
                    received: 0,
                    total: None,
                };
            }
        });
        if busy {
            return Err(UpdateError::new("another update is in progress"));
        }
        Ok(Box::new(HostUpload {
            session: Some(session),
            owner: self.clone(),
        }))
    }

    fn check(
        &self,
        gate: Gate,
        options: Options,
        prefix: &[u8],
        size: u64,
    ) -> Result<Option<String>, UpdateError> {
        asterism_plugin_ota::authorize(Source::Upload, gate, options)
            .map_err(|r| UpdateError::new(r.to_string()))?;
        let (pending, busy) = self
            .state
            .lock()
            .map(|s| (matches!(s.phase, UpdatePhase::Installed { .. }), s.busy))
            .unwrap_or((false, true));
        if busy {
            return Err(UpdateError::new("another update is in progress"));
        }
        asterism_plugin_ota::check_pending(Source::Upload, pending, options).map_err(|r| {
            UpdateError {
                message: r.to_string(),
                needs: Some(asterism_plugin_webui::update::Needs::ReplacePending),
            }
        })?;
        let policy = Policy {
            board: BOARD.into(),
            chip_id: CHIP_ID_ESP32S3,
            running: running(),
            public_key: self.key,
            slot_size: SLOT_SIZE,
            source: Source::Upload,
            options,
        };
        asterism_plugin_ota::preflight(
            policy,
            gate,
            prefix,
            size,
            asterism_plugin_ota::session::direct_verify,
        )
        .map(|a| a.version.map(|v| v.as_str().to_string()))
        .map_err(|e| err(&e))
    }

    fn fetch_latest(&self, gate: Gate, _options: Options) -> Result<(), UpdateError> {
        Self::gate(gate)?;
        Err(UpdateError::new("asterism-host cannot download releases"))
    }

    fn set_auto_update(&self, gate: Gate, on: bool) -> Result<(), UpdateError> {
        Self::gate(gate)?;
        self.set(|st| st.auto = on);
        Ok(())
    }

    fn restart(&self, gate: Gate) -> Result<(), UpdateError> {
        Self::gate(gate)?;
        Err(UpdateError::new(
            "asterism-host does not restart itself; the stand-in installed nothing",
        ))
    }
}
