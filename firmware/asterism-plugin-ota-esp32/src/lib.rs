//! # asterism-plugin-ota-esp32
//!
//! Over-the-air updates on the board. The decisions (manifest, signature,
//! board, version, size, hash, self-test, schedule) are in the host crate
//! `asterism-plugin-ota`; this crate moves the bytes and talks to ESP-IDF.
//!
//! ## For the web UI (issue #13)
//!
//! The web UI owns logins and the admin password; it passes its own state
//! in as a [`Gate`] on every call. While the admin password is the
//! default, every update call (signed or not) and the override are
//! refused with [`Refusal::DefaultPassword`].
//!
//! | Call | What it does |
//! |---|---|
//! | [`Ota::status`] | Running version, board, signing key (and whether it is the development key), whether the running image is still unconfirmed, the update phase with progress, the last result, auto-update on/off and when it next checks |
//! | [`Ota::begin_upload`]`(gate, options)` | Starts an upload; returns an [`Upload`] |
//! | [`Upload::write`]`(chunk)` | The next bytes of the uploaded file, any size, in order. Blocks while the slot catches up |
//! | [`Upload::finish`] | The file has ended: verifies and, if good, makes the new image the one that boots next. Returns the new version |
//! | [`Upload::abort`] (or drop) | Cancels; nothing boots differently |
//! | [`Ota::fetch_latest`]`(gate, options)` | Fetches and installs the latest GitHub release for this board in the background; follow it with [`Ota::status`] |
//! | [`Ota::restart`]`(gate)` | Restarts into the installed update (refused while a call is up) |
//! | [`Ota::auto_update`] / [`Ota::set_auto_update`]`(gate, on)` | The daily unattended update, off by default |
//!
//! Every update (upload, fetch, unattended, `ota_url`) holds the board's
//! maintenance lock (`asterism_platform_esp32::maintenance`) from start to
//! end. It starts only while no call, link or call setup is up
//! ([`Refusal::CallInProgress`]) and no Bluetooth onboarding window or web
//! UI settings save is running ([`OtaError::Maintenance`]); while it runs,
//! the node refuses new calls and links, so writing never has to wait for
//! one. An update that has not finished within 15 minutes of starting is
//! abandoned.
//!
//! [`Options`] carries the admin's explicit choices: `allow_older` (the UI
//! warned that the image is older and the admin confirmed) and
//! `allow_unsigned` (the override: an unsigned image, or one signed with a
//! different key). Call these from the HTTP server's task (any task with
//! its stack in internal RAM), never from the node thread.
//!
//! Until the web UI exists, the one way to start an update on a board is
//! the one-shot `ota_url` setting written over USB with `provision` (see
//! docs/configuration.md): signed with this board's key only, never the
//! override.
//!
//! ## Threads and RAM
//!
//! No thread runs while nothing is happening: the self-test, the one-shot
//! trigger and the auto-update timer run from the main task's once-a-second
//! hook ([`Ota::each_second`]). An update runs on a transient `ota` thread
//! (core 0, priority 3, 12 KB stack in internal RAM, as flash writes
//! require) that exits when the update ends. Image bytes are written in
//! 4 KB pieces, one sector erase at a time. No call or link is up while
//! they are (see the maintenance lock above): an erase stalls the other
//! core (the node's 20 ms tick) for tens of milliseconds.

pub mod app_desc;
pub mod boot;
mod http;
mod slot;

