//! Where the board fetches releases from, and which redirects it follows.
//!
//! The board asks for one URL per board:
//!
//! ```text
//! https://github.com/<owner>/<repo>/releases/latest/download/asterism-<board>-ota.bin
//! ```
//!
//! GitHub answers it with a redirect to the newest published (not draft,
//! not pre-release) release's asset of that name, which redirects again to
//! GitHub's asset host. This needs no JSON from GitHub's API on the board.
//! The package's first 184 bytes are the signed manifest, so the board
//! knows the version before it downloads the image and stops there if the
//! release is not newer.
//!
//! Redirects are followed only to `https://` on `github.com` or a
//! `*.githubusercontent.com` host, at most [`MAX_REDIRECTS`] times. The
//! signature is what makes an update trustworthy; the host rule is defense
//! in depth (and keeps a misconfigured redirect from sending the board to
//! an arbitrary server).

use alloc::format;
use alloc::string::String;

use crate::manifest;

/// Redirects followed per fetch.
pub const MAX_REDIRECTS: usize = 4;
/// Per-operation network timeout (connect, each read).
pub const IO_TIMEOUT_MS: u64 = 30_000;
/// Whole-download deadline.
pub const DOWNLOAD_DEADLINE_MS: u64 = 15 * 60 * 1000;

/// The release asset a board fetches.
pub fn asset_name(board: &str) -> String {
    format!("asterism-{board}-ota.bin")
}

/// The URL a board fetches its latest release from. `repository` is the
/// crate's repository URL (`https://github.com/owner/repo`).
pub fn latest_release_url(repository: &str, board: &str) -> String {
    format!(
        "{}/releases/latest/download/{}",
        repository.trim_end_matches('/'),
        asset_name(board)
    )
}

/// The largest download accepted: a manifest plus a full slot.
pub fn max_package_len(slot_size: u32) -> u64 {
    manifest::LEN as u64 + u64::from(slot_size)
}

/// The parts of a URL this module cares about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url<'a> {
    /// `https` or `http`.
    pub scheme: &'a str,
    /// Host name or address, lower-case as given.
    pub host: &'a str,
}

/// Why a URL or redirect was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlError {
    /// Not an absolute `http://` or `https://` URL with a host.
    Malformed,
    /// A redirect to a plain `http://` URL.
    NotHttps,
    /// A redirect to a host outside GitHub's.
    Host,
    /// Too many redirects.
    TooManyRedirects,
}

impl core::fmt::Display for UrlError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            UrlError::Malformed => "not an http(s) URL",
            UrlError::NotHttps => "redirect to a non-HTTPS URL refused",
            UrlError::Host => "redirect to a host outside GitHub refused",
            UrlError::TooManyRedirects => "too many redirects",
        })
    }
}

/// Splits `scheme://host[:port]/...`. User info (`user@`) is refused.
pub fn parse(url: &str) -> Result<Url<'_>, UrlError> {
    let (scheme, rest) = url.split_once("://").ok_or(UrlError::Malformed)?;
    if scheme != "https" && scheme != "http" {
        return Err(UrlError::Malformed);
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') || authority.is_empty() {
        return Err(UrlError::Malformed);
    }
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    let ok = !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b':');
    if !ok || url.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return Err(UrlError::Malformed);
    }
    Ok(Url { scheme, host })
}

/// True for `github.com` and `*.githubusercontent.com`.
pub fn is_github_host(host: &str) -> bool {
    let h = host.trim_end_matches('.');
    h.eq_ignore_ascii_case("github.com")
        || (h.len() > ".githubusercontent.com".len()
            && h.to_ascii_lowercase().ends_with(".githubusercontent.com"))
}

/// What redirects a fetch may follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectPolicy {
    /// GitHub releases: HTTPS to GitHub's hosts only.
    GitHub,
    /// A URL the owner gave over USB: HTTPS only, any host.
    HttpsOnly,
}

/// Checks the `n`-th redirect (1 for the first) to `location`.
pub fn check_redirect(location: &str, n: usize, policy: RedirectPolicy) -> Result<(), UrlError> {
    if n > MAX_REDIRECTS {
        return Err(UrlError::TooManyRedirects);
    }
    let u = parse(location)?;
    if u.scheme != "https" {
        return Err(UrlError::NotHttps);
    }
    if policy == RedirectPolicy::GitHub && !is_github_host(u.host) {
        return Err(UrlError::Host);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_url() {
        assert_eq!(
            latest_release_url("https://github.com/example/asterism/", "esp32s3-generic"),
            "https://github.com/example/asterism/releases/latest/download/asterism-esp32s3-generic-ota.bin"
        );
        assert_eq!(max_package_len(3 * 1024 * 1024), 184 + 3 * 1024 * 1024);
    }

    #[test]
    fn parses_urls() {
        let u = parse("https://github.com/a/b").unwrap();
        assert_eq!((u.scheme, u.host), ("https", "github.com"));
        assert_eq!(
            parse("http://192.0.2.5:8000/x.bin").unwrap().host,
            "192.0.2.5"
        );
        assert_eq!(
            parse("http://[2001:db8::1]:80/x").unwrap().host,
            "2001:db8::1"
        );
        for bad in [
            "ftp://x/y",
            "github.com/x",
            "https://",
            "https://user@github.com/",
            "https://git hub.com/",
            "https:///path",
        ] {
            assert_eq!(parse(bad), Err(UrlError::Malformed), "{bad}");
        }
    }

    #[test]
    fn redirect_rules() {
        let gh = RedirectPolicy::GitHub;
        assert_eq!(
            check_redirect("https://github.com/o/r/releases/download/v1/x", 1, gh),
            Ok(())
        );
        assert_eq!(
            check_redirect(
                "https://release-assets.githubusercontent.com/x?sig=1",
                2,
                gh
            ),
            Ok(())
        );
        assert_eq!(
            check_redirect("https://objects.githubusercontent.com/x", 2, gh),
            Ok(())
        );
        assert_eq!(
            check_redirect("http://github.com/x", 1, gh),
            Err(UrlError::NotHttps)
        );
        assert_eq!(
            check_redirect("https://evil.example/x", 1, gh),
            Err(UrlError::Host)
        );
        assert_eq!(
            check_redirect("https://githubusercontent.com.evil.example/x", 1, gh),
            Err(UrlError::Host)
        );
        assert_eq!(
            check_redirect("https://.githubusercontent.com/x", 1, gh),
            Err(UrlError::Host)
        );
        assert_eq!(
            check_redirect("https://github.com/x", MAX_REDIRECTS + 1, gh),
            Err(UrlError::TooManyRedirects)
        );
        assert_eq!(
            check_redirect("https://example.org/x", 1, RedirectPolicy::HttpsOnly),
            Ok(())
        );
        assert_eq!(
            check_redirect("/relative", 1, RedirectPolicy::HttpsOnly),
            Err(UrlError::Malformed)
        );
    }
}
