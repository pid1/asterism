//! The signed manifest: 184 bytes that say which image this is and who
//! signed it.
//!
//! ```text
//! offset size  field
//!      0    8  magic "ASTOTA1\n" (format 1)
//!      8    4  reserved, all zero
//!     12    4  image size in bytes (u32, little-endian)
//!     16   32  SHA-256 of the image
//!     48   32  version, ASCII, zero-padded ("0.2.0", "1.0.0-rc.1")
//!     80   32  board id, ASCII [a-z0-9-], zero-padded ("esp32s3-generic")
//!    112    8  key id: the first 8 bytes of SHA-256 of the signer's public key
//!    120   64  Ed25519 signature over bytes 0..120
//! ```
//!
//! An update package is the manifest followed by the ESP-IDF app image it
//! describes, so a board learns the version, board, size and signer before
//! it writes a single byte of the image. The key id is only a label for
//! messages ("signed by key 1a2b…"): the signature is always checked with
//! the board's own key.

use ed25519_dalek::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};

use crate::version::{BadVersion, Version};

/// The manifest's first 8 bytes. The newline catches text-mode mangling, and
/// the first byte is never 0xE9 (an app image's magic).
pub const MAGIC: [u8; 8] = *b"ASTOTA1\n";
/// Bytes covered by the signature.
pub const BODY_LEN: usize = 120;
/// Ed25519 signature length.
pub const SIGNATURE_LEN: usize = 64;
/// Whole manifest.
pub const LEN: usize = BODY_LEN + SIGNATURE_LEN;
/// Longest board id.
pub const MAX_BOARD_LEN: usize = 32;

const OFF_SIZE: usize = 12;
const OFF_SHA: usize = 16;
const OFF_VERSION: usize = 48;
const OFF_BOARD: usize = 80;
const OFF_KEY_ID: usize = 112;

/// The first 8 bytes of SHA-256 of a public key: a short, stable name for it.
pub fn key_id(public_key: &[u8; 32]) -> [u8; 8] {
    let d = Sha256::digest(public_key);
    let mut id = [0u8; 8];
    id.copy_from_slice(&d[..8]);
    id
}

/// Why a manifest could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestError {
    /// Fewer than [`LEN`] bytes.
    Short,
    /// Not our magic (or another format version).
    Magic,
    /// Reserved bytes are not zero.
    Reserved,
    /// The version field is not a version.
    Version,
    /// The board field is empty or holds characters outside `[a-z0-9-]`.
    Board,
    /// A text field has bytes after its zero padding started.
    Padding,
}

impl core::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            ManifestError::Short => "manifest is truncated",
            ManifestError::Magic => "not an Asterism update manifest (or an unknown format)",
            ManifestError::Reserved => "manifest reserved bytes are not zero",
            ManifestError::Version => "manifest version is not a version",
            ManifestError::Board => "manifest board id is not valid",
            ManifestError::Padding => "manifest text field is not zero-padded",
        })
    }
}

impl From<BadVersion> for ManifestError {
    fn from(_: BadVersion) -> Self {
        ManifestError::Version
    }
}

/// A board id: 1 to 32 bytes of `[a-z0-9-]`.
pub fn valid_board(board: &str) -> bool {
    !board.is_empty()
        && board.len() <= MAX_BOARD_LEN
        && board
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// A parsed manifest. Parsing checks the layout only; [`Manifest::verify`]
/// checks the signature.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Manifest {
    raw: [u8; LEN],
    version: Version,
    board_len: u8,
}

impl core::fmt::Debug for Manifest {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Manifest")
            .field("board", &self.board())
            .field("version", &self.version)
            .field("image_size", &self.image_size())
            .field("key_id", &self.key_id())
            .finish()
    }
}

fn text_field(field: &[u8]) -> Result<&str, ManifestError> {
    let len = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    if field[len..].iter().any(|&b| b != 0) {
        return Err(ManifestError::Padding);
    }
    core::str::from_utf8(&field[..len]).map_err(|_| ManifestError::Padding)
}

