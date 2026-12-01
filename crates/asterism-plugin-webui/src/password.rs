//! The admin password: PBKDF2-HMAC-SHA256 with a random 16-byte salt.
//!
//! Why PBKDF2-HMAC-SHA256: it needs no working memory beyond two SHA-256
//! states (Argon2 or scrypt would want tens of KiB of RAM per check, which an
//! ESP32-S3 has in PSRAM but not to spare in internal RAM), it is built from
//! the SHA-256 and HMAC the core already links, and its cost is one number
//! that is stored with each record ([`ITERATIONS`] today), so it can be
//! raised later without invalidating stored passwords. Each iteration is two
//! SHA-256 compressions. The work factor is far below what a server would use:
//! the board's own defences against guessing are the per-source login limit
//! and LAN-only access; the hash keeps the password itself out of flash.
//!
//! The default password is recognised by [`default_record`], a record whose
//! salt and hash are constants: the image holds the hash, not the password
//! as a credential. (The word itself is also the product's name and NVS
//! namespace, so it is in every image anyway.)

use alloc::string::String;
use core::fmt;

use hmac::{Hmac, Mac};
use sha2::Sha256;

/// PBKDF2 iterations for new records.
pub const ITERATIONS: u32 = 20_000;
/// Fewest iterations a stored record may have.
pub const MIN_ITERATIONS: u32 = 1_000;
/// Most iterations a stored record may have (bounds the work one login
/// can cause).
pub const MAX_ITERATIONS: u32 = 1_000_000;
/// Salt length in bytes.
pub const SALT_LEN: usize = 16;
/// Derived key length in bytes.
pub const HASH_LEN: usize = 32;
/// Shortest new admin password, in characters.
pub const MIN_LEN: usize = 8;
/// Longest new admin password, in characters.
pub const MAX_LEN: usize = 128;
/// NVS key (namespace `asterism`) of the admin password record. The only
/// stored form of the admin password is the record [`PasswordRecord::encode`]
/// writes; `provision` (`web_admin_password`) and the web UI both store it
/// here.
pub const NVS_KEY: &str = "webui_admin";
/// Prefix of an encoded record.
const SCHEME: &str = "pbkdf2-sha256";

/// Salt of the default password's record.
const DEFAULT_SALT: [u8; SALT_LEN] = *b"asterism-default";
/// PBKDF2-HMAC-SHA256 of the default password with [`DEFAULT_SALT`] and
/// [`ITERATIONS`] (checked by a test).
const DEFAULT_HASH: [u8; HASH_LEN] = [
    0xcb, 0x01, 0x69, 0x23, 0x0a, 0x3f, 0x0d, 0xc4, 0xf1, 0x56, 0xb6, 0xe3, 0x68, 0x47, 0x6c, 0x48,
    0x12, 0x31, 0xef, 0x1a, 0x94, 0x46, 0x7f, 0x66, 0xec, 0xdf, 0xf9, 0xc2, 0xf1, 0x93, 0x5a, 0xa8,
];

/// A stored admin password: scheme, iterations, salt and derived key.
#[derive(Clone, PartialEq, Eq)]
pub struct PasswordRecord {
    iterations: u32,
    salt: [u8; SALT_LEN],
    hash: [u8; HASH_LEN],
}

impl fmt::Debug for PasswordRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PasswordRecord")
            .field("iterations", &self.iterations)
            .finish_non_exhaustive()
    }
}

impl PasswordRecord {
    /// Hashes `password` with `salt` (random bytes from the platform's RNG)
    /// and [`ITERATIONS`].
    pub fn new(password: &str, salt: [u8; SALT_LEN]) -> Self {
        Self::with_iterations(password, salt, ITERATIONS)
    }

    /// Hashes `password` with a chosen iteration count.
    pub fn with_iterations(password: &str, salt: [u8; SALT_LEN], iterations: u32) -> Self {
        PasswordRecord {
            iterations,
            salt,
            hash: pbkdf2_sha256(password.as_bytes(), &salt, iterations),
        }
    }

