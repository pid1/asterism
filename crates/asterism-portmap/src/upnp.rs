//! UPnP Internet Gateway Device messages: SSDP discovery, the device
//! description, and the three SOAP actions the node needs
//! (`GetExternalIPAddress`, `AddPortMapping`, `DeletePortMapping`) on a
//! `WANIPConnection:1`, `WANIPConnection:2` or `WANPPPConnection:1`
//! service.
//!
//! No I/O and no allocation. The flow, each step's bytes built or read
//! here:
//!
//! 1. Multicast [`MSEARCH`] to [`SSDP_ADDR`] (239.255.255.250:1900) from a
//!    UDP socket; IGDs answer by unicast to that socket.
//!    [`parse_ssdp_response`] takes an answer's `LOCATION`.
//! 2. `GET` that URL ([`encode_get`]) over TCP, read the reply until the
//!    server closes, and decode it with [`parse_http_response`] (which
//!    removes chunked framing in place). [`find_wan_service`] finds the
//!    connection service and its `controlURL`, and [`resolve_control_url`]
//!    makes that an [`Endpoint`].
//! 3. `POST` the SOAP actions ([`encode_soap`]) to the endpoint and read
//!    each reply with [`parse_http_response`] and [`parse_soap_response`].
//!
//! ## What is accepted
//!
//! URLs must be `http://` with an IPv4 literal host (no DNS, no HTTPS);
//! [`crate::PortMapper`] further requires that host to be the default
//! gateway. Paths are limited to [`MAX_PATH`] printable ASCII bytes, so a
//! description cannot inject header lines.
//!
//! The XML handling is a tolerant scan, not a parser: it finds
//! `<serviceType>` and `<controlURL>` inside each `<service>`, ignores
//! namespace prefixes and attributes, trims whitespace, and decodes the five
//! predefined entities. Nested elements of the same name are not expected
//! in these documents and are not handled. It never panics on any input.

use core::fmt::{self, Write as _};
use core::net::{Ipv4Addr, SocketAddrV4};

use crate::buf::{BufferTooSmall, Cursor, FixedStr};

/// SSDP's multicast address and port.
pub const SSDP_ADDR: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(239, 255, 255, 250), 1900);
/// The search target: an Internet Gateway Device (version 2 devices also
/// answer version 1 searches).
pub const SEARCH_TARGET: &str = "urn:schemas-upnp-org:device:InternetGatewayDevice:1";
/// The M-SEARCH request, `MX` 2 seconds.
pub const MSEARCH: &str = "M-SEARCH * HTTP/1.1\r\n\
HOST: 239.255.255.250:1900\r\n\
MAN: \"ssdp:discover\"\r\n\
MX: 2\r\n\
ST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n\
\r\n";
/// Longest URL path kept (control URLs are short in practice).
pub const MAX_PATH: usize = 192;
/// A URL path held inline.
pub type Path = FixedStr<MAX_PATH>;

/// UPnP error 714: NoSuchEntryInArray (deleting a mapping that is gone).
pub const ERR_NO_SUCH_ENTRY: u16 = 714;
/// UPnP error 718: ConflictInMappingEntry (another host holds the port).
pub const ERR_CONFLICT_IN_MAPPING_ENTRY: u16 = 718;
/// UPnP error 725: OnlyPermanentLeasesSupported. The node never falls back
/// to a permanent (lease 0) mapping.
pub const ERR_ONLY_PERMANENT_LEASES: u16 = 725;

/// The WAN connection services the node can use, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ServiceType {
    /// `urn:schemas-upnp-org:service:WANIPConnection:2`.
    WanIpConnection2,
    /// `urn:schemas-upnp-org:service:WANIPConnection:1`.
    WanIpConnection1,
    /// `urn:schemas-upnp-org:service:WANPPPConnection:1`.
    WanPppConnection1,
}

impl ServiceType {
    /// The service type URN.
    pub fn urn(self) -> &'static str {
        match self {
            ServiceType::WanIpConnection2 => "urn:schemas-upnp-org:service:WANIPConnection:2",
            ServiceType::WanIpConnection1 => "urn:schemas-upnp-org:service:WANIPConnection:1",
            ServiceType::WanPppConnection1 => "urn:schemas-upnp-org:service:WANPPPConnection:1",
        }
    }

    fn from_urn(s: &[u8]) -> Option<Self> {
        [
            ServiceType::WanIpConnection2,
            ServiceType::WanIpConnection1,
            ServiceType::WanPppConnection1,
        ]
        .into_iter()
        .find(|t| t.urn().as_bytes() == s)
    }
}

