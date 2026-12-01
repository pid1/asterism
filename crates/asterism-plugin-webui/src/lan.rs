//! Who may talk to the web UI at all.
//!
//! - **Source address**: private (RFC 1918) or link-local only, the rule the
//!   `asl-node` plugin uses for its same-NAT check
//!   ([`asterism_plugin_auth_asl_node::is_lan_address`]). Public addresses,
//!   CGNAT (100.64.0.0/10) and unique-local IPv6 are refused, so a port
//!   forward to the web UI exposes nothing. Loopback is refused too unless
//!   the platform allows it (`asterism-host` on a laptop; the board never
//!   sees loopback from the network).
//! - **Host header**: an IP address, a single-label name (`asterism`), or a
//!   name under `.local`, `.lan`, `.home.arpa`, `.internal` or
//!   `.localhost`. This defeats DNS rebinding: a web page on the internet
//!   cannot point its own public name at the board and then use the
//!   visitor's browser (which is on the LAN) to read pages or try the
//!   default password.
//! - **Origin header** on a POST: when the browser sends one, it must be
//!   this same host.

use core::net::IpAddr;

use asterism_plugin_auth_asl_node::is_lan_address;

/// True if a request from `source` may be served.
pub fn source_allowed(source: IpAddr, allow_loopback: bool) -> bool {
    is_lan_address(source) || (allow_loopback && is_loopback(source))
}

fn is_loopback(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.is_loopback(),
            None => v6.is_loopback(),
        },
    }
}

/// Name suffixes that cannot be registered in public DNS.
const LOCAL_SUFFIXES: [&str; 5] = [".local", ".lan", ".home.arpa", ".internal", ".localhost"];

/// The host part of a `Host` header (without the port), if well formed.
pub fn host_name(host: &str) -> Option<&str> {
    let host = host.trim();
    if let Some(rest) = host.strip_prefix('[') {
        let (inside, after) = rest.split_once(']')?;
        if !(after.is_empty() || port_ok(after.strip_prefix(':')?)) {
            return None;
        }
        return Some(inside);
    }
    match host.rsplit_once(':') {
        Some((h, port)) => port_ok(port).then_some(h),
        None => Some(host),
    }
}

fn port_ok(p: &str) -> bool {
    !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit())
}

/// True if the `Host` header names this device in a way no public DNS
/// name can.
pub fn host_allowed(host: Option<&str>) -> bool {
    let Some(name) = host.and_then(host_name) else {
        return false;
    };
    if name.parse::<IpAddr>().is_ok() {
        return true;
    }
    let name = name.strip_suffix('.').unwrap_or(name);
    let label_ok = |l: &str| {
        !l.is_empty() && l.len() <= 63 && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    if name.is_empty() || name.len() > 253 || !name.split('.').all(label_ok) {
        return false;
    }
    if !name.contains('.') {
        return true;
    }
    let lower = |s: &str| {
        s.bytes()
            .map(|b| b.to_ascii_lowercase())
            .collect::<alloc::vec::Vec<_>>()
    };
    let n = lower(name);
    LOCAL_SUFFIXES.iter().any(|s| n.ends_with(s.as_bytes()))
}

/// True if a POST's `Origin` (when present) is this host.
pub fn origin_allowed(origin: Option<&str>, host: Option<&str>) -> bool {
    let Some(origin) = origin else {
        return true;
    };
    let Some(host) = host else {
        return false;
    };
    match origin.strip_prefix("http://") {
        Some(o) => o.eq_ignore_ascii_case(host.trim()),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn lan_sources_only() {
        for ok in [
            "192.168.1.20",
            "10.1.2.3",
            "172.16.0.9",
            "169.254.1.1",
            "fe80::1",
            "::ffff:192.168.1.5",
        ] {
            assert!(source_allowed(ip(ok), false), "{ok}");
        }
        for refused in [
            "203.0.113.5",
            "198.51.100.7",
            "8.8.8.8",
            "100.64.0.1",
            "100.127.255.254",
            "2001:db8::1",
            "fd00::1",
            "::ffff:203.0.113.5",
            "127.0.0.1",
            "::1",
            "0.0.0.0",
        ] {
            assert!(!source_allowed(ip(refused), false), "{refused}");
        }
    }

    #[test]
    fn loopback_only_when_the_platform_allows_it() {
        assert!(source_allowed(ip("127.0.0.1"), true));
        assert!(source_allowed(ip("::1"), true));
        assert!(source_allowed(ip("::ffff:127.0.0.1"), true));
        assert!(!source_allowed(ip("100.64.0.1"), true));
        assert!(!source_allowed(ip("203.0.113.5"), true));
    }

    #[test]
    fn host_names() {
        for ok in [
            "192.168.1.20",
            "192.168.1.20:80",
            "[fe80::1]",
            "[fe80::1]:8080",
            "asterism",
            "asterism:80",
            "asterism.local",
            "Asterism.LAN",
            "node.home.arpa",
            "board.internal.",
            "localhost:8080",
            "127.0.0.1:8080",
        ] {
            assert!(host_allowed(Some(ok)), "{ok}");
        }
        for refused in [
            "evil.example.com",
            "evil.example.com:80",
            "rebind.example",
            "local.example.net",
            "asterism.local.example.com",
            "",
            "a b",
            "[fe80::1",
            "host:port",
            "host:123456",
        ] {
            assert!(!host_allowed(Some(refused)), "{refused}");
        }
        assert!(!host_allowed(None));
    }

    #[test]
    fn origins() {
        assert!(origin_allowed(None, Some("192.168.1.20")));
        assert!(origin_allowed(
            Some("http://192.168.1.20"),
            Some("192.168.1.20")
        ));
        assert!(origin_allowed(
            Some("http://asterism.local:8080"),
            Some("asterism.local:8080")
        ));
        assert!(!origin_allowed(
            Some("http://evil.example.com"),
            Some("192.168.1.20")
        ));
        assert!(!origin_allowed(Some("null"), Some("192.168.1.20")));
        assert!(!origin_allowed(
            Some("https://192.168.1.20"),
            Some("192.168.1.20")
        ));
        assert!(!origin_allowed(Some("http://192.168.1.20"), None));
    }
}
