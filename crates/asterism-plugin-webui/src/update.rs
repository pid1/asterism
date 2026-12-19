//! Firmware update from the web UI, on top of the update service
//! (`asterism-plugin-ota`, and on a board `asterism-plugin-ota-esp32::Ota`).
//!
//! The web UI decides who may ask; the update service decides what may be
//! installed. Both use one gate, [`asterism_plugin_ota::Gate`]: a logged-in
//! admin, and an admin password that is not the default
//! ([`crate::WebUi::gate`]).
//!
//! An uploaded image (about 1.5 MB) is never held in memory: the platform
//! asks [`crate::WebUi::authorize_upload`] before it reads the first byte of
//! the body (session, CSRF token from the query string or the
//! `X-CSRF-Token` header, the gate, the size), then streams the body
//! through [`run_upload`] in small pieces into an [`UploadSink`], and hands
//! the outcome to [`crate::WebUi::upload_response`].

use alloc::boxed::Box;
use alloc::string::String;

pub use asterism_plugin_ota::{Gate, Options};

/// Where an update stands, for the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdatePhase {
    /// Nothing running.
    Idle,
    /// Asking GitHub for the latest release.
    Checking,
    /// Receiving and writing.
    Receiving {
        /// Bytes received.
        received: u64,
        /// Bytes expected, once known.
        total: Option<u64>,
    },
    /// Installed; runs after a restart.
    Installed {
        /// The new version, when the image had one.
        version: Option<String>,
    },
    /// The last update failed or was refused.
    Failed {
        /// Why.
        error: String,
    },
}

/// What hardening a build has: all of it is opt-in, through `harden`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Hardening {
    /// A normal build: no flash encryption, no Secure Boot.
    #[default]
    Off,
    /// Flash encryption and encrypted settings; no Secure Boot.
    FlashEncryption,
    /// Flash encryption, encrypted settings and Secure Boot v2.
    SecureBoot,
}

/// The update service's state, for the firmware page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateStatus {
    /// The running firmware's version.
    pub running_version: String,
    /// The app slot it runs from (`ota_0`, `ota_1`), when known.
    pub slot: Option<String>,
    /// The board id updates must carry.
    pub board: String,
    /// The signing key id updates must carry (hex).
    pub key_id: String,
    /// That key is the public development key.
    pub development_key: bool,
    /// What hardening the running build has (`harden`).
    pub hardening: Hardening,
    /// The running image is new and its self-test has not passed yet.
    pub unconfirmed: bool,
    /// The current update.
    pub phase: UpdatePhase,
    /// The last outcome ("updated to 0.2.0; self-test passed").
    pub last_result: Option<String>,
    /// The daily unattended update is on.
    pub auto_update: bool,
    /// Largest upload accepted, in bytes (manifest and image).
    pub max_upload: u64,
    /// This platform can fetch releases from GitHub.
    pub can_fetch: bool,
}

/// What confirmation would let a refused update through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Needs {
    /// The image is older than the running firmware (or of unknown
    /// version): the downgrade confirmation.
    Older,
    /// The image is unsigned or signed with another key: the override.
    Unsigned,
    /// An update is installed and waiting for a restart: replacing it
    /// needs its own confirmation.
    ReplacePending,
}

/// Why an update call failed, in words for the page (never holds a
/// secret), and what confirmation might help.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateError {
    /// What happened.
    pub message: String,
    /// What the admin could confirm to try again.
    pub needs: Option<Needs>,
}

impl UpdateError {
    /// An error with no remedy on the page.
    pub fn new(message: impl Into<String>) -> Self {
        UpdateError {
            message: message.into(),
            needs: None,
        }
    }
}

