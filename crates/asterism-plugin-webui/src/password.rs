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
//! The hash is computed through a [`Kdf`]: [`SoftKdf`] (pure Rust) on the
//! host, and on a board the ESP32-S3's SHA accelerator through mbedTLS, in
//! short slices that let other tasks run. A login hashes once (or not at
//! all while the password is the default); a password change at most twice
//! (check the current one, hash the new one).
//!
//! The default password is recognised by a constant-time comparison with
//! [`DEFAULT_PASSWORD`], never by hashing: it is not a secret (it is in the
//! documentation, and the word is the product's name and NVS namespace, in
//! every image anyway). With no record stored, the default applies.

use alloc::string::String;
use core::fmt;

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

/// PBKDF2 iterations for new records.
pub const ITERATIONS: u32 = 20_000;
/// Fewest iterations a stored record may have.
pub const MIN_ITERATIONS: u32 = 1_000;
/// Most iterations a stored record may have (bounds the work one login
/// can cause).
pub const MAX_ITERATIONS: u32 = 100_000;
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

/// The default admin password, in force while no record is stored.
pub const DEFAULT_PASSWORD: &str = "asterism";

/// PBKDF2-HMAC-SHA256 with one 32-byte output block, as a platform
/// computes it.
pub trait Kdf {
    /// PBKDF2-HMAC-SHA256 of `password` and `salt`.
    fn pbkdf2(&self, password: &[u8], salt: &[u8], iterations: u32) -> [u8; HASH_LEN];
    /// Iterations for a new record (at most [`ITERATIONS`]; a board may use
    /// fewer if its hash is slower than the target, see `docs/security.md`).
    fn iterations(&self) -> u32 {
        ITERATIONS
    }
}

/// The pure-Rust PBKDF2 ([`pbkdf2_sha256`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct SoftKdf;

impl Kdf for SoftKdf {
    fn pbkdf2(&self, password: &[u8], salt: &[u8], iterations: u32) -> [u8; HASH_LEN] {
        pbkdf2_sha256(password, salt, iterations)
    }
}