/// Why a URL was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlError {
    /// Not `http://` (HTTPS and other schemes are not supported).
    NotHttp,
    /// The host is not an IPv4 literal.
    HostNotIpv4,
    /// The port is not a number from 1 to 65535.
    BadPort,
    /// The path is too long or has a byte outside printable ASCII.
    BadPath,
}

impl fmt::Display for UrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            UrlError::NotHttp => "URL is not http://",
            UrlError::HostNotIpv4 => "URL host is not an IPv4 address",
            UrlError::BadPort => "URL port is invalid",
            UrlError::BadPath => "URL path is too long or not printable ASCII",
        })
    }
}

/// An `http://a.b.c.d[:port]/path` URL, borrowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpUrl<'a> {
    /// The host.
    pub host: Ipv4Addr,
    /// The port (80 if absent).
    pub port: u16,
    /// The path, starting with `/`.
    pub path: &'a str,
}

/// Where to send requests: host, port and an owned path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoint {
    /// The host.
    pub host: Ipv4Addr,
    /// The port.
    pub port: u16,
    /// The path, starting with `/`.
    pub path: Path,
}

impl Endpoint {
    /// The socket address to connect to.
    pub fn addr(&self) -> SocketAddrV4 {
        SocketAddrV4::new(self.host, self.port)
    }
}

impl From<HttpUrl<'_>> for Endpoint {
    fn from(u: HttpUrl<'_>) -> Self {
        // A parsed path already passed `valid_path`, which bounds it to
        // MAX_PATH bytes.
        Endpoint {
            host: u.host,
            port: u.port,
            path: Path::copy_of(u.path).unwrap_or_default(),
        }
    }
}

fn valid_path(p: &str) -> bool {
    p.len() <= MAX_PATH && p.starts_with('/') && p.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

/// Parses an absolute `http://` URL whose host is an IPv4 literal.
pub fn parse_http_url(s: &str) -> Result<HttpUrl<'_>, UrlError> {
    let s = s.trim();
    let rest = strip_prefix_ci(s, "http://").ok_or(UrlError::NotHttp)?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.starts_with('[') {
        return Err(UrlError::HostNotIpv4); // IPv6 literal
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => {
            let port: u16 = p.parse().map_err(|_| UrlError::BadPort)?;
            if port == 0 {
                return Err(UrlError::BadPort);
            }
            (h, port)
        }
        None => (authority, 80),
    };
    let host: Ipv4Addr = host.parse().map_err(|_| UrlError::HostNotIpv4)?;
    if !valid_path(path) {
        return Err(UrlError::BadPath);
    }
    Ok(HttpUrl { host, port, path })
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}

// ---------------------------------------------------------------- SSDP --

/// Why an SSDP datagram was not a usable gateway answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SsdpError {
    /// Not an `HTTP/1.x 200` response (a NOTIFY, a search from another
    /// host, garbage).
    NotOk,
    /// No `LOCATION` header.
    NoLocation,
    /// `LOCATION` is not a usable URL.
    BadLocation(UrlError),
    /// The `ST` header names something other than an IGD or WAN
    /// connection.
    OtherService,
}

impl fmt::Display for SsdpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SsdpError::NotOk => f.write_str("not an SSDP 200 response"),
            SsdpError::NoLocation => f.write_str("SSDP response has no LOCATION"),
            SsdpError::BadLocation(e) => write!(f, "SSDP LOCATION refused: {e}"),
            SsdpError::OtherService => f.write_str("SSDP response is for another service"),
        }
    }
}

/// Splits `d` into lines (LF, with an optional CR), as text; non-UTF-8
/// lines come back empty.
fn lines(d: &[u8]) -> impl Iterator<Item = &str> {
    d.split(|&b| b == b'\n').map(|l| {
        let l = l.strip_suffix(b"\r").unwrap_or(l);
        core::str::from_utf8(l).unwrap_or("")
    })
}

fn status_ok(line: &str) -> Option<u16> {
    let rest = strip_prefix_ci(line, "HTTP/1.")?;
    let mut parts = rest.split_ascii_whitespace();
    parts.next()?; // minor version
    let code: u16 = parts.next()?.parse().ok()?;
    (100..=599).contains(&code).then_some(code)
}

