//! One update, from the first byte received to "this slot may boot".
//!
//! [`authorize`] decides whether an update may start at all (the web UI's
//! admin gate, the override's limits). A [`Session`] then takes the update
//! as it arrives, in chunks of any size, and passes image bytes to a
//! [`Sink`] (on the board, the inactive app slot) only once it knows they
//! belong to an acceptable image:
//!
//! 1. A package starts with a 184-byte [`Manifest`]. It must parse, name
//!    this board, fit the slot, be signed with this board's key (unless the
//!    override is on), and be newer than the running version (or the same,
//!    or older with the downgrade confirmation). Nothing is written before
//!    all of that holds.
//! 2. A bare app image (first byte 0xE9) has no manifest, so it is unsigned:
//!    accepted only with the override, and treated as an older version (it
//!    needs the downgrade confirmation too, since its version is unknown).
//! 3. The image's own header must be an app for this chip, and the version
//!    in its app descriptor must be the manifest's, before its first byte
//!    is written.
//! 4. [`Session::finish`] checks the size and SHA-256 against the manifest.
//!    Only an `Ok` from it lets the platform mark the slot bootable.
//!
//! The session holds at most a manifest and the image's first 80 bytes in
//! memory (about 270 bytes plus the hash state), whatever the image size.

use alloc::string::String;
use core::fmt;

use sha2::{Digest, Sha256};

use crate::image::{self, HeaderError};
use crate::manifest::{self, Manifest, ManifestError};
use crate::version::Version;

/// Smallest image accepted (a real one is over 1 MB).
pub const MIN_IMAGE: u32 = 1024;

/// Who asked for the update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A file uploaded through the web UI.
    Upload,
    /// The owner pressed "fetch the latest release" in the web UI.
    Fetch,
    /// The daily auto-update check (the owner turned it on).
    Unattended,
    /// A one-shot request written to the board's settings over USB
    /// (provisioning); physical access, so no web UI gate.
    LocalTrigger,
}

/// The web UI's state, passed in by the web UI: this crate never decides
/// who is logged in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Gate {
    /// The request comes from a logged-in admin session.
    pub admin_logged_in: bool,
    /// The admin password is still the default one.
    pub admin_password_is_default: bool,
}

/// What the admin explicitly asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Options {
    /// Install even if the image is older than the running firmware (or its
    /// version is unknown). The UI asks for confirmation before setting it.
    pub allow_older: bool,
    /// The override: install an image that is unsigned or signed with
    /// another key. Only for a logged-in admin with a changed password.
    pub allow_unsigned: bool,
    /// Replace an update that is installed and waiting for a restart. The
    /// UI asks for confirmation before setting it; without it such an
    /// upload or fetch is refused ([`Refusal::PendingInstall`]).
    pub replace_pending: bool,
}

/// Why an update may not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// No logged-in admin.
    NotLoggedIn,
    /// The admin password is still the default: updates are locked until it
    /// is changed.
    DefaultPassword,
    /// The override (or the downgrade flag) was asked for where it is not
    /// allowed: unattended updates and the USB trigger never use it.
    NotAllowedHere,
    /// A call is up: flash writes would stall the 20 ms audio tick.
    CallInProgress,
    /// Another update is running.
    Busy,
    /// An update is installed and waits for a restart; starting another
    /// would overwrite it. Restart into it, or confirm replacing it.
    PendingInstall,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Refusal::NotLoggedIn => "log in as admin first",
            Refusal::DefaultPassword => {
                "firmware updates are locked while the admin password is the default; change it first"
            }
            Refusal::NotAllowedHere => "that option is only for an update started by a logged-in admin",
            Refusal::CallInProgress => "a call is up; try again when it ends",
            Refusal::Busy => "another update is in progress",
            Refusal::PendingInstall => {
                "an update is already installed and waiting for a restart; restart into it, or confirm that this upload should replace it"
            }
        })
    }
}