/// The shared test vector: `provision.py` and every [`Kdf`] must give
/// this record for this password and salt (a board checks its accelerated
/// hash against it when the web UI starts).
pub const SHARED_VECTOR: (&str, [u8; SALT_LEN], &str) = (
    "example-admin-pass-42",
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    "pbkdf2-sha256$20000$000102030405060708090a0b0c0d0e0f$1e98c01d6ccba00f41a37f8d7bd969feb2c8961f0bf43be174b9f51d3462886a",
);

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
    /// and the platform's iteration count ([`Kdf::iterations`]): one hash.
    pub fn new(password: &str, salt: [u8; SALT_LEN], kdf: &dyn Kdf) -> Self {
        Self::with_iterations(password, salt, kdf.iterations(), kdf)
    }

    /// Hashes `password` with a chosen iteration count: one hash.
    pub fn with_iterations(
        password: &str,
        salt: [u8; SALT_LEN],
        iterations: u32,
        kdf: &dyn Kdf,
    ) -> Self {
        PasswordRecord {
            iterations,
            salt,
            hash: kdf.pbkdf2(password.as_bytes(), &salt, iterations),
        }
    }

    /// True if `password` matches, at this record's own iteration count
    /// (constant-time comparison of the derived keys): one hash.
    pub fn verify(&self, password: &str, kdf: &dyn Kdf) -> bool {
        let candidate = kdf.pbkdf2(password.as_bytes(), &self.salt, self.iterations);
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

/// True if `password` is the default password: a constant-time
/// comparison, no hashing.
pub fn is_default(password: &str) -> bool {
    ct_eq(password.as_bytes(), DEFAULT_PASSWORD.as_bytes())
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

/// Checks `plaintext` against [`check_policy`] (no hashing) and returns
/// the record to store under [`NVS_KEY`] (one hash). `salt` must be 16
/// fresh random bytes from the platform's RNG. This is the one place a
/// stored admin password is made.
pub fn set_admin_password(
    plaintext: &str,
    salt: [u8; SALT_LEN],
    kdf: &dyn Kdf,
) -> Result<PasswordRecord, NewPasswordProblem> {
    check_policy(plaintext)?;
    Ok(PasswordRecord::new(plaintext, salt, kdf))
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
    pbkdf2_sha256_sliced(password, salt, iterations, u32::MAX, &mut || {})
}

/// [`pbkdf2_sha256`], calling `pause` after every `slice` iterations (a
/// platform that must let other tasks run sleeps there).
pub fn pbkdf2_sha256_sliced(
    password: &[u8],
    salt: &[u8],
    iterations: u32,
    slice: u32,
    pause: &mut dyn FnMut(),
) -> [u8; HASH_LEN] {
    // HMAC accepts keys of any length.
    let Ok(keyed) = Hmac::<Sha256>::new_from_slice(password) else {
        return [0; HASH_LEN];
    };
    let mut mac = keyed.clone();
    mac.update(salt);
    mac.update(&1u32.to_be_bytes());
    let mut u: [u8; HASH_LEN] = mac.finalize().into_bytes().into();
    let mut t = u;
    for i in 1..iterations.max(1) {
        // The clone carries the keyed inner and outer states, so each
        // iteration costs two compressions.
        let mut mac = keyed.clone();
        mac.update(&u);
        u = mac.finalize().into_bytes().into();
        for (a, b) in t.iter_mut().zip(u.iter()) {
            *a ^= b;
        }
        if i % slice.max(1) == 0 {
            pause();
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
    fn the_default_password_is_recognised_without_hashing() {
        assert!(is_default("asterism"));
        assert!(!is_default("Asterism"));
        assert!(!is_default("asterism "));
        assert!(!is_default(""));
    }

    #[test]
    fn records_verify_and_round_trip() {
        let r = PasswordRecord::with_iterations("correct horse", [7; SALT_LEN], 1_000, &SoftKdf);
        assert!(r.verify("correct horse", &SoftKdf));
        assert!(!r.verify("correct horsE", &SoftKdf));
        assert!(!r.verify("", &SoftKdf));
        let enc = r.encode();
        assert!(enc.starts_with("pbkdf2-sha256$1000$07070707"));
        assert!(!enc.contains("correct"));
        let back = PasswordRecord::decode(&enc).unwrap();
        assert_eq!(back, r);
        assert!(back.verify("correct horse", &SoftKdf));
        // Different salt, different hash.
        let other =
            PasswordRecord::with_iterations("correct horse", [8; SALT_LEN], 1_000, &SoftKdf);
        assert_ne!(other.encode()[30..], enc[30..]);
    }

    #[test]
    fn decode_refuses_malformed_records() {
        let good = PasswordRecord::with_iterations("x", [1; SALT_LEN], 1_000, &SoftKdf).encode();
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
            set_admin_password("asterism", [0; SALT_LEN], &SoftKdf),
            Err(NewPasswordProblem::IsDefault)
        );
        assert_eq!(check_new("example-pass-1", "example-pass-1"), Ok(()));
        // Eight characters, counted as characters, not bytes.
        assert_eq!(check_new("ääääääää", "ääääääää"), Ok(()));
    }

    #[test]
    fn shared_test_vector_with_provision() {
        let (pw, salt, record) = SHARED_VECTOR;
        let r = set_admin_password(pw, salt, &SoftKdf).unwrap();
        assert_eq!(r.encode(), record);
        assert!(PasswordRecord::decode(record).unwrap().verify(pw, &SoftKdf));
    }

    /// Counts hashes.
    pub(crate) struct Counting(pub core::cell::Cell<u32>);

    impl Kdf for Counting {
        fn pbkdf2(&self, password: &[u8], salt: &[u8], iterations: u32) -> [u8; HASH_LEN] {
            self.0.set(self.0.get() + 1);
            SoftKdf.pbkdf2(password, salt, iterations.min(1_000))
        }
    }

    #[test]
    fn policy_and_default_checks_do_no_hashing() {
        // They take no Kdf at all; set_admin_password hashes exactly once.
        assert!(is_default("asterism"));
        assert_eq!(check_policy("example-pass-1"), Ok(()));
        assert_eq!(check_new("example-pass-1", "example-pass-1"), Ok(()));
        let k = Counting(core::cell::Cell::new(0));
        set_admin_password("example-pass-1", [3; SALT_LEN], &k).unwrap();
        assert_eq!(k.0.get(), 1);
        assert!(set_admin_password("asterism", [3; SALT_LEN], &k).is_err());
        assert_eq!(k.0.get(), 1, "a refused password is never hashed");
    }

    #[test]
    fn slicing_does_not_change_the_result() {
        let mut pauses = 0;
        let a = pbkdf2_sha256_sliced(b"password", b"salt", 4096, 256, &mut || pauses += 1);
        assert_eq!(a, pbkdf2_sha256(b"password", b"salt", 4096));
        assert_eq!(pauses, 15);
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
        let r = PasswordRecord::with_iterations("secret-value", [0xab; SALT_LEN], 1_000, &SoftKdf);
        let d = alloc::format!("{r:?}");
        assert!(!d.contains("ab"), "{d}");
    }
}