impl Manifest {
    /// Builds an unsigned manifest (signature all zero). `version` and
    /// `board` must be valid.
    pub fn new(
        board: &str,
        version: &Version,
        image_size: u32,
        image_sha256: &[u8; 32],
        signer_public_key: &[u8; 32],
    ) -> Result<Manifest, ManifestError> {
        if !valid_board(board) {
            return Err(ManifestError::Board);
        }
        let mut raw = [0u8; LEN];
        raw[..8].copy_from_slice(&MAGIC);
        raw[OFF_SIZE..OFF_SIZE + 4].copy_from_slice(&image_size.to_le_bytes());
        raw[OFF_SHA..OFF_SHA + 32].copy_from_slice(image_sha256);
        let v = version.as_str().as_bytes();
        raw[OFF_VERSION..OFF_VERSION + v.len()].copy_from_slice(v);
        raw[OFF_BOARD..OFF_BOARD + board.len()].copy_from_slice(board.as_bytes());
        raw[OFF_KEY_ID..OFF_KEY_ID + 8].copy_from_slice(&key_id(signer_public_key));
        Manifest::parse(&raw)
    }

    /// Reads a manifest from the first [`LEN`] bytes of `bytes`.
    pub fn parse(bytes: &[u8]) -> Result<Manifest, ManifestError> {
        let raw: [u8; LEN] = bytes
            .get(..LEN)
            .and_then(|b| b.try_into().ok())
            .ok_or(ManifestError::Short)?;
        if raw[..8] != MAGIC {
            return Err(ManifestError::Magic);
        }
        if raw[8..12] != [0; 4] {
            return Err(ManifestError::Reserved);
        }
        let version = Version::parse(text_field(&raw[OFF_VERSION..OFF_VERSION + 32])?)?;
        // The field holds the version exactly as parsed (no leading `v`).
        if text_field(&raw[OFF_VERSION..OFF_VERSION + 32])? != version.as_str() {
            return Err(ManifestError::Version);
        }
        let board = text_field(&raw[OFF_BOARD..OFF_BOARD + 32])?;
        if !valid_board(board) {
            return Err(ManifestError::Board);
        }
        Ok(Manifest {
            raw,
            version,
            board_len: board.len() as u8,
        })
    }

    /// The bytes the signature covers.
    pub fn body(&self) -> &[u8; BODY_LEN] {
        self.raw[..BODY_LEN].try_into().expect("BODY_LEN < LEN")
    }

    /// All [`LEN`] bytes.
    pub fn as_bytes(&self) -> &[u8; LEN] {
        &self.raw
    }

    /// The signature bytes.
    pub fn signature(&self) -> &[u8; SIGNATURE_LEN] {
        self.raw[BODY_LEN..]
            .try_into()
            .expect("LEN - BODY_LEN = 64")
    }

    /// Replaces the signature (after signing the body elsewhere).
    pub fn with_signature(mut self, signature: &[u8; SIGNATURE_LEN]) -> Manifest {
        self.raw[BODY_LEN..].copy_from_slice(signature);
        self
    }

    /// Board id.
    pub fn board(&self) -> &str {
        let b = &self.raw[OFF_BOARD..OFF_BOARD + self.board_len as usize];
        core::str::from_utf8(b).unwrap_or("")
    }

    /// Image version.
    pub fn version(&self) -> &Version {
        &self.version
    }

    /// Image size in bytes.
    pub fn image_size(&self) -> u32 {
        u32::from_le_bytes(
            self.raw[OFF_SIZE..OFF_SIZE + 4]
                .try_into()
                .expect("4 bytes"),
        )
    }

    /// SHA-256 of the image.
    pub fn image_sha256(&self) -> &[u8; 32] {
        self.raw[OFF_SHA..OFF_SHA + 32]
            .try_into()
            .expect("32 bytes")
    }

    /// The signer's key id, as the signer wrote it (not authenticated until
    /// [`Manifest::verify`] passes with that key).
    pub fn key_id(&self) -> [u8; 8] {
        self.raw[OFF_KEY_ID..OFF_KEY_ID + 8]
            .try_into()
            .expect("8 bytes")
    }

    /// True if the Ed25519 signature over [`Manifest::body`] is valid for
    /// `public_key`. Uses strict verification (no malleable or small-order
    /// signatures or keys).
    pub fn verify(&self, public_key: &[u8; 32]) -> bool {
        let Ok(key) = VerifyingKey::from_bytes(public_key) else {
            return false;
        };
        let sig = Signature::from_bytes(self.signature());
        key.verify_strict(self.body(), &sig).is_ok()
    }