    /// True if `password` matches (constant-time comparison of the derived
    /// keys).
    pub fn verify(&self, password: &str) -> bool {
        let candidate = pbkdf2_sha256(password.as_bytes(), &self.salt, self.iterations);
        ct_eq(&candidate, &self.hash)
    }

    /// Iterations of this record.
    pub fn iterations(&self) -> u32 {
        self.iterations
    }

    /// `pbkdf2-sha256$<iterations>$<salt hex>$<hash hex>`, as stored in NVS.
    pub fn encode(&self) -> String {
        let mut s = String::with_capacity(SCHEME.len() + 8 + 2 * (SALT_LEN + HASH_LEN) + 3);
        s.push_str(SCHEME);
        s.push('$');
        push_u32(&mut s, self.iterations);
        s.push('$');
        push_hex(&mut s, &self.salt);
        s.push('$');
        push_hex(&mut s, &self.hash);
        s
    }

    /// Parses [`PasswordRecord::encode`]'s format. `None` for anything else,
    /// including an iteration count outside [`MIN_ITERATIONS`] to
    /// [`MAX_ITERATIONS`].
    pub fn decode(s: &str) -> Option<Self> {
        let mut parts = s.split('$');
        if parts.next()? != SCHEME {
            return None;
        }
        let it = parts.next()?;
        if it.is_empty() || it.len() > 7 || !it.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let iterations: u32 = it.parse().ok()?;
        if !(MIN_ITERATIONS..=MAX_ITERATIONS).contains(&iterations) {
            return None;
        }
        let salt = parse_hex::<SALT_LEN>(parts.next()?)?;
        let hash = parse_hex::<HASH_LEN>(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        Some(PasswordRecord {
            iterations,
            salt,
            hash,
        })
    }
}

/// The default admin password's record, used while no password is stored.
pub fn default_record() -> PasswordRecord {
    PasswordRecord {
        iterations: ITERATIONS,
        salt: DEFAULT_SALT,
        hash: DEFAULT_HASH,
    }
}

/// True if `password` is the default password.
pub fn is_default(password: &str) -> bool {
    default_record().verify(password)
}

/// Why a new admin password is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewPasswordProblem {
    /// Shorter than [`MIN_LEN`] characters.
    TooShort,
    /// Longer than [`MAX_LEN`] bytes.
    TooLong,
    /// The two entries differ.
    Mismatch,
    /// It is the default password.
    IsDefault,
    /// It contains a line break or NUL.
    NotOneLine,
}

impl NewPasswordProblem {
    /// A message for the page (never contains the password).
    pub fn message(self) -> &'static str {
        match self {
            NewPasswordProblem::TooShort => "The new password must be at least 8 characters.",
            NewPasswordProblem::TooLong => "The new password must be at most 128 characters.",
            NewPasswordProblem::Mismatch => "The two new passwords are not the same.",
            NewPasswordProblem::IsDefault => "The new password must not be the default password.",
            NewPasswordProblem::NotOneLine => "The new password must be a single line.",
        }
    }
}

/// The policy for a new admin password, wherever it is set (web UI,
/// `provision`, Bluetooth onboarding): 8 to 128 characters, one line, and
/// not the default password.
pub fn check_policy(new: &str) -> Result<(), NewPasswordProblem> {
    let chars = new.chars().count();
    if chars < MIN_LEN {
        return Err(NewPasswordProblem::TooShort);
    }
    if chars > MAX_LEN {
        return Err(NewPasswordProblem::TooLong);
    }
    if new.contains(['\n', '\r', '\0']) {
        return Err(NewPasswordProblem::NotOneLine);
    }
    if is_default(new) {
        return Err(NewPasswordProblem::IsDefault);
    }
    Ok(())
}