/// Reads an answer to [`MSEARCH`] and returns its `LOCATION`.
///
/// The `ST` header, if present, must name an IGD (version 1 or 2) or a
/// WAN connection service; absent is accepted. The caller should also
/// check who sent it (the [`crate::PortMapper`] accepts only the default
/// gateway, and only a `LOCATION` on the gateway).
pub fn parse_ssdp_response(d: &[u8]) -> Result<HttpUrl<'_>, SsdpError> {
    let mut it = lines(d);
    if status_ok(it.next().unwrap_or("")) != Some(200) {
        return Err(SsdpError::NotOk);
    }
    let mut location = None;
    for line in it {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        let value = value.trim();
        if name.eq_ignore_ascii_case("location") {
            location = Some(value);
        } else if name.eq_ignore_ascii_case("st") {
            let ok = value.contains("InternetGatewayDevice:")
                || value.contains("WANIPConnection:")
                || value.contains("WANPPPConnection:");
            if !ok {
                return Err(SsdpError::OtherService);
            }
        }
    }
    let location = location.ok_or(SsdpError::NoLocation)?;
    parse_http_url(location).map_err(SsdpError::BadLocation)
}

// ---------------------------------------------------------------- HTTP --

/// Encodes `GET <path>` for the device description. `Connection: close`:
/// read until the server closes.
pub fn encode_get(buf: &mut [u8], url: &Endpoint) -> Result<usize, BufferTooSmall> {
    let mut c = Cursor::new(buf);
    let _ = write!(
        c,
        "GET {} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n\r\n",
        url.path, url.host, url.port
    );
    c.finish()
}

/// Why bytes are not a usable HTTP response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpError {
    /// No status line, or no blank line after the headers.
    Malformed,
    /// Bad chunked framing.
    BadChunk,
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            HttpError::Malformed => "malformed HTTP response",
            HttpError::BadChunk => "bad chunked HTTP body",
        })
    }
}

/// An HTTP response: status and body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpResponse<'a> {
    /// The status code.
    pub status: u16,
    /// The body, chunked framing removed. Possibly cut short if the caller
    /// stopped reading at its buffer's end.
    pub body: &'a [u8],
}

fn find(h: &[u8], n: &[u8], from: usize) -> Option<usize> {
    if n.is_empty() {
        return None;
    }
    h.get(from..)?
        .windows(n.len())
        .position(|w| w == n)
        .map(|i| i + from)
}

/// Parses a whole HTTP/1.x response as read from the connection. A chunked
/// body is decoded in place (so `buf` is changed); a `Content-Length`
/// shorter than what arrived trims the body. A body cut short by the
/// caller's buffer is returned as far as it goes.
pub fn parse_http_response(buf: &mut [u8]) -> Result<HttpResponse<'_>, HttpError> {
    let (head_end, body_start) = match find(buf, b"\r\n\r\n", 0) {
        Some(i) => (i, i + 4),
        None => {
            let i = find(buf, b"\n\n", 0).ok_or(HttpError::Malformed)?;
            (i, i + 2)
        }
    };
    let mut status = None;
    let mut chunked = false;
    let mut length: Option<usize> = None;
    for (n, line) in lines(&buf[..head_end]).enumerate() {
        if n == 0 {
            status = status_ok(line);
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let (name, value) = (name.trim(), value.trim());
        if name.eq_ignore_ascii_case("transfer-encoding") {
            chunked = value
                .rsplit(',')
                .next()
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("chunked"));
        } else if name.eq_ignore_ascii_case("content-length") {
            length = value.parse().ok();
        }
    }
    let status = status.ok_or(HttpError::Malformed)?;
    let body = &mut buf[body_start..];
    let body_len = if chunked {
        dechunk(body)?
    } else {
        match length {
            Some(n) if n < body.len() => n,
            _ => body.len(),
        }
    };
    Ok(HttpResponse {
        status,
        body: &buf[body_start..body_start + body_len],
    })
}