use std::sync::mpsc::{
    sync_channel, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use asterism_platform_esp32::maintenance::{self, Activity, Busy, Guard};
use asterism_platform_esp32::sys::{self as psys, spawn, StackIn, ThreadSpec};
use asterism_platform_esp32::StatusFeed;
use asterism_plugin_ota::fetch::{self, RedirectPolicy};
use asterism_plugin_ota::schedule::AutoSchedule;
use asterism_plugin_ota::selftest::{Observation, SelfTest, Verdict};
use asterism_plugin_ota::slots;
use asterism_plugin_ota::{
    manifest, Error, Manifest, Policy, Session, Signed, Sink, SinkError, Source, Version,
};
pub use asterism_plugin_ota::{Gate, Options, Refusal};
use asterism_plugin_reg_asl_http::RegState;
use esp_idf_svc::hal::cpu::Core;
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use log::{error, info, warn};

pub use boot::BootCheck;
use slot::Slot;

/// The key this firmware accepts updates from, chosen at build time.
pub mod key {
    include!(concat!(env!("OUT_DIR"), "/ota_key.rs"));
}

/// NVS namespace for update settings and the last result.
const NAMESPACE: &str = "ota";
/// The platform's settings namespace, which holds the one-shot trigger.
const CONFIG_NAMESPACE: &str = asterism_platform_esp32::config::NAMESPACE;
/// Bytes per slot write (one flash sector).
const PIECE: usize = 4096;
/// How long an upload may go quiet before it is abandoned.
const UPLOAD_IDLE: Duration = Duration::from_secs(60);
/// The `ota` thread's stack, in internal RAM (flash writes need it there).
///
/// The deepest path used to be the Ed25519 check of the manifest
/// (`vartime_double_base_mul` 3.9 KB and `NafLookupTable5::from` 2 KB frames
/// on the Xtensa build): with it, a board measured 11.8 to 12 KB used of
/// 16 KB. That check now runs on its own short-lived thread with a PSRAM
/// stack ([`verify_off_stack`]), taking about 6.5 KB off this one, so 12 KB
/// leaves about 6 KB spare. The least free stack is logged after every
/// update and shown on the status line (`ota`).
pub const OTA_STACK: usize = 12 * 1024;
/// Stack of the signature-check thread (PSRAM; it touches no flash).
const VERIFY_STACK: usize = 12 * 1024;
/// Bytes per upload message: just over ESP-IDF's internal-first malloc
/// limit, so each queued piece of an upload is allocated in PSRAM, not
/// internal RAM (the slot writer reads from it; ESP-IDF copies through its
/// own internal bounce buffer when writing flash from PSRAM).
const MSG: usize = esp_idf_svc::sys::CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL as usize + 1;

/// [`asterism_plugin_ota::session::Verifier`] for the board: checks the
/// manifest's Ed25519 signature on a short-lived thread whose stack is in
/// PSRAM, and waits for it. A failure to start the thread counts as a bad
/// signature (the update is refused, never accepted).
fn verify_off_stack(m: &Manifest, key: &[u8; 32]) -> bool {
    let (m, key) = (*m, *key);
    let t = spawn(
        ThreadSpec {
            name: c"ota-verify",
            core: Core::Core0,
            priority: 3,
            stack: VERIFY_STACK,
            stack_in: StackIn::Psram,
        },
        move || m.verify(&key),
    );
    match t {
        Ok(h) => h.join().unwrap_or(false),
        Err(e) => {
            warn!("update: could not start the signature check ({e})");
            false
        }
    }
}
/// The longest an update may hold the maintenance lock (and keep new
/// calls out): the fetch deadline, for uploads too.
const UPDATE_DEADLINE: Duration = Duration::from_millis(fetch::DOWNLOAD_DEADLINE_MS);

/// Where an update stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// Nothing running.
    Idle,
    /// Asking GitHub for the latest release.
    Checking,
    /// Receiving and writing. `total` is known once the manifest is in.
    Receiving {
        /// Bytes received.
        received: u64,
        /// Bytes expected.
        total: Option<u64>,
    },
    /// Installed; boots on the next restart.
    Installed {
        /// The new version (`None` for an image without a manifest).
        version: Option<String>,
    },
    /// The last update failed or was refused.
    Failed {
        /// Why, in words.
        error: String,
    },
}

/// A snapshot for the web UI.
#[derive(Debug, Clone)]
pub struct Status {
    /// This board's id (the id updates must carry).
    pub board: String,
    /// The running firmware's version.
    pub running_version: &'static str,
    /// The id of the key updates must be signed with (16 hex digits).
    pub key_id: String,
    /// True if that is the public development key: anyone can sign
    /// updates this board accepts.
    pub development_key: bool,
    /// Built with flash encryption and encrypted settings.
    pub hardened: bool,
    /// Built with Secure Boot v2 as well: updates must also be signed with
    /// the owner's Secure Boot key (ESP-IDF checks it before the slot is
    /// selected).
    pub secure_boot: bool,
    /// The running image is new and its self-test has not passed yet
    /// (updates are refused until it does).
    pub unconfirmed: bool,
    /// The current update.
    pub phase: Phase,
    /// The last outcome, kept across restarts ("updated to 0.2.0; self-test
    /// passed", "... rolled back: not registered").
    pub last_result: Option<String>,
    /// The daily unattended update is on.
    pub auto_update: bool,
    /// Seconds until the next unattended check, when it is on.
    pub next_check_in_s: Option<u64>,
}

/// Why an update call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OtaError {
    /// The call is not allowed (gate, call up, another update).
    Refused(Refusal),
    /// A Bluetooth onboarding window or a web UI settings save is running
    /// (the maintenance lock); try again when it ends.
    Maintenance(Busy),
    /// The running image has not passed its self-test yet; an update now
    /// would overwrite the only known-good image.
    Unconfirmed,
    /// The update itself was refused or failed (see its message).
    Update(Error),
    /// Something on the board failed (network, flash, thread).
    Failed(String),
}