/// Checks `plaintext` against [`check_policy`] and returns the record to
/// store under [`NVS_KEY`]. `salt` must be 16 fresh random bytes from the
/// platform's RNG. This is the one place a stored admin password is made.
pub fn set_admin_password(
    plaintext: &str,
    salt: [u8; SALT_LEN],
) -> Result<PasswordRecord, NewPasswordProblem> {
    check_policy(plaintext)?;
    Ok(PasswordRecord::new(plaintext, salt))
}

/// Checks a new password and its confirmation (the web UI's form).
pub fn check_new(new: &str, confirm: &str) -> Result<(), NewPasswordProblem> {
    check_policy(new)?;
    if !ct_eq(new.as_bytes(), confirm.as_bytes()) {
        return Err(NewPasswordProblem::Mismatch);
    }
    Ok(())
}

/// PBKDF2 (RFC 8018) with HMAC-SHA256, one output block.
pub fn pbkdf2_sha256(password: &[u8], salt: &[u8], iterations: u32) -> [u8; HASH_LEN] {
    // HMAC accepts keys of any length.
    let Ok(keyed) = Hmac::<Sha256>::new_from_slice(password) else {
        return [0; HASH_LEN];
    };
    let mut mac = keyed.clone();
    mac.update(salt);
    mac.update(&1u32.to_be_bytes());
    let mut u: [u8; HASH_LEN] = mac.finalize().into_bytes().into();
    let mut t = u;
    for _ in 1..iterations.max(1) {
        // The clone carries the keyed inner and outer states, so each
        // iteration costs two compressions.
        let mut mac = keyed.clone();
        mac.update(&u);
        u = mac.finalize().into_bytes().into();
        for (a, b) in t.iter_mut().zip(u.iter()) {
            *a ^= b;
        }
    }
    t
}

/// Compares two byte strings in time that depends only on their lengths.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    core::hint::black_box(diff) == 0
}

/// Appends lowercase hex.
pub fn push_hex(out: &mut String, bytes: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0xf)]));
    }
}