/// Decides whether an update from `source` may start. `gate` is the web
/// UI's state (ignored for unattended updates and the USB trigger).
pub fn authorize(source: Source, gate: Gate, options: Options) -> Result<(), Refusal> {
    match source {
        Source::Upload | Source::Fetch => {
            if !gate.admin_logged_in {
                return Err(Refusal::NotLoggedIn);
            }
            if gate.admin_password_is_default {
                return Err(Refusal::DefaultPassword);
            }
            Ok(())
        }
        Source::Unattended => {
            if options.allow_unsigned || options.allow_older || options.replace_pending {
                return Err(Refusal::NotAllowedHere);
            }
            Ok(())
        }
        Source::LocalTrigger => {
            if options.allow_unsigned || options.replace_pending {
                return Err(Refusal::NotAllowedHere);
            }
            Ok(())
        }
    }
}

/// Decides whether a new update may start while another one is installed
/// and waiting for a restart (`pending`). Only an admin's upload or fetch
/// with [`Options::replace_pending`] may replace it; the platform must then
/// make sure the half-written slot can never be booted as the pending
/// update (see [`crate::slots`]).
pub fn check_pending(source: Source, pending: bool, options: Options) -> Result<(), Refusal> {
    if !pending {
        return Ok(());
    }
    match source {
        Source::Upload | Source::Fetch if options.replace_pending => Ok(()),
        _ => Err(Refusal::PendingInstall),
    }
}

/// Decides whether a settings change (turning auto-update on or off) may be
/// made: the same gate as a manual update.
pub fn authorize_settings(gate: Gate) -> Result<(), Refusal> {
    authorize(Source::Upload, gate, Options::default())
}

/// What the board expects of an update.
#[derive(Debug, Clone)]
pub struct Policy {
    /// This board's id ("esp32s3-generic").
    pub board: String,
    /// The chip id images must carry ([`image::CHIP_ID_ESP32S3`]).
    pub chip_id: u16,
    /// The running firmware's version.
    pub running: Version,
    /// The public key the running firmware was built with.
    pub public_key: [u8; 32],
    /// The inactive slot's size: the largest image that fits.
    pub slot_size: u32,
    /// Who asked.
    pub source: Source,
    /// The admin's explicit choices.
    pub options: Options,
}

/// How the image was signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signed {
    /// With this board's key.
    OwnKey,
    /// Not with this board's key (another key, or a bad signature). The
    /// key id is the one the manifest claims.
    NotOwnKey {
        /// Key id written in the manifest.
        key_id: [u8; 8],
        /// The id of the key this board trusts (its build's key).
        trusted: [u8; 8],
    },
    /// A bare image with no manifest.
    Unsigned,
}

/// What was accepted from the manifest (or bare image).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Accepted {
    /// The image's version, when it came with a manifest.
    pub version: Option<Version>,
    /// Signature status.
    pub signed: Signed,
    /// Declared image size (packages only).
    pub image_size: Option<u32>,
    /// Older than (or unknown against) the running version: installed only
    /// because the admin confirmed.
    pub downgrade: bool,
}

/// An error from a [`Sink`], with the platform's error code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SinkError(pub i32);

/// Where image bytes go (the inactive app slot on the board).
pub trait Sink {
    /// Writes the next bytes of the image, in order.
    fn write(&mut self, data: &[u8]) -> Result<(), SinkError>;
}