impl std::fmt::Display for OtaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OtaError::Refused(r) => write!(f, "{r}"),
            OtaError::Maintenance(b) => write!(f, "{b}"),
            OtaError::Unconfirmed => {
                f.write_str("the running firmware is new and still running its self-test; try again in a few minutes")
            }
            OtaError::Update(e) => write!(f, "{e}"),
            OtaError::Failed(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for OtaError {}

/// What the board passes to [`Ota::start`].
pub struct OtaSetup {
    /// The board id ("esp32s3-generic", "e290"); `-hardened` is added for
    /// hardened builds, `-hardened-sb` for those with Secure Boot.
    pub board: &'static str,
    /// The default NVS partition.
    pub nvs: EspDefaultNvsPartition,
    /// The running node's status (calls, ticks, network, registration).
    pub feed: StatusFeed,
    /// From [`BootCheck::start`], first thing in `main`.
    pub boot: BootCheck,
}

struct State {
    phase: Phase,
    busy: bool,
    auto: bool,
    schedule: AutoSchedule,
    selftest: SelfTest,
    trigger_checked: bool,
    trigger: Option<(String, bool)>,
    restart_when_quiet: bool,
    last_result: Option<String>,
    /// An update installed and waiting for a restart: (version, slot).
    pending: Option<(String, String)>,
}

struct Inner {
    board: String,
    nvs: EspDefaultNvsPartition,
    feed: StatusFeed,
    boot: BootCheck,
    state: Mutex<State>,
}

/// The update service. Cheap to clone; give a clone to the web UI.
#[derive(Clone)]
pub struct Ota {
    inner: Arc<Inner>,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn running_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("the crate version is a version")
}

fn random() -> u32 {
    psys::random_u64() as u32
}

/// True while any call, link or call setup is in progress (or before the
/// node has published its first status).
fn calls_up(feed: &StatusFeed) -> bool {
    match feed.snapshot() {
        None => true,
        Some(s) => {
            s.calls > 0
                || s.pending > 0
                || !s.connecting.is_empty()
                || s.legs.iter().any(|l| l.peer.is_some())
        }
    }
}

impl Inner {
    fn nvs(&self, ns: &str) -> Option<EspNvs<NvsDefault>> {
        EspNvs::new(self.nvs.clone(), ns, true)
            .map_err(|e| warn!("update: NVS namespace {ns}: {e}"))
            .ok()
    }

    fn set_phase(&self, p: Phase) {
        if let Ok(mut s) = self.state.lock() {
            s.phase = p;
        }
    }

    /// Records the outcome in the status and in NVS (survives restarts).
    fn set_last(&self, text: &str) {
        let text: String = text.chars().take(200).collect();
        if let Some(n) = self.nvs(NAMESPACE) {
            if let Err(e) = n.set_str("last", &text) {
                warn!("update: could not save the result ({e})");
            }
        }
        if let Ok(mut s) = self.state.lock() {
            s.last_result = Some(text);
        }
    }

    /// Records an installed update that waits for a restart (in NVS too,
    /// so the next boot can tell what became of it).
    fn set_pending(&self, version: &str, slot: &str) {
        if let Some(n) = self.nvs(NAMESPACE) {
            let r = n
                .set_str("pend_ver", version)
                .and_then(|_| n.set_str("pend_slot", slot))
                .and_then(|_| n.set_u8("pend_run", 0));
            if let Err(e) = r {
                warn!("update: could not save the pending update ({e})");
            }
        }
        if let Ok(mut s) = self.state.lock() {
            s.pending = Some((version.to_string(), slot.to_string()));
        }
        self.set_last(&format!(
            "pending: {version} installed in {slot}, waiting for a restart"
        ));
    }

    /// Forgets the pending update (it ran, was rolled back, or is being
    /// replaced).
    fn clear_pending(&self) {
        if let Some(n) = self.nvs(NAMESPACE) {
            for k in ["pend_ver", "pend_slot", "pend_run"] {
                let _ = n.remove(k);
            }
        }
        if let Ok(mut s) = self.state.lock() {
            s.pending = None;
        }
    }

    /// Before the first byte of a new image goes into `slot`: if a pending
    /// update lives there, its boot entry is erased first (so the half-
    /// written slot can never boot as that update) and the replacement is
    /// recorded.
    fn before_first_write(&self, slot: &Slot) -> Result<(), SinkError> {
        let cleared = slot.clear_pending_entry().map_err(SinkError)?;
        let pending = self.state.lock().ok().and_then(|s| s.pending.clone());
        if cleared || pending.is_some() {
            let what = pending.map_or_else(|| "an earlier update".to_string(), |(v, _)| v);
            warn!(
                "update: the pending update {what} in {} is discarded: this update replaces it",
                slot.label()
            );
            self.clear_pending();
            self.set_last(&format!(
                "the pending update {what} was discarded: a new update replaced it"
            ));
        }
        Ok(())
    }

    /// At boot: what became of an update recorded as pending. A new image
    /// still being tested records that it started; otherwise the update
    /// either runs now, or ran and was reverted (a rollback), or never ran
    /// (its slot no longer holds a valid image). Returns the new
    /// last-result line, if any.
    fn pending_after_boot(&self) -> Option<String> {
        let n = self.nvs(NAMESPACE)?;
        let mut b1 = [0u8; 64];
        let mut b2 = [0u8; 32];
        let version = n.get_str("pend_ver", &mut b1).ok().flatten()?.to_string();
        let slot = n
            .get_str("pend_slot", &mut b2)
            .ok()
            .flatten()
            .unwrap_or("")
            .to_string();
        let started = n.get_u8("pend_run").ok().flatten() == Some(1);
        let running = slot::running_label().unwrap_or_default();
        if self.boot.state == boot::RunningState::PendingVerify && running == slot {
            let _ = n.set_u8("pend_run", 1);
            let text = format!("started {version} in {slot}; self-test running");
            self.set_last(&text);
            return Some(text);
        }
        let outcome = slots::pending_outcome(
            running == slot,
            !slot.is_empty() && slot::slot_image_valid(&slot),
            started,
        );
        self.clear_pending();
        let text = slots::describe_outcome(&version, &slot, outcome)?;
        warn!("update: {text}");
        self.set_last(&text);
        Some(text)
    }

    fn policy(&self, source: Source, options: Options, slot_size: u32) -> Policy {
        Policy {
            board: self.board.clone(),
            // The chip this firmware was built for (ESP32-S3, or the S2).
            chip_id: esp_idf_svc::sys::CONFIG_IDF_FIRMWARE_CHIP_ID as u16,
            running: running_version(),
            public_key: key::PUBLIC_KEY,
            slot_size,
            source,
            options,
        }
    }
}

/// Writes image bytes to the slot in 4 KB pieces. No call is up: the
/// update holds the maintenance lock, which keeps new ones out.
struct Writer<'a> {
    inner: &'a Inner,
    slot: Slot,
    received: u64,
    total: Option<u64>,
}