/// Removes chunked framing in place; returns the decoded length. Stops
/// quietly at a cut-short chunk (the caller's buffer ended).
fn dechunk(b: &mut [u8]) -> Result<usize, HttpError> {
    let (mut r, mut w) = (0usize, 0usize);
    loop {
        let Some(eol) = find(b, b"\n", r) else {
            return Ok(w); // size line cut short
        };
        let line = &b[r..eol];
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let hex = line.split(|&c| c == b';').next().unwrap_or(&[]);
        let hex = trim(hex);
        if hex.is_empty() || hex.len() > 8 {
            return Err(HttpError::BadChunk);
        }
        let mut size = 0usize;
        for &c in hex {
            let d = (c as char).to_digit(16).ok_or(HttpError::BadChunk)?;
            size = size * 16 + d as usize;
        }
        r = eol + 1;
        if size == 0 {
            return Ok(w);
        }
        let take = size.min(b.len() - r);
        b.copy_within(r..r + take, w);
        w += take;
        r += take;
        if take < size {
            return Ok(w);
        }
        // CRLF after the chunk data.
        if b.get(r) == Some(&b'\r') {
            r += 1;
        }
        if b.get(r) == Some(&b'\n') {
            r += 1;
        }
    }
}

// ----------------------------------------------------------------- XML --

fn trim(s: &[u8]) -> &[u8] {
    let start = s
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(s.len());
    let end = s
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(start, |i| i + 1);
    &s[start..end]
}

fn is_name_end(b: u8) -> bool {
    b.is_ascii_whitespace() || b == b'>' || b == b'/'
}

/// The local name (prefix removed) of the tag whose name starts at `i`,
/// and the index just past the name.
fn tag_name(d: &[u8], i: usize) -> (&[u8], usize) {
    let end = d
        .get(i..)
        .and_then(|s| s.iter().position(|&b| is_name_end(b)))
        .map_or(d.len(), |p| i + p);
    let name = d.get(i..end).unwrap_or(&[]);
    let local = match name.iter().rposition(|&b| b == b':') {
        Some(p) => &name[p + 1..],
        None => name,
    };
    (local, end)
}

/// The next `<name …>…</name>` at or after `from` (namespace prefixes
/// ignored): its content and the index after the closing tag. A
/// self-closing `<name/>` has empty content.
fn element<'a>(d: &'a [u8], name: &[u8], from: usize) -> Option<(&'a [u8], usize)> {
    let mut i = from;
    loop {
        let lt = find(d, b"<", i)?;
        let (local, after) = tag_name(d, lt + 1);
        i = lt + 1;
        if d.get(lt + 1) == Some(&b'/') || local != name {
            continue;
        }
        let gt = find(d, b">", after)?;
        if gt > 0 && d[gt - 1] == b'/' {
            return Some((&[], gt + 1));
        }
        let start = gt + 1;
        let mut j = start;
        loop {
            let close = find(d, b"</", j)?;
            let (cl, cend) = tag_name(d, close + 2);
            if cl == name {
                let end = find(d, b">", cend)?;
                return Some((&d[start..close], end + 1));
            }
            j = close + 2;
        }
    }
}

/// The content of the first `<name>` in `d`, whitespace trimmed.
fn text<'a>(d: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    element(d, name, 0).map(|(t, _)| trim(t))
}

/// Appends `s` to `out` with the five predefined XML entities decoded;
/// `false` if it does not fit, is not UTF-8, or has another `&…;`.
fn push_unescaped<const N: usize>(out: &mut FixedStr<N>, s: &[u8]) -> bool {
    let mut rest = s;
    while !rest.is_empty() {
        let (chunk, tail) = match rest.iter().position(|&b| b == b'&') {
            Some(0) => {
                let Some(semi) = rest.iter().position(|&b| b == b';') else {
                    return false;
                };
                let ch = match &rest[1..semi] {
                    b"amp" => "&",
                    b"lt" => "<",
                    b"gt" => ">",
                    b"quot" => "\"",
                    b"apos" => "'",
                    _ => return false,
                };
                if !out.push_str(ch) {
                    return false;
                }
                rest = &rest[semi + 1..];
                continue;
            }
            Some(p) => (&rest[..p], &rest[p..]),
            None => (rest, &[][..]),
        };
        let Ok(chunk) = core::str::from_utf8(chunk) else {
            return false;
        };
        if !out.push_str(chunk) {
            return false;
        }
        rest = tail;
    }
    true
}

/// The connection service found in a device description.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WanService<'a> {
    /// Its type.
    pub service: ServiceType,
    /// Its `controlURL` as written (trimmed, entities not yet decoded).
    pub control_url: &'a [u8],
    /// The document's `URLBase`, if it has one (UPnP 1.0).
    pub url_base: Option<&'a [u8]>,
}

