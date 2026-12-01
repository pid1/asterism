//! Release versions: `MAJOR.MINOR.PATCH` with an optional `-pre-release`,
//! compared by Semantic Versioning 2.0 precedence. Build metadata (`+...`)
//! is not accepted: release tags never carry it.

use core::cmp::Ordering;
use core::fmt;

/// Longest version string accepted (the manifest's field is 32 bytes).
pub const MAX_LEN: usize = 32;

/// A parsed version. The text is kept so it can be shown as written.
#[derive(Clone, Copy)]
pub struct Version {
    text: [u8; MAX_LEN],
    len: u8,
    major: u32,
    minor: u32,
    patch: u32,
    /// Byte offset of the pre-release text in `text`, or 0 for none.
    pre: u8,
}

/// Why a version string was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadVersion;

impl fmt::Display for BadVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not a MAJOR.MINOR.PATCH[-pre] version")
    }
}

fn number(s: &str) -> Result<u32, BadVersion> {
    // No leading zeros (SemVer), digits only, fits in u32.
    if s.is_empty() || (s.len() > 1 && s.starts_with('0')) || !s.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(BadVersion);
    }
    s.parse().map_err(|_| BadVersion)
}

impl Version {
    /// Parses `1.2.3` or `1.2.3-rc.1`. A leading `v` is accepted (tags).
    pub fn parse(s: &str) -> Result<Version, BadVersion> {
        let s = s.strip_prefix('v').unwrap_or(s);
        if s.is_empty() || s.len() > MAX_LEN || !s.is_ascii() {
            return Err(BadVersion);
        }
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        let mut parts = core.split('.');
        let major = number(parts.next().ok_or(BadVersion)?)?;
        let minor = number(parts.next().ok_or(BadVersion)?)?;
        let patch = number(parts.next().ok_or(BadVersion)?)?;
        if parts.next().is_some() {
            return Err(BadVersion);
        }
        if let Some(p) = pre {
            for id in p.split('.') {
                let ok = !id.is_empty()
                    && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    && !(id.len() > 1
                        && id.starts_with('0')
                        && id.bytes().all(|b| b.is_ascii_digit()));
                if !ok {
                    return Err(BadVersion);
                }
            }
        }
        let mut text = [0u8; MAX_LEN];
        text[..s.len()].copy_from_slice(s.as_bytes());
        Ok(Version {
            text,
            len: s.len() as u8,
            major,
            minor,
            patch,
            pre: pre.map_or(0, |_| (core.len() + 1) as u8),
        })
    }

    /// The version as written (without a leading `v`).
    pub fn as_str(&self) -> &str {
        // Only ASCII was copied in.
        core::str::from_utf8(&self.text[..self.len as usize]).unwrap_or("")
    }

    /// `(major, minor, patch)`.
    pub fn triple(&self) -> (u32, u32, u32) {
        (self.major, self.minor, self.patch)
    }

    /// The pre-release part (`rc.1` in `1.2.3-rc.1`), if any.
    pub fn pre_release(&self) -> Option<&str> {
        (self.pre != 0).then(|| &self.as_str()[self.pre as usize..])
    }
}

fn cmp_pre(a: &str, b: &str) -> Ordering {
    let mut x = a.split('.');
    let mut y = b.split('.');
    loop {
        match (x.next(), y.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(p), Some(q)) => {
                let pn = p.bytes().all(|c| c.is_ascii_digit());
                let qn = q.bytes().all(|c| c.is_ascii_digit());
                let o = match (pn, qn) {
                    // Numeric identifiers: by value (no leading zeros, so
                    // length first, then text).
                    (true, true) => p.len().cmp(&q.len()).then_with(|| p.cmp(q)),
                    (true, false) => Ordering::Less,
                    (false, true) => Ordering::Greater,
                    (false, false) => p.cmp(q),
                };
                if o != Ordering::Equal {
                    return o;
                }
            }
        }
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.triple().cmp(&other.triple()).then_with(|| {
            match (self.pre_release(), other.pre_release()) {
                (None, None) => Ordering::Equal,
                // A release is newer than its pre-releases.
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => cmp_pre(a, b),
            }
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Version {}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Version({})", self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn parses_and_shows() {
        assert_eq!(v("0.1.0").triple(), (0, 1, 0));
        assert_eq!(v("v1.2.3").as_str(), "1.2.3");
        assert_eq!(v("1.2.3-rc.1").pre_release(), Some("rc.1"));
        assert_eq!(v("1.2.3").pre_release(), None);
    }

    #[test]
    fn refuses_junk() {
        for s in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "01.2.3",
            "1.02.3",
            "1.2.3-",
            "1.2.3-a..b",
            "1.2.3+build",
            "a.b.c",
            "1.2.3-01",
            "-1.2.3",
            "1.2.3 ",
            "99999999999.0.0",
            "1.2.3-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ] {
            assert_eq!(Version::parse(s), Err(BadVersion), "{s:?}");
        }
    }

    #[test]
    fn semver_precedence() {
        // The ordering example from semver.org, section 11.
        let order = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
            "1.0.1",
            "1.1.0",
            "2.0.0",
        ];
        for w in order.windows(2) {
            assert!(v(w[0]) < v(w[1]), "{} < {}", w[0], w[1]);
        }
        assert_eq!(v("v1.0.0"), v("1.0.0"));
        assert!(v("0.10.0") > v("0.9.9"));
    }
}