impl Sink for Writer<'_> {
    fn write(&mut self, data: &[u8]) -> Result<(), SinkError> {
        if !self.slot.is_open() && !data.is_empty() {
            self.inner.before_first_write(&self.slot)?;
        }
        for piece in data.chunks(PIECE) {
            self.slot.write(piece).map_err(SinkError)?;
            // Let lower-priority work on core 0 run between sector writes.
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    }
}

/// One update in progress on the `ota` thread.
struct Job<'a> {
    inner: &'a Inner,
    session: Session,
    writer: Writer<'a>,
    error: Option<Error>,
}

impl Job<'_> {
    fn feed(&mut self, data: &[u8]) -> Result<(), Error> {
        let r = self.session.feed(data, &mut self.writer);
        self.writer.received = self.session.received();
        self.writer.total = self.session.expected_total();
        self.inner.set_phase(Phase::Receiving {
            received: self.writer.received,
            total: self.writer.total,
        });
        r
    }

    /// Verifies and activates. Returns the version installed.
    fn finish(self) -> Result<Option<String>, OtaError> {
        let v = self.session.finish().map_err(OtaError::Update)?;
        let label = self.writer.slot.label();
        self.writer
            .slot
            .activate()
            .map_err(|e| OtaError::Failed(format!("ESP-IDF refused the image (error {e})")))?;
        let version = v.accepted.version.map(|v| v.to_string());
        let how = match v.accepted.signed {
            Signed::OwnKey => "signed with this board's key".to_string(),
            Signed::NotOwnKey { key_id, .. } => {
                format!(
                    "OVERRIDE: not signed with this board's key (names key {})",
                    hex(&key_id)
                )
            }
            Signed::Unsigned => "OVERRIDE: unsigned".to_string(),
        };
        info!(
            "update: installed {} ({how}{}, {} bytes, sha256 {}); it boots on the next restart",
            version.as_deref().unwrap_or("an image of unknown version"),
            if v.accepted.downgrade {
                ", older version confirmed"
            } else {
                ""
            },
            v.size,
            hex(&v.sha256),
        );
        self.inner.set_pending(
            version.as_deref().unwrap_or("an image of unknown version"),
            &label,
        );
        Ok(version)
    }
}

impl http::Body for Job<'_> {
    fn chunk(&mut self, data: &[u8]) -> anyhow::Result<bool> {
        match self.feed(data) {
            Ok(()) => Ok(true),
            Err(e) => {
                self.error = Some(e);
                Ok(false)
            }
        }
    }
}

/// What a job reads from.
enum Input {
    Upload(Receiver<Msg>),
    Fetch {
        url: String,
        redirects: RedirectPolicy,
    },
}

enum Msg {
    Data(Vec<u8>),
    Finish,
}

/// An upload's final result, sent once by the `ota` thread when the job
/// has ended (state updated, maintenance lock released).
type Done = Result<Option<String>, OtaError>;

fn run_job(
    inner: &Inner,
    source: Source,
    gate: Gate,
    options: Options,
    input: Input,
    guard: Guard<'static>,
    done: Option<SyncSender<Done>>,
) {
    let result = run_job_inner(inner, source, gate, options, input);
    // The deepest point is behind us (signature check, flash writes,
    // verification or its failure): record how much stack was left.
    psys::record_stack_high_water(psys::StackSlot::Ota);
    info!(
        "update: ota thread least free stack {} of {OTA_STACK} bytes ({})",
        psys::stack_free_now(),
        match &result {
            Ok(Some(_)) => "installed",
            Ok(None) => "nothing to install",
            Err(_) => "stopped",
        }
    );
    // New calls and links are let in again.
    drop(guard);
    let restart = match &result {
        Ok(Some(v)) => {
            inner.set_phase(Phase::Installed { version: v.clone() });
            matches!(source, Source::Unattended | Source::LocalTrigger)
        }
        Ok(None) => {
            inner.set_phase(Phase::Idle);
            false
        }
        Err(e) => {
            warn!("update: {e}");
            inner.set_last(&format!("update failed: {e}"));
            inner.set_phase(Phase::Failed {
                error: e.to_string(),
            });
            false
        }
    };
    if let Ok(mut s) = inner.state.lock() {
        s.busy = false;
        s.restart_when_quiet |= restart;
    }
    // Last: the uploader's answer, once the next update may already start
    // (busy cleared, lock released, pending update recorded).
    if let Some(done) = done {
        let answer = match result {
            Ok(Some(v)) => Ok(v),
            Ok(None) => Ok(None),
            Err(e) => Err(e),
        };
        let _ = done.try_send(answer);
    }
}