/// Finds the best WAN connection service in a device description:
/// `WANIPConnection:2`, else `WANIPConnection:1`, else
/// `WANPPPConnection:1` (the first of a kind wins). `None` if the document
/// has none with a non-empty `controlURL`.
pub fn find_wan_service(desc: &[u8]) -> Option<WanService<'_>> {
    let mut best: Option<WanService<'_>> = None;
    let mut i = 0;
    while let Some((svc, next)) = element(desc, b"service", i) {
        i = next;
        let Some(ty) = text(svc, b"serviceType").and_then(ServiceType::from_urn) else {
            continue;
        };
        let Some(ctl) = text(svc, b"controlURL").filter(|c| !c.is_empty()) else {
            continue;
        };
        if best.map_or(true, |b| ty < b.service) {
            best = Some(WanService {
                service: ty,
                control_url: ctl,
                url_base: None,
            });
        }
    }
    let base = text(desc, b"URLBase").filter(|b| !b.is_empty());
    best.map(|b| WanService {
        url_base: base,
        ..b
    })
}

/// Resolves a service's `controlURL` against the document's `URLBase` (if
/// any) or else the description's own `location` (RFC 3986 reference
/// resolution, without `..` segments). Absolute URLs and the base must be
/// `http://` with an IPv4 host.
pub fn resolve_control_url(
    location: &HttpUrl<'_>,
    svc: &WanService<'_>,
) -> Result<Endpoint, UrlError> {
    let mut ctl: FixedStr<MAX_PATH> = FixedStr::new();
    if !push_unescaped(&mut ctl, svc.control_url) {
        return Err(UrlError::BadPath);
    }
    let ctl = ctl.as_str();
    if strip_prefix_ci(ctl, "http://").is_some() {
        return parse_http_url(ctl).map(Endpoint::from);
    }
    if ctl.contains("://") {
        return Err(UrlError::NotHttp);
    }
    let mut base_buf: FixedStr<MAX_PATH> = FixedStr::new();
    let base = match svc.url_base {
        Some(b) => {
            if !push_unescaped(&mut base_buf, b) {
                return Err(UrlError::BadPath);
            }
            parse_http_url(base_buf.as_str())?
        }
        None => *location,
    };
    let mut path: Path = FixedStr::new();
    let ok = if ctl.starts_with('/') {
        path.push_str(ctl)
    } else {
        let dir = match base.path.rfind('/') {
            Some(i) => &base.path[..=i],
            None => "/",
        };
        path.push_str(dir) && path.push_str(ctl)
    };
    if !ok || !valid_path(path.as_str()) {
        return Err(UrlError::BadPath);
    }
    Ok(Endpoint {
        host: base.host,
        port: base.port,
        path,
    })
}

// ---------------------------------------------------------------- SOAP --

/// A SOAP action on the connection service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// `GetExternalIPAddress`.
    GetExternalIpAddress,
    /// `AddPortMapping` for UDP: any remote host, enabled, described as
    /// `Asterism node <internal_port>`.
    AddPortMapping {
        /// `NewExternalPort`.
        external_port: u16,
        /// `NewInternalPort`.
        internal_port: u16,
        /// `NewInternalClient`: the node's own LAN address.
        internal_client: Ipv4Addr,
        /// `NewLeaseDuration` in seconds. Never 0 here: 0 asks for a
        /// permanent mapping, which the node never wants.
        lease_secs: u32,
    },
    /// `DeletePortMapping` for UDP, any remote host.
    DeletePortMapping {
        /// `NewExternalPort`.
        external_port: u16,
    },
}

impl Action {
    /// The action's name.
    pub fn name(&self) -> &'static str {
        match self {
            Action::GetExternalIpAddress => "GetExternalIPAddress",
            Action::AddPortMapping { .. } => "AddPortMapping",
            Action::DeletePortMapping { .. } => "DeletePortMapping",
        }
    }
}

/// The mapping description the node uses: `Asterism node <port>`.
pub fn description(port: u16) -> FixedStr<24> {
    let mut s = FixedStr::new();
    let mut c = [0u8; 24];
    let mut cur = Cursor::new(&mut c);
    let _ = write!(cur, "Asterism node {port}");
    let n = cur.len();
    if let Ok(t) = core::str::from_utf8(&c[..n]) {
        s.push_str(t);
    }
    s
}

struct Counter(usize);

impl fmt::Write for Counter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0 += s.len();
        Ok(())
    }
}