/// Why an update was refused or failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The update may not start (see [`authorize`]).
    Refused(Refusal),
    /// Neither an update package nor an app image.
    NotAnUpdate,
    /// The manifest is malformed.
    Manifest(ManifestError),
    /// Built for another board.
    WrongBoard {
        /// The manifest's board id.
        image: String,
        /// This board's id.
        board: String,
    },
    /// Larger than the slot.
    TooLarge {
        /// Declared or received size.
        size: u64,
        /// The slot size.
        max: u32,
    },
    /// Smaller than any real image.
    TooSmall {
        /// Declared or received size.
        size: u64,
    },
    /// Not signed with this board's key, and the override is off.
    NotSigned(Signed),
    /// Older than the running firmware (or of unknown version), and the
    /// admin did not confirm a downgrade.
    Older {
        /// Running version.
        running: Version,
        /// The image's version; `None` when unknown.
        image: Option<Version>,
    },
    /// Not newer than the running firmware (unattended updates only
    /// install newer releases).
    NotNewer {
        /// Running version.
        running: Version,
        /// The image's version.
        image: Version,
    },
    /// The signed manifest names one version and the image itself says it
    /// is another (the same image signed under a different version).
    VersionMismatch {
        /// The manifest's version.
        manifest: Version,
        /// The version in the image's app descriptor.
        image: String,
    },
    /// The image header is not an app for this chip.
    Header(HeaderError),
    /// More bytes than the manifest declared (or than the slot holds).
    Overrun,
    /// The stream ended before the declared size.
    Truncated {
        /// Image bytes received.
        got: u64,
        /// Image bytes declared.
        expected: u32,
    },
    /// The image's SHA-256 does not match the manifest.
    HashMismatch,
    /// Writing to the slot failed.
    Sink(SinkError),
    /// The session already failed or finished.
    Done,
}

/// A key id as people see it: its first 4 bytes in hex (8 digits), enough
/// to tell keys apart in a message.
pub fn short_key_id(id: &[u8; 8]) -> alloc::string::String {
    id[..4].iter().map(|b| alloc::format!("{b:02x}")).collect()
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Refused(r) => write!(f, "{r}"),
            Error::NotAnUpdate => f.write_str("not an Asterism update package or app image"),
            Error::Manifest(e) => write!(f, "{e}"),
            Error::WrongBoard { image, board } => {
                write!(f, "built for board {image}, this board is {board}")
            }
            Error::TooLarge { size, max } => {
                write!(f, "image is {size} bytes, the slot holds {max}")
            }
            Error::TooSmall { size } => write!(f, "image is only {size} bytes"),
            Error::NotSigned(Signed::Unsigned) => {
                f.write_str("image is unsigned (installing it needs the admin override)")
            }
            Error::NotSigned(Signed::NotOwnKey { key_id, trusted }) if key_id == trusted => write!(
                f,
                "the package names this board's key ({}) but its signature does not verify: it is damaged or forged",
                short_key_id(trusted)
            ),
            Error::NotSigned(Signed::NotOwnKey { key_id, trusted }) => write!(
                f,
                "the package is signed with key {}; this board accepts only key {} (installing it anyway needs the admin override)",
                short_key_id(key_id),
                short_key_id(trusted)
            ),
            Error::NotSigned(Signed::OwnKey) => f.write_str("signature check failed"),
            Error::Older { running, image: Some(v) } => write!(
                f,
                "image {v} is older than the running {running} (confirm the downgrade to install it)"
            ),
            Error::Older { running, image: None } => write!(
                f,
                "image version is unknown; running {running} (confirm the downgrade to install it)"
            ),
            Error::NotNewer { running, image } => {
                write!(f, "image {image} is not newer than the running {running}")
            }
            Error::VersionMismatch { manifest, image } => write!(
                f,
                "the package is signed as version {manifest}, but the image inside it is version {image}; it was signed under the wrong version"
            ),
            Error::Header(e) => write!(f, "{e}"),
            Error::Overrun => f.write_str("more data than the image size"),
            Error::Truncated { got, expected } => {
                write!(f, "image ended after {got} of {expected} bytes")
            }
            Error::HashMismatch => f.write_str("image SHA-256 does not match the manifest"),
            Error::Sink(e) => write!(f, "writing the update slot failed (error {})", e.0),
            Error::Done => f.write_str("the update already ended"),
        }
    }
}

/// A verified image: the slot may be marked bootable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    /// What was accepted.
    pub accepted: Accepted,
    /// Image bytes written.
    pub size: u32,
    /// SHA-256 of the written image.
    pub sha256: [u8; 32],
}

enum State {
    /// Waiting for the first bytes: a manifest or an image header.
    Start {
        buf: [u8; manifest::LEN],
        have: usize,
    },
    /// Accepted; receiving the image. The header is held back until it is
    /// complete and checked.
    Image {
        accepted: Accepted,
        header: [u8; image::PREFIX_LEN],
        header_have: usize,
        written: u64,
        hasher: Sha256,
        expected_sha: Option<[u8; 32]>,
    },
    Failed,
}