/// `Ok(Some(version))`: installed. `Ok(None)`: nothing to do (already up
/// to date).
fn run_job_inner(
    inner: &Inner,
    source: Source,
    gate: Gate,
    options: Options,
    input: Input,
) -> Result<Option<Option<String>>, OtaError> {
    let slot = Slot::next().map_err(|e| OtaError::Failed(e.to_string()))?;
    let slot_size = slot.size();
    info!(
        "update: {source:?} into {} ({} KB), running {}",
        slot.label(),
        slot_size / 1024,
        env!("CARGO_PKG_VERSION")
    );
    let session = Session::new(inner.policy(source, options, slot_size), gate)
        .map_err(OtaError::Update)?
        .with_verifier(verify_off_stack);
    // On the heap: the session (manifest, header and hash state) and the
    // writer stay out of this thread's stack, which the signature check
    // needs.
    let mut job = Box::new(Job {
        inner,
        session,
        writer: Writer {
            inner,
            slot,
            received: 0,
            total: None,
        },
        error: None,
    });
    let deadline = Instant::now() + UPDATE_DEADLINE;
    match input {
        Input::Upload(rx) => loop {
            if Instant::now() > deadline {
                return Err(OtaError::Failed(format!(
                    "the upload took longer than {} minutes; cancelled",
                    UPDATE_DEADLINE.as_secs() / 60
                )));
            }
            match rx.recv_timeout(UPLOAD_IDLE) {
                Ok(Msg::Data(d)) => {
                    if let Err(e) = job.feed(&d) {
                        return Err(OtaError::Update(e));
                    }
                }
                Ok(Msg::Finish) => return (*job).finish().map(Some),
                Err(RecvTimeoutError::Timeout) => {
                    return Err(OtaError::Failed(
                        "the upload stopped arriving; cancelled".into(),
                    ))
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(OtaError::Failed("the upload was cancelled".into()))
                }
            }
        },
        Input::Fetch { url, redirects } => {
            inner.set_phase(Phase::Checking);
            info!("update: fetching from {}", http::host_of(&url));
            http::get(
                &url,
                redirects,
                fetch::max_package_len(slot_size),
                &mut *job,
            )
            .map_err(|e| OtaError::Failed(format!("{e:#}")))?;
            match job.error.take() {
                Some(Error::NotNewer { running, image }) => {
                    info!("update: the latest release is {image}; running {running}: up to date");
                    inner.set_last(&format!("checked: latest release {image}, up to date"));
                    Ok(None)
                }
                Some(e) => Err(OtaError::Update(e)),
                None => (*job).finish().map(Some),
            }
        }
    }
}

/// How often the uploader (the HTTP server's task) looks at the channels.
const POLL: Duration = Duration::from_millis(10);
/// How long the uploader waits for the `ota` thread to take a piece.
const WRITE_WAIT: Duration = Duration::from_secs(60);
/// How long [`Upload::finish`] waits for verification and activation
/// (ESP-IDF reads the whole image back, a few seconds).
const FINISH_WAIT: Duration = Duration::from_secs(90);
/// How long a refused write waits for the job's reason.
const REASON_WAIT: Duration = Duration::from_secs(10);

/// An upload in progress. Dropping it cancels the update.
///
/// Its methods run on the HTTP server's task, which ESP-IDF creates (not a
/// Rust thread). They never block in a channel wait there: they poll with
/// short sleeps. Timed channel waits from that task did not wake when the
/// `ota` thread answered, so a finished install was only reported when the
/// wait timed out (120 s), after the client had given up.
pub struct Upload {
    tx: Option<SyncSender<Msg>>,
    done: Receiver<Done>,
}

impl Upload {
    /// The job's own result, once it has ended (the specific reason a
    /// refused or failed update stopped, as [`OtaError::Update`] where it
    /// is one, so the page can offer the right confirmation).
    fn outcome(&self, wait: Duration) -> Done {
        let until = Instant::now() + wait;
        loop {
            match self.done.try_recv() {
                Ok(r) => return r,
                Err(TryRecvError::Disconnected) => {
                    return Err(OtaError::Failed(
                        "the update thread ended without a result".into(),
                    ))
                }
                Err(TryRecvError::Empty) if Instant::now() > until => {
                    return Err(OtaError::Failed(format!(
                        "the update did not answer within {} s",
                        wait.as_secs()
                    )))
                }
                Err(TryRecvError::Empty) => std::thread::sleep(POLL),
            }
        }
    }

    /// Why the job stopped taking data: its result (an error), or an error
    /// saying it ended too early.
    fn stopped(&self) -> OtaError {
        match self.outcome(REASON_WAIT) {
            Err(e) => e,
            Ok(_) => OtaError::Failed("the update ended before the file did".into()),
        }
    }

    fn send(&self, tx: &SyncSender<Msg>, mut msg: Msg) -> Result<(), OtaError> {
        let until = Instant::now() + WRITE_WAIT;
        loop {
            match tx.try_send(msg) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Disconnected(_)) => return Err(self.stopped()),
                Err(TrySendError::Full(m)) => {
                    if Instant::now() > until {
                        return Err(OtaError::Failed(
                            "the update stopped taking data; cancelled".into(),
                        ));
                    }
                    msg = m;
                    std::thread::sleep(POLL);
                }
            }
        }
    }

    /// The next bytes of the file.
    pub fn write(&mut self, chunk: &[u8]) -> Result<(), OtaError> {
        let tx = self
            .tx
            .clone()
            .ok_or(OtaError::Failed("upload already finished".into()))?;
        for piece in chunk.chunks(MSG) {
            // Capacity over the internal-first limit: the piece is in PSRAM.
            let mut v = Vec::with_capacity(MSG);
            v.extend_from_slice(piece);
            self.send(&tx, Msg::Data(v))?;
        }
        Ok(())
    }

    /// The file has ended: verify and install. Returns the new version
    /// (`None` for an image without a manifest, installed by override) as
    /// soon as the slot is final.
    pub fn finish(mut self) -> Result<Option<String>, OtaError> {
        let tx = self
            .tx
            .take()
            .ok_or(OtaError::Failed("upload already finished".into()))?;
        self.send(&tx, Msg::Finish)?;
        drop(tx);
        self.outcome(FINISH_WAIT)
    }

    /// Cancels the upload.
    pub fn abort(self) {}
}