fn write_envelope<W: fmt::Write>(w: &mut W, service: ServiceType, action: &Action) -> fmt::Result {
    let name = action.name();
    write!(
        w,
        "<?xml version=\"1.0\"?>\r\n\
<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
<s:Body><u:{name} xmlns:u=\"{}\">",
        service.urn()
    )?;
    match *action {
        Action::GetExternalIpAddress => {}
        Action::AddPortMapping {
            external_port,
            internal_port,
            internal_client,
            lease_secs,
        } => write!(
            w,
            "<NewRemoteHost></NewRemoteHost>\
<NewExternalPort>{external_port}</NewExternalPort>\
<NewProtocol>UDP</NewProtocol>\
<NewInternalPort>{internal_port}</NewInternalPort>\
<NewInternalClient>{internal_client}</NewInternalClient>\
<NewEnabled>1</NewEnabled>\
<NewPortMappingDescription>{}</NewPortMappingDescription>\
<NewLeaseDuration>{lease_secs}</NewLeaseDuration>",
            description(internal_port)
        )?,
        Action::DeletePortMapping { external_port } => write!(
            w,
            "<NewRemoteHost></NewRemoteHost>\
<NewExternalPort>{external_port}</NewExternalPort>\
<NewProtocol>UDP</NewProtocol>"
        )?,
    }
    write!(w, "</u:{name}></s:Body></s:Envelope>\r\n")
}

/// Encodes the HTTP `POST` of a SOAP action to `endpoint`. Fits in
/// [`crate::OUT_LEN`] bytes for any [`Action`] and a [`MAX_PATH`] path.
pub fn encode_soap(
    buf: &mut [u8],
    endpoint: &Endpoint,
    service: ServiceType,
    action: &Action,
) -> Result<usize, BufferTooSmall> {
    let mut count = Counter(0);
    let _ = write_envelope(&mut count, service, action);
    let mut c = Cursor::new(buf);
    let _ = write!(
        c,
        "POST {} HTTP/1.1\r\n\
Host: {}:{}\r\n\
Content-Type: text/xml; charset=\"utf-8\"\r\n\
SOAPAction: \"{}#{}\"\r\n\
Content-Length: {}\r\n\
Connection: close\r\n\
\r\n",
        endpoint.path,
        endpoint.host,
        endpoint.port,
        service.urn(),
        action.name(),
        count.0
    );
    let _ = write_envelope(&mut c, service, action);
    c.finish()
}

/// A successful SOAP answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoapOk {
    /// The action succeeded (`AddPortMapping`, `DeletePortMapping`).
    Done,
    /// `GetExternalIPAddress` answered; `None` if the address was empty or
    /// not IPv4 (the WAN link is down).
    ExternalAddress(Option<Ipv4Addr>),
}

/// A failed SOAP exchange.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoapError {
    /// A SOAP fault; `code` is the UPnP `errorCode` if one was given.
    Fault {
        /// The UPnP error code (718, 725, …).
        code: Option<u16>,
    },
    /// Neither 200 nor a fault: the HTTP status.
    HttpStatus(u16),
    /// A 200 whose body lacks what the action returns.
    Malformed,
}

impl fmt::Display for SoapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SoapError::Fault { code: Some(c) } => write!(f, "UPnP error {c}"),
            SoapError::Fault { code: None } => f.write_str("SOAP fault"),
            SoapError::HttpStatus(s) => write!(f, "HTTP status {s}"),
            SoapError::Malformed => f.write_str("malformed SOAP response"),
        }
    }
}

/// Reads the answer to `action` from its HTTP response.
pub fn parse_soap_response(resp: &HttpResponse<'_>, action: &Action) -> Result<SoapOk, SoapError> {
    if element(resp.body, b"Fault", 0).is_some() {
        let code = text(resp.body, b"errorCode")
            .and_then(|c| core::str::from_utf8(c).ok())
            .and_then(|c| c.parse().ok());
        return Err(SoapError::Fault { code });
    }
    if resp.status != 200 {
        return Err(SoapError::HttpStatus(resp.status));
    }
    match action {
        Action::GetExternalIpAddress => {
            let t = text(resp.body, b"NewExternalIPAddress").ok_or(SoapError::Malformed)?;
            let addr = core::str::from_utf8(t).ok().and_then(|s| s.parse().ok());
            Ok(SoapOk::ExternalAddress(addr))
        }
        _ => Ok(SoapOk::Done),
    }
}
