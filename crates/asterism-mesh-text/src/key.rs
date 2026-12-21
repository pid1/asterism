//! How mesh apps write a channel key: hex or base64.

/// Reads hex (with or without `0x`) or standard base64 of 1, 16 or 32 bytes
/// into `out`, the rest of which is left alone. Returns the length.
pub fn parse_key(s: &str, out: &mut [u8; 32]) -> Option<usize> {
    let hex = s.strip_prefix("0x").unwrap_or(s).as_bytes();
    let is_hex = hex.iter().all(u8::is_ascii_hexdigit);
    if is_hex && (matches!(hex.len(), 32 | 64) || hex.len() == 2 && s.starts_with("0x")) {
        let digit = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
        for (o, p) in out.iter_mut().zip(hex.chunks_exact(2)) {
            *o = digit(p[0]) << 4 | digit(p[1]);
        }
        return Some(hex.len() / 2);
    }
    let body = s.trim_end_matches('=');
    let n = body.len() * 6 / 8;
    if !matches!(n, 1 | 16 | 32) || s.len() - body.len() > 2 {
        return None;
    }
    let (mut acc, mut bits, mut i) = (0u32, 0, 0);
    for c in body.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = acc << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            *out.get_mut(i)? = (acc >> bits) as u8;
            i += 1;
        }
    }
    (i == n && acc & ((1 << bits) - 1) == 0).then_some(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms() {
        let k = |s| {
            let mut b = [0u8; 32];
            parse_key(s, &mut b).map(|n| (n, b[0], b[n - 1]))
        };
        assert_eq!(k("AQ=="), Some((1, 1, 1)));
        assert_eq!(k("0x01"), Some((1, 1, 1)));
        assert_eq!(k("izOH6cXN6mrJ5e26oRXNcg=="), Some((16, 0x8b, 0x72)));
        assert_eq!(
            k("0x8b3387e9c5cdea6ac9e5edbaa115cd72"),
            Some((16, 0x8b, 0x72))
        );
        // Two characters are base64 of one byte, not hex.
        assert_eq!(k("01"), None);
        for bad in ["", "=", "AQ===", "AR==", "8b33", "not a key", "AAAA"] {
            assert_eq!(k(bad), None, "{bad}");
        }
    }
}