impl Ota {
    /// Starts the update service after the node is running. Logs which key
    /// updates must be signed with.
    pub fn start(setup: OtaSetup) -> Ota {
        let hardening = if key::SECURE_BOOT {
            asterism_plugin_ota::Hardening::SecureBoot
        } else if key::HARDENED {
            asterism_plugin_ota::Hardening::FlashEncryption
        } else {
            asterism_plugin_ota::Hardening::Off
        };
        let board = asterism_plugin_ota::board_id(setup.board, hardening);
        info!(
            "update: board {board}, accepts images signed with key {}{}",
            hex(&manifest::key_id(&key::PUBLIC_KEY)),
            if key::DEV_KEY {
                " (the DEVELOPMENT key: anyone can sign images this board accepts; build with your own key, see docs/security.md)"
            } else {
                ""
            }
        );
        let now = psys::now_ms();
        let inner = Arc::new(Inner {
            board,
            nvs: setup.nvs,
            feed: setup.feed,
            boot: setup.boot,
            state: Mutex::new(State {
                phase: Phase::Idle,
                busy: false,
                auto: false,
                schedule: AutoSchedule::new(now, random()),
                selftest: SelfTest::new(boot::selftest_config()),
                trigger_checked: false,
                trigger: None,
                restart_when_quiet: false,
                last_result: None,
                pending: None,
            }),
        });
        let (auto, mut last) = match inner.nvs(NAMESPACE) {
            Some(n) => {
                let auto = n.get_u8("auto").ok().flatten() == Some(1);
                let mut buf = [0u8; 256];
                let last = n
                    .get_str("last", &mut buf)
                    .ok()
                    .flatten()
                    .map(str::to_string);
                (auto, last)
            }
            None => (false, None),
        };
        if let Some(text) = inner.pending_after_boot() {
            last = Some(text);
        }
        if let Ok(mut s) = inner.state.lock() {
            s.auto = auto;
            s.last_result = last;
        }
        info!(
            "update: automatic updates {}",
            if auto {
                "ON (daily check of GitHub releases, never during a call)"
            } else {
                "off (the board contacts GitHub only when asked)"
            }
        );
        Ota { inner }
    }

    /// The current state, for the web UI.
    pub fn status(&self) -> Status {
        let s = self.inner.state.lock();
        let (phase, last, auto, next) = match &s {
            Ok(s) => (
                s.phase.clone(),
                s.last_result.clone(),
                s.auto,
                s.auto
                    .then(|| s.schedule.next_ms().saturating_sub(psys::now_ms()) / 1000),
            ),
            Err(_) => (Phase::Idle, None, false, None),
        };
        Status {
            board: self.inner.board.clone(),
            running_version: env!("CARGO_PKG_VERSION"),
            key_id: hex(&manifest::key_id(&key::PUBLIC_KEY)),
            development_key: key::DEV_KEY,
            hardened: key::HARDENED,
            secure_boot: key::SECURE_BOOT,
            unconfirmed: self.inner.boot.pending(),
            phase,
            last_result: last,
            auto_update: auto,
            next_check_in_s: next,
        }
    }

