//! A small, strict-enough JSON reader for registration replies.
//!
//! Only what [`crate::parse_response`] needs: a value tree with a nesting
//! limit and an input size limit. Numbers are kept as their source text.

use alloc::string::String;
use alloc::vec::Vec;

/// Deepest nesting accepted.
pub const MAX_DEPTH: usize = 16;
/// Largest input accepted, in bytes.
pub const MAX_INPUT: usize = 16 * 1024;

/// A parsed JSON value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// `null`
    Null,
    /// `true` / `false`
    Bool(bool),
    /// A number, as written.
    Num(String),
    /// A string, unescaped.
    Str(String),
    /// An array.
    Arr(Vec<Value>),
    /// An object, members in document order.
    Obj(Vec<(String, Value)>),
}

impl Value {
    /// The value as an unsigned integer: a non-negative integral number, or a
    /// string holding one (surrounding whitespace allowed).
    pub fn as_u64(&self) -> Option<u64> {
        let text = match self {
            Value::Num(n) => n.as_str(),
            Value::Str(s) => s.trim(),
            _ => return None,
        };
        // "60.0" is accepted as 60; anything with a fraction or exponent is not.
        let text = text.strip_suffix(".0").unwrap_or(text);
        if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        text.parse().ok()
    }

    /// Depth-first search for the first member named `key` (ASCII
    /// case-insensitive) anywhere in the tree.
    pub fn find(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Obj(members) => {
                for (k, v) in members {
                    if k.eq_ignore_ascii_case(key) {
                        return Some(v);
                    }
                }
                members.iter().find_map(|(_, v)| v.find(key))
            }
            Value::Arr(items) => items.iter().find_map(|v| v.find(key)),
            _ => None,
        }
    }
}

/// Why the input is not JSON we accept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invalid;

