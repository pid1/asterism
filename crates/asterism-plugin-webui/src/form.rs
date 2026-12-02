//! `application/x-www-form-urlencoded` bodies, query strings and cookies.

use alloc::string::String;
use alloc::vec::Vec;

/// Most fields read from one form.
pub const MAX_FIELDS: usize = 64;

/// A decoded form: `(name, value)` pairs in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Form(pub Vec<(String, String)>);

impl Form {
    /// Parses a urlencoded body. Pairs that are not valid UTF-8 after
    /// decoding are dropped; at most [`MAX_FIELDS`] are kept.
    pub fn parse(body: &[u8]) -> Form {
        let mut out = Vec::new();
        for pair in body.split(|&b| b == b'&') {
            if pair.is_empty() {
                continue;
            }
            if out.len() >= MAX_FIELDS {
                break;
            }
            let (k, v) = match pair.iter().position(|&b| b == b'=') {
                Some(i) => (&pair[..i], &pair[i + 1..]),
                None => (pair, &b""[..]),
            };
            if let (Some(k), Some(v)) = (decode(k), decode(v)) {
                out.push((k, v));
            }
        }
        Form(out)
    }

    /// The first value of `name`.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// True if `name` is present (a ticked checkbox).
    pub fn has(&self, name: &str) -> bool {
        self.0.iter().any(|(k, _)| k == name)
    }
}

/// Percent-decoding with `+` as space.
fn decode(s: &[u8]) -> Option<String> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < s.len() => {
                out.push(hex2(s[i + 1], s[i + 2])?);
                i += 2;
            }
            b'%' => return None,
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8(out).ok()
}

fn hex2(a: u8, b: u8) -> Option<u8> {
    let v = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    Some((v(a)? << 4) | v(b)?)
}

/// The value of cookie `name` in a `Cookie` header.
pub fn cookie<'a>(header: Option<&'a str>, name: &str) -> Option<&'a str> {
    header?.split(';').find_map(|part| {
        let (k, v) = part.trim().split_once('=')?;
        (k.trim() == name).then(|| v.trim())
    })
}

/// Splits a request target into path and query.
pub fn split_target(target: &str) -> (&str, &str) {
    match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_forms() {
        let f = Form::parse(b"a=1&b=hello+world&c=%41%2b%25&d&e=&=x");
        assert_eq!(f.get("a"), Some("1"));
        assert_eq!(f.get("b"), Some("hello world"));
        assert_eq!(f.get("c"), Some("A+%"));
        assert!(f.has("d"));
        assert_eq!(f.get("e"), Some(""));
        assert_eq!(f.get(""), Some("x"));
        assert_eq!(f.get("zz"), None);
    }

    #[test]
    fn bad_escapes_and_bad_utf8_are_dropped() {
        let f = Form::parse(b"a=%4&b=%zz&c=%ff&d=%C3%A4&e=%");
        assert_eq!(f.get("a"), None);
        assert_eq!(f.get("b"), None);
        assert_eq!(f.get("c"), None);
        assert_eq!(f.get("d"), Some("ä"));
        assert_eq!(f.get("e"), None);
    }

    #[test]
    fn field_count_is_bounded() {
        let body = "x=1&".repeat(500);
        assert_eq!(Form::parse(body.as_bytes()).0.len(), MAX_FIELDS);
    }

    #[test]
    fn cookies() {
        let h = Some("a=1; s=abc ; other=x=y");
        assert_eq!(cookie(h, "s"), Some("abc"));
        assert_eq!(cookie(h, "a"), Some("1"));
        assert_eq!(cookie(h, "other"), Some("x=y"));
        assert_eq!(cookie(h, "missing"), None);
        assert_eq!(cookie(None, "s"), None);
    }

    #[test]
    fn targets() {
        assert_eq!(split_target("/a?b=c"), ("/a", "b=c"));
        assert_eq!(split_target("/a"), ("/a", ""));
    }
}