    /// Claims the updater for a new job, after the common checks: takes the
    /// maintenance lock, which needs the node idle and from now on refuses
    /// new calls and links. The guard goes to the job.
    fn claim(
        &self,
        source: Source,
        gate: Gate,
        options: Options,
    ) -> Result<Guard<'static>, OtaError> {
        asterism_plugin_ota::authorize(source, gate, options).map_err(OtaError::Refused)?;
        if self.inner.boot.pending() {
            return Err(OtaError::Unconfirmed);
        }
        // An installed update waiting for a restart is replaced only on the
        // admin's explicit confirmation; its slot's boot entry is erased
        // before the new image's first byte ([`Inner::before_first_write`]).
        let pending = self
            .inner
            .state
            .lock()
            .map(|s| s.pending.is_some())
            .unwrap_or(false);
        asterism_plugin_ota::check_pending(source, pending, options).map_err(OtaError::Refused)?;
        let guard = maintenance::begin(Activity::Update).map_err(|b| match b {
            Busy::CallUp => OtaError::Refused(Refusal::CallInProgress),
            Busy::Other(Activity::Update) => OtaError::Refused(Refusal::Busy),
            other => OtaError::Maintenance(other),
        })?;
        let mut s = self
            .inner
            .state
            .lock()
            .map_err(|_| OtaError::Failed("state lock poisoned".into()))?;
        if s.busy {
            return Err(OtaError::Refused(Refusal::Busy));
        }
        s.busy = true;
        s.phase = Phase::Receiving {
            received: 0,
            total: None,
        };
        Ok(guard)
    }

    fn release(&self) {
        if let Ok(mut s) = self.inner.state.lock() {
            s.busy = false;
        }
    }

    fn spawn_job(
        &self,
        source: Source,
        gate: Gate,
        options: Options,
        input: Input,
        guard: Guard<'static>,
        done: Option<SyncSender<Done>>,
    ) -> Result<(), OtaError> {
        let inner = self.inner.clone();
        let r = spawn(
            ThreadSpec {
                name: c"ota",
                core: Core::Core0,
                priority: 3,
                // Internal RAM: flash writes need it. TLS (mbedTLS buffers
                // in PSRAM) and the Ed25519 check run on this stack too.
                stack: OTA_STACK,
                stack_in: StackIn::Internal,
            },
            move || run_job(&inner, source, gate, options, input, guard, done),
        );
        r.map(|_| ()).map_err(|e| {
            self.release();
            OtaError::Failed(format!("could not start the update thread: {e}"))
        })
    }

    /// Would an upload of a `size`-byte file that starts with `prefix` (its
    /// first [`asterism_plugin_ota::session::PREFLIGHT_LEN`] bytes) be
    /// accepted right now? The same answer [`Ota::begin_upload`] and the
    /// upload would give, without the body and without starting anything:
    /// the gate, a running or pending update, a call or other maintenance,
    /// then the manifest (board, size, key, signature, version, the image's
    /// own version). Returns the version that would be installed. Advisory
    /// only: the upload checks everything again.
    pub fn check(
        &self,
        gate: Gate,
        options: Options,
        prefix: &[u8],
        size: u64,
    ) -> Result<Option<String>, OtaError> {
        asterism_plugin_ota::authorize(Source::Upload, gate, options).map_err(OtaError::Refused)?;
        if self.inner.boot.pending() {
            return Err(OtaError::Unconfirmed);
        }
        let (pending, busy) = self
            .inner
            .state
            .lock()
            .map(|s| (s.pending.is_some(), s.busy))
            .unwrap_or((false, true));
        if busy {
            return Err(OtaError::Refused(Refusal::Busy));
        }
        asterism_plugin_ota::check_pending(Source::Upload, pending, options)
            .map_err(OtaError::Refused)?;
        if let Some(a) = maintenance::current() {
            return Err(OtaError::Maintenance(Busy::Other(a)));
        }
        if calls_up(&self.inner.feed) {
            return Err(OtaError::Refused(Refusal::CallInProgress));
        }
        let slot_size = Slot::next()
            .map_err(|e| OtaError::Failed(e.to_string()))?
            .size();
        let a = asterism_plugin_ota::preflight(
            self.inner.policy(Source::Upload, options, slot_size),
            gate,
            prefix,
            size,
            verify_off_stack,
        )
        .map_err(OtaError::Update)?;
        Ok(a.version.map(|v| v.to_string()))
    }

    /// Starts an upload through the web UI.
    pub fn begin_upload(&self, gate: Gate, options: Options) -> Result<Upload, OtaError> {
        let guard = self.claim(Source::Upload, gate, options)?;
        let (tx, rx) = sync_channel(2);
        let (done_tx, done) = sync_channel(1);
        self.spawn_job(
            Source::Upload,
            gate,
            options,
            Input::Upload(rx),
            guard,
            Some(done_tx),
        )?;
        Ok(Upload { tx: Some(tx), done })
    }

    /// Fetches and installs the latest release for this board from GitHub,
    /// in the background. Watch [`Ota::status`].
    pub fn fetch_latest(&self, gate: Gate, options: Options) -> Result<(), OtaError> {
        let guard = self.claim(Source::Fetch, gate, options)?;
        self.spawn_job(
            Source::Fetch,
            gate,
            options,
            Input::Fetch {
                url: fetch::latest_release_url(env!("CARGO_PKG_REPOSITORY"), &self.inner.board),
                redirects: RedirectPolicy::GitHub,
            },
            guard,
            None,
        )
    }

    /// Whether the daily unattended update is on.
    pub fn auto_update(&self) -> bool {
        self.inner.state.lock().map(|s| s.auto).unwrap_or(false)
    }

    /// Turns the daily unattended update on or off.
    pub fn set_auto_update(&self, gate: Gate, on: bool) -> Result<(), OtaError> {
        asterism_plugin_ota::authorize_settings(gate).map_err(OtaError::Refused)?;
        let n = self
            .inner
            .nvs(NAMESPACE)
            .ok_or(OtaError::Failed("settings storage unavailable".into()))?;
        n.set_u8("auto", u8::from(on))
            .map_err(|e| OtaError::Failed(format!("could not save the setting: {e}")))?;
        if let Ok(mut s) = self.inner.state.lock() {
            s.auto = on;
            s.schedule = AutoSchedule::new(psys::now_ms(), random());
        }
        info!(
            "update: automatic updates turned {}",
            if on { "on" } else { "off" }
        );
        Ok(())
    }

    /// Restarts into the installed update. Refused while a call is up.
    pub fn restart(&self, gate: Gate) -> Result<(), OtaError> {
        asterism_plugin_ota::authorize_settings(gate).map_err(OtaError::Refused)?;
        if calls_up(&self.inner.feed) {
            return Err(OtaError::Refused(Refusal::CallInProgress));
        }
        info!("update: restarting into the new firmware");
        esp_idf_svc::hal::reset::restart();
    }

    /// Call about once a second from the main task: runs the self-test of
    /// a new image, the one-shot USB trigger, the unattended schedule, and
    /// the restart after an unattended install.
    pub fn each_second(&self) {
        let now = psys::now_ms();
        if self.inner.boot.pending() {
            self.self_test(now);
            return;
        }
        let quiet = !calls_up(&self.inner.feed);
        let Ok(mut s) = self.inner.state.lock() else {
            return;
        };
        if s.restart_when_quiet && quiet {
            drop(s);
            info!("update: restarting into the new firmware (no call is up)");
            esp_idf_svc::hal::reset::restart();
        }
        if !s.trigger_checked {
            s.trigger_checked = true;
            s.trigger = self.read_trigger();
        }
        if s.busy {
            return;
        }
        if s.trigger.is_some() && quiet && maintenance::current().is_none() {
            let (url, older) = s.trigger.take().unwrap_or_default();
            drop(s);
            let options = Options {
                allow_older: older,
                allow_unsigned: false,
                replace_pending: false,
            };
            match self.claim(Source::LocalTrigger, Gate::default(), options) {
                // A call or other maintenance got in first: keep the request
                // and try again in a second.
                Err(OtaError::Refused(Refusal::CallInProgress) | OtaError::Maintenance(_)) => {
                    if let Ok(mut s) = self.inner.state.lock() {
                        s.trigger = Some((url, older));
                        s.busy = false;
                    }
                }
                Err(e) => {
                    warn!("update: the USB-requested update did not start: {e}");
                    self.inner.set_last(&format!("update failed: {e}"));
                }
                Ok(guard) => {
                    info!("update: starting the update requested over USB (ota_url)");
                    let input = Input::Fetch {
                        url,
                        redirects: RedirectPolicy::HttpsOnly,
                    };
                    if let Err(e) = self.spawn_job(
                        Source::LocalTrigger,
                        Gate::default(),
                        options,
                        input,
                        guard,
                        None,
                    ) {
                        warn!("update: the USB-requested update did not start: {e}");
                        self.inner.set_last(&format!("update failed: {e}"));
                    }
                }
            }
            return;
        }
        if s.auto && s.schedule.due(now) {
            // Unattended updates simply wait for an idle node and no other
            // maintenance.
            if !quiet || maintenance::current().is_some() {
                s.schedule.busy(now, random());
                return;
            }
            drop(s);
            let input = Input::Fetch {
                url: fetch::latest_release_url(env!("CARGO_PKG_REPOSITORY"), &self.inner.board),
                redirects: RedirectPolicy::GitHub,
            };
            let started = self
                .claim(Source::Unattended, Gate::default(), Options::default())
                .and_then(|guard| {
                    info!("update: daily check for a new release");
                    self.spawn_job(
                        Source::Unattended,
                        Gate::default(),
                        Options::default(),
                        input,
                        guard,
                        None,
                    )
                });
            if let Ok(mut s) = self.inner.state.lock() {
                match started {
                    Ok(()) => s.schedule.checked(now, random()),
                    Err(OtaError::Refused(Refusal::CallInProgress) | OtaError::Maintenance(_)) => {
                        s.busy = false;
                        s.schedule.busy(now, random());
                    }
                    Err(e) => {
                        warn!("update: the daily check did not start: {e}");
                        s.schedule.failed(now, random());
                    }
                }
            }
        }
    }

    /// Reads and clears the one-shot `ota_url` / `ota_older` settings.
    fn read_trigger(&self) -> Option<(String, bool)> {
        let n = self.inner.nvs(CONFIG_NAMESPACE)?;
        let mut buf = [0u8; 512];
        let url = n.get_str("ota_url", &mut buf).ok().flatten()?.to_string();
        let older = n.get_u8("ota_older").ok().flatten() == Some(1);
        // Cleared before anything else, so a bad URL can never loop.
        let _ = n.remove("ota_url");
        let _ = n.remove("ota_older");
        if fetch::parse(&url).is_err() {
            warn!("update: ota_url is not an http(s) URL; ignored and cleared");
            return None;
        }
        info!(
            "update: one-shot ota_url found (host {}); cleared from settings",
            http::host_of(&url)
        );
        Some((url, older))
    }

    fn self_test(&self, now: u64) {
        let feed = &self.inner.feed;
        let obs = Observation {
            now_ms: now,
            network_up: feed.ip().is_some(),
            registered: feed
                .registration()
                .map(|r| matches!(r, RegState::Registered(_))),
            ticks: Some(feed.ticks()),
            network_absent: asterism_platform_esp32::wifi::network_absent(),
        };
        let verdict = match self.inner.state.lock() {
            Ok(mut s) => s.selftest.observe(obs),
            Err(_) => return,
        };
        match verdict {
            Verdict::Pending => {}
            Verdict::Pass => {
                if boot::mark_valid() {
                    self.inner.boot.confirm();
                    self.inner.clear_pending();
                    let text = format!(
                        "updated to {}: self-test passed (network, registration, node tick)",
                        env!("CARGO_PKG_VERSION")
                    );
                    info!("update: {text}; this image is now confirmed");
                    self.inner.set_last(&text);
                } else {
                    error!("update: could not confirm this image");
                }
            }
            Verdict::Fail(missing) => {
                let text = format!(
                    "rolled back: {} failed its self-test ({missing})",
                    env!("CARGO_PKG_VERSION")
                );
                error!("update: {text}; restarting into the previous firmware");
                self.inner.clear_pending();
                self.inner.set_last(&text);
                boot::roll_back();
            }
        }
    }
}
