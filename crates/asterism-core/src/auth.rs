//! IAX2 MD5 challenge/response (RFC 5456 sections 6.2.6, 6.2.7, 8.6.13-8.6.15).
//!
//! The authenticator sends AUTHREQ with AUTHMETHODS including MD5 and a
//! CHALLENGE string. The peer replies AUTHREP with MD5 RESULT: the MD5
//! digest ([RFC 1321]) of the challenge string followed by the shared secret,
//! as text. The RFC says the result is "UTF-8-encoded" but not which text
//! form; this crate sends 32 lowercase hex digits and accepts either case.
//!
//! The challenge itself must come from a random source the caller owns (this
//! crate has no RNG); any printable string is valid.
//!
//! [RFC 1321]: https://www.rfc-editor.org/rfc/rfc1321

use md5::{Digest, Md5};
use subtle::ConstantTimeEq;

/// Length of an MD5 RESULT in hex characters.
pub const MD5_RESULT_LEN: usize = 32;

/// An MD5 RESULT value: 32 lowercase ASCII hex digits.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Md5Response([u8; MD5_RESULT_LEN]);

impl Md5Response {
    /// The hex digits as bytes.
    pub fn as_bytes(&self) -> &[u8; MD5_RESULT_LEN] {
        &self.0
    }

    /// The hex digits as a string (always ASCII).
    pub fn as_str(&self) -> &str {
        // Only ever filled from HEX_LOWER, so this cannot fail.
        core::str::from_utf8(&self.0).unwrap_or("")
    }
}

impl core::fmt::Debug for Md5Response {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_tuple("Md5Response").field(&self.as_str()).finish()
    }
}

/// Computes MD5 RESULT = hex(MD5(challenge || secret)) (section 8.6.15).
pub fn md5_response(challenge: &[u8], secret: &[u8]) -> Md5Response {
    let mut h = Md5::new();
    h.update(challenge);
    h.update(secret);
    let digest = h.finalize();
    let mut out = [0u8; MD5_RESULT_LEN];
    crate::hex_encode_into(&digest, &mut out);
    Md5Response(out)
}

/// Checks a peer's MD5 RESULT against the expected value in constant time
/// (with respect to the secret). Hex case is ignored; any other length or
/// character fails.
pub fn verify_md5(challenge: &[u8], secret: &[u8], response: &[u8]) -> bool {
    let Ok(resp) = <&[u8; MD5_RESULT_LEN]>::try_from(response) else {
        return false;
    };
    let mut lowered = [0u8; MD5_RESULT_LEN];
    for (o, c) in lowered.iter_mut().zip(resp) {
        *o = c.to_ascii_lowercase();
    }
    let expected = md5_response(challenge, secret);
    expected.0.ct_eq(&lowered).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc1321_vectors() {
        // RFC 1321 appendix A.5 test suite, split across challenge and secret.
        assert_eq!(
            md5_response(b"", b"").as_str(),
            "d41d8cd98f00b204e9800998ecf8427e"
        );
        assert_eq!(
            md5_response(b"a", b"bc").as_str(),
            "900150983cd24fb0d6963f7d28e17f72"
        );
        assert_eq!(
            md5_response(b"message ", b"digest").as_str(),
            "f96b697d7cb7938d525a2f31aaf161d0"
        );
        assert_eq!(
            md5_response(b"abcdefghijklm", b"nopqrstuvwxyz").as_str(),
            "c3fcd3d76192e4007dfb496cca67e13b"
        );
    }

    #[test]
    fn verify() {
        let r = md5_response(b"214748364", b"s3cret");
        assert!(verify_md5(b"214748364", b"s3cret", r.as_bytes()));
        let upper = r.as_str().to_ascii_uppercase();
        assert!(verify_md5(b"214748364", b"s3cret", upper.as_bytes()));
        assert!(!verify_md5(b"214748364", b"s3creT", r.as_bytes()));
        assert!(!verify_md5(b"214748365", b"s3cret", r.as_bytes()));
        assert!(!verify_md5(b"214748364", b"s3cret", &r.as_bytes()[..31]));
        assert!(!verify_md5(b"214748364", b"s3cret", b""));
        let mut long = [b'0'; 33];
        long[..32].copy_from_slice(r.as_bytes());
        assert!(!verify_md5(b"214748364", b"s3cret", &long));
    }
}