    /// Signs the body with `secret_seed` (an Ed25519 private key's 32-byte
    /// seed) and stores the signature and the signer's key id.
    #[cfg(any(test, feature = "sign"))]
    pub fn sign(mut self, secret_seed: &[u8; 32]) -> Manifest {
        use ed25519_dalek::{Signer, SigningKey};
        let key = SigningKey::from_bytes(secret_seed);
        let public = key.verifying_key().to_bytes();
        self.raw[OFF_KEY_ID..OFF_KEY_ID + 8].copy_from_slice(&key_id(&public));
        let sig = key.sign(self.body());
        self.raw[BODY_LEN..].copy_from_slice(&sig.to_bytes());
        self
    }
}

/// The public key for an Ed25519 private key seed.
#[cfg(any(test, feature = "sign"))]
pub fn public_key_for(secret_seed: &[u8; 32]) -> [u8; 32] {
    ed25519_dalek::SigningKey::from_bytes(secret_seed)
        .verifying_key()
        .to_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: [u8; 32] = [7; 32];

    fn sample() -> Manifest {
        Manifest::new(
            "esp32s3-generic",
            &Version::parse("0.2.0").unwrap(),
            1_000_000,
            &[0xab; 32],
            &public_key_for(&SEED),
        )
        .unwrap()
        .sign(&SEED)
    }

    #[test]
    fn round_trip() {
        let m = sample();
        let back = Manifest::parse(m.as_bytes()).unwrap();
        assert_eq!(back, m);
        assert_eq!(back.board(), "esp32s3-generic");
        assert_eq!(back.version().as_str(), "0.2.0");
        assert_eq!(back.image_size(), 1_000_000);
        assert_eq!(back.image_sha256(), &[0xab; 32]);
        assert_eq!(back.key_id(), key_id(&public_key_for(&SEED)));
        assert!(back.verify(&public_key_for(&SEED)));
    }

    #[test]
    fn signature_covers_every_body_byte() {
        let m = sample();
        let pk = public_key_for(&SEED);
        for i in 0..BODY_LEN {
            let mut raw = *m.as_bytes();
            raw[i] ^= 0x01;
            if let Ok(t) = Manifest::parse(&raw) {
                assert!(!t.verify(&pk), "flip at byte {i} still verifies");
            }
        }
        for i in BODY_LEN..LEN {
            let mut raw = *m.as_bytes();
            raw[i] ^= 0x80;
            assert!(!Manifest::parse(&raw).unwrap().verify(&pk), "sig byte {i}");
        }
    }

    #[test]
    fn layout_errors() {
        let m = sample();
        assert_eq!(
            Manifest::parse(&m.as_bytes()[..LEN - 1]),
            Err(ManifestError::Short)
        );
        let mut raw = *m.as_bytes();
        raw[0] = 0xE9;
        assert_eq!(Manifest::parse(&raw), Err(ManifestError::Magic));
        let mut raw = *m.as_bytes();
        raw[9] = 1;
        assert_eq!(Manifest::parse(&raw), Err(ManifestError::Reserved));
        let mut raw = *m.as_bytes();
        raw[OFF_VERSION + 20] = b'x';
        assert_eq!(Manifest::parse(&raw), Err(ManifestError::Padding));
        let mut raw = *m.as_bytes();
        raw[OFF_BOARD] = b'E';
        assert_eq!(Manifest::parse(&raw), Err(ManifestError::Board));
        let mut raw = *m.as_bytes();
        raw[OFF_BOARD..OFF_BOARD + 32].fill(0);
        assert_eq!(Manifest::parse(&raw), Err(ManifestError::Board));
        let mut raw = *m.as_bytes();
        raw[OFF_VERSION] = b'v';
        raw[OFF_VERSION + 1..OFF_VERSION + 6].copy_from_slice(b"0.2.0");
        assert_eq!(Manifest::parse(&raw), Err(ManifestError::Version));
    }

    #[test]
    fn bad_public_keys_never_verify() {
        let m = sample();
        assert!(!m.verify(&[0; 32]));
        assert!(!m.verify(&[0xff; 32]));
        assert!(!m.verify(&public_key_for(&[8; 32])));
    }

    #[test]
    fn known_answer() {
        // RFC 8032 test 1's key, so this layout can be checked against
        // other Ed25519 implementations (openssl pkeyutl -rawin).
        let seed: [u8; 32] = [
            0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec,
            0x2c, 0xc4, 0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03,
            0x1c, 0xae, 0x7f, 0x60,
        ];
        let pk = public_key_for(&seed);
        assert_eq!(
            pk[..4],
            [0xd7, 0x5a, 0x98, 0x01],
            "RFC 8032 test 1 public key"
        );
    }
}