/// One update in progress. See the module docs.
pub struct Session {
    policy: Policy,
    state: State,
    received: u64,
    verifier: Verifier,
}

/// Checks a manifest's signature with a public key. The default is
/// [`Manifest::verify`]; a platform may run it elsewhere (the board runs it
/// on a short-lived thread whose stack is in PSRAM, so the slot writer's
/// internal-RAM stack need not hold the Ed25519 frames).
pub type Verifier = fn(&Manifest, &[u8; 32]) -> bool;

/// [`Manifest::verify`], as a [`Verifier`].
pub fn direct_verify(m: &Manifest, key: &[u8; 32]) -> bool {
    m.verify(key)
}

/// The most of a file [`preflight`] looks at: a manifest and the image's
/// first [`image::PREFIX_LEN`] bytes (header and the app descriptor's
/// version).
pub const PREFLIGHT_LEN: usize = manifest::LEN + image::PREFIX_LEN;

struct Discard;

impl Sink for Discard {
    fn write(&mut self, _: &[u8]) -> Result<(), SinkError> {
        Ok(())
    }
}

/// What an upload of a `total_len`-byte file starting with `prefix` (its
/// first [`PREFLIGHT_LEN`] bytes, or all of it if shorter) would be told,
/// decided without the rest: the same [`Session`] runs on those bytes, so
/// the gate, board, size, signature, version and version-match decisions
/// are the upload's own. Then the declared length must be exactly the
/// manifest's image plus the manifest (or, for a bare image, fit the slot).
/// Only what needs the whole image (its SHA-256, the stream ending early)
/// is left to the upload.
///
/// Advisory: the upload itself runs every check again.
pub fn preflight(
    policy: Policy,
    gate: Gate,
    prefix: &[u8],
    total_len: u64,
    verifier: Verifier,
) -> Result<Accepted, Error> {
    let slot = policy.slot_size;
    let mut s = Session::new(policy, gate)?.with_verifier(verifier);
    let prefix = &prefix[..prefix.len().min(PREFLIGHT_LEN)];
    // The caller must send what the decision needs.
    if (prefix.len() as u64) < total_len.min(PREFLIGHT_LEN as u64) {
        return Err(Error::Manifest(ManifestError::Short));
    }
    s.feed(prefix, &mut Discard)?;
    let Some(a) = s.accepted() else {
        return Err(match s.finish() {
            Err(e) => e,
            Ok(_) => Error::NotAnUpdate,
        });
    };
    match a.image_size {
        Some(n) => {
            let want = manifest::LEN as u64 + u64::from(n);
            if total_len < want {
                return Err(Error::Truncated {
                    got: total_len.saturating_sub(manifest::LEN as u64),
                    expected: n,
                });
            }
            if total_len > want {
                return Err(Error::Overrun);
            }
        }
        None => {
            if total_len > u64::from(slot) {
                return Err(Error::TooLarge {
                    size: total_len,
                    max: slot,
                });
            }
            if total_len < u64::from(MIN_IMAGE) {
                return Err(Error::TooSmall { size: total_len });
            }
        }
    }
    Ok(a)
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("source", &self.policy.source)
            .field("received", &self.received)
            .finish()
    }
}

impl Session {
    /// Starts a session after [`authorize`] (called here again, so a session
    /// can not exist without it).
    pub fn new(policy: Policy, gate: Gate) -> Result<Session, Error> {
        authorize(policy.source, gate, policy.options).map_err(Error::Refused)?;
        Ok(Session {
            policy,
            state: State::Start {
                buf: [0; manifest::LEN],
                have: 0,
            },
            received: 0,
            verifier: direct_verify,
        })
    }

    /// Uses `verifier` for the manifest's signature check instead of
    /// checking it on the calling thread. It must return exactly what
    /// [`Manifest::verify`] would.
    pub fn with_verifier(mut self, verifier: Verifier) -> Session {
        self.verifier = verifier;
        self
    }