/// Parses one JSON document (surrounding whitespace allowed).
pub fn parse(input: &[u8]) -> Result<Value, Invalid> {
    if input.len() > MAX_INPUT {
        return Err(Invalid);
    }
    let mut p = Parser { s: input, i: 0 };
    p.ws();
    let v = p.value(0)?;
    p.ws();
    if p.i != p.s.len() {
        return Err(Invalid);
    }
    Ok(v)
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let c = self.peek()?;
        self.i += 1;
        Some(c)
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn expect(&mut self, lit: &[u8]) -> Result<(), Invalid> {
        if self.s.get(self.i..self.i + lit.len()) == Some(lit) {
            self.i += lit.len();
            Ok(())
        } else {
            Err(Invalid)
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, Invalid> {
        if depth > MAX_DEPTH {
            return Err(Invalid);
        }
        match self.peek().ok_or(Invalid)? {
            b'{' => self.object(depth),
            b'[' => self.array(depth),
            b'"' => self.string().map(Value::Str),
            b't' => self.expect(b"true").map(|_| Value::Bool(true)),
            b'f' => self.expect(b"false").map(|_| Value::Bool(false)),
            b'n' => self.expect(b"null").map(|_| Value::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err(Invalid),
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value, Invalid> {
        self.i += 1; // '{'
        let mut members = Vec::new();
        self.ws();
        if self.peek() == Some(b'}') {
            self.i += 1;
            return Ok(Value::Obj(members));
        }
        loop {
            self.ws();
            if self.peek() != Some(b'"') {
                return Err(Invalid);
            }
            let k = self.string()?;
            self.ws();
            self.expect(b":")?;
            self.ws();
            let v = self.value(depth + 1)?;
            members.push((k, v));
            self.ws();
            match self.bump() {
                Some(b',') => continue,
                Some(b'}') => return Ok(Value::Obj(members)),
                _ => return Err(Invalid),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Value, Invalid> {
        self.i += 1; // '['
        let mut items = Vec::new();
        self.ws();
        if self.peek() == Some(b']') {
            self.i += 1;
            return Ok(Value::Arr(items));
        }
        loop {
            self.ws();
            items.push(self.value(depth + 1)?);
            self.ws();
            match self.bump() {
                Some(b',') => continue,
                Some(b']') => return Ok(Value::Arr(items)),
                _ => return Err(Invalid),
            }
        }
    }

    fn number(&mut self) -> Result<Value, Invalid> {
        let start = self.i;
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        let digits = |p: &mut Self| {
            let s = p.i;
            while matches!(p.peek(), Some(b'0'..=b'9')) {
                p.i += 1;
            }
            p.i > s
        };
        if !digits(self) {
            return Err(Invalid);
        }
        if self.peek() == Some(b'.') {
            self.i += 1;
            if !digits(self) {
                return Err(Invalid);
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if !digits(self) {
                return Err(Invalid);
            }
        }
        let text = core::str::from_utf8(&self.s[start..self.i]).map_err(|_| Invalid)?;
        Ok(Value::Num(text.into()))
    }

    fn hex4(&mut self) -> Result<u32, Invalid> {
        let mut v = 0u32;
        for _ in 0..4 {
            let d = char::from(self.bump().ok_or(Invalid)?)
                .to_digit(16)
                .ok_or(Invalid)?;
            v = (v << 4) | d;
        }
        Ok(v)
    }

    fn string(&mut self) -> Result<String, Invalid> {
        self.i += 1; // '"'
        let mut out: Vec<u8> = Vec::new();
        loop {
            match self.bump().ok_or(Invalid)? {
                b'"' => break,
                b'\\' => {
                    let c = match self.bump().ok_or(Invalid)? {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let hi = self.hex4()?;
                            let cp = if (0xd800..0xdc00).contains(&hi)
                                && self.s.get(self.i..self.i + 2) == Some(b"\\u")
                            {
                                self.i += 2;
                                let lo = self.hex4()?;
                                if (0xdc00..0xe000).contains(&lo) {
                                    0x10000 + ((hi - 0xd800) << 10) + (lo - 0xdc00)
                                } else {
                                    0xfffd
                                }
                            } else {
                                hi
                            };
                            char::from_u32(cp).unwrap_or('\u{fffd}')
                        }
                        _ => return Err(Invalid),
                    };
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
                c if c < 0x20 => return Err(Invalid),
                c => out.push(c),
            }
        }
        String::from_utf8(out).map_err(|_| Invalid)
    }
}

/// Appends `s` to `out` as a JSON string literal (with quotes).
pub fn write_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                const HEX: &[u8; 16] = b"0123456789abcdef";
                let v = c as u32;
                out.push_str("\\u00");
                out.push(char::from(HEX[(v >> 4) as usize]));
                out.push(char::from(HEX[(v & 0xf) as usize]));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// The shape of a value: member names and value types, never values.
/// For example `{ipaddr:str,port:num,data:{ok:bool},list:[str]}`.
pub fn shape(v: &Value, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(_) => out.push_str("bool"),
        Value::Num(_) => out.push_str("num"),
        Value::Str(_) => out.push_str("str"),
        Value::Arr(items) => {
            out.push('[');
            // The first element's shape stands for the rest.
            if let Some(first) = items.first() {
                shape(first, out);
                if items.len() > 1 {
                    out.push_str(",..");
                }
            }
            out.push(']');
        }
        Value::Obj(members) => {
            out.push('{');
            for (n, (k, v)) in members.iter().enumerate() {
                if n > 0 {
                    out.push(',');
                }
                // Member names could in theory be data (a node number keyed
                // object); digits are shown as '#'.
                for c in k.chars().take(32) {
                    out.push(if c.is_ascii_digit() { '#' } else { c });
                }
                out.push(':');
                shape(v, out);
            }
            out.push('}');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;

    #[test]
    fn parses_values() {
        // JSON escapes (é and a surrogate pair), built with concat! so
        // the source stays ASCII.
        let text = concat!(
            r#" {"a": [1, -2.5e3, true, false, null], "b": "x\"y"#,
            "\\u00e9\\ud83d\\ude00",
            r#"", "c": {}} "#
        );
        let v = parse(text.as_bytes()).unwrap();
        assert_eq!(
            v,
            Value::Obj(vec![
                (
                    "a".into(),
                    Value::Arr(vec![
                        Value::Num("1".into()),
                        Value::Num("-2.5e3".into()),
                        Value::Bool(true),
                        Value::Bool(false),
                        Value::Null
                    ])
                ),
                ("b".into(), Value::Str("x\"y\u{e9}\u{1f600}".into())),
                ("c".into(), Value::Obj(vec![])),
            ])
        );
    }

    #[test]
    fn rejects_bad_input() {
        for bad in [
            &b""[..],
            b"{",
            b"{\"a\":}",
            b"[1,]",
            b"{\"a\" 1}",
            b"tru",
            b"\"unterminated",
            b"\"ctl\x01\"",
            b"1 2",
            b"<html>",
            b"-",
            b"1.",
        ] {
            assert_eq!(parse(bad), Err(Invalid), "{:?}", core::str::from_utf8(bad));
        }
        let deep = "[".repeat(MAX_DEPTH + 2) + &"]".repeat(MAX_DEPTH + 2);
        assert_eq!(parse(deep.as_bytes()), Err(Invalid));
        let big = alloc::vec![b' '; MAX_INPUT + 1];
        assert_eq!(parse(&big), Err(Invalid));
    }

    #[test]
    fn numbers_and_find() {
        let v = parse(br#"{"x":{"Port":"4570"},"refresh":60.0,"neg":-1,"f":1.5}"#).unwrap();
        assert_eq!(v.find("port").and_then(Value::as_u64), Some(4570));
        assert_eq!(v.find("refresh").and_then(Value::as_u64), Some(60));
        assert_eq!(v.find("neg").and_then(Value::as_u64), None);
        assert_eq!(v.find("f").and_then(Value::as_u64), None);
        assert!(v.find("missing").is_none());
    }

    #[test]
    fn escapes_round_trip() {
        let mut s = String::new();
        write_string(&mut s, "a\"b\\c\n\u{1}é");
        assert_eq!(s, "\"a\\\"b\\\\c\\n\\u0001é\"");
        assert_eq!(
            parse(s.as_bytes()).unwrap(),
            Value::Str("a\"b\\c\n\u{1}é".to_string())
        );
    }

    #[test]
    fn shape_hides_values() {
        let v =
            parse(br#"{"ipaddr":"192.0.2.7","nodes":{"123456":{"ok":true}},"l":[1,2]}"#).unwrap();
        let mut s = String::new();
        shape(&v, &mut s);
        assert_eq!(s, "{ipaddr:str,nodes:{######:{ok:bool}},l:[num,..]}");
    }
}