/// An upload in progress. Dropping it without [`UploadSink::finish`]
/// cancels it.
pub trait UploadSink {
    /// The next bytes of the file, in order.
    fn write(&mut self, chunk: &[u8]) -> Result<(), UpdateError>;
    /// The file has ended: verify and install. Returns the new version.
    fn finish(self: Box<Self>) -> Result<Option<String>, UpdateError>;
    /// Cancels: nothing boots differently.
    fn abort(self: Box<Self>);
}

/// The update service (the board's `Ota`, or a stand-in on the host). Every
/// call takes the web UI's [`Gate`]; the service refuses on its own too.
pub trait Updater {
    /// The current state.
    fn status(&self) -> UpdateStatus;
    /// Starts an upload.
    fn begin_upload(
        &self,
        gate: Gate,
        options: Options,
    ) -> Result<Box<dyn UploadSink>, UpdateError>;
    /// Would an upload of a `size`-byte file starting with `prefix` (its
    /// first `asterism_plugin_ota::session::PREFLIGHT_LEN` bytes) be
    /// accepted now? The upload's own decision, reason and `needs`, without
    /// the body; returns the version it would install. Advisory: the upload
    /// checks everything again.
    fn check(
        &self,
        gate: Gate,
        options: Options,
        prefix: &[u8],
        size: u64,
    ) -> Result<Option<String>, UpdateError>;
    /// Fetches and installs the latest release in the background.
    fn fetch_latest(&self, gate: Gate, options: Options) -> Result<(), UpdateError>;
    /// Turns the daily unattended update on or off (takes effect at once).
    fn set_auto_update(&self, gate: Gate, on: bool) -> Result<(), UpdateError>;
    /// Restarts into the installed update (refused while a call is up).
    fn restart(&self, gate: Gate) -> Result<(), UpdateError>;
}

/// What [`crate::WebUi::authorize_upload`] allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UploadGrant {
    /// The gate, for the update service's own check.
    pub gate: Gate,
    /// The admin's confirmations.
    pub options: Options,
    /// The body's length (`Content-Length`).
    pub length: u64,
}

/// How an upload ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadOutcome {
    /// Verified and installed; runs after a restart.
    Installed(Option<String>),
    /// Refused or failed; nothing boots differently.
    Failed(UpdateError),
    /// The browser stopped sending before the end; cancelled.
    ClientGone,
}

/// Streams an upload body into the update service: `read` fills `buf` with
/// the next bytes of the body and returns how many (`Some(0)` at the end,
/// `None` on a read error). Never holds more than `buf` of the image.
/// Cancels the update on any error, on a short body, and on more bytes
/// than the grant's length.
pub fn run_upload(
    updater: &dyn Updater,
    grant: &UploadGrant,
    buf: &mut [u8],
    read: &mut dyn FnMut(&mut [u8]) -> Option<usize>,
) -> UploadOutcome {
    let mut sink = match updater.begin_upload(grant.gate, grant.options) {
        Ok(s) => s,
        Err(e) => return UploadOutcome::Failed(e),
    };
    let mut got: u64 = 0;
    while got < grant.length {
        let want = buf.len().min((grant.length - got) as usize);
        let n = match read(&mut buf[..want]) {
            Some(0) | None => {
                sink.abort();
                return UploadOutcome::ClientGone;
            }
            Some(n) => n.min(want),
        };
        got += n as u64;
        if let Err(e) = sink.write(&buf[..n]) {
            sink.abort();
            return UploadOutcome::Failed(e);
        }
    }
    match sink.finish() {
        Ok(v) => UploadOutcome::Installed(v),
        Err(e) => UploadOutcome::Failed(e),
    }
}

/// What confirmation would let an update refused with `e` through.
pub fn needs_of(e: &asterism_plugin_ota::Error) -> Option<Needs> {
    use asterism_plugin_ota::{Error, Signed};
    match e {
        Error::Older { .. } => Some(Needs::Older),
        Error::NotSigned(Signed::Unsigned) | Error::NotSigned(Signed::NotOwnKey { .. }) => {
            Some(Needs::Unsigned)
        }
        _ => None,
    }
}