/// Parses exactly `N` bytes of hex (either case).
pub fn parse_hex<const N: usize>(s: &str) -> Option<[u8; N]> {
    let b = s.as_bytes();
    if b.len() != 2 * N {
        return None;
    }
    let mut out = [0u8; N];
    for (i, o) in out.iter_mut().enumerate() {
        let hi = hex_val(b[2 * i])?;
        let lo = hex_val(b[2 * i + 1])?;
        *o = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn push_u32(out: &mut String, mut v: u32) {
    let mut buf = [0u8; 10];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    for &c in &buf[i..] {
        out.push(char::from(c));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        let mut s = String::new();
        push_hex(&mut s, bytes);
        s
    }

    /// Published PBKDF2-HMAC-SHA256 vectors (password "password", salt
    /// "salt").
    #[test]
    fn pbkdf2_known_answers() {
        assert_eq!(
            hex(&pbkdf2_sha256(b"password", b"salt", 1)),
            "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
        );
        assert_eq!(
            hex(&pbkdf2_sha256(b"password", b"salt", 2)),
            "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43"
        );
        assert_eq!(
            hex(&pbkdf2_sha256(b"password", b"salt", 4096)),
            "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a"
        );
    }

    #[test]
    fn default_record_matches_the_default_password() {
        let fresh = PasswordRecord::new("asterism", DEFAULT_SALT);
        assert_eq!(hex(&fresh.hash), hex(&DEFAULT_HASH), "update DEFAULT_HASH");
        assert!(is_default("asterism"));
        assert!(!is_default("Asterism"));
        assert!(!is_default("asterism "));
        assert!(!is_default(""));
    }

    #[test]
    fn records_verify_and_round_trip() {
        let r = PasswordRecord::with_iterations("correct horse", [7; SALT_LEN], 1_000);
        assert!(r.verify("correct horse"));
        assert!(!r.verify("correct horsE"));
        assert!(!r.verify(""));
        let enc = r.encode();
        assert!(enc.starts_with("pbkdf2-sha256$1000$07070707"));
        assert!(!enc.contains("correct"));
        let back = PasswordRecord::decode(&enc).unwrap();
        assert_eq!(back, r);
        assert!(back.verify("correct horse"));
        // Different salt, different hash.
        let other = PasswordRecord::with_iterations("correct horse", [8; SALT_LEN], 1_000);
        assert_ne!(other.encode()[30..], enc[30..]);
    }

    #[test]
    fn decode_refuses_malformed_records() {
        let good = PasswordRecord::with_iterations("x", [1; SALT_LEN], 1_000).encode();
        assert!(PasswordRecord::decode(&good).is_some());
        for bad in [
            "",
            "plain",
            &good.replace("pbkdf2-sha256", "md5"),
            &good.replace("$1000$", "$999$"),
            &good.replace("$1000$", "$2000000$"),
            &good.replace("$1000$", "$$"),
            &good[..good.len() - 2],
            &(good.clone() + "$extra"),
            &good.replace("$0101", "$zz01"),
        ] {
            assert!(PasswordRecord::decode(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn new_password_rules() {
        assert_eq!(
            check_new("short", "short"),
            Err(NewPasswordProblem::TooShort)
        );
        assert_eq!(
            check_new("long enough", "long enougH"),
            Err(NewPasswordProblem::Mismatch)
        );
        assert_eq!(
            check_new("asterism", "asterism"),
            Err(NewPasswordProblem::IsDefault)
        );
        let long = "x".repeat(129);
        assert_eq!(check_new(&long, &long), Err(NewPasswordProblem::TooLong));
        let max = "\u{e4}".repeat(128);
        assert_eq!(check_policy(&max), Ok(()));
        assert_eq!(
            check_policy("line one\nline two"),
            Err(NewPasswordProblem::NotOneLine)
        );
        assert_eq!(
            set_admin_password("asterism", [0; SALT_LEN]),
            Err(NewPasswordProblem::IsDefault)
        );
        assert_eq!(check_new("example-pass-1", "example-pass-1"), Ok(()));
        // Eight characters, counted as characters, not bytes.
        assert_eq!(check_new("ääääääää", "ääääääää"), Ok(()));
    }

    /// The shared test vector: `provision.py` computes the same record
    /// (conformance/tests/selftest/test_provision_admin.py), so the two
    /// stay in step.
    pub(crate) const SHARED_VECTOR: (&str, [u8; SALT_LEN], &str) = (
        "example-admin-pass-42",
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
        "pbkdf2-sha256$20000$000102030405060708090a0b0c0d0e0f$1e98c01d6ccba00f41a37f8d7bd969feb2c8961f0bf43be174b9f51d3462886a",
    );

    #[test]
    fn shared_test_vector_with_provision() {
        let (pw, salt, record) = SHARED_VECTOR;
        let r = set_admin_password(pw, salt).unwrap();
        assert_eq!(r.encode(), record);
        assert!(PasswordRecord::decode(record).unwrap().verify(pw));
    }

    #[test]
    fn constant_time_compare() {
        assert!(ct_eq(b"", b""));
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
    }

    #[test]
    fn hex_round_trip() {
        assert_eq!(parse_hex::<2>("0aFf"), Some([0x0a, 0xff]));
        assert_eq!(parse_hex::<2>("0aF"), None);
        assert_eq!(parse_hex::<1>("g0"), None);
        assert_eq!(hex(&[0, 1, 0xfe]), "0001fe");
    }

    #[test]
    fn debug_hides_salt_and_hash() {
        let r = PasswordRecord::with_iterations("secret-value", [0xab; SALT_LEN], 1_000);
        let d = alloc::format!("{r:?}");
        assert!(!d.contains("ab"), "{d}");
    }
}