    /// Bytes received so far (manifest included).
    pub fn received(&self) -> u64 {
        self.received
    }

    /// Total bytes expected (manifest plus image), once the manifest is in.
    pub fn expected_total(&self) -> Option<u64> {
        match &self.state {
            State::Image {
                accepted:
                    Accepted {
                        image_size: Some(n),
                        ..
                    },
                ..
            } => Some(manifest::LEN as u64 + u64::from(*n)),
            _ => None,
        }
    }

    /// What was accepted, once the manifest (or bare image) is in.
    pub fn accepted(&self) -> Option<Accepted> {
        match &self.state {
            State::Image { accepted, .. } => Some(*accepted),
            _ => None,
        }
    }

    /// Takes the next chunk. After an error the session is dead: every
    /// later call returns [`Error::Done`], and the platform must abort the
    /// slot write.
    pub fn feed(&mut self, data: &[u8], sink: &mut impl Sink) -> Result<(), Error> {
        let r = self.feed_inner(data, sink);
        if r.is_err() {
            self.state = State::Failed;
        }
        r
    }

    fn feed_inner(&mut self, mut data: &[u8], sink: &mut impl Sink) -> Result<(), Error> {
        if matches!(self.state, State::Failed) {
            return Err(Error::Done);
        }
        self.received = self.received.saturating_add(data.len() as u64);
        if let State::Start { buf, have } = &mut self.state {
            if data.is_empty() {
                return Ok(());
            }
            let first = if *have > 0 { buf[0] } else { data[0] };
            let expected_sha = if first == image::MAGIC {
                // A bare image: unsigned. Its bytes go to the image stage.
                None
            } else if first != manifest::MAGIC[0] {
                return Err(Error::NotAnUpdate);
            } else {
                let take = (manifest::LEN - *have).min(data.len());
                buf[*have..*have + take].copy_from_slice(&data[..take]);
                *have += take;
                data = &data[take..];
                let n = (*have).min(manifest::MAGIC.len());
                // Refuse as soon as the magic is wrong.
                if buf[..n] != manifest::MAGIC[..n] {
                    return Err(Error::Manifest(ManifestError::Magic));
                }
                if *have < manifest::LEN {
                    return Ok(());
                }
                Some(Manifest::parse(&buf[..]).map_err(Error::Manifest)?)
            };
            let (accepted, expected_sha) = match expected_sha {
                None => (self.accept_bare()?, None),
                Some(m) => (self.accept_manifest(&m)?, Some(*m.image_sha256())),
            };
            self.state = State::Image {
                accepted,
                header: [0; image::PREFIX_LEN],
                header_have: 0,
                written: 0,
                hasher: Sha256::new(),
                expected_sha,
            };
        }
        self.feed_image(data, sink)
    }

    fn accept_bare(&self) -> Result<Accepted, Error> {
        let p = &self.policy;
        if !p.options.allow_unsigned || !matches!(p.source, Source::Upload | Source::Fetch) {
            return Err(Error::NotSigned(Signed::Unsigned));
        }
        if !p.options.allow_older {
            return Err(Error::Older {
                running: p.running,
                image: None,
            });
        }
        Ok(Accepted {
            version: None,
            signed: Signed::Unsigned,
            image_size: None,
            downgrade: true,
        })
    }

    fn accept_manifest(&self, m: &Manifest) -> Result<Accepted, Error> {
        let p = &self.policy;
        if m.board() != p.board {
            return Err(Error::WrongBoard {
                image: m.board().into(),
                board: p.board.clone(),
            });
        }
        let size = m.image_size();
        if size > p.slot_size {
            return Err(Error::TooLarge {
                size: size.into(),
                max: p.slot_size,
            });
        }
        if size < MIN_IMAGE {
            return Err(Error::TooSmall { size: size.into() });
        }
        let signed = if (self.verifier)(m, &p.public_key) {
            Signed::OwnKey
        } else {
            Signed::NotOwnKey {
                key_id: m.key_id(),
                trusted: manifest::key_id(&p.public_key),
            }
        };
        if signed != Signed::OwnKey
            && !(p.options.allow_unsigned && matches!(p.source, Source::Upload | Source::Fetch))
        {
            return Err(Error::NotSigned(signed));
        }
        let image = *m.version();
        let mut downgrade = false;
        if p.source == Source::Unattended {
            if image <= p.running {
                return Err(Error::NotNewer {
                    running: p.running,
                    image,
                });
            }
        } else if image < p.running {
            if !p.options.allow_older {
                return Err(Error::Older {
                    running: p.running,
                    image: Some(image),
                });
            }
            downgrade = true;
        }
        Ok(Accepted {
            version: Some(image),
            signed,
            image_size: Some(size),
            downgrade,
        })
    }

    fn feed_image(&mut self, mut data: &[u8], sink: &mut impl Sink) -> Result<(), Error> {
        let chip_id = self.policy.chip_id;
        let slot = self.policy.slot_size;
        let State::Image {
            accepted,
            header,
            header_have,
            written,
            hasher,
            ..
        } = &mut self.state
        else {
            return Ok(());
        };
        let limit = u64::from(accepted.image_size.unwrap_or(slot));
        let total = *written + *header_have as u64 + data.len() as u64;
        if total > limit {
            return Err(if accepted.image_size.is_some() {
                Error::Overrun
            } else {
                Error::TooLarge {
                    size: total,
                    max: slot,
                }
            });
        }
        if *written == 0 && *header_have < image::PREFIX_LEN {
            let take = (image::PREFIX_LEN - *header_have).min(data.len());
            header[*header_have..*header_have + take].copy_from_slice(&data[..take]);
            *header_have += take;
            data = &data[take..];
            if *header_have < image::PREFIX_LEN {
                return Ok(());
            }
            image::check_header(&header[..], chip_id).map_err(Error::Header)?;
            // The image's own version must be the one the manifest signs:
            // that is the version the older-version check used, and the one
            // the board will report once the image runs.
            match (accepted.version, image::app_version(&header[..])) {
                (Some(m), Ok(v)) => {
                    if Version::parse(v).ok() != Some(m) {
                        return Err(Error::VersionMismatch {
                            manifest: m,
                            image: v.into(),
                        });
                    }
                }
                (Some(_), Err(e)) => return Err(Error::Header(e)),
                // A bare image (override): its descriptor gives the version
                // it reports, when there is one.
                (None, Ok(v)) => accepted.version = Version::parse(v).ok(),
                (None, Err(_)) => {}
            }
            hasher.update(&header[..]);
            sink.write(&header[..]).map_err(Error::Sink)?;
            *written = image::PREFIX_LEN as u64;
            *header_have = 0;
        }
        if !data.is_empty() {
            hasher.update(data);
            sink.write(data).map_err(Error::Sink)?;
            *written += data.len() as u64;
        }
        Ok(())
    }

    /// The stream has ended: checks size and hash. `Ok` means the slot may
    /// be marked bootable.
    pub fn finish(mut self) -> Result<Verified, Error> {
        let state = core::mem::replace(&mut self.state, State::Failed);
        let State::Image {
            accepted,
            header_have,
            written,
            hasher,
            expected_sha,
            ..
        } = state
        else {
            return Err(match state {
                State::Start { have, .. } if have > 0 => Error::Manifest(ManifestError::Short),
                State::Start { .. } => Error::NotAnUpdate,
                _ => Error::Done,
            });
        };
        let got = written + header_have as u64;
        match accepted.image_size {
            Some(expected) if got != u64::from(expected) => {
                return Err(Error::Truncated { got, expected });
            }
            None if got < u64::from(MIN_IMAGE) => return Err(Error::TooSmall { size: got }),
            _ => {}
        }
        let sha: [u8; 32] = hasher.finalize().into();
        if let Some(e) = expected_sha {
            if e != sha {
                return Err(Error::HashMismatch);
            }
        }
        Ok(Verified {
            accepted,
            size: got as u32,
            sha256: sha,
        })
    }
}
